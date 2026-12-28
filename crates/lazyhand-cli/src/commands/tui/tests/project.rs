use std::time::Instant;

use crossterm::event::{KeyCode::*, KeyEvent, KeyModifiers};
use lazyhand_policy::{
    ApprovalKind, ApprovalRequest, ApprovalScope, InputKind, InputSpec, InteractionPayload,
    InteractionResponse, PersistTarget,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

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
fn rerun_rejects_missing_target_dir_without_fallback() {
    let (_tmp, mut app) = fixture();
    let original = app.run_dir.clone();
    let missing = tempfile::tempdir().unwrap();
    let vanished = missing.path().to_path_buf();
    drop(missing);
    let run = catalog::Run {
        path: vanished.join("run.jsonl"),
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

#[test]
fn unpromoted_draft_cannot_be_run() {
    let (_tmp, mut app) = fixture();
    press(&mut app, Down);
    press(&mut app, Down);
    assert!(app.catalog().selected().unwrap().draft);
    assert!(!app.runnable());
    press(&mut app, Enter);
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
