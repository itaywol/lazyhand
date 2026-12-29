use ratatui::prelude::*;

use super::super::{
    App,
    layout::{Focus, Regions, SPLIT_WIDTH, split_dock},
    mouse::Target,
};
use super::{Dock, GraphState, deck_rows, draw_deck, pane_focus, split_sidebar};

pub(in super::super) fn draw(
    frame: &mut Frame,
    body: Rect,
    app: &mut App,
    graph: &GraphState,
) -> bool {
    let content = split_sidebar(frame, body, app);
    let dock = Dock::for_overlay(app, graph, content.width);
    let height = dock.as_ref().map_or(0, |dock| dock.height(content.width));
    let [main, dock_area] = split_dock(content, height);
    let regions = Regions::new(
        main,
        &app.view,
        deck_rows(app, dock.as_ref()),
        graph.snapshot.is_some(),
    );
    let focus = pane_focus(app, dock.as_ref());
    if regions.activity.width > 0 {
        app.activity.draw(
            frame,
            regions.activity,
            focus == Focus::Activity,
            app.view.showing_details(),
            &mut app.mouse.hits,
        );
    }
    graph.draw(frame, regions.graph, app, focus == Focus::Graph);
    let edge = regions.activity;
    if !regions.graph.is_empty() && !edge.is_empty() {
        let border = if main.width < SPLIT_WIDTH {
            Rect::new(main.x, edge.y - 1, main.width, 2)
        } else {
            Rect::new(edge.x - 1, main.y, 2, main.height)
        };
        app.mouse.hits.add(border, Target::Split(main));
    }
    draw_deck(frame, regions.deck, app);
    dock.is_some_and(|dock| dock.draw(frame, dock_area, app))
}
