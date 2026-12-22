use lazyhand_format::HarnessPackage;
use lazyhand_telemetry::{EventKind, WorkflowEvent};
use ratatui::prelude::*;
use serde_json::Value;

use super::super::theme::*;
use super::Viewport;

#[derive(Default)]
pub(in super::super) struct Activity {
    summary_scroll: Viewport,
    detail_scroll: Viewport,
    entries: Vec<Entry>,
}

enum Entry {
    Message(String),
    Detail(String),
    Result { preview: String, json: String },
    Error(String),
}

impl Activity {
    pub fn scroll(&mut self, detailed: bool) -> &mut Viewport {
        if detailed {
            &mut self.detail_scroll
        } else {
            &mut self.summary_scroll
        }
    }

    pub fn has_run(&self) -> bool {
        !self.entries.is_empty()
    }

    pub fn error(&mut self, line: String) {
        self.entries.push(Entry::Error(line));
    }

    pub fn detail(&mut self, line: String) {
        self.entries.push(Entry::Detail(line));
    }

    pub fn event(&mut self, event: &WorkflowEvent) {
        use Entry::*;
        let d = &event.data;
        let line = match event.event {
            EventKind::OutputMessage => d["message"].as_str().map(|s| Message(s.to_owned())),
            EventKind::LogEmitted => d["message"].as_str().map(|s| {
                match d["level"]
                    .as_str()
                    .unwrap_or_default()
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "debug" | "info" | "trace" => Detail(s.to_owned()),
                    "error" => Error(s.to_owned()),
                    _ => Message(s.to_owned()),
                }
            }),
            EventKind::RunStarted if event.parent_span_id.is_none() => {
                Some(Detail(format!("Inputs  {}", d["inputs"])))
            }
            EventKind::RunFinished if event.parent_span_id.is_none() => (!d["outputs"].is_null())
                .then(|| Result {
                    preview: preview(&d["outputs"]),
                    json: serde_json::to_string_pretty(&d["outputs"]).unwrap_or_default(),
                }),
            EventKind::GrantPersisted => Some(Message(format!("Saved grant · {}", d["path"]))),
            EventKind::CheckRecorded if d["passed"] == true => {
                Some(Detail(format!("✓  {}", d["name"])))
            }
            EventKind::CheckRecorded => Some(Error(format!("✗  {}", d["name"]))),
            EventKind::ApprovalResolved => d["outcome"].as_str().map(|s| {
                let text = match d["source"].as_str() {
                    Some(source) if !source.is_empty() => {
                        format!("Approval · {s} via {source}")
                    }
                    _ => format!("Approval · {s}"),
                };
                if s == "approved" {
                    Detail(text)
                } else {
                    Message(text)
                }
            }),
            _ => None,
        };
        if let Some(line) = line {
            self.entries.push(line);
        }
    }

    pub fn draw(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        pkg: Option<&HarnessPackage>,
        focused: bool,
        detailed: bool,
        elapsed_ms: u128,
    ) {
        let mut lines = vec![];
        let title = if !self.has_run() {
            if let Some(pkg) = pkg {
                let manifest = &pkg.manifest;
                lines.push(Line::from(manifest.name.as_str()).fg(ACCENT).bold());
                if let Some(desc) = &pkg.manifest.description {
                    lines.push(Line::from(desc.as_str()));
                }
            } else {
                lines.push(Line::from("No harness loaded").fg(ATTENTION));
                lines.push(Line::from(
                    "Create one with lazyhand new <name>, or open a workspace.",
                ));
            }
            let inner = panel("Overview", BORDER).inner(area);
            if let Some(art) = crate::brand::idle_mascot(inner.width, inner.height, elapsed_ms) {
                let mut painted: Vec<Line> =
                    art.lines.into_iter().map(|line| line.centered()).collect();
                painted.push(Line::default());
                painted.append(&mut lines);
                lines = painted;
            }
            "Overview"
        } else {
            for entry in &self.entries {
                let (text, color) = match entry {
                    Entry::Detail(_) if !detailed => continue,
                    Entry::Detail(text) => (text, MUTED),
                    Entry::Message(text) => (text, Color::Reset),
                    Entry::Error(text) => (text, ERROR),
                    Entry::Result { preview, json } => {
                        if !lines.is_empty() {
                            lines.push(Line::default());
                        }
                        lines.push(Line::from("Result").fg(ACCENT).bold());
                        (if detailed { json } else { preview }, Color::Reset)
                    }
                };
                lines.extend(text.lines().map(|s| Line::from(s).fg(color)));
            }
            if lines.is_empty() {
                lines.push(Line::from("No output yet").fg(MUTED));
            }
            if detailed { "Run details" } else { "Activity" }
        };
        let border = if focused { ACCENT } else { BORDER };
        let anchor = if self.has_run() { usize::MAX } else { 0 };
        let scroll = if detailed {
            &mut self.detail_scroll
        } else {
            &mut self.summary_scroll
        };
        scroll.draw(frame, area, panel(title, border), lines, anchor);
    }
}

fn preview(value: &Value) -> String {
    fn compact(value: &Value) -> String {
        match value {
            Value::Array(items)
                if !items.is_empty() && items.iter().take(3).all(Value::is_string) =>
            {
                let mut rows = items
                    .iter()
                    .take(3)
                    .map(|v| format!("  • {}", v.as_str().unwrap_or_default()))
                    .collect::<Vec<_>>();
                if items.len() > rows.len() {
                    rows.push(format!("  … {} more", items.len() - rows.len()));
                }
                format!("\n{}", rows.join("\n"))
            }
            Value::Array(items) => format!("{} items", items.len()),
            Value::Object(fields) => format!("{} fields", fields.len()),
            Value::String(text) => text.to_owned(),
            _ => value.to_string(),
        }
    }
    let text = if let Value::Object(fields) = value {
        let mut keys: Vec<_> = fields.keys().collect();
        keys.sort_unstable();
        let mut rows: Vec<_> = keys
            .iter()
            .take(5)
            .map(|key| format!("{key}  {}", compact(&fields[*key])))
            .collect();
        if fields.len() > rows.len() {
            rows.push(format!("… {} more fields", fields.len() - rows.len()));
        }
        if rows.is_empty() {
            return "{}".into();
        }
        rows.join("\n")
    } else {
        compact(value)
    };
    let mut short = text.lines().take(6).collect::<Vec<_>>().join("\n");
    if let Some((end, _)) = short.char_indices().nth(320) {
        short.truncate(end);
    }
    if short.len() < text.trim_end_matches('\n').len() {
        short.push('…');
    }
    short
}
