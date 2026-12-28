use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use camino::Utf8Path;
use indexmap::IndexMap;
use lazyhand_format::{
    ActionKind, DurationSpec, GrantDuration, GrantSpec, WorkflowPackage, Workspace,
    is_logical_workflow_name, mentions_drafts, path_is_drafts,
};
use lazyhand_policy::{AccessMode, Action};
use lazyhand_telemetry::SpanStatus;
use mlua::{Lua, LuaSerdeExt, Table, Value as LuaValue};
use serde_json::{Value as JsonValue, json};

use crate::capabilities::fault::Fault;
use crate::capabilities::{CapSpec, CapabilityCx};
use crate::engine::{RunOptions, RunStatus, Runtime, effective_max_depth};

pub(crate) fn install_workflow_run(
    lua: &Lua,
    workflow: &Table,
    cx: Arc<CapabilityCx>,
) -> mlua::Result<()> {
    let cx_run = Arc::clone(&cx);
    workflow.set(
        "run",
        lua.create_async_function(
            move |lua, (target, inputs, opts): (String, Option<LuaValue>, Option<Table>)| {
                let cx = Arc::clone(&cx_run);
                async move { run_child(&lua, &cx, &target, inputs, opts).await }
            },
        )?,
    )
}

async fn run_child(
    lua: &Lua,
    cx: &CapabilityCx,
    target: &str,
    inputs: Option<LuaValue>,
    opts: Option<Table>,
) -> mlua::Result<Table> {
    let max_depth = effective_max_depth(cx.max_depth);
    if cx.depth + 1 > max_depth {
        return result_table(
            lua,
            "denied",
            JsonValue::Null,
            "",
            &[],
            Some(format!("workflow.run exceeded max_depth {max_depth}")),
        );
    }

    let action = Action::WorkflowRun {
        target: target.to_string(),
    };
    let opened = match cx
        .open_capability(
            action,
            CapSpec {
                span_name: "lazyhand.capability",
                step_label: "workflow.run",
                step_detail: format!("target={target}"),
                reason: format!("run sub-workflow `{target}`"),
                attributes: capability_attrs(target),
            },
        )
        .await
    {
        Ok(opened) => opened,
        Err(err) => {
            return result_table(
                lua,
                "denied",
                JsonValue::Null,
                "",
                &[],
                Some(err.to_string()),
            );
        }
    };
    let mut span = opened.span;

    if let Some(mocks) = &cx.test_mocks {
        mocks.calls.lock().unwrap().workflow += 1;
        let inputs_json = match &inputs {
            Some(LuaValue::Nil) | None => None,
            Some(value) => lua.from_value::<JsonValue>(value.clone()).ok(),
        };
        mocks.record(
            cx.trace.redactor(),
            crate::capabilities::CallRecord {
                capability: "workflow.run".into(),
                target: Some(target.to_string()),
                inputs: inputs_json,
                ..Default::default()
            },
        );
    }

    if cx.mode == crate::engine::RunMode::Test
        && let Some(stub) = cx
            .test_mocks
            .as_ref()
            .and_then(|m| m.match_workflow(target))
    {
        span.set_attr("mocked", json!(true));
        span.finish();
        if stub.get("raise").and_then(JsonValue::as_bool) == Some(true) {
            let message = stub
                .get("error")
                .and_then(JsonValue::as_str)
                .unwrap_or("sub-workflow failed")
                .to_string();
            let detail = stub.get("detail").cloned().filter(|value| !value.is_null());
            return Err(cx.fail(Fault {
                target: Some(target.to_string()),
                run_id: Some(cx.run_id.clone()),
                detail,
                ..Fault::bare(super::KIND_CHILD, message)
            }));
        }
        return stub_table(lua, stub);
    }

    let (child_dir, member_rel) =
        match resolve_workflow_target(cx.pkg.root.as_std_path(), target, cx.workspace.as_ref()) {
            Ok(resolved) => resolved,
            Err(err) => {
                span.set_status(SpanStatus::Error);
                return result_table(lua, "denied", JsonValue::Null, "", &[], Some(err));
            }
        };
    if let Err(err) = check_workflow_run_path(cx, &child_dir) {
        span.set_status(SpanStatus::Error);
        return result_table(
            lua,
            "denied",
            JsonValue::Null,
            "",
            &[],
            Some(format!(
                "workflow.run target is outside allowed folders: {err}"
            )),
        );
    }

    let child_utf8 = match Utf8Path::from_path(&child_dir) {
        Some(path) => path.to_path_buf(),
        None => {
            span.set_status(SpanStatus::Error);
            return result_table(
                lua,
                "failed",
                JsonValue::Null,
                "",
                &[],
                Some(format!("workflow path `{target}` is not UTF-8")),
            );
        }
    };
    let child_pkg = match WorkflowPackage::load(&child_utf8) {
        Ok(pkg) => pkg,
        Err(err) => {
            span.set_status(SpanStatus::Error);
            return result_table(
                lua,
                "failed",
                JsonValue::Null,
                "",
                &[],
                Some(err.to_string()),
            );
        }
    };
    if !lazyhand_format::mcp_allow_covered(&cx.effective.mcp, &child_pkg.manifest.mcp) {
        span.set_status(SpanStatus::Error);
        return result_table(
            lua,
            "denied",
            JsonValue::Null,
            "",
            &[],
            Some("child mcp allowlist widens the parent".into()),
        );
    }
    if cx
        .execution
        .as_ref()
        .is_some_and(|execution| execution.restricted)
        && let Err(err) =
            child_providers_covered(&cx.effective.providers, &child_pkg.manifest.providers)
    {
        span.set_status(SpanStatus::Error);
        return result_table(lua, "denied", JsonValue::Null, "", &[], Some(err));
    }

    let inputs_json = match inputs {
        None | Some(LuaValue::Nil) => JsonValue::Object(serde_json::Map::new()),
        Some(value) => lua.from_value(value)?,
    };
    let mut child_inputs = IndexMap::new();
    if let Some(obj) = inputs_json.as_object() {
        for (key, value) in obj {
            child_inputs.insert(key.clone(), value.clone());
        }
    }
    let allow = parse_allow(lua, opts.as_ref())?;
    let timeout_cap = parse_timeout(opts.as_ref())?;
    let rel = member_rel.unwrap_or_else(|| child_workflow_dir(&cx.workflow_dir, target));
    let work_base = cx
        .work_base
        .as_ref()
        .map(|base| base.join(target.trim().trim_start_matches("./")));

    let runtime = Runtime::new(cx.providers.clone(), Arc::clone(&cx.secrets));
    let run = runtime
        .run(
            &child_pkg,
            RunOptions {
                inputs: child_inputs,
                mode: cx.mode,
                provider_override: cx.provider_override.clone(),
                stubs: cx.stubs.clone(),
                step_controller: cx.step_controller.clone(),
                cancel: cx.cancel.clone(),
                approval_channel: cx.approval_channel.clone(),
                terminal_channel: cx.terminal_channel.clone(),
                companion_channel: cx.companion_channel.clone(),
                test_mocks: cx.test_mocks.clone(),
                work_base_override: work_base,
                execution: cx.execution.clone(),
                consent: cx.consent.clone(),
                shared_trace: Some(cx.trace.clone()),
                depth: cx.depth + 1,
                max_depth,
                parent_limits: Some(cx.effective.limits.clone()),
                parent_enforcer: Some(Arc::clone(cx.policy.enforcer())),
                parent_policy: Some(Arc::clone(&cx.policy)),
                approval_tag: Some(child_pkg.manifest.name.clone()),
                workflow_dir: rel,
                allow_grants: allow,
                timeout_cap,
                protected_roots: cx.protected_roots.clone(),
                workspace: cx.workspace.clone(),
                event_memory: Some(cx.events.clone()),
                events_flow: cx.events_flow,
                events_locals: cx.events_locals,
                flow_line_cap: cx.flow_line_cap,
                ..Default::default()
            },
        )
        .await;

    match run {
        Ok(res) if res.status == RunStatus::Error => {
            cx.nested_grants
                .lock()
                .unwrap()
                .extend(res.recorded_grants.clone());
            span.set_status(SpanStatus::Error);
            span.set_attr("child.run_id", json!(res.run_id));
            span.finish();
            let message = res
                .error
                .clone()
                .unwrap_or_else(|| "sub-workflow failed".into());
            Err(cx.fail(Fault {
                target: Some(target.to_string()),
                run_id: Some(res.run_id),
                detail: res.error_detail.clone(),
                ..Fault::bare(super::KIND_CHILD, message)
            }))
        }
        Ok(res) => {
            cx.nested_grants
                .lock()
                .unwrap()
                .extend(res.recorded_grants.clone());
            if res.status != RunStatus::Ok {
                span.set_status(SpanStatus::Error);
            }
            span.set_attr("child.run_id", json!(res.run_id));
            span.finish();
            let failed = res.status != RunStatus::Ok;
            let error = if failed {
                res.error.clone().or(Some("run cancelled".into()))
            } else {
                None
            };
            result_table(
                lua,
                if failed { "failed" } else { "ok" },
                res.outputs,
                &res.run_id,
                &res.checks,
                error,
            )
        }
        Err(err) => {
            span.set_status(SpanStatus::Error);
            let span_id = span.span_id().to_string();
            span.finish();
            Err(cx.fail(Fault {
                target: Some(target.to_string()),
                span_id: Some(span_id),
                run_id: Some(cx.run_id.clone()),
                ..Fault::bare(
                    super::KIND_CHILD,
                    cx.trace.redactor().redact(&err.to_string()),
                )
            }))
        }
    }
}

