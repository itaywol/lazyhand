use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::approval::{ApprovalDecision, ApprovalOutcome, ApprovalRequest, ApprovalScope};

pub const INTERACTION_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InteractionRequest {
    pub v: u32,
    pub request_id: String,
    pub run_id: String,
    pub step_id: Option<String>,
    /// Absolute deadline in Unix milliseconds.
    pub deadline_ms: u64,
    pub payload: InteractionPayload,
}

impl InteractionRequest {
    pub fn new(run_id: &str, payload: InteractionPayload, deadline: Duration) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Self {
            v: INTERACTION_VERSION,
            request_id: format!("{run_id}-{}", NEXT.fetch_add(1, Ordering::Relaxed)),
            run_id: run_id.to_owned(),
            step_id: None,
            deadline_ms: elapsed
                .saturating_add(deadline)
                .as_millis()
                .try_into()
                .unwrap_or(u64::MAX),
            payload,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InteractionPayload {
    Approval {
        request: ApprovalRequest,
        allow_persist: bool,
    },
    UserInput {
        prompt: String,
        input: InputSpec,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersistTarget {
    Overrides,
    Manifest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    Text,
    Confirm,
    Choice,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputSpec {
    #[serde(rename = "type")]
    pub kind: InputKind,
    pub options: Vec<String>,
    pub default: Option<Value>,
    pub fallback_default: bool,
    pub secret: bool,
}

impl InputSpec {
    pub fn accepts(&self, value: &Value) -> bool {
        match self.kind {
            InputKind::Text => value.is_string(),
            InputKind::Confirm => value.is_boolean(),
            InputKind::Choice => value
                .as_str()
                .is_some_and(|v| self.options.iter().any(|s| s == v)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputStatus {
    Answered,
    Cancelled,
    Timeout,
    Unavailable,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InteractionResponse {
    Approval {
        outcome: ApprovalOutcome,
        scope: ApprovalScope,
        persist: Option<PersistTarget>,
    },
    UserInput {
        status: InputStatus,
        value: Value,
    },
}

impl InteractionResponse {
    pub fn unanswered(status: InputStatus) -> Self {
        Self::UserInput {
            status,
            value: Value::Null,
        }
    }

    pub fn closed(approval: bool, timed_out: bool) -> Self {
        if approval {
            ApprovalDecision::once(if timed_out {
                ApprovalOutcome::Timeout
            } else {
                ApprovalOutcome::Unavailable
            })
            .into()
        } else {
            Self::unanswered(if timed_out {
                InputStatus::Timeout
            } else {
                InputStatus::Unavailable
            })
        }
    }
}

impl From<ApprovalDecision> for InteractionResponse {
    fn from(decision: ApprovalDecision) -> Self {
        Self::Approval {
            outcome: decision.outcome,
            scope: decision.scope,
            persist: decision.persist,
        }
    }
}

#[async_trait]
pub trait InteractionChannel: Send + Sync {
    fn id(&self) -> &str;
    fn is_terminal(&self) -> bool {
        false
    }
    fn matches_raw_target(&self) -> bool {
        false
    }
    async fn request(&self, req: InteractionRequest, deadline: Duration) -> InteractionResponse;

    async fn ask(&self, request: ApprovalRequest, deadline: Duration) -> ApprovalDecision {
        let run_id = request.run_id.clone();
        let req = InteractionRequest::new(
            &run_id,
            InteractionPayload::Approval {
                request,
                allow_persist: false,
            },
            deadline,
        );
        match self.request(req, deadline).await {
            InteractionResponse::Approval { outcome, scope, .. } => ApprovalDecision {
                outcome,
                scope,
                persist: None,
            },
            _ => ApprovalDecision::once(ApprovalOutcome::Unavailable),
        }
    }
}
