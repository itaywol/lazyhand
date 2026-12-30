use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use assert_cmd::Command as AssertCommand;
use lazyhand_testkit::TempWorkflow;
use predicates::prelude::*;

const EVOLVE_TEST_SUMMARY: &str = "22 passed, 0 failed (22 total)";

fn lazyhand_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_lazyhand"))
}

#[test]
fn cli_run_output_json_prints_only_the_outputs_object() {
    let h = TempWorkflow::builder()
        .manifest(
            r#"schema: lazyhand/1
name: sample
version: 0.1.0
"#,
        )
        .lua("function workflow.main() return { ok = true, n = 2 } end\n")
        .build();

    let json = AssertCommand::new(lazyhand_bin())
        .current_dir(h.root())
        .args(["run", "--output", "json"])
        .assert()
        .success();
    let stdout = String::from_utf8(json.get_output().stdout.clone()).unwrap();
    let value: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(value, serde_json::json!({ "ok": true, "n": 2 }));
    assert!(!stdout.contains("Run "));
    assert!(!stdout.contains("model turns"));
    assert_eq!(stdout.lines().count(), 1);

    AssertCommand::new(lazyhand_bin())
        .current_dir(h.root())
        .arg("run")
        .assert()
        .success()
        .stdout(predicate::str::contains("Run "))
        .stdout(predicate::str::contains("model turns"))
        .stdout(predicate::str::contains("tokens"));

    AssertCommand::new(lazyhand_bin())
        .current_dir(h.root())
        .args(["trace", "last", "--summary"])
        .assert()
        .success()
        .stdout(predicate::str::contains("trace "))
        .stdout(predicate::str::contains("model turns"))
        .stdout(predicate::str::contains("tokens"))
        .stdout(predicate::str::contains("tool step"));
}

#[test]
fn cli_version_reports_crate_version() {
    AssertCommand::new(lazyhand_bin())
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "lazyhand {}",
            env!("CARGO_PKG_VERSION")
        )));
}

