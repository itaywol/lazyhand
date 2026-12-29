use crossterm::event::KeyCode::*;
use lazyhand_runtime::RunStatus;
use ratatui::style::{Color, Modifier};

use super::{screens::*, session::Update, theme::*, *};

const LONG_PATH: &str = "/srv/projects/customer-support/automation/issue-triage-and-reply-drafting";

fn first_line(app: &mut App, width: u16) -> String {
    render(app, width, 30).lines().next().unwrap().to_owned()
}

fn footer(app: &mut App, width: u16, height: u16) -> Vec<String> {
    let screen = render(app, width, height);
    let mut rows: Vec<_> = screen
        .lines()
        .rev()
        .take_while(|line| !line.starts_with('╰'))
        .map(str::to_owned)
        .collect();
    rows.reverse();
    rows
}

fn stage(app: &mut App) -> String {
    let buffer = draw(app, 160, 30);
    (0..160)
        .map(|x| &buffer[(x, 0)])
        .filter(|cell| cell.fg == ACCENT && cell.bg == SURFACE)
        .map(|cell| cell.symbol())
        .collect()
}

fn run_in(app: &mut App, path: &str) {
    app.run_dir = path.into();
    app.run_dir_explicit = true;
    app.sync_run_target();
}

#[test]
fn header_fills_the_bar_and_keeps_the_path_clear_of_the_status() {
    for state in ["Ready", "Checking access", "! Project access", "Running"] {
        let (_tmp, mut app) = fixture();
        run_in(&mut app, LONG_PATH);
        let tx = match state {
            "Ready" => None,
            "Running" => Some(go_live(&mut app)),
            _ => Some(go_launching(&mut app, false)),
        };
        let _reply = (state == "! Project access").then(|| {
            let reply = ask(tx.as_ref().unwrap(), access(&app, &[]));
            app.tick();
            reply
        });
        for width in 44..=160 {
            let buffer = draw(&mut app, width, 30);
            let bar: Vec<_> = (0..width).map(|x| &buffer[(x, 0)]).collect();
            assert!(bar.iter().all(|cell| cell.bg != Color::Reset), "{width}");
            let pill = bar.iter().rposition(|cell| cell.bg == SURFACE).unwrap() + 1;
            let text = |cells: &[&ratatui::buffer::Cell]| -> String {
                cells.iter().map(|cell| cell.symbol()).collect()
            };
            let (left, status) = (text(&bar[..pill]), text(&bar[pill..]));
            assert!(
                status.contains(state) && status.starts_with(' ') && status.ends_with(' '),
                "{width}: {left}{status}"
            );
            assert!(left.ends_with(' ') && left.contains(" first "), "{left}");
            if left.contains(['/', '…']) && left.contains("drafting") {
                assert!(left.trim_end().ends_with("drafting"), "{left}");
            } else {
                assert!(!left.contains('…'), "{left}");
            }
        }
    }
}

#[test]
fn header_drops_the_trail_then_the_path_then_the_workspace() {
    let (_tmp, mut app) = fixture();
    run_in(&mut app, LONG_PATH);
    let workspace = format!("{} / ", app.catalog().alias);
    let parts = [
        "Workflows · Launch · Run",
        LONG_PATH,
        "drafting",
        &workspace,
        " lazyhand ",
    ];
    let narrowest = parts.map(|part| {
        let shown: Vec<_> = (16..=200)
            .filter(|width| first_line(&mut app, *width).contains(part))
            .collect();
        assert_eq!(shown.last(), Some(&200), "{part}");
        assert!(shown.windows(2).all(|w| w[1] == w[0] + 1), "{part}");
        shown[0]
    });
    assert!(narrowest.windows(2).all(|w| w[0] > w[1]), "{narrowest:?}");
    let least = first_line(&mut app, 16);
    assert!(
        least.starts_with(" first ") && least.ends_with("  Ready "),
        "{least}"
    );
}

#[test]
fn trail_marks_the_stage_the_user_is_in() {
    let (tmp, mut app) = fixture();
    assert_eq!(stage(&mut app), "Workflows");
    press(&mut app, Enter);
    assert_eq!(stage(&mut app), "Launch");
    app.inputs.blur();
    let tx = go_launching(&mut app, false);
    assert_eq!(stage(&mut app), "Launch");
    let _reply = ask(&tx, access(&app, &[]));
    app.tick();
    assert_eq!(stage(&mut app), "Launch");

    let (_tmp, mut live) = fixture();
    let tx = go_live(&mut live);
    assert_eq!(stage(&mut live), "Run");
    finish(&mut live, &tx, RunStatus::Ok);
    live.select(0);
    assert_eq!(stage(&mut live), "Workflows");
    run_to_the_end(&mut live);
    assert_eq!(stage(&mut live), "Run");
    live.select(0);
    live.view.replay = true;
    assert_eq!(stage(&mut live), "Run");

    let (_other, mut checked) = fixture();
    check_passes(&mut checked);
    assert_eq!(checked.screen(), layout::Screen::Run);
    assert_eq!(stage(&mut checked), "Workflows");

    std::fs::write(tmp.path().join("manifest.yaml"), "name: [").unwrap();
    app.overlay = None;
    app.live = None;
    app.select(0);
    assert_eq!(app.screen(), layout::Screen::Run);
    assert_eq!(stage(&mut app), "Workflows");
}

