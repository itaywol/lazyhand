use super::{
    App,
    keymap::{self, Action},
    layout::{Focus, Regions},
    panes,
    theme::*,
};
use lazyhand_telemetry::GraphSnapshot;
use ratatui::prelude::*;
use ratatui::widgets::{Paragraph, Wrap};

pub(super) fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    let spin = SPINNER[(app.clock.elapsed().as_millis() / 90) as usize % SPINNER.len()];
    let mut footer = hints(app, area.width, false);
    let width = app
        .view
        .content_width(area.width, app.catalog.workspace.is_some());
    let sheet = app
        .prompt
        .as_ref()
        .map(|p| p.sheet(width))
        .or_else(|| app.picker.as_ref().map(|p| p.sheet(&app.catalog, width)));
    let dock_height = if let Some(sheet) = &sheet {
        sheet.desired_height(width)
    } else if app.doc.is_some() || app.view.replay || app.live.is_some() || app.pkg.is_none() {
        0
    } else {
        app.inputs.desired_height()
    };
    let regions = Regions::new(
        area,
        &app.view,
        width,
        footer.line_count(area.width).clamp(1, 3) as u16,
        dock_height,
    );
    let graph = app.workflow.snapshot();
    header(frame, app, &regions, graph.as_ref(), spin);
    if let Some(sidebar) = regions.sidebar {
        panes::sidebar(frame, sidebar, &app.catalog);
    }
    let focus = if sheet.is_some() || app.inputs.editing() {
        Focus::Browse
    } else {
        app.view.focus
    };
    if let Some(doc) = &mut app.doc {
        doc.draw(frame, regions.main);
    } else {
        if regions.activity.width > 0 {
            app.activity.draw(
                frame,
                regions.activity,
                app.pkg.as_ref(),
                focus == Focus::Activity,
            );
        }
        if regions.workflow.width > 0 {
            app.workflow.draw(
                frame,
                regions.workflow,
                graph.as_ref(),
                spin,
                focus == Focus::Workflow,
            );
        }
    }
    if let Some(sheet) = sheet {
        let mut auto = panes::Viewport::default();
        let scroll = app.prompt.as_mut().map_or(&mut auto, |p| &mut p.scroll);
        sheet.draw(frame, regions.dock, scroll);
        if scroll.scrollable() && app.prompt.is_some() {
            footer = hints(app, area.width, true);
        }
    } else if regions.dock.height > 0
        && let Some(pkg) = &app.pkg
    {
        app.inputs.draw(frame, regions.dock, pkg);
    }
    frame.render_widget(footer, regions.hints);
}

fn hints(app: &App, width: u16, prompt_scrollable: bool) -> Paragraph<'static> {
    if !app.notice.is_empty() {
        return Paragraph::new(app.notice.clone())
            .fg(ATTENTION)
            .wrap(Wrap { trim: false });
    }
    let prompt = app.prompt.is_some();
    let mut line = Line::default();
    if app.live.is_some() && !prompt {
        line.spans.push(" ^C cancel  ".fg(ATTENTION));
    }
    for binding in keymap::bindings(app) {
        if prompt && !prompt_scrollable && matches!(binding.action, Action::Page(_)) {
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
            break;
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
    let bar = regions.status;

    let current = app.catalog.selected().ok();
    let name = current.map_or("No harness", |item| &item.name);
    let draft = current.is_some_and(|i| i.draft);
    let mut head = vec![
        " lazyhand ".bold().fg(ON_ACCENT).bg(ACCENT),
        format!("  {name}").bold(),
    ];
    if draft {
        head.push("  DRAFT".fg(ATTENTION));
    }
    if app.args.dry_run {
        head.push("  DRY RUN".fg(ATTENTION));
    }
    if app.view.replay {
        head.push("  REPLAY".fg(ATTENTION));
    }
    let context = format!(
        "   {}   ·   v{}",
        app.catalog.root.display(),
        env!("CARGO_PKG_VERSION")
    );
    if head.iter().map(Span::width).sum::<usize>() + Line::from(context.as_str()).width()
        <= header.width.into()
    {
        head.push(context.fg(MUTED));
    }
    frame.render_widget(Line::from(head), header);
    let status = if app.loading.is_some() {
        format!("{spin} Loading")
    } else if let Some(live) = &app.live {
        let state = app
            .prompt
            .as_ref()
            .map_or(app.status.as_str(), |p| p.title());
        format!(
            "{spin} {state}  {:.1}s",
            live.started.elapsed().as_secs_f32()
        )
    } else {
        app.status.clone()
    };
    let usage = graph
        .map(|g| {
            let cost = g.usage.cost.map_or("—".into(), |c| format!("${c:.4}"));
            format!("  ·  {} tok  ·  {cost}", g.usage.tokens())
        })
        .unwrap_or_default();
    frame.render_widget(
        Line::from(vec![
            format!(" {status}").fg(if app.prompt.is_some() {
                ATTENTION
            } else if status.to_lowercase().contains("error") {
                ERROR
            } else {
                ACCENT
            }),
            usage.fg(MUTED),
            format!("  ·  {}", app.provider).fg(MUTED),
        ]),
        bar,
    );
}
