mod activity;
mod document;
mod graph;
mod inputs;
mod overview;
mod workspace;

use ratatui::{
    prelude::*,
    widgets::{Block, Paragraph, Wrap},
};

use super::theme::MUTED;
pub(super) use activity::Activity;
pub(super) use document::Document;
pub(super) use graph::GraphPane;
pub(super) use inputs::Inputs;
pub(super) use overview::draw as overview;
pub(super) use workspace::draw as sidebar;

#[derive(Default)]
pub(super) struct Viewport {
    top: u16,
    max: u16,
    page: i16,
    manual: bool,
}

impl Viewport {
    pub fn scrollable(&self) -> bool {
        self.max > 0
    }

    pub fn follow(&mut self) {
        self.manual = false;
    }

    pub fn lines(&mut self, delta: i16) {
        self.top = self.top.saturating_add_signed(delta).min(self.max);
        self.manual = self.max > 0;
    }

    pub fn pages(&mut self, delta: i16) {
        self.lines(delta.saturating_mul(self.page));
    }

    fn reveal(&mut self, range: std::ops::Range<usize>, height: usize) {
        let first = range.start;
        let last = range.end.saturating_sub(height);
        self.top = usize::from(self.top)
            .clamp(first.min(last), first.max(last))
            .min(u16::MAX as usize) as u16;
        self.manual = true;
    }

    pub fn draw(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        mut block: Block,
        lines: Vec<Line>,
        anchor: usize,
    ) {
        let inner = block.inner(area);
        let height = usize::from(inner.height);
        let wrap = Wrap { trim: false };
        let position = if anchor >= lines.len() {
            usize::MAX
        } else {
            lines
                .iter()
                .take(anchor)
                .map(|line| {
                    Paragraph::new(line.clone())
                        .wrap(wrap)
                        .line_count(inner.width)
                })
                .sum()
        };
        let text = Paragraph::new(lines).wrap(wrap);
        let count = text.line_count(inner.width);
        self.max = count.saturating_sub(height).min(u16::MAX.into()) as u16;
        self.page = inner.height.saturating_sub(1).clamp(1, i16::MAX as u16) as i16;
        self.top = if self.manual {
            self.top.min(self.max)
        } else {
            position.saturating_sub(height / 2).min(self.max.into()) as u16
        };
        if self.max > 0 && height > 0 {
            let start = self.top as usize;
            let range = format!(" {}–{} / {count} ", start + 1, start + height);
            block = block.title_bottom(Line::from(range).fg(MUTED).right_aligned());
        }
        frame.render_widget(text.scroll((self.top, 0)).block(block), area);
    }
}
