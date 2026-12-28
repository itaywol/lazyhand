use super::{
    App,
    keymap::{self, Action},
    layout::{Focus, Regions},
    panes,
    session::Link,
    theme::*,
};
use lazyhand_telemetry::GraphSnapshot;
use ratatui::prelude::*;
use ratatui::widgets::{Paragraph, Wrap};

pub(super) fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    let spin = if app.graph.frozen() {
        '○'
    } else {
        SPINNER[(app.clock.elapsed().as_millis() / 90) as usize % SPINNER.len()]
    };
    let mut footer = hints(app, area.width, false);
    let width = app.view.content_width(
        area.width,
        (app.multiple() || app.catalog().shows_sidebar()) && app.doc().is_none(),
        app.live.is_some(),
    );
    let graph = app.graph.snapshot();
    let inspecting = matches!(app.overlay, Some(super::app::Overlay::Node(_)));
    let sheet = app
        .prompt()
        .map(|p| p.sheet(width))
        .or_else(|| app.form().map(|form| form.sheet(width)))
        .or_else(|| app.picker().map(|p| p.sheet(app, width)))
        .or_else(|| {
            inspecting
                .then(|| graph.as_ref().and_then(|g| app.graph.sheet(g)))
                .flatten()
        });
    let dock_height = if let Some(sheet) = &sheet {
        sheet.desired_height(width)
    } else if app.inputs.editing() {
        app.inputs.desired_height(width)
    } else {
        0
    };
    let regions = Regions::new(
        area,
        &app.view,
        width,
        footer.line_count(area.width).clamp(1, 3) as u16,
        dock_height,
    );
    header(frame, app, &regions, graph.as_ref(), spin);
    if let Some(sidebar) = regions.sidebar {
        panes::sidebar(frame, sidebar, app);
    }
    let focus = if sheet.is_some() || app.inputs.editing() {
        Focus::Browse
    } else {
        app.view.focus
    };
    if let Some(doc) = app.doc_mut() {
        doc.draw(frame, regions.main);
    } else {
        if regions.activity.width > 0 {
            let mut overview = app.overview_label();
            if app.multiple()
                && app.catalog().selected().is_ok()
                && let Some((name, _)) = &mut overview
            {
                *name = format!("{} / {name}", app.catalog().alias);
            }
            app.activity.draw(
                frame,
                regions.activity,
                overview
                    .as_ref()
                    .map(|(name, description)| (name.as_str(), description.as_deref())),
                focus == Focus::Activity,
                app.view.showing_details(),
                app.clock.elapsed().as_millis(),
            );
        }
        if regions.graph.width > 0 {
            app.graph.draw(
                frame,
                regions.graph,
                graph.as_ref(),
                spin,
                focus == Focus::Graph || inspecting,
            );
        }
    }
    if let Some(sheet) = sheet {
        let mut auto = panes::Viewport::default();
        let scroll = match &mut app.overlay {
            Some(super::app::Overlay::Prompt(prompt)) => &mut prompt.scroll,
            Some(super::app::Overlay::Form(form)) => &mut form.scroll,
            Some(super::app::Overlay::Node(scroll)) => scroll,
            _ => &mut auto,
        };
        sheet.draw(frame, regions.dock, scroll);
        if scroll.scrollable()
            && matches!(
                app.overlay,
                Some(super::app::Overlay::Prompt(_) | super::app::Overlay::Node(_))
            )
        {
            footer = hints(app, area.width, true);
        }
    } else if regions.dock.height > 0 && app.inputs.editing() {
        app.inputs.draw(frame, regions.dock);
    } else if regions.dock.height > 0 && app.live.is_none() && !app.hints.is_empty() {
        let mut lines = vec![Line::from("Hints").fg(ACCENT).bold()];
        for hint in &app.hints {
            lines.push(Line::from(hint.message.clone()).fg(ATTENTION));
            if let Some(label) = hint.apply_label() {
                lines.push(Line::from(format!("f apply · {label}")).fg(MUTED));
            }
        }
        frame.render_widget(
            Paragraph::new(lines).wrap(Wrap { trim: false }),
            regions.dock,
        );
    }
    frame.render_widget(footer, regions.hints);
}

