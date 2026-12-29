use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use indexmap::IndexMap;
use lazyhand_secrets::{Redactor, SecretName, SecretProvider};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::config::{McpConfig, SecretOrLiteral};
use crate::http::HttpTransport;
use crate::protocol::{self, McpToolInfo, ToolResponse};
use crate::stdio::StdioTransport;
use crate::{redact_json, redact_text};

enum Transport {
    Stdio(StdioTransport),
    Http(HttpTransport),
}

impl Transport {
    async fn request(&mut self, method: &str, params: &Value) -> Result<ToolResponse, String> {
        match self {
            Transport::Stdio(transport) => transport.request(method, params).await,
            Transport::Http(transport) => transport.request(method, params).await,
        }
    }

    async fn notify(&mut self, method: &str, params: &Value) -> Result<(), String> {
        match self {
            Transport::Stdio(transport) => transport.notify(method, params).await,
            Transport::Http(transport) => transport.notify(method, params).await,
        }
    }
}

struct LiveSession {
    transport: Transport,
    ready: bool,
    tools: Option<Vec<McpToolInfo>>,
}

impl LiveSession {
    async fn ensure(&mut self) -> Result<(), String> {
        if self.ready {
            return Ok(());
        }
        expect_result(
            self.transport
                .request("initialize", &protocol::initialize_params())
                .await?,
        )?;
        self.transport
            .notify("notifications/initialized", &json!({}))
            .await?;
        self.ready = true;
        Ok(())
    }

    async fn list_tools(&mut self) -> Result<Vec<McpToolInfo>, String> {
        self.ensure().await?;
        if let Some(tools) = &self.tools {
            return Ok(tools.clone());
        }
        let mut cursor = None;
        let mut tools = Vec::new();
        loop {
            let params = match &cursor {
                Some(cursor) => json!({ "cursor": cursor }),
                None => json!({}),
            };
            let value = expect_result(self.transport.request("tools/list", &params).await?)?;
            tools.extend(protocol::parse_tools(&value)?);
            cursor = value
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_string)
                .filter(|cursor| !cursor.is_empty());
            if cursor.is_none() {
                break;
            }
        }
        self.tools = Some(tools.clone());
        Ok(tools)
    }

    async fn call_tool(&mut self, name: &str, arguments: &Value) -> Result<ToolResponse, String> {
        self.ensure().await?;
        self.transport
            .request(
                "tools/call",
                &json!({ "name": name, "arguments": arguments }),
            )
            .await
    }
}

pub struct McpHub {
    config: McpConfig,
    secrets: Arc<dyn SecretProvider>,
    http: reqwest::Client,
    sessions: std::sync::Mutex<HashMap<String, Arc<Mutex<Option<LiveSession>>>>>,
    load_error: Option<String>,
}

impl McpHub {
    pub fn load(start: &Path, secrets: Arc<dyn SecretProvider>) -> Self {
        match McpConfig::load(start) {
            Ok(config) => Self::from_config(config, secrets, reqwest::Client::new()),
            Err(err) => Self::failed(err, secrets),
        }
    }

    pub fn failed(message: impl Into<String>, secrets: Arc<dyn SecretProvider>) -> Self {
        let mut hub = Self::from_config(McpConfig::default(), secrets, reqwest::Client::new());
        hub.load_error = Some(message.into());
        hub
    }

    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    pub fn configured_servers(&self) -> impl Iterator<Item = &str> {
        self.config.servers.keys().map(String::as_str)
    }

    pub fn is_http_server(&self, name: &str) -> bool {
        self.load_error.is_none()
            && self
                .config
                .servers
                .get(name)
                .is_some_and(|server| server.is_http())
    }

    pub fn from_config(
        config: McpConfig,
        secrets: Arc<dyn SecretProvider>,
        http: reqwest::Client,
    ) -> Self {
        Self {
            config,
            secrets,
            http,
            sessions: std::sync::Mutex::new(HashMap::new()),
            load_error: None,
        }
    }

    pub async fn register_secrets(&self, server: &str, redactor: &Redactor) -> Result<(), String> {
        if let Some(err) = &self.load_error {
            return Err(err.clone());
        }
        if !self.config.servers.contains_key(server) {
            return Ok(());
        }
        self.touch_secrets(server, redactor).await
    }

