mod actions;

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result, ensure};
use lazyhand_format::{
    EdgeKind, GraphEdge, GraphNode, HarnessPackage, NodeKind, WORKFLOW_GRAPH_VERSION, WorkflowGraph,
};
use lazyhand_telemetry::{EventKind, WorkflowEvent};
use tokio::sync::{mpsc::error::TryRecvError, oneshot};

use super::{
    catalog::{Catalog, Run},
    layout::View,
    modals::{Menu, Picker, Prompt},
    panes::{Activity, Document, Inputs, Workflow},
    session::{Link, Live, Update},
};
use crate::commands::{graph, run::RunArgs};

pub(super) enum Effect {
    None,
    Quit,
    Edit(PathBuf),
}

pub(super) enum Loaded {
    Document(Document),
    Runs(Vec<Run>),
    Promoted(PathBuf),
    #[cfg(feature = "remote")]
    Remote(Vec<super::catalog::RemoteMeta>),
    #[cfg(feature = "remote")]
    Graph {
        id: String,
        graph: WorkflowGraph,
        notice: Option<String>,
    },
}

pub(super) enum Overlay {
    Prompt(Box<Prompt>),
    Picker(Picker),
    Document(Document),
    Node(super::panes::Viewport),
}

pub(super) struct App {
    pub catalog: Catalog,
    pub args: RunArgs,
    pub pkg: Option<HarnessPackage>,
    pub workflow: Workflow,
    pub activity: Activity,
    pub inputs: Inputs,
    pub view: View,
    pub overlay: Option<Overlay>,
    pub loading: Option<oneshot::Receiver<Result<Loaded>>>,
    #[cfg(feature = "remote")]
    graph_loading: Option<oneshot::Receiver<Result<Loaded>>>,
    pub live: Option<Live>,
    pub link: Link,
    #[cfg(feature = "remote")]
    pub remote: Option<std::sync::Arc<crate::remote::RemoteClient>>,
    pub status: String,
    pub notice: String,
    pub clock: Instant,
}

impl App {
    pub(super) fn new(catalog: Catalog, args: Option<RunArgs>) -> Self {
        let focus = args.is_some();
        let mut app = Self {
            catalog,
            args: args.unwrap_or_else(|| RunArgs {
                trace: "none".into(),
                events: "none".into(),
                ..Default::default()
            }),
            pkg: None,
            workflow: Workflow::default(),
            activity: Activity::default(),
            inputs: Inputs::default(),
            view: View::default(),
            overlay: None,
            loading: None,
            #[cfg(feature = "remote")]
            graph_loading: None,
            live: None,
            link: Link::Local,
            #[cfg(feature = "remote")]
            remote: None,
            status: String::new(),
            notice: String::new(),
            clock: Instant::now(),
        };
        app.select(app.catalog.index);
        if focus && app.inputs.has_fields() {
            app.inputs.focus();
        }
        app
    }

    #[cfg(feature = "remote")]
    pub(super) fn remote(
        catalog: Catalog,
        client: std::sync::Arc<crate::remote::RemoteClient>,
    ) -> Self {
        let mut app = Self::new(catalog, None);
        app.remote = Some(client);
        app.link = Link::Connected;
        app.select(app.catalog.index);
        app
    }

    pub(super) fn select(&mut self, index: usize) {
        self.catalog.index = index;
        self.inputs = Inputs::default();
        if matches!(self.overlay, Some(Overlay::Document(_))) {
            self.overlay = None;
        }
        self.notice.clear();
        self.activity = Activity::default();
        self.view.reset();
        self.status = "Ready".into();
        self.pkg = None;
        self.workflow.reset(None);
        if self.catalog.remote && self.catalog.items.is_empty() {
            self.status = "Empty catalog".into();
            return;
        }
        if let Some(meta) = self
            .catalog
            .items
            .get(index)
            .and_then(|item| item.remote.clone())
        {
            self.inputs = Inputs::from_schema(&meta.inputs);
            self.workflow.reset(Some(remote_graph(&meta.name)));
            if meta.quarantined {
                self.status = "Quarantined".into();
            }
            if let Some(error) = meta.load_error.filter(|text| !text.trim().is_empty()) {
                self.notice = error;
                self.status = "Load error".into();
            }
            if let Some(description) = meta.description.filter(|text| !text.trim().is_empty()) {
                self.notice = description;
            }
            #[cfg(feature = "remote")]
            self.load_remote_graph(meta.id);
            return;
        }
        match self.catalog.selected().and_then(|item| item.load()) {
            Ok(pkg) => {
                self.inputs = Inputs::new(&pkg);
                match graph::load_graph(&pkg, true) {
                    Ok(graph) => self.workflow.reset(Some(graph)),
                    Err(err) => self.notice = err.to_string(),
                }
                self.pkg = Some(pkg);
            }
            Err(err) => self.notice = err.to_string(),
        }
    }

