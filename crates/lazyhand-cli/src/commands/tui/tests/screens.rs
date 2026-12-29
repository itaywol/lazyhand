use crossterm::event::KeyCode::*;
use lazyhand_telemetry::{EventKind, GraphEvent};
use tokio::sync::{
    mpsc::{UnboundedSender, unbounded_channel},
    oneshot,
};

use super::{
    layout::{Focus, Screen},
    session::{Live, RunDone, Update},
    *,
};

pub(super) fn go_live(app: &mut App) -> UnboundedSender<Update> {
    let (tx, updates) = unbounded_channel();
    app.live = Some(Live::new(Default::default(), updates, true));
    app.status = "Running".into();
    tx
}

pub(super) fn output(message: &str) -> GraphEvent {
    GraphEvent {
        v: 1,
        seq: 1,
        ts_ms: 1,
        trace_id: "trace".into(),
        run_id: "run".into(),
        span_id: "message".into(),
        parent_span_id: None,
        event: EventKind::OutputMessage,
        data: json!({ "message": message }),
    }
}

pub(super) fn finish(
    app: &mut App,
    tx: &UnboundedSender<Update>,
    status: lazyhand_runtime::RunStatus,
) {
    let error = (status == lazyhand_runtime::RunStatus::Error).then(|| "It broke".into());
    tx.send(Update::Done(Ok(RunDone {
        status,
        error,
        interrupted: false,
    })))
    .unwrap();
    app.tick();
    assert!(app.live.is_none());
}

pub(super) fn run_to_the_end(app: &mut App) {
    let tx = go_live(app);
    tx.send(Update::Event(output("Report ready"))).unwrap();
    finish(app, &tx, lazyhand_runtime::RunStatus::Ok);
}

pub(super) fn check_passes(app: &mut App) {
    let (tx, rx) = oneshot::channel();
    app.loading = Some(rx);
    let report = app::Loaded::Report {
        level: lazyhand_telemetry::ActivityLevel::Pass,
        summary: "Check passed".into(),
        report: "No problems found".into(),
    };
    assert!(tx.send(Ok(report)).is_ok());
    app.tick();
}

fn saved_run(tmp: &TempDir, app: &App) -> catalog::Run {
    lazyhand_telemetry::write_spans_jsonl(
        &tmp.path().join("runs/first.jsonl"),
        &[lazyhand_telemetry::SpanRecord {
            trace_id: "trace".into(),
            span_id: "run".into(),
            parent_span_id: None,
            name: "lazyhand.run".into(),
            start_time: chrono::Utc::now(),
            duration_ms: 20,
            status: lazyhand_telemetry::SpanStatus::Ok,
            attributes: [
                ("workflow.name".into(), json!("first")),
                ("workflow.path".into(), json!(".")),
            ]
            .into(),
            events: vec![],
        }],
    )
    .unwrap();
    let runs = app.catalog().history(app.pkg.as_ref().unwrap(), 1).unwrap();
    runs[0].clone()
}

fn sidebar(app: &mut App) -> bool {
    render(app, 120, 30).contains("Workspaces")
}

fn top_of(screen: &str, title: &str) -> usize {
    screen
        .lines()
        .position(|line| line.contains(title))
        .unwrap_or_else(|| panic!("{title} missing\n{screen}"))
}

