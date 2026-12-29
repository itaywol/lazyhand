use camino::Utf8Path;
use serde_json::json;

use super::*;
use crate::WorkflowPackage;

fn graph_of(lua: &str) -> Graph {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("manifest.yaml"),
        "schema: lazyhand/1\nname: sample\nversion: 0.1.0\n",
    )
    .unwrap();
    std::fs::write(tmp.path().join("workflow.lua"), lua).unwrap();
    let pkg = WorkflowPackage::load(Utf8Path::from_path(tmp.path()).unwrap()).unwrap();
    let graph = build_graph(&pkg).unwrap();
    assert_eq!(graph, build_graph(&pkg).unwrap());
    graph
}

#[test]
fn cfg_covers_branches_loops_capabilities_and_stable_ids() {
    let src = r#"function workflow.main()
  if a then
    shell.run { program = "git" }
  elseif b then
    fs.write("out.txt", "x")
  else
    http.request { method = "GET", url = "https://example.com" }
  end
  for _, f in ipairs(findings) do
    judge { prompt = "triage-finding" }
  end
  local n = 0
  while n < 2 do
    check.record("more", true)
    n = n + 1
  end
  repeat
    permissions.request { action = "fs.write", path = "p" }
    break
  until done
  step("wrap", function()
    fs.read("in.txt")
  end)
  return { status = "ok" }
end
"#;
    let graph = graph_of(src);
    assert_eq!(graph.v, 1);
    assert_eq!(graph.workflow, "sample");
    assert_eq!(graph.version, "0.1.0");
    assert!(graph.nodes.iter().all(|node| node.file == "workflow.lua"));

    let summary: Vec<_> = graph
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node.kind, node.label.as_str()))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("n1", NodeKind::Entry, "workflow.main"),
            ("n2", NodeKind::Branch, "if a"),
            ("n3", NodeKind::Capability, "shell.run git"),
            ("n4", NodeKind::Branch, "elseif b"),
            ("n5", NodeKind::Capability, "fs.write out.txt"),
            (
                "n6",
                NodeKind::Capability,
                "http.request https://example.com"
            ),
            ("n7", NodeKind::Loop, "for _, f in ipairs(findings)"),
            ("n8", NodeKind::Judge, "judge triage-finding"),
            ("n9", NodeKind::Loop, "while n < 2"),
            ("n10", NodeKind::Check, "check.record more"),
            ("n11", NodeKind::Loop, "repeat until done"),
            ("n12", NodeKind::Permission, "permissions.request fs.write"),
            ("n13", NodeKind::Step, "Wrap"),
            ("n14", NodeKind::Capability, "fs.read in.txt"),
            ("n15", NodeKind::Return, "return { status = \"ok\" }"),
            ("n16", NodeKind::Exit, "exit"),
        ]
    );

    let edges: Vec<_> = graph
        .edges
        .iter()
        .map(|edge| (edge.from.as_str(), edge.kind, edge.to.as_str()))
        .collect();
    assert_eq!(
        edges,
        vec![
            ("n1", EdgeKind::Next, "n2"),
            ("n2", EdgeKind::True, "n3"),
            ("n2", EdgeKind::False, "n4"),
            ("n4", EdgeKind::True, "n5"),
            ("n4", EdgeKind::False, "n6"),
            ("n3", EdgeKind::Next, "n7"),
            ("n5", EdgeKind::Next, "n7"),
            ("n6", EdgeKind::Next, "n7"),
            ("n7", EdgeKind::LoopBody, "n8"),
            ("n8", EdgeKind::LoopBack, "n7"),
            ("n7", EdgeKind::LoopExit, "n9"),
            ("n9", EdgeKind::LoopBody, "n10"),
            ("n10", EdgeKind::LoopBack, "n9"),
            ("n9", EdgeKind::LoopExit, "n11"),
            ("n11", EdgeKind::LoopBody, "n12"),
            ("n11", EdgeKind::LoopExit, "n13"),
            ("n12", EdgeKind::LoopExit, "n13"),
            ("n13", EdgeKind::Next, "n14"),
            ("n14", EdgeKind::Next, "n15"),
            ("n15", EdgeKind::Next, "n16"),
        ]
    );

    let shell = &graph.nodes[2];
    assert_eq!(
        shell.meta,
        json!({"capability": "shell", "action": "shell.run", "program": "git"})
            .as_object()
            .unwrap()
            .clone()
    );
    assert_eq!(
        graph.nodes[7].meta,
        json!({"prompt": "triage-finding"})
            .as_object()
            .unwrap()
            .clone()
    );
    assert_eq!(
        graph.nodes[9].meta,
        json!({"check": "more"}).as_object().unwrap().clone()
    );
    assert_eq!(
        graph.nodes[11].meta,
        json!({"action": "fs.write"}).as_object().unwrap().clone()
    );
    assert!(graph.nodes[0].meta.is_empty());

    let lines: Vec<_> = src.lines().collect();
    for node in &graph.nodes {
        assert!(node.line_start >= 1 && node.line_end >= node.line_start);
        assert!(node.line_end <= lines.len());
        let needle = match node.kind {
            NodeKind::Entry => "workflow.main",
            NodeKind::Exit => "end",
            NodeKind::Branch if node.label.starts_with("elseif") => "elseif",
            NodeKind::Branch => "if",
            NodeKind::Loop if node.label.starts_with("for") => "for",
            NodeKind::Loop if node.label.starts_with("while") => "while",
            NodeKind::Loop => "repeat",
            NodeKind::Capability if node.label.starts_with("shell") => "shell.run",
            NodeKind::Capability if node.label.starts_with("fs.write") => "fs.write",
            NodeKind::Capability if node.label.starts_with("fs.read") => "fs.read",
            NodeKind::Capability => "http.request",
            NodeKind::Judge => "judge",
            NodeKind::Permission => "permissions",
            NodeKind::Subworkflow => "workflow.run",
            NodeKind::Agent => "agent.run",
            NodeKind::Step => "step(",
            NodeKind::Check => "check.record",
            NodeKind::Return => "return",
        };
        assert!(
            lines[node.line_start - 1..=node.line_end - 1]
                .iter()
                .any(|line| line.contains(needle)),
            "{needle} not in {}:{:?} for {}",
            node.line_start,
            &lines[node.line_start - 1..=node.line_end - 1],
            node.label
        );
    }

    let mermaid = graph.to_mermaid();
    assert!(mermaid.starts_with("flowchart TD\n"));
    assert!(mermaid.contains("n2{\"if a\"}"));
    assert!(mermaid.contains("n7([\"for _, f in ipairs(findings)\"])"));
    assert!(mermaid.contains("n1 --> n2"));
    assert!(mermaid.contains("n2 -->|true| n3"));
    assert!(mermaid.contains("n2 -->|false| n4"));
    assert!(mermaid.contains("n7 -->|loop_body| n8"));
    assert!(mermaid.contains("n8 -->|loop_back| n7"));
    assert!(mermaid.contains("n7 -->|loop_exit| n9"));
    assert!(mermaid.contains("n16((\"exit\"))"));
}

