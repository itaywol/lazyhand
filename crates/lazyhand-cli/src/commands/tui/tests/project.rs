use std::time::Instant;

use crossterm::event::{KeyCode::*, KeyEvent, KeyModifiers};
use lazyhand_policy::{
    ApprovalKind, ApprovalRequest, ApprovalScope, InputKind, InputSpec, InteractionPayload,
    InteractionResponse, PersistTarget,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::super::project;
use super::super::session::Live;
use super::super::workspaces::load_available;
use super::*;

fn zero_input(root: &std::path::Path) {
    std::fs::write(
        root.join("lazyhand.toml"),
        "[workspace]\nworkflows = ['.']\n",
    )
    .unwrap();
    std::fs::write(
        root.join("manifest.yaml"),
        "schema: lazyhand/1\nname: zero\nversion: 1.0.0\n",
    )
    .unwrap();
    std::fs::write(
        root.join("workflow.lua"),
        "function workflow.main() return {} end\n",
    )
    .unwrap();
}

#[test]
fn project_consent_starts_at_the_question_and_keeps_decisions_visible() {
    let (_tmp, mut app) = fixture();
    let access = lazyhand_policy::ProjectAccess {
        workflow: "share".into(),
        source: "/workspace/workflows/share".into(),
        target: "/home/example".into(),
        warnings: vec!["This is your home folder.".into()],
        details: (0..25)
            .map(|i| ("Granted", format!("Read file {i}")))
            .collect(),
    };
    for (downs, expected) in [(0, "cancel"), (1, "once"), (2, "remember")] {
        let (tx, mut rx) = oneshot::channel();
        app.overlay = Some(app::Overlay::Prompt(Box::new(Prompt::new(
            access.clone().request(Duration::from_secs(60)),
            tx,
        ))));
        let view = render(&mut app, 100, 22);
        for text in [
            "Project access",
            "Run share in this folder?",
            "/workspace/workflows/share",
            "/home/example",
            "This is your home folder",
            "› Cancel",
            "Allow once",
            "Remember here",
        ] {
            assert!(view.contains(text), "{text}: {view}");
        }
        assert!(!view.contains("Default:") && !view.contains("Waiting for input"));
        let narrow = render(&mut app, 48, 16);
        assert!(
            narrow.contains("Run share in this folder?") && narrow.contains("Allow once"),
            "{narrow}"
        );
        assert!(narrow.contains("PgUp/PgDn"), "{narrow}");
        for _ in 0..8 {
            press(&mut app, PageDown);
        }
        let scrolled = render(&mut app, 48, 16);
        assert!(
            scrolled.contains("Read file 24") && scrolled.contains("› Cancel"),
            "{scrolled}"
        );
        for _ in 0..downs {
            press(&mut app, Down);
        }
        press(&mut app, Enter);
        let InteractionResponse::UserInput { value, .. } = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(value, json!(expected));
    }
}

#[test]
fn project_consent_is_local_and_escape_does_not_report_a_failed_run() {
    let (_tmp, mut app) = fixture();
    let request = lazyhand_policy::ProjectAccess {
        workflow: "first".into(),
        source: app.catalog().selected().unwrap().dir.clone(),
        target: app.run_dir.clone(),
        warnings: vec![],
        details: vec![],
    }
    .request(Duration::from_secs(60));
    let wire = serde_json::to_value(&request).unwrap();
    assert!(wire.get("project_access").is_none());
    let remote: InteractionRequest = serde_json::from_value(wire).unwrap();
    assert!(remote.project_access.is_none());

    let (tx, updates) = mpsc::unbounded_channel();
    app.live = Some(Live {
        cancel: CancellationToken::new(),
        started: Instant::now(),
        updates,
        owned: true,
    });
    let (reply, mut rx) = oneshot::channel();
    tx.send(session::Update::Prompt(Box::new(request), reply))
        .unwrap();
    app.tick();
    let screen = render(&mut app, 140, 28);
    assert!(
        screen.contains("Workspaces") && screen.contains("Project access"),
        "{screen}"
    );
    press(&mut app, Down);
    press(&mut app, Esc);
    assert!(matches!(
        rx.try_recv().unwrap(),
        InteractionResponse::UserInput {
            status: InputStatus::Cancelled,
            ..
        }
    ));
    tx.send(session::Update::Done(Err(
        lazyhand_runtime::ConsentError::Cancelled.into(),
    )))
    .unwrap();
    app.tick();
    let screen = render(&mut app, 140, 28);
    assert!(screen.contains("No project access granted"), "{screen}");
    assert!(!screen.contains("project consent cancelled"), "{screen}");
}

#[test]
fn a_prompt_names_the_decision_and_step_and_keeps_the_answer_private() {
    let (_tmp, mut app) = fixture();
    for (kind, expected) in [
        (InputKind::Confirm, "Confirmation needed"),
        (InputKind::Choice, "Choose an option"),
        (InputKind::Text, "Enter a masked answer"),
    ] {
        let mut req = InteractionRequest::new(
            "run",
            InteractionPayload::UserInput {
                prompt: "Choose the destination".into(),
                input: InputSpec {
                    kind,
                    secret: kind == InputKind::Text,
                    default: match kind {
                        InputKind::Confirm => Some(json!(false)),
                        InputKind::Choice => Some(json!("local")),
                        InputKind::Text => Some(json!("private-value")),
                    },
                    options: vec!["local".into(), "shared".into()],
                    fallback_default: false,
                },
            },
            Duration::from_secs(60),
        );
        req.step_id = Some("publish".into());
        let (tx, _rx) = oneshot::channel();
        app.overlay = Some(app::Overlay::Prompt(Box::new(Prompt::new(req, tx))));
        app.notice = "Plan saved".into();
        let screen = render(&mut app, 88, 22);
        assert!(
            screen
                .lines()
                .next()
                .unwrap()
                .contains(&format!("! {expected}")),
            "{screen}"
        );
        assert!(
            screen.contains(&format!("{expected} · publish")),
            "{screen}"
        );
        assert!(
            screen.contains("Plan saved") && screen.contains("Esc cancel"),
            "{screen}"
        );
        assert!(!screen.contains("private-value"), "{screen}");
        match kind {
            InputKind::Confirm => assert!(screen.contains("Default: No"), "{screen}"),
            InputKind::Choice => assert!(
                screen.contains("› local") && !screen.contains("Default:"),
                "{screen}"
            ),
            InputKind::Text => assert!(screen.contains("Ctrl+S"), "{screen}"),
        }
        press(&mut app, Esc);
    }
}

#[test]
fn provider_setup_errors_stay_in_activity_for_runs_and_authoring() {
    for authoring in [false, true] {
        let (_tmp, mut app) = fixture();
        let (tx, updates) = mpsc::unbounded_channel();
        app.live = Some(Live {
            cancel: CancellationToken::new(),
            started: Instant::now(),
            updates,
            owned: true,
        });
        let error = anyhow::anyhow!("unknown provider alias `openrouter`");
        tx.send(if authoring {
            session::Update::Authored(Err(error))
        } else {
            session::Update::Done(Err(error))
        })
        .unwrap();
        app.tick();
        assert_eq!(app.status, "Error");
        assert!(app.notice.is_empty());
        let screen = render(&mut app, 146, 30);
        for text in [
            "Activity",
            "unknown provider alias `openrouter`",
            "lazyhand init",
        ] {
            assert!(screen.contains(text), "{text}: {screen}");
        }
        assert!(
            screen.lines().last().unwrap().contains("Ctrl+P"),
            "{screen}"
        );
        press(&mut app, Tab);
        assert!(render(&mut app, 90, 22).contains("openrouter"));
    }
}

#[test]
fn access_preview_is_separate_from_inputs_and_paging_preserves_the_editor() {
    let (_tmp, mut app) = fixture();
    let preview = (0..48)
        .map(|n| ("Granted", format!("permission-{n}")))
        .collect();
    app.inputs = panes::Inputs::local(
        app.pkg.as_ref().unwrap(),
        Some("/work/demo".into()),
        preview,
    );
    press(&mut app, Enter);
    app.paste("still editing");
    for width in [160, 65] {
        let screen = render(&mut app, width, 24);
        let (top, bottom) = screen.split_once("╭ Input ").unwrap();
        assert!(
            top.contains("Access and models") && top.contains("permission-0"),
            "{screen}"
        );
        assert!(
            bottom.contains("still editing") && !bottom.contains("permission-"),
            "{screen}"
        );
        for _ in 0..12 {
            press(&mut app, PageDown);
        }
        let paged = render(&mut app, width, 24);
        assert!(
            paged.contains("permission-47") && paged.contains("still editing"),
            "{paged}"
        );
        assert_eq!(app.inputs.editor().unwrap().as_str(), "still editing");
        press(&mut app, Esc);
        press(&mut app, Enter);
    }
}

#[test]
fn project_header_uses_the_chosen_run_folder() {
    let (_tmp, mut app) = fixture();
    app.run_dir = PathBuf::from("/work/checkout");
    app.run_dir_explicit = true;
    app.sync_run_target();
    let screen = render(&mut app, 130, 30);
    assert!(screen.contains("project /work/checkout"), "{screen}");
}

#[test]
fn project_header_and_run_in_row_cover_zero_input_workflows() {
    let tmp = tempfile::tempdir().unwrap();
    zero_input(tmp.path());
    let mut app = App::new(Catalog::discover(tmp.path()).unwrap(), None);
    let home = render(&mut app, 120, 28);
    assert!(home.contains("project"), "{home}");
    press(&mut app, Enter);
    assert!(app.inputs.editing(), "{}", app.notice);
    let form = render(&mut app, 90, 24);
    assert!(form.contains("Run in"), "{form}");
    assert!(form.contains("Access and models"), "{form}");
    press(&mut app, Esc);
    assert!(!app.inputs.editing());
}

#[test]
fn rerun_restores_target_and_clears_stale_resume() {
    let (_tmp, mut app) = fixture();
    let other = tempfile::tempdir().unwrap();
    app.args.resume = Some("stale-run".into());
    app.args.from_step = Some("collect".into());
    app.resume_seed = Some(("collect".into(), json!({"n": 1})));
    let run = catalog::Run {
        path: other.path().join("run.jsonl"),
        authoring: None,
        label: "historic".into(),
        summary: "ok".into(),
        error: None,
        inputs: Some(json!({"note": "from-history"})),
        run_dir: Some(other.path().to_path_buf()),
        remote_id: None,
    };
    app.apply_history_choice(run, 2).unwrap();
    assert_eq!(app.run_dir, other.path());
    assert!(app.run_dir_explicit);
    assert!(app.args.resume.is_none());
    assert!(app.args.from_step.is_none());
    assert!(app.resume_seed.is_none());
    assert_ne!(app.run_dir, app.launch_dir);
}

#[test]
fn load_available_keeps_explicit_paths_and_run_selection() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(workspace.join("workflows/demo")).unwrap();
    std::fs::write(
        workspace.join("lazyhand.toml"),
        "[workspace]\nworkflows = ['workflows/*']\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("workflows/demo/manifest.yaml"),
        "schema: lazyhand/1\nname: demo\nversion: 1.0.0\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("workflows/demo/workflow.lua"),
        "function workflow.main() end\n",
    )
    .unwrap();
    let catalogs = load_available(&workspace).unwrap();
    assert!(
        catalogs
            .iter()
            .any(|catalog| catalog.items.iter().any(|item| item.name == "demo")),
        "{:?}",
        catalogs
            .iter()
            .map(|catalog| catalog.alias.as_str())
            .collect::<Vec<_>>()
    );
    let explicit = Catalog::discover(&workspace.join("workflows/demo")).unwrap();
    assert_eq!(explicit.selected().unwrap().name, "demo");
    let mut app = App::from_catalogs(catalogs, None);
    app.select_workflow_dir(&workspace.join("workflows/demo"));
    assert_eq!(app.catalog().selected().unwrap().name, "demo");
}

