use ratatui::prelude::*;

use super::super::{
    App,
    keymap::{self, Action, Binding},
    project::display_path,
    theme::*,
};

pub(in super::super) fn draw(frame: &mut Frame, area: Rect, app: &mut App, focused: bool) {
    let catalog = app.catalog();
    let empty = catalog.items.is_empty();
    let compact = area.height < 17 || area.width < 42;
    let interactive = app.overlay.is_none() && !app.inputs.editing() && app.loading.is_none();
    let mut rows = Vec::new();
    if !compact {
        rows.push(Line::default());
    }
    let description = if catalog.unavailable {
        rows.push(
            Line::from(format!("  {} is unavailable", catalog.alias))
                .fg(ATTENTION)
                .bold(),
        );
        Some("Check the workspace path or select a different workspace.".into())
    } else if let Some((name, description)) = app.overview_label() {
        rows.push(Line::from(format!("  {name}")).fg(ACCENT).bold());
        description
    } else if empty {
        rows.push(Line::from(format!("  No workflows in {}", catalog.alias)).bold());
        Some(if app.multiple() {
            "Use a workflow from another workspace or create one. Choose where to save after reviewing the plan.".into()
        } else {
            "Describe what you want to automate. Review the plan before choosing where to save the workflow.".into()
        })
    } else {
        rows.push(Line::from("  Could not load workflow").fg(ATTENTION).bold());
        None
    };
    if !compact && let Some(description) = description {
        let description = description.split_whitespace().collect::<Vec<_>>().join(" ");
        if !description.is_empty() {
            let mut summary: String = description.chars().take(200).collect();
            if summary.len() < description.len() {
                summary.push('…');
            }
            rows.push(Line::from(format!("  {summary}")));
        }
    }

    if !compact {
        rows.push(Line::default());
    }
    if let Some(pkg) = &app.pkg {
        if app.selected_is_draft() {
            rows.push(
                Line::from("  Review and promote this draft before running it.").fg(ATTENTION),
            );
        } else {
            rows.push(field("Run in", display_path(app.project_path())));
        }
        if !compact {
            rows.push(field("Source", display_path(pkg.root.as_std_path())));
            if let Some(alias) = app.args.provider.as_ref().or(pkg
                .manifest
                .providers
                .default
                .as_ref())
            {
                rows.push(field("Model", alias.clone()));
            }
        }
    } else {
        let location = catalog.location();
        let label = if catalog.is_remote() {
            "Daemon"
        } else {
            "Location"
        };
        if !location.is_empty() {
            rows.push(field(label, location));
        }
    }

    let mut anchor = 0;
    if interactive {
        if !compact {
            rows.push(Line::default());
            rows.push(Line::from("  Actions").bold());
        }
        for (i, binding) in keymap::overview_actions(app).into_iter().enumerate() {
            let active = focused && i == app.view.overview_choice;
            if active {
                anchor = rows.len();
            }
            rows.push(action_row(
                binding,
                app.inputs.has_fields(),
                focused,
                active,
            ));
        }
    }
    if empty
        && !catalog.unavailable
        && !catalog.is_remote()
        && interactive
        && let Some(art) = crate::brand::idle_mascot(
            area.width.saturating_sub(2),
            area.height.saturating_sub(rows.len() as u16 + 8),
            app.clock.elapsed().as_millis(),
        )
    {
        rows.push(Line::default());
        rows.extend(art.lines.into_iter().map(|line| line.centered().fg(MUTED)));
    }
    let block = panel("Overview", if focused { ACCENT } else { BORDER });
    app.activity
        .scroll(false)
        .draw(frame, area, block, rows, anchor);
}

fn field(label: &str, text: String) -> Line<'static> {
    Line::from(vec![format!("  {label:<10}").fg(MUTED), text.into()])
}

fn action_row(binding: Binding, has_fields: bool, focused: bool, active: bool) -> Line<'static> {
    let label = match binding.action {
        Action::Run if has_fields => "Prepare run",
        Action::Run => "Run workflow",
        Action::Review => "Review draft",
        Action::Evolve => "Create or evolve workflow",
        Action::EditFile => "Edit workflow files",
        Action::Inspector => "Models and access",
        Action::History => "History",
        Action::Workspaces => "Browse workspaces",
        Action::Commands => "All commands",
        _ => binding.label,
    };
    if focused {
        return selected(label.into(), active);
    }
    Line::from(vec![
        format!("  {:<10}", binding.shortcut()).fg(ACCENT).bold(),
        label.into(),
    ])
}
