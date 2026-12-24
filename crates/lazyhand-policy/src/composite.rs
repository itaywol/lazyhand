use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::sync::mpsc;

use crate::interaction::{InteractionChannel, InteractionRequest, InteractionResponse, PromptEnd};

/// Fan one interaction out to every leg. The first decisive answer wins and
/// the other legs are cancelled.
pub struct CompositeInteractionChannel {
    legs: std::sync::Mutex<Vec<Arc<dyn InteractionChannel>>>,
}

impl CompositeInteractionChannel {
    pub fn new(legs: Vec<Arc<dyn InteractionChannel>>) -> Self {
        Self {
            legs: std::sync::Mutex::new(legs),
        }
    }

    pub fn channel_ids(&self) -> Vec<String> {
        self.legs
            .lock()
            .unwrap()
            .iter()
            .map(|channel| channel.id().to_string())
            .collect()
    }
}

struct LegResult {
    index: usize,
    response: InteractionResponse,
}

#[async_trait]
impl InteractionChannel for CompositeInteractionChannel {
    fn id(&self) -> &str {
        "composite"
    }

    fn is_terminal(&self) -> bool {
        self.legs
            .lock()
            .unwrap()
            .iter()
            .any(|channel| channel.is_terminal())
    }

    fn fans_out(&self) -> bool {
        true
    }

    fn replace_terminal_leg(&self, channel: &Arc<dyn InteractionChannel>) -> bool {
        let mut legs = self.legs.lock().unwrap();
        let mut replaced = false;
        for leg in legs.iter_mut() {
            if leg.replace_terminal_leg(channel) {
                replaced = true;
                continue;
            }
            if leg.is_terminal() {
                *leg = Arc::clone(channel);
                replaced = true;
            }
        }
        replaced
    }

    async fn request(&self, req: InteractionRequest, deadline: Duration) -> InteractionResponse {
        let legs = self.legs.lock().unwrap().clone();
        if legs.is_empty() {
            return closed_for(&req, false);
        }
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut tasks = Vec::with_capacity(legs.len());
        for (index, channel) in legs.iter().cloned().enumerate() {
            let tx = tx.clone();
            let req = req.clone();
            tasks.push(tokio::spawn(async move {
                let response = channel.request(req, deadline).await;
                let _ = tx.send(LegResult { index, response });
            }));
        }
        drop(tx);
        let _abort = AbortOnDrop(tasks);

        let total = legs.len();
        let started = Instant::now();
        let mut finished = 0usize;
        let mut unavailable = 0usize;
        let mut timed_out = 0usize;
        loop {
            let left = deadline.saturating_sub(started.elapsed());
            if left.is_zero() {
                break closed_for(&req, true);
            }
            match tokio::time::timeout(left, rx.recv()).await {
                Ok(Some(item)) => {
                    finished += 1;
                    if is_decisive(&item.response) {
                        let mut response = item.response;
                        let leg = &legs[item.index];
                        if response.answered()
                            && response.source().is_none()
                            && leg.records_answer()
                            && !leg.fans_out()
                        {
                            response.set_source(leg.id());
                        }
                        return response;
                    }
                    if is_unavailable(&item.response) {
                        unavailable += 1;
                    } else {
                        timed_out += 1;
                    }
                    if finished == total {
                        break closed_for(&req, timed_out > 0 && unavailable < total);
                    }
                }
                Ok(None) => break closed_for(&req, timed_out > 0),
                Err(_) => break closed_for(&req, true),
            }
        }
    }

    async fn finish(&self, request_id: &str, end: PromptEnd) {
        let legs = self.legs.lock().unwrap().clone();
        finish_except(&legs, None, request_id, end).await;
    }
}

fn closed_for(req: &InteractionRequest, timed_out: bool) -> InteractionResponse {
    InteractionResponse::closed_for(&req.payload, timed_out)
}

fn is_decisive(response: &InteractionResponse) -> bool {
    match response {
        InteractionResponse::Approval { outcome, .. } => {
            matches!(
                outcome,
                crate::ApprovalOutcome::Approved | crate::ApprovalOutcome::Denied
            )
        }
        InteractionResponse::UserInput { status, .. } => {
            matches!(
                status,
                crate::InputStatus::Answered | crate::InputStatus::Cancelled
            )
        }
        InteractionResponse::PlanReview { .. } | InteractionResponse::StepDebug { .. } => true,
    }
}

fn is_unavailable(response: &InteractionResponse) -> bool {
    match response {
        InteractionResponse::Approval { outcome, .. } => {
            matches!(outcome, crate::ApprovalOutcome::Unavailable)
        }
        InteractionResponse::UserInput { status, .. } => {
            matches!(status, crate::InputStatus::Unavailable)
        }
        InteractionResponse::PlanReview { .. } | InteractionResponse::StepDebug { .. } => false,
    }
}

