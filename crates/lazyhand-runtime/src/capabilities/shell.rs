use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use lazyhand_policy::Action;
use lazyhand_telemetry::SpanStatus;
use mlua::{Lua, Table, Value as LuaValue};
use serde_json::json;
use tokio::io::AsyncReadExt;

use crate::capabilities::{
    CapSpec, Capability, CapabilityCx, KvWithSecrets, extract_kv_with_secrets,
};
use crate::engine::RunMode;

pub(super) struct ShellCapability;

impl Capability for ShellCapability {
    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let tbl = lua.create_table()?;
        let cx_s = Arc::clone(&cx);
        tbl.set(
            "run",
            lua.create_async_function(move |lua, opts: Table| {
                let cx = Arc::clone(&cx_s);
                async move {
                    let program_raw: String = opts.get("program")?;
                    let args: Vec<String> =
                        opts.get::<Option<Vec<String>>>("args")?.unwrap_or_default();
                    let cwd_raw: String = opts
                        .get::<Option<String>>("cwd")?
                        .unwrap_or_else(|| "./".into());
                    let timeout_opt = parse_timeout(&opts)?;
                    let KvWithSecrets {
                        plain: plain_env,
                        secrets: secret_env,
                    } = extract_kv_with_secrets(&opts, "env")?;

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
                    let opened = cx
                        .open_capability(
                            action,
                            CapSpec {
                                span_name: "lazyhand.capability",
                                step_label: "shell.run",
                                step_detail: format!(
                                    "program={} args={:?} cwd={}",
                                    resolved_prog.display(),
                                    args,
                                    resolved_cwd.display()
                                ),
                                reason: format!("run `{program_raw}` {:?} in `{cwd_raw}`", args),
                                attributes: BTreeMap::from([
                                    ("capability".into(), json!("shell")),
                                    ("action.kind".into(), json!("shell.run")),
                                    ("target".into(), json!(resolved_prog.display().to_string())),
                                    ("args".into(), json!(args)),
                                    ("cwd".into(), json!(resolved_cwd.display().to_string())),
                                ]),
                            },
                        )
                        .await?;
                    let mut span = opened.span;

                    if cx.mode == RunMode::Test
                        && let Some(m) = &cx.test_mocks
                    {
                        m.calls.lock().unwrap().shell += 1;
                        m.record(
                            cx.trace.redactor(),
                            crate::capabilities::CallRecord {
                                capability: "shell".into(),
                                target: Some(program_raw.clone()),
                                args: Some(json!(args)),
                                ..Default::default()
                            },
                        );
                        if let Some(stub) = m.match_shell(&program_raw, &args) {
                            span.set_attr("exit_code", json!(stub.exit_code));
                            span.set_attr("mocked", json!(true));
                            span.finish();
                            return shell_result_table(
                                &lua,
                                stub.exit_code,
                                stub.stdout,
                                stub.stderr,
                            );
                        }
                        if !m.allows_real("shell") {
                            span.set_status(SpanStatus::Error);
                            return Err(mlua::Error::RuntimeError(format!(
                                "no shell mock for `{program_raw}`"
                            )));
                        }
                    }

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
                        return shell_result_table(&lua, stub.exit_code, stub.stdout, stub.stderr);
                    }

                    if let Err(msg) = validate_cwd(&resolved_cwd) {
                        span.set_status(SpanStatus::Error);
                        return Err(mlua::Error::RuntimeError(msg));
                    }

                    let resolved_secret_env = cx.resolve_secret_kv(secret_env, "shell env").await?;

                    // Preserve the pre-canonicalization PATH entry (e.g. `.../bin/cargo` symlink to
                    // `rustup`) so multicall binaries receive the expected argv[0].
                    let exec_path = if program_raw.contains('/') || program_raw.contains('\\') {
                        resolved_prog.clone()
                    } else {
                        which::which(&program_raw).unwrap_or_else(|_| resolved_prog.clone())
                    };
                    let mut cmd = if crate::process::isolation::is_restricted(cx.as_ref()) {
                        let req = crate::process::isolation::ShellIsolationRequest {
                            exec_path: &exec_path,
                            resolved_program: &resolved_prog,
                            args: &args,
                            cwd: &resolved_cwd,
                            run_dir: crate::process::isolation::restricted_run_dir(cx.as_ref()),
                            pkg_root: cx.pkg.root.as_std_path(),
                            workspace_root: cx.workspace.as_ref().map(|w| w.root.as_std_path()),
                            protected_roots: &cx.protected_roots,
                            limits: &cx.effective.limits,
                            resolver: cx.policy.resolver(),
                            plain_env: &plain_env,
                            secret_env: &resolved_secret_env,
                        };
                        crate::process::isolation::build_restricted_shell_command(&req).map_err(
                            |msg| {
                                span.set_status(SpanStatus::Error);
                                mlua::Error::RuntimeError(msg)
                            },
                        )?
                    } else {
                        let mut cmd = tokio::process::Command::new(&exec_path);
                        cmd.args(&args)
                            .current_dir(&resolved_cwd)
                            .stdin(Stdio::null())
                            .stdout(Stdio::piped())
                            .stderr(Stdio::piped())
                            .kill_on_drop(true);
                        crate::process::isolate_process_group(&mut cmd);
                        cmd.envs(plain_env);
                        cmd.envs(resolved_secret_env);
                        cmd
                    };

                    let mut child = cmd.spawn().map_err(|e| {
                        span.set_status(SpanStatus::Error);
                        mlua::Error::RuntimeError(format!(
                            "failed to spawn `{}` in `{}`: {e}",
                            resolved_prog.display(),
                            resolved_cwd.display()
                        ))
                    })?;
                    let mut group = crate::process::ProcessGroupGuard::arm(&child);

                    let max_bytes = cx.policy.enforcer().max_output_bytes() as usize;
                    let read_stdout = spawn_bounded_reader(child.stdout.take(), max_bytes);
                    let read_stderr = spawn_bounded_reader(child.stderr.take(), max_bytes);

                    let wait_res = tokio::select! {
                        _ = cx.cancel.cancelled() => {
                            crate::process::terminate_child(&mut child).await;
                            group.disarm();
                            span.set_status(SpanStatus::Cancelled);
                            return Err(mlua::Error::RuntimeError("shell.run cancelled".into()));
                        }
                        _ = async {
                            match timeout_opt {
                                Some(dur) => tokio::time::sleep(dur).await,
                                None => std::future::pending::<()>().await,
                            }
                        } => {
                            crate::process::terminate_child(&mut child).await;
                            group.disarm();
                            span.set_status(SpanStatus::Error);
                            return Err(mlua::Error::RuntimeError(format!(
                                "shell.run timed out after {:?}",
                                timeout_opt.unwrap()
                            )));
                        }
                        st = child.wait() => st,
                    };

                    let status = wait_res.map_err(|e| {
                        span.set_status(SpanStatus::Error);
                        mlua::Error::RuntimeError(format!("shell.run wait failed: {e}"))
                    })?;

                    let mut out_bytes = read_stdout.await.unwrap_or_default();
                    let mut err_bytes = read_stderr.await.unwrap_or_default();
                    out_bytes.truncate(max_bytes);
                    err_bytes.truncate(max_bytes);

                    let stdout = cx
                        .trace
                        .redactor()
                        .redact(&String::from_utf8_lossy(&out_bytes));
                    let stderr = cx
                        .trace
                        .redactor()
                        .redact(&String::from_utf8_lossy(&err_bytes));
                    let exit_code = status.code().unwrap_or(-1);
                    if status.success() {
                        group.disarm();
                    }

                    span.set_attr("exit_code", json!(exit_code));
                    span.finish();

                    shell_result_table(&lua, exit_code, stdout, stderr)
                }
            })?,
        )?;

        lua.globals().set("shell", tbl)?;
        Ok(())
    }
}

