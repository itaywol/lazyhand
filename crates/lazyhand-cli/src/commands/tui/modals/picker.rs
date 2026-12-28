use std::path::PathBuf;

use ratatui::prelude::*;

use super::super::{App, catalog::Run, editor::Editor, keymap::Action, next, theme::*};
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
    query: Editor,
}

impl Picker {
    pub fn new(menu: Menu) -> Self {
        Self {
            menu,
            choice: 0,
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

    pub fn navigate(&mut self, action: Action, item_count: usize) {
        let len = match &self.menu {
            Menu::Commands(_) => self.matches().count(),
            Menu::Workspaces => item_count,
            Menu::Edit(files) => files.len(),
            Menu::Actions(items) | Menu::Drafts { drafts: items, .. } => items.len(),
            Menu::Inputs { names, .. } => names.len(),
            Menu::Runs(runs) => runs.len(),
            Menu::RunHistory { .. } => 4,
            Menu::ResumeSteps { steps, .. } => steps.len(),
            Menu::ResumeMap { historic, .. } => historic.len(),
            Menu::ResumeTarget { current, .. } => current.len(),
            Menu::Confirm { .. } => 0,
            Menu::RunPromoted => 2,
        };
        match action {
            Action::Next | Action::Previous => {
                self.choice = next(self.choice, len, action == Action::Next)
            }
            Action::Edit(edit) if matches!(self.menu, Menu::Commands(_)) => {
                self.query.edit(edit);
                self.choice = 0;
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
            Menu::Workspaces => (
                "Workspaces".into(),
                app.catalogs
                    .iter()
                    .flat_map(|group| {
                        group.items.iter().map(move |item| {
                            let label = if item.draft {
                                format!("◇ {}  ·  draft", item.name)
                            } else {
                                item.name.clone()
                            };
                            if app.multiple() {
                                format!("{} / {label}", group.alias)
                            } else {
                                label
                            }
                        })
                    })
                    .collect(),
            ),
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
                vec![
                    "Replay this run".into(),
                    "Re-run with recorded inputs".into(),
                    "Edit inputs, then run".into(),
                    "Resume from step...".into(),
                ],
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
                let action = if *promote {
                    "Promote this draft and its listed dependencies, replacing existing destinations?"
                } else {
                    "Permanently delete this draft and all its files?"
                };
                return Sheet::new("Confirm", vec![Line::from(action)], 0, ATTENTION);
            }
            Menu::RunPromoted => (
                "Draft promoted".into(),
                vec!["Run on current project".into(), "Not now".into()],
            ),
        };
        let rows = if items.is_empty() {
            vec![Line::from("  No matching commands").fg(MUTED)]
        } else {
            items
                .into_iter()
                .enumerate()
                .map(|(i, s)| selected(s, self.choice == i))
                .collect()
        };
        Sheet::new(title, rows, self.choice, ACCENT)
    }
}