#[test]
fn step_labels_use_only_adjacent_luadoc_on_the_calling_statement() {
    let graph = graph_of(
        r#"function workflow.main()
  --- Not a step
  local route = judge { prompt = "route" }
  --- Choose a workflow
  --- Match this task.
  --- @group Routing
  --- Use the best candidate.
  local match =
    step("route_task", function() end)
  -- Not a label
  step("route_task", function() end)
  --- Too far away

  step("explore_task", function() end)
  local note = [[
  --- Not a comment]]
  step("save_note", function() end)
  if route then
    --- Publish results
    return step(route.id, function() end)
  end
end"#,
    );
    assert_eq!(graph.nodes[1].label, "judge route");
    let step = &graph.nodes[2];
    assert_eq!(step.label, "Choose a workflow");
    assert_eq!(step.meta["label"], step.label);
    assert_eq!(step.meta["id"], "route_task");
    assert_eq!(
        step.meta["description"],
        "Match this task.\nUse the best candidate."
    );
    assert_eq!(step.meta["group"], "Routing");
    assert_eq!(step.line_start, 9);
    assert_eq!(graph.nodes[3].label, "Route task");
    assert_eq!(graph.nodes[4].label, "Explore task");
    assert_eq!(graph.nodes[5].label, "Save note");
    assert_eq!(graph.nodes[6].label, "if route");
    assert_eq!(graph.nodes[7].label, "Publish results");
    assert!(!graph.nodes[7].meta.contains_key("id"));
    assert!(graph.to_mermaid().contains("Choose a workflow"));
}

