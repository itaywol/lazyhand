use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use camino::Utf8Path;
use lazyhand_format::{
    DiagnosticLevel, WorkflowPackage, resolve_draft_file, validate_workflow_name,
};
use lazyhand_policy::Action;
use lazyhand_secrets::MapSecretProvider;
use lazyhand_telemetry::{SpanStatus, redact_json_value};
use mlua::{Lua, LuaSerdeExt};
use serde_json::{Value as JsonValue, json};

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

        let cx_c = Arc::clone(&cx);
        tbl.set(
            "check",
            lua.create_async_function(move |lua, name: String| {
                let cx = Arc::clone(&cx_c);
                async move {
                    let value = check_draft(&cx, &name).await?;
                    lua.to_value(&value)
                }
            })?,
        )?;

        let cx_t = Arc::clone(&cx);
        tbl.set(
            "test",
            lua.create_async_function(move |lua, name: String| {
                let cx = Arc::clone(&cx_t);
                async move {
                    let value = test_draft(&cx, &name).await?;
                    lua.to_value(&value)
                }
            })?,
        )?;

        lua.globals().set("drafts", tbl)
    }
}

fn resolve_draft_dir(cx: &CapabilityCx, method: &str, name: &str) -> mlua::Result<PathBuf> {
    let workspace = cx
        .require_draft_workspace(&format!("drafts.{method}"))
        .map_err(mlua::Error::RuntimeError)?;
    validate_workflow_name(name).map_err(mlua::Error::RuntimeError)?;
    if let Some(session) = &cx.authoring_session
        && !session.owns(name)
    {
        return Err(mlua::Error::RuntimeError(format!(
            "drafts.{method}: draft `{name}` is not owned by this authoring session"
        )));
    }
    workspace
        .inspect_draft(name)
        .map_err(|err| mlua::Error::RuntimeError(format!("drafts.{method}: {err}")))?;
    let dir = workspace.draft_dir(name);
    if !dir.starts_with(workspace.drafts_dir()) {
        return Err(mlua::Error::RuntimeError(format!(
            "drafts.{method} path escapes `_drafts/`"
        )));
    }
    Ok(dir)
}