    pub(super) fn reload(&mut self) -> Result<()> {
        #[cfg(feature = "remote")]
        if let Some(client) = self.remote.clone() {
            if self.live.is_some() {
                self.notice = "Wait for the run to finish before reloading".into();
                return Ok(());
            }
            self.load_async(async move {
                let harnesses = client.harnesses().await?;
                Ok(Loaded::Remote(
                    harnesses
                        .into_iter()
                        .map(|harness| super::catalog::RemoteMeta {
                            id: harness.id,
                            name: harness.name,
                            description: harness.description,
                            quarantined: harness.trust == "quarantined",
                            load_error: harness.load_error,
                            inputs: harness.inputs,
                        })
                        .collect(),
                ))
            });
            return Ok(());
        }
        let start = self
            .catalog
            .selected()
            .map_or(&self.catalog.root, |i| &i.dir);
        self.catalog = Catalog::discover(if start.exists() {
            start
        } else {
            &self.catalog.root
        })?;
        self.select(self.catalog.index);
        Ok(())
    }

    fn load(&mut self, f: impl FnOnce() -> Result<Loaded> + Send + 'static) {
        let (tx, rx) = oneshot::channel();
        self.loading = Some(rx);
        tokio::task::spawn_blocking(move || {
            let _ = tx.send(f());
        });
    }

    #[cfg(feature = "remote")]
    fn load_async(
        &mut self,
        fut: impl std::future::Future<Output = Result<Loaded>> + Send + 'static,
    ) {
        let (tx, rx) = oneshot::channel();
        self.loading = Some(rx);
        tokio::spawn(async move {
            let _ = tx.send(fut.await);
        });
    }