#[test]
fn empty_catalog_exposes_create_or_evolve() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::new(Catalog::discover(tmp.path()).unwrap(), None);
    send(&mut app, KeyEvent::new(Char('p'), KeyModifiers::CONTROL));
    for c in "evolve".chars() {
        press(&mut app, Char(c));
    }
    let screen = render(&mut app, 110, 24);
    assert!(screen.contains("create or evolve workflow"), "{screen}");
    press(&mut app, Enter);
    let form = render(&mut app, 90, 24);
    assert!(form.contains("Create or evolve workflow"), "{form}");
    assert!(form.contains("Task"), "{form}");
    assert!(form.contains("Existing workflow"), "{form}");
    assert!(form.contains("Provider"), "{form}");
    assert!(form.contains("Roles"), "{form}");
    assert_eq!(
        app.form().unwrap().text(4),
        app.launch_dir.to_str().unwrap()
    );
    for _ in 0..4 {
        press(&mut app, Tab);
    }
    app.paste("/another-project");
    assert_eq!(app.project_path(), app.launch_dir.join("another-project"));
}

#[test]
fn choice_without_default_requires_explicit_selection() {
    let (_tmp, mut app) = fixture();
    let mut rx = prompt(
        &mut app,
        InteractionPayload::UserInput {
            prompt: "Where should this draft be saved?".into(),
            input: InputSpec {
                kind: InputKind::Choice,
                secret: false,
                default: None,
                options: vec!["personal".into(), "project".into()],
                fallback_default: false,
            },
        },
    );
    press(&mut app, Enter);
    assert!(rx.try_recv().is_err());
    let screen = render(&mut app, 70, 20);
    assert!(screen.contains("Select an option"), "{screen}");
    press(&mut app, Down);
    press(&mut app, Enter);
    let InteractionResponse::UserInput { value, .. } = rx.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(value, json!("personal"));
}

