/// `LazyhandError.kind` values raised to Lua.
pub const LUA_ERROR_KINDS: &[&str] = &[
    "denied",
    "capability_error",
    "child_failed",
    "timeout",
    "limit",
    "mcp.drift",
];

pub const LUA_ERROR_DENIED: &str = LUA_ERROR_KINDS[0];
pub const LUA_ERROR_CAPABILITY: &str = LUA_ERROR_KINDS[1];
pub const LUA_ERROR_CHILD: &str = LUA_ERROR_KINDS[2];
pub const LUA_ERROR_TIMEOUT: &str = LUA_ERROR_KINDS[3];
pub const LUA_ERROR_LIMIT: &str = LUA_ERROR_KINDS[4];
pub const LUA_ERROR_DRIFT: &str = LUA_ERROR_KINDS[5];

/// Successful `agent.run` stop reasons.
pub const AGENT_RESULT_STOP_REASONS: &[&str] =
    &["finished", "timeout", "cancelled", "invalid_output"];

/// `LazyhandError.stop_reason` values, including limit faults.
pub const AGENT_ERROR_STOP_REASONS: &[&str] = &[
    "finished",
    "timeout",
    "cancelled",
    "invalid_output",
    "max_steps",
    "max_tokens",
];

pub fn lua_literal_union(values: &[&str]) -> String {
    values
        .iter()
        .map(|value| format!("\"{value}\""))
        .collect::<Vec<_>>()
        .join("|")
}
