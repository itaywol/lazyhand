use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use lazyhand_format::{WorkflowPackage, WorkspaceMember, api_spec_section, build_graph};
use lazyhand_policy::Action;
use lazyhand_telemetry::{EventKind, SpanStatus, redact_json_value};
use mlua::{Lua, LuaSerdeExt};
use serde_json::{Value as JsonValue, json};

use crate::capabilities::{CapSpec, Capability, CapabilityCx};

pub(super) struct IntrospectCapability;

impl Capability for IntrospectCapability {
    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let tbl = lua.create_table()?;
        install_method(lua, &tbl, Arc::clone(&cx), "run")?;
        install_spec_method(lua, &tbl, Arc::clone(&cx))?;
        install_method(lua, &tbl, Arc::clone(&cx), "workspace")?;
        install_method(lua, &tbl, cx, "policy")?;
        lua.globals().set("introspect", tbl)
    }
}

fn install_method(
    lua: &Lua,
    tbl: &mlua::Table,
    cx: Arc<CapabilityCx>,
    method: &'static str,
) -> mlua::Result<()> {
    tbl.set(
        method,
        lua.create_async_function(move |lua, ()| {
            let cx = Arc::clone(&cx);
            async move {
                let value = call_introspect(&cx, method, None, None).await?;
                lua.to_value(&value)
            }
        })?,
    )
}

fn install_spec_method(lua: &Lua, tbl: &mlua::Table, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
    tbl.set(
        "spec",
        lua.create_async_function(
            move |lua, (section, name): (Option<String>, Option<String>)| {
                let cx = Arc::clone(&cx);
                async move {
                    let value =
                        call_introspect(&cx, "spec", section.as_deref(), name.as_deref()).await?;
                    lua.to_value(&value)
                }
            },
        )?,
    )
}

async fn call_introspect(
    cx: &CapabilityCx,
    method: &str,
    section: Option<&str>,
    name: Option<&str>,
) -> mlua::Result<JsonValue> {
    let action = Action::Introspect {
        method: method.to_string(),
    };
    let mut attributes = BTreeMap::from([
        ("capability".into(), json!("introspect")),
        ("action.kind".into(), json!(format!("introspect.{method}"))),
        ("target".into(), json!(method)),
    ]);
    if let Some(section) = section {
        attributes.insert("spec.section".into(), json!(section));
    }
    if let Some(name) = name {
        attributes.insert("spec.name".into(), json!(name));
    }
    let mut opened = cx
        .open_capability(
            action,
            CapSpec {
                span_name: "lazyhand.capability",
                step_label: "introspect",
                step_detail: format!("introspect.{method}"),
                reason: format!("read introspect.{method}"),
                attributes,
            },
        )
        .await?;
    let mocked = cx
        .test_mocks
        .as_ref()
        .map(|mocks| mocks.introspect_mock())
        .unwrap_or_default();
    let value = match method {
        "run" => mocked.run.unwrap_or_else(|| live_run(cx)),
        "spec" => match mocked.spec {
            Some(value) => value,
            None => match api_spec_section(section, name) {
                Ok(value) => value,
                Err(err) => {
                    opened.span.set_status(SpanStatus::Error);
                    opened.span.finish();
                    return Err(mlua::Error::RuntimeError(err));
                }
            },
        },
        "workspace" => match mocked.workspace {
            Some(value) => value,
            None => live_workspace(cx).map_err(mlua::Error::RuntimeError)?,
        },
        "policy" => match mocked.policy {
            Some(value) => value,
            None => live_policy(cx),
        },
        other => {
            opened.span.set_status(SpanStatus::Error);
            opened.span.finish();
            return Err(mlua::Error::RuntimeError(format!(
                "unknown introspect method `{other}`"
            )));
        }
    };
    let redacted = redact_json_value(cx.trace.redactor(), value);
    opened.span.finish();
    Ok(redacted)
}

fn live_run(cx: &CapabilityCx) -> JsonValue {
    let events: Vec<_> = cx
        .events
        .snapshot()
        .into_iter()
        .filter(|event| event.run_id == cx.run_id)
        .collect();
    let span_ids: HashSet<_> = events.iter().map(|event| event.span_id.clone()).collect();
    let spans: Vec<_> = cx
        .trace
        .spans()
        .into_iter()
        .filter(|span| span_ids.contains(&span.span_id))
        .collect();
    let agent_ends: Vec<_> = events
        .iter()
        .filter(|event| event.event == EventKind::AgentEnd)
        .map(|event| event.data.clone())
        .collect();
    let grants: Vec<_> = events
        .iter()
        .filter(|event| event.event == EventKind::GrantProposed)
        .map(|event| event.data.clone())
        .collect();
    let agent_steps: Vec<_> = agent_ends
        .iter()
        .filter_map(|data| data.get("steps").cloned())
        .collect();
    let steps: Vec<_> = spans
        .iter()
        .filter(|span| span.name == "lazyhand.step")
        .map(|span| {
            json!({
                "name": span.attributes.get("step.name"),
                "input": span.attributes.get("step.input"),
                "output": span.attributes.get("step.output"),
                "input_overridden": span.attributes.get("step.input_overridden"),
                "input_original": span.attributes.get("step.input_original"),
                "input_override": span.attributes.get("step.input_override"),
                "replayed": span.attributes.get("step.replayed"),
            })
        })
        .collect();
    let usage: Vec<_> = agent_ends
        .iter()
        .filter_map(|data| data.get("usage").cloned())
        .collect();
    let compacted: Vec<_> = agent_ends
        .iter()
        .filter_map(|data| data.get("compacted").cloned())
        .collect();
    json!({
        "run_id": cx.run_id,
        "trace_id": cx.trace.trace_id(),
        "events": events,
        "spans": spans,
        "steps": steps,
        "agent_steps": agent_steps,
        "usage": usage,
        "grants": grants,
        "compacted": compacted,
    })
}