#[test]
fn personal_approval_is_offered_on_local_restricted_runs() {
    let (_tmp, mut app) = fixture();
    let (_tx, updates) = mpsc::unbounded_channel();
    app.live = Some(Live {
        cancel: CancellationToken::new(),
        started: Instant::now(),
        updates,
        owned: true,
    });
    app.run_restricted = true;
    let mut rx = prompt(
        &mut app,
        InteractionPayload::Approval {
            request: ApprovalRequest {
                kind: ApprovalKind::Action,
                action: Some(lazyhand_policy::Action::FsRead {
                    path: "data/example.txt".into(),
                }),
                reason: "Read report".into(),
                run_id: "run".into(),
                details: Value::Null,
            },
            allow_persist: true,
        },
    );
    if let Some(app::Overlay::Prompt(prompt)) = app.overlay.as_mut() {
        prompt.set_personal_scope("Personal scope · source demo · target project".into());
    }
    let screen = render(&mut app, 100, 24);
    assert!(screen.contains("[p] remember personally"), "{screen}");
    assert!(screen.contains("Personal scope"), "{screen}");
    press(&mut app, Char('p'));
    let InteractionResponse::Approval { persist, scope, .. } = rx.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(scope, ApprovalScope::Run);
    assert_eq!(persist, Some(PersistTarget::Personal));
}