#[cfg(feature = "daemon")]
#[test]
fn daemon_help_lists_bind_and_config() {
    AssertCommand::new(lazyhand_bin())
        .args(["daemon", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--bind"))
        .stdout(predicate::str::contains("--config"))
        .stdout(predicate::str::contains("lazyhand.toml"));
}

#[cfg(feature = "daemon")]
#[test]
fn daemon_starts_with_no_config_in_an_empty_folder() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let mut child = Command::new(lazyhand_bin())
        .current_dir(cwd.path())
        .env("HOME", home.path())
        .env("LAZYHAND_CONFIG_DIR", home.path().join("config"))
        .env("XDG_STATE_HOME", home.path().join("state"))
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .args(["daemon", "--bind", "127.0.0.1:0"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let log = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let log_thread = std::sync::Arc::clone(&log);
    std::thread::spawn(move || {
        let mut stderr = stderr;
        let mut buf = [0u8; 512];
        while let Ok(n) = stderr.read(&mut buf) {
            if n == 0 {
                break;
            }
            log_thread
                .lock()
                .unwrap()
                .push_str(&String::from_utf8_lossy(&buf[..n]));
        }
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut addr = None;
    while std::time::Instant::now() < deadline {
        let snapshot = log.lock().unwrap().clone();
        if let Some(line) = snapshot
            .lines()
            .find(|line| line.starts_with("lazyhand daemon listening on "))
        {
            addr = Some(
                line.trim_start_matches("lazyhand daemon listening on ")
                    .to_string(),
            );
            break;
        }
        if child.try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let log = log.lock().unwrap().clone();
    let addr = addr.unwrap_or_else(|| {
        let _ = child.kill();
        panic!("daemon did not start: {log}");
    });
    assert!(
        log.contains("no workflows configured; add a root with POST /v1/registry/roots"),
        "{log}"
    );
    let body = http_get(&addr, "/v1/workflows");
    assert!(
        body.contains("\"workflows\":[]") || body.contains("\"workflows\": []"),
        "{body}"
    );
    let roots = http_get(&addr, "/v1/registry/roots");
    assert!(
        roots.contains("\"roots\":[]") || roots.contains("\"roots\": []"),
        "{roots}"
    );
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(feature = "daemon")]
fn http_get(addr: &str, path: &str) -> String {
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut body = String::new();
    stream.read_to_string(&mut body).unwrap();
    body
}

#[test]
fn piped_help_stays_free_of_ansi_art() {
    for flag in ["--help", "-h"] {
        let output = AssertCommand::new(lazyhand_bin())
            .arg(flag)
            .assert()
            .success();
        let stdout = String::from_utf8(output.get_output().stdout.clone()).unwrap();
        assert!(stdout.contains("Usage:"), "{stdout}");
        assert!(
            stdout.contains("Agentic workflows that get shit done."),
            "{stdout}"
        );
        assert!(!stdout.contains('\u{1b}'), "{stdout}");
        assert!(!stdout.contains("⢀⣀⣀⣀⡤⣀"), "{stdout}");
        assert!(!stdout.contains('▄'), "{stdout}");
    }
}

#[test]
fn cli_run_dry_run_stubs_judge_fixtures_and_trace() {
    let prompt = r#"---
name: rank
inputs:
  item: { type: string }
questions:
  ok:
    type: noul
    instructions: Is this item ok?
---
Item {{ item }}.
"#;
    let h = TempWorkflow::builder()
        .manifest(
            r#"schema: lazyhand/1
name: sample
version: 0.1.0
limits:
  timeout: 30s
  max_judge_calls: 5
grants:
  - action: shell.run
    when: { program: ["echo"] }
  - action: judge.call
    when: { provider: ["ollama"] }
providers:
  default: ollama
  allow: [ollama]
"#,
        )
        .lua(
            r#"function workflow.main()
  local ran = shell.run { program = "echo", args = { "ping" } }
  local v = judge { prompt = "rank", inputs = { item = "a" } }
  return { stdout = ran.stdout, ok = v.ok.value, probability = v.ok.probability }
end
"#,
        )
        .prompt("rank.md", prompt)
        .build();

    let stubs = h.root().join("stubs.yaml");
    std::fs::write(
        &stubs,
        "shell:\n  - program: echo\n    args:\n      - ping\n    exit_code: 0\n    stdout: stubbed-echo\n    stderr: \"\"\n",
    )
    .unwrap();

    let prompt_on_disk = std::fs::read_to_string(h.root().join("prompts/rank.md")).unwrap();
    let tpl = lazyhand_format::PromptTemplate::parse(
        camino::Utf8Path::new("prompts/rank.md"),
        &prompt_on_disk,
    )
    .unwrap();
    let rendered = tpl
        .render(&indexmap::IndexMap::from([(
            "item".into(),
            lazyhand_format::PromptInputValue::plain(serde_json::json!("a")),
        )]))
        .unwrap();
    let fixture = serde_json::json!({
        "prompt_name": "rank",
        "prompt_hash": tpl.hash,
        "fixture_key_hash": rendered.fixture_key_hash,
        "inputs": { "item": "a" },
        "model": "mock",
        "answers": {
            "ok": { "type": "noul", "value": true, "probability": 0.93 }
        }
    });
    let fix_dir = h.root().join("judge");
    std::fs::create_dir_all(&fix_dir).unwrap();
    std::fs::write(
        fix_dir.join("rank.json"),
        serde_json::to_vec_pretty(&fixture).unwrap(),
    )
    .unwrap();

    let tmp = tempfile::tempdir().unwrap();
    let trace_file = tmp.path().join("run.trace.jsonl");

    AssertCommand::new(lazyhand_bin())
        .current_dir(h.root())
        .arg("run")
        .arg(h.root())
        .arg("--dry-run")
        .arg("--stubs")
        .arg(&stubs)
        .arg("--judge-fixtures")
        .arg(&fix_dir)
        .arg("--approve")
        .arg("deny")
        .arg("--trace")
        .arg(format!("file:{}", trace_file.display()))
        .assert()
        .success()
        .stdout(predicate::str::contains("stubbed-echo"))
        .stdout(predicate::str::contains("0.93"));

    AssertCommand::new(lazyhand_bin())
        .arg("trace")
        .arg(&trace_file)
        .assert()
        .success()
        .stdout(predicate::str::contains("lazyhand.run"))
        .stdout(predicate::str::contains("lazyhand.judge"));
}

#[test]
fn cli_init_lsp_writes_typings_luarc_and_schema() {
    let tmp = tempfile::tempdir().unwrap();
    AssertCommand::new(lazyhand_bin())
        .arg("init-lsp")
        .arg("--local")
        .arg(tmp.path())
        .assert()
        .success();

    assert!(tmp.path().join("lazyhand.d.lua").exists());
    let luarc = std::fs::read_to_string(tmp.path().join(".luarc.json")).unwrap();
    assert!(luarc.contains("\"version\": \"Lua 5.5\""), "{luarc}");
    assert!(tmp.path().join("manifest.schema.json").exists());
    assert!(tmp.path().join("lazyhand.toml.schema.json").exists());
}

#[test]
fn cli_check_watch_reacts_to_edits_without_executing() {
    let h = TempWorkflow::builder()
        .lua("function workflow.main() error('must never execute during check') end\n")
        .build();

    let mut child = Command::new(lazyhand_bin())
        .arg("check")
        .arg(h.root())
        .arg("--watch")
        .arg("--no-clear")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn lazyhand check --watch");

    let stdout = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let stderr = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let mut stdout_pipe = child.stdout.take().expect("stdout");
    let mut stderr_pipe = child.stderr.take().expect("stderr");
    let stdout_buf = std::sync::Arc::clone(&stdout);
    let stderr_buf = std::sync::Arc::clone(&stderr);
    let stdout_handle = std::thread::spawn(move || {
        let mut buf = [0; 1024];
        while let Ok(n) = stdout_pipe.read(&mut buf) {
            if n == 0 {
                break;
            }
            stdout_buf
                .lock()
                .unwrap()
                .push_str(&String::from_utf8_lossy(&buf[..n]));
        }
    });
    let stderr_handle = std::thread::spawn(move || {
        let mut buf = [0; 1024];
        while let Ok(n) = stderr_pipe.read(&mut buf) {
            if n == 0 {
                break;
            }
            stderr_buf
                .lock()
                .unwrap()
                .push_str(&String::from_utf8_lossy(&buf[..n]));
        }
    });

    wait_for_output(&stdout, "OK (0 errors, 0 warnings)");

    std::fs::write(h.root().join("workflow.lua"), "function broken(\n").unwrap();
    wait_for_output(&stdout, "FAILED");

    std::fs::write(
        h.root().join("workflow.lua"),
        "function workflow.main() return { ok = true } end\n",
    )
    .unwrap();
    wait_for_output_count(&stdout, "OK (0 errors, 0 warnings)", 2);

    let _ = child.kill();
    let _ = child.wait();
    let _ = stdout_handle.join();
    let _ = stderr_handle.join();

    let stdout = stdout.lock().unwrap().clone();
    let stderr = stderr.lock().unwrap().clone();
    assert!(
        stdout.contains("OK (0 errors, 0 warnings)"),
        "expected initial OK in stdout, got:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("FAILED"),
        "expected FAILED re-check after syntax error, got:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        !stdout.contains("must never execute") && !stderr.contains("must never execute"),
        "check --watch must never execute the workflow"
    );
}

fn wait_for_output(buf: &std::sync::Arc<std::sync::Mutex<String>>, needle: &str) {
    wait_for_output_count(buf, needle, 1);
}

fn wait_for_output_count(
    buf: &std::sync::Arc<std::sync::Mutex<String>>,
    needle: &str,
    count: usize,
) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if buf.lock().unwrap().matches(needle).count() >= count {
            return;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn cli_run_events_jsonl_stdout_is_pure_ndjson() {
    let h = lazyhand_testkit::TempWorkflow::builder()
        .lua(
            r#"
function workflow.main()
  local n = 0
  if true then
    n = n + 1
  end
  for i = 1, 2 do
    n = n + i
  end
  log.info("hello")
  check.record("n", n == 4)
  return { n = n }
end
"#,
        )
        .build();

    let output = AssertCommand::new(lazyhand_bin())
        .current_dir(h.root())
        .arg("run")
        .arg(h.root())
        .arg("--approve")
        .arg("deny")
        .arg("--events")
        .arg("jsonl")
        .arg("--events-flow")
        .arg("--events-locals")
        .assert()
        .success()
        .get_output()
        .clone();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("Run ") && stderr.contains("PASS"),
        "human summary should be on stderr:\n{stderr}"
    );
    assert!(
        !stdout.contains("Run "),
        "stdout was not pure events:\n{stdout}"
    );
    assert!(
        !stdout.trim().is_empty(),
        "expected NDJSON events on stdout"
    );

    let mut prev = 0u64;
    let mut saw_flow = false;
    let mut saw_run = false;
    let mut saw_check = false;
    for line in stdout.lines() {
        let value: serde_json::Value = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("stdout line is not JSON ({e}): {line}"));
        assert_eq!(value["v"], 1);
        let seq = value["seq"].as_u64().expect("seq");
        assert!(seq > prev, "seq must increase");
        prev = seq;
        match value["event"].as_str() {
            Some("flow.line") => {
                saw_flow = true;
                let source = value["data"]["source"].as_str().unwrap_or("");
                if source.contains("for i") {
                    assert!(
                        value["data"]["file"]
                            .as_str()
                            .unwrap_or("")
                            .ends_with("workflow.lua")
                    );
                }
            }
            Some("run.started") => saw_run = true,
            Some("check.recorded") => saw_check = true,
            _ => {}
        }
    }
    assert!(saw_run && saw_flow && saw_check, "{stdout}");

    AssertCommand::new(lazyhand_bin())
        .current_dir(h.root())
        .arg("run")
        .arg(h.root())
        .arg("--approve")
        .arg("deny")
        .arg("--events-locals")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "--events-locals requires --events",
        ));
}

#[test]
fn cli_events_flow_coexists_with_step_lines() {
    let h = lazyhand_testkit::TempWorkflow::builder()
        .lua(
            r#"
function workflow.main()
  local n = 1
  if n > 0 then
    n = n + 1
  end
  return { n = n }
end
"#,
        )
        .build();

    let mut child = Command::new(lazyhand_bin())
        .current_dir(h.root())
        .arg("run")
        .arg(h.root())
        .arg("--approve")
        .arg("deny")
        .arg("--events")
        .arg("jsonl")
        .arg("--events-flow")
        .arg("--step")
        .arg("--step-lines")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn lazyhand run --step --events");

    {
        let mut stdin = child.stdin.take().expect("stdin");
        stdin.write_all(b"c\n").unwrap();
    }

    let finished = wait_child(&mut child, Duration::from_secs(15));
    assert!(finished.status.success(), "stderr:\n{}", finished.stderr);
    assert!(
        finished.stderr.contains("[step]"),
        "step prompt missing:\n{}",
        finished.stderr
    );
    let mut saw_flow = false;
    for line in finished.stdout.lines() {
        let value: serde_json::Value =
            serde_json::from_str(line).unwrap_or_else(|e| panic!("not JSON ({e}): {line}"));
        assert_eq!(value["v"], 1);
        if value["event"] == "flow.line" {
            saw_flow = true;
        }
    }
    assert!(saw_flow, "flow events missing:\n{}", finished.stdout);
}

#[test]
fn cli_graph_json_and_mermaid() {
    let h = TempWorkflow::builder()
        .manifest("schema: lazyhand/1\nname: sample\nversion: 0.1.0\n")
        .lua(
            r#"function workflow.main()
  if ready then
    shell.run { program = "echo" }
  end
  for _, item in ipairs(items) do
    judge { prompt = "rank", inputs = { item = item } }
  end
  return { ok = true }
end
"#,
        )
        .build();

    let json = AssertCommand::new(lazyhand_bin())
        .arg("graph")
        .arg(h.root())
        .arg("--format")
        .arg("json")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let json = String::from_utf8(json).unwrap();
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value["v"], 1);
    assert_eq!(value["workflow"], "sample");
    assert_eq!(value["version"], "0.1.0");
    assert!(json.contains("\"file\": \"workflow.lua\""));
    assert!(json.contains("shell.run echo"));
    assert!(json.contains("judge rank"));
    assert!(json.contains("\"kind\": \"entry\""));

    let mermaid = AssertCommand::new(lazyhand_bin())
        .arg("graph")
        .arg(h.root())
        .arg("--format")
        .arg("mermaid")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let mermaid = String::from_utf8(mermaid).unwrap();
    assert!(mermaid.starts_with("flowchart TD\n"), "{mermaid}");
    assert!(mermaid.contains("workflow.main"));
    assert!(mermaid.contains("|loop_body|"));
    assert!(mermaid.contains("|true|") || mermaid.contains("|false|"));

    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("graph.mmd");
    AssertCommand::new(lazyhand_bin())
        .arg("graph")
        .arg(h.root())
        .arg("--format")
        .arg("mermaid")
        .arg("--output")
        .arg(&out)
        .assert()
        .success()
        .stdout(predicate::str::is_empty());
    let written = std::fs::read_to_string(&out).unwrap();
    assert!(written.starts_with("flowchart TD\n"));
}

#[test]
fn cli_graph_expands_nested_events_and_saved_spans() {
    let h = TempWorkflow::builder()
        .manifest(
            r#"schema: lazyhand/1
name: parent
version: 0.1.0
inputs:
  token: { type: string, required: true, sensitive: true }
limits:
  folders:
    read: ["./"]
grants:
  - action: workflow.run
    when: { target: ["./sub"] }
"#,
        )
        .lua(
            r#"print("loading")
function workflow.main(inputs)
  return step("run_child", function()
    print("token", inputs.token)
    local answer = workflow.run("./sub", {})
    assert(answer.status == "ok", answer.error)
    return { ok = answer.status == "ok" }
  end)
end
"#,
        )
        .file(
            "sub/manifest.yaml",
            "schema: lazyhand/1\nname: sub\nversion: 0.1.0\n",
        )
        .file(
            "sub/workflow.lua",
            "function workflow.main()\n  return step('inner', function() return {} end)\nend\n",
        )
        .build();
    let cli = |args: &[&str]| {
        let output = AssertCommand::new(lazyhand_bin())
            .current_dir(h.root())
            .args(args)
            .assert()
            .success();
        let stdout = String::from_utf8(output.get_output().stdout.clone()).unwrap();
        assert!(!stdout.contains("SECRET_TOKEN"));
        stdout
    };
    let json = cli(&["run", "--input", "token=SECRET_TOKEN", "--output", "json"]);
    assert_eq!(json.trim(), "{\"ok\":true}");
    let events = cli(&[
        "run",
        "--input",
        "token=SECRET_TOKEN",
        "--events",
        "jsonl",
        "--events-flow",
    ]);
    std::fs::write(h.root().join("events.jsonl"), &events).unwrap();
    let stream = lazyhand_telemetry::read_events(&h.root().join("events.jsonl")).unwrap();
    let printed: Vec<_> = stream
        .iter()
        .filter(|e| e.event == "output.message")
        .map(|e| e.data["message"].as_str().unwrap())
        .collect();
    assert_eq!(printed, ["loading", "token\t[sensitive]"]);
    let child_run = stream
        .iter()
        .find(|e| e.event == "run.started" && e.data["workflow"] == "sub")
        .unwrap();
    assert!(
        stream
            .iter()
            .any(|e| e.event == "flow.line" && e.run_id == child_run.run_id)
    );
    let graph: serde_json::Value =
        serde_json::from_str(&cli(&["graph", "--expand", "--view", "steps"])).unwrap();
    assert!(graph.get("schema").is_none());
    assert_eq!(graph["nodes"][2]["subgraph"]["workflow"], "sub");
    for trace in ["events.jsonl", "last"] {
        let mut args = vec![
            "graph",
            "--expand",
            "--view",
            "steps",
            "--from-trace",
            trace,
        ];
        let graph: serde_json::Value = serde_json::from_str(&cli(&args)).unwrap();
        assert_eq!(graph["schema"], "lazyhand.graph/1");
        assert_eq!(graph["nodes"][1]["status"], "ok");
        let caller = &graph["nodes"][2];
        assert_eq!(caller["kind"], "subworkflow");
        assert_eq!(caller["status"], "ok");
        assert_eq!(caller["subgraph"]["nodes"][1]["status"], "ok");
        args.extend(["--format", "mermaid"]);
        let diagram = cli(&args);
        assert!(diagram.contains("subgraph "));
        assert!(diagram.contains("Inner · ok"), "{diagram}");
    }
}

#[test]
fn cli_grants_apply_writes_overrides_and_manifest() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("manifest.yaml"),
        "schema: lazyhand/1\nname: grants\nversion: 0.1.0\ngrants:\n  - action: fs.read\n",
    )
    .unwrap();
    std::fs::write(
        tmp.path().join("workflow.lua"),
        "function workflow.main() return {} end\n",
    )
    .unwrap();
    let events = tmp.path().join("events.jsonl");
    std::fs::write(
        &events,
        r#"{"v":1,"seq":1,"ts_ms":1,"trace_id":"t","run_id":"run-9","span_id":"s","event":"grant.proposed","data":{"reason":"save reports","workflow_dir":".","source":"proposal","grant":{"action":"fs.write","when":{"path_within":["./reports"]},"duration":"ongoing"}}}
"#,
    )
    .unwrap();

    AssertCommand::new(lazyhand_bin())
        .arg("grants")
        .arg("apply")
        .arg(tmp.path())
        .arg("--from-events")
        .arg(&events)
        .arg("--dry-run")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "would persist grants to overrides/001-save-reports.yaml (overrides)",
        ))
        .stdout(predicate::str::contains("fs.write"))
        .stdout(predicate::str::contains("path_within=./reports"));
    assert!(!tmp.path().join("overrides").exists());

    AssertCommand::new(lazyhand_bin())
        .arg("grants")
        .arg("apply")
        .arg(tmp.path())
        .arg("--from-events")
        .arg(&events)
        .assert()
        .success()
        .stdout(predicate::str::contains("001-save-reports.yaml"));

    let overlay = std::fs::read_dir(tmp.path().join("overrides"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let text = std::fs::read_to_string(overlay.path()).unwrap();
    assert!(text.contains("fs.write"), "{text}");
    assert!(text.contains("save reports"), "{text}");

    let before = std::fs::read_to_string(tmp.path().join("manifest.yaml")).unwrap();
    AssertCommand::new(lazyhand_bin())
        .arg("grants")
        .arg("apply")
        .arg(tmp.path())
        .arg("--from-events")
        .arg(&events)
        .arg("--mode")
        .arg("manifest")
        .arg("--dry-run")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "would persist grants to manifest.yaml (manifest)",
        ));
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("manifest.yaml")).unwrap(),
        before
    );

    AssertCommand::new(lazyhand_bin())
        .arg("grants")
        .arg("apply")
        .arg(tmp.path())
        .arg("--from-events")
        .arg(&events)
        .arg("--mode")
        .arg("manifest")
        .assert()
        .success();
    let manifest = std::fs::read_to_string(tmp.path().join("manifest.yaml")).unwrap();
    assert!(manifest.contains("fs.write"), "{manifest}");
    assert!(manifest.contains("fs.read"), "{manifest}");

    AssertCommand::new(lazyhand_bin())
        .arg("check")
        .arg(tmp.path())
        .assert()
        .success();
}

