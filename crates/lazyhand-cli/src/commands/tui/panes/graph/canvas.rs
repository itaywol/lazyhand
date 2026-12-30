use std::collections::HashSet;

use lazyhand_format::{EdgeKind, NodeKind};
use lazyhand_telemetry::NodeStatus;
use ratatui::{prelude::*, widgets::Paragraph};

use super::super::super::{
    mouse::{HitMap, Target},
    theme::*,
};
use super::layout::{Card, NoteTone, Point, Scene};
use super::status_icon;

#[derive(Default)]
struct Wire {
    mask: usize,
    lit: bool,
    arrow: bool,
}

struct Surface<'a, 'b> {
    frame: &'a mut Frame<'b>,
    area: Rect,
    offset: Point,
    wires: Vec<Wire>,
}

impl Surface<'_, '_> {
    fn text(&mut self, x: usize, y: usize, width: usize, line: Line) {
        let Some(row) = y.checked_sub(self.offset.y) else {
            return;
        };
        let skip = self.offset.x.saturating_sub(x);
        let col = x.saturating_sub(self.offset.x);
        if row >= self.area.height as usize || col >= self.area.width as usize || skip >= width {
            return;
        }
        let visible = (width - skip).min(self.area.width as usize - col);
        self.frame.render_widget(
            Paragraph::new(line).scroll((0, skip as u16)),
            Rect::new(
                self.area.x + col as u16,
                self.area.y + row as u16,
                visible as u16,
                1,
            ),
        );
    }

    fn wire(&mut self, x: usize, y: usize) -> Option<&mut Wire> {
        let x = x.checked_sub(self.offset.x)?;
        let y = y.checked_sub(self.offset.y)?;
        let width = self.area.width as usize;
        if x >= width || y >= self.area.height as usize {
            return None;
        }
        Some(&mut self.wires[y * width + x])
    }

    fn horizontal(&mut self, x1: usize, x2: usize, y: usize, lit: bool) {
        let (a, b) = (x1.min(x2), x1.max(x2));
        for x in a.max(self.offset.x)..=b.min(self.offset.x + self.area.width as usize) {
            if let Some(w) = self.wire(x, y) {
                w.mask |= usize::from(x > a) | (usize::from(x < b) << 1);
                w.lit |= lit;
            }
        }
    }

    fn vertical(&mut self, x: usize, y1: usize, y2: usize, lit: bool) {
        let (a, b) = (y1.min(y2), y1.max(y2));
        for y in a.max(self.offset.y)..=b.min(self.offset.y + self.area.height as usize) {
            if let Some(w) = self.wire(x, y) {
                w.mask |= (usize::from(y > a) << 2) | (usize::from(y < b) << 3);
                w.lit |= lit;
            }
        }
    }

