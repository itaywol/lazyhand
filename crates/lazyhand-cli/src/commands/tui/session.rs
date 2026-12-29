use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use async_trait::async_trait;
use indexmap::IndexMap;
use lazyhand_format::WorkflowPackage;
#[cfg(feature = "remote")]
use lazyhand_policy::InteractionPayload;
use lazyhand_policy::{InteractionChannel, InteractionRequest, InteractionResponse};
use lazyhand_runtime::RunStatus;
#[cfg(feature = "remote")]
use lazyhand_telemetry::EventKind;
use lazyhand_telemetry::{EventSink, GraphEvent, TelemetryError};
use serde_json::Value;
use tokio::sync::{
    mpsc::{self, error::TryRecvError},
    oneshot,
};
use tokio_util::sync::CancellationToken;

use crate::commands::{
    evolve,
    run::{self, RunArgs},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Link {
    Local,
    #[cfg(feature = "remote")]
    Connected,
    #[cfg(feature = "remote")]
    Reconnecting,
}

impl Link {
    pub(super) fn reconnecting(self) -> bool {
        match self {
            #[cfg(feature = "remote")]
            Self::Reconnecting => true,
            _ => false,
        }
    }
}

pub(super) enum Update {
    Event(GraphEvent),
    #[cfg(feature = "remote")]
    Link(Link),
    #[cfg(feature = "remote")]
    Notice(String),
    Graph(lazyhand_format::Graph),
    #[cfg(feature = "remote")]
    Reset,
    Prompt(
        Box<InteractionRequest>,
        oneshot::Sender<InteractionResponse>,
    ),
    Cancel(String),
    #[cfg(feature = "remote")]
    Left {
        run_id: String,
        still_running: bool,
    },
    Done(Result<RunDone>),
    Authored(Result<evolve::Outcome>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RunDone {
    pub status: RunStatus,
    pub error: Option<String>,
    pub interrupted: bool,
}

impl RunDone {
    pub(super) fn local(status: RunStatus, error: Option<String>) -> Self {
        Self {
            status,
            error,
            interrupted: false,
        }
    }
}

struct Channel(mpsc::UnboundedSender<Update>);

impl EventSink for Channel {
    fn emit(&self, event: &GraphEvent) -> Result<(), TelemetryError> {
        let _ = self.0.send(Update::Event(event.clone()));
        Ok(())
    }
}

#[async_trait]
impl InteractionChannel for Channel {
    fn id(&self) -> &str {
        "tui"
    }

    fn is_terminal(&self) -> bool {
        true
    }

    fn records_answer(&self) -> bool {
        true
    }

    async fn finish(&self, request_id: &str, _end: lazyhand_policy::PromptEnd) {
        let _ = self.0.send(Update::Cancel(request_id.to_string()));
    }

    async fn request(&self, req: InteractionRequest, deadline: Duration) -> InteractionResponse {
        let (reply, response) = oneshot::channel();
        let payload = req.payload.clone();
        let _ = self.0.send(Update::Prompt(Box::new(req), reply));
        match tokio::time::timeout(deadline, response).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => InteractionResponse::closed_for(&payload, false),
            Err(_) => InteractionResponse::closed_for(&payload, true),
        }
    }
}

pub(super) struct Live {
    pub cancel: CancellationToken,
    pub started: Instant,
    pub updates: mpsc::UnboundedReceiver<Update>,
    pub owned: bool,
    pub authoring: bool,
    launching: bool,
}

impl Live {
    pub fn new(
        cancel: CancellationToken,
        updates: mpsc::UnboundedReceiver<Update>,
        owned: bool,
    ) -> Self {
        Self {
            cancel,
            started: Instant::now(),
            updates,
            owned,
            authoring: false,
            launching: false,
        }
    }

    pub fn awaiting_access(mut self, launching: bool, authoring: bool) -> Self {
        self.launching = launching;
        self.authoring = authoring;
        self
    }

    pub fn launching(&self) -> bool {
        self.launching
    }

    pub fn next_update(&mut self) -> Result<Update, TryRecvError> {
        let update = self.updates.try_recv();
        self.launching &= match &update {
            Err(TryRecvError::Empty) | Ok(Update::Graph(_) | Update::Cancel(_)) => true,
            Ok(Update::Prompt(request, _)) => request.project_access.is_some(),
            _ => false,
        };
        update
    }

    pub fn start(
        args: RunArgs,
        pkg: WorkflowPackage,
        inputs: IndexMap<String, Value>,
        restricted: bool,
    ) -> Self {
        let (tx, updates) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let channel = Arc::new(Channel(tx.clone()));
        tokio::spawn(async move {
            let update =
                match run::interactive_run(&args, &pkg, inputs, token, channel.clone(), channel)
                    .await
                {
                    Ok((_, Some(path))) => Update::Authored(Ok(evolve::Outcome::Draft(path))),
                    Ok((run, None))
                        if run.outputs["planning_paused"] == true
                            && evolve::install::is_author(pkg.root.as_std_path()) =>
                    {
                        Update::Authored(Ok(evolve::Outcome::Paused(run.run_id)))
                    }
                    Ok((run, None)) => Update::Done(Ok(RunDone::local(run.status, run.error))),
                    Err(err) => Update::Done(Err(err)),
                };
            let _ = tx.send(update);
        });
        Self::new(cancel, updates, true).awaiting_access(restricted, false)
    }

    pub fn author(
        args: RunArgs,
        request: evolve::Request,
        existing: Option<std::path::PathBuf>,
    ) -> Self {
        let (tx, updates) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let channel = Arc::new(Channel(tx.clone()));
        tokio::spawn(async move {
            let sink: Arc<dyn EventSink> = channel.clone();
            let channel: Arc<dyn InteractionChannel> = channel;
            let start_events = |pkg: &WorkflowPackage| {
                if let Ok(graph) = crate::commands::graph::load_graph(pkg, true) {
                    let _ = tx.send(Update::Graph(graph.for_authoring(true)));
                }
                Some(sink)
            };
            let result =
                evolve::author(args, request, existing, channel, start_events, token).await;
            let _ = tx.send(Update::Authored(result));
        });
        Self::new(cancel, updates, true).awaiting_access(true, true)
    }

    #[cfg(feature = "remote")]
    pub fn attach(
        client: Arc<crate::remote::RemoteClient>,
        workflow: String,
        inputs: IndexMap<String, Value>,
    ) -> Self {
        Self::drive(client, Some((workflow, inputs)), None, true)
    }

    #[cfg(feature = "remote")]
    pub fn follow(client: Arc<crate::remote::RemoteClient>, run_id: String) -> Self {
        Self::drive(client, None, Some(run_id), false)
    }

    #[cfg(feature = "remote")]
    fn drive(
        client: Arc<crate::remote::RemoteClient>,
        start: Option<(String, IndexMap<String, Value>)>,
        run_id: Option<String>,
        owned: bool,
    ) -> Self {
        let (tx, updates) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        tokio::spawn(async move {
            drive_remote(client, start, run_id, owned, token, tx).await;
        });
        Self::new(cancel, updates, owned)
    }
}

#[cfg(feature = "remote")]
async fn drive_remote(
    client: Arc<crate::remote::RemoteClient>,
    start: Option<(String, IndexMap<String, Value>)>,
    existing: Option<String>,
    owned: bool,
    cancel: CancellationToken,
    tx: mpsc::UnboundedSender<Update>,
) {
    use std::collections::HashSet;

    use crate::remote::{DaemonEvent, FollowItem, response_body};

    let (run_id, workflow) = if let Some(run_id) = existing {
        let workflow = client
            .run(&run_id)
            .await
            .ok()
            .map(|record| record.workflow)
            .unwrap_or_default();
        (run_id, workflow)
    } else {
        let Some((workflow, inputs)) = start else {
            let _ = tx.send(Update::Done(Err(anyhow::anyhow!("missing remote run"))));
            return;
        };
        let record = match client.start(&workflow, inputs).await {
            Ok(record) => record,
            Err(err) => {
                let _ = tx.send(Update::Done(Err(err)));
                return;
            }
        };
        (record.id, workflow)
    };
    if !workflow.is_empty() {
        match client.graph(&workflow).await {
            Ok(graph) => {
                let _ = tx.send(Update::Graph(graph));
            }
            Err(err) => {
                let _ = tx.send(Update::Notice(format!("graph unavailable: {err:#}")));
            }
        }
    }
    let mut follow = client.follow(&run_id, cancel.clone());
    let mut prompted = HashSet::new();
    let mut open_prompt: Option<(String, bool)> = None;
    loop {
        if cancel.is_cancelled() {
            finish_follow(&client, &run_id, owned, &tx).await;
            return;
        }
        match follow.next().await {
            Ok(None) => {
                if cancel.is_cancelled() {
                    finish_follow(&client, &run_id, owned, &tx).await;
                    return;
                }
                let _ = tx.send(Update::Done(finish_from_record(&client, &run_id).await));
                return;
            }
            Ok(Some(FollowItem::Connected)) => {
                let _ = tx.send(Update::Link(Link::Connected));
            }
            Ok(Some(FollowItem::Reconnecting)) => {
                let _ = tx.send(Update::Link(Link::Reconnecting));
            }
            Ok(Some(FollowItem::Event(event))) => match *event {
                DaemonEvent::Workflow { event, .. } => {
                    if let Some(request_id) = resolved_prompt_id(&event, open_prompt.as_ref()) {
                        open_prompt = None;
                        let _ = tx.send(Update::Cancel(request_id));
                    }
                    let finished = event.is_root_finished();
                    let status = event
                        .root_finished_status()
                        .unwrap_or(lazyhand_telemetry::RunFinishedStatus::Error);
                    let error = event
                        .data
                        .get("error")
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                        .map(str::to_string);
                    let _ = tx.send(Update::Event(event));
                    if finished {
                        let _ = tx.send(Update::Done(Ok(finish_status(status, error))));
                        return;
                    }
                }
                DaemonEvent::Interaction { data, .. } => {
                    let Ok(request) = serde_json::from_value::<InteractionRequest>(data) else {
                        continue;
                    };
                    let request_id = request.request_id.clone();
                    if !prompted.insert(request_id.clone()) {
                        continue;
                    }
                    let is_approval =
                        matches!(request.payload, InteractionPayload::Approval { .. });
                    open_prompt = Some((request_id.clone(), is_approval));
                    let (reply_tx, reply_rx) = oneshot::channel();
                    if tx
                        .send(Update::Prompt(Box::new(request), reply_tx))
                        .is_err()
                    {
                        return;
                    }
                    let client = Arc::clone(&client);
                    let updates = tx.clone();
                    tokio::spawn(async move {
                        if let Ok(answer) = reply_rx.await
                            && let Err(err) =
                                client.answer(&request_id, &response_body(&answer)).await
                        {
                            let _ =
                                updates.send(Update::Notice(format!("approval failed: {err:#}")));
                        }
                    });
                }
                DaemonEvent::Reset { .. } => {
                    let _ = tx.send(Update::Reset);
                }
            },
            Err(err) => {
                let _ = tx.send(Update::Done(Err(err)));
                return;
            }
        }
    }
}

#[cfg(feature = "remote")]
fn resolved_prompt_id(event: &GraphEvent, open: Option<&(String, bool)>) -> Option<String> {
    let (request_id, is_approval) = open?;
    match event.event {
        EventKind::InteractionResolved
            if event.data.get("request_id").and_then(Value::as_str) == Some(request_id) =>
        {
            Some(request_id.clone())
        }
        EventKind::ApprovalResolved if *is_approval => Some(request_id.clone()),
        EventKind::RunFinished if event.is_root_finished() => Some(request_id.clone()),
        _ => None,
    }
}

#[cfg(feature = "remote")]
async fn finish_follow(
    client: &crate::remote::RemoteClient,
    run_id: &str,
    owned: bool,
    tx: &mpsc::UnboundedSender<Update>,
) {
    if owned {
        finish_cancel(client, run_id).await;
        let _ = tx.send(Update::Done(Ok(RunDone::local(RunStatus::Cancelled, None))));
        return;
    }
    let still_running = client
        .run(run_id)
        .await
        .map(|record| record.status == "running")
        .unwrap_or(true);
    let _ = tx.send(Update::Left {
        run_id: run_id.to_string(),
        still_running,
    });
}

#[cfg(feature = "remote")]
async fn finish_cancel(client: &crate::remote::RemoteClient, run_id: &str) {
    let _ = tokio::time::timeout(Duration::from_secs(2), client.cancel(run_id)).await;
}

#[cfg(feature = "remote")]
async fn finish_from_record(client: &crate::remote::RemoteClient, run_id: &str) -> Result<RunDone> {
    match client.run(run_id).await {
        Ok(record) => Ok(finish_status(
            lazyhand_telemetry::RunFinishedStatus::parse(&record.status)
                .unwrap_or(lazyhand_telemetry::RunFinishedStatus::Error),
            record.error,
        )),
        Err(err) => Err(err),
    }
}

#[cfg(feature = "remote")]
fn finish_status(status: lazyhand_telemetry::RunFinishedStatus, error: Option<String>) -> RunDone {
    match status {
        lazyhand_telemetry::RunFinishedStatus::Ok => RunDone::local(RunStatus::Ok, None),
        lazyhand_telemetry::RunFinishedStatus::Cancelled => {
            RunDone::local(RunStatus::Cancelled, error)
        }
        lazyhand_telemetry::RunFinishedStatus::Interrupted => RunDone {
            status: RunStatus::Error,
            error: error.or_else(|| Some("interrupted".into())),
            interrupted: true,
        },
        lazyhand_telemetry::RunFinishedStatus::Error => {
            RunDone::local(RunStatus::Error, error.or_else(|| Some("failed".into())))
        }
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