struct Captured {
    status: std::process::ExitStatus,
    stdout: String,
    stderr: String,
}

fn wait_child(child: &mut std::process::Child, limit: Duration) -> Captured {
    let start = std::time::Instant::now();
    loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            let mut stdout = String::new();
            let mut stderr = String::new();
            if let Some(mut out) = child.stdout.take() {
                let _ = out.read_to_string(&mut stdout);
            }
            if let Some(mut err) = child.stderr.take() {
                let _ = err.read_to_string(&mut stderr);
            }
            return Captured {
                status,
                stdout,
                stderr,
            };
        }
        if start.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            panic!("lazyhand run --step did not finish within {limit:?}");
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn cli_spec_and_workflow_promote() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("lazyhand.toml"), "").unwrap();
    let draft = tmp.path().join("_drafts").join("demo");
    std::fs::create_dir_all(draft.join("tests")).unwrap();
    std::fs::write(
        draft.join("manifest.yaml"),
        "schema: lazyhand/1\nname: demo\nversion: 0.1.0\ngrants:\n  - action: fs.read\n",
    )
    .unwrap();
    std::fs::write(
        draft.join("workflow.lua"),
        "function workflow.main()\n  return { ok = true }\nend\n",
    )
    .unwrap();
    std::fs::write(
        draft.join("tests").join("demo.test.lua"),
        "local t = require(\"lazyhand.test\")\nt.test(\"returns ok\", function()\n  local out = t.run({})\n  t.expect(out.ok):equals(true)\nend)\n",
    )
    .unwrap();

    AssertCommand::new(lazyhand_bin())
        .current_dir(tmp.path())
        .args(["spec", "--format", "json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("introspect.run"))
        .stdout(predicate::str::contains("\"schemas\""));

    AssertCommand::new(lazyhand_bin())
        .current_dir(tmp.path())
        .args(["workflow", "check", "_drafts/demo"])
        .assert()
        .success()
        .stdout(predicate::str::contains("OK"));

    AssertCommand::new(lazyhand_bin())
        .current_dir(tmp.path())
        .args(["check", "demo"])
        .assert()
        .success()
        .stdout(predicate::str::contains("OK"));

    AssertCommand::new(lazyhand_bin())
        .current_dir(tmp.path())
        .args(["workflow", "diff", "demo"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Draft dependencies: (none)"))
        .stdout(predicate::str::contains(
            "permissions for new workflow `demo`",
        ))
        .stdout(predicate::str::contains("+ fs.read"))
        .stdout(predicate::str::contains("+++ _drafts/demo/workflow.lua"));

    AssertCommand::new(lazyhand_bin())
        .current_dir(tmp.path())
        .args(["workflow", "diff", "missing"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "`missing` is not a draft or a workspace member",
        ));

    let quiet = tmp.path().join("_drafts").join("quiet");
    std::fs::create_dir_all(quiet.join("tests")).unwrap();
    std::fs::write(
        quiet.join("manifest.yaml"),
        "schema: lazyhand/1\nname: quiet\nversion: 0.1.0\ngrants:\n  - action: fs.read\n",
    )
    .unwrap();
    std::fs::write(
        quiet.join("workflow.lua"),
        "function workflow.main()\n  return { ok = true }\nend\n",
    )
    .unwrap();
    std::fs::write(
        quiet.join("tests").join("quiet.test.lua"),
        "local t = require(\"lazyhand.test\")\nt.test(\"returns ok\", function()\n  local out = t.run({})\n  t.expect(out.ok):equals(true)\nend)\n",
    )
    .unwrap();
    AssertCommand::new(lazyhand_bin())
        .current_dir(tmp.path())
        .args(["workflow", "promote", "quiet", "--yes", "--no-diff"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "promoted `_drafts/quiet` -> `workflows/quiet`",
        ))
        .stdout(predicate::str::contains("+++ _drafts/quiet/workflow.lua").not())
        .stdout(predicate::str::contains("permissions for new workflow `quiet`").not());

    AssertCommand::new(lazyhand_bin())
        .current_dir(tmp.path())
        .args(["workflow", "promote", "demo", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "permissions for new workflow `demo`",
        ))
        .stdout(predicate::str::contains("+ fs.read"))
        .stdout(predicate::str::contains("+++ _drafts/demo/workflow.lua"))
        .stdout(predicate::str::contains(
            "promoted `_drafts/demo` -> `workflows/demo`",
        ));

    assert!(
        tmp.path()
            .join("workflows")
            .join("demo")
            .join("manifest.yaml")
            .is_file()
    );
    assert!(!draft.exists());
}

fn write_simple_workflow(dir: &std::path::Path, name: &str) {
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    std::fs::write(
        dir.join("manifest.yaml"),
        format!("schema: lazyhand/1\nname: {name}\nversion: 0.1.0\ngrants: []\n"),
    )
    .unwrap();
    std::fs::write(
        dir.join("workflow.lua"),
        format!("function workflow.main()\n  return {{ who = \"{name}\" }}\nend\n"),
    )
    .unwrap();
    std::fs::write(
        dir.join("tests/basic.test.lua"),
        format!(
            "local t = require(\"lazyhand.test\")\nt.test(\"returns name\", function()\n  local out = t.run({{}})\n  t.expect(out.who):equals(\"{name}\")\nend)\n"
        ),
    )
    .unwrap();
}

#[test]
fn self_evolving_workflow_recovers_only_the_interrupted_pass_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join(".config-home");
    std::fs::create_dir_all(&config).unwrap();
    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .arg("new")
        .arg(tmp.path())
        .assert()
        .success();
    let workflow = std::fs::read_dir(tmp.path().join("workflows"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    std::fs::write(
        workflow.join("tests/recovery.test.lua"),
        r#"
local t = require("lazyhand.test")
local function mock_review()
  t.mock.judge("route", { intent = { value = "build" }, matches = { value = false } })
  t.mock.agent("brainstorm", { turns = { { content = {
    title = "Proposed workflow plan",
    summary = "Draft from the requested task",
    content = "Plan: build the requested workflow.",
  } } } })
  t.mock.agent("criteria", { turns = { { content = {
    contract = "Report totals", typical = "Sum two amounts", edge = "No amounts",
  } } } })
  t.mock.agent("acceptance", { turns = { { content = {
    contract = true, typical = true, edge = true, evidence = "Totals are correct",
  } } } })
end
local function setup(last_call)
  mock_review()
  local function interrupted(call)
    return { tool_calls = { call }, usage = { input_tokens = 65536 } }
  end
  t.mock.agent("evolve", { turns = {
    interrupted({ name = "drafts.write", arguments = {
      name = "report", path = "manifest.yaml", content = "broken",
    } }),
    interrupted(last_call),
  } })
  t.mock.drafts({
    check = {
      { ok = false, loadable = false, errors = { "bad manifest" } },
      { ok = true, loadable = true },
    },
    test = { ok = true, passed = 1, failed = 0 },
  })
end

t.test("validates writes after both initial and repair limits", function()
  setup({ name = "drafts.write", arguments = {
    name = "report", path = "manifest.yaml", content = "fixed",
  } })
  local out = t.run({ task = "build a report workflow" })
  t.expect(out.draft_created):equals("report")
  t.expect(out.result.summary):contains("max_tokens")
  local repair
  for _, span in ipairs(t.trace) do
    if span.attributes["prompt.name"] == "evolve" then repair = span.attributes.context.repair end
  end
  t.expect(repair.files["_drafts/report/manifest.yaml"]):equals("broken")
  t.expect(repair.failures[1].check_errors[1]):equals("bad manifest")
end)

t.test("does not reuse earlier writes when a repair hits a limit", function()
  setup({ name = "introspect.spec", arguments = { section = "test" } })
  local ok, err = pcall(t.run, { task = "build a report workflow" })
  t.expect(ok):is_false()
  t.expect(tostring(err)):contains("max_tokens")
end)

local function invalid_summary(write)
  mock_review()
  local invalid = { content = { type = "unexpected" } }
  local turns = {
    { tool_calls = { { name = "drafts.write", arguments = {
      name = "report", path = "manifest.yaml", content = "broken",
    } } } },
    { content = { created = true, slugs = { "report" }, parent = "report", summary = "stale" } },
  }
  if write then
    table.insert(turns, { tool_calls = { { name = "drafts.write", arguments = {
      name = "report", path = "workflow.lua", content = "function workflow.main() return {} end",
    } } } })
  end
  table.insert(turns, invalid)
  table.insert(turns, invalid)
  t.mock.agent("evolve", { turns = turns })
  t.mock.drafts({
    check = { { ok = false, loadable = false, errors = { "missing workflow" } }, { ok = true } },
    test = { ok = true, passed = 1, failed = 0 },
  })
  return t.run({ task = "build a report workflow" })
end

t.test("recovers writes from a repair with invalid metadata", function()
  local out = invalid_summary(true)
  t.expect(out.draft_created):equals("report")
  t.expect(out.result.summary):contains("invalid_output")
end)

t.test("rejects invalid metadata without fresh writes", function()
  local ok, err = pcall(invalid_summary, false)
  t.expect(ok):is_false()
  t.expect(tostring(err)):contains("invalid_output")
end)
"#,
    )
    .unwrap();
    AssertCommand::new(lazyhand_bin())
        .current_dir(tmp.path())
        .arg("test")
        .assert()
        .success()
        .stdout(predicate::str::contains("PASS validates writes"))
        .stdout(predicate::str::contains("PASS does not reuse"));
    assert!(!tmp.path().join("_drafts/report").exists());
}

#[test]
fn first_new_points_manifest_at_shared_schema() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("demo-app");
    let data = root.path().join("data");
    AssertCommand::new(lazyhand_bin())
        .env("XDG_DATA_HOME", &data)
        .env_remove("LAZYHAND_SHARE_DIR")
        .env("LAZYHAND_CONFIG_DIR", root.path().join("config"))
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args(["new", "--template", "agent", "--non-interactive"])
        .arg(&project)
        .assert()
        .success();
    let manifest =
        std::fs::read_to_string(project.join("workflows/demo-app/manifest.yaml")).unwrap();
    let schema = data.join("lazyhand/schemas/manifest.schema.json");
    assert!(
        manifest.contains(&format!("$schema={}", schema.display())),
        "{manifest}"
    );
    assert!(schema.is_file());
}

#[test]
fn cli_new_scaffolds_project_workflow_and_passes_check_test_and_overwrite_guard() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let ws = tmp.path().join("workspace");

    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args(["new", ws.to_str().unwrap()])
        .assert()
        .success()
        .stdout(predicate::str::contains("OK (0 errors, 0 warnings)"))
        .stdout(predicate::str::contains(EVOLVE_TEST_SUMMARY))
        .stdout(predicate::str::contains(
            "lazyhand run \"check git status\"",
        ))
        .stdout(predicate::str::contains("workflow: workspace"));

    assert!(ws.join("lazyhand.toml").is_file());
    let init_toml = std::fs::read_to_string(ws.join("lazyhand.toml")).unwrap();
    assert!(
        init_toml.contains("[approvals]\nchannel = \"terminal\""),
        "{init_toml}"
    );
    assert!(
        init_toml.contains("workflows = [\"workflows/*\"]"),
        "{init_toml}"
    );
    assert!(init_toml.contains("default = \"workspace\""), "{init_toml}");
    assert!(!init_toml.contains("\".\""), "{init_toml}");
    let workflow = ws.join("workflows/workspace");
    assert!(workflow.join("manifest.yaml").is_file());
    assert!(workflow.join("workflow.lua").is_file());
    assert!(workflow.join("prompts/route.md").is_file());
    assert!(workflow.join("prompts/scope.md").is_file());
    assert!(workflow.join("tests/root.test.lua").is_file());
    assert!(!ws.join("manifest.yaml").exists());
    assert!(!ws.join("workflow.lua").exists());
    assert!(ws.join(".gitignore").is_file());
    assert!(ws.join("README.md").is_file());
    assert!(ws.join("_drafts").is_dir());
    assert!(ws.join("runs").is_dir());
    assert!(!ws.join("lazyhand.d.lua").is_file());
    assert!(!ws.join(".luarc.json").is_file());
    assert!(!ws.join("manifest.schema.json").is_file());
    assert!(!ws.join("lazyhand.toml.schema.json").is_file());
    assert!(init_toml.contains("#:schema "), "{init_toml}");
    assert!(!ws.join(".vscode").exists());

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["workflow", "list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("workspace"))
        .stdout(predicate::str::contains("workflows/workspace"));

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["workflow", "list", "--format", "json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"name\": \"workspace\""))
        .stdout(predicate::str::contains(
            "\"path\": \"workflows/workspace\"",
        ));

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["check"])
        .assert()
        .success()
        .stdout(predicate::str::contains("OK (0 errors, 0 warnings)"));

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["test"])
        .assert()
        .success()
        .stdout(predicate::str::contains(EVOLVE_TEST_SUMMARY));

    let manifest = std::fs::read_to_string(workflow.join("manifest.yaml")).unwrap();
    assert!(
        !manifest.contains("$schema=../../manifest.schema.json"),
        "{manifest}"
    );
    assert!(manifest.contains("name: workspace"), "{manifest}");
    assert!(
        !manifest.contains("$schema=") || manifest.contains("manifest.schema.json"),
        "{manifest}"
    );
    assert!(!ws.join("manifest.schema.json").is_file());
    assert!(manifest.contains("default: ollama"), "{manifest}");

    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args(["new", ws.to_str().unwrap()])
        .assert()
        .failure()
        .stderr(predicate::str::contains("refusing to overwrite"))
        .stderr(predicate::str::contains("lazyhand.toml"))
        .stderr(predicate::str::contains("manifest.yaml"));

    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args([
            "new",
            ws.to_str().unwrap(),
            "--force",
            "--provider",
            "openai-compat",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("provider: openai-compat"));

    let toml_text = std::fs::read_to_string(ws.join("lazyhand.toml")).unwrap();
    assert!(toml_text.contains("[workspace]"), "{toml_text}");
    assert!(
        toml_text.contains("[providers.openai-compat]"),
        "{toml_text}"
    );
    assert!(toml_text.contains("OPENAI_API_KEY"), "{toml_text}");

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["check"])
        .assert()
        .success()
        .stdout(predicate::str::contains("OK (0 errors, 0 warnings)"));

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["test"])
        .assert()
        .success()
        .stdout(predicate::str::contains(EVOLVE_TEST_SUMMARY));

    let no_lsp = tmp.path().join("no-lsp");
    std::fs::create_dir_all(&no_lsp).unwrap();
    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .current_dir(&no_lsp)
        .args(["new", "--no-lsp", "--template", "bare"])
        .assert()
        .success()
        .stdout(predicate::str::contains("1 passed, 0 failed"));
    assert!(no_lsp.join("lazyhand.toml").is_file());
    assert!(no_lsp.join("workflows/no-lsp/manifest.yaml").is_file());
    assert!(!no_lsp.join("manifest.yaml").exists());
    assert!(!no_lsp.join("lazyhand.d.lua").exists());
    assert!(!no_lsp.join(".luarc.json").exists());
    assert!(!no_lsp.join("manifest.schema.json").exists());
    assert!(!no_lsp.join("lazyhand.toml.schema.json").exists());
    assert!(!no_lsp.join(".vscode").exists());
    let no_lsp_toml = std::fs::read_to_string(no_lsp.join("lazyhand.toml")).unwrap();
    assert!(!no_lsp_toml.contains("#:schema"), "{no_lsp_toml}");
    assert!(
        !no_lsp_toml.contains(config.to_str().unwrap()),
        "{no_lsp_toml}"
    );
    let no_lsp_manifest =
        std::fs::read_to_string(no_lsp.join("workflows/no-lsp/manifest.yaml")).unwrap();
    assert!(
        !no_lsp_manifest.contains(config.to_str().unwrap()),
        "{no_lsp_manifest}"
    );
}

