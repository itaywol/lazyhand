use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio_util::sync::CancellationToken;

use crate::approval::{ApprovalDecision, ApprovalOutcome, ApprovalRequest, ApprovalScope};

pub const INTERACTION_VERSION: u32 = 1;

/// One budget for showing a prompt's final outcome after it ends.
pub const PROMPT_CLEANUP_CAP: Duration = Duration::from_secs(2);

/// How a prompt ended. The shared layer decides this once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptEnd {
    /// This channel or another leg answered. The label is [`interaction_resolution`].
    /// `source` is the answering channel id when a channel answered.
    Answered {
        resolution: &'static str,
        source: Option<String>,
    },
    Expired,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InteractionRequest {
    pub v: u32,
    pub request_id: String,
    pub run_id: String,
    pub step_id: Option<String>,
    /// Absolute deadline in Unix milliseconds.
    pub deadline_ms: u64,
    pub payload: InteractionPayload,
    /// Local host context, never supplied by Lua or a remote request.
    #[serde(skip)]
    pub project_access: Option<Box<ProjectAccess>>,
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
            project_access: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProjectAccess {
    pub workflow: String,
    pub source: std::path::PathBuf,
    pub target: std::path::PathBuf,
    pub warnings: Vec<String>,
    pub details: Vec<(&'static str, String)>,
}

impl ProjectAccess {
    pub fn summary(&self) -> String {
        let mut lines = vec![
            format!("Run {} in this folder?", self.workflow),
            format!("Run in: {}", self.target.display()),
            format!("Workflow source: {}", self.source.display()),
        ];
        lines.extend(self.warnings.iter().map(|text| format!("Warning: {text}")));
        lines.extend(
            self.details
                .iter()
                .map(|(label, value)| format!("{label}: {value}")),
        );
        lines.join("\n")
    }

    pub fn request(self, timeout: Duration) -> InteractionRequest {
        let prompt = format!(
            "{}\n\nCancel stops before the workflow starts. Once allows only this run.\nRemember allows this workflow version in this folder with these settings.",
            self.summary()
        );
        let mut req = InteractionRequest::new(
            "consent",
            InteractionPayload::UserInput {
                prompt,
                input: InputSpec {
                    kind: InputKind::Choice,
                    options: vec!["cancel".into(), "once".into(), "remember".into()],
                    default: Some(Value::String("cancel".into())),
                    fallback_default: true,
                    secret: false,
                },
            },
            timeout,
        );
        req.project_access = Some(Box::new(self));
        req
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
    PlanReview {
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        content: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path_hint: Option<String>,
    },
    StepDebug {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<Value>,
        prior: Value,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanDecision {
    Accept,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum StepDebugAction {
    Continue,
    Override {
        value: Value,
    },
    Skip {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<Value>,
    },
    Abort,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersistTarget {
    Overrides,
    Manifest,
    Personal,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InteractionResponse {
    Approval {
        outcome: ApprovalOutcome,
        scope: ApprovalScope,
        persist: Option<PersistTarget>,
        /// Channel id that answered. Absent when nobody answered.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
    },
    UserInput {
        status: InputStatus,
        value: Value,
        /// Channel id that answered. Absent when nobody answered.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
    },
    PlanReview {
        decision: PlanDecision,
        content: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        feedback: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
    },
    StepDebug {
        action: StepDebugAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
    },
}

impl InteractionResponse {
    pub fn unanswered(status: InputStatus) -> Self {
        Self::UserInput {
            status,
            value: Value::Null,
            source: None,
        }
    }

    /// Channel id that answered, if a channel answered.
    pub fn source(&self) -> Option<&str> {
        match self {
            Self::Approval { source, .. }
            | Self::UserInput { source, .. }
            | Self::PlanReview { source, .. }
            | Self::StepDebug { source, .. } => source.as_deref(),
        }
    }

    /// Record the answering channel. A source already set by a nested leg wins.
    pub fn set_source(&mut self, id: impl Into<String>) {
        let slot = match self {
            Self::Approval { source, .. }
            | Self::UserInput { source, .. }
            | Self::PlanReview { source, .. }
            | Self::StepDebug { source, .. } => source,
        };
        if slot.is_none() {
            *slot = Some(id.into());
        }
    }

    pub fn answered(&self) -> bool {
        match self {
            Self::Approval { outcome, .. } => {
                matches!(outcome, ApprovalOutcome::Approved | ApprovalOutcome::Denied)
            }
            Self::UserInput { status, .. } => matches!(status, InputStatus::Answered),
            Self::PlanReview { .. } | Self::StepDebug { .. } => true,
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

    pub fn closed_for(payload: &InteractionPayload, timed_out: bool) -> Self {
        match payload {
            InteractionPayload::Approval { .. } => Self::closed(true, timed_out),
            InteractionPayload::UserInput { .. } => Self::closed(false, timed_out),
            InteractionPayload::PlanReview { content, .. } => Self::PlanReview {
                decision: PlanDecision::Deny,
                content: content.clone(),
                feedback: None,
                source: None,
            },
            InteractionPayload::StepDebug { .. } => Self::StepDebug {
                action: StepDebugAction::Abort,
                note: None,
                source: None,
            },
        }
    }
}

pub fn interaction_resolution(response: &InteractionResponse) -> &'static str {
    match response {
        InteractionResponse::Approval { outcome, scope, .. } => match outcome {
            ApprovalOutcome::Approved if *scope == ApprovalScope::Run => "approved for this run",
            ApprovalOutcome::Approved => "approved",
            ApprovalOutcome::Denied => "denied",
            ApprovalOutcome::Timeout => "expired",
            ApprovalOutcome::Unavailable => "unavailable",
        },
        InteractionResponse::UserInput { status, .. } => match status {
            InputStatus::Answered => "answered",
            InputStatus::Cancelled => "cancelled",
            InputStatus::Timeout => "expired",
            InputStatus::Unavailable => "unavailable",
        },
        InteractionResponse::PlanReview { decision, .. } => match decision {
            PlanDecision::Accept => "accepted",
            PlanDecision::Deny => "denied",
        },
        InteractionResponse::StepDebug { action, .. } => match action {
            StepDebugAction::Continue => "continued",
            StepDebugAction::Override { .. } => "overridden",
            StepDebugAction::Skip { .. } => "skipped",
            StepDebugAction::Abort => "aborted",
        },
    }
}

impl From<ApprovalDecision> for InteractionResponse {
    fn from(decision: ApprovalDecision) -> Self {
        Self::Approval {
            outcome: decision.outcome,
            scope: decision.scope,
            persist: decision.persist,
            source: None,
        }
    }
}

/// A destination that can show an approval or input prompt.
///
/// The shared layer owns the deadline, the single final outcome, and one
/// [`PROMPT_CLEANUP_CAP`] budget. [`await_prompt`] calls [`InteractionChannel::request`],
/// then [`InteractionChannel::finish`] with how that prompt ended: answered
/// (including by another channel), expired, or cancelled. A channel implements
/// `request` to show the prompt and `finish` to show that outcome. `finish` must
/// be safe to call more than once for the same `request_id`; later calls do
/// nothing. A channel with nothing to update returns immediately.
#[async_trait]
pub trait InteractionChannel: Send + Sync {
    fn id(&self) -> &str;
    fn is_terminal(&self) -> bool {
        false
    }
    /// This channel fans an interaction out to more than one destination.
    fn fans_out(&self) -> bool {
        false
    }
    fn matches_raw_target(&self) -> bool {
        false
    }
    /// Whether a decisive response from this channel names it as the answerer.
    /// Automated and test channels leave the default, which records no answerer.
    fn records_answer(&self) -> bool {
        false
    }
    /// Swap a nested terminal leg and keep every other leg. Returns false when
    /// this channel has no terminal leg, so the caller replaces it wholesale.
    fn replace_terminal_leg(&self, _channel: &Arc<dyn InteractionChannel>) -> bool {
        false
    }
    async fn request(&self, req: InteractionRequest, deadline: Duration) -> InteractionResponse;

    /// Show how the prompt for `request_id` ended.
    async fn finish(&self, request_id: &str, end: PromptEnd);

    async fn ask(&self, request: ApprovalRequest, deadline: Duration) -> ApprovalDecision
    where
        Self: Sized,
    {
        let run_id = request.run_id.clone();
        let req = InteractionRequest::new(
            &run_id,
            InteractionPayload::Approval {
                request,
                allow_persist: false,
            },
            deadline,
        );
        match await_prompt(self, req, deadline, None).await {
            InteractionResponse::Approval {
                outcome,
                scope,
                source,
                ..
            } => ApprovalDecision {
                outcome,
                scope,
                persist: None,
                source,
            },
            _ => ApprovalDecision::once(ApprovalOutcome::Unavailable),
        }
    }
}

/// Wait for a prompt, then tell the channel how it ended.
///
/// The deadline and an optional run cancellation are owned here. After the
/// prompt ends, cleanup uses one [`PROMPT_CLEANUP_CAP`] budget. A responsive
/// channel returns the timeout at the deadline; an unresponsive cleanup stops
/// when that budget is gone.
pub async fn await_prompt(
    channel: &dyn InteractionChannel,
    req: InteractionRequest,
    deadline: Duration,
    cancel: Option<&CancellationToken>,
) -> InteractionResponse {
    let request_id = req.request_id.clone();
    let payload = req.payload.clone();
    let stopped = {
        let request = channel.request(req, deadline);
        tokio::pin!(request);
        let timer = tokio::time::sleep(deadline);
        tokio::pin!(timer);
        if let Some(cancel) = cancel {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => None,
                response = &mut request => Some(Ok(response)),
                _ = &mut timer => Some(Err(())),
            }
        } else {
            tokio::select! {
                biased;
                response = &mut request => Some(Ok(response)),
                _ = &mut timer => Some(Err(())),
            }
        }
    };
    let (response, end) = match stopped {
        None => (
            match &payload {
                InteractionPayload::Approval { .. } => InteractionResponse::closed(true, false),
                InteractionPayload::UserInput { .. } => {
                    InteractionResponse::unanswered(InputStatus::Cancelled)
                }
                other => InteractionResponse::closed_for(other, false),
            },
            PromptEnd::Cancelled,
        ),
        Some(Ok(mut response)) => {
            if response.answered()
                && response.source().is_none()
                && channel.records_answer()
                && !channel.fans_out()
            {
                response.set_source(channel.id());
            }
            let end = prompt_end(&response);
            (response, end)
        }
        Some(Err(_)) => (
            InteractionResponse::closed_for(&payload, true),
            PromptEnd::Expired,
        ),
    };
    settle_prompt(channel, &request_id, end).await;
    response
}

/// Tell `channel` how a prompt ended, waiting at most [`PROMPT_CLEANUP_CAP`].
pub async fn settle_prompt(channel: &dyn InteractionChannel, request_id: &str, end: PromptEnd) {
    let _ = tokio::time::timeout(PROMPT_CLEANUP_CAP, channel.finish(request_id, end)).await;
}

fn prompt_end(response: &InteractionResponse) -> PromptEnd {
    match response {
        InteractionResponse::Approval {
            outcome: ApprovalOutcome::Timeout,
            ..
        }
        | InteractionResponse::UserInput {
            status: InputStatus::Timeout,
            ..
        } => PromptEnd::Expired,
        InteractionResponse::UserInput {
            status: InputStatus::Cancelled,
            ..
        } => PromptEnd::Cancelled,
        other => PromptEnd::Answered {
            resolution: interaction_resolution(other),
            source: other.source().map(str::to_owned),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Instant;

    use super::*;
    use crate::{ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalScope};

    struct Fake {
        ends: Mutex<Vec<PromptEnd>>,
        hang: bool,
        slow: bool,
    }

    impl Fake {
        fn new(hang: bool, slow: bool) -> Self {
            Self {
                ends: Mutex::new(Vec::new()),
                hang,
                slow,
            }
        }
    }

    #[async_trait]
    impl InteractionChannel for Fake {
        fn id(&self) -> &str {
            "fake"
        }

        fn records_answer(&self) -> bool {
            true
        }

        async fn request(
            &self,
            _req: InteractionRequest,
            _deadline: Duration,
        ) -> InteractionResponse {
            if self.hang {
                std::future::pending::<()>().await;
            }
            ApprovalDecision::once(ApprovalOutcome::Denied).into()
        }

        async fn finish(&self, _request_id: &str, end: PromptEnd) {
            if self.slow {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
            self.ends.lock().unwrap().push(end);
        }
    }

    fn approval_req(deadline: Duration) -> InteractionRequest {
        InteractionRequest::new(
            "run-1",
            InteractionPayload::Approval {
                request: ApprovalRequest {
                    kind: ApprovalKind::Action,
                    action: None,
                    reason: "need access".into(),
                    run_id: "run-1".into(),
                    details: Value::Null,
                },
                allow_persist: false,
            },
            deadline,
        )
    }

    #[tokio::test]
    async fn expired_prompt_is_finished_at_the_deadline() {
        let channel = Fake::new(true, false);
        let deadline = Duration::from_millis(80);
        let started = Instant::now();
        let response = await_prompt(&channel, approval_req(deadline), deadline, None).await;
        let elapsed = started.elapsed();
        assert!(matches!(
            response,
            InteractionResponse::Approval {
                outcome: ApprovalOutcome::Timeout,
                ..
            }
        ));
        assert_eq!(
            channel.ends.lock().unwrap().as_slice(),
            [PromptEnd::Expired]
        );
        assert!(elapsed >= deadline, "{elapsed:?}");
        assert!(
            elapsed < deadline + Duration::from_millis(400),
            "{elapsed:?}"
        );
    }

    #[tokio::test]
    async fn cancelled_prompt_is_finished() {
        let channel = Fake::new(true, false);
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            token.cancel();
        });
        let response = await_prompt(
            &channel,
            approval_req(Duration::from_secs(2)),
            Duration::from_secs(2),
            Some(&cancel),
        )
        .await;
        assert!(matches!(
            response,
            InteractionResponse::Approval {
                outcome: ApprovalOutcome::Unavailable,
                ..
            }
        ));
        assert_eq!(
            channel.ends.lock().unwrap().as_slice(),
            [PromptEnd::Cancelled]
        );
    }

    #[tokio::test]
    async fn answer_elsewhere_finishes_the_other_leg() {
        let local = Arc::new(Fake::new(false, false));
        let remote = Arc::new(Fake::new(true, false));
        let composite = crate::CompositeInteractionChannel::new(vec![
            local.clone() as Arc<dyn InteractionChannel>,
            remote.clone() as Arc<dyn InteractionChannel>,
        ]);
        let response = await_prompt(
            &composite,
            approval_req(Duration::from_secs(2)),
            Duration::from_secs(2),
            None,
        )
        .await;
        assert!(matches!(
            response,
            InteractionResponse::Approval {
                outcome: ApprovalOutcome::Denied,
                scope: ApprovalScope::Once,
                ..
            }
        ));
        assert!(remote.ends.lock().unwrap().iter().any(|end| matches!(
            end,
            PromptEnd::Answered {
                resolution: "denied",
                ..
            }
        )));
    }

    #[tokio::test]
    async fn slow_cleanup_stops_at_the_cap() {
        let channel = Fake::new(true, true);
        let deadline = Duration::from_millis(40);
        let started = Instant::now();
        let response = await_prompt(&channel, approval_req(deadline), deadline, None).await;
        let elapsed = started.elapsed();
        assert!(matches!(
            response,
            InteractionResponse::Approval {
                outcome: ApprovalOutcome::Timeout,
                ..
            }
        ));
        assert!(
            elapsed < deadline + PROMPT_CLEANUP_CAP + Duration::from_millis(400),
            "{elapsed:?}"
        );
        assert!(channel.ends.lock().unwrap().is_empty());
    }

    struct Gate {
        ends: Mutex<Vec<PromptEnd>>,
        response: InteractionResponse,
        wait: bool,
        notify: tokio::sync::Notify,
        slow_finish: bool,
    }

    impl Gate {
        fn new(response: InteractionResponse, wait: bool, slow_finish: bool) -> Self {
            Self {
                ends: Mutex::new(Vec::new()),
                response,
                wait,
                notify: tokio::sync::Notify::new(),
                slow_finish,
            }
        }
    }

    #[async_trait]
    impl InteractionChannel for Gate {
        fn id(&self) -> &str {
            "gate"
        }

        fn records_answer(&self) -> bool {
            true
        }

        async fn request(
            &self,
            _req: InteractionRequest,
            _deadline: Duration,
        ) -> InteractionResponse {
            if self.wait {
                self.notify.notified().await;
            }
            self.response.clone()
        }

        async fn finish(&self, _request_id: &str, end: PromptEnd) {
            self.ends.lock().unwrap().push(end);
            if self.slow_finish {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        }
    }

    fn confirm_req(deadline: Duration) -> InteractionRequest {
        InteractionRequest::new(
            "run-1",
            InteractionPayload::UserInput {
                prompt: "Ship?".into(),
                input: crate::InputSpec {
                    kind: crate::InputKind::Confirm,
                    options: Vec::new(),
                    default: None,
                    fallback_default: false,
                    secret: false,
                },
            },
            deadline,
        )
    }

    #[tokio::test(start_paused = true)]
    async fn answer_near_deadline_is_kept_when_cleanup_is_slow() {
        let channel = Arc::new(Gate::new(
            ApprovalDecision::once(ApprovalOutcome::Denied).into(),
            true,
            true,
        ));
        let deadline = Duration::from_secs(6);
        let pending = tokio::spawn({
            let channel = Arc::clone(&channel);
            async move { await_prompt(channel.as_ref(), approval_req(deadline), deadline, None).await }
        });
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(5900)).await;
        channel.notify.notify_one();
        let response = pending.await.unwrap();
        assert!(matches!(
            response,
            InteractionResponse::Approval {
                outcome: ApprovalOutcome::Denied,
                ..
            }
        ));
        assert_eq!(response.source(), Some("gate"));
        assert_eq!(
            channel.ends.lock().unwrap().as_slice(),
            [PromptEnd::Answered {
                resolution: "denied",
                source: Some("gate".into()),
            }]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn confirm_answer_near_deadline_matches_the_prompt_end() {
        let channel = Arc::new(Gate::new(
            InteractionResponse::UserInput {
                status: crate::InputStatus::Answered,
                value: serde_json::json!(true),
                source: None,
            },
            true,
            true,
        ));
        let deadline = Duration::from_secs(6);
        let pending = tokio::spawn({
            let channel = Arc::clone(&channel);
            async move { await_prompt(channel.as_ref(), confirm_req(deadline), deadline, None).await }
        });
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(5920)).await;
        channel.notify.notify_one();
        let response = pending.await.unwrap();
        assert!(matches!(
            response,
            InteractionResponse::UserInput {
                status: crate::InputStatus::Answered,
                ..
            }
        ));
        assert_eq!(
            channel.ends.lock().unwrap().as_slice(),
            [PromptEnd::Answered {
                resolution: "answered",
                source: Some("gate".into()),
            }]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn unanswered_prompt_expires_and_shows_expired() {
        let channel = Gate::new(
            ApprovalDecision::once(ApprovalOutcome::Denied).into(),
            true,
            false,
        );
        let deadline = Duration::from_secs(6);
        let response = await_prompt(&channel, approval_req(deadline), deadline, None).await;
        assert!(matches!(
            response,
            InteractionResponse::Approval {
                outcome: ApprovalOutcome::Timeout,
                ..
            }
        ));
        assert_eq!(response.source(), None);
        assert_eq!(
            channel.ends.lock().unwrap().as_slice(),
            [PromptEnd::Expired]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn slow_cleanup_after_an_answer_stops_at_the_cap() {
        let channel = Fake::new(false, true);
        let started = Instant::now();
        let response = await_prompt(
            &channel,
            approval_req(Duration::from_secs(6)),
            Duration::from_secs(6),
            None,
        )
        .await;
        let elapsed = started.elapsed();
        assert!(matches!(
            response,
            InteractionResponse::Approval {
                outcome: ApprovalOutcome::Denied,
                ..
            }
        ));
        assert!(
            elapsed < PROMPT_CLEANUP_CAP + Duration::from_millis(50),
            "{elapsed:?}"
        );
        assert!(channel.ends.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn composite_answer_near_deadline_matches_every_leg() {
        let winner = Arc::new(Gate::new(
            ApprovalDecision::once(ApprovalOutcome::Approved).into(),
            true,
            true,
        ));
        let loser = Arc::new(Gate::new(
            ApprovalDecision::once(ApprovalOutcome::Denied).into(),
            true,
            true,
        ));
        let composite = crate::CompositeInteractionChannel::new(vec![
            winner.clone() as Arc<dyn InteractionChannel>,
            loser.clone() as Arc<dyn InteractionChannel>,
        ]);
        let deadline = Duration::from_secs(6);
        let pending = tokio::spawn({
            let composite_req = approval_req(deadline);
            async move { await_prompt(&composite, composite_req, deadline, None).await }
        });
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(5850)).await;
        winner.notify.notify_one();
        let response = pending.await.unwrap();
        assert!(matches!(
            response,
            InteractionResponse::Approval {
                outcome: ApprovalOutcome::Approved,
                ..
            }
        ));
        assert_eq!(response.source(), Some("gate"));
        let answered = [PromptEnd::Answered {
            resolution: "approved",
            source: Some("gate".into()),
        }];
        assert_eq!(winner.ends.lock().unwrap().as_slice(), answered);
        assert_eq!(loser.ends.lock().unwrap().as_slice(), answered);
    }
}
