use std::collections::BTreeMap;

use lazyhand_policy::{InteractionResponse, PlanDecision};
use ratatui::{
    prelude::*,
    widgets::{Paragraph, Wrap},
};

use super::super::super::{
    editor::Editor,
    keymap::Action,
    mouse::{HitMap, Target},
    panes::Viewport,
    theme::*,
};

#[derive(Default, PartialEq)]
enum Mode {
    #[default]
    Read,
    Comment,
    Feedback,
    Discard,
}

#[derive(Default)]
pub(in crate::commands::tui) struct PlanReview {
    pub expanded: bool,
    mode: Mode,
    line: usize,
    within: usize,
    starts: Vec<usize>,
    height: usize,
    top: usize,
    sections: Vec<(usize, String)>,
    comments: BTreeMap<usize, String>,
    editor: Editor,
    outline_scroll: Viewport,
}

impl PlanReview {
    pub fn new(content: &str) -> Self {
        let mut plan = Self {
            expanded: true,
            ..Self::default()
        };
        plan.edited(content);
        plan
    }

    pub fn edited(&mut self, content: &str) {
        self.sections.clear();
        self.starts.clear();
        let mut fenced = false;
        for (i, line) in content.lines().enumerate() {
            self.starts.push(i);
            let trimmed = line.trim_start();
            if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                fenced = !fenced;
            } else if !fenced && let Some(title) = heading(trimmed) {
                self.sections.push((i, title.to_owned()));
            }
        }
        self.starts.push(self.starts.len());
        self.line = self.line.min(self.last_line());
        self.within = 0;
    }

    pub fn title(&self) -> &'static str {
        match self.mode {
            Mode::Read => "Review plan",
            Mode::Comment => "Comment on plan",
            Mode::Feedback => "Give feedback",
            Mode::Discard => "Discard comments?",
        }
    }

    pub fn editing(&self) -> bool {
        matches!(self.mode, Mode::Comment | Mode::Feedback)
    }

    pub fn commenting(&self) -> bool {
        self.mode == Mode::Comment
    }

    pub fn discarding(&self) -> bool {
        self.mode == Mode::Discard
    }

    pub fn has_comments(&self) -> bool {
        !self.comments.is_empty()
    }

    pub fn on_comment(&self) -> bool {
        self.comments.contains_key(&self.line)
    }

    pub fn paste(&mut self, text: &str) {
        if self.editing() {
            self.editor.insert(text);
        }
    }

    fn last_line(&self) -> usize {
        self.starts.len().saturating_sub(2)
    }

    fn jump(&mut self, line: usize) {
        self.line = line;
        self.within = 0;
        self.top = self.starts[line].saturating_sub(1);
    }

    pub fn go_to(&mut self, line: usize) {
        if (self.top..self.top + self.height).contains(&self.starts[line]) {
            self.line = line;
            self.within = 0;
        } else {
            self.jump(line);
        }
    }

    fn scroll(&mut self, distance: isize) {
        self.top = self.top.saturating_add_signed(distance);
        self.move_rows(distance);
    }

    fn move_rows(&mut self, delta: isize) {
        let last = self.starts.last().copied().unwrap_or(0).saturating_sub(1);
        let row = (self.starts[self.line] + self.within)
            .saturating_add_signed(delta)
            .min(last);
        self.line = self
            .starts
            .partition_point(|&start| start <= row)
            .saturating_sub(1)
            .min(self.last_line());
        self.within = row.saturating_sub(self.starts[self.line]);
    }

    fn feedback(&self, content: &str) -> Option<String> {
        let mut parts = Vec::new();
        if self.mode == Mode::Feedback && !self.editor.as_str().trim().is_empty() {
            parts.push(self.editor.as_str().trim().to_owned());
        }
        if self.has_comments() {
            parts.push("Comments on the proposed plan:".into());
            for (index, line) in content.lines().enumerate() {
                if let Some(comment) = self.comments.get(&index) {
                    let quote: String = line.trim().chars().take(160).collect();
                    parts.push(format!("Line {}:\n> {quote}\n{comment}", index + 1));
                }
            }
        }
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

    pub fn handle(&mut self, action: Action, content: &str) -> Option<InteractionResponse> {
        use Action::*;
        let reply = |decision, feedback| {
            Some(InteractionResponse::PlanReview {
                decision,
                content: content.to_owned(),
                feedback,
                source: None,
            })
        };
        if self.mode != Mode::Read {
            match action {
                Back => {}
                Answer(true) if self.discarding() => return reply(PlanDecision::Deny, None),
                Accept if self.commenting() => {
                    let comment = self.editor.as_str().trim();
                    if comment.is_empty() || content.is_empty() {
                        return None;
                    }
                    self.comments.insert(self.line, comment.to_owned());
                    self.jump(self.line);
                }
                Accept if self.mode == Mode::Feedback => {
                    let feedback = self.feedback(content)?;
                    return reply(PlanDecision::Deny, Some(feedback));
                }
                Edit(edit) if self.editing() => {
                    self.editor.edit(edit);
                    return None;
                }
                _ => return None,
            }
            self.editor.replace("");
            self.mode = Mode::Read;
            return None;
        }
        match action {
            Previous | Line(-1) => self.move_rows(-1),
            Next | Line(1) => self.move_rows(1),
            Page(delta) => {
                self.scroll(delta as isize * self.height.saturating_sub(1).max(1) as isize);
            }
            Line(delta) => self.scroll(delta.into()),
            PlanBoundary(false) => self.jump(0),
            PlanBoundary(true) => {
                self.jump(self.last_line());
                self.within = self
                    .starts
                    .last()
                    .copied()
                    .unwrap_or(0)
                    .saturating_sub(self.starts[self.line] + 1);
            }
            FocusNext => self.jump(
                self.sections
                    .iter()
                    .find(|(i, _)| *i > self.line)
                    .map_or(0, |s| s.0),
            ),
            FocusPrevious => self.jump(
                self.sections
                    .iter()
                    .rev()
                    .find(|(i, _)| *i < self.line)
                    .or_else(|| self.sections.last())
                    .map_or(0, |s| s.0),
            ),
            Zoom => self.expanded = !self.expanded,
            Comment => {
                self.editor
                    .replace(self.comments.get(&self.line).map_or("", String::as_str));
                self.mode = Mode::Comment;
            }
            RemoveComment => {
                self.comments.remove(&self.line);
            }
            NextComment => {
                if let Some(&line) = self
                    .comments
                    .keys()
                    .find(|&&i| i > self.line)
                    .or_else(|| self.comments.keys().next())
                {
                    self.jump(line);
                }
            }
            SendComments if self.has_comments() => {
                return reply(PlanDecision::Deny, self.feedback(content));
            }
            Approve(_, _) if !self.has_comments() => return reply(PlanDecision::Accept, None),
            Deny => self.mode = Mode::Feedback,
            Back if self.has_comments() => self.mode = Mode::Discard,
            Back => return reply(PlanDecision::Deny, None),
            _ => {}
        }
        None
    }

    pub fn draw(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        title: &str,
        summary: Option<&str>,
        content: &str,
        hits: &mut HitMap,
    ) {
        hits.clear();
        hits.add(area, Target::Modal);
        let outline = self.expanded && area.width >= 132 && self.sections.len() > 1;
        let width = area.width.min(if outline { 150 } else { 116 });
        let area = Rect::new(
            area.x + (area.width - width) / 2,
            area.y,
            width,
            area.height,
        );
        let outline_width = if outline { 32 } else { 0 };
        let [sidebar, main] =
            Layout::horizontal([Constraint::Length(outline_width), Constraint::Min(0)]).areas(area);
        let editor_height = if self.editing() {
            self.editor.cursor_row().clamp(2, 6) as u16 + 3
        } else if self.discarding() {
            3
        } else {
            0
        };
        let [body, input] = Layout::vertical([
            Constraint::Min(0),
            Constraint::Length(editor_height.min(main.height.saturating_sub(3))),
        ])
        .areas(main);
        if outline {
            self.draw_outline(frame, sidebar, hits);
        }
        self.draw_content(frame, body, title, summary, content);
        if self.mode == Mode::Read {
            let window = body.inner(Margin::new(1, 1));
            for (line, span) in self.starts.windows(2).enumerate() {
                hits.add_rows(window, self.top, span[0]..span[1], Target::PlanLine(line));
            }
        }
        if self.editing() {
            let title = if self.commenting() {
                format!("Comment on line {} · Ctrl+S to keep", self.line + 1)
            } else {
                "What should change? · Enter to send".into()
            };
            let block = panel(title, true);
            let inner = block.inner(input);
            let wrap = Wrap { trim: false };
            let rows = self.editor.rows(false, true);
            let before_cursor = Paragraph::new(format!("{}▏", self.editor.before_cursor()))
                .wrap(wrap)
                .line_count(inner.width);
            let scroll = before_cursor
                .saturating_sub(inner.height as usize)
                .min(u16::MAX as usize) as u16;
            let lines: Vec<_> = rows.into_iter().map(Line::from).collect();
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(wrap)
                    .scroll((scroll, 0))
                    .block(block),
                input,
            );
        } else if self.discarding() {
            frame.render_widget(
                Paragraph::new("Discard unsent comments and decline the plan?")
                    .block(modal("Discard comments?", ATTENTION)),
                input,
            );
        }
    }

    fn draw_outline(&mut self, frame: &mut Frame, area: Rect, hits: &mut HitMap) {
        let active = self
            .sections
            .partition_point(|(i, _)| *i <= self.line)
            .saturating_sub(1);
        let items = self
            .sections
            .iter()
            .enumerate()
            .map(|(i, (line, title))| {
                let end = self.sections.get(i + 1).map_or(usize::MAX, |s| s.0);
                let annotated = self.comments.range(*line..end).next().is_some();
                let marker = if annotated { "● " } else { "" };
                selected(format!("{marker}{title}"), i == active)
            })
            .collect();
        self.outline_scroll
            .draw(frame, area, panel("Sections · Tab", false), items, active);
        if self.mode == Mode::Read {
            let lines = self.sections.iter().map(|(line, _)| *line);
            self.outline_scroll
                .record(hits, lines.map(|line| Some(Target::PlanLine(line))));
        }
    }

    fn draw_content(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        title: &str,
        summary: Option<&str>,
        content: &str,
    ) {
        let title = format!("Review plan · {title}");
        let mut block = if self.mode == Mode::Read {
            modal(title, ATTENTION)
        } else {
            panel(title, false)
        };
        let inner = block.inner(area);
        if inner.is_empty() {
            return;
        }
        let wrap = Wrap { trim: false };
        let mut rows = Vec::new();
        let mut height = 0;
        let mut push = |row: Line<'static>| {
            let count = Paragraph::new(row.clone())
                .wrap(wrap)
                .line_count(inner.width)
                .max(1);
            rows.push(row);
            count
        };
        if let Some(summary) = summary.filter(|s| !s.trim().is_empty()) {
            height += push(Line::from(format!(" {summary}")).fg(MUTED));
            height += push(Line::default());
        }
        self.starts.clear();
        let mut fenced = false;
        for (index, line) in content.lines().enumerate() {
            self.starts.push(height);
            let focused = index == self.line;
            let comment = self.comments.get(&index);
            let marker = if focused {
                "› "
            } else if comment.is_some() {
                "● "
            } else {
                "  "
            };
            let text = line.trim_start();
            let label = if text.starts_with("```") || text.starts_with("~~~") {
                fenced = !fenced;
                line.to_owned().fg(MUTED)
            } else if !fenced && let Some(title) = heading(text) {
                title.to_owned().fg(ACCENT).bold()
            } else {
                line.to_owned().into()
            };
            let row = Line::from(vec![marker.fg(ATTENTION).bold(), label]);
            height += push(if focused { row.bg(SELECTION) } else { row });
            if let Some(comment) = comment {
                for part in comment.lines() {
                    height += push(Line::from(format!("  ↳ {part}")).fg(ATTENTION));
                }
            }
        }
        self.starts.push(height);
        self.line = self.line.min(self.last_line());
        let start = self.starts[self.line];
        let end = self.starts.get(self.line + 1).copied().unwrap_or(height);
        self.within = self.within.min(end.saturating_sub(start + 1));
        self.height = usize::from(inner.height);
        let cursor = start + self.within;
        self.top = self
            .top
            .min(cursor)
            .max((cursor + 1).saturating_sub(self.height))
            .min(height.saturating_sub(self.height));
        if self.line == 0 && self.within == 0 && start < self.height {
            self.top = 0;
        }
        let mut position = format!(" Line {} / {} ", self.line + 1, self.last_line() + 1);
        if self.has_comments() {
            let count = self.comments.len();
            position.push_str(&format!(
                "· {count} comment{} ",
                if count == 1 { "" } else { "s" }
            ));
        }
        block = block.title_bottom(Line::from(position).fg(ATTENTION).right_aligned());
        frame.render_widget(
            Paragraph::new(rows)
                .wrap(wrap)
                .scroll((self.top.min(u16::MAX as usize) as u16, 0))
                .block(block),
            area,
        );
        fill_selected(frame.buffer_mut(), inner);
    }
}

fn heading(text: &str) -> Option<&str> {
    let title = text.trim_start_matches('#');
    (1..=6)
        .contains(&(text.len() - title.len()))
        .then_some(())?;
    title
        .strip_prefix(' ')
        .map(str::trim)
        .filter(|s| !s.is_empty())
}