async fn finish_except(
    legs: &[Arc<dyn InteractionChannel>],
    except: Option<usize>,
    request_id: &str,
    end: PromptEnd,
) {
    let mut tasks = tokio::task::JoinSet::new();
    for (index, channel) in legs.iter().enumerate() {
        if Some(index) == except {
            continue;
        }
        let channel = Arc::clone(channel);
        let request_id = request_id.to_owned();
        let end = end.clone();
        tasks.spawn(async move {
            channel.finish(&request_id, end).await;
        });
    }
    while tasks.join_next().await.is_some() {}
}

struct AbortOnDrop(Vec<tokio::task::JoinHandle<()>>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        for task in &self.0 {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use async_trait::async_trait;
    use lazyhand_format::{
        ActionKind, ApprovalConfigSpec, ApprovalRuleSpec, LimitsSpec, RuleEffect, WhenSpec,
    };
    use serde_json::{Value, json};

    use super::*;
    use crate::approval::{ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest};
    use crate::engine::PolicyEngine;
    use crate::limits::HostEnforcer;
    use crate::resolver::PathResolver;
    use crate::{ApprovalScope, InputKind, InputSpec, InputStatus, InteractionPayload};

    struct Probe {
        id: &'static str,
        terminal: bool,
        response: InteractionResponse,
        arrivals: Arc<AtomicUsize>,
        release_at: usize,
        hold: bool,
        calls: AtomicUsize,
        finished: Mutex<Vec<PromptEnd>>,
    }

    impl Probe {
        fn arc(
            id: &'static str,
            terminal: bool,
            response: InteractionResponse,
            arrivals: Arc<AtomicUsize>,
            release_at: usize,
            hold: bool,
        ) -> Arc<Self> {
            Arc::new(Self {
                id,
                terminal,
                response,
                arrivals,
                release_at,
                hold,
                calls: AtomicUsize::new(0),
                finished: Mutex::new(Vec::new()),
            })
        }
    }

    #[async_trait]
    impl InteractionChannel for Probe {
        fn id(&self) -> &str {
            self.id
        }

        fn is_terminal(&self) -> bool {
            self.terminal
        }

        fn records_answer(&self) -> bool {
            true
        }

        async fn request(
            &self,
            req: InteractionRequest,
            _deadline: Duration,
        ) -> InteractionResponse {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.arrivals.fetch_add(1, Ordering::SeqCst);
            while self.arrivals.load(Ordering::SeqCst) < self.release_at {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            if self.hold {
                while self.finished.lock().unwrap().is_empty() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                return closed_for(&req, false);
            }
            self.response.clone()
        }

        async fn finish(&self, _request_id: &str, end: PromptEnd) {
            self.finished.lock().unwrap().push(end);
        }
    }

    fn approval(outcome: ApprovalOutcome, scope: ApprovalScope) -> InteractionResponse {
        ApprovalDecision {
            outcome,
            scope,
            persist: None,
            source: None,
        }
        .into()
    }

    fn input(status: InputStatus, value: Value) -> InteractionResponse {
        InteractionResponse::UserInput {
            status,
            value,
            source: None,
        }
    }

    fn approval_request(deadline: Duration) -> InteractionRequest {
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

    fn gated(
        terminal: InteractionResponse,
        remote: InteractionResponse,
        hold_terminal: bool,
        hold_remote: bool,
    ) -> (Arc<Probe>, Arc<Probe>, CompositeInteractionChannel) {
        let arrivals = Arc::new(AtomicUsize::new(0));
        let tui = Probe::arc(
            "tui",
            true,
            terminal,
            Arc::clone(&arrivals),
            2,
            hold_terminal,
        );
        let telegram = Probe::arc("telegram", false, remote, arrivals, 2, hold_remote);
        let composite =
            CompositeInteractionChannel::new(vec![tui.clone() as _, telegram.clone() as _]);
        (tui, telegram, composite)
    }

    #[tokio::test]
    async fn terminal_answer_wins_and_cancels_telegram() {
        let (tui, telegram, composite) = gated(
            approval(ApprovalOutcome::Approved, ApprovalScope::Run),
            approval(ApprovalOutcome::Denied, ApprovalScope::Once),
            false,
            true,
        );
        let response = crate::await_prompt(
            &composite,
            approval_request(Duration::from_secs(2)),
            Duration::from_secs(2),
            None,
        )
        .await;
        assert!(matches!(
            response,
            InteractionResponse::Approval {
                outcome: ApprovalOutcome::Approved,
                scope: ApprovalScope::Run,
                ..
            }
        ));
        assert_eq!(response.source(), Some("tui"));
        assert_eq!(tui.calls.load(Ordering::SeqCst), 1);
        assert_eq!(telegram.calls.load(Ordering::SeqCst), 1);
        let answered = [PromptEnd::Answered {
            resolution: "approved for this run",
            source: Some("tui".into()),
        }];
        assert_eq!(tui.finished.lock().unwrap().as_slice(), answered);
        assert_eq!(telegram.finished.lock().unwrap().as_slice(), answered);
    }

    #[tokio::test]
    async fn telegram_answer_wins_and_cancels_terminal() {
        let (tui, telegram, composite) = gated(
            approval(ApprovalOutcome::Approved, ApprovalScope::Once),
            approval(ApprovalOutcome::Denied, ApprovalScope::Once),
            true,
            false,
        );
        let response = crate::await_prompt(
            &composite,
            approval_request(Duration::from_secs(2)),
            Duration::from_secs(2),
            None,
        )
        .await;
        assert!(matches!(
            response,
            InteractionResponse::Approval {
                outcome: ApprovalOutcome::Denied,
                ..
            }
        ));
        assert_eq!(response.source(), Some("telegram"));
        assert_eq!(tui.calls.load(Ordering::SeqCst), 1);
        assert_eq!(telegram.calls.load(Ordering::SeqCst), 1);
        let answered = [PromptEnd::Answered {
            resolution: "denied",
            source: Some("telegram".into()),
        }];
        assert_eq!(tui.finished.lock().unwrap().as_slice(), answered);
        assert_eq!(telegram.finished.lock().unwrap().as_slice(), answered);
    }

    #[tokio::test]
    async fn unavailable_leg_does_not_block_the_other_answer() {
        let (tui, telegram, composite) = gated(
            approval(ApprovalOutcome::Unavailable, ApprovalScope::Once),
            approval(ApprovalOutcome::Approved, ApprovalScope::Once),
            false,
            false,
        );
        let response = composite
            .request(
                approval_request(Duration::from_secs(2)),
                Duration::from_secs(2),
            )
            .await;
        assert!(matches!(
            response,
            InteractionResponse::Approval {
                outcome: ApprovalOutcome::Approved,
                ..
            }
        ));
        assert_eq!(response.source(), Some("telegram"));
        assert_eq!(tui.calls.load(Ordering::SeqCst), 1);
        assert_eq!(telegram.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn all_unavailable_legs_return_unavailable() {
        let (tui, telegram, composite) = gated(
            approval(ApprovalOutcome::Unavailable, ApprovalScope::Once),
            approval(ApprovalOutcome::Unavailable, ApprovalScope::Once),
            false,
            false,
        );
        let response = crate::await_prompt(
            &composite,
            approval_request(Duration::from_secs(2)),
            Duration::from_secs(2),
            None,
        )
        .await;
        assert_eq!(
            response,
            approval(ApprovalOutcome::Unavailable, ApprovalScope::Once)
        );
        assert_eq!(
            tui.finished.lock().unwrap().as_slice(),
            [PromptEnd::Answered {
                resolution: "unavailable",
                source: None,
            }]
        );
        assert_eq!(
            telegram.finished.lock().unwrap().as_slice(),
            [PromptEnd::Answered {
                resolution: "unavailable",
                source: None,
            }]
        );
    }

    #[tokio::test]
    async fn deadline_returns_timeout_and_cancels_both_legs() {
        let (_tui, _telegram, composite) = gated(
            approval(ApprovalOutcome::Approved, ApprovalScope::Once),
            approval(ApprovalOutcome::Approved, ApprovalScope::Once),
            true,
            true,
        );
        let tui_cancelled = Arc::clone(&_tui);
        let telegram_cancelled = Arc::clone(&_telegram);
        let response = crate::await_prompt(
            &composite,
            approval_request(Duration::from_millis(80)),
            Duration::from_millis(80),
            None,
        )
        .await;
        assert_eq!(
            response,
            approval(ApprovalOutcome::Timeout, ApprovalScope::Once)
        );
        assert_eq!(response.source(), None);
        assert_eq!(
            tui_cancelled.finished.lock().unwrap().as_slice(),
            [PromptEnd::Expired]
        );
        assert_eq!(
            telegram_cancelled.finished.lock().unwrap().as_slice(),
            [PromptEnd::Expired]
        );
    }

    #[tokio::test]
    async fn input_answer_is_decisive() {
        let (_terminal, _telegram, composite) = gated(
            input(InputStatus::Unavailable, Value::Null),
            input(InputStatus::Answered, json!("ship")),
            false,
            false,
        );
        let response = composite
            .request(
                InteractionRequest::new(
                    "run-1",
                    InteractionPayload::UserInput {
                        prompt: "Name".into(),
                        input: InputSpec {
                            kind: InputKind::Text,
                            options: Vec::new(),
                            default: None,
                            fallback_default: false,
                            secret: false,
                        },
                    },
                    Duration::from_secs(2),
                ),
                Duration::from_secs(2),
            )
            .await;
        assert!(matches!(
            &response,
            InteractionResponse::UserInput {
                status: InputStatus::Answered,
                value,
                ..
            } if value == "ship"
        ));
        assert_eq!(response.source(), Some("telegram"));
    }

    fn ask_engine(channel: Arc<dyn InteractionChannel>) -> PolicyEngine {
        let resolver = PathResolver::new(std::env::temp_dir(), HashMap::new());
        let enforcer = Arc::new(HostEnforcer::new(&LimitsSpec::default(), &resolver));
        let approvals = ApprovalConfigSpec {
            default_channel: Some("terminal".into()),
            channels: Default::default(),
            rules: vec![ApprovalRuleSpec {
                id: Some("ask-judge".into()),
                action: ActionKind::JudgeCall,
                when: WhenSpec::default(),
                channel: Some("terminal".into()),
                effect: RuleEffect::Ask,
                reason: None,
            }],
        };
        PolicyEngine::new(
            &[],
            &approvals,
            resolver,
            enforcer,
            Some(channel),
            Path::new("."),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn nested_composite_keeps_the_inner_answer_source() {
        let (tui, _telegram, inner) = gated(
            approval(ApprovalOutcome::Approved, ApprovalScope::Once),
            approval(ApprovalOutcome::Denied, ApprovalScope::Once),
            false,
            true,
        );
        let outer = CompositeInteractionChannel::new(vec![
            Arc::new(inner) as Arc<dyn InteractionChannel>,
            Probe::arc(
                "extra",
                false,
                approval(ApprovalOutcome::Denied, ApprovalScope::Once),
                Arc::new(AtomicUsize::new(0)),
                1,
                true,
            ) as _,
        ]);
        let response = outer
            .request(
                approval_request(Duration::from_secs(2)),
                Duration::from_secs(2),
            )
            .await;
        assert_eq!(response.source(), Some("tui"));
        assert_eq!(tui.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn replace_terminal_channel_keeps_telegram() {
        let arrivals = Arc::new(AtomicUsize::new(0));
        let terminal = Probe::arc(
            "terminal",
            true,
            approval(ApprovalOutcome::Denied, ApprovalScope::Once),
            Arc::clone(&arrivals),
            1,
            false,
        );
        let telegram = Probe::arc(
            "telegram",
            false,
            approval(ApprovalOutcome::Unavailable, ApprovalScope::Once),
            Arc::clone(&arrivals),
            2,
            false,
        );
        let composite = Arc::new(CompositeInteractionChannel::new(vec![
            terminal.clone() as _,
            telegram.clone() as _,
        ]));
        let mut engine = ask_engine(composite.clone());
        let tui = Probe::arc(
            "tui",
            true,
            approval(ApprovalOutcome::Approved, ApprovalScope::Once),
            arrivals,
            2,
            false,
        );
        engine.replace_terminal_channel(tui.clone());
        assert_eq!(
            composite.channel_ids(),
            vec!["tui".to_string(), "telegram".to_string()]
        );

        engine.attach_companion(Probe::arc(
            "extra",
            false,
            approval(ApprovalOutcome::Denied, ApprovalScope::Once),
            Arc::new(AtomicUsize::new(0)),
            1,
            false,
        ));
        assert_eq!(
            composite.channel_ids(),
            vec!["tui".to_string(), "telegram".to_string()]
        );

        let decision = engine
            .authorize(
                crate::Action::JudgeCall {
                    provider: "p".into(),
                    prompt: "q".into(),
                },
                "run",
                "judge",
            )
            .await
            .unwrap();
        assert_eq!(decision.approval_outcome, Some(ApprovalOutcome::Approved));
        assert_eq!(decision.channel_used.as_deref(), Some("tui"));
        assert_eq!(tui.id(), "tui");
        assert_eq!(terminal.calls.load(Ordering::SeqCst), 0);
        assert_eq!(tui.calls.load(Ordering::SeqCst), 1);
        assert_eq!(telegram.calls.load(Ordering::SeqCst), 1);
        assert!(telegram.finished.lock().unwrap().iter().any(|end| matches!(
            end,
            PromptEnd::Answered {
                resolution: "approved",
                source: Some(source),
            } if source == "tui"
        )));
    }
}
