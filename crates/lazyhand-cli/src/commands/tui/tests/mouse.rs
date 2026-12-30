use KeyCode::*;
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

use super::{
    layout::Focus,
    screens::{
        SIZES, access, ask, finish, go_launching, go_live, output, pane_rect, run_to_the_end,
    },
    *,
};
use crate::commands::tui::mouse::{self as input, Target};

type Cell = (u16, u16);

const SIZE: (u16, u16) = (120, 30);

fn mouse(app: &mut App, kind: MouseEventKind, (column, row): Cell) {
    let event = MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    input::handle(app, event).unwrap();
}

fn show(app: &mut App) -> String {
    render(app, SIZE.0, SIZE.1)
}

fn click(app: &mut App, at: Cell) {
    mouse(app, MouseEventKind::Down(MouseButton::Left), at);
    mouse(app, MouseEventKind::Up(MouseButton::Left), at);
}

fn wheel(app: &mut App, at: Cell, down: bool) {
    let kind = if down {
        MouseEventKind::ScrollDown
    } else {
        MouseEventKind::ScrollUp
    };
    mouse(app, kind, at);
}

fn drag(app: &mut App, from: Cell, to: Cell) {
    mouse(app, MouseEventKind::Down(MouseButton::Left), from);
    mouse(app, MouseEventKind::Drag(MouseButton::Left), to);
    mouse(app, MouseEventKind::Up(MouseButton::Left), to);
}

fn find(screen: &str, pane: &str, text: &str) -> Cell {
    let (left, top, right, bottom) = pane_rect(screen, pane);
    let wanted: Vec<char> = text.chars().collect();
    screen
        .lines()
        .enumerate()
        .take(bottom + 1)
        .skip(top)
        .find_map(|(y, line)| {
            let row: Vec<char> = line.chars().skip(left).take(right - left + 1).collect();
            let x = row.windows(wanted.len()).position(|part| part == wanted)?;
            Some(((left + x) as u16, y as u16))
        })
        .unwrap_or_else(|| panic!("{text} missing in {pane}\n{screen}"))
}

fn click_text(app: &mut App, pane: &str, text: &str) {
    let screen = show(app);
    click(app, find(&screen, pane, text));
}

fn center(app: &App, target: Target) -> Cell {
    let (area, _) = app
        .mouse
        .hits
        .entries()
        .iter()
        .find(|(_, found)| *found == target)
        .unwrap_or_else(|| panic!("{target:?} is not on screen"));
    (area.x + area.width / 2, area.y + area.height / 2)
}

fn steps(tmp: &TempDir, app: &mut App, count: usize) {
    let steps: String = (0..count)
        .map(|i| format!("  step(\"work-{i:02}\", function() end)\n"))
        .collect();
    std::fs::write(
        tmp.path().join("workflow.lua"),
        format!("function workflow.main()\n{steps}end"),
    )
    .unwrap();
    app.reload().unwrap();
}

fn approval() -> InteractionPayload {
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
        allow_persist: true,
    }
}

fn click_everywhere(app: &mut App, (width, height): (u16, u16)) {
    for row in 0..height {
        for column in 0..width {
            click(app, (column, row));
        }
    }
}

#[test]
fn wheel_scrolls_the_pane_under_the_pointer_and_leaves_focus_alone() {
    let (tmp, mut app) = fixture();
    steps(&tmp, &mut app, 40);
    let _tx = go_live(&mut app);
    for n in 0..60 {
        app.activity.report(
            lazyhand_telemetry::ActivityLevel::Pass,
            format!("line {n:02}"),
            None,
        );
    }
    app.view.focus = Focus::Graph;
    let screen = show(&mut app);
    assert!(
        pane_text(&screen, "Activity").contains("line 59"),
        "{screen}"
    );
    let over = find(&screen, "Activity", "line 50");
    wheel(&mut app, over, false);
    let up = show(&mut app);
    let activity = pane_text(&up, "Activity");
    assert!(
        activity.contains("line 56") && !activity.contains("line 57"),
        "{up}"
    );
    wheel(&mut app, over, true);
    assert!(pane_text(&show(&mut app), "Activity").contains("line 59"));
    assert_eq!(app.view.focus, Focus::Graph);

    app.view.focus = Focus::Activity;
    for title in ["Graph · Steps · Canvas", "Graph · Steps ▾"] {
        let graph = |app: &mut App| pane_text(&show(app), title);
        let before = graph(&mut app);
        let over = center(&app, Target::Pane(Focus::Graph));
        wheel(&mut app, over, true);
        assert_ne!(graph(&mut app), before);
        wheel(&mut app, over, false);
        assert_eq!(graph(&mut app), before);
        assert_eq!(app.view.focus, Focus::Activity);
        app.graph.toggle_canvas();
    }
}

