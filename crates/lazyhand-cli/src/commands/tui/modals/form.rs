use std::path::PathBuf;

use ratatui::prelude::*;

use super::super::{
    editor::Editor, keymap::Action, mouse::Target, next, project::ProviderChoice, theme::*,
};
use super::Sheet;
use lazyhand_format::{FormField, FormFieldKind};

pub(in super::super) enum FormKind {
    New,
    Configure,
    AddWorkspace,
    RemoveWorkspace,
    Evolve,
    RetryEvolve {
        author: PathBuf,
        paused_plan: Option<String>,
    },
    TestFiles {
        dir: PathBuf,
    },
}

pub(in super::super) struct ChoiceOption {
    pub value: String,
    pub label: String,
    pub detail: Option<String>,
    pub attention: Option<String>,
}

impl ChoiceOption {
    fn plain(value: impl Into<String>) -> Self {
        let value = value.into();
        Self {
            label: value.clone(),
            value,
            detail: None,
            attention: None,
        }
    }
}

pub(in super::super) enum Field {
    Text {
        label: &'static str,
        editor: Editor,
        placeholder: &'static str,
    },
    Choice {
        label: &'static str,
        options: Vec<ChoiceOption>,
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

fn fields_from_spec(spec: &[FormField]) -> Vec<Field> {
    spec.iter()
        .map(|field| match field.kind {
            FormFieldKind::Choice => Field::Choice {
                label: field.label,
                options: field
                    .choices
                    .iter()
                    .map(|value| ChoiceOption::plain(*value))
                    .collect(),
                index: field
                    .default
                    .and_then(|default| field.choices.iter().position(|choice| *choice == default))
                    .unwrap_or(0),
            },
            FormFieldKind::Text | FormFieldKind::Bool => Field::Text {
                label: field.label,
                editor: Editor::default(),
                placeholder: field.default.unwrap_or(""),
            },
        })
        .collect()
}

impl Form {
    pub fn new_project() -> Self {
        let spec = lazyhand_format::manifest_form_spec();
        let mut fields = vec![Field::Text {
            label: "Directory",
            editor: Editor::default(),
            placeholder: "my-workflows",
        }];
        fields.extend(fields_from_spec(spec.fields));
        if let Some(Field::Choice { options, .. }) = fields
            .iter_mut()
            .find(|field| matches!(field, Field::Choice { label, .. } if *label == "Template"))
        {
            *options = crate::commands::new::template_names()
                .into_iter()
                .map(ChoiceOption::plain)
                .collect();
        }
        Self {
            kind: FormKind::New,
            title: "New workflow",
            fields,
            focus: 0,
            scroll: Default::default(),
        }
    }

    pub fn configure() -> Self {
        Self {
            kind: FormKind::Configure,
            title: "Configure",
            fields: fields_from_spec(lazyhand_format::config_form_spec().fields),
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

    pub fn remove_workspace() -> Self {
        Self {
            kind: FormKind::RemoveWorkspace,
            title: "Remove workspace",
            fields: vec![Field::Text {
                label: "Alias",
                editor: Editor::default(),
                placeholder: "registered alias",
            }],
            focus: 0,
            scroll: Default::default(),
        }
    }

    pub fn evolve(
        workflows: Vec<String>,
        providers: Vec<ProviderChoice>,
        selected_provider: usize,
    ) -> Self {
        let providers: Vec<_> = providers
            .into_iter()
            .map(|choice| ChoiceOption {
                value: choice.alias,
                label: choice.label,
                detail: choice.detail,
                attention: choice.attention,
            })
            .collect();
        let provider_index = if providers.is_empty() {
            0
        } else {
            selected_provider.min(providers.len() - 1)
        };
        Self {
            kind: FormKind::Evolve,
            title: "Create or evolve workflow",
            fields: vec![
                Field::Text {
                    label: "Task",
                    editor: Editor::default(),
                    placeholder: "describe the workflow to create or change",
                },
                Field::Choice {
                    label: "Existing workflow",
                    options: workflows.into_iter().map(ChoiceOption::plain).collect(),
                    index: 0,
                },
                Field::Choice {
                    label: "Provider",
                    options: providers,
                    index: provider_index,
                },
                Field::Text {
                    label: "Roles",
                    editor: Editor::default(),
                    placeholder: "prompt=alias, prompt=alias",
                },
            ],
            focus: 0,
            scroll: Default::default(),
        }
    }

    pub fn prefill_retry(
        &mut self,
        author: PathBuf,
        task: &str,
        roles: &str,
        project: &str,
        revision: Option<&str>,
        paused_plan: Option<&str>,
    ) {
        self.kind = FormKind::RetryEvolve {
            author,
            paused_plan: paused_plan.map(str::to_owned),
        };
        self.title = "Retry authoring · review before starting";
        if let Some(id) = paused_plan {
            self.title = "Continue planning · share plan and feedback with the selected model";
            let mut option = ChoiceOption::plain(task);
            option.detail = Some(format!("Run {id} · fresh review, no approvals restored"));
            self.fields[0] = Field::Choice {
                label: "Original task",
                options: vec![option],
                index: 0,
            };
        } else if let Field::Text { editor, .. } = &mut self.fields[0] {
            editor.replace(task);
            editor.edit(super::super::editor::Edit::Start);
        }
        if let Field::Choice { options, index, .. } = &mut self.fields[1]
            && let Some(label) = revision
        {
            *index = options
                .iter()
                .position(|option| option.value == label)
                .unwrap_or_else(|| {
                    let mut missing = ChoiceOption::plain(label);
                    missing.attention =
                        Some("Previous source unavailable. Choose a workflow or none.".into());
                    options.push(missing);
                    options.len() - 1
                });
        }
        if let Field::Text { editor, .. } = &mut self.fields[3] {
            editor.replace(roles);
        }
        self.add_project(project);
    }

    pub fn add_project(&mut self, project: &str) {
        let mut editor = Editor::default();
        editor.replace(project);
        self.fields.push(Field::Text {
            label: "Run in",
            editor,
            placeholder: "project directory",
        });
    }

    pub fn test_files(dir: PathBuf, files: Vec<String>) -> Self {
        let mut options = vec![ChoiceOption::plain("all tests")];
        options.extend(files.into_iter().map(ChoiceOption::plain));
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

    pub fn is_evolve(&self) -> bool {
        matches!(self.kind, FormKind::Evolve | FormKind::RetryEvolve { .. })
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
            Some(Field::Choice { options, index, .. }) => options
                .get(*index)
                .map(|option| option.value.as_str())
                .unwrap_or(""),
            _ => "",
        }
    }

    pub fn pick(&mut self, field: usize) {
        self.focus = field;
        self.scroll.hold();
    }

    pub fn handle(&mut self, action: Action) -> bool {
        match action {
            Action::Line(delta) => {
                self.scroll.lines(delta);
                false
            }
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
                self.scroll.follow();
                false
            }
            Action::Previous => {
                self.focus = next(self.focus, self.fields.len(), false);
                self.scroll.follow();
                false
            }
            Action::Cycle(forward) => {
                if let Some(Field::Choice { options, index, .. }) = self.fields.get_mut(self.focus)
                {
                    *index = next(*index, options.len(), forward);
                    self.scroll.follow();
                }
                false
            }
            Action::Edit(edit) => {
                if let Some(Field::Text { editor, .. }) = self.fields.get_mut(self.focus) {
                    editor.edit(edit);
                    self.scroll.follow();
                }
                false
            }
            Action::Accept => {
                if let Some(blocked) = self.fields.iter().position(|field| match field {
                    Field::Choice { options, index, .. } => options
                        .get(*index)
                        .is_some_and(|option| option.attention.is_some()),
                    Field::Text { .. } => false,
                }) {
                    self.focus = blocked;
                    self.scroll.follow();
                    return false;
                }
                true
            }
            _ => false,
        }
    }

    pub fn sheet(&self, width: u16) -> Sheet {
        let mut rows = Vec::new();
        let mut targets = Vec::new();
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
                        line.fg(ACCENT).bg(SELECTION)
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
                    let selected = options.get(*index);
                    let value = selected.map(|option| option.label.as_str()).unwrap_or("");
                    let marker = if i == self.focus { "‹ " } else { "  " };
                    let end = if i == self.focus { " ›" } else { "" };
                    let line = Line::from(format!("{marker}{value}{end}"));
                    rows.push(if i == self.focus {
                        line.fg(ACCENT).bg(SELECTION)
                    } else {
                        line
                    });
                    if let Some(detail) = selected.and_then(|option| option.detail.as_deref()) {
                        rows.push(Line::from(format!("  {detail}")).fg(MUTED));
                    }
                    if let Some(attention) = selected.and_then(|option| option.attention.as_deref())
                    {
                        rows.push(Line::from(format!("  ! {attention}")).fg(ATTENTION));
                    }
                }
            }
            targets.resize(rows.len(), Some(Target::Field(i)));
        }
        let mut title = self.title;
        if title.chars().count() + 4 > usize::from(width)
            && let Some((name, note)) = title.split_once(" · ")
        {
            title = name;
            rows.insert(0, Line::from(note).fg(MUTED));
            targets.insert(0, None);
            focus += 1;
        }
        Sheet::new(title, rows, focus, ACCENT).targets(targets)
    }
}
