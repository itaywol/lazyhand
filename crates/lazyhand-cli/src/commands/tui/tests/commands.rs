use std::time::Duration;

use crossterm::event::{KeyCode::*, KeyEvent, KeyModifiers};

use super::*;

async fn wait_load(app: &mut App) {
    for _ in 0..200 {
        app.tick();
        if app.loading.is_none() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("workspace job timed out: {}", app.notice);
}

fn palette(app: &mut App, query: &str) {
    send(app, KeyEvent::new(Char('p'), KeyModifiers::CONTROL));
    for c in query.chars() {
        press(app, Char(c));
    }
    press(app, Enter);
}

#[tokio::test]
async fn palette_lists_cli_commands_and_check_reports_the_selected_workflow() {
    let (_tmp, mut app) = fixture();
    send(&mut app, KeyEvent::new(Char('p'), KeyModifiers::CONTROL));
    let screen = render(&mut app, 120, 32);
    for command in [
        "check",
        "test",
        "new",
        "providers doctor",
        "review draft",
        "promote draft",
        "add workspace",
        "remove workspace",
        "create or evolve workflow",
    ] {
        assert!(screen.contains(command), "{command} missing from {screen}");
    }
    press(&mut app, Esc);
    palette(&mut app, "check");
    wait_load(&mut app).await;
    let shown = render(&mut app, 120, 28);
    assert!(shown.contains("Check"), "{shown}");
    assert!(
        shown.contains("OK") || shown.contains("FAILED") || shown.contains("error"),
        "{shown}"
    );
}

#[tokio::test]
async fn test_and_doctor_show_results_without_leaving_the_tui() {
    let (_tmp, mut app) = fixture();
    palette(&mut app, "test");
    wait_load(&mut app).await;
    let tests = render(&mut app, 120, 24);
    assert!(
        tests.contains("Test") && tests.contains("No tests"),
        "{tests}"
    );
    press(&mut app, Esc);
    palette(&mut app, "providers doctor");
    wait_load(&mut app).await;
    let doctor = render(&mut app, 120, 28);
    assert!(
        doctor.contains("Providers doctor") && doctor.contains("Config:"),
        "{doctor}"
    );
}

#[tokio::test]
async fn new_rejects_an_empty_name_and_creates_a_project_from_the_form() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::new(Catalog::discover(tmp.path()).unwrap(), None);
    palette(&mut app, "new");
    assert!(render(&mut app, 100, 24).contains("New workflow"));
    press(&mut app, Enter);
    press(&mut app, Enter);
    press(&mut app, Enter);
    press(&mut app, Enter);
    assert!(
        app.notice.contains("directory name is required"),
        "{}",
        app.notice
    );

    palette(&mut app, "new");
    let dest = tmp.path().join("created");
    app.paste(dest.to_str().unwrap());
    press(&mut app, Enter);
    press(&mut app, Enter);
    press(&mut app, Enter);
    for _ in 0..20 {
        if app.form().is_some_and(|form| form.choice(3) == "bare") {
            break;
        }
        press(&mut app, Right);
    }
    press(&mut app, Enter);
    wait_load(&mut app).await;
    let shown = render(&mut app, 120, 28);
    assert!(shown.contains("Created bare project"), "{shown}");
    assert!(
        app.catalog()
            .items
            .iter()
            .any(|item| item.name == "created"),
        "{:?}",
        app.catalog()
            .items
            .iter()
            .map(|item| &item.name)
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn add_workspace_rejects_a_missing_path_and_opens_a_local_directory() {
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
    palette(&mut app, "add workspace");
    press(&mut app, Enter);
    app.paste("/no/such/lazyhand-workspace");
    press(&mut app, Enter);
    press(&mut app, Enter);
    assert!(
        app.notice.contains("does not exist") || app.notice.contains("cannot open"),
        "{}",
        app.notice
    );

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

    palette(&mut app, "add workspace");
    app.paste("tools");
    press(&mut app, Enter);
    app.paste(extra.path().to_str().unwrap());
    press(&mut app, Enter);
    press(&mut app, Enter);
    assert!(app.multiple(), "{}", app.notice);
    assert_eq!(app.catalog().alias, "tools");
    assert!(
        render(&mut app, 120, 28).contains("added"),
        "{}",
        render(&mut app, 120, 28)
    );
}

#[tokio::test]
async fn draft_commands_preview_the_shared_diff_and_remote_check_stays_local_only() {
    let (_tmp, mut app) = fixture();
    palette(&mut app, "review draft");
    press(&mut app, Enter);
    wait_load(&mut app).await;
    let review = render(&mut app, 120, 28);
    assert!(review.contains("Draft review"), "{review}");
    assert!(
        review.contains("_drafts/demo") || review.contains("Draft dependencies"),
        "{review}"
    );

    #[cfg(feature = "remote")]
    {
        let mut remote = App::new(Catalog::remote(Vec::new()), None);
        palette(&mut remote, "check");
        assert!(remote.notice.contains("local-only"), "{}", remote.notice);
    }
}

#[tokio::test]
async fn empty_workspace_can_open_new_from_the_palette() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::new(Catalog::discover(tmp.path()).unwrap(), None);
    send(&mut app, KeyEvent::new(Char('p'), KeyModifiers::CONTROL));
    for c in "new".chars() {
        press(&mut app, Char(c));
    }
    let screen = render(&mut app, 100, 24);
    assert!(screen.contains("new"), "{screen}");
    press(&mut app, Enter);
    assert!(app.form().is_some());
    press(&mut app, Esc);
    palette(&mut app, "check");
    assert!(app.notice.contains("No workflow loaded"), "{}", app.notice);
}