#[test]
fn steps_reconnect_alternatives_and_cycles_without_duplicate_edges() {
    let graph = graph_of(
        r#"function workflow.main()
  step("start", function()
    agent.run("work")
    judge { prompt = "rate" }
    fs.read("input")
  end)
  while waiting do check.record("busy", true) end
  if ready then
    workflow.run("child")
  else
    permissions.request { action = "fs.write" }
  end
  step("finish", function() end)
end"#,
    );
    assert_eq!(graph.filtered(GraphView::Detailed), graph);
    let steps = graph.filtered(GraphView::Steps);
    assert_eq!(
        steps.nodes.iter().map(|node| node.kind).collect::<Vec<_>>(),
        [
            NodeKind::Entry,
            NodeKind::Step,
            NodeKind::Subworkflow,
            NodeKind::Step,
            NodeKind::Exit
        ]
    );
    let edges: Vec<_> = steps
        .edges
        .iter()
        .map(|edge| (edge.from.as_str(), edge.to.as_str()))
        .collect();
    assert_eq!(
        edges,
        [
            ("n1", "n2"),
            ("n2", "n9"),
            ("n2", "n11"),
            ("n9", "n11"),
            ("n11", "n12")
        ]
    );
}

#[test]
fn step_edges_keep_branches_and_loop_directions_but_not_ambiguous_choices() {
    let steps = graph_of(
        r#"function workflow.main()
  if ready then step("a", function() end) else step("b", function() end) end
  while again do step("retry", function() end) end
  if done then print("done") end
  step("finish", function() end)
end"#,
    )
    .filtered(GraphView::Steps);
    let kinds = |index: usize| {
        steps
            .edges
            .iter()
            .filter(|e| e.from == steps.nodes[index].id)
            .map(|e| e.kind)
            .collect::<Vec<_>>()
    };
    assert_eq!(kinds(0), [EdgeKind::True, EdgeKind::False]);
    assert_eq!(kinds(1), [EdgeKind::LoopBody, EdgeKind::Next]);
    assert_eq!(kinds(3), [EdgeKind::LoopBack, EdgeKind::Next]);
    assert_eq!(kinds(4), [EdgeKind::Next]);
}

#[test]
fn step_free_graph_falls_back_to_humanized_action_nodes() {
    let graph = graph_of(
        r#"function workflow.main()
  agent.run("read_issue")
  judge { prompt = "rank-issues" }
  workflow.run("prepare_reply")
  permissions.request { action = "fs.write" }
  check.record("done", true)
  return fs.read("reply")
end"#,
    )
    .filtered(GraphView::Steps);
    assert_eq!(
        graph
            .nodes
            .iter()
            .map(|node| node.label.as_str())
            .collect::<Vec<_>>(),
        [
            "workflow.main",
            "Read issue",
            "Rank issues",
            "Prepare reply",
            "Fs write",
            "Fs read",
            "exit"
        ]
    );
    assert_eq!(graph.edges.len(), graph.nodes.len() - 1);
}

#[test]
fn nested_step_returns_resume_the_enclosing_block() {
    let graph = graph_of(
        r#"function workflow.main()
  step("outer", function()
    step("inner", function()
      return workflow.run("child")
    end)
    return judge { prompt = "review" }
  end)
  check.record("complete", true)
end"#,
    );
    assert_eq!(
        graph.nodes.iter().map(|n| n.kind).collect::<Vec<_>>(),
        [
            NodeKind::Entry,
            NodeKind::Step,
            NodeKind::Step,
            NodeKind::Subworkflow,
            NodeKind::Return,
            NodeKind::Judge,
            NodeKind::Return,
            NodeKind::Check,
            NodeKind::Exit
        ]
    );
    assert_eq!(graph.edges.len(), graph.nodes.len() - 1);
    for (pair, edge) in graph.nodes.windows(2).zip(&graph.edges) {
        assert_eq!(edge.from, pair[0].id);
        assert_eq!(edge.to, pair[1].id);
    }
}

