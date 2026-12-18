use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use async_trait::async_trait;
use crossterm::event::KeyCode;
use indexmap::IndexMap;
use lazyhand_format::HarnessPackage;
use lazyhand_policy::{
    ApprovalOutcome, ApprovalScope, InputKind, InputStatus, InteractionChannel, InteractionPayload,
    InteractionRequest, InteractionResponse, PersistTarget,
};
use lazyhand_runtime::RunStatus;
use lazyhand_telemetry::{EventSink, TelemetryError, WorkflowEvent};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::commands::run::{self, RunArgs};

pub(super) enum Update {
    Event(WorkflowEvent),
    Prompt(Box<Prompt>),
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
        let choice = match &req.payload {
            InteractionPayload::UserInput { input, .. } if !input.secret => input
                .options
                .iter()
                .position(|s| input.default.as_ref().is_some_and(|v| v == s))
                .unwrap_or(0),
            _ => 0,
        };
        let _ = self.0.send(Update::Prompt(Box::new(Prompt {
            req,
            reply,
            text: Zeroizing::default(),
            choice,
            scroll: 0,
        })));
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

pub(super) struct Prompt {
    pub req: InteractionRequest,
    pub reply: oneshot::Sender<InteractionResponse>,
    pub text: Zeroizing<String>,
    pub choice: usize,
    pub scroll: u16,
}

impl Prompt {
    pub fn key(&mut self, key: KeyCode) -> Option<InteractionResponse> {
        use KeyCode::*;
        match key {
            PageDown => self.scroll = self.scroll.saturating_add(3),
            PageUp => self.scroll = self.scroll.saturating_sub(3),
            _ => {}
        }
        match &self.req.payload {
            InteractionPayload::Approval { allow_persist, .. } => {
                let (scope, persist) = match key {
                    Char('y' | 'n') | Esc => (ApprovalScope::Once, None),
                    Char('a') => (ApprovalScope::Run, None),
                    Char('o') if *allow_persist => {
                        (ApprovalScope::Run, Some(PersistTarget::Overrides))
                    }
                    Char('m') if *allow_persist => {
                        (ApprovalScope::Run, Some(PersistTarget::Manifest))
                    }
                    _ => return None,
                };
                Some(InteractionResponse::Approval {
                    outcome: if matches!(key, Char('n') | Esc) {
                        ApprovalOutcome::Denied
                    } else {
                        ApprovalOutcome::Approved
                    },
                    scope,
                    persist,
                })
            }
            InteractionPayload::UserInput { input, .. } => {
                if key == Esc {
                    return Some(InteractionResponse::UserInput {
                        status: InputStatus::Cancelled,
                        value: Value::Null,
                    });
                }
                let value = match (input.kind, key) {
                    (InputKind::Choice, Up | Down) => {
                        self.choice = super::next(self.choice, input.options.len(), key == Down);
                        return None;
                    }
                    (InputKind::Choice, Enter) => {
                        Value::String(input.options.get(self.choice)?.clone())
                    }
                    (InputKind::Confirm, Char('y' | 'n')) => Value::Bool(key == Char('y')),
                    (InputKind::Confirm, Enter) if input.default.is_some() => Value::Null,
                    (InputKind::Text, Enter) if self.text.is_empty() && input.default.is_some() => {
                        Value::Null
                    }
                    (InputKind::Text, Enter) => Value::String(self.text.to_string()),
                    (InputKind::Text, Char(c)) => {
                        self.text.push(c);
                        return None;
                    }
                    (InputKind::Text, Backspace) => {
                        self.text.pop();
                        return None;
                    }
                    _ => return None,
                };
                Some(InteractionResponse::UserInput {
                    status: InputStatus::Answered,
                    value,
                })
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
