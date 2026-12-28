use lazyhand_policy::{
    ApprovalOutcome, ApprovalScope, InputKind, InputStatus, InteractionPayload, InteractionRequest,
    InteractionResponse, PlanDecision, StepDebugAction,
};
use ratatui::prelude::*;
use serde_json::Value;
use tokio::sync::oneshot;

use super::super::{editor::Editor, keymap::Action, next, theme::*};
use super::Sheet;

pub(in super::super) struct Prompt {
    req: InteractionRequest,
    pub reply: oneshot::Sender<InteractionResponse>,
    text: Editor,
    choice: usize,
    choice_ready: bool,
    personal_scope: Option<String>,
    pub scroll: super::super::panes::Viewport,
    deny_feedback: bool,
}

impl Prompt {
    pub fn new(req: InteractionRequest, reply: oneshot::Sender<InteractionResponse>) -> Self {
        let (choice, choice_ready) = match &req.payload {
            InteractionPayload::UserInput { input, .. } if input.kind == InputKind::Choice => {
                match input
                    .options
                    .iter()
                    .position(|s| input.default.as_ref().is_some_and(|v| v == s))
                {
                    Some(index) => (index, true),
                    None => (0, false),
                }
            }
            _ => (0, true),
        };
        Self {
            req,
            reply,
            text: Editor::default(),
            choice,
            choice_ready,
            personal_scope: None,
            scroll: Default::default(),
            deny_feedback: false,
        }
    }

    pub fn set_personal_scope(&mut self, scope: String) {
        self.personal_scope = Some(scope);
    }

    pub fn collecting_feedback(&self) -> bool {
        self.deny_feedback
    }

    pub fn plan_path_hint(&self) -> Option<&str> {
        match &self.req.payload {
            InteractionPayload::PlanReview { path_hint, .. } => path_hint.as_deref(),
            _ => None,
        }
    }

    pub fn debug_input_json(&self) -> Option<String> {
        match &self.req.payload {
            InteractionPayload::StepDebug { input, .. } => Some(
                serde_json::to_string_pretty(input.as_ref().unwrap_or(&Value::Null))
                    .unwrap_or_default(),
            ),
            _ => None,
        }
    }

    pub fn apply_debug_override(&mut self, value: Value) -> Option<InteractionResponse> {
        Some(InteractionResponse::StepDebug {
            action: StepDebugAction::Override { value },
            note: None,
            source: None,
        })
    }

    pub fn payload(&self) -> &InteractionPayload {
        &self.req.payload
    }

    pub fn request_id(&self) -> &str {
        &self.req.request_id
    }

