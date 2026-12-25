use std::sync::Arc;
use std::time::Duration;

use camino::Utf8Path;
use indexmap::IndexMap;
use lazyhand_format::WorkflowPackage;
use lazyhand_policy::AutoChannel;
use lazyhand_providers::{GrokCliProvider, ProviderRegistry};
use lazyhand_secrets::MapSecretProvider;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{RunOptions, RunStatus, Runtime};

const PROMPT: &str = r#"---
name: investigate
inputs:
  task: { type: string, max_chars: 200, sensitive: true }
output:
  type: object
  additionalProperties: false
  required: [summary]
  properties:
    summary: { type: string }
---
Task: {{ task }}
"#;

const LUA: &str = r#"
function workflow.main(inputs)
  return agent.run("investigate", {
    inputs = { task = inputs.task },
    allow = inputs.allow or { "fs.read", "introspect.run" },
    max_steps = 4,
    timeout_ms = inputs.timeout_ms,
  })
end
"#;

const MANIFEST: &str = r#"
schema: lazyhand/1
name: grok-cli
version: 0.1.0
inputs:
  task: { type: string, required: true, sensitive: true }
  allow: { type: array }
  timeout_ms: { type: integer }
limits:
  timeout: 20s
  folders:
    read: ["./"]
    write: ["./"]
grants:
  - action: introspect.run
providers:
  default: grok
  allow: [grok]
approvals:
  default_channel: terminal
  channels:
    terminal: { type: terminal, timeout: 5s }
  rules:
    - action: fs.read
      channel: terminal
"#;

fn fake_grok(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("fake-grok");
    std::fs::write(
        &path,
        r#"#!/bin/sh
python3 - <<'PY'
import json, os
PY
env | cut -d= -f1 | sort > fake-grok-env.keys
exec python3 "$(dirname "$0")/fake-grok.py" "$@"
"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("fake-grok.py"),
        r#"#!/usr/bin/env python3
import json, os, sys, time, urllib.request

log = {
    "argv": sys.argv[1:],
    "env": [line.strip() for line in open("fake-grok-env.keys") if line.strip()],
    "grok_home": os.environ.get("GROK_HOME"),
    "home": os.environ.get("HOME"),
    "cwd": os.getcwd(),
}
open("fake-grok-observed.json", "w").write(json.dumps(log))
open("fake-grok-calls.log", "a").write(json.dumps(sys.argv[1:]) + "\n")

mode = "default"
if os.path.exists("fake-grok-mode"):
    mode = open("fake-grok-mode").read().strip()

if mode == "hang":
    time.sleep(30)
    sys.exit(0)

if mode == "stderr":
    sys.stderr.write("auth failed: token expired\n")
    sys.exit(1)

if mode == "reject-schema" and "--json-schema" in sys.argv:
    sys.stderr.write("outputSchema (--json-schema) does not apply to Cursor-managed inference\n")
    sys.exit(1)

if mode == "reject-override" and "--system-prompt-override" in sys.argv:
    sys.stderr.write("This session's replaced system prompt does not apply to grok-4.7 on Cursor-managed inference\n")
    sys.stderr.write("Error: max turns reached\n")
    sys.exit(1)

import tomllib
cfg = tomllib.loads(open(os.path.join(os.environ["GROK_HOME"], "config.toml")).read())
server = cfg["mcp_servers"]["lazyhand"]
url = server["url"]
token = server["headers"]["Authorization"].split(" ", 1)[1]
assert cfg["compat"]["claude"]["mcps"] is False
assert cfg["compat"]["cursor"]["mcps"] is False
assert cfg["workflows"]["enabled"] is False

def rpc(method, params):
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode()
    req = urllib.request.Request(url, data=body, method="POST")
    req.add_header("content-type", "application/json")
    req.add_header("authorization", "Bearer " + token)
    with urllib.request.urlopen(req, timeout=15) as resp:
        return json.loads(resp.read().decode())

listed = rpc("tools/list", {})
open("fake-grok-tools.json", "w").write(json.dumps(listed))

def emit(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

emit({"type": "system/init", "model": "grok"})
emit({"type": "thinking", "data": "working"})

if mode == "deny":
    call = rpc("tools/call", {"name": "fs_write", "arguments": {"path": "./nope.txt", "content": "x"}})
elif mode == "introspect":
    call = rpc("tools/call", {"name": "introspect_run", "arguments": {}})
elif mode == "secret":
    call = rpc("tools/call", {"name": "fs_read", "arguments": {"path": "./secret.txt"}})
else:
    call = rpc("tools/call", {"name": "fs_read", "arguments": {"path": "./note.txt"}})

open("fake-grok-call.json", "w").write(json.dumps(call))
emit({"type": "tool_call", "name": "fs_read"})
emit({"type": "assistant", "text": "done", "model": "grok", "usage": {"input_tokens": 3, "output_tokens": 2}})

schema = "--json-schema" in sys.argv
result = {"summary": "from-cli"}
if mode == "schema-in-output":
    result = {"summary": "from-cli --json-schema"}
if mode == "secret":
    text = call.get("result", {}).get("content", [{}])[0].get("text", "")
    result = {"summary": text}
payload = {
    "type": "result",
    "subtype": "success",
    "result": json.dumps(result) if not schema else "{}",
    "usage": {"input_tokens": 3, "output_tokens": 2},
    "num_turns": 1,
}
if schema:
    payload["structured_output"] = result
emit(payload)
"#,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for file in [&path, &dir.join("fake-grok.py")] {
            let mut perms = std::fs::metadata(file).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(file, perms).unwrap();
        }
    }
    path
}