#[test]
fn expansion_resolves_nested_step_children_and_stops_at_cycles() {
    let tmp = tempfile::tempdir().unwrap();
    let root = Utf8Path::from_path(tmp.path()).unwrap();
    std::fs::write(
        root.join("lazyhand.toml"),
        "[workspace]\nworkflows = ['.', 'workflows/*']\n",
    )
    .unwrap();
    for (path, name, body) in [
        (
            ".",
            "root",
            r#"
                step("delegate", function()
                  return workflow.run("child")
                end)
                workflow.run(inputs.target)
                workflow.run("missing")
                workflow.run("./_drafts/draft")
            "#,
        ),
        (
            "workflows/child",
            "child",
            r#"
                step("submit", function() return workflow.run("./nested") end)
            "#,
        ),
        (
            "workflows/child/nested",
            "nested",
            r#"
                agent.run("inspect_issue")
                workflow.run("root")
            "#,
        ),
        ("_drafts/draft", "draft", "return {}"),
    ] {
        let dir = root.join(path);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            format!("schema: lazyhand/1\nname: {name}\nversion: 0.1.0\n"),
        )
        .unwrap();
        std::fs::write(
            dir.join("workflow.lua"),
            format!("function workflow.main(inputs)\n{body}\nend"),
        )
        .unwrap();
    }
    let pkg = WorkflowPackage::load(root).unwrap();
    let plain = build_graph(&pkg).unwrap();
    assert!(!serde_json::to_string(&plain).unwrap().contains("subgraph"));
    let graph = build_expanded_graph(&pkg)
        .unwrap()
        .filtered(GraphView::Steps);
    let child = graph.nodes[2].subgraph.as_ref().unwrap();
    assert_eq!(child.workflow, "child");
    assert!(graph.nodes[3..].iter().all(|node| node.subgraph.is_none()));
    let nested = child.nodes[2].subgraph.as_ref().unwrap();
    assert_eq!(nested.workflow, "nested");
    assert_eq!(nested.nodes[1].label, "Inspect issue");
    assert!(nested.nodes[2].subgraph.is_none());
    let mermaid = graph.to_mermaid();
    assert!(mermaid.contains("subgraph n3["));
    assert!(mermaid.contains("n3_n3_n1 --> n3_n3_n2"));
}

#[test]
fn workflow_run_is_a_subworkflow_node() {
    let graph = graph_of(
        r#"function workflow.main(inputs)
  local child = workflow.run("./sub/child", { repo = inputs.repo })
  return child.output
end
"#,
    );
    let node = graph
        .nodes
        .iter()
        .find(|node| node.kind == NodeKind::Subworkflow)
        .expect("subworkflow node");
    assert_eq!(node.label, "workflow.run ./sub/child");
    assert_eq!(
        node.meta.get("target").and_then(|v| v.as_str()),
        Some("./sub/child")
    );
    let mermaid = graph.to_mermaid();
    assert!(
        mermaid.contains("[[\"workflow.run ./sub/child\"]]"),
        "{mermaid}"
    );
}

#[test]
fn agent_run_carries_prompt_and_static_allow() {
    let graph = graph_of(
        r#"function workflow.main(inputs)
  local report = agent.run("investigate", {
    inputs = { task = inputs.task },
    allow = { "fs.read", "shell.run" },
    max_steps = 4,
  })
  return report.artifact
end
"#,
    );
    let node = graph
        .nodes
        .iter()
        .find(|node| node.kind == NodeKind::Agent)
        .expect("agent node");
    assert_eq!(node.label, "agent.run investigate");
    assert_eq!(
        node.meta.get("prompt_id").and_then(|v| v.as_str()),
        Some("investigate")
    );
    assert_eq!(
        node.meta.get("allow").cloned(),
        Some(json!(["fs.read", "shell.run"]))
    );
    let mermaid = graph.to_mermaid();
    assert!(
        mermaid.contains("{{\"agent.run investigate\"}}"),
        "{mermaid}"
    );

    let dynamic = graph_of(
        r#"function workflow.main(inputs)
  return agent.run(inputs.prompt, { allow = inputs.allow })
end
"#,
    );
    let dynamic_node = dynamic
        .nodes
        .iter()
        .find(|node| node.kind == NodeKind::Agent)
        .expect("agent node");
    assert!(dynamic_node.meta.get("prompt_id").is_none());
    assert!(dynamic_node.meta.get("allow").is_none());
    assert_eq!(dynamic_node.label, "agent.run");
}