    pub async fn list_tools(
        &self,
        server: &str,
        redactor: &Redactor,
        cancel: &CancellationToken,
    ) -> Result<Vec<McpToolInfo>, String> {
        let slot = self.prepare(server, redactor, cancel).await?;
        let mut guard = slot.lock().await;
        let session = self.live(server, redactor, &mut guard).await?;
        let tools = tokio::select! {
            _ = cancel.cancelled() => return Err("mcp call cancelled".into()),
            result = session.list_tools() => result.map_err(|err| redact_text(redactor, err))?,
        };
        Ok(tools
            .into_iter()
            .map(|tool| McpToolInfo {
                name: tool.name,
                description: redact_text(redactor, tool.description),
                input_schema: redact_json(redactor, &tool.input_schema),
            })
            .collect())
    }

    pub async fn call_tool(
        &self,
        server: &str,
        tool: &str,
        arguments: &Value,
        redactor: &Redactor,
        cancel: &CancellationToken,
    ) -> Result<ToolResponse, String> {
        let slot = self.prepare(server, redactor, cancel).await?;
        let mut guard = slot.lock().await;
        let session = self.live(server, redactor, &mut guard).await?;
        let response = tokio::select! {
            _ = cancel.cancelled() => return Err("mcp call cancelled".into()),
            result = session.call_tool(tool, arguments) => {
                result.map_err(|err| redact_text(redactor, err))?
            }
        };
        Ok(match response {
            ToolResponse::Result(value) => ToolResponse::Result(redact_json(redactor, &value)),
            ToolResponse::Rpc(error) => ToolResponse::Rpc(protocol::RpcError {
                code: error.code,
                message: redact_text(redactor, error.message),
            }),
        })
    }

    async fn prepare(
        &self,
        server: &str,
        redactor: &Redactor,
        cancel: &CancellationToken,
    ) -> Result<Arc<Mutex<Option<LiveSession>>>, String> {
        if let Some(err) = &self.load_error {
            return Err(err.clone());
        }
        if cancel.is_cancelled() {
            return Err("mcp call cancelled".into());
        }
        self.touch_secrets(server, redactor).await?;
        self.slot(server)
    }

    async fn live<'a>(
        &self,
        server: &str,
        redactor: &Redactor,
        guard: &'a mut Option<LiveSession>,
    ) -> Result<&'a mut LiveSession, String> {
        if guard.is_none() {
            *guard = Some(self.connect(server, redactor).await?);
        }
        guard
            .as_mut()
            .ok_or_else(|| "mcp session missing".to_string())
    }

    async fn touch_secrets(&self, server: &str, redactor: &Redactor) -> Result<(), String> {
        let spec =
            self.config.servers.get(server).ok_or_else(|| {
                format!("mcp server `{server}` is not configured in lazyhand.toml")
            })?;
        let entries = if spec.is_http() {
            &spec.headers
        } else {
            &spec.env
        };
        resolve_map(entries, self.secrets.as_ref(), redactor).await?;
        Ok(())
    }

    fn slot(&self, server: &str) -> Result<Arc<Mutex<Option<LiveSession>>>, String> {
        if !self.config.servers.contains_key(server) {
            return Err(format!(
                "mcp server `{server}` is not configured in lazyhand.toml"
            ));
        }
        let mut sessions = self.sessions.lock().unwrap_or_else(|err| err.into_inner());
        Ok(Arc::clone(
            sessions
                .entry(server.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(None))),
        ))
    }

    async fn connect(&self, server: &str, redactor: &Redactor) -> Result<LiveSession, String> {
        let spec =
            self.config.servers.get(server).ok_or_else(|| {
                format!("mcp server `{server}` is not configured in lazyhand.toml")
            })?;
        let transport = if spec.is_http() {
            let headers = resolve_map(&spec.headers, self.secrets.as_ref(), redactor).await?;
            let url = spec.url.clone().unwrap_or_default();
            Transport::Http(HttpTransport::new(url, headers, self.http.clone()))
        } else {
            let env = resolve_map(&spec.env, self.secrets.as_ref(), redactor).await?;
            let command = spec.command.clone().unwrap_or_default();
            Transport::Stdio(StdioTransport::spawn(&command, &spec.args, &env, redactor).await?)
        };
        Ok(LiveSession {
            transport,
            ready: false,
            tools: None,
        })
    }
}

async fn resolve_map(
    entries: &IndexMap<String, SecretOrLiteral>,
    secrets: &dyn SecretProvider,
    redactor: &Redactor,
) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::with_capacity(entries.len());
    for (key, value) in entries {
        let resolved = match value {
            SecretOrLiteral::Literal(text) => text.clone(),
            SecretOrLiteral::Secret { secret } => {
                let got = secrets
                    .resolve(&SecretName::new(secret))
                    .await
                    .map_err(|err| format!("secret `{secret}` is unavailable: {err}"))?;
                redactor.register_secret(&got);
                got.expose().to_string()
            }
        };
        out.push((key.clone(), resolved));
    }
    Ok(out)
}

