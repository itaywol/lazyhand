use super::{
    App,
    app::Overlay,
    chrome,
    layout::Screen,
    screens::{GraphState, home, launch, run},
    theme::*,
};
use ratatui::prelude::*;
use ratatui::widgets::{Paragraph, Wrap};

pub(super) fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    app.mouse.hits.clear();
    let spin = if app.graph.frozen() {
        '○'
    } else {
        SPINNER[(app.clock.elapsed().as_millis() / 90) as usize % SPINNER.len()]
    };
    let snapshot = app.graph.snapshot();
    let graph = GraphState {
        snapshot: snapshot.as_ref(),
        spin,
    };
    let consent = app
        .prompt()
        .is_some_and(|prompt| prompt.project_access().is_some());
    let mut footer = chrome::hints(app, area.width, consent);
    let notice = Paragraph::new(app.notice.as_str())
        .fg(ATTENTION)
        .wrap(Wrap { trim: false });
    let notice_rows = if !app.notice.is_empty() && area.height >= 10 && !consent {
        notice.line_count(area.width.saturating_sub(2)).min(2) as u16
    } else {
        0
    };
    let footer_rows = footer.line_count(area.width).clamp(1, 3) as u16;
    let [header, body, bottom] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(footer_rows + notice_rows),
    ])
    .areas(area);
    let [status_line, keys] =
        Layout::vertical([Constraint::Length(notice_rows), Constraint::Min(1)]).areas(bottom);
    if notice_rows > 0 {
        frame.render_widget(notice, status_line.inner(Margin::new(1, 0)));
    }
    chrome::header(frame, header, app, graph.snapshot, spin);
    let scrollable = match &mut app.overlay {
        Some(Overlay::Prompt(prompt)) if prompt.plan_expanded() => {
            prompt.draw_plan(frame, body, &mut app.mouse.hits);
            false
        }
        Some(Overlay::Document(doc)) => {
            doc.draw(frame, body, &mut app.mouse.hits);
            false
        }
        _ => match app.screen() {
            Screen::Home => home::draw(frame, body, app, &graph),
            Screen::Launch => launch::draw(frame, body, app, &graph),
            Screen::Run => run::draw(frame, body, app, &graph),
        },
    };
    if scrollable != consent {
        footer = chrome::hints(app, area.width, scrollable);
    }
    frame.render_widget(footer, keys);
}