fn workflow(tmp: &std::path::Path) -> WorkflowPackage {
    std::fs::write(tmp.join("note.txt"), "hello-from-file").unwrap();
    std::fs::write(tmp.join("secret.txt"), "SECRET_TASK_VALUE").unwrap();
    std::fs::create_dir_all(tmp.join("prompts")).unwrap();
    std::fs::write(tmp.join("prompts/investigate.md"), PROMPT).unwrap();
    std::fs::write(tmp.join("manifest.yaml"), MANIFEST).unwrap();
    std::fs::write(tmp.join("workflow.lua"), LUA).unwrap();
    WorkflowPackage::load(Utf8Path::from_path(tmp).unwrap()).unwrap()
}

fn runtime(command: &std::path::Path) -> Runtime {
    runtime_model(command, "grok")
}

fn runtime_model(command: &std::path::Path, model: &str) -> Runtime {
    let mut reg = ProviderRegistry::new();
    reg.register(
        "grok",
        Arc::new(GrokCliProvider::new(
            "grok",
            command.to_string_lossy(),
            model,
        )),
    );
    Runtime::new(reg, Arc::new(MapSecretProvider::new()))
}

#[tokio::test]
async fn grok_cli_bridges_tools_flags_env_schema_and_cleanup() {
    let tmp = tempfile::tempdir().unwrap();
    let command = fake_grok(tmp.path());
    let pkg = workflow(tmp.path());
    let sink = lazyhand_telemetry::MemoryEventSink::new();
    let asks = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let channel = Arc::new(CountingAllow {
        asks: Arc::clone(&asks),
    });
    let res = runtime(&command)
        .run(
            &pkg,
            RunOptions {
                inputs: IndexMap::from([("task".into(), json!("SECRET_TASK_VALUE"))]),
                approval_channel: Some(channel),
                event_sinks: vec![Arc::new(sink.clone())],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(res.status, RunStatus::Ok, "grok CLI bridge run failed");
    assert_eq!(res.outputs["artifact"]["summary"], json!("from-cli"));
    assert_eq!(res.outputs["steps"][0]["ok"], json!(true));
    assert_eq!(asks.load(std::sync::atomic::Ordering::SeqCst), 1);

    let observed: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(tmp.path().join("fake-grok-observed.json")).unwrap(),
    )
    .unwrap();
    let argv = observed["argv"].as_array().unwrap();
    let joined = argv
        .iter()
        .filter_map(|v| v.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    for flag in [
        "--system-prompt-override",
        "--output-format",
        "stream-json",
        "--disallowed-tools",
        "run_terminal_command",
        "--no-subagents",
        "--no-plan",
        "--disable-web-search",
        "--no-memory",
        "--permission-mode",
        "default",
        "MCPTool(lazyhand__*)",
        "--json-schema",
        "--max-turns",
    ] {
        assert!(joined.contains(flag), "missing {flag} in {joined}");
    }
    assert!(!joined.contains("search_tool") && !joined.contains("use_tool"));
    let env: Vec<_> = observed["env"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    for key in &env {
        assert!(
            matches!(
                *key,
                "PATH" | "HOME" | "GROK_HOME" | "TERM" | "PWD" | "OLDPWD" | "SHLVL" | "_"
            ),
            "unexpected env {key}"
        );
    }
    let grok_home = observed["grok_home"].as_str().unwrap();
    assert_ne!(
        grok_home,
        format!("{}/.grok", observed["home"].as_str().unwrap_or(""))
    );
    assert!(
        !std::path::Path::new(grok_home).exists(),
        "temp GROK_HOME leaked: {grok_home}"
    );
    let config_check = std::fs::read_to_string(tmp.path().join("fake-grok-tools.json")).unwrap();
    assert!(config_check.contains("fs_read"), "{config_check}");
    assert!(!config_check.contains("fs_write"), "{config_check}");

    let events = sink.snapshot();
    assert!(events.iter().any(|event| event.event == "agent.start"));
    assert!(events.iter().any(|event| event.event == "agent.turn"));
    assert!(events.iter().any(|event| event.event == "usage.updated"));
    assert!(events.iter().any(|event| event.event == "agent.end"));
    assert!(
        events.iter().any(|event| {
            event.event == "capability.started" && event.data["action"] == "fs.read"
        })
    );
    assert!(
        events
            .iter()
            .any(|event| event.event == "approval.requested")
    );

    let mut projector =
        lazyhand_telemetry::GraphProjector::new(lazyhand_format::build_graph(&pkg).unwrap());
    for event in &events {
        projector.apply(event);
    }
    let snapshot = projector.snapshot(lazyhand_format::GraphView::Detailed);
    let agent = snapshot
        .nodes
        .iter()
        .find(|node| node.node.kind == lazyhand_format::NodeKind::Agent)
        .expect("agent node");
    let calls = agent.subgraph.as_ref().expect("tool subgraph");
    assert!(
        calls
            .nodes
            .iter()
            .any(|node| node.node.label.contains("fs.read")),
        "{calls:?}"
    );
}

#[tokio::test]
async fn grok_cli_redacts_secrets_and_bridges_introspect() {
    let tmp = tempfile::tempdir().unwrap();
    let command = fake_grok(tmp.path());
    let pkg = workflow(tmp.path());
    std::fs::write(tmp.path().join("fake-grok-mode"), "secret").unwrap();
    let secret = runtime(&command)
        .run(
            &pkg,
            RunOptions {
                inputs: IndexMap::from([("task".into(), json!("SECRET_TASK_VALUE"))]),
                approval_channel: Some(Arc::new(AutoChannel::allow())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(secret.status, RunStatus::Ok, "secret redaction run failed");
    let summary = secret.outputs["artifact"]["summary"].as_str().unwrap();
    assert!(
        !summary.contains("SECRET_TASK_VALUE"),
        "secret leaked through bridge"
    );
    let call: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(tmp.path().join("fake-grok-call.json")).unwrap(),
    )
    .unwrap();
    let blob = call.to_string();
    assert!(
        !blob.contains("SECRET_TASK_VALUE"),
        "secret leaked in MCP tool result"
    );

    std::fs::write(tmp.path().join("fake-grok-mode"), "introspect").unwrap();
    let intro = runtime(&command)
        .run(
            &pkg,
            RunOptions {
                inputs: IndexMap::from([("task".into(), json!("look"))]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(intro.status, RunStatus::Ok, "introspect bridge run failed");
    assert_eq!(intro.outputs["steps"][0]["tool"], json!("introspect.run"));
    assert_eq!(intro.outputs["steps"][0]["ok"], json!(true));
}

#[tokio::test]
async fn grok_cli_rejects_tools_outside_allow_and_cancels() {
    let tmp = tempfile::tempdir().unwrap();
    let command = fake_grok(tmp.path());
    let pkg = workflow(tmp.path());
    std::fs::write(tmp.path().join("fake-grok-mode"), "deny").unwrap();
    let denied = runtime(&command)
        .run(
            &pkg,
            RunOptions {
                inputs: IndexMap::from([("task".into(), json!("look"))]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        denied.status,
        RunStatus::Ok,
        "deny-path grok CLI run failed"
    );
    let call: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(tmp.path().join("fake-grok-call.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        call["result"]["isError"],
        json!(true),
        "tool outside allow should fail"
    );
    assert!(
        denied.outputs["steps"].as_array().unwrap().is_empty(),
        "disallowed tool should not record a step"
    );

    std::fs::write(tmp.path().join("fake-grok-mode"), "hang").unwrap();
    let cancel = CancellationToken::new();
    let cancel_run = cancel.clone();
    let pkg_cancel = pkg.clone();
    let command_cancel = command.clone();
    let handle = tokio::spawn(async move {
        runtime(&command_cancel)
            .run(
                &pkg_cancel,
                RunOptions {
                    inputs: IndexMap::from([
                        ("task".into(), json!("look")),
                        ("timeout_ms".into(), json!(15_000)),
                    ]),
                    cancel: cancel_run,
                    ..Default::default()
                },
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(400)).await;
    cancel.cancel();
    let cancelled = handle.await.unwrap();
    assert!(
        cancelled.is_err()
            || cancelled
                .as_ref()
                .ok()
                .is_some_and(|res| res.status != RunStatus::Ok
                    || res.outputs["stop_reason"] == json!("cancelled")),
        "{cancelled:?}"
    );
}

#[tokio::test]
async fn grok_cli_surfaces_stderr_and_falls_back_without_json_schema() {
    let tmp = tempfile::tempdir().unwrap();
    let command = fake_grok(tmp.path());
    let pkg = workflow(tmp.path());

    std::fs::write(tmp.path().join("fake-grok-mode"), "stderr").unwrap();
    let failed = runtime(&command)
        .run(
            &pkg,
            RunOptions {
                inputs: IndexMap::from([("task".into(), json!("look"))]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(failed.status, RunStatus::Error);
    let text = failed.error.clone().unwrap_or_default();
    assert!(text.contains("auth failed: token expired"), "{text}");
    assert!(!text.contains("EOF while parsing"), "{text}");
    assert!(!text.contains("invalid_output"), "{text}");

    std::fs::write(tmp.path().join("fake-grok-mode"), "reject-schema").unwrap();
    let res = runtime(&command)
        .run(
            &pkg,
            RunOptions {
                inputs: IndexMap::from([("task".into(), json!("look"))]),
                approval_channel: Some(Arc::new(AutoChannel::allow())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(res.status, RunStatus::Ok, "schema fallback run failed");
    assert_eq!(res.outputs["artifact"]["summary"], json!("from-cli"));

    std::fs::write(tmp.path().join("fake-grok-mode"), "schema-in-output").unwrap();
    let _ = std::fs::remove_file(tmp.path().join("fake-grok-calls.log"));
    let mentioned = runtime(&command)
        .run(
            &pkg,
            RunOptions {
                inputs: IndexMap::from([("task".into(), json!("look"))]),
                approval_channel: Some(Arc::new(AutoChannel::allow())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(mentioned.status, RunStatus::Ok, "schema mention run failed");
    assert_eq!(
        mentioned.outputs["artifact"]["summary"],
        json!("from-cli --json-schema")
    );
    let calls = std::fs::read_to_string(tmp.path().join("fake-grok-calls.log")).unwrap();
    assert_eq!(calls.lines().count(), 1, "{calls}");
    assert!(calls.contains("--json-schema"), "{calls}");
}

#[tokio::test]
async fn grok_cli_folds_system_prompt_when_override_does_not_apply() {
    let tmp = tempfile::tempdir().unwrap();
    let command = fake_grok(tmp.path());
    let pkg = workflow(tmp.path());
    let res = runtime_model(&command, "grok-4.7")
        .run(
            &pkg,
            RunOptions {
                inputs: IndexMap::from([("task".into(), json!("look"))]),
                approval_channel: Some(Arc::new(AutoChannel::allow())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        res.status,
        RunStatus::Ok,
        "grok-4.7 folded prompt run failed"
    );
    let observed: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(tmp.path().join("fake-grok-observed.json")).unwrap(),
    )
    .unwrap();
    let argv = observed["argv"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect::<Vec<_>>();
    let joined = argv.join(" ");
    assert!(!joined.contains("--system-prompt-override"), "{joined}");
    assert!(
        joined.contains("You are an agent running inside a Lazyhand workflow"),
        "{joined}"
    );
    assert!(!joined.contains("scheduler_create"), "{joined}");
    assert!(joined.contains("run_terminal_command"), "{joined}");
}

#[tokio::test]
async fn grok_cli_retries_when_system_prompt_override_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let command = fake_grok(tmp.path());
    let pkg = workflow(tmp.path());
    std::fs::write(tmp.path().join("fake-grok-mode"), "reject-override").unwrap();
    let res = runtime(&command)
        .run(
            &pkg,
            RunOptions {
                inputs: IndexMap::from([("task".into(), json!("look"))]),
                approval_channel: Some(Arc::new(AutoChannel::allow())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(res.status, RunStatus::Ok, "override fallback run failed");
    let calls = std::fs::read_to_string(tmp.path().join("fake-grok-calls.log")).unwrap();
    assert_eq!(calls.lines().count(), 2, "{calls}");
    assert!(
        calls
            .lines()
            .next()
            .unwrap()
            .contains("--system-prompt-override")
    );
    assert!(
        !calls
            .lines()
            .nth(1)
            .unwrap()
            .contains("--system-prompt-override")
    );
    assert!(
        calls
            .lines()
            .nth(1)
            .unwrap()
            .contains("You are an agent running inside a Lazyhand workflow"),
        "{calls}"
    );
}

#[tokio::test]
async fn grok_cli_timeout_preserves_stop_reason() {
    let tmp = tempfile::tempdir().unwrap();
    let command = fake_grok(tmp.path());
    let pkg = workflow(tmp.path());
    std::fs::write(tmp.path().join("fake-grok-mode"), "hang").unwrap();
    let res = runtime(&command)
        .run(
            &pkg,
            RunOptions {
                inputs: IndexMap::from([
                    ("task".into(), json!("look")),
                    ("timeout_ms".into(), json!(800)),
                ]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(res.outputs["stop_reason"], json!("timeout"));
    assert_ne!(res.outputs["stop_reason"], json!("finished"));
    assert_ne!(res.outputs["stop_reason"], json!("invalid_output"));
}

struct CountingAllow {
    asks: Arc<std::sync::atomic::AtomicU32>,
}

#[async_trait::async_trait]
impl lazyhand_policy::ApprovalChannel for CountingAllow {
    fn id(&self) -> &str {
        "count-allow"
    }

    async fn request(
        &self,
        _req: lazyhand_policy::InteractionRequest,
        _deadline: std::time::Duration,
    ) -> lazyhand_policy::InteractionResponse {
        self.asks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        lazyhand_policy::ApprovalDecision::approved(lazyhand_policy::ApprovalScope::Run).into()
    }

    async fn finish(&self, _request_id: &str, _end: lazyhand_policy::PromptEnd) {}
}