#[test]
fn cli_new_provider_grok_raises_default_template_budgets_and_wires_judge() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let ws = tmp.path().join("grok-ws");

    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args([
            "new",
            ws.to_str().unwrap(),
            "--provider",
            "grok",
            "--no-lsp",
            "--non-interactive",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("provider: grok"));

    let toml_text = std::fs::read_to_string(ws.join("lazyhand.toml")).unwrap();
    assert!(toml_text.contains("[providers.grok]"), "{toml_text}");
    assert!(toml_text.contains("kind = \"grok_cli\""), "{toml_text}");
    assert!(!toml_text.contains("#:schema"), "{toml_text}");

    let manifest = std::fs::read_to_string(ws.join("workflows/grok-ws/manifest.yaml")).unwrap();
    assert!(manifest.contains("default: grok"), "{manifest}");
    assert!(manifest.contains("provider: [\"grok\"]"), "{manifest}");
    assert!(manifest.contains("max_agent_tokens: 131072"), "{manifest}");
    assert!(manifest.contains("timeout: 15m"), "{manifest}");
}

#[test]
fn cli_cwd_resolution_nested_subfolder_root_and_outside_error() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("workspace");

    let config = tmp.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args(["new", ws.to_str().unwrap()])
        .assert()
        .success();

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["check"])
        .assert()
        .success()
        .stdout(predicate::str::contains("OK (0 errors, 0 warnings)"));

    write_simple_workflow(&ws.join("_drafts/echo-task"), "echo-task");
    AssertCommand::new(lazyhand_bin())
        .current_dir(ws.join("workflows/workspace/prompts"))
        .args(["workflow", "promote", "echo-task", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "promoted `_drafts/echo-task` -> `workflows/echo-task`",
        ));

    let nested = ws.join("workflows/echo-task");
    let nested_sub = nested.join("tests");
    let project_workflow = ws.join("workflows/workspace");
    let root_sub = project_workflow.join("prompts");

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["check"])
        .assert()
        .success()
        .stdout(predicate::str::contains("OK (0 errors, 0 warnings)"));
    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["check", "."])
        .assert()
        .success();
    std::fs::write(ws.join("notes"), "x").unwrap();
    for args in [
        ["check", "notes"].as_slice(),
        ["test", "notes"].as_slice(),
        ["check", "lazyhand.toml"].as_slice(),
        ["graph", "notes"].as_slice(),
        ["check", "runs"].as_slice(),
        ["check", "workflows"].as_slice(),
    ] {
        AssertCommand::new(lazyhand_bin())
            .current_dir(&ws)
            .args(args)
            .assert()
            .failure();
    }

    for dir in [&project_workflow, &root_sub, &nested, &nested_sub] {
        AssertCommand::new(lazyhand_bin())
            .current_dir(dir)
            .args(["check"])
            .assert()
            .success()
            .stdout(predicate::str::contains("OK (0 errors, 0 warnings)"));

        AssertCommand::new(lazyhand_bin())
            .current_dir(dir)
            .args(["test"])
            .assert()
            .success();
    }

    AssertCommand::new(lazyhand_bin())
        .current_dir(&nested)
        .args(["workflow", "check"])
        .assert()
        .success()
        .stdout(predicate::str::contains("OK (0 errors, 0 warnings)"));

    let solo = tmp.path().join("solo-workflow");
    write_simple_workflow(&solo, "solo");
    AssertCommand::new(lazyhand_bin())
        .current_dir(solo.join("tests"))
        .args(["test"])
        .assert()
        .success()
        .stdout(predicate::str::contains("1 passed, 0 failed"));

    let empty = tmp.path().join("non-workflow");
    std::fs::create_dir_all(&empty).unwrap();
    for args in [&["check"][..], &["test"][..]] {
        AssertCommand::new(lazyhand_bin())
            .current_dir(&empty)
            .args(args)
            .assert()
            .failure()
            .stderr(predicate::str::contains("manifest.yaml"))
            .stderr(predicate::str::contains("workflow.lua"))
            .stderr(predicate::str::contains("lazyhand new"))
            .stderr(predicate::str::contains("pass a workflow path"));
    }

    let ws_no_root = tmp.path().join("ws-no-root");
    std::fs::create_dir_all(&ws_no_root).unwrap();
    std::fs::write(ws_no_root.join("lazyhand.toml"), "").unwrap();
    write_simple_workflow(&ws_no_root.join("workflows/only"), "only");
    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws_no_root)
        .args(["check"])
        .assert()
        .success()
        .stdout(predicate::str::contains("OK (0 errors, 0 warnings)"));
}

