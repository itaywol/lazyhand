use ratatui::prelude::*;

use super::super::{
    drafts::Review,
    mouse::{HitMap, Target},
    next,
    theme::*,
};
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
    Output {
        title: String,
        body: String,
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

    pub fn output(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            content: Content::Output {
                title: title.into(),
                body: body.into(),
            },
            scroll: Viewport::default(),
        }
    }

    pub fn output_title(&self) -> Option<&str> {
        match &self.content {
            Content::Output { title, .. } => Some(title),
            Content::Draft(_) | Content::Inspector { .. } => None,
        }
    }

    pub fn review(&self) -> Option<&Review> {
        match &self.content {
            Content::Draft(review) => Some(review),
            Content::Inspector { .. } | Content::Output { .. } => None,
        }
    }

    pub fn switch(&mut self, forward: bool) {
        if let Content::Inspector { pages, page } = &mut self.content {
            *page = next(*page, pages.len(), forward);
            self.scroll.follow();
        }
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect, hits: &mut HitMap) {
        hits.add(area, Target::Modal);
        let mut lines = Vec::new();
        let block = match &self.content {
            Content::Inspector { pages, page } => {
                let (name, body) = &pages[*page];
                lines.extend(body.lines().map(Line::from));
                if area.width >= 68 {
                    panel("Inspector", true).title(Line::from(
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
                    panel(format!("Inspector · {name}"), true)
                }
            }
            Content::Draft(review) => {
                lines.extend(review.text.lines().map(diff_line));
                panel("Draft review", true)
            }
            Content::Output { title, body } => {
                lines.extend(body.lines().map(output_line));
                panel(title.as_str(), true)
            }
        };
        self.scroll.draw(frame, area, block, lines, 0);
    }
}

fn diff_line(line: &str) -> Line<'_> {
    match line.trim_start().chars().next() {
        Some('+') => Line::from(line).fg(SUCCESS),
        Some('-') => Line::from(line).fg(ERROR),
        Some('@') => Line::from(line).fg(ATTENTION),
        _ => Line::from(line),
    }
}

fn output_line(line: &str) -> Line<'_> {
    let trimmed = line.trim_start();
    if trimmed.starts_with("error")
        || trimmed.starts_with("FAIL")
        || trimmed.contains(": FAILED")
        || trimmed.contains("UNREACHABLE")
        || trimmed.contains(" — FAILED")
    {
        Line::from(line).fg(ERROR)
    } else if trimmed.starts_with("warning") || trimmed.contains("MISSING") {
        Line::from(line).fg(ATTENTION)
    } else if trimmed.starts_with("PASS")
        || trimmed.contains(": OK")
        || trimmed.contains(" — OK")
        || trimmed.starts_with('+')
    {
        Line::from(line).fg(SUCCESS)
    } else {
        diff_line(line)
    }
}