#[test]
fn screen_follows_inputs_consent_forms_and_runs() {
    let (_tmp, mut app) = fixture();
    assert_eq!(app.screen(), Screen::Home);
    press(&mut app, Enter);
    assert_eq!(app.screen(), Screen::Launch);
    press(&mut app, Esc);
    assert_eq!(app.screen(), Screen::Home);
    press(&mut app, Char('+'));
    assert_eq!(app.screen(), Screen::Launch);
    press(&mut app, Esc);
    press(&mut app, Char('w'));
    assert_eq!(app.screen(), Screen::Home);
    press(&mut app, Esc);

    let tx = go_live(&mut app);
    assert_eq!(app.screen(), Screen::Run);
    tx.send(Update::Event(output("done"))).unwrap();
    finish(&mut app, &tx, lazyhand_runtime::RunStatus::Ok);
    assert_eq!(app.screen(), Screen::Run);
    app.select(0);
    assert_eq!(app.screen(), Screen::Home);
    app.view.replay = true;
    assert_eq!(app.screen(), Screen::Run);

    app.select(0);
    let tx = go_live(&mut app);
    let cancelled = lazyhand_runtime::ConsentError::Cancelled;
    tx.send(Update::Done(Err(cancelled.into()))).unwrap();
    app.tick();
    assert_eq!(app.screen(), Screen::Home);
    assert_eq!(app.view.focus, Focus::Browse);
}

#[test]
fn home_stacks_the_card_over_a_full_width_graph_until_it_is_too_short() {
    let (tmp, mut app) = fixture();
    let manifest = tmp.path().join("manifest.yaml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(
        &manifest,
        format!("{text}description: Triage new issues and draft a reply.\n"),
    )
    .unwrap();
    app.reload().unwrap();
    for (width, height) in [(160, 45), (80, 24)] {
        let screen = render(&mut app, width, height);
        let (card, graph) = (top_of(&screen, "╭ first "), top_of(&screen, "╭ Graph ·"));
        assert!(
            card < graph && graph <= 1 + usize::from(height) * 2 / 5,
            "{screen}"
        );
        let edges = |row: usize| {
            let cells: Vec<_> = screen.lines().nth(row).unwrap().chars().collect();
            (
                cells.iter().rposition(|cell| *cell == '╭'),
                cells.iter().rposition(|cell| *cell == '╮'),
            )
        };
        assert_eq!(edges(card), edges(graph), "{screen}");
        assert_eq!(edges(graph).1, Some(usize::from(width) - 1), "{screen}");
        for text in ["Triage new issues", "Run in", "Source", "h  History"] {
            assert!(screen.contains(text), "{text}: {screen}");
        }
        assert_eq!(screen.contains("Workspaces"), width == 160, "{screen}");
    }

    let short = render(&mut app, 80, 12);
    assert!(
        short.contains("Prepare run") && !short.contains("Graph ·"),
        "{short}"
    );
    press(&mut app, BackTab);
    let graph = render(&mut app, 80, 12);
    assert!(
        graph.contains("Graph ·") && !graph.contains("Prepare run"),
        "{graph}"
    );
}

#[test]
fn home_card_keeps_long_paths_and_every_action_when_narrow() {
    let (_tmp, mut app) = fixture();
    let deep = "/srv/projects/customer-support/automation/issue-triage-and-reply-drafting";
    app.run_dir = deep.into();
    app.inputs = Default::default();
    let screen = render(&mut app, 44, 36);
    let text: String = screen
        .lines()
        .map(|line| line.trim_matches('│').trim())
        .collect();
    assert!(text.contains(deep), "{screen}");
    let mut wordy = app.pkg.clone().unwrap();
    wordy.manifest.description = Some("Sort the incoming reports. ".repeat(12));
    app.pkg = Some(wordy);
    let crowded = render(&mut app, 44, 18);
    for screen in [&screen, &crowded] {
        for text in [
            "Run in /srv/",
            "Enter  Run",
            "+  Evolve",
            "e  Edit",
            "i  Models",
            "h  History",
        ] {
            assert!(screen.contains(text), "{text}: {screen}");
        }
    }
}

