use super::*;
use KeyCode::*;
use lazyhand_telemetry::{ActivityLevel, EventKind, GraphEvent};

fn report(app: &mut App, name: &str, lines: usize) {
    app.activity.report(
        ActivityLevel::Pass,
        name.into(),
        Some(
            (0..lines)
                .map(|n| format!("detail-{n:02}"))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
    );
}

#[test]
fn expansion_reveals_the_whole_report_and_arrow_keys_scroll_the_overflow() {
    let (_dir, mut app) = fixture();
    app.view.focus = layout::Focus::Activity;
    app.view.zoom = true;
    for n in 0..14 {
        report(&mut app, &format!("earlier {n}"), 1);
    }
    report(&mut app, "Providers doctor", 24);
    report(&mut app, "Later run", 1);
    render(&mut app, 60, 14);
    press(&mut app, Up);
    press(&mut app, Right);
    let expanded = render(&mut app, 60, 14);
    assert!(
        expanded.contains("▾ Providers doctor") && expanded.contains("detail-08"),
        "{expanded}"
    );
    assert!(!expanded.contains("Later run"));
    for n in 9..24 {
        press(&mut app, Down);
        let screen = render(&mut app, 60, 14);
        assert!(
            screen.contains(&format!("detail-{n:02}"))
                && !screen.contains("Later run")
                && screen.contains("Activity · Providers doctor"),
            "{screen}"
        );
    }
    press(&mut app, Down);
    assert!(render(&mut app, 60, 14).contains("› ▸ Later run"));
    press(&mut app, Up);
    let previous = render(&mut app, 60, 14);
    assert!(
        previous.contains("detail-23") && !previous.contains("Later run"),
        "{previous}"
    );
    press(&mut app, Up);
    let scrolled = render(&mut app, 60, 14);
    assert!(!scrolled.contains("detail-23"), "{scrolled}");
    press(&mut app, Left);
    let folded = render(&mut app, 60, 14);
    assert!(
        folded.contains("› ▸ Providers doctor") && folded.contains("Later run"),
        "{folded}"
    );
    assert!(!folded.contains("detail-"));
}

#[test]
fn expanded_restricted_provider_error_has_one_cause_and_one_actionable_hint() {
    let (_dir, mut app) = fixture();
    app.report_error("runtime error: runtime error: restricted runs do not support CLI model provider `grok`\nLazyhand cannot isolate `grok` for agent.run.\nstack traceback:".into());
    let summary = render(&mut app, 130, 24);
    assert!(
        summary.contains("xAI API") && !summary.contains("providers doctor"),
        "{summary}"
    );
    assert!(!summary.contains("stack traceback"));
    press(&mut app, Enter);
    let open = render(&mut app, 130, 24);
    assert_eq!(open.matches("restricted runs").count(), 1, "{open}");
    assert_eq!(open.matches("xAI API").count(), 1, "{open}");
    assert!(
        open.contains("stack traceback") && !open.contains("runtime error:"),
        "{open}"
    );
}

#[test]
fn paging_and_refolding_follow_the_rendered_entry_across_wrapping_and_resize() {
    let (_dir, mut app) = fixture();
    app.view.focus = layout::Focus::Activity;
    app.view.zoom = true;
    app.activity.report(
        ActivityLevel::Pass,
        "Report".into(),
        Some(format!("{}last-marker", "wrapped text ".repeat(90))),
    );
    for n in 0..12 {
        report(&mut app, &format!("newer {n}"), 1);
    }
    render(&mut app, 38, 14);
    press(&mut app, PageUp);
    let first = render(&mut app, 38, 14);
    assert!(first.contains("› ▸ Report"), "{first}");
    press(&mut app, Enter);
    render(&mut app, 38, 14);
    press(&mut app, PageDown);
    let middle = render(&mut app, 38, 14);
    assert!(
        middle.contains("wrapped text") && !middle.contains("newer"),
        "{middle}"
    );
    let resized = render(&mut app, 65, 18);
    assert!(resized.contains("wrapped text"), "{resized}");
    press(&mut app, Enter);
    let folded = render(&mut app, 65, 18);
    assert!(
        folded.contains("› ▸ Report") && !folded.contains("wrapped text"),
        "{folded}"
    );
    press(&mut app, End);
    assert!(render(&mut app, 65, 18).contains("› ▸ newer 11"));
}

#[test]
fn unfolding_a_step_at_the_bottom_brings_its_children_into_view() {
    let (_dir, mut app) = fixture();
    app.view.focus = layout::Focus::Activity;
    app.view.zoom = true;
    for n in 0..15 {
        report(&mut app, &format!("previous {n}"), 1);
    }
    let event = |event, id: &str, parent: &str, data| GraphEvent {
        v: 1,
        seq: 1,
        ts_ms: 0,
        run_id: "r".into(),
        trace_id: "t".into(),
        span_id: id.into(),
        parent_span_id: Some(parent.into()),
        event,
        data,
    };
    app.activity.event(&event(
        EventKind::StepStarted,
        "step",
        "root",
        json!({"name":"review"}),
    ));
    for n in 0..7 {
        app.activity.event(&event(
            EventKind::OutputMessage,
            &format!("m{n}"),
            "step",
            json!({"message":format!("child {n}")}),
        ));
    }
    render(&mut app, 60, 14);
    press(&mut app, Enter);
    let open = render(&mut app, 60, 14);
    assert!(
        open.contains("› ▾ Step · review") && open.contains("child 6"),
        "{open}"
    );
    press(&mut app, Down);
    press(&mut app, Char('Z'));
    let closed = render(&mut app, 60, 14);
    assert!(
        closed.contains("› ▸ Step · review") && !closed.contains("child 6"),
        "{closed}"
    );
}
