mod config;
mod drift;
mod http;
mod lock;
mod protocol;
mod session;
mod stdio;

pub use config::{McpConfig, McpServerConfig, SecretOrLiteral};
pub use drift::{DriftClass, SchemaShape, classify, schema_sha256, schema_shape};
pub use lock::{
    LOCK_FILE, LOCK_SCHEMA, LockIssue, McpLock, ServerLock, ToolPin, build_lock, read_lock,
    verify_declared, write_lock, write_workflow_lock,
};
pub use protocol::{JSONRPC, McpToolInfo, PROTOCOL_VERSION, RpcError, ToolResponse};
pub use session::McpHub;

fn redact_json(
    redactor: &lazyhand_secrets::Redactor,
    value: &serde_json::Value,
) -> serde_json::Value {
    match value {
        serde_json::Value::String(text) => serde_json::Value::String(redactor.redact(text)),
        serde_json::Value::Array(items) => serde_json::Value::Array(
            items
                .iter()
                .map(|item| redact_json(redactor, item))
                .collect(),
        ),
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, item) in map {
                out.insert(key.clone(), redact_json(redactor, item));
            }
            serde_json::Value::Object(out)
        }
        other => other.clone(),
    }
}

fn redact_text(redactor: &lazyhand_secrets::Redactor, text: impl AsRef<str>) -> String {
    redactor.redact(text.as_ref())
}
