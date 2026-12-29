use lazyhand_format::{EdgeKind, GraphEdge, GraphNode, GraphView, NodeKind};
use lazyhand_telemetry::{GraphSnapshot, GraphUsage, NodeSnapshot, NodeStatus};
use serde_json::Map;

use super::{NoteTone, Scale, Scene};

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

fn graph(workflow: &str, nodes: Vec<NodeSnapshot>, edges: Vec<GraphEdge>) -> GraphSnapshot {
    GraphSnapshot {
        schema: "lazyhand.graph/1",
        workflow: workflow.into(),
        version: "1.0.0".into(),
        nodes,
        edges,
        usage: GraphUsage::default(),
    }
}

fn linear_three_step() -> GraphSnapshot {
    graph(
        "demo",
        vec![
            node("start", NodeKind::Entry, "Start", NodeStatus::Ok),
            node(
                "s1",
                NodeKind::Step,
                "Collect repository context",
                NodeStatus::Pending,
            ),
            node(
                "s2",
                NodeKind::Step,
                "Draft implementation plan",
                NodeStatus::Pending,
            ),
            node(
                "s3",
                NodeKind::Step,
                "Run verification checks",
                NodeStatus::Pending,
            ),
            node("end", NodeKind::Exit, "Finish", NodeStatus::Pending),
        ],
        vec![
            edge("start", "s1", EdgeKind::Next),
            edge("s1", "s2", EdgeKind::Next),
            edge("s2", "s3", EdgeKind::Next),
            edge("s3", "end", EdgeKind::Next),
        ],
    )
}

fn branching_loop_graph() -> GraphSnapshot {
    graph(
        "branch",
        vec![
            node("start", NodeKind::Entry, "Start", NodeStatus::Ok),
            node("choose", NodeKind::Step, "Choose path", NodeStatus::Ok),
            node(
                "accept",
                NodeKind::Step,
                "Accept proposal",
                NodeStatus::Pending,
            ),
            node(
                "revise",
                NodeKind::Step,
                "Revise proposal",
                NodeStatus::Pending,
            ),
            node(
                "combine",
                NodeKind::Step,
                "Combine results",
                NodeStatus::Pending,
            ),
            node(
                "retry",
                NodeKind::Step,
                "Retry verification",
                NodeStatus::Pending,
            ),
            node("save", NodeKind::Step, "Save artifact", NodeStatus::Pending),
            node("end", NodeKind::Exit, "Finish", NodeStatus::Pending),
        ],
        vec![
            edge("start", "choose", EdgeKind::Next),
            edge("choose", "accept", EdgeKind::True),
            edge("choose", "revise", EdgeKind::False),
            edge("accept", "combine", EdgeKind::Next),
            edge("revise", "combine", EdgeKind::Next),
            edge("combine", "retry", EdgeKind::LoopBody),
            edge("retry", "combine", EdgeKind::LoopBack),
            edge("retry", "save", EdgeKind::Next),
            edge("combine", "save", EdgeKind::LoopExit),
            edge("save", "end", EdgeKind::Next),
        ],
    )
}

#[test]
fn wide_canvas_expands_cards_and_spacing_across_scales() {
    let g = linear_three_step();
    let compact = Scene::new(&g, GraphView::Steps, false, Scale::Compact, 83, 45);
    let normal = Scene::new(&g, GraphView::Steps, false, Scale::Normal, 83, 45);
    let expanded = Scene::new(&g, GraphView::Steps, false, Scale::Expanded, 83, 45);

    assert!(
        normal.cards[1].width >= 51,
        "normal width {}",
        normal.cards[1].width
    );
    assert!(compact.cards[1].width < normal.cards[1].width);
    assert!(normal.cards[1].width < expanded.cards[1].width);
    assert_eq!(compact.cards[1].height, 1);
    assert!(normal.cards[1].height > compact.cards[1].height);
    assert!(expanded.cards[1].height > normal.cards[1].height);

    assert!(normal.size.x <= 83 && normal.size.y <= 45);
    assert!(expanded.size.x <= 83 && expanded.size.y <= 45);

    let compact_gap = compact.cards[2].top() - compact.cards[1].bottom() - 1;
    let normal_gap = normal.cards[2].top() - normal.cards[1].bottom() - 1;
    assert_eq!(compact_gap, 1);
    assert!(normal_gap >= 2, "normal gap {normal_gap}");
}

