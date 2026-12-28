use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

use super::{
    app::{App, Loaded},
    catalog::Catalog,
    drafts,
    keymap::Action,
    modals::{Form, FormKind, Menu},
    panes::Document,
    workspaces::{self, Source, WorkspaceEntry},
};
use crate::commands::{
    check,
    new::{self, ProjectTemplate},
    providers, test,
};

pub(super) struct Command {
    pub name: &'static str,
    pub label: &'static str,
    pub action: Action,
}

pub(super) const COMMANDS: &[Command] = &[
    Command {
        name: "check",
        label: "validate workspace or workflow",
        action: Action::Check,
    },
    Command {
        name: "test",
        label: "run workflow tests",
        action: Action::Test,
    },
    Command {
        name: "new",
        label: "create a workflow project",
        action: Action::New,
    },
    Command {
        name: "providers doctor",
        label: "diagnose model providers",
        action: Action::Doctor,
    },
    Command {
        name: "review draft",
        label: "preview draft file and permissions diff",
        action: Action::Review,
    },
    Command {
        name: "promote draft",
        label: "promote a reviewed draft",
        action: Action::Promote,
    },
    Command {
        name: "add workspace",
        label: "register a local directory or open a remote daemon",
        action: Action::AddWorkspace,
    },
    Command {
        name: "remove workspace",
        label: "unregister a persisted workspace alias",
        action: Action::RemoveWorkspace,
    },
    Command {
        name: "create or evolve workflow",
        label: "author a new workflow or revise an existing one",
        action: Action::Evolve,
    },
    Command {
        name: "configure",
        label: "edit workspace or user configuration",
        action: Action::Configure,
    },
    Command {
        name: "debug run",
        label: "toggle step-by-step debug for the next run",
        action: Action::DebugRun,
    },
];

impl App {
    pub(in super::super) fn run_command(&mut self, action: Action) -> Result<()> {
        if self.live.is_some()
            && matches!(
                action,
                Action::Check
                    | Action::Test
                    | Action::New
                    | Action::AddWorkspace
                    | Action::RemoveWorkspace
                    | Action::Evolve
                    | Action::Review
                    | Action::Promote
            )
        {
            self.notice = "Wait for the run to finish before running that command".into();
            return Ok(());
        }
        let result = match action {
            Action::Check => self.start_check(),
            Action::Test => self.start_test(),
            Action::New => {
                self.overlay = Some(super::app::Overlay::Form(Form::new_project()));
                Ok(())
            }
            Action::Configure => {
                self.overlay = Some(super::app::Overlay::Form(Form::configure()));
                Ok(())
            }
            Action::DebugRun => {
                self.debug_run = !self.debug_run;
                self.notice = if self.debug_run {
                    "Debug run on".into()
                } else {
                    "Debug run off".into()
                };
                Ok(())
            }
            Action::Doctor => self.start_doctor(),
            Action::AddWorkspace => {
                self.overlay = Some(super::app::Overlay::Form(Form::add_workspace()));
                Ok(())
            }
            Action::RemoveWorkspace => {
                self.overlay = Some(super::app::Overlay::Form(Form::remove_workspace()));
                Ok(())
            }
            Action::Evolve => {
                ensure!(
                    !self.catalog().is_remote(),
                    "authoring is local-only; select a local workspace"
                );
                let workflows = self.local_workflow_choices();
                let providers = super::project::provider_aliases(None);
                self.overlay = Some(super::app::Overlay::Form(Form::evolve(
                    workflows, providers,
                )));
                Ok(())
            }
            Action::Review => self.start_review(false),
            Action::Promote => self.start_review(true),
            _ => Ok(()),
        };
        if let Err(err) = result {
            self.notice = format!("{err:#}");
        }
        Ok(())
    }

