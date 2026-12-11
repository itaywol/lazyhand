use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use indexmap::IndexMap;
use lazyhand_format::{
    ActionKind, EffectiveConfig, HarnessPackage, PromptInputValue,
};
use lazyhand_policy::{
    AccessMode, Action, PermissionRequest, PolicyEngine,
};
use lazyhand_providers::{
    extract_host_from_url, Answer, CallContext, DecisionRequest, ProviderRegistry,
};
use lazyhand_secrets::{SecretName, SecretProvider, SecretRef};
use lazyhand_telemetry::{SpanStatus, TraceRecorder};
use mlua::{
    AnyUserData, Lua, LuaSerdeExt, MetaMethod, Table, UserData, UserDataMethods, Value as LuaValue,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as JsonValue};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

use crate::engine::RunMode;
use crate::step::{StepAction, StepController};
use crate::stubs::{DryRunStubs, HttpStub, ShellStub};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckRecord {
    pub name: String,
    pub passed: bool,
    pub details: JsonValue,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CallCounts {
    pub judge: u32,
    pub shell: u32,
    pub http: u32,
    pub approvals: u32,
    pub fs_read: u32,
    pub fs_write: u32,
}

#[derive(Debug, Default)]
pub struct TestMockState {
    pub shell_mocks: Mutex<Vec<ShellStub>>,
    pub http_mocks: Mutex<Vec<HttpStub>>,
    pub calls: Mutex<CallCounts>,
}

impl TestMockState {
    pub fn reset_calls(&self) {
        *self.calls.lock().unwrap() = CallCounts::default();
    }

    pub fn match_shell(&self, program: &str, args: &[String]) -> Option<ShellStub> {
        let list = self.shell_mocks.lock().unwrap();
        for stub in list.iter().rev() {
            if stub.program == program || stub.program == "*" {
                let args_ok = match &stub.args {
                    None => true,
                    Some(expected) => expected == args,
                };
                if args_ok {
                    return Some(stub.clone());
                }
            }
        }
        None
    }

    pub fn match_http(&self, method: &str, url: &str) -> Option<HttpStub> {
        let list = self.http_mocks.lock().unwrap();
        for stub in list.iter().rev() {
            let m_ok = stub
                .method
                .as_deref()
                .is_none_or(|m| m.eq_ignore_ascii_case(method));
            let u_ok = stub
                .url_contains
                .as_deref()
                .is_none_or(|pat| url.contains(pat));
            if m_ok && u_ok {
                return Some(stub.clone());
            }
        }
        None
    }
}

/// Opaque secret reference UserData for Lua. Never exposes the secret value.
#[derive(Debug, Clone)]
pub struct SecretHandle(pub SecretRef);

impl UserData for SecretHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(MetaMethod::ToString, |_, _, ()| Ok("[redacted]".to_string()));
    }
}

/// Wrapper UserData marking a value as sensitive (`sensitive(val)` in Lua).
#[derive(Debug, Clone)]
pub struct SensitiveValue(pub String);

impl UserData for SensitiveValue {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(MetaMethod::ToString, |_, _, ()| {
            Ok("[sensitive]".to_string())
        });
    }
}

pub struct CapabilityCx {
    pub run_id: String,
    pub pkg: HarnessPackage,
    pub effective: Arc<EffectiveConfig>,
    pub policy: Arc<PolicyEngine>,
    pub providers: ProviderRegistry,
    pub provider_override: Option<String>,
    pub secrets: Arc<dyn SecretProvider>,
    pub trace: TraceRecorder,
    pub cancel: CancellationToken,
    pub mode: RunMode,
    pub stubs: DryRunStubs,
    pub checks: Mutex<Vec<CheckRecord>>,
    pub step_controller: Option<Arc<StepController>>,
    pub test_mocks: Option<Arc<TestMockState>>,
    pub http_client: reqwest::Client,
    pub sensitive_input_values: HashSet<String>,
}

impl CapabilityCx {
    pub fn check_step(&self, label: &str, detail: &str) -> mlua::Result<()> {
        if self.cancel.is_cancelled() {
            return Err(mlua::Error::RuntimeError("run cancelled".into()));
        }
        if let Some(step) = &self.step_controller {
            let scrubbed = self.trace.redactor().redact(detail);
            if step.pause(label, &scrubbed) == StepAction::Quit {
                self.cancel.cancel();
                return Err(mlua::Error::RuntimeError("aborted by user in --step mode".into()));
            }
        }
        Ok(())
    }

    pub fn record_approval_span(
        &self,
        kind: &str,
        channel: &str,
        outcome: &str,
        wait_ms: u64,
    ) {
        let s = self.trace.start_span(
            "lazyhand.approval",
            BTreeMap::from([
                ("approval.kind".into(), JsonValue::String(kind.into())),
                ("approval.channel".into(), JsonValue::String(channel.into())),
                ("approval.outcome".into(), JsonValue::String(outcome.into())),
                ("wait_ms".into(), json!(wait_ms)),
            ]),
        );
        s.finish();
    }
}

pub trait Capability: Send + Sync {
    fn name(&self) -> &'static str;
    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()>;
}

