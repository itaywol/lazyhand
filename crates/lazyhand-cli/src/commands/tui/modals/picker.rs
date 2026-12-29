use std::path::PathBuf;

use ratatui::prelude::*;

use super::super::{
    App, catalog::Run, editor::Editor, keymap::Action, mouse::Target, next, panes::Viewport,
    project::display_path, theme::*,
};
use super::Sheet;

pub(in super::super) struct PaletteEntry {
    pub shortcut: String,
    pub name: String,
    pub label: String,
    pub action: Action,
}

pub(in super::super) enum Menu {
    Commands(Vec<PaletteEntry>),
    Workspaces,
    Edit(Vec<(String, PathBuf)>),
    Actions(Vec<usize>),
    Inputs {
        runner: usize,
        names: Vec<String>,
    },
    Runs(Vec<Run>),
    RunHistory {
        run: Run,
    },
    ResumeSteps {
        run: Run,
        steps: Vec<String>,
        drifted: bool,
    },
    ResumeMap {
        run: Run,
        from_step: String,
        historic: Vec<String>,
        current: Vec<String>,
        mapped: Vec<(String, String)>,
    },
    ResumeTarget {
        run: Run,
        from_step: String,
        historic_step: String,
        current: Vec<String>,
        mapped: Vec<(String, String)>,
        remaining: Vec<String>,
    },
    Drafts {
        promote: bool,
        drafts: Vec<usize>,
    },
    Confirm {
        promote: bool,
    },
    RunPromoted,
}

pub(in super::super) struct Picker {
    pub menu: Menu,
    pub choice: usize,
    pub scroll: Viewport,
    query: Editor,
}

fn history_actions(run: &Run) -> &'static [&'static str] {
    if let Some(author) = &run.authoring {
        if author.paused_plan.is_some() {
            &["Replay this run", "Retry authoring…", "Continue planning…"]
        } else {
            &["Replay this run", "Retry authoring…"]
        }
    } else {
        &[
            "Replay this run",
            "Re-run with recorded inputs",
            "Edit inputs, then run",
            "Resume from step...",
        ]
    }
}

fn choices(count: usize) -> Vec<Option<Target>> {
    (0..count).map(|i| Some(Target::Choice(i))).collect()
}

impl Picker {
    pub fn new(menu: Menu) -> Self {
        Self {
            menu,
            choice: 0,
            scroll: Viewport::default(),
            query: Editor::default(),
        }
    }

    fn matches(&self) -> impl Iterator<Item = &PaletteEntry> {
        let commands = match &self.menu {
            Menu::Commands(items) => items.as_slice(),
            _ => &[],
        };
        let query = self.query.as_str().to_lowercase();
        commands.iter().filter(move |entry| {
            entry.label.to_lowercase().contains(&query)
                || entry.name.to_lowercase().contains(&query)
        })
    }

    pub fn command(&self) -> Option<Action> {
        self.matches().nth(self.choice).map(|entry| entry.action)
    }

    pub fn pick(&mut self, choice: usize) -> bool {
        self.scroll.hold();
        std::mem::replace(&mut self.choice, choice) == choice
    }

    pub fn navigate(&mut self, action: Action, browse_count: usize) {
        let len = match &self.menu {
            Menu::Commands(_) => self.matches().count(),
            Menu::Workspaces => browse_count,
            Menu::Edit(files) => files.len(),
            Menu::Actions(items) | Menu::Drafts { drafts: items, .. } => items.len(),
            Menu::Inputs { names, .. } => names.len(),
            Menu::Runs(runs) => runs.len(),
            Menu::RunHistory { run } => history_actions(run).len(),
            Menu::ResumeSteps { steps, .. } => steps.len(),
            Menu::ResumeMap { historic, .. } => historic.len(),
            Menu::ResumeTarget { current, .. } => current.len(),
            Menu::Confirm { .. } => 0,
            Menu::RunPromoted => 2,
        };
        match action {
            Action::Next | Action::Previous => {
                self.choice = next(self.choice, len, action == Action::Next);
                self.scroll.follow();
            }
            Action::Line(delta) => self.scroll.lines(delta),
            Action::Edit(edit) if matches!(self.menu, Menu::Commands(_)) => {
                self.query.edit(edit);
                self.choice = 0;
                self.scroll.follow();
            }
            _ => {}
        }
    }