#[test]
fn wheel_moves_the_sidebar_and_scrolls_the_preview_beside_the_form() {
    let (_tmp, mut app) = fixture();
    let over = find(&show(&mut app), "Workspaces", "first");
    for (down, name) in [(true, "second"), (false, "first")] {
        wheel(&mut app, over, down);
        assert_eq!(app.catalog().selected().unwrap().name, name);
        show(&mut app);
    }

    let preview = (0..48)
        .map(|n| ("Granted", format!("permission-{n}")))
        .collect();
    app.inputs = panes::Inputs::local(
        app.pkg.as_ref().unwrap(),
        Some("/work/demo".into()),
        preview,
    );
    press(&mut app, Enter);
    let before = show(&mut app);
    let over = find(&before, "Access and models", "Access");
    wheel(&mut app, over, true);
    let after = show(&mut app);
    let access = pane_text(&after, "Access and models");
    assert!(
        pane_text(&before, "Access and models").contains("permission-0"),
        "{before}"
    );
    assert!(
        !access.contains("permission-0") && access.contains("permission-3"),
        "{after}"
    );
    assert_eq!(
        pane_text(&before, "Run first"),
        pane_text(&after, "Run first")
    );
}

#[test]
fn clicking_a_pane_focuses_it() {
    let (_tmp, mut app) = fixture();
    for target in [Focus::Graph, Focus::Activity, Focus::Browse] {
        let screen = show(&mut app);
        let at = match target {
            Focus::Graph => find(&screen, "Graph · Steps · Canvas", "Graph"),
            Focus::Activity => find(&screen, "first", "first"),
            Focus::Browse => find(&screen, "Workspaces", "Workspaces"),
        };
        click(&mut app, at);
        assert_eq!(app.view.focus, target);
    }
    show(&mut app);
    for at in [(2, 0), (2, SIZE.1 - 1)] {
        click(&mut app, at);
        assert_eq!(app.view.focus, Focus::Browse);
        assert!(app.overlay.is_none() && !app.inputs.editing());
    }
    let at = find(&show(&mut app), "Graph · Steps · Canvas", "Graph");
    for button in [MouseButton::Right, MouseButton::Middle] {
        mouse(&mut app, MouseEventKind::Down(button), at);
        mouse(&mut app, MouseEventKind::Up(button), at);
    }
    assert_eq!(app.view.focus, Focus::Browse);
}

#[test]
fn clicking_a_workflow_selects_it_then_opens_its_form() {
    let (_tmp, mut app) = fixture();
    click_text(&mut app, "Workspaces", "second");
    assert_eq!(app.catalog().selected().unwrap().name, "second");
    assert!(!app.inputs.editing());
    click_text(&mut app, "Workspaces", "second");
    assert!(app.inputs.editing());
    press(&mut app, Esc);

    click_text(&mut app, "Workspaces", "▾");
    let folded = pane_text(&show(&mut app), "Workspaces");
    assert!(
        folded.contains('▸') && !folded.contains("first"),
        "{folded}"
    );
    click_text(&mut app, "Workspaces", "▸");
    assert!(pane_text(&show(&mut app), "Workspaces").contains("first"));
}