    fn edges(&mut self, scene: &Scene) {
        for link in &scene.links {
            let from = &scene.cards[link.from];
            let to = &scene.cards[link.to];
            let (x, y) = (from.center.x, from.bottom());
            let (end, top) = (to.center.x, to.top());
            let lit = link.highlighted;
            let bend = y + link.bend;
            self.vertical(x, y, bend, lit);
            if let Some(lane) = link.lane {
                self.horizontal(x, lane, bend, lit);
                let merge = top - link.arrival;
                self.vertical(lane, bend, merge, lit);
                self.horizontal(lane, end, merge, lit);
                self.vertical(end, merge, top, lit);
            } else {
                self.horizontal(x, end, bend, lit);
                self.vertical(end, bend, top, lit);
            }
            if let Some(w) = self.wire(end, top - 1) {
                w.arrow = true;
            }
        }
        const LINES: [&str; 16] = [
            " ", "─", "─", "─", "│", "╯", "╰", "┴", "│", "╮", "╭", "┬", "│", "┤", "├", "┼",
        ];
        for (i, w) in self.wires.iter().enumerate() {
            if w.mask == 0 {
                continue;
            }
            let width = self.area.width as usize;
            let col = self.area.x + (i % width) as u16;
            let row = self.area.y + (i / width) as u16;
            let glyph = if w.arrow { "▼" } else { LINES[w.mask] };
            self.frame.buffer_mut().set_stringn(
                col,
                row,
                glyph,
                1,
                Style::new().fg(if w.lit { SUCCESS } else { MUTED }),
            );
        }
        let terminal_choices: HashSet<_> = scene
            .links
            .iter()
            .filter(|link| {
                matches!(link.kind, EdgeKind::True | EdgeKind::False)
                    && scene.cards[link.to].node.node.kind == NodeKind::Exit
                    && scene.cards[link.from].node.node.kind != NodeKind::Branch
            })
            .map(|link| link.from)
            .collect();
        for link in &scene.links {
            let name = match link.kind {
                EdgeKind::Next => continue,
                EdgeKind::True | EdgeKind::False if terminal_choices.contains(&link.from) => {
                    if scene.cards[link.to].node.node.kind == NodeKind::Exit {
                        "finish"
                    } else {
                        "continue"
                    }
                }
                EdgeKind::True => "yes",
                EdgeKind::False => "no",
                EdgeKind::LoopBody => "loop",
                EdgeKind::LoopExit => "exit",
                EdgeKind::LoopBack => "↻",
            };
            let to = &scene.cards[link.to];
            let from = &scene.cards[link.from];
            let (x, y, caption) = match link.lane {
                Some(lane) if link.to <= link.from => (lane, to.center.y, name.to_owned()),
                Some(lane) => {
                    let caption = format!(" {name} ");
                    let caption_width = Line::from(caption.as_str()).width();
                    let start = from.center.x.min(lane);
                    let length = from.center.x.abs_diff(lane);
                    if length < caption_width + 4 {
                        continue;
                    }
                    let x = start + (length - caption_width) / 2;
                    let y = from.bottom() + link.bend;
                    if !(x..x + caption_width)
                        .all(|col| self.wire(col, y).is_some_and(|w| w.mask == 3))
                    {
                        continue;
                    }
                    (x, y, caption)
                }
                None => (to.center.x + 2, to.top() - 1, name.to_owned()),
            };
            let caption_width = Line::from(caption.as_str()).width();
            self.text(
                x,
                y,
                caption_width,
                Line::from(caption)
                    .fg(if link.highlighted { SUCCESS } else { MUTED })
                    .bold(),
            );
        }
    }

    fn card(&mut self, card: &Card, selected: bool, spin: char) {
        let (icon, color) = status_icon(card.node.status, spin);
        let active = matches!(
            card.node.status,
            NodeStatus::Running
                | NodeStatus::WaitingInput
                | NodeStatus::WaitingApproval
                | NodeStatus::Error
        );
        let border = if active {
            color
        } else if selected {
            ACCENT
        } else if card.node.status == NodeStatus::Pending {
            BORDER
        } else {
            color
        };
        let x = card.center.x - card.width / 2;
        let w = card.width;
        let top = card.top();
        if card.depth > 0 && x >= 2 {
            let returning = card.node.node.kind == lazyhand_format::NodeKind::Exit;
            let start = card.indent_top.min(top);
            for y in start..=card.bottom() {
                if self.wire(x - 2, y).is_some_and(|wire| wire.mask == 0) {
                    let marker = if returning && y == card.bottom() {
                        "╰"
                    } else {
                        "┊"
                    };
                    self.text(x - 2, y, 1, Line::from(marker).fg(ACCENT));
                }
            }
        }
        if card.height == 1 {
            let text = if card.badge.is_empty() {
                format!("{icon} {}", card.text[0])
            } else {
                format!("{icon} {} {}", card.text[0], card.badge)
            };
            let pad = (w.saturating_sub(Line::from(text.as_str()).width())) / 2;
            let line = if selected {
                if let Some(col) = (x + pad).checked_sub(1) {
                    self.text(col, top, 1, Line::from("▶").fg(ACCENT).bold());
                }
                Line::from(text).fg(ACCENT).bg(SELECTION).bold()
            } else {
                Line::from(text).fg(color)
            };
            self.text(x + pad, top, w - pad, line);
            return;
        }
        for layer in (1..=card.cascade).rev() {
            self.cascade(x, top, w, card.height, layer);
        }
        self.text(
            x,
            top,
            w,
            Line::from(top_border(
                w,
                super::kind_tag(card.node),
                (!card.badge.is_empty()).then_some(card.badge.as_str()),
            ))
            .fg(border),
        );
        let bar = "─".repeat(w - 2);
        self.text(
            x,
            top + card.height - 1,
            w,
            Line::from(format!("╰{bar}╯")).fg(border),
        );
        let inner_height = card.height - 2;
        let notes_start = inner_height.saturating_sub(card.notes.len());
        for row in 0..inner_height {
            let y = top + 1 + row;
            let mut line = if let Some(text) = card.text.get(row) {
                let prefix = if row == 0 {
                    format!(" {icon} ")
                } else {
                    "   ".into()
                };
                let label = if card.node.status == NodeStatus::Skipped {
                    text.as_str().fg(MUTED)
                } else {
                    text.as_str().into()
                };
                Line::from(vec![prefix.fg(color).bold(), label])
            } else if let Some(note_idx) = row.checked_sub(notes_start)
                && let Some(note) = card.notes.get(note_idx)
            {
                let tone = match note.tone {
                    NoteTone::Attention => ATTENTION,
                    NoteTone::Error => ERROR,
                    NoteTone::Muted => MUTED,
                };
                Line::from(format!("   {}", note.text)).fg(tone)
            } else {
                Line::default()
            };
            let pad = (w - 2).saturating_sub(line.width());
            line.spans.push(" ".repeat(pad).into());
            if selected {
                line = line.bg(SELECTION).bold();
            }
            let cursor = if selected && row == 0 { "▶" } else { "│" };
            self.text(x, y, 1, Line::from(cursor).fg(border));
            self.text(x + 1, y, w - 2, line);
            self.text(x + w - 1, y, 1, Line::from("│").fg(border));
        }
    }
}

