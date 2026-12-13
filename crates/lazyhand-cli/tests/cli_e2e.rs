use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use assert_cmd::Command as AssertCommand;
use lazyhand_testkit::TempHarness;
use predicates::prelude::*;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn lazyhand_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_lazyhand"))
}

#[test]
fn cli_check_and_test_vuln_triage_example() {
    let example = repo_root().join("examples/vuln-triage");

    AssertCommand::new(lazyhand_bin())
        .arg("check")
        .arg(&example)
        .assert()
        .success()
        .stdout(predicate::str::contains("OK (0 errors, 0 warnings)"));

    AssertCommand::new(lazyhand_bin())
        .arg("test")
        .arg(&example)
        .assert()
        .success()
        .stdout(predicate::str::contains("6 passed, 0 failed"));
}

#[test]
fn cli_run_vuln_triage_with_stubs_and_judge_fixtures_and_trace() {
    let example = repo_root().join("examples/vuln-triage");
    let sample_repo = example.join("fixtures/sample-repo");
    let stubs = example.join("tests/fixtures/stubs.yaml");
    let fixtures = example.join("tests/fixtures/judge");
    let tmp = tempfile::tempdir().unwrap();
    let trace_file = tmp.path().join("run.trace.jsonl");

    AssertCommand::new(lazyhand_bin())
        .arg("run")
        .arg(&example)
        .arg("--input")
        .arg(format!("repo={}", sample_repo.display()))
        .arg("--dry-run")
        .arg("--stubs")
        .arg(&stubs)
        .arg("--judge-fixtures")
        .arg(&fixtures)
        .arg("--approve")
        .arg("deny")
        .arg("--trace")
        .arg(format!("file:{}", trace_file.display()))
        .assert()
        .success()
        .stdout(predicate::str::contains("RUSTSEC-2026-0001"))
        .stdout(predicate::str::contains("0.93"))
        .stdout(predicate::str::contains("high"));

    AssertCommand::new(lazyhand_bin())
        .arg("trace")
        .arg(&trace_file)
        .assert()
        .success()
        .stdout(predicate::str::contains("lazyhand.run"))
        .stdout(predicate::str::contains("lazyhand.judge"));

    AssertCommand::new(lazyhand_bin())
        .arg("run")
        .arg(&example)
        .arg("--input")
        .arg(format!("repo={}", sample_repo.display()))
        .arg("--input")
        .arg("report_path=/elsewhere/report.md")
        .arg("--dry-run")
        .arg("--stubs")
        .arg(&stubs)
        .arg("--judge-fixtures")
        .arg(&fixtures)
        .arg("--approve")
        .arg("deny")
        .assert()
        .success()
        .stdout(predicate::str::contains("./work/report.md"));
}

#[test]
fn cli_init_lsp_writes_typings_luarc_and_schema() {
    let tmp = tempfile::tempdir().unwrap();
    AssertCommand::new(lazyhand_bin())
        .arg("init-lsp")
        .arg(tmp.path())
        .assert()
        .success();

    assert!(tmp.path().join("lazyhand.d.lua").exists());
    assert!(tmp.path().join(".luarc.json").exists());
    assert!(tmp.path().join("manifest.schema.json").exists());
}

#[test]
fn cli_check_watch_reacts_to_edits_without_executing() {
    let h = TempHarness::builder()
        .lua("function harness.main() error('must never execute during check') end\n")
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

    std::thread::sleep(Duration::from_millis(350));

    std::fs::write(h.root().join("harness.lua"), "function broken(\n").unwrap();
    std::thread::sleep(Duration::from_millis(550));

    std::fs::write(
        h.root().join("harness.lua"),
        "function harness.main() return { ok = true } end\n",
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(550));

    let _ = child.kill();
    let _ = child.wait();

    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_string(&mut stdout);
    }
    if let Some(mut err) = child.stderr.take() {
        let _ = err.read_to_string(&mut stderr);
    }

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
        "check --watch must never execute the harness"
    );
}

