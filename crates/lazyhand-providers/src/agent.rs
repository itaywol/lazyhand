use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::types::{CallContext, ProviderError, Usage};

/// One tool the model may call during an agent turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

/// A tool call requested by the model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRole {
    System,
    User,
    Assistant,
    Tool,
}

impl AgentRole {
    pub fn as_str(self) -> &'static str {
        match self {
            AgentRole::System => "system",
            AgentRole::User => "user",
            AgentRole::Assistant => "assistant",
            AgentRole::Tool => "tool",
        }
    }
}

/// One message in an agent transcript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentMessage {
    pub role: AgentRole,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<AgentToolCall>,
}

impl AgentMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: AgentRole::System,
            content: content.into(),
            name: None,
            tool_call_id: None,
            tool_calls: Vec::new(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: AgentRole::User,
            content: content.into(),
            name: None,
            tool_call_id: None,
            tool_calls: Vec::new(),
        }
    }

    pub fn tool(
        id: impl Into<String>,
        name: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            role: AgentRole::Tool,
            content: content.into(),
            name: Some(name.into()),
            tool_call_id: Some(id.into()),
            tool_calls: Vec::new(),
        }
    }
}

/// Why the model stopped this turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnFinish {
    Stop,
    ToolCalls,
    Length,
}

/// One model completion. Tool calls are structured; a stop turn carries the candidate artifact.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentTurn {
    pub message: AgentMessage,
    pub finish: TurnFinish,
    pub usage: Usage,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
}

/// A single tool-calling completion request.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentCompletion {
    pub prompt_name: String,
    pub messages: Vec<AgentMessage>,
    pub tools: Vec<ToolDefinition>,
    pub max_tokens: Option<u64>,
}

/// Multi-turn tool-calling completions against a configured model.
///
/// The runtime owns the tool loop. A backend returns one turn at a time.
#[async_trait]
pub trait AgentBackend: Send + Sync {
    fn id(&self) -> &str;

    /// Configured model name. Empty when this backend has none.
    fn model(&self) -> &str {
        ""
    }

    async fn complete(
        &self,
        req: AgentCompletion,
        cx: &CallContext,
    ) -> Result<AgentTurn, ProviderError>;

    async fn complete_with_progress(
        &self,
        req: AgentCompletion,
        cx: &CallContext,
        _progress: &(dyn Fn(usize) + Send + Sync),
    ) -> Result<AgentTurn, ProviderError> {
        self.complete(req, cx).await
    }
}

/// Validate `raw` against a JSON schema. Code fences are stripped first.
pub fn ensure_json_schema(schema: &Value) -> Result<(), ProviderError> {
    jsonschema::validator_for(schema)
        .map(|_| ())
        .map_err(|err| ProviderError::InvalidOutput {
            provider: "agent".into(),
            message: format!("failed to compile output schema: {err}"),
        })
}

/// Compile `schema` and return every validation error for `instance`.
///
/// Each error uses the same text as prompt `output` checks, plus the instance path when it is not already included.
pub fn schema_validation_errors(schema: &Value, instance: &Value) -> Result<Vec<String>, String> {
    ensure_json_schema(schema).map_err(|err| err.to_string())?;
    let validator = jsonschema::validator_for(schema)
        .map_err(|err| format!("failed to compile output schema: {err}"))?;
    Ok(validator
        .iter_errors(instance)
        .map(|err| {
            let formatted = crate::chat_schema::format_schema_validation_error(&err);
            let path = err.instance_path().as_str();
            if path.is_empty() || formatted.contains(path) {
                formatted
            } else {
                format!("{formatted} at `{path}`")
            }
        })
        .collect())
}

pub fn parse_validated_json(raw: &str, schema: &Value) -> Result<Value, ProviderError> {
    let invalid = |message: String| ProviderError::InvalidOutput {
        provider: "agent".into(),
        message,
    };
    let parsed: Value = serde_json::from_str(crate::chat_schema::strip_code_fences(raw))
        .map_err(|err| invalid(format!("response is not valid JSON: {err}")))?;
    let validator = jsonschema::validator_for(schema)
        .map_err(|err| invalid(format!("failed to compile output schema: {err}")))?;
    if let Err(err) = validator.validate(&parsed) {
        return Err(invalid(crate::chat_schema::format_schema_validation_error(
            &err,
        )));
    }
    Ok(parsed)
}

pub(crate) fn messages_to_api(messages: &[AgentMessage]) -> Vec<Value> {
    messages
        .iter()
        .map(|msg| {
            let mut value = json!({
                "role": msg.role.as_str(),
                "content": msg.content,
            });
            if let Some(id) = &msg.tool_call_id {
                value["tool_call_id"] = json!(id);
            }
            if let Some(name) = &msg.name {
                value["name"] = json!(name);
            }
            if !msg.tool_calls.is_empty() {
                value["tool_calls"] =
                    Value::Array(msg.tool_calls.iter().map(tool_call_to_api).collect());
            }
            value
        })
        .collect()
}

pub(crate) fn tools_to_api(tools: &[ToolDefinition]) -> Vec<Value> {
    tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                }
            })
        })
        .collect()
}

fn tool_call_to_api(call: &AgentToolCall) -> Value {
    json!({
        "id": call.id,
        "type": "function",
        "function": {
            "name": call.name,
            "arguments": call.arguments,
        }
    })
}

/// Parse an assistant message from either OpenAI-compatible or Ollama tool-call JSON.
pub(crate) fn turn_from_api_message(
    message: &Value,
    finish_reason: Option<&str>,
    usage: Usage,
    model: String,
) -> Result<AgentTurn, ProviderError> {
    let content = match &message["content"] {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    let mut tool_calls = Vec::new();
    if let Some(calls) = message["tool_calls"].as_array() {
        for (index, call) in calls.iter().enumerate() {
            let function = call.get("function").unwrap_or(call);
            let name = function["name"].as_str().unwrap_or("").to_string();
            if name.is_empty() {
                continue;
            }
            let id = call["id"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| format!("call_{index}"));
            let arguments = parse_arguments(&function["arguments"]);
            tool_calls.push(AgentToolCall {
                id,
                name,
                arguments,
            });
        }
    }
    let finish = if finish_reason == Some("length") {
        TurnFinish::Length
    } else if !tool_calls.is_empty() {
        TurnFinish::ToolCalls
    } else {
        TurnFinish::Stop
    };
    let reasoning = ["reasoning", "reasoning_content", "thinking"]
        .into_iter()
        .find_map(|key| message[key].as_str().filter(|text| !text.is_empty()))
        .map(str::to_string);
    Ok(AgentTurn {
        message: AgentMessage {
            role: AgentRole::Assistant,
            content,
            name: None,
            tool_call_id: None,
            tool_calls,
        },
        finish,
        usage,
        model,
        reasoning,
    })
}

fn parse_arguments(value: &Value) -> Value {
    match value {
        Value::String(text) => serde_json::from_str(text).unwrap_or(Value::String(text.clone())),
        Value::Null => json!({}),
        other => other.clone(),
    }
}
