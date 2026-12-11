use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use lazyhand_policy::Action;
use lazyhand_secrets::SecretRef;
use lazyhand_telemetry::SpanStatus;
use mlua::{Lua, Table, Value as LuaValue};
use serde_json::json;
use tokio::io::AsyncReadExt;

use crate::capabilities::{Capability, CapabilityCx, SecretHandle};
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
                    let args: Vec<String> = opts
                        .get::<Option<Vec<String>>>("args")?
                        .unwrap_or_default();
                    let cwd_raw: String = opts
                        .get::<Option<String>>("cwd")?
                        .unwrap_or_else(|| "./".into());
                    let timeout_opt = parse_timeout(&opts)?;
                    let ExtractedEnv {
                        plain: plain_env,
                        secrets: secret_env,
                    } = extract_env(&opts)?;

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

                    if cx.mode == RunMode::Test
                        && let Some(m) = &cx.test_mocks {
                            m.calls.lock().unwrap().shell += 1;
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

                    // Preserve the pre-canonicalization PATH entry (e.g. `.../bin/cargo` symlink to
                    // `rustup`) so multicall binaries receive the expected argv[0].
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

fn parse_timeout(opts: &Table) -> mlua::Result<Option<Duration>> {
    match opts.get::<LuaValue>("timeout")? {
        LuaValue::Nil => Ok(None),
        LuaValue::Integer(secs) => Ok(Some(Duration::from_secs(secs.max(0) as u64))),
        LuaValue::Number(secs) => Ok(Some(Duration::from_secs_f64(secs.max(0.0)))),
        LuaValue::String(s) => {
            let st = s.to_str()?;
            let dur = humantime::parse_duration(&st)
                .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
            Ok(Some(dur))
        }
        _ => Ok(None),
    }
}

struct ExtractedEnv {
    plain: Vec<(String, String)>,
    secrets: Vec<(String, SecretRef)>,
}

fn extract_env(opts: &Table) -> mlua::Result<ExtractedEnv> {
    let mut plain = Vec::new();
    let mut secrets = Vec::new();
    if let Some(env_tbl) = opts.get::<Option<Table>>("env")? {
        for pair in env_tbl.pairs::<String, LuaValue>() {
            let (k, v) = pair?;
            match v {
                LuaValue::String(s) => plain.push((k, s.to_str()?.to_string())),
                LuaValue::UserData(ud) => {
                    if let Ok(sh) = ud.borrow::<SecretHandle>() {
                        secrets.push((k, sh.0.clone()));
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
    Ok(ExtractedEnv { plain, secrets })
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
