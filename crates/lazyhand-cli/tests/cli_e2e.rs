use std::io::Read;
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
        .stdout(predicate::str::contains("4 passed, 0 failed"));
}

#[test]
fn cli_check_bad_manifest_reports_line_and_column() {
    let h = TempHarness::builder()
        .manifest("schema: lazyhand/1\nname: bad\nversion: 0.1.0\nbogus_key: true\n")
        .build();

    AssertCommand::new(lazyhand_bin())
        .arg("check")
        .arg(h.root())
        .assert()
        .failure()
        .stderr(predicate::str::contains("manifest.yaml:4:"));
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

    // Verify `lazyhand trace <file>` renders the recorded tree
    AssertCommand::new(lazyhand_bin())
        .arg("trace")
        .arg(&trace_file)
        .assert()
        .success()
        .stdout(predicate::str::contains("lazyhand.run"))
        .stdout(predicate::str::contains("lazyhand.judge"));

    // Denied write outside ./work falls back to ./work/report.md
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

    // Let initial check complete and watcher register
    std::thread::sleep(Duration::from_millis(350));

    // Introduce a Lua syntax error
    std::fs::write(h.root().join("harness.lua"), "function broken(\n").unwrap();
    std::thread::sleep(Duration::from_millis(550));

    // Fix it again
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
fn cli_run_hot_reloads_on_change_and_ignores_work_dir() {
    let h = TempHarness::builder()
        .manifest(
            r#"
schema: lazyhand/1
name: hot-e2e
version: 0.1.0
limits:
  timeout: 30s
  folders:
    read: ["./"]
    write: ["./work"]
grants:
  - action: fs.write
    when: { path_within: ["./work"] }
"#,
        )
        .lua(
            r#"
function harness.main()
  fs.write("./work/side_effect.txt", "run1")
  return { version = "v1" }
end
"#,
        )
        .build();

    let mut child = Command::new(lazyhand_bin())
        .arg("run")
        .arg(h.root())
        .arg("--hot")
        .arg("--no-clear")
        .arg("--approve")
        .arg("deny")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn lazyhand run --hot");

    // Let first run finish (it also writes ./work/side_effect.txt which MUST NOT cause a reload loop)
    std::thread::sleep(Duration::from_millis(500));

    // Edit harness.lua to return v2 -> must reload and re-run
    std::fs::write(
        h.root().join("harness.lua"),
        r#"
function harness.main()
  return { version = "v2" }
end
"#,
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(700));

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
        stdout.contains("\"v1\""),
        "expected v1 output from first run, got:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("Reloading due to change"),
        "expected reload banner in stdout, got:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("\"v2\""),
        "expected v2 output after hot reload, got:\n{stdout}\nstderr:\n{stderr}"
    );
    // Ensure ./work side effect didn't cause infinite reload loops
    let run_count = stdout.matches("status=Ok").count();
    assert_eq!(
        run_count, 2,
        "expected exactly 2 runs (v1 and v2, ignoring ./work write), got {run_count}:\n{stdout}"
    );
}