#[test]
fn input_requests_are_capabilities_without_values_or_defaults() {
    let graph = graph_of(
        r#"function workflow.main(inputs)
  local reply = input.ask { prompt = "Your name?", secret = true, default = "hidden" }
  input.ask({ prompt = inputs.question })
end"#,
    );
    let first = &graph.nodes[1];
    assert_eq!(first.kind, NodeKind::Capability);
    assert_eq!(first.label, "input.ask Your name?");
    assert_eq!(first.meta["capability"], "input");
    assert_eq!(first.meta["action"], "input.ask");
    assert_eq!(first.meta["prompt"], "Your name?");
    assert!(!first.meta.contains_key("default"));
    assert_eq!(graph.nodes[2].label, "input.ask");
    assert!(!graph.nodes[2].meta.contains_key("prompt"));
    assert_eq!(graph.filtered(GraphView::Steps).nodes.len(), 4);
}

#[test]
fn mcp_calls_are_capability_nodes() {
    let graph = graph_of(
        r#"function workflow.main()
  local tools = mcp.list("github")
  local hits = mcp.search("pull")
  return mcp.call("github", "get_pull_request", { id = 1 })
end
"#,
    );
    let labels: Vec<_> = graph.nodes.iter().map(|node| node.label.as_str()).collect();
    assert!(labels.contains(&"mcp.list github"), "{labels:?}");
    assert!(labels.contains(&"mcp.search pull"), "{labels:?}");
    assert!(
        labels.contains(&"mcp.call github.get_pull_request"),
        "{labels:?}"
    );
    let call = graph
        .nodes
        .iter()
        .find(|node| node.label == "mcp.call github.get_pull_request")
        .unwrap();
    assert_eq!(
        call.meta.get("server").and_then(|v| v.as_str()),
        Some("github")
    );
    assert_eq!(
        call.meta.get("tool").and_then(|v| v.as_str()),
        Some("get_pull_request")
    );
    assert!(
        graph
            .to_mermaid()
            .contains("mcp.call github.get_pull_request")
    );
}

#[test]
fn lua55_global_and_named_vararg_still_parse() {
    let graph = graph_of(
        r#"global limit = 3
global function hint()
  return 1
end
function workflow.main(...args)
  if args.n > limit then
    return { big = true }
  end
  return { n = args.n }
end
"#,
    );
    assert!(graph.nodes.iter().any(|node| node.kind == NodeKind::Return));
    assert!(graph.nodes.iter().any(|node| node.kind == NodeKind::Branch));
    assert_eq!(graph.nodes[0].label, "workflow.main");
}

#[test]
fn input_plan_and_drafts_calls_are_capability_nodes() {
    let graph = graph_of(
        r#"function workflow.main(inputs)
  input.plan { title = "Ship plan", content = "body" }
  input.plan { title = inputs.title, content = "body" }
  drafts.write("demo", "workflow.lua", "return {}")
  drafts.check("demo")
  drafts.test(inputs.slug)
end
"#,
    );
    assert_eq!(graph.nodes[1].kind, NodeKind::Capability);
    assert_eq!(graph.nodes[1].label, "input.plan Ship plan");
    assert_eq!(graph.nodes[1].meta["capability"], "input");
    assert_eq!(graph.nodes[1].meta["action"], "input.plan");
    assert_eq!(graph.nodes[1].meta["title"], "Ship plan");

    assert_eq!(graph.nodes[2].kind, NodeKind::Capability);
    assert_eq!(graph.nodes[2].label, "input.plan");
    assert_eq!(graph.nodes[2].meta["action"], "input.plan");
    assert!(!graph.nodes[2].meta.contains_key("title"));

    assert_eq!(graph.nodes[3].kind, NodeKind::Capability);
    assert_eq!(graph.nodes[3].label, "drafts.write demo/workflow.lua");
    assert_eq!(graph.nodes[3].meta["capability"], "drafts");
    assert_eq!(graph.nodes[3].meta["action"], "drafts.write");
    assert_eq!(graph.nodes[3].meta["name"], "demo");
    assert_eq!(graph.nodes[3].meta["path"], "workflow.lua");

    assert_eq!(graph.nodes[4].kind, NodeKind::Capability);
    assert_eq!(graph.nodes[4].label, "drafts.check demo");
    assert_eq!(graph.nodes[4].meta["action"], "drafts.check");
    assert_eq!(graph.nodes[4].meta["name"], "demo");

    assert_eq!(graph.nodes[5].kind, NodeKind::Capability);
    assert_eq!(graph.nodes[5].label, "drafts.test");
    assert_eq!(graph.nodes[5].meta["action"], "drafts.test");
    assert!(!graph.nodes[5].meta.contains_key("name"));
}