fn capability_attrs(target: &str) -> std::collections::BTreeMap<String, JsonValue> {
    std::collections::BTreeMap::from([
        ("capability".into(), json!("workflow")),
        ("action.kind".into(), json!("workflow.run")),
        ("target".into(), json!(target)),
    ])
}

fn result_table(
    lua: &Lua,
    status: &str,
    output: JsonValue,
    run_id: &str,
    checks: &[crate::capabilities::CheckRecord],
    error: Option<String>,
) -> mlua::Result<Table> {
    let tbl = lua.create_table()?;
    tbl.set("status", status)?;
    tbl.set("output", lua.to_value(&output)?)?;
    tbl.set("run_id", run_id)?;
    tbl.set("checks", lua.to_value(checks)?)?;
    match error {
        Some(error) => tbl.set("error", error)?,
        None => tbl.set("error", LuaValue::Nil)?,
    }
    Ok(tbl)
}

fn stub_table(lua: &Lua, stub: JsonValue) -> mlua::Result<Table> {
    let status = stub.get("status").and_then(|v| v.as_str()).unwrap_or("ok");
    let output = stub.get("output").cloned().unwrap_or(JsonValue::Null);
    let run_id = stub
        .get("run_id")
        .and_then(|v| v.as_str())
        .unwrap_or("stub");
    let checks = stub.get("checks").cloned().unwrap_or_else(|| json!([]));
    let checks: Vec<crate::capabilities::CheckRecord> =
        serde_json::from_value(checks).unwrap_or_default();
    let error = stub
        .get("error")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    result_table(lua, status, output, run_id, &checks, error)
}

