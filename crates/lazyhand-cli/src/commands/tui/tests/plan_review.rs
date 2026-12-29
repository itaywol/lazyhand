use super::*;
use KeyCode::*;
use lazyhand_policy::PlanDecision;

fn review(app: &mut App, content: &str) -> oneshot::Receiver<InteractionResponse> {
    prompt(
        app,
        InteractionPayload::PlanReview {
            title: "Software factory".into(),
            summary: Some("Review the proposal before any files are written.".into()),
            content: content.to_string(),
            path_hint: None,
        },
    )
}

fn keep_comment(app: &mut App) {
    send(app, KeyEvent::new(Char('s'), KeyModifiers::CONTROL));
}

#[test]
fn reading_uses_the_whole_terminal_and_preserves_anchors_across_resize_and_docking() {
    let (_tmp, mut app) = fixture();
    let long = (1..=60)
        .map(|i| format!("Step {i} — {}", "A wrapped sentence. ".repeat(5)))
        .collect::<Vec<_>>()
        .join("\n");
    let content = format!(
        "# Scope\n{long}\n## Development\nInspect the repository\n## QA\nVerify the change"
    );
    let mut reply = review(&mut app, &content);
    let wide = render(&mut app, 165, 38);
    for text in [
        "Review plan",
        "Sections · Tab",
        "Step 15",
        "[z] dock",
        "[c] comment",
    ] {
        assert!(wide.contains(text), "{text}: {wide}");
    }
    assert!(!wide.contains("Graph ·") && !wide.contains("Activity"));
    press(&mut app, PageDown);
    let paged = render(&mut app, 165, 38);
    assert!(
        !paged.contains("Step 1 —") && paged.contains("Step 40"),
        "{paged}"
    );
    press(&mut app, Home);
    press(&mut app, Tab);
    let section = render(&mut app, 76, 23);
    assert!(
        section.contains("› Development") && section.contains("Line 62 /"),
        "{section}"
    );
    press(&mut app, Char('z'));
    let docked = render(&mut app, 150, 36);
    for text in ["Graph ·", "Review plan", "[z] expand", "Line 62 /"] {
        assert!(docked.contains(text), "{text}: {docked}");
    }
    press(&mut app, Char('z'));
    press(&mut app, End);
    let last = render(&mut app, 52, 18);
    assert!(
        last.contains("Verify the change") && last.contains("Line 65 /"),
        "{last}"
    );
    press(&mut app, Home);
    assert!(render(&mut app, 72, 20).contains("› Scope"));
    assert!(reply.try_recv().is_err());
}

#[test]
fn comments_are_local_until_sent_and_request_revision_with_the_original_markdown() {
    let (_tmp, mut app) = fixture();
    let content = "# Intake\nPaste a ticket\n## Scope\nInspect source\n## QA\nRun tests";
    let mut reply = review(&mut app, content);
    render(&mut app, 145, 30);
    press(&mut app, Down);
    press(&mut app, Char('c'));
    for ch in "a c d e r s x z".chars() {
        press(&mut app, Char(ch));
    }
    press(&mut app, Enter);
    app.paste("Fetch Linear by ID.");
    let typing = render(&mut app, 86, 24);
    assert!(
        typing.contains("Comment on line 2") && typing.contains("Fetch Linear by ID."),
        "{typing}"
    );
    keep_comment(&mut app);
    let marked = render(&mut app, 146, 32);
    assert!(
        marked.contains("1 comment") && marked.contains("[r] send comments"),
        "{marked}"
    );
    assert!(!marked.contains("[a] accept"));
    press(&mut app, Char('a'));
    press(&mut app, Char('e'));
    press(&mut app, Tab);
    press(&mut app, Char('c'));
    app.paste("Offer read-only discovery.");
    keep_comment(&mut app);
    assert!(render(&mut app, 145, 32).contains("2 comments"));
    press(&mut app, Char('n'));
    press(&mut app, Char('c'));
    app.paste(" Discard this edit");
    press(&mut app, Esc);
    press(&mut app, Esc);
    assert!(render(&mut app, 90, 26).contains("Discard unsent comments"));
    press(&mut app, Esc);
    assert!(reply.try_recv().is_err());
    press(&mut app, Char('r'));
    let InteractionResponse::PlanReview {
        decision,
        content: returned,
        feedback: Some(feedback),
        ..
    } = reply.try_recv().unwrap()
    else {
        panic!("expected a revision request");
    };
    assert_eq!(returned, content);
    assert_eq!(decision, PlanDecision::Deny);
    assert!(
        feedback.contains("Line 2:\n> Paste a ticket\na c d e r s x z\nFetch Linear by ID."),
        "{feedback}"
    );
    assert!(
        feedback.contains("Line 3:\n> ## Scope\nOffer read-only discovery."),
        "{feedback}"
    );
    assert!(!feedback.contains("Discard this edit"));
}

#[test]
fn wrapped_lines_and_comment_edits_keep_their_source_line() {
    let (_tmp, mut app) = fixture();
    let content = format!("# Scope\n{}\n## Next", "Inspect a repository. ".repeat(60));
    let mut reply = review(&mut app, &content);
    render(&mut app, 56, 16);
    press(&mut app, PageDown);
    press(&mut app, Char('c'));
    app.paste(&format!("{}final words", "long comment ".repeat(40)));
    let screen = render(&mut app, 56, 16);
    assert!(
        screen.contains("Comment on line 2") && screen.contains("final words"),
        "{screen}"
    );
    keep_comment(&mut app);
    press(&mut app, Char('c'));
    app.paste(" / edited");
    assert!(render(&mut app, 72, 22).contains("edited"));
    keep_comment(&mut app);
    press(&mut app, Char('x'));
    assert!(render(&mut app, 90, 24).contains("[a] accept"));
    press(&mut app, Char('a'));
    assert!(
        matches!(reply.try_recv(), Ok(InteractionResponse::PlanReview {
        decision: PlanDecision::Accept, feedback: None, content: original, ..
    }) if original == content)
    );
}

#[test]
fn feedback_combines_comments_with_the_overall_request() {
    let (_tmp, mut app) = fixture();
    let mut reply = review(&mut app, "# Delivery\nInclude implementation.");
    press(&mut app, Char('c'));
    app.paste("Include the rollout.");
    keep_comment(&mut app);
    press(&mut app, Char('d'));
    app.paste("Split the plan in two.");
    press(&mut app, Enter);
    let InteractionResponse::PlanReview {
        decision,
        feedback: Some(feedback),
        ..
    } = reply.try_recv().unwrap()
    else {
        panic!("expected feedback");
    };
    assert_eq!(decision, PlanDecision::Deny);
    assert!(feedback.starts_with("Split the plan in two."));
    assert!(feedback.contains("Include the rollout."));
}
