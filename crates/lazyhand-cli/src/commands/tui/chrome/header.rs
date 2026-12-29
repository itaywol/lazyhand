use lazyhand_telemetry::GraphSnapshot;
use ratatui::prelude::*;
use ratatui::widgets::Paragraph;

use super::super::{
    App, layout::Screen, panes::shorten, project::display_path, session::Link, theme::*,
};

const GAP: &str = "   ";
const MIN_PATH_WIDTH: usize = 12;
const STAGES: [(Screen, &str); 3] = [
    (Screen::Home, "Workflows"),
    (Screen::Launch, "Launch"),
    (Screen::Run, "Run"),
];

struct Room(usize);

impl Room {
    fn fit(&mut self, part: Line<'static>) -> Vec<Span<'static>> {
        if part.width() > self.0 {
            self.0 = 0;
            return Vec::new();
        }
        self.0 -= part.width();
        part.spans
    }
}

struct Identity {
    workspace: Option<String>,
    workflow: String,
    draft: bool,
}

pub(in super::super) fn header(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    graph: Option<&GraphSnapshot>,
    spin: char,
) {
    let width = usize::from(area.width);
    let (status, color) = status(app, spin);
    let status = pill(&shorten(&status, width.saturating_sub(2)), color);
    let Identity {
        workspace,
        workflow,
        draft,
    } = identity(app, graph);

    let mut room = Room(width.saturating_sub(status.width() + 1));
    let name = shorten(&workflow, room.0.saturating_sub(1));
    let name = room.fit(name.bold().into());
    let lead = room.fit(" ".into());
    let flags = room.fit(flags(app, draft));
    let brand = room.fit(vec![pill("lazyhand", ACCENT), " ".into()].into());
    let workspace = workspace.map(|name| format!("{name} / ").fg(MUTED));
    let workspace = room.fit(workspace.into_iter().collect());
    let path = project(app, &mut room);
    let metrics = room.fit(metrics(graph));
    let trail = room.fit(trail(stage(app)));

    let mut spans = [brand, lead, workspace, name, flags, trail, path].concat();
    let used: usize = spans.iter().chain(&metrics).map(Span::width).sum();
    let gap = width.saturating_sub(used + status.width());
    spans.push(" ".repeat(gap).into());
    spans.extend(metrics);
    spans.push(status);
    let bar = Paragraph::new(Line::from(spans)).fg(ON_SURFACE).bg(SURFACE);
    frame.render_widget(bar, area);
}

fn identity(app: &App, graph: Option<&GraphSnapshot>) -> Identity {
    let catalog = app.catalog();
    let current = catalog.selected().ok();
    let access = app.prompt().and_then(|prompt| prompt.project_access());
    let active_workflow = graph.filter(|graph| {
        !catalog.is_remote() && current.is_none_or(|item| item.name != graph.workflow)
    });
    let (workspace, workflow) = match (current, access, active_workflow) {
        (item, Some(review), _) if item.is_none_or(|item| item.dir != review.source) => {
            (None, review.workflow.clone())
        }
        (_, _, Some(graph)) => (None, graph.workflow.clone()),
        (Some(item), _, _) => (Some(catalog.alias.clone()), item.name.clone()),
        (None, _, _) => (None, catalog.alias.clone()),
    };
    Identity {
        workspace,
        workflow,
        draft: access.is_none()
            && active_workflow.is_none()
            && current.is_some_and(|item| item.draft),
    }
}

fn flags(app: &App, draft: bool) -> Line<'static> {
    let mut flags = Vec::new();
    if draft {
        flags.push("  DRAFT".fg(ATTENTION).bold());
    }
    if app.args.dry_run {
        flags.push("  DRY RUN".fg(ATTENTION).bold());
    }
    if app.view.replay {
        flags.push("  REPLAY".fg(ATTENTION).bold());
    }
    #[cfg(feature = "remote")]
    let catalog = app.catalog();
    match app.link {
        #[cfg(feature = "remote")]
        Link::Connected if catalog.offline().is_some() => {
            flags.push(format!("  offline: {}", catalog.offline().unwrap()).fg(ATTENTION));
        }
        #[cfg(feature = "remote")]
        Link::Connected if catalog.client().is_err() => flags.push("  connecting".fg(MUTED)),
        #[cfg(feature = "remote")]
        Link::Connected => flags.push("  connected".fg(MUTED)),
        #[cfg(feature = "remote")]
        Link::Reconnecting => flags.push("  reconnecting".fg(ATTENTION)),
        Link::Local => {}
    }
    flags.into()
}

