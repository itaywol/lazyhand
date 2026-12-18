use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use async_trait::async_trait;
use indexmap::IndexMap;
use lazyhand_format::HarnessPackage;
use lazyhand_policy::{
    ApprovalOutcome, ApprovalScope, InputStatus, InteractionChannel, InteractionPayload,
    InteractionRequest, InteractionResponse,
};
use lazyhand_runtime::RunStatus;
use lazyhand_telemetry::{EventSink, TelemetryError, WorkflowEvent};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::commands::run::{self, RunArgs};

pub(super) enum Update {
    Event(WorkflowEvent),
    Prompt(
        Box<InteractionRequest>,
        oneshot::Sender<InteractionResponse>,
    ),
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

    async fn request(&self, req: InteractionRequest, deadline: Duration) -> InteractionResponse {
        let (reply, response) = oneshot::channel();
        let approval = matches!(req.payload, InteractionPayload::Approval { .. });
        let _ = self.0.send(Update::Prompt(Box::new(req), reply));
        let timeout = match tokio::time::timeout(deadline, response).await {
            Ok(Ok(answer)) => return answer,
            Ok(Err(_)) => false,
            Err(_) => true,
        };
        if approval {
            InteractionResponse::Approval {
                outcome: if timeout {
                    ApprovalOutcome::Timeout
                } else {
                    ApprovalOutcome::Unavailable
                },
                scope: ApprovalScope::Once,
                persist: None,
            }
        } else {
            InteractionResponse::UserInput {
                status: if timeout {
                    InputStatus::Timeout
                } else {
                    InputStatus::Unavailable
                },
                value: Value::Null,
            }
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
}

impl Drop for Live {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