#[test]
fn empty_and_unloadable_workflows_give_the_card_the_whole_area() {
    let empty = tempfile::tempdir().unwrap();
    let mut app = App::new(Catalog::discover(empty.path()).unwrap(), None);
    let screen = render(&mut app, 120, 36);
    for text in ["No workflows in", "Location", "Create or evolve", "⣀"] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    assert!(!screen.contains("Graph ·"), "{screen}");
    assert_eq!(
        screen.lines().rev().nth(1).unwrap().matches('╰').count(),
        2,
        "{screen}"
    );

    let (tmp, mut app) = fixture();
    std::fs::write(tmp.path().join("manifest.yaml"), "name: [").unwrap();
    app.select(0);
    app.activity = Default::default();
    let screen = render(&mut app, 120, 30);
    assert!(
        screen.contains("Could not load workflow") && !screen.contains("Graph ·"),
        "{screen}"
    );
}

#[test]
fn action_bar_moves_with_arrows_and_runs_the_highlighted_action() {
    let (_tmp, mut app) = fixture();
    let chosen = |app: &mut App| {
        let screen = render(app, 120, 30);
        let bar = screen
            .lines()
            .find(|line| line.contains("h  History"))
            .unwrap();
        bar.split_once("││")
            .unwrap()
            .1
            .split_once('›')
            .map(|(_, rest)| rest.trim_start().chars().next().unwrap())
    };
    assert_eq!(chosen(&mut app), None);
    press(&mut app, Tab);
    assert_eq!(chosen(&mut app), Some('E'));
    for (key, expected) in [(Right, '+'), (Right, 'e'), (Left, '+'), (Down, 'e')] {
        press(&mut app, key);
        assert_eq!(chosen(&mut app), Some(expected));
    }
    assert_eq!(app.view.focus, Focus::Activity);
    press(&mut app, Up);
    press(&mut app, Enter);
    assert!(matches!(app.form().unwrap().kind, modals::FormKind::Evolve));
    press(&mut app, Esc);
    press(&mut app, Esc);
    assert_eq!(app.view.focus, Focus::Browse);
    assert_eq!(chosen(&mut app), None);
}

#[test]
fn finished_run_keeps_activity_focused_and_the_sidebar_hidden_until_esc() {
    use lazyhand_runtime::RunStatus;
    for (status, details) in [(RunStatus::Ok, false), (RunStatus::Error, true)] {
        let (_tmp, mut app) = fixture();
        assert!(render(&mut app, 120, 30).contains("Workspaces"));
        let tx = go_live(&mut app);
        tx.send(Update::Event(output("Report ready"))).unwrap();
        app.tick();
        assert_eq!(app.view.focus, Focus::Browse);
        assert!(!render(&mut app, 120, 30).contains("Workspaces"));
        if details {
            press(&mut app, Char('v'));
        }
        finish(&mut app, &tx, status);
        if details {
            press(&mut app, Esc);
        }
        assert_eq!(app.screen(), Screen::Run);
        assert_eq!(app.view.focus, Focus::Activity);
        let done = render(&mut app, 120, 30);
        assert!(
            done.contains("Report ready")
                && done.contains("Enter  fold / expand")
                && !done.contains("Workspaces"),
            "{done}"
        );
        for shown in [true, false] {
            press(&mut app, Char('b'));
            assert_eq!(render(&mut app, 120, 30).contains("Workspaces"), shown);
        }
    }

    let (_tmp, mut app) = fixture();
    for tabs in [false, true] {
        run_to_the_end(&mut app);
        assert!(!sidebar(&mut app));
        run_to_the_end(&mut app);
        assert!(!sidebar(&mut app));
        if tabs {
            press(&mut app, Tab);
            assert_eq!(app.view.focus, Focus::Graph);
            assert!(!sidebar(&mut app));
            press(&mut app, Tab);
        } else {
            press(&mut app, Esc);
        }
        assert_eq!(app.view.focus, Focus::Browse);
        assert!(sidebar(&mut app));
        for focus in [Focus::Activity, Focus::Graph, Focus::Browse] {
            press(&mut app, Tab);
            assert_eq!(app.view.focus, focus);
            assert!(sidebar(&mut app));
        }
        check_passes(&mut app);
        assert_eq!(app.view.focus, Focus::Activity);
        let screen = render(&mut app, 120, 30);
        for text in ["Report ready", "Check passed", "Workspaces"] {
            assert!(screen.contains(text), "{text}: {screen}");
        }
        let _tx = go_live(&mut app);
        assert!(!sidebar(&mut app));
    }

    run_to_the_end(&mut app);
    press(&mut app, Esc);
    press(&mut app, Tab);
    for shown in [false, true] {
        press(&mut app, Char('b'));
        assert_eq!(sidebar(&mut app), shown);
    }
}