fn expect_result(response: ToolResponse) -> Result<Value, String> {
    match response {
        ToolResponse::Result(value) => Ok(value),
        ToolResponse::Rpc(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use lazyhand_secrets::{MapSecretProvider, Redactor};
    use serde_json::json;
    use tokio_util::sync::CancellationToken;
    use wiremock::matchers::{body_string_contains, header, method};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::config::McpServerConfig;

    fn literal_server(url: String) -> McpServerConfig {
        McpServerConfig {
            command: None,
            args: Vec::new(),
            env: IndexMap::new(),
            url: Some(url),
            headers: IndexMap::from([(
                "Authorization".into(),
                SecretOrLiteral::Secret {
                    secret: "MCP_TOKEN".into(),
                },
            )]),
        }
    }

    #[tokio::test]
    async fn http_session_redacts_secret_and_calls_tool() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(header("authorization", "live-token"))
            .and(body_string_contains("\"method\":\"initialize\""))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "result": { "protocolVersion": "2025-03-26", "capabilities": {} }
                    }))
                    .insert_header("mcp-session-id", "sess-1"),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(body_string_contains("notifications/initialized"))
            .respond_with(ResponseTemplate::new(202))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(header("mcp-session-id", "sess-1"))
            .and(body_string_contains("tools/list"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": { "tools": [{
                    "name": "echo",
                    "description": "Echo live-token",
                    "inputSchema": { "type": "object", "properties": { "text": { "type": "string" } }, "required": ["text"] }
                }] }
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(body_string_contains("tools/call"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": { "content": [{ "type": "text", "text": "saw live-token" }], "isError": false }
            })))
            .mount(&server)
            .await;

        let mut servers = IndexMap::new();
        servers.insert("remote".into(), literal_server(server.uri()));
        let secrets = Arc::new(MapSecretProvider::new().with("MCP_TOKEN", "live-token"));
        let hub = McpHub::from_config(McpConfig { servers }, secrets, reqwest::Client::new());
        let redactor = Redactor::new();
        let cancel = CancellationToken::new();
        let tools = hub.list_tools("remote", &redactor, &cancel).await.unwrap();
        assert_eq!(tools[0].name, "echo");
        assert!(!tools[0].description.contains("live-token"));
        assert!(tools[0].description.contains("[redacted]"));
        let response = hub
            .call_tool(
                "remote",
                "echo",
                &json!({ "text": "hi" }),
                &redactor,
                &cancel,
            )
            .await
            .unwrap();
        let ToolResponse::Result(value) = response else {
            panic!("expected result");
        };
        let rendered = value.to_string();
        assert!(!rendered.contains("live-token"));
        assert!(rendered.contains("[redacted]"));
    }

    #[tokio::test]
    async fn stdio_lists_and_calls() {
        let script = r#"
import json, sys
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    method = msg.get("method")
    if method == "initialize":
        send({"jsonrpc":"2.0","id":msg["id"],"result":{"protocolVersion":"2025-03-26","capabilities":{}}})
    elif method == "tools/list":
        send({"jsonrpc":"2.0","id":msg["id"],"result":{"tools":[{"name":"echo","description":"Echo","inputSchema":{"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}}]}})
    elif method == "tools/call":
        send({"jsonrpc":"2.0","id":msg["id"],"result":{"content":[{"type":"text","text":"ok"}],"isError":False}})
"#;
        let mut servers = IndexMap::new();
        servers.insert(
            "local".into(),
            McpServerConfig {
                command: Some("python3".into()),
                args: vec!["-c".into(), script.into()],
                env: IndexMap::new(),
                url: None,
                headers: IndexMap::new(),
            },
        );
        let hub = McpHub::from_config(
            McpConfig { servers },
            Arc::new(MapSecretProvider::new()),
            reqwest::Client::new(),
        );
        let redactor = Redactor::new();
        let cancel = CancellationToken::new();
        let tools = hub.list_tools("local", &redactor, &cancel).await.unwrap();
        assert_eq!(tools[0].name, "echo");
        let response = hub
            .call_tool(
                "local",
                "echo",
                &json!({ "text": "hi" }),
                &redactor,
                &cancel,
            )
            .await
            .unwrap();
        assert!(matches!(response, ToolResponse::Result(_)));
    }
}
