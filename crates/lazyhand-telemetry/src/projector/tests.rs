use serde_json::json;

use super::*;
use EventKind::*;

fn graph(nodes: Vec<Value>) -> Graph {
    let nodes: Vec<_> = nodes
        .into_iter()
        .enumerate()
        .map(|(i, mut node)| {
            node["id"] = json!(format!("n{i}"));
            node["label"] = node["kind"].clone();
            node["file"] = json!("workflow.lua");
            node["line_start"] = json!(i + 1);
            node["line_end"] = json!(if node["kind"] == "step" { 10 } else { i + 1 });
            if node["meta"].is_null() {
                node["meta"] = json!({});
            }
            node
        })
        .collect();
    serde_json::from_value(json!({
        "v": 1, "workflow": "demo", "version": "0.1.0", "nodes": nodes, "edges": [],
    }))
    .unwrap()
}

fn event(kind: EventKind, id: &str, parent: &str, data: Value) -> GraphEvent {
    GraphEvent {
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
fn execution_mode_selects_the_reachable_branch_and_matches_out_of_line_agents() {
    let mut template = graph(vec![
        json!({"kind":"entry"}),
        json!({"kind":"branch","meta":{"authoring_when":true}}),
        json!({"kind":"step","meta":{"id":"plan"}}),
        json!({"kind":"agent","meta":{"prompt_id":"brainstorm","step_owner":"n2"}}),
        json!({"kind":"step","meta":{"id":"route"}}),
        json!({"kind":"exit"}),
    ]);
    template.nodes[3].line_start = 40;
    template.nodes[3].line_end = 42;
    use lazyhand_format::{EdgeKind::*, GraphEdge};
    for (from, to, kind) in [
        (0, 1, Next),
        (1, 2, True),
        (1, 4, False),
        (2, 3, Next),
        (3, 5, Next),
        (4, 5, Next),
    ] {
        template.edges.push(GraphEdge {
            from: format!("n{from}"),
            to: format!("n{to}"),
            kind,
        });
    }
    let mut p = GraphProjector::new(template);
    p.apply(&event(RunStarted, "root", "", json!({"authoring":true})));
    p.apply(&event(StepStarted, "p", "root", json!({"name":"plan"})));
    p.apply(&event(AgentStart, "a", "p", json!({"prompt":"brainstorm"})));
    let live = p.snapshot(GraphView::Steps);
    assert_eq!(live.nodes.len(), 3);
    assert_eq!(live.nodes[1].node.id, "n2");
    let agent = &live.nodes[1].subgraph.as_ref().unwrap().nodes[0];
    assert_eq!(agent.node.id, "n3");
    assert_eq!(agent.status, NodeStatus::Running);
    p.apply(&event(AgentEnd, "a", "p", json!({"status":"ok"})));
    p.apply(&event(
        InteractionRequested,
        "q",
        "p",
        json!({"kind":"plan_review"}),
    ));
    let live = p.snapshot(GraphView::Steps);
    let calls = &live.nodes[1].subgraph.as_ref().unwrap().nodes;
    assert_eq!(calls[1].node.label, "input.plan");
    assert_eq!(calls[1].status, NodeStatus::WaitingInput);
    p.apply(&event(
        InteractionResolved,
        "q",
        "p",
        json!({"status":"answered"}),
    ));
    p.apply(&event(StepFinished, "p", "root", json!({"status":"ok"})));
    assert!(p.snapshot(GraphView::Steps).nodes[1].subgraph.is_none());
    p.apply(&event(RunStarted, "next", "", json!({"authoring":false})));
    let normal = p.snapshot(GraphView::Steps);
    assert_eq!(normal.nodes.len(), 3);
    assert_eq!(normal.nodes[1].node.id, "n4");
    assert_eq!(normal.nodes[1].status, NodeStatus::Pending);
}

#[test]
fn runtime_only_steps_and_agents_survive_replay_but_not_the_next_run() {
    let mut p = GraphProjector::new(graph(vec![json!({"kind":"entry"}), json!({"kind":"exit"})]));
    p.apply(&event(RunStarted, "r", "", json!({})));
    let _cached = p.snapshot(GraphView::Steps);
    p.apply(&event(StepStarted, "s", "r", json!({"name":"custom_step"})));
    p.apply(&event(AgentStart, "a", "s", json!({"prompt":"review"})));
    p.apply(&event(
        ApprovalRequested,
        "p",
        "a",
        json!({"action":"fs.read","target":"file"}),
    ));
    let live = p.snapshot(GraphView::Steps);
    assert_eq!(live.nodes.len(), 3);
    assert_eq!(live.edges[0].to, live.nodes[1].node.id);
    let step = &live.nodes[1];
    assert_eq!(step.status, NodeStatus::WaitingApproval);
    assert_eq!(step.node.meta["id"], "custom_step");
    let agent = &step.subgraph.as_ref().unwrap().nodes[0];
    assert_eq!(agent.node.meta["prompt_id"], "review");
    assert_eq!(
        agent.subgraph.as_ref().unwrap().nodes[0].node.label,
        "fs.read file"
    );
    for (kind, id, parent, data) in [
        (ApprovalResolved, "p", "a", json!({"outcome":"denied"})),
        (
            AgentEnd,
            "a",
            "s",
            json!({"status":"error","usage":{"input_tokens":7}}),
        ),
        (StepFinished, "s", "r", json!({"status":"error"})),
        (RunFinished, "r", "", json!({"status":"error"})),
    ] {
        p.apply(&event(kind, id, parent, data));
    }
    let failed = p.snapshot(GraphView::Steps);
    assert_eq!(failed.nodes[1].status, NodeStatus::Error);
    assert!(failed.nodes[1].subgraph.is_some());
    assert_eq!(failed.usage.tokens(), 7);
    assert!(
        failed
            .edges
            .iter()
            .any(|e| e.from == step.node.id && e.to == "n1")
    );
    p.apply(&event(RunStarted, "another", "", json!({})));
    assert_eq!(p.snapshot(GraphView::Detailed).nodes.len(), 2);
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
    p.apply(&event(
        AgentProgress,
        "p1",
        "a",
        json!({"kind":"generation","bytes":256}),
    ));
    assert_eq!(
        p.snapshot(GraphView::Steps).nodes[0]
            .active_detail
            .as_deref(),
        Some("receiving response · 256 bytes")
    );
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
    assert_eq!(
        snapshot
            .nodes
            .iter()
            .find(|n| n.node.id == "n2")
            .unwrap()
            .status,
        NodeStatus::Skipped
    );
    assert!(snapshot.nodes.iter().any(|n| {
        n.node.meta.get("id").and_then(Value::as_str) == Some("dynamic")
            && n.status == NodeStatus::Ok
    }));
}

#[test]
fn nested_usage_belongs_to_the_caller_even_when_collapsed() {
    let judge = json!({"kind":"judge","meta":{"prompt":"p"}});
    let child = graph(vec![judge.clone()]);
    for expanded in [true, false] {
        let mut p = GraphProjector::new(graph(vec![
            judge.clone(),
            json!({"kind":"subworkflow","meta":{"target":"./c"},"subgraph":expanded.then_some(&child)}),
        ]));
        p.apply(&event(RunStarted, "root", "", json!({})));
        p.apply(&event(
            CapabilityStarted,
            "call",
            "root",
            json!({"action":"workflow.run","target":"./c"}),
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
        json!({"file":"workflow.lua","line":2}),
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

fn workflow_approval_graph() -> Graph {
    graph(vec![
        json!({"kind":"step","meta":{"id":"work"}}),
        json!({"kind":"capability","meta":{"action":"fs.read"}}),
        json!({"kind":"capability","meta":{"action":"fs.write"}}),
    ])
}

fn apply_workflow_approval(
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
fn workflow_approval_source_follows_the_capability_span() {
    let mut p = GraphProjector::new(workflow_approval_graph());
    p.apply(&event(RunStarted, "r", "", json!({})));
    p.apply(&event(StepStarted, "s", "r", json!({"name":"work"})));
    apply_workflow_approval(&mut p, "c", "p", "fs.read", "approved", Some("telegram"));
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
fn denied_workflow_approval_keeps_the_answering_channel() {
    let mut p = GraphProjector::new(workflow_approval_graph());
    p.apply(&event(RunStarted, "r", "", json!({})));
    p.apply(&event(StepStarted, "s", "r", json!({"name":"work"})));
    apply_workflow_approval(&mut p, "c", "p", "fs.read", "denied", Some("terminal"));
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
    let mut p = GraphProjector::new(workflow_approval_graph());
    p.apply(&event(RunStarted, "r", "", json!({})));
    p.apply(&event(StepStarted, "s", "r", json!({"name":"work"})));
    apply_workflow_approval(&mut p, "c1", "p1", "fs.read", "approved", Some("telegram"));
    apply_workflow_approval(&mut p, "c2", "p2", "fs.write", "denied", Some("terminal"));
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
fn workflow_approval_without_source_stays_unlabeled() {
    let mut p = GraphProjector::new(workflow_approval_graph());
    p.apply(&event(RunStarted, "r", "", json!({})));
    p.apply(&event(StepStarted, "s", "r", json!({"name":"work"})));
    apply_workflow_approval(&mut p, "c", "p", "fs.read", "approved", None);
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
