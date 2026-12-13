use serde_json::Value;

use crate::protocol::{self, ToolResponse};

pub struct HttpTransport {
    url: String,
    headers: Vec<(String, String)>,
    client: reqwest::Client,
    session_id: Option<String>,
}

impl HttpTransport {
    pub fn new(url: String, headers: Vec<(String, String)>, client: reqwest::Client) -> Self {
        Self {
            url,
            headers,
            client,
            session_id: None,
        }
    }

    pub async fn request(&mut self, method: &str, params: &Value) -> Result<ToolResponse, String> {
        let body = protocol::encode_request(1, method, params);
        self.post(&body, true).await
    }

    pub async fn notify(&mut self, method: &str, params: &Value) -> Result<(), String> {
        let body = protocol::encode_notification(method, params);
        self.post(&body, false).await?;
        Ok(())
    }

    async fn post(&mut self, body: &str, expect_body: bool) -> Result<ToolResponse, String> {
        let mut req = self
            .client
            .post(&self.url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream");
        for (key, value) in &self.headers {
            req = req.header(key, value);
        }
        if let Some(session) = &self.session_id {
            req = req.header("mcp-session-id", session);
        }
        let response = req
            .body(body.to_string())
            .send()
            .await
            .map_err(|err| format!("mcp http request failed: {err}"))?;
        if let Some(session) = response
            .headers()
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
        {
            self.session_id = Some(session.to_string());
        }
        let status = response.status();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_string();
        if status.as_u16() == 202 || !expect_body {
            return Ok(ToolResponse::Result(Value::Null));
        }
        if !status.is_success() {
            return Err(format!("mcp http status {}", status.as_u16()));
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|err| format!("mcp http read failed: {err}"))?;
        let text = String::from_utf8_lossy(&bytes);
        let payload = if content_type.contains("text/event-stream") {
            sse_payload(&text).unwrap_or_else(|| text.to_string())
        } else {
            text.trim().to_string()
        };
        if payload.is_empty() {
            return Ok(ToolResponse::Result(Value::Null));
        }
        match protocol::decode_response(&payload)? {
            Some(protocol::DecodedResponse { body, .. }) => Ok(match body {
                Ok(value) => ToolResponse::Result(value),
                Err(error) => ToolResponse::Rpc(error),
            }),
            None => Ok(ToolResponse::Result(Value::Null)),
        }
    }
}

fn sse_payload(text: &str) -> Option<String> {
    let mut data = String::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest.trim_start());
        }
    }
    let trimmed = data.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}
