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
