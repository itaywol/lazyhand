use std::collections::HashMap;

use crate::agent::{AgentMessage, AgentToolCall, AgentTurn, ToolDefinition};
use crate::types::ProviderError;

#[derive(Clone)]
pub struct WireNames {
    originals: HashMap<String, String>,
}

pub fn wire_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

impl WireNames {
    pub fn new(provider: &str, tools: &[ToolDefinition]) -> Result<Self, ProviderError> {
        let mut originals: HashMap<String, String> = HashMap::new();
        for tool in tools {
            let wire = wire_name(&tool.name);
            if let Some(first) = originals.insert(wire.clone(), tool.name.clone())
                && first != tool.name
            {
                return Err(ProviderError::ToolNameCollision {
                    provider: provider.to_string(),
                    first,
                    second: tool.name.clone(),
                    wire,
                });
            }
        }
        Ok(Self { originals })
    }

    pub(crate) fn tools(&self, tools: &[ToolDefinition]) -> Vec<ToolDefinition> {
        tools
            .iter()
            .map(|tool| ToolDefinition {
                name: wire_name(&tool.name),
                ..tool.clone()
            })
            .collect()
    }

    pub(crate) fn messages(&self, messages: &[AgentMessage]) -> Vec<AgentMessage> {
        messages
            .iter()
            .map(|message| AgentMessage {
                name: message.name.as_deref().map(wire_name),
                tool_calls: message
                    .tool_calls
                    .iter()
                    .map(|call| AgentToolCall {
                        name: wire_name(&call.name),
                        ..call.clone()
                    })
                    .collect(),
                ..message.clone()
            })
            .collect()
    }

    pub(crate) fn restore(&self, mut turn: AgentTurn) -> AgentTurn {
        for call in &mut turn.message.tool_calls {
            if let Some(original) = self.originals.get(&call.name) {
                call.name.clone_from(original);
            }
        }
        turn
    }

    pub fn resolve(&self, raw: &str) -> Option<&str> {
        if let Some((_, original)) = self
            .originals
            .iter()
            .find(|(_, original)| original.as_str() == raw)
        {
            return Some(original);
        }
        let wire = raw.strip_prefix("lazyhand__").unwrap_or(raw);
        self.originals.get(wire).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::agent::{AgentRole, TurnFinish};
    use crate::types::Usage;

    fn tool(name: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.into(),
            description: String::new(),
            parameters: json!({ "type": "object" }),
        }
    }

    #[test]
    fn dotted_names_round_trip_through_the_wire_form() {
        let tools = [tool("fs.read"), tool("introspect.workspace"), tool("judge")];
        let names = WireNames::new("compat", &tools).unwrap();
        let wire: Vec<String> = names.tools(&tools).into_iter().map(|t| t.name).collect();
        assert_eq!(wire, ["fs_read", "introspect_workspace", "judge"]);

        let call = AgentToolCall {
            id: "c1".into(),
            name: "fs_read".into(),
            arguments: json!({ "path": "a" }),
        };
        let turn = AgentTurn {
            message: AgentMessage {
                role: AgentRole::Assistant,
                content: String::new(),
                name: None,
                tool_call_id: None,
                tool_calls: vec![call],
            },
            finish: TurnFinish::ToolCalls,
            usage: Usage::default(),
            model: "m".into(),
            reasoning: None,
        };
        let restored = names.restore(turn);
        assert_eq!(restored.message.tool_calls[0].name, "fs.read");

        let history = names.messages(&[AgentMessage::tool("c1", "fs.read", "{}")]);
        assert_eq!(history[0].name.as_deref(), Some("fs_read"));
    }

    #[test]
    fn colliding_wire_names_fail_the_request() {
        let err = WireNames::new("compat", &[tool("fs.read"), tool("fs_read")])
            .err()
            .expect("collision");
        assert!(err.to_string().contains("fs_read"), "{err}");
    }
}
