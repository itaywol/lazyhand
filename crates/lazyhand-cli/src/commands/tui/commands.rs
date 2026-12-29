use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use lazyhand_telemetry::ActivityLevel;

use super::{
    app::{App, Loaded},
    catalog::{Catalog, history::Authoring},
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
            Action::Evolve => self.open_evolve(),
            Action::Review => self.start_review(false),
            Action::Promote => self.start_review(true),
            _ => Ok(()),
        };
        if let Err(err) = result {
            self.report_error(format!("{err:#}"));
        }
        Ok(())
    }

    pub(in super::super) fn submit_form(&mut self, form: Form) -> Result<()> {
        match &form.kind {
            FormKind::New => self.finish_new(&form),
            FormKind::Configure => self.finish_configure(&form),
            FormKind::AddWorkspace => self.finish_add_workspace(&form),
            FormKind::RemoveWorkspace => self.finish_remove_workspace(&form),
            FormKind::Evolve | FormKind::RetryEvolve { .. } => self.finish_evolve(&form),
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
            let report = check::check_targets(&dirs);
            let (level, summary) = match (report.failure, report.warnings) {
                (Some(reason), _) => (
                    ActivityLevel::Error,
                    format!(
                        "Check failed · {}",
                        reason.lines().next().unwrap_or("invalid workflow")
                    ),
                ),
                (None, 0) => (ActivityLevel::Pass, "Check passed · No issues found".into()),
                (None, 1) => (ActivityLevel::Warn, "Check passed · 1 warning".into()),
                (None, n) => (ActivityLevel::Warn, format!("Check passed · {n} warnings")),
            };
            Ok(Loaded::Report {
                level,
                summary,
                report: report.text,
            })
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
            let text = test::format_test_report(&report);
            let (level, summary) = match report.suite.filter(|s| !s.cases.is_empty()) {
                Some(suite) => match suite.cases.iter().find(|case| !case.passed) {
                    Some(first) => (
                        ActivityLevel::Error,
                        format!(
                            "Tests failed · {}/{} · {}",
                            suite.failed_count(),
                            suite.cases.len(),
                            first.name
                        ),
                    ),
                    None => (
                        ActivityLevel::Pass,
                        format!("Tests passed · {}", suite.passed_count()),
                    ),
                },
                None => (ActivityLevel::Warn, "Tests · No tests found".into()),
            };
            Ok(Loaded::Report {
                level,
                summary,
                report: text,
            })
        });
    }

    fn start_doctor(&mut self) -> Result<()> {
        let cwd = if self.catalog().is_remote() || self.catalog().root.as_os_str().is_empty() {
            None
        } else {
            Some(self.catalog().root.clone())
        };
        self.load_async(async move {
            let (report, entries) = providers::doctor_report(cwd.as_deref()).await?;
            let failed: Vec<_> = entries
                .iter()
                .filter(|entry| !entry.ok)
                .map(|entry| entry.alias.as_str())
                .collect();
            let (level, summary) = if entries.is_empty() {
                (
                    ActivityLevel::Warn,
                    "Providers doctor · No providers configured. Run lazyhand init".into(),
                )
            } else if failed.is_empty() {
                (
                    ActivityLevel::Pass,
                    format!(
                        "Providers doctor · All {} checked successfully",
                        entries.len()
                    ),
                )
            } else {
                (
                    ActivityLevel::Error,
                    format!("Providers doctor · Failed: {}", failed.join(", ")),
                )
            };
            Ok(Loaded::Doctor {
                entries,
                level,
                summary,
                report,
            })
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

    fn open_evolve(&mut self) -> Result<()> {
        ensure!(
            !self.catalog().is_remote(),
            "authoring is local-only; select a local workspace"
        );
        let author = crate::commands::evolve::install::configured_author()?;
        let mut form = self.evolve_form(author.as_deref(), self.args.provider.as_deref());
        let target = if self.run_dir_explicit {
            &self.run_dir
        } else {
            &self.launch_dir
        };
        form.add_project(target.to_str().context("Project path is not UTF-8")?);
        self.overlay = Some(super::app::Overlay::Form(form));
        Ok(())
    }

    fn evolve_form(&self, author: Option<&Path>, provider: Option<&str>) -> Form {
        let (providers, selected) =
            super::project::evolve_provider_choices(author, provider, &self.doctor);
        Form::evolve(self.local_workflow_choices(), providers, selected)
    }

    pub(super) fn retry_evolve(
        &mut self,
        prior: &Authoring,
        target: &Path,
        task: &str,
        paused_plan: Option<&str>,
    ) -> Result<()> {
        ensure!(
            self.live.is_none() && !self.catalog().is_remote(),
            "Retry needs an idle local workspace"
        );
        ensure!(
            target.is_absolute() && target.is_dir(),
            "Recorded project `{}` is unavailable",
            target.display()
        );
        let mut form = self.evolve_form(Some(&prior.source), prior.provider.as_deref());
        let revision = prior.revision.as_ref().map(|path| {
            self.authoring_choices()
                .find_map(|(label, dir)| (dir == *path).then_some(label))
                .unwrap_or_else(|| path.display().to_string())
        });
        form.prefill_retry(
            prior.source.clone(),
            task,
            &prior.roles,
            target
                .to_str()
                .context("Recorded project path is not UTF-8")?,
            revision.as_deref(),
            paused_plan,
        );
        self.overlay = Some(super::app::Overlay::Form(form));
        Ok(())
    }

    fn finish_evolve(&mut self, form: &Form) -> Result<()> {
        use crate::commands::evolve::Request;
        let continuation = if let FormKind::RetryEvolve {
            author,
            paused_plan,
        } = &form.kind
        {
            let current = crate::commands::evolve::install::configured_author()?
                .context("The recorded author is no longer installed")?;
            ensure!(
                current.canonicalize()? == *author,
                "The configured author changed. Open Create or evolve workflow to start a new request."
            );
            paused_plan.as_ref()
        } else {
            None
        };
        let request = match continuation {
            Some(id) => Request::Continue(id.clone()),
            None => {
                ensure!(!form.text(0).is_empty(), "task is required");
                Request::Task(form.text(0).to_owned())
            }
        };
        let dir = form.text(4);
        ensure!(!dir.is_empty(), "Run in is required");
        let project = crate::commands::evolve::resolve_project(Some(Path::new(dir)))?;
        let existing = match form.choice(1) {
            "" | "none" => None,
            value => Some(
                self.local_workflow_path(value)
                    .context("the selected workflow is no longer available")?,
            ),
        };
        let provider = form.choice(2);
        let roles = super::project::parse_roles(form.text(3));
        let args = crate::commands::run::RunArgs {
            provider: (!provider.is_empty()).then(|| provider.to_string()),
            dir: Some(project.clone()),
            role: roles,
            no_tui: true,
            trace: "none".into(),
            events: "none".into(),
            ..Default::default()
        };
        self.restore_run_dir(Some(&project))?;
        self.clear_resume();
        self.view.replay = false;
        self.graph.reset(None);
        self.activity = Default::default();
        self.run_restricted = true;
        self.status = "Authoring".into();
        self.live = Some(super::session::Live::author(args, request, existing));
        Ok(())
    }

    fn authoring_choices(&self) -> impl Iterator<Item = (String, PathBuf)> + '_ {
        self.catalogs
            .iter()
            .filter(|catalog| !catalog.is_remote())
            .flat_map(|catalog| {
                catalog.items.iter().map(move |item| {
                    let group = if item.draft { "_drafts/" } else { "" };
                    (
                        format!("{}/{}{}", catalog.alias, group, item.name),
                        item.dir.clone(),
                    )
                })
            })
    }

    fn local_workflow_choices(&self) -> Vec<String> {
        std::iter::once("none".into())
            .chain(self.authoring_choices().map(|(name, _)| name))
            .collect()
    }

    fn local_workflow_path(&self, label: &str) -> Option<PathBuf> {
        self.authoring_choices()
            .find_map(|(name, path)| (name == label).then_some(path))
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
            && self.catalog().root.as_os_str().is_empty()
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
    let (level, summary) = if !check.is_ok() || !tests.is_ok() {
        (
            ActivityLevel::Error,
            format!("Verification failed · Created {}", created.workflow_name),
        )
    } else if created.provider_missing {
        (
            ActivityLevel::Warn,
            format!(
                "Created {} project · Configure {} before running",
                new::template_name(created.template),
                created.provider
            ),
        )
    } else {
        (
            ActivityLevel::Pass,
            format!(
                "Created {} project · {}",
                new::template_name(created.template),
                created.workflow_name
            ),
        )
    };
    Ok(Loaded::Created {
        dir: created.dir,
        summary,
        report: text,
        level,
    })
}