#[tokio::test]
async fn persisted_workspace_add_and_remove_round_trip() {
    let state = tempfile::tempdir().unwrap();
    let previous = std::env::var_os(lazyhand_secrets::STATE_DIR_ENV);
    unsafe {
        std::env::set_var(lazyhand_secrets::STATE_DIR_ENV, state.path());
    }
    struct Restore(Option<std::ffi::OsString>);
    impl Drop for Restore {
        fn drop(&mut self) {
            unsafe {
                match &self.0 {
                    Some(value) => std::env::set_var(lazyhand_secrets::STATE_DIR_ENV, value),
                    None => std::env::remove_var(lazyhand_secrets::STATE_DIR_ENV),
                }
            }
        }
    }
    let _restore = Restore(previous);
    let (_tmp, mut app) = fixture();
    let extra = tempfile::tempdir().unwrap();
    std::fs::write(
        extra.path().join("lazyhand.toml"),
        "[workspace]\nworkflows = ['workflows/*']\n",
    )
    .unwrap();
    let workflow = extra.path().join("workflows/added");
    std::fs::create_dir_all(&workflow).unwrap();
    std::fs::write(
        workflow.join("manifest.yaml"),
        "schema: lazyhand/1\nname: added\nversion: 1.0.0\n",
    )
    .unwrap();
    std::fs::write(
        workflow.join("workflow.lua"),
        "function workflow.main() end\n",
    )
    .unwrap();
    palette_add(&mut app, "tools", extra.path());
    assert_eq!(app.catalog().alias, "tools");
    let set = lazyhand_format::WorkspaceSet::load(&app.launch_dir).unwrap();
    assert!(set.entry("tools").is_some());
    send(&mut app, KeyEvent::new(Char('p'), KeyModifiers::CONTROL));
    for c in "remove workspace".chars() {
        press(&mut app, Char(c));
    }
    press(&mut app, Enter);
    app.paste("tools");
    press(&mut app, Enter);
    assert!(
        app.catalogs.iter().all(|catalog| catalog.alias != "tools"),
        "{}",
        app.notice
    );
    let set = lazyhand_format::WorkspaceSet::load(&app.launch_dir).unwrap();
    assert!(set.entry("tools").is_none());
}

fn palette_add(app: &mut App, alias: &str, path: &std::path::Path) {
    send(app, KeyEvent::new(Char('p'), KeyModifiers::CONTROL));
    for c in "add workspace".chars() {
        press(app, Char(c));
    }
    press(app, Enter);
    app.paste(alias);
    press(app, Enter);
    app.paste(path.to_str().unwrap());
    press(app, Enter);
    press(app, Enter);
}

#[test]
fn authoring_retry_restores_only_reviewable_settings() {
    let (tmp, mut app) = fixture();
    let project = tempfile::tempdir().unwrap();
    let mut run = catalog::Run {
        path: tmp.path().join("trace.jsonl"),
        label: "previous request".into(),
        summary: "failed".into(),
        error: None,
        authoring: Some(Box::new(catalog::history::Authoring {
            source: tmp.path().to_owned(),
            provider: Some("old-provider".into()),
            revision: Some(tmp.path().join("_drafts/demo")),
            roles: "developer=dev, reviewer=qa".into(),
            paused_plan: None,
        })),
        inputs: Some(json!({"task":"[sensitive]"})),
        run_dir: Some(project.path().to_owned()),
        remote_id: None,
    };
    assert!(app.apply_history_choice(run.clone(), 3).is_err());
    app.apply_history_choice(run.clone(), 1).unwrap();
    let form = app.form().unwrap();
    assert_eq!(form.text(0), "");
    assert!(form.choice(1).ends_with("/_drafts/demo"));
    assert_eq!(form.choice(2), "old-provider");
    assert_eq!(form.text(3), "developer=dev, reviewer=qa");
    assert_eq!(form.text(4), project.path().to_str().unwrap());
    assert!(app.live.is_none());
    press(&mut app, Esc);

    assert!(app.apply_history_choice(run.clone(), 2).is_err());
    run.authoring.as_mut().unwrap().paused_plan = Some("plan-42".into());
    run.inputs = Some(json!({"task":"Create a workflow"}));
    app.apply_history_choice(run.clone(), 2).unwrap();
    let form = app.form().unwrap();
    assert!(
        matches!(&form.kind, modals::FormKind::RetryEvolve { paused_plan: Some(id), .. } if id == "plan-42")
    );
    assert_eq!(form.choice(0), "Create a workflow");
    assert!(render(&mut app, 140, 36).contains("Continue planning"));
    assert!(app.live.is_none());
    press(&mut app, Esc);

    run.authoring.as_mut().unwrap().revision = Some(tmp.path().join("missing"));
    run.inputs = Some(json!({"task":"Do not reuse [redacted]"}));
    app.apply_history_choice(run.clone(), 1).unwrap();
    assert_eq!(app.form().unwrap().text(0), "");
    assert!(render(&mut app, 140, 36).contains("Previous source unavailable"));
    press(&mut app, Esc);
    drop(project);
    assert!(app.apply_history_choice(run, 1).is_err());
    assert!(app.live.is_none() && app.form().is_none());
}

#[test]
fn rerun_rejects_missing_target_dir_without_fallback() {
    let (_tmp, mut app) = fixture();
    let original = app.run_dir.clone();
    let missing = tempfile::tempdir().unwrap();
    let vanished = missing.path().to_path_buf();
    drop(missing);
    let run = catalog::Run {
        path: vanished.join("run.jsonl"),
        authoring: None,
        label: "historic".into(),
        summary: "ok".into(),
        error: None,
        inputs: Some(json!({"note": "from-history"})),
        run_dir: Some(vanished),
        remote_id: None,
    };
    let err = app.apply_history_choice(run, 2).unwrap_err();
    assert!(err.to_string().contains("does not exist"), "{err}");
    assert_eq!(app.run_dir, original);
    assert!(!app.run_dir_explicit);
}

