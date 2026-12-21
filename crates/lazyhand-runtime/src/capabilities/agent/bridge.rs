use lazyhand_providers::{ToolDefinition, wire_name};
use serde_json::{Value, json};
use std::collections::HashMap;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

pub(super) struct ToolRequest {
    pub name: String,
    pub arguments: Value,
    pub reply: oneshot::Sender<Value>,
}

pub(super) struct McpBridge {
    pub url: String,
    pub token: String,
    requests: mpsc::Receiver<ToolRequest>,
    task: JoinHandle<()>,
}

impl McpBridge {
    pub async fn start(tools: Vec<ToolDefinition>) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|err| format!("mcp bridge bind failed: {err}"))?;
        let addr = listener
            .local_addr()
            .map_err(|err| format!("mcp bridge address failed: {err}"))?;
        let token = uuid::Uuid::new_v4().to_string();
        let (tx, requests) = mpsc::channel(8);
        let names = tool_names(&tools);
        let task = tokio::spawn(serve(listener, token.clone(), tools, names, tx));
        Ok(Self {
            url: format!("http://{addr}/mcp"),
            token,
            requests,
            task,
        })
    }

    pub async fn recv(&mut self) -> Option<ToolRequest> {
        self.requests.recv().await
    }
}

impl Drop for McpBridge {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn tool_names(tools: &[ToolDefinition]) -> HashMap<String, String> {
    let mut names = HashMap::new();
    for tool in tools {
        let wire = wire_name(&tool.name);
        names.insert(wire.clone(), tool.name.clone());
        names.insert(format!("lazyhand__{wire}"), tool.name.clone());
        names.insert(tool.name.clone(), tool.name.clone());
    }
    names
}

async fn serve(
    listener: TcpListener,
    token: String,
    tools: Vec<ToolDefinition>,
    names: HashMap<String, String>,
    tx: mpsc::Sender<ToolRequest>,
) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            break;
        };
        let token = token.clone();
        let tools = tools.clone();
        let names = names.clone();
        let tx = tx.clone();
        tokio::spawn(async move {
            let _ = handle(stream, &token, &tools, &names, tx).await;
        });
    }
}

async fn handle(
    mut stream: TcpStream,
    token: &str,
    tools: &[ToolDefinition],
    names: &HashMap<String, String>,
    tx: mpsc::Sender<ToolRequest>,
) -> Result<(), String> {
    let (headers, body) = read_http(&mut stream).await?;
    if !authorized(&headers, token) {
        write_http(&mut stream, 401, b"unauthorized").await?;
        return Ok(());
    }
    if body.is_empty() {
        write_http(&mut stream, 202, b"").await?;
        return Ok(());
    }
    let request: Value =
        serde_json::from_slice(&body).map_err(|err| format!("invalid mcp json: {err}"))?;
    let method = request["method"].as_str().unwrap_or("");
    let id = request.get("id").cloned();
    if id.is_none() {
        write_http(&mut stream, 202, b"").await?;
        return Ok(());
    }
    let result = match method {
        "initialize" => json!({
            "protocolVersion": "2025-03-26",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "lazyhand", "version": env!("CARGO_PKG_VERSION") }
        }),
        "ping" => json!({}),
        "tools/list" => json!({
            "tools": tools.iter().map(|tool| json!({
                "name": wire_name(&tool.name),
                "description": tool.description,
                "inputSchema": tool.parameters,
            })).collect::<Vec<_>>()
        }),
        "tools/call" => {
            let raw = request["params"]["name"].as_str().unwrap_or("");
            let arguments = request["params"]
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match names.get(raw) {
                Some(name) => {
                    let (reply, rx) = oneshot::channel();
                    if tx
                        .send(ToolRequest {
                            name: name.clone(),
                            arguments,
                            reply,
                        })
                        .await
                        .is_err()
                    {
                        json!({
                            "content": [{ "type": "text", "text": "agent bridge closed" }],
                            "isError": true
                        })
                    } else {
                        rx.await.unwrap_or_else(|_| {
                            json!({
                                "content": [{ "type": "text", "text": "agent bridge closed" }],
                                "isError": true
                            })
                        })
                    }
                }
                None => json!({
                    "content": [{ "type": "text", "text": format!("unknown tool `{raw}`") }],
                    "isError": true
                }),
            }
        }
        other => {
            let payload = json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("unknown method `{other}`") }
            });
            write_json(&mut stream, &payload).await?;
            return Ok(());
        }
    };
    write_json(
        &mut stream,
        &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
    )
    .await
}

fn authorized(headers: &str, token: &str) -> bool {
    headers.lines().any(|line| {
        let Some((name, value)) = line.split_once(':') else {
            return false;
        };
        name.eq_ignore_ascii_case("authorization")
            && value
                .trim()
                .strip_prefix("Bearer ")
                .is_some_and(|got| got == token)
    })
}

async fn read_http(stream: &mut TcpStream) -> Result<(String, Vec<u8>), String> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    loop {
        let n = stream
            .read(&mut tmp)
            .await
            .map_err(|err| format!("mcp read failed: {err}"))?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(index) = find_headers_end(&buf) {
            let headers = String::from_utf8_lossy(&buf[..index]).into_owned();
            let length = content_length(&headers);
            let mut body = buf[index + 4..].to_vec();
            while body.len() < length {
                let n = stream
                    .read(&mut tmp)
                    .await
                    .map_err(|err| format!("mcp read failed: {err}"))?;
                if n == 0 {
                    break;
                }
                body.extend_from_slice(&tmp[..n]);
            }
            body.truncate(length);
            return Ok((headers, body));
        }
        if buf.len() > 1_048_576 {
            return Err("mcp request too large".into());
        }
    }
    Err("mcp request ended before headers".into())
}

fn find_headers_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|window| window == b"\r\n\r\n")
}

fn content_length(headers: &str) -> usize {
    headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().ok())
                .flatten()
        })
        .unwrap_or(0)
}

async fn write_json(stream: &mut TcpStream, value: &Value) -> Result<(), String> {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    write_http_typed(stream, 200, "application/json", &body).await
}

async fn write_http(stream: &mut TcpStream, status: u16, body: &[u8]) -> Result<(), String> {
    write_http_typed(stream, status, "text/plain", body).await
}

async fn write_http_typed(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> Result<(), String> {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        401 => "Unauthorized",
        _ => "Error",
    };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(header.as_bytes())
        .await
        .map_err(|err| format!("mcp write failed: {err}"))?;
    stream
        .write_all(body)
        .await
        .map_err(|err| format!("mcp write failed: {err}"))?;
    Ok(())
}
