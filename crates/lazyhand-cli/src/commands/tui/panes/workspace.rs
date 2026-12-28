use ratatui::{prelude::*, widgets::Paragraph};

use super::super::{App, theme::*};

pub(in super::super) fn draw(frame: &mut Frame, area: Rect, app: &App) {
    let mut lines = vec![];
    let max = area.height.saturating_sub(2) as usize;
    let width = area.width.saturating_sub(2) as usize;
    let mut focus = 0;
    for (workspace, catalog) in app.catalogs.iter().enumerate() {
        let collapsed = app.collapsed.get(workspace).copied().unwrap_or(false);
        let selected_here = workspace == app.current;
        lines.push(header(app, workspace, collapsed, width));
        if let Some(reason) = catalog.offline() {
            lines.push(Line::from(clip(&format!("offline: {reason}"), width)).fg(ATTENTION));
        }
        if catalog.unavailable {
            if !collapsed {
                lines.push(Line::from(clip("unavailable", width)).fg(ATTENTION));
            }
            continue;
        }
        if catalog.items.is_empty() {
            if !collapsed {
                lines.push(Line::from(clip(empty_hint(catalog.is_remote()), width)).fg(MUTED));
            }
            continue;
        }
        for (i, item) in catalog.items.iter().enumerate() {
            let active = selected_here && i == catalog.index;
            if collapsed && !active {
                continue;
            }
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
        Paragraph::new(lines.split_off(start.min(lines.len()))).block(panel("Workspaces", BORDER)),
        area,
    );
}

fn header(app: &App, workspace: usize, collapsed: bool, width: usize) -> Line<'static> {
    let catalog = &app.catalogs[workspace];
    let fold = if collapsed { "▸" } else { "▾" };
    let (glyph, badge) = if catalog.is_remote() {
        ("☁", "remote")
    } else {
        ("●", "local")
    };
    let mut text = format!("{fold}{glyph} {} {badge}", catalog.alias);
    if let Some(state) = connection(app, workspace) {
        text.push(' ');
        text.push_str(state);
    }
    let mut line = Line::from(clip(&text, width)).bold();
    if catalog.offline().is_some()
        || connection(app, workspace).is_some_and(|state| state != "connecting")
    {
        line = line.fg(ATTENTION);
    } else if workspace == app.current {
        line = line.fg(ACCENT);
    }
    line
}

fn connection(app: &App, workspace: usize) -> Option<&'static str> {
    let catalog = &app.catalogs[workspace];
    if !catalog.is_remote() {
        return None;
    }
    if catalog.offline().is_some() {
        return Some("offline");
    }
    if workspace == app.current && app.link.reconnecting() {
        return Some("reconnecting");
    }
    if catalog.connecting() {
        return Some("connecting");
    }
    None
}

fn empty_hint(remote: bool) -> &'static str {
    if remote {
        "add workflow on daemon"
    } else {
        "evolve / Ctrl+P to create"
    }
}

fn clip(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if text.chars().count() <= width {
        return text.to_owned();
    }
    let mut clipped: String = text.chars().take(width.saturating_sub(1)).collect();
    clipped.push('…');
    clipped
}
