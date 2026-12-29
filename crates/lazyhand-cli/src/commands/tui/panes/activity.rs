use std::ops::Range;

use lazyhand_telemetry::{
    ActivityEntry, ActivityLevel, ActivityLog, ActivityRow, GraphEvent, StepSummary,
};
use ratatui::prelude::*;

use super::super::{
    layout::Focus,
    mouse::{HitMap, Target},
    theme::*,
};
use super::{Viewport, shorten, wrapped_rows};

#[derive(Default)]
pub(in super::super) struct Activity {
    summary_scroll: Viewport,
    detail_scroll: Viewport,
    log: ActivityLog,
    selected: Option<usize>,
    width: usize,
    height: usize,
    bounds: Vec<(usize, Range<usize>)>,
    reveal_children: bool,
    run_events: bool,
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
        !self.log.entries().is_empty()
    }

    pub fn has_run_events(&self) -> bool {
        self.run_events && self.has_run()
    }

    pub fn report(&mut self, kind: ActivityLevel, summary: String, detail: Option<String>) {
        self.follow();
        self.log.push(ActivityEntry {
            kind,
            summary,
            collapsed: detail.is_some(),
            detail,
            repeat_count: 1,
        });
    }

    pub fn detail(&mut self, line: String) {
        self.log.push(ActivityEntry {
            kind: ActivityLevel::Detail,
            summary: line,
            detail: None,
            collapsed: false,
            repeat_count: 1,
        });
    }

    pub fn event(&mut self, event: &GraphEvent) -> Option<ActivityLevel> {
        self.run_events = true;
        self.log.event(event)
    }

    pub fn finish(&mut self, status: lazyhand_telemetry::RunFinishedStatus) {
        self.log.finish(status);
    }

    pub fn follow(&mut self) {
        self.selected = None;
        self.reveal_children = false;
        self.summary_scroll.follow();
        self.detail_scroll.follow();
    }

    fn selected_row<'a>(&self, rows: &'a [ActivityRow]) -> Option<&'a ActivityRow> {
        self.selected
            .and_then(|index| {
                rows.iter().find(|row| row.index == index).or_else(|| {
                    let parent = self.log.parent(index)?;
                    rows.iter().find(|row| row.index == parent)
                })
            })
            .or_else(|| rows.last())
    }

    pub fn fold_selected(&mut self, collapse: Option<bool>) {
        let rows = self.log.rows(false);
        let Some(row) = self.selected_row(&rows) else {
            return;
        };
        let entry = &mut self.log.entries_mut()[row.index];
        if foldable(row, entry, self.width) && !(collapse == Some(true) && entry.collapsed) {
            entry.collapsed = collapse.unwrap_or(!entry.collapsed);
            self.selected = Some(row.index);
            self.reveal_children = !entry.collapsed && row.step.is_some();
        } else if collapse == Some(true) && row.nested {
            self.selected = self.log.parent(row.index);
        }
        self.summary_scroll.follow();
    }

    pub fn toggle_all(&mut self) {
        let rows = self.log.rows(false);
        let collapse = rows.iter().any(|row| {
            let entry = &self.log.entries()[row.index];
            !entry.collapsed && foldable(row, entry, self.width)
        });
        if collapse && let Some(parent) = self.selected.and_then(|i| self.log.parent(i)) {
            self.selected = Some(parent);
        }
        if self.selected.is_none() {
            self.selected = rows.last().map(|row| row.index);
        }
        self.reveal_children = !collapse;
        for entry in self.log.entries_mut() {
            entry.collapsed = collapse;
        }
        self.summary_scroll.follow();
    }

    #[cfg(test)]
    pub fn collapsible_collapsed(&self) -> Vec<bool> {
        self.log
            .entries()
            .iter()
            .filter(|entry| entry.detail.is_some())
            .map(|entry| entry.collapsed)
            .collect()
    }

    pub fn select(&mut self, delta: i16, detailed: bool) {
        let rows = self.log.rows(detailed);
        let Some(row) = self.selected_row(&rows) else {
            return;
        };
        let top = usize::from(self.scroll(detailed).top);
        if let Some((_, span)) = self.bounds.iter().find(|(index, _)| *index == row.index)
            && ((delta > 0 && span.end > top + self.height) || (delta < 0 && span.start < top))
        {
            self.selected = Some(row.index);
            self.scroll(detailed).lines(delta);
            return;
        }
        let index = rows
            .iter()
            .position(|r| r.index == row.index)
            .unwrap_or_default();
        let next = index
            .saturating_add_signed(delta as isize)
            .min(rows.len().saturating_sub(1));
        self.selected = rows.get(next).map(|row| row.index);
        self.scroll(detailed).follow();
    }

    pub fn pick(&mut self, index: usize, detailed: bool) -> bool {
        let rows = self.log.rows(detailed);
        let current = self.selected_row(&rows).map(|row| row.index);
        self.selected = Some(index);
        self.scroll(detailed).hold();
        current == Some(index)
    }

    pub fn page(&mut self, delta: i16, detailed: bool) {
        let page = self.scroll(detailed).page;
        self.scroll_by(delta.saturating_mul(page), detailed);
    }

    pub fn scroll_by(&mut self, lines: i16, detailed: bool) {
        let scroll = self.scroll(detailed);
        let previous = scroll.top;
        scroll.lines(lines);
        if previous == scroll.top {
            return;
        }
        let top = usize::from(scroll.top);
        let edge = if lines < 0 {
            top
        } else {
            top + self.height.saturating_sub(1)
        };
        self.selected = self
            .bounds
            .iter()
            .find(|(_, span)| span.contains(&edge))
            .map(|(index, _)| *index);
    }

    pub fn draw(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        focused: bool,
        detailed: bool,
        hits: &mut HitMap,
    ) {
        let mut lines = vec![];
        let width = area.width.saturating_sub(2);
        let height = usize::from(area.height.saturating_sub(2));
        let resized = self.width != usize::from(width) || self.height != height;
        self.width = width.into();
        self.height = height;
        let rows = self.log.rows(detailed);
        let selected = self.selected_row(&rows).map(|row| row.index);
        let previous_start = self
            .bounds
            .iter()
            .find(|(index, _)| Some(*index) == self.selected)
            .map(|(_, range)| range.start);
        let mut position = 0;
        let mut reveal: Option<Range<usize>> = None;
        let mut include_children = false;
        self.bounds.clear();
        for row in &rows {
            let entry = &self.log.entries()[row.index];
            let first = lines.len();
            draw_row(
                &mut lines,
                row,
                entry,
                self.width,
                focused && selected == Some(row.index),
                detailed,
            );
            let start = position;
            position += lines[first..]
                .iter()
                .map(|line| wrapped_rows(line, width))
                .sum::<usize>();
            self.bounds.push((row.index, start..position));
            if selected == Some(row.index) && self.selected.is_some() {
                reveal = Some(start..position);
                include_children = self.reveal_children && row.step.is_some();
            } else if !row.nested {
                include_children = false;
            } else if include_children && let Some(range) = &mut reveal {
                range.end = position.min(range.start + height);
            }
        }
        self.reveal_children = false;
        if lines.is_empty() {
            lines.push(Line::from("No output yet").fg(MUTED));
        }
        let scroll = self.scroll(detailed);
        let mut reading_body = false;
        if let Some(range) = reveal {
            if !scroll.manual || resized || previous_start != Some(range.start) {
                scroll.reveal(range.clone(), height);
            }
            reading_body = usize::from(scroll.top) > range.start;
        } else {
            scroll.follow();
        }
        let title = if detailed { "Run details" } else { "Activity" };
        let mut block = if reading_body && let Some(index) = selected {
            let summary = self.log.entries()[index]
                .summary
                .lines()
                .next()
                .unwrap_or_default();
            let room = self.width.saturating_sub(title.len() + 5);
            panel(format!("{title} · {}", shorten(summary, room)), focused)
        } else {
            panel(title, focused)
        };
        if focused && !detailed && area.width >= 46 {
            let keys = if position > height {
                " ←→ fold · PgUp/PgDn · End "
            } else {
                " ←→ fold · Z all · End follow "
            };
            block = block.title_bottom(Line::from(keys).fg(MUTED));
        }
        self.scroll(detailed)
            .draw(frame, area, block, lines, usize::MAX);
        hits.add(area, Target::Pane(Focus::Activity));
        let window = area.inner(Margin::new(1, 1));
        let top = usize::from(self.scroll(detailed).top);
        for (index, span) in &self.bounds {
            hits.add_rows(window, top, span.clone(), Target::ActivityRow(*index));
        }
    }
}