#[test]
fn hidden_sidebar_does_not_outlive_the_run_that_hid_it() {
    let (tmp, mut app) = fixture();
    run_to_the_end(&mut app);
    app.activity = Default::default();
    let tx = go_live(&mut app);
    let cancelled = lazyhand_runtime::ConsentError::Cancelled;
    tx.send(Update::Done(Err(cancelled.into()))).unwrap();
    app.tick();
    assert_eq!(app.screen(), Screen::Home);
    assert!(sidebar(&mut app));

    run_to_the_end(&mut app);
    app.select(0);
    assert!(sidebar(&mut app));

    let tx = go_live(&mut app);
    finish(&mut app, &tx, lazyhand_runtime::RunStatus::Error);
    assert_eq!(app.view.focus, Focus::Activity);
    assert!(sidebar(&mut app));

    let run = saved_run(&tmp, &app);
    run_to_the_end(&mut app);
    app.apply_history_choice(run, 0).unwrap();
    assert!(app.view.replay && !sidebar(&mut app));
    press(&mut app, Tab);
    assert!(!sidebar(&mut app));
    press(&mut app, Esc);
    assert!(!app.view.replay && sidebar(&mut app));
    press(&mut app, Tab);
    assert!(sidebar(&mut app));
}

#[cfg(feature = "remote")]
#[test]
fn leaving_a_remote_run_hides_the_sidebar_only_when_it_showed_events() {
    for events in [true, false] {
        let (_tmp, mut app) = fixture();
        let tx = go_live(&mut app);
        if events {
            tx.send(Update::Event(output("Report ready"))).unwrap();
        }
        app.dispatch(keymap::Action::Interrupt).unwrap();
        tx.send(Update::Left {
            run_id: "run".into(),
            still_running: true,
        })
        .unwrap();
        app.tick();
        assert!(app.live.is_none());
        assert_eq!(sidebar(&mut app), !events);
        press(&mut app, Esc);
        press(&mut app, Tab);
        assert!(sidebar(&mut app));
    }
}

#[test]
fn reports_and_load_errors_leave_the_sidebar_in_place() {
    let (tmp, mut app) = fixture();
    check_passes(&mut app);
    assert_eq!(app.view.focus, Focus::Activity);
    let report = render(&mut app, 120, 30);
    assert!(
        report.contains("Check passed") && report.contains("Workspaces"),
        "{report}"
    );
    press(&mut app, Char('b'));
    assert!(!render(&mut app, 120, 30).contains("Workspaces"));
    press(&mut app, Char('b'));
    press(&mut app, Esc);

    std::fs::write(
        tmp.path().join("workflows/second/manifest.yaml"),
        "name: [\n",
    )
    .unwrap();
    press(&mut app, Down);
    assert_eq!(app.catalog().selected().unwrap().name, "second");
    app.view.focus = Focus::Activity;
    let broken = render(&mut app, 120, 30);
    assert!(
        broken.contains("Activity") && broken.contains("Workspaces"),
        "{broken}"
    );
}

pub(super) fn go_launching(app: &mut App, authoring: bool) -> UnboundedSender<Update> {
    let (tx, updates) = unbounded_channel();
    app.live = Some(Live::new(Default::default(), updates, true).awaiting_access(true, authoring));
    app.status = if authoring { "Authoring" } else { "Running" }.into();
    tx
}

