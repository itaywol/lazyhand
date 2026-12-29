use ratatui::prelude::*;
use ratatui::widgets::Paragraph;

use super::super::{
    App,
    app::Overlay,
    keymap::{self, Action, Binding},
    layout::Focus,
    modals::Menu,
    panes::flow,
    theme::*,
};

const GAP: &str = "  ";
const SCROLL_LABEL_WIDTH: u16 = 62;
const SHORT_COMMANDS_WIDTH: u16 = 48;

struct Hint {
    key: String,
    label: &'static str,
    color: Color,
    required: bool,
}

impl Hint {
    fn new(key: impl Into<String>, label: &'static str, color: Color) -> Self {
        Self {
            key: key.into(),
            label,
            color,
            required: true,
        }
    }

    fn optional(self) -> Self {
        Self {
            required: false,
            ..self
        }
    }

    fn spans(&self) -> Vec<Span<'static>> {
        let mut spans = vec![keycap(&self.key).fg(self.color)];
        if !self.label.is_empty() {
            spans.push(format!(" {}", self.label).fg(MUTED));
        }
        spans
    }

    fn width(&self) -> usize {
        self.spans().iter().map(Span::width).sum()
    }
}

pub(in super::super) fn hints(app: &App, width: u16, scrollable: bool) -> Paragraph<'static> {
    let prompt = app.prompt();
    if prompt.is_some_and(|prompt| prompt.project_access().is_some()) {
        return bar(consent(width, scrollable), None, width);
    }
    if prompt.is_some_and(|prompt| prompt.accepts_text() && prompt.plan.is_none()) {
        return bar(text_prompt(app, scrollable), None, width);
    }
    if app.inputs.editing() && app.overlay.is_none() {
        return bar(inputs(app, scrollable), None, width);
    }
    let (hints, commands) = navigation(app, width, scrollable);
    bar(hints, commands, width)
}

fn bar(hints: Vec<Hint>, commands: Option<Hint>, width: u16) -> Paragraph<'static> {
    let commands = commands.map(|hint| Line::from(hint.spans()));
    let reserved = commands
        .as_ref()
        .map_or(0, |line| GAP.len() + line.width() + 1);
    let room = usize::from(width).saturating_sub(reserved);
    let mut used: usize = hints
        .iter()
        .filter(|hint| hint.required)
        .map(|hint| hint.width() + GAP.len())
        .sum();
    let kept = hints.iter().filter(|hint| {
        if hint.required {
            return true;
        }
        let fits = used + hint.width() <= room;
        if fits {
            used += hint.width() + GAP.len();
        }
        fits
    });
    let mut lines = flow(kept.map(Hint::spans), GAP, width);
    if let Some(commands) = commands {
        let mut line = lines.pop().unwrap_or_default();
        let gap = usize::from(width).saturating_sub(line.width() + commands.width() + 1);
        line.push_span(" ".repeat(gap));
        line.extend(commands);
        lines.push(line);
    }
    Paragraph::new(lines).fg(ON_SURFACE).bg(SURFACE)
}

fn interrupt(app: &App) -> Option<Hint> {
    let label = if app.live.as_ref()?.owned {
        "cancel run"
    } else {
        "leave"
    };
    Some(Hint::new("^C", label, ATTENTION))
}

fn consent(width: u16, scrollable: bool) -> Vec<Hint> {
    let mut hints = vec![
        Hint::new("↑↓", "choose", ATTENTION),
        Hint::new("Enter", "confirm", ATTENTION),
        Hint::new("Esc", "cancel", ATTENTION),
    ];
    if scrollable {
        let label = if width < SCROLL_LABEL_WIDTH {
            ""
        } else {
            "scroll"
        };
        hints.push(Hint::new("PgUp/PgDn", label, ATTENTION));
    }
    hints
}

fn text_prompt(app: &App, scrollable: bool) -> Vec<Hint> {
    let mut hints = vec![
        Hint::new("Ctrl+S/Ctrl+Enter", "submit", ATTENTION),
        Hint::new("Enter", "newline", ATTENTION),
        Hint::new("Esc", "cancel", ATTENTION),
    ];
    hints.extend(interrupt(app));
    if scrollable {
        hints.push(Hint::new("PgUp/PgDn", "scroll", ATTENTION).optional());
    }
    hints
}

fn inputs(app: &App, scrollable: bool) -> Vec<Hint> {
    let submit = if app.inputs.last() { "run" } else { "next" };
    let mut hints = if app.inputs.on_run_in() {
        vec![Hint::new("Enter/Ctrl+S", submit, ACCENT)]
    } else {
        vec![
            Hint::new("Ctrl+S", submit, ACCENT),
            Hint::new("Enter", "newline", ACCENT),
        ]
    };
    hints.push(Hint::new("Tab", "field", ACCENT));
    hints.push(Hint::new("Esc", "back", ACCENT));
    if app.inputs.has_preview() {
        hints.push(Hint::new("PgUp/PgDn", "access", ACCENT).optional());
    } else if scrollable {
        hints.push(Hint::new("PgUp/PgDn", "scroll", ACCENT).optional());
    }
    hints
}

fn navigation(app: &App, width: u16, scrollable: bool) -> (Vec<Hint>, Option<Hint>) {
    let form = app.form().is_some();
    let decision = app.prompt().is_some()
        || app
            .picker()
            .is_some_and(|picker| matches!(picker.menu, Menu::Confirm { .. }));
    let color = if decision { ATTENTION } else { ACCENT };
    let mut hints = Vec::new();
    if let Some(plan) = app.prompt().and_then(|prompt| prompt.plan.as_ref())
        && !plan.editing()
        && !plan.discarding()
    {
        hints.push(Hint::new("↑↓", "line", ATTENTION));
        hints.push(Hint::new("PgUp/PgDn", "scroll", ATTENTION).optional());
    }
    hints.extend(interrupt(app).or_else(|| movement(app)));
    let paged = scrollable || !(decision || matches!(app.overlay, Some(Overlay::Node(_))));
    let mut commands = None;
    for binding in keymap::hints(app) {
        let hint = Hint::new(shortcut(binding, width), binding.label, color);
        match binding.action {
            Action::Commands => commands = Some(hint),
            Action::Page(_) if !paged => {}
            Action::Page(_) => hints.push(hint.optional()),
            Action::Accept | Action::Next | Action::Back if form => hints.push(hint),
            _ if decision => hints.push(hint),
            _ => hints.push(hint.optional()),
        }
    }
    (hints, commands)
}

fn movement(app: &App) -> Option<Hint> {
    if app.overlay.is_some() || app.inputs.editing() || app.view.replay {
        return None;
    }
    let (key, label) = match app.view.focus {
        Focus::Activity if !app.activity.has_run() => ("←→", "choose"),
        Focus::Browse if app.browse_count() > 1 => ("↑↓", "browse"),
        _ => return None,
    };
    Some(Hint::new(key, label, ACCENT).optional())
}

fn shortcut(binding: Binding, width: u16) -> String {
    let key = binding.shortcut();
    match key.strip_suffix("/?") {
        Some(_) if width < SHORT_COMMANDS_WIDTH => "?".into(),
        Some(palette) => palette.into(),
        None => key,
    }
}
