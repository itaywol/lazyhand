use std::sync::Arc;

use async_trait::async_trait;
use lazyhand_secrets::{SecretName, SecretProvider};
use serde_json::{Value, json};

use crate::chat_schema::{
    build_chat_system_prompt, build_questions_json_schema, parse_chat_structured_answers,
};
use crate::types::{
    CallContext, DecisionProvider, DecisionRequest, DecisionResponse, ProviderCaps, ProviderError,
    Usage,
};

/// Adapter for OpenAI-compatible chat completion APIs (OpenRouter, Groq, Gemini OpenAI
/// endpoint, OpenCode chat models, etc.). Probabilities are always `None`.
pub struct OpenAiCompatProvider {
    id: String,
    base_url: String,
    model: String,
    api_key_secret: Option<SecretName>,
    secrets: Arc<dyn SecretProvider>,
    client: reqwest::Client,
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
        }
    }

    fn endpoint(&self) -> String {
        if self.base_url.ends_with("/chat/completions") {
            self.base_url.clone()
        } else {
            format!("{}/chat/completions", self.base_url)
        }
    }

    async fn call_completions(
        &self,
        messages: &[Value],
        schema: &Value,
        use_response_format: bool,
        cx: &CallContext,
    ) -> Result<(String, Usage, String, Value), ProviderError> {
        let mut http_req = self.client.post(self.endpoint());
        if let Some(secret_name) = &self.api_key_secret {
            let secret =
                self.secrets
                    .resolve(secret_name)
                    .await
                    .map_err(|e| ProviderError::Secret {
                        provider: self.id.clone(),
                        message: e.to_string(),
                    })?;
            cx.redactor.register_secret(&secret);
            http_req = http_req.bearer_auth(secret.expose());
        }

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

        let send_fut = http_req.json(&body).send();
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
            message: format!("response was not valid JSON: {e}"),
        })?;

        let content = raw
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|c| c.first())
            .and_then(|c| c.get("message"))
            .and_then(|m| m.get("content"))
            .and_then(Value::as_str)
            .ok_or_else(|| ProviderError::InvalidOutput {
                provider: self.id.clone(),
                message: "response missing `choices[0].message.content`".into(),
            })?
            .to_string();

        let usage = Usage {
            input_tokens: raw
                .get("usage")
                .and_then(|u| u.get("prompt_tokens"))
                .and_then(Value::as_u64),
            output_tokens: raw
                .get("usage")
                .and_then(|u| u.get("completion_tokens"))
                .and_then(Value::as_u64),
        };
        let model = raw
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(&self.model)
            .to_string();

        Ok((content, usage, model, raw))
    }
}

#[async_trait]
impl DecisionProvider for OpenAiCompatProvider {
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

        let mut use_rf = true;
        for attempt in 0..2 {
            let call_res = self.call_completions(&messages, &schema, use_rf, cx).await;
            let (content, usage, model, raw) = match call_res {
                Ok(v) => v,
                Err(ProviderError::ApiStatus { status: 400, .. }) if use_rf => {
                    // Fallback when a provider does not support `response_format: json_schema`.
                    use_rf = false;
                    self.call_completions(&messages, &schema, false, cx).await?
                }
                Err(e) => return Err(e),
            };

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
