use std::collections::BTreeMap;
use std::sync::Arc;

use lazyhand_format::resolve_draft_file;
use lazyhand_policy::Action;
use lazyhand_telemetry::SpanStatus;
use mlua::Lua;
use serde_json::json;

use crate::capabilities::{CapSpec, Capability, CapabilityCx};
use crate::engine::RunMode;

pub(super) struct DraftsCapability;

impl Capability for DraftsCapability {
    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let tbl = lua.create_table()?;
        let cx_w = Arc::clone(&cx);
        tbl.set(
            "write",
            lua.create_async_function(
                move |_, (name, path, content): (String, String, String)| {
                    let cx = Arc::clone(&cx_w);
                    async move { write_draft(&cx, &name, &path, &content).await }
                },
            )?,
        )?;
        lua.globals().set("drafts", tbl)
    }
}

async fn write_draft(
    cx: &CapabilityCx,
    name: &str,
    rel: &str,
    content: &str,
) -> mlua::Result<bool> {
    let workspace = cx.workspace.as_ref().ok_or_else(|| {
        mlua::Error::RuntimeError("drafts.write requires a workspace (lazyhand.toml)".into())
    })?;
    let resolved = resolve_draft_file(workspace, name, rel).map_err(mlua::Error::RuntimeError)?;
    let mut span = cx
        .open_capability(
            Action::DraftsWrite {
                name: name.to_string(),
                rel: rel.to_string(),
                path: resolved.clone(),
            },
            CapSpec {
                span_name: "lazyhand.capability",
                step_label: "drafts.write",
                step_detail: format!("_drafts/{name}/{rel}"),
                reason: format!("write draft `_drafts/{name}/{rel}`"),
                attributes: BTreeMap::from([
                    ("capability".into(), json!("drafts")),
                    ("action.kind".into(), json!("drafts.write")),
                    ("target".into(), json!(format!("_drafts/{name}/{rel}"))),
                    ("bytes".into(), json!(content.len())),
                ]),
            },
        )
        .await?
        .span;

    if cx.mode == RunMode::DryRun {
        span.set_attr("dry_run", json!(true));
        cx.trace.record_event(
            "info",
            format!("[dry-run] stubbed drafts.write _drafts/{name}/{rel}"),
            BTreeMap::new(),
        );
        span.finish();
        return Ok(true);
    }

    if let Some(parent) = resolved.parent() {
        tokio::fs::create_dir_all(parent).await.map_err(|err| {
            span.set_status(SpanStatus::Error);
            mlua::Error::RuntimeError(format!("drafts.write failed creating parent dir: {err}"))
        })?;
    }
    tokio::fs::write(&resolved, content.as_bytes())
        .await
        .map_err(|err| {
            span.set_status(SpanStatus::Error);
            mlua::Error::RuntimeError(format!(
                "drafts.write(`_drafts/{name}/{rel}`) failed: {err}"
            ))
        })?;
    span.finish();
    Ok(true)
}