fn stage(app: &App) -> Screen {
    match app.screen() {
        Screen::Run if app.live.is_none() && !app.view.replay && !app.activity.has_run_events() => {
            Screen::Home
        }
        screen => screen,
    }
}

fn trail(current: Screen) -> Line<'static> {
    let mut spans = Vec::new();
    for (stage, label) in STAGES {
        spans.push(if spans.is_empty() { GAP } else { " · " }.fg(BORDER));
        spans.push(if stage == current {
            label.fg(ACCENT).bold()
        } else {
            label.fg(MUTED)
        });
    }
    spans.into()
}

fn project(app: &App, room: &mut Room) -> Vec<Span<'static>> {
    let path = display_path(app.project_path());
    if app.catalog().is_remote() || path.is_empty() {
        return Vec::new();
    }
    let full = Line::from(format!("{GAP}{path}").fg(MUTED));
    let width = room.0.saturating_sub(GAP.len());
    if full.width() <= room.0 || width < MIN_PATH_WIDTH {
        return room.fit(full);
    }
    room.0 = 0;
    vec![format!("{GAP}{}", keep_tail(&path, width)).fg(MUTED)]
}

fn keep_tail(path: &str, width: usize) -> String {
    let cells = |start: usize| Span::raw(&path[start..]).width();
    if cells(0) <= width {
        return path.to_owned();
    }
    let start = path
        .match_indices(['/', '\\'])
        .map(|(start, _)| start)
        .find(|start| cells(*start) < width)
        .filter(|start| cells(*start) * 2 >= width)
        .or_else(|| {
            path.char_indices()
                .map(|(start, _)| start)
                .find(|start| cells(*start) < width)
        });
    format!("…{}", start.map_or("", |start| &path[start..]))
}

fn metrics(graph: Option<&GraphSnapshot>) -> Line<'static> {
    let mut text = String::new();
    if let Some(graph) = graph {
        if graph.usage.tokens() > 0 {
            text.push_str(&format!("  {} tok", graph.usage.tokens()));
        }
        if let Some(cost) = graph.usage.cost {
            text.push_str(&format!("  ${cost:.4}"));
        }
    }
    if !text.is_empty() {
        text.push_str("  ");
    }
    text.fg(MUTED).into()
}

fn status(app: &App, spin: char) -> (String, Color) {
    if let Some(prompt) = app.prompt() {
        return (format!("! {}", prompt.title()), ATTENTION);
    }
    if app.loading.is_some() || app.history_loading.is_some() {
        return (format!("{spin} Loading"), ACCENT);
    }
    let Some(live) = &app.live else {
        return (app.status.clone(), settled(&app.status));
    };
    let stopping = live.cancel.is_cancelled();
    if live.launching() && !stopping {
        return (format!("{spin} Checking access"), ACCENT);
    }
    let reconnecting = app.link.reconnecting();
    let state = if reconnecting {
        "reconnecting"
    } else {
        &app.status
    };
    let color = if reconnecting || stopping {
        ATTENTION
    } else {
        ACCENT
    };
    let elapsed = live.started.elapsed().as_secs_f32();
    (format!("{spin} {state}  {elapsed:.1}s"), color)
}

fn settled(status: &str) -> Color {
    match status.to_lowercase().as_str() {
        "ok" => SUCCESS,
        "error" | "load error" | "interrupted" => ERROR,
        "check details" | "cancelled" | "quarantined" | "planning paused" => ATTENTION,
        _ => MUTED,
    }
}
