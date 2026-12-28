use std::sync::Arc;

use lazyhand_format::GrantSpec;
use lazyhand_policy::{Action, ApprovalScope, PermissionRequest};
use lazyhand_providers::extract_host_from_url;
use mlua::{Lua, LuaSerdeExt, Table, Value as LuaValue};
use serde_json::Value as JsonValue;

use crate::capabilities::{Capability, CapabilityCx, emit_grant_proposed};

pub(super) struct PermissionsCapability;

impl Capability for PermissionsCapability {
    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let tbl = lua.create_table()?;
        let cx_p = Arc::clone(&cx);
        tbl.set(
            "request",
            lua.create_async_function(move |lua, opts: Table| {
                let cx = Arc::clone(&cx_p);
                async move {
                    let action_str: String = opts.get("action")?;
                    let scope = parse_scope(opts.get::<Option<String>>("scope")?)?;
                    let reason: String = opts
                        .get::<Option<String>>("reason")?
                        .unwrap_or_else(|| format!("workflow requested {action_str}"));
                    let offer_persist = opts.get::<Option<bool>>("offer_persist")?.unwrap_or(false);
                    let details: JsonValue = match opts.get::<LuaValue>("details")? {
                        LuaValue::Nil => JsonValue::Null,
                        v => lua.from_value(v)?,
                    };

                    let action = parse_requested_action(&action_str, &opts, &details, &cx)?;
                    let verdict = cx.policy.evaluate(&action);
                    cx.check_step(
                        "permissions.request",
                        &format!(
                            "action={} target={}",
                            action.kind(),
                            action.target_summary()
                        ),
                    )?;

                    if let Some(m) = &cx.test_mocks {
                        m.calls.lock().unwrap().approvals += 1;
                    }

                    let (outcome, auth) = cx
                        .request_with_events(
                            PermissionRequest {
                                action: action.clone(),
                                reason: reason.clone(),
                                details,
                                scope,
                            },
                            &verdict,
                        )
                        .await;
                    if offer_persist
                        && outcome == lazyhand_policy::RequestOutcome::Approved
                        && auth.recorded.is_none()
                    {
                        let grant = lazyhand_policy::action_to_grant(
                            &action,
                            scope,
                            cx.policy.resolver().base_dir(),
                        );
                        let recorded = cx.policy.record_proposal(grant, reason, &cx.run_id);
                        emit_grant_proposed(&cx.trace, &recorded);
                    }

                    let res = lua.create_table()?;
                    res.set("status", outcome.as_str())?;
                    Ok(res)
                }
            })?,
        )?;

        let cx_prop = Arc::clone(&cx);
        tbl.set(
            "propose",
            lua.create_function(move |lua, (grant_val, opts): (LuaValue, Option<Table>)| {
                let grant: GrantSpec = lua.from_value(grant_val).map_err(|err| {
                    mlua::Error::RuntimeError(format!(
                        "invalid grant passed to permissions.propose: {err}"
                    ))
                })?;
                let reason = opts
                    .as_ref()
                    .and_then(|tbl| tbl.get::<Option<String>>("reason").ok())
                    .flatten()
                    .unwrap_or_else(|| format!("proposed {}", grant.action));
                let recorded = cx_prop
                    .policy
                    .record_proposal(grant, reason, &cx_prop.run_id);
                emit_grant_proposed(&cx_prop.trace, &recorded);
                let res = lua.create_table()?;
                res.set("status", "proposed")?;
                Ok(res)
            })?,
        )?;

        lua.globals().set("permissions", tbl)?;
        Ok(())
    }
}

fn parse_scope(raw: Option<String>) -> mlua::Result<ApprovalScope> {
    match raw.as_deref() {
        None | Some("once") => Ok(ApprovalScope::Once),
        Some("run") => Ok(ApprovalScope::Run),
        Some(other) => Err(mlua::Error::RuntimeError(format!(
            "permissions.request scope must be \"once\" or \"run\", got `{other}`"
        ))),
    }
}

fn parse_requested_action(
    action_str: &str,
    opts: &Table,
    details: &JsonValue,
    cx: &CapabilityCx,
) -> mlua::Result<Action> {
    let action = match action_str {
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
            let args: Vec<String> = opts.get::<Option<Vec<String>>>("args")?.unwrap_or_default();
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
            let prompt: String = opts.get::<Option<String>>("prompt")?.unwrap_or_default();
            Action::JudgeCall { provider, prompt }
        }
        "secret.use" => {
            let name: String = opts.get("name")?;
            Action::SecretUse { name }
        }
        "workflow.run" => {
            let target: String = opts.get("target")?;
            Action::WorkflowRun { target }
        }
        "introspect"
        | "introspect.run"
        | "introspect.spec"
        | "introspect.workspace"
        | "introspect.policy" => {
            let method = action_str
                .strip_prefix("introspect.")
                .unwrap_or("*")
                .to_string();
            Action::Introspect { method }
        }
        "mcp.call" | "mcp.list" | "mcp.search" => {
            let method = action_str
                .strip_prefix("mcp.")
                .unwrap_or("call")
                .to_string();
            let server: String = opts.get::<Option<String>>("server")?.unwrap_or_default();
            let tool: String = opts.get::<Option<String>>("tool")?.unwrap_or_default();
            Action::Mcp {
                method,
                server,
                tool,
            }
        }
        "drafts.write" => {
            let name: String = opts.get("name")?;
            let rel: String = opts.get("path")?;
            let workspace = cx
                .require_draft_workspace("drafts.write")
                .map_err(mlua::Error::RuntimeError)?;
            let path = lazyhand_format::resolve_draft_file(workspace, &name, &rel)
                .map_err(mlua::Error::RuntimeError)?;
            Action::DraftsWrite { name, rel, path }
        }
        "drafts.check" | "drafts.test" => {
            let name: String = opts.get("name")?;
            let workspace = cx
                .require_draft_workspace(action_str)
                .map_err(mlua::Error::RuntimeError)?;
            lazyhand_format::validate_workflow_name(&name).map_err(mlua::Error::RuntimeError)?;
            let path = workspace.draft_dir(&name);
            if !path.starts_with(workspace.drafts_dir()) {
                return Err(mlua::Error::RuntimeError(format!(
                    "{action_str} path escapes `_drafts/`"
                )));
            }
            if action_str == "drafts.check" {
                Action::DraftsCheck { name, path }
            } else {
                Action::DraftsTest { name, path }
            }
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
    Ok(action)
}