#[test]
fn cli_workspace_flat_layout_name_resolution_promote_append_and_duplicates() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("flat-ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(
        ws.join("lazyhand.toml"),
        "# keep comment\n[workspace]\nworkflows = [\".\", \"scraper\"]\npromote_to = \".\"\n\n[providers.ollama]\nkind = \"ollama\"\n",
    )
    .unwrap();
    write_simple_workflow(&ws, "root");
    write_simple_workflow(&ws.join("scraper"), "scraper");

    AssertCommand::new(lazyhand_bin())
        .current_dir(ws.join("scraper"))
        .args(["test", "root"])
        .assert()
        .success()
        .stdout(predicate::str::contains("1 passed, 0 failed"));

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["check", "scraper"])
        .assert()
        .success()
        .stdout(predicate::str::contains("OK (0 errors, 0 warnings)"));

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["test", "missing-member"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("root"))
        .stderr(predicate::str::contains("scraper"));

    write_simple_workflow(&ws.join("_drafts/triage"), "triage");
    AssertCommand::new(lazyhand_bin())
        .current_dir(ws.join("scraper"))
        .args(["workflow", "promote", "triage", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("added `triage` to lazyhand.toml"))
        .stdout(predicate::str::contains(
            "promoted `_drafts/triage` -> `triage`",
        ));

    assert!(ws.join("triage/manifest.yaml").is_file());
    let toml_text = std::fs::read_to_string(ws.join("lazyhand.toml")).unwrap();
    assert!(toml_text.contains("# keep comment"), "{toml_text}");
    assert!(toml_text.contains("[providers.ollama]"), "{toml_text}");
    assert!(toml_text.contains("\"triage\""), "{toml_text}");

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["test", "triage"])
        .assert()
        .success()
        .stdout(predicate::str::contains("1 passed, 0 failed"));

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["workflow", "list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("root"))
        .stdout(predicate::str::contains("scraper"))
        .stdout(predicate::str::contains("triage"));

    write_simple_workflow(&ws.join("triage-dup"), "triage");
    std::fs::write(
        ws.join("lazyhand.toml"),
        "[workspace]\nworkflows = [\".\", \"triage\", \"triage-dup\"]\n",
    )
    .unwrap();
    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["workflow", "check"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("duplicate workflow name `triage`"));
}

fn write_task_shell_workflow(dir: &std::path::Path, name: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("manifest.yaml"),
        format!(
            "schema: lazyhand/1\nname: {name}\nversion: 0.1.0\ninputs:\n  task: {{ type: string, required: true }}\napprovals:\n  rules:\n    - action: shell.run\n"
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("workflow.lua"),
        "function workflow.main(inputs)\n  local sh = shell.run { program = \"echo\", args = { inputs.task } }\n  return { task = inputs.task, echoed = sh.stdout }\nend\n",
    )
    .unwrap();
}