#[test]
fn local_helpers_expand_with_caller_returns_luadoc_and_step_owner() {
    let graph = graph_of(
        r#"local function leaf(prompt)
  local res = agent.run(prompt, { allow = {} })
  if res.ok then
    return res
  end
  return { ok = false }
end

local function pipeline(prompt)
  --- Run inner phase
  --- Detailed docs.
  --- @group Phase
  return step("inner_phase", function()
    return leaf(prompt)
  end)
end

function workflow.main()
  local first = pipeline("alpha")
  step("inline_step", function()
    fs.read("local.txt")
  end)
  return pipeline("beta")
end
"#,
    );
    let steps: Vec<_> = graph
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Step && node.meta["id"] == "inner_phase")
        .collect();
    assert_eq!(steps.len(), 2);
    for step in &steps {
        assert_eq!(step.label, "Run inner phase");
        assert_eq!(step.meta["description"], "Detailed docs.");
        assert_eq!(step.meta["group"], "Phase");
        assert_eq!(step.line_start, 13);
        assert!(!step.meta.contains_key("step_owner"));
    }

    let agents: Vec<_> = graph
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Agent)
        .collect();
    assert_eq!(agents.len(), 2);
    assert_eq!(agents[0].meta["prompt_id"], "alpha");
    assert_eq!(agents[0].line_start, 2);
    assert_eq!(agents[0].meta["step_owner"], json!(steps[0].id));
    assert_eq!(agents[1].meta["prompt_id"], "beta");
    assert_eq!(agents[1].line_start, 2);
    assert_eq!(agents[1].meta["step_owner"], json!(steps[1].id));

    let inline_read = graph
        .nodes
        .iter()
        .find(|node| node.label == "fs.read local.txt")
        .expect("inline fs.read");
    assert!(!inline_read.meta.contains_key("step_owner"));

    let exit = graph
        .nodes
        .iter()
        .find(|node| node.kind == NodeKind::Exit)
        .expect("exit");
    let first_leaf_returns: Vec<_> = graph
        .nodes
        .iter()
        .filter(|node| {
            node.kind == NodeKind::Return
                && (node.line_start == 4 || node.line_start == 6)
                && node.meta.get("step_owner") == Some(&json!(steps[0].id))
        })
        .collect();
    assert_eq!(first_leaf_returns.len(), 2);
    for ret in first_leaf_returns {
        assert!(
            !graph
                .edges
                .iter()
                .any(|edge| edge.from == ret.id && edge.to == exit.id),
            "helper return {} must flow to caller, not workflow exit",
            ret.id
        );
    }
}

#[test]
fn helper_expansion_skips_pure_uncalled_shadowed_reassigned_and_cycles() {
    let graph = graph_of(
        r#"local function pure_helper(x)
  if x then
    return 1
  end
  return 2
end

local function uncalled_helper()
  agent.run("never_called")
end

local function shadowed_fn()
  agent.run("shadowed")
end

local function reassigned_fn()
  agent.run("reassigned")
end

function global_helper()
  agent.run("global")
end

local function rec(n)
  agent.run("recursive")
  if n > 0 then
    return rec(n - 1)
  end
end

function workflow.main(inputs)
  local v = pure_helper(inputs.x)
  local function shadowed_fn()
    return 0
  end
  shadowed_fn()
  reassigned_fn = function() return 1 end
  reassigned_fn()
  global_helper()
  rec(3)
  return v
end
"#,
    );
    let prompts: Vec<_> = graph
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Agent)
        .filter_map(|node| node.meta.get("prompt_id").and_then(|v| v.as_str()))
        .collect();
    assert_eq!(prompts, vec!["recursive"]);
    assert!(
        !graph.nodes.iter().any(|node| node.line_start <= 5),
        "pure helper should not produce nodes"
    );
}