fn parse_allow(lua: &Lua, opts: Option<&Table>) -> mlua::Result<Option<Vec<GrantSpec>>> {
    let Some(opts) = opts else {
        return Ok(None);
    };
    match opts.get::<LuaValue>("allow")? {
        LuaValue::Nil => Ok(None),
        LuaValue::Table(table) => {
            let mut grants = Vec::new();
            for item in table.sequence_values::<LuaValue>() {
                match item? {
                    LuaValue::String(text) => {
                        grants.push(grant_for_action(text.to_str()?.as_ref())?);
                    }
                    other => {
                        let grant = lua.from_value::<GrantSpec>(other).map_err(|err| {
                            mlua::Error::RuntimeError(format!(
                                "invalid workflow.run allow entry: {err}"
                            ))
                        })?;
                        grants.push(grant);
                    }
                }
            }
            Ok(Some(grants))
        }
        _ => Err(mlua::Error::RuntimeError(
            "workflow.run allow must be a list of actions or grants".into(),
        )),
    }
}

fn grant_for_action(action: &str) -> mlua::Result<GrantSpec> {
    let kind: ActionKind = serde_json::from_value(json!(action)).map_err(|_| {
        mlua::Error::RuntimeError(format!("unknown action `{action}` in workflow.run allow"))
    })?;
    Ok(GrantSpec {
        id: None,
        action: kind,
        when: Default::default(),
        duration: GrantDuration::Ongoing,
        max_uses: None,
    })
}

