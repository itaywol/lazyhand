use std::sync::Arc;

use async_trait::async_trait;
use indexmap::IndexMap;
use lazyhand_format::Question;
use lazyhand_secrets::{SecretName, SecretProvider};
use serde_json::{Value, json};

use crate::types::{
    Answer, CallContext, DecisionProvider, DecisionRequest, DecisionResponse, ProviderCaps,
    ProviderError, Usage,
};

/// Adapter for TypeSafe's Jev and other System One decision models
/// (OpenCode Zen `/inference/systemone/v1/systemone`, OpenRouter `/api/alpha/decisions`, etc.).
/// Returns native probabilities directly from the model.
pub struct SystemOneProvider {
    id: String,
    base_url: String,
    model: String,
    api_key_secret: Option<SecretName>,
    secrets: Arc<dyn SecretProvider>,
    client: reqwest::Client,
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
        }
    }

    fn build_request_body(&self, req: &DecisionRequest) -> Value {
        let mut questions_json = serde_json::Map::new();
        for (name, q) in &req.questions {
            let q_obj = match q {
                Question::Noul {
                    instructions,
                    criteria,
                } => {
                    let mut m = serde_json::Map::new();
                    m.insert("type".into(), json!("noul"));
                    m.insert("instructions".into(), json!(instructions));
                    if let Some(c) = criteria {
                        m.insert(
                            "criteria".into(),
                            serde_json::to_value(c).unwrap_or(Value::Null),
                        );
                    }
                    Value::Object(m)
                }
                Question::Choice {
                    instructions,
                    criteria,
                } => json!({
                    "type": "choice",
                    "instructions": instructions,
                    "criteria": criteria,
                }),
                Question::Score {
                    instructions,
                    criteria,
                } => json!({
                    "type": "score",
                    "instructions": instructions,
                    "criteria": criteria,
                }),
            };
            questions_json.insert(name.clone(), q_obj);
        }

        let mut body = serde_json::Map::new();
        body.insert("model".into(), json!(self.model));
        body.insert("state".into(), req.state.clone());
        if let Some(instr) = &req.instructions {
            body.insert("instructions".into(), json!(instr));
        }
        body.insert("questions".into(), Value::Object(questions_json));
        Value::Object(body)
    }

    fn parse_response(
        &self,
        raw: &Value,
        questions: &IndexMap<String, Question>,
    ) -> Result<DecisionResponse, ProviderError> {
        let answers_obj = raw
            .get("answers")
            .or_else(|| raw.get("decisions"))
            .or_else(|| raw.get("results"))
            .and_then(Value::as_object)
            .ok_or_else(|| ProviderError::InvalidOutput {
                provider: self.id.clone(),
                message: "System One response missing `answers` / `decisions` object".into(),
            })?;

        let mut answers = IndexMap::new();
        for (name, q) in questions {
            let entry = answers_obj
                .get(name)
                .ok_or_else(|| ProviderError::InvalidOutput {
                    provider: self.id.clone(),
                    message: format!("System One response missing answer for `{name}`"),
                })?;

            if entry.get("refusal").and_then(Value::as_bool) == Some(true)
                || entry.get("type").and_then(Value::as_str) == Some("refusal")
            {
                answers.insert(name.clone(), Answer::Refusal);
                continue;
            }

            let ans = match q {
                Question::Noul { .. } => {
                    let prob = entry
                        .get("probability")
                        .or_else(|| entry.get("yes"))
                        .and_then(Value::as_f64);
                    let value = entry
                        .get("value")
                        .and_then(Value::as_bool)
                        .or_else(|| prob.map(|p| p >= 0.5))
                        .ok_or_else(|| ProviderError::InvalidOutput {
                            provider: self.id.clone(),
                            message: format!("invalid noul answer for `{name}`"),
                        })?;
                    Answer::Noul {
                        value,
                        probability: prob,
                    }
                }
                Question::Choice { .. } => {
                    let probs: Option<IndexMap<String, f64>> = entry
                        .get("probabilities")
                        .and_then(Value::as_object)
                        .map(|obj| {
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
                            probs.as_ref().and_then(|pm| {
                                pm.iter()
                                    .max_by(|a, b| a.1.total_cmp(b.1))
                                    .map(|(k, _)| k.clone())
                            })
                        })
                        .ok_or_else(|| ProviderError::InvalidOutput {
                            provider: self.id.clone(),
                            message: format!("invalid choice answer for `{name}`"),
                        })?;
                    Answer::Choice {
                        value,
                        probabilities: probs,
                    }
                }
                Question::Score { .. } => {
                    let probs: Option<Vec<f64>> = entry
                        .get("probabilities")
                        .and_then(Value::as_array)
                        .map(|arr| arr.iter().filter_map(Value::as_f64).collect());
                    let value = entry
                        .get("value")
                        .or_else(|| entry.get("score"))
                        .and_then(Value::as_f64)
                        .ok_or_else(|| ProviderError::InvalidOutput {
                            provider: self.id.clone(),
                            message: format!("invalid score answer for `{name}`"),
                        })?;
                    Answer::Score {
                        value,
                        probabilities: probs,
                    }
                }
            };
            answers.insert(name.clone(), ans);
        }

        let usage = Usage {
            input_tokens: raw
                .get("usage")
                .and_then(|u| u.get("input_tokens").or_else(|| u.get("prompt_tokens")))
                .and_then(Value::as_u64),
            output_tokens: raw
                .get("usage")
                .and_then(|u| {
                    u.get("output_tokens")
                        .or_else(|| u.get("completion_tokens"))
                })
                .and_then(Value::as_u64),
        };
        let model = raw
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(&self.model)
            .to_string();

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
        ProviderCaps {
            native_probabilities: true,
            structured_output: true,
            max_context: Some(262_000),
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
        let mut http_req = self.client.post(&self.base_url);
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

        let body = self.build_request_body(&req);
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
            message: format!("invalid JSON response: {e}"),
        })?;
        self.parse_response(&raw, &req.questions)
    }
}
