use std::sync::Arc;
use std::time::Duration;

use camino::Utf8Path;
use indexmap::IndexMap;
use lazyhand_format::{HarnessPackage, NodeKind, WorkflowGraph, build_workflow_graph};
use lazyhand_policy::AutoChannel;
use lazyhand_providers::{Answer, MockProvider, ProviderRegistry};
use lazyhand_secrets::MapSecretProvider;
use lazyhand_telemetry::MemoryEventSink;

use crate::{DryRunStubs, RunMode, RunOptions, RunStatus, Runtime, ShellStub};

fn specificity(kind: NodeKind) -> u8 {
    match kind {
        NodeKind::Capability
        | NodeKind::Judge
        | NodeKind::Permission
        | NodeKind::Step
        | NodeKind::Check
        | NodeKind::Return
        | NodeKind::Subharness
        | NodeKind::Agent => 2,
        NodeKind::Branch | NodeKind::Loop => 1,
        NodeKind::Entry | NodeKind::Exit => 0,
    }
}

fn tightest(graph: &WorkflowGraph, line: usize) -> Option<&lazyhand_format::GraphNode> {
    graph
        .nodes
        .iter()
        .filter(|node| node.line_start <= line && line <= node.line_end)
        .min_by(|a, b| {
            let span_a = a.line_end - a.line_start;
            let span_b = b.line_end - b.line_start;
            span_a
                .cmp(&span_b)
                .then(specificity(b.kind).cmp(&specificity(a.kind)))
        })
}

fn expected_kind(source: &str) -> Option<NodeKind> {
    let trimmed = source.trim();
    if trimmed.contains("agent.run") {
        Some(NodeKind::Agent)
    } else if trimmed.contains("permissions.request") {
        Some(NodeKind::Permission)
    } else if trimmed.contains("check.record") {
        Some(NodeKind::Check)
    } else if trimmed.contains("shell.run")
        || trimmed.contains("fs.read(")
        || trimmed.contains("fs.write(")
        || trimmed.contains("fs.exists(")
        || trimmed.contains("fs.list(")
        || trimmed.contains("http.request")
    {
        Some(NodeKind::Capability)
    } else if trimmed.contains("judge") {
        Some(NodeKind::Judge)
    } else if trimmed.starts_with("for ")
        || trimmed.starts_with("while ")
        || trimmed.starts_with("repeat")
    {
        Some(NodeKind::Loop)
    } else if trimmed.starts_with("elseif ")
        || (trimmed.starts_with("if ") && !trimmed.contains("fs.") && !trimmed.contains("shell."))
    {
        Some(NodeKind::Branch)
    } else if trimmed.starts_with("return") {
        Some(NodeKind::Return)
    } else {
        None
    }
}

fn write_align_harness(root: &std::path::Path) {
    std::fs::write(
        root.join("manifest.yaml"),
        r#"schema: lazyhand/1
name: align
version: 0.1.0
limits:
  timeout: 30s
  folders:
    read: ["./"]
    write: ["./"]
  max_judge_calls: 5
grants:
  - action: shell.run
    when: { program: ["echo"], dir: ["./"] }
  - action: fs.write
    when: { path_within: ["./"] }
  - action: judge.call
    when: { provider: ["ollama"] }
providers:
  default: ollama
  allow: [ollama]
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("harness.lua"),
        r#"function harness.main()
  local build = shell.run { program = "echo", args = { "ok" } }
  if build.exit_code ~= 0 then
    return { status = "failed" }
  end
  local items = { "a" }
  for _, item in ipairs(items) do
    local v = judge {
      prompt = "rank",
      inputs = { item = item },
    }
    check.record(item, v.ok.value)
  end
  local target = "./out.txt"
  local r = permissions.request { action = "fs.write", path = target, reason = "write output" }
  if r.status == "approved" then
    fs.write(target, "done")
  end
  return { status = "ok" }
end
"#,
    )
    .unwrap();
    std::fs::create_dir_all(root.join("prompts")).unwrap();
    std::fs::write(
        root.join("prompts/rank.md"),
        r#"---
name: rank
inputs:
  item: { type: string }
questions:
  ok:
    type: noul
    instructions: Is this item ok?
---
Item {{ item }}.
"#,
    )
    .unwrap();
}

