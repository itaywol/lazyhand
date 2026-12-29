use std::future::Future;

use indexmap::IndexMap;
use lazyhand_format::Question;
use lazyhand_secrets::{SecretName, SecretProvider};
use serde_json::{Value, json};

use crate::types::{Answer, CallContext, DecisionRequest, DecisionResponse, ProviderError, Usage};

/// Send an HTTP JSON POST with optional bearer secret, cancellation, and secret redaction.
pub(crate) async fn post_json(
    client: &reqwest::Client,
    provider_id: &str,
    url: &str,
    body: &Value,
    api_key: Option<(&SecretName, &dyn SecretProvider)>,
    cx: &CallContext,
) -> Result<Value, ProviderError> {
    let mut http_req = client.post(url);
    if let Some((secret_name, secrets)) = api_key {
        let secret = secrets
            .resolve(secret_name)
            .await
            .map_err(|e| ProviderError::Secret {
                provider: provider_id.to_string(),
                message: e.to_string(),
            })?;
        cx.redactor.register_secret(&secret);
        http_req = http_req.bearer_auth(secret.expose());
    }

    send_json_request(provider_id, http_req.json(body), cx).await
}

pub(crate) async fn send_json_request(
    provider_id: &str,
    request: reqwest::RequestBuilder,
    cx: &CallContext,
) -> Result<Value, ProviderError> {
    let send_fut = request.send();
    let resp = tokio::select! {
        _ = cx.cancel.cancelled() => {
            return Err(ProviderError::Cancelled { provider: provider_id.to_string() });
        }
        res = send_fut => res.map_err(|e| ProviderError::Http {
            provider: provider_id.to_string(),
            message: cx.redactor.redact(&e.to_string()),
        })?,
    };

    let status = resp.status();
    let text_fut = resp.text();
    let text = tokio::select! {
        _ = cx.cancel.cancelled() => {
            return Err(ProviderError::Cancelled { provider: provider_id.to_string() });
        }
        res = text_fut => res.map_err(|e| ProviderError::Http {
            provider: provider_id.to_string(),
            message: cx.redactor.redact(&e.to_string()),
        })?,
    };
    if !status.is_success() {
        return Err(ProviderError::ApiStatus {
            provider: provider_id.to_string(),
            status: status.as_u16(),
            body: cx.redactor.redact(&text),
        });
    }

    serde_json::from_str(&text).map_err(|e| ProviderError::InvalidOutput {
        provider: provider_id.to_string(),
        message: cx
            .redactor
            .redact(&format!("response was not valid JSON: {e}")),
    })
}

/// Run a chat-model decision call with one schema-validation retry.
pub(crate) async fn decide_chat_json<F, Fut>(
    provider_id: &str,
    req: DecisionRequest,
    mut call: F,
) -> Result<DecisionResponse, ProviderError>
where
    F: FnMut(Vec<Value>, Value) -> Fut,
    Fut: Future<Output = Result<(String, Usage, String, Value), ProviderError>>,
{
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

    let mut usage = Usage::default();
    for attempt in 0..2 {
        let (content, reply, model, raw) = match call(messages.clone(), schema.clone()).await {
            Ok(reply) => reply,
            Err(err) if attempt > 0 => return Err(err.with_usage(usage)),
            Err(err) => return Err(err),
        };
        usage.add_turn(&reply, attempt);
        match parse_chat_structured_answers(provider_id, &content, &req.questions, &schema) {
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
            Err(err) => return Err(err.with_usage(usage)),
        }
    }

    unreachable!()
}

/// Build a strict JSON Schema describing the expected answers object for chat models.
pub fn build_questions_json_schema(questions: &IndexMap<String, Question>) -> Value {
    let mut props = serde_json::Map::new();
    let mut required = Vec::new();

    for (name, q) in questions {
        required.push(Value::String(name.clone()));
        let q_schema = match q {
            Question::Noul { instructions, .. } => json!({
                "type": "boolean",
                "description": instructions,
            }),
            Question::Choice {
                instructions,
                criteria,
            } => json!({
                "type": "string",
                "enum": criteria.keys().collect::<Vec<_>>(),
                "description": instructions,
            }),
            Question::Score {
                instructions,
                criteria,
            } => json!({
                "type": "number",
                "minimum": 0,
                "maximum": criteria.len().saturating_sub(1),
                "description": instructions,
            }),
        };
        props.insert(name.clone(), q_schema);
    }

    json!({
        "type": "object",
        "properties": props,
        "required": required,
        "additionalProperties": false
    })
}

