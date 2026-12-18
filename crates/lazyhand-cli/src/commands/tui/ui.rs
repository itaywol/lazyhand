use lazyhand_format::{EdgeKind, NodeKind};
use lazyhand_policy::{InputKind, InteractionPayload};
use lazyhand_telemetry::{GraphSnapshot, NodeStatus};
use ratatui::prelude::*;
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};

use super::{App, Menu, Prompt};

const MINT: Color = Color::Rgb(97, 225, 187);
const AMBER: Color = Color::Rgb(255, 193, 110);
const ROSE: Color = Color::Rgb(255, 126, 137);
const MUTED: Color = Color::Rgb(145, 158, 180);
const RULE: Color = Color::Rgb(78, 95, 119);
const SELECT: Color = Color::Rgb(30, 58, 63);
const SPINNER: [char; 8] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧'];
const MASCOT: &str = "  ╭≋≋≋╮  \n ╭┴───┴╮ \n╭┤ ◡ ◡ ├╮\n╰┤  o ☕╯\n ╰┬───┬╯ \n ╰╯   ╰╯ ";

fn panel(title: impl Into<String>, color: Color) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(color)
        .title(
            format!(" {} ", title.into())
                .fg(if color == RULE { MUTED } else { color })
                .bold(),
        )
}

fn selected(text: String, active: bool) -> Line<'static> {
    if active {
        Line::from(format!(" › {text}")).fg(MINT).bg(SELECT).bold()
    } else {
        Line::from(format!("   {text}"))
    }
}

fn input_text(text: &str, masked: bool, width: u16) -> String {
    let text = if masked {
        "•".repeat(text.chars().count())
    } else {
        text.replace(['\n', '\r'], " ")
    };
    let mut start = text.len();
    for (i, _) in text.char_indices().rev() {
        if Line::from(&text[i..]).width() >= usize::from(width) {
            break;
        }
        start = i;
    }
    text[start..].to_owned()
}

