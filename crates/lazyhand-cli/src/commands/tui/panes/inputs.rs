use super::super::{editor::Editor, next, theme::*};
use crate::inputs::parse_cli_inputs;
use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use lazyhand_format::HarnessPackage;
use ratatui::{prelude::*, widgets::Paragraph};
use serde_json::Value;

#[derive(Default)]
pub(in super::super) struct Inputs {
    fields: IndexMap<String, Editor>,
    field: Option<usize>,
}

impl Inputs {
    pub fn new(pkg: &HarnessPackage) -> Self {
        Self {
            fields: pkg
                .manifest
                .inputs
                .keys()
                .map(|name| (name.clone(), Editor::default()))
                .collect(),
            field: None,
        }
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

    pub fn draw(&self, frame: &mut Frame, area: Rect, pkg: &HarnessPackage) {
        let mut rows = vec![];
        for (i, (name, value)) in self.fields.iter().enumerate() {
            let spec = &pkg.manifest.inputs[name];
            let focused = self.field == Some(i);
            let mut text = value.display(
                spec.sensitive,
                focused,
                area.width
                    .saturating_sub((Line::from(name.as_str()).width() + 9) as u16),
            );
            if value.as_str().is_empty() {
                let hint = match &spec.default {
                    Some(v) if !spec.sensitive => format!("default: {v}"),
                    _ => spec
                        .description
                        .clone()
                        .unwrap_or_else(|| format!("{:?}", spec.param_type)),
                };
                if focused {
                    text.push(' ');
                }
                text.push_str(&hint);
            }
            rows.push(selected(
                format!("{name}{}  {text}", if spec.required { "*" } else { "" }),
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
