mod actions;
mod navigation;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, ensure};
use lazyhand_format::{
    EdgeKind, GRAPH_VERSION, Graph, GraphEdge, GraphNode, NodeKind, WorkflowPackage,
};
use lazyhand_telemetry::{ActivityLevel, GraphEvent, RunFinishedStatus};
use tokio::sync::{mpsc::error::TryRecvError, oneshot};

use super::{
    catalog::{Catalog, Run},
    drafts::Review,
    layout::{Focus, Screen, View},
    modals::{Form, Menu, Picker, Prompt},
    mouse::Mouse,
    panes::{Activity, Document, GraphPane, Inputs},
    session::{Link, Live, Update},
};
use crate::commands::{evolve::Outcome, graph, run::RunArgs};

pub(super) enum Effect {
    None,
    Quit,
    Edit(PathBuf),
    EditText {
        initial: String,
        suffix: &'static str,
    },
}

pub(super) enum Loaded {
    Document(Document),
    Doctor {
        entries: Vec<lazyhand_providers::DoctorEntry>,
        level: ActivityLevel,
        summary: String,
        report: String,
    },
    Report {
        level: ActivityLevel,
        summary: String,
        report: String,
    },
    Runs(Vec<Run>),
    Promoted(PathBuf),
    Created {
        dir: PathBuf,
        summary: String,
        report: String,
        level: ActivityLevel,
    },
}

pub(super) enum Overlay {
    Prompt(Box<Prompt>),
    Picker(Box<Picker>),
    Form(Form),
    Document(Document),
    Node(super::panes::Viewport),
}

pub(super) struct App {
    pub catalogs: Vec<Catalog>,
    pub current: usize,
    pub args: RunArgs,
    pub pkg: Option<WorkflowPackage>,
    pub graph: GraphPane,
    pub activity: Activity,
    pub inputs: Inputs,
    pub view: View,
    pub mouse: Mouse,
    pub overlay: Option<Overlay>,
    pub loading: Option<oneshot::Receiver<Result<Loaded>>>,
    #[cfg(feature = "remote")]
    graph_loading: Option<oneshot::Receiver<Result<Graph>>>,
    #[cfg(feature = "remote")]
    awaiting_remote_initial: bool,
    pub history_loading: Option<oneshot::Receiver<Result<Vec<Run>>>>,
    pub live: Option<Live>,
    pub link: Link,
    pub collapsed: Vec<bool>,
    pub status: String,
    pub notice: String,
    pub clock: Instant,
    pub reviewed: Option<(PathBuf, Review)>,
    pub pending_promote: bool,
    pub hints: Vec<lazyhand_providers::ConfigHint>,
    pub doctor: Vec<lazyhand_providers::DoctorEntry>,
    hint_paths: Vec<PathBuf>,
    hint_config: Option<lazyhand_providers::UserConfig>,
    pub key_overrides: std::collections::BTreeMap<String, String>,
    pub pending_text_edit: Option<PendingTextEdit>,
    pub debug_run: bool,
    pub reopen_review: bool,
    pub resume_seed: Option<(String, serde_json::Value)>,
    resume_seed_backup: Option<(String, serde_json::Value)>,
    pub launch_dir: PathBuf,
    pub run_dir: PathBuf,
    pub run_dir_explicit: bool,
    pub run_restricted: bool,
}

pub(super) enum PendingTextEdit {
    Plan,
    Debug,
    ResumeJson,
}

impl App {
    #[cfg(test)]
    pub(super) fn new(catalog: Catalog, args: Option<RunArgs>) -> Self {
        Self::from_catalogs(vec![catalog], args)
    }