#[tokio::test]
async fn enter_reviews_an_unpromoted_draft_without_running_it() {
    let (_tmp, mut app) = fixture();
    press(&mut app, Down);
    press(&mut app, Down);
    assert!(app.catalog().selected().unwrap().draft);
    assert!(!app.runnable());
    press(&mut app, Enter);
    assert!(app.loading.is_some());
    super::commands::wait_load(&mut app).await;
    assert!(render(&mut app, 120, 28).contains("Draft review"));
    assert!(!app.inputs.editing());
    assert!(app.live.is_none());
}

#[test]
fn adopt_draft_and_promote_updates_saved_catalog_and_offers_separate_run() {
    let project = tempfile::tempdir().unwrap();
    let saved = tempfile::tempdir().unwrap();
    let draft = saved.path().join("_drafts/factory");
    std::fs::create_dir_all(&draft).unwrap();
    std::fs::write(
        saved.path().join("lazyhand.toml"),
        "[workspace]\nworkflows = ['workflows/*']\npromote_to = 'workflows'\n",
    )
    .unwrap();
    std::fs::write(
        draft.join("manifest.yaml"),
        "schema: lazyhand/1\nname: factory\nversion: 1.0.0\n",
    )
    .unwrap();
    std::fs::write(
        draft.join("workflow.lua"),
        "function workflow.main() return {} end\n",
    )
    .unwrap();

    let mut app = App::new(Catalog::discover(project.path()).unwrap(), None);
    app.launch_dir = project.path().to_path_buf();
    app.adopt_draft(&draft).unwrap();
    assert_eq!(app.catalog().selected().unwrap().name, "factory");
    assert!(app.catalog().selected().unwrap().draft);
    press(&mut app, Char('n'));
    let confirm = render(&mut app, 160, 32);
    assert!(
        confirm.contains("Delete draft?")
            && confirm.contains("_drafts/factory")
            && confirm.contains("[n] keep draft"),
        "{confirm}"
    );
    press(&mut app, Char('n'));
    assert!(draft.is_dir() && app.picker().is_none());

    let promoted = saved.path().join("workflows/factory");
    std::fs::create_dir_all(promoted.parent().unwrap()).unwrap();
    std::fs::rename(&draft, &promoted).unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    assert!(tx.send(Ok(app::Loaded::Promoted(promoted.clone()))).is_ok());
    app.loading = Some(rx);
    app.tick();
    assert!(app.live.is_none());
    assert_eq!(app.catalog().selected().unwrap().name, "factory");
    assert!(!app.catalog().selected().unwrap().draft);
    assert!(app.picker().is_some());
    let next = render(&mut app, 160, 32);
    assert!(
        next.contains(&format!("Prepare run in {}", project.path().display())),
        "{next}"
    );
    assert_eq!(next.matches("Draft promoted").count(), 1, "{next}");

    let other = tempfile::tempdir().unwrap();
    app.run_dir = other.path().to_path_buf();
    app.run_dir_explicit = true;
    press(&mut app, Enter);
    assert!(app.inputs.editing());
    assert_eq!(
        app.run_dir.canonicalize().unwrap(),
        project.path().canonicalize().unwrap()
    );
}

