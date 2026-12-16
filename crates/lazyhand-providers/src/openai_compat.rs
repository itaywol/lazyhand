use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use lazyhand_secrets::{SecretName, SecretProvider};
use serde_json::{Value, json};

use crate::agent::{
    AgentBackend, AgentCompletion, messages_to_api, tools_to_api, turn_from_api_message,
};
use crate::chat_schema::{decide_chat_json, post_json};
use crate::tool_names::WireNames;
use crate::types::{
    CallContext, DecisionProvider, DecisionRequest, DecisionResponse, ProviderCaps, ProviderError,
    TokenLimits, Usage,
};

/// Adapter for OpenAI-compatible chat completion APIs. Probabilities are always `None`.
pub struct OpenAiCompatProvider {
    id: String,
    base_url: String,
    model: String,
    api_key_secret: Option<SecretName>,
    secrets: Arc<dyn SecretProvider>,
    client: reqwest::Client,
    limits: TokenLimits,
    reasoning_effort: Option<String>,
}

impl OpenAiCompatProvider {
    pub fn new(
        id: impl Into<String>,
        base_url: impl Into<String>,
        model: impl Into<String>,
        api_key_secret: Option<SecretName>,
        secrets: Arc<dyn SecretProvider>,
    ) -> Self {
        Self {
            id: id.into(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            model: model.into(),
            api_key_secret,
            secrets,
            client: reqwest::Client::new(),
            limits: TokenLimits::default(),
            reasoning_effort: None,
        }
    }

    pub fn with_token_limits(mut self, limits: TokenLimits) -> Self {
        self.limits = limits;
        self
    }

    pub fn with_reasoning_effort(mut self, effort: Option<String>) -> Self {
        self.reasoning_effort = effort;
        self
    }

    fn endpoint(&self) -> String {
        if self.base_url.ends_with("/chat/completions") {
            self.base_url.clone()
        } else {
            format!("{}/chat/completions", self.base_url)
        }
    }

    async fn post_completion(
        &self,
        mut body: Value,
        cx: &CallContext,
    ) -> Result<Value, ProviderError> {
        if let Some(effort) = &self.reasoning_effort {
            body["reasoning_effort"] = json!(effort);
        }
        let api_key = self
            .api_key_secret
            .as_ref()
            .map(|name| (name, self.secrets.as_ref()));
        post_json(&self.client, &self.id, &self.endpoint(), &body, api_key, cx).await
    }

    async fn call_completions(
        &self,
        messages: &[Value],
        schema: &Value,
        use_response_format: bool,
        cx: &CallContext,
    ) -> Result<(String, Usage, String, Value), ProviderError> {
        let mut body = json!({
            "model": self.model,
            "temperature": 0.0,
            "messages": messages,
        });
        if use_response_format {
            body["response_format"] = json!({
                "type": "json_schema",
                "json_schema": {
                    "name": "lazyhand_decision",
                    "strict": true,
                    "schema": schema,
                }
            });
        }

        let raw = self.post_completion(body, cx).await?;

        let content = raw["choices"][0]["message"]["content"]
            .as_str()
            .ok_or_else(|| ProviderError::InvalidOutput {
                provider: self.id.clone(),
                message: "response missing `choices[0].message.content`".into(),
            })?
            .to_string();

        let usage = Usage {
            input_tokens: raw["usage"]["prompt_tokens"].as_u64(),
            output_tokens: raw["usage"]["completion_tokens"].as_u64(),
            reasoning_tokens: extract_reasoning_tokens(&raw["usage"]),
        };
        let model = raw["model"].as_str().unwrap_or(&self.model).to_string();
        Ok((content, usage, model, raw))
    }
}

#[async_trait]
impl DecisionProvider for OpenAiCompatProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> ProviderCaps {
        ProviderCaps::from_limits(false, true, self.limits, None, true)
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
        let use_rf = Arc::new(AtomicBool::new(true));
        decide_chat_json(&self.id, req, |messages, schema| {
            let use_rf = Arc::clone(&use_rf);
            async move {
                let rf = use_rf.load(Ordering::Relaxed);
                match self.call_completions(&messages, &schema, rf, cx).await {
                    Ok(v) => Ok(v),
                    Err(ProviderError::ApiStatus { status: 400, .. }) if rf => {
                        // Fallback when a provider does not support `response_format: json_schema`.
                        use_rf.store(false, Ordering::Relaxed);
                        self.call_completions(&messages, &schema, false, cx).await
                    }
                    Err(e) => Err(e),
                }
            }
        })
        .await
    }
}

#[async_trait]
impl AgentBackend for OpenAiCompatProvider {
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
        let names = WireNames::new(&self.id, &req.tools)?;
        let mut body = json!({
            "model": self.model,
            "temperature": 0.0,
            "messages": messages_to_api(&names.messages(&req.messages)),
            "tools": tools_to_api(&names.tools(&req.tools)),
        });
        if let Some(max_tokens) = req.max_tokens {
            body["max_tokens"] = json!(max_tokens);
        }
        let raw = self.post_completion(body, cx).await?;
        let choice = &raw["choices"][0];
        let message = &choice["message"];
        if message.is_null() {
            return Err(ProviderError::InvalidOutput {
                provider: self.id.clone(),
                message: "response missing `choices[0].message`".into(),
            });
        }
        let usage = Usage {
            input_tokens: raw["usage"]["prompt_tokens"].as_u64(),
            output_tokens: raw["usage"]["completion_tokens"].as_u64(),
            reasoning_tokens: extract_reasoning_tokens(&raw["usage"]),
        };
        let model = raw["model"].as_str().unwrap_or(&self.model).to_string();
        let turn = turn_from_api_message(message, choice["finish_reason"].as_str(), usage, model)?;
        Ok(names.restore(turn))
    }
}

fn extract_reasoning_tokens(usage: &Value) -> Option<u64> {
    usage["completion_tokens_details"]["reasoning_tokens"]
        .as_u64()
        .or_else(|| usage["reasoning_tokens"].as_u64())
}