pub fn build_chat_system_prompt(req: &DecisionRequest) -> String {
    let mut s = String::from(
        "You are a structured decision judge. Evaluate the provided data and answer every question strictly as a single JSON object matching the required schema. Do not include markdown fences or any extra commentary.\n",
    );
    if let Some(extra) = &req.instructions {
        s.push_str("\nAdditional instructions:\n");
        s.push_str(extra);
        s.push('\n');
    }
    s.push_str("\nQuestions:\n");
    for (name, q) in &req.questions {
        match q {
            Question::Noul {
                instructions,
                criteria,
            } => {
                s.push_str(&format!("- `{name}` (boolean): {instructions}\n"));
                if let Some(c) = criteria {
                    if let Some(y) = &c.yes {
                        s.push_str(&format!("  - true: {y}\n"));
                    }
                    if let Some(n) = &c.no {
                        s.push_str(&format!("  - false: {n}\n"));
                    }
                }
            }
            Question::Choice {
                instructions,
                criteria,
            } => {
                s.push_str(&format!(
                    "- `{name}` (one of {:?}): {instructions}\n",
                    criteria.keys().collect::<Vec<_>>()
                ));
                for (opt, desc) in criteria {
                    s.push_str(&format!("  - `{opt}`: {desc}\n"));
                }
            }
            Question::Score {
                instructions,
                criteria,
            } => {
                s.push_str(&format!(
                    "- `{name}` (number 0..{}): {instructions}\n",
                    criteria.len().saturating_sub(1)
                ));
                for (i, desc) in criteria.iter().enumerate() {
                    s.push_str(&format!("  - {i}: {desc}\n"));
                }
            }
        }
    }
    s
}

/// Validate a chat model's JSON response against `schema` and decode typed `Answer`s.
/// Chat models do not expose native decision probabilities, so probability fields are `None`.
pub fn parse_chat_structured_answers(
    provider: &str,
    raw_text: &str,
    questions: &IndexMap<String, Question>,
    schema: &Value,
) -> Result<(IndexMap<String, Answer>, Value), ProviderError> {
    let invalid = |msg: String| ProviderError::InvalidOutput {
        provider: provider.to_string(),
        message: msg,
    };

    let parsed: Value = serde_json::from_str(strip_code_fences(raw_text))
        .map_err(|e| invalid(format!("response is not valid JSON: {e}")))?;

    let validator = jsonschema::validator_for(schema)
        .map_err(|e| invalid(format!("failed to compile question schema: {e}")))?;
    if let Err(err) = validator.validate(&parsed) {
        return Err(invalid(format_schema_validation_error(&err)));
    }

    let obj = parsed
        .as_object()
        .ok_or_else(|| invalid("expected top-level JSON object".into()))?;

    let mut answers = IndexMap::new();
    for (name, q) in questions {
        let val = obj
            .get(name)
            .ok_or_else(|| invalid(format!("missing answer for question `{name}`")))?;
        let ans = match q {
            Question::Noul { .. } => Answer::Noul {
                value: val
                    .as_bool()
                    .ok_or_else(|| invalid(format!("expected boolean for `{name}`")))?,
                probability: None,
            },
            Question::Choice { .. } => Answer::Choice {
                value: val
                    .as_str()
                    .ok_or_else(|| invalid(format!("expected string choice for `{name}`")))?
                    .to_string(),
                probabilities: None,
            },
            Question::Score { .. } => Answer::Score {
                value: val
                    .as_f64()
                    .ok_or_else(|| invalid(format!("expected numeric score for `{name}`")))?,
                probabilities: None,
            },
        };
        answers.insert(name.clone(), ans);
    }

    Ok((answers, parsed))
}

pub(crate) fn format_schema_validation_error(err: &jsonschema::ValidationError<'_>) -> String {
    let expects_array = match err.kind() {
        jsonschema::error::ValidationErrorKind::Type {
            kind: jsonschema::error::TypeKind::Single(ty),
        } => *ty == jsonschema::JsonType::Array,
        jsonschema::error::ValidationErrorKind::Type {
            kind: jsonschema::error::TypeKind::Multiple(types),
        } => types.contains(jsonschema::JsonType::Array),
        _ => false,
    };
    if expects_array && err.instance().as_object().is_some_and(|m| m.is_empty()) {
        let path = err.instance_path().as_str();
        let loc = if path.is_empty() {
            String::new()
        } else {
            format!(" at `{path}`")
        };
        return format!(
            "JSON schema validation failed{loc}: {err} (an empty Lua table `{{}}` encodes as JSON object `{{}}`, not `[]`; use `json.array()` for an empty array)"
        );
    }
    format!("JSON schema validation failed: {err}")
}

pub(crate) fn strip_code_fences(s: &str) -> &str {
    let t = s.trim();
    if let Some(rest) = t.strip_prefix("```") {
        let after_lang = rest.find('\n').map_or(rest, |idx| &rest[idx + 1..]);
        after_lang
            .trim_end()
            .strip_suffix("```")
            .unwrap_or(after_lang)
            .trim()
    } else {
        t
    }
}
