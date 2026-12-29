use ratatui::layout::{Constraint::*, Layout, Rect};

const MIN_SIDEBAR_WIDTH: u16 = 24;
const MAX_SIDEBAR_WIDTH: u16 = 38;
pub(super) const SPLIT_WIDTH: u16 = 82;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Focus {
    #[default]
    Browse,
    Activity,
    Graph,
}

#[derive(Default)]
pub(super) struct View {
    pub focus: Focus,
    pub overview_choice: usize,
    pub zoom: bool,
    sidebar: Option<bool>,
    pub replay: bool,
    before_details: Option<Focus>,
    split_delta: i16,
}

impl View {
    pub fn reset(&mut self) {
        self.focus = Focus::Browse;
        self.overview_choice = 0;
        self.zoom = false;
        self.replay = false;
        self.before_details = None;
    }

    pub fn showing_details(&self) -> bool {
        self.before_details.is_some()
    }

    pub fn close_details(&mut self) {
        if let Some(previous) = self.before_details.take() {
            self.focus = previous;
        }
    }

    pub fn toggle_details(&mut self) {
        if self.showing_details() {
            self.close_details();
        } else {
            self.before_details = Some(self.focus);
            self.focus = Focus::Activity;
        }
    }

    pub fn active_focus(&self, running: bool) -> Focus {
        if running && self.focus == Focus::Browse {
            Focus::Activity
        } else {
            self.focus
        }
    }

    pub fn cycle(&mut self, forward: bool, running: bool, has_graph: bool) {
        use Focus::*;
        if !has_graph {
            self.focus = if self.focus == Activity && !running && !self.replay {
                Browse
            } else {
                Activity
            };
            return;
        }
        self.focus = match (self.active_focus(running), forward) {
            (Browse, true) | (Graph, false) => Activity,
            (Browse, false) | (Activity, true) => Graph,
            _ if !self.zoom && !running && !self.replay => Browse,
            (_, true) => Activity,
            (_, false) => Graph,
        };
    }

    pub fn toggle_zoom(&mut self) {
        if self.focus == Focus::Browse {
            self.focus = Focus::Graph;
        }
        self.zoom = !self.zoom;
    }

    pub fn resize(&mut self, delta: i16) {
        self.split_delta = (self.split_delta + delta).clamp(-15, 15);
    }

    fn sidebar_visible(&self, running: bool) -> bool {
        self.sidebar.unwrap_or(!running && !self.replay)
    }

    pub fn toggle_sidebar(&mut self, running: bool) {
        self.sidebar = Some(!self.sidebar_visible(running));
    }

    pub fn content_width(&self, width: u16, workspace: bool, running: bool) -> u16 {
        if workspace
            && self.sidebar_visible(running)
            && !self.zoom
            && width >= MIN_SIDEBAR_WIDTH + SPLIT_WIDTH
        {
            let sidebar = (width / 4)
                .clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH)
                .min(width - SPLIT_WIDTH);
            width - sidebar
        } else {
            width
        }
    }

    fn split(&self, main: Rect) -> [Rect; 2] {
        if self.zoom {
            return match self.focus {
                Focus::Activity => [Rect::default(), main],
                _ => [main, Rect::default()],
            };
        }
        let stacked = main.width < SPLIT_WIDTH;
        let base = if main.width >= 112 { 48 } else { 40 };
        let left = (base - self.split_delta).clamp(20, 70) as u16;
        let ratio = [Percentage(left), Percentage(100 - left)];
        if stacked {
            Layout::vertical(ratio)
        } else {
            Layout::horizontal(ratio)
        }
        .areas(main)
    }
}

pub(super) struct Regions {
    pub header: Rect,
    pub sidebar: Option<Rect>,
    pub main: Rect,
    pub activity: Rect,
    pub graph: Rect,
    pub dock: Rect,
    pub hints: Rect,
}

impl Regions {
    pub fn new(
        area: Rect,
        view: &View,
        content_width: u16,
        hints_height: u16,
        dock_height: u16,
        hint_rows: u16,
        show_graph: bool,
    ) -> Self {
        let [header, body, hints] =
            Layout::vertical([Length(1), Min(0), Length(hints_height)]).areas(area);
        let (sidebar, content) = if content_width < body.width {
            let [side, rest] = Layout::horizontal([Min(0), Length(content_width)]).areas(body);
            (Some(side), rest)
        } else {
            (None, body)
        };
        let height = if !show_graph && dock_height == 0 {
            hint_rows.min(body.height / 3)
        } else {
            dock_height.min((body.height / 2).max(5)).min(body.height)
        };
        let [main, dock] = Layout::vertical([Min(0), Length(height)]).areas(content);
        let [left, activity] = if show_graph {
            view.split(main)
        } else {
            [Rect::default(), main]
        };
        let deck = if dock.height == 0 && !view.zoom {
            hint_rows.min(left.height / 3)
        } else {
            0
        };
        let [graph, deck_area] = Layout::vertical([Min(0), Length(deck)]).areas(left);
        Self {
            header,
            sidebar,
            main,
            activity,
            graph,
            dock: if dock.height > 0 { dock } else { deck_area },
            hints,
        }
    }
}