#[tokio::test]
async fn flow_lines_align_with_static_graph() {
    let tmp = tempfile::tempdir().unwrap();
    write_align_harness(tmp.path());
    let root = tmp.path();
    let pkg = HarnessPackage::load(Utf8Path::from_path(root).unwrap()).unwrap();
    let graph = build_workflow_graph(&pkg).unwrap();
    assert!(graph.nodes.iter().all(|node| node.file == "harness.lua"));
    assert!(
        graph
            .nodes
            .iter()
            .any(|node| node.label == "shell.run echo")
    );
    assert!(graph.nodes.iter().any(|node| node.label == "judge rank"));

    let mut answers = IndexMap::new();
    answers.insert(
        "ok".into(),
        Answer::Noul {
            value: true,
            probability: Some(0.93),
        },
    );
    let mock = Arc::new(MockProvider::new("ollama"));
    mock.set_sticky_response("rank", MockProvider::simple_response("mock", answers));
    let mut providers = ProviderRegistry::new();
    providers.register("ollama", mock);

    let sink = MemoryEventSink::new();
    let rt = Runtime::new(providers, Arc::new(MapSecretProvider::new()));
    let result = tokio::time::timeout(
        Duration::from_secs(30),
        rt.run(
            &pkg,
            RunOptions {
                mode: RunMode::DryRun,
                stubs: align_stubs(),
                approval_channel: Some(Arc::new(AutoChannel::deny())),
                events_flow: true,
                event_sinks: vec![Arc::new(sink.clone())],
                ..Default::default()
            },
        ),
    )
    .await
    .expect("align run timed out")
    .unwrap_or_else(|err| panic!("align run failed: {err}"));
    assert_eq!(result.status, RunStatus::Ok, "{:?}", result.error);

    let lo = graph
        .nodes
        .iter()
        .map(|node| node.line_start)
        .min()
        .unwrap();
    let hi = graph.nodes.iter().map(|node| node.line_end).max().unwrap();
    let events = sink.snapshot();
    let mut mapped = 0usize;
    for event in events.iter().filter(|event| event.event == "flow.line") {
        let file = event.data["file"].as_str().unwrap_or("");
        let line = event.data["line"].as_u64().unwrap() as usize;
        let source = event.data["source"].as_str().unwrap_or("");
        assert_eq!(
            file, "harness.lua",
            "flow.line file {file:?} does not match static graph"
        );
        if !(lo..=hi).contains(&line) {
            continue;
        }
        let node = tightest(&graph, line).unwrap_or_else(|| {
            panic!("flow.line harness.lua:{line} ({source}) is outside every static node")
        });
        assert_eq!(node.file, file);
        mapped += 1;
        if let Some(kind) = expected_kind(source) {
            assert_eq!(
                node.kind, kind,
                "flow.line {line} `{source}` mapped to {} ({})",
                node.label, node.id
            );
        }
    }
    assert!(mapped > 0, "no flow.line events fell inside harness.main");
    let shell = graph
        .nodes
        .iter()
        .find(|node| node.label == "shell.run echo")
        .unwrap();
    assert!(
        events.iter().any(|event| {
            event.event == "flow.line"
                && event.data["file"] == "harness.lua"
                && event.data["line"].as_u64() == Some(shell.line_start as u64)
        }),
        "shell.run echo line {} was not emitted",
        shell.line_start
    );
}

fn align_stubs() -> DryRunStubs {
    DryRunStubs {
        shell: vec![ShellStub {
            program: "echo".into(),
            args: Some(vec!["ok".into()]),
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        }],
        http: Vec::new(),
    }
}
