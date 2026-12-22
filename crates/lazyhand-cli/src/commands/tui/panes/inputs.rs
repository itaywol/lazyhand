use super::super::{editor::Editor, next, theme::*};
use crate::inputs::parse_cli_inputs;
use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use lazyhand_format::HarnessPackage;
use ratatui::{prelude::*, widgets::Paragraph};
use serde_json::Value;

struct FieldMeta {
    required: bool,
    sensitive: bool,
    #[cfg_attr(not(feature = "remote"), allow(dead_code))]
    has_default: bool,
    hint: String,
}

#[derive(Default)]
pub(in super::super) struct Inputs {
    fields: IndexMap<String, Editor>,
    meta: IndexMap<String, FieldMeta>,
    field: Option<usize>,
}

impl Inputs {
    pub fn new(pkg: &HarnessPackage) -> Self {
        let mut inputs = Self {
            fields: IndexMap::new(),
            meta: IndexMap::new(),
            field: None,
        };
        for (name, spec) in &pkg.manifest.inputs {
            let hint = match &spec.default {
                Some(value) if !spec.sensitive => format!("default: {value}"),
                _ => spec
                    .description
                    .clone()
                    .unwrap_or_else(|| format!("{:?}", spec.param_type)),
            };
            inputs.fields.insert(name.clone(), Editor::default());
            inputs.meta.insert(
                name.clone(),
                FieldMeta {
                    required: spec.required,
                    sensitive: spec.sensitive,
                    has_default: spec.default.is_some(),
                    hint,
                },
            );
        }
        inputs
    }