pub(super) fn access(app: &App, warnings: &[&str]) -> lazyhand_policy::ProjectAccess {
    lazyhand_policy::ProjectAccess {
        workflow: "first".into(),
        source: app.catalog().selected().unwrap().dir.clone(),
        target: app.run_dir.clone(),
        warnings: warnings.iter().map(|text| (*text).into()).collect(),
        details: (0..25)
            .map(|i| ("Filesystem", format!("read data/{i}")))
            .collect(),
    }
}

pub(super) fn ask(
    tx: &UnboundedSender<Update>,
    access: lazyhand_policy::ProjectAccess,
) -> oneshot::Receiver<InteractionResponse> {
    let (reply, rx) = oneshot::channel();
    let request = Box::new(access.request(Duration::from_secs(60)));
    tx.send(Update::Prompt(request, reply)).unwrap();
    rx
}

pub(super) fn pane_rect(screen: &str, title: &str) -> (usize, usize, usize, usize) {
    let top = top_of(screen, &format!("╭ {title} "));
    let rows: Vec<Vec<char>> = screen.lines().map(|line| line.chars().collect()).collect();
    let heading: Vec<char> = format!("╭ {title} ").chars().collect();
    let left = rows[top]
        .windows(heading.len())
        .position(|cells| cells == heading)
        .unwrap();
    let right = left + rows[top][left..].iter().position(|c| *c == '╮').unwrap();
    let bottom = top + rows[top..].iter().position(|row| row[left] == '╰').unwrap();
    (left, top, right, bottom)
}

pub(super) const SIZES: [(u16, u16); 3] = [(160, 45), (120, 30), (80, 24)];

#[test]
fn launch_puts_access_beside_the_form_and_below_it_when_narrow() {
    let (_tmp, mut app) = fixture();
    press(&mut app, Enter);
    for (width, height) in SIZES {
        let screen = render(&mut app, width, height);
        let (left, top, right, bottom) = pane_rect(&screen, "Run first");
        let side = pane_rect(&screen, "Access and models");
        assert_eq!((left, top), (0, 1), "{screen}");
        assert_eq!(side.2, usize::from(width) - 1, "{screen}");
        if width == 80 {
            assert_eq!((side.0, side.1, right), (0, bottom + 1, side.2), "{screen}");
        } else {
            assert_eq!(
                (side.0, side.1, side.3),
                (right + 1, top, bottom),
                "{screen}"
            );
        }
        assert!(
            !screen.contains("Workspaces") && !screen.contains("Graph ·"),
            "{screen}"
        );
        let form = pane_text(&screen, "Run first");
        for text in ["› note", "pin", "Run in"] {
            assert!(form.contains(text), "{text}: {screen}");
        }
    }
    press(&mut app, Esc);
    assert_eq!(app.screen(), Screen::Home);
    assert!(sidebar(&mut app));
}

#[test]
fn consent_replaces_the_form_and_leaves_access_in_place() {
    for authoring in [false, true] {
        for (width, height) in SIZES {
            let (_tmp, mut app) = fixture();
            let mut places = vec![];
            if !authoring {
                press(&mut app, Enter);
                places.push(pane_rect(
                    &render(&mut app, width, height),
                    "Access and models",
                ));
                app.inputs.blur();
            }
            let tx = go_launching(&mut app, authoring);
            let waiting = render(&mut app, width, height);
            assert!(waiting.contains("Checking project access"), "{waiting}");
            assert_eq!(waiting.contains("Reading access"), authoring, "{waiting}");
            places.push(pane_rect(&waiting, "Access and models"));

            let mut rx = ask(&tx, access(&app, &["This is your home folder."]));
            app.tick();
            assert_eq!(app.screen(), Screen::Launch);
            let consent = render(&mut app, width, height);
            places.push(pane_rect(&consent, "Access and models"));
            assert!(places.windows(2).all(|p| p[0] == p[1]), "{places:?}");
            let decision = pane_text(&consent, "Project access");
            for text in [
                "Run first in this folder?",
                "Run in",
                "Source",
                "! This is your home folder.",
                "› Cancel",
                "Do not start the workflow.",
                "Allow once",
                "Run now. Ask again next time.",
                "Remember here",
                "Same workflow version, settings and folder only.",
            ] {
                assert!(decision.contains(text), "{text}: {consent}");
            }
            let details = pane_text(&consent, "Access and models");
            assert!(
                details.contains("Source") && details.contains("read data/0"),
                "{consent}"
            );
            for _ in 0..8 {
                press(&mut app, PageDown);
            }
            let paged = render(&mut app, width, height);
            assert!(paged.contains("read data/24"), "{paged}");
            assert_eq!(pane_text(&paged, "Project access"), decision);
            press(&mut app, Enter);
            let InteractionResponse::UserInput { value, .. } = rx.try_recv().unwrap() else {
                panic!()
            };
            assert_eq!(value, json!("cancel"));
        }
    }
}