fn is_restricted_authoring(cx: &CapabilityCx) -> bool {
    cx.depth == 0
        && cx
            .execution
            .as_ref()
            .is_some_and(|execution| execution.restricted && execution.authoring)
}

fn live_policy(cx: &CapabilityCx) -> JsonValue {
    let effective = &cx.effective;
    let channel = effective
        .approvals
        .default_channel
        .clone()
        .unwrap_or_else(|| "terminal".into());
    let run_dir = cx.policy.resolver().base_dir().display().to_string();
    let (authoring, provider_inventory, roles) = match cx.execution.as_ref() {
        Some(execution) => (
            execution.authoring,
            execution.provider_inventory.clone(),
            execution.roles.clone(),
        ),
        None => (false, json!({}), std::collections::BTreeMap::new()),
    };
    let mut policy = json!({
        "grants": effective.grants,
        "approvals": {
            "channel": channel,
            "rules": effective.approvals.rules,
        },
        "limits": effective.limits,
        "providers": {
            "default": effective.providers.default,
            "allow": effective.providers.allow,
        },
        "mcp": effective.mcp,
        "run_dir": run_dir,
        "authoring": authoring,
        "existing_workflow": cx.execution.as_ref().and_then(|execution| execution.existing_workflow.as_ref()),
        "provider_inventory": provider_inventory,
        "roles": roles,
    });
    if is_restricted_authoring(cx) {
        policy["mcp_inventory"] = super::mcp::authoring_inventory(cx);
        if let Some(notes) = cx
            .authoring_session
            .as_ref()
            .and_then(|session| session.planning_notes.as_ref())
        {
            policy["planning_notes"] = notes.clone();
        }
    }
    policy
}

fn live_workspace(cx: &CapabilityCx) -> Result<JsonValue, String> {
    let Some(workspace) = cx.workspace.clone() else {
        return Err("introspect.workspace requires a workspace (lazyhand.toml)".into());
    };
    let members = workspace.members()?;
    let mut workflows = Vec::with_capacity(members.len());
    for member in &members {
        workflows.push(workflow_summary(member));
    }
    Ok(json!({
        "root": workspace.root.as_str(),
        "workflows": workflows,
    }))
}

fn workflow_summary(member: &WorkspaceMember) -> JsonValue {
    let Some(utf8) = camino::Utf8Path::from_path(&member.dir) else {
        return json!({ "name": member.name, "path": member.rel_path, "error": "path is not UTF-8" });
    };
    let pkg = match WorkflowPackage::load(utf8) {
        Ok(pkg) => pkg,
        Err(err) => {
            return json!({ "name": member.name, "path": member.rel_path, "error": err.to_string() });
        }
    };
    json!({
        "name": pkg.manifest.name,
        "path": member.rel_path,
        "version": pkg.manifest.version,
        "graph": graph_summary(&pkg),
    })
}

fn graph_summary(pkg: &WorkflowPackage) -> JsonValue {
    let graph = match build_graph(pkg) {
        Ok(graph) => graph,
        Err(err) => return json!({ "error": err.to_string() }),
    };
    let mut kinds: BTreeMap<String, u32> = BTreeMap::new();
    let mut agents = Vec::new();
    let mut subworkflows = Vec::new();
    for node in &graph.nodes {
        let kind = serde_json::to_value(node.kind)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_else(|| "unknown".into());
        *kinds.entry(kind).or_insert(0) += 1;
        if let Some(prompt) = node.meta.get("prompt_id").and_then(|value| value.as_str()) {
            agents.push(prompt.to_string());
        }
        if let Some(target) = node.meta.get("target").and_then(|value| value.as_str()) {
            subworkflows.push(target.to_string());
        }
    }
    json!({
        "nodes": graph.nodes.len(),
        "edges": graph.edges.len(),
        "kinds": kinds,
        "agents": agents,
        "subworkflows": subworkflows,
    })
}

#[cfg(test)]
mod tests;
