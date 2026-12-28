use super::super::{editor::Editor, next, theme::*};
use crate::inputs::parse_cli_inputs;
#[cfg(feature = "remote")]
use crate::inputs::parse_schema_inputs;
use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use lazyhand_format::{InputSchema, WorkflowPackage};
use ratatui::{
    prelude::*,
    widgets::{Paragraph, Wrap},
};
use serde_json::Value;

use super::Viewport;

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
    schema: InputSchema,
    scroll: Viewport,
    run_in: Option<Editor>,
    preview: String,
}

impl Inputs {
    pub fn new(pkg: &WorkflowPackage) -> Self {
        Self::local(pkg, None, String::new())
    }

    pub fn local(pkg: &WorkflowPackage, run_in: Option<String>, preview: String) -> Self {
        let mut inputs = Self {
            fields: IndexMap::new(),
            meta: IndexMap::new(),
            field: None,
            schema: InputSchema::from_package(pkg),
            scroll: Viewport::default(),
            run_in: run_in.map(|value| {
                let mut editor = Editor::default();
                editor.replace(&value);
                editor
            }),
            preview,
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

    pub fn from_schema(inputs: &InputSchema) -> Self {
        let mut form = Self::default();
        for (name, property) in &inputs.properties {
            form.fields.insert(name.clone(), Editor::default());
            form.meta.insert(
                name.clone(),
                FieldMeta {
                    required: inputs.is_required(name),
                    sensitive: property.sensitive,
                    has_default: property.has_default || property.default.is_some(),
                    hint: property.hint(),
                },
            );
        }
        form.schema = inputs.clone();
        form
    }

    #[cfg(feature = "remote")]
    pub fn values(&self) -> Result<IndexMap<String, Value>> {
        let mut raw = Vec::new();
        for (name, editor) in &self.fields {
            let meta = self.meta.get(name);
            let required = meta.is_some_and(|meta| meta.required);
            let has_default = meta.is_some_and(|meta| meta.has_default);
            let text = editor.as_str();
            if text.is_empty() {
                if required && !has_default {
                    anyhow::bail!("{name} is required");
                }
                continue;
            }
            raw.push(format!("{name}={text}"));
        }
        parse_schema_inputs(&raw, &self.schema)
    }

    pub fn has_fields(&self) -> bool {
        self.run_in.is_some() || !self.fields.is_empty()
    }

    pub fn run_dir_text(&self) -> Option<&str> {
        self.run_in.as_ref().map(Editor::as_str)
    }

    fn field_count(&self) -> usize {
        self.fields.len() + usize::from(self.run_in.is_some())
    }

    pub fn desired_height(&self, width: u16) -> u16 {
        let inner = width.saturating_sub(2).max(1);
        let wrap = Wrap { trim: false };
        let mut rows: usize = self
            .fields
            .iter()
            .enumerate()
            .map(|(i, (name, value))| {
                self.field_lines(i, name, value)
                    .iter()
                    .map(|line| Paragraph::new(line.clone()).wrap(wrap).line_count(inner))
                    .sum::<usize>()
            })
            .sum();
        if let Some(run_in) = &self.run_in {
            rows += self
                .field_lines(self.fields.len(), "Run in", run_in)
                .iter()
                .map(|line| Paragraph::new(line.clone()).wrap(wrap).line_count(inner))
                .sum::<usize>();
        }
        if !self.preview.is_empty() {
            rows += self.preview.lines().count().min(6);
        }
        let rows = rows
            .saturating_add(usize::from(self.editing()))
            .clamp(1, 12);
        rows as u16 + 2
    }

    pub fn pages(&mut self, delta: i16) {
        self.scroll.pages(delta);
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
        self.scroll.follow();
        let field = self.field?;
        if field == self.fields.len() {
            return self.run_in.as_mut();
        }
        self.fields.get_index_mut(field).map(|(_, field)| field)
    }

    pub fn advance(&mut self, forward: bool) {
        self.field = self.field.map(|i| next(i, self.field_count(), forward));
        self.scroll.follow();
    }

    pub fn last(&self) -> bool {
        self.field.is_none_or(|i| i + 1 == self.field_count())
    }

    pub fn prefill(&mut self, name: &str, value: String) -> Result<()> {
        self.fields
            .get_mut(name)
            .context("inputs changed")?
            .insert(&value);
        self.field = self
            .fields
            .get_index_of(name)
            .or_else(|| self.has_fields().then_some(0));
        Ok(())
    }

    pub fn prefill_recorded(&mut self, inputs: &Value) {
        let Some(fields) = inputs.as_object() else {
            return;
        };
        for (name, value) in fields {
            if self.meta.get(name).is_some_and(|meta| meta.sensitive) {
                continue;
            }
            if let Some(text) = lazyhand_telemetry::reusable_input_text(value)
                && let Some(editor) = self.fields.get_mut(name)
            {
                editor.replace(&text);
            }
        }
    }

    pub fn parse(&self, pkg: &WorkflowPackage) -> Result<IndexMap<String, Value>> {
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

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let mut rows = vec![];
        let mut focus = 0;
        for (i, (name, value)) in self.fields.iter().enumerate() {
            if self.field == Some(i) {
                focus = rows.len() + value.cursor_row();
            }
            rows.extend(self.field_lines(i, name, value));
        }
        if let Some(run_in) = &self.run_in {
            let index = self.fields.len();
            if self.field == Some(index) {
                focus = rows.len() + run_in.cursor_row();
            }
            rows.extend(self.field_lines(index, "Run in", run_in));
        }
        if !self.preview.is_empty() {
            rows.push(Line::from("Access and models").fg(MUTED));
            for line in self.preview.lines().take(6) {
                rows.push(Line::from(line.to_string()).fg(MUTED));
            }
        }
        if self.editing() {
            rows.push(Line::from("Enter newline · Ctrl+S / Ctrl+Enter submit").fg(MUTED));
        }
        self.scroll
            .draw(frame, area, panel("Input", ACCENT), rows, focus);
    }

    fn field_lines(&self, index: usize, name: &str, value: &Editor) -> Vec<Line<'static>> {
        let meta = self.meta.get(name);
        let focused = self.field == Some(index);
        let required = if meta.is_some_and(|meta| meta.required) {
            "*"
        } else {
            ""
        };
        let secret = meta.is_some_and(|meta| meta.sensitive);
        let mut body = value.rows(secret, focused);
        if value.as_str().is_empty() {
            if focused && body.first().is_some_and(|line| line.is_empty()) {
                body[0].push(' ');
            }
            if let Some(meta) = meta
                && let Some(first) = body.first_mut()
            {
                first.push_str(&meta.hint);
            }
        }
        body.into_iter()
            .enumerate()
            .map(|(line, text)| {
                let label = if line == 0 {
                    format!("{name}{required}  {text}")
                } else {
                    format!("  {text}")
                };
                selected(label, focused)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::Inputs;
    use serde_json::json;

    #[test]
    fn remote_schema_shows_defaults_and_masks_sensitive_fields() {
        let form = Inputs::from_schema(
            &serde_json::from_value(json!({
                "type": "object",
                "properties": {
                    "note": { "type": "string", "default": "visible-default" },
                    "pin": { "type": "string", "sensitive": true, "has_default": true }
                },
                "required": ["pin"]
            }))
            .unwrap(),
        );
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
        let form = Inputs::from_schema(
            &serde_json::from_value(json!({
                "type": "object",
                "properties": {
                    "pin": { "type": "string", "sensitive": true, "has_default": true }
                },
                "required": ["pin"]
            }))
            .unwrap(),
        );
        let values = form.values().unwrap();
        assert!(values.is_empty(), "{values:?}");
    }
}
