use lazyhand_policy::{
    ApprovalOutcome, ApprovalScope, InputKind, InputStatus, InteractionPayload, InteractionRequest,
    InteractionResponse,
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
    pub scroll: super::super::panes::Viewport,
}

impl Prompt {
    pub fn new(req: InteractionRequest, reply: oneshot::Sender<InteractionResponse>) -> Self {
        let choice = match &req.payload {
            InteractionPayload::UserInput { input, .. } if !input.secret => input
                .options
                .iter()
                .position(|s| input.default.as_ref().is_some_and(|v| v == s))
                .unwrap_or(0),
            _ => 0,
        };
        Self {
            req,
            reply,
            text: Editor::default(),
            choice,
            scroll: Default::default(),
        }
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
        }
    }

    pub fn accepts_text(&self) -> bool {
        matches!(self.payload(), InteractionPayload::UserInput { input, .. } if input.kind == InputKind::Text)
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
                        self.choice =
                            next(self.choice, input.options.len(), action == Action::Next);
                        return None;
                    }
                    (InputKind::Choice, Action::Accept) => {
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
            }
            InteractionPayload::UserInput { prompt, input } => {
                rows.push(Line::from(prompt.clone()).bold());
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
                        focus = rows.len() + self.choice;
                        for (i, option) in input.options.iter().enumerate() {
                            let label = if input.secret {
                                format!("Option {}", i + 1)
                            } else {
                                option.clone()
                            };
                            rows.push(selected(label, self.choice == i));
                        }
                    }
                }
            }
        }
        Sheet::new(self.title(), rows, focus, ATTENTION)
    }
}
