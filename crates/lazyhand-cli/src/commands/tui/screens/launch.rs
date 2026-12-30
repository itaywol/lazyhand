use ratatui::prelude::*;
use ratatui::widgets::{Paragraph, Wrap};

use super::super::{
    App,
    app::Overlay,
    layout::{MIN_PANE_ROWS, MIN_SIDE_ROWS, split_activity, split_dock, stack_launch},
    modals::Form,
    mouse::Target,
    theme::*,
};
use super::{Dock, GraphState, split_sidebar};

const AUTHORING_TITLE: &str = "Create or evolve workflow";

pub(in super::super) fn draw(
    frame: &mut Frame,
    body: Rect,
    app: &mut App,
    graph: &GraphState,
) -> bool {
    let content = split_sidebar(frame, body, app);
    if app.prompt().is_some_and(|p| p.project_access().is_some()) {
        return draw_consent(frame, content, app);
    }
    let dock = if app.form().is_some_and(Form::is_evolve) {
        None
    } else {
        Dock::for_overlay(app, graph, content.width)
    };
    let height = dock.as_ref().map_or(0, |dock| dock.height(content.width));
    let [main, dock_area] = split_dock(content, height);
    let scrollable = draw_form(frame, main, app, graph);
    match dock {
        Some(dock) => dock.draw(frame, dock_area, app),
        None => scrollable,
    }
}

fn draw_form(frame: &mut Frame, main: Rect, app: &mut App, graph: &GraphState) -> bool {
    let form = app.form().filter(|form| form.is_evolve());
    let authoring = app.live.as_ref().is_some_and(|live| live.authoring);
    let preview = form.is_none() && !authoring && app.inputs.has_preview();
    let has_side = authoring || preview || graph.snapshot.is_some();
    let rows = form.map_or_else(
        || app.inputs.desired_height(main.width),
        |form| form.sheet(main.width).desired_height(main.width),
    );
    let none = Rect::default();
    let reported = app.activity.has_run();
    let [lead, side] = if has_side || reported {
        app.view.split_launch(main, rows)
    } else {
        [main, none]
    };
    let [side, strip] = if reported {
        split_activity(side, MIN_PANE_ROWS)
            .filter(|_| has_side)
            .unwrap_or([none, side])
    } else {
        [side, none]
    };
    if !strip.is_empty() {
        app.activity
            .draw(frame, strip, false, false, &mut app.mouse.hits);
    }
    if !side.is_empty() {
        if authoring {
            let waiting = Paragraph::new(" Reading access settings…").fg(MUTED);
            frame.render_widget(waiting.block(panel("Access and models", false)), side);
        } else if preview {
            app.inputs.draw_preview(frame, side);
        } else {
            graph.draw(frame, side, app, false);
        }
    }
    let scrollable = draw_lead(frame, lead, app, graph.spin);
    if preview {
        app.mouse.hits.add(side, Target::Preview);
    }
    scrollable
}

fn draw_lead(frame: &mut Frame, area: Rect, app: &mut App, spin: char) -> bool {
    if let Some(Overlay::Form(form)) = &mut app.overlay
        && form.is_evolve()
    {
        form.sheet(area.width)
            .draw(frame, area, &mut form.scroll, &mut app.mouse.hits);
        return false;
    }
    let focused = app.overlay.is_none();
    let title = match app.catalog().selected() {
        Ok(item) => format!("Run {}", item.name),
        Err(_) => "Run".into(),
    };
    let Some(live) = &app.live else {
        app.inputs
            .draw(frame, area, &title, focused, &mut app.mouse.hits);
        return app.inputs.scrollable();
    };
    let title = if live.authoring {
        AUTHORING_TITLE.into()
    } else {
        title
    };
    let state = if live.cancel.is_cancelled() {
        "Cancelling"
    } else {
        "Checking project access"
    };
    let target = app.project_path().display().to_string();
    let rows = vec![
        Line::from(format!(" {spin} {state}")).fg(ACCENT).bold(),
        access_field("Run in", target, true),
        Line::default(),
        Line::from(" Nothing runs until access is confirmed.").fg(MUTED),
    ];
    let waiting = Paragraph::new(rows).wrap(Wrap { trim: false });
    frame.render_widget(waiting.block(panel(title, focused)), area);
    false
}

fn draw_consent(frame: &mut Frame, main: Rect, app: &mut App) -> bool {
    let Some(prompt) = app.prompt() else {
        return false;
    };
    let rows = (prompt.decision_rows(main.width) + 1).max(app.inputs.desired_height(main.width));
    let split = [app.view.split_launch(main, rows), stack_launch(main, rows)]
        .into_iter()
        .find(|[lead, side]| {
            prompt.decision_rows(lead.width) <= lead.height && side.height >= MIN_SIDE_ROWS
        });
    let split = split.map(|[lead, side]| {
        if app.activity.has_run()
            && let Some([rest, strip]) = split_activity(side, MIN_SIDE_ROWS)
        {
            app.activity
                .draw(frame, strip, false, false, &mut app.mouse.hits);
            [lead, rest]
        } else {
            [lead, side]
        }
    });
    let Some(Overlay::Prompt(prompt)) = &mut app.overlay else {
        return false;
    };
    let hits = &mut app.mouse.hits;
    if let Some([lead, side]) = split {
        prompt.draw_decision(frame, lead, false, hits);
        prompt.draw_details(frame, side, hits);
    } else {
        prompt.draw_decision(frame, main, true, hits);
    }
    prompt.scroll.scrollable()
}