#[test]
fn a_clicked_workflow_stays_under_the_pointer_in_a_long_list() {
    let (tmp, mut app) = fixture();
    for n in 0..40 {
        let dir = tmp.path().join(format!("workflows/flow-{n:02}"));
        std::fs::create_dir_all(&dir).unwrap();
        let name = format!("name: flow-{n:02}");
        let manifest = std::fs::read_to_string(tmp.path().join("manifest.yaml")).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            manifest.replace("name: first", &name),
        )
        .unwrap();
        std::fs::copy(tmp.path().join("workflow.lua"), dir.join("workflow.lua")).unwrap();
    }
    app.reload().unwrap();
    app.select_flat(35);
    let screen = show(&mut app);
    let chosen = app.catalog().items[25].name.clone();
    let at = find(&screen, "Workspaces", &chosen);
    click(&mut app, at);
    assert_eq!(app.catalog().selected().unwrap().name, chosen);
    assert_eq!(find(&show(&mut app), "Workspaces", &chosen), at);
    click(&mut app, at);
    assert!(app.inputs.editing());
}

#[test]
fn clicking_a_card_action_runs_it() {
    let (_tmp, mut app) = fixture();
    click_text(&mut app, "first", "Evolve");
    assert!(matches!(app.form().unwrap().kind, modals::FormKind::Evolve));
    press(&mut app, Esc);
    click_text(&mut app, "first", "Prepare run");
    assert!(app.inputs.editing());
    press(&mut app, Esc);
    click_text(&mut app, "first", " e  Edit");
    assert!(matches!(app.picker().unwrap().menu, modals::Menu::Edit(_)));
}

#[test]
fn clicking_a_picker_row_highlights_it_then_chooses_it() {
    let (_tmp, mut app) = fixture();
    press(&mut app, Char('w'));
    show(&mut app);
    let second = center(&app, Target::Choice(1));
    click(&mut app, second);
    assert_eq!(app.picker().unwrap().choice, 1);
    show(&mut app);
    click(&mut app, second);
    assert!(app.picker().is_none());
    assert_eq!(app.catalog().selected().unwrap().name, "second");

    press(&mut app, Char('?'));
    show(&mut app);
    let over = center(&app, Target::Modal);
    wheel(&mut app, over, true);
    let before = show(&mut app);
    let last = app
        .mouse
        .hits
        .entries()
        .iter()
        .rev()
        .find_map(|(area, target)| match target {
            Target::Choice(index) => Some(((area.x + 4, area.y), *index)),
            _ => None,
        });
    let (at, index) = last.unwrap();
    click(&mut app, at);
    assert_eq!(app.picker().unwrap().choice, index);
    let after = show(&mut app);
    let row = |screen: &str| screen.lines().nth(at.1.into()).unwrap()[4..].replace('›', " ");
    assert_eq!(row(&before), row(&after));
    press(&mut app, Esc);

    press(&mut app, Char('?'));
    for c in "detailed".chars() {
        press(&mut app, Char(c));
    }
    show(&mut app);
    let row = center(&app, Target::Choice(0));
    click(&mut app, row);
    assert!(app.picker().is_none());
    assert!(show(&mut app).contains("Graph · Detailed"));
}

#[test]
fn clicking_a_form_field_moves_the_cursor_to_it() {
    let (_tmp, mut app) = fixture();
    press(&mut app, Enter);
    click_text(&mut app, "Run first", "Run in");
    assert!(app.inputs.on_run_in());
    for _ in 0..2 {
        click_text(&mut app, "Run first", "pin");
        app.paste("x");
    }
    assert_eq!(app.inputs.editor().unwrap().as_str(), "xx");
    assert!(app.live.is_none());
    press(&mut app, Esc);

    press(&mut app, Char('+'));
    let title = "Create or evolve workflow";
    for (label, field) in [("Roles", 3), ("Provider", 2), ("Provider", 2)] {
        click_text(&mut app, title, label);
        assert_eq!(app.form().unwrap().focus, field);
    }
}

#[test]
fn clicking_an_activity_row_selects_it_then_folds_it() {
    let (_tmp, mut app) = fixture();
    let _tx = go_live(&mut app);
    for name in ["alpha", "beta", "gamma"] {
        let detail = format!("{name} one\n{name} two\n{name} three");
        app.activity.report(
            lazyhand_telemetry::ActivityLevel::Pass,
            name.into(),
            Some(detail),
        );
    }
    app.view.focus = Focus::Graph;
    let shows = |app: &mut App, text: &str| pane_text(&show(app), "Activity").contains(text);
    click_text(&mut app, "Activity", "alpha");
    assert_eq!(app.view.focus, Focus::Activity);
    assert!(shows(&mut app, "› ▸ alpha") && !shows(&mut app, "alpha two"));
    click_text(&mut app, "Activity", "alpha");
    assert!(shows(&mut app, "› ▾ alpha") && shows(&mut app, "alpha two"));

    click_text(&mut app, "Activity", "gamma");
    assert!(shows(&mut app, "› ▸ gamma") && shows(&mut app, "alpha two"));
    click_text(&mut app, "Activity", "alpha three");
    assert!(shows(&mut app, "› ▾ alpha"));
    click_text(&mut app, "Activity", "alpha three");
    assert!(shows(&mut app, "› ▸ alpha") && !shows(&mut app, "alpha two"));
}

