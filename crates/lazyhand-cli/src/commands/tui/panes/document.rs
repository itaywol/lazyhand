use ratatui::prelude::*;

use super::super::{drafts::Review, next, theme::*};
use super::Viewport;

pub(in super::super) struct Document {
    content: Content,
    pub scroll: Viewport,
}

enum Content {
    Draft(Review),
    Inspector {
        pages: Vec<(&'static str, String)>,
        page: usize,
    },
}

impl Document {
    pub fn inspector(pages: Vec<(&'static str, String)>) -> Self {
        Self {
            content: Content::Inspector { pages, page: 0 },
            scroll: Viewport::default(),
        }
    }

    pub fn draft(review: Review) -> Self {
        Self {
            content: Content::Draft(review),
            scroll: Viewport::default(),
        }
    }

    pub fn review(&self) -> Option<&Review> {
        match &self.content {
            Content::Draft(review) => Some(review),
            Content::Inspector { .. } => None,
        }
    }

    pub fn switch(&mut self, forward: bool) {
        if let Content::Inspector { pages, page } = &mut self.content {
            *page = next(*page, pages.len(), forward);
            self.scroll.follow();
        }
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let mut lines = Vec::new();
        let block = match &self.content {
            Content::Inspector { pages, page } => {
                let (name, body) = &pages[*page];
                lines.extend(body.lines().map(Line::from));
                if area.width >= 68 {
                    panel("Inspector", ACCENT).title(Line::from(
                        pages
                            .iter()
                            .enumerate()
                            .map(|(i, (name, _))| {
                                let tab = format!(" {name} ");
                                if i == *page {
                                    tab.fg(ACCENT).bg(SELECTION).bold()
                                } else {
                                    tab.fg(MUTED)
                                }
                            })
                            .collect::<Vec<_>>(),
                    ))
                } else {
                    panel(format!("Inspector · {name}"), ACCENT)
                }
            }
            Content::Draft(review) => {
                lines.extend(review.text.lines().map(
                    |line| match line.trim_start().chars().next() {
                        Some('+') => Line::from(line).fg(SUCCESS),
                        Some('-') => Line::from(line).fg(ERROR),
                        Some('@') => Line::from(line).fg(ATTENTION),
                        _ => Line::from(line),
                    },
                ));
                panel("Draft review", ACCENT)
            }
        };
        self.scroll.draw(frame, area, block, lines, 0);
    }
}