    pub(super) fn tick(&mut self) {
        #[cfg(feature = "remote")]
        if let Some(rx) = &mut self.graph_loading {
            match rx.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => {}
                result => {
                    self.graph_loading = None;
                    if let Ok(Ok(Loaded::Graph { id, graph, notice })) = result
                        && self.live.is_none()
                        && self
                            .catalog
                            .selected()
                            .ok()
                            .and_then(|item| item.remote.as_ref())
                            .is_some_and(|meta| meta.id == id)
                    {
                        self.workflow.reset(Some(graph));
                        if let Some(notice) = notice {
                            self.notice = notice;
                        }
                    }
                }
            }
        }
        if let Some(rx) = &mut self.loading {
            match rx.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => return,
                result => {
                    self.loading = None;
                    match result.context("workspace job interrupted").and_then(|r| r) {
                        Ok(Loaded::Document(doc)) => self.overlay = Some(Overlay::Document(doc)),
                        Ok(Loaded::Runs(runs)) => self.show(Menu::Runs(runs)),
                        #[cfg(feature = "remote")]
                        Ok(Loaded::Remote(metas)) => {
                            self.catalog.replace_remote(metas);
                            let index = self.catalog.index;
                            self.select(index);
                        }
                        #[cfg(feature = "remote")]
                        Ok(Loaded::Graph { id, graph, notice }) => {
                            if self.live.is_none()
                                && self
                                    .catalog
                                    .selected()
                                    .ok()
                                    .and_then(|item| item.remote.as_ref())
                                    .is_some_and(|meta| meta.id == id)
                            {
                                self.workflow.reset(Some(graph));
                                if let Some(notice) = notice {
                                    self.notice = notice;
                                }
                            }
                        }
                        Ok(Loaded::Promoted(dir)) => match Catalog::discover(&dir) {
                            Ok(c) => {
                                self.catalog = c;
                                self.select(self.catalog.index);
                                self.notice = "Draft promoted".into();
                            }
                            Err(e) => self.notice = e.to_string(),
                        },
                        Err(e) => self.notice = format!("{e:#}"),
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
        for _ in 0..512 {
            let Some(live) = self.live.as_mut() else {
                break;
            };
            match live.updates.try_recv() {
                Ok(Update::Event(event)) => self.event(&event),
                #[cfg(feature = "remote")]
                Ok(Update::Link(link)) => self.link = link,
                #[cfg(feature = "remote")]
                Ok(Update::Notice(text)) => self.notice = text,
                #[cfg(feature = "remote")]
                Ok(Update::Graph(graph)) => self.workflow.reset(Some(graph)),
                #[cfg(feature = "remote")]
                Ok(Update::Reset) => self.apply_remote_reset(),
                Ok(Update::Prompt(request, reply)) => {
                    if !reply.is_closed() && !live.cancel.is_cancelled() {
                        self.overlay =
                            Some(Overlay::Prompt(Box::new(Prompt::new(*request, reply))));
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
                    self.status = "Left run".into();
                    self.notice = if still_running {
                        format!("Stopped following {run_id}; the run is still running")
                    } else {
                        format!("Stopped following {run_id}")
                    };
                }
                Ok(Update::Done(result)) => {
                    self.live = None;
                    if matches!(self.overlay, Some(Overlay::Prompt(_))) {
                        self.overlay = None;
                    }
                    #[cfg(feature = "remote")]
                    if self.remote.is_some() {
                        self.link = Link::Connected;
                    }
                    match result {
                        Ok((status, error)) => {
                            self.status = if error.as_deref().is_some_and(|text| {
                                text.to_ascii_lowercase().contains("interrupted")
                            }) {
                                "Interrupted".into()
                            } else {
                                format!("{status:?}")
                            };
                            match status {
                                lazyhand_runtime::RunStatus::Cancelled => {
                                    self.workflow.finish_root("cancelled");
                                }
                                lazyhand_runtime::RunStatus::Error => {
                                    let finish = if error.as_deref().is_some_and(|text| {
                                        text.to_ascii_lowercase().contains("interrupted")
                                    }) {
                                        "interrupted"
                                    } else {
                                        "failed"
                                    };
                                    self.workflow.finish_root(finish);
                                }
                                lazyhand_runtime::RunStatus::Ok => {}
                            }
                            if let Some(error) = error {
                                self.activity.error(error);
                            }
                        }
                        Err(e) => {
                            self.status = "Error".into();
                            self.activity.error(format!("{e:#}"));
                        }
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
                    if self.remote.is_some() {
                        self.link = Link::Connected;
                    }
                    self.status = "Interrupted".into();
                }
            }
        }
    }

    fn refresh_members(&mut self) {
        if let Ok(item) = self.catalog.selected()
            && let Ok(catalog) = Catalog::discover(&item.dir)
            && catalog
                .selected()
                .is_ok_and(|updated| updated.dir == item.dir)
        {
            self.catalog = catalog;
        }
    }

    fn event(&mut self, event: &WorkflowEvent) {
        self.workflow.apply(event);
        if event.event == EventKind::RunFinished && event.parent_span_id.is_none() {
            self.status = event.data["status"].as_str().unwrap_or("Finished").into();
        }
        self.activity.event(event);
    }

    #[cfg(feature = "remote")]
    pub(super) fn apply_remote_reset(&mut self) {
        self.workflow.replay();
        self.activity = Activity::default();
    }

    #[cfg(feature = "remote")]
    fn load_remote_graph(&mut self, id: String) {
        let Some(client) = self.remote.clone() else {
            return;
        };
        let fallback = self
            .catalog
            .selected()
            .ok()
            .and_then(|item| item.remote.as_ref())
            .map(|meta| remote_graph(&meta.name));
        let (tx, rx) = oneshot::channel();
        self.graph_loading = Some(rx);
        tokio::spawn(async move {
            let loaded = match client.graph(&id).await {
                Ok(graph) => Ok(Loaded::Graph {
                    id,
                    graph,
                    notice: None,
                }),
                Err(err) => Ok(Loaded::Graph {
                    id,
                    graph: fallback.unwrap_or_else(|| remote_graph("remote")),
                    notice: Some(format!("workflow graph unavailable: {err:#}")),
                }),
            };
            let _ = tx.send(loaded);
        });
    }

    fn start(&mut self) -> Result<()> {
        #[cfg(feature = "remote")]
        if self.remote.is_some() {
            return self.start_remote();
        }
        let pkg = self.catalog.selected()?.load()?;
        ensure!(
            self.pkg
                .as_ref()
                .is_some_and(|old| old.manifest.inputs == pkg.manifest.inputs),
            "Inputs changed · Esc then r to reload"
        );
        let inputs = self.inputs.parse(&pkg)?;
        self.workflow.reset(Some(graph::load_graph(&pkg, true)?));
        self.view.close_details();
        self.activity.scroll(false).follow();
        self.activity.scroll(true).follow();
        self.notice.clear();
        self.inputs = Inputs::new(&pkg);
        self.status = "Running".into();
        self.live = Some(Live::start(self.args.clone(), pkg, inputs));
        Ok(())
    }

    #[cfg(feature = "remote")]
    fn start_remote(&mut self) -> Result<()> {
        let meta = self
            .catalog
            .selected()?
            .remote
            .clone()
            .context("not a remote harness")?;
        ensure!(!meta.quarantined, "harness `{}` is quarantined", meta.id);
        if let Some(error) = meta.load_error.as_deref() {
            anyhow::bail!("harness `{}` failed to load: {error}", meta.id);
        }
        let inputs = self.inputs.values()?;
        let client = self
            .remote
            .clone()
            .context("remote daemon is not connected")?;
        if self.workflow.snapshot().is_none() {
            self.workflow.reset(Some(remote_graph(&meta.name)));
        }
        self.activity = Activity::default();
        self.view.close_details();
        self.activity.scroll(false).follow();
        self.activity.scroll(true).follow();
        self.notice.clear();
        self.inputs = Inputs::from_schema(&meta.inputs);
        self.status = "Running".into();
        self.link = Link::Connected;
        self.live = Some(Live::attach(client, meta.id, inputs));
        Ok(())
    }

    #[cfg(feature = "remote")]
    pub(super) fn follow_remote(&mut self, run_id: String) -> Result<()> {
        let meta = self
            .catalog
            .selected()?
            .remote
            .clone()
            .context("not a remote harness")?;
        let client = self
            .remote
            .clone()
            .context("remote daemon is not connected")?;
        if self.workflow.snapshot().is_none() {
            self.workflow.reset(Some(remote_graph(&meta.name)));
        }
        self.activity = Activity::default();
        self.view.close_details();
        self.activity.scroll(false).follow();
        self.activity.scroll(true).follow();
        self.notice.clear();
        self.status = "Running".into();
        self.link = Link::Connected;
        self.live = Some(Live::follow(client, run_id));
        Ok(())
    }

    fn show(&mut self, menu: Menu) {
        self.overlay = Some(Overlay::Picker(Picker::new(menu)));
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
            Some(Overlay::Picker(picker)) => Some(picker),
            _ => None,
        }
    }

    pub(super) fn doc(&self) -> Option<&Document> {
        match &self.overlay {
            Some(Overlay::Document(doc)) => Some(doc),
            _ => None,
        }
    }

    pub(super) fn runnable(&self) -> bool {
        self.pkg.is_some() || self.remote_selected()
    }

    pub(super) fn remote_selected(&self) -> bool {
        self.catalog
            .selected()
            .is_ok_and(|item| item.remote.is_some())
    }

    pub(super) fn overview_label(&self) -> Option<(String, Option<String>)> {
        if let Some(pkg) = &self.pkg {
            return Some((pkg.manifest.name.clone(), pkg.manifest.description.clone()));
        }
        if self.catalog.remote && self.catalog.items.is_empty() {
            return Some((
                "Empty catalog".into(),
                Some("Add a harness root, then reload.".into()),
            ));
        }
        let meta = self.catalog.selected().ok()?.remote.as_ref()?;
        Some((meta.id.clone(), meta.description.clone()))
    }

    pub(super) fn doc_mut(&mut self) -> Option<&mut Document> {
        match &mut self.overlay {
            Some(Overlay::Document(doc)) => Some(doc),
            _ => None,
        }
    }
}

fn remote_graph(name: &str) -> WorkflowGraph {
    let node = |id: &str, kind: NodeKind, label: &str| GraphNode {
        id: id.into(),
        kind,
        label: label.into(),
        file: "harness.lua".into(),
        line_start: 1,
        line_end: 1,
        meta: serde_json::Map::new(),
        subgraph: None,
    };
    WorkflowGraph {
        v: WORKFLOW_GRAPH_VERSION,
        harness: name.into(),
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