#[test]
fn helper_expansion_bounds_diamond_dag() {
    let graph = graph_of(
        r#"local function h0()
  agent.run("leaf")
end
local function h1() h0() h0() end
local function h2() h1() h1() end
local function h3() h2() h2() end
local function h4() h3() h3() end
local function h5() h4() h4() end
local function h6() h5() h5() end
function workflow.main()
  h6()
  return { ok = true }
end
"#,
    );
    assert!(graph.nodes.len() <= 1040);
    assert!(graph.nodes.iter().any(|node| node.kind == NodeKind::Agent));
    assert!(graph.nodes.iter().any(|node| node.kind == NodeKind::Exit));
}

#[test]
fn authoring_guard_branches_are_tagged_without_filtering() {
    let graph = graph_of(
        r#"local function dispatch(policy)
  if policy.authoring then
    agent.run("author")
  else
    agent.run("normal")
  end
end

function workflow.main(inputs)
  local policy = introspect.policy()
  if policy.authoring then
    agent.run("a1")
  else
    agent.run("a2")
  end
  if not policy.authoring then
    agent.run("b1")
  end
  if introspect.policy().authoring then
    agent.run("c1")
  end
  if not introspect.policy().authoring then
    agent.run("d1")
  end
  if policy.authoring == false then
    agent.run("e1")
  end
  if inputs.other then
    agent.run("f1")
  elseif policy.authoring then
    agent.run("f2")
  end
  dispatch(policy)
  if policy.authoring and inputs.fast then
    agent.run("compound")
  end
  local fake = inputs.policy
  if fake.authoring then
    agent.run("fake")
  end
  policy = inputs.override
  if policy.authoring then
    agent.run("reassigned")
  end
end
"#,
    );
    let tagged: Vec<_> = graph
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Branch)
        .map(|node| {
            (
                node.label.as_str(),
                node.meta.get("authoring_when").and_then(|v| v.as_bool()),
            )
        })
        .collect();
    assert_eq!(
        tagged,
        vec![
            ("if policy.authoring", Some(true)),
            ("if not policy.authoring", Some(false)),
            ("if introspect.policy().authoring", Some(true)),
            ("if not introspect.policy().authoring", Some(false)),
            ("if policy.authoring == false", Some(false)),
            ("if inputs.other", None),
            ("elseif policy.authoring", Some(true)),
            ("if policy.authoring", Some(true)),
            ("if policy.authoring and inputs.fast", None),
            ("if fake.authoring", None),
            ("if policy.authoring", None),
        ]
    );
    let first_guard = &graph.nodes[1];
    assert!(
        graph
            .edges
            .iter()
            .any(|edge| edge.from == first_guard.id && edge.kind == EdgeKind::True)
    );
    assert!(
        graph
            .edges
            .iter()
            .any(|edge| edge.from == first_guard.id && edge.kind == EdgeKind::False)
    );
}

#[test]
fn step_direct_helper_callbacks_resolve_two_and_three_arg_forms() {
    let graph = graph_of(
        r#"local function worker()
  return agent.run("work", { allow = {} })
end

function workflow.main(inputs)
  step("two_arg", worker)
  step("three_arg", inputs, worker)
end
"#,
    );
    let two = graph
        .nodes
        .iter()
        .find(|node| node.kind == NodeKind::Step && node.meta["id"] == "two_arg")
        .expect("two_arg step");
    let three = graph
        .nodes
        .iter()
        .find(|node| node.kind == NodeKind::Step && node.meta["id"] == "three_arg")
        .expect("three_arg step");
    let agents: Vec<_> = graph
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Agent)
        .collect();
    assert_eq!(agents.len(), 2);
    assert_eq!(agents[0].meta["step_owner"], json!(two.id));
    assert_eq!(agents[1].meta["step_owner"], json!(three.id));
}

