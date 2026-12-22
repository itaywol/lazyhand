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
fn agent_tool_calls_build_a_live_subgraph_for_replay_and_steps() {
    let mut p = GraphProjector::new(graph(vec![
        json!({"kind":"step","meta":{"id":"work"}}),
        json!({"kind":"agent","meta":{"prompt_id":"draft"}}),
    ]));
    p.apply(&event(RunStarted, "r", "", json!({})));
    p.apply(&event(StepStarted, "s", "r", json!({"name":"work"})));
    p.apply(&event(AgentStart, "a", "s", json!({"prompt":"draft"})));
    p.apply(&event(
        ApprovalRequested,
        "p",
        "a",
        json!({"action":"fs.read","target":"./note.txt"}),
    ));
    let waiting = p.snapshot(GraphView::Detailed);
    let agent = waiting
        .nodes
        .iter()
        .find(|node| node.node.kind == NodeKind::Agent)
        .unwrap();
    let calls = agent.subgraph.as_ref().expect("agent subgraph");
    assert_eq!(calls.nodes.len(), 1);
    assert_eq!(calls.nodes[0].status, NodeStatus::WaitingApproval);
    assert_eq!(calls.nodes[0].node.label, "fs.read ./note.txt");
    let steps = p.snapshot(GraphView::Steps);
    let step = steps
        .nodes
        .iter()
        .find(|node| node.node.kind == NodeKind::Step)
        .unwrap();
    assert_eq!(
        step.subgraph.as_ref().unwrap().nodes[0].status,
        NodeStatus::WaitingApproval
    );

    p.apply(&event(
        ApprovalResolved,
        "p",
        "a",
        json!({"outcome":"approved","source":"telegram"}),
    ));
    p.apply(&event(
        CapabilityStarted,
        "c1",
        "a",
        json!({"action":"fs.read","target":"./note.txt"}),
    ));
    let running = p.snapshot(GraphView::Detailed);
    let call = &running
        .nodes
        .iter()
        .find(|node| node.node.kind == NodeKind::Agent)
        .unwrap()
        .subgraph
        .as_ref()
        .unwrap()
        .nodes[0];
    assert_eq!(call.status, NodeStatus::Running);
    assert_eq!(call.source.as_deref(), Some("telegram"));

    p.apply(&event(
        CapabilityFinished,
        "c1",
        "a",
        json!({"status":"ok","duration_ms":12}),
    ));
    p.apply(&event(
        CapabilityStarted,
        "c2",
        "a",
        json!({"action":"introspect.run"}),
    ));
    p.apply(&event(
        CapabilityFinished,
        "c2",
        "a",
        json!({"status":"error","duration_ms":3}),
    ));
    p.apply(&event(AgentEnd, "a", "s", json!({})));
    p.apply(&event(StepFinished, "s", "r", json!({})));
    p.apply(&event(RunFinished, "r", "", json!({})));

    let detailed = p.snapshot(GraphView::Detailed);
    let agent = detailed
        .nodes
        .iter()
        .find(|node| node.node.kind == NodeKind::Agent)
        .unwrap();
    let calls = agent.subgraph.as_ref().unwrap();
    assert_eq!(calls.nodes.len(), 2);
    assert_eq!(calls.nodes[0].status, NodeStatus::Ok);
    assert_eq!(calls.nodes[0].duration_ms, 12);
    assert_eq!(calls.nodes[1].status, NodeStatus::Error);
    assert_eq!(calls.edges.len(), 1);
    assert_eq!(calls.edges[0].from, calls.nodes[0].node.id);
    assert_eq!(calls.edges[0].to, calls.nodes[1].node.id);
    let json = serde_json::to_value(&detailed).unwrap();
    assert_eq!(json["nodes"][1]["subgraph"]["nodes"][0]["status"], "ok");

    let mut replay = GraphProjector::new(graph(vec![
        json!({"kind":"step","meta":{"id":"work"}}),
        json!({"kind":"agent","meta":{"prompt_id":"draft"}}),
    ]));
    for e in [
        event(RunStarted, "r", "", json!({})),
        event(StepStarted, "s", "r", json!({"name":"work"})),
        event(AgentStart, "a", "s", json!({"prompt":"draft"})),
        event(
            CapabilityStarted,
            "c1",
            "a",
            json!({"action":"fs.read","target":"./note.txt"}),
        ),
        event(
            CapabilityFinished,
            "c1",
            "a",
            json!({"status":"ok","duration_ms":12}),
        ),
        event(AgentEnd, "a", "s", json!({})),
        event(StepFinished, "s", "r", json!({})),
        event(RunFinished, "r", "", json!({})),
    ] {
        replay.apply(&e);
    }
    let replayed = replay.snapshot(GraphView::Detailed);
    assert_eq!(
        replayed.nodes[1].subgraph.as_ref().unwrap().nodes[0].status,
        NodeStatus::Ok
    );
}

fn harness_approval_graph() -> WorkflowGraph {
    graph(vec![
        json!({"kind":"step","meta":{"id":"work"}}),
        json!({"kind":"capability","meta":{"action":"fs.read"}}),
        json!({"kind":"capability","meta":{"action":"fs.write"}}),
    ])
}

