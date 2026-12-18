use std::time::Duration;

use lazyhand_policy::{
    Action, ApprovalKind, ApprovalRequest, ApprovalScope, InputSpec, InputStatus,
    InteractionRequest, InteractionResponse, PersistTarget,
};
use ratatui::{Terminal, backend::TestBackend};
use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;

fn fixture() -> (TempDir, App) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(
        root.join("lazyhand.toml"),
        "[workspace]\nharnesses = ['.', 'harnesses/*']",
    )
    .unwrap();
    for (dir, name) in [
        (".", "first"),
        ("harnesses/second", "second"),
        ("_drafts/demo", "demo"),
    ] {
        let dir = root.join(dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("manifest.yaml"), format!(
            "schema: lazyhand/1\nname: {name}\nversion: 1.0.0\ninputs:\n  note: {{ type: string }}\n  pin: {{ type: string, sensitive: true }}\n"
        )).unwrap();
        std::fs::write(
            dir.join("harness.lua"),
            r#"function harness.main()
  --- Collect data
  step("collect", function() return fs.read("data.txt") end)
end"#,
        )
        .unwrap();
    }
    let app = App::new(Catalog::discover(root).unwrap(), None);
    (tmp, app)
}

fn render(app: &App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| ui::draw(frame, app)).unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .chunks(width.into())
        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn press(app: &mut App, key: KeyCode) {
    app.key(KeyEvent::new(key, KeyModifiers::NONE)).unwrap();
}

fn prompt(app: &mut App, payload: InteractionPayload) -> oneshot::Receiver<InteractionResponse> {
    let (reply, rx) = oneshot::channel();
    app.prompt = Some(Box::new(Prompt {
        req: InteractionRequest::new("run", payload, Duration::from_secs(60)),
        reply,
        text: Zeroizing::default(),
        choice: 0,
        scroll: 0,
    }));
    rx
}

#[test]
fn workspace_views_and_neutral_runner_picker() {
    use KeyCode::*;
    let (_tmp, mut app) = fixture();
    let wide = render(&app, 120, 30);
    for text in ["Harnesses", "◇ demo", "Collect data", "Steps"] {
        assert!(wide.contains(text), "{wide}");
    }
    assert!(!wide.contains("data.txt"));
    press(&mut app, Char('g'));
    let narrow = render(&app, 56, 24);
    assert!(
        narrow.contains("Detailed") && narrow.contains("fs.read"),
        "{narrow}"
    );
    press(&mut app, Char('w'));
    assert!(render(&app, 56, 24).contains("demo  ·  draft"));
    press(&mut app, Esc);
    press(&mut app, Char('x'));
    assert!(render(&app, 80, 20).contains("another harness"));
    press(&mut app, Enter);
    press(&mut app, Enter);
    assert_eq!(app.catalog.selected().unwrap().name, "second");
    assert_eq!(app.values[0].as_str(), "first");
    press(&mut app, Tab);
    app.paste("secret-pin");
    assert!(!render(&app, 56, 24).contains("secret-pin"));
    render(&app, 8, 3);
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
        let text = render(&app, 94, 24);
        assert!(
            text.contains("fs.read") && text.contains("data/example.txt"),
            "{text}"
        );
        assert_eq!(text.contains("[o] overrides"), allowed);
        app.key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL))
            .unwrap();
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
        let text = render(&app, 48, 17);
        assert!(
            text.contains("Your answer?") && !text.contains("private"),
            "{text}"
        );
        press(&mut app, key);
        let InteractionResponse::UserInput { status, value } = rx.try_recv().unwrap() else {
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
