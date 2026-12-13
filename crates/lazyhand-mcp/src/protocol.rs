use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const JSONRPC: &str = "2.0";
pub const PROTOCOL_VERSION: &str = "2025-03-26";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "json-rpc {} ({})", self.code, self.message)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ToolResponse {
    Result(Value),
    Rpc(RpcError),
}

#[derive(Debug, Serialize)]
struct Outgoing<'a> {
    jsonrpc: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<u64>,
    method: &'a str,
    #[serde(skip_serializing_if = "Value::is_null")]
    params: &'a Value,
}

#[derive(Debug, Deserialize)]
struct Incoming {
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<IncomingError>,
}

#[derive(Debug, Deserialize)]
struct IncomingError {
    code: i64,
    #[serde(default)]
    message: String,
}

pub fn encode_request(id: u64, method: &str, params: &Value) -> String {
    let msg = Outgoing {
        jsonrpc: JSONRPC,
        id: Some(id),
        method,
        params,
    };
    serde_json::to_string(&msg).unwrap_or_else(|_| "{}".into())
}

pub fn encode_notification(method: &str, params: &Value) -> String {
    let msg = Outgoing {
        jsonrpc: JSONRPC,
        id: None,
        method,
        params,
    };
    serde_json::to_string(&msg).unwrap_or_else(|_| "{}".into())
}

pub fn initialize_params() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": {},
        "clientInfo": { "name": "lazyhand", "version": env!("CARGO_PKG_VERSION") }
    })
}

pub struct DecodedResponse {
    pub id: Option<u64>,
    pub body: Result<Value, RpcError>,
}

pub fn decode_response(bytes: &str) -> Result<Option<DecodedResponse>, String> {
    let incoming: Incoming =
        serde_json::from_str(bytes).map_err(|err| format!("invalid MCP response: {err}"))?;
    if incoming.result.is_none() && incoming.error.is_none() {
        return Ok(None);
    }
    let id = match incoming.id {
        Some(Value::Number(number)) => number.as_u64(),
        Some(Value::String(text)) => text.parse().ok(),
        _ => None,
    };
    let body = if let Some(error) = incoming.error {
        Err(RpcError {
            code: error.code,
            message: error.message,
        })
    } else {
        Ok(incoming.result.unwrap_or(Value::Null))
    };
    Ok(Some(DecodedResponse { id, body }))
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct McpToolInfo {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

pub fn parse_tools(result: &Value) -> Result<Vec<McpToolInfo>, String> {
    let tools = result
        .get("tools")
        .and_then(Value::as_array)
        .ok_or_else(|| "tools/list response has no tools array".to_string())?;
    let mut out = Vec::new();
    for tool in tools {
        let name = tool
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| "MCP tool is missing a name".to_string())?
            .to_string();
        let description = tool
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let input_schema = tool
            .get("inputSchema")
            .cloned()
            .unwrap_or_else(|| json!({ "type": "object" }));
        out.push(McpToolInfo {
            name,
            description,
            input_schema,
        });
    }
    Ok(out)
}