#[test]
fn clicking_a_graph_node_selects_it_then_inspects_it() {
    let (tmp, mut app) = fixture();
    steps(&tmp, &mut app, 3);
    for (canvas, title) in [(true, "Graph · Steps · Canvas"), (false, "Graph · Steps ▾")] {
        assert_eq!(show(&mut app).contains("Canvas"), canvas);
        app.view.focus = Focus::Browse;
        click_text(&mut app, title, "Work 02");
        assert_eq!(app.view.focus, Focus::Graph);
        assert!(app.overlay.is_none());
        let buffer = draw(&mut app, SIZE.0, SIZE.1);
        let screen = show(&mut app);
        let at = find(&screen, title, "Work 02");
        assert_eq!(buffer[at].bg, theme::SELECTION, "{screen}");
        click(&mut app, at);
        assert!(matches!(app.overlay, Some(app::Overlay::Node(_))));
        assert!(show(&mut app).contains("workflow.lua:4"));
        press(&mut app, Esc);
        app.graph.toggle_canvas();
    }
    app.graph.toggle_canvas();
    app.graph.toggle_view();
    click_text(&mut app, "Graph · Detailed ▾", "Work 01");
    click_text(&mut app, "Graph · Detailed ▾", "Work 01");
    assert!(show(&mut app).contains("workflow.lua:3"));
}

#[test]
fn dragging_the_canvas_pans_without_opening_a_node() {
    let (tmp, mut app) = fixture();
    steps(&tmp, &mut app, 20);
    app.view.focus = Focus::Graph;
    let title = "Graph · Steps · Canvas";
    let before = show(&mut app);
    let from = find(&before, title, "Work 02");
    drag(&mut app, from, (from.0, from.1 - 4));
    let after = show(&mut app);
    assert_eq!(find(&after, title, "Work 02"), (from.0, from.1 - 4));
    assert!(app.overlay.is_none());
    drag(&mut app, (from.0, from.1 - 4), from);
    assert_eq!(find(&show(&mut app), title, "Work 02"), from);
}

#[test]
fn dragging_the_border_resizes_within_the_limits() {
    let (_tmp, mut app) = fixture();
    run_to_the_end(&mut app);
    for (width, height) in [(120, 30), (80, 30)] {
        let stacked = width == 80;
        let edge = |app: &mut App| {
            let (left, top, ..) = pane_rect(&render(app, width, height), "Activity");
            (left as u16, top as u16)
        };
        let start = edge(&mut app);
        let shifted = |by: i16| match stacked {
            true => (10, start.1.saturating_add_signed(by)),
            false => (start.0.saturating_add_signed(by), 10),
        };
        let place = |cell: Cell| if stacked { cell.1 } else { cell.0 };
        drag(&mut app, shifted(0), shifted(4));
        let moved = edge(&mut app);
        assert!(place(moved).abs_diff(place(shifted(4))) <= 1, "{moved:?}");
        drag(
            &mut app,
            if stacked {
                (10, moved.1)
            } else {
                (moved.0, 10)
            },
            (width - 1, height - 1),
        );
        let end = edge(&mut app);
        for _ in 0..8 {
            app.dispatch(keymap::Action::Resize(-5)).unwrap();
        }
        assert_eq!(edge(&mut app), end);
        app.dispatch(keymap::Action::Resize(15)).unwrap();
    }
}