#[test]
fn short_and_narrow_canvas_keeps_compact_vertical_spacing_without_overflow() {
    let g = linear_three_step();
    let short = Scene::new(&g, GraphView::Steps, false, Scale::Normal, 83, 12);
    let short_gap = short.cards[2].top() - short.cards[1].bottom() - 1;
    assert_eq!(short_gap, 1);
    assert!(short.cards[1].width >= 55);

    let min_pane = Scene::new(&g, GraphView::Steps, false, Scale::Normal, 48, 10);
    assert!(min_pane.size.x <= 48);
    assert!(min_pane.cards[1].width >= 19);
}

#[test]
fn multi_column_branches_scale_distinctly_without_overlaps_or_lane_collisions() {
    let g = branching_loop_graph();
    let compact = Scene::new(&g, GraphView::Steps, false, Scale::Compact, 108, 43);
    let normal = Scene::new(&g, GraphView::Steps, false, Scale::Normal, 108, 43);
    let expanded = Scene::new(&g, GraphView::Steps, false, Scale::Expanded, 108, 43);

    assert!(compact.cards[2].width < normal.cards[2].width);
    assert!(normal.cards[2].width < expanded.cards[2].width);
    assert!(normal.size.x <= 108);
    assert!(expanded.size.x <= 108);

    for scene in [&compact, &normal, &expanded] {
        let left = &scene.cards[2];
        let right = &scene.cards[3];
        assert_eq!(left.center.y, right.center.y);
        let left_end = left.center.x + left.width / 2;
        let right_start = right.center.x - right.width / 2;
        assert!(left_end + 3 <= right_start, "{left_end} vs {right_start}");

        let min_x = scene
            .cards
            .iter()
            .map(|c| c.center.x - c.width / 2)
            .min()
            .unwrap();
        let max_x = scene
            .cards
            .iter()
            .map(|c| c.center.x + c.width / 2 + c.cascade)
            .max()
            .unwrap();
        for link in &scene.links {
            if let Some(lane) = link.lane {
                assert!(
                    lane < min_x || lane > max_x,
                    "lane {lane} hits [{min_x}, {max_x}]"
                );
            }
        }
    }

    let narrow_expanded = Scene::new(&g, GraphView::Steps, false, Scale::Expanded, 52, 22);
    let left = &narrow_expanded.cards[2];
    let right = &narrow_expanded.cards[3];
    assert!(left.center.x + left.width / 2 + 3 <= right.center.x - right.width / 2);
}

