use ratatui::prelude::*;

use super::super::{
    App,
    layout::{Focus, HomeRegions, split_dock},
    panes::Overview,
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
    let focus = pane_focus(app, dock.as_ref());
    let card = Overview::new(app, content.width, focus == Focus::Activity);
    let regions = HomeRegions::new(
        main,
        content.height,
        &app.view,
        card.rows(),
        deck_rows(app, dock.as_ref()),
        graph.snapshot.is_some(),
    );
    if regions.card.width > 0 {
        card.draw(frame, regions.card, app);
    }
    graph.draw(frame, regions.graph, app, focus == Focus::Graph);
    draw_deck(frame, regions.deck, app);
    dock.is_some_and(|dock| dock.draw(frame, dock_area, app))
}
