use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use lazyhand_policy::{AccessMode, Action};
use lazyhand_telemetry::{ActiveSpan, SpanStatus};
use mlua::{Lua, LuaSerdeExt};
use serde_json::json;

use crate::capabilities::{Capability, CapabilityCx};
use crate::engine::RunMode;

pub(super) struct FsCapability;

async fn authorize_fs_path(
    cx: &CapabilityCx,
    raw_path: &str,
    mode: AccessMode,
    reason: &str,
) -> mlua::Result<(PathBuf, Option<ActiveSpan>)> {
    let resolved = cx
        .policy
        .resolver()
        .resolve_path(raw_path)
        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
    let (action, kind_str) = match mode {
        AccessMode::Read => (
            Action::FsRead {
                path: resolved.clone(),
            },
            "fs.read",
        ),
        AccessMode::Write => (
            Action::FsWrite {
                path: resolved.clone(),
            },
            "fs.write",
        ),
    };
    let verdict = cx.policy.evaluate(&action);
    cx.check_step(
        kind_str,
        &format!("path={} verdict={}", resolved.display(), verdict.label()),
    )?;

    let mut span = cx.trace.start_span(
        "lazyhand.capability",
        BTreeMap::from([
            ("capability".into(), json!("fs")),
            ("action.kind".into(), json!(kind_str)),
            ("target".into(), json!(resolved.display().to_string())),
            ("verdict".into(), json!(verdict.label())),
        ]),
    );

    let auth = cx
        .policy
        .authorize(action, &cx.run_id, reason)
        .await
        .map_err(|e| {
            span.set_status(SpanStatus::Error);
            mlua::Error::RuntimeError(e.to_string())
        })?;
    if let (Some(ch), Some(out)) = (&auth.channel_used, auth.approval_outcome) {
        cx.record_approval_span(kind_str, ch, out.as_str(), auth.wait_ms);
    }

    cx.policy
        .check_path_limit(&resolved, mode, auth.approved_by_channel)
        .map_err(|e| {
            span.set_status(SpanStatus::Error);
            mlua::Error::RuntimeError(e.to_string())
        })?;

    Ok((resolved, Some(span)))
}

impl Capability for FsCapability {
    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let tbl = lua.create_table()?;

        let cx_r = Arc::clone(&cx);
        tbl.set(
            "read",
            lua.create_async_function(move |_, path: String| {
                let cx = Arc::clone(&cx_r);
                async move {
                    let (resolved, span) = authorize_fs_path(
                        &cx,
                        &path,
                        AccessMode::Read,
                        &format!("read file `{path}`"),
                    )
                    .await?;
                    let mut span = span.unwrap();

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
                    span.finish();
                    Ok(String::from_utf8_lossy(&bytes).to_string())
                }
            })?,
        )?;

        let cx_w = Arc::clone(&cx);
        tbl.set(
            "write",
            lua.create_async_function(move |_, (path, content): (String, String)| {
                let cx = Arc::clone(&cx_w);
                async move {
                    let (resolved, span) = authorize_fs_path(
                        &cx,
                        &path,
                        AccessMode::Write,
                        &format!("write file `{path}`"),
                    )
                    .await?;
                    let mut span = span.unwrap();
                    span.set_attr("bytes", json!(content.len()));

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

        let cx_l = Arc::clone(&cx);
        tbl.set(
            "list",
            lua.create_async_function(move |lua, path: String| {
                let cx = Arc::clone(&cx_l);
                async move {
                    let (resolved, _span) = authorize_fs_path(
                        &cx,
                        &path,
                        AccessMode::Read,
                        &format!("list directory `{path}`"),
                    )
                    .await?;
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

        let cx_e = Arc::clone(&cx);
        tbl.set(
            "exists",
            lua.create_async_function(move |_, path: String| {
                let cx = Arc::clone(&cx_e);
                async move {
                    let (resolved, _span) = authorize_fs_path(
                        &cx,
                        &path,
                        AccessMode::Read,
                        &format!("check exists `{path}`"),
                    )
                    .await?;
                    Ok(resolved.exists())
                }
            })?,
        )?;

        lua.globals().set("fs", tbl)?;
        Ok(())
    }
}