#[test]
fn consent_clicks_only_move_the_highlight() {
    let choices = [
        ("Cancel", "cancel"),
        ("Allow once", "once"),
        ("Remember here", "remember"),
    ];
    for (width, height) in [SIZES[0], SIZES[1], SIZES[2], (44, 14)] {
        for (index, (label, _)) in choices.iter().enumerate() {
            let (_tmp, mut app) = fixture();
            let tx = go_launching(&mut app, false);
            let mut rx = ask(&tx, access(&app, &[]));
            app.tick();
            let screen = render(&mut app, width, height);
            assert!(pane_text(&screen, "Project access").contains("› Cancel"));
            for _ in 0..3 {
                let screen = render(&mut app, width, height);
                click(&mut app, find(&screen, "Project access", label));
            }
            let screen = render(&mut app, width, height);
            let shown = pane_text(&screen, "Project access");
            assert!(shown.contains(&format!("› {label}")), "{screen}");
            assert!(rx.try_recv().is_err() && app.prompt().is_some());

            let outside = [(0, 0), (width - 1, height - 1)];
            for at in outside {
                click(&mut app, at);
                wheel(&mut app, at, true);
            }
            assert_eq!(
                pane_text(&render(&mut app, width, height), "Project access"),
                shown
            );
            assert!(rx.try_recv().is_err() && app.prompt().is_some());

            let key = if index == 1 { Esc } else { Enter };
            press(&mut app, key);
            match rx.try_recv().unwrap() {
                InteractionResponse::UserInput { status, .. } if index == 1 => {
                    assert_eq!(status, InputStatus::Cancelled);
                }
                InteractionResponse::UserInput { value, .. } => {
                    assert_eq!(value, json!(choices[index].1));
                }
                _ => panic!("unexpected answer"),
            }
        }
    }
}

#[test]
fn no_click_answers_consent_an_approval_or_a_plan() {
    let content = "# One\n\nfirst\n\n# Two\n\nsecond";
    let plan = InteractionPayload::PlanReview {
        title: "Plan".into(),
        summary: None,
        content: content.into(),
        path_hint: None,
    };
    let choice = InteractionPayload::UserInput {
        prompt: "Save the draft?".into(),
        input: InputSpec {
            kind: InputKind::Choice,
            secret: false,
            default: None,
            options: vec!["save".into(), "discard".into()],
            fallback_default: false,
        },
    };
    let confirm = InteractionPayload::UserInput {
        prompt: "Write the files?".into(),
        input: InputSpec {
            kind: InputKind::Confirm,
            secret: false,
            default: Some(json!(true)),
            options: vec![],
            fallback_default: false,
        },
    };
    for payload in [approval(), plan, choice, confirm] {
        for size in SIZES {
            let (_tmp, mut app) = fixture();
            let _tx = go_live(&mut app);
            let mut rx = prompt(&mut app, payload.clone());
            render(&mut app, size.0, size.1);
            click_everywhere(&mut app, size);
            render(&mut app, size.0, size.1);
            click_everywhere(&mut app, size);
            assert!(rx.try_recv().is_err() && app.prompt().is_some());
            assert_eq!(app.view.focus, Focus::Browse);
        }
    }
    for size in SIZES {
        let (_tmp, mut app) = fixture();
        let tx = go_launching(&mut app, false);
        let mut rx = ask(&tx, access(&app, &["This is your home folder."]));
        app.tick();
        for _ in 0..2 {
            render(&mut app, size.0, size.1);
            click_everywhere(&mut app, size);
        }
        assert!(rx.try_recv().is_err() && app.prompt().is_some());
    }
}

#[test]
fn clicking_the_plan_moves_the_cursor_and_the_wheel_scrolls_it() {
    let (_tmp, mut app) = fixture();
    let body: String = (0..60).map(|n| format!("item {n:02}\n")).collect();
    let mut rx = prompt(
        &mut app,
        InteractionPayload::PlanReview {
            title: "Factory".into(),
            summary: None,
            content: format!("# Goal\n{body}# Risks\nlast words"),
            path_hint: None,
        },
    );
    let title = "Review plan · Factory";
    let screen = render(&mut app, 160, 30);
    click(&mut app, find(&screen, title, "item 07"));
    assert!(render(&mut app, 160, 30).contains("› item 07"));
    let screen = render(&mut app, 160, 30);
    click(&mut app, find(&screen, "Sections · Tab", "Risks"));
    let jumped = render(&mut app, 160, 30);
    assert!(jumped.contains("Line 62 / 63"), "{jumped}");
    let over = find(&jumped, title, "last words");
    wheel(&mut app, over, false);
    assert!(render(&mut app, 160, 30).contains("Line 59 / 63"));
    assert!(rx.try_recv().is_err());
}

