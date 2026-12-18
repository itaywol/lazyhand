use serde_json::json;

use super::*;
use EventKind::*;

fn graph(nodes: Vec<Value>) -> WorkflowGraph {
    let nodes: Vec<_> = nodes
        .into_iter()
        .enumerate()
        .map(|(i, mut node)| {
            node["id"] = json!(format!("n{i}"));
            node["label"] = node["kind"].clone();
            node["file"] = json!("harness.lua");
            node["line_start"] = json!(i + 1);
            node["line_end"] = json!(if node["kind"] == "step" { 10 } else { i + 1 });
            if node["meta"].is_null() {
                node["meta"] = json!({});
            }
            node
        })
        .collect();
    serde_json::from_value(json!({
        "v": 1, "harness": "demo", "version": "0.1.0", "nodes": nodes, "edges": [],
    }))
    .unwrap()
}

fn event(kind: EventKind, id: &str, parent: &str, data: Value) -> WorkflowEvent {
    WorkflowEvent {
        v: 1,
        seq: 1,
        ts_ms: 50,
        trace_id: "trace".into(),
        run_id: "run".into(),
        span_id: id.into(),
        parent_span_id: (!parent.is_empty()).then(|| parent.to_owned()),
        event: kind,
        data,
    }
}

#[test]
fn steps_follow_nested_waits_and_count_usage_once() {
    let mut p = GraphProjector::new(graph(vec![
        json!({"kind":"step","meta":{"id":"work"}}),
        json!({"kind":"agent","meta":{"prompt_id":"draft"}}),
        json!({"kind":"step"}),
    ]));
    p.apply(&event(RunStarted, "r", "", json!({})));
    p.apply(&event(StepStarted, "s", "r", json!({"name":"work"})));
    p.apply(&event(AgentStart, "a", "s", json!({"prompt":"draft"})));
    p.apply(&event(AgentTurn, "t", "a", json!({"turn":1})));
    p.apply(&event(
        InteractionRequested,
        "i",
        "a",
        json!({"kind":"user_input"}),
    ));
    let steps = p.snapshot(GraphView::Steps);
    assert_eq!(steps.nodes.len(), 2);
    assert_eq!(steps.nodes[0].status, NodeStatus::WaitingInput);
    assert_eq!(
        steps.nodes[0].active_detail.as_deref(),
        Some("agent turn 1")
    );
    p.apply(&event(
        InteractionResolved,
        "i",
        "a",
        json!({"status":"answered"}),
    ));
    p.apply(&event(ApprovalRequested, "p", "a", json!({})));
    p.apply(&event(
        InteractionRequested,
        "i2",
        "p",
        json!({"kind":"approval"}),
    ));
    assert_eq!(
        p.snapshot(GraphView::Steps).nodes[0].status,
        NodeStatus::WaitingApproval
    );
    p.apply(&event(InteractionResolved, "i2", "p", json!({})));
    p.apply(&event(ApprovalResolved, "p", "a", json!({})));
    assert_eq!(
        p.snapshot(GraphView::Steps).nodes[0].status,
        NodeStatus::Running
    );
    let usage = json!({"input_tokens":7,"output_tokens":4,"reasoning_tokens":2,"cost":0.125});
    p.apply(&event(UsageUpdated, "u", "a", usage.clone()));
    p.apply(&event(AgentEnd, "a", "s", json!({"usage":usage})));
    p.apply(&event(
        StepFinished,
        "s",
        "r",
        json!({"status":"error","duration_ms":23}),
    ));
    p.apply(&event(StepStarted, "d", "r", json!({"name":"dynamic"})));
    p.apply(&event(StepFinished, "d", "r", json!({})));
    p.apply(&event(RunFinished, "r", "", json!({})));
    let snapshot = p.snapshot(GraphView::Detailed);
    assert_eq!(snapshot.usage.tokens(), 11);
    assert_eq!(snapshot.usage.cost, Some(0.125));
    assert_eq!(snapshot.nodes[0].usage, snapshot.usage);
    assert_eq!(snapshot.nodes[1].usage, snapshot.usage);
    assert_eq!(snapshot.nodes[0].status, NodeStatus::Error);
    assert_eq!(snapshot.nodes[0].duration_ms, 23);
    assert_eq!(snapshot.nodes[0].started_at_ms, Some(50));
    assert_eq!(snapshot.nodes[0].active_detail, None);
    assert_eq!(snapshot.nodes[2].status, NodeStatus::Skipped);
}