async fn write_draft(
    cx: &CapabilityCx,
    name: &str,
    rel: &str,
    content: &str,
) -> mlua::Result<bool> {
    let workspace = cx
        .require_draft_workspace("drafts.write")
        .map_err(mlua::Error::RuntimeError)?;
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

    if let Some(session) = &cx.authoring_session {
        session.prepare_write(name).map_err(|err| {
            span.set_status(SpanStatus::Error);
            mlua::Error::RuntimeError(format!("drafts.write: {err}"))
        })?;
    }

    let resolved = resolve_draft_file(workspace, name, rel).map_err(|err| {
        span.set_status(SpanStatus::Error);
        mlua::Error::RuntimeError(err)
    })?;
    if let Some(parent) = resolved.parent() {
        tokio::fs::create_dir_all(parent).await.map_err(|err| {
            span.set_status(SpanStatus::Error);
            mlua::Error::RuntimeError(format!("drafts.write failed creating parent dir: {err}"))
        })?;
    }
    let resolved = resolve_draft_file(workspace, name, rel).map_err(|err| {
        span.set_status(SpanStatus::Error);
        mlua::Error::RuntimeError(err)
    })?;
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

async fn check_draft(cx: &CapabilityCx, name: &str) -> mlua::Result<JsonValue> {
    let draft_dir = if cx.mode == RunMode::Test
        && cx
            .test_mocks
            .as_ref()
            .is_some_and(|m| !m.drafts.lock().unwrap().check.is_empty())
    {
        validate_workflow_name(name).map_err(mlua::Error::RuntimeError)?;
        PathBuf::from(format!("_drafts/{name}"))
    } else {
        resolve_draft_dir(cx, "check", name)?
    };

    let mut span = cx
        .open_capability(
            Action::DraftsCheck {
                name: name.to_string(),
                path: draft_dir.clone(),
            },
            CapSpec {
                span_name: "lazyhand.capability",
                step_label: "drafts.check",
                step_detail: format!("_drafts/{name}"),
                reason: format!("check draft `_drafts/{name}`"),
                attributes: BTreeMap::from([
                    ("capability".into(), json!("drafts")),
                    ("action.kind".into(), json!("drafts.check")),
                    ("target".into(), json!(format!("_drafts/{name}"))),
                ]),
            },
        )
        .await?
        .span;

    if cx.mode == RunMode::Test
        && let Some(mocked) = cx.test_mocks.as_ref().and_then(|m| m.next_drafts_check())
    {
        span.set_attr("mocked", json!(true));
        span.finish();
        return Ok(redact_json_value(cx.trace.redactor(), mocked));
    }

    if cx.mode == RunMode::DryRun {
        span.set_attr("dry_run", json!(true));
        span.finish();
        return Ok(json!({ "ok": true, "loadable": true, "errors": [], "warnings": [] }));
    }

    if let Some(session) = &cx.authoring_session
        && !session.owns(name)
    {
        span.set_status(SpanStatus::Error);
        span.finish();
        return Err(mlua::Error::RuntimeError(format!(
            "drafts.check: draft `{name}` is not owned by this authoring session"
        )));
    }
    if let Some(workspace) = cx.draft_workspace()
        && let Err(err) = workspace.inspect_draft(name)
    {
        span.set_status(SpanStatus::Error);
        span.finish();
        return Err(mlua::Error::RuntimeError(format!("drafts.check: {err}")));
    }

    let mut value = run_draft_check(name, &draft_dir);
    if cx.authoring_session.is_some() {
        value["files"] =
            json!(crate::authoring::source_files(&draft_dir).map_err(mlua::Error::RuntimeError)?);
    }
    let ok = value["ok"].as_bool().unwrap_or(false);
    span.set_attr("ok", json!(ok));
    if !ok {
        span.set_status(SpanStatus::Error);
    }
    span.finish();
    Ok(redact_json_value(cx.trace.redactor(), value))
}

fn run_draft_check(name: &str, draft_dir: &std::path::Path) -> JsonValue {
    let Some(utf8) = Utf8Path::from_path(draft_dir) else {
        return json!({
            "ok": false,
            "loadable": false,
            "errors": [format!("draft path `{}` is not valid UTF-8", draft_dir.display())],
            "warnings": [],
        });
    };

    let pkg = match WorkflowPackage::load(utf8) {
        Ok(pkg) => pkg,
        Err(err) => {
            return json!({
                "ok": false,
                "loadable": false,
                "errors": [err.to_string()],
                "warnings": [],
            });
        }
    };

    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut has_syntax_error = false;
    if pkg.manifest.name != name {
        errors.push(format!(
            "manifest `name` (`{}`) does not match draft slug (`{name}`); set `name: {name}` in manifest.yaml",
            pkg.manifest.name
        ));
    }
    for diag in crate::check_package(&pkg) {
        if diag.code == "lua.syntax_error" {
            has_syntax_error = true;
        }
        match diag.level {
            DiagnosticLevel::Error => errors.push(diag.to_string()),
            DiagnosticLevel::Warning => warnings.push(diag.to_string()),
        }
    }

    json!({
        "ok": errors.is_empty(),
        "loadable": !has_syntax_error,
        "errors": errors,
        "warnings": warnings,
    })
}

async fn test_draft(cx: &CapabilityCx, name: &str) -> mlua::Result<JsonValue> {
    let draft_dir = if cx.mode == RunMode::Test
        && cx
            .test_mocks
            .as_ref()
            .is_some_and(|m| !m.drafts.lock().unwrap().test.is_empty())
    {
        validate_workflow_name(name).map_err(mlua::Error::RuntimeError)?;
        PathBuf::from(format!("_drafts/{name}"))
    } else {
        resolve_draft_dir(cx, "test", name)?
    };

    let mut span = cx
        .open_capability(
            Action::DraftsTest {
                name: name.to_string(),
                path: draft_dir.clone(),
            },
            CapSpec {
                span_name: "lazyhand.capability",
                step_label: "drafts.test",
                step_detail: format!("_drafts/{name}"),
                reason: format!("test draft `_drafts/{name}`"),
                attributes: BTreeMap::from([
                    ("capability".into(), json!("drafts")),
                    ("action.kind".into(), json!("drafts.test")),
                    ("target".into(), json!(format!("_drafts/{name}"))),
                ]),
            },
        )
        .await?
        .span;

    if cx.mode == RunMode::Test
        && let Some(mocked) = cx.test_mocks.as_ref().and_then(|m| m.next_drafts_test())
    {
        span.set_attr("mocked", json!(true));
        span.finish();
        return Ok(redact_json_value(cx.trace.redactor(), mocked));
    }

    if cx.mode == RunMode::DryRun {
        span.set_attr("dry_run", json!(true));
        span.finish();
        return Ok(json!({ "ok": true, "passed": 0, "failed": 0, "cases": [], "error": null }));
    }

    if let Some(session) = &cx.authoring_session
        && !session.owns(name)
    {
        span.set_status(SpanStatus::Error);
        span.finish();
        return Err(mlua::Error::RuntimeError(format!(
            "drafts.test: draft `{name}` is not owned by this authoring session"
        )));
    }
    if let Some(workspace) = cx.draft_workspace()
        && let Err(err) = workspace.inspect_draft(name)
    {
        span.set_status(SpanStatus::Error);
        span.finish();
        return Err(mlua::Error::RuntimeError(format!("drafts.test: {err}")));
    }

    let Some(utf8) = Utf8Path::from_path(&draft_dir) else {
        span.set_status(SpanStatus::Error);
        span.finish();
        return Ok(json!({
            "ok": false,
            "passed": 0,
            "failed": 0,
            "cases": [],
            "error": format!("draft path `{}` is not valid UTF-8", draft_dir.display()),
        }));
    };

    let pkg = match WorkflowPackage::load(utf8) {
        Ok(pkg) => pkg,
        Err(err) => {
            span.set_status(SpanStatus::Error);
            span.finish();
            return Ok(json!({
                "ok": false,
                "passed": 0,
                "failed": 0,
                "cases": [],
                "error": err.to_string(),
            }));
        }
    };

    let value = match Box::pin(crate::run_lua_tests(
        &pkg,
        Arc::new(MapSecretProvider::new()),
    ))
    .await
    {
        Ok(suite) => json!({
            "ok": suite.all_passed() && !suite.cases.is_empty(),
            "passed": suite.passed_count(),
            "failed": suite.failed_count(),
            "cases": suite.cases,
            "error": null,
        }),
        Err(err) => json!({
            "ok": false,
            "passed": 0,
            "failed": 0,
            "cases": [],
            "error": format_test_error(&err.to_string()),
        }),
    };

    let ok = value["ok"].as_bool().unwrap_or(false);
    span.set_attr("ok", json!(ok));
    if !ok {
        span.set_status(SpanStatus::Error);
    }
    span.finish();
    Ok(redact_json_value(cx.trace.redactor(), value))
}

fn format_test_error(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("global 'test'")
        || lower.contains("global 'assert'")
        || lower.contains("field 'equal'")
    {
        format!(
            "{raw} — fix: use `local t = require(\"lazyhand.test\")`, `t.test(name, fn)`, `t.run(inputs)`, and `t.expect(actual):equals(expected)`"
        )
    } else {
        raw.to_string()
    }
}