fn hints(app: &App, width: u16, prompt_scrollable: bool) -> Paragraph<'static> {
    if !app.notice.is_empty() {
        return Paragraph::new(app.notice.clone())
            .fg(ATTENTION)
            .wrap(Wrap { trim: false });
    }
    let prompt = app.prompt().is_some() || app.form().is_some() || app.inputs.editing();
    let mut line = Line::default();
    if let Some(live) = &app.live {
        line.spans.push(if live.owned {
            " ^C cancel  ".fg(ATTENTION)
        } else {
            " ^C leave  ".fg(ATTENTION)
        });
    }
    for binding in keymap::hints(app) {
        if (prompt || matches!(app.overlay, Some(super::app::Overlay::Node(_))))
            && !prompt_scrollable
            && matches!(binding.action, Action::Page(_))
        {
            continue;
        }
        let key = binding.shortcut();
        let key = if prompt && key.len() == 1 {
            format!("[{key}]")
        } else if binding.action == Action::Commands && width < 48 {
            "?".into()
        } else {
            key
        };
        let text = format!(" {key} {}  ", binding.label);
        let optional = !prompt || matches!(binding.action, Action::Page(_));
        if optional && line.width() + Line::from(text.as_str()).width() > width.into() {
            continue;
        }
        line.spans.push(
            format!(" {key} ")
                .fg(if prompt { ATTENTION } else { ACCENT })
                .bold(),
        );
        line.spans.push(format!("{}  ", binding.label).fg(MUTED));
    }
    Paragraph::new(line).wrap(Wrap { trim: false })
}

fn header(
    frame: &mut Frame,
    app: &App,
    regions: &Regions,
    graph: Option<&GraphSnapshot>,
    spin: char,
) {
    let header = regions.header;
    let catalog = app.catalog();
    let current = catalog.selected().ok();
    let name = match current {
        Some(item) if app.multiple() => format!("{} / {}", catalog.alias, item.name),
        Some(item) => item.name.clone(),
        None => "No workflow".into(),
    };
    let draft = current.is_some_and(|i| i.draft);
    let mut head = vec![
        " lazyhand ".bold().fg(ON_ACCENT).bg(ACCENT),
        format!("  {name}").bold(),
    ];
    if draft {
        head.push("  DRAFT".fg(ATTENTION));
    }
    if !app.catalog().is_remote() {
        let project = app
            .launch_dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| app.launch_dir.display().to_string());
        head.push(format!("  project {project}").fg(MUTED));
    }
    if app.args.dry_run {
        head.push("  DRY RUN".fg(ATTENTION));
    }
    if app.view.replay {
        head.push("  REPLAY".fg(ATTENTION));
    }
    match app.link {
        #[cfg(feature = "remote")]
        Link::Connected if catalog.offline().is_some() => {
            head.push(format!("  offline: {}", catalog.offline().unwrap()).fg(ATTENTION));
        }
        #[cfg(feature = "remote")]
        Link::Connected if catalog.client().is_err() => head.push("  connecting".fg(MUTED)),
        #[cfg(feature = "remote")]
        Link::Connected => head.push("  connected".fg(ACCENT)),
        #[cfg(feature = "remote")]
        Link::Reconnecting => head.push("  reconnecting".fg(ATTENTION)),
        Link::Local => {}
    }
    let status = if app.loading.is_some() || app.history_loading.is_some() {
        format!("{spin} Loading")
    } else if let Some(live) = &app.live {
        let state = if app.link.reconnecting() {
            "reconnecting"
        } else if app.prompt().is_some() {
            "Waiting"
        } else {
            &app.status
        };
        format!(
            "{spin} {state}  {:.1}s",
            live.started.elapsed().as_secs_f32()
        )
    } else {
        app.status.clone()
    };
    let color = if app.prompt().is_some() || app.link.reconnecting() {
        ATTENTION
    } else if status.to_lowercase().contains("error") {
        ERROR
    } else {
        ACCENT
    };
    let mut metrics = String::new();
    if let Some(graph) = graph {
        if graph.usage.tokens() > 0 {
            metrics.push_str(&format!("{} tok   ", graph.usage.tokens()));
        }
        if let Some(cost) = graph.usage.cost {
            metrics.push_str(&format!("${cost:.4}   "));
        }
    }
    let width = usize::from(header.width);
    let status = format!("{status} ").fg(color);
    let remaining = width.saturating_sub(status.width() + 1);
    let name_width = head.iter().map(Span::width).sum::<usize>();
    if name_width + metrics.len() > remaining {
        metrics.clear();
    }
    if name_width > remaining {
        head.remove(0);
    }
    let [identity, info] = Layout::horizontal([
        Constraint::Min(0),
        Constraint::Length((status.width() + metrics.len()) as u16),
    ])
    .areas(header);
    frame.render_widget(Line::from(head), identity);
    frame.render_widget(Line::from(vec![metrics.fg(MUTED), status]), info);
}