#[test]
fn self_evolving_workflow_template_expands_authoring_and_drafting_helpers() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../lazyhand-cli/templates/self-evolving-workflow/workflows/root/workflow.lua"
    );
    let src = std::fs::read_to_string(path).unwrap_or_else(|err| panic!("{path}: {err}"));
    let graph = graph_of(&src);

    let guard = graph
        .nodes
        .iter()
        .find(|node| {
            node.kind == NodeKind::Branch && node.meta.get("authoring_when") == Some(&json!(true))
        })
        .expect("if policy.authoring guard");
    assert!(
        graph
            .edges
            .iter()
            .any(|edge| edge.from == guard.id && edge.kind == EdgeKind::True)
    );
    assert!(
        graph
            .edges
            .iter()
            .any(|edge| edge.from == guard.id && edge.kind == EdgeKind::False)
    );

    let all_plan_steps: Vec<_> = graph
        .nodes
        .iter()
        .filter(|node| {
            node.kind == NodeKind::Step && node.meta.get("id") == Some(&json!("plan_workflow"))
        })
        .collect();
    assert_eq!(all_plan_steps.len(), 3);
    for step in all_plan_steps {
        assert_eq!(step.label, "Collaborate on the workflow plan");
        assert_eq!(step.meta["group"], "Planning");
    }

    assert!(
        !graph
            .nodes
            .iter()
            .any(|node| (15..=43).contains(&node.line_start)),
        "pure helpers (non_empty/promoted_candidates/add_slug/budget) should not produce nodes"
    );

    let authoring = graph.for_authoring(true);
    let authoring_nodes = &authoring.nodes;
    let authoring_step_ids: Vec<_> = authoring_nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Step)
        .filter_map(|node| node.meta.get("id").and_then(|v| v.as_str()))
        .collect();
    assert_eq!(
        authoring_step_ids,
        vec![
            "plan_workflow",
            "draft_workflow",
            "validate_drafts",
            "review_drafts",
        ]
    );

    let find_step = |step_id: &str| {
        authoring_nodes
            .iter()
            .find(|node| {
                node.kind == NodeKind::Step && node.meta.get("id") == Some(&json!(step_id))
            })
            .unwrap_or_else(|| panic!("missing step {step_id}"))
    };
    let plan = find_step("plan_workflow");
    assert_eq!(plan.label, "Collaborate on the workflow plan");
    assert_eq!(plan.meta["group"], "Planning");
    assert!(!plan.meta.contains_key("step_owner"));

    let draft = find_step("draft_workflow");
    assert_eq!(draft.label, "Draft requested workflow");
    assert_eq!(draft.meta["group"], "Drafting");
    assert!(!draft.meta.contains_key("step_owner"));

    let validate = find_step("validate_drafts");
    assert_eq!(validate.label, "Validate drafts");
    assert_eq!(validate.meta["group"], "Drafting");
    assert_eq!(validate.meta["step_owner"], json!(draft.id));

    let review = find_step("review_drafts");
    assert_eq!(review.label, "Review drafts");
    assert_eq!(review.meta["group"], "Drafting");
    assert_eq!(review.meta["step_owner"], json!(draft.id));

    assert!(authoring_nodes.iter().any(|node| {
        node.kind == NodeKind::Agent
            && node.meta.get("prompt_id") == Some(&json!("brainstorm"))
            && node.meta.get("step_owner") == Some(&json!(plan.id))
            && node.line_start < plan.line_start
    }));
    assert!(authoring_nodes.iter().any(|node| {
        node.kind == NodeKind::Capability
            && node.meta.get("action") == Some(&json!("input.plan"))
            && node.meta.get("step_owner") == Some(&json!(plan.id))
            && node.line_start < plan.line_start
    }));
    assert!(authoring_nodes.iter().any(|node| {
        node.kind == NodeKind::Agent
            && node.meta.get("prompt_id") == Some(&json!("criteria"))
            && node.meta.get("step_owner") == Some(&json!(draft.id))
    }));
    assert!(authoring_nodes.iter().any(|node| {
        node.kind == NodeKind::Agent
            && node.meta.get("prompt_id") == Some(&json!("evolve"))
            && node.meta.get("step_owner") == Some(&json!(draft.id))
    }));
    assert!(authoring_nodes.iter().any(|node| {
        node.kind == NodeKind::Capability
            && node.meta.get("action") == Some(&json!("drafts.check"))
            && node.meta.get("step_owner") == Some(&json!(validate.id))
    }));
    assert!(authoring_nodes.iter().any(|node| {
        node.kind == NodeKind::Capability
            && node.meta.get("action") == Some(&json!("drafts.test"))
            && node.meta.get("step_owner") == Some(&json!(validate.id))
    }));
    assert!(authoring_nodes.iter().any(|node| {
        node.kind == NodeKind::Agent
            && node.meta.get("prompt_id") == Some(&json!("acceptance"))
            && node.meta.get("step_owner") == Some(&json!(review.id))
    }));
}
