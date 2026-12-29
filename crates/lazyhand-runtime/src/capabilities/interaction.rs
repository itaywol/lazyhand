use std::sync::Arc;
use std::time::{Duration, Instant};

use lazyhand_policy::{
    ApprovalDecision, ApprovalOutcome, InputKind, InputSpec, InputStatus, InteractionChannel,
    InteractionPayload, InteractionRequest, InteractionResponse, PolicyEngine,
};
use lazyhand_secrets::Redactor;
use lazyhand_telemetry::{ActiveSpan, EventKind, SpanStatus, TraceRecorder, redact_json_value};
use serde_json::{Value, json};

use super::builtins::STEP_ID;

pub(crate) fn prepare_prompts(policy: &mut PolicyEngine, trace: TraceRecorder) {
    policy.set_channel_adapter(move |channel| {
        Arc::new(ObservedChannel {
            trace: trace.clone(),
            channel,
            private_input: false,
        })
    });
}

pub(super) fn authoring_input(
    trace: &TraceRecorder,
    channel: &Arc<dyn InteractionChannel>,
) -> Arc<dyn InteractionChannel> {
    Arc::new(ObservedChannel {
        trace: trace.clone(),
        channel: Arc::clone(channel),
        private_input: true,
    })
}

pub(crate) async fn await_authoring_prompt(
    trace: &TraceRecorder,
    channel: &dyn InteractionChannel,
    mut request: InteractionRequest,
    timeout: Duration,
    cancel: &tokio_util::sync::CancellationToken,
) -> InteractionResponse {
    let (kind, action) = match &request.payload {
        InteractionPayload::PlanReview { .. } => ("plan_review", "input.plan"),
        InteractionPayload::UserInput { input, .. } if input.kind == InputKind::Confirm => {
            ("user_input", "drafts.confirm")
        }
        _ => ("user_input", "drafts.destination"),
    };
    request.step_id = STEP_ID.try_with(|s| trace.redactor().redact(s)).ok();
    let data = json!({
        "v": request.v,
        "run_id": request.run_id,
        "request_id": request.request_id,
        "step_id": request.step_id,
        "deadline_ms": request.deadline_ms,
        "channel": channel.id(),
        "kind": kind,
        "action": action,
    });
    let mut pending = Pending::start(trace, data, timeout);
    let response = lazyhand_policy::await_prompt(channel, request, timeout, Some(cancel)).await;
    pending.finish(&response);
    response
}

struct ObservedChannel {
    trace: TraceRecorder,
    channel: Arc<dyn InteractionChannel>,
    private_input: bool,
}

#[async_trait::async_trait]
impl InteractionChannel for ObservedChannel {
    fn id(&self) -> &str {
        self.channel.id()
    }

    fn is_terminal(&self) -> bool {
        self.channel.is_terminal()
    }

    fn fans_out(&self) -> bool {
        self.channel.fans_out()
    }

    fn matches_raw_target(&self) -> bool {
        self.channel.matches_raw_target()
    }

    fn records_answer(&self) -> bool {
        self.channel.records_answer()
    }

    fn replace_terminal_leg(&self, channel: &std::sync::Arc<dyn InteractionChannel>) -> bool {
        self.channel.replace_terminal_leg(channel)
    }

    async fn finish(&self, request_id: &str, end: lazyhand_policy::PromptEnd) {
        self.channel.finish(request_id, end).await;
    }

