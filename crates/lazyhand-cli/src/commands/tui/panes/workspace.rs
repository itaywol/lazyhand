use ratatui::{prelude::*, widgets::Paragraph};

use super::super::{App, theme::*};

pub(in super::super) fn draw(frame: &mut Frame, area: Rect, app: &App) {
    let mut lines = vec![];
    let max = area.height.saturating_sub(2) as usize;
    let mut focus = 0;
    for (workspace, catalog) in app.catalogs.iter().enumerate() {
        if app.multiple() {
            let kind = if catalog.is_remote() {
                "remote"
            } else {
                "local"
            };
            lines.push(Line::from(format!("{kind} {}", catalog.alias)).bold());
        }
        if let Some(reason) = catalog.offline() {
            lines.push(Line::from(format!("offline: {reason}")).fg(ATTENTION));
        }
        for (i, item) in catalog.items.iter().enumerate() {
            let active = workspace == app.current && i == catalog.index;
            if active {
                focus = lines.len();
            }
            let quarantined = item.remote.as_ref().is_some_and(|meta| meta.quarantined);
            let label = if quarantined {
                format!("! {}", item.name)
            } else if item.draft {
                format!("◇ {}", item.name)
            } else {
                item.name.clone()
            };
            let mut line = selected(label, active);
            if item.draft || quarantined {
                line = line.fg(ATTENTION);
            }
            lines.push(line);
        }
    }
    let start = (focus + 1).saturating_sub(max);
    frame.render_widget(
        Paragraph::new(lines.split_off(start.min(lines.len()))).block(panel("Workflows", BORDER)),
        area,
    );
}