#[test]
fn fresh_init_run_without_a_tty_notes_and_does_not_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let ws = tmp.path().join("my-workflows");
    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args(["new", ws.to_str().unwrap()])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "lazyhand run \"check git status\"",
        ));

    let output = AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .env("LAZYHAND_PROVIDER_OLLAMA_URL", "http://127.0.0.1:1")
        .args(["run", "check git status"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("approvals.channel is \"terminal\" but stdin/stdout is not a TTY"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("[lazyhand approval]"),
        "non-tty run prompted:\n{stderr}"
    );
}

#[test]
fn positional_task_and_config_approval_channel() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().to_path_buf();
    std::fs::write(
        ws.join("lazyhand.toml"),
        "[workspace]\nworkflows = [\".\", \"workflows/*\"]\n\n[approvals]\nchannel = \"terminal\"\n",
    )
    .unwrap();
    write_task_shell_workflow(&ws, "root");
    write_simple_workflow(&ws.join("workflows/demo"), "demo");

    let denied = AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["run", "check git status"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let denied_err = String::from_utf8(denied.stderr).unwrap();
    assert!(
        denied_err.contains("approvals.channel is \"terminal\" but stdin/stdout is not a TTY"),
        "{denied_err}"
    );
    assert!(denied_err.contains("approval denied"), "{denied_err}");
    assert!(!denied_err.contains("via channel"), "{denied_err}");
    assert!(!denied_err.contains("auto-deny"), "{denied_err}");
    assert!(!denied_err.contains("[lazyhand approval]"), "{denied_err}");

    let cli_deny = AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["run", "--approve", "deny", "check git status"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let cli_deny_err = String::from_utf8(cli_deny.stderr).unwrap();
    assert!(cli_deny_err.contains("approval denied"), "{cli_deny_err}");
    assert!(
        !cli_deny_err.contains("not a TTY"),
        "cli --approve should not log the config note:\n{cli_deny_err}"
    );

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["run", "--approve", "allow", "check git status"])
        .assert()
        .success()
        .stdout(predicate::str::contains("check git status"));

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["run", "demo"])
        .assert()
        .success()
        .stdout(predicate::str::contains("demo"));

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["run", "demo", "check git status"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("declares no inputs"))
        .stderr(predicate::str::contains("--input name=value"));

    let (asked, transcript) = run_on_pty(&ws, &["run", "check git status"]);
    assert!(asked, "expected a terminal approval prompt:\n{transcript}");
    assert!(transcript.contains("[lazyhand approval]"), "{transcript}");
    assert!(transcript.contains("[y]es once"), "{transcript}");
    assert!(
        !transcript.contains("not a TTY"),
        "tty run should prompt, not deny up front:\n{transcript}"
    );
    assert!(
        transcript.contains("approval denied") && transcript.contains("terminal"),
        "{transcript}"
    );
}

fn run_on_pty(dir: &std::path::Path, args: &[&str]) -> (bool, String) {
    let script = r#"
import os, pty, select, subprocess, sys, time
master, slave = pty.openpty()
proc = subprocess.Popen(
    sys.argv[1:],
    stdin=slave,
    stdout=slave,
    stderr=slave,
    close_fds=True,
)
os.close(slave)
buf = b""
answered = False
deadline = time.time() + 20
while time.time() < deadline:
    if proc.poll() is not None:
        while select.select([master], [], [], 0)[0]:
            try:
                chunk = os.read(master, 4096)
            except OSError:
                break
            if not chunk:
                break
            buf += chunk
        break
    ready, _, _ = select.select([master], [], [], 0.2)
    if not ready:
        continue
    try:
        chunk = os.read(master, 4096)
    except OSError:
        break
    if not chunk:
        break
    buf += chunk
    if (not answered) and b"[y]es once" in buf:
        os.write(master, b"n\n")
        answered = True
try:
    os.close(master)
except OSError:
    pass
proc.wait(timeout=5)
sys.stdout.buffer.write(buf)
sys.exit(0 if answered else 3)
"#;
    let mut command = Command::new("python3");
    command
        .arg("-c")
        .arg(script)
        .arg(lazyhand_bin())
        .current_dir(dir);
    for arg in args {
        command.arg(arg);
    }
    let output = command.output().expect("python pty");
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.stderr.is_empty() {
        text.push_str("\npython stderr:\n");
        text.push_str(&String::from_utf8_lossy(&output.stderr));
    }
    text.push_str(&format!("\npython status: {}", output.status));
    (output.status.success(), text)
}

#[test]
fn cli_run_lua_error_persists_trace_and_exits_nonzero() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("lazyhand.toml"), "").unwrap();
    std::fs::write(
        tmp.path().join("manifest.yaml"),
        "schema: lazyhand/1\nname: boom\nversion: 0.1.0\n",
    )
    .unwrap();
    std::fs::write(
        tmp.path().join("workflow.lua"),
        "function workflow.main()\n  error(\"lua-trace-boom\")\nend\n",
    )
    .unwrap();

    AssertCommand::new(lazyhand_bin())
        .current_dir(tmp.path())
        .arg("run")
        .assert()
        .failure()
        .stdout(predicate::str::contains("status=Error"))
        .stdout(predicate::str::contains("error:"))
        .stdout(predicate::str::contains("lua-trace-boom"));

    let last = std::fs::read_to_string(tmp.path().join(".lazyhand/last-trace.jsonl"))
        .expect("last-trace.jsonl");
    assert!(last.contains("\"name\":\"lazyhand.run\""), "{last}");
    assert!(last.contains("\"status\":\"error\""), "{last}");
    assert!(last.contains("lua-trace-boom"), "{last}");

    let runs = tmp.path().join("runs");
    let traces: Vec<_> = std::fs::read_dir(&runs)
        .unwrap_or_else(|err| panic!("runs dir {}: {err}", runs.display()))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("jsonl"))
        .collect();
    assert_eq!(traces.len(), 1, "{traces:?}");
    let run_trace = std::fs::read_to_string(&traces[0]).unwrap();
    assert!(run_trace.contains("\"status\":\"error\""), "{run_trace}");
    assert!(run_trace.contains("lua-trace-boom"), "{run_trace}");
}

#[cfg(feature = "setup")]
fn spawn_models_ok() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_secs(5) {
            match listener.accept() {
                Ok((mut sock, _)) => {
                    let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(1)));
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf);
                    let body = b"{\"data\":[]}";
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(header.as_bytes());
                    let _ = sock.write_all(body);
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
                Err(_) => break,
            }
        }
    });
    port
}

