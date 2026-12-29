mod form;
mod picker;
mod prompt;

use ratatui::{
    prelude::*,
    widgets::{Paragraph, Wrap},
};

use super::{
    mouse::{HitMap, Target},
    panes::Viewport,
    theme::*,
};
pub(super) use form::{Form, FormKind};
pub(super) use picker::{Menu, PaletteEntry, Picker};
pub(super) use prompt::{PlanReview, Prompt};

pub(super) struct Sheet {
    title: String,
    rows: Vec<Line<'static>>,
    focus: usize,
    color: Color,
    targets: Vec<Option<Target>>,
}

impl Sheet {
    pub(super) fn new(
        title: impl Into<String>,
        rows: Vec<Line<'static>>,
        focus: usize,
        color: Color,
    ) -> Self {
        Self {
            title: title.into(),
            rows,
            focus,
            color,
            targets: Vec::new(),
        }
    }

    pub fn targets(mut self, targets: Vec<Option<Target>>) -> Self {
        self.targets = targets;
        self
    }

    pub fn desired_height(&self, width: u16) -> u16 {
        self.rows
            .iter()
            .take(12)
            .map(|row| {
                Paragraph::new(row.clone())
                    .wrap(Wrap { trim: false })
                    .line_count(width.saturating_sub(2))
            })
            .sum::<usize>()
            .saturating_add(2)
            .min(u16::MAX as usize) as u16
    }

    pub fn draw(self, frame: &mut Frame, area: Rect, scroll: &mut Viewport, hits: &mut HitMap) {
        scroll.draw(
            frame,
            area,
            modal(self.title, self.color),
            self.rows,
            self.focus,
        );
        hits.clear();
        hits.add(area, Target::Modal);
        scroll.record(hits, self.targets);
    }
}
