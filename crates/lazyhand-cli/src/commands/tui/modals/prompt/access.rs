use lazyhand_policy::ProjectAccess;
use ratatui::prelude::*;
use ratatui::widgets::{Padding, Paragraph, Wrap};

use super::super::super::{
    mouse::{HitMap, Target},
    panes::{Viewport, draw_access},
    theme::*,
};
use super::Prompt;

const NARROW: u16 = 76;
const ONE_LINE_CHOICES: u16 = 70;
const HINT_INDENT: usize = 5;
const CHOICES: [(&str, &str, &str); 3] = [
    (
        "Cancel",
        "Do not start the workflow.",
        "Cancel · do not run",
    ),
    (
        "Allow once",
        "Run now. Ask again next time.",
        "Allow this run only",
    ),
    (
        "Remember here",
        "Same workflow version, settings and folder only.",
        "Remember for this workflow and folder",
    ),
];

impl Prompt {
    pub fn project_access(&self) -> Option<&ProjectAccess> {
        self.req.project_access.as_deref()
    }

    pub fn decision_rows(&self, width: u16) -> u16 {
        let inner = width.saturating_sub(2);
        let text = self.question(width, false);
        let rows = wrapped_rows(&text, inner) + self.choice_rows(width, false).len();
        (rows + 2).min(usize::from(u16::MAX)) as u16
    }

    pub fn draw_decision(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        with_details: bool,
        hits: &mut HitMap,
    ) {
        hits.clear();
        if with_details {
            hits.add(area, Target::Modal);
        }
        let text = self.question(area.width, with_details);
        let (choices, rows): (Vec<_>, Vec<_>) = self
            .choice_rows(area.width, with_details && area.width < NARROW)
            .into_iter()
            .unzip();
        let block = modal("Project access", ATTENTION);
        let inner = block.inner(area);
        let height = usize::from(inner.height);
        let room = height.saturating_sub(choices.len());
        let above = (wrapped_rows(&text, inner.width) + 1).min(room) as u16;
        let block = block.padding(Padding::bottom(inner.height - above));
        let mut fixed = Viewport::default();
        let scroll = if with_details {
            &mut self.scroll
        } else {
            &mut fixed
        };
        scroll.draw(frame, area, block, text, 0);
        let actions = Rect {
            y: inner.y + above,
            height: inner.height - above,
            ..inner
        };
        for (row, choice) in actions.rows().zip(rows) {
            hits.add(row, Target::Choice(choice));
        }
        frame.render_widget(Paragraph::new(choices), actions);
        fill_selected(frame.buffer_mut(), actions);
    }

    pub fn draw_details(&mut self, frame: &mut Frame, area: Rect, hits: &mut HitMap) {
        hits.add(area, Target::Modal);
        let Some(access) = self.req.project_access.as_deref() else {
            return;
        };
        let source = ("Source", access.source.display().to_string());
        let fields = std::iter::once(source).chain(access.details.iter().cloned());
        draw_access(frame, area, fields, &mut self.scroll);
    }

    fn question(&self, width: u16, with_details: bool) -> Vec<Line<'static>> {
        let Some(access) = self.project_access() else {
            return Vec::new();
        };
        let narrow = width < NARROW;
        let mut rows = vec![
            Line::from(vec![
                " Run ".bold(),
                access.workflow.clone().fg(ACCENT).bold(),
                " in this folder?".bold(),
            ]),
            access_field("Run in", access.target.display().to_string(), narrow),
            access_field("Source", access.source.display().to_string(), narrow),
        ];
        for warning in &access.warnings {
            rows.push(Line::from(format!(" ! {warning}")).fg(ATTENTION).bold());
        }
        if with_details && !access.details.is_empty() {
            rows.push(Line::default());
            for (label, text) in &access.details {
                rows.push(access_field(label, text.clone(), narrow));
            }
        }
        rows
    }

    fn choice_rows(&self, width: u16, brief: bool) -> Vec<(Line<'static>, usize)> {
        let mut rows = Vec::new();
        for (i, (name, hint, _)) in CHOICES.iter().enumerate() {
            let active = self.choice == i;
            if brief {
                rows.push((selected((*name).into(), active), i));
            } else if width >= ONE_LINE_CHOICES {
                rows.push((selected(format!("{name:<16} {hint}"), active), i));
            } else {
                rows.push((selected((*name).into(), active), i));
                let room = usize::from(width).saturating_sub(HINT_INDENT + 2);
                rows.extend(
                    wrap_words(hint, room)
                        .into_iter()
                        .map(|line| Line::from(format!("{:HINT_INDENT$}{line}", "")).fg(MUTED))
                        .map(|line| (line, i)),
                );
            }
        }
        if brief {
            let hint = Line::from(format!("   {}", CHOICES[self.choice].2)).fg(MUTED);
            rows.push((hint, self.choice));
        }
        rows
    }
}

fn wrapped_rows(lines: &[Line<'static>], width: u16) -> usize {
    Paragraph::new(lines.to_vec())
        .wrap(Wrap { trim: false })
        .line_count(width)
}

fn wrap_words(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split(' ') {
        let line = lines.last_mut().expect("starts with one line");
        if line.is_empty() {
            line.push_str(word);
        } else if line.len() + 1 + word.len() <= width {
            line.push(' ');
            line.push_str(word);
        } else {
            lines.push(word.to_owned());
        }
    }
    lines
}
