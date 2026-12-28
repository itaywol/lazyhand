use lazyhand_format::resolve_draft_file;
use lazyhand_policy::Action;
use lazyhand_telemetry::redact_json_value;
use mlua::{Function, Lua, LuaSerdeExt, Table, Value as LuaValue};
use serde_json::{Value as JsonValue, json};

use super::ToolFailure;
use super::allow::{AllowSet, ceiling_covers};
use crate::capabilities::mcp::{self, McpFail};
use crate::capabilities::{CapabilityCx, elevate_with_events};

pub(super) async fn dispatch_tool(
    lua: &Lua,
    cx: &CapabilityCx,
    provider_alias: &str,
    allow: &AllowSet,
    call: &lazyhand_providers::AgentToolCall,
) -> Result<JsonValue, ToolFailure> {
    if !allow.names.iter().any(|name| name == &call.name) {
        return Err(format!(
            "`{}` is outside this agent allow {:?}",
            call.name, allow.names
        )
        .into());
    }
    if call.name == "mcp.search" || call.name == "mcp.call" {
        return dispatch_mcp(cx, allow, call).await;
    }
    let action = action_for(cx, provider_alias, &call.name, &call.arguments)?;
    if let Some(narrowed) = &allow.narrowed {
        let covered = ceiling_covers(cx, &narrowed.grants, &action)
            || ceiling_covers(cx, &narrowed.asks, &action);
        if !covered {
            return Err(format!(
                "`{}` ({}) is outside the narrowed agent allow",
                call.name,
                action.target_summary()
            )
            .into());
        }
    }
    if let lazyhand_policy::Verdict::Deny { .. } = cx.policy.evaluate(&action) {
        if let Some(reason) = cx.policy.explicit_denial(&action) {
            return Err(reason.into());
        }
        if allow.narrowed.is_some()
            && !ceiling_covers(cx, &allow.narrowed.as_ref().unwrap().asks, &action)
        {
            return Err(format!(
                "`{}` ({}) is outside the narrowed agent allow",
                call.name,
                action.target_summary()
            )
            .into());
        }
        elevate_with_events(
            cx,
            action,
            &format!("agent `{}` requests elevation", call.name),
        )
        .await
        .map_err(|err| err.to_string())?;
    }
    invoke_lua(lua, cx, provider_alias, &call.name, &call.arguments)
        .await
        .map_err(ToolFailure::from)
}

async fn dispatch_mcp(
    cx: &CapabilityCx,
    allow: &AllowSet,
    call: &lazyhand_providers::AgentToolCall,
) -> Result<JsonValue, ToolFailure> {
    let Some(scope) = &allow.mcp else {
        return Err("mcp tools are outside this agent allow".to_string().into());
    };
    let result = match call.name.as_str() {
        "mcp.search" => {
            let query = call
                .arguments
                .get("query")
                .and_then(JsonValue::as_str)
                .unwrap_or("");
            mcp::mcp_search(cx, query, Some(scope)).await
        }
        "mcp.call" => {
            let server = required_string(&call.arguments, "server")?;
            let tool = required_string(&call.arguments, "tool")?;
            let args = call
                .arguments
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            mcp::mcp_call(cx, &server, &tool, &args, Some(scope)).await
        }
        other => return Err(format!("unknown agent tool `{other}`").into()),
    };
    result.map_err(|err| match err {
        McpFail::Drift(value) => ToolFailure::Value(value),
        McpFail::Message(message) => ToolFailure::Message(cx.trace.redactor().redact(&message)),
    })
}

