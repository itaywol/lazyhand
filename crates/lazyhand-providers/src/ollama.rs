use async_trait::async_trait;
use serde_json::{Value, json};

use crate::agent::{
    AgentBackend, AgentCompletion, messages_to_api, tools_to_api, turn_from_api_message,
};
use crate::chat_schema::{decide_chat_json, post_json};
use crate::types::{
    CallContext, DecisionProvider, DecisionRequest, DecisionResponse, ProviderCaps, ProviderError,
    TokenLimits, Usage,
};

/// Adapter for local Ollama via its native `/api/chat` endpoint with JSON-schema `format`.
/// Probabilities are always `None`.
pub struct OllamaProvider {
    id: String,
    base_url: String,
    model: String,
    client: reqwest::Client,
    limits: TokenLimits,
    discovered_context: std::sync::Mutex<Option<Option<u64>>>,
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
            limits: TokenLimits::default(),
            discovered_context: std::sync::Mutex::new(None),
        }
    }

    pub fn with_token_limits(mut self, limits: TokenLimits) -> Self {
        self.limits = limits;
        self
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
        let models = body["models"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m["name"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        Ok(models)
    }

    pub async fn discover_context_tokens(&self) -> Option<u64> {
        if let Some(configured) = self.limits.max_context_tokens {
            return Some(configured);
        }
        if let Some(cached) = *self.discovered_context.lock().unwrap() {
            return cached;
        }
        let found = self.fetch_context_tokens().await;
        *self.discovered_context.lock().unwrap() = Some(found);
        found
    }

    async fn fetch_context_tokens(&self) -> Option<u64> {
        let url = format!("{}/api/show", self.base_url);
        let resp = self
            .client
            .post(&url)
            .json(&json!({ "model": self.model }))
            .timeout(std::time::Duration::from_secs(2))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let body: Value = resp.json().await.ok()?;
        context_from_show(&body)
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
            "options": { "temperature": 0.0 }
        });

        let raw = post_json(&self.client, &self.id, &url, &body, None, cx).await?;
        let content = raw["message"]["content"]
            .as_str()
            .ok_or_else(|| ProviderError::InvalidOutput {
                provider: self.id.clone(),
                message: "Ollama response missing `message.content`".into(),
            })?
            .to_string();

        let usage = Usage {
            input_tokens: raw["prompt_eval_count"].as_u64(),
            output_tokens: raw["eval_count"].as_u64(),
            reasoning_tokens: None,
            cost: raw["usage"]["cost"].as_f64(),
        };
        let model = raw["model"].as_str().unwrap_or(&self.model).to_string();
        Ok((content, usage, model, raw))
    }
}

pub(crate) fn context_from_show(body: &Value) -> Option<u64> {
    if let Some(info) = body.get("model_info").and_then(Value::as_object) {
        let mut found = None;
        for (key, value) in info {
            if !key.ends_with("context_length") {
                continue;
            }
            let parsed = value.as_u64().or_else(|| value.as_f64().map(|n| n as u64));
            if let Some(n) = parsed.filter(|n| *n > 0) {
                found = Some(found.map_or(n, |prev: u64| prev.max(n)));
            }
        }
        if found.is_some() {
            return found;
        }
    }
    let params = body.get("parameters").and_then(Value::as_str)?;
    for line in params.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() == Some("num_ctx")
            && let Some(n) = parts.next().and_then(|raw| raw.parse::<u64>().ok())
            && n > 0
        {
            return Some(n);
        }
    }
    None
}

pub fn wsl_ollama_hints(base_url: &str) -> String {
    format!(
        "Could not reach Ollama at {base_url}. Ensure `ollama serve` is running, or override with LAZYHAND_PROVIDER_OLLAMA_URL, OLLAMA_HOST, or ~/.config/lazyhand/lazyhand.toml."
    )
}

#[async_trait]
impl DecisionProvider for OllamaProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> ProviderCaps {
        ProviderCaps::from_limits(false, true, self.limits, None, true)
    }

    async fn resolved_capabilities(&self) -> ProviderCaps {
        let mut caps = self.capabilities();
        if self.limits.max_context_tokens.is_none() {
            let discovered = self.discover_context_tokens().await;
            caps.max_context_tokens = discovered;
            caps.max_context = discovered.and_then(|n| u32::try_from(n).ok());
        }
        caps
    }

    fn base_url(&self) -> Option<&str> {
        Some(&self.base_url)
    }

    fn as_agent(&self) -> Option<&dyn AgentBackend> {
        Some(self)
    }

    async fn decide(
        &self,
        req: DecisionRequest,
        cx: &CallContext,
    ) -> Result<DecisionResponse, ProviderError> {
        decide_chat_json(&self.id, req, |messages, schema| async move {
            self.call_chat(&messages, &schema, cx).await
        })
        .await
    }
}

#[async_trait]
impl AgentBackend for OllamaProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn model(&self) -> &str {
        &self.model
    }

    async fn complete(
        &self,
        req: AgentCompletion,
        cx: &CallContext,
    ) -> Result<crate::agent::AgentTurn, ProviderError> {
        let url = format!("{}/api/chat", self.base_url);
        let mut body = json!({
            "model": self.model,
            "stream": false,
            "messages": messages_to_api(&req.messages),
            "tools": tools_to_api(&req.tools),
            "options": { "temperature": 0.0 }
        });
        if let Some(max_tokens) = req.max_tokens {
            body["options"]["num_predict"] = json!(max_tokens);
        }
        let raw = post_json(&self.client, &self.id, &url, &body, None, cx).await?;
        let usage = Usage {
            input_tokens: raw["prompt_eval_count"].as_u64(),
            output_tokens: raw["eval_count"].as_u64(),
            reasoning_tokens: None,
            cost: raw["usage"]["cost"].as_f64(),
        };
        let model = raw["model"].as_str().unwrap_or(&self.model).to_string();
        let message = &raw["message"];
        if message.is_null() {
            return Err(ProviderError::InvalidOutput {
                provider: self.id.clone(),
                message: "Ollama response missing `message`".into(),
            });
        }
        turn_from_api_message(message, raw["done_reason"].as_str(), usage, model)
    }
}