fn spawn_bounded_reader<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
    mut pipe: Option<R>,
    max_bytes: usize,
) -> tokio::task::JoinHandle<Vec<u8>> {
    tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut p) = pipe {
            let _ = p.take(max_bytes as u64 + 1).read_to_end(&mut buf).await;
        }
        buf
    })
}

fn validate_cwd(cwd: &Path) -> Result<(), String> {
    if cwd.is_dir() {
        Ok(())
    } else if cwd.exists() {
        Err(format!(
            "working directory '{}' is not a directory",
            cwd.display()
        ))
    } else {
        Err(format!(
            "working directory '{}' does not exist",
            cwd.display()
        ))
    }
}

fn parse_timeout(opts: &Table) -> mlua::Result<Option<Duration>> {
    match opts.get::<LuaValue>("timeout")? {
        LuaValue::Nil => Ok(None),
        LuaValue::Integer(secs) => Ok(Some(Duration::from_secs(secs.max(0) as u64))),
        LuaValue::Number(secs) => Ok(Some(Duration::from_secs_f64(secs.max(0.0)))),
        LuaValue::String(s) => {
            let dur = humantime::parse_duration(&s.to_str()?)
                .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
            Ok(Some(dur))
        }
        _ => Ok(None),
    }
}

fn shell_result_table(
    lua: &Lua,
    exit_code: i32,
    stdout: String,
    stderr: String,
) -> mlua::Result<Table> {
    let res = lua.create_table()?;
    res.set("exit_code", exit_code)?;
    res.set("stdout", stdout)?;
    res.set("stderr", stderr)?;
    Ok(res)
}
