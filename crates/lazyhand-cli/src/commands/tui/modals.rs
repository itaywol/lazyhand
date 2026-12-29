mod form;
mod picker;
mod prompt;

use ratatui::{
    prelude::*,
    widgets::{Paragraph, Wrap},
};

use super::{panes::Viewport, theme::*};
pub(super) use form::{Form, FormKind};
pub(super) use picker::{Menu, PaletteEntry, Picker};
pub(super) use prompt::{PlanReview, Prompt};

pub(super) struct Sheet {
    title: String,
    rows: Vec<Line<'static>>,
    focus: usize,
    color: Color,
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
        }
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

    pub fn draw(self, frame: &mut Frame, area: Rect, scroll: &mut Viewport) {
        scroll.draw(
            frame,
            area,
            panel(self.title, self.color),
            self.rows,
            self.focus,
        );
    }
}
