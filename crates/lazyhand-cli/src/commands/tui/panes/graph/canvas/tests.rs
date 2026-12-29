use lazyhand_format::{EdgeKind, GraphEdge, GraphNode, GraphView, NodeKind};
use lazyhand_telemetry::{GraphSnapshot, GraphUsage, NodeSnapshot, NodeStatus};
use ratatui::{Terminal, backend::TestBackend};
use serde_json::Map;

use super::super::layout::{Point, Scale, Scene};
use super::paint;

fn node(id: &str, kind: NodeKind, label: &str, status: NodeStatus) -> NodeSnapshot {
    NodeSnapshot {
        node: GraphNode {
            id: id.into(),
            kind,
            label: label.into(),
            file: "workflow.lua".into(),
            line_start: 1,
            line_end: 1,
            meta: Map::new(),
            subgraph: None,
        },
        status,
        started_at_ms: None,
        duration_ms: 0,
        usage: GraphUsage::default(),
        active_detail: None,
        source: None,
        subgraph: None,
    }
}

fn edge(from: &str, to: &str, kind: EdgeKind) -> GraphEdge {
    GraphEdge {
        from: from.into(),
        to: to.into(),
        kind,
    }
}

fn render_scene(
    scene: &Scene,
    width: u16,
    height: u16,
    offset: Point,
    selected: Option<usize>,
) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| {
            let area = frame.area();
            paint(
                frame,
                area,
                scene,
                offset,
                selected,
                '⠋',
                &mut Default::default(),
            );
        })
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .chunks(width.into())
        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn wide_canvas_renders_centered_cards_with_active_progress_and_clean_nested_rails() {
    let mut running = node(
        "s1",
        NodeKind::Step,
        "Analyze codebase",
        NodeStatus::Running,
    );
    running.active_detail = Some("receiving response · 1024 bytes".into());
    let mut sub = node("s2", NodeKind::Subworkflow, "second", NodeStatus::Pending);
    sub.subgraph = Some(Box::new(GraphSnapshot {
        schema: "lazyhand.graph/1",
        workflow: "second".into(),
        version: "1.0.0".into(),
        nodes: vec![
            node("ce", NodeKind::Entry, "Start", NodeStatus::Pending),
            node("cs", NodeKind::Step, "Collect data", NodeStatus::Pending),
            node("cx", NodeKind::Exit, "Finish", NodeStatus::Pending),
        ],
        edges: vec![
            edge("ce", "cs", EdgeKind::Next),
            edge("cs", "cx", EdgeKind::Next),
        ],
        usage: GraphUsage::default(),
    }));
    let g = GraphSnapshot {
        schema: "lazyhand.graph/1",
        workflow: "demo".into(),
        version: "1.0.0".into(),
        nodes: vec![
            node("start", NodeKind::Entry, "Start", NodeStatus::Ok),
            running,
            sub,
            node("end", NodeKind::Exit, "Finish", NodeStatus::Pending),
        ],
        edges: vec![
            edge("start", "s1", EdgeKind::Next),
            edge("s1", "s2", EdgeKind::Next),
            edge("s2", "end", EdgeKind::Next),
        ],
        usage: GraphUsage::default(),
    };

    let scene = Scene::new(&g, GraphView::Steps, false, Scale::Normal, 83, 45);
    let output = render_scene(&scene, 83, 45, Point::default(), Some(1));
    let lines: Vec<&str> = output.lines().collect();
    let first_non_empty = lines
        .iter()
        .position(|line| !line.trim().is_empty())
        .unwrap();
    assert!(
        first_non_empty > 0,
        "expected vertical centering:\n{output}"
    );

    let border_line = lines.iter().find(|line| line.contains("╭─ step")).unwrap();
    let span = border_line.trim().chars().count();
    assert!(span >= 51, "card border too narrow ({span}):\n{output}");

    assert!(
        output.contains("receiving response · 1024 bytes"),
        "{output}"
    );
    assert!(!output.contains("pending"), "{output}");
    assert!(output.contains("┊ │ ○ Collect data"), "{output}");

    let sub_top = lines
        .iter()
        .position(|line| line.contains("╭─ sub"))
        .unwrap();
    let sub_bottom = lines[sub_top..]
        .iter()
        .position(|line| line.contains("╰─"))
        .map(|offset| sub_top + offset)
        .unwrap();
    assert!(
        !lines[sub_bottom].contains('┊'),
        "nested rail overwrote parent border:\n{output}"
    );
    assert!(
        lines[sub_bottom + 1].contains('┊'),
        "expected nested rail right below parent border:\n{output}"
    );

    let clipped = render_scene(&scene, 36, 12, Point { x: 10, y: 6 }, Some(2));
    assert!(!clipped.trim().is_empty(), "{clipped}");
}
