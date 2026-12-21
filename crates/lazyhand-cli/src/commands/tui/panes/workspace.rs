use ratatui::{prelude::*, widgets::Paragraph};

use super::super::{catalog::Catalog, theme::*};

pub(in super::super) fn draw(frame: &mut Frame, area: Rect, catalog: &Catalog) {
    let mut lines = vec![];
    let max = area.height.saturating_sub(2) as usize;
    let start = (catalog.index + 1).saturating_sub(max);
    for (i, item) in catalog.items.iter().enumerate().skip(start) {
        let label = if let Some(meta) = &item.remote {
            if meta.quarantined {
                format!("! {}", meta.id)
            } else {
                meta.id.clone()
            }
        } else if item.draft {
            format!("◇ {}", item.name)
        } else {
            item.name.clone()
        };
        let quarantined = item.remote.as_ref().is_some_and(|meta| meta.quarantined);
        let mut line = selected(label, i == catalog.index);
        if item.draft || quarantined {
            line = line.fg(ATTENTION);
        }
        lines.push(line);
    }
    frame.render_widget(
        Paragraph::new(lines).block(panel("Harnesses", BORDER)),
        area,
    );
}