pub(super) fn draw(frame: &mut Frame, app: &App) {
    use Constraint::*;
    let area = frame.area();
    let spin = SPINNER[(app.clock.elapsed().as_millis() / 90) as usize % SPINNER.len()];
    let narrow = area.width < 82;
    let [header, bar, body, hints] =
        Layout::vertical([Length(1), Length(1), Min(0), Length(1)]).areas(area);
    let graph = app.graph.as_ref().map(|g| g.snapshot(app.view));
    let current = app.catalog.selected().ok();
    let name = current.map_or("No harness", |item| &item.name);
    let draft = current.is_some_and(|i| i.draft);
    let mut head = vec![
        " lazyhand ".bold().fg(Color::Black).bg(MINT),
        format!("  {name}").bold(),
    ];
    if draft {
        head.push("  DRAFT".fg(AMBER));
    }
    if app.args.dry_run {
        head.push("  DRY RUN".fg(AMBER));
    }
    if !narrow {
        head.push(
            format!(
                "   {}   ·   v{}",
                app.catalog.root.display(),
                env!("CARGO_PKG_VERSION")
            )
            .fg(MUTED),
        );
    }
    frame.render_widget(Line::from(head), header);
    let status = if app.loading.is_some() {
        format!("{spin} Loading")
    } else if let Some(live) = &app.live {
        let state = match app.prompt.as_deref().map(|p| &p.req.payload) {
            Some(InteractionPayload::Approval { .. }) => "Waiting for approval",
            Some(_) => "Waiting for input",
            None => &app.status,
        };
        format!(
            "{spin} {state}  {:.1}s",
            live.started.elapsed().as_secs_f32()
        )
    } else {
        app.status.clone()
    };
    let usage = graph
        .as_ref()
        .map(|g| {
            let cost = g.usage.cost.map_or("—".into(), |c| format!("${c:.4}"));
            format!("  ·  {} tok  ·  {cost}", g.usage.tokens())
        })
        .unwrap_or_default();
    frame.render_widget(
        Line::from(vec![
            format!(" {status}").fg(if app.prompt.is_some() {
                AMBER
            } else if status.to_lowercase().contains("error") {
                ROSE
            } else {
                MINT
            }),
            usage.fg(MUTED),
            format!("  ·  {}", app.provider).fg(MUTED),
        ]),
        bar,
    );
    let main = if area.width >= 104 && app.catalog.workspace.is_some() {
        let [side, main] = Layout::horizontal([Length(24), Min(0)]).areas(body);
        sidebar(frame, side, app);
        main
    } else {
        body
    };
    if let Some(doc) = &app.doc {
        let title = if doc.review {
            "Draft review"
        } else {
            "Inspector"
        };
        let lines: Vec<_> = doc
            .body
            .lines()
            .map(|line| match line.chars().next() {
                Some('+') => Line::from(line).fg(MINT),
                Some('-') => Line::from(line).fg(ROSE),
                Some('@') => Line::from(line).fg(AMBER),
                _ => Line::from(line),
            })
            .collect();
        scroll_text(frame, main, panel(title, MINT), lines, doc.scroll, false);
    } else {
        let form_height = (app.values.len().clamp(1, 4) as u16 + 2).min(body.height / 2);
        let [content, form] = Layout::vertical([Min(0), Length(form_height)]).areas(main);
        let [feed, flow] = if narrow {
            Layout::vertical([Percentage(40), Percentage(60)]).areas(content)
        } else {
            Layout::horizontal([Percentage(51), Percentage(49)]).areas(content)
        };
        activity(frame, feed, app);
        workflow(frame, flow, app, graph.as_ref(), spin);
        inputs(frame, form, app);
    }
    let hint = match (&app.doc, &app.live, app.field) {
        (Some(d), _, _) if d.review => " ↑↓ scroll   a approve   n discard   Esc back",
        (Some(_), _, _) => " ↑↓ scroll   Esc back",
        (_, Some(_), _) => " ^C cancel   g graph   Space children   ←→ scroll   PgUp feed",
        (_, _, Some(_)) => " Enter next / run   Tab field   Esc navigate",
        _ if draft => " d review draft   n discard   Enter run   w harnesses   ? keys",
        _ if area.width < 104 => " Enter run   w harnesses   g graph   ? keys   q quit",
        _ => {
            " Enter run   ↑↓ switch   g graph   i inspect   h runs   e edit   x actions   ? keys   q quit"
        }
    };
    frame.render_widget(
        if app.notice.is_empty() {
            Line::from(hint).fg(MUTED)
        } else {
            Line::from(format!(" {}", app.notice)).fg(AMBER)
        },
        hints,
    );
    if let Some(prompt) = &app.prompt {
        interaction(frame, prompt);
    } else if let Some(menu) = &app.menu {
        picker(frame, app, menu);
    }
}

fn sidebar(frame: &mut Frame, area: Rect, app: &App) {
    let mut lines = vec![];
    let max = area.height.saturating_sub(2) as usize;
    let start = (app.catalog.index + 1).saturating_sub(max);
    for (i, item) in app.catalog.items.iter().enumerate().skip(start) {
        let label = if item.draft {
            format!("◇ {}", item.name)
        } else {
            item.name.clone()
        };
        let mut line = selected(label, i == app.catalog.index);
        if item.draft {
            line = line.fg(AMBER);
        }
        lines.push(line);
    }
    if lines.len() + 9 < max {
        lines.resize(max - 7, Line::default());
        lines.extend(MASCOT.lines().map(|s| Line::from(s).centered().fg(MUTED)));
    }
    frame.render_widget(Paragraph::new(lines).block(panel("Harnesses", RULE)), area);
}

fn scroll_text(
    frame: &mut Frame,
    area: Rect,
    block: Block,
    lines: Vec<Line>,
    scroll: u16,
    bottom: bool,
) {
    let p = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .block(block);
    let max = p
        .line_count(area.width)
        .saturating_sub(area.height.into())
        .min(u16::MAX as usize) as u16;
    let offset = if bottom {
        max.saturating_sub(scroll)
    } else {
        scroll.min(max)
    };
    frame.render_widget(p.scroll((offset, 0)), area);
}