#[cfg(feature = "setup")]
#[test]
fn cli_init_noninteractive_show_and_new_inherits_the_global_default() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let port = spawn_models_ok();
    let base = format!("http://127.0.0.1:{port}/v1");
    let secret = "sk-test-secret-value";

    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let output = AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("XDG_DATA_HOME", &data)
        .env_remove("LAZYHAND_DATA_DIR")
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args([
            "init",
            "--non-interactive",
            "--provider",
            "openai",
            "--model",
            "gpt-4o-mini",
            "--base-url",
            &base,
            "--key-stdin",
        ])
        .write_stdin(secret)
        .assert()
        .success()
        .stdout(predicate::str::contains("verify: PASS"))
        .stdout(predicate::str::contains("Next: lazyhand new my-workflows"))
        .stdout(predicate::str::contains("credentials"))
        .get_output()
        .clone();
    let stdout = String::from_utf8(output.stdout.clone()).unwrap();
    let stderr = String::from_utf8(output.stderr.clone()).unwrap();
    assert!(!stdout.contains(secret), "{stdout}");
    assert!(!stderr.contains(secret), "{stderr}");

    let creds = std::fs::read_to_string(config.join("credentials.toml")).unwrap();
    assert!(creds.contains(secret), "{creds}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(config.join("credentials.toml"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{mode:#o}");
    }
    let user_toml = std::fs::read_to_string(config.join("lazyhand.toml")).unwrap();
    assert!(user_toml.contains("[defaults]"), "{user_toml}");
    assert!(user_toml.contains("provider = \"openai\""), "{user_toml}");
    assert!(user_toml.contains("[providers.openai]"), "{user_toml}");
    assert!(!user_toml.contains(secret), "{user_toml}");
    let share = tmp.path().join("data").join("lazyhand");
    assert!(share.join("schemas/manifest.schema.json").is_file());
    assert!(share.join("schemas/lazyhand.toml.schema.json").is_file());
    assert!(share.join("lua/lazyhand.d.lua").is_file());
    assert!(share.join("lazyhand.toml").is_file());
    assert!(share.join("workflows/evolve/manifest.yaml").is_file());
    assert!(share.join("workflows/evolve/workflow.lua").is_file());
    let evolve_manifest =
        std::fs::read_to_string(share.join("workflows/evolve/manifest.yaml")).unwrap();
    assert!(
        evolve_manifest.contains("name: evolve"),
        "{evolve_manifest}"
    );
    assert!(
        evolve_manifest.contains("default: openai"),
        "{evolve_manifest}"
    );
    assert!(
        evolve_manifest.contains("allow: [openai]"),
        "{evolve_manifest}"
    );
    assert!(!config.join("manifest.schema.json").is_file());
    assert!(!config.join("Code").exists());

    let shown = AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args(["init", "--show"])
        .assert()
        .success()
        .stdout(predicate::str::contains("defaults.provider: openai"))
        .stdout(predicate::str::contains("OPENAI_API_KEY"))
        .stdout(predicate::str::contains("credentials file"))
        .get_output()
        .clone();
    let shown_out = String::from_utf8(shown.stdout).unwrap();
    assert!(!shown_out.contains(secret), "{shown_out}");

    let starter = tmp.path().join("my-workflows");
    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args([
            "new",
            starter.to_str().unwrap(),
            "--template",
            "self-evolving-workflow",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains(EVOLVE_TEST_SUMMARY))
        .stdout(predicate::str::contains(
            "lazyhand run \"check git status\"",
        ));
    let project_toml = std::fs::read_to_string(starter.join("lazyhand.toml")).unwrap();
    assert!(
        !project_toml.contains("[providers.openai]"),
        "{project_toml}"
    );
    assert!(project_toml.contains("[approvals]"), "{project_toml}");
    let manifest =
        std::fs::read_to_string(starter.join("workflows/my-workflows/manifest.yaml")).unwrap();
    assert!(
        !manifest.contains("$schema=../../manifest.schema.json"),
        "{manifest}"
    );
    assert!(manifest.contains("default: openai"), "{manifest}");
    assert!(manifest.contains("max_agent_steps: 16"), "{manifest}");

    let bare = tmp.path().join("bare-workflows");
    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args(["new", bare.to_str().unwrap(), "--template", "bare"])
        .assert()
        .success()
        .stdout(predicate::str::contains("1 passed, 0 failed"));
    let bare_workflow = bare.join("workflows/bare-workflows");
    let bare_manifest = std::fs::read_to_string(bare_workflow.join("manifest.yaml")).unwrap();
    assert!(
        !bare_manifest.contains("$schema=../../manifest.schema.json"),
        "{bare_manifest}"
    );
    assert!(bare_manifest.contains("default: openai"), "{bare_manifest}");
    let bare_lua = std::fs::read_to_string(bare_workflow.join("workflow.lua")).unwrap();
    assert!(!bare_lua.contains("evolve"), "{bare_lua}");
    assert!(!bare_workflow.join("prompts").exists());

    let agent = tmp.path().join("agent-workflows");
    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args(["new", agent.to_str().unwrap(), "--template", "agent"])
        .assert()
        .success()
        .stdout(predicate::str::contains("1 passed, 0 failed"))
        .stdout(predicate::str::contains(
            "lazyhand run \"check git status\"",
        ));
    let agent_workflow = agent.join("workflows/agent-workflows");
    let agent_lua = std::fs::read_to_string(agent_workflow.join("workflow.lua")).unwrap();
    assert!(agent_lua.contains("agent.run"), "{agent_lua}");
    assert!(agent_lua.contains("step(\"run_agent\""), "{agent_lua}");
    let agent_manifest = std::fs::read_to_string(agent_workflow.join("manifest.yaml")).unwrap();
    assert!(agent_manifest.contains("fs.read"), "{agent_manifest}");
    assert!(
        agent_manifest.contains("default: openai"),
        "{agent_manifest}"
    );

    let judge = tmp.path().join("judge-workflows");
    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args(["new", judge.to_str().unwrap(), "--template", "judge"])
        .assert()
        .success()
        .stdout(predicate::str::contains("1 passed, 0 failed"))
        .stdout(predicate::str::contains("--input candidate="));
    let judge_workflow = judge.join("workflows/judge-workflows");
    let judge_lua = std::fs::read_to_string(judge_workflow.join("workflow.lua")).unwrap();
    assert!(judge_lua.contains("agent.run"), "{judge_lua}");
    assert!(judge_lua.contains("verdict"), "{judge_lua}");
    let judge_manifest = std::fs::read_to_string(judge_workflow.join("manifest.yaml")).unwrap();
    assert!(judge_manifest.contains("criteria:"), "{judge_manifest}");
    assert!(judge_manifest.contains("grants: []"), "{judge_manifest}");

    for template in [
        "router",
        "pipeline",
        "approval-gate",
        "map-reduce",
        "diff-watch",
        "critic-loop",
        "plan-execute-verify",
        "best-of-n",
        "council",
        "guardrail",
        "daemon",
    ] {
        let dir = tmp.path().join(format!("{template}-workflows"));
        AssertCommand::new(lazyhand_bin())
            .env("LAZYHAND_CONFIG_DIR", &config)
            .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
            .args([
                "new",
                dir.to_str().unwrap(),
                "--template",
                template,
                "--no-lsp",
                "--non-interactive",
            ])
            .assert()
            .success()
            .stdout(predicate::str::contains("0 failed"));
        let workflow = dir.join(format!("workflows/{template}-workflows"));
        assert!(workflow.join("workflow.lua").is_file(), "{template}");
        assert!(workflow.join("manifest.yaml").is_file(), "{template}");
        assert!(!dir.join("workflow.lua").exists(), "{template}");
        if template == "daemon" {
            let toml = std::fs::read_to_string(dir.join("lazyhand.toml")).unwrap();
            assert!(toml.contains("[daemon]"), "{toml}");
            assert!(toml.contains("127.0.0.1:7420"), "{toml}");
            assert!(toml.contains("token_secret"), "{toml}");
        }
    }
}

#[cfg(feature = "setup")]
#[test]
fn cli_init_grok_saves_cli_fields_and_rejects_http_flags() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let grok = tmp.path().join("fake-grok");
    std::fs::write(
        &grok,
        "#!/bin/sh\nif [ \"$1\" = whoami ]; then echo 'user@example.test'; exit 0; fi\nexit 1\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&grok).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&grok, perms).unwrap();
    }

    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("XDG_DATA_HOME", &data)
        .env_remove("LAZYHAND_DATA_DIR")
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args([
            "init",
            "--non-interactive",
            "--provider",
            "grok",
            "--command",
            grok.to_str().unwrap(),
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("verify: PASS"));

    let user_toml = std::fs::read_to_string(config.join("lazyhand.toml")).unwrap();
    assert!(user_toml.contains("[providers.grok]"), "{user_toml}");
    assert!(user_toml.contains("kind = \"grok_cli\""), "{user_toml}");
    assert!(user_toml.contains("command = "), "{user_toml}");
    assert!(!user_toml.contains("base_url"), "{user_toml}");
    assert!(!user_toml.contains("api_key"), "{user_toml}");

    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("XDG_DATA_HOME", &data)
        .env_remove("LAZYHAND_DATA_DIR")
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args([
            "init",
            "--non-interactive",
            "--provider",
            "grok",
            "--base-url",
            "https://api.openai.com/v1",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--base-url is not used"));
}

#[cfg(feature = "setup")]
#[test]
fn cli_init_evolve_install_is_idempotent_preserves_edits_and_rejects_corrupt() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    let data = tmp.path().join("data");
    let personal = tmp.path().join("personal");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&data).unwrap();

    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("XDG_DATA_HOME", &data)
        .env("LAZYHAND_DATA_DIR", &personal)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args(["init", "--show"])
        .assert()
        .success();
    assert!(!personal.exists());

    let port = spawn_models_ok();
    let base = format!("http://127.0.0.1:{port}/v1");
    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("XDG_DATA_HOME", &data)
        .env("LAZYHAND_DATA_DIR", &personal)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args([
            "init",
            "--non-interactive",
            "--provider",
            "openai",
            "--base-url",
            &base,
            "--key-stdin",
        ])
        .write_stdin("sk-test")
        .assert()
        .success()
        .stdout(predicate::str::contains("verify: PASS"));

    let evolve_dir = personal.join("workflows/evolve");
    assert!(evolve_dir.join("manifest.yaml").is_file());
    let personal_toml = std::fs::read_to_string(personal.join("lazyhand.toml")).unwrap();
    assert!(
        personal_toml.contains("lazyhand.toml.schema.json"),
        "{personal_toml}"
    );
    assert!(!personal_toml.contains("[providers."), "{personal_toml}");

    let edited_prompt = "---\nname: evolve\noutput: { type: object }\n---\n# edited prompt\n";
    let edited_toml = format!("{personal_toml}# keep me\n");
    std::fs::write(evolve_dir.join("prompts/evolve.md"), edited_prompt).unwrap();
    std::fs::write(personal.join("lazyhand.toml"), &edited_toml).unwrap();

    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("XDG_DATA_HOME", &data)
        .env("LAZYHAND_DATA_DIR", &personal)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args([
            "init",
            "--non-interactive",
            "--provider",
            "openai",
            "--base-url",
            &base,
            "--key-stdin",
        ])
        .write_stdin("sk-test")
        .assert()
        .success();
    assert_eq!(
        std::fs::read_to_string(evolve_dir.join("prompts/evolve.md")).unwrap(),
        edited_prompt
    );
    assert_eq!(
        std::fs::read_to_string(personal.join("lazyhand.toml")).unwrap(),
        edited_toml
    );

    let corrupt = tmp.path().join("corrupt-personal");
    std::fs::create_dir_all(corrupt.join("workflows/evolve")).unwrap();
    std::fs::write(corrupt.join("workflows/evolve/workflow.lua"), "-- keep\n").unwrap();
    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("XDG_DATA_HOME", &data)
        .env("LAZYHAND_DATA_DIR", &corrupt)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args([
            "init",
            "--non-interactive",
            "--provider",
            "openai",
            "--base-url",
            &base,
            "--key-stdin",
        ])
        .write_stdin("sk-test")
        .assert()
        .failure();
    assert_eq!(
        std::fs::read_to_string(corrupt.join("workflows/evolve/workflow.lua")).unwrap(),
        "-- keep\n"
    );
}

