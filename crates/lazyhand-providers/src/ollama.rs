use async_trait::async_trait;
use serde_json::{json, Value};

use crate::types::{
    build_chat_system_prompt, build_questions_json_schema, parse_chat_structured_answers,
    CallContext, DecisionProvider, DecisionRequest, DecisionResponse, ProviderCaps, ProviderError,
    Usage,
};

/// Adapter for local Ollama via its native `/api/chat` endpoint with JSON-schema `format`.
/// Probabilities are always `None`.
pub struct OllamaProvider {
    id: String,
    base_url: String,
    model: String,
    client: reqwest::Client,
}

impl OllamaProvider {
    pub fn new(
        id: impl Into<String>,
        base_url: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            model: model.into(),
            client: reqwest::Client::new(),
        }
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    /// List installed models from `/api/tags` (used by `lazyhand providers doctor`).
    pub async fn list_models(&self) -> Result<Vec<String>, String> {
        let url = format!("{}/api/tags", self.base_url);
        let resp = self
            .client
            .get(&url)
            .timeout(std::time::Duration::from_secs(5))
            .send()
            .await
            .map_err(|e| format!("{e}\n{}", wsl_ollama_hints(&self.base_url)))?;

        if !resp.status().is_success() {
            return Err(format!("HTTP {} from {url}", resp.status()));
        }
        let body: Value = resp.json().await.map_err(|e| e.to_string())?;
        let models = body
            .get("models")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("name").and_then(Value::as_str).map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        Ok(models)
    }

    async fn call_chat(
        &self,
        messages: &[Value],
        schema: &Value,
        cx: &CallContext,
    ) -> Result<(String, Usage, String, Value), ProviderError> {
        let url = format!("{}/api/chat", self.base_url);
        let body = json!({
            "model": self.model,
            "stream": false,
            "format": schema,
            "messages": messages,
            "options": {
                "temperature": 0.0
            }
        });

        let send_fut = self.client.post(&url).json(&body).send();
        let resp = tokio::select! {
            _ = cx.cancel.cancelled() => {
                return Err(ProviderError::Cancelled { provider: self.id.clone() });
            }
            res = send_fut => res.map_err(|e| ProviderError::Http {
                provider: self.id.clone(),
                message: cx.redactor.redact(&e.to_string()),
            })?,
        };

        let status = resp.status();
        let text = resp.text().await.map_err(|e| ProviderError::Http {
            provider: self.id.clone(),
            message: cx.redactor.redact(&e.to_string()),
        })?;
        if !status.is_success() {
            return Err(ProviderError::ApiStatus {
                provider: self.id.clone(),
                status: status.as_u16(),
                body: cx.redactor.redact(&text),
            });
        }

        let raw: Value = serde_json::from_str(&text).map_err(|e| ProviderError::InvalidOutput {
            provider: self.id.clone(),
            message: format!("Ollama response was not valid JSON: {e}"),
        })?;

        let content = raw
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(Value::as_str)
            .ok_or_else(|| ProviderError::InvalidOutput {
                provider: self.id.clone(),
                message: "Ollama response missing `message.content`".into(),
            })?
            .to_string();

        let usage = Usage {
            input_tokens: raw.get("prompt_eval_count").and_then(Value::as_u64),
            output_tokens: raw.get("eval_count").and_then(Value::as_u64),
        };
        let model = raw
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(&self.model)
            .to_string();

        Ok((content, usage, model, raw))
    }
}

pub fn wsl_ollama_hints(base_url: &str) -> String {
    format!(
        "Could not reach Ollama at {base_url}. WSL troubleshooting hints:\n\
         - Same WSL distro (default): http://127.0.0.1:11434 (ensure `ollama serve` is running)\n\
         - Windows host -> Ollama in WSL (NAT): try http://localhost:11434 or `wsl.exe hostname -I`\n\
         - WSL -> Ollama for Windows (NAT): use Windows host IP from `ip route show | grep -i default | awk '{{ print $3 }}'` and set OLLAMA_HOST=0.0.0.0:11434 on Windows\n\
         - WSL2 mirrored networking (`networkingMode=mirrored` in .wslconfig): http://127.0.0.1:11434 in both directions\n\
         - Override with LAZYHAND_PROVIDER_OLLAMA_URL or OLLAMA_HOST or ~/.config/lazyhand/lazyhand.toml"
    )
}

#[async_trait]
impl DecisionProvider for OllamaProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> ProviderCaps {
        ProviderCaps {
            native_probabilities: false,
            structured_output: true,
            max_context: None,
            uses_network: true,
        }
    }

    fn base_url(&self) -> Option<&str> {
        Some(&self.base_url)
    }

    async fn decide(
        &self,
        req: DecisionRequest,
        cx: &CallContext,
    ) -> Result<DecisionResponse, ProviderError> {
        let schema = build_questions_json_schema(&req.questions);
        let sys_prompt = build_chat_system_prompt(&req);
        let user_content = match &req.state {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };

        let mut messages = vec![
            json!({ "role": "system", "content": sys_prompt }),
            json!({ "role": "user", "content": user_content }),
        ];

        // First attempt, with one retry on invalid structured JSON output.
        for attempt in 0..2 {
            let (content, usage, model, raw) = self.call_chat(&messages, &schema, cx).await?;
            match parse_chat_structured_answers(&self.id, &content, &req.questions, &schema) {
                Ok((answers, _)) => {
                    return Ok(DecisionResponse {
                        answers,
                        usage,
                        model,
                        raw,
                    });
                }
                Err(err) if attempt == 0 => {
                    messages.push(json!({ "role": "assistant", "content": content }));
                    messages.push(json!({
                        "role": "user",
                        "content": format!(
                            "Your previous output failed schema validation: {err}. Respond ONLY with a valid JSON object matching the schema."
                        )
                    }));
                }
                Err(err) => return Err(err),
            }
        }

        unreachable!()
    }
}
