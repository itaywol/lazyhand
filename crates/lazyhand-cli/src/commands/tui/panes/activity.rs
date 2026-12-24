use lazyhand_telemetry::{ActivityLevel, GraphEvent, format_activity_line};
use ratatui::prelude::*;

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
    Pass(String),
    Detail(String),
    Result { preview: String, json: String },
    Warn(String),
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

    pub fn event(&mut self, event: &GraphEvent) {
        let Some(line) = format_activity_line(event, true) else {
            return;
        };
        self.entries.push(match line.level {
            ActivityLevel::Detail => Entry::Detail(line.text),
            ActivityLevel::Message => Entry::Message(line.text),
            ActivityLevel::Pass => Entry::Pass(line.text),
            ActivityLevel::Warn => Entry::Warn(line.text),
            ActivityLevel::Error => Entry::Error(line.text),
            ActivityLevel::Result => Entry::Result {
                preview: line.text,
                json: line.json.unwrap_or_default(),
            },
        });
    }

    pub fn draw(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        overview: Option<(&str, Option<&str>)>,
        focused: bool,
        detailed: bool,
        elapsed_ms: u128,
    ) {
        let mut lines = vec![];
        let title = if !self.has_run() {
            if let Some((name, description)) = overview {
                lines.push(Line::from(name).fg(ACCENT).bold());
                if let Some(description) = description {
                    lines.push(Line::from(description));
                }
            } else {
                lines.push(Line::from("No workflow loaded").fg(ATTENTION));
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
                    Entry::Pass(text) => (text, SUCCESS),
                    Entry::Warn(text) => (text, ATTENTION),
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
