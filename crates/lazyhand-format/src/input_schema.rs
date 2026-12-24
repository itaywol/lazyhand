use std::path::Path;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::manifest::{ParamSpec, ParamType};

/// Catalog and remote-form view of a workflow's declared inputs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputSchema {
    #[serde(rename = "type", default = "object_type")]
    pub schema_type: String,
    #[serde(default)]
    pub properties: IndexMap<String, InputProperty>,
    #[serde(default)]
    pub required: Vec<String>,
}

fn object_type() -> String {
    "object".into()
}

impl Default for InputSchema {
    fn default() -> Self {
        Self {
            schema_type: object_type(),
            properties: IndexMap::new(),
            required: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputProperty {
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub json_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub param_type: Option<ParamType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub sensitive: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_default: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl InputSchema {
    pub fn from_params(inputs: &IndexMap<String, ParamSpec>) -> Self {
        let mut properties = IndexMap::new();
        let mut required = Vec::new();
        for (name, spec) in inputs {
            properties.insert(name.clone(), InputProperty::from_spec(spec));
            if spec.required {
                required.push(name.clone());
            }
        }
        Self {
            schema_type: object_type(),
            properties,
            required,
        }
    }

    pub fn from_package(pkg: &crate::WorkflowPackage) -> Self {
        Self::from_params(&pkg.manifest.inputs)
    }

    pub fn property(&self, name: &str) -> Option<&InputProperty> {
        self.properties.get(name)
    }

    pub fn is_required(&self, name: &str) -> bool {
        self.required.iter().any(|item| item == name)
    }

    /// Parse `KEY=VALUE` pairs and JSON-object `--input` values using declared types.
    pub fn parse_cli_inputs(
        &self,
        raw_inputs: &[String],
    ) -> Result<IndexMap<String, Value>, String> {
        let mut map = IndexMap::new();
        for item in raw_inputs {
            let trimmed = item.trim();
            if trimmed.starts_with('{') {
                let parsed: Value = serde_json::from_str(trimmed)
                    .map_err(|err| format!("invalid JSON --input `{item}`: {err}"))?;
                let obj = parsed
                    .as_object()
                    .ok_or_else(|| format!("JSON --input must be an object, got `{item}`"))?;
                for (k, v) in obj {
                    map.insert(k.clone(), self.coerce_json_input(k, v.clone()));
                }
                continue;
            }
            let Some((k, v)) = item.split_once('=') else {
                return Err(format!(
                    "invalid --input `{item}`: expected KEY=VALUE or JSON object"
                ));
            };
            map.insert(k.to_string(), self.coerce_text(k, v)?);
        }
        Ok(map)
    }

    pub fn coerce_text(&self, key: &str, value: &str) -> Result<Value, String> {
        match self.property(key).map(InputProperty::declared_type) {
            Some(ParamType::Boolean) => match value {
                "true" => Ok(Value::Bool(true)),
                "false" => Ok(Value::Bool(false)),
                _ => Err(format!(
                    "input `{key}` expects boolean (`true` or `false`), got `{value}`"
                )),
            },
            Some(ParamType::Integer) => {
                let n: i64 = value
                    .parse()
                    .map_err(|_| format!("input `{key}` expects integer, got `{value}`"))?;
                Ok(Value::Number(n.into()))
            }
            Some(ParamType::Number) => {
                let f: f64 = value
                    .parse()
                    .map_err(|_| format!("input `{key}` expects number, got `{value}`"))?;
                serde_json::Number::from_f64(f)
                    .map(Value::Number)
                    .ok_or_else(|| "non-finite float".into())
            }
            Some(ParamType::Array | ParamType::Object) => serde_json::from_str(value)
                .map_err(|err| format!("input `{key}` expects JSON value: {err}")),
            Some(ParamType::Path) => Ok(resolve_cli_path(value)),
            _ => Ok(Value::String(value.to_string())),
        }
    }

    fn coerce_json_input(&self, key: &str, value: Value) -> Value {
        if self.property(key).map(InputProperty::declared_type) == Some(ParamType::Path)
            && let Some(raw) = value.as_str()
        {
            return resolve_cli_path(raw);
        }
        value
    }

    pub fn mask_sensitive(
        &self,
        mut inputs: Value,
        mut hide: impl FnMut(&str, &mut Value),
    ) -> Value {
        if let Some(object) = inputs.as_object_mut() {
            for (name, spec) in &self.properties {
                if !spec.sensitive {
                    continue;
                }
                let Some(value) = object.get_mut(name) else {
                    continue;
                };
                hide(name, value);
            }
        }
        inputs
    }
}

impl InputProperty {
    pub fn from_spec(spec: &ParamSpec) -> Self {
        let mut property = Self {
            json_type: json_type(spec.param_type).map(str::to_string),
            param_type: Some(spec.param_type),
            description: spec.description.clone(),
            sensitive: spec.sensitive,
            has_default: spec.default.is_some(),
            default: None,
        };
        if spec.sensitive {
            property.default = None;
        } else {
            property.default = spec.default.clone();
            if property.default.is_some() {
                property.has_default = true;
            }
        }
        property
    }

    pub fn declared_type(&self) -> ParamType {
        if let Some(param_type) = self.param_type {
            return param_type;
        }
        match self.json_type.as_deref() {
            Some("number") => ParamType::Number,
            Some("integer") => ParamType::Integer,
            Some("boolean") => ParamType::Boolean,
            Some("array") => ParamType::Array,
            Some("object") => ParamType::Object,
            Some("string") => ParamType::String,
            _ => ParamType::Any,
        }
    }

    pub fn hint(&self) -> String {
        if self.sensitive {
            if self.has_default {
                return "default set".into();
            }
            return self
                .description
                .clone()
                .or_else(|| self.json_type.clone())
                .unwrap_or_default();
        }
        if let Some(default) = &self.default {
            return format!("default: {default}");
        }
        self.description
            .clone()
            .or_else(|| self.json_type.clone())
            .unwrap_or_default()
    }
}

fn json_type(ty: ParamType) -> Option<&'static str> {
    match ty {
        ParamType::String | ParamType::Path => Some("string"),
        ParamType::Number => Some("number"),
        ParamType::Integer => Some("integer"),
        ParamType::Boolean => Some("boolean"),
        ParamType::Array => Some("array"),
        ParamType::Object => Some("object"),
        ParamType::Any => None,
    }
}

fn resolve_cli_path(v: &str) -> Value {
    let p = Path::new(v);
    if !p.is_absolute() && p.exists() {
        let abs = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        Value::String(abs.display().to_string())
    } else {
        Value::String(v.to_string())
    }
}

impl InputSchema {
    pub fn as_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| {
            let mut properties = Map::new();
            for (name, spec) in &self.properties {
                properties.insert(
                    name.clone(),
                    serde_json::to_value(spec).unwrap_or(Value::Null),
                );
            }
            serde_json::json!({
                "type": "object",
                "properties": properties,
                "required": self.required,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ParamSpec;
    use serde_json::json;

    fn spec(param_type: ParamType) -> ParamSpec {
        ParamSpec {
            param_type,
            required: false,
            default: None,
            max_chars: None,
            sensitive: false,
            description: None,
        }
    }

    #[test]
    fn schema_hides_sensitive_defaults_and_parses_typed_cli_inputs() {
        let mut inputs = IndexMap::new();
        inputs.insert("note".into(), spec(ParamType::String));
        inputs.insert(
            "pin".into(),
            ParamSpec {
                sensitive: true,
                default: Some(json!("hidden")),
                required: true,
                ..spec(ParamType::String)
            },
        );
        inputs.insert("count".into(), spec(ParamType::Integer));
        let schema = InputSchema::from_params(&inputs);
        let json = schema.as_json();
        assert_eq!(json["properties"]["pin"]["sensitive"], true);
        assert_eq!(json["properties"]["pin"]["has_default"], true);
        assert!(json["properties"]["pin"].get("default").is_none());
        assert_eq!(schema.required, ["pin"]);

        let parsed = schema
            .parse_cli_inputs(&["note=42".into(), "count=7".into()])
            .unwrap();
        assert_eq!(parsed["note"], json!("42"));
        assert_eq!(parsed["count"], json!(7));

        let from_json = schema
            .parse_cli_inputs(&[r#"{"note":"hi","count":3}"#.into()])
            .unwrap();
        assert_eq!(from_json["note"], json!("hi"));
        assert_eq!(from_json["count"], json!(3));

        let round_trip: InputSchema = serde_json::from_value(json).unwrap();
        assert_eq!(
            round_trip.property("note").unwrap().declared_type(),
            ParamType::String
        );
        assert!(round_trip.property("pin").unwrap().sensitive);
        assert!(round_trip.property("pin").unwrap().has_default);
    }
}