#[test]
fn consent_keeps_the_warning_and_every_choice_visible_at_any_size() {
    let (_tmp, mut app) = fixture();
    app.run_dir = "/work/app".into();
    let mut access = access(&app, &["This is your home folder."]);
    access.source = "/work/wf/first".into();
    let tx = go_launching(&mut app, false);
    let _rx = ask(&tx, access);
    app.tick();
    for width in (44..=160).step_by(4) {
        for height in 14..=46 {
            let screen = render(&mut app, width, height);
            let decision = pane_text(&screen, "Project access");
            for text in [
                "Run first in this folder?",
                "/work/app",
                "/work/wf/first",
                "This is your home folder.",
                "› Cancel",
                "Allow once",
                "Remember here",
            ] {
                assert!(
                    decision.contains(text),
                    "{text} at {width}x{height}: {screen}"
                );
            }
            if width >= 76 {
                for text in [
                    "Do not start the workflow.",
                    "Run now. Ask again next time.",
                    "Same workflow version, settings and folder only.",
                ] {
                    assert!(
                        decision.contains(text),
                        "{text} at {width}x{height}: {screen}"
                    );
                }
            }
            assert!(
                screen.contains("read data/0") || screen.contains("PgUp/PgDn"),
                "{width}x{height}: {screen}"
            );
        }
    }
}

#[test]
fn a_validation_error_shows_in_activity_while_the_form_stays() {
    let (tmp, mut app) = fixture();
    let manifest = tmp.path().join("manifest.yaml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(
        &manifest,
        text.replace(
            "note: { type: string }",
            "note: { type: string, required: true }",
        ),
    )
    .unwrap();
    app.reload().unwrap();
    press(&mut app, Enter);
    press(&mut app, Tab);
    press(&mut app, Tab);
    let before = pane_rect(&render(&mut app, 120, 30), "Run first");
    let error = app.dispatch(keymap::Action::Accept).err().unwrap();
    app.report_error(error.to_string());
    assert!(app.live.is_none() && app.inputs.editing());
    for (width, height) in SIZES {
        let screen = render(&mut app, width, height);
        let form = pane_rect(&screen, "Run first");
        let access = pane_rect(&screen, "Access and models");
        let activity = pane_rect(&screen, "Activity");
        if width == 120 {
            assert_eq!(form, before);
        }
        assert_eq!(
            (activity.0, activity.1, activity.2),
            (access.0, access.3 + 1, access.2),
            "{screen}"
        );
        assert!(
            pane_text(&screen, "Activity").contains("note is required"),
            "{screen}"
        );
        assert!(pane_text(&screen, "Run first").contains("› Run in"));
    }
}