#[test]
fn edit_picker_lists_package_files_in_order_and_excludes_hidden_or_unloaded() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let pkg_dir = root.join("workflows/evolve");
    for sub in [
        "prompts",
        "lib",
        "nested/util",
        "tests",
        "overrides",
        ".lazyhand",
    ] {
        std::fs::create_dir_all(pkg_dir.join(sub)).unwrap();
    }
    std::fs::write(
        root.join("lazyhand.toml"),
        "[workspace]\nworkflows = ['workflows/*']\n",
    )
    .unwrap();
    std::fs::write(
        pkg_dir.join("manifest.yaml"),
        "schema: lazyhand/1\nname: evolve\nversion: 1.0.0\n",
    )
    .unwrap();
    std::fs::write(
        pkg_dir.join("workflow.lua"),
        "local _ = require('string')\nlocal h = require('helper')\nfunction workflow.main() return h end\n",
    )
    .unwrap();
    std::fs::write(
        pkg_dir.join("lib/helper.lua"),
        "return require('nested.util')\n",
    )
    .unwrap();
    std::fs::write(pkg_dir.join("nested/util/init.lua"), "return {}\n").unwrap();
    std::fs::write(pkg_dir.join("unused.lua"), "return {}\n").unwrap();
    std::fs::write(
        pkg_dir.join("prompts/evolve.md"),
        "---\nname: evolve\noutput: { type: object }\n---\nEvolve.\n",
    )
    .unwrap();
    std::fs::write(
        pkg_dir.join("prompts/review.md"),
        "---\nname: review\noutput: { type: object }\n---\nReview.\n",
    )
    .unwrap();
    std::fs::write(pkg_dir.join("prompts/.secret.md"), "hidden\n").unwrap();
    std::fs::write(
        pkg_dir.join("tests/evolve.test.lua"),
        "require('lazyhand.test').test('ok', function() end)\n",
    )
    .unwrap();
    std::fs::write(pkg_dir.join("tests/.hidden.test.lua"), "-- hidden\n").unwrap();
    std::fs::write(
        pkg_dir.join("overrides/001-read.yaml"),
        "v: 1\ncreated_at: \"2026-12-28T00:00:00Z\"\ngrants: []\n",
    )
    .unwrap();
    std::fs::write(pkg_dir.join("overrides/.local.yaml"), "v: 1\n").unwrap();
    std::fs::write(pkg_dir.join(".lazyhand/state.json"), "{}\n").unwrap();

    let mut app = App::new(Catalog::discover(&pkg_dir).unwrap(), None);
    app.dispatch(keymap::Action::EditFile).unwrap();
    let Some(modals::Menu::Edit(files)) = app.picker().map(|picker| &picker.menu) else {
        panic!("expected edit picker");
    };
    let labels: Vec<&str> = files.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(
        labels,
        vec![
            "workflow.lua",
            "manifest.yaml",
            "prompts/evolve.md",
            "prompts/review.md",
            "lib/helper.lua",
            "nested/util/init.lua",
            "tests/evolve.test.lua",
            "overrides/001-read.yaml",
        ]
    );
    let screen = render(&mut app, 90, 24);
    assert!(screen.contains("prompts/evolve.md"), "{screen}");
    assert!(screen.contains("lib/helper.lua"), "{screen}");
    assert!(!screen.contains(".secret.md"), "{screen}");
    assert!(!screen.contains("unused.lua"), "{screen}");

    for _ in 0..2 {
        press(&mut app, Down);
    }
    let effect = app.dispatch(keymap::Action::Accept).unwrap();
    let app::Effect::Edit(path) = effect else {
        panic!("expected edit effect");
    };
    assert_eq!(
        path.canonicalize().unwrap(),
        pkg_dir.join("prompts/evolve.md").canonicalize().unwrap()
    );
}

#[cfg(unix)]
#[test]
fn edit_picker_rejects_symlinks_and_outside_root_paths() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let outside_file = outside.path().join("outside.txt");
    std::fs::write(&outside_file, "secret\n").unwrap();
    let outside_tests = outside.path().join("tests");
    std::fs::create_dir_all(&outside_tests).unwrap();
    std::fs::write(outside_tests.join("escape.test.lua"), "-- escape\n").unwrap();

    let pkg_dir = tmp.path();
    std::fs::create_dir_all(pkg_dir.join("prompts")).unwrap();
    std::fs::create_dir_all(pkg_dir.join("lib")).unwrap();
    std::fs::write(
        pkg_dir.join("manifest.yaml"),
        "schema: lazyhand/1\nname: safe\nversion: 1.0.0\n",
    )
    .unwrap();
    std::fs::write(
        pkg_dir.join("workflow.lua"),
        "local _ = require('evil')\nfunction workflow.main() return {} end\n",
    )
    .unwrap();
    std::fs::write(
        pkg_dir.join("prompts/safe.md"),
        "---\nname: safe\noutput: { type: object }\n---\nSafe.\n",
    )
    .unwrap();
    symlink(&outside_file, pkg_dir.join("prompts/link.md")).unwrap();
    symlink(
        pkg_dir.join("workflow.lua"),
        pkg_dir.join("prompts/alias.md"),
    )
    .unwrap();
    symlink(&outside_file, pkg_dir.join("lib/evil.lua")).unwrap();
    symlink(&outside_tests, pkg_dir.join("tests")).unwrap();

    let mut app = App::new(Catalog::discover(pkg_dir).unwrap(), None);
    app.dispatch(keymap::Action::EditFile).unwrap();
    let Some(modals::Menu::Edit(files)) = app.picker().map(|picker| &picker.menu) else {
        panic!("expected edit picker");
    };
    let labels: Vec<&str> = files.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(
        labels,
        vec!["workflow.lua", "manifest.yaml", "prompts/safe.md"]
    );

    press(&mut app, Down);
    press(&mut app, Down);
    std::fs::remove_file(pkg_dir.join("prompts/safe.md")).unwrap();
    symlink(&outside_file, pkg_dir.join("prompts/safe.md")).unwrap();
    let err = app
        .dispatch(keymap::Action::Accept)
        .err()
        .expect("the symlink must not open");
    assert!(err.to_string().contains("cannot edit"), "{err}");
}