#[test]
fn footer_keeps_commands_on_the_right_and_stays_on_one_line() {
    for (width, height) in SIZES {
        let one_line = |app: &mut App| {
            let rows = footer(app, width, height);
            assert_eq!(rows.len(), 1, "{width}: {rows:?}");
            rows[0].clone()
        };
        let commands = |app: &mut App| {
            let row = one_line(app);
            assert!(row.ends_with("  Ctrl+P  commands "), "{width}: {row}");
            row
        };
        let (_tmp, mut app) = fixture();
        assert!(commands(&mut app).contains("Enter  prepare run"));
        press(&mut app, Tab);
        commands(&mut app);
        press(&mut app, Esc);
        press(&mut app, Enter);
        let form = one_line(&mut app);
        assert!(
            form.contains("Ctrl+S  next") && form.contains("Esc  back"),
            "{form}"
        );
        press(&mut app, Esc);
        press(&mut app, Char('+'));
        assert!(one_line(&mut app).contains("Tab  next field"));
        press(&mut app, Tab);
        assert!(one_line(&mut app).contains("next option"));
        press(&mut app, Esc);

        let tx = go_live(&mut app);
        assert!(commands(&mut app).contains("^C  cancel run"));
        tx.send(Update::Event(output("Report ready"))).unwrap();
        finish(&mut app, &tx, RunStatus::Ok);
        assert!(commands(&mut app).contains("Esc  browse"));
    }
}

#[test]
fn launching_gap_says_access_is_checked_and_offers_no_pane_focus() {
    for (width, height) in SIZES {
        let (_tmp, mut app) = fixture();
        let tx = go_launching(&mut app, false);
        let waiting = render(&mut app, width, height);
        let header = waiting.lines().next().unwrap();
        assert!(header.ends_with(" Checking access "), "{header}");
        let keys = footer(&mut app, width, height).concat();
        assert!(
            keys.contains("^C  cancel run") && keys.ends_with("Ctrl+P  commands "),
            "{keys}"
        );
        assert!(!keys.contains("focus pane"), "{keys}");

        tx.send(Update::Event(output("Started"))).unwrap();
        app.tick();
        let header = first_line(&mut app, width);
        assert!(
            header.contains(" Running  ") && !header.contains("Checking"),
            "{header}"
        );
        if width > 80 {
            let keys = footer(&mut app, width, height).concat();
            assert!(keys.contains("Tab  focus pane"), "{keys}");
        }
    }
}

#[test]
fn selection_spans_the_pane_and_only_the_focused_panel_is_accented() {
    let spans = |app: &mut App, title: &str| {
        let screen = render(app, 120, 30);
        let (left, top, right, bottom) = pane_rect(&screen, title);
        let buffer = draw(app, 120, 30);
        let chosen = |x: usize, y: usize| buffer[(x as u16, y as u16)].bg == SELECTION;
        let rows: Vec<_> = (top + 1..bottom).filter(|y| chosen(left + 1, *y)).collect();
        assert_eq!(rows.len(), 1, "{title}: {screen}");
        assert!(
            (left + 1..right).all(|x| chosen(x, rows[0])),
            "{title}: {screen}"
        );
        assert!(
            !chosen(left, rows[0]) && !chosen(right, rows[0]),
            "{screen}"
        );
    };
    let (_tmp, mut app) = fixture();
    spans(&mut app, "Workspaces");
    press(&mut app, Char('?'));
    spans(&mut app, "Commands");
    press(&mut app, Esc);
    press(&mut app, Enter);
    spans(&mut app, "Run first");
    press(&mut app, Esc);
    let tx = go_launching(&mut app, false);
    let _reply = ask(&tx, access(&app, &[]));
    app.tick();
    spans(&mut app, "Project access");

    let (_tmp, mut app) = fixture();
    run_to_the_end(&mut app);
    spans(&mut app, "Activity");
    let screen = render(&mut app, 120, 30);
    let buffer = draw(&mut app, 120, 30);
    for (title, border, text) in [("Activity", ACCENT, ACCENT), ("Graph", BORDER, MUTED)] {
        let (left, top, ..) = pane_rect(&screen, title);
        let (corner, heading) = (
            &buffer[(left as u16, top as u16)],
            &buffer[(left as u16 + 2, top as u16)],
        );
        assert_eq!((corner.fg, heading.fg), (border, text), "{title}");
        assert_eq!(
            heading.modifier.contains(Modifier::BOLD),
            title == "Activity"
        );
    }
}
