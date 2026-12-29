use ratatui::{prelude::*, widgets::Paragraph};

use super::super::{App, layout::Focus, mouse::Target, theme::*};

pub(in super::super) fn draw(frame: &mut Frame, area: Rect, app: &mut App) {
    let mut lines = vec![];
    let mut targets = vec![];
    let mut first = 0;
    let (mut skipped, mut start) = app.view.list_top;
    let max = area.height.saturating_sub(2) as usize;
    let width = area.width.saturating_sub(2) as usize;
    let mut focus = 0;
    let mut active_group: Option<(usize, usize)> = None;
    let browsing = app.view.focus == Focus::Browse
        && app.live.is_none()
        && app.overlay.is_none()
        && !app.inputs.editing();
    for (workspace, catalog) in app.catalogs.iter().enumerate() {
        if workspace > 0 && max >= 12 {
            lines.push(Line::default());
        }
        targets.resize(lines.len(), Target::Pane(Focus::Browse));
        let collapsed = app.collapsed.get(workspace).copied().unwrap_or(false);
        let selected_here = workspace == app.current;
        let group_start = lines.len();
        let mut item_focused = false;
        lines.push(header(app, workspace, collapsed, width));
        let location = catalog.location();
        if !location.is_empty() {
            let available = width.saturating_sub(3);
            let location = if catalog.is_remote() && location.chars().count() > available {
                location
                    .split_once("://")
                    .map_or(location.as_str(), |(_, host)| host)
            } else {
                &location
            };
            let path = ellipsize_middle(location, available);
            lines.push(Line::from(format!("   {path}")).fg(MUTED));
        }
        if let Some(reason) = catalog.offline() {
            lines.push(Line::from(clip(&format!("offline: {reason}"), width)).fg(ATTENTION));
        }
        targets.resize(lines.len(), Target::Workspace(workspace));
        if catalog.items.is_empty() {
            if !collapsed || selected_here {
                let label = if catalog.unavailable {
                    "Unavailable"
                } else if catalog.connecting() {
                    "Connecting…"
                } else {
                    "No workflows"
                };
                let mut row = selected(clip(label, width.saturating_sub(3)), selected_here);
                if !selected_here {
                    row = row.fg(if catalog.unavailable {
                        ATTENTION
                    } else {
                        MUTED
                    });
                }
                lines.push(row);
                targets.push(Target::Workflow(first));
            }
        } else {
            let header_rows = lines.len() - group_start;
            let skip = if selected_here && !collapsed && max > header_rows {
                let room = max - header_rows;
                let last = catalog.items.len().saturating_sub(room);
                let low = (catalog.index + 1).saturating_sub(room);
                skipped = skipped.clamp(low, catalog.index.min(last).max(low));
                skipped
            } else {
                0
            };
            for (i, item) in catalog.items.iter().enumerate().skip(skip) {
                let active = selected_here && i == catalog.index;
                if collapsed && !active {
                    continue;
                }
                if active {
                    focus = lines.len();
                    item_focused = true;
                }
                let quarantined = item.remote.as_ref().is_some_and(|meta| meta.quarantined);
                let label = if quarantined {
                    format!("! {}", item.name)
                } else if item.draft {
                    format!("◇ {}", item.name)
                } else {
                    item.name.clone()
                };
                let mut line = selected(clip(&label, width.saturating_sub(3)), active);
                if item.draft || quarantined {
                    line = line.fg(ATTENTION);
                }
                lines.push(line);
                targets.push(Target::Workflow(first + i));
            }
        }
        first += catalog.items.len().max(1);
        if selected_here {
            let group_end = lines.len().saturating_sub(1);
            if !item_focused {
                focus = group_end;
            }
            active_group = Some((group_start, group_end));
        }
    }
    let (high, end) = match active_group {
        Some((group_start, group_end)) if max > 0 && group_end + 1 - group_start <= max => {
            (group_start, group_end)
        }
        _ => (focus, focus),
    };
    let low = (end + 1).saturating_sub(max);
    start = start.clamp(low, high.min(lines.len().saturating_sub(max)).max(low));
    app.view.list_top = (skipped, start);
    let mut block = panel("Workspaces", browsing);
    if browsing && width >= 22 {
        block = block.title_bottom(Line::from(" ←→ fold · w list ").fg(MUTED));
    }
    let inner = block.inner(area);
    if app.live.is_none() && !app.view.replay {
        app.mouse.hits.add(area, Target::Pane(Focus::Browse));
        for (row, target) in inner.rows().zip(targets.into_iter().skip(start)) {
            app.mouse.hits.add(row, target);
        }
    }
    frame.render_widget(
        Paragraph::new(lines.split_off(start.min(lines.len()))).block(block),
        area,
    );
    fill_selected(frame.buffer_mut(), inner);
}

fn header(app: &App, workspace: usize, collapsed: bool, width: usize) -> Line<'static> {
    let catalog = &app.catalogs[workspace];
    let fold = if collapsed { "▸" } else { "▾" };
    let (glyph, badge) = if catalog.is_remote() {
        ("☁", "remote")
    } else if catalog.is_folder() {
        ("○", "folder")
    } else {
        ("●", "local")
    };
    let mut text = format!("{fold} {glyph} {} {badge}", catalog.alias);
    if let Some(state) = connection(app, workspace) {
        text.push(' ');
        text.push_str(state);
    }
    let mut line = Line::from(clip(&text, width));
    if catalog.offline().is_some()
        || connection(app, workspace).is_some_and(|state| state != "connecting")
    {
        line = line.bold().fg(ATTENTION);
    } else if workspace == app.current {
        line = line.bold().fg(ACCENT);
    } else if catalog.is_folder() {
        line = line.fg(MUTED);
    } else {
        line = line.bold();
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

fn ellipsize_middle(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= width {
        return text.to_owned();
    }
    if width == 1 {
        return "…".into();
    }
    if let Some((prefix, rest)) = text.split_once(['/', '\\']) {
        let start = format!("{prefix}/…");
        if let Some((index, _)) = rest
            .match_indices(['/', '\\'])
            .find(|(index, _)| start.chars().count() + rest[*index..].chars().count() <= width)
        {
            return format!("{start}{}", &rest[index..]);
        }
    }
    let avail = width - 1;
    let head = if avail == 1 { 0 } else { (avail / 3).max(1) };
    let tail = avail - head;
    let mut out = String::with_capacity(text.len());
    out.extend(&chars[..head]);
    out.push('…');
    out.extend(&chars[chars.len() - tail..]);
    out
}
