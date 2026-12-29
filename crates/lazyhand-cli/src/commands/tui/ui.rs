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
    let graph = app.graph.snapshot();
    let access = app.prompt().and_then(|prompt| prompt.project_access());
    let plan = app.prompt().is_some_and(|prompt| prompt.plan.is_some());
    let expanded = app.prompt().is_some_and(|prompt| prompt.plan_expanded());
    let mut footer = hints(app, area.width, access.is_some());
    let width = app.view.content_width(
        area.width,
        (app.multiple() || app.catalog().shows_sidebar()) && app.doc().is_none(),
        app.live.is_some()
            && access.is_none_or(|review| {
                !app.catalog()
                    .selected()
                    .is_ok_and(|item| item.dir == review.source)
            }),
    );
    let inspecting = matches!(app.overlay, Some(super::app::Overlay::Node(_)));
    let sheet = app
        .prompt()
        .filter(|p| p.project_access().is_none() && p.plan.is_none())
        .map(|p| p.sheet(width))
        .or_else(|| app.form().map(|form| form.sheet(width)))
        .or_else(|| app.picker().map(|p| p.sheet(app, width)))
        .or_else(|| {
            inspecting
                .then(|| graph.as_ref().and_then(|g| app.graph.sheet(g)))
                .flatten()
        });
    let dock_height = if plan {
        if expanded { 0 } else { 14 }
    } else if let Some(sheet) = &sheet {
        sheet.desired_height(width)
    } else if app.inputs.editing() {
        app.inputs.desired_height(width)
    } else {
        0
    };
    let hint_rows = if !plan
        && dock_height == 0
        && app.live.is_none()
        && !app.hints.is_empty()
        && app.doc().is_none()
    {
        1 + app.hints.len().min(3) as u16 * 3
    } else {
        0
    };
    let preview = app.inputs.editing() && app.inputs.has_preview();
    let keep_activity = preview && app.activity.has_run();
    let hide_graph =
        preview && !keep_activity && (width < super::layout::SPLIT_WIDTH || app.view.zoom);
    let notice = Paragraph::new(app.notice.as_str())
        .fg(ATTENTION)
        .wrap(Wrap { trim: false });
    let notice_rows = if !app.notice.is_empty() && area.height >= 10 && access.is_none() {
        notice.line_count(area.width).min(2) as u16
    } else {
        0
    };
    let regions = Regions::new(
        area,
        &app.view,
        if expanded { area.width } else { width },
        footer.line_count(area.width).clamp(1, 3) as u16 + notice_rows,
        dock_height,
        hint_rows,
        !hide_graph && (graph.is_some() || keep_activity),
    );
    let [status_line, keys] =
        Layout::vertical([Constraint::Length(notice_rows), Constraint::Min(1)])
            .areas(regions.hints);
    if notice_rows > 0 {
        frame.render_widget(notice, status_line);
    }
    header(frame, app, &regions, graph.as_ref(), spin);
    if expanded && let Some(prompt) = app.prompt_mut() {
        prompt.draw_plan(frame, regions.main);
        frame.render_widget(footer, keys);
        return;
    }
    if let Some(sidebar) = regions.sidebar {
        panes::sidebar(frame, sidebar, app);
    }
    if let Some(prompt) = app.prompt_mut().filter(|p| p.project_access().is_some()) {
        prompt.draw_access(frame, regions.main);
        if !prompt.scroll.scrollable() {
            footer = hints(app, area.width, false);
        }
        frame.render_widget(footer, keys);
        return;
    }
    let focus = if sheet.is_some() || app.inputs.editing() {
        Focus::Browse
    } else {
        app.view.active_focus(app.live.is_some())
    };
    if let Some(doc) = app.doc_mut() {
        doc.draw(frame, regions.main);
    } else {
        if preview && !keep_activity {
            app.inputs.draw_preview(frame, regions.activity);
        } else if regions.activity.width > 0
            && app.live.is_none()
            && !app.activity.has_run()
            && !app.view.replay
        {
            panes::overview(frame, regions.activity, app, focus == Focus::Activity);
        } else if regions.activity.width > 0 {
            app.activity.draw(
                frame,
                regions.activity,
                focus == Focus::Activity,
                app.view.showing_details(),
            );
        }
        if keep_activity && regions.graph.width > 0 {
            app.inputs.draw_preview(frame, regions.graph);
        } else if regions.graph.width > 0 {
            app.graph.draw(
                frame,
                regions.graph,
                graph.as_ref(),
                spin,
                focus == Focus::Graph || inspecting,
            );
        }
    }
    if plan && let Some(prompt) = app.prompt_mut() {
        prompt.draw_plan(frame, regions.dock);
    } else if let Some(sheet) = sheet {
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
        if app.inputs.scrollable() {
            footer = hints(app, area.width, true);
        }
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
    frame.render_widget(footer, keys);
}