fn parse_timeout(opts: Option<&Table>) -> mlua::Result<Option<DurationSpec>> {
    let Some(opts) = opts else {
        return Ok(None);
    };
    let secs = opts.get::<Option<u64>>("timeout_sec")?;
    Ok(secs.map(|secs| DurationSpec(Duration::from_secs(secs))))
}

fn check_workflow_run_path(cx: &CapabilityCx, child_dir: &Path) -> Result<(), String> {
    if cx
        .execution
        .as_ref()
        .is_some_and(|context| context.restricted)
    {
        let child = dunce::canonicalize(child_dir).map_err(|err| err.to_string())?;
        if path_is_drafts(&child) {
            return Err("cannot execute a draft".into());
        }
        let package =
            dunce::canonicalize(cx.pkg.root.as_std_path()).map_err(|err| err.to_string())?;
        if child.starts_with(&package) {
            return Ok(());
        }
        if let Some(workspace) = &cx.workspace {
            let root =
                dunce::canonicalize(workspace.root.as_std_path()).map_err(|err| err.to_string())?;
            if child.starts_with(root)
                && workspace
                    .members()?
                    .iter()
                    .any(|member| dunce::canonicalize(&member.dir).is_ok_and(|path| path == child))
            {
                return Ok(());
            }
        }
        return Err("child must belong to the workflow source, not the target project".into());
    }
    if cx
        .policy
        .enforcer()
        .check_path(child_dir, AccessMode::Read)
        .is_ok()
    {
        return Ok(());
    }
    let Some(workspace) = cx.workspace.as_ref() else {
        return cx
            .policy
            .enforcer()
            .check_path(child_dir, AccessMode::Read)
            .map_err(|err| err.to_string());
    };
    let child = dunce::canonicalize(child_dir).unwrap_or_else(|_| child_dir.to_path_buf());
    let workspace_root = dunce::canonicalize(workspace.root.as_std_path())
        .unwrap_or_else(|_| workspace.root.as_std_path().to_path_buf());
    if child.starts_with(&workspace_root) {
        for root in [workspace.workflows_dir(), workspace.drafts_dir()] {
            let root = dunce::canonicalize(&root).unwrap_or(root);
            if root.starts_with(&workspace_root) && child.starts_with(&root) {
                return Ok(());
            }
        }
        if workspace.members().ok().is_some_and(|members| {
            members.iter().any(|member| {
                let dir = dunce::canonicalize(&member.dir).unwrap_or_else(|_| member.dir.clone());
                dir == child && dir.starts_with(&workspace_root)
            })
        }) {
            return Ok(());
        }
    }
    cx.policy
        .enforcer()
        .check_path(child_dir, AccessMode::Read)
        .map_err(|err| err.to_string())
}