fn apply_harness_approval(
    p: &mut GraphProjector,
    cap: &str,
    approval: &str,
    action: &str,
    outcome: &str,
    source: Option<&str>,
) {
    p.apply(&event(
        CapabilityStarted,
        cap,
        "s",
        json!({"action": action, "target": "./note.txt"}),
    ));
    p.apply(&event(
        ApprovalRequested,
        approval,
        cap,
        json!({"action": action, "target": "./note.txt"}),
    ));
    p.apply(&event(
        InteractionRequested,
        &format!("{approval}-i"),
        approval,
        json!({"kind":"approval","action": action}),
    ));
    p.apply(&event(
        InteractionResolved,
        &format!("{approval}-i"),
        approval,
        json!({}),
    ));
    let mut data = json!({"outcome": outcome});
    if let Some(source) = source {
        data["source"] = json!(source);
    }
    p.apply(&event(ApprovalResolved, approval, cap, data));
    p.apply(&event(
        CapabilityFinished,
        cap,
        "s",
        json!({
            "status": if outcome == "denied" { "error" } else { "ok" },
            "duration_ms": 12
        }),
    ));
}

#[test]
fn harness_approval_source_follows_the_capability_span() {
    let mut p = GraphProjector::new(harness_approval_graph());
    p.apply(&event(RunStarted, "r", "", json!({})));
    p.apply(&event(StepStarted, "s", "r", json!({"name":"work"})));
    apply_harness_approval(&mut p, "c", "p", "fs.read", "approved", Some("telegram"));
    p.apply(&event(StepFinished, "s", "r", json!({})));
    p.apply(&event(RunFinished, "r", "", json!({})));

    let detailed = p.snapshot(GraphView::Detailed);
    let read = detailed
        .nodes
        .iter()
        .find(|node| node.node.meta.get("action").and_then(Value::as_str) == Some("fs.read"))
        .unwrap();
    assert_eq!(read.source.as_deref(), Some("telegram"));
    let steps = p.snapshot(GraphView::Steps);
    let step = steps
        .nodes
        .iter()
        .find(|node| node.node.kind == NodeKind::Step)
        .unwrap();
    assert_eq!(step.source.as_deref(), Some("telegram"));
}

#[test]
fn denied_harness_approval_keeps_the_answering_channel() {
    let mut p = GraphProjector::new(harness_approval_graph());
    p.apply(&event(RunStarted, "r", "", json!({})));
    p.apply(&event(StepStarted, "s", "r", json!({"name":"work"})));
    apply_harness_approval(&mut p, "c", "p", "fs.read", "denied", Some("terminal"));
    let detailed = p.snapshot(GraphView::Detailed);
    let read = detailed
        .nodes
        .iter()
        .find(|node| node.node.meta.get("action").and_then(Value::as_str) == Some("fs.read"))
        .unwrap();
    assert_eq!(read.source.as_deref(), Some("terminal"));
    assert_eq!(read.status, NodeStatus::Error);
}

#[test]
fn mixed_step_approvals_do_not_credit_one_channel() {
    let mut p = GraphProjector::new(harness_approval_graph());
    p.apply(&event(RunStarted, "r", "", json!({})));
    p.apply(&event(StepStarted, "s", "r", json!({"name":"work"})));
    apply_harness_approval(&mut p, "c1", "p1", "fs.read", "approved", Some("telegram"));
    apply_harness_approval(&mut p, "c2", "p2", "fs.write", "denied", Some("terminal"));
    let detailed = p.snapshot(GraphView::Detailed);
    let read = detailed
        .nodes
        .iter()
        .find(|node| node.node.meta.get("action").and_then(Value::as_str) == Some("fs.read"))
        .unwrap();
    let write = detailed
        .nodes
        .iter()
        .find(|node| node.node.meta.get("action").and_then(Value::as_str) == Some("fs.write"))
        .unwrap();
    assert_eq!(read.source.as_deref(), Some("telegram"));
    assert_eq!(write.source.as_deref(), Some("terminal"));
    let step = p
        .snapshot(GraphView::Steps)
        .nodes
        .into_iter()
        .find(|node| node.node.kind == NodeKind::Step)
        .unwrap();
    assert_eq!(step.source, None);
}

#[test]
fn harness_approval_without_source_stays_unlabeled() {
    let mut p = GraphProjector::new(harness_approval_graph());
    p.apply(&event(RunStarted, "r", "", json!({})));
    p.apply(&event(StepStarted, "s", "r", json!({"name":"work"})));
    apply_harness_approval(&mut p, "c", "p", "fs.read", "approved", None);
    let read = p
        .snapshot(GraphView::Detailed)
        .nodes
        .into_iter()
        .find(|node| node.node.meta.get("action").and_then(Value::as_str) == Some("fs.read"))
        .unwrap();
    assert_eq!(read.source, None);
}

#[test]
fn cancelled_or_interrupted_root_finish_settles_running_nodes() {
    for status in ["cancelled", "interrupted"] {
        let mut p = GraphProjector::new(graph(vec![
            json!({"kind":"entry"}),
            json!({"kind":"step","meta":{"id":"run"}}),
            json!({"kind":"exit"}),
        ]));
        p.apply(&event(RunStarted, "r", "", json!({})));
        p.apply(&event(StepStarted, "s", "r", json!({"name":"run"})));
        p.apply(&event(RunFinished, "r", "", json!({"status": status})));
        let snapshot = p.snapshot(GraphView::Steps);
        let step = snapshot
            .nodes
            .iter()
            .find(|node| node.node.kind == NodeKind::Step)
            .unwrap();
        let exit = snapshot
            .nodes
            .iter()
            .find(|node| node.node.kind == NodeKind::Exit)
            .unwrap();
        assert_eq!(step.status, NodeStatus::Error, "{status}: {snapshot:?}");
        assert_eq!(exit.status, NodeStatus::Error, "{status}: {snapshot:?}");
        assert!(
            snapshot
                .nodes
                .iter()
                .all(|node| node.status != NodeStatus::Running),
            "{status}: {snapshot:?}"
        );
    }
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