#[test]
fn evolve_and_retry_forms_take_the_lead_pane_beside_the_graph() {
    for retry in [false, true] {
        let (tmp, mut app) = fixture();
        let project = tempfile::tempdir().unwrap();
        assert!(sidebar(&mut app));
        let title = if retry {
            let run = super::project::authoring_run(tmp.path(), project.path());
            app.apply_history_choice(run, 1).unwrap();
            "Retry authoring"
        } else {
            press(&mut app, Char('+'));
            "Create or evolve workflow"
        };
        assert_eq!(app.screen(), Screen::Launch);
        for (width, height) in SIZES {
            let screen = render(&mut app, width, height);
            let title = screen
                .lines()
                .nth(1)
                .and_then(|line| line.strip_prefix("╭ "))
                .and_then(|line| line.split_once(" ─"))
                .map(|(shown, _)| shown)
                .filter(|shown| shown.starts_with(title))
                .unwrap_or_else(|| panic!("{title} missing\n{screen}"));
            let form = pane_rect(&screen, title);
            let graph = pane_rect(&screen, "Graph · Steps");
            if width == 80 {
                assert_eq!((graph.0, graph.1), (0, form.3 + 1), "{screen}");
            } else {
                assert_eq!((graph.0, graph.1), (form.2 + 1, form.1), "{screen}");
            }
            assert_eq!(graph.2, usize::from(width) - 1, "{screen}");
            let fields = pane_text(&screen, title);
            for text in ["Task", "Existing workflow", "Provider", "Roles", "Run in"] {
                assert!(fields.contains(text), "{text}: {screen}");
            }
            assert!(
                !screen.contains("Workspaces") && !screen.contains("Access and models"),
                "{screen}"
            );
        }
        press(&mut app, Esc);
        assert_eq!(app.screen(), Screen::Home);
        assert!(sidebar(&mut app));
    }
}

#[test]
fn resize_keys_are_offered_only_beside_activity() {
    let offered = |app: &mut App| {
        press(app, Char('?'));
        let Some(modals::Menu::Commands(entries)) = app.picker().map(|picker| &picker.menu) else {
            panic!("palette did not open")
        };
        let keys: Vec<_> = entries
            .iter()
            .map(|entry| entry.shortcut.clone())
            .filter(|key| key == "[" || key == "]")
            .collect();
        press(app, Esc);
        keys
    };
    let activity = |app: &mut App| pane_rect(&render(app, 120, 30), "Activity").0;

    let (_tmp, mut app) = fixture();
    assert!(offered(&mut app).is_empty());
    press(&mut app, Char('['));
    let tx = go_live(&mut app);
    assert_eq!(offered(&mut app), ["[", "]"]);
    let before = activity(&mut app);
    press(&mut app, Char(']'));
    assert!(activity(&mut app) < before);
    press(&mut app, Char('['));
    assert_eq!(activity(&mut app), before);
    tx.send(Update::Event(output("Report ready"))).unwrap();
    finish(&mut app, &tx, lazyhand_runtime::RunStatus::Ok);
    assert_eq!(offered(&mut app), ["[", "]"]);
    app.select(0);
    assert!(offered(&mut app).is_empty());
}

#[test]
fn enter_starts_from_run_in_and_breaks_lines_everywhere_else() {
    let (_tmp, mut app) = fixture();
    press(&mut app, Enter);
    press(&mut app, Enter);
    assert_eq!(app.inputs.editor().unwrap().as_str(), "\n");
    let footer = |app: &mut App| render(app, 120, 30).lines().last().unwrap().to_owned();
    assert!(footer(&mut app).contains("Enter  newline"));
    app.paste("one\r\ntwo");
    assert_eq!(app.inputs.editor().unwrap().as_str(), "\none\ntwo");

    press(&mut app, BackTab);
    assert!(app.inputs.on_run_in());
    assert!(footer(&mut app).contains("Enter/Ctrl+S  run"));
    let before = app.inputs.run_dir_text().unwrap().to_owned();
    app.paste("/missing\r\n");
    assert_eq!(
        app.inputs.run_dir_text().unwrap(),
        format!("{before}/missing")
    );
    let action = keymap::resolve(&app, KeyEvent::new(Enter, KeyModifiers::NONE)).unwrap();
    assert_eq!(action, keymap::Action::Accept);
    let error = app.dispatch(action).err().unwrap().to_string();
    assert!(error.contains("cannot run in"), "{error}");
}

