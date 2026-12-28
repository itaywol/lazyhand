use lazyhand_telemetry::{
    ActivityEntry, ActivityLevel, GraphEvent, activity_entry, coalesce_activity,
};
use ratatui::prelude::*;

use super::super::theme::*;
use super::Viewport;

#[derive(Default)]
pub(in super::super) struct Activity {
    summary_scroll: Viewport,
    detail_scroll: Viewport,
    entries: Vec<ActivityEntry>,
    selected: usize,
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
        self.push(ActivityEntry {
            kind: ActivityLevel::Error,
            summary: line,
            detail: None,
            collapsed: false,
            repeat_count: 1,
        });
    }

    pub fn detail(&mut self, line: String) {
        self.push(ActivityEntry {
            kind: ActivityLevel::Detail,
            summary: line,
            detail: None,
            collapsed: false,
            repeat_count: 1,
        });
    }

    pub fn event(&mut self, event: &GraphEvent) {
        if let Some(entry) = activity_entry(event) {
            self.push(entry);
        }
    }

    fn push(&mut self, entry: ActivityEntry) {
        coalesce_activity(&mut self.entries, entry);
        self.selected = self.entries.len().saturating_sub(1);
    }

    pub fn toggle_selected(&mut self) {
        if let Some(entry) = self.entries.get_mut(self.selected) {
            entry.collapsed = !entry.collapsed;
        }
    }

    pub fn toggle_all(&mut self) {
        let collapse = self
            .entries
            .iter()
            .any(|entry| entry.detail.is_some() && !entry.collapsed);
        for entry in &mut self.entries {
            if entry.detail.is_some() {
                entry.collapsed = collapse;
            }
        }
    }

    #[cfg(test)]
    pub fn collapsible_collapsed(&self) -> Vec<bool> {
        self.entries
            .iter()
            .filter(|entry| entry.detail.is_some())
            .map(|entry| entry.collapsed)
            .collect()
    }

    pub fn select(&mut self, delta: i16) {
        if self.entries.is_empty() {
            return;
        }
        let next = self.selected as i16 + delta;
        self.selected = next.clamp(0, self.entries.len() as i16 - 1) as usize;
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
                    "Create or evolve a workflow with Ctrl+P, or open a workspace.",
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
            for (index, entry) in self.entries.iter().enumerate() {
                if entry.kind == ActivityLevel::Detail && !detailed && entry.detail.is_none() {
                    continue;
                }
                let color = match entry.kind {
                    ActivityLevel::Detail => MUTED,
                    ActivityLevel::Message => Color::Reset,
                    ActivityLevel::Pass => SUCCESS,
                    ActivityLevel::Warn => ATTENTION,
                    ActivityLevel::Error => ERROR,
                    ActivityLevel::Result => Color::Reset,
                };
                let marker = if entry.detail.is_some() {
                    if entry.collapsed { "▸ " } else { "▾ " }
                } else {
                    ""
                };
                let repeat = if entry.repeat_count > 1 {
                    format!(" (×{})", entry.repeat_count)
                } else {
                    String::new()
                };
                let mut line = Line::from(format!("{marker}{}{repeat}", entry.summary)).fg(color);
                if index == self.selected && focused {
                    line = line.bold();
                }
                lines.push(line);
                if (!entry.collapsed || detailed)
                    && let Some(detail) = &entry.detail
                {
                    lines.extend(
                        detail
                            .lines()
                            .map(|text| Line::from(format!("  {text}")).fg(MUTED)),
                    );
                }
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
