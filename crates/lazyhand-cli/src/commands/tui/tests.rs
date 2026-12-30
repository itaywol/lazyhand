use std::time::Duration;

use lazyhand_policy::{
    Action, ApprovalKind, ApprovalRequest, ApprovalScope, InputSpec, InputStatus,
    InteractionRequest, InteractionResponse, PersistTarget,
};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};
use serde_json::{Value, json};
use tempfile::TempDir;

use super::modals::Prompt;
use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use lazyhand_policy::{InputKind, InteractionPayload};
use tokio::sync::oneshot;

mod activity_scroll;
mod chrome;
mod commands;
mod mouse;
mod plan_review;
mod project;
mod screens;
mod workspaces;

fn fixture() -> (TempDir, App) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(
        root.join("lazyhand.toml"),
        "[workspace]\nworkflows = ['.', 'workflows/*']",
    )
    .unwrap();
    for (dir, name) in [
        (".", "first"),
        ("workflows/second", "second"),
        ("_drafts/demo", "demo"),
    ] {
        let dir = root.join(dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("manifest.yaml"), format!(
            "schema: lazyhand/1\nname: {name}\nversion: 1.0.0\ninputs:\n  note: {{ type: string }}\n  pin: {{ type: string, sensitive: true }}\n"
        )).unwrap();
        std::fs::write(
            dir.join("workflow.lua"),
            r#"function workflow.main()
  --- Collect data
  step("collect", function() return fs.read("data.txt") end)
end"#,
        )
        .unwrap();
    }
    let app = App::new(Catalog::discover(root).unwrap(), None);
    (tmp, app)
}

fn draw(app: &mut App, width: u16, height: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| ui::draw(frame, app)).unwrap();
    terminal.backend().buffer().clone()
}

