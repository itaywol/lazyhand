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

use super::{
    mouse::{HitMap, Target},
    theme::{MUTED, access_field, fill_selected, panel},
};
pub(super) use activity::Activity;
pub(super) use document::Document;
pub(super) use graph::GraphPane;
pub(super) use inputs::Inputs;
pub(super) use overview::{Overview, flow};
pub(super) use workspace::draw as sidebar;

pub(super) fn draw_access<'a>(
    frame: &mut Frame,
    area: Rect,
    fields: impl Iterator<Item = (&'a str, String)>,
    scroll: &mut Viewport,
) {
    let rows = fields
        .map(|(label, value)| access_field(label, value, area.width < 56))
        .collect();
    scroll.draw(frame, area, panel("Access and models", false), rows, 0);
}

pub(super) fn shorten(text: &str, width: usize) -> String {
    if Span::raw(text).width() <= width {
        return text.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let mut value = String::new();
    let mut cells = 0;
    for ch in text.chars() {
        cells += Span::raw(ch.to_string()).width();
        if cells >= width {
            break;
        }
        value.push(ch);
    }
    value.push('…');
    value
}

fn wrapped_rows(line: &Line, width: u16) -> usize {
    if line.width() <= width.into() {
        return 1;
    }
    Paragraph::new(line.clone())
        .wrap(Wrap { trim: false })
        .line_count(width)
}

#[derive(Default)]
pub(super) struct Viewport {
    top: u16,
    max: u16,
    page: i16,
    manual: bool,
    window: Rect,
    starts: Vec<usize>,
}

impl Viewport {
    pub fn scrollable(&self) -> bool {
        self.max > 0
    }

    pub fn follow(&mut self) {
        self.manual = false;
    }

    pub fn hold(&mut self) {
        self.lines(0);
    }

    pub fn record(&self, hits: &mut HitMap, targets: impl IntoIterator<Item = Option<Target>>) {
        for (span, target) in self.starts.windows(2).zip(targets) {
            if let Some(target) = target {
                hits.add_rows(self.window, self.top.into(), span[0]..span[1], target);
            }
        }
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
        let mut count = 0;
        self.window = inner;
        self.starts.clear();
        for line in &lines {
            self.starts.push(count);
            count += wrapped_rows(line, inner.width);
        }
        let position = self.starts.get(anchor).copied().unwrap_or(usize::MAX);
        self.starts.push(count);
        let text = Paragraph::new(lines).wrap(Wrap { trim: false });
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
        fill_selected(frame.buffer_mut(), inner);
    }
}