fn top_border(width: usize, kind: Option<&str>, badge: Option<&str>) -> String {
    let inner = width.saturating_sub(2);
    let plain = format!("╭{}╮", "─".repeat(inner));
    let kind = kind.filter(|kind| !kind.is_empty());
    let badge = badge.filter(|badge| !badge.is_empty());
    if kind.is_none() && badge.is_none() {
        return plain;
    }
    let left = kind.map(|kind| format!(" {kind} ")).unwrap_or_default();
    let right = badge.map(|badge| format!(" {badge} ")).unwrap_or_default();
    let lead = usize::from(kind.is_some());
    if inner < lead + left.len() + right.len() {
        return if kind.is_some() && inner > left.len() {
            let rest = inner - 1 - left.len();
            format!("╭─{left}{}╮", "─".repeat(rest))
        } else {
            plain
        };
    }
    let fill = inner - lead - left.len() - right.len();
    if kind.is_some() {
        format!("╭─{left}{}{right}╮", "─".repeat(fill))
    } else {
        format!("╭{}{right}╮", "─".repeat(fill))
    }
}

impl Surface<'_, '_> {
    fn cascade(&mut self, x: usize, top: usize, width: usize, height: usize, layer: usize) {
        let right = x + width - 1 + layer;
        let bottom = top + height - 1 + layer;
        for y in top + layer..bottom {
            self.text(right, y, 1, Line::from("│").fg(MUTED));
        }
        self.text(right, top + layer, 1, Line::from("╮").fg(MUTED));
        let bar = "─".repeat(width.saturating_sub(2));
        self.text(
            x + layer,
            bottom,
            width,
            Line::from(format!("╰{bar}╯")).fg(MUTED),
        );
    }
}

pub(super) fn paint(
    frame: &mut Frame,
    area: Rect,
    scene: &Scene,
    offset: Point,
    selected: Option<usize>,
    spin: char,
    hits: &mut HitMap,
) {
    let mut area = area;
    area.x += (area.width as usize).saturating_sub(scene.size.x) as u16 / 2;
    area.width = scene.size.x.min(area.width as usize) as u16;
    area.y += (area.height as usize).saturating_sub(scene.size.y) as u16 / 2;
    area.height = scene.size.y.min(area.height as usize) as u16;
    if area.width == 0 || area.height == 0 {
        return;
    }
    let wires = std::iter::repeat_with(Wire::default)
        .take(area.width as usize * area.height as usize)
        .collect();
    let mut surface = Surface {
        frame,
        area,
        offset,
        wires,
    };
    surface.edges(scene);
    for (i, card) in scene.cards.iter().enumerate() {
        let top = card.indent_top.min(card.top());
        if card.bottom() >= offset.y && top < offset.y + area.height as usize {
            surface.card(card, selected == Some(i), spin);
            let left = card.center.x - card.width / 2;
            let (start, end) = (left.max(offset.x), left + card.width);
            let column = Rect {
                x: area.x + start.saturating_sub(offset.x).min(area.width.into()) as u16,
                width: end.saturating_sub(start).min(area.width.into()) as u16,
                ..area
            };
            hits.add_rows(
                column.intersection(area),
                offset.y,
                card.top()..card.top() + card.height,
                Target::Node(i),
            );
        }
    }
}

#[cfg(test)]
mod tests;
