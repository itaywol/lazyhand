use ratatui::prelude::*;

use super::super::{next, theme::*};
use super::Viewport;

pub(in super::super) struct Document {
    content: Content,
    pub scroll: Viewport,
}

enum Content {
    Draft(String),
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

    pub fn draft(diff: String) -> Self {
        Self {
            content: Content::Draft(diff),
            scroll: Viewport::default(),
        }
    }

    pub fn review(&self) -> Option<&str> {
        match &self.content {
            Content::Draft(diff) => Some(diff),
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
        let title = match &self.content {
            Content::Inspector { pages, page } => {
                let (name, body) = &pages[*page];
                let title = if area.width >= 62 {
                    lines.push(Line::from(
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
                    ));
                    lines.push(Line::default());
                    "Inspector".to_owned()
                } else {
                    format!("Inspector · {name}")
                };
                lines.extend(body.lines().map(Line::from));
                title
            }
            Content::Draft(body) => {
                lines.extend(
                    body.lines()
                        .map(|line| match line.trim_start().chars().next() {
                            Some('+') => Line::from(line).fg(SUCCESS),
                            Some('-') => Line::from(line).fg(ERROR),
                            Some('@') => Line::from(line).fg(ATTENTION),
                            _ => Line::from(line),
                        }),
                );
                "Draft review".to_owned()
            }
        };
        self.scroll
            .draw(frame, area, panel(title, ACCENT), lines, 0);
    }
}
