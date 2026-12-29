pub(super) mod home;
pub(super) mod launch;
pub(super) mod run;

use lazyhand_telemetry::GraphSnapshot;
use ratatui::prelude::*;
use ratatui::widgets::{Paragraph, Wrap};

use super::{App, app::Overlay, layout::Focus, modals::Sheet, panes, theme::*};

const PLAN_DOCK_ROWS: u16 = 14;

pub(super) struct GraphState<'a> {
    pub snapshot: Option<&'a GraphSnapshot>,
    pub spin: char,
}

impl GraphState<'_> {
    fn draw(&self, frame: &mut Frame, area: Rect, app: &mut App, focused: bool) {
        if area.width == 0 {
            return;
        }
        let inspecting = matches!(app.overlay, Some(Overlay::Node(_)));
        app.graph.draw(
            frame,
            area,
            self.snapshot,
            self.spin,
            focused || inspecting,
            &mut app.mouse.hits,
        );
    }
}

enum Dock {
    Plan,
    Sheet(Sheet),
}

impl Dock {
    fn for_overlay(app: &App, graph: &GraphState, width: u16) -> Option<Self> {
        let sheet = match app.overlay.as_ref()? {
            Overlay::Prompt(prompt) if prompt.plan.is_some() => return Some(Self::Plan),
            Overlay::Prompt(prompt) if prompt.project_access().is_none() => prompt.sheet(width),
            Overlay::Form(form) => form.sheet(width),
            Overlay::Picker(picker) => picker.sheet(app, width),
            Overlay::Node(_) => app.graph.sheet(graph.snapshot?)?,
            Overlay::Prompt(_) | Overlay::Document(_) => return None,
        };
        Some(Self::Sheet(sheet))
    }

    fn height(&self, width: u16) -> u16 {
        match self {
            Self::Plan => PLAN_DOCK_ROWS,
            Self::Sheet(sheet) => sheet.desired_height(width),
        }
    }

    fn draw(self, frame: &mut Frame, area: Rect, app: &mut App) -> bool {
        let sheet = match self {
            Self::Plan => {
                if let Some(Overlay::Prompt(prompt)) = &mut app.overlay {
                    prompt.draw_plan(frame, area, &mut app.mouse.hits);
                }
                return false;
            }
            Self::Sheet(sheet) => sheet,
        };
        let (scroll, hinted) = match &mut app.overlay {
            Some(Overlay::Prompt(prompt)) => (&mut prompt.scroll, true),
            Some(Overlay::Node(scroll)) => (scroll, true),
            Some(Overlay::Form(form)) => (&mut form.scroll, false),
            Some(Overlay::Picker(picker)) => (&mut picker.scroll, false),
            Some(Overlay::Document(_)) | None => return false,
        };
        sheet.draw(frame, area, scroll, &mut app.mouse.hits);
        hinted && scroll.scrollable()
    }
}

fn split_sidebar(frame: &mut Frame, body: Rect, app: &mut App) -> Rect {
    let workspace = app.multiple() || app.catalog().shows_sidebar();
    let width = app
        .view
        .content_width(body.width, workspace, app.hides_sidebar());
    if width >= body.width {
        return body;
    }
    let [sidebar, content] =
        Layout::horizontal([Constraint::Min(0), Constraint::Length(width)]).areas(body);
    panes::sidebar(frame, sidebar, app);
    content
}

fn pane_focus(app: &App, dock: Option<&Dock>) -> Focus {
    if matches!(dock, Some(Dock::Sheet(_))) {
        Focus::Browse
    } else {
        app.view.active_focus(app.live.is_some())
    }
}

fn deck_rows(app: &App, dock: Option<&Dock>) -> u16 {
    if dock.is_some() || app.live.is_some() || app.hints.is_empty() {
        0
    } else {
        1 + app.hints.len().min(3) as u16 * 3
    }
}

fn draw_deck(frame: &mut Frame, area: Rect, app: &App) {
    if area.is_empty() {
        return;
    }
    let mut lines = vec![Line::from("Hints").fg(ACCENT).bold()];
    for hint in &app.hints {
        lines.push(Line::from(hint.message.clone()).fg(ATTENTION));
        if let Some(label) = hint.apply_label() {
            lines.push(Line::from(format!("f apply · {label}")).fg(MUTED));
        }
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}
