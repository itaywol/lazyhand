use std::collections::BTreeMap;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::lock::ToolPin;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaShape {
    pub required: Vec<String>,
    pub optional: Vec<String>,
    pub types: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriftClass {
    Match,
    Additive { reason: String },
    Breaking { reason: String },
}

pub fn schema_sha256(schema: &Value) -> String {
    hex_encode(&Sha256::digest(canonical_json(schema).as_bytes()))
}

pub fn schema_shape(schema: &Value) -> SchemaShape {
    let mut required = string_list(schema.get("required"));
    required.sort();
    required.dedup();
    let mut types = BTreeMap::new();
    let mut optional = Vec::new();
    if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
        for (name, spec) in properties {
            types.insert(name.clone(), json_type(spec));
            if !required.iter().any(|item| item == name) {
                optional.push(name.clone());
            }
        }
    }
    optional.sort();
    SchemaShape {
        required,
        optional,
        types,
    }
}

pub fn classify(pin: &ToolPin, live_schema: &Value) -> DriftClass {
    let live_sha = schema_sha256(live_schema);
    if live_sha == pin.schema_sha256 {
        return DriftClass::Match;
    }
    let live = schema_shape(live_schema);
    let mut breaking = Vec::new();
    let mut additive = Vec::new();
    for name in &pin.required {
        if !live.required.iter().any(|item| item == name) {
            breaking.push(format!("removed required parameter `{name}`"));
        }
    }
    for name in &live.required {
        if !pin.required.iter().any(|item| item == name) {
            breaking.push(format!("new required parameter `{name}`"));
        }
    }
    for (name, old_ty) in &pin.types {
        match live.types.get(name) {
            Some(new_ty) if new_ty != old_ty => {
                let from = if old_ty.is_empty() {
                    "untyped"
                } else {
                    old_ty.as_str()
                };
                let to = if new_ty.is_empty() {
                    "untyped"
                } else {
                    new_ty.as_str()
                };
                breaking.push(format!("type of `{name}` changed from `{from}` to `{to}`"));
            }
            None if !pin.required.iter().any(|item| item == name) => {
                additive.push(format!("removed optional parameter `{name}`"));
            }
            _ => {}
        }
    }
    for name in &live.optional {
        if !pin.types.contains_key(name) && !pin.required.iter().any(|item| item == name) {
            additive.push(format!("new optional parameter `{name}`"));
        }
    }
    if !breaking.is_empty() {
        DriftClass::Breaking {
            reason: breaking.join("; "),
        }
    } else if additive.is_empty() {
        DriftClass::Additive {
            reason: "schema text changed and required parameters and types are unchanged".into(),
        }
    } else {
        DriftClass::Additive {
            reason: additive.join("; "),
        }
    }
}

pub fn pin_from_schema(schema: &Value) -> (String, SchemaShape) {
    (schema_sha256(schema), schema_shape(schema))
}

fn json_type(spec: &Value) -> String {
    match spec.get("type") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => {
            let mut parts: Vec<_> = items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            parts.sort();
            parts.join("|")
        }
        _ => String::new(),
    }
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn canonical_json(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(true) => "true".into(),
        Value::Bool(false) => "false".into(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into()),
        Value::Array(items) => {
            let parts: Vec<_> = items.iter().map(canonical_json).collect();
            format!("[{}]", parts.join(","))
        }
        Value::Object(map) => {
            let mut keys: Vec<_> = map.keys().collect();
            keys.sort();
            let parts: Vec<_> = keys
                .into_iter()
                .map(|key| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(key).unwrap_or_else(|_| "\"\"".into()),
                        canonical_json(&map[key])
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xf) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lock::ToolPin;
    use serde_json::json;

    fn pin(schema: Value) -> ToolPin {
        let (schema_sha256, shape) = pin_from_schema(&schema);
        ToolPin {
            schema_sha256,
            required: shape.required,
            optional: shape.optional,
            types: shape.types,
        }
    }

    #[test]
    fn digest_ignores_key_order_and_classifies_drift() {
        let base = json!({
            "type": "object",
            "required": ["id"],
            "properties": { "id": { "type": "string" }, "note": { "type": "string" } }
        });
        let reordered = json!({
            "properties": { "note": { "type": "string" }, "id": { "type": "string" } },
            "required": ["id"],
            "type": "object"
        });
        assert_eq!(schema_sha256(&base), schema_sha256(&reordered));
        let pinned = pin(base);
        assert_eq!(classify(&pinned, &reordered), DriftClass::Match);

        let optional = json!({
            "type": "object",
            "required": ["id"],
            "properties": {
                "id": { "type": "string" },
                "note": { "type": "string" },
                "draft": { "type": "boolean" }
            }
        });
        assert!(matches!(
            classify(&pinned, &optional),
            DriftClass::Additive { reason } if reason.contains("draft")
        ));

        let required = json!({
            "type": "object",
            "required": ["id", "force"],
            "properties": {
                "id": { "type": "string" },
                "note": { "type": "string" },
                "force": { "type": "boolean" }
            }
        });
        assert!(matches!(
            classify(&pinned, &required),
            DriftClass::Breaking { reason } if reason.contains("force")
        ));

        let retyped = json!({
            "type": "object",
            "required": ["id"],
            "properties": { "id": { "type": "integer" }, "note": { "type": "string" } }
        });
        assert!(matches!(
            classify(&pinned, &retyped),
            DriftClass::Breaking { reason } if reason.contains("type of `id`")
        ));
    }
}
