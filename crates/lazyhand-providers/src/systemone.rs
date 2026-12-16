use std::sync::Arc;

use async_trait::async_trait;
use indexmap::IndexMap;
use lazyhand_format::Question;
use lazyhand_secrets::{SecretName, SecretProvider};
use serde_json::{Value, json};

use crate::chat_schema::post_json;
use crate::types::{
    Answer, CallContext, DecisionProvider, DecisionRequest, DecisionResponse, ProviderCaps,
    ProviderError, TokenLimits, Usage,
};

/// Adapter for TypeSafe's Jev and other System One decision models returning native probabilities.
pub struct SystemOneProvider {
    id: String,
    base_url: String,
    model: String,
    api_key_secret: Option<SecretName>,
    secrets: Arc<dyn SecretProvider>,
    client: reqwest::Client,
    limits: TokenLimits,
}

impl SystemOneProvider {
    pub fn new(
        id: impl Into<String>,
        base_url: impl Into<String>,
        model: impl Into<String>,
        api_key_secret: Option<SecretName>,
        secrets: Arc<dyn SecretProvider>,
    ) -> Self {
        Self {
            id: id.into(),
            base_url: base_url.into(),
            model: model.into(),
            api_key_secret,
            secrets,
            client: reqwest::Client::new(),
            limits: TokenLimits::default(),
        }
    }

    pub fn with_token_limits(mut self, limits: TokenLimits) -> Self {
        self.limits = limits;
        self
    }

    fn build_request_body(&self, req: &DecisionRequest) -> Value {
        let mut body = json!({
            "model": self.model,
            "state": req.state,
            "questions": req.questions,
        });
        if let Some(instr) = &req.instructions {
            body["instructions"] = json!(instr);
        }
        body
    }

    fn parse_response(
        &self,
        raw: &Value,
        questions: &IndexMap<String, Question>,
    ) -> Result<DecisionResponse, ProviderError> {
        let invalid = |msg: String| ProviderError::InvalidOutput {
            provider: self.id.clone(),
            message: msg,
        };

        let answers_obj = raw
            .get("answers")
            .or_else(|| raw.get("decisions"))
            .or_else(|| raw.get("results"))
            .and_then(Value::as_object)
            .ok_or_else(|| {
                invalid("System One response missing `answers` / `decisions` object".into())
            })?;

        let mut answers = IndexMap::new();
        for (name, q) in questions {
            let entry = answers_obj.get(name).ok_or_else(|| {
                invalid(format!("System One response missing answer for `{name}`"))
            })?;

            if entry["refusal"].as_bool() == Some(true) || entry["type"].as_str() == Some("refusal")
            {
                answers.insert(name.clone(), Answer::Refusal);
                continue;
            }

            let ans = match q {
                Question::Noul { .. } => {
                    let probability = entry
                        .get("probability")
                        .or_else(|| entry.get("yes"))
                        .and_then(Value::as_f64);
                    let value = entry["value"]
                        .as_bool()
                        .or_else(|| probability.map(|p| p >= 0.5))
                        .ok_or_else(|| invalid(format!("invalid noul answer for `{name}`")))?;
                    Answer::Noul { value, probability }
                }
                Question::Choice { .. } => {
                    let probabilities: Option<IndexMap<String, f64>> =
                        entry["probabilities"].as_object().map(|obj| {
                            obj.iter()
                                .filter_map(|(k, v)| v.as_f64().map(|f| (k.clone(), f)))
                                .collect()
                        });
                    let value = entry
                        .get("value")
                        .or_else(|| entry.get("choice"))
                        .and_then(Value::as_str)
                        .map(String::from)
                        .or_else(|| {
                            probabilities.as_ref().and_then(|pm| {
                                pm.iter()
                                    .max_by(|a, b| a.1.total_cmp(b.1))
                                    .map(|(k, _)| k.clone())
                            })
                        })
                        .ok_or_else(|| invalid(format!("invalid choice answer for `{name}`")))?;
                    Answer::Choice {
                        value,
                        probabilities,
                    }
                }
                Question::Score { .. } => {
                    let probabilities = entry["probabilities"]
                        .as_array()
                        .map(|arr| arr.iter().filter_map(Value::as_f64).collect());
                    let value = entry
                        .get("value")
                        .or_else(|| entry.get("score"))
                        .and_then(Value::as_f64)
                        .ok_or_else(|| invalid(format!("invalid score answer for `{name}`")))?;
                    Answer::Score {
                        value,
                        probabilities,
                    }
                }
            };
            answers.insert(name.clone(), ans);
        }

        let usage = Usage {
            input_tokens: raw["usage"]
                .get("input_tokens")
                .or_else(|| raw["usage"].get("prompt_tokens"))
                .and_then(Value::as_u64),
            output_tokens: raw["usage"]
                .get("output_tokens")
                .or_else(|| raw["usage"].get("completion_tokens"))
                .and_then(Value::as_u64),
            reasoning_tokens: None,
            cost: raw["usage"]["cost"].as_f64(),
        };
        let model = raw["model"].as_str().unwrap_or(&self.model).to_string();

        Ok(DecisionResponse {
            answers,
            usage,
            model,
            raw: raw.clone(),
        })
    }
}

#[async_trait]
impl DecisionProvider for SystemOneProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> ProviderCaps {
        ProviderCaps::from_limits(true, true, self.limits, Some(262_000), true)
    }

    fn base_url(&self) -> Option<&str> {
        Some(&self.base_url)
    }

    async fn decide(
        &self,
        req: DecisionRequest,
        cx: &CallContext,
    ) -> Result<DecisionResponse, ProviderError> {
        let body = self.build_request_body(&req);
        let api_key = self
            .api_key_secret
            .as_ref()
            .map(|name| (name, self.secrets.as_ref()));
        let raw = post_json(&self.client, &self.id, &self.base_url, &body, api_key, cx).await?;
        self.parse_response(&raw, &req.questions)
    }
}