#[test]
fn active_cards_show_progress_without_cluttering_pending_or_duplicating_children() {
    let mut running = node("run", NodeKind::Step, "Generate plan", NodeStatus::Running);
    running.active_detail = Some("agent turn 2".into());
    running.usage.input_tokens = 300;
    running.usage.output_tokens = 120;

    let waiting = node(
        "wait",
        NodeKind::Step,
        "Approve write",
        NodeStatus::WaitingApproval,
    );

    let mut parent = node("parent", NodeKind::Step, "Run tools", NodeStatus::Running);
    parent.active_detail = Some("fs.read ./note.txt".into());
    parent.subgraph = Some(Box::new(graph(
        "demo",
        vec![node(
            "t0",
            NodeKind::Capability,
            "fs.read ./note.txt",
            NodeStatus::Running,
        )],
        vec![],
    )));

    let mut child_agent = node(
        "ag",
        NodeKind::Agent,
        "agent.run draft",
        NodeStatus::Running,
    );
    child_agent.active_detail = Some("receiving response · 6153 bytes".into());
    let mut streaming_step = node(
        "stream_step",
        NodeKind::Step,
        "Draft response",
        NodeStatus::Running,
    );
    streaming_step.active_detail = Some("receiving response · 6153 bytes".into());
    streaming_step.subgraph = Some(Box::new(graph("demo", vec![child_agent], vec![])));

    let idle = node("idle", NodeKind::Step, "Publish", NodeStatus::Pending);

    let g = graph(
        "demo",
        vec![
            node("start", NodeKind::Entry, "Start", NodeStatus::Ok),
            running,
            waiting,
            parent,
            streaming_step,
            idle,
            node("end", NodeKind::Exit, "Finish", NodeStatus::Pending),
        ],
        vec![
            edge("start", "run", EdgeKind::Next),
            edge("run", "wait", EdgeKind::Next),
            edge("wait", "parent", EdgeKind::Next),
            edge("parent", "stream_step", EdgeKind::Next),
            edge("stream_step", "idle", EdgeKind::Next),
            edge("idle", "end", EdgeKind::Next),
        ],
    );

    let normal = Scene::new(&g, GraphView::Steps, false, Scale::Normal, 83, 45);
    assert_eq!(normal.cards[1].notes.len(), 1);
    assert!(normal.cards[1].notes[0].text.contains("agent turn 2"));
    assert!(normal.cards[1].notes[0].text.contains("420 tok"));
    assert_eq!(normal.cards[1].notes[0].tone, NoteTone::Attention);

    assert_eq!(normal.cards[2].notes.len(), 1);
    assert_eq!(normal.cards[2].notes[0].text, "waiting for approval");

    let parent_card = normal
        .cards
        .iter()
        .find(|c| c.node.node.id == "parent")
        .unwrap();
    assert_eq!(parent_card.notes.len(), 1);
    assert!(!parent_card.notes[0].text.contains("note.txt"));

    let stream_parent = normal
        .cards
        .iter()
        .find(|c| c.node.node.id == "stream_step")
        .unwrap();
    let stream_child = normal
        .cards
        .iter()
        .find(|c| c.node.node.id == "ag")
        .unwrap();
    assert!(!stream_parent.notes[0].text.contains("6153 bytes"));
    assert!(stream_child.notes[0].text.contains("6153 bytes"));

    let idle_card = normal
        .cards
        .iter()
        .find(|c| c.node.node.id == "idle")
        .unwrap();
    assert!(idle_card.notes.is_empty());

    let folded = Scene::new(&g, GraphView::Steps, true, Scale::Normal, 83, 45);
    let folded_parent = folded
        .cards
        .iter()
        .find(|c| c.node.node.id == "parent")
        .unwrap();
    assert!(folded_parent.notes[0].text.contains("fs.read ./note.txt"));
    assert_eq!(folded_parent.cascade, 1);

    let folded_stream = folded
        .cards
        .iter()
        .find(|c| c.node.node.id == "stream_step")
        .unwrap();
    assert!(folded_stream.notes[0].text.contains("6153 bytes"));

    let compact = Scene::new(&g, GraphView::Steps, false, Scale::Compact, 83, 45);
    assert!(compact.cards.iter().all(|c| c.notes.is_empty()));

    let expanded = Scene::new(&g, GraphView::Steps, false, Scale::Expanded, 83, 45);
    let exp_idle = expanded
        .cards
        .iter()
        .find(|c| c.node.node.id == "idle")
        .unwrap();
    assert_eq!(exp_idle.notes.len(), 1);
    assert_eq!(exp_idle.notes[0].text, "pending");
    assert_eq!(expanded.cards[1].notes.len(), 2);
}

#[test]
fn nested_children_indent_below_parent_border_and_preserve_folded_cascade() {
    let mut call = node("call", NodeKind::Subworkflow, "second", NodeStatus::Pending);
    call.subgraph = Some(Box::new(graph(
        "second",
        vec![
            node("e", NodeKind::Entry, "Start", NodeStatus::Pending),
            node("c1", NodeKind::Step, "Collect data", NodeStatus::Pending),
            node("c2", NodeKind::Step, "Format output", NodeStatus::Pending),
            node("x", NodeKind::Exit, "Finish", NodeStatus::Pending),
        ],
        vec![
            edge("e", "c1", EdgeKind::Next),
            edge("c1", "c2", EdgeKind::Next),
            edge("c2", "x", EdgeKind::Next),
        ],
    )));
    let g = graph(
        "root",
        vec![
            node("start", NodeKind::Entry, "Start", NodeStatus::Pending),
            call,
            node("end", NodeKind::Exit, "Finish", NodeStatus::Pending),
        ],
        vec![
            edge("start", "call", EdgeKind::Next),
            edge("call", "end", EdgeKind::Next),
        ],
    );

    let expanded = Scene::new(&g, GraphView::Steps, false, Scale::Normal, 83, 45);
    let parent = &expanded.cards[1];
    let child = &expanded.cards[2];
    assert_eq!(parent.depth, 0);
    assert_eq!(child.depth, 1);
    assert_eq!(child.width + 4, parent.width);
    assert_eq!(child.indent_top, parent.bottom() + 1);

    let folded = Scene::new(&g, GraphView::Steps, true, Scale::Normal, 83, 45);
    assert_eq!(folded.cards[1].cascade, 2);
    assert_eq!(folded.cards[1].badge, "[+2]");
}