#[test]
fn cli_run_events_jsonl_stdout_is_pure_ndjson() {
    let h = lazyhand_testkit::TempHarness::builder()
        .lua(
            r#"
function harness.main()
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
                            .ends_with("harness.lua")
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
    let h = lazyhand_testkit::TempHarness::builder()
        .lua(
            r#"
function harness.main()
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
fn cli_graph_vuln_triage_json_and_mermaid() {
    let example = repo_root().join("examples/vuln-triage");

    let json = AssertCommand::new(lazyhand_bin())
        .arg("graph")
        .arg(&example)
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
    assert_eq!(value["harness"], "vuln-triage");
    assert_eq!(value["version"], "0.1.0");
    assert!(json.contains("\"file\": \"harness.lua\""));
    assert!(json.contains("shell.run cargo"));
    assert!(json.contains("judge triage-finding"));
    assert!(json.contains("\"kind\": \"entry\""));

    let mermaid = AssertCommand::new(lazyhand_bin())
        .arg("graph")
        .arg(&example)
        .arg("--format")
        .arg("mermaid")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let mermaid = String::from_utf8(mermaid).unwrap();
    assert!(mermaid.starts_with("flowchart TD\n"), "{mermaid}");
    assert!(mermaid.contains("harness.main"));
    assert!(mermaid.contains("|loop_body|"));
    assert!(mermaid.contains("|true|") || mermaid.contains("|false|"));

    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("graph.mmd");
    AssertCommand::new(lazyhand_bin())
        .arg("graph")
        .arg(&example)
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
fn cli_grants_apply_writes_overrides_and_manifest() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("manifest.yaml"),
        "schema: lazyhand/1\nname: grants\nversion: 0.1.0\ngrants:\n  - action: fs.read\n",
    )
    .unwrap();
    std::fs::write(
        tmp.path().join("harness.lua"),
        "function harness.main() return {} end\n",
    )
    .unwrap();
    let events = tmp.path().join("events.jsonl");
    std::fs::write(
        &events,
        r#"{"v":1,"seq":1,"ts_ms":1,"trace_id":"t","run_id":"run-9","span_id":"s","event":"grant.proposed","data":{"reason":"save reports","harness_dir":".","source":"proposal","grant":{"action":"fs.write","when":{"path_within":["./reports"]},"duration":"ongoing"}}}
"#,
    )
    .unwrap();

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
fn cli_spec_and_harness_promote() {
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
        draft.join("harness.lua"),
        "function harness.main()\n  return { ok = true }\nend\n",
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
        .args(["harness", "check", "_drafts/demo"])
        .assert()
        .success()
        .stdout(predicate::str::contains("OK"));

    AssertCommand::new(lazyhand_bin())
        .current_dir(tmp.path())
        .args(["harness", "promote", "demo", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "permissions for new harness `demo`",
        ))
        .stdout(predicate::str::contains("+ fs.read"))
        .stdout(predicate::str::contains(
            "promoted `_drafts/demo` -> `harnesses/demo`",
        ));

    assert!(
        tmp.path()
            .join("harnesses")
            .join("demo")
            .join("manifest.yaml")
            .is_file()
    );
    assert!(!draft.exists());
}

#[test]
fn cli_init_scaffolds_root_harness_and_passes_check_test_and_overwrite_guard() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("workspace");

    AssertCommand::new(lazyhand_bin())
        .args(["init", ws.to_str().unwrap()])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "harnesses/root && lazyhand check && lazyhand test",
        ))
        .stdout(predicate::str::contains("lazyhand run --approve"))
        .stdout(predicate::str::contains("lazyhand harness promote"));

    assert!(ws.join("lazyhand.toml").is_file());
    assert!(ws.join(".gitignore").is_file());
    assert!(ws.join("README.md").is_file());
    assert!(ws.join("_drafts").is_dir());
    assert!(ws.join("runs").is_dir());

    let harness_dirs: Vec<String> = std::fs::read_dir(ws.join("harnesses"))
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            entry
                .file_type()
                .ok()?
                .is_dir()
                .then(|| entry.file_name().to_string_lossy().to_string())
        })
        .collect();
    assert_eq!(harness_dirs, vec!["root".to_string()]);

    let root = ws.join("harnesses/root");
    assert!(root.join("lazyhand.d.lua").is_file());
    assert!(root.join(".luarc.json").is_file());
    assert!(root.join("manifest.schema.json").is_file());

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["check", "harnesses/root"])
        .assert()
        .success()
        .stdout(predicate::str::contains("OK (0 errors, 0 warnings)"));

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["test", "harnesses/root"])
        .assert()
        .success()
        .stdout(predicate::str::contains("4 passed, 0 failed"));

    AssertCommand::new(lazyhand_bin())
        .args(["init", ws.to_str().unwrap()])
        .assert()
        .failure()
        .stderr(predicate::str::contains("refusing to overwrite"))
        .stderr(predicate::str::contains("lazyhand.toml"))
        .stderr(predicate::str::contains("harnesses/root/manifest.yaml"));

    AssertCommand::new(lazyhand_bin())
        .args([
            "init",
            ws.to_str().unwrap(),
            "--force",
            "--provider",
            "openai-compat",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("provider: openai-compat"));

    let toml_text = std::fs::read_to_string(ws.join("lazyhand.toml")).unwrap();
    assert!(
        toml_text.contains("[providers.openai-compat]"),
        "{toml_text}"
    );
    assert!(toml_text.contains("OPENAI_API_KEY"), "{toml_text}");

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["check", "harnesses/root"])
        .assert()
        .success()
        .stdout(predicate::str::contains("OK (0 errors, 0 warnings)"));

    AssertCommand::new(lazyhand_bin())
        .current_dir(&ws)
        .args(["test", "harnesses/root"])
        .assert()
        .success()
        .stdout(predicate::str::contains("4 passed, 0 failed"));

    let no_lsp = tmp.path().join("no-lsp");
    std::fs::create_dir_all(&no_lsp).unwrap();
    AssertCommand::new(lazyhand_bin())
        .current_dir(&no_lsp)
        .args(["init", "--no-lsp"])
        .assert()
        .success();
    assert!(no_lsp.join("lazyhand.toml").is_file());
    assert!(!no_lsp.join("harnesses/root/lazyhand.d.lua").exists());
    assert!(!no_lsp.join("harnesses/root/.luarc.json").exists());
    assert!(!no_lsp.join("harnesses/root/manifest.schema.json").exists());
}