    pub(in super::super) fn submit_form(&mut self, form: Form) -> Result<()> {
        match &form.kind {
            FormKind::New => self.finish_new(&form),
            FormKind::Configure => self.finish_configure(&form),
            FormKind::AddWorkspace => self.finish_add_workspace(&form),
            FormKind::RemoveWorkspace => self.finish_remove_workspace(&form),
            FormKind::Evolve => self.finish_evolve(&form),
            FormKind::TestFiles { dir } => {
                let choice = form.choice(0);
                let file = (choice != "all tests").then(|| choice.to_string());
                self.run_tests(dir.clone(), file);
                Ok(())
            }
        }
    }

    fn start_check(&mut self) -> Result<()> {
        let dirs = self.local_check_dirs()?;
        self.load(move || {
            let (_ok, text) = check::check_targets(&dirs);
            Ok(Loaded::Document(Document::output("Check", text)))
        });
        Ok(())
    }

    fn start_test(&mut self) -> Result<()> {
        ensure!(
            !self.catalog().is_remote(),
            "test is local-only; select a local workflow"
        );
        let item = self
            .catalog()
            .selected()
            .context("Select a workflow to test")?;
        let pkg = item.load()?;
        let dir = item.dir.clone();
        let files: Vec<String> = pkg
            .test_files
            .iter()
            .filter_map(|path| path.file_name().map(str::to_owned))
            .collect();
        if files.len() > 1 {
            self.overlay = Some(super::app::Overlay::Form(Form::test_files(dir, files)));
            return Ok(());
        }
        self.run_tests(dir, None);
        Ok(())
    }

    fn run_tests(&mut self, dir: PathBuf, file: Option<String>) {
        self.load_async(async move {
            let report = test::run_workflow_tests(&dir, file.as_deref()).await?;
            Ok(Loaded::Document(Document::output(
                "Test",
                test::format_test_report(&report),
            )))
        });
    }

    fn start_doctor(&mut self) -> Result<()> {
        let cwd = if self.catalog().is_remote() || self.catalog().root.as_os_str().is_empty() {
            None
        } else {
            Some(self.catalog().root.clone())
        };
        self.load_async(async move {
            let text = providers::doctor_report(cwd.as_deref()).await?;
            Ok(Loaded::Document(Document::output("Providers doctor", text)))
        });
        Ok(())
    }