    pub(super) fn from_catalogs(mut catalogs: Vec<Catalog>, args: Option<RunArgs>) -> Self {
        if catalogs.is_empty() {
            catalogs.push(Catalog::default());
        }
        let multiple = catalogs.len() > 1;
        for catalog in &mut catalogs {
            if catalog.alias.is_empty() {
                catalog.alias = catalog
                    .root
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| {
                        if catalog.is_remote() {
                            "remote".into()
                        } else {
                            "workspace".into()
                        }
                    });
            }
            if multiple && !catalog.is_remote() && catalog.workspace.is_none() {
                catalog.standalone_trace =
                    Some(catalog.root.join(".lazyhand/tui-last-trace.jsonl"));
            }
        }
        let collapsed = vec![false; catalogs.len()];
        let focus = args.is_some();
        #[cfg(feature = "remote")]
        let awaiting_remote_initial =
            catalogs.iter().all(|c| c.items.is_empty()) && catalogs.iter().any(Catalog::is_remote);
        let mut app = Self {
            current: catalogs
                .iter()
                .position(|c| !c.items.is_empty())
                .unwrap_or(0),
            catalogs,
            args: args.unwrap_or_else(|| RunArgs {
                trace: "none".into(),
                events: "none".into(),
                ..Default::default()
            }),
            pkg: None,
            graph: GraphPane::default(),
            activity: Activity::default(),
            inputs: Inputs::default(),
            view: View::default(),
            mouse: Mouse::default(),
            overlay: None,
            loading: None,
            #[cfg(feature = "remote")]
            graph_loading: None,
            #[cfg(feature = "remote")]
            awaiting_remote_initial,
            history_loading: None,
            live: None,
            link: Link::Local,
            collapsed,
            status: String::new(),
            notice: String::new(),
            clock: Instant::now(),
            reviewed: None,
            pending_promote: false,
            hints: Vec::new(),
            doctor: Vec::new(),
            hint_paths: Vec::new(),
            hint_config: None,
            key_overrides: Default::default(),
            pending_text_edit: None,
            debug_run: false,
            reopen_review: false,
            resume_seed: None,
            resume_seed_backup: None,
            launch_dir: super::project::launch_dir(),
            run_dir: PathBuf::new(),
            run_dir_explicit: false,
            run_restricted: false,
        };
        app.refresh_hints();
        app.debug_run = app.args.debug;
        app.select(app.catalog().index);
        app.sync_run_target();
        app.refresh_keys();
        if focus && app.inputs.has_fields() {
            app.inputs.focus();
        }
        app
    }

    #[cfg(all(test, feature = "remote", feature = "daemon"))]
    pub(super) fn remote(
        mut catalog: Catalog,
        client: std::sync::Arc<crate::remote::RemoteClient>,
    ) -> Self {
        catalog.remote.as_mut().unwrap().client = Some(client);
        Self::new(catalog, None)
    }

    pub(super) fn catalog(&self) -> &Catalog {
        &self.catalogs[self.current]
    }

    pub(super) fn screen(&self) -> Screen {
        let consent = self
            .prompt()
            .is_some_and(|prompt| prompt.project_access().is_some());
        let authoring = self.form().is_some_and(Form::is_evolve);
        let launching = self.live.as_ref().is_some_and(Live::launching);
        if self.inputs.editing() || consent || authoring || launching {
            Screen::Launch
        } else if self.showing_run() {
            Screen::Run
        } else {
            Screen::Home
        }
    }

    pub(super) fn showing_run(&self) -> bool {
        self.live.is_some() || self.view.replay || self.activity.has_run()
    }

    pub(super) fn report_error(&mut self, message: String) {
        let text = message.trim().trim_start_matches("runtime error: ");
        let (title, detail) = text.split_once('\n').unwrap_or((text, ""));
        let mut summary = if title.is_empty() {
            "Operation failed"
        } else {
            title
        }
        .to_owned();
        if let Some(hint) = crate::commands::run::provider_error_hint(&message) {
            summary.push('\n');
            summary.push_str(hint);
        }
        self.report(
            ActivityLevel::Error,
            summary,
            (!detail.is_empty()).then(|| detail.to_owned()),
        );
    }

    fn report(&mut self, level: ActivityLevel, summary: String, report: Option<String>) {
        self.notice.clear();
        self.view.zoom = false;
        if self.live.is_none() && !self.view.replay {
            self.status = match level {
                ActivityLevel::Error => "Error",
                ActivityLevel::Warn => "Check details",
                _ => "Ready",
            }
            .into();
        }
        if report.is_some() && self.live.is_none() && self.overlay.is_none() {
            self.view.close_details();
            self.view.focus = Focus::Activity;
        }
        self.activity.report(level, summary, report);
    }

    pub(super) fn multiple(&self) -> bool {
        self.catalogs.len() > 1
    }

    fn clear_remote_initial(&mut self) {
        #[cfg(feature = "remote")]
        {
            self.awaiting_remote_initial = false;
        }
    }

    pub(super) fn set_group_collapsed(&mut self, collapsed: bool) {
        if let Some(flag) = self.collapsed.get_mut(self.current) {
            *flag = collapsed;
        }
    }

    fn expand_current(&mut self) {
        self.set_group_collapsed(false);
    }

    pub(super) fn select(&mut self, index: usize) {
        self.clear_resume();
        self.catalogs[self.current].index = index;
        self.link = Link::Local;
        #[cfg(feature = "remote")]
        {
            self.graph_loading = None;
            self.history_loading = None;
            if self.catalog().is_remote() {
                self.link = Link::Connected;
            }
        }
        self.inputs = Inputs::default();
        if matches!(self.overlay, Some(Overlay::Document(_))) {
            self.overlay = None;
        }
        self.reviewed = None;
        self.pending_promote = false;
        self.notice.clear();
        self.activity = Activity::default();
        self.view.reset();
        self.status = "Ready".into();
        self.pkg = None;
        self.graph.reset(None);
        if self.catalog().items.is_empty() {
            if self.catalog().is_remote() {
                self.status = "Empty catalog".into();
            }
            return;
        }
        if let Some(meta) = self
            .catalog()
            .items
            .get(index)
            .and_then(|item| item.remote.clone())
        {
            self.inputs = Inputs::from_schema(&meta.inputs);
            self.graph.reset(Some(remote_graph(&meta.name)));
            if meta.quarantined {
                self.status = "Quarantined".into();
            }
            if let Some(error) = meta.load_error.filter(|text| !text.trim().is_empty()) {
                self.report_error(error);
                self.status = "Load error".into();
            }
            #[cfg(feature = "remote")]
            self.load_remote_graph(meta.id);
            return;
        }
        match self.catalog().selected().and_then(|item| item.load()) {
            Ok(pkg) => {
                match graph::load_graph(&pkg, true) {
                    Ok(graph) => {
                        let authoring = !self.args.dry_run
                            && crate::commands::evolve::install::is_author(pkg.root.as_std_path());
                        self.graph.reset(Some(graph.for_authoring(authoring)));
                    }
                    Err(err) => self.report_error(err.to_string()),
                }
                self.pkg = Some(pkg);
                self.sync_run_target();
            }
            Err(err) => self.report_error(err.to_string()),
        }
    }

    pub(super) fn reopen_draft_review(&mut self) {
        let _ = self.run_command(super::keymap::Action::Review);
    }

    pub(super) fn refresh_keys(&mut self) {
        let root = self
            .catalogs
            .iter()
            .find(|catalog| !catalog.is_remote() && !catalog.root.as_os_str().is_empty())
            .map(|catalog| catalog.root.as_path());
        match lazyhand_format::load_effective_config(root) {
            Ok(loaded) => {
                let (overrides, warnings) = super::keymap::compile_key_overrides(loaded.tui_keys);
                self.key_overrides = overrides;
                if let Some(warning) = warnings.last() {
                    self.notice = warning.clone();
                }
            }
            Err(err) => {
                self.key_overrides.clear();
                self.report_error(err);
            }
        }
    }

    pub(super) fn finish_text_edit(&mut self, result: anyhow::Result<String>) {
        let Some(pending) = self.pending_text_edit.take() else {
            return;
        };
        let edited = match result {
            Ok(text) => text,
            Err(err) => {
                if let Some(plan) = self.prompt_mut().and_then(|prompt| prompt.plan.as_mut()) {
                    plan.expanded = false;
                }
                self.report_error(format!("Editor failed: {err:#}"));
                return;
            }
        };
        match pending {
            PendingTextEdit::Plan => {
                if let Some(prompt) = self.prompt_mut() {
                    prompt.set_plan_content(edited);
                }
            }
            PendingTextEdit::Debug => match serde_json::from_str(&edited) {
                Ok(value) => {
                    if let Some(prompt) = self.prompt_mut()
                        && let Some(answer) = prompt.apply_debug_override(value)
                        && let Some(Overlay::Prompt(prompt)) = self.overlay.take()
                    {
                        let _ = prompt.reply.send(answer);
                    }
                }
                Err(_) => {
                    self.report_error("Invalid JSON · press e to edit again".into());
                }
            },
            PendingTextEdit::ResumeJson => match serde_json::from_str(&edited) {
                Ok(value) => {
                    if let Some((step, _)) = self.resume_seed.clone() {
                        self.resume_seed = Some((step, value));
                        self.resume_seed_backup = self.resume_seed.clone();
                        self.notice = "Resume payload updated".into();
                    }
                }
                Err(_) => {
                    if self.resume_seed_backup.is_some() {
                        self.resume_seed = self.resume_seed_backup.clone();
                    }
                    self.report_error("Invalid JSON · previous resume seed kept".into());
                }
            },
        }
    }

    pub(super) fn refresh_hints(&mut self) {
        let root = self
            .catalogs
            .iter()
            .find(|catalog| !catalog.is_remote() && !catalog.root.as_os_str().is_empty())
            .map(|catalog| catalog.root.as_path());
        match lazyhand_providers::UserConfig::load_with_defaults(root) {
            Ok((cfg, paths)) => {
                self.hints = lazyhand_providers::collect_config_hints(&cfg);
                self.hint_paths = paths;
                self.hint_config = Some(cfg);
            }
            Err(_) => {
                self.hints.clear();
                self.hint_paths.clear();
                self.hint_config = None;
            }
        }
    }

    pub(super) fn apply_hint(&mut self) -> Result<()> {
        let hint = self
            .hints
            .iter()
            .find(|hint| hint.fix.is_some())
            .cloned()
            .context("No applicable configuration hint")?;
        let cfg = self
            .hint_config
            .as_ref()
            .context("Provider config is unavailable")?;
        let path = lazyhand_providers::apply_hint_fix(cfg, &self.hint_paths, &hint)
            .map_err(anyhow::Error::msg)?;
        self.refresh_hints();
        self.notice = format!(
            "Applied {} in {}",
            hint.apply_label().unwrap_or_else(|| hint.id.clone()),
            path.display()
        );
        Ok(())
    }

    pub(super) fn reload(&mut self) -> Result<()> {
        ensure!(
            self.live.is_none(),
            "Wait for the run to finish before reloading"
        );
        for (i, catalog) in self.catalogs.iter_mut().enumerate() {
            if catalog.is_remote()
                || catalog.unavailable
                || (i != self.current && !catalog.items.is_empty())
                || catalog.root.as_os_str().is_empty()
            {
                continue;
            }
            let start = catalog
                .selected()
                .ok()
                .filter(|item| item.dir.exists())
                .map_or(&catalog.root, |item| &item.dir)
                .clone();
            catalog.rediscover(&start)?;
        }
        self.clear_remote_initial();
        self.select(self.catalog().index);
        self.refresh_hints();
        self.refresh_keys();
        Ok(())
    }

    #[cfg(feature = "remote")]
    fn select_available(&mut self) {
        if self.catalog().items.is_empty()
            && let Some(i) = self.catalogs.iter().position(|c| !c.items.is_empty())
        {
            self.current = i;
        }
        self.select(self.catalog().index);
    }

    pub(super) fn load(&mut self, f: impl FnOnce() -> Result<Loaded> + Send + 'static) {
        let (tx, rx) = oneshot::channel();
        self.loading = Some(rx);
        tokio::task::spawn_blocking(move || {
            let _ = tx.send(f());
        });
    }

    pub(super) fn load_async(
        &mut self,
        f: impl std::future::Future<Output = Result<Loaded>> + Send + 'static,
    ) {
        let (tx, rx) = oneshot::channel();
        self.loading = Some(rx);
        tokio::spawn(async move {
            let _ = tx.send(f.await);
        });
    }

    #[cfg(feature = "remote")]
    fn poll_remotes(&mut self) {
        let picker = self.picker().is_some();
        let browsing = self.live.is_none()
            && self.overlay.is_none()
            && !self.inputs.editing()
            && self.history_loading.is_none()
            && self.loading.is_none();
        let mut changed = false;
        for (i, catalog) in self.catalogs.iter_mut().enumerate() {
            if catalog.poll_remote(!picker && (i != self.current || browsing)) && i == self.current
            {
                changed = true;
            }
        }
        if browsing {
            if changed {
                self.select(self.catalog().index);
                if !self.catalog().items.is_empty() {
                    self.awaiting_remote_initial = false;
                }
            } else if self.awaiting_remote_initial
                && self.catalog().items.is_empty()
                && self.catalogs.iter().any(|c| !c.items.is_empty())
            {
                self.awaiting_remote_initial = false;
                self.select_available();
            }
        }
        if let Some(rx) = &mut self.graph_loading
            && let Ok(result) = rx.try_recv()
        {
            self.graph_loading = None;
            match result {
                Ok(graph) => self.graph.reset(Some(graph)),
                Err(err) => self.report_error(format!("graph unavailable: {err:#}")),
            }
        }
        if let Some(rx) = &mut self.history_loading
            && let Ok(result) = rx.try_recv()
        {
            self.history_loading = None;
            match result {
                Ok(runs) => self.show(Menu::Runs(runs)),
                Err(err) => self.report_error(format!("{err:#}")),
            }
        }
    }

    pub(super) fn tick(&mut self) {
        #[cfg(feature = "remote")]
        self.poll_remotes();
        if let Some(rx) = &mut self.loading {
            match rx.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => return,
                result => {
                    self.loading = None;
                    match result.context("workspace job interrupted").and_then(|r| r) {
                        Ok(Loaded::Document(doc)) => {
                            let ok = if let Some(review) = doc.review().cloned()
                                && let Ok(item) = self.catalog().selected()
                            {
                                self.reviewed = Some((item.dir.clone(), review));
                                true
                            } else {
                                false
                            };
                            self.overlay = Some(Overlay::Document(doc));
                            if self.pending_promote {
                                self.pending_promote = false;
                                if ok {
                                    self.overlay = Some(Overlay::Picker(Box::new(Picker::new(
                                        Menu::Confirm { promote: true },
                                    ))));
                                }
                            }
                        }
                        Ok(Loaded::Doctor {
                            entries,
                            level,
                            summary,
                            report,
                        }) => {
                            self.doctor = entries;
                            self.report(level, summary, Some(report));
                        }
                        Ok(Loaded::Report {
                            level,
                            summary,
                            report,
                        }) => self.report(level, summary, Some(report)),
                        Ok(Loaded::Runs(runs)) => self.show(Menu::Runs(runs)),
                        Ok(Loaded::Promoted(dir)) => {
                            self.reviewed = None;
                            let index = self
                                .catalogs
                                .iter()
                                .position(|catalog| catalog.contains_dir(&dir))
                                .unwrap_or(self.current);
                            self.current = index;
                            match self.catalogs[index].rediscover(&dir) {
                                Ok(()) => {
                                    self.select_workflow_dir(&dir);
                                    self.show(Menu::RunPromoted);
                                }
                                Err(e) => self.report_error(e.to_string()),
                            }
                        }
                        Ok(Loaded::Created {
                            dir,
                            summary,
                            report,
                            level,
                        }) => match self.adopt_created(&dir) {
                            Ok(()) => self.report(level, summary, Some(report)),
                            Err(e) => self.report_error(e.to_string()),
                        },
                        Err(e) => self.report_error(format!("{e:#}")),
                    }
                }
            }
        }
        if matches!(
            &self.overlay,
            Some(Overlay::Prompt(prompt)) if prompt.reply.is_closed()
        ) {
            self.overlay = None;
        }
        let was_live = self.live.is_some();
        for _ in 0..512 {
            let Some(live) = self.live.as_mut() else {
                break;
            };
            match live.next_update() {
                Ok(Update::Event(event)) => self.event(&event),
                #[cfg(feature = "remote")]
                Ok(Update::Link(link)) => self.link = link,
                #[cfg(feature = "remote")]
                Ok(Update::Notice(text)) => self.report_error(text),
                Ok(Update::Graph(graph)) => self.graph.reset(Some(graph)),
                #[cfg(feature = "remote")]
                Ok(Update::Reset) => self.apply_remote_reset(),
                Ok(Update::Prompt(request, reply)) => {
                    if !reply.is_closed() && !live.cancel.is_cancelled() {
                        self.notice.clear();
                        let mut prompt = Prompt::new(*request, reply);
                        if self.personal_persist_offered() {
                            prompt.set_personal_scope(format!(
                                "Personal scope · source {} · target {}",
                                self.pkg
                                    .as_ref()
                                    .map(|pkg| pkg.root.to_string())
                                    .unwrap_or_else(|| self.catalog().root.display().to_string()),
                                self.run_dir.display()
                            ));
                        }
                        self.overlay = Some(Overlay::Prompt(Box::new(prompt)));
                        break;
                    }
                }
                Ok(Update::Cancel(request_id)) => {
                    if let Some(Overlay::Prompt(prompt)) = &self.overlay
                        && prompt.request_id() == request_id
                    {
                        self.overlay = None;
                    }
                }
                #[cfg(feature = "remote")]
                Ok(Update::Left {
                    run_id,
                    still_running,
                }) => {
                    self.live = None;
                    if matches!(self.overlay, Some(Overlay::Prompt(_))) {
                        self.overlay = None;
                    }
                    self.link = Link::Connected;
                    self.graph.freeze();
                    self.status = "Left run".into();
                    self.notice = if still_running {
                        format!("Stopped following {run_id}; the run is still running")
                    } else {
                        format!("Stopped following {run_id}")
                    };
                }
                Ok(Update::Authored(Err(ref err)) | Update::Done(Err(ref err)))
                    if matches!(
                        err.downcast_ref::<lazyhand_runtime::ConsentError>(),
                        Some(lazyhand_runtime::ConsentError::Cancelled)
                    ) =>
                {
                    self.live = None;
                    self.overlay = None;
                    self.status = "Cancelled".into();
                    self.notice = "Cancelled before starting. No project access granted.".into();
                    self.graph.finish_root("cancelled");
                    self.refresh_authoring_catalogs();
                }
                Ok(Update::Authored(result)) => {
                    self.live = None;
                    if matches!(self.overlay, Some(Overlay::Prompt(_))) {
                        self.overlay = None;
                    }
                    self.refresh_authoring_catalogs();
                    self.status = "Ready".into();
                    match result {
                        Ok(Outcome::Draft(dir)) => match self.adopt_draft(&dir) {
                            Ok(()) => {
                                self.notice = format!("Saved draft {}", dir.display());
                                let _ = self.run_command(super::keymap::Action::Review);
                            }
                            Err(e) => self.report_error(e.to_string()),
                        },
                        Ok(Outcome::Paused(id)) => {
                            self.status = "Planning paused".into();
                            self.activity.detail(format!(
                                "Plan {id} saved with feedback · select the author, then h → Continue planning"
                            ));
                            self.view.focus = Focus::Activity;
                        }
                        Ok(Outcome::Stopped) => self.notice = "No draft saved".into(),
                        Err(e) => self.finish_failed_run(Some(format!("{e:#}")), false),
                    }
                }
                Ok(Update::Done(result)) => {
                    self.live = None;
                    if matches!(self.overlay, Some(Overlay::Prompt(_))) {
                        self.overlay = None;
                    }
                    #[cfg(feature = "remote")]
                    if self.remote_selected() {
                        self.link = Link::Connected;
                    }
                    match result {
                        Ok(done) => match done.status {
                            lazyhand_runtime::RunStatus::Cancelled => {
                                self.status = "Cancelled".into();
                                self.activity.finish(RunFinishedStatus::Cancelled);
                                self.graph.finish_root("cancelled");
                            }
                            lazyhand_runtime::RunStatus::Error => {
                                self.finish_failed_run(done.error, done.interrupted);
                            }
                            lazyhand_runtime::RunStatus::Ok => self.status = "Ok".into(),
                        },
                        Err(e) => self.finish_failed_run(Some(format!("{e:#}")), false),
                    }
                    self.refresh_members();
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.live = None;
                    if matches!(self.overlay, Some(Overlay::Prompt(_))) {
                        self.overlay = None;
                    }
                    #[cfg(feature = "remote")]
                    if self.remote_selected() {
                        self.link = Link::Connected;
                    }
                    self.finish_failed_run(
                        Some("Lost the run update stream before completion".into()),
                        true,
                    );
                }
            }
        }
        if was_live && self.live.is_none() {
            self.view.after_run = self.activity.has_run_events();
            if self.activity.has_run() {
                self.view.finish_run();
            }
        }
    }

    fn finish_failed_run(&mut self, error: Option<String>, interrupted: bool) {
        let status = if interrupted {
            RunFinishedStatus::Interrupted
        } else {
            RunFinishedStatus::Error
        };
        self.graph.finish_root(status.as_str());
        self.activity.finish(status);
        self.report_error(
            error
                .filter(|text| !text.trim().is_empty())
                .unwrap_or_else(|| {
                    if interrupted {
                        "Run interrupted".into()
                    } else {
                        "Run failed without an error message".into()
                    }
                }),
        );
        if interrupted {
            self.status = "Interrupted".into();
        }
    }

    fn refresh_members(&mut self) {
        let catalog = &mut self.catalogs[self.current];
        if let Ok(item) = catalog.selected()
            && item.remote.is_none()
            && let Ok(mut refreshed) = Catalog::discover(&item.dir)
            && refreshed
                .selected()
                .is_ok_and(|updated| updated.dir == item.dir)
        {
            refreshed.alias = std::mem::take(&mut catalog.alias);
            refreshed.standalone_trace = catalog.standalone_trace.take();
            *catalog = refreshed;
        }
    }

    fn refresh_authoring_catalogs(&mut self) {
        let Ok(catalogs) = super::workspaces::load_available(&self.launch_dir) else {
            return;
        };
        for mut refreshed in catalogs
            .into_iter()
            .filter(|catalog| catalog.workspace.is_some())
        {
            if let Some(current) = self
                .catalogs
                .iter_mut()
                .find(|catalog| !catalog.is_remote() && catalog.root == refreshed.root)
            {
                if let Ok(item) = current.selected()
                    && let Some(index) =
                        refreshed.items.iter().position(|next| next.dir == item.dir)
                {
                    refreshed.index = index;
                }
                refreshed.alias = current.alias.clone();
                *current = refreshed;
            } else {
                self.catalogs.push(refreshed);
                self.collapsed.push(false);
            }
        }
        if self.pkg.is_none() && !self.catalog().items.is_empty() && !self.catalog().is_remote() {
            self.select(self.catalog().index);
        }
    }

    fn event(&mut self, event: &GraphEvent) {
        self.graph.apply(event);
        if event.is_root_finished() {
            self.status = event
                .root_finished_status()
                .map(|status| status.as_str().to_string())
                .unwrap_or_else(|| "Finished".into());
        }
        if self.activity.event(event) == Some(lazyhand_telemetry::ActivityLevel::Error) {
            self.view.zoom = false;
        }
    }

    #[cfg(feature = "remote")]
    pub(super) fn apply_remote_reset(&mut self) {
        self.graph.replay();
        self.activity = Activity::default();
    }

    #[cfg(feature = "remote")]
    fn load_remote_graph(&mut self, id: String) {
        let Ok(client) = self.catalog().client() else {
            return;
        };
        let (tx, rx) = oneshot::channel();
        self.graph_loading = Some(rx);
        tokio::spawn(async move {
            let _ = tx.send(client.graph(&id).await);
        });
    }

    fn start(&mut self) -> Result<()> {
        #[cfg(feature = "remote")]
        if self.remote_selected() {
            return self.start_remote();
        }
        let item = self.catalog().selected()?;
        ensure!(
            !item.draft && !lazyhand_format::path_is_drafts(&item.dir),
            "drafts must be reviewed and promoted before execution"
        );
        let pkg = item.load()?;
        ensure!(
            self.pkg
                .as_ref()
                .is_some_and(|old| old.manifest.inputs == pkg.manifest.inputs),
            "Inputs changed · Esc then r to reload"
        );
        let inputs = self.inputs.parse(&pkg)?;
        self.apply_run_in()?;
        self.graph.reset(Some(graph::load_graph(&pkg, true)?));
        self.view.start_run();
        self.activity = Activity::default();
        self.notice.clear();
        self.inputs = self.local_inputs(&pkg);
        self.status = "Running".into();
        let mut args = self.args.clone();
        #[cfg(feature = "remote")]
        {
            args.remote = None;
            args.token = None;
            args.detach = false;
        }
        args.debug = self.debug_run;
        args.resume_seed = self.resume_seed.clone();
        args.launch_dir = Some(self.launch_dir.clone());
        args.dir = self.explicit_target();
        self.run_restricted = super::project::context(
            pkg.root.as_std_path(),
            &self.launch_dir,
            &self.run_dir,
            self.run_dir_explicit || args.dir.is_some(),
            args.provider.as_deref(),
            &super::project::roles_map(&args.role),
        )
        .restricted;
        if !self.run_restricted
            && args.trace == "none"
            && let Some(path) = &self.catalog().standalone_trace
        {
            args.trace = format!("file:{}", path.display());
        }
        self.live = Some(Live::start(args, pkg, inputs, self.run_restricted));
        Ok(())
    }

    #[cfg(feature = "remote")]
    fn start_remote(&mut self) -> Result<()> {
        let meta = self
            .catalog()
            .selected()?
            .remote
            .clone()
            .context("not a remote workflow")?;
        ensure!(!meta.quarantined, "workflow `{}` is quarantined", meta.id);
        if let Some(error) = meta.load_error.as_deref() {
            anyhow::bail!("workflow `{}` failed to load: {error}", meta.id);
        }
        let inputs = self.inputs.values()?;
        let client = self.catalog().client()?;
        self.graph_loading = None;
        self.graph.replay();
        self.activity = Activity::default();
        self.view.start_run();
        self.activity.scroll(false).follow();
        self.activity.scroll(true).follow();
        self.notice.clear();
        self.inputs = Inputs::from_schema(&meta.inputs);
        self.status = "Running".into();
        self.link = Link::Connected;
        self.run_restricted = false;
        self.live = Some(Live::attach(client, meta.id, inputs));
        Ok(())
    }

    #[cfg(feature = "remote")]
    pub(super) fn follow_remote(&mut self, run_id: String) -> Result<()> {
        let client = self.catalog().client()?;
        self.graph_loading = None;
        self.graph.replay();
        self.activity = Activity::default();
        self.view.start_run();
        self.activity.scroll(false).follow();
        self.activity.scroll(true).follow();
        self.notice.clear();
        self.status = "Running".into();
        self.link = Link::Connected;
        self.live = Some(Live::follow(client, run_id));
        Ok(())
    }

    pub(super) fn show(&mut self, menu: Menu) {
        self.overlay = Some(Overlay::Picker(Box::new(Picker::new(menu))));
    }

    pub(super) fn form(&self) -> Option<&Form> {
        match &self.overlay {
            Some(Overlay::Form(form)) => Some(form),
            _ => None,
        }
    }

    pub(super) fn form_mut(&mut self) -> Option<&mut Form> {
        match &mut self.overlay {
            Some(Overlay::Form(form)) => Some(form),
            _ => None,
        }
    }

    pub(super) fn prompt(&self) -> Option<&Prompt> {
        match &self.overlay {
            Some(Overlay::Prompt(prompt)) => Some(prompt),
            _ => None,
        }
    }

    pub(super) fn prompt_mut(&mut self) -> Option<&mut Prompt> {
        match &mut self.overlay {
            Some(Overlay::Prompt(prompt)) => Some(prompt),
            _ => None,
        }
    }

    pub(super) fn picker(&self) -> Option<&Picker> {
        match &self.overlay {
            Some(Overlay::Picker(picker)) => Some(picker.as_ref()),
            _ => None,
        }
    }

    pub(super) fn doc(&self) -> Option<&Document> {
        match &self.overlay {
            Some(Overlay::Document(doc)) => Some(doc),
            _ => None,
        }
    }

    pub(super) fn selected_is_draft(&self) -> bool {
        self.catalog()
            .selected()
            .is_ok_and(|item| item.draft || lazyhand_format::path_is_drafts(&item.dir))
    }

    pub(super) fn runnable(&self) -> bool {
        (self.pkg.is_some() && !self.selected_is_draft()) || self.remote_selected()
    }

    pub(super) fn remote_selected(&self) -> bool {
        self.catalog()
            .selected()
            .is_ok_and(|item| item.remote.is_some())
            || self.catalog().is_remote()
    }

    pub(super) fn local_inputs(&self, pkg: &WorkflowPackage) -> Inputs {
        if self.remote_selected() {
            return Inputs::new(pkg);
        }
        let preview = super::project::access_preview(
            pkg,
            &self.launch_dir,
            &self.run_dir,
            self.run_dir_explicit || self.args.dir.is_some(),
            self.args.provider.as_deref(),
            &super::project::roles_map(&self.args.role),
        );
        Inputs::local(pkg, Some(self.run_dir.display().to_string()), preview)
    }

    pub(super) fn sync_run_target(&mut self) {
        let Some(pkg) = self.pkg.as_ref() else {
            if self.run_dir.as_os_str().is_empty() {
                self.run_dir = self.launch_dir.clone();
            }
            return;
        };
        let explicit = if self.run_dir_explicit {
            Some(self.run_dir.as_path())
        } else {
            self.args.dir.as_deref()
        };
        let (dir, restricted) =
            super::project::default_target(pkg.root.as_std_path(), &self.launch_dir, explicit);
        self.run_dir_explicit = explicit.is_some();
        self.run_dir = dir;
        self.run_restricted = restricted;
        self.inputs = self.local_inputs(pkg);
    }

    pub(super) fn apply_run_in(&mut self) -> Result<()> {
        let Some(text) = self
            .inputs
            .run_dir_text()
            .map(str::trim)
            .map(str::to_string)
        else {
            return Ok(());
        };
        ensure!(!text.is_empty(), "Run in directory is required");
        let path = PathBuf::from(&text);
        ensure!(path.is_dir(), "cannot run in {}", path.display());
        if path != self.run_dir {
            self.run_dir = path;
            self.run_dir_explicit = true;
        }
        Ok(())
    }

    pub(super) fn explicit_target(&self) -> Option<PathBuf> {
        (self.run_dir_explicit || self.args.dir.is_some()).then(|| self.run_dir.clone())
    }

    pub(super) fn clear_resume(&mut self) {
        self.args.resume = None;
        self.args.from_step = None;
        self.args.inject.clear();
        self.resume_seed = None;
        self.resume_seed_backup = None;
    }

    pub(super) fn restore_run_dir(&mut self, run_dir: Option<&PathBuf>) -> Result<()> {
        if let Some(dir) = run_dir {
            ensure!(
                dir.exists(),
                "recorded run target `{}` does not exist",
                dir.display()
            );
            ensure!(
                dir.is_dir(),
                "recorded run target `{}` is not a directory",
                dir.display()
            );
            self.run_dir = dir.clone();
            self.run_dir_explicit = true;
        }
        if let Some(pkg) = self.pkg.clone() {
            self.inputs = self.local_inputs(&pkg);
        }
        Ok(())
    }

    pub(super) fn select_workflow_dir(&mut self, dir: &Path) {
        let canon = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
        for (workspace, catalog) in self.catalogs.iter().enumerate() {
            if let Some(index) = catalog.items.iter().position(|item| {
                item.dir == dir
                    || item
                        .dir
                        .canonicalize()
                        .ok()
                        .is_some_and(|item_dir| item_dir == canon)
            }) {
                self.clear_remote_initial();
                self.current = workspace;
                self.select(index);
                self.sync_run_target();
                return;
            }
        }
    }

    pub(super) fn adopt_draft(&mut self, dir: &Path) -> Result<()> {
        if let Some(index) = self
            .catalogs
            .iter()
            .position(|catalog| catalog.contains_dir(dir))
        {
            self.current = index;
            self.catalogs[index].rediscover(dir)?;
            self.select_workflow_dir(dir);
            return Ok(());
        }
        let mut catalog = Catalog::discover(dir)?;
        let root_canon = catalog
            .root
            .canonicalize()
            .unwrap_or_else(|_| catalog.root.clone());
        let preferred_alias = lazyhand_format::WorkspaceSet::load(&self.launch_dir)
            .ok()
            .and_then(|set| {
                set.entries.into_iter().find_map(|entry| {
                    let canon = entry
                        .root
                        .canonicalize()
                        .unwrap_or_else(|_| entry.root.clone());
                    (canon == root_canon).then_some(entry.alias)
                })
            })
            .unwrap_or_else(|| {
                catalog
                    .root
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "workspace".into())
            });
        let mut alias = preferred_alias.clone();
        let mut suffix = 2;
        while self.catalogs.iter().any(|existing| existing.alias == alias) {
            alias = format!("{preferred_alias}-{suffix}");
            suffix += 1;
        }
        catalog.alias = alias;
        self.catalogs.push(catalog);
        self.collapsed.push(false);
        self.current = self.catalogs.len() - 1;
        self.select_workflow_dir(dir);
        Ok(())
    }

    pub(super) fn personal_persist_offered(&self) -> bool {
        self.live.is_some() && self.run_restricted && !self.remote_selected()
    }

    pub(super) fn doc_mut(&mut self) -> Option<&mut Document> {
        match &mut self.overlay {
            Some(Overlay::Document(doc)) => Some(doc),
            _ => None,
        }
    }
}

fn remote_graph(name: &str) -> Graph {
    let node = |id: &str, kind: NodeKind, label: &str| GraphNode {
        id: id.into(),
        kind,
        label: label.into(),
        file: "workflow.lua".into(),
        line_start: 1,
        line_end: 1,
        meta: serde_json::Map::new(),
        subgraph: None,
    };
    Graph {
        v: GRAPH_VERSION,
        workflow: name.into(),
        version: "remote".into(),
        nodes: vec![
            node("entry", NodeKind::Entry, "start"),
            node("exit", NodeKind::Exit, "finish"),
        ],
        edges: vec![GraphEdge {
            from: "entry".into(),
            to: "exit".into(),
            kind: EdgeKind::Next,
        }],
    }
}