#[test]
fn nested_usage_belongs_to_the_caller_even_when_collapsed() {
    let judge = json!({"kind":"judge","meta":{"prompt":"p"}});
    let child = graph(vec![judge.clone()]);
    for expanded in [true, false] {
        let mut p = GraphProjector::new(graph(vec![
            judge.clone(),
            json!({"kind":"subharness","meta":{"target":"./c"},"subgraph":expanded.then_some(&child)}),
        ]));
        p.apply(&event(RunStarted, "root", "", json!({})));
        p.apply(&event(
            CapabilityStarted,
            "call",
            "root",
            json!({"action":"harness.run","target":"./c"}),
        ));
        for mut e in [
            event(RunStarted, "child", "call", json!({})),
            event(JudgeStarted, "j", "child", json!({"prompt":"p"})),
            event(
                JudgeFinished,
                "j",
                "child",
                json!({"usage":{"input_tokens":5,"cost":0.0}}),
            ),
            event(RunFinished, "child", "call", json!({})),
        ] {
            e.run_id = "other".into();
            p.apply(&e);
        }
        p.apply(&event(CapabilityFinished, "call", "root", json!({})));
        p.apply(&event(RunFinished, "root", "", json!({})));
        let snapshot = p.snapshot(GraphView::Detailed);
        assert_eq!(snapshot.nodes[0].status, NodeStatus::Skipped);
        assert_eq!(snapshot.usage.tokens(), 5);
        let caller = &snapshot.nodes[1];
        assert_eq!(snapshot.usage, caller.usage);
        assert_eq!(caller.subgraph.is_some(), expanded);
        if let Some(child) = &caller.subgraph {
            assert_eq!(child.nodes[0].status, NodeStatus::Ok);
            assert_eq!(child.usage, snapshot.usage);
            assert_eq!(
                serde_json::to_string(&snapshot)
                    .unwrap()
                    .matches("\"subgraph\"")
                    .count(),
                1
            );
        }
    }
}

#[test]
fn step_free_interactions_bind_by_position_and_preserve_approval_ancestry() {
    let input = json!({"kind":"capability","meta":{"action":"input.ask"}});
    let mut p = GraphProjector::new(graph(vec![
        input.clone(),
        input,
        json!({"kind":"capability","meta":{"action":"fs.read"}}),
        json!({"kind":"permission","meta":{"action":"fs.read"}}),
    ]));
    p.apply(&event(RunStarted, "r", "", json!({})));
    p.apply(&event(
        FlowLine,
        "l",
        "r",
        json!({"file":"harness.lua","line":2}),
    ));
    p.apply(&event(
        InteractionRequested,
        "q",
        "r",
        json!({"kind":"user_input"}),
    ));
    let steps = p.snapshot(GraphView::Steps);
    assert_eq!(steps.nodes[0].status, NodeStatus::Pending);
    assert_eq!(steps.nodes[1].status, NodeStatus::WaitingInput);
    p.apply(&event(
        InteractionResolved,
        "q",
        "r",
        json!({"status":"answered"}),
    ));
    p.apply(&event(
        CapabilityStarted,
        "c",
        "r",
        json!({"action":"fs.read"}),
    ));
    p.apply(&event(
        ApprovalRequested,
        "p",
        "c",
        json!({"action":"fs.read"}),
    ));
    p.apply(&event(
        InteractionRequested,
        "i",
        "p",
        json!({"kind":"approval", "action":"fs.read"}),
    ));
    let steps = p.snapshot(GraphView::Steps);
    assert_eq!(steps.nodes[1].status, NodeStatus::Ok);
    assert_eq!(steps.nodes[2].status, NodeStatus::WaitingApproval);
    assert_eq!(steps.nodes[3].status, NodeStatus::Pending);
}

#[test]
fn unknown_wire_names_round_trip_without_mutating_the_graph() {
    let raw = json!("future.feature");
    let kind: EventKind = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(json!(kind), raw);
    assert_eq!(
        event(kind, "u", "s", json!({})).graph_effect(),
        GraphEffect::None
    );
}
