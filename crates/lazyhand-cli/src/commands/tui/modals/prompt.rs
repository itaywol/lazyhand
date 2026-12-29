use lazyhand_policy::{
    ApprovalKind, ApprovalOutcome, ApprovalScope, InputKind, InputStatus, InteractionPayload,
    InteractionRequest, InteractionResponse, StepDebugAction,
};
use ratatui::prelude::*;
use serde_json::Value;
use tokio::sync::oneshot;

use super::super::{
    editor::Editor,
    keymap::Action,
    mouse::{HitMap, Target},
    next,
    theme::*,
};
use super::Sheet;

mod access;
mod plan;
pub(in super::super) use plan::PlanReview;

pub(in super::super) struct Prompt {
    req: InteractionRequest,
    pub reply: oneshot::Sender<InteractionResponse>,
    text: Editor,
    choice: usize,
    choice_ready: bool,
    personal_scope: Option<String>,
    pub scroll: super::super::panes::Viewport,
    pub plan: Option<PlanReview>,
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
        let plan = match &req.payload {
            InteractionPayload::PlanReview { content, .. } => Some(PlanReview::new(content)),
            _ => None,
        };
        Self {
            req,
            reply,
            text: Editor::default(),
            choice,
            choice_ready,
            personal_scope: None,
            scroll: Default::default(),
            plan,
        }
    }

    pub fn set_personal_scope(&mut self, scope: String) {
        self.personal_scope = Some(scope);
    }

    pub fn plan_expanded(&self) -> bool {
        self.plan.as_ref().is_some_and(|plan| plan.expanded)
    }

    pub fn draw_plan(&mut self, frame: &mut Frame, area: Rect, hits: &mut HitMap) {
        if let (
            Some(plan),
            InteractionPayload::PlanReview {
                title,
                summary,
                content,
                ..
            },
        ) = (&mut self.plan, &self.req.payload)
        {
            plan.draw(frame, area, title, summary.as_deref(), content, hits);
        }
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
        if self.req.project_access.is_some() {
            return "Project access";
        }
        match &self.req.payload {
            InteractionPayload::Approval { .. } => "Approval needed",
            InteractionPayload::UserInput { input, .. } => match input.kind {
                InputKind::Text if input.secret => "Enter a masked answer",
                InputKind::Text => "Answer needed",
                InputKind::Choice => "Choose an option",
                InputKind::Confirm => "Confirmation needed",
            },
            InteractionPayload::PlanReview { .. } => {
                self.plan.as_ref().map_or("Review plan", PlanReview::title)
            }
            InteractionPayload::StepDebug { .. } => "Debug paused",
        }
    }

    pub fn escape_label(&self) -> &'static str {
        match self.req.payload {
            InteractionPayload::Approval { .. } | InteractionPayload::PlanReview { .. } => "deny",
            InteractionPayload::StepDebug { .. } => "abort",
            InteractionPayload::UserInput { .. } => "cancel",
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
            if let Some(plan) = &mut self.plan {
                plan.edited(&content);
            }
            *slot = content;
        }
    }

    pub fn accepts_text(&self) -> bool {
        self.plan.as_ref().is_some_and(PlanReview::editing)
            || matches!(self.payload(), InteractionPayload::UserInput { input, .. } if input.kind == InputKind::Text)
    }

    pub fn paste(&mut self, text: &str) {
        if let Some(plan) = &mut self.plan {
            plan.paste(text);
        } else if self.accepts_text() {
            self.text.insert(text);
            self.scroll.follow();
        }
    }

    pub fn pick(&mut self, choice: usize) {
        self.choice = choice;
        self.choice_ready = true;
        self.scroll.hold();
    }

    pub fn handle(&mut self, action: Action) -> Option<InteractionResponse> {
        if let InteractionPayload::PlanReview { content, .. } = &self.req.payload {
            return self.plan.as_mut()?.handle(action, content);
        }
        if let Action::Page(delta) = action {
            self.scroll.pages(delta);
            return None;
        }
        if let Action::Line(delta) = action {
            self.scroll.lines(delta);
            return None;
        }
        if self.req.project_access.is_none() {
            self.scroll.follow();
        }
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
            InteractionPayload::PlanReview { .. } => unreachable!(),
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
        let mut targets = vec![];
        let mut focus = 0;
        match self.payload() {
            InteractionPayload::Approval {
                request,
                allow_persist,
            } => {
                if let Some(action) = &request.action {
                    rows.push(Line::from(vec![
                        format!("{}?", lazyhand_policy::action_label(action.kind())).bold(),
                        format!("  {}", action.kind()).fg(MUTED),
                    ]));
                    rows.push(Line::from(action.target_summary()));
                } else {
                    let question = match request.kind {
                        ApprovalKind::DisableStrictMode => "Disable strict mode?",
                        ApprovalKind::Action => "Allow this action?",
                        ApprovalKind::Custom => "Approve this request?",
                    };
                    rows.push(Line::from(question).bold());
                    if !request.details.is_null() {
                        rows.push(Line::from(request.details.to_string()));
                    }
                }
                if !request.reason.is_empty() {
                    rows.push(Line::from(format!("Why: {}", request.reason)).fg(MUTED));
                }
                if *allow_persist && let Some(scope) = &self.personal_scope {
                    rows.push(Line::from(scope.clone()).fg(MUTED));
                }
            }
            InteractionPayload::PlanReview { .. } => unreachable!("plans have a dedicated reader"),
            InteractionPayload::StepDebug { name, input, prior } => {
                rows.push(Line::from(format!("Step · {name}")).bold());
                if let Some(input) = input {
                    rows.push(Line::from(format!("Input  {input}")));
                }
                rows.push(Line::from(format!("Prior  {prior}")).fg(MUTED));
            }
            InteractionPayload::UserInput { prompt, input } => {
                rows.extend(
                    prompt
                        .lines()
                        .map(|line| Line::from(line.to_owned()).bold()),
                );
                if !input.secret
                    && input.kind != InputKind::Choice
                    && let Some(default) = &input.default
                    && !default.is_null()
                {
                    let value = match default {
                        Value::Bool(true) => "Yes".to_string(),
                        Value::Bool(false) => "No".to_string(),
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    };
                    rows.push(Line::from(format!("Default: {value}")).fg(MUTED));
                }
                match input.kind {
                    InputKind::Text => {
                        let input_rows = self.text.rows(input.secret, true);
                        focus = rows.len() + self.text.cursor_row();
                        for (i, value) in input_rows.into_iter().enumerate() {
                            let prefix = if i == 0 { "› " } else { "  " };
                            rows.push(Line::from(format!("{prefix}{value}")).fg(ACCENT));
                        }
                    }
                    InputKind::Confirm => {}
                    InputKind::Choice => {
                        if self.choice_ready {
                            focus = rows.len() + self.choice;
                        }
                        if !self.choice_ready {
                            rows.push(Line::from("Select an option").fg(MUTED));
                        }
                        targets.resize(rows.len(), None);
                        for (i, option) in input.options.iter().enumerate() {
                            let label = if input.secret {
                                format!("Option {}", i + 1)
                            } else {
                                option.clone()
                            };
                            rows.push(selected(label, self.choice_ready && self.choice == i));
                            targets.push(Some(Target::Choice(i)));
                        }
                    }
                }
            }
        }
        let title = match self.req.step_id.as_deref().filter(|s| !s.is_empty()) {
            Some(step) => format!("{} · {step}", self.title()),
            None => self.title().to_owned(),
        };
        Sheet::new(title, rows, focus, ATTENTION).targets(targets)
    }
}