    pub fn title(&self) -> &'static str {
        match self.req.payload {
            InteractionPayload::Approval { .. } => "Waiting for approval",
            InteractionPayload::UserInput { .. } => "Waiting for input",
            InteractionPayload::PlanReview { .. } => "Review plan",
            InteractionPayload::StepDebug { .. } => "Debug step",
        }
    }

    pub fn plan_content(&self) -> Option<&str> {
        match &self.req.payload {
            InteractionPayload::PlanReview { content, .. } => Some(content),
            _ => None,
        }
    }

    pub fn set_plan_content(&mut self, content: String) {
        if let InteractionPayload::PlanReview { content: slot, .. } = &mut self.req.payload {
            *slot = content;
        }
    }

    pub fn accepts_text(&self) -> bool {
        self.deny_feedback
            || matches!(self.payload(), InteractionPayload::UserInput { input, .. } if input.kind == InputKind::Text)
    }

    pub fn paste(&mut self, text: &str) {
        if self.accepts_text() {
            self.text.insert(text);
            self.scroll.follow();
        }
    }

    pub fn handle(&mut self, action: Action) -> Option<InteractionResponse> {
        if let Action::Page(delta) = action {
            self.scroll.pages(delta);
            return None;
        }
        self.scroll.follow();
        match &self.req.payload {
            InteractionPayload::Approval { allow_persist, .. } => match action {
                Action::Approve(scope, persist) if *allow_persist || persist.is_none() => {
                    Some(InteractionResponse::Approval {
                        outcome: ApprovalOutcome::Approved,
                        scope,
                        persist,
                        source: None,
                    })
                }
                Action::Back | Action::Deny => Some(InteractionResponse::Approval {
                    outcome: ApprovalOutcome::Denied,
                    scope: ApprovalScope::Once,
                    persist: None,
                    source: None,
                }),
                _ => None,
            },
            InteractionPayload::UserInput { input, .. } => {
                let value = match (input.kind, action) {
                    (_, Action::Back) => {
                        return Some(InteractionResponse::unanswered(InputStatus::Cancelled));
                    }
                    (InputKind::Choice, Action::Next | Action::Previous) => {
                        if self.choice_ready {
                            self.choice =
                                next(self.choice, input.options.len(), action == Action::Next);
                        } else {
                            self.choice = if action == Action::Next {
                                0
                            } else {
                                input.options.len().saturating_sub(1)
                            };
                            self.choice_ready = true;
                        }
                        return None;
                    }
                    (InputKind::Choice, Action::Accept) if self.choice_ready => {
                        Value::String(input.options.get(self.choice)?.clone())
                    }
                    (InputKind::Confirm, Action::Answer(value)) => Value::Bool(value),
                    (InputKind::Text, Action::Edit(edit)) => {
                        self.text.edit(edit);
                        return None;
                    }
                    (_, Action::Accept)
                        if self.text.as_str().is_empty() && input.default.is_some() =>
                    {
                        Value::Null
                    }
                    (InputKind::Text, Action::Accept) => {
                        Value::String(self.text.as_str().to_owned())
                    }
                    _ => return None,
                };
                Some(InteractionResponse::UserInput {
                    status: InputStatus::Answered,
                    value,
                    source: None,
                })
            }
            InteractionPayload::PlanReview { content, .. } => {
                if self.deny_feedback {
                    return match action {
                        Action::Back => {
                            self.deny_feedback = false;
                            self.text.replace("");
                            None
                        }
                        Action::Accept => Some(InteractionResponse::PlanReview {
                            decision: PlanDecision::Deny,
                            content: content.clone(),
                            feedback: {
                                let text = self.text.as_str().trim();
                                (!text.is_empty()).then(|| text.to_string())
                            },
                            source: None,
                        }),
                        Action::Edit(edit) => {
                            self.text.edit(edit);
                            None
                        }
                        _ => None,
                    };
                }
                match action {
                    Action::Approve(_, _) | Action::Accept => {
                        Some(InteractionResponse::PlanReview {
                            decision: PlanDecision::Accept,
                            content: content.clone(),
                            feedback: None,
                            source: None,
                        })
                    }
                    Action::Deny => {
                        self.deny_feedback = true;
                        None
                    }
                    Action::Back => Some(InteractionResponse::PlanReview {
                        decision: PlanDecision::Deny,
                        content: content.clone(),
                        feedback: None,
                        source: None,
                    }),
                    _ => None,
                }
            }
            InteractionPayload::StepDebug { input, .. } => match action {
                Action::Accept | Action::Approve(_, _) => Some(InteractionResponse::StepDebug {
                    action: StepDebugAction::Continue,
                    note: None,
                    source: None,
                }),
                Action::Deny => Some(InteractionResponse::StepDebug {
                    action: StepDebugAction::Skip { value: None },
                    note: None,
                    source: None,
                }),
                Action::Back => Some(InteractionResponse::StepDebug {
                    action: StepDebugAction::Abort,
                    note: None,
                    source: None,
                }),
                Action::Edit(edit) => {
                    self.text.edit(edit);
                    None
                }
                _ => {
                    let _ = input;
                    None
                }
            },
        }
    }

    pub fn sheet(&self, _width: u16) -> Sheet {
        let mut rows = vec![];
        let mut focus = 0;
        match self.payload() {
            InteractionPayload::Approval { request, .. } => {
                if let Some(action) = &request.action {
                    rows.push(Line::from(action.kind().to_string()).bold());
                    rows.push(Line::from(action.target_summary()));
                } else {
                    rows.push(Line::from(format!(
                        "{:?}  {}",
                        request.kind, request.details
                    )));
                }
                rows.push(Line::from(request.reason.clone()).fg(MUTED));
                if let Some(scope) = &self.personal_scope {
                    rows.push(Line::from(scope.clone()).fg(MUTED));
                    rows.push(
                        Line::from("p remember personally for this source and target").fg(MUTED),
                    );
                }
            }
            InteractionPayload::PlanReview {
                title,
                summary,
                content,
                path_hint,
            } => {
                rows.push(Line::from(title.clone()).bold());
                if let Some(summary) = summary {
                    rows.push(Line::from(summary.clone()).fg(MUTED));
                }
                if let Some(path) = path_hint {
                    rows.push(Line::from(format!("Save hint: {path}")).fg(MUTED));
                }
                for line in content.lines() {
                    rows.push(Line::from(line.to_string()));
                }
                if self.deny_feedback {
                    rows.push(Line::from("Deny feedback").bold());
                    for (i, value) in self.text.rows(false, true).into_iter().enumerate() {
                        let prefix = if i == 0 { "› " } else { "  " };
                        rows.push(Line::from(format!("{prefix}{value}")).fg(ACCENT));
                    }
                    rows.push(Line::from("Enter deny · Esc cancel feedback").fg(MUTED));
                } else {
                    rows.push(Line::from("a accept · e edit · s save · d deny").fg(MUTED));
                }
            }
            InteractionPayload::StepDebug { name, input, prior } => {
                rows.push(Line::from(format!("Step · {name}")).bold());
                if let Some(input) = input {
                    rows.push(Line::from(format!("Input  {input}")));
                }
                rows.push(Line::from(format!("Prior  {prior}")).fg(MUTED));
                rows.push(Line::from("c continue · e edit · s skip · a abort").fg(MUTED));
            }
            InteractionPayload::UserInput { prompt, input } => {
                rows.extend(
                    prompt
                        .lines()
                        .map(|line| Line::from(line.to_owned()).bold()),
                );
                if !input.secret
                    && let Some(default) = &input.default
                {
                    rows.push(Line::from(format!("Default: {default}")).fg(MUTED));
                }
                match input.kind {
                    InputKind::Text => {
                        let input_rows = self.text.rows(input.secret, true);
                        focus = rows.len() + self.text.cursor_row();
                        for (i, value) in input_rows.into_iter().enumerate() {
                            let prefix = if i == 0 { "› " } else { "  " };
                            rows.push(Line::from(format!("{prefix}{value}")).fg(ACCENT));
                        }
                        rows.push(
                            Line::from("Enter newline · Ctrl+S / Ctrl+Enter submit").fg(MUTED),
                        );
                    }
                    InputKind::Confirm => {}
                    InputKind::Choice => {
                        if self.choice_ready {
                            focus = rows.len() + self.choice;
                        }
                        if !self.choice_ready {
                            rows.push(Line::from("Select an option").fg(MUTED));
                        }
                        for (i, option) in input.options.iter().enumerate() {
                            let label = if input.secret {
                                format!("Option {}", i + 1)
                            } else {
                                option.clone()
                            };
                            rows.push(selected(label, self.choice_ready && self.choice == i));
                        }
                    }
                }
            }
        }
        Sheet::new(self.title(), rows, focus, ATTENTION)
    }
}
