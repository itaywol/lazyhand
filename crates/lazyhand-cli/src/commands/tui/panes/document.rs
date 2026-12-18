use ratatui::prelude::*;

use super::super::theme::*;
use super::Viewport;

pub(in super::super) struct Document {
    pub body: String,
    pub review: bool,
    pub scroll: Viewport,
}

impl Document {
    pub fn new(body: String, review: bool) -> Self {
        Self {
            body,
            review,
            scroll: Viewport::default(),
        }
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let title = if self.review {
            "Draft review"
        } else {
            "Inspector"
        };
        let lines = self
            .body
            .lines()
            .map(|line| match line.trim_start().chars().next() {
                Some('+') => Line::from(line).fg(SUCCESS),
                Some('-') => Line::from(line).fg(ERROR),
                Some('@') => Line::from(line).fg(ATTENTION),
                _ => Line::from(line),
            })
            .collect();
        self.scroll
            .draw(frame, area, panel(title, ACCENT), lines, 0);
    }
}