    pub fn from_schema(inputs: &Value) -> Self {
        let mut form = Self::default();
        let Some(properties) = inputs.get("properties").and_then(Value::as_object) else {
            return form;
        };
        let required = inputs
            .get("required")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut names: Vec<_> = properties.keys().cloned().collect();
        names.sort();
        for name in names {
            let property = &properties[&name];
            let sensitive = property
                .get("sensitive")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let has_default = property
                .get("has_default")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || (!sensitive && property.get("default").is_some());
            let hint = if sensitive {
                if has_default {
                    "default set".into()
                } else {
                    property
                        .get("description")
                        .and_then(Value::as_str)
                        .or_else(|| property.get("type").and_then(Value::as_str))
                        .unwrap_or("")
                        .to_string()
                }
            } else if let Some(default) = property.get("default") {
                format!("default: {default}")
            } else {
                property
                    .get("description")
                    .and_then(Value::as_str)
                    .or_else(|| property.get("type").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_string()
            };
            form.fields.insert(name.clone(), Editor::default());
            form.meta.insert(
                name.clone(),
                FieldMeta {
                    required: required.iter().any(|item| item == &name),
                    sensitive,
                    has_default,
                    hint,
                },
            );
        }
        form
    }

    #[cfg(feature = "remote")]
    pub fn values(&self) -> Result<IndexMap<String, Value>> {
        let mut out = IndexMap::new();
        for (name, editor) in &self.fields {
            let meta = self.meta.get(name);
            let required = meta.is_some_and(|meta| meta.required);
            let has_default = meta.is_some_and(|meta| meta.has_default);
            let text = editor.as_str();
            if text.is_empty() {
                if has_default || !required {
                    continue;
                }
                ensure!(!required, "{name} is required");
                continue;
            }
            out.insert(name.clone(), crate::remote::parse_input_value(text));
        }
        Ok(out)
    }

    pub fn has_fields(&self) -> bool {
        !self.fields.is_empty()
    }

    pub fn desired_height(&self) -> u16 {
        self.fields.len().clamp(1, 4) as u16 + 2
    }

    pub fn focus(&mut self) {
        self.field = self.has_fields().then_some(0);
    }

    pub fn blur(&mut self) {
        self.field = None;
    }

    pub fn editing(&self) -> bool {
        self.field.is_some()
    }

    pub fn editor(&mut self) -> Option<&mut Editor> {
        self.fields
            .get_index_mut(self.field?)
            .map(|(_, field)| field)
    }

    pub fn advance(&mut self, forward: bool) {
        self.field = self.field.map(|i| next(i, self.fields.len(), forward));
    }

    pub fn last(&self) -> bool {
        self.field.is_none_or(|i| i + 1 == self.fields.len())
    }

    pub fn prefill(&mut self, name: &str, value: String) -> Result<()> {
        self.fields
            .get_mut(name)
            .context("inputs changed")?
            .insert(&value);
        self.focus();
        Ok(())
    }

    pub fn parse(&self, pkg: &HarnessPackage) -> Result<IndexMap<String, Value>> {
        let mut raw = vec![];
        for (name, spec) in &pkg.manifest.inputs {
            let value = self
                .fields
                .get(name)
                .context("Inputs changed · Esc then r to reload")?;
            if value.as_str().is_empty() && (spec.default.is_some() || !spec.required) {
                continue;
            }
            ensure!(!value.as_str().is_empty(), "{name} is required");
            raw.push(format!("{name}={}", value.as_str()));
        }
        parse_cli_inputs(&raw, pkg).map_err(|err| {
            if pkg.manifest.inputs.values().any(|p| p.sensitive) {
                anyhow::anyhow!("Invalid input · check field types in manifest.yaml")
            } else {
                err
            }
        })
    }

    pub fn draw(&self, frame: &mut Frame, area: Rect) {
        let mut rows = vec![];
        for (i, (name, value)) in self.fields.iter().enumerate() {
            let meta = self.meta.get(name);
            let focused = self.field == Some(i);
            let mut text = value.display(
                meta.is_some_and(|meta| meta.sensitive),
                focused,
                area.width
                    .saturating_sub((Line::from(name.as_str()).width() + 9) as u16),
            );
            if value.as_str().is_empty() {
                if focused {
                    text.push(' ');
                }
                if let Some(meta) = meta {
                    text.push_str(&meta.hint);
                }
            }
            rows.push(selected(
                format!(
                    "{name}{}  {text}",
                    if meta.is_some_and(|meta| meta.required) {
                        "*"
                    } else {
                        ""
                    }
                ),
                focused,
            ));
        }
        let offset =
            (self.field.unwrap_or(0) + 1).saturating_sub(area.height.saturating_sub(2) as usize);
        let block = panel("Input", ACCENT);
        frame.render_widget(
            Paragraph::new(rows).scroll((offset as u16, 0)).block(block),
            area,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::Inputs;
    use serde_json::json;

    #[test]
    fn remote_schema_shows_defaults_and_masks_sensitive_fields() {
        let form = Inputs::from_schema(&json!({
            "type": "object",
            "properties": {
                "note": { "type": "string", "default": "visible-default" },
                "pin": { "type": "string", "sensitive": true, "has_default": true }
            },
            "required": ["pin"]
        }));
        let note = form.meta.get("note").unwrap();
        assert!(note.hint.contains("visible-default"), "{}", note.hint);
        assert!(!note.sensitive);
        let pin = form.meta.get("pin").unwrap();
        assert!(pin.sensitive);
        assert!(
            !pin.hint.contains("hidden") && !pin.hint.contains("secret"),
            "{}",
            pin.hint
        );
        assert!(pin.hint.contains("default"), "{}", pin.hint);
    }

    #[cfg(feature = "remote")]
    #[test]
    fn empty_sensitive_default_is_omitted_so_the_daemon_can_apply_it() {
        let form = Inputs::from_schema(&json!({
            "type": "object",
            "properties": {
                "pin": { "type": "string", "sensitive": true, "has_default": true }
            },
            "required": ["pin"]
        }));
        let values = form.values().unwrap();
        assert!(values.is_empty(), "{values:?}");
    }
}