    async fn request(
        &self,
        mut req: InteractionRequest,
        deadline: Duration,
    ) -> InteractionResponse {
        let redactor = self.trace.redactor();
        req.step_id = STEP_ID.try_with(|s| redactor.redact(s)).ok();
        let mut data = json!({
            "v": req.v,
            "request_id": req.request_id,
            "run_id": req.run_id,
            "step_id": req.step_id,
            "deadline_ms": req.deadline_ms,
            "channel": self.id(),
        });
        let spec = match &mut req.payload {
            InteractionPayload::Approval {
                request,
                allow_persist,
            } => {
                data["kind"] = json!("approval");
                data["reason"] = json!(request.reason);
                if let Some(action) = &request.action {
                    data["action"] = json!(action.kind().to_string());
                    data["target"] = json!(action.target_summary());
                }
                request.reason = redactor.redact(&request.reason);
                request.details = redact_json_value(redactor, request.details.take());
                if !self.channel.matches_raw_target()
                    && let Some(action) = request.action.take()
                {
                    let Some(display) = serde_json::to_value(&action)
                        .ok()
                        .and_then(|v| serde_json::from_value(redact_json_value(redactor, v)).ok())
                    else {
                        return ApprovalDecision::once(ApprovalOutcome::Unavailable).into();
                    };
                    *allow_persist &= action == display;
                    request.action = Some(display);
                }
                data["allow_persist"] = json!(allow_persist);
                None
            }
            InteractionPayload::PlanReview {
                title,
                summary,
                content,
                path_hint,
            } => {
                data["kind"] = json!("plan_review");
                data["title"] = json!(redactor.redact(title));
                if let Some(summary) = summary {
                    data["summary"] = json!(redactor.redact(summary));
                }
                data["content"] = json!(redactor.redact(content));
                if let Some(path) = path_hint {
                    data["path_hint"] = json!(path);
                }
                *title = redactor.redact(title);
                if let Some(summary) = summary {
                    *summary = redactor.redact(summary);
                }
                *content = redactor.redact(content);
                None
            }
            InteractionPayload::StepDebug { name, input, prior } => {
                data["kind"] = json!("step_debug");
                data["name"] = json!(name);
                if let Some(slot) = input {
                    *slot = redact_json_value(redactor, std::mem::take(slot));
                    data["input"] = slot.clone();
                }
                *prior = redact_json_value(redactor, std::mem::take(prior));
                data["prior"] = prior.clone();
                None
            }
            InteractionPayload::UserInput { prompt, input } => {
                data["kind"] = json!("user_input");
                if !self.private_input {
                    data["prompt"] = json!(prompt);
                }
                data["type"] = json!(input.kind);
                data["secret"] = json!(input.secret);
                let original = input.clone();
                *prompt = redactor.redact(prompt);
                for (index, option) in input.options.iter_mut().enumerate() {
                    *option = choice_label(redactor, input.secret, index, option);
                }
                input.default = input.default.take().map(|v| {
                    if input.secret || redact_json_value(redactor, v.clone()) != v {
                        Value::Null
                    } else {
                        v
                    }
                });
                Some(original)
            }
        };
        let allow_persist = matches!(
            &req.payload,
            InteractionPayload::Approval {
                allow_persist: true,
                ..
            }
        );
        let mut pending = Pending::start(&self.trace, data, deadline);
        let result = self.channel.request(req, deadline).await;
        let response = match (spec, result) {
            (
                Some(input),
                InteractionResponse::UserInput {
                    status,
                    value,
                    source,
                },
            ) => {
                let mut resolved = resolve_input(redactor, &input, status, value);
                if let Some(source) = source {
                    resolved.set_source(source);
                }
                resolved
            }
            (Some(_), _) => InteractionResponse::unanswered(InputStatus::Unavailable),
            (
                None,
                InteractionResponse::Approval {
                    outcome,
                    scope,
                    persist,
                    source,
                },
            ) => {
                let save = outcome == ApprovalOutcome::Approved && allow_persist;
                InteractionResponse::Approval {
                    outcome,
                    scope,
                    persist: persist.filter(|_| save),
                    source,
                }
            }
            (
                None,
                InteractionResponse::PlanReview {
                    decision,
                    content,
                    feedback,
                    source,
                },
            ) => InteractionResponse::PlanReview {
                decision,
                content,
                feedback,
                source,
            },
            (
                None,
                InteractionResponse::StepDebug {
                    action,
                    note,
                    source,
                },
            ) => InteractionResponse::StepDebug {
                action,
                note,
                source,
            },
            (None, _) => ApprovalDecision::once(ApprovalOutcome::Unavailable).into(),
        };
        let mut response = response;
        if response.answered()
            && response.source().is_none()
            && self.channel.records_answer()
            && !self.channel.fans_out()
        {
            response.set_source(self.channel.id());
        }
        pending.finish(&response);
        response
    }
}