fn activity(frame: &mut Frame, area: Rect, app: &App) {
    let mut lines = vec![];
    if app.feed.is_empty() {
        if let Some(pkg) = &app.pkg {
            lines.push(Line::from(pkg.manifest.name.as_str()).fg(MINT).bold());
            if let Some(desc) = &pkg.manifest.description {
                lines.push(Line::from(desc.as_str()));
            }
            if area.height >= 9 {
                lines.push(Line::default());
                lines.push(Line::from("Enter  Start a run").fg(MUTED));
                lines.push(Line::from("    i  Inspect permissions").fg(MUTED));
                lines.push(Line::from("    h  Replay a past run").fg(MUTED));
            }
        } else {
            lines.push(Line::from(app.notice.as_str()).fg(AMBER));
        }
    } else {
        for line in &app.feed {
            let color = if line.starts_with('›') {
                MINT
            } else {
                Color::Reset
            };
            lines.extend(line.lines().map(|s| Line::from(s).fg(color)));
        }
    }
    scroll_text(
        frame,
        area,
        panel("Activity", RULE),
        lines,
        app.feed_scroll,
        !app.feed.is_empty(),
    );
}

fn inputs(frame: &mut Frame, area: Rect, app: &App) {
    let Some(pkg) = &app.pkg else { return };
    let mut rows = vec![];
    for (i, ((name, spec), value)) in pkg.manifest.inputs.iter().zip(&app.values).enumerate() {
        let focused = app.field == Some(i);
        let mut text = input_text(
            value,
            spec.sensitive,
            area.width.saturating_sub(name.len() as u16 + 8),
        );
        if focused {
            text.push('▏');
        }
        if value.is_empty() {
            let hint = match &spec.default {
                Some(v) if !spec.sensitive => format!("default: {v}"),
                _ => spec
                    .description
                    .clone()
                    .unwrap_or_else(|| format!("{:?}", spec.param_type)),
            };
            text.push_str(&hint);
        }
        rows.push(selected(
            format!("{name}{}  {text}", if spec.required { "*" } else { "" }),
            focused,
        ));
    }
    if rows.is_empty() {
        rows.push(Line::from("  Enter to run · no inputs").fg(MUTED));
    }
    let offset =
        (app.field.unwrap_or(0) + 1).saturating_sub(area.height.saturating_sub(2) as usize);
    let block = panel("Input", if app.field.is_some() { MINT } else { RULE });
    frame.render_widget(
        Paragraph::new(rows).scroll((offset as u16, 0)).block(block),
        area,
    );
}

fn workflow(frame: &mut Frame, area: Rect, app: &App, graph: Option<&GraphSnapshot>, spin: char) {
    let mut lines = vec![];
    let mut focus = 0;
    if let Some(graph) = graph {
        nodes(graph, &mut lines, &mut focus, 0, app.collapsed, spin);
    }
    let height = area.height.saturating_sub(2) as usize;
    let offset = app
        .graph_scroll
        .map_or_else(|| focus.saturating_sub(height / 2), usize::from)
        .min(lines.len().saturating_sub(height));
    let title = format!(
        "Workflow · {:?} {}",
        app.view,
        if app.collapsed { "▸" } else { "▾" }
    );
    frame.render_widget(
        Paragraph::new(lines)
            .scroll((offset as u16, 0))
            .block(panel(title, RULE)),
        area,
    );
}