#[test]
fn launching_ends_with_the_first_sign_of_the_run() {
    use lazyhand_runtime::{ConsentError, RunStatus};
    let (_tmp, mut app) = fixture();
    let tx = go_launching(&mut app, false);
    app.tick();
    assert_eq!(app.screen(), Screen::Launch);
    let rx = ask(&tx, access(&app, &[]));
    app.tick();
    press(&mut app, Down);
    press(&mut app, Enter);
    drop(rx);
    tx.send(Update::Cancel("other".into())).unwrap();
    app.tick();
    assert!(app.prompt().is_none());
    assert_eq!(app.screen(), Screen::Launch);
    tx.send(Update::Event(output("Started"))).unwrap();
    app.tick();
    assert_eq!(app.screen(), Screen::Run);
    finish(&mut app, &tx, RunStatus::Ok);

    app.select(0);
    let tx = go_launching(&mut app, false);
    tx.send(Update::Event(output("Remembered"))).unwrap();
    app.tick();
    assert_eq!(app.screen(), Screen::Run);

    app.select(0);
    let tx = go_launching(&mut app, false);
    tx.send(Update::Done(Err(anyhow::anyhow!("no provider"))))
        .unwrap();
    app.tick();
    assert_eq!(app.screen(), Screen::Run);
    assert!(render(&mut app, 120, 30).contains("no provider"));

    app.select(0);
    drop(go_launching(&mut app, false));
    app.tick();
    assert!(app.live.is_none());
    assert_eq!(app.screen(), Screen::Run);

    app.select(0);
    let tx = go_launching(&mut app, false);
    app.dispatch(keymap::Action::Interrupt).unwrap();
    let screen = render(&mut app, 120, 30);
    assert!(
        pane_text(&screen, "Run first").contains("Cancelling"),
        "{screen}"
    );
    tx.send(Update::Done(Err(ConsentError::Cancelled.into())))
        .unwrap();
    app.tick();
    assert_eq!(app.screen(), Screen::Home);

    let _tx = go_live(&mut app);
    assert_eq!(app.screen(), Screen::Run);
}

#[tokio::test]
async fn a_restricted_run_stays_on_launch_until_access_is_answered() {
    let (tmp, mut app) = fixture();
    std::fs::write(tmp.path().join("data.txt"), "data").unwrap();
    let target = tempfile::tempdir().unwrap();
    app.run_dir = target.path().canonicalize().unwrap();
    app.run_dir_explicit = true;
    app.sync_run_target();
    assert!(app.run_restricted);
    let run = saved_run(&tmp, &app);
    app.apply_history_choice(run.clone(), 0).unwrap();
    assert!(app.view.replay);
    app.apply_history_choice(run, 1).unwrap();
    assert!(app.live.is_some());
    assert!(!app.view.replay);
    assert!(!render(&mut app, 120, 30).contains("REPLAY"));
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while app.prompt().is_none() {
        assert!(std::time::Instant::now() < deadline);
        assert_eq!(app.screen(), Screen::Launch);
        tokio::time::sleep(Duration::from_millis(2)).await;
        app.tick();
    }
    let consent = render(&mut app, 120, 30);
    assert!(
        pane_text(&consent, "Project access").contains("› Cancel"),
        "{consent}"
    );
    press(&mut app, Down);
    press(&mut app, Enter);
    while app.live.is_some() {
        assert!(std::time::Instant::now() < deadline);
        assert_eq!(app.screen() == Screen::Run, app.activity.has_run());
        tokio::time::sleep(Duration::from_millis(2)).await;
        app.tick();
    }
    assert_eq!(app.screen(), Screen::Run);
}