    fn start_review(&mut self, promote: bool) -> Result<()> {
        ensure!(
            !self.catalog().is_remote(),
            "draft review is local-only; select a local workspace"
        );
        if self.catalog().selected().is_ok_and(|item| item.draft) {
            return self.review_selected(promote);
        }
        let drafts: Vec<_> = self
            .catalog()
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.draft)
            .map(|(i, _)| i)
            .collect();
        ensure!(
            !drafts.is_empty(),
            if promote {
                "No drafts to promote in this workspace"
            } else {
                "No drafts to review in this workspace"
            }
        );
        self.show(Menu::Drafts { promote, drafts });
        Ok(())
    }

    fn review_selected(&mut self, promote: bool) -> Result<()> {
        let item = self.catalog().selected()?;
        ensure!(item.draft, "Select a draft to review");
        let ws = self
            .catalog()
            .workspace
            .clone()
            .context("not a workspace")?;
        let dir = item.dir.clone();
        self.pending_promote = promote;
        self.load(move || match drafts::review(&ws, &dir) {
            Ok(review) => Ok(Loaded::Document(Document::draft(review))),
            Err(err) => Ok(Loaded::Document(Document::output(
                "Draft review",
                format!("{err:#}\n\nPress e to edit again."),
            ))),
        });
        Ok(())
    }

    fn finish_new(&mut self, form: &Form) -> Result<()> {
        let dir = form.text(0);
        ensure!(!dir.is_empty(), "directory name is required");
        let template = new::parse_template(form.choice(3))?;
        let path = PathBuf::from(dir);
        self.load_async(async move { create_and_verify(path, template).await });
        Ok(())
    }

    fn finish_configure(&mut self, form: &Form) -> Result<()> {
        let spec = lazyhand_format::config_form_spec();
        let mut values = Vec::new();
        for (index, field) in spec.fields.iter().enumerate() {
            let value = match field.kind {
                lazyhand_format::FormFieldKind::Choice => form.choice(index).to_string(),
                _ => form.text(index).to_string(),
            };
            lazyhand_format::validate_form_value(field, &value).map_err(anyhow::Error::msg)?;
            values.push((field.id, value));
        }
        let path = self
            .catalog()
            .workspace
            .as_ref()
            .map(lazyhand_format::Workspace::toml_path)
            .or_else(lazyhand_secrets::user_config_path)
            .context("No user configuration directory is available")?;
        crate::commands::config::write_fields(&path, &values)?;
        self.refresh_hints();
        self.refresh_keys();
        self.notice = format!("Wrote {}", path.display());
        Ok(())
    }

    fn finish_add_workspace(&mut self, form: &Form) -> Result<()> {
        let alias = form.text(0);
        let source = form.text(1);
        let token = form.text(2);
        ensure!(!source.is_empty(), "path or URL is required");
        if source.starts_with("http://") || source.starts_with("https://") {
            let entry = workspaces::entry(
                (!alias.is_empty()).then(|| alias.to_string()),
                source,
                (!token.is_empty()).then(|| token.to_string()),
            )?;
            self.add_catalog(entry)?;
            self.notice = format!("Opened workspace {}", self.catalog().alias);
            return Ok(());
        }
        ensure!(
            token.is_empty(),
            "token secret applies only to a remote daemon URL"
        );
        let alias = if alias.is_empty() {
            Path::new(source)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "workspace".into())
        } else {
            alias.to_string()
        };
        let mut set =
            lazyhand_format::WorkspaceSet::load(&self.launch_dir).map_err(anyhow::Error::msg)?;
        set.add(&alias, Path::new(source))
            .map_err(anyhow::Error::msg)?;
        let root = set
            .entry(&alias)
            .map(|entry| entry.root.clone())
            .unwrap_or_else(|| PathBuf::from(source));
        self.add_catalog(workspaces::entry(
            Some(alias.clone()),
            &root.display().to_string(),
            None,
        )?)?;
        self.notice = format!("Registered workspace {alias}");
        Ok(())
    }

    fn finish_remove_workspace(&mut self, form: &Form) -> Result<()> {
        let alias = form.text(0);
        ensure!(!alias.is_empty(), "alias is required");
        let mut set =
            lazyhand_format::WorkspaceSet::load(&self.launch_dir).map_err(anyhow::Error::msg)?;
        set.remove(alias).map_err(anyhow::Error::msg)?;
        if let Some(index) = self
            .catalogs
            .iter()
            .position(|catalog| catalog.alias == alias)
        {
            if self.catalogs.len() == 1 {
                self.catalogs[0] = Catalog::default();
                self.current = 0;
            } else {
                self.catalogs.remove(index);
                self.collapsed = vec![false; self.catalogs.len()];
                if self.current >= self.catalogs.len() {
                    self.current = self.catalogs.len() - 1;
                } else if self.current > index {
                    self.current -= 1;
                }
            }
            self.select(self.catalog().index);
        }
        self.notice = format!("Removed workspace {alias}");
        Ok(())
    }

    fn finish_evolve(&mut self, form: &Form) -> Result<()> {
        let task = form.text(0);
        ensure!(!task.is_empty(), "task is required");
        let existing = match form.choice(1) {
            "" | "none" => None,
            value => self
                .local_workflow_path(value)
                .or_else(|| Some(PathBuf::from(value))),
        };
        let provider = form.choice(2);
        let roles = super::project::parse_roles(form.text(3));
        let args = crate::commands::run::RunArgs {
            provider: (provider != "default" && !provider.is_empty())
                .then(|| provider.to_string())
                .or_else(|| self.args.provider.clone()),
            dir: Some(self.launch_dir.clone()),
            role: roles,
            authoring: true,
            no_tui: true,
            trace: "none".into(),
            events: "none".into(),
            ..Default::default()
        };
        self.status = "Authoring".into();
        self.live = Some(super::session::Live::author(
            args,
            task.to_string(),
            existing,
        ));
        Ok(())
    }

    fn local_workflow_choices(&self) -> Vec<String> {
        let mut names = vec!["none".into()];
        for catalog in &self.catalogs {
            if catalog.is_remote() {
                continue;
            }
            for item in &catalog.items {
                if item.draft {
                    continue;
                }
                names.push(if self.catalogs.len() > 1 {
                    format!("{} / {}", catalog.alias, item.name)
                } else {
                    item.name.clone()
                });
            }
        }
        names
    }

    fn local_workflow_path(&self, label: &str) -> Option<PathBuf> {
        for catalog in &self.catalogs {
            if catalog.is_remote() {
                continue;
            }
            for item in &catalog.items {
                if item.draft {
                    continue;
                }
                let name = if self.catalogs.len() > 1 {
                    format!("{} / {}", catalog.alias, item.name)
                } else {
                    item.name.clone()
                };
                if name == label {
                    return Some(item.dir.clone());
                }
            }
        }
        None
    }

    fn local_check_dirs(&self) -> Result<Vec<PathBuf>> {
        ensure!(
            !self.catalog().is_remote(),
            "check is local-only; select a local workspace or workflow"
        );
        if let Ok(item) = self.catalog().selected() {
            return Ok(vec![item.dir.clone()]);
        }
        if let Some(workspace) = &self.catalog().workspace {
            let members = workspace.members().map_err(anyhow::Error::msg)?;
            ensure!(
                !members.is_empty(),
                "No workflow loaded · create one with new, or open a workspace"
            );
            return Ok(members.into_iter().map(|member| member.dir).collect());
        }
        bail!("No workflow loaded · create one with new, or open a workspace")
    }

    pub(in super::super) fn add_catalog(&mut self, entry: WorkspaceEntry) -> Result<()> {
        ensure!(
            self.catalogs
                .iter()
                .all(|catalog| catalog.alias != entry.alias),
            "duplicate workspace alias `{}`",
            entry.alias
        );
        let mut opened = workspaces::open(vec![entry])?;
        let catalog = opened.pop().context("workspace failed to open")?;
        if self.catalogs.len() == 1
            && self.catalog().items.is_empty()
            && self.catalog().workspace.is_none()
            && !self.catalog().is_remote()
        {
            self.catalogs[0] = catalog;
            self.current = 0;
        } else {
            self.catalogs.push(catalog);
            self.collapsed.push(false);
            self.current = self.catalogs.len() - 1;
        }
        self.select(self.catalog().index);
        Ok(())
    }

    pub(in super::super) fn adopt_created(&mut self, dir: &Path) -> Result<()> {
        if self.catalogs.len() == 1
            && self.catalog().items.is_empty()
            && self.catalog().workspace.is_none()
        {
            self.catalogs[0] = Catalog::discover(dir)?;
            if self.catalogs[0].alias.is_empty() {
                self.catalogs[0].alias = dir
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "workspace".into());
            }
            self.current = 0;
            self.select(self.catalog().index);
            return Ok(());
        }
        if self
            .catalog()
            .root
            .canonicalize()
            .ok()
            .zip(dir.canonicalize().ok())
            .is_some_and(|(root, created)| created == root || created.starts_with(&root))
        {
            self.catalogs[self.current].rediscover(dir)?;
            self.select(self.catalog().index);
            return Ok(());
        }
        let alias = dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "workspace".into());
        self.add_catalog(WorkspaceEntry {
            alias,
            source: Source::Local(dir.to_path_buf()),
        })
    }
}

async fn create_and_verify(path: PathBuf, template: ProjectTemplate) -> Result<Loaded> {
    let created = new::create_project(&path, template, None, false, true, false)?;
    let mut text = created.summary();
    let check = check::run_check_once(&created.workflow_dir);
    text.push_str(&check::format_check_summary(
        &created.workflow_dir,
        &check,
        false,
    ));
    let tests = test::run_workflow_tests(&created.workflow_dir, None).await?;
    text.push_str(&test::format_test_report(&tests));
    Ok(Loaded::Created {
        dir: created.dir,
        report: text,
    })
}