fn action_for(
    cx: &CapabilityCx,
    provider_alias: &str,
    name: &str,
    args: &JsonValue,
) -> Result<Action, String> {
    match name {
        "fs.read" | "fs.list" | "fs.exists" => {
            let path = required_string(args, "path")?;
            let resolved = cx
                .policy
                .resolver()
                .resolve_path(&path)
                .map_err(|err| err.to_string())?;
            Ok(Action::FsRead { path: resolved })
        }
        "fs.write" => {
            let path = required_string(args, "path")?;
            let resolved = cx
                .policy
                .resolver()
                .resolve_path(&path)
                .map_err(|err| err.to_string())?;
            Ok(Action::FsWrite { path: resolved })
        }
        "shell.run" => {
            let program = required_string(args, "program")?;
            let shell_args = string_list(args, "args");
            let cwd_raw = args.get("cwd").and_then(|v| v.as_str()).unwrap_or("./");
            let resolved_prog = cx
                .policy
                .resolver()
                .resolve_program(&program)
                .map_err(|err| err.to_string())?;
            let cwd = cx
                .policy
                .resolver()
                .resolve_path(cwd_raw)
                .map_err(|err| err.to_string())?;
            Ok(Action::ShellRun {
                program: resolved_prog,
                program_name: program,
                args: shell_args,
                cwd,
            })
        }
        "http.request" => {
            let url = required_string(args, "url")?;
            let method = args
                .get("method")
                .and_then(|v| v.as_str())
                .unwrap_or("GET")
                .to_ascii_uppercase();
            let host = lazyhand_providers::extract_host_from_url(&url).unwrap_or_default();
            Ok(Action::HttpRequest { method, url, host })
        }
        "judge" => {
            let prompt = required_string(args, "prompt")?;
            let provider = judge_tool_provider(cx, provider_alias, &prompt, args);
            Ok(Action::JudgeCall { provider, prompt })
        }
        "workflow.run" => Ok(Action::WorkflowRun {
            target: required_string(args, "target")?,
        }),
        "drafts.write" => {
            let name = required_string(args, "name")?;
            let rel = required_string(args, "path")?;
            let workspace = cx
                .workspace
                .as_ref()
                .ok_or_else(|| "drafts.write requires a workspace (lazyhand.toml)".to_string())?;
            let path = resolve_draft_file(workspace, &name, &rel)?;
            Ok(Action::DraftsWrite { name, rel, path })
        }
        "introspect.run" => Ok(Action::Introspect {
            method: "run".into(),
        }),
        "introspect.spec" => Ok(Action::Introspect {
            method: "spec".into(),
        }),
        "introspect.workspace" => Ok(Action::Introspect {
            method: "workspace".into(),
        }),
        other => Err(format!("unknown agent tool `{other}`")),
    }
}

async fn invoke_lua(
    lua: &Lua,
    cx: &CapabilityCx,
    provider_alias: &str,
    name: &str,
    args: &JsonValue,
) -> Result<JsonValue, String> {
    let value = match name {
        "fs.read" | "fs.list" | "fs.exists" => {
            let method = name.trim_start_matches("fs.");
            let path = required_string(args, "path")?;
            let func = lua_method(lua, "fs", method)?;
            func.call_async::<LuaValue>(path)
                .await
                .map_err(|err| err.to_string())?
        }
        "fs.write" => {
            let path = required_string(args, "path")?;
            let content = required_string(args, "content")?;
            let func = lua_method(lua, "fs", "write")?;
            func.call_async::<LuaValue>((path, content))
                .await
                .map_err(|err| err.to_string())?
        }
        "shell.run" => {
            let opts = lua.create_table().map_err(|err| err.to_string())?;
            opts.set("program", required_string(args, "program")?)
                .map_err(|err| err.to_string())?;
            opts.set("args", string_list(args, "args"))
                .map_err(|err| err.to_string())?;
            if let Some(cwd) = args.get("cwd").and_then(|v| v.as_str()) {
                opts.set("cwd", cwd).map_err(|err| err.to_string())?;
            }
            let func = lua_method(lua, "shell", "run")?;
            func.call_async::<LuaValue>(opts)
                .await
                .map_err(|err| err.to_string())?
        }
        "http.request" => {
            let opts = lua.create_table().map_err(|err| err.to_string())?;
            opts.set(
                "method",
                args.get("method").and_then(|v| v.as_str()).unwrap_or("GET"),
            )
            .map_err(|err| err.to_string())?;
            opts.set("url", required_string(args, "url")?)
                .map_err(|err| err.to_string())?;
            if let Some(body) = args.get("body").and_then(|v| v.as_str()) {
                opts.set("body", body).map_err(|err| err.to_string())?;
            }
            let func = lua_method(lua, "http", "request")?;
            func.call_async::<LuaValue>(opts)
                .await
                .map_err(|err| err.to_string())?
        }
        "judge" => {
            let opts = lua.create_table().map_err(|err| err.to_string())?;
            let prompt = required_string(args, "prompt")?;
            opts.set("prompt", prompt.as_str())
                .map_err(|err| err.to_string())?;
            let provider = judge_tool_provider(cx, provider_alias, &prompt, args);
            opts.set("provider", provider)
                .map_err(|err| err.to_string())?;
            if let Some(inputs) = args.get("inputs") {
                opts.set(
                    "inputs",
                    lua.to_value(inputs).map_err(|err| err.to_string())?,
                )
                .map_err(|err| err.to_string())?;
            }
            let func: Function = lua.globals().get("judge").map_err(|err| err.to_string())?;
            func.call_async::<LuaValue>(opts)
                .await
                .map_err(|err| cx.trace.redactor().redact(&err.to_string()))?
        }
        "workflow.run" => {
            let target = required_string(args, "target")?;
            let inputs = args.get("inputs").cloned().unwrap_or(json!({}));
            let inputs = lua.to_value(&inputs).map_err(|err| err.to_string())?;
            let workflow: Table = lua
                .globals()
                .get("workflow")
                .map_err(|err| err.to_string())?;
            let func: Function = workflow.get("run").map_err(|err| err.to_string())?;
            func.call_async::<LuaValue>((target, inputs, LuaValue::Nil))
                .await
                .map_err(|err| cx.trace.redactor().redact(&err.to_string()))?
        }
        "drafts.write" => {
            let func = lua_method(lua, "drafts", "write")?;
            func.call_async::<LuaValue>((
                required_string(args, "name")?,
                required_string(args, "path")?,
                required_string(args, "content")?,
            ))
            .await
            .map_err(|err| cx.trace.redactor().redact(&err.to_string()))?
        }
        "introspect.run" | "introspect.workspace" => {
            let method = name.trim_start_matches("introspect.");
            let func = lua_method(lua, "introspect", method)?;
            func.call_async::<LuaValue>(())
                .await
                .map_err(|err| cx.trace.redactor().redact(&err.to_string()))?
        }
        "introspect.spec" => {
            let section = args
                .get("section")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            if section.as_deref().map(str::trim) == Some("full") {
                return Err(
                    "introspect.spec(\"full\") is disabled for agents; request one section/name instead (e.g. section: \"capability\", name: \"http.request\" or section: \"manifest\", name: \"grants\")"
                        .into(),
                );
            }
            let item_name = args
                .get("name")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let func = lua_method(lua, "introspect", "spec")?;
            func.call_async::<LuaValue>((section, item_name))
                .await
                .map_err(|err| cx.trace.redactor().redact(&err.to_string()))?
        }
        other => return Err(format!("unknown agent tool `{other}`")),
    };
    lua.from_value(value).map_err(|err| err.to_string())
}

