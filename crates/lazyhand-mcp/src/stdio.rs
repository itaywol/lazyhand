use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, oneshot};

use crate::protocol::{self, RpcError, ToolResponse};
use crate::redact_text;

pub struct StdioTransport {
    stdin: ChildStdin,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<ToolResponse>>>>,
    next_id: u64,
    _child: Child,
    _reader: tokio::task::JoinHandle<()>,
    _stderr: tokio::task::JoinHandle<()>,
}

impl StdioTransport {
    pub async fn spawn(
        command: &str,
        args: &[String],
        env: &[(String, String)],
        redactor: &lazyhand_secrets::Redactor,
    ) -> Result<Self, String> {
        let mut cmd = Command::new(command);
        cmd.args(args)
            .envs(
                env.iter()
                    .map(|(key, value)| (key.as_str(), value.as_str())),
            )
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd
            .spawn()
            .map_err(|err| format!("failed to start mcp command `{command}`: {err}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| format!("mcp command `{command}` has no stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| format!("mcp command `{command}` has no stdout"))?;
        let stderr = child.stderr.take();
        let pending = Arc::new(Mutex::new(
            HashMap::<u64, oneshot::Sender<ToolResponse>>::new(),
        ));
        let reader_pending = Arc::clone(&pending);
        let reader = tokio::spawn(async move {
            read_stdout(stdout, reader_pending).await;
        });
        let stderr_redactor = redactor.clone();
        let stderr_task = tokio::spawn(async move {
            if let Some(stderr) = stderr {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let _ = redact_text(&stderr_redactor, line);
                }
            }
        });
        Ok(Self {
            stdin,
            pending,
            next_id: 1,
            _child: child,
            _reader: reader,
            _stderr: stderr_task,
        })
    }

    pub async fn request(&mut self, method: &str, params: &Value) -> Result<ToolResponse, String> {
        let id = self.next_id;
        self.next_id += 1;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        let line = protocol::encode_request(id, method, params);
        if let Err(err) = self.write_line(&line).await {
            self.pending.lock().await.remove(&id);
            return Err(err);
        }
        rx.await
            .map_err(|_| "mcp server closed the response channel".to_string())
    }

    pub async fn notify(&mut self, method: &str, params: &Value) -> Result<(), String> {
        let line = protocol::encode_notification(method, params);
        self.write_line(&line).await
    }

    async fn write_line(&mut self, line: &str) -> Result<(), String> {
        self.stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|err| format!("failed to write to mcp server: {err}"))?;
        self.stdin
            .write_all(b"\n")
            .await
            .map_err(|err| format!("failed to write to mcp server: {err}"))?;
        self.stdin
            .flush()
            .await
            .map_err(|err| format!("failed to flush mcp server stdin: {err}"))
    }
}

async fn read_stdout(
    stdout: impl tokio::io::AsyncRead + Unpin,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<ToolResponse>>>>,
) {
    let mut reader = BufReader::new(stdout);
    loop {
        let message = match read_frame(&mut reader).await {
            Ok(Some(message)) => message,
            Ok(None) => break,
            Err(_) => break,
        };
        let decoded = match protocol::decode_response(&message) {
            Ok(Some(protocol::DecodedResponse { id: Some(id), body })) => Some((id, body)),
            _ => None,
        };
        let Some((id, body)) = decoded else {
            continue;
        };
        if let Some(tx) = pending.lock().await.remove(&id) {
            let response = match body {
                Ok(value) => ToolResponse::Result(value),
                Err(error) => ToolResponse::Rpc(error),
            };
            let _ = tx.send(response);
        }
    }
    let leftover = std::mem::take(&mut *pending.lock().await);
    for (_, tx) in leftover {
        let _ = tx.send(ToolResponse::Rpc(RpcError {
            code: -32000,
            message: "mcp server exited".into(),
        }));
    }
}

async fn read_frame(
    reader: &mut BufReader<impl tokio::io::AsyncRead + Unpin>,
) -> Result<Option<String>, ()> {
    let mut line = String::new();
    let n = reader.read_line(&mut line).await.map_err(|_| ())?;
    if n == 0 {
        return Ok(None);
    }
    if line.trim().is_empty() {
        return Box::pin(read_frame(reader)).await;
    }
    let trimmed = line.trim();
    if trimmed.starts_with('{') {
        return Ok(Some(trimmed.to_string()));
    }
    if !trimmed.to_ascii_lowercase().starts_with("content-length:") {
        return Box::pin(read_frame(reader)).await;
    }
    let length: usize = trimmed
        .split_once(':')
        .and_then(|(_, value)| value.trim().parse().ok())
        .ok_or(())?;
    loop {
        let mut header = String::new();
        let n = reader.read_line(&mut header).await.map_err(|_| ())?;
        if n == 0 {
            return Ok(None);
        }
        if header == "\n" || header == "\r\n" {
            break;
        }
    }
    let mut buf = vec![0_u8; length];
    tokio::io::AsyncReadExt::read_exact(reader, &mut buf)
        .await
        .map_err(|_| ())?;
    String::from_utf8(buf).map(Some).map_err(|_| ())
}