pub fn register_all_capabilities(lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
    let caps: Vec<Box<dyn Capability>> = vec![
        Box::new(FsCapability),
        Box::new(ShellCapability),
        Box::new(HttpCapability),
        Box::new(JsonCapability),
        Box::new(JudgeCapability),
        Box::new(PermissionsCapability),
        Box::new(SecretsCapability),
        Box::new(LogCapability),
        Box::new(CheckCapability),
        Box::new(StepCapability),
    ];
    for cap in caps {
        cap.register(lua, Arc::clone(&cx))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// fs capability
// ---------------------------------------------------------------------------
pub struct FsCapability;

impl Capability for FsCapability {
    fn name(&self) -> &'static str {
        "fs"
    }

    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let tbl = lua.create_table()?;

        // fs.read(path)
        let cx_r = Arc::clone(&cx);
        tbl.set(
            "read",
            lua.create_async_function(move |_, path: String| {
                let cx = Arc::clone(&cx_r);
                async move {
                    let resolved = cx
                        .policy
                        .resolver()
                        .resolve_path(&path)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    let action = Action::FsRead {
                        path: resolved.clone(),
                    };
                    let verdict = cx.policy.evaluate(&action);
                    cx.check_step(
                        "fs.read",
                        &format!("path={} verdict={}", resolved.display(), verdict.label()),
                    )?;

                    let mut span = cx.trace.start_span(
                        "lazyhand.capability",
                        BTreeMap::from([
                            ("capability".into(), json!("fs")),
                            ("action.kind".into(), json!("fs.read")),
                            ("target".into(), json!(resolved.display().to_string())),
                            ("verdict".into(), json!(verdict.label())),
                        ]),
                    );

                    let auth = cx
                        .policy
                        .authorize(action, &cx.run_id, &format!("read file `{path}`"))
                        .await
                        .map_err(|e| {
                            span.set_status(SpanStatus::Error);
                            mlua::Error::RuntimeError(e.to_string())
                        })?;
                    if let (Some(ch), Some(out)) = (&auth.channel_used, auth.approval_outcome) {
                        cx.record_approval_span("fs.read", ch, out.as_str(), auth.wait_ms);
                    }

                    cx.policy
                        .check_path_limit(&resolved, AccessMode::Read, auth.approved_by_channel)
                        .map_err(|e| {
                            span.set_status(SpanStatus::Error);
                            mlua::Error::RuntimeError(e.to_string())
                        })?;

                    if let Some(m) = &cx.test_mocks {
                        m.calls.lock().unwrap().fs_read += 1;
                    }

                    let bytes = tokio::fs::read(&resolved).await.map_err(|e| {
                        span.set_status(SpanStatus::Error);
                        mlua::Error::RuntimeError(format!(
                            "fs.read(`{}`) failed: {e}",
                            resolved.display()
                        ))
                    })?;
                    cx.policy
                        .enforcer()
                        .check_output_bytes(bytes.len() as u64)
                        .map_err(|e| {
                            span.set_status(SpanStatus::Error);
                            mlua::Error::RuntimeError(e.to_string())
                        })?;
                    let text = String::from_utf8_lossy(&bytes).to_string();
                    span.finish();
                    Ok(text)
                }
            })?,
        )?;

        // fs.write(path, content)
        let cx_w = Arc::clone(&cx);
        tbl.set(
            "write",
            lua.create_async_function(move |_, (path, content): (String, String)| {
                let cx = Arc::clone(&cx_w);
                async move {
                    let resolved = cx
                        .policy
                        .resolver()
                        .resolve_path(&path)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    let action = Action::FsWrite {
                        path: resolved.clone(),
                    };
                    let verdict = cx.policy.evaluate(&action);
                    cx.check_step(
                        "fs.write",
                        &format!(
                            "path={} bytes={} verdict={}",
                            resolved.display(),
                            content.len(),
                            verdict.label()
                        ),
                    )?;

                    let mut span = cx.trace.start_span(
                        "lazyhand.capability",
                        BTreeMap::from([
                            ("capability".into(), json!("fs")),
                            ("action.kind".into(), json!("fs.write")),
                            ("target".into(), json!(resolved.display().to_string())),
                            ("verdict".into(), json!(verdict.label())),
                            ("bytes".into(), json!(content.len())),
                        ]),
                    );

                    let auth = cx
                        .policy
                        .authorize(action, &cx.run_id, &format!("write file `{path}`"))
                        .await
                        .map_err(|e| {
                            span.set_status(SpanStatus::Error);
                            mlua::Error::RuntimeError(e.to_string())
                        })?;
                    if let (Some(ch), Some(out)) = (&auth.channel_used, auth.approval_outcome) {
                        cx.record_approval_span("fs.write", ch, out.as_str(), auth.wait_ms);
                    }

                    cx.policy
                        .check_path_limit(&resolved, AccessMode::Write, auth.approved_by_channel)
                        .map_err(|e| {
                            span.set_status(SpanStatus::Error);
                            mlua::Error::RuntimeError(e.to_string())
                        })?;

                    if let Some(m) = &cx.test_mocks {
                        m.calls.lock().unwrap().fs_write += 1;
                    }

                    if cx.mode == RunMode::DryRun {
                        span.set_attr("dry_run", json!(true));
                        cx.trace.record_event(
                            "info",
                            format!(
                                "[dry-run] stubbed fs.write to {} ({} bytes)",
                                resolved.display(),
                                content.len()
                            ),
                            BTreeMap::new(),
                        );
                        span.finish();
                        return Ok(true);
                    }

                    if let Some(parent) = resolved.parent() {
                        tokio::fs::create_dir_all(parent).await.map_err(|e| {
                            span.set_status(SpanStatus::Error);
                            mlua::Error::RuntimeError(format!(
                                "fs.write failed creating parent dir: {e}"
                            ))
                        })?;
                    }
                    tokio::fs::write(&resolved, content.as_bytes())
                        .await
                        .map_err(|e| {
                            span.set_status(SpanStatus::Error);
                            mlua::Error::RuntimeError(format!(
                                "fs.write(`{}`) failed: {e}",
                                resolved.display()
                            ))
                        })?;
                    span.finish();
                    Ok(true)
                }
            })?,
        )?;

        // fs.list(path)
        let cx_l = Arc::clone(&cx);
        tbl.set(
            "list",
            lua.create_async_function(move |lua, path: String| {
                let cx = Arc::clone(&cx_l);
                async move {
                    let resolved = cx
                        .policy
                        .resolver()
                        .resolve_path(&path)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    let action = Action::FsRead {
                        path: resolved.clone(),
                    };
                    let auth = cx
                        .policy
                        .authorize(action, &cx.run_id, &format!("list directory `{path}`"))
                        .await
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    cx.policy
                        .check_path_limit(&resolved, AccessMode::Read, auth.approved_by_channel)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;

                    let mut names = Vec::new();
                    let mut rd = tokio::fs::read_dir(&resolved)
                        .await
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    while let Some(entry) = rd
                        .next_entry()
                        .await
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?
                    {
                        names.push(entry.file_name().to_string_lossy().to_string());
                    }
                    names.sort();
                    lua.to_value(&names)
                }
            })?,
        )?;

        // fs.exists(path)
        let cx_e = Arc::clone(&cx);
        tbl.set(
            "exists",
            lua.create_async_function(move |_, path: String| {
                let cx = Arc::clone(&cx_e);
                async move {
                    let resolved = cx
                        .policy
                        .resolver()
                        .resolve_path(&path)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    let action = Action::FsRead {
                        path: resolved.clone(),
                    };
                    let auth = cx
                        .policy
                        .authorize(action, &cx.run_id, &format!("check exists `{path}`"))
                        .await
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    cx.policy
                        .check_path_limit(&resolved, AccessMode::Read, auth.approved_by_channel)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    Ok(resolved.exists())
                }
            })?,
        )?;

        lua.globals().set("fs", tbl)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// shell capability (argument list, NO shell interpreter)
// ---------------------------------------------------------------------------
pub struct ShellCapability;

impl Capability for ShellCapability {
    fn name(&self) -> &'static str {
        "shell"
    }

    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let tbl = lua.create_table()?;
        let cx_s = Arc::clone(&cx);
        tbl.set(
            "run",
            lua.create_async_function(move |lua, opts: Table| {
                let cx = Arc::clone(&cx_s);
                async move {
                    let program_raw: String = opts.get("program")?;
                    let args: Vec<String> = opts
                        .get::<Option<Vec<String>>>("args")?
                        .unwrap_or_default();
                    let cwd_raw: String = opts
                        .get::<Option<String>>("cwd")?
                        .unwrap_or_else(|| "./".into());
                    let timeout_opt: Option<Duration> = match opts.get::<LuaValue>("timeout")? {
                        LuaValue::Nil => None,
                        LuaValue::Integer(secs) => Some(Duration::from_secs(secs.max(0) as u64)),
                        LuaValue::Number(secs) => Some(Duration::from_secs_f64(secs.max(0.0))),
                        LuaValue::String(s) => {
                            let st = s.to_str()?;
                            Some(
                                humantime::parse_duration(&st)
                                    .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?,
                            )
                        }
                        _ => None,
                    };

                    // Extract env vars (plain strings or SecretHandle)
                    let mut plain_env: Vec<(String, String)> = Vec::new();
                    let mut secret_env: Vec<(String, SecretRef)> = Vec::new();
                    if let Some(env_tbl) = opts.get::<Option<Table>>("env")? {
                        for pair in env_tbl.pairs::<String, LuaValue>() {
                            let (k, v) = pair?;
                            match v {
                                LuaValue::String(s) => plain_env.push((k, s.to_str()?.to_string())),
                                LuaValue::UserData(ud) => {
                                    if let Ok(sh) = ud.borrow::<SecretHandle>() {
                                        secret_env.push((k, sh.0.clone()));
                                    } else {
                                        return Err(mlua::Error::RuntimeError(format!(
                                            "unsupported env value type for `{k}`"
                                        )));
                                    }
                                }
                                other => {
                                    return Err(mlua::Error::RuntimeError(format!(
                                        "env `{k}` must be string or secret ref (got {})",
                                        other.type_name()
                                    )));
                                }
                            }
                        }
                    }

                    let resolved_prog = cx
                        .policy
                        .resolver()
                        .resolve_program(&program_raw)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    let resolved_cwd = cx
                        .policy
                        .resolver()
                        .resolve_path(&cwd_raw)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;

                    let action = Action::ShellRun {
                        program: resolved_prog.clone(),
                        program_name: program_raw.clone(),
                        args: args.clone(),
                        cwd: resolved_cwd.clone(),
                    };
                    let verdict = cx.policy.evaluate(&action);
                    cx.check_step(
                        "shell.run",
                        &format!(
                            "program={} args={:?} cwd={} verdict={}",
                            resolved_prog.display(),
                            args,
                            resolved_cwd.display(),
                            verdict.label()
                        ),
                    )?;

                    let mut span = cx.trace.start_span(
                        "lazyhand.capability",
                        BTreeMap::from([
                            ("capability".into(), json!("shell")),
                            ("action.kind".into(), json!("shell.run")),
                            ("target".into(), json!(resolved_prog.display().to_string())),
                            ("args".into(), json!(args)),
                            ("cwd".into(), json!(resolved_cwd.display().to_string())),
                            ("verdict".into(), json!(verdict.label())),
                        ]),
                    );

                    let auth = cx
                        .policy
                        .authorize(
                            action,
                            &cx.run_id,
                            &format!("run `{program_raw}` {:?} in `{cwd_raw}`", args),
                        )
                        .await
                        .map_err(|e| {
                            span.set_status(SpanStatus::Error);
                            mlua::Error::RuntimeError(e.to_string())
                        })?;
                    if let (Some(ch), Some(out)) = (&auth.channel_used, auth.approval_outcome) {
                        cx.record_approval_span("shell.run", ch, out.as_str(), auth.wait_ms);
                    }

                    // Test mode mocks
                    if cx.mode == RunMode::Test {
                        if let Some(m) = &cx.test_mocks {
                            m.calls.lock().unwrap().shell += 1;
                            if let Some(stub) = m.match_shell(&program_raw, &args) {
                                span.set_attr("exit_code", json!(stub.exit_code));
                                span.set_attr("mocked", json!(true));
                                span.finish();
                                let res = lua.create_table()?;
                                res.set("exit_code", stub.exit_code)?;
                                res.set("stdout", stub.stdout)?;
                                res.set("stderr", stub.stderr)?;
                                return Ok(res);
                            }
                        }
                    }

                    // Dry-run mode stubs
                    if cx.mode == RunMode::DryRun {
                        let stub = cx.stubs.match_shell(&program_raw, &args);
                        span.set_attr("dry_run", json!(true));
                        span.set_attr("exit_code", json!(stub.exit_code));
                        cx.trace.record_event(
                            "info",
                            format!("[dry-run] stubbed shell.run `{program_raw}` {:?}", args),
                            BTreeMap::new(),
                        );
                        span.finish();
                        let res = lua.create_table()?;
                        res.set("exit_code", stub.exit_code)?;
                        res.set("stdout", stub.stdout)?;
                        res.set("stderr", stub.stderr)?;
                        return Ok(res);
                    }

                    // Resolve secret env vars right before spawn
                    let mut resolved_secret_env = Vec::new();
                    for (k, sref) in secret_env {
                        let sec_action = Action::SecretUse {
                            name: sref.name.as_str().to_string(),
                        };
                        cx.policy
                            .authorize(
                                sec_action,
                                &cx.run_id,
                                &format!("use secret `{}` in shell env", sref.name),
                            )
                            .await
                            .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                        let sec = cx
                            .secrets
                            .resolve(&sref.name)
                            .await
                            .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                        cx.trace.redactor().register_secret(&sec);
                        let formatted = sref.format_secret(&sec);
                        resolved_secret_env.push((k, formatted));
                    }

                    // Spawn directly without any shell interpreter.
                    // Preserve the pre-canonicalization PATH entry (e.g. `.../bin/cargo` symlink to `rustup`)
                    // so multicall binaries receive the expected argv[0], while policy matched the canonical path.
                    let exec_path = if program_raw.contains('/') || program_raw.contains('\\') {
                        resolved_prog.clone()
                    } else {
                        which::which(&program_raw).unwrap_or_else(|_| resolved_prog.clone())
                    };
                    let mut cmd = tokio::process::Command::new(&exec_path);
                    cmd.args(&args)
                        .current_dir(&resolved_cwd)
                        .stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .kill_on_drop(true);
                    for (k, v) in plain_env {
                        cmd.env(k, v);
                    }
                    for (k, v) in &resolved_secret_env {
                        cmd.env(k, v.as_str());
                    }

                    let mut child = cmd.spawn().map_err(|e| {
                        span.set_status(SpanStatus::Error);
                        mlua::Error::RuntimeError(format!(
                            "failed to spawn `{}`: {e}",
                            resolved_prog.display()
                        ))
                    })?;

                    let mut stdout_pipe = child.stdout.take();
                    let mut stderr_pipe = child.stderr.take();
                    let max_bytes = cx.policy.enforcer().max_output_bytes() as usize;

                    let read_stdout = tokio::spawn(async move {
                        let mut buf = Vec::new();
                        if let Some(ref mut p) = stdout_pipe {
                            let _ = p.take(max_bytes as u64 + 1).read_to_end(&mut buf).await;
                        }
                        buf
                    });
                    let read_stderr = tokio::spawn(async move {
                        let mut buf = Vec::new();
                        if let Some(ref mut p) = stderr_pipe {
                            let _ = p.take(max_bytes as u64 + 1).read_to_end(&mut buf).await;
                        }
                        buf
                    });

                    let wait_res = if let Some(dur) = timeout_opt {
                        tokio::select! {
                            _ = cx.cancel.cancelled() => {
                                let _ = child.kill().await;
                                let _ = child.wait().await;
                                span.set_status(SpanStatus::Cancelled);
                                return Err(mlua::Error::RuntimeError("shell.run cancelled".into()));
                            }
                            _ = tokio::time::sleep(dur) => {
                                let _ = child.kill().await;
                                let _ = child.wait().await;
                                span.set_status(SpanStatus::Error);
                                return Err(mlua::Error::RuntimeError(format!("shell.run timed out after {dur:?}")));
                            }
                            st = child.wait() => st,
                        }
                    } else {
                        tokio::select! {
                            _ = cx.cancel.cancelled() => {
                                let _ = child.kill().await;
                                let _ = child.wait().await;
                                span.set_status(SpanStatus::Cancelled);
                                return Err(mlua::Error::RuntimeError("shell.run cancelled".into()));
                            }
                            st = child.wait() => st,
                        }
                    };

                    let status = wait_res.map_err(|e| {
                        span.set_status(SpanStatus::Error);
                        mlua::Error::RuntimeError(format!("shell.run wait failed: {e}"))
                    })?;

                    let mut out_bytes = read_stdout.await.unwrap_or_default();
                    let mut err_bytes = read_stderr.await.unwrap_or_default();
                    if out_bytes.len() > max_bytes {
                        out_bytes.truncate(max_bytes);
                    }
                    if err_bytes.len() > max_bytes {
                        err_bytes.truncate(max_bytes);
                    }

                    let stdout = cx
                        .trace
                        .redactor()
                        .redact(&String::from_utf8_lossy(&out_bytes));
                    let stderr = cx
                        .trace
                        .redactor()
                        .redact(&String::from_utf8_lossy(&err_bytes));
                    let exit_code = status.code().unwrap_or(-1);

                    span.set_attr("exit_code", json!(exit_code));
                    span.finish();

                    let res = lua.create_table()?;
                    res.set("exit_code", exit_code)?;
                    res.set("stdout", stdout)?;
                    res.set("stderr", stderr)?;
                    Ok(res)
                }
            })?,
        )?;

        lua.globals().set("shell", tbl)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// http capability
// ---------------------------------------------------------------------------
pub struct HttpCapability;

impl Capability for HttpCapability {
    fn name(&self) -> &'static str {
        "http"
    }

    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let tbl = lua.create_table()?;
        let cx_h = Arc::clone(&cx);
        tbl.set(
            "request",
            lua.create_async_function(move |lua, opts: Table| {
                let cx = Arc::clone(&cx_h);
                async move {
                    let method_str: String = opts
                        .get::<Option<String>>("method")?
                        .unwrap_or_else(|| "GET".into())
                        .to_ascii_uppercase();
                    let url_str: String = opts.get("url")?;
                    let body_opt: Option<String> = opts.get("body")?;

                    let host = extract_host_from_url(&url_str).ok_or_else(|| {
                        mlua::Error::RuntimeError(format!("invalid URL `{url_str}`"))
                    })?;

                    // Always enforce `limits.hosts` for Lua HTTP calls
                    cx.policy
                        .enforcer()
                        .check_host(&host)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;

                    let action = Action::HttpRequest {
                        method: method_str.clone(),
                        url: url_str.clone(),
                        host: host.clone(),
                    };
                    let verdict = cx.policy.evaluate(&action);
                    cx.check_step(
                        "http.request",
                        &format!("{method_str} {url_str} verdict={}", verdict.label()),
                    )?;

                    let mut span = cx.trace.start_span(
                        "lazyhand.capability",
                        BTreeMap::from([
                            ("capability".into(), json!("http")),
                            ("action.kind".into(), json!("http.request")),
                            ("target".into(), json!(format!("{method_str} {url_str}"))),
                            ("host".into(), json!(host)),
                            ("verdict".into(), json!(verdict.label())),
                        ]),
                    );

                    let auth = cx
                        .policy
                        .authorize(action, &cx.run_id, &format!("{method_str} {url_str}"))
                        .await
                        .map_err(|e| {
                            span.set_status(SpanStatus::Error);
                            mlua::Error::RuntimeError(e.to_string())
                        })?;
                    if let (Some(ch), Some(out)) = (&auth.channel_used, auth.approval_outcome) {
                        cx.record_approval_span("http.request", ch, out.as_str(), auth.wait_ms);
                    }

                    // Extract headers (plain or SecretHandle)
                    let mut plain_headers: Vec<(String, String)> = Vec::new();
                    let mut secret_headers: Vec<(String, SecretRef)> = Vec::new();
                    if let Some(hdrs) = opts.get::<Option<Table>>("headers")? {
                        for pair in hdrs.pairs::<String, LuaValue>() {
                            let (k, v) = pair?;
                            match v {
                                LuaValue::String(s) => {
                                    plain_headers.push((k, s.to_str()?.to_string()))
                                }
                                LuaValue::UserData(ud) => {
                                    if let Ok(sh) = ud.borrow::<SecretHandle>() {
                                        secret_headers.push((k, sh.0.clone()));
                                    } else {
                                        return Err(mlua::Error::RuntimeError(format!(
                                            "unsupported header value for `{k}`"
                                        )));
                                    }
                                }
                                _ => {
                                    return Err(mlua::Error::RuntimeError(format!(
                                        "header `{k}` must be string or secret handle"
                                    )));
                                }
                            }
                        }
                    }

                    // Test mode mocks
                    if cx.mode == RunMode::Test {
                        if let Some(m) = &cx.test_mocks {
                            m.calls.lock().unwrap().http += 1;
                            if let Some(stub) = m.match_http(&method_str, &url_str) {
                                span.set_attr("status", json!(stub.status));
                                span.set_attr("mocked", json!(true));
                                span.finish();
                                let res = lua.create_table()?;
                                res.set("status", stub.status)?;
                                res.set("headers", lua.to_value(&stub.headers)?)?;
                                res.set("body", stub.body)?;
                                return Ok(res);
                            }
                        }
                    }

                    // Dry-run mode stubs
                    if cx.mode == RunMode::DryRun {
                        let stub = cx.stubs.match_http(&method_str, &url_str);
                        span.set_attr("dry_run", json!(true));
                        span.set_attr("status", json!(stub.status));
                        cx.trace.record_event(
                            "info",
                            format!("[dry-run] stubbed http.request {method_str} {url_str}"),
                            BTreeMap::new(),
                        );
                        span.finish();
                        let res = lua.create_table()?;
                        res.set("status", stub.status)?;
                        res.set("headers", lua.to_value(&stub.headers)?)?;
                        res.set("body", stub.body)?;
                        return Ok(res);
                    }

                    // Resolve secret headers right before sending
                    let method = reqwest::Method::from_bytes(method_str.as_bytes())
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    let mut req = cx.http_client.request(method, &url_str);
                    for (k, v) in plain_headers {
                        req = req.header(&k, &v);
                    }
                    for (k, sref) in secret_headers {
                        let sec_action = Action::SecretUse {
                            name: sref.name.as_str().to_string(),
                        };
                        cx.policy
                            .authorize(
                                sec_action,
                                &cx.run_id,
                                &format!("use secret `{}` in HTTP header `{k}`", sref.name),
                            )
                            .await
                            .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                        let sec = cx
                            .secrets
                            .resolve(&sref.name)
                            .await
                            .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                        cx.trace.redactor().register_secret(&sec);
                        let formatted = sref.format_secret(&sec);
                        req = req.header(&k, formatted.as_str());
                    }
                    if let Some(b) = body_opt {
                        req = req.body(b);
                    }

                    let resp = tokio::select! {
                        _ = cx.cancel.cancelled() => {
                            span.set_status(SpanStatus::Cancelled);
                            return Err(mlua::Error::RuntimeError("http.request cancelled".into()));
                        }
                        r = req.send() => r.map_err(|e| {
                            span.set_status(SpanStatus::Error);
                            mlua::Error::RuntimeError(cx.trace.redactor().redact(&e.to_string()))
                        })?,
                    };

                    let status = resp.status().as_u16();
                    let mut resp_headers = HashMap::new();
                    for (k, v) in resp.headers() {
                        if let Ok(s) = v.to_str() {
                            resp_headers.insert(k.to_string(), cx.trace.redactor().redact(s));
                        }
                    }
                    let body_bytes = resp
                        .bytes()
                        .await
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    cx.policy
                        .enforcer()
                        .check_output_bytes(body_bytes.len() as u64)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    let body_str = cx
                        .trace
                        .redactor()
                        .redact(&String::from_utf8_lossy(&body_bytes));

                    span.set_attr("status", json!(status));
                    span.finish();

                    let res = lua.create_table()?;
                    res.set("status", status)?;
                    res.set("headers", lua.to_value(&resp_headers)?)?;
                    res.set("body", body_str)?;
                    Ok(res)
                }
            })?,
        )?;

        lua.globals().set("http", tbl)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// json capability
// ---------------------------------------------------------------------------
pub struct JsonCapability;

impl Capability for JsonCapability {
    fn name(&self) -> &'static str {
        "json"
    }

    fn register(&self, lua: &Lua, _cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let tbl = lua.create_table()?;
        tbl.set(
            "encode",
            lua.create_function(|lua, val: LuaValue| {
                let json_val: JsonValue = lua.from_value(val)?;
                serde_json::to_string(&json_val)
                    .map_err(|e| mlua::Error::RuntimeError(e.to_string()))
            })?,
        )?;
        tbl.set(
            "decode",
            lua.create_function(|lua, text: String| {
                let json_val: JsonValue = serde_json::from_str(&text)
                    .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                lua.to_value(&json_val)
            })?,
        )?;
        lua.globals().set("json", tbl)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// judge capability
// ---------------------------------------------------------------------------
pub struct JudgeCapability;

impl Capability for JudgeCapability {
    fn name(&self) -> &'static str {
        "judge"
    }

    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let cx_j = Arc::clone(&cx);
        let judge_fn = lua.create_async_function(move |lua, opts: Table| {
            let cx = Arc::clone(&cx_j);
            async move {
                let prompt_name: String = opts.get("prompt")?;
                let provider_alias: String = opts
                    .get::<Option<String>>("provider")?
                    .or_else(|| cx.provider_override.clone())
                    .or_else(|| cx.effective.providers.default.clone())
                    .unwrap_or_else(|| "ollama".into());

                // Enforce manifest provider allowlist
                if !cx.effective.providers.allow.is_empty()
                    && !cx.effective.providers.allow.contains(&provider_alias)
                    && provider_alias != "fixtures"
                    && cx.mode != RunMode::Test
                {
                    return Err(mlua::Error::RuntimeError(format!(
                        "provider `{provider_alias}` is not in allowed providers {:?}",
                        cx.effective.providers.allow
                    )));
                }

                // Enforce max_judge_calls limit
                cx.policy
                    .enforcer()
                    .check_judge_call()
                    .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;

                let tpl = cx.pkg.prompts.get(&prompt_name).ok_or_else(|| {
                    mlua::Error::RuntimeError(format!("unknown prompt `{prompt_name}`"))
                })?;

                // Policy check for judge.call
                let action = Action::JudgeCall {
                    provider: provider_alias.clone(),
                    prompt: prompt_name.clone(),
                };
                let verdict = cx.policy.evaluate(&action);
                cx.check_step(
                    "judge",
                    &format!(
                        "prompt={prompt_name} provider={provider_alias} verdict={}",
                        verdict.label()
                    ),
                )?;

                let mut span = cx.trace.start_span(
                    "lazyhand.judge",
                    BTreeMap::from([
                        ("prompt.name".into(), json!(prompt_name)),
                        ("prompt.file".into(), json!(tpl.path.as_str())),
                        ("prompt.hash".into(), json!(tpl.hash)),
                        ("provider.alias".into(), json!(provider_alias)),
                        ("verdict".into(), json!(verdict.label())),
                    ]),
                );

                let auth = cx
                    .policy
                    .authorize(
                        action,
                        &cx.run_id,
                        &format!("judge `{prompt_name}` via `{provider_alias}`"),
                    )
                    .await
                    .map_err(|e| {
                        span.set_status(SpanStatus::Error);
                        mlua::Error::RuntimeError(e.to_string())
                    })?;
                if let (Some(ch), Some(out)) = (&auth.channel_used, auth.approval_outcome) {
                    cx.record_approval_span("judge.call", ch, out.as_str(), auth.wait_ms);
                }

                // Resolve provider from registry
                let provider = cx.providers.get(&provider_alias).map_err(|e| {
                    span.set_status(SpanStatus::Error);
                    mlua::Error::RuntimeError(e.to_string())
                })?;

                // Optional runtime host limiting (`limits.limitRuntimeHosts: true`, section 3.9):
                // Applies only to network providers (NOT mock/fixture providers).
                if cx.policy.enforcer().limit_runtime_hosts() && provider.capabilities().uses_network
                {
                    if let Some(base_url) = provider.base_url() {
                        let host = extract_host_from_url(base_url).ok_or_else(|| {
                            span.set_status(SpanStatus::Error);
                            mlua::Error::RuntimeError(format!(
                                "cannot parse host from provider `{provider_alias}` base_url `{base_url}`"
                            ))
                        })?;
                        if let Err(limit_err) = cx.policy.enforcer().check_host(&host) {
                            span.set_attr("runtime_host_refused", json!(host));
                            span.set_status(SpanStatus::Error);
                            span.finish();
                            return Err(mlua::Error::RuntimeError(format!(
                                "provider `{provider_alias}` host `{host}` refused by limits.limitRuntimeHosts: {limit_err}"
                            )));
                        }
                    }
                }

                // Parse Lua `inputs` table, tracking SensitiveValue and manifest-tainted values
                let mut prompt_inputs: IndexMap<String, PromptInputValue> = IndexMap::new();
                if let Some(in_tbl) = opts.get::<Option<Table>>("inputs")? {
                    for pair in in_tbl.pairs::<String, LuaValue>() {
                        let (k, v) = pair?;
                        match v {
                            LuaValue::UserData(ud) => {
                                if let Ok(sv) = ud.borrow::<SensitiveValue>() {
                                    prompt_inputs.insert(
                                        k,
                                        PromptInputValue::sensitive(JsonValue::String(
                                            sv.0.clone(),
                                        )),
                                    );
                                } else {
                                    return Err(mlua::Error::RuntimeError(format!(
                                        "unsupported userdata in judge input `{k}`"
                                    )));
                                }
                            }
                            other => {
                                let jv: JsonValue = lua.from_value(other)?;
                                let tainted = jv
                                    .as_str()
                                    .is_some_and(|s| cx.sensitive_input_values.contains(s));
                                prompt_inputs.insert(
                                    k,
                                    PromptInputValue {
                                        value: jv,
                                        sensitive: tainted,
                                    },
                                );
                            }
                        }
                    }
                }

                // Render prompt (single pass, <input> markers, marker neutralization, size limits)
                let rendered = tpl.render(&prompt_inputs).map_err(|e| {
                    span.set_status(SpanStatus::Error);
                    mlua::Error::RuntimeError(e.to_string())
                })?;

                // Register every sensitive value with Redactor before sending or logging
                for sv in &rendered.sensitive_values {
                    cx.trace.redactor().register_sensitive(sv);
                }

                // Record sanitized input metadata on span (sensitive fields show `[sensitive]`)
                let input_names: Vec<&String> = rendered.sanitized_inputs.keys().collect();
                let input_sizes: BTreeMap<String, usize> = rendered
                    .sanitized_inputs
                    .iter()
                    .map(|(k, v)| (k.clone(), v.size_chars))
                    .collect();
                let mut sanitized_map = IndexMap::new();
                for (k, v) in &rendered.sanitized_inputs {
                    sanitized_map.insert(k.clone(), JsonValue::String(v.display.clone()));
                }
                span.set_attr("input.names", json!(input_names));
                span.set_attr("input.sizes", json!(input_sizes));
                span.set_attr("inputs", json!(sanitized_map));

                if let Some(m) = &cx.test_mocks {
                    m.calls.lock().unwrap().judge += 1;
                }

                let dec_req = DecisionRequest {
                    prompt_name: rendered.prompt_name.clone(),
                    prompt_hash: rendered.prompt_hash.clone(),
                    fixture_key_hash: rendered.fixture_key_hash.clone(),
                    state: JsonValue::String(rendered.text),
                    instructions: tpl.meta.instructions.clone(),
                    questions: tpl.meta.questions.clone(),
                    sanitized_inputs: sanitized_map,
                };

                let call_cx = CallContext {
                    cancel: cx.cancel.clone(),
                    redactor: cx.trace.redactor().clone(),
                };

                let resp = provider.decide(dec_req, &call_cx).await.map_err(|e| {
                    span.set_status(SpanStatus::Error);
                    mlua::Error::RuntimeError(cx.trace.redactor().redact(&e.to_string()))
                })?;

                span.set_attr("model", json!(resp.model));
                span.set_attr("answers", json!(resp.answers));
                if let Some(it) = resp.usage.input_tokens {
                    span.set_attr("usage.input_tokens", json!(it));
                }
                if let Some(ot) = resp.usage.output_tokens {
                    span.set_attr("usage.output_tokens", json!(ot));
                }
                span.finish();

                // Build Lua return table
                let out_tbl = lua.create_table()?;
                for (qname, ans) in resp.answers {
                    let a_tbl = lua.create_table()?;
                    match ans {
                        Answer::Noul { value, probability } => {
                            a_tbl.set("value", value)?;
                            if let Some(p) = probability {
                                a_tbl.set("probability", p)?;
                            }
                        }
                        Answer::Choice {
                            value,
                            probabilities,
                        } => {
                            a_tbl.set("value", cx.trace.redactor().redact(&value))?;
                            if let Some(probs) = probabilities {
                                a_tbl.set("probabilities", lua.to_value(&probs)?)?;
                            }
                        }
                        Answer::Score {
                            value,
                            probabilities,
                        } => {
                            a_tbl.set("value", value)?;
                            if let Some(probs) = probabilities {
                                a_tbl.set("probabilities", lua.to_value(&probs)?)?;
                            }
                        }
                        Answer::Refusal => {
                            a_tbl.set("refusal", true)?;
                        }
                    }
                    out_tbl.set(qname, a_tbl)?;
                }
                Ok(out_tbl)
            }
        })?;

        lua.globals().set("judge", judge_fn)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// permissions capability
// ---------------------------------------------------------------------------
pub struct PermissionsCapability;

impl Capability for PermissionsCapability {
    fn name(&self) -> &'static str {
        "permissions"
    }

    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let tbl = lua.create_table()?;
        let cx_p = Arc::clone(&cx);
        tbl.set(
            "request",
            lua.create_async_function(move |lua, opts: Table| {
                let cx = Arc::clone(&cx_p);
                async move {
                    let action_str: String = opts.get("action")?;
                    let reason: String = opts
                        .get::<Option<String>>("reason")?
                        .unwrap_or_else(|| format!("harness requested {action_str}"));
                    let details: JsonValue = match opts.get::<LuaValue>("details")? {
                        LuaValue::Nil => JsonValue::Null,
                        v => lua.from_value(v)?,
                    };

                    let action = match action_str.as_str() {
                        "fs.read" => {
                            let p: String = opts.get("path")?;
                            let resolved = cx
                                .policy
                                .resolver()
                                .resolve_path(&p)
                                .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                            Action::FsRead { path: resolved }
                        }
                        "fs.write" => {
                            let p: String = opts.get("path")?;
                            let resolved = cx
                                .policy
                                .resolver()
                                .resolve_path(&p)
                                .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                            Action::FsWrite { path: resolved }
                        }
                        "shell.run" => {
                            let prog: String = opts.get("program")?;
                            let args: Vec<String> = opts
                                .get::<Option<Vec<String>>>("args")?
                                .unwrap_or_default();
                            let cwd_raw: String = opts
                                .get::<Option<String>>("cwd")?
                                .unwrap_or_else(|| "./".into());
                            let resolved_prog = cx
                                .policy
                                .resolver()
                                .resolve_program(&prog)
                                .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                            let resolved_cwd = cx
                                .policy
                                .resolver()
                                .resolve_path(&cwd_raw)
                                .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                            Action::ShellRun {
                                program: resolved_prog,
                                program_name: prog,
                                args,
                                cwd: resolved_cwd,
                            }
                        }
                        "http.request" => {
                            let method: String = opts
                                .get::<Option<String>>("method")?
                                .unwrap_or_else(|| "GET".into());
                            let url: String = opts.get("url")?;
                            let host = extract_host_from_url(&url).unwrap_or_default();
                            Action::HttpRequest { method, url, host }
                        }
                        "judge.call" => {
                            let provider: String = opts.get("provider")?;
                            let prompt: String = opts
                                .get::<Option<String>>("prompt")?
                                .unwrap_or_default();
                            Action::JudgeCall { provider, prompt }
                        }
                        "secret.use" => {
                            let name: String = opts.get("name")?;
                            Action::SecretUse { name }
                        }
                        other => {
                            let name: String = opts
                                .get::<Option<String>>("name")?
                                .unwrap_or_else(|| other.to_string());
                            Action::Custom {
                                name,
                                details: details.clone(),
                            }
                        }
                    };

                    cx.check_step(
                        "permissions.request",
                        &format!("action={} target={}", action.kind(), action.target_summary()),
                    )?;

                    if let Some(m) = &cx.test_mocks {
                        m.calls.lock().unwrap().approvals += 1;
                    }

                    let (outcome, auth) = cx
                        .policy
                        .request(
                            PermissionRequest {
                                action: action.clone(),
                                reason,
                                details,
                            },
                            &cx.run_id,
                        )
                        .await;

                    if let Some(ch) = &auth.channel_used {
                        cx.record_approval_span(
                            &action.kind().to_string(),
                            ch,
                            outcome.as_str(),
                            auth.wait_ms,
                        );
                    }

                    let res = lua.create_table()?;
                    res.set("status", outcome.as_str())?;
                    Ok(res)
                }
            })?,
        )?;

        lua.globals().set("permissions", tbl)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// secrets capability (opaque handles only; Lua never sees secret values)
// ---------------------------------------------------------------------------
pub struct SecretsCapability;

impl Capability for SecretsCapability {
    fn name(&self) -> &'static str {
        "secrets"
    }

    fn register(&self, lua: &Lua, _cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let tbl = lua.create_table()?;
        tbl.set(
            "ref",
            lua.create_function(|_, name: String| Ok(SecretHandle(SecretRef::raw(SecretName::new(name)))))?,
        )?;
        tbl.set(
            "bearer",
            lua.create_function(|_, ud: AnyUserData| {
                let inner = ud.borrow::<SecretHandle>()?;
                Ok(SecretHandle(SecretRef::bearer(inner.0.name.clone())))
            })?,
        )?;
        lua.globals().set("secrets", tbl)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// log + sensitive() capability
// ---------------------------------------------------------------------------
pub struct LogCapability;

impl Capability for LogCapability {
    fn name(&self) -> &'static str {
        "log"
    }

    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let tbl = lua.create_table()?;

        for level in ["info", "warn", "error", "debug"] {
            let cx_l = Arc::clone(&cx);
            let lvl = level.to_string();
            tbl.set(
                level,
                lua.create_function(move |lua, (msg, fields_opt): (String, Option<Table>)| {
                    let mut fields_map = BTreeMap::new();
                    if let Some(ftbl) = fields_opt {
                        for pair in ftbl.pairs::<String, LuaValue>() {
                            let (k, v) = pair?;
                            match v {
                                LuaValue::UserData(ud) => {
                                    if let Ok(sv) = ud.borrow::<SensitiveValue>() {
                                        cx_l.trace.redactor().register_sensitive(&sv.0);
                                        fields_map.insert(
                                            k,
                                            json!({
                                                "value": "[sensitive]",
                                                "size_chars": sv.0.chars().count(),
                                            }),
                                        );
                                    } else if ud.borrow::<SecretHandle>().is_ok() {
                                        fields_map.insert(k, json!("[redacted]"));
                                    } else {
                                        fields_map.insert(k, json!("[userdata]"));
                                    }
                                }
                                other => {
                                    let jv: JsonValue = lua.from_value(other)?;
                                    fields_map.insert(k, jv);
                                }
                            }
                        }
                    }
                    cx_l.trace.record_event(lvl.clone(), msg, fields_map);
                    Ok(())
                })?,
            )?;
        }

        lua.globals().set("log", tbl)?;

        // Global `sensitive(val)` helper
        let cx_sens = Arc::clone(&cx);
        let sens_fn = lua.create_function(move |_, val: LuaValue| {
            let raw = match val {
                LuaValue::String(s) => s.to_str()?.to_string(),
                LuaValue::Integer(n) => n.to_string(),
                LuaValue::Number(n) => n.to_string(),
                LuaValue::Boolean(b) => b.to_string(),
                LuaValue::UserData(ud) => {
                    if let Ok(sv) = ud.borrow::<SensitiveValue>() {
                        sv.0.clone()
                    } else {
                        "[userdata]".into()
                    }
                }
                _ => String::new(),
            };
            cx_sens.trace.redactor().register_sensitive(&raw);
            Ok(SensitiveValue(raw))
        })?;
        lua.globals().set("sensitive", sens_fn)?;

        Ok(())
    }
}

// ---------------------------------------------------------------------------
// check capability
// ---------------------------------------------------------------------------
pub struct CheckCapability;

impl Capability for CheckCapability {
    fn name(&self) -> &'static str {
        "check"
    }

    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let tbl = lua.create_table()?;
        let cx_c = Arc::clone(&cx);
        tbl.set(
            "record",
            lua.create_function(
                move |lua, (name, passed, details_opt): (String, bool, Option<LuaValue>)| {
                    let details = match details_opt {
                        Some(v) => lua.from_value(v)?,
                        None => JsonValue::Null,
                    };
                    cx_c.checks.lock().unwrap().push(CheckRecord {
                        name: name.clone(),
                        passed,
                        details: details.clone(),
                    });
                    cx_c.trace.record_event(
                        if passed { "info" } else { "warn" },
                        format!("check `{name}`: {}", if passed { "PASS" } else { "FAIL" }),
                        BTreeMap::from([
                            ("check.name".into(), json!(name)),
                            ("check.passed".into(), json!(passed)),
                            ("details".into(), details),
                        ]),
                    );
                    Ok(())
                },
            )?,
        )?;
        lua.globals().set("check", tbl)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// step(name, fn) capability
// ---------------------------------------------------------------------------
pub struct StepCapability;

impl Capability for StepCapability {
    fn name(&self) -> &'static str {
        "step"
    }

    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let cx_st = Arc::clone(&cx);
        let step_fn = lua.create_async_function(move |_, (name, func): (String, mlua::Function)| {
            let cx = Arc::clone(&cx_st);
            async move {
                let mut span = cx.trace.start_span(
                    "lazyhand.step",
                    BTreeMap::from([("step.name".into(), json!(name))]),
                );
                let res = func.call_async::<mlua::MultiValue>(()).await;
                if res.is_err() {
                    span.set_status(SpanStatus::Error);
                }
                span.finish();
                res
            }
        })?;
        lua.globals().set("step", step_fn)?;
        Ok(())
    }
}

#[allow(dead_code)]
fn _unused_imports_guard(_: ActionKind, _: PathBuf) {}