#[test]
fn draft_edit_invalidates_review_preserves_reopen_and_cancels_cleanly() {
    let (tmp, mut app) = fixture();
    let draft_dir = tmp.path().join("_drafts/demo");
    std::fs::create_dir_all(draft_dir.join("prompts")).unwrap();
    std::fs::write(
        draft_dir.join("prompts/draft.md"),
        "---\nname: draft\noutput: { type: object }\n---\nDraft.\n",
    )
    .unwrap();

    press(&mut app, Down);
    press(&mut app, Down);
    assert!(app.catalog().selected().unwrap().draft);
    let ws = app.catalog().workspace.clone().unwrap();
    let review = drafts::review(&ws, &draft_dir).unwrap();
    app.reviewed = Some((draft_dir.clone(), review));
    app.overlay = Some(app::Overlay::Document(panes::Document::output(
        "Draft review",
        "draft body",
    )));

    app.dispatch(keymap::Action::EditFile).unwrap();
    assert!(app.reopen_review);
    press(&mut app, Esc);
    assert!(!app.reopen_review);
    assert!(app.reviewed.is_some());

    app.overlay = Some(app::Overlay::Document(panes::Document::output(
        "Draft review",
        "draft body",
    )));
    app.dispatch(keymap::Action::EditFile).unwrap();
    press(&mut app, Down);
    press(&mut app, Down);
    let effect = app.dispatch(keymap::Action::Accept).unwrap();
    let app::Effect::Edit(path) = effect else {
        panic!("expected edit effect");
    };
    assert_eq!(
        path.canonicalize().unwrap(),
        draft_dir.join("prompts/draft.md").canonicalize().unwrap()
    );
    assert!(app.reopen_review);
    assert!(app.reviewed.is_none());
}

#[test]
fn evolve_provider_selector_shows_billing_eligibility_and_keeps_raw_alias() {
    let cfg: lazyhand_providers::UserConfig = toml::from_str(
        r#"
[defaults]
provider = "bedrock"

[providers.bedrock]
kind = "bedrock"
model = "anthropic.claude-sonnet-4-6"
region = "us-east-1"
profile = "work"

[providers.grok_build]
kind = "grok_build"
model = "grok-4.7"

[providers.grok]
kind = "grok_cli"

[providers.openai]
kind = "openai_compat"
base_url = "https://api.openai.com/v1"
"#,
    )
    .unwrap();

    let (choices, selected) = project::evolve_provider_choices_with(&cfg, None, None);
    assert_eq!(selected, 0);
    assert_eq!(choices[0].alias, "");
    assert_eq!(
        choices[0].label,
        "default (bedrock · anthropic.claude-sonnet-4-6)"
    );
    assert_eq!(
        choices[0].detail.as_deref(),
        Some("user default · AWS billing · work · us-east-1")
    );
    assert!(choices[0].attention.is_none());

    let bedrock = choices.iter().find(|c| c.alias == "bedrock").unwrap();
    assert_eq!(bedrock.label, "bedrock · anthropic.claude-sonnet-4-6");
    assert_eq!(
        bedrock.detail.as_deref(),
        Some("AWS billing · work · us-east-1")
    );
    assert!(bedrock.attention.is_none());

    let grok_build = choices.iter().find(|c| c.alias == "grok_build").unwrap();
    assert_eq!(grok_build.label, "grok_build · grok-4.7");
    assert_eq!(
        grok_build.detail.as_deref(),
        Some("Grok Build · subscription")
    );

    let grok = choices.iter().find(|c| c.alias == "grok").unwrap();
    assert_eq!(grok.label, "grok");
    assert_eq!(grok.detail.as_deref(), Some("Grok CLI · unrestricted only"));
    assert_eq!(
        grok.attention.as_deref(),
        Some("CLI unavailable for restricted runs")
    );

    let openai = choices.iter().find(|c| c.alias == "openai").unwrap();
    assert_eq!(openai.label, "openai · gpt-4o-mini");
    assert_eq!(
        openai.detail.as_deref(),
        Some("API billing · api.openai.com")
    );

    for choice in &choices {
        let combined = format!(
            "{} {} {}",
            choice.label,
            choice.detail.as_deref().unwrap_or(""),
            choice.attention.as_deref().unwrap_or("")
        )
        .to_ascii_lowercase();
        assert!(!combined.contains("ready"), "{combined}");
    }

    let (_tmp, mut app) = fixture();
    app.overlay = Some(app::Overlay::Form(modals::Form::evolve(
        vec!["none".into()],
        choices,
        selected,
    )));
    let initial = render(&mut app, 100, 26);
    assert!(
        initial.contains("default (bedrock · anthropic.claude-sonnet-4-6)")
            && initial.contains("AWS billing · work · us-east-1")
            && initial.contains("Roles"),
        "{initial}"
    );
    assert_eq!(app.form().unwrap().choice(2), "");

    press(&mut app, Tab);
    press(&mut app, Tab);
    press(&mut app, Right);
    assert_eq!(app.form().unwrap().choice(2), "bedrock");
    let on_bedrock = render(&mut app, 100, 26);
    assert!(
        on_bedrock.contains("‹ bedrock · anthropic.claude-sonnet-4-6 ›")
            && on_bedrock.contains("AWS billing · work · us-east-1"),
        "{on_bedrock}"
    );

    press(&mut app, Right);
    assert_eq!(app.form().unwrap().choice(2), "grok");
    let on_grok = render(&mut app, 100, 26);
    assert!(
        on_grok.contains("Grok CLI · unrestricted only")
            && on_grok.contains("! CLI unavailable for restricted runs"),
        "{on_grok}"
    );

    press(&mut app, Tab);
    app.paste("review=openai");
    press(&mut app, Enter);
    assert!(app.live.is_none());
    assert!(app.form().unwrap().choice_focused());
    assert_eq!(app.form().unwrap().text(3), "review=openai");
    press(&mut app, Right);
    assert_eq!(app.form().unwrap().choice(2), "grok_build");
    let on_gb = render(&mut app, 100, 26);
    assert!(
        on_gb.contains("‹ grok_build · grok-4.7 ›") && on_gb.contains("Grok Build · subscription"),
        "{on_gb}"
    );

    press(&mut app, Tab);
    assert_eq!(app.form().unwrap().text(3), "review=openai");
    assert_eq!(app.form().unwrap().choice(2), "grok_build");
}