fn hints(app: &App, width: u16, prompt_scrollable: bool) -> Paragraph<'static> {
    let interrupt = app.live.as_ref().map(|live| {
        if live.owned {
            " ^C cancel run  "
        } else {
            " ^C leave  "
        }
        .fg(ATTENTION)
    });
    if app.prompt().is_some_and(|p| p.project_access().is_some()) {
        let mut keys = vec![
            " ↑↓ ".fg(ATTENTION).bold(),
            "choose ".fg(MUTED),
            " Enter ".fg(ATTENTION).bold(),
            "confirm ".fg(MUTED),
            " Esc ".fg(ATTENTION).bold(),
            "cancel ".fg(MUTED),
        ];
        if prompt_scrollable {
            keys.push(" PgUp/PgDn ".fg(ATTENTION).bold());
            if width >= 55 {
                keys.push("scroll".fg(MUTED));
            }
        }
        return Paragraph::new(Line::from(keys)).wrap(Wrap { trim: false });
    }
    if app
        .prompt()
        .is_some_and(|p| p.accepts_text() && p.plan.is_none())
    {
        let mut keys = vec![
            " Ctrl+S / Ctrl+Enter ".fg(ATTENTION).bold(),
            "submit ".fg(MUTED),
            " Enter ".fg(ATTENTION).bold(),
            "newline ".fg(MUTED),
            " Esc ".fg(ATTENTION).bold(),
            "cancel".fg(MUTED),
        ];
        keys.extend(interrupt);
        if prompt_scrollable && width >= 88 {
            keys.push("  PgUp/PgDn ".fg(ATTENTION).bold());
            keys.push("scroll".fg(MUTED));
        }
        return Paragraph::new(Line::from(keys)).wrap(Wrap { trim: false });
    }
    if app.inputs.editing() && app.overlay.is_none() {
        let submit = if app.inputs.last() { "run" } else { "next" };
        let mut keys = vec![
            " Ctrl+S ".fg(ATTENTION).bold(),
            submit.fg(MUTED),
            "  Tab ".fg(ATTENTION).bold(),
            "field".fg(MUTED),
            "  Esc ".fg(ATTENTION).bold(),
            "back".fg(MUTED),
        ];
        if app.inputs.has_preview() {
            keys.push("  PgUp/PgDn ".fg(ATTENTION).bold());
            keys.push("access".fg(MUTED));
        } else if prompt_scrollable {
            keys.push("  PgUp/PgDn ".fg(ATTENTION).bold());
            keys.push("scroll".fg(MUTED));
        }
        keys.push("  Enter ".fg(ATTENTION).bold());
        keys.push("newline".fg(MUTED));
        return Paragraph::new(Line::from(keys)).wrap(Wrap { trim: false });
    }
    let prompt = app.prompt().is_some()
        || app.form().is_some()
        || app.inputs.editing()
        || app
            .picker()
            .is_some_and(|picker| matches!(picker.menu, super::modals::Menu::Confirm { .. }));
    let mut line = Line::default();
    if let Some(plan) = app.prompt().and_then(|prompt| prompt.plan.as_ref())
        && !plan.editing()
        && !plan.discarding()
    {
        line.spans.push(" ↑↓ ".fg(ATTENTION).bold());
        line.spans.push("line  ".fg(MUTED));
        if width >= 92 {
            line.spans.push(" PgUp/PgDn ".fg(ATTENTION).bold());
            line.spans.push("scroll  ".fg(MUTED));
        }
    }
    if let Some(interrupt) = interrupt {
        line.spans.push(interrupt);
    } else if app.overlay.is_none() && !app.inputs.editing() && !app.view.replay {
        let movement = match app.view.focus {
            Focus::Activity if !app.activity.has_run() => Some("choose"),
            Focus::Browse if app.browse_count() > 1 => Some("browse"),
            _ => None,
        };
        if let Some(label) = movement {
            line.spans.push(" ↑↓ ".fg(ACCENT).bold());
            line.spans.push(format!("{label}  ").fg(MUTED));
        }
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
    let access = app.prompt().and_then(|prompt| prompt.project_access());
    let active_workflow = graph.filter(|graph| {
        !catalog.is_remote() && current.is_none_or(|item| item.name != graph.workflow)
    });
    let name = match (current, access, active_workflow) {
        (item, Some(review), _) if item.is_none_or(|item| item.dir != review.source) => {
            review.workflow.clone()
        }
        (_, _, Some(graph)) => graph.workflow.clone(),
        (Some(item), _, _) if app.multiple() => format!("{} / {}", catalog.alias, item.name),
        (Some(item), _, _) => item.name.clone(),
        (None, _, _) => catalog.alias.clone(),
    };
    let draft = access.is_none() && active_workflow.is_none() && current.is_some_and(|i| i.draft);
    let mut head = vec![
        " lazyhand ".bold().fg(ON_ACCENT).bg(ACCENT),
        format!("  {name}").bold(),
    ];
    if draft {
        head.push("  DRAFT".fg(ATTENTION));
    }
    if !catalog.is_remote() {
        let project = super::project::display_path(app.project_path());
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
    let status = if let Some(prompt) = app.prompt() {
        format!(" ! {}", prompt.title())
    } else if app.loading.is_some() || app.history_loading.is_some() {
        format!("{spin} Loading")
    } else if let Some(live) = &app.live {
        let state = if app.link.reconnecting() {
            "reconnecting"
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
    let color =
        if app.prompt().is_some() || app.link.reconnecting() || app.status == "Check details" {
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