    pub fn sheet(&self, app: &App, width: u16) -> Sheet {
        let catalog = app.catalog();
        let (title, items): (String, Vec<String>) = match &self.menu {
            Menu::Commands(_) => {
                let query = self.query.display(false, true, width.saturating_sub(18));
                (
                    format!("Commands  /  {query}"),
                    self.matches()
                        .map(|entry| {
                            if entry.name.is_empty() {
                                format!("{:9} │ {}", entry.shortcut, entry.label)
                            } else {
                                format!("{:9} │ {:16} {}", entry.shortcut, entry.name, entry.label)
                            }
                        })
                        .collect(),
                )
            }
            Menu::Workspaces => return self.workspace_sheet(app),
            Menu::Edit(files) => (
                "Edit".into(),
                files.iter().map(|(label, _)| label.clone()).collect(),
            ),
            Menu::Actions(indices) => (
                "Run another workflow on this target".into(),
                indices
                    .iter()
                    .map(|i| {
                        let item = &catalog.items[*i];
                        format!("{}{}", if item.draft { "◇ " } else { "" }, item.name)
                    })
                    .collect(),
            ),
            Menu::Inputs { runner, names } => (
                catalog.items[*runner].name.clone(),
                names.iter().map(|s| format!("Target input: {s}")).collect(),
            ),
            Menu::Runs(runs) => (
                "Run history".into(),
                runs.iter().map(|r| r.label.clone()).collect(),
            ),
            Menu::RunHistory { run } => (
                run.label.clone(),
                history_actions(run)
                    .iter()
                    .map(|item| (*item).to_owned())
                    .collect(),
            ),
            Menu::ResumeSteps { steps, drifted, .. } => (
                if *drifted {
                    "Resume from step · workflow drifted".into()
                } else {
                    "Resume from step".into()
                },
                steps.clone(),
            ),
            Menu::ResumeMap {
                historic,
                from_step,
                ..
            } => (
                format!("Map historic step for resume at `{from_step}`"),
                historic
                    .iter()
                    .map(|from| format!("Historic · {from}"))
                    .collect(),
            ),
            Menu::ResumeTarget {
                historic_step,
                current,
                ..
            } => (
                format!("Map `{historic_step}` onto current step"),
                current
                    .iter()
                    .map(|to| format!("{historic_step} → {to}"))
                    .collect(),
            ),
            Menu::Drafts { promote, drafts } => (
                if *promote {
                    "Promote a draft".into()
                } else {
                    "Review a draft".into()
                },
                drafts
                    .iter()
                    .map(|i| format!("◇ {}", catalog.items[*i].name))
                    .collect(),
            ),
            Menu::Confirm { promote } => {
                let (title, action) = if *promote {
                    (
                        "Promote draft?",
                        "The reviewed files and dependencies will replace matching workflows. This does not run them.",
                    )
                } else {
                    (
                        "Delete draft?",
                        "This permanently deletes the draft and all its files.",
                    )
                };
                let mut rows = Vec::new();
                if let Ok(item) = catalog.selected() {
                    rows.push(Line::from(format!("{} / {}", catalog.alias, item.name)).bold());
                    rows.push(Line::from(display_path(&item.dir)).fg(MUTED));
                }
                rows.push(Line::from(action));
                return Sheet::new(title, rows, 0, ATTENTION);
            }
            Menu::RunPromoted => (
                "Draft promoted".into(),
                vec![
                    format!("Prepare run in {}", display_path(&app.launch_dir)),
                    "Not now".into(),
                ],
            ),
        };
        let targets = choices(items.len());
        let rows = if items.is_empty() {
            vec![Line::from("  No matching commands").fg(MUTED)]
        } else {
            items
                .into_iter()
                .enumerate()
                .map(|(i, s)| selected(s, self.choice == i))
                .collect()
        };
        Sheet::new(title, rows, self.choice, ACCENT).targets(targets)
    }

    fn workspace_sheet(&self, app: &App) -> Sheet {
        let rows: Vec<Line<'static>> = app
            .browse_rows()
            .enumerate()
            .map(|(i, row)| {
                let group = &app.catalogs[row.workspace];
                let location = group.location();
                let active = self.choice == i;
                let (label, attention, muted) = match row.item {
                    Some(index) => {
                        let item = &group.items[index];
                        let quarantined = item.remote.as_ref().is_some_and(|meta| meta.quarantined);
                        let label = if quarantined {
                            format!("! {}", item.name)
                        } else if item.draft {
                            format!("◇ {}  ·  draft", item.name)
                        } else {
                            item.name.clone()
                        };
                        (label, item.draft || quarantined, false)
                    }
                    None => {
                        let (label, attention) = if group.unavailable {
                            ("unavailable".into(), true)
                        } else if let Some(reason) = group.offline() {
                            (format!("offline: {reason}"), true)
                        } else if group.connecting() {
                            ("connecting".into(), false)
                        } else {
                            ("no workflows".into(), false)
                        };
                        (label, attention, !attention)
                    }
                };
                let entry = if app.multiple() {
                    format!("{} / {label}", group.alias)
                } else {
                    label
                };
                let lead = if active { " › " } else { "   " };
                let style = if active {
                    Style::default().fg(ACCENT).bg(SELECTION).bold()
                } else if attention {
                    Style::default().fg(ATTENTION)
                } else if muted {
                    Style::default().fg(MUTED)
                } else {
                    Style::default()
                };
                let mut spans = vec![Span::styled(format!("{lead}{entry}"), style)];
                if !location.is_empty() {
                    let loc_style = if active {
                        Style::default().fg(MUTED).bg(SELECTION)
                    } else {
                        Style::default().fg(MUTED)
                    };
                    spans.push(Span::styled(format!("  {location}"), loc_style));
                }
                Line::from(spans)
            })
            .collect();
        let targets = choices(rows.len());
        let rows = if rows.is_empty() {
            vec![Line::from("  No workflows").fg(MUTED)]
        } else {
            rows
        };
        Sheet::new("Workspaces", rows, self.choice, ACCENT).targets(targets)
    }
}
