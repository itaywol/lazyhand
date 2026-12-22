use lazyhand_format::capability_doc;
use lazyhand_providers::ToolDefinition;
use serde_json::{Value as JsonValue, json};

pub(super) fn tool_definitions(allow: &[String]) -> Vec<ToolDefinition> {
    allow
        .iter()
        .filter_map(|name| tool_definition(name))
        .collect()
}

fn tool_definition(name: &str) -> Option<ToolDefinition> {
    let doc = capability_doc(name)?;
    let parameters = tool_parameters(name)?;
    Some(ToolDefinition {
        name: name.to_string(),
        description: doc.notes.to_string(),
        parameters,
    })
}

fn tool_parameters(name: &str) -> Option<JsonValue> {
    Some(match name {
        "fs.read" | "fs.list" | "fs.exists" => {
            json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false})
        }
        "fs.write" => {
            json!({"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"],"additionalProperties":false})
        }
        "shell.run" => {
            json!({"type":"object","properties":{"program":{"type":"string"},"args":{"type":"array","items":{"type":"string"}},"cwd":{"type":"string"}},"required":["program"],"additionalProperties":false})
        }
        "http.request" => {
            json!({"type":"object","properties":{"method":{"type":"string"},"url":{"type":"string"},"body":{"type":"string"}},"required":["url"],"additionalProperties":false})
        }
        "judge" => {
            json!({"type":"object","properties":{"prompt":{"type":"string"},"inputs":{"type":"object"},"provider":{"type":"string"}},"required":["prompt"],"additionalProperties":false})
        }
        "workflow.run" => {
            json!({"type":"object","properties":{"target":{"type":"string"},"inputs":{"type":"object"}},"required":["target"],"additionalProperties":false})
        }
        "drafts.write" => {
            json!({"type":"object","properties":{"name":{"type":"string"},"path":{"type":"string"},"content":{"type":"string"}},"required":["name","path","content"],"additionalProperties":false})
        }
        "introspect.run" | "introspect.workspace" => {
            json!({"type":"object","properties":{},"additionalProperties":false})
        }
        "introspect.spec" => {
            json!({
                "type": "object",
                "properties": {
                    "section": {
                        "type": "string",
                        "enum": ["capabilities", "capability", "manifest", "prompt", "test", "workspace"]
                    },
                    "name": { "type": "string" }
                },
                "additionalProperties": false
            })
        }
        "mcp.search" => {
            json!({"type":"object","properties":{"query":{"type":"string"}},"required":["query"],"additionalProperties":false})
        }
        "mcp.call" => {
            json!({"type":"object","properties":{"server":{"type":"string"},"tool":{"type":"string"},"arguments":{"type":"object"}},"required":["server","tool"],"additionalProperties":false})
        }
        _ => return None,
    })
}
