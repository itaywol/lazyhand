use std::path::PathBuf;

use ratatui::prelude::*;

use super::super::{editor::Editor, keymap::Action, next, theme::*};
use super::Sheet;
use crate::commands::new;

pub(in super::super) enum FormKind {
    New,
    AddWorkspace,
    TestFiles { dir: PathBuf },
}

pub(in super::super) enum Field {
    Text {
        label: &'static str,
        editor: Editor,
        placeholder: &'static str,
    },
    Choice {
        label: &'static str,
        options: Vec<String>,
        index: usize,
    },
}

pub(in super::super) struct Form {
    pub kind: FormKind,
    title: &'static str,
    pub fields: Vec<Field>,
    pub focus: usize,
    pub scroll: super::super::panes::Viewport,
}

impl Form {
    pub fn new_project() -> Self {
        Self {
            kind: FormKind::New,
            title: "New workflow",
            fields: vec![
                Field::Text {
                    label: "Directory",
                    editor: Editor::default(),
                    placeholder: "my-workflows",
                },
                Field::Choice {
                    label: "Template",
                    options: new::template_names()
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                    index: 0,
                },
            ],
            focus: 0,
            scroll: Default::default(),
        }
    }

    pub fn add_workspace() -> Self {
        Self {
            kind: FormKind::AddWorkspace,
            title: "Add workspace",
            fields: vec![
                Field::Text {
                    label: "Alias",
                    editor: Editor::default(),
                    placeholder: "optional",
                },
                Field::Text {
                    label: "Path or URL",
                    editor: Editor::default(),
                    placeholder: "./app or http://100.64.0.10:7420",
                },
                Field::Text {
                    label: "Token secret",
                    editor: Editor::default(),
                    placeholder: "optional secret name",
                },
            ],
            focus: 0,
            scroll: Default::default(),
        }
    }

    pub fn test_files(dir: PathBuf, files: Vec<String>) -> Self {
        let mut options = vec!["all tests".into()];
        options.extend(files);
        Self {
            kind: FormKind::TestFiles { dir },
            title: "Run tests",
            fields: vec![Field::Choice {
                label: "Cases",
                options,
                index: 0,
            }],
            focus: 0,
            scroll: Default::default(),
        }
    }

    pub fn last(&self) -> bool {
        self.focus + 1 == self.fields.len()
    }

    pub fn choice_focused(&self) -> bool {
        matches!(self.fields.get(self.focus), Some(Field::Choice { .. }))
    }

    pub fn accepts_text(&self) -> bool {
        matches!(self.fields.get(self.focus), Some(Field::Text { .. }))
    }

    pub fn paste(&mut self, text: &str) {
        if let Some(Field::Text { editor, .. }) = self.fields.get_mut(self.focus) {
            editor.insert(text);
            self.scroll.follow();
        }
    }

    pub fn text(&self, index: usize) -> &str {
        match self.fields.get(index) {
            Some(Field::Text { editor, .. }) => editor.as_str().trim(),
            _ => "",
        }
    }

    pub fn choice(&self, index: usize) -> &str {
        match self.fields.get(index) {
            Some(Field::Choice { options, index, .. }) => {
                options.get(*index).map(String::as_str).unwrap_or("")
            }
            _ => "",
        }
    }

    pub fn handle(&mut self, action: Action) -> bool {
        match action {
            Action::Page(delta) => {
                self.scroll.pages(delta);
                false
            }
            Action::Next | Action::Accept if !self.last() && action == Action::Accept => {
                self.focus += 1;
                self.scroll.follow();
                false
            }
            Action::Next => {
                self.focus = next(self.focus, self.fields.len(), true);
                false
            }
            Action::Previous => {
                self.focus = next(self.focus, self.fields.len(), false);
                false
            }
            Action::Cycle(forward) => {
                if let Some(Field::Choice { options, index, .. }) = self.fields.get_mut(self.focus)
                {
                    *index = next(*index, options.len(), forward);
                }
                false
            }
            Action::Edit(edit) => {
                if let Some(Field::Text { editor, .. }) = self.fields.get_mut(self.focus) {
                    editor.edit(edit);
                }
                false
            }
            Action::Accept => true,
            _ => false,
        }
    }

    pub fn sheet(&self, width: u16) -> Sheet {
        let mut rows = Vec::new();
        let mut focus = 0;
        for (i, field) in self.fields.iter().enumerate() {
            match field {
                Field::Text {
                    label,
                    editor,
                    placeholder,
                } => {
                    rows.push(Line::from(*label).fg(MUTED));
                    if i == self.focus {
                        focus = rows.len();
                    }
                    let value = if editor.as_str().is_empty() && i != self.focus {
                        (*placeholder).to_string()
                    } else {
                        editor.display(false, i == self.focus, width.saturating_sub(6))
                    };
                    let line = Line::from(format!("› {value}"));
                    rows.push(if i == self.focus {
                        line.fg(ACCENT)
                    } else if editor.as_str().is_empty() {
                        line.fg(MUTED)
                    } else {
                        line
                    });
                }
                Field::Choice {
                    label,
                    options,
                    index,
                } => {
                    rows.push(Line::from(*label).fg(MUTED));
                    if i == self.focus {
                        focus = rows.len();
                    }
                    let value = options.get(*index).map(String::as_str).unwrap_or("");
                    let marker = if i == self.focus { "‹ " } else { "  " };
                    let end = if i == self.focus { " ›" } else { "" };
                    rows.push(
                        Line::from(format!("{marker}{value}{end}")).fg(if i == self.focus {
                            ACCENT
                        } else {
                            Color::Reset
                        }),
                    );
                }
            }
        }
        Sheet::new(self.title, rows, focus, ACCENT)
    }
}
