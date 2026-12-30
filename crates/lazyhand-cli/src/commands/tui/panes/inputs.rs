use super::super::{
    editor::Editor,
    mouse::{HitMap, Target},
    next,
    theme::*,
};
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

use super::{Viewport, draw_access};

const RUN_IN: &str = "Run in";
const MAX_LABEL_WIDTH: usize = 18;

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
    preview_scroll: Viewport,
    run_in: Option<Editor>,
    preview: Vec<(&'static str, String)>,
}

impl Inputs {
    pub fn new(pkg: &WorkflowPackage) -> Self {
        Self::local(pkg, None, Vec::new())
    }

    pub fn local(
        pkg: &WorkflowPackage,
        run_in: Option<String>,
        preview: Vec<(&'static str, String)>,
    ) -> Self {
        let mut inputs = Self {
            fields: IndexMap::new(),
            meta: IndexMap::new(),
            field: None,
            schema: InputSchema::from_package(pkg),
            scroll: Viewport::default(),
            preview_scroll: Viewport::default(),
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

    pub fn has_preview(&self) -> bool {
        !self.preview.is_empty()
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
                .field_lines(self.fields.len(), RUN_IN, run_in)
                .iter()
                .map(|line| Paragraph::new(line.clone()).wrap(wrap).line_count(inner))
                .sum::<usize>();
        }
        rows.clamp(1, 12) as u16 + 2
    }

    pub fn scroll(&mut self, preview: bool) -> &mut Viewport {
        if preview {
            &mut self.preview_scroll
        } else {
            &mut self.scroll
        }
    }

    pub fn pages(&mut self, delta: i16) {
        self.scroll(self.has_preview()).pages(delta);
    }

    pub fn pick(&mut self, field: usize) {
        self.field = Some(field);
        self.scroll.hold();
    }

    pub fn scrollable(&self) -> bool {
        if self.has_preview() {
            self.preview_scroll.scrollable()
        } else {
            self.scroll.scrollable()
        }
    }

    pub fn focus(&mut self) {
        self.field = self.has_fields().then_some(0);
        self.scroll.follow();
        self.preview_scroll = Viewport::default();
    }

    pub fn blur(&mut self) {
        self.field = None;
        self.preview_scroll = Viewport::default();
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

    pub fn on_run_in(&self) -> bool {
        self.run_in.is_some() && self.field == Some(self.fields.len())
    }

    pub fn paste(&mut self, text: &str) {
        let single_line = self.on_run_in();
        let Some(editor) = self.editor() else {
            return;
        };
        if single_line {
            editor.insert(&text.replace(['\r', '\n'], ""));
        } else {
            editor.insert(text);
        }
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
        self.scroll.follow();
        self.preview_scroll = Viewport::default();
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

    pub fn draw(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        title: &str,
        focused: bool,
        hits: &mut HitMap,
    ) {
        let mut rows = vec![];
        let mut targets = vec![];
        let mut focus = 0;
        for (i, (name, value)) in self.fields.iter().enumerate() {
            if self.field == Some(i) {
                focus = rows.len() + value.cursor_row();
            }
            rows.extend(self.field_lines(i, name, value));
            targets.resize(rows.len(), Some(Target::Field(i)));
        }
        if let Some(run_in) = &self.run_in {
            let index = self.fields.len();
            if self.field == Some(index) {
                focus = rows.len() + run_in.cursor_row();
            }
            rows.extend(self.field_lines(index, RUN_IN, run_in));
            targets.resize(rows.len(), Some(Target::Field(index)));
        }
        self.scroll
            .draw(frame, area, panel(title, focused), rows, focus);
        hits.clear();
        hits.add(area, Target::Modal);
        self.scroll.record(hits, targets);
    }

    pub fn draw_preview(&mut self, frame: &mut Frame, area: Rect) {
        let fields = self
            .preview
            .iter()
            .map(|(label, value)| (*label, value.clone()));
        draw_access(frame, area, fields, &mut self.preview_scroll);
    }

    fn label_width(&self) -> usize {
        let names = self.fields.keys().map(|name| {
            let required = self.meta.get(name).is_some_and(|meta| meta.required);
            name.chars().count() + usize::from(required)
        });
        let run_in = self.run_in.as_ref().map(|_| RUN_IN.len());
        names.chain(run_in).max().unwrap_or(0).min(MAX_LABEL_WIDTH)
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
        let label = format!("{name}{required}");
        let column = self.label_width();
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
                let label = if line == 0 { label.as_str() } else { "" };
                selected(format!("{label:<column$}  {text}"), focused)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{HitMap, Inputs};
    use camino::Utf8Path;
    use lazyhand_format::WorkflowPackage;
    use ratatui::{Frame, Terminal, backend::TestBackend, layout::Rect};
    use serde_json::json;

    fn sample_pkg(dir: &std::path::Path) -> WorkflowPackage {
        std::fs::write(
            dir.join("manifest.yaml"),
            "schema: lazyhand/1\nname: demo\nversion: 1.0.0\ninputs:\n  note: { type: string, description: 'short note' }\n  pin: { type: string, sensitive: true }\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("workflow.lua"),
            "function workflow.main() return {} end\n",
        )
        .unwrap();
        WorkflowPackage::load(Utf8Path::from_path(dir).unwrap()).unwrap()
    }

    fn render_panel(width: u16, height: u16, draw: impl FnOnce(&mut Frame<'_>, Rect)) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let area = Rect::new(0, 0, width, height);
        terminal.draw(|frame| draw(frame, area)).unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .chunks(width.into())
            .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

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

    #[test]
    fn preview_stays_out_of_input_rows_and_preserves_urls_and_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = sample_pkg(tmp.path());
        let preview = vec![
            ("Source", "/work/wf/demo".into()),
            (
                "Default model",
                "grok · grok-4 · secret: XAI_API_KEY".into(),
            ),
            ("HTTP hosts", "https://api.example.com:8443/v1".into()),
            ("MCP tools", "github: list_issues".into()),
        ];
        let mut form = Inputs::local(&pkg, Some("/work/project".into()), preview);
        let mut plain = Inputs::local(&pkg, Some("/work/project".into()), Vec::new());
        assert!(form.has_preview());
        assert!(!plain.has_preview());

        form.focus();
        plain.focus();
        assert_eq!(form.desired_height(70), plain.desired_height(70));

        form.advance(true);
        form.editor().unwrap().insert("1234");
        let input = render_panel(70, 6, |frame, area| {
            form.draw(frame, area, "Run demo", true, &mut HitMap::default())
        });
        assert!(
            input.contains("note") && input.contains("short note"),
            "{input}"
        );
        assert!(input.contains("••••") && !input.contains("1234"), "{input}");
        assert!(
            input.contains("Run in") && input.contains("/work/project"),
            "{input}"
        );
        assert!(
            !input.contains("Access and models")
                && !input.contains("XAI_API_KEY")
                && !input.contains("Enter newline"),
            "{input}"
        );

        let access = render_panel(70, 8, |frame, area| form.draw_preview(frame, area));
        assert!(access.contains("Access and models"), "{access}");
        assert!(
            access.contains("Source") && access.contains("/work/wf/demo"),
            "{access}"
        );
        assert!(
            access.contains("https://api.example.com:8443/v1"),
            "{access}"
        );
        assert!(access.contains("github: list_issues"), "{access}");
        assert!(access.contains("XAI_API_KEY"), "{access}");
    }

    #[test]
    fn pages_scroll_input_without_preview_and_editing_follows_cursor() {
        let mut form = Inputs::from_schema(
            &serde_json::from_value(json!({
                "type": "object",
                "properties": {
                    "f0": { "type": "string" },
                    "f1": { "type": "string" },
                    "f2": { "type": "string" },
                    "f3": { "type": "string" },
                    "f4": { "type": "string" },
                    "f5": { "type": "string" },
                    "f6": { "type": "string" },
                    "f7": { "type": "string" }
                }
            }))
            .unwrap(),
        );
        assert!(!form.has_preview());
        form.focus();

        let first = render_panel(40, 5, |frame, area| {
            form.draw(frame, area, "Run demo", true, &mut HitMap::default())
        });
        assert!(form.scrollable());
        assert!(first.contains("f0"), "{first}");

        form.pages(2);
        let paged = render_panel(40, 5, |frame, area| {
            form.draw(frame, area, "Run demo", true, &mut HitMap::default())
        });
        assert!(!paged.contains("f0") && paged.contains("f4"), "{paged}");

        form.editor().unwrap().insert("hi");
        let followed = render_panel(40, 5, |frame, area| {
            form.draw(frame, area, "Run demo", true, &mut HitMap::default())
        });
        assert!(
            followed.contains("f0") && followed.contains("hi▏"),
            "{followed}"
        );
    }
}