fn nodes(
    graph: &GraphSnapshot,
    lines: &mut Vec<Line<'static>>,
    focus: &mut usize,
    depth: usize,
    collapsed: bool,
    spin: char,
) {
    use NodeStatus::*;
    let indent = "  │".repeat(depth);
    let mut group = None;
    for n in &graph.nodes {
        let new_group = n.node.meta.get("group").and_then(|g| g.as_str());
        if new_group.is_some() && group != new_group {
            lines.push(
                Line::from(format!("{indent}  {}", new_group.unwrap_or_default()))
                    .fg(MUTED)
                    .bold(),
            );
            group = new_group;
        }
        let (icon, color) = match n.status {
            Pending => ('○', MUTED),
            Running => (spin, MINT),
            WaitingInput | WaitingApproval => ('?', AMBER),
            Ok => ('✓', MINT),
            Error => ('✗', ROSE),
            Skipped => ('·', RULE),
        };
        if matches!(n.status, Running | WaitingInput | WaitingApproval | Error)
            && n.node.kind != NodeKind::Exit
        {
            *focus = lines.len();
        }
        let branch = match n.node.kind {
            NodeKind::Entry => "╭─",
            NodeKind::Exit => "╰─",
            _ => match graph
                .edges
                .iter()
                .find(|edge| edge.to == n.node.id)
                .map(|e| e.kind)
            {
                Some(EdgeKind::True) => "├─yes─",
                Some(EdgeKind::False) => "├─no─",
                Some(EdgeKind::LoopBody) => "├─↻─",
                Some(EdgeKind::LoopExit) => "├─↳─",
                _ => "├─",
            },
        };
        let mut label = n.node.label.clone();
        if depth > 0 && n.node.kind == NodeKind::Entry {
            label.clone_from(&graph.harness);
        }
        if n.subgraph.is_some() {
            label.push_str(if collapsed { " ▸" } else { " ▾" });
        }
        let mut suffix = match n.status {
            Pending => String::new(),
            Skipped => "  skipped".into(),
            WaitingApproval => "  approval".into(),
            WaitingInput => "  input".into(),
            Running => format!(
                "  {:.1}s",
                (chrono::Utc::now().timestamp_millis() as u64)
                    .saturating_sub(n.started_at_ms.unwrap_or_default()) as f64
                    / 1000.0
            ),
            _ => format!("  {}ms", n.duration_ms),
        };
        if n.usage.tokens() > 0 {
            suffix.push_str(&format!("  {} tok", n.usage.tokens()));
        }
        lines.push(Line::from(vec![
            format!("{indent}{branch}").fg(RULE),
            format!("{icon} ").fg(color),
            label.fg(if n.status == Pending {
                Color::Reset
            } else {
                color
            }),
            suffix.fg(MUTED),
        ]));
        if let Some(detail) = &n.active_detail {
            lines.push(Line::from(format!("{indent}│   ↳ {detail}")).fg(AMBER));
        }
        if !collapsed && let Some(child) = &n.subgraph {
            nodes(child, lines, focus, depth + 1, collapsed, spin);
        }
    }
}

fn popup(frame: &mut Frame, title: &str, rows: Vec<Line>, hint: &str, scroll: u16) {
    let area = frame.area();
    let width = area.width.saturating_sub(2).min(76);
    let body = Paragraph::new(rows).wrap(Wrap { trim: false });
    let count = body.line_count(width.saturating_sub(2));
    let footer = Paragraph::new(hint).wrap(Wrap { trim: false }).fg(AMBER);
    let bottom = footer.line_count(width.saturating_sub(2)) as u16;
    let height = (count + bottom as usize + 3).min(area.height as usize) as u16;
    let rect = Rect::new(
        (area.width - width) / 2,
        (area.height - height) / 2,
        width,
        height,
    );
    let block = panel(title, AMBER);
    let [content, _, hints] = Layout::vertical([
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(bottom),
    ])
    .areas(block.inner(rect));
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    let offset = (scroll as usize).min(count.saturating_sub(content.height.into()));
    frame.render_widget(body.scroll((offset as u16, 0)), content);
    frame.render_widget(footer, hints);
}