#[test]
fn cli_defaults_to_cwd_inside_harness_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("workspace");

    AssertCommand::new(lazyhand_bin())
        .args(["init", ws.to_str().unwrap()])
        .assert()
        .success();

    let root = ws.join("harnesses/root");

    AssertCommand::new(lazyhand_bin())
        .current_dir(&root)
        .args(["check"])
        .assert()
        .success()
        .stdout(predicate::str::contains("OK (0 errors, 0 warnings)"));

    AssertCommand::new(lazyhand_bin())
        .current_dir(&root)
        .args(["test"])
        .assert()
        .success()
        .stdout(predicate::str::contains("4 passed, 0 failed"));

    AssertCommand::new(lazyhand_bin())
        .current_dir(&root)
        .args(["harness", "check"])
        .assert()
        .success()
        .stdout(predicate::str::contains("OK (0 errors, 0 warnings)"));

    let draft = ws.join("_drafts/echo-task");
    std::fs::create_dir_all(draft.join("tests")).unwrap();
    std::fs::write(
        draft.join("manifest.yaml"),
        "schema: lazyhand/1\nname: echo-task\nversion: 0.1.0\ngrants: []\n",
    )
    .unwrap();
    std::fs::write(
        draft.join("harness.lua"),
        "function harness.main()\n  return { ok = true }\nend\n",
    )
    .unwrap();
    std::fs::write(
        draft.join("tests/basic.test.lua"),
        "local t = require(\"lazyhand.test\")\nt.test(\"returns ok\", function()\n  local out = t.run({})\n  t.expect(out.ok):equals(true)\nend)\n",
    )
    .unwrap();

    AssertCommand::new(lazyhand_bin())
        .current_dir(&root)
        .args(["harness", "promote", "echo-task", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "promoted `_drafts/echo-task` -> `harnesses/echo-task`",
        ));
    assert!(ws.join("harnesses/echo-task/manifest.yaml").is_file());
}

#[test]
fn cli_omitted_harness_dir_outside_harness_reports_clear_error() {
    let tmp = tempfile::tempdir().unwrap();

    for args in [&["check"][..], &["test"][..]] {
        AssertCommand::new(lazyhand_bin())
            .current_dir(tmp.path())
            .args(args)
            .assert()
            .failure()
            .stderr(predicate::str::contains("manifest.yaml"))
            .stderr(predicate::str::contains("harness.lua"))
            .stderr(predicate::str::contains("lazyhand init"))
            .stderr(predicate::str::contains("pass a harness path"));
    }
}