#[test]
fn clicks_and_wheel_outside_a_modal_reach_nothing() {
    let (_tmp, mut app) = fixture();
    for key in [Char('w'), Char('?')] {
        press(&mut app, key);
        let before = show(&mut app);
        let modal = app.mouse.hits.entries()[0].0;
        for row in 0..modal.y {
            for column in 0..SIZE.0 {
                click(&mut app, (column, row));
                wheel(&mut app, (column, row), true);
            }
        }
        assert!(app.picker().is_some());
        assert_eq!(app.flat_index(), 0);
        assert_eq!(app.view.focus, Focus::Browse);
        assert_eq!(show(&mut app), before);
        press(&mut app, Esc);
    }
}

#[test]
fn m_and_the_palette_switch_the_mouse_off_and_on() {
    let (_tmp, mut app) = fixture();
    assert!(app.mouse.on);
    press(&mut app, Char('m'));
    assert!(!app.mouse.on);
    let screen = show(&mut app);
    assert!(
        screen.contains("Mouse off. Select text with the terminal as usual."),
        "{screen}"
    );
    let at = find(&screen, "Workspaces", "second");
    click(&mut app, at);
    wheel(&mut app, at, true);
    assert_eq!(app.flat_index(), 0);

    press(&mut app, Char('?'));
    for c in "turn mouse on".chars() {
        press(&mut app, Char(c));
    }
    assert!(!app.mouse.on);
    press(&mut app, Enter);
    assert!(app.mouse.on);
    let screen = show(&mut app);
    assert!(
        screen.contains("Mouse on. Hold Shift and drag to select text."),
        "{screen}"
    );

    press(&mut app, Enter);
    press(&mut app, Char('m'));
    assert!(app.mouse.on);
    assert_eq!(app.inputs.editor().unwrap().as_str(), "m");
    press(&mut app, Esc);

    let mut rx = prompt(&mut app, approval());
    press(&mut app, Char('m'));
    assert!(app.mouse.on);
    let InteractionResponse::Approval { persist, .. } = rx.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(persist, Some(PersistTarget::Manifest));

    let _tx = go_live(&mut app);
    press(&mut app, Char('m'));
    assert!(!app.mouse.on);
}

#[tokio::test]
async fn every_cell_on_every_screen_can_be_clicked() {
    for size in SIZES {
        for screen in ["home", "launch", "consent", "live", "finished"] {
            let (_tmp, mut app) = fixture();
            let mut tx = None;
            let mut rx = None;
            match screen {
                "launch" => press(&mut app, Enter),
                "consent" => {
                    let updates = go_launching(&mut app, false);
                    rx = Some(ask(&updates, access(&app, &[])));
                    app.tick();
                    tx = Some(updates);
                }
                "live" | "finished" => {
                    let updates = go_live(&mut app);
                    updates
                        .send(session::Update::Event(output("Report ready")))
                        .unwrap();
                    app.tick();
                    if screen == "finished" {
                        finish(&mut app, &updates, lazyhand_runtime::RunStatus::Ok);
                    }
                    tx = Some(updates);
                }
                _ => {}
            }
            for row in 0..size.1 {
                render(&mut app, size.0, size.1);
                let entries = app.mouse.hits.entries();
                assert!(!entries.is_empty(), "{screen}");
                for (area, target) in entries {
                    assert!(
                        area.right() <= size.0 && area.y >= 1 && area.bottom() < size.1,
                        "{target:?} at {area:?} on {screen}"
                    );
                }
                for column in 0..size.0 {
                    click(&mut app, (column, row));
                    if matches!(screen, "home" | "live" | "finished") {
                        app.overlay = None;
                        app.loading = None;
                        app.inputs.blur();
                    }
                }
            }
            if let Some(rx) = &mut rx {
                assert!(rx.try_recv().is_err());
            }
            drop(tx);
        }
    }
}