fn picker(frame: &mut Frame, app: &App, menu: &Menu) {
    let mut hint = "↑↓ select   Enter choose   Esc back";
    let (title, items): (&str, Vec<String>) = match menu {
        Menu::Harnesses => (
            "Harnesses",
            app.catalog
                .items
                .iter()
                .map(|item| {
                    if item.draft {
                        format!("◇ {}  ·  draft", item.name)
                    } else {
                        item.name.clone()
                    }
                })
                .collect(),
        ),
        Menu::Edit => ("Edit", vec!["harness.lua".into(), "manifest.yaml".into()]),
        Menu::Actions(indices) => (
            "Run another harness on this target",
            indices
                .iter()
                .map(|i| {
                    let item = &app.catalog.items[*i];
                    format!("{}{}", if item.draft { "◇ " } else { "" }, item.name)
                })
                .collect(),
        ),
        Menu::Inputs { runner, names } => (
            &app.catalog.items[*runner].name,
            names.iter().map(|s| format!("Target input: {s}")).collect(),
        ),
        Menu::Runs(runs) => (
            "Replay a run",
            runs.iter().map(|r| r.label.clone()).collect(),
        ),
        Menu::Confirm { promote } => {
            let action = if *promote {
                "Promote this draft and its listed dependencies, replacing existing destinations?"
            } else {
                "Permanently delete this draft and all its files?"
            };
            popup(
                frame,
                "Confirm",
                vec![Line::from(action)],
                "y confirm   n / Esc back",
                0,
            );
            return;
        }
        Menu::Help => {
            hint = "Press any key to return";
            (
                "Keyboard",
                [
                    "↑↓  Switch harness      w  List harnesses",
                    "Enter  Edit inputs / run   Tab  Next field",
                    " g  Steps / detailed  Space  Fold / show children",
                    "←→  Scroll graph       End   Follow activity",
                    "PgUp / PgDn  Scroll feed or review",
                    " i  Inspector          h  Run history",
                    " d  Review draft       n  Discard draft",
                    " r  Reload workspace",
                    " e  Edit source        x  Use another harness",
                    "^C  Cancel / exit      q  Quit",
                ]
                .map(String::from)
                .to_vec(),
            )
        }
    };
    let rows = items
        .into_iter()
        .enumerate()
        .map(|(i, s)| selected(s, !matches!(menu, Menu::Help) && app.choice == i))
        .collect();
    popup(
        frame,
        title,
        rows,
        hint,
        app.choice.saturating_sub(2) as u16,
    );
}

fn interaction(frame: &mut Frame, p: &Prompt) {
    let mut rows = vec![];
    let mut offset = p.scroll;
    let (title, hint) = match &p.req.payload {
        InteractionPayload::Approval {
            request,
            allow_persist,
        } => {
            if let Some(action) = &request.action {
                rows.push(Line::from(action.kind().to_string()).bold());
                rows.push(Line::from(action.target_summary()));
            } else {
                rows.push(Line::from(format!(
                    "{:?}  {}",
                    request.kind, request.details
                )));
            }
            rows.push(Line::from(request.reason.as_str()).fg(MUTED));
            (
                "Waiting for approval",
                if *allow_persist {
                    "[y] once  [a] this run  [o] overrides  [m] manifest  [n] deny"
                } else {
                    "[y] once  [a] this run  [n] deny"
                },
            )
        }
        InteractionPayload::UserInput { prompt, input } => {
            rows.push(Line::from(prompt.as_str()).bold());
            if !input.secret
                && let Some(default) = &input.default
            {
                rows.push(Line::from(format!("Default: {default}")).fg(MUTED));
            }
            let hint = match input.kind {
                InputKind::Text => {
                    rows.push(
                        Line::from(format!(
                            "› {}▏",
                            input_text(
                                &p.text,
                                input.secret,
                                frame.area().width.min(76).saturating_sub(8)
                            )
                        ))
                        .fg(MINT),
                    );
                    "Enter send   Esc cancel"
                }
                InputKind::Confirm => "[y] yes   [n] no   Esc cancel",
                InputKind::Choice => {
                    for (i, s) in input.options.iter().enumerate() {
                        rows.push(selected(
                            if input.secret {
                                format!("Option {}", i + 1)
                            } else {
                                s.clone()
                            },
                            i == p.choice,
                        ));
                    }
                    offset = offset.saturating_add(p.choice.saturating_sub(1) as u16);
                    "↑↓ select   Enter choose   Esc cancel"
                }
            };
            ("Waiting for input", hint)
        }
    };
    popup(frame, title, rows, hint, offset);
}
