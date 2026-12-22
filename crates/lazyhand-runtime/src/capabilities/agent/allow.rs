use lazyhand_format::{ActionKind, ApprovalRuleSpec, GrantDuration, GrantSpec, RuleEffect};
use lazyhand_policy::{Action, constrain_grants};
use mlua::{Lua, LuaSerdeExt, Table, Value as LuaValue};

use super::runtime;
use crate::capabilities::CapabilityCx;
use crate::capabilities::mcp::{self, McpScope};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct AllowSet {
    pub(super) names: Vec<String>,
    pub(super) mcp: Option<McpScope>,
    pub(super) narrowed: Option<NarrowedAllow>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct NarrowedAllow {
    pub(super) grants: Vec<GrantSpec>,
    pub(super) asks: Vec<GrantSpec>,
}

pub(super) fn resolve_allow(
    lua: &Lua,
    cx: &CapabilityCx,
    opts: Option<&Table>,
) -> mlua::Result<AllowSet> {
    let Some(opts) = opts else {
        return Ok(AllowSet {
            names: Vec::new(),
            mcp: None,
            narrowed: None,
        });
    };
    let listed = match opts.get::<LuaValue>("allow")? {
        LuaValue::Nil => {
            return Ok(AllowSet {
                names: Vec::new(),
                mcp: None,
                narrowed: None,
            });
        }
        LuaValue::Table(table) => table,
        _ => {
            return Err(runtime(
                "agent.run allow must be a list of capability names or grants",
            ));
        }
    };
    let mut strings = Vec::new();
    let mut grants = Vec::new();
    for item in listed.sequence_values::<LuaValue>() {
        match item? {
            LuaValue::String(text) => strings.push(text.to_str()?.to_string()),
            LuaValue::Table(grant) => {
                let parsed = lua
                    .from_value::<GrantSpec>(LuaValue::Table(grant))
                    .map_err(|err| runtime(format!("invalid agent.run allow grant: {err}")))?;
                grants.push(parsed);
            }
            _ => {
                return Err(runtime(
                    "agent.run allow entries must be capability names or grants",
                ));
            }
        }
    }
    let mut allow = expand_allow(&strings).map_err(runtime)?;
    for grant in &grants {
        push_unique(
            &mut allow.names,
            grant_tool_name(grant.action).map_err(runtime)?,
        );
    }
    if !grants.is_empty() {
        allow.narrowed = Some(narrow_allow(cx, &grants).map_err(runtime)?);
    }
    if let Some(scope) = &allow.mcp {
        for selector in &scope.entries {
            mcp::selector_within_policy(cx, selector).map_err(runtime)?;
        }
    }
    for name in &allow.names {
        if name == "mcp.search" || name == "mcp.call" || name.starts_with("mcp.") {
            continue;
        }
        let kind = tool_kind(name).expect("expand_allow only returns known tools");
        if !cx.policy.permits_action_kind(kind) {
            return Err(runtime(format!(
                "agent allow `{name}` widens the parent policy"
            )));
        }
    }
    Ok(allow)
}

fn expand_allow(listed: &[String]) -> Result<AllowSet, String> {
    let mut names = Vec::new();
    let mut selectors = Vec::new();
    for item in listed {
        match item.as_str() {
            "fs.*" => {
                for name in ["fs.read", "fs.write", "fs.list", "fs.exists"] {
                    push_unique(&mut names, name.to_string());
                }
            }
            "judge" | "judge.call" => push_unique(&mut names, "judge".into()),
            "fs.read"
            | "fs.write"
            | "fs.list"
            | "fs.exists"
            | "shell.run"
            | "http.request"
            | "workflow.run"
            | "drafts.write"
            | "introspect.run"
            | "introspect.spec"
            | "introspect.workspace" => push_unique(&mut names, item.clone()),
            "introspect.*" => {
                for name in ["introspect.run", "introspect.spec", "introspect.workspace"] {
                    push_unique(&mut names, name.to_string());
                }
            }
            other if other.starts_with("mcp.") => {
                let selector = mcp::parse_mcp_selector(other)?;
                selectors.push(selector);
                push_unique(&mut names, other.to_string());
                push_unique(&mut names, "mcp.search".into());
                push_unique(&mut names, "mcp.call".into());
            }
            other => {
                return Err(format!(
                    "unknown agent allow `{other}`; expected fs.*, fs.read, fs.write, fs.list, fs.exists, shell.run, http.request, judge, workflow.run, drafts.write, introspect.*, introspect.run, introspect.spec, introspect.workspace, mcp.*, mcp.<server>, or mcp.<server>.<tool>"
                ));
            }
        }
    }
    Ok(AllowSet {
        names,
        mcp: (!selectors.is_empty()).then(|| mcp::scope_from(selectors)),
        narrowed: None,
    })
}

fn grant_tool_name(action: ActionKind) -> Result<String, String> {
    let name = match action {
        ActionKind::FsRead => "fs.read",
        ActionKind::FsWrite => "fs.write",
        ActionKind::ShellRun => "shell.run",
        ActionKind::HttpRequest => "http.request",
        ActionKind::JudgeCall => "judge",
        ActionKind::WorkflowRun => "workflow.run",
        ActionKind::DraftsWrite => "drafts.write",
        ActionKind::IntrospectRun => "introspect.run",
        ActionKind::IntrospectSpec => "introspect.spec",
        ActionKind::IntrospectWorkspace => "introspect.workspace",
        other => {
            return Err(format!(
                "agent allow grant `{other}` is not an agent tool; use a capability name"
            ));
        }
    };
    Ok(name.into())
}

fn ask_grants(rules: &[ApprovalRuleSpec]) -> Vec<GrantSpec> {
    rules
        .iter()
        .filter(|rule| rule.effect == RuleEffect::Ask)
        .map(|rule| GrantSpec {
            id: rule.id.clone(),
            action: rule.action,
            when: rule.when.clone(),
            duration: GrantDuration::Ongoing,
            max_uses: None,
        })
        .collect()
}

fn when_unusable(when: &lazyhand_format::WhenSpec) -> bool {
    fn empty(values: &Option<Vec<String>>) -> bool {
        values.as_ref().is_some_and(Vec::is_empty)
    }
    empty(&when.program)
        || empty(&when.dir)
        || empty(&when.path_within)
        || empty(&when.host)
        || empty(&when.provider)
        || empty(&when.secret)
        || empty(&when.custom_name)
        || empty(&when.target)
        || empty(&when.prompt)
        || empty(&when.server)
        || empty(&when.tool)
}

fn narrow_allow(cx: &CapabilityCx, caps: &[GrantSpec]) -> Result<NarrowedAllow, String> {
    let grants = constrain_grants(&cx.effective.grants, caps);
    let asks = constrain_grants(&ask_grants(&cx.effective.approvals.rules), caps);
    for cap in caps {
        let usable = |list: &[GrantSpec]| {
            list.iter()
                .any(|grant| grant.action == cap.action && !when_unusable(&grant.when))
        };
        if usable(&grants) || usable(&asks) {
            continue;
        }
        let mentioned = grants.iter().any(|grant| grant.action == cap.action)
            || asks.iter().any(|grant| grant.action == cap.action);
        if mentioned {
            return Err(format!(
                "agent allow `{}` does not overlap the parent policy",
                cap.action
            ));
        }
        return Err(format!(
            "agent allow `{}` widens the parent policy",
            cap.action
        ));
    }
    Ok(NarrowedAllow { grants, asks })
}

pub(super) fn ceiling_covers(cx: &CapabilityCx, grants: &[GrantSpec], action: &Action) -> bool {
    grants
        .iter()
        .any(|grant| cx.policy.matches_grant(grant, action))
}

fn push_unique(out: &mut Vec<String>, value: String) {
    if !out.iter().any(|existing| existing == &value) {
        out.push(value);
    }
}

fn tool_kind(name: &str) -> Option<ActionKind> {
    match name {
        "fs.read" | "fs.list" | "fs.exists" => Some(ActionKind::FsRead),
        "fs.write" => Some(ActionKind::FsWrite),
        "shell.run" => Some(ActionKind::ShellRun),
        "http.request" => Some(ActionKind::HttpRequest),
        "judge" => Some(ActionKind::JudgeCall),
        "workflow.run" => Some(ActionKind::WorkflowRun),
        "drafts.write" => Some(ActionKind::DraftsWrite),
        "introspect.run" => Some(ActionKind::IntrospectRun),
        "introspect.spec" => Some(ActionKind::IntrospectSpec),
        "introspect.workspace" => Some(ActionKind::IntrospectWorkspace),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allow_expands_fs_star_and_rejects_unknown() {
        let allow = expand_allow(&["fs.*".into(), "judge.call".into()])
            .unwrap()
            .names;
        assert_eq!(
            allow,
            vec![
                "fs.read".to_string(),
                "fs.write".to_string(),
                "fs.list".to_string(),
                "fs.exists".to_string(),
                "judge".to_string(),
            ]
        );
        let err = expand_allow(&["secret.use".into()]).unwrap_err();
        assert!(err.contains("unknown agent allow"), "{err}");
        let introspect = expand_allow(&["introspect.*".into()]).unwrap().names;
        assert_eq!(
            introspect,
            vec![
                "introspect.run".to_string(),
                "introspect.spec".to_string(),
                "introspect.workspace".to_string(),
            ]
        );
    }
}
