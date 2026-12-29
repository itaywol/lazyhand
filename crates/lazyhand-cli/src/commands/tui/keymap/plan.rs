use crossterm::event::KeyCode::*;
use lazyhand_policy::ApprovalScope;

use super::{Action::*, Binding, bind, page_keys, text_submit};
use crate::commands::tui::modals::PlanReview;

pub(super) fn hints(keys: Vec<Binding>) -> Vec<Binding> {
    super::ordered(
        &keys,
        &[
            Accept,
            Edit(super::Edit::Type('\n')),
            Answer(true),
            Comment,
            SendComments,
            Approve(ApprovalScope::Once, None),
            Deny,
            Zoom,
            NextComment,
            RemoveComment,
            FocusNext,
            EditFile,
            ApplyHint,
            Back,
        ],
    )
}

pub(super) fn bindings(plan: &PlanReview) -> Vec<Binding> {
    if plan.discarding() {
        return vec![
            bind(Char('y'), Answer(true), "discard and deny"),
            bind(Esc, Back, "keep reviewing"),
        ];
    }
    if plan.commenting() {
        let mut keys = text_submit("keep comment").to_vec();
        keys.push(bind(Esc, Back, "cancel edit"));
        return keys;
    }
    if plan.editing() {
        return vec![
            bind(Enter, Accept, "send feedback"),
            bind(Esc, Back, "back"),
        ];
    }
    let mut keys = vec![
        bind(Up, Line(-1), "up"),
        bind(Down, Line(1), "down"),
        bind(Home, PlanBoundary(false), "start"),
        bind(End, PlanBoundary(true), "end"),
        bind(Tab, FocusNext, "next section"),
        bind(BackTab, FocusPrevious, "previous section"),
        bind(
            Char('z'),
            Zoom,
            if plan.expanded { "dock" } else { "expand" },
        ),
        bind(
            Char('c'),
            Comment,
            if plan.on_comment() {
                "edit comment"
            } else {
                "comment"
            },
        ),
        bind(Char('s'), ApplyHint, "save"),
        bind(Esc, Back, "deny"),
    ];
    keys.extend(page_keys());
    if plan.has_comments() {
        keys.push(bind(Char('r'), SendComments, "send comments"));
        keys.push(bind(Char('n'), NextComment, "next comment"));
        keys.push(bind(Char('d'), Deny, "add feedback"));
        if plan.on_comment() {
            keys.push(bind(Char('x'), RemoveComment, "remove"));
        }
    } else {
        keys.push(bind(
            Char('a'),
            Approve(ApprovalScope::Once, None),
            "accept",
        ));
        keys.push(bind(Char('d'), Deny, "request changes"));
        keys.push(bind(Char('e'), EditFile, "edit"));
    }
    keys
}
