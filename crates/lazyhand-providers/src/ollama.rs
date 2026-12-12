use async_trait::async_trait;
use serde_json::{Value, json};

use crate::agent::{
    AgentBackend, AgentCompletion, messages_to_api, tools_to_api, turn_from_api_message,
};
use crate::chat_schema::{decide_chat_json, post_json};
use crate::types::{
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
        };
        let model = raw["model"].as_str().unwrap_or(&self.model).to_string();
        Ok((content, usage, model, raw))
    }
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
