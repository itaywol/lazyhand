use std::ops::Range;

use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

use super::{
    App, Effect,
    app::Overlay,
    keymap::{self, Action},
    layout::Focus,
};

const WHEEL_LINES: i16 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Pane(Focus),
    Modal,
    Preview,
    Workspace(usize),
    Workflow(usize),
    ActivityRow(usize),
    Node(usize),
    Action(Action),
    Choice(usize),
    Field(usize),
    PlanLine(usize),
    Split(Rect),
}

#[derive(Default)]
pub(super) struct HitMap(Vec<(Rect, Target)>);

impl HitMap {
    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn add(&mut self, area: Rect, target: Target) {
        if !area.is_empty() {
            self.0.push((area, target));
        }
    }

    pub fn add_rows(&mut self, window: Rect, top: usize, rows: Range<usize>, target: Target) {
        let start = rows.start.max(top) - top;
        let end = rows.end.saturating_sub(top).min(usize::from(window.height));
        if start < end {
            let area = Rect {
                y: window.y + start as u16,
                height: (end - start) as u16,
                ..window
            };
            self.add(area, target);
        }
    }

    fn at(&self, position: Position) -> Option<Target> {
        self.find(position, |_| true)
    }

    fn pane(&self, position: Position) -> Option<Target> {
        self.find(position, |target| {
            matches!(target, Target::Pane(_) | Target::Modal | Target::Preview)
        })
    }

    fn find(&self, position: Position, wanted: impl Fn(Target) -> bool) -> Option<Target> {
        self.0
            .iter()
            .rev()
            .find(|(area, target)| area.contains(position) && wanted(*target))
            .map(|(_, target)| *target)
    }

    #[cfg(test)]
    pub fn entries(&self) -> &[(Rect, Target)] {
        &self.0
    }
}

struct Press {
    target: Target,
    at: Position,
    moved: bool,
}

pub(super) struct Mouse {
    pub on: bool,
    pub hits: HitMap,
    press: Option<Press>,
}

impl Default for Mouse {
    fn default() -> Self {
        Self {
            on: true,
            hits: HitMap::default(),
            press: None,
        }
    }
}

pub(super) fn handle(app: &mut App, event: MouseEvent) -> Result<Effect> {
    if !app.mouse.on || app.loading.is_some() {
        return Ok(Effect::None);
    }
    let at = Position::new(event.column, event.row);
    match event.kind {
        MouseEventKind::ScrollUp => wheel(app, at, -WHEEL_LINES),
        MouseEventKind::ScrollDown => wheel(app, at, WHEEL_LINES),
        MouseEventKind::Down(MouseButton::Left) => {
            app.mouse.press = app.mouse.hits.at(at).map(|target| Press {
                target,
                at,
                moved: false,
            });
            Ok(Effect::None)
        }
        MouseEventKind::Drag(MouseButton::Left) => drag(app, at),
        MouseEventKind::Up(MouseButton::Left) => match app.mouse.press.take() {
            Some(press) if !press.moved && app.mouse.hits.at(at) == Some(press.target) => {
                click(app, press.target)
            }
            _ => Ok(Effect::None),
        },
        _ => Ok(Effect::None),
    }
}

fn click(app: &mut App, target: Target) -> Result<Effect> {
    app.notice.clear();
    let again = match target {
        Target::Action(action) => return app.dispatch(action),
        Target::Pane(focus) => {
            app.focus_pane(focus);
            false
        }
        Target::Workspace(index) => {
            app.focus_pane(Focus::Browse);
            app.toggle_group(index);
            false
        }
        Target::Workflow(index) => {
            let focused = app.focus_pane(Focus::Browse);
            let current = app.flat_index() == index;
            if !current {
                app.select_flat(index);
            }
            focused && current
        }
        Target::ActivityRow(index) => {
            let detailed = app.view.showing_details();
            let current = app.activity.pick(index, detailed);
            app.focus_pane(Focus::Activity) && current
        }
        Target::Node(index) => {
            let current = app.graph.pick(index);
            if app.focus_pane(Focus::Graph) && current {
                return app.dispatch(Action::InspectNode);
            }
            false
        }
        Target::Choice(index) => match &mut app.overlay {
            Some(Overlay::Picker(picker)) => picker.pick(index),
            Some(Overlay::Prompt(prompt)) => {
                prompt.pick(index);
                false
            }
            _ => false,
        },
        Target::Field(index) => {
            match &mut app.overlay {
                Some(Overlay::Form(form)) => form.pick(index),
                _ => app.inputs.pick(index),
            }
            false
        }
        Target::PlanLine(line) => {
            if let Some(plan) = app.prompt_mut().and_then(|prompt| prompt.plan.as_mut()) {
                plan.go_to(line);
            }
            false
        }
        Target::Modal | Target::Preview | Target::Split(_) => false,
    };
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    match keymap::resolve(app, enter).filter(|_| again) {
        Some(action) => app.dispatch(action),
        None => Ok(Effect::None),
    }
}

fn wheel(app: &mut App, at: Position, lines: i16) -> Result<Effect> {
    let action = match app.mouse.hits.pane(at) {
        Some(Target::Pane(Focus::Browse)) if app.browse_count() > 1 => Action::Switch(lines > 0),
        Some(Target::Pane(Focus::Graph)) if app.graph.canvas() => Action::Pan(0, lines),
        Some(Target::Pane(Focus::Graph)) => Action::GraphLine(lines),
        Some(Target::Modal) => Action::Line(lines),
        Some(Target::Pane(Focus::Activity)) => {
            app.activity.scroll_by(lines, app.view.showing_details());
            return Ok(Effect::None);
        }
        Some(Target::Preview) => {
            app.inputs.scroll(true).lines(lines);
            return Ok(Effect::None);
        }
        _ => return Ok(Effect::None),
    };
    app.dispatch(action)
}

fn drag(app: &mut App, at: Position) -> Result<Effect> {
    let Some(press) = app.mouse.press.as_mut().filter(|press| press.at != at) else {
        return Ok(Effect::None);
    };
    let from = std::mem::replace(&mut press.at, at);
    let action = match press.target {
        Target::Split(main) => Action::Resize(app.view.resize_to(main, at)),
        Target::Node(_) | Target::Pane(Focus::Graph) if app.graph.canvas() => {
            press.moved = true;
            Action::Pan(from.x as i16 - at.x as i16, from.y as i16 - at.y as i16)
        }
        _ => return Ok(Effect::None),
    };
    app.dispatch(action)
}