#[test]
fn evolve_provider_selector_respects_allowlist_explicit_defaults_and_fallback() {
    let cfg: lazyhand_providers::UserConfig = toml::from_str(
        r#"
[defaults]
provider = "grok_build"

[providers.bedrock]
kind = "bedrock"
model = "anthropic.claude-sonnet-4-6"
region = "us-east-1"
profile = "work"

[providers.grok_build]
kind = "grok_build"
model = "grok-4.7"

[providers.openai]
kind = "openai_compat"
model = "gpt-4o"
base_url = "https://api.openai.com/v1"
"#,
    )
    .unwrap();
    let author = lazyhand_format::ProviderPolicy {
        default: Some("openai".into()),
        allow: vec!["openai".into(), "bedrock".into()],
    };

    let (choices, selected) = project::evolve_provider_choices_with(&cfg, Some(&author), None);
    assert_eq!(selected, 0);
    assert_eq!(choices[0].label, "default (openai · gpt-4o)");
    assert!(
        choices[0]
            .detail
            .as_deref()
            .is_some_and(|d| d.starts_with("author default · API billing")),
        "{:?}",
        choices[0]
    );
    let aliases: Vec<&str> = choices.iter().map(|c| c.alias.as_str()).collect();
    assert_eq!(aliases, vec!["", "bedrock", "openai", "grok_build"]);
    assert!(
        choices[3]
            .attention
            .as_deref()
            .is_some_and(|a| a.contains("providers.allow")),
        "{:?}",
        choices[3]
    );

    let (explicit_choices, explicit_selected) =
        project::evolve_provider_choices_with(&cfg, Some(&author), Some("missing"));
    assert_eq!(explicit_choices[explicit_selected].alias, "missing");
    assert!(
        explicit_choices[explicit_selected]
            .attention
            .as_deref()
            .is_some_and(|a| a.contains("not configured") && a.contains("providers.allow")),
        "{:?}",
        explicit_choices[explicit_selected]
    );

    let no_default_cfg: lazyhand_providers::UserConfig = toml::from_str(
        r#"
[providers.bedrock]
kind = "bedrock"
model = "anthropic.claude-sonnet-4-6"
region = "us-east-1"
"#,
    )
    .unwrap();
    let (fallback_choices, fallback_selected) =
        project::evolve_provider_choices_with(&no_default_cfg, None, None);
    assert_eq!(fallback_selected, 0);
    assert_eq!(fallback_choices[0].alias, "");
    assert_eq!(fallback_choices[0].label, "default (ollama)");
    assert!(
        fallback_choices[0]
            .attention
            .as_deref()
            .is_some_and(|a| a.contains("ollama") && a.contains("not configured")),
        "{:?}",
        fallback_choices[0]
    );

    let empty_default_author = lazyhand_format::ProviderPolicy {
        default: None,
        allow: vec!["openai".into()],
    };
    let (unset_choices, _) =
        project::evolve_provider_choices_with(&cfg, Some(&empty_default_author), None);
    assert_eq!(unset_choices[0].label, "default (none)");
    assert!(
        unset_choices[0]
            .attention
            .as_deref()
            .is_some_and(|a| a.contains("no default provider")),
        "{:?}",
        unset_choices[0]
    );
}

#[test]
fn run_preview_and_consent_display_new_provider_billing_region_and_profile() {
    let (_tmp, mut app) = fixture();
    let preview = vec![
        ("Source", "/work/wf/demo".into()),
        (
            "Default model",
            "aws · anthropic.claude-sonnet-4-6 · AWS billing · work · us-east-1".into(),
        ),
        (
            "Role",
            "review → gb · grok-4.7 · Grok Build · subscription".into(),
        ),
    ];
    app.inputs = panes::Inputs::local(
        app.pkg.as_ref().unwrap(),
        Some("/work/demo".into()),
        preview.clone(),
    );
    press(&mut app, Enter);
    let preview_screen = render(&mut app, 130, 24);
    for text in [
        "Access and models",
        "AWS billing · work · us-east-1",
        "Grok Build",
        "subscription",
    ] {
        assert!(preview_screen.contains(text), "{text}: {preview_screen}");
    }
    press(&mut app, Esc);

    let access = lazyhand_policy::ProjectAccess {
        workflow: "demo".into(),
        source: "/work/wf/demo".into(),
        target: "/work/demo".into(),
        warnings: vec![],
        details: preview,
    };
    let (tx, _rx) = oneshot::channel();
    app.overlay = Some(app::Overlay::Prompt(Box::new(Prompt::new(
        access.request(Duration::from_secs(60)),
        tx,
    ))));
    let consent_screen = render(&mut app, 110, 22);
    for text in [
        "Project access",
        "AWS billing · work",
        "us-east-1",
        "Grok Build · subscription",
    ] {
        assert!(consent_screen.contains(text), "{text}: {consent_screen}");
    }
}
