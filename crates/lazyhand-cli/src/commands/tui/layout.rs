use ratatui::layout::{Constraint::*, Layout, Rect};

const SIDEBAR_WIDTH: u16 = 24;
const SPLIT_WIDTH: u16 = 82;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Focus {
    #[default]
    Browse,
    Activity,
    Workflow,
}

#[derive(Default)]
pub(super) struct View {
    pub focus: Focus,
    pub zoom: bool,
    pub hide_sidebar: bool,
    pub replay: bool,
}

impl View {
    pub fn reset(&mut self) {
        self.focus = Focus::Browse;
        self.zoom = false;
        self.replay = false;
    }

    pub fn cycle(&mut self, forward: bool, running: bool) {
        use Focus::*;
        self.focus = match (self.focus, forward) {
            (Browse, true) | (Workflow, false) => Activity,
            (Browse, false) | (Activity, true) => Workflow,
            _ if !self.zoom && !running && !self.replay => Browse,
            (_, true) => Activity,
            (_, false) => Workflow,
        };
    }

    pub fn toggle_zoom(&mut self) {
        if self.focus == Focus::Browse {
            self.focus = Focus::Workflow;
        }
        self.zoom = !self.zoom;
    }
}

pub(super) struct Regions {
    pub header: Rect,
    pub status: Rect,
    pub sidebar: Option<Rect>,
    pub main: Rect,
    pub activity: Rect,
    pub workflow: Rect,
    pub dock: Rect,
    pub hints: Rect,
}

impl Regions {
    pub fn new(
        area: Rect,
        view: &View,
        workspace: bool,
        hints_height: u16,
        dock_height: impl FnOnce(u16) -> u16,
    ) -> Self {
        let [header, status, body, hints] =
            Layout::vertical([Length(1), Length(1), Min(0), Length(hints_height)]).areas(area);
        let (sidebar, content) = if workspace
            && !view.hide_sidebar
            && !view.zoom
            && body.width >= SIDEBAR_WIDTH + SPLIT_WIDTH
        {
            let [side, rest] = Layout::horizontal([Length(SIDEBAR_WIDTH), Min(0)]).areas(body);
            (Some(side), rest)
        } else {
            (None, body)
        };
        let requested = dock_height(content.width);
        let height = requested.min((body.height / 2).max(5)).min(body.height);
        let [main, dock] = Layout::vertical([Min(0), Length(height)]).areas(content);
        let [activity, workflow] = if view.zoom {
            match view.focus {
                Focus::Activity => [main, Rect::default()],
                _ => [Rect::default(), main],
            }
        } else if main.width < SPLIT_WIDTH {
            Layout::vertical([Percentage(40), Percentage(60)]).areas(main)
        } else {
            Layout::horizontal([Percentage(48), Percentage(52)]).areas(main)
        };
        Self {
            header,
            status,
            sidebar,
            main,
            activity,
            workflow,
            dock,
            hints,
        }
    }
}
