use indexmap::IndexMap;
use lazyhand_format::Question;
use serde_json::{Value, json};

use crate::types::{Answer, DecisionRequest, ProviderError};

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
            } => {
                let choices: Vec<Value> =
                    criteria.keys().map(|k| Value::String(k.clone())).collect();
                json!({
                    "type": "string",
                    "enum": choices,
                    "description": instructions,
                })
            }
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
    let trimmed = strip_code_fences(raw_text);
    let parsed: Value =
        serde_json::from_str(trimmed).map_err(|e| ProviderError::InvalidOutput {
            provider: provider.to_string(),
            message: format!("response is not valid JSON: {e}"),
        })?;

    let validator =
        jsonschema::validator_for(schema).map_err(|e| ProviderError::InvalidOutput {
            provider: provider.to_string(),
            message: format!("failed to compile question schema: {e}"),
        })?;
    if let Err(err) = validator.validate(&parsed) {
        return Err(ProviderError::InvalidOutput {
            provider: provider.to_string(),
            message: format!("JSON schema validation failed: {err}"),
        });
    }

    let obj = parsed
        .as_object()
        .ok_or_else(|| ProviderError::InvalidOutput {
            provider: provider.to_string(),
            message: "expected top-level JSON object".into(),
        })?;

    let mut answers = IndexMap::new();
    for (name, q) in questions {
        let val = obj.get(name).ok_or_else(|| ProviderError::InvalidOutput {
            provider: provider.to_string(),
            message: format!("missing answer for question `{name}`"),
        })?;
        let ans = match q {
            Question::Noul { .. } => Answer::Noul {
                value: val.as_bool().ok_or_else(|| ProviderError::InvalidOutput {
                    provider: provider.to_string(),
                    message: format!("expected boolean for `{name}`"),
                })?,
                probability: None,
            },
            Question::Choice { .. } => Answer::Choice {
                value: val
                    .as_str()
                    .ok_or_else(|| ProviderError::InvalidOutput {
                        provider: provider.to_string(),
                        message: format!("expected string choice for `{name}`"),
                    })?
                    .to_string(),
                probabilities: None,
            },
            Question::Score { .. } => Answer::Score {
                value: val.as_f64().ok_or_else(|| ProviderError::InvalidOutput {
                    provider: provider.to_string(),
                    message: format!("expected numeric score for `{name}`"),
                })?,
                probabilities: None,
            },
        };
        answers.insert(name.clone(), ans);
    }

    Ok((answers, parsed))
}

fn strip_code_fences(s: &str) -> &str {
    let t = s.trim();
    if let Some(rest) = t.strip_prefix("```") {
        let after_lang = match rest.find('\n') {
            Some(idx) => &rest[idx + 1..],
            None => rest,
        };
        after_lang
            .trim_end()
            .strip_suffix("```")
            .unwrap_or(after_lang)
            .trim()
    } else {
        t
    }
}