pub(crate) fn resolve_workflow_target(
    parent_root: &Path,
    target: &str,
    workspace: Option<&Workspace>,
) -> Result<(PathBuf, Option<String>), String> {
    let target = target.trim();
    if mentions_drafts(target) {
        return Err(format!(
            "workflow.run cannot execute a workflow inside `_drafts/` (`{target}`)"
        ));
    }
    if is_logical_workflow_name(target) {
        let workspace = workspace.ok_or_else(|| {
            format!("no workspace found for logical workflow `{target}` (walk up to lazyhand.toml)")
        })?;
        let member = workspace.find_member(target)?.ok_or_else(|| {
            let known: Vec<String> = workspace
                .members()
                .map(|ms| ms.into_iter().map(|m| m.name).collect())
                .unwrap_or_default();
            if known.is_empty() {
                format!("workflow `{target}` is not a registered workspace member")
            } else {
                format!(
                    "workflow `{target}` is not a registered workspace member (known: {})",
                    known.join(", ")
                )
            }
        })?;
        if path_is_drafts(&member.dir) {
            return Err(format!(
                "workflow.run cannot execute a workflow inside `_drafts/` (`{target}`)"
            ));
        }
        let dir = dunce::canonicalize(&member.dir).unwrap_or(member.dir);
        return Ok((dir, Some(member.rel_path)));
    }
    let resolved = resolve_child_dir(parent_root, target)?;
    if path_is_drafts(&resolved) {
        return Err(format!(
            "workflow.run cannot execute a workflow inside `_drafts/` (`{target}`)"
        ));
    }
    Ok((resolved, None))
}

pub(crate) fn resolve_child_dir(parent_root: &Path, target: &str) -> Result<PathBuf, String> {
    let target = target.trim();
    if target.is_empty() {
        return Err("workflow.run target is empty".into());
    }
    let raw = Path::new(target);
    if raw.is_absolute() {
        return Err("workflow.run target must be relative to the workflow directory".into());
    }
    let joined = parent_root.join(raw);
    let root = dunce::canonicalize(parent_root).unwrap_or_else(|_| parent_root.to_path_buf());
    let canon = dunce::canonicalize(&joined)
        .map_err(|_| format!("workflow.run target `{target}` does not exist"))?;
    if !canon.starts_with(&root) {
        return Err(format!(
            "workflow.run target `{target}` escapes the workflow directory"
        ));
    }
    Ok(canon)
}

fn child_providers_covered(
    parent: &lazyhand_format::ProviderPolicy,
    child: &lazyhand_format::ProviderPolicy,
) -> Result<(), String> {
    if parent.allow.is_empty() {
        return Ok(());
    }
    if child.allow.is_empty()
        || child
            .allow
            .iter()
            .any(|alias| !parent.allow.iter().any(|allowed| allowed == alias))
    {
        return Err("child provider allowlist widens the parent".into());
    }
    if let Some(default) = &child.default
        && !parent.allow.iter().any(|allowed| allowed == default)
    {
        return Err("child provider allowlist widens the parent".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use lazyhand_format::ProviderPolicy;

    use super::*;

    #[test]
    fn child_provider_allowlist_cannot_widen_parent() {
        let parent = ProviderPolicy {
            default: Some("mock".into()),
            allow: vec!["mock".into(), "ollama".into()],
        };
        let narrower = ProviderPolicy {
            default: Some("mock".into()),
            allow: vec!["mock".into()],
        };
        let wider = ProviderPolicy {
            default: Some("grok".into()),
            allow: vec!["grok".into()],
        };
        let open = ProviderPolicy {
            default: Some("mock".into()),
            allow: vec![],
        };
        assert!(child_providers_covered(&parent, &narrower).is_ok());
        assert!(child_providers_covered(&parent, &wider).is_err());
        assert!(child_providers_covered(&parent, &open).is_err());
        assert!(child_providers_covered(&open, &wider).is_ok());
    }
}

fn child_workflow_dir(parent: &str, target: &str) -> String {
    let parent = parent.trim_matches('/');
    let parent = if parent.is_empty() || parent == "." {
        ""
    } else {
        parent
    };
    let target = target.trim().trim_start_matches("./").trim_end_matches('/');
    if target.is_empty() || target == "." {
        if parent.is_empty() {
            ".".into()
        } else {
            parent.to_string()
        }
    } else if parent.is_empty() {
        target.to_string()
    } else {
        format!("{parent}/{target}")
    }
}