fn lua_method(lua: &Lua, table: &str, method: &str) -> Result<Function, String> {
    let tbl: Table = lua.globals().get(table).map_err(|err| err.to_string())?;
    tbl.get(method).map_err(|err| err.to_string())
}

fn judge_tool_provider(
    cx: &CapabilityCx,
    agent_provider: &str,
    prompt: &str,
    args: &JsonValue,
) -> String {
    resolve_judge_tool_provider(cx.execution.as_deref(), agent_provider, prompt, args)
}

fn resolve_judge_tool_provider(
    execution: Option<&crate::engine::ExecutionContext>,
    agent_provider: &str,
    prompt: &str,
    args: &JsonValue,
) -> String {
    if let Some(bound) = execution
        .filter(|exec| !exec.authoring)
        .and_then(|exec| exec.roles.get(prompt))
    {
        return bound.clone();
    }
    args.get("provider")
        .and_then(|v| v.as_str())
        .unwrap_or(agent_provider)
        .to_string()
}

fn required_string(args: &JsonValue, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(|value| value.as_str())
        .map(str::to_string)
        .ok_or_else(|| format!("`{key}` must be a string"))
}

fn string_list(args: &JsonValue, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn tool_outcome(outcome: Result<JsonValue, ToolFailure>) -> (bool, JsonValue) {
    match outcome {
        Ok(value) => (true, value),
        Err(ToolFailure::Message(err)) => (false, json!({ "error": err })),
        Err(ToolFailure::Value(value)) => (false, value),
    }
}

pub(super) fn record_tool_step(
    steps: &mut Vec<JsonValue>,
    redactor: &lazyhand_secrets::Redactor,
    tool: &str,
    arguments: &JsonValue,
    ok: bool,
    result: &JsonValue,
) {
    steps.push(json!({
        "tool": tool,
        "arguments": redact_json_value(redactor, arguments.clone()),
        "ok": ok,
        "result": redact_json_value(redactor, result.clone()),
    }));
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use super::*;
    use crate::engine::ExecutionContext;

    #[test]
    fn judge_tool_provider_locks_role_unless_authoring() {
        let roles = BTreeMap::from([("review".into(), "reviewer_model".into())]);
        let run_exec = ExecutionContext {
            run_dir: PathBuf::from("/tmp/project"),
            restricted: false,
            authoring: false,
            existing_workflow: None,
            provider_inventory: json!({}),
            roles: roles.clone(),
        };
        let auth_exec = ExecutionContext {
            authoring: true,
            ..run_exec.clone()
        };

        assert_eq!(
            resolve_judge_tool_provider(
                Some(&run_exec),
                "agent_model",
                "review",
                &json!({ "provider": "other" }),
            ),
            "reviewer_model"
        );
        assert_eq!(
            resolve_judge_tool_provider(Some(&run_exec), "agent_model", "other_prompt", &json!({})),
            "agent_model"
        );
        assert_eq!(
            resolve_judge_tool_provider(
                Some(&auth_exec),
                "agent_model",
                "review",
                &json!({ "provider": "other" }),
            ),
            "other"
        );
    }
}
