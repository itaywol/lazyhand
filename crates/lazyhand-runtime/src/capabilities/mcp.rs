use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use lazyhand_format::{McpAllow, mcp_permits};
use lazyhand_mcp::{DriftClass, McpHub, McpToolInfo, ToolResponse, classify, read_lock};
use lazyhand_policy::Action;
use lazyhand_telemetry::{EventKind, SpanStatus, redact_json_value};
use mlua::{Lua, LuaSerdeExt, Value as LuaValue};
use serde_json::{Value as JsonValue, json};

use crate::capabilities::{CapSpec, Capability, CapabilityCx};
use crate::engine::RunMode;

const SEARCH_LIMIT: usize = 32;
const INVALID_PARAMS: i64 = -32602;

#[derive(Debug, Clone)]
pub(crate) struct McpToolFixture {
    pub server: String,
    pub name: String,
    pub description: String,
    pub input_schema: JsonValue,
}

#[derive(Debug, Clone)]
pub(crate) struct McpCallFixture {
    pub server: String,
    pub tool: String,
    pub result: Option<JsonValue>,
    pub error_code: Option<i64>,
    pub error_message: Option<String>,
    pub used: bool,
}

#[derive(Debug, Default)]
pub(crate) struct McpState {
    broken: HashMap<(String, String), JsonValue>,
    noted: HashSet<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum McpSelector {
    All,
    Server(String),
    Tool { server: String, tool: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct McpScope {
    pub(crate) entries: Vec<McpSelector>,
}

impl McpScope {
    pub(crate) fn permits_tool(&self, server: &str, tool: &str) -> bool {
        self.entries.iter().any(|entry| match entry {
            McpSelector::All => true,
            McpSelector::Server(name) => name == server,
            McpSelector::Tool {
                server: name,
                tool: allowed,
            } => name == server && allowed == tool,
        })
    }
}

pub(crate) enum McpFail {
    Drift(JsonValue),
    Message(String),
}

impl McpFail {
    fn message(err: impl std::fmt::Display) -> Self {
        McpFail::Message(err.to_string())
    }
}

pub(crate) struct McpCapability;

impl Capability for McpCapability {
    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let tbl = lua.create_table()?;
        let cx_call = Arc::clone(&cx);
        tbl.set(
            "call",
            lua.create_async_function(
                move |lua, (server, tool, args): (String, String, Option<LuaValue>)| {
                    let cx = Arc::clone(&cx_call);
                    async move {
                        let args = lua_args(&lua, args)?;
                        let value = mcp_call(&cx, &server, &tool, &args, None)
                            .await
                            .map_err(|err| fail_lua(&cx, err))?;
                        lua.to_value(&value)
                    }
                },
            )?,
        )?;
        let cx_list = Arc::clone(&cx);
        tbl.set(
            "list",
            lua.create_async_function(move |lua, server: String| {
                let cx = Arc::clone(&cx_list);
                async move {
                    let value = mcp_list(&cx, &server)
                        .await
                        .map_err(|err| fail_lua(&cx, err))?;
                    lua.to_value(&value)
                }
            })?,
        )?;
        let cx_search = Arc::clone(&cx);
        tbl.set(
            "search",
            lua.create_async_function(move |lua, query: String| {
                let cx = Arc::clone(&cx_search);
                async move {
                    let value = mcp_search(&cx, &query, None)
                        .await
                        .map_err(|err| fail_lua(&cx, err))?;
                    lua.to_value(&value)
                }
            })?,
        )?;
        lua.globals().set("mcp", tbl)
    }
}

pub(crate) fn parse_mcp_selector(item: &str) -> Result<McpSelector, String> {
    let Some(rest) = item.strip_prefix("mcp.") else {
        return Err(format!("unknown agent allow `{item}`"));
    };
    if rest == "*" {
        return Ok(McpSelector::All);
    }
    match rest.split_once('.') {
        None if !rest.is_empty() => Ok(McpSelector::Server(rest.to_string())),
        Some((server, tool)) if !server.is_empty() && !tool.is_empty() => Ok(McpSelector::Tool {
            server: server.to_string(),
            tool: tool.to_string(),
        }),
        _ => Err(format!(
            "unknown agent allow `{item}`; expected mcp.*, mcp.<server>, or mcp.<server>.<tool>"
        )),
    }
}

pub(crate) fn scope_from(entries: Vec<McpSelector>) -> McpScope {
    McpScope { entries }
}

pub(crate) fn selector_within_policy(
    cx: &CapabilityCx,
    selector: &McpSelector,
) -> Result<(), String> {
    let mcp = &cx.effective.mcp;
    match selector {
        McpSelector::All => {
            if mcp.is_empty() || !mcp.keys().any(|server| server_covered(cx, server)) {
                Err("agent allow `mcp.*` widens the parent policy".into())
            } else {
                Ok(())
            }
        }
        McpSelector::Server(server) => {
            if !mcp.contains_key(server) || !server_covered(cx, server) {
                Err(format!(
                    "agent allow `mcp.{server}` widens the parent policy"
                ))
            } else {
                Ok(())
            }
        }
        McpSelector::Tool { server, tool } => {
            if !mcp_permits(mcp, server, tool) || !call_covered(cx, server, tool) {
                Err(format!(
                    "agent allow `mcp.{server}.{tool}` widens the parent policy"
                ))
            } else {
                Ok(())
            }
        }
    }
}

pub(crate) async fn mcp_call(
    cx: &CapabilityCx,
    server: &str,
    tool: &str,
    args: &JsonValue,
    scope: Option<&McpScope>,
) -> Result<JsonValue, McpFail> {
    ensure_declared(cx, server, tool)?;
    if let Some(scope) = scope
        && !scope.permits_tool(server, tool)
    {
        return Err(McpFail::Message(format!(
            "`{server}.{tool}` is outside this agent allow"
        )));
    }
    ensure_restricted_mcp_allowed(cx, server)?;
    let mut opened = cx
        .open_capability(
            mcp_action("call", server, tool),
            CapSpec {
                span_name: "mcp.call",
                step_label: "mcp.call",
                step_detail: format!("{server}.{tool}"),
                reason: format!("mcp.call {server}.{tool}"),
                attributes: std::collections::BTreeMap::from([
                    ("capability".into(), json!("mcp")),
                    ("action.kind".into(), json!("mcp.call")),
                    ("server".into(), json!(server)),
                    ("tool".into(), json!(tool)),
                    ("target".into(), json!(format!("{server}.{tool}"))),
                ]),
            },
        )
        .await
        .map_err(McpFail::message)?;
    let result = invoke_call(cx, server, tool, args).await;
    if let Err(McpFail::Drift(value)) = &result {
        opened.span.set_attr("drift", json!("breaking"));
        opened.span.set_status(SpanStatus::Error);
        let _ = value;
    } else if result.is_err() {
        opened.span.set_status(SpanStatus::Error);
    }
    opened.span.finish();
    result
}

pub(crate) async fn mcp_list(cx: &CapabilityCx, server: &str) -> Result<JsonValue, McpFail> {
    if !cx.effective.mcp.contains_key(server) {
        return Err(McpFail::Message(format!(
            "mcp server `{server}` is not in the manifest allowlist"
        )));
    }
    ensure_restricted_mcp_allowed(cx, server)?;
    let mut opened = cx
        .open_capability(
            mcp_action("list", server, ""),
            CapSpec {
                span_name: "mcp.list",
                step_label: "mcp.list",
                step_detail: server.to_string(),
                reason: format!("mcp.list {server}"),
                attributes: std::collections::BTreeMap::from([
                    ("capability".into(), json!("mcp")),
                    ("action.kind".into(), json!("mcp.list")),
                    ("server".into(), json!(server)),
                    ("target".into(), json!(server)),
                ]),
            },
        )
        .await
        .map_err(McpFail::message)?;
    let result = catalog(cx, server)
        .await
        .map(|tools| JsonValue::Array(tools.into_iter().map(tool_json).collect()));
    if result.is_err() {
        opened.span.set_status(SpanStatus::Error);
    }
    opened.span.finish();
    result
}

pub(crate) async fn mcp_search(
    cx: &CapabilityCx,
    query: &str,
    scope: Option<&McpScope>,
) -> Result<JsonValue, McpFail> {
    for server in cx.effective.mcp.keys() {
        if scope.is_some_and(|scope| {
            !scope.entries.iter().any(|entry| match entry {
                McpSelector::All => true,
                McpSelector::Server(name) => name == server,
                McpSelector::Tool { server: name, .. } => name == server,
            })
        }) {
            continue;
        }
        ensure_restricted_mcp_allowed(cx, server)?;
    }
    if scope.is_some() {
        let action = mcp_action("search", "", "");
        if let Some(reason) = cx.policy.explicit_denial(&action) {
            return Err(McpFail::Message(reason));
        }
        let mut span = cx.trace.start_span(
            "mcp.search",
            std::collections::BTreeMap::from([
                ("capability".into(), json!("mcp")),
                ("action.kind".into(), json!("mcp.search")),
                ("query".into(), json!(query)),
                ("target".into(), json!(query)),
            ]),
        );
        let result = search_tools(cx, query, scope).await;
        if result.is_err() {
            span.set_status(SpanStatus::Error);
        }
        span.finish();
        return result;
    }
    let mut opened = cx
        .open_capability(
            mcp_action("search", "", ""),
            CapSpec {
                span_name: "mcp.search",
                step_label: "mcp.search",
                step_detail: query.to_string(),
                reason: format!("mcp.search {query}"),
                attributes: std::collections::BTreeMap::from([
                    ("capability".into(), json!("mcp")),
                    ("action.kind".into(), json!("mcp.search")),
                    ("query".into(), json!(query)),
                    ("target".into(), json!(query)),
                ]),
            },
        )
        .await
        .map_err(McpFail::message)?;
    let result = search_tools(cx, query, scope).await;
    if result.is_err() {
        opened.span.set_status(SpanStatus::Error);
    }
    opened.span.finish();
    result
}

pub(crate) fn load_hub(
    root: &std::path::Path,
    secrets: Arc<dyn lazyhand_secrets::SecretProvider>,
) -> McpHub {
    McpHub::load(root, secrets)
}

pub(super) fn authoring_inventory(cx: &CapabilityCx) -> JsonValue {
    let servers: BTreeSet<_> = cx.mcp.configured_servers().collect();
    let declared_servers: BTreeSet<_> = cx.effective.mcp.keys().map(String::as_str).collect();
    let mut inventory = serde_json::Map::new();
    for &server in servers.union(&declared_servers) {
        let configured = servers.contains(server);
        let allow = cx.effective.mcp.get(server);
        let transport_allowed =
            crate::process::isolation::ensure_mcp_server_allowed(&cx.mcp, server).is_ok();
        let tools: BTreeSet<_> = match allow {
            Some(McpAllow::Tools(names)) if configured && transport_allowed => names
                .iter()
                .filter(|tool| {
                    !tool.is_empty() && !tool.contains('*') && call_covered(cx, server, tool)
                })
                .collect(),
            _ => BTreeSet::new(),
        };
        inventory.insert(
            server.to_string(),
            json!({
                "configured": configured,
                "declared": allow.is_some(),
                "transport_allowed": transport_allowed,
                "tools": tools,
            }),
        );
    }
    JsonValue::Object(inventory)
}

fn ensure_declared(cx: &CapabilityCx, server: &str, tool: &str) -> Result<(), McpFail> {
    if mcp_permits(&cx.effective.mcp, server, tool) {
        Ok(())
    } else {
        Err(McpFail::Message(format!(
            "mcp tool `{server}.{tool}` is not in the manifest allowlist"
        )))
    }
}

fn ensure_restricted_mcp_allowed(cx: &CapabilityCx, server: &str) -> Result<(), McpFail> {
    if cx.mode != RunMode::Normal || !crate::process::isolation::is_restricted(cx) {
        return Ok(());
    }
    crate::process::isolation::ensure_mcp_server_allowed(&cx.mcp, server).map_err(McpFail::Message)
}

async fn invoke_call(
    cx: &CapabilityCx,
    server: &str,
    tool: &str,
    args: &JsonValue,
) -> Result<JsonValue, McpFail> {
    if cx.mode == RunMode::DryRun {
        return Ok(json!({ "dry_run": true, "server": server, "tool": tool, "arguments": args }));
    }
    let _ = catalog(cx, server).await?;
    if let Some(drift) = cx
        .mcp_state
        .lock()
        .unwrap()
        .broken
        .get(&(server.to_string(), tool.to_string()))
        .cloned()
    {
        return Err(McpFail::Drift(drift));
    }
    if cx.mode == RunMode::Test {
        let _ = cx.mcp.register_secrets(server, cx.trace.redactor()).await;
        if let Some(mocks) = &cx.test_mocks {
            mocks.calls.lock().unwrap().mcp += 1;
            mocks.record(
                cx.trace.redactor(),
                crate::capabilities::CallRecord {
                    capability: "mcp.call".into(),
                    target: Some(format!("{server}.{tool}")),
                    args: Some(args.clone()),
                    ..Default::default()
                },
            );
            return mock_call(cx, mocks, server, tool).await;
        }
        return Err(McpFail::Message(format!(
            "no mcp mock for `{server}.{tool}`"
        )));
    }
    ensure_restricted_mcp_allowed(cx, server)?;
    match cx
        .mcp
        .call_tool(server, tool, args, cx.trace.redactor(), &cx.cancel)
        .await
    {
        Ok(ToolResponse::Result(value)) => Ok(value),
        Ok(ToolResponse::Rpc(error)) if error.code == INVALID_PARAMS => Err(note_drift(
            cx,
            server,
            tool,
            &format!("invalid params: {}", error.message),
            None,
            None,
        )),
        Ok(ToolResponse::Rpc(error)) => Err(McpFail::Message(error.to_string())),
        Err(err) => Err(McpFail::Message(cx.trace.redactor().redact(&err))),
    }
}

async fn mock_call(
    cx: &CapabilityCx,
    mocks: &crate::capabilities::TestMockState,
    server: &str,
    tool: &str,
) -> Result<JsonValue, McpFail> {
    let fixture = {
        let mut calls = mocks.mcp_calls.lock().unwrap();
        let index = calls
            .iter()
            .position(|call| !call.used && call.server == server && call.tool == tool)
            .or_else(|| {
                calls
                    .iter()
                    .rposition(|call| call.server == server && call.tool == tool)
            });
        let Some(index) = index else {
            return Err(McpFail::Message(format!(
                "no mcp mock for `{server}.{tool}`"
            )));
        };
        calls[index].used = true;
        calls[index].clone()
    };
    if fixture.error_code == Some(INVALID_PARAMS) {
        return Err(note_drift(
            cx,
            server,
            tool,
            &format!(
                "invalid params: {}",
                fixture.error_message.unwrap_or_default()
            ),
            None,
            None,
        ));
    }
    if let Some(code) = fixture.error_code {
        return Err(McpFail::Message(format!(
            "json-rpc {code} ({})",
            fixture.error_message.unwrap_or_default()
        )));
    }
    let value = fixture.result.unwrap_or(JsonValue::Null);
    Ok(redact_json_value(cx.trace.redactor(), value))
}

async fn search_tools(
    cx: &CapabilityCx,
    query: &str,
    scope: Option<&McpScope>,
) -> Result<JsonValue, McpFail> {
    let needle = query.trim().to_ascii_lowercase();
    let mut matches = Vec::new();
    for server in cx.effective.mcp.keys() {
        if scope.is_some_and(|scope| {
            !scope.entries.iter().any(|entry| match entry {
                McpSelector::All => true,
                McpSelector::Server(name) => name == server,
                McpSelector::Tool { server: name, .. } => name == server,
            })
        }) {
            continue;
        }
        let tools = catalog(cx, server).await?;
        for tool in tools {
            if scope.is_some_and(|scope| !scope.permits_tool(server, &tool.name)) {
                continue;
            }
            if !call_covered(cx, server, &tool.name) {
                continue;
            }
            let haystack = format!("{} {}", tool.name, tool.description).to_ascii_lowercase();
            if !needle.is_empty() && !haystack.contains(&needle) {
                continue;
            }
            matches.push(json!({
                "server": server,
                "name": tool.name,
                "description": clip(&tool.description),
                "input_schema": tool.input_schema,
            }));
            if matches.len() == SEARCH_LIMIT {
                return Ok(JsonValue::Array(matches));
            }
        }
    }
    Ok(JsonValue::Array(matches))
}

async fn catalog(cx: &CapabilityCx, server: &str) -> Result<Vec<McpToolInfo>, McpFail> {
    let live = fetch_tools(cx, server).await?;
    let lock = read_lock(cx.pkg.root.as_std_path()).map_err(McpFail::Message)?;
    let allow = cx.effective.mcp.get(server);
    let mut out = Vec::new();
    for tool in live {
        if allow.is_some_and(|allow| !allow.permits(&tool.name)) {
            continue;
        }
        if let Some(pin) = lock.as_ref().and_then(|lock| lock.tool(server, &tool.name)) {
            match classify(pin, &tool.input_schema) {
                DriftClass::Match => {}
                DriftClass::Additive { reason } => note_warning(
                    cx,
                    server,
                    &tool.name,
                    &reason,
                    Some(pin.schema_sha256.clone()),
                    Some(lazyhand_mcp::schema_sha256(&tool.input_schema)),
                ),
                DriftClass::Breaking { reason } => {
                    let _ = note_drift(
                        cx,
                        server,
                        &tool.name,
                        &reason,
                        Some(pin.schema_sha256.clone()),
                        Some(lazyhand_mcp::schema_sha256(&tool.input_schema)),
                    );
                }
            }
        } else if lock.is_some() {
            match allow {
                Some(McpAllow::Tools(_)) => {
                    let _ = note_drift(cx, server, &tool.name, "unpinned tool", None, None);
                }
                Some(McpAllow::All) | None => {
                    note_warning(cx, server, &tool.name, "unpinned tool", None, None);
                }
            }
        }
        if !cx
            .mcp_state
            .lock()
            .unwrap()
            .broken
            .contains_key(&(server.to_string(), tool.name.clone()))
        {
            out.push(tool);
        }
    }
    if let Some(lock) = &lock
        && let Some(pinned) = lock.servers.get(server)
    {
        for name in pinned.tools.keys() {
            if allow.is_some_and(|allow| !allow.permits(name)) {
                continue;
            }
            if out.iter().any(|tool| tool.name == *name)
                || cx
                    .mcp_state
                    .lock()
                    .unwrap()
                    .broken
                    .contains_key(&(server.to_string(), name.clone()))
            {
                continue;
            }
            let _ = note_drift(cx, server, name, "tool removed or renamed", None, None);
        }
    }
    Ok(out)
}

async fn fetch_tools(cx: &CapabilityCx, server: &str) -> Result<Vec<McpToolInfo>, McpFail> {
    if cx.mode == RunMode::Test {
        let Some(mocks) = &cx.test_mocks else {
            return Ok(Vec::new());
        };
        let tools = mocks
            .mcp_tools
            .lock()
            .unwrap()
            .iter()
            .filter(|tool| tool.server == server)
            .map(|tool| McpToolInfo {
                name: tool.name.clone(),
                description: tool.description.clone(),
                input_schema: tool.input_schema.clone(),
            })
            .collect();
        return Ok(tools);
    }
    if cx.mode == RunMode::DryRun {
        return Ok(Vec::new());
    }
    ensure_restricted_mcp_allowed(cx, server)?;
    cx.mcp
        .list_tools(server, cx.trace.redactor(), &cx.cancel)
        .await
        .map_err(|err| McpFail::Message(cx.trace.redactor().redact(&err)))
}

fn note_warning(
    cx: &CapabilityCx,
    server: &str,
    tool: &str,
    reason: &str,
    locked: Option<String>,
    live: Option<String>,
) {
    let key = (server.to_string(), tool.to_string());
    let mut state = cx.mcp_state.lock().unwrap();
    if !state.noted.insert(key) {
        return;
    }
    drop(state);
    cx.trace.emit(
        EventKind::McpDriftWarning,
        drift_body(server, tool, "additive", reason, locked, live),
    );
}

fn note_drift(
    cx: &CapabilityCx,
    server: &str,
    tool: &str,
    reason: &str,
    locked: Option<String>,
    live: Option<String>,
) -> McpFail {
    let body = drift_body(server, tool, "breaking", reason, locked, live);
    let key = (server.to_string(), tool.to_string());
    let mut state = cx.mcp_state.lock().unwrap();
    let fresh = state.noted.insert(key.clone());
    state.broken.insert(key, body.clone());
    drop(state);
    if fresh {
        cx.trace.emit(EventKind::McpDrift, body.clone());
    }
    McpFail::Drift(body)
}

fn drift_body(
    server: &str,
    tool: &str,
    change: &str,
    reason: &str,
    locked: Option<String>,
    live: Option<String>,
) -> JsonValue {
    json!({
        "kind": "mcp.drift",
        "server": server,
        "tool": tool,
        "change": change,
        "reason": reason,
        "locked_sha256": locked,
        "live_sha256": live,
    })
}

fn tool_json(tool: McpToolInfo) -> JsonValue {
    json!({
        "name": tool.name,
        "description": clip(&tool.description),
        "input_schema": tool.input_schema,
    })
}

fn clip(text: &str) -> String {
    let mut chars = text.chars();
    let clipped: String = chars.by_ref().take(160).collect();
    if chars.next().is_some() {
        format!("{clipped}…")
    } else {
        clipped
    }
}

fn mcp_action(method: &str, server: &str, tool: &str) -> Action {
    Action::Mcp {
        method: method.to_string(),
        server: server.to_string(),
        tool: tool.to_string(),
    }
}

fn call_covered(cx: &CapabilityCx, server: &str, tool: &str) -> bool {
    matches!(
        cx.policy.evaluate(&mcp_action("call", server, tool)),
        lazyhand_policy::Verdict::Allow { .. } | lazyhand_policy::Verdict::Ask { .. }
    )
}

fn server_covered(cx: &CapabilityCx, server: &str) -> bool {
    match cx.effective.mcp.get(server) {
        Some(McpAllow::All) => call_covered(cx, server, "*") || grant_matches_server(cx, server),
        Some(McpAllow::Tools(tools)) => tools.iter().any(|tool| call_covered(cx, server, tool)),
        None => false,
    }
}

fn grant_matches_server(cx: &CapabilityCx, server: &str) -> bool {
    cx.effective.grants.iter().any(|grant| {
        matches!(
            grant.action,
            lazyhand_format::ActionKind::Mcp | lazyhand_format::ActionKind::McpCall
        ) && grant
            .when
            .server
            .as_ref()
            .is_none_or(|servers| servers.iter().any(|item| item == "*" || item == server))
    }) || cx.effective.approvals.rules.iter().any(|rule| {
        matches!(
            rule.action,
            lazyhand_format::ActionKind::Mcp | lazyhand_format::ActionKind::McpCall
        ) && rule.effect != lazyhand_format::RuleEffect::Deny
            && rule
                .when
                .server
                .as_ref()
                .is_none_or(|servers| servers.iter().any(|item| item == "*" || item == server))
    })
}

fn lua_args(lua: &Lua, args: Option<LuaValue>) -> mlua::Result<JsonValue> {
    match args {
        None | Some(LuaValue::Nil) => Ok(json!({})),
        Some(value) => lua.from_value(value),
    }
}

fn fail_lua(cx: &CapabilityCx, err: McpFail) -> mlua::Error {
    match err {
        McpFail::Message(message) => mlua::Error::RuntimeError(message),
        McpFail::Drift(value) => {
            let message = value
                .get("reason")
                .and_then(JsonValue::as_str)
                .unwrap_or("mcp schema drift")
                .to_string();
            let target = value
                .get("tool")
                .and_then(JsonValue::as_str)
                .map(str::to_string);
            cx.fail(crate::capabilities::fault::Fault {
                target,
                run_id: Some(cx.run_id.clone()),
                detail: Some(value),
                ..crate::capabilities::fault::Fault::bare(
                    crate::capabilities::fault::KIND_DRIFT,
                    message,
                )
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::test_runner::run_lua_tests;
    use camino::Utf8Path;
    use lazyhand_format::WorkflowPackage;
    use lazyhand_mcp::{McpLock, ServerLock, ToolPin, write_lock};
    use lazyhand_secrets::MapSecretProvider;

    const BASE_SCHEMA: &str =
        r#"{"type":"object","required":["id"],"properties":{"id":{"type":"string"}}}"#;

    #[tokio::test]
    async fn direct_calls_agent_bridge_and_drift() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[mcp.github]\ncommand = \"true\"\nenv = { TOKEN = { secret = \"GH_TOKEN\" } }\n",
        )
        .unwrap();
        std::fs::write(
            root.join("manifest.yaml"),
            r#"
schema: lazyhand/1
name: mcp-workflow
version: 0.1.0
inputs:
  mode: { type: string, required: false }
  task: { type: string, required: false }
  allow: { type: array, required: false }
mcp:
  github: ["get_pull_request"]
grants:
  - action: mcp
    when: { server: [github] }
  - action: mcp.search
  - action: introspect.run
providers:
  default: mock
  allow: [mock]
"#,
        )
        .unwrap();
        std::fs::create_dir_all(root.join("prompts")).unwrap();
        std::fs::write(
            root.join("prompts/investigate.md"),
            r#"---
name: investigate
inputs:
  task: { type: string, max_chars: 40 }
output:
  type: object
  additionalProperties: false
  required: [summary]
  properties:
    summary: { type: string }
---
Task: {{ task }}
"#,
        )
        .unwrap();
        std::fs::write(
            root.join("workflow.lua"),
            r#"
function workflow.main(inputs)
  if inputs.mode == "agent" then
    return agent.run("investigate", {
      inputs = { task = inputs.task },
      allow = inputs.allow or { "mcp.*" },
    })
  end
  if inputs.mode == "call" then
    local value = mcp.call("github", "get_pull_request", { id = "1" })
    local found = mcp.search("pull")
    return { title = value.title, hits = #found }
  end
  local ok, err = pcall(mcp.call, "github", "get_pull_request", { id = "1" })
  local kind, reason = nil, tostring(err)
  if not ok and type(err) == "table" then
    kind = err.kind
    reason = err.reason or tostring(err)
  end
  local trace = introspect.run()
  local warning = false
  for _, ev in ipairs(trace.events) do
    if ev.event == "mcp.drift.warning" or ev.event == "mcp.drift" then
      warning = true
    end
  end
  return { ok = ok, kind = kind, reason = reason, warning = warning }
end
"#,
        )
        .unwrap();
        std::fs::create_dir_all(root.join("tests")).unwrap();
        std::fs::write(
            root.join("tests/mcp.test.lua"),
            r#"
local t = require("lazyhand.test")

local function base_tool(schema)
  return {
    server = "github",
    name = "get_pull_request",
    description = "Get a pull request",
    input_schema = schema,
  }
end

t.test("direct call redacts secrets and search stays compact", function()
  t.mock.mcp({
    tools = { base_tool({ type = "object", required = { "id" }, properties = { id = { type = "string" } } }) },
    calls = { { server = "github", tool = "get_pull_request", result = { title = "super-secret-token" } } },
  })
  local out = t.run({ mode = "call" })
  t.expect(out.title):equals("[redacted]")
  t.expect(out.hits):equals(1)
  local function contains_secret(value)
    if type(value) == "string" then
      return string.find(value, "super-secret-token", 1, true) ~= nil
    end
    if type(value) ~= "table" then return false end
    for _, item in pairs(value) do
      if contains_secret(item) then return true end
    end
    return false
  end
  if contains_secret(t.trace) then
    error("secret leaked into the trace")
  end
  local run_id, parent
  for _, span in ipairs(t.trace) do
    if span.name == "lazyhand.run" then run_id = span.span_id end
  end
  for _, span in ipairs(t.trace) do
    if span.name == "mcp.call" then parent = span.parent_span_id end
  end
  t.expect(parent):equals(run_id)
end)

t.test("agent meta-tools record the exact call", function()
  t.mock.mcp({
    tools = { base_tool({ type = "object", required = { "id" }, properties = { id = { type = "string" } } }) },
    calls = { { server = "github", tool = "get_pull_request", result = { title = "ok" } } },
  })
  t.mock.agent("investigate", {
    turns = {
      { tool_calls = { { name = "mcp.search", arguments = { query = "pull" } } } },
      { tool_calls = { { name = "mcp.call", arguments = { server = "github", tool = "get_pull_request", arguments = { id = "1" } } } } },
      { content = { summary = "filed" } },
    }
  })
  local out = t.run({ mode = "agent", task = "look" })
  t.expect(out.stop_reason):equals("finished")
  t.expect(out.steps[1].tool):equals("mcp.search")
  t.expect(out.steps[1].ok):is_true()
  t.expect(out.steps[2].tool):equals("mcp.call")
  t.expect(out.steps[2].ok):is_true()
  t.expect(out.artifact.summary):equals("filed")
  local agent_id
  for _, span in ipairs(t.trace) do
    if span.name == "lazyhand.agent" then agent_id = span.span_id end
  end
  local nested = false
  for _, span in ipairs(t.trace) do
    if span.name == "mcp.call" and span.parent_span_id == agent_id then nested = true end
  end
  t.expect(nested):is_true()
end)

t.test("breaking schema is catchable drift", function()
  t.mock.mcp({
    tools = { base_tool({
      type = "object",
      required = { "id", "force" },
      properties = { id = { type = "string" }, force = { type = "boolean" } },
    }) },
    calls = { { server = "github", tool = "get_pull_request", result = { title = "nope" } } },
  })
  local out = t.run({ mode = "drift" })
  t.expect(out.ok):is_false()
  t.expect(out.kind):equals("mcp.drift")
  t.expect(out.reason):contains("force")
end)

t.test("invalid params are catchable drift", function()
  t.mock.mcp({
    tools = { base_tool({ type = "object", required = { "id" }, properties = { id = { type = "string" } } }) },
    calls = { { server = "github", tool = "get_pull_request", error = { code = -32602, message = "bad id" } } },
  })
  local out = t.run({ mode = "drift" })
  t.expect(out.ok):is_false()
  t.expect(out.kind):equals("mcp.drift")
  t.expect(out.reason):contains("invalid params")
end)

t.test("additive schema change warns and still returns", function()
  t.mock.mcp({
    tools = { base_tool({
      type = "object",
      required = { "id" },
      properties = { id = { type = "string" }, draft = { type = "boolean" } },
    }) },
    calls = { { server = "github", tool = "get_pull_request", result = { title = "open" } } },
  })
  local out = t.run({ mode = "drift" })
  t.expect(out.ok):is_true()
  t.expect(out.warning):is_true()
end)

t.test("agent allow cannot name a tool outside the manifest", function()
  t.mock.agent("investigate", { turns = { { content = { summary = "nope" } } } })
  local ok, err = pcall(function()
    t.run({ mode = "agent", task = "look", allow = { "mcp.other.tool" } })
  end)
  t.expect(ok):is_false()
  t.expect(tostring(err)):contains("widens")
end)
"#,
        )
        .unwrap();
        let schema: serde_json::Value = serde_json::from_str(BASE_SCHEMA).unwrap();
        let mut tools = std::collections::BTreeMap::new();
        tools.insert("get_pull_request".into(), ToolPin::from_schema(&schema));
        let mut servers = std::collections::BTreeMap::new();
        servers.insert("github".into(), ServerLock { tools });
        write_lock(
            root,
            &McpLock {
                schema: lazyhand_mcp::LOCK_SCHEMA.into(),
                servers,
            },
        )
        .unwrap();

        let pkg = WorkflowPackage::load(Utf8Path::from_path(root).unwrap()).unwrap();
        let missing = crate::check_package(&pkg);
        assert!(
            missing
                .iter()
                .all(|diag| diag.level != lazyhand_format::DiagnosticLevel::Error),
            "{missing:?}"
        );
        let suite = run_lua_tests(
            &pkg,
            Arc::new(MapSecretProvider::new().with("GH_TOKEN", "super-secret-token")),
        )
        .await
        .unwrap();
        assert!(suite.all_passed(), "{suite:?}");

        std::fs::remove_file(root.join(lazyhand_mcp::LOCK_FILE)).unwrap();
        let unlocked = WorkflowPackage::load(Utf8Path::from_path(root).unwrap()).unwrap();
        let diags = crate::check_package(&unlocked);
        assert!(
            diags.iter().any(|diag| diag.code == "mcp.lock_missing"),
            "{diags:?}"
        );
    }
}