fn choice_label(redactor: &Redactor, secret: bool, index: usize, option: &str) -> String {
    if secret || redactor.redact(option) != option {
        format!("Option {}", index + 1)
    } else {
        option.to_owned()
    }
}

fn resolve_input(
    redactor: &Redactor,
    input: &InputSpec,
    status: InputStatus,
    value: Value,
) -> InteractionResponse {
    let value = match status {
        InputStatus::Answered if input.kind == InputKind::Choice && !value.is_null() => input
            .options
            .iter()
            .enumerate()
            .find_map(|(index, option)| {
                (value == choice_label(redactor, input.secret, index, option))
                    .then(|| json!(option))
            })
            .unwrap_or(value),
        InputStatus::Answered if !value.is_null() => value,
        InputStatus::Answered => input.default.clone().unwrap_or_default(),
        InputStatus::Unavailable if input.fallback_default => {
            input.default.clone().unwrap_or_default()
        }
        _ => return InteractionResponse::unanswered(status),
    };
    if !input.accepts(&value) {
        return InteractionResponse::unanswered(InputStatus::Unavailable);
    }
    if input.secret {
        match &value {
            Value::String(text) => redactor.register_sensitive(text),
            Value::Bool(flag) => redactor.register_sensitive(if *flag { "true" } else { "false" }),
            _ => {}
        }
    }
    InteractionResponse::UserInput {
        status: InputStatus::Answered,
        value,
        source: None,
    }
}

struct Pending<'a> {
    trace: &'a TraceRecorder,
    span: Option<ActiveSpan>,
    data: Value,
    start: Instant,
    deadline: Duration,
}

impl<'a> Pending<'a> {
    fn start(trace: &'a TraceRecorder, data: Value, deadline: Duration) -> Self {
        let span = trace.start_span(
            "lazyhand.interaction",
            data.as_object().unwrap().clone().into_iter().collect(),
        );
        trace.emit_at(
            EventKind::InteractionRequested,
            span.span_id(),
            span.parent_span_id(),
            data.clone(),
        );
        Self {
            trace,
            span: Some(span),
            data,
            start: Instant::now(),
            deadline,
        }
    }

    fn finish(&mut self, response: &InteractionResponse) {
        match response {
            InteractionResponse::Approval {
                outcome,
                scope,
                persist,
                ..
            } => {
                self.data["outcome"] = json!(outcome);
                self.data["scope"] = json!(scope.as_str());
                self.data["persist"] = json!(persist);
                self.data["status"] = json!(outcome);
            }
            InteractionResponse::UserInput { status, .. } => self.data["status"] = json!(status),
            InteractionResponse::PlanReview {
                decision, feedback, ..
            } => {
                self.data["status"] = json!(decision);
                if feedback
                    .as_deref()
                    .is_some_and(|text| !text.trim().is_empty())
                {
                    self.data["has_feedback"] = json!(true);
                }
            }
            InteractionResponse::StepDebug { action, .. } => {
                self.data["status"] = json!(action);
            }
        }
        if response.answered()
            && let Some(source) = response.source()
        {
            self.data["source"] = json!(source);
        }
        self.emit_resolved();
    }

    fn emit_resolved(&mut self) {
        if let Some(mut span) = self.span.take() {
            self.data["wait_ms"] = json!(self.start.elapsed().as_millis());
            span.set_attr("status", self.data["status"].clone());
            if self.data["has_feedback"] == true {
                span.set_attr("has_feedback", json!(true));
            }
            if let Some(source) = self.data.get("source") {
                span.set_attr("source", source.clone());
            }
            if self.data["status"] == "cancelled" {
                span.set_status(SpanStatus::Cancelled);
            }
            self.trace.emit_at(
                EventKind::InteractionResolved,
                span.span_id(),
                span.parent_span_id(),
                self.data.take(),
            );
            span.finish();
        }
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if self.span.is_some() {
            self.data["status"] = json!(if self.start.elapsed() >= self.deadline {
                "timeout"
            } else {
                "cancelled"
            });
            self.emit_resolved();
        }
    }
}
