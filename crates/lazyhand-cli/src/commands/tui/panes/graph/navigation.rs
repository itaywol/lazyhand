use lazyhand_format::NodeKind;
use lazyhand_telemetry::NodeStatus;
use ratatui::prelude::*;

use super::layout::{Point, Scale, Scene};

#[derive(Default)]
pub(super) struct Navigation {
    pub selected: usize,
    pub offset: Point,
    pub scale: Scale,
    pub visible: bool,
    pub list: bool,
    positions: Vec<Point>,
    viewport: Point,
    pub following: bool,
    center: bool,
}

impl Navigation {
    pub fn follow(&mut self) {
        self.following = true;
        self.center = true;
    }

    pub fn reset(&mut self) {
        self.reanchor(0);
        self.follow();
    }

    pub fn reanchor(&mut self, selected: usize) {
        self.selected = selected;
        self.positions.clear();
        self.center = true;
    }

    pub fn zoom(&mut self, more: bool) {
        use Scale::*;
        self.scale = match (self.scale, more) {
            (Compact, true) | (Expanded, false) => Normal,
            (_, true) => Expanded,
            (_, false) => Compact,
        };
        self.center = true;
    }

    pub fn pick(&mut self, index: usize) -> bool {
        self.pan(0, 0);
        std::mem::replace(&mut self.selected, index) == index
    }

    pub fn select(&mut self, dx: i16, dy: i16) {
        let Some(p) = self.positions.get(self.selected) else {
            return;
        };
        let candidate = self
            .positions
            .iter()
            .enumerate()
            .filter(|(_, q)| {
                if dy != 0 {
                    q.y.cmp(&p.y) == dy.cmp(&0)
                } else {
                    q.y == p.y && q.x.cmp(&p.x) == dx.cmp(&0)
                }
            })
            .min_by_key(|(_, q)| (q.y.abs_diff(p.y), q.x.abs_diff(p.x)));
        if let Some((i, _)) = candidate {
            self.selected = i;
            self.center = true;
            self.following = false;
        }
    }

    pub fn pan(&mut self, dx: i16, dy: i16) {
        self.following = false;
        self.center = false;
        self.offset.x = self.offset.x.saturating_add_signed(dx as isize);
        self.offset.y = self.offset.y.saturating_add_signed(dy as isize);
    }

    pub fn page(&mut self, delta: i16) {
        let height = self.viewport.y.max(1);
        self.pan(
            0,
            delta.saturating_mul(height.min(i16::MAX as usize) as i16),
        );
        let middle = self.offset.y + height / 2;
        if let Some((index, _)) = self
            .positions
            .iter()
            .enumerate()
            .min_by_key(|(_, p)| p.y.abs_diff(middle))
        {
            self.selected = index;
        }
    }

    pub fn position(&mut self, scene: &Scene, area: Rect) {
        let size = Point {
            x: area.width as usize,
            y: area.height as usize,
        };
        let resized = self.viewport.x != size.x || self.viewport.y != size.y;
        self.viewport = size;
        self.positions = scene.cards.iter().map(|c| c.center).collect();
        self.selected = self.selected.min(self.positions.len().saturating_sub(1));
        if self.following {
            self.selected = scene
                .cards
                .iter()
                .enumerate()
                .max_by_key(|(_, c)| {
                    use NodeStatus::*;
                    match (c.node.status, c.node.node.kind) {
                        (_, NodeKind::Entry | NodeKind::Exit) => (0, 0),
                        (WaitingInput | WaitingApproval, _) => {
                            (5, c.node.started_at_ms.unwrap_or_default())
                        }
                        (Running, _) => (4, c.node.started_at_ms.unwrap_or_default()),
                        (Error, _) => (3, c.node.started_at_ms.unwrap_or_default()),
                        (Ok, _) => (2, c.node.started_at_ms.unwrap_or_default()),
                        _ => (1, u64::MAX - c.center.y as u64),
                    }
                })
                .map_or(0, |(i, _)| i);
        }
        if let Some(p) = self.positions.get(self.selected)
            && (self.following || self.center || resized)
        {
            self.offset.x = p.x.saturating_sub(size.x / 2);
            self.offset.y = p.y.saturating_sub(size.y / 2);
        }
        self.center = false;
        self.offset.x = self.offset.x.min(scene.size.x.saturating_sub(size.x));
        self.offset.y = self.offset.y.min(scene.size.y.saturating_sub(size.y));
    }
}