#[cfg(all(feature = "tui", feature = "setup"))]
#[test]
fn cli_missing_workspace_opens_tui_or_prints_help() {
    let tmp = tempfile::tempdir().unwrap();
    let empty = tmp.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();

    AssertCommand::new(lazyhand_bin())
        .current_dir(&empty)
        .arg("tui")
        .assert()
        .failure()
        .stderr(predicate::str::contains("interactive terminal"));

    AssertCommand::new(lazyhand_bin())
        .current_dir(&empty)
        .args(["tui", empty.join("missing").to_str().unwrap()])
        .assert()
        .failure()
        .stderr(predicate::str::contains("cannot open"));

    AssertCommand::new(lazyhand_bin())
        .current_dir(&empty)
        .args(["check"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("lazyhand new"))
        .stderr(predicate::str::contains("pass a workflow path"));

    AssertCommand::new(lazyhand_bin())
        .current_dir(&empty)
        .assert()
        .failure()
        .stderr(predicate::str::contains("Usage:"));
}

#[test]
fn cli_run_provider_error_prints_init_or_doctor_hint() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let missing = tmp.path().join("missing-provider");
    std::fs::create_dir_all(missing.join("prompts")).unwrap();
    std::fs::write(
        missing.join("manifest.yaml"),
        "schema: lazyhand/1\nname: missing\nversion: 0.1.0\nproviders:\n  default: nope\n  allow: [nope]\ngrants:\n  - action: judge.call\n",
    )
    .unwrap();
    std::fs::write(
        missing.join("prompts/rank.md"),
        "---\nname: rank\ninputs:\n  item: { type: string }\nquestions:\n  ok:\n    type: noul\n    instructions: ok?\n---\n{{ item }}\n",
    )
    .unwrap();
    std::fs::write(
        missing.join("workflow.lua"),
        "function workflow.main()\n  return judge({ prompt = \"rank\", inputs = { item = \"a\" } })\nend\n",
    )
    .unwrap();
    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .current_dir(&missing)
        .args(["run", "--approve", "deny"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "hint: run `lazyhand init` to configure a provider",
        ));

    let down = tmp.path().join("provider-down");
    std::fs::create_dir_all(down.join("prompts")).unwrap();
    std::fs::write(
        down.join("lazyhand.toml"),
        "[providers.ollama]\nkind = \"ollama\"\nbase_url = \"http://127.0.0.1:1\"\nmodel = \"gpt-oss:20b\"\n",
    )
    .unwrap();
    std::fs::write(
        down.join("manifest.yaml"),
        "schema: lazyhand/1\nname: down\nversion: 0.1.0\nproviders:\n  default: ollama\n  allow: [ollama]\ngrants:\n  - action: judge.call\n    when: { provider: [\"ollama\"] }\n",
    )
    .unwrap();
    std::fs::write(
        down.join("prompts/rank.md"),
        "---\nname: rank\ninputs:\n  item: { type: string }\nquestions:\n  ok:\n    type: noul\n    instructions: ok?\n---\n{{ item }}\n",
    )
    .unwrap();
    std::fs::write(
        down.join("workflow.lua"),
        "function workflow.main()\n  return judge({ prompt = \"rank\", inputs = { item = \"a\" } })\nend\n",
    )
    .unwrap();
    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .current_dir(&down)
        .args(["run", "--approve", "deny"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "hint: run `lazyhand providers doctor`",
        ));
}

#[test]
fn cli_new_rejects_unusable_project_names_and_sanitizes_others() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    std::fs::create_dir_all(&config).unwrap();

    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args(["new", tmp.path().join("!!!").to_str().unwrap(), "--no-lsp"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "cannot derive a valid workflow name",
        ));
    assert!(!tmp.path().join("!!!").exists());

    let spaced = tmp.path().join("My Project");
    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args([
            "new",
            spaced.to_str().unwrap(),
            "--template",
            "bare",
            "--no-lsp",
            "--non-interactive",
        ])
        .assert()
        .success();
    let manifest =
        std::fs::read_to_string(spaced.join("workflows/My-Project/manifest.yaml")).unwrap();
    assert!(manifest.contains("name: My-Project"), "{manifest}");

    let cafe = tmp.path().join("café");
    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args([
            "new",
            cafe.to_str().unwrap(),
            "--template",
            "bare",
            "--no-lsp",
            "--non-interactive",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("workflow: caf"));
    assert!(cafe.join("workflows/caf/manifest.yaml").is_file());

    let hebrew = tmp.path().join("שלום");
    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args(["new", hebrew.to_str().unwrap(), "--no-lsp"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "cannot derive a valid workflow name",
        ));
}

#[test]
fn cli_legacy_top_level_root_workflow_still_checks_and_lists() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("legacy");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(
        ws.join("lazyhand.toml"),
        "[workspace]\nworkflows = [\".\", \"workflows/*\"]\n",
    )
    .unwrap();
    std::fs::write(
        ws.join("manifest.yaml"),
        "schema: lazyhand/1\nname: root\nversion: 0.1.0\n",
    )
    .unwrap();
    std::fs::write(
        ws.join("workflow.lua"),
        "function workflow.main() return {} end\n",
    )
    .unwrap();
    std::fs::create_dir_all(ws.join("tests")).unwrap();
    std::fs::write(
        ws.join("tests/root.test.lua"),
        "local t = require('lazyhand.test')\nt.test('ok', function() t.expect(true):equals(true) end)\n",
    )
    .unwrap();

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["check"])
        .assert()
        .success();
    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["test"])
        .assert()
        .success()
        .stdout(predicate::str::contains("1 passed, 0 failed"));
    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["workflow", "list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("root"));
    std::fs::write(ws.join("notes"), "x").unwrap();
    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["check", "notes"])
        .assert()
        .failure();
}

#[test]
fn cli_new_project_runs_the_single_workflow_by_name_and_from_the_project_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let ws = tmp.path().join("bare-run");
    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args([
            "new",
            ws.to_str().unwrap(),
            "--template",
            "bare",
            "--no-lsp",
            "--non-interactive",
        ])
        .assert()
        .success();

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["test", "bare-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains("1 passed, 0 failed"));
    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["check"])
        .assert()
        .success();
    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["run", "--no-tui", "--input", "task=hi"])
        .assert()
        .success();
    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["run", "bare-run", "--no-tui", "--input", "task=hi"])
        .assert()
        .success();
}

#[test]
fn cli_promoted_draft_can_be_run_from_the_project_workflow() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let ws = tmp.path().join("evolve");
    AssertCommand::new(lazyhand_bin())
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .args(["new", ws.to_str().unwrap(), "--no-lsp", "--non-interactive"])
        .assert()
        .success();

    write_simple_workflow(&ws.join("_drafts/specialist"), "specialist");
    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["workflow", "promote", "specialist", "--yes"])
        .assert()
        .success();

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["check"])
        .assert()
        .success();
    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["test"])
        .assert()
        .success();
    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["graph"])
        .assert()
        .success();

    let parent = ws.join("workflows/evolve");
    std::fs::write(
        parent.join("workflow.lua"),
        "function workflow.main()\n  local child = workflow.run(\"specialist\", {})\n  return { result = child.output, delegated_to = \"specialist\", draft_created = \"\", next_step = child.status }\nend\n",
    )
    .unwrap();

    let output = AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["run", "--no-tui", "--input", "task=delegate"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8(output).unwrap();
    assert!(stdout.contains("specialist"), "{stdout}");
    assert!(!stdout.contains("outside allowed folders"), "{stdout}");

    let promoted = std::fs::read_to_string(ws.join("workflows/specialist/manifest.yaml")).unwrap();
    if promoted.contains("$schema=") {
        assert!(promoted.contains("manifest.schema.json"), "{promoted}");
    }
}

#[test]
fn cli_workspace_paths_directory_reads_input_ask_and_check_warn() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path();
    std::fs::write(
        ws.join("lazyhand.toml"),
        "[workspace]\nworkflows = [\"workflows/*\"]\ndefault = \"root\"\n",
    )
    .unwrap();
    std::fs::write(ws.join("workspace.txt"), "from-workspace").unwrap();
    let workflow = ws.join("workflows/root");
    std::fs::create_dir_all(&workflow).unwrap();
    std::fs::write(
        workflow.join("manifest.yaml"),
        "schema: lazyhand/1\nname: root\nversion: 0.1.0\nlimits:\n  folders:\n    read: [\"./\"]\ngrants:\n  - action: fs.read\n    when: { path_within: [\"./\"] }\n",
    )
    .unwrap();
    std::fs::write(
        workflow.join("workflow.lua"),
        r#"function workflow.main()
  local dir_ok, dir_err = pcall(fs.read, "./")
  local ask = input.ask { prompt = "Name?" }
  check.record("review", false, { note = "nits" }, "warn")
  return {
    workspace = fs.read("./workspace.txt"),
    dir_ok = dir_ok,
    dir_err = tostring(dir_err),
    ask = ask.status,
  }
end
"#,
    )
    .unwrap();

    let output = AssertCommand::new(lazyhand_bin())
        .current_dir(ws)
        .args(["run", "--no-tui", "--approve", "allow"])
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stdout.contains("from-workspace"), "{stdout}");
    assert!(stdout.contains("unavailable"), "{stdout}");
    assert!(
        stdout.contains("fs.list") || stderr.contains("fs.list"),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(stdout.contains("check review: WARN"), "{stdout}");
    assert!(stderr.contains("input.ask requires user input"), "{stderr}");
    assert!(stderr.contains("permission grants"), "{stderr}");
}
