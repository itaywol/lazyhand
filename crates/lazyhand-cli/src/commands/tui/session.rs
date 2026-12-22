use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use async_trait::async_trait;
use indexmap::IndexMap;
use lazyhand_format::HarnessPackage;
use lazyhand_policy::{
    InteractionChannel, InteractionPayload, InteractionRequest, InteractionResponse,
};
use lazyhand_runtime::RunStatus;
#[cfg(feature = "remote")]
use lazyhand_telemetry::EventKind;
use lazyhand_telemetry::{EventSink, TelemetryError, WorkflowEvent};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::commands::run::{self, RunArgs};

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
    Event(WorkflowEvent),
    #[cfg(feature = "remote")]
    Link(Link),
    #[cfg(feature = "remote")]
    Notice(String),
    Prompt(
        Box<InteractionRequest>,
        oneshot::Sender<InteractionResponse>,
    ),
    Cancel(String),
    Done(Result<(RunStatus, Option<String>)>),
}

struct Channel(mpsc::UnboundedSender<Update>);

impl EventSink for Channel {
    fn emit(&self, event: &WorkflowEvent) -> Result<(), TelemetryError> {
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
        let approval = matches!(req.payload, InteractionPayload::Approval { .. });
        let _ = self.0.send(Update::Prompt(Box::new(req), reply));
        match tokio::time::timeout(deadline, response).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => InteractionResponse::closed(approval, false),
            Err(_) => InteractionResponse::closed(approval, true),
        }
    }
}

pub(super) struct Live {
    pub cancel: CancellationToken,
    pub started: Instant,
    pub updates: mpsc::UnboundedReceiver<Update>,
}

impl Live {
    pub fn start(args: RunArgs, pkg: HarnessPackage, inputs: IndexMap<String, Value>) -> Self {
        let (tx, updates) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let channel = Arc::new(Channel(tx.clone()));
        tokio::spawn(async move {
            let result = run::interactive_run(&args, &pkg, inputs, token, channel.clone(), channel)
                .await
                .map(|r| (r.status, r.error));
            let _ = tx.send(Update::Done(result));
        });
        Self {
            cancel,
            started: Instant::now(),
            updates,
        }
    }

    #[cfg(feature = "remote")]
    pub fn attach(
        client: Arc<crate::remote::RemoteClient>,
        harness: String,
        inputs: IndexMap<String, Value>,
    ) -> Self {
        let (tx, updates) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        tokio::spawn(async move {
            drive_remote(client, harness, inputs, token, tx).await;
        });
        Self {
            cancel,
            started: Instant::now(),
            updates,
        }
    }
}

#[cfg(feature = "remote")]
async fn drive_remote(
    client: Arc<crate::remote::RemoteClient>,
    harness: String,
    inputs: IndexMap<String, Value>,
    cancel: CancellationToken,
    tx: mpsc::UnboundedSender<Update>,
) {
    use std::collections::HashSet;

    use crate::remote::{DaemonEvent, FollowItem, response_body};

    let record = match client.start(&harness, inputs).await {
        Ok(record) => record,
        Err(err) => {
            let _ = tx.send(Update::Done(Err(err)));
            return;
        }
    };
    let run_id = record.id;
    let mut follow = client.follow(&run_id, cancel.clone());
    let mut prompted = HashSet::new();
    let mut open_prompt: Option<(String, bool)> = None;
    loop {
        if cancel.is_cancelled() {
            let _ = client.cancel(&run_id).await;
            let _ = tx.send(Update::Done(Ok((RunStatus::Cancelled, None))));
            return;
        }
        match follow.next().await {
            Ok(None) => {
                if cancel.is_cancelled() {
                    let _ = client.cancel(&run_id).await;
                    let _ = tx.send(Update::Done(Ok((RunStatus::Cancelled, None))));
                }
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
                    let finished = event.event == lazyhand_telemetry::EventKind::RunFinished
                        && event.parent_span_id.is_none();
                    let status = event
                        .data
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("error")
                        .to_string();
                    let _ = tx.send(Update::Event(event));
                    if finished {
                        let run_status = match status.as_str() {
                            "ok" => RunStatus::Ok,
                            "cancelled" => RunStatus::Cancelled,
                            _ => RunStatus::Error,
                        };
                        let error = if run_status == RunStatus::Ok {
                            None
                        } else {
                            client.run(&run_id).await.ok().and_then(|run| run.error)
                        };
                        let _ = tx.send(Update::Done(Ok((run_status, error))));
                        return;
                    }
                }
                DaemonEvent::Interaction { data, .. } => {
                    let Some(request_id) = data
                        .get("request_id")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                    else {
                        continue;
                    };
                    if !prompted.insert(request_id.clone()) {
                        continue;
                    }
                    let found = tokio::select! {
                        _ = cancel.cancelled() => {
                            let _ = client.cancel(&run_id).await;
                            let _ = tx.send(Update::Done(Ok((RunStatus::Cancelled, None))));
                            return;
                        }
                        found = find_approval(&client, &request_id) => found,
                    };
                    let Some(request) = found else {
                        let _ = tx.send(Update::Notice(format!(
                            "pending prompt `{request_id}` was not listed"
                        )));
                        continue;
                    };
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
                DaemonEvent::Reset { .. } => {}
            },
            Err(err) => {
                let _ = tx.send(Update::Done(Err(err)));
                return;
            }
        }
    }
}

#[cfg(feature = "remote")]
fn resolved_prompt_id(event: &WorkflowEvent, open: Option<&(String, bool)>) -> Option<String> {
    let (request_id, is_approval) = open?;
    match event.event {
        EventKind::InteractionResolved
            if event.data.get("request_id").and_then(Value::as_str) == Some(request_id) =>
        {
            Some(request_id.clone())
        }
        EventKind::ApprovalResolved if *is_approval => Some(request_id.clone()),
        EventKind::RunFinished if event.parent_span_id.is_none() => Some(request_id.clone()),
        _ => None,
    }
}

#[cfg(feature = "remote")]
async fn find_approval(
    client: &crate::remote::RemoteClient,
    request_id: &str,
) -> Option<InteractionRequest> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        if let Ok(pending) = client.approvals().await
            && let Some(request) = pending
                .into_iter()
                .find(|request| request.request_id == request_id)
        {
            return Some(request);
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