fn foldable(row: &ActivityRow, entry: &ActivityEntry, width: usize) -> bool {
    let indent = if row.nested { 8 } else { 4 };
    row.step.is_some()
        || entry.detail.is_some()
        || (!matches!(entry.kind, ActivityLevel::Error | ActivityLevel::Warn)
            && Line::from(entry.summary.as_str()).width() + indent > width)
}

fn draw_row(
    lines: &mut Vec<Line<'static>>,
    row: &ActivityRow,
    entry: &ActivityEntry,
    width: usize,
    selected: bool,
    detailed: bool,
) {
    let color = match entry.kind {
        ActivityLevel::Detail if row.step.is_none() => MUTED,
        ActivityLevel::Pass => SUCCESS,
        ActivityLevel::Result => ACCENT,
        ActivityLevel::Warn => ATTENTION,
        ActivityLevel::Error => ERROR,
        _ => Color::Reset,
    };
    let fold = !detailed && foldable(row, entry, width);
    let marker = if fold {
        if entry.collapsed { "▸ " } else { "▾ " }
    } else if entry.kind == ActivityLevel::Error {
        "! "
    } else {
        "  "
    };
    let indent = if row.nested { "  │ " } else { "" };
    let mut line = Line::from(vec![
        if selected {
            "› ".fg(ACCENT)
        } else {
            "  ".into()
        },
        indent.fg(MUTED),
        marker.fg(if fold && color == Color::Reset {
            ACCENT
        } else {
            color
        }),
    ]);
    let repeat = if entry.repeat_count > 1 {
        format!(" ×{}", entry.repeat_count)
    } else {
        String::new()
    };
    let title = format!(
        "{}{repeat}",
        entry.summary.lines().next().unwrap_or_default()
    );
    let badge = row.step.map(|step| step_badge(step, entry.kind, width));
    let room = width.saturating_sub(line.width());
    let badge = badge.filter(|span| span.width() + 8 < room);
    let limit = room.saturating_sub(badge.as_ref().map_or(0, |s| s.width() + 1));
    let clipped =
        fold && (entry.collapsed || badge.is_some()) && Line::from(title.as_str()).width() > limit;
    let title = if clipped {
        shorten(&title, limit)
    } else {
        title
    };
    line.spans.push(title.fg(color));
    if let Some(badge) = badge {
        line.spans.push(
            " ".repeat(width.saturating_sub(line.width() + badge.width()))
                .into(),
        );
        line.spans.push(badge);
    }
    if selected {
        line = line.bg(SELECTION).bold();
    }
    lines.push(line);
    for text in entry.summary.lines().skip(1) {
        lines.push(Line::from(format!("    {text}")).fg(color));
    }
    if !entry.collapsed || detailed {
        if clipped {
            lines.push(Line::from(format!(
                "    {indent}{}",
                entry.summary.lines().next().unwrap_or_default()
            )));
        }
        if let Some(detail) = &entry.detail
            && (row.step.is_none()
                || detail.contains('\n')
                || row.step.is_some_and(|s| s.count == 0))
        {
            lines.extend(
                detail
                    .lines()
                    .map(|text| Line::from(format!("    {indent}│ {text}")).fg(MUTED)),
            );
        }
    }
}

fn step_badge(step: StepSummary, kind: ActivityLevel, width: usize) -> Span<'static> {
    if step.pending > 0 {
        return "awaiting reply ".fg(ATTENTION).bold();
    }
    let (state, color) = if step.running {
        ("running", ATTENTION)
    } else if step.cancelled {
        ("cancelled", MUTED)
    } else if kind == ActivityLevel::Error {
        ("failed", ERROR)
    } else {
        ("done", SUCCESS)
    };
    let count = if step.count > 0 && width >= 44 {
        format!(
            "{} {} · ",
            step.count,
            if step.count == 1 { "event" } else { "events" }
        )
    } else {
        String::new()
    };
    let elapsed = match step.duration_ms {
        Some(ms) if ms >= 1000 => format!(" {:.1}s", ms as f64 / 1000.0),
        Some(ms) => format!(" {ms}ms"),
        None => String::new(),
    };
    format!("{count}{state}{elapsed} ").fg(color)
}
