use std::ops::RangeInclusive;

use ratatui::layout::{
    Constraint::{self, *},
    Layout, Position, Rect,
};

const MIN_SIDEBAR_WIDTH: u16 = 24;
const MAX_SIDEBAR_WIDTH: u16 = 38;
pub(super) const SPLIT_WIDTH: u16 = 82;
const MIN_STACKED_ROWS: u16 = 14;
const MIN_GRAPH_ROWS: u16 = 4;
const MIN_LEAD_ROWS: u16 = 5;
pub(super) const MIN_SIDE_ROWS: u16 = 6;
pub(super) const MIN_PANE_ROWS: u16 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Screen {
    Home,
    Launch,
    Run,
}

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
    pub after_run: bool,
    before_details: Option<Focus>,
    split_delta: i16,
    pub list_top: (usize, usize),
}

impl View {
    pub fn reset(&mut self) {
        self.browse();
        self.overview_choice = 0;
        self.zoom = false;
        self.replay = false;
        self.before_details = None;
    }

    pub fn browse(&mut self) {
        self.focus = Focus::Browse;
        self.after_run = false;
    }

    pub fn start_run(&mut self) {
        self.close_details();
        self.replay = false;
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

    pub fn finish_run(&mut self) {
        for focus in [Some(&mut self.focus), self.before_details.as_mut()]
            .into_iter()
            .flatten()
        {
            if *focus == Focus::Browse {
                *focus = Focus::Activity;
            }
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
        let next = match (self.active_focus(running), forward) {
            (Activity, _) if !has_graph && !running && !self.replay => Browse,
            _ if !has_graph => Activity,
            (Browse, true) | (Graph, false) => Activity,
            (Browse, false) | (Activity, true) => Graph,
            _ if !self.zoom && !running && !self.replay => Browse,
            (_, true) => Activity,
            (_, false) => Graph,
        };
        if next == Browse {
            self.browse();
        } else {
            self.focus = next;
        }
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

    pub fn resize_to(&self, main: Rect, pointer: Position) -> i16 {
        let (offset, length) = if main.width < SPLIT_WIDTH {
            (pointer.y.saturating_sub(main.y), main.height)
        } else {
            (pointer.x.saturating_sub(main.x), main.width)
        };
        let left = u32::from(offset) * 100 / u32::from(length.max(1));
        split_base(main.width) - left.min(100) as i16 - self.split_delta
    }

    fn sidebar_visible(&self, hidden_by_default: bool) -> bool {
        self.sidebar.unwrap_or(!hidden_by_default)
    }

    pub fn toggle_sidebar(&mut self, hidden_by_default: bool) {
        self.sidebar = Some(!self.sidebar_visible(hidden_by_default));
    }

    pub fn content_width(&self, width: u16, workspace: bool, hidden_by_default: bool) -> u16 {
        if workspace
            && self.sidebar_visible(hidden_by_default)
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
        let ratio = self.split_ratio(main.width);
        if main.width < SPLIT_WIDTH {
            Layout::vertical(ratio)
        } else {
            Layout::horizontal(ratio)
        }
        .areas(main)
    }

    fn split_ratio(&self, width: u16) -> [Constraint; 2] {
        let left = (split_base(width) - self.split_delta).clamp(20, 70) as u16;
        [Percentage(left), Percentage(100 - left)]
    }

    pub fn split_launch(&self, main: Rect, lead_rows: u16) -> [Rect; 2] {
        if main.width < SPLIT_WIDTH {
            return stack_launch(main, lead_rows);
        }
        Layout::horizontal(self.split_ratio(main.width)).areas(main)
    }
}

fn split_base(width: u16) -> i16 {
    if width >= 112 { 48 } else { 40 }
}

pub(super) fn stack_launch(main: Rect, lead_rows: u16) -> [Rect; 2] {
    let half = (main.height / 2).max(MIN_LEAD_ROWS);
    let rows = half.max(lead_rows.min(main.height.saturating_sub(MIN_SIDE_ROWS)));
    let rows = if rows + MIN_PANE_ROWS > main.height {
        main.height
    } else {
        rows
    };
    Layout::vertical([Length(rows), Min(0)]).areas(main)
}

pub(super) fn split_activity(side: Rect, keep: u16) -> Option<[Rect; 2]> {
    let rows = (side.height / 3).clamp(5, 12);
    (side.height >= rows + keep).then(|| Layout::vertical([Min(0), Length(rows)]).areas(side))
}

pub(super) fn split_dock(content: Rect, height: u16) -> [Rect; 2] {
    let height = height.min((content.height / 2).max(5)).min(content.height);
    Layout::vertical([Min(0), Length(height)]).areas(content)
}

pub(super) struct Regions {
    pub activity: Rect,
    pub graph: Rect,
    pub deck: Rect,
}

impl Regions {
    pub fn new(main: Rect, view: &View, deck_rows: u16, show_graph: bool) -> Self {
        if !show_graph {
            let [activity, deck] =
                Layout::vertical([Min(0), Length(deck_rows.min(main.height / 3))]).areas(main);
            return Self {
                activity,
                graph: Rect::default(),
                deck,
            };
        }
        let [left, activity] = view.split(main);
        let deck_rows = if view.zoom {
            0
        } else {
            deck_rows.min(left.height / 3)
        };
        let [graph, deck] = Layout::vertical([Min(0), Length(deck_rows)]).areas(left);
        Self {
            activity,
            graph,
            deck,
        }
    }
}

pub(super) struct HomeRegions {
    pub card: Rect,
    pub graph: Rect,
    pub deck: Rect,
}

impl HomeRegions {
    pub fn new(
        main: Rect,
        body_rows: u16,
        view: &View,
        card: RangeInclusive<u16>,
        deck_rows: u16,
        show_graph: bool,
    ) -> Self {
        let none = Rect::default();
        let graph_focused = show_graph && view.focus == Focus::Graph;
        if show_graph && !view.zoom && body_rows >= MIN_STACKED_ROWS {
            let (min, wanted) = card.into_inner();
            let card_rows = wanted
                .min((body_rows * 2 / 5).max(min))
                .min(main.height.saturating_sub(MIN_GRAPH_ROWS));
            let deck_rows = deck_rows.min((main.height - card_rows) / 3);
            let [card, graph, deck] =
                Layout::vertical([Length(card_rows), Min(0), Length(deck_rows)]).areas(main);
            return Self { card, graph, deck };
        }
        let deck_rows = if view.zoom {
            0
        } else {
            deck_rows
                .min(main.height / 3)
                .min(main.height.saturating_sub(*card.end()))
        };
        let [pane, deck] = Layout::vertical([Min(0), Length(deck_rows)]).areas(main);
        let (card, graph) = if graph_focused {
            (none, pane)
        } else {
            (pane, none)
        };
        Self { card, graph, deck }
    }
}