fn render(app: &mut App, width: u16, height: u16) -> String {
    draw(app, width, height)
        .content
        .chunks(width.into())
        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn pane_text(screen: &str, title: &str) -> String {
    let rows: Vec<Vec<char>> = screen.lines().map(|line| line.chars().collect()).collect();
    let heading: Vec<char> = format!("╭ {title} ").chars().collect();
    let (top, left) = rows
        .iter()
        .enumerate()
        .find_map(|(top, row)| {
            let left = row
                .windows(heading.len())
                .position(|cells| cells == heading)?;
            Some((top, left))
        })
        .unwrap_or_else(|| panic!("{title} missing\n{screen}"));
    let right = left + rows[top][left..].iter().position(|c| *c == '╮').unwrap();
    rows[top + 1..]
        .iter()
        .take_while(|row| row[left] == '│')
        .flat_map(|row| {
            let text: String = row[left + 1..right].iter().collect();
            text.split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn press(app: &mut App, key: KeyCode) {
    send(app, KeyEvent::new(key, KeyModifiers::NONE));
}

fn send(app: &mut App, key: KeyEvent) {
    if let Some(action) = keymap::resolve(app, key) {
        app.dispatch(action).unwrap();
    }
}

fn prompt(app: &mut App, payload: InteractionPayload) -> oneshot::Receiver<InteractionResponse> {
    let (reply, rx) = oneshot::channel();
    app.overlay = Some(app::Overlay::Prompt(Box::new(Prompt::new(
        InteractionRequest::new("run", payload, Duration::from_secs(60)),
        reply,
    ))));
    rx
}

#[test]
fn workspace_views_and_neutral_runner_picker() {
    use KeyCode::*;
    let (_tmp, mut app) = fixture();
    let wide = render(&mut app, 120, 30);
    for text in ["Workspaces", "◇ demo", "Collect data", "Steps", "Ctrl+P"] {
        assert!(wide.contains(text), "{wide}");
    }
    assert!(!wide.contains('☕') && !wide.contains('≋'), "{wide}");
    assert!(!wide.contains("data.txt"));
    press(&mut app, Char('g'));
    let narrow = render(&mut app, 56, 24);
    assert!(
        narrow.contains("Detailed") && (narrow.contains("fs.read") || narrow.contains("╭─ fs")),
        "{narrow}"
    );
    press(&mut app, Char('w'));
    assert!(render(&mut app, 56, 24).contains("demo  ·  draft"));
    press(&mut app, Esc);
    press(&mut app, Char('x'));
    assert!(render(&mut app, 80, 20).contains("another workflow"));
    press(&mut app, Enter);
    press(&mut app, Enter);
    assert_eq!(app.catalog().selected().unwrap().name, "second");
    assert_eq!(app.inputs.editor().unwrap().as_str(), "first");
    press(&mut app, Tab);
    app.paste("secret-pin");
    assert!(!render(&mut app, 56, 24).contains("secret-pin"));
    render(&mut app, 8, 3);
}

#[test]
fn reordered_manifest_keeps_form_values_bound_to_their_names() {
    let (_tmp, mut app) = fixture();
    press(&mut app, KeyCode::Enter);
    app.paste("release");
    press(&mut app, KeyCode::Tab);
    app.paste("1234");
    let mut reloaded = app.catalog().selected().unwrap().load().unwrap();
    reloaded.manifest.inputs.reverse();
    let inputs = app.inputs.parse(&reloaded).unwrap();
    assert_eq!(inputs["note"], "release");
    assert_eq!(inputs["pin"], "1234");
}

#[test]
fn overview_keeps_configuration_in_the_inspector_and_inputs_in_the_form() {
    use KeyCode::*;
    let (tmp, mut app) = fixture();
    let home = render(&mut app, 160, 28);
    for hidden in [
        "0 tok",
        "provider",
        "Strict",
        "Grants",
        "run history",
        "inspector",
        "note  ",
        "page up",
    ] {
        assert!(!home.contains(hidden), "{home}");
    }
    let folder = tmp.path().file_name().unwrap().to_string_lossy();
    assert!(
        home.lines()
            .any(|line| line.contains('/') && line.contains(folder.as_ref())),
        "{home}"
    );
    press(&mut app, Enter);
    assert!(render(&mut app, 70, 22).contains("note"));
    app.paste("unfinished");
    press(&mut app, Esc);
    let pages = catalog::inspect(app.pkg.as_ref().unwrap(), app.catalog(), Some("local")).unwrap();
    app.overlay = Some(app::Overlay::Document(panes::Document::inspector(pages)));
    let overview = render(&mut app, 120, 24);
    assert!(overview.contains("Workspace") && !overview.contains("Selected provider:"));
    assert!(!overview.contains("Workspaces") && !overview.contains("Graph ·"));
    press(&mut app, Tab);
    let models = render(&mut app, 52, 20);
    assert!(models.contains("Selected provider: local") && models.contains("Configured providers"));
    press(&mut app, Right);
    let access = render(&mut app, 52, 20);
    assert!(access.contains("Inspector · Permissions") && access.contains("Overlays:"));
    assert!(!access.contains(": null"));
    press(&mut app, BackTab);
    assert!(render(&mut app, 52, 20).contains("Inspector · Models"));
    press(&mut app, Esc);
    press(&mut app, Enter);
    assert_eq!(app.inputs.editor().unwrap().as_str(), "unfinished");
}

#[test]
fn run_details_reveal_diagnostics_and_full_output_without_hiding_failures() {
    use KeyCode::*;
    use lazyhand_telemetry::{EventKind::*, GraphEvent};
    let (_tmp, mut app) = fixture();
    for (event, data) in [
        (RunStarted, json!({"inputs": {"path":"report.md"}})),
        (LogEmitted, json!({"level":"debug","message":"diagnostic"})),
        (OutputMessage, json!({"message":"Report ready"})),
        (
            CheckRecorded,
            json!({"passed":false, "name":"validation failed"}),
        ),
        (
            RunFinished,
            json!({"outputs":{"title":"March","rows":[{"id":"row-123"}]}}),
        ),
    ] {
        app.activity.event(&GraphEvent {
            event,
            data,
            v: 1,
            seq: 0,
            ts_ms: 0,
            parent_span_id: None,
            run_id: "run".into(),
            trace_id: "trace".into(),
            span_id: "root".into(),
        });
    }
    for replay in [false, true] {
        app.view.replay = replay;
        if replay {
            app.view.focus = layout::Focus::Graph;
        }
        let focus = app.view.focus;
        let summary = render(&mut app, 132, 32);
        for visible in ["Report ready", "March", "validation failed", "run details"] {
            assert!(summary.contains(visible), "{summary}");
        }
        assert_eq!(summary.contains("Workspaces"), !replay);
        for hidden in ["diagnostic", "report.md", "row-123"] {
            assert!(!summary.contains(hidden), "{summary}");
        }
        press(&mut app, Char('v'));
        let detail = render(&mut app, 132, 32);
        for visible in [
            "Run details",
            "diagnostic",
            "report.md",
            "row-123",
            "Graph ·",
        ] {
            assert!(detail.contains(visible), "{detail}");
        }
        press(&mut app, Esc);
        assert_eq!(app.view.replay, replay);
        assert_eq!(app.view.focus, focus);
        assert!(!render(&mut app, 132, 32).contains("diagnostic"));
    }
}

#[test]
fn palette_filters_available_actions_and_editors_own_the_keyboard() {
    use KeyCode::*;
    let (_tmp, mut app) = fixture();
    let palette = KeyEvent::new(Char('p'), KeyModifiers::CONTROL);
    send(&mut app, palette);
    for c in "detailed".chars() {
        press(&mut app, Char(c));
    }
    let screen = render(&mut app, 100, 26);
    assert!(screen.contains("Commands") && screen.contains("steps / detailed"));
    press(&mut app, Enter);
    assert!(render(&mut app, 100, 26).contains("Graph · Detailed"));
    for key in [Char('?'), Char('~'), Down, Enter] {
        press(&mut app, key);
    }
    assert!(render(&mut app, 80, 24).contains("No matching commands"));
    press(&mut app, Esc);
    press(&mut app, Enter);
    send(&mut app, palette);
    app.paste("α界");
    for key in [Left, Backspace, Char('?'), Char('q'), Char('g'), Char(']')] {
        press(&mut app, key);
    }
    assert_eq!(app.inputs.editor().unwrap().as_str(), "?qg]界");
    assert!(app.picker().is_none());
    press(&mut app, Esc);
    assert!(render(&mut app, 100, 26).contains("Graph · Detailed"));
}

#[test]
fn split_resizes_in_both_orientations_and_survives_zoom() {
    use KeyCode::*;
    let (_tmp, mut app) = fixture();
    app.activity.detail("Ready to resize".into());
    let split = |app: &mut App, width| {
        let text = render(app, width, 32);
        let (row, _line) = text
            .lines()
            .enumerate()
            .find(|(_, s)| s.contains("Graph ·"))
            .unwrap();
        let activity = text.lines().find_map(|s| s.find("Activity")).unwrap();
        (row, activity)
    };
    let wide = split(&mut app, 140);
    let narrow = split(&mut app, 60);
    for _ in 0..3 {
        press(&mut app, Char(']'));
    }
    let resized = split(&mut app, 140);
    assert!(resized.1 < wide.1 && split(&mut app, 60).0 >= narrow.0);
    press(&mut app, Char('z'));
    let graph = render(&mut app, 140, 32);
    assert!(graph.contains("Graph ·") && !graph.contains("Activity"));
    press(&mut app, Tab);
    assert!(!render(&mut app, 140, 32).contains("Graph ·"));
    press(&mut app, Esc);
    assert_eq!(split(&mut app, 140), resized);
    press(&mut app, Char('b'));
    assert!(!render(&mut app, 140, 32).contains("Workspaces"));
}

#[test]
fn canvas_draws_forks_joins_and_back_edges_and_inspects_the_selected_branch() {
    use KeyCode::*;
    let (tmp, mut app) = fixture();
    std::fs::write(
        tmp.path().join("workflow.lua"),
        r#"function workflow.main()
  step("choose", function() end)
  if ready then
    step("accept", function() end)
  else
    --- Revise
    --- Ask the author for changes.
    --- @group Review
    step("revise", function() end)
  end
  step("combine", function() end)
  while more do step("retry", function() end) end
  step("save", function() end)
end"#,
    )
    .unwrap();
    app.reload().unwrap();
    press(&mut app, Char('z'));
    let graph = render(&mut app, 110, 45);
    for item in ["Canvas", "▼ yes", "▼ no", "┴", "┬", "↻", "Save"] {
        assert!(graph.contains(item), "missing {item}\n{graph}");
    }
    assert!(
        graph
            .lines()
            .any(|s| s.contains("Accept") && s.contains("Revise")),
        "{graph}"
    );
    for key in [Down, Right, Enter] {
        press(&mut app, key);
    }
    let detail = render(&mut app, 110, 35);
    for item in [
        "▶ ○ Revise",
        "Review",
        "Ask the author",
        "workflow.lua:9",
        "pending",
    ] {
        assert!(detail.contains(item), "{detail}");
    }
    press(&mut app, Char('c'));
    assert!(matches!(app.overlay, Some(app::Overlay::Node(_))) && app.live.is_none());
    press(&mut app, Esc);
    press(&mut app, Char('+'));
    let expanded = render(&mut app, 110, 45);
    assert!(expanded.contains("pending") && !expanded.contains("Ask the author"));
    assert!(expanded.contains("▶ ○ Revise") && expanded.contains("○ Accept"));
    press(&mut app, Char('c'));
    let list = render(&mut app, 110, 45);
    assert!(!list.contains("Canvas") && list.contains("├─ ○ Revise"));
    assert!(list.contains("c canvas"));
    press(&mut app, Char('c'));
    assert!(render(&mut app, 110, 45).contains("○ Accept"));
    assert!(!render(&mut app, 42, 22).contains("Canvas"));
    assert!(render(&mut app, 110, 45).contains("Canvas"));
}

#[test]
fn canvas_expands_scoped_child_ids_and_resumes_at_the_parent() {
    use KeyCode::*;
    let (tmp, mut app) = fixture();
    std::fs::write(
        tmp.path().join("workflow.lua"),
        r#"function workflow.main()
  step("call", function() workflow.run("second") end)
  step("resume", function() end)
end"#,
    )
    .unwrap();
    app.reload().unwrap();
    press(&mut app, Char('z'));
    let expanded = render(&mut app, 100, 40);
    let mut previous = 0;
    for item in [
        "Call",
        "[-]",
        "Collect data",
        "Return · second",
        "Resume",
        "Finish",
    ] {
        let pos = expanded
            .find(item)
            .unwrap_or_else(|| panic!("{item}\n{expanded}"));
        assert!(pos > previous);
        previous = pos;
    }
    assert_eq!(expanded.matches('▼').count(), 6);
    assert!(expanded.contains("┊ │ ○ Collect data"));
    press(&mut app, Down);
    press(&mut app, Down);
    assert!(render(&mut app, 100, 40).contains("▶ ○ Collect data"));
    press(&mut app, Char(' '));
    let folded = render(&mut app, 100, 40);
    assert!(
        folded.contains("▶ ○ second") && folded.contains("[+") && !folded.contains("Collect data")
    );
    assert_eq!(folded.matches('▼').count(), 4);
    press(&mut app, Down);
    press(&mut app, Char(' '));
    assert!(render(&mut app, 100, 40).contains("▶ ○ Resume"));
}

#[test]
fn canvas_tracks_live_waits_until_navigation_then_resumes_on_end() {
    use KeyCode::*;
    use lazyhand_telemetry::{EventKind::*, GraphEvent};
    let (tmp, mut app) = fixture();
    let body = (0..12)
        .map(|n| format!("  step(\"stage_{n}\", function() end)\n"))
        .collect::<String>();
    std::fs::write(
        tmp.path().join("workflow.lua"),
        format!("function workflow.main()\n{body}end"),
    )
    .unwrap();
    app.reload().unwrap();
    press(&mut app, Char('z'));
    let top = render(&mut app, 88, 18);
    assert!(top.contains("Stage 0") && !top.contains("Stage 10"));
    for (event, span, parent, data) in [
        (RunStarted, "root", None, json!({})),
        (
            StepStarted,
            "step",
            Some("root"),
            json!({"name":"stage_10"}),
        ),
        (
            InteractionRequested,
            "ask",
            Some("step"),
            json!({"kind":"user_input"}),
        ),
    ] {
        app.graph.apply(&GraphEvent {
            v: 1,
            seq: 1,
            trace_id: "trace".into(),
            ts_ms: 1,
            run_id: "run".into(),
            event,
            span_id: span.into(),
            parent_span_id: parent.map(str::to_owned),
            data,
        });
    }
    let active = render(&mut app, 88, 18);
    assert!(
        active.contains("? Stage 10") && active.contains("Waiting for input"),
        "{active}"
    );
    press(&mut app, PageUp);
    let manual = render(&mut app, 88, 18);
    assert!(!manual.contains("Stage 10"), "{manual}");
    assert_eq!(manual, render(&mut app, 88, 18));
    press(&mut app, End);
    assert!(render(&mut app, 88, 18).contains("? Stage 10"));
}

#[test]
fn focused_graph_pages_through_wrapped_labels_without_switching_workflows() {
    use KeyCode::*;
    let (tmp, mut app) = fixture();
    let body = (0..12).map(|n| format!(
        "  --- Long graph label that needs a second line to show marker{n}\n  step(\"s{n}\", function() end)\n"
    )).collect::<String>();
    std::fs::write(
        tmp.path().join("workflow.lua"),
        format!("function workflow.main()\n{body}end"),
    )
    .unwrap();
    app.reload().unwrap();
    press(&mut app, BackTab);
    let start = render(&mut app, 48, 24);
    assert!(start.contains("marker0") && start.contains("1–"), "{start}");
    press(&mut app, Down);
    for _ in 0..8 {
        press(&mut app, PageDown);
    }
    let end = render(&mut app, 48, 24);
    assert!(
        end.contains("marker11") && !end.contains("marker0"),
        "{end}"
    );
    assert_eq!(app.catalog().selected().unwrap().name, "first");
    press(&mut app, End);
    assert!(render(&mut app, 48, 24).contains("marker0"));
}

#[test]
fn approval_shows_exact_target_and_only_persists_when_offered() {
    let (_tmp, mut app) = fixture();
    for allowed in [true, false] {
        let mut rx = prompt(
            &mut app,
            InteractionPayload::Approval {
                request: ApprovalRequest {
                    kind: ApprovalKind::Action,
                    action: Some(Action::FsRead {
                        path: "data/example.txt".into(),
                    }),
                    reason: "Read report".into(),
                    run_id: "run".into(),
                    details: Value::Null,
                },
                allow_persist: allowed,
            },
        );
        let text = render(&mut app, 94, 24);
        assert!(
            text.contains("Read files?")
                && text.contains("fs.read")
                && text.contains("Why: Read report")
                && text.contains("data/example.txt"),
            "{text}"
        );
        assert_eq!(text.contains("o  overrides"), allowed);
        assert!(!text.contains("PgDn"));
        app.paste("yaom");
        press(&mut app, KeyCode::Char('?'));
        press(&mut app, KeyCode::Char('g'));
        assert!(app.picker().is_none());
        let narrow = render(&mut app, 54, 24);
        assert!(narrow.contains("Graph · Steps") && narrow.contains("data/example.txt"));
        send(
            &mut app,
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
        );
        assert!(rx.try_recv().is_err());
        press(&mut app, KeyCode::Char('o'));
        if !allowed {
            assert!(rx.try_recv().is_err());
            press(&mut app, KeyCode::Char('a'));
        }
        let InteractionResponse::Approval { scope, persist, .. } = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(scope, ApprovalScope::Run);
        assert_eq!(persist, allowed.then_some(PersistTarget::Overrides));
    }
}

#[test]
fn input_prompts_mask_text_select_choices_and_cancel() {
    use KeyCode::*;
    let (_tmp, mut app) = fixture();
    for (kind, key, expected) in [
        (InputKind::Text, Enter, json!("private")),
        (InputKind::Choice, Enter, json!("two")),
        (InputKind::Confirm, Char('n'), json!(false)),
        (InputKind::Text, Esc, Value::Null),
    ] {
        let submit = if kind == InputKind::Text && key == Enter {
            KeyEvent::new(Char('s'), KeyModifiers::CONTROL)
        } else {
            KeyEvent::new(key, KeyModifiers::NONE)
        };
        let mut rx = prompt(
            &mut app,
            InteractionPayload::UserInput {
                prompt: "Your answer?".into(),
                input: InputSpec {
                    kind,
                    secret: kind == InputKind::Text,
                    default: None,
                    options: vec!["one".into(), "two".into()],
                    fallback_default: false,
                },
            },
        );
        app.paste("private");
        press(&mut app, Down);
        if kind == InputKind::Choice {
            press(&mut app, Down);
        }
        let text = render(&mut app, 48, 17);
        assert!(
            text.contains("Your answer?") && !text.contains("private"),
            "{text}"
        );
        send(&mut app, submit);
        let InteractionResponse::UserInput { status, value, .. } = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(
            status,
            if key == Esc {
                InputStatus::Cancelled
            } else {
                InputStatus::Answered
            }
        );
        assert_eq!(value, expected);
    }
}

#[test]
fn evolve_graph_follows_the_authoring_path_in_canvas_and_list() {
    use lazyhand_telemetry::{EventKind::*, GraphEvent};
    let (_tmp, mut app) = fixture();
    let path = camino::Utf8Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("templates/self-evolving-workflow/workflows/root");
    let pkg = lazyhand_format::WorkflowPackage::load(&path).unwrap();
    let graph = crate::commands::graph::load_graph(&pkg, true).unwrap();
    app.graph.reset(Some(graph));
    press(&mut app, KeyCode::Char('z'));
    for (event, id, parent, data) in [
        (RunStarted, "run", None, json!({"authoring":true})),
        (
            StepStarted,
            "plan",
            Some("run"),
            json!({"name":"plan_workflow"}),
        ),
        (
            AgentStart,
            "a",
            Some("plan"),
            json!({"prompt":"brainstorm"}),
        ),
        (
            CapabilityStarted,
            "tool",
            Some("a"),
            json!({"action":"introspect.spec"}),
        ),
        (
            CapabilityFinished,
            "tool",
            Some("a"),
            json!({"status":"ok"}),
        ),
        (
            AgentProgress,
            "progress",
            Some("a"),
            json!({"kind":"generation","bytes":6153}),
        ),
    ] {
        app.graph.apply(&GraphEvent {
            v: 1,
            seq: 1,
            trace_id: "trace".into(),
            ts_ms: chrono::Utc::now().timestamp_millis() as u64,
            run_id: "run".into(),
            event,
            span_id: id.into(),
            parent_span_id: parent.map(str::to_owned),
            data,
        });
    }
    let canvas = render(&mut app, 99, 50);
    for what in [
        "Canvas",
        "Collaborate on the workflow plan",
        "brainstorm",
        "spec",
        "6153 bytes",
    ] {
        assert!(canvas.contains(what), "missing {what}\n{canvas}");
    }
    assert!(!canvas.contains("Route task"), "{canvas}");
    let list = render(&mut app, 47, 38);
    assert!(
        list.contains("brainstorm") && list.contains("introspect.spec"),
        "{list}"
    );
    assert!(!list.contains("Route task"), "{list}");
}

#[test]
fn graph_renders_live_agent_tool_calls_and_folds_them() {
    use KeyCode::*;
    use lazyhand_telemetry::{EventKind::*, GraphEvent};
    let (tmp, mut app) = fixture();
    std::fs::create_dir_all(tmp.path().join("prompts")).unwrap();
    std::fs::write(
        tmp.path().join("prompts/draft.md"),
        "---\nname: draft\noutput:\n  type: object\n  additionalProperties: true\n---\nDraft.\n",
    )
    .unwrap();
    std::fs::write(
        tmp.path().join("workflow.lua"),
        r#"function workflow.main()
  step("work", function()
    agent.run("draft")
  end)
end"#,
    )
    .unwrap();
    app.reload().unwrap();
    press(&mut app, Char('z'));
    for (event, span, parent, data) in [
        (RunStarted, "root", None, json!({})),
        (StepStarted, "step", Some("root"), json!({"name":"work"})),
        (AgentStart, "agent", Some("step"), json!({"prompt":"draft"})),
        (
            CapabilityStarted,
            "read",
            Some("agent"),
            json!({"action":"fs.read","target":"./note.txt"}),
        ),
    ] {
        app.graph.apply(&GraphEvent {
            v: 1,
            seq: 1,
            trace_id: "trace".into(),
            ts_ms: 1,
            run_id: "run".into(),
            event,
            span_id: span.into(),
            parent_span_id: parent.map(str::to_owned),
            data,
        });
    }
    let live = render(&mut app, 110, 40);
    assert!(
        live.contains("╭─ step")
            && live.contains("╭─ fs")
            && live.contains("read")
            && live.contains("note.txt"),
        "{live}"
    );
    app.graph.apply(&GraphEvent {
        v: 1,
        seq: 2,
        trace_id: "trace".into(),
        ts_ms: 2,
        run_id: "run".into(),
        event: ApprovalRequested,
        span_id: "approve".into(),
        parent_span_id: Some("agent".into()),
        data: json!({"action":"fs.write","target":"./out.txt"}),
    });
    let waiting = render(&mut app, 110, 40);
    assert!(
        waiting.contains("write") && waiting.contains("out.txt") && waiting.contains('!'),
        "{waiting}"
    );
    app.graph.apply(&GraphEvent {
        v: 1,
        seq: 3,
        trace_id: "trace".into(),
        ts_ms: 3,
        run_id: "run".into(),
        event: ApprovalResolved,
        span_id: "approve".into(),
        parent_span_id: Some("agent".into()),
        data: json!({"outcome":"approved","source":"telegram"}),
    });
    app.graph.apply(&GraphEvent {
        v: 1,
        seq: 4,
        trace_id: "trace".into(),
        ts_ms: 4,
        run_id: "run".into(),
        event: CapabilityFinished,
        span_id: "read".into(),
        parent_span_id: Some("agent".into()),
        data: json!({"status":"ok","duration_ms":8}),
    });
    app.graph.apply(&GraphEvent {
        v: 1,
        seq: 5,
        trace_id: "trace".into(),
        ts_ms: 5,
        run_id: "run".into(),
        event: CapabilityStarted,
        span_id: "write".into(),
        parent_span_id: Some("agent".into()),
        data: json!({"action":"fs.write","target":"./out.txt"}),
    });
    app.graph.apply(&GraphEvent {
        v: 1,
        seq: 6,
        trace_id: "trace".into(),
        ts_ms: 6,
        run_id: "run".into(),
        event: CapabilityFinished,
        span_id: "write".into(),
        parent_span_id: Some("agent".into()),
        data: json!({"status":"error","duration_ms":4}),
    });
    let finished = render(&mut app, 110, 40);
    assert!(
        finished.contains('✓')
            && finished.contains('✗')
            && finished.contains("out.txt")
            && finished.contains("via")
            && finished.contains("telegram"),
        "{finished}"
    );
    let narrow = render(&mut app, 36, 24);
    assert!(
        narrow.contains("via") || narrow.contains("tele"),
        "{narrow}"
    );
    press(&mut app, Char('g'));
    let detailed = render(&mut app, 110, 40);
    let agent_at = detailed
        .find("[-]")
        .unwrap_or_else(|| panic!("agent card missing\n{detailed}"));
    let tool_at = detailed
        .find("note.txt")
        .unwrap_or_else(|| panic!("tool call missing\n{detailed}"));
    assert!(
        detailed.contains("╭─ agent")
            && detailed.contains("╭─ fs")
            && detailed.contains("[-]")
            && tool_at > agent_at,
        "{detailed}"
    );
    let agent_line = detailed[..agent_at].matches('\n').count();
    let tool_line = detailed[..tool_at].matches('\n').count();
    let step_line = detailed
        .find("Work")
        .map(|at| detailed[..at].matches('\n').count());
    assert!(tool_line > agent_line, "{detailed}");
    if let Some(step_line) = step_line {
        assert_ne!(tool_line, step_line, "{detailed}");
    }
    press(&mut app, Char(' '));
    let folded = render(&mut app, 110, 40);
    assert!(
        !folded.contains("note.txt")
            && folded.contains("[+")
            && folded.contains("╭─ agent")
            && folded.contains('╯'),
        "{folded}"
    );
    press(&mut app, Char(' '));
    press(&mut app, Char('c'));
    let list = render(&mut app, 110, 40);
    assert!(
        list.contains("fs.read") && list.contains("fs.write"),
        "{list}"
    );
    let snapshot = app.graph.snapshot().expect("snapshot");
    let encoded = serde_json::to_value(&snapshot).unwrap();
    assert!(encoded.to_string().contains("\"subgraph\""), "{encoded}");
}

#[test]
fn graph_shows_the_answering_channel_on_the_action() {
    use KeyCode::*;
    use lazyhand_telemetry::{EventKind::*, GraphEvent};
    let (_tmp, mut app) = fixture();
    press(&mut app, Char('z'));
    let apply = |app: &mut App, event, span: &str, parent: Option<&str>, data| {
        app.graph.apply(&GraphEvent {
            v: 1,
            seq: 1,
            trace_id: "trace".into(),
            ts_ms: 1,
            run_id: "run".into(),
            event,
            span_id: span.into(),
            parent_span_id: parent.map(str::to_owned),
            data,
        });
    };
    apply(&mut app, RunStarted, "root", None, json!({}));
    apply(
        &mut app,
        StepStarted,
        "step",
        Some("root"),
        json!({"name":"collect"}),
    );
    apply(
        &mut app,
        CapabilityStarted,
        "read",
        Some("step"),
        json!({"action":"fs.read","target":"data.txt"}),
    );
    apply(
        &mut app,
        ApprovalRequested,
        "approve",
        Some("read"),
        json!({"action":"fs.read","target":"data.txt"}),
    );
    apply(
        &mut app,
        ApprovalResolved,
        "approve",
        Some("read"),
        json!({"outcome":"approved","source":"telegram"}),
    );
    apply(
        &mut app,
        CapabilityFinished,
        "read",
        Some("step"),
        json!({"status":"ok","duration_ms":137}),
    );
    apply(
        &mut app,
        StepFinished,
        "step",
        Some("root"),
        json!({"status":"ok","duration_ms":137}),
    );

    let steps = render(&mut app, 110, 40);
    assert!(steps.contains("via telegram"), "{steps}");
    press(&mut app, Char('g'));
    let detailed = render(&mut app, 110, 40);
    assert!(
        detailed.contains("via telegram")
            && (detailed.contains("read") || detailed.contains("fs.read")),
        "{detailed}"
    );
    press(&mut app, Char('c'));
    let list = render(&mut app, 110, 40);
    assert!(list.contains("via telegram"), "{list}");
    let narrow = render(&mut app, 36, 24);
    assert!(
        narrow.contains("via") || narrow.contains("tele") || narrow.contains('…'),
        "{narrow}"
    );
}

#[test]
fn approval_activity_shows_the_answering_channel() {
    use lazyhand_telemetry::{EventKind::*, GraphEvent};
    let (_tmp, mut app) = fixture();
    let event = |data| GraphEvent {
        event: ApprovalResolved,
        data,
        v: 1,
        seq: 1,
        ts_ms: 1,
        parent_span_id: None,
        run_id: "run".into(),
        trace_id: "trace".into(),
        span_id: "approve".into(),
    };
    app.activity.event(&event(json!({"outcome":"approved"})));
    app.activity
        .event(&event(json!({"outcome":"approved","source":"telegram"})));
    app.activity
        .event(&event(json!({"outcome":"denied","source":"terminal"})));
    let summary = render(&mut app, 80, 24);
    assert!(
        summary.contains("Approval · approved")
            && summary.contains("Approval · approved via telegram")
            && summary.contains("Approval · denied via terminal")
            && !summary.contains("No output yet"),
        "{summary}"
    );
}

#[test]
fn activity_shows_passing_checks_without_verbose_mode() {
    use lazyhand_telemetry::{EventKind::*, GraphEvent};
    let (_tmp, mut app) = fixture();
    let event = |event, data| GraphEvent {
        event,
        data,
        v: 1,
        seq: 1,
        ts_ms: 1,
        parent_span_id: None,
        run_id: "run".into(),
        trace_id: "trace".into(),
        span_id: "root".into(),
    };
    app.activity.event(&event(
        CheckRecorded,
        json!({"passed":true,"name":"schema ok"}),
    ));
    app.activity.event(&event(
        CheckRecorded,
        json!({"passed":false,"name":"needs review","severity":"warn"}),
    ));
    app.activity.event(&event(
        LogEmitted,
        json!({"level":"debug","message":"trace noise"}),
    ));
    let summary = render(&mut app, 80, 24);
    assert!(
        summary.contains("schema ok")
            && summary.contains("needs review")
            && !summary.contains("trace noise")
            && !summary.contains("No output yet"),
        "{summary}"
    );
    press(&mut app, KeyCode::Char('v'));
    let detail = render(&mut app, 80, 24);
    assert!(
        detail.contains("schema ok") && detail.contains("trace noise"),
        "{detail}"
    );
}

#[test]
fn text_prompts_keep_newlines_wrap_and_submit_with_ctrl() {
    use KeyCode::*;
    let (_tmp, mut app) = fixture();
    let mut rx = prompt(
        &mut app,
        InteractionPayload::UserInput {
            prompt: "Paste the full release notes, including every bullet and the rollback plan for operators.".into(),
            input: InputSpec {
                kind: InputKind::Text,
                secret: false,
                default: None,
                options: vec![],
                fallback_default: false,
            },
        },
    );
    app.paste("first line\nsecond line with a long pasted answer that should wrap");
    press(&mut app, Enter);
    app.paste("third");
    let screen = render(&mut app, 56, 24);
    assert!(
        screen.contains("release notes")
            && screen.contains("first line")
            && screen.contains("second line")
            && screen.contains("third")
            && screen.contains("Enter  newline")
            && screen.contains("Ctrl+S")
            && screen.contains("Ctrl+Enter"),
        "{screen}"
    );
    send(&mut app, KeyEvent::new(Char('s'), KeyModifiers::CONTROL));
    let InteractionResponse::UserInput { status, value, .. } = rx.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(status, InputStatus::Answered);
    assert_eq!(
        value,
        json!("first line\nsecond line with a long pasted answer that should wrap\nthird")
    );

    press(&mut app, Enter);
    app.paste("alpha\nbeta");
    press(&mut app, Enter);
    let form = render(&mut app, 56, 24);
    assert!(
        form.contains("alpha")
            && form.contains("beta")
            && form.contains("Enter  newline")
            && form.contains("Ctrl+S"),
        "{form}"
    );
    assert_eq!(app.inputs.editor().unwrap().as_str(), "alpha\nbeta\n");
    send(&mut app, KeyEvent::new(Char('s'), KeyModifiers::CONTROL));
    assert!(app.inputs.editing());
    assert_eq!(app.inputs.editor().unwrap().as_str(), "");
}

#[test]
fn workflow_overview_prioritizes_the_project_and_actions_over_decoration() {
    use lazyhand_telemetry::{EventKind::*, GraphEvent};
    let (_tmp, mut app) = fixture();
    let idle = render(&mut app, 182, 44);
    for text in [
        "╭ first ",
        "Source",
        "Run in",
        "Enter  Prepare run",
        "e  Edit",
        "i  Models",
        "+  Evolve",
        "h  History",
        "Tab  actions",
    ] {
        assert!(idle.contains(text), "{text}: {idle}");
    }
    assert!(!idle.contains("⢀⣀⣀⣀⡤⣀") && !idle.contains("⢀⠾⣄"), "{idle}");
    assert_eq!(
        idle.lines().rev().nth(1).unwrap().matches('╰').count(),
        2,
        "{idle}"
    );
    let small = render(&mut app, 56, 18);
    assert!(
        small.contains("Run in")
            && small.contains("Prepare run")
            && small.contains("h  History")
            && small.contains("Graph ·"),
        "{small}"
    );
    app.activity.event(&GraphEvent {
        event: RunStarted,
        data: json!({"inputs": {}}),
        v: 1,
        seq: 0,
        ts_ms: 0,
        parent_span_id: None,
        run_id: "run".into(),
        trace_id: "trace".into(),
        span_id: "root".into(),
    });
    let running = render(&mut app, 120, 35);
    assert!(
        running.contains("Activity") && !running.contains("Prepare run"),
        "{running}"
    );
}

#[test]
fn overview_actions_follow_focus_and_shortcuts_without_switching_workflows() {
    use KeyCode::*;
    let (_tmp, mut app) = fixture();
    app.key_overrides.insert("run".into(), "ctrl+r".into());
    let home = render(&mut app, 165, 38);
    assert!(home.contains("  Ctrl+R  Prepare run"), "{home}");
    press(&mut app, Enter);
    assert!(!app.inputs.editing());
    press(&mut app, Tab);
    let actions = render(&mut app, 120, 30);
    assert!(actions.contains("›  Ctrl+R  Prepare run"), "{actions}");
    press(&mut app, Down);
    let compact = render(&mut app, 58, 18);
    assert!(compact.contains("›  +  Evolve"), "{compact}");
    press(&mut app, Enter);
    assert!(matches!(app.form().unwrap().kind, modals::FormKind::Evolve));
    assert_eq!(app.catalog().selected().unwrap().name, "first");
    press(&mut app, Esc);
    press(&mut app, Up);
    press(&mut app, Enter);
    assert!(app.inputs.editing());
    press(&mut app, Char('+'));
    assert_eq!(app.inputs.editor().unwrap().as_str(), "+");
    press(&mut app, Esc);
    press(&mut app, Esc);
    press(&mut app, Char('+'));
    assert!(matches!(app.form().unwrap().kind, modals::FormKind::Evolve));
    assert!(app.live.is_none());
}

#[test]
fn empty_folder_opens_with_no_workflow_and_reload_picks_up_a_new_one() {
    use crossterm::event::KeyCode::*;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let before: Vec<_> = std::fs::read_dir(root).unwrap().collect();
    assert!(before.is_empty());
    let mut app = App::new(Catalog::discover(root).unwrap(), None);
    assert!(app.catalog().items.is_empty());
    assert!(app.pkg.is_none());
    let screen = render(&mut app, 120, 30);
    assert!(screen.contains("Workspaces"), "{screen}");
    assert!(screen.contains("No workflows in"), "{screen}");
    assert!(screen.contains("Create or evolve"), "{screen}");
    assert!(!screen.contains("Graph ·"), "{screen}");
    assert!(!screen.contains("root"), "{screen}");
    press(&mut app, Enter);
    assert!(matches!(app.form().unwrap().kind, modals::FormKind::Evolve));
    press(&mut app, Esc);
    press(&mut app, Tab);
    assert_eq!(app.view.focus, layout::Focus::Activity);
    press(&mut app, Tab);
    assert_eq!(app.view.focus, layout::Focus::Browse);
    assert_eq!(std::fs::read_dir(root).unwrap().count(), 0);
    for key in [
        Char('e'),
        Char('i'),
        Char('h'),
        Char('x'),
        Char('r'),
        Char('d'),
        Char('a'),
        Char('n'),
        Up,
        Down,
    ] {
        press(&mut app, key);
    }
    app.dispatch(keymap::Action::Run).unwrap();
    assert!(
        app.notice.contains("No workflow loaded") || app.catalog().items.is_empty(),
        "{}",
        app.notice
    );
    let workflow = root.join("workflows/demo");
    std::fs::create_dir_all(&workflow).unwrap();
    std::fs::write(
        root.join("lazyhand.toml"),
        "[workspace]\nworkflows = ['workflows/*']\n",
    )
    .unwrap();
    std::fs::write(
        workflow.join("manifest.yaml"),
        "schema: lazyhand/1\nname: demo\nversion: 1.0.0\n",
    )
    .unwrap();
    std::fs::write(
        workflow.join("workflow.lua"),
        "function workflow.main() end\n",
    )
    .unwrap();
    app.reload().unwrap();
    assert_eq!(app.catalog().selected().unwrap().name, "demo");
    assert!(app.pkg.is_some());
}

#[cfg(all(feature = "remote", feature = "daemon"))]
#[test]
fn enter_and_r_launch_a_remote_workflow_without_a_local_package() {
    use std::path::Path;
    use std::sync::Arc;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use lazyhand_daemon::DaemonOptions;
    use lazyhand_secrets::{MapSecretProvider, Secret};

    use super::catalog::RemoteMeta;
    use super::keymap::{self, Action};

    fn write_workflow(dir: &Path, name: &str, inputs: &str, lua: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            format!(
                "schema: lazyhand/1\nname: {name}\nversion: 0.1.0\ndescription: {name}\n{inputs}"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("workflow.lua"), lua).unwrap();
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        write_workflow(
            &root.join("quick"),
            "quick",
            "",
            "function workflow.main()\n  return { ok = true }\nend\n",
        );
        write_workflow(
            &root.join("ask"),
            "ask",
            "inputs:\n  note:\n    type: string\n    required: false\n",
            "function workflow.main()\n  return { ok = true }\nend\n",
        );
        let state = tmp.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        let config = tmp.path().join("lazyhand.toml");
        std::fs::write(
            &config,
            format!(
                "[daemon]\nbind = \"127.0.0.1:0\"\nstate_dir = \"{}\"\nroots = [{{ id = \"local\", path = \"{}\" }}]\n",
                state.display(),
                root.display()
            ),
        )
        .unwrap();
        let daemon = lazyhand_daemon::serve(DaemonOptions {
            config: Some(config),
            bind: Some("127.0.0.1:0".into()),
            secrets: Arc::new(MapSecretProvider::new()),
            authenticators: Vec::new(),
        })
        .await
        .unwrap();
        let client = crate::remote::RemoteClient::new(
            &format!("http://{}", daemon.addr()),
            Some(Secret::new("unused")),
        )
        .unwrap();
        let workflows = client.workflows().await.unwrap();
        let metas: Vec<RemoteMeta> = workflows
            .into_iter()
            .map(|workflow| RemoteMeta {
                id: workflow.id,
                name: workflow.name,
                description: workflow.description,
                quarantined: workflow.trust == "quarantined",
                load_error: workflow.load_error,
                inputs: workflow.inputs,
            })
            .collect();
        let quick = metas
            .iter()
            .find(|meta| meta.id == "local/quick")
            .unwrap()
            .clone();
        let ask = metas
            .iter()
            .find(|meta| meta.id == "local/ask")
            .unwrap()
            .clone();
        let ordered = vec![quick, ask];

        let mut launched = App::remote(Catalog::remote(ordered.clone()), Arc::new(client.clone()));
        assert!(launched.pkg.is_none());
        let shown = render(&mut launched, 120, 30);
        assert!(shown.contains("local/quick"), "{shown}");
        assert!(!shown.contains("No workflow loaded"), "{shown}");
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        assert_eq!(
            keymap::resolve(&launched, key(KeyCode::Char('r'))),
            Some(Action::Run)
        );
        assert_eq!(
            keymap::resolve(&launched, key(KeyCode::Enter)),
            Some(Action::Run)
        );
        press(&mut launched, KeyCode::Char('r'));
        assert!(launched.live.is_some(), "r did not start the remote run");
        assert_eq!(launched.status, "Running");

        let mut by_enter = App::remote(Catalog::remote(ordered.clone()), Arc::new(client.clone()));
        assert!(by_enter.pkg.is_none());
        press(&mut by_enter, KeyCode::Enter);
        assert!(
            by_enter.live.is_some(),
            "Enter did not start the remote run"
        );

        let mut form = App::remote(Catalog::remote(ordered), Arc::new(client));
        press(&mut form, KeyCode::Down);
        assert!(form.pkg.is_none());
        assert!(form.inputs.has_fields());
        press(&mut form, KeyCode::Enter);
        assert!(
            form.inputs.editing(),
            "Enter should open the remote input form"
        );
        assert!(form.live.is_none());
        daemon.shutdown().await.unwrap();
    });
}

#[cfg(all(feature = "remote", feature = "daemon"))]
#[test]
fn remote_prompt_closes_when_answered_elsewhere_or_expired() {
    use std::path::Path;
    use std::sync::Arc;

    use lazyhand_daemon::DaemonOptions;
    use lazyhand_secrets::{MapSecretProvider, Secret};

    use super::catalog::RemoteMeta;

    fn write_workflow(dir: &Path, name: &str, lua: &str, extra: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            format!(
                "schema: lazyhand/1\nname: {name}\nversion: 0.1.0\ndescription: {name}\n{extra}"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("workflow.lua"), lua).unwrap();
    }

    async fn wait_for(app: &mut App, pred: impl Fn(&App) -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        while std::time::Instant::now() < deadline {
            app.tick();
            if pred(app) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        panic!("timed out waiting for remote TUI state: {}", app.notice);
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        write_workflow(
            &root.join("permit"),
            "permit",
            "function workflow.main()\n  local access = permissions.request { action = \"fs.read\", path = \".\", reason = \"inspect\" }\n  return { status = access.status }\nend\n",
            "approvals:\n  rules:\n    - action: fs.read\n      effect: ask\n",
        );
        write_workflow(
            &root.join("expire"),
            "expire",
            "function workflow.main()\n  local reply = input.ask { prompt = \"Approve deploy?\", timeout = \"1s\" }\n  return { status = reply.status }\nend\n",
            "",
        );
        let state = tmp.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        let config = tmp.path().join("lazyhand.toml");
        std::fs::write(
            &config,
            format!(
                "[daemon]\nbind = \"127.0.0.1:0\"\nstate_dir = \"{}\"\nroots = [{{ id = \"local\", path = \"{}\" }}]\n",
                state.display(),
                root.display()
            ),
        )
        .unwrap();
        let daemon = lazyhand_daemon::serve(DaemonOptions {
            config: Some(config),
            bind: Some("127.0.0.1:0".into()),
            secrets: Arc::new(MapSecretProvider::new()),
            authenticators: Vec::new(),
        })
        .await
        .unwrap();
        let client = crate::remote::RemoteClient::new(
            &format!("http://{}", daemon.addr()),
            Some(Secret::new("unused")),
        )
        .unwrap();
        let workflows = client.workflows().await.unwrap();
        let metas: Vec<RemoteMeta> = workflows
            .into_iter()
            .map(|workflow| RemoteMeta {
                id: workflow.id,
                name: workflow.name,
                description: workflow.description,
                quarantined: workflow.trust == "quarantined",
                load_error: workflow.load_error,
                inputs: workflow.inputs,
            })
            .collect();

        let mut answered = App::remote(Catalog::remote(metas.clone()), Arc::new(client.clone()));
        let permit = answered
            .catalog()
            .items
            .iter()
            .position(|item| item.name == "local/permit")
            .expect("permit workflow");
        answered.select(permit);
        press(&mut answered, KeyCode::Char('r'));
        wait_for(&mut answered, |app| app.prompt().is_some()).await;
        let pending = client.approvals().await.unwrap();
        let request_id = pending[0].request_id.clone();
        client
            .answer(
                &request_id,
                &json!({"outcome":"approved","scope":"once"}),
            )
            .await
            .unwrap();
        wait_for(&mut answered, |app| app.prompt().is_none()).await;
        press(&mut answered, KeyCode::Char('v'));
        let shown = render(&mut answered, 110, 40);
        assert!(shown.contains("via daemon"), "{shown}");

        let mut expired = App::remote(Catalog::remote(metas), Arc::new(client));
        let expire = expired
            .catalog()
            .items
            .iter()
            .position(|item| item.name == "local/expire")
            .expect("expire workflow");
        expired.select(expire);
        press(&mut expired, KeyCode::Char('r'));
        wait_for(&mut expired, |app| app.prompt().is_some()).await;
        wait_for(&mut expired, |app| app.prompt().is_none()).await;
        daemon.shutdown().await.unwrap();
    });
}

#[cfg(all(feature = "remote", feature = "daemon"))]
#[test]
fn remote_workflow_loads_the_daemon_graph() {
    use std::path::Path;
    use std::sync::Arc;

    use lazyhand_daemon::DaemonOptions;
    use lazyhand_secrets::{MapSecretProvider, Secret};

    use super::catalog::RemoteMeta;

    fn write_workflow(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            "schema: lazyhand/1\nname: graphy\nversion: 0.1.0\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("workflow.lua"),
            "function workflow.main()\n  step(\"collect_data\", function() return true end)\nend\n",
        )
        .unwrap();
    }

    async fn wait_for(app: &mut App, mut pred: impl FnMut(&mut App) -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        while std::time::Instant::now() < deadline {
            app.tick();
            if pred(app) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        panic!("timed out waiting for remote graph: {}", app.notice);
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        write_workflow(&root.join("graphy"));
        let state = tmp.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        let config = tmp.path().join("lazyhand.toml");
        std::fs::write(
            &config,
            format!(
                "[daemon]\nbind = \"127.0.0.1:0\"\nstate_dir = \"{}\"\nroots = [{{ id = \"local\", path = \"{}\" }}]\n",
                state.display(),
                root.display()
            ),
        )
        .unwrap();
        let daemon = lazyhand_daemon::serve(DaemonOptions {
            config: Some(config),
            bind: Some("127.0.0.1:0".into()),
            secrets: Arc::new(MapSecretProvider::new()),
            authenticators: Vec::new(),
        })
        .await
        .unwrap();
        let client = crate::remote::RemoteClient::new(
            &format!("http://{}", daemon.addr()),
            Some(Secret::new("unused")),
        )
        .unwrap();
        let workflows = client.workflows().await.unwrap();
        let metas: Vec<RemoteMeta> = workflows
            .into_iter()
            .map(|workflow| RemoteMeta {
                id: workflow.id,
                name: workflow.name,
                description: workflow.description,
                quarantined: workflow.trust == "quarantined",
                load_error: workflow.load_error,
                inputs: workflow.inputs,
            })
            .collect();
        let mut app = App::remote(Catalog::remote(metas), Arc::new(client));
        wait_for(&mut app, |app| {
            app.graph.snapshot().is_some_and(|snap| {
                snap.nodes
                    .iter()
                    .any(|node| node.node.label.to_ascii_lowercase().contains("collect"))
            })
        })
        .await;
        daemon.shutdown().await.unwrap();
    });
}

#[cfg(all(feature = "remote", feature = "daemon"))]
#[test]
fn remote_history_attaches_without_cancelling_on_leave() {
    use std::path::Path;
    use std::sync::Arc;

    use crossterm::event::KeyCode;
    use lazyhand_daemon::DaemonOptions;
    use lazyhand_secrets::{MapSecretProvider, Secret};

    use super::catalog::RemoteMeta;
    use super::keymap::{self, Action};

    fn write_workflow(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            "schema: lazyhand/1\nname: ask\nversion: 0.1.0\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("workflow.lua"),
            "function workflow.main()\n  local reply = input.ask { prompt = \"Approve deploy?\", timeout = \"30s\" }\n  return { status = reply.status, value = reply.value }\nend\n",
        )
        .unwrap();
    }

    async fn wait_for(app: &mut App, pred: impl Fn(&App) -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        while std::time::Instant::now() < deadline {
            app.tick();
            if pred(app) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        panic!("timed out waiting for attached run: {}", app.notice);
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        write_workflow(&root.join("ask"));
        let state = tmp.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        let config = tmp.path().join("lazyhand.toml");
        std::fs::write(
            &config,
            format!(
                "[daemon]\nbind = \"127.0.0.1:0\"\nstate_dir = \"{}\"\nroots = [{{ id = \"local\", path = \"{}\" }}]\n",
                state.display(),
                root.display()
            ),
        )
        .unwrap();
        let daemon = lazyhand_daemon::serve(DaemonOptions {
            config: Some(config),
            bind: Some("127.0.0.1:0".into()),
            secrets: Arc::new(MapSecretProvider::new()),
            authenticators: Vec::new(),
        })
        .await
        .unwrap();
        let client = crate::remote::RemoteClient::new(
            &format!("http://{}", daemon.addr()),
            Some(Secret::new("unused")),
        )
        .unwrap();
        let started = client.start("local/ask", Default::default()).await.unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        while client.approvals().await.unwrap().is_empty() {
            if std::time::Instant::now() >= deadline {
                panic!("prompt did not open");
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        let workflows = client.workflows().await.unwrap();
        let metas: Vec<RemoteMeta> = workflows
            .into_iter()
            .map(|workflow| RemoteMeta {
                id: workflow.id,
                name: workflow.name,
                description: workflow.description,
                quarantined: workflow.trust == "quarantined",
                load_error: workflow.load_error,
                inputs: workflow.inputs,
            })
            .collect();
        let mut app = App::remote(Catalog::remote(metas), Arc::new(client.clone()));
        let key = crossterm::event::KeyEvent::new(
            KeyCode::Char('h'),
            crossterm::event::KeyModifiers::NONE,
        );
        assert_eq!(keymap::resolve(&app, key), Some(Action::History));
        press(&mut app, KeyCode::Char('h'));
        wait_for(&mut app, |app| app.picker().is_some()).await;
        press(&mut app, KeyCode::Enter);
        wait_for(&mut app, |app| app.picker().is_some()).await;
        press(&mut app, KeyCode::Enter);
        wait_for(&mut app, |app| app.prompt().is_some()).await;
        assert!(app.live.is_some());
        let footer = render(&mut app, 120, 30);
        assert!(footer.contains("^C  leave"), "{footer}");
        assert!(!footer.contains("^C  cancel"), "{footer}");
        send(
            &mut app,
            KeyEvent::new(KeyCode::Char('c'), crossterm::event::KeyModifiers::CONTROL),
        );
        wait_for(&mut app, |app| app.live.is_none()).await;
        assert_eq!(app.status, "Left run");
        assert!(
            app.notice.contains("Stopped following") && app.notice.contains("still running"),
            "{}",
            app.notice
        );
        let record = client.run(&started.id).await.unwrap();
        assert_eq!(record.status, "running", "{record:?}");
        assert!(app.graph.frozen());
        let snapshot = app.graph.snapshot().expect("snapshot");
        assert!(
            snapshot.nodes.iter().any(|node| {
                matches!(
                    node.status,
                    lazyhand_telemetry::NodeStatus::Running
                        | lazyhand_telemetry::NodeStatus::WaitingInput
                        | lazyhand_telemetry::NodeStatus::WaitingApproval
                )
            }),
            "{snapshot:?}"
        );
        assert!(
            snapshot
                .nodes
                .iter()
                .all(|node| node.status != lazyhand_telemetry::NodeStatus::Error),
            "{snapshot:?}"
        );
        assert!(
            snapshot.nodes.iter().all(|node| {
                node.node.kind != lazyhand_format::NodeKind::Exit
                    || node.status != lazyhand_telemetry::NodeStatus::Ok
            }),
            "{snapshot:?}"
        );
        daemon.shutdown().await.unwrap();
    });
}

#[cfg(feature = "remote")]
#[test]
fn remote_reset_does_not_reapply_activity() {
    use lazyhand_telemetry::{EventKind, GraphEvent};

    let catalog = Catalog::remote(vec![super::catalog::RemoteMeta {
        id: "local/demo".into(),
        name: "demo".into(),
        description: None,
        quarantined: false,
        load_error: None,
        inputs: lazyhand_format::InputSchema::default(),
    }]);
    let mut app = App::new(catalog, None);
    let event = GraphEvent {
        event: EventKind::OutputMessage,
        data: json!({"message": "once-only"}),
        v: 1,
        seq: 1,
        ts_ms: 1,
        parent_span_id: None,
        run_id: "run".into(),
        trace_id: "trace".into(),
        span_id: "span".into(),
    };
    app.graph.apply(&event);
    app.activity.event(&event);
    app.apply_remote_reset();
    app.graph.apply(&event);
    app.activity.event(&event);
    let shown = render(&mut app, 100, 30);
    assert_eq!(shown.matches("once-only").count(), 1, "{shown}");
}

#[cfg(feature = "remote")]
#[test]
fn empty_remote_catalog_opens_with_an_overview_hint() {
    let mut app = App::new(Catalog::remote(Vec::new()), None);
    let shown = render(&mut app, 120, 30);
    assert!(shown.contains("Workspaces"), "{shown}");
    assert!(shown.contains("Empty catalog"), "{shown}");
    assert!(shown.contains("Add a workflow to the daemon."), "{shown}");
    assert!(!shown.contains("Empty workspace"), "{shown}");
    assert!(!shown.contains("No workflow loaded"), "{shown}");
    assert_eq!(app.status, "Empty catalog");
}

#[test]
fn cancelled_and_interrupted_runs_settle_the_graph() {
    use lazyhand_telemetry::{EventKind, GraphEvent, NodeStatus};

    fn started(app: &mut App) {
        app.graph.apply(&GraphEvent {
            v: 1,
            seq: 1,
            ts_ms: 1,
            trace_id: "trace".into(),
            run_id: "run".into(),
            span_id: "root".into(),
            parent_span_id: None,
            event: EventKind::RunStarted,
            data: json!({}),
        });
        app.graph.apply(&GraphEvent {
            v: 1,
            seq: 2,
            ts_ms: 2,
            trace_id: "trace".into(),
            run_id: "run".into(),
            span_id: "step".into(),
            parent_span_id: Some("root".into()),
            event: EventKind::StepStarted,
            data: json!({"name":"collect"}),
        });
    }

    fn assert_settled(app: &mut App, label: &str) {
        let snapshot = app.graph.snapshot().expect("snapshot");
        let step = snapshot
            .nodes
            .iter()
            .find(|node| node.node.kind == lazyhand_format::NodeKind::Step)
            .unwrap_or_else(|| panic!("{label}: missing collect node {snapshot:?}"));
        let exit = snapshot
            .nodes
            .iter()
            .find(|node| node.node.kind == lazyhand_format::NodeKind::Exit)
            .unwrap();
        assert_eq!(step.status, NodeStatus::Error, "{label}: {snapshot:?}");
        assert_eq!(exit.status, NodeStatus::Error, "{label}: {snapshot:?}");
        assert!(
            snapshot
                .nodes
                .iter()
                .all(|node| node.status != NodeStatus::Running),
            "{label}: {snapshot:?}"
        );
        let shown = render(app, 120, 30);
        assert!(shown.contains('✗'), "{label}: {shown}");
    }

    let (_tmp, mut cancelled) = fixture();
    started(&mut cancelled);
    cancelled.graph.finish_root("cancelled");
    assert_settled(&mut cancelled, "cancelled");

    let (_tmp, mut interrupted) = fixture();
    started(&mut interrupted);
    interrupted.graph.apply(&GraphEvent {
        v: 1,
        seq: 3,
        ts_ms: 3,
        trace_id: "trace".into(),
        run_id: "run".into(),
        span_id: "root".into(),
        parent_span_id: None,
        event: EventKind::RunFinished,
        data: json!({"status":"interrupted","error":"interrupted by daemon restart"}),
    });
    assert_settled(&mut interrupted, "interrupted");

    let (_tmp, mut left) = fixture();
    started(&mut left);
    let snapshot = left.graph.snapshot().expect("snapshot");
    assert!(
        snapshot
            .nodes
            .iter()
            .any(|node| node.status == NodeStatus::Running),
        "{snapshot:?}"
    );
}

#[cfg(feature = "remote")]
#[test]
fn freezing_a_left_run_stops_the_graph_spinner() {
    use lazyhand_telemetry::{EventKind, GraphEvent, NodeStatus};

    let (_tmp, mut app) = fixture();
    app.graph.apply(&GraphEvent {
        v: 1,
        seq: 1,
        ts_ms: 1,
        trace_id: "trace".into(),
        run_id: "run".into(),
        span_id: "root".into(),
        parent_span_id: None,
        event: EventKind::RunStarted,
        data: json!({}),
    });
    app.graph.apply(&GraphEvent {
        v: 1,
        seq: 2,
        ts_ms: 2,
        trace_id: "trace".into(),
        run_id: "run".into(),
        span_id: "step".into(),
        parent_span_id: Some("root".into()),
        event: EventKind::StepStarted,
        data: json!({"name":"collect"}),
    });
    let mark = |shown: &str| {
        let idx = shown
            .find("Collect data")
            .unwrap_or_else(|| panic!("{shown}"));
        shown[..idx]
            .chars()
            .rev()
            .find(|ch| !ch.is_whitespace() && *ch != '│')
            .unwrap_or_else(|| panic!("{shown}"))
    };
    let spinning = render(&mut app, 120, 30);
    assert!(
        ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧'].contains(&mark(&spinning)),
        "{spinning}"
    );
    app.graph.freeze();
    let frozen = render(&mut app, 120, 30);
    assert_eq!(mark(&frozen), '○', "{frozen}");
    let snapshot = app.graph.snapshot().expect("snapshot");
    assert!(
        snapshot
            .nodes
            .iter()
            .any(|node| node.status == NodeStatus::Running),
        "{snapshot:?}"
    );
    assert!(
        snapshot
            .nodes
            .iter()
            .all(|node| node.status != NodeStatus::Error),
        "{snapshot:?}"
    );
}

#[test]
fn failed_plan_save_keeps_the_prompt_open_and_reports_in_activity() {
    use KeyCode::*;
    let (tmp, mut app) = fixture();
    let mut reply = prompt(
        &mut app,
        InteractionPayload::PlanReview {
            title: "Review".into(),
            content: "Draft plan".into(),
            summary: None,
            path_hint: Some(
                tmp.path()
                    .join("manifest.yaml/plan.md")
                    .display()
                    .to_string(),
            ),
        },
    );
    press(&mut app, Char('s'));
    let screen = render(&mut app, 148, 34);
    for expected in [
        "Graph ·",
        "Activity",
        "Could not save plan",
        "Review plan",
        "a  accept",
    ] {
        assert!(screen.contains(expected), "{expected}: {screen}");
    }
    assert!(app.notice.is_empty() && reply.try_recv().is_err());
    press(&mut app, Esc);
    assert!(render(&mut app, 148, 34).contains("Could not save plan"));
}

#[test]
fn failed_check_reveals_activity_even_when_graph_is_zoomed() {
    use super::session::{Live, Update};
    use lazyhand_telemetry::{EventKind::*, GraphEvent};
    let (_tmp, mut app) = fixture();
    press(&mut app, KeyCode::Char('z'));
    assert!(app.view.zoom);
    let (tx, updates) = tokio::sync::mpsc::unbounded_channel();
    app.live = Some(Live::new(Default::default(), updates, true));
    for (seq, event, id, parent, data) in [
        (1, RunStarted, "root", None, json!({})),
        (2, StepStarted, "s", Some("root"), json!({"name":"collect"})),
        (
            3,
            CheckRecorded,
            "check",
            Some("s"),
            json!({"name":"unexpected output", "passed":false}),
        ),
    ] {
        tx.send(Update::Event(GraphEvent {
            v: 1,
            seq,
            ts_ms: 0,
            trace_id: "trace".into(),
            run_id: "run".into(),
            span_id: id.into(),
            parent_span_id: parent.map(str::to_owned),
            event,
            data,
        }))
        .unwrap();
    }
    app.tick();
    let screen = render(&mut app, 130, 24);
    assert!(
        screen.contains("Graph ·")
            && screen.contains("Activity")
            && screen.contains("unexpected output"),
        "{screen}"
    );
    drop(tx);
    app.tick();
    assert_eq!(app.status, "Interrupted");
    let stopped = render(&mut app, 130, 24);
    assert!(
        stopped.contains("Lost the run update stream") && stopped.contains("✗"),
        "{stopped}"
    );
    assert!(
        stopped
            .lines()
            .any(|line| line.contains("Step · collect") && line.contains("failed")),
        "{stopped}"
    );
}

#[test]
fn failed_run_with_interrupted_in_the_error_is_not_labeled_interrupted() {
    use lazyhand_runtime::RunStatus;
    use tokio::sync::mpsc;

    use super::session::{Live, RunDone, Update};

    let (_tmp, mut app) = fixture();
    let (tx, updates) = mpsc::unbounded_channel();
    app.live = Some(Live::new(Default::default(), updates, true));
    tx.send(Update::Done(Ok(RunDone {
        status: RunStatus::Error,
        error: Some("lua error: interrupted by user callback".into()),
        interrupted: false,
    })))
    .unwrap();
    app.tick();
    assert_eq!(app.status, "Error");
    assert_ne!(app.status, "Interrupted");

    let (tx, updates) = mpsc::unbounded_channel();
    app.live = Some(Live::new(Default::default(), updates, true));
    tx.send(Update::Done(Ok(RunDone {
        status: RunStatus::Error,
        error: Some("interrupted by daemon restart".into()),
        interrupted: true,
    })))
    .unwrap();
    app.tick();
    assert_eq!(app.status, "Interrupted");
}

#[test]
fn authoring_history_replays_errors_without_offering_to_repeat_approvals() {
    use crossterm::event::KeyCode::*;
    use lazyhand_telemetry::{SpanRecord, SpanStatus};

    let (tmp, mut app) = fixture();
    let project = tempfile::tempdir().unwrap();
    let span = SpanRecord {
        trace_id: "trace".into(),
        span_id: "run".into(),
        parent_span_id: None,
        name: "lazyhand.run".into(),
        start_time: chrono::Utc::now(),
        duration_ms: 20,
        status: SpanStatus::Error,
        attributes: [
            ("workflow.name".into(), json!("first")),
            ("workflow.path".into(), json!(".")),
            ("run.authoring".into(), json!(true)),
            ("run.dir".into(), json!(project.path())),
            ("inputs".into(), json!({"task": "Build a factory"})),
            (
                "error".into(),
                json!("Authoring provider unavailable\nSaved diagnostic detail"),
            ),
        ]
        .into(),
        events: vec![],
    };
    let brainstorm = SpanRecord {
        name: "lazyhand.agent".into(),
        span_id: "agent".into(),
        parent_span_id: Some("run".into()),
        attributes: [
            ("prompt.name".into(), json!("brainstorm")),
            ("provider.alias".into(), json!("grok_build")),
        ]
        .into(),
        ..span.clone()
    };
    lazyhand_telemetry::write_spans_jsonl(
        &tmp.path().join("runs/author.jsonl"),
        &[brainstorm, span],
    )
    .unwrap();
    let runs = app.catalog().history(app.pkg.as_ref().unwrap(), 1).unwrap();
    assert!(runs[0].authoring.is_some());
    app.show(modals::Menu::Runs(runs.clone()));
    press(&mut app, Enter);
    let options = render(&mut app, 140, 28);
    assert!(
        options.contains("Replay this run") && options.contains("Retry authoring"),
        "{options}"
    );
    assert!(!options.contains("Resume from step"), "{options}");
    press(&mut app, Up);
    press(&mut app, Enter);
    let retry = app.form().unwrap();
    assert_eq!(retry.text(0), "Build a factory");
    assert_eq!(retry.choice(2), "grok_build");
    assert_eq!(app.project_path(), project.path());
    assert!(app.live.is_none());
    press(&mut app, Esc);
    assert_ne!(app.project_path(), project.path());
    app.show(modals::Menu::Runs(runs));
    press(&mut app, Enter);
    press(&mut app, Enter);
    assert!(app.view.replay && app.live.is_none());
    assert_eq!(app.view.focus, layout::Focus::Activity);
    let screen = render(&mut app, 140, 28);
    assert!(
        screen.contains("Authoring provider unavailable"),
        "{screen}"
    );
    assert!(!screen.contains("Resume from step"), "{screen}");
    assert!(!screen.contains("Saved diagnostic detail"), "{screen}");
    press(&mut app, Enter);
    assert!(render(&mut app, 140, 28).contains("Saved diagnostic detail"));
}

#[test]
fn history_can_rerun_or_edit_recorded_inputs() {
    use chrono::Utc;
    use crossterm::event::KeyCode::*;
    use lazyhand_telemetry::{SpanRecord, SpanStatus};
    use std::collections::BTreeMap;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _guard = rt.enter();
    let (tmp, mut app) = fixture();
    let runs = tmp.path().join("runs");
    std::fs::create_dir_all(&runs).unwrap();
    let span = SpanRecord {
        trace_id: "t".into(),
        span_id: "s".into(),
        parent_span_id: None,
        name: "lazyhand.run".into(),
        start_time: Utc::now(),
        duration_ms: 12,
        status: SpanStatus::Ok,
        attributes: BTreeMap::from([
            ("workflow.name".into(), json!("first")),
            ("workflow.path".into(), json!(".")),
            (
                "inputs".into(),
                json!({"note": "from-history", "pin": "[sensitive]"}),
            ),
        ]),
        events: vec![],
    };
    lazyhand_telemetry::write_spans_jsonl(&runs.join("run1.jsonl"), &[span]).unwrap();
    press(&mut app, Enter);
    app.paste("draft-note");
    press(&mut app, Esc);
    press(&mut app, Char('h'));
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while app.loading.is_some() && std::time::Instant::now() < deadline {
        app.tick();
    }
    let history = render(&mut app, 120, 24);
    assert!(history.contains("Run history"), "{history}");
    press(&mut app, Enter);
    let actions = render(&mut app, 120, 24);
    assert!(actions.contains("Re-run with recorded inputs"), "{actions}");
    assert!(actions.contains("Edit inputs, then run"), "{actions}");
    press(&mut app, Down);
    press(&mut app, Down);
    press(&mut app, Enter);
    assert_eq!(app.inputs.editor().unwrap().as_str(), "from-history");
}

#[test]
fn plan_review_feedback_does_not_accept_on_letter_a() {
    let (_tmp, mut app) = fixture();
    let mut rx = prompt(
        &mut app,
        InteractionPayload::PlanReview {
            title: "Ship it".into(),
            summary: None,
            content: "Plan".into(),
            path_hint: Some("plans/ship.md".into()),
        },
    );
    press(&mut app, KeyCode::Char('d'));
    app.paste("too vague");
    assert!(rx.try_recv().is_err());
    press(&mut app, KeyCode::Enter);
    let answer = rx.try_recv().unwrap();
    match answer {
        InteractionResponse::PlanReview {
            decision, feedback, ..
        } => {
            assert_eq!(decision, lazyhand_policy::PlanDecision::Deny);
            assert_eq!(feedback.as_deref(), Some("too vague"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn activity_folds_work_under_a_single_live_step_and_preserves_selection() {
    use KeyCode::*;
    use lazyhand_telemetry::{EventKind::*, GraphEvent};
    let (_tmp, mut app) = fixture();
    let (_tx, updates) = tokio::sync::mpsc::unbounded_channel();
    app.live = Some(session::Live::new(Default::default(), updates, true));
    let event = |event, id: &str, parent: &str, data| GraphEvent {
        v: 1,
        seq: 0,
        ts_ms: 0,
        run_id: "run".into(),
        trace_id: "trace".into(),
        span_id: id.into(),
        parent_span_id: Some(parent.into()),
        event,
        data,
    };
    for e in [
        event(StepStarted, "s", "root", json!({"name":"brainstorm"})),
        event(AgentStart, "a", "s", json!({"prompt":"plan"})),
        event(
            AgentProgress,
            "t1",
            "a",
            json!({"kind":"thinking","prompt":"plan","text":"Reading"}),
        ),
        event(
            AgentProgress,
            "t2",
            "a",
            json!({"kind":"thinking","prompt":"plan","text":" files"}),
        ),
        event(
            AgentProgress,
            "t3",
            "a",
            json!({"kind":"tool","text":"fs.read","arguments":{"path":"notes.txt"}}),
        ),
    ] {
        app.activity.event(&e);
    }
    let folded = render(&mut app, 140, 25);
    let step = folded
        .lines()
        .find(|line| line.contains("▸ Step · brainstorm"))
        .unwrap();
    assert!(
        step.contains("3 events") && step.contains("running"),
        "{folded}"
    );
    for hidden in [
        "Agent · plan",
        "Reasoning",
        "Reading",
        "fs.read",
        "notes.txt",
    ] {
        assert!(!folded.contains(hidden), "{folded}");
    }
    press(&mut app, Right);
    let expanded = render(&mut app, 140, 25);
    assert!(
        expanded.contains("▾ Step · brainstorm")
            && expanded.contains("Agent · plan")
            && expanded.contains("▸ Reasoning · plan")
            && expanded.contains("▸ Tool · fs.read"),
        "{expanded}"
    );
    assert!(!expanded.contains("Reading files") && !expanded.contains("notes.txt"));
    press(&mut app, Down);
    press(&mut app, Down);
    press(&mut app, Enter);
    app.activity.event(&event(
        StepFinished,
        "s",
        "root",
        json!({"name":"brainstorm","status":"ok","duration_ms":1250}),
    ));
    let finished = render(&mut app, 140, 25);
    assert!(
        finished.contains("Reading files") && finished.contains("done 1.2s"),
        "{finished}"
    );
    assert_eq!(finished.matches("Step · brainstorm").count(), 1);
    press(&mut app, Left);
    press(&mut app, Left);
    press(&mut app, Char(' '));
    app.activity.event(&event(
        LogEmitted,
        "err",
        "a",
        json!({"level":"error","message":"provider unavailable"}),
    ));
    let refolded = render(&mut app, 140, 25);
    assert!(
        refolded.contains("▸ Step · brainstorm")
            && refolded.contains("provider unavailable")
            && !refolded.contains("Reasoning"),
        "{refolded}"
    );
    press(&mut app, Char('Z'));
    let all = render(&mut app, 140, 25);
    assert!(
        all.contains("Reading files") && all.contains("notes.txt"),
        "{all}"
    );
    press(&mut app, Char('Z'));
    assert!(!render(&mut app, 140, 25).contains("Reasoning"));
}

#[test]
fn activity_fits_a_long_message_to_one_row_until_expanded() {
    use KeyCode::*;
    use lazyhand_telemetry::{EventKind, GraphEvent};
    let (_tmp, mut app) = fixture();
    app.activity.event(&GraphEvent {
        v: 1, seq: 1, ts_ms: 0, trace_id: "trace".into(), run_id: "run".into(),
        span_id: "message".into(), parent_span_id: None, event: EventKind::OutputMessage,
        data: json!({"message": "Checking the project instructions before making changes to the selected repository."}),
    });
    press(&mut app, Tab);
    let single = render(&mut app, 48, 28);
    assert!(
        single.contains("▸ Checking") && single.contains('…') && !single.contains("repository."),
        "{single}"
    );
    press(&mut app, Right);
    let expanded = render(&mut app, 48, 28);
    assert!(expanded.contains("repository."), "{expanded}");
    press(&mut app, Left);
    assert_eq!(render(&mut app, 48, 28), single);
}

#[test]
fn reasoning_stream_folds_as_one_row_and_keeps_selection_when_output_arrives() {
    use KeyCode::*;
    use lazyhand_telemetry::{EventKind::*, GraphEvent};
    let (_tmp, mut app) = fixture();
    let event = |n: u64, event, data| GraphEvent {
        v: 1,
        seq: n,
        ts_ms: n,
        trace_id: "trace".into(),
        run_id: "run".into(),
        parent_span_id: Some("agent".into()),
        span_id: format!("point-{n}"),
        event,
        data,
    };
    for (n, text) in ["Reading", " ", "project", " fi", "les", "."]
        .into_iter()
        .enumerate()
    {
        app.activity.event(&event(
            n as u64,
            AgentProgress,
            json!({
                "kind": "thinking", "prompt": "review", "text": text,
            }),
        ));
    }
    app.activity.event(&event(
        6,
        LogEmitted,
        json!({"level":"debug","message":"internal event"}),
    ));
    app.activity.event(&event(
        7,
        AgentProgress,
        json!({
            "kind": "tool", "text": "fs.read", "arguments": {"path": "README.md"},
        }),
    ));
    let summary = render(&mut app, 120, 24);
    assert_eq!(
        summary.matches("▸ Reasoning · review").count(),
        1,
        "{summary}"
    );
    assert!(summary.contains("▸ Tool · fs.read"), "{summary}");
    assert!(
        !summary.contains("Reading") && !summary.contains("README.md"),
        "{summary}"
    );
    press(&mut app, Tab);
    press(&mut app, Up);
    press(&mut app, Enter);
    app.activity
        .event(&event(8, OutputMessage, json!({"message": "Next step"})));
    let expanded = render(&mut app, 120, 24);
    assert!(
        expanded.contains("Reading project files.") && !expanded.contains("README.md"),
        "{expanded}"
    );
    press(&mut app, Char(' '));
    let folded = render(&mut app, 120, 24);
    assert!(!folded.contains("Reading project files."), "{folded}");
    press(&mut app, Char('v'));
    let detailed = render(&mut app, 120, 24);
    assert!(
        detailed.contains("Reading project files.") && detailed.contains("README.md"),
        "{detailed}"
    );
}

#[test]
fn activity_enter_and_space_toggle_fold() {
    use lazyhand_telemetry::{EventKind, GraphEvent};
    let (_tmp, mut app) = fixture();
    app.activity.event(&GraphEvent {
        v: 1,
        seq: 0,
        ts_ms: 0,
        trace_id: "t".into(),
        run_id: "r".into(),
        span_id: "s".into(),
        parent_span_id: None,
        event: EventKind::StepFinished,
        data: json!({
            "name": "collect",
            "status": "ok",
            "input_overridden": true,
            "input_original": {"n": 1},
            "input_override": {"n": 2}
        }),
    });
    app.view.focus = layout::Focus::Activity;
    let collapsed = render(&mut app, 120, 24);
    assert!(collapsed.contains("OVERRIDDEN"), "{collapsed}");
    press(&mut app, KeyCode::Enter);
    let expanded = render(&mut app, 120, 24);
    assert!(expanded.contains("Original"), "{expanded}");
    press(&mut app, KeyCode::Char(' '));
    let folded = render(&mut app, 120, 24);
    assert!(
        !folded.contains("Original") || folded.contains("▸"),
        "{folded}"
    );
    send(
        &mut app,
        KeyEvent::new(KeyCode::Char('z'), KeyModifiers::SHIFT),
    );
    let unfolded = render(&mut app, 120, 24);
    assert!(unfolded.contains("Original"), "{unfolded}");
}

#[test]
fn invalid_key_override_notice_survives_startup() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(
        root.join("lazyhand.toml"),
        "[workspace]\nworkflows = ['.']\n\n[tui.keys]\nrun = \"not-a-key\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("workflows")).unwrap();
    let app = App::new(Catalog::discover(root).unwrap(), None);
    assert!(
        app.notice.contains("Ignoring invalid key override"),
        "{}",
        app.notice
    );
}

#[test]
fn conflicting_key_override_notice_survives_startup() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(
        root.join("lazyhand.toml"),
        "[workspace]\nworkflows = ['.']\n\n[tui.keys]\nrun = \"q\"\n",
    )
    .unwrap();
    let app = App::new(Catalog::discover(root).unwrap(), None);
    assert!(
        app.notice.contains("Ignoring conflicting key override"),
        "{}",
        app.notice
    );
    assert!(!app.key_overrides.contains_key("run"));
}

#[test]
fn resume_json_edit_keeps_previous_seed_when_invalid() {
    let (_tmp, mut app) = fixture();
    app.resume_seed = Some(("collect".into(), json!({"n": 1})));
    app.pending_text_edit = Some(app::PendingTextEdit::ResumeJson);
    app.finish_text_edit(Ok("{\"n\":1}".into()));
    app.pending_text_edit = Some(app::PendingTextEdit::ResumeJson);
    app.finish_text_edit(Ok("{bad".into()));
    assert_eq!(app.resume_seed.as_ref().unwrap().1, json!({"n": 1}));
    let screen = render(&mut app, 140, 30);
    assert!(
        app.notice.is_empty()
            && screen.contains("Activity")
            && screen.contains("previous resume seed kept"),
        "{screen}"
    );
    app.pending_text_edit = Some(app::PendingTextEdit::ResumeJson);
    app.finish_text_edit(Ok("{\"n\":2}".into()));
    assert_eq!(app.resume_seed.as_ref().unwrap().1, json!({"n": 2}));
}

#[test]
fn draft_review_edit_keeps_reopen_after_file_picker() {
    let (_tmp, mut app) = fixture();
    app.overlay = Some(app::Overlay::Document(panes::Document::output(
        "Draft review",
        "draft body",
    )));
    app.dispatch(keymap::Action::EditFile).unwrap();
    assert!(app.reopen_review);
    assert!(app.picker().is_some());
    assert!(app.doc().is_none());
    let effect = app.dispatch(keymap::Action::Accept).unwrap();
    assert!(matches!(effect, app::Effect::Edit(_)));
    assert!(app.reopen_review);
}

#[test]
fn history_override_on_builtin_chord_is_warned() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(
        root.join("lazyhand.toml"),
        "[workspace]\nworkflows = ['.']\n\n[tui.keys]\nhistory = \"q\"\n",
    )
    .unwrap();
    let app = App::new(Catalog::discover(root).unwrap(), None);
    assert!(
        app.notice.contains("Ignoring conflicting key override"),
        "{}",
        app.notice
    );
    assert!(!app.key_overrides.contains_key("history"));

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(
        root.join("lazyhand.toml"),
        "[workspace]\nworkflows = ['.']\n\n[tui.keys]\nhistory = \"z\"\n",
    )
    .unwrap();
    let app = App::new(Catalog::discover(root).unwrap(), None);
    assert!(
        app.notice.contains("Ignoring conflicting key override"),
        "{}",
        app.notice
    );
    assert!(!app.key_overrides.contains_key("history"));
}

#[test]
fn compile_key_overrides_reports_invalid_and_conflicting_chords() {
    let (overrides, warnings) = keymap::compile_key_overrides(
        [
            ("run".into(), "not-a-key".into()),
            ("history".into(), "q".into()),
            ("reload".into(), "x".into()),
            ("quit".into(), "x".into()),
        ]
        .into_iter()
        .collect(),
    );
    assert!(warnings.iter().any(|w| w.contains("invalid key override")));
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("conflicting key override") && w.contains("history"))
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("conflicting key override") && w.contains("`x`"))
    );
    assert!(!overrides.contains_key("history"));
    assert!(!overrides.contains_key("run"));
}

#[test]
fn fold_all_first_press_toggles_collapsible_rows() {
    use lazyhand_telemetry::{EventKind, GraphEvent};
    let (_tmp, mut app) = fixture();
    app.activity.detail("plain row".into());
    app.activity.event(&GraphEvent {
        event: EventKind::StepFinished,
        data: json!({
            "name": "collect",
            "status": "ok",
            "output": {"rows": [{"id": "row-123"}, {"id": "row-456"}]}
        }),
        v: 1,
        seq: 0,
        ts_ms: 0,
        parent_span_id: None,
        run_id: "run".into(),
        trace_id: "trace".into(),
        span_id: "root".into(),
    });
    assert_eq!(app.activity.collapsible_collapsed(), vec![true]);
    app.activity.toggle_all();
    assert_eq!(app.activity.collapsible_collapsed(), vec![false]);
}
