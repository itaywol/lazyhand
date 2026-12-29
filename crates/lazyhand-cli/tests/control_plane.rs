#![cfg(feature = "tui")]

#[cfg(unix)]
use std::process::Command;

use assert_cmd::Command as AssertCommand;
use lazyhand_testkit::TempWorkflow;
use predicates::prelude::*;
use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_lazyhand");

#[test]
fn pipes_stay_plain_and_headless_input_falls_back_only_by_request() {
    let h = TempWorkflow::builder()
        .manifest("schema: lazyhand/1\nname: demo\nversion: 1.0.0\ninputs:\n  task: { type: string }\n")
        .lua(r#"function workflow.main(inputs)
  local a = input.ask { prompt = "First", default = "unused" }
  local b = input.ask { prompt = "Second", type = "confirm", default = false, fallback_default = true }
  return { task = inputs.task, first = a.status, second = b.status, value = b.value }
end"#).build();
    for flags in [
        vec!["run", "--tui", "--output", "json", "hi"],
        vec!["run", "--no-tui", "--output", "json", "--input", "task=hi"],
    ] {
        let output = AssertCommand::new(BIN)
            .current_dir(h.root())
            .args(flags)
            .assert()
            .success();
        assert_eq!(
            serde_json::from_slice::<Value>(&output.get_output().stdout).unwrap(),
            json!({"task":"hi","first":"unavailable","second":"answered","value":false})
        );
    }
    let allowed = AssertCommand::new(BIN)
        .current_dir(h.root())
        .args([
            "run",
            "--no-tui",
            "--approve",
            "allow",
            "--output",
            "json",
            "--input",
            "task=hi",
        ])
        .assert()
        .success();
    assert_eq!(
        serde_json::from_slice::<Value>(&allowed.get_output().stdout).unwrap(),
        json!({"task":"hi","first":"unavailable","second":"answered","value":false})
    );
    AssertCommand::new(BIN)
        .current_dir(h.root())
        .args(["run", "--tui"])
        .assert()
        .success()
        .stdout(predicate::str::contains("status=Ok"));
    AssertCommand::new(BIN)
        .current_dir(h.root())
        .arg("tui")
        .assert()
        .failure()
        .stderr(predicate::str::contains("interactive terminal"));
    AssertCommand::new(BIN)
        .current_dir(h.root())
        .assert()
        .failure()
        .stderr(predicate::str::contains("Usage:"));
}

#[cfg(unix)]
#[test]
fn terminal_run_prompts_persists_and_restores_the_screen() {
    let h = TempWorkflow::builder()
        .manifest("schema: lazyhand/1\nname: demo\nversion: 1.0.0\nlimits:\n  folders:\n    read: ['./']\napprovals:\n  rules:\n    - action: fs.read\n")
        .lua(r#"function workflow.main()
  --- Collect answer
  return step("answer", function()
    local answer = input.ask { prompt = "Private answer?", secret = true }
    local body = fs.read("data.txt")
    return { status = answer.status, body = body, hidden = answer.value }
  end)
end"#).build();
    std::fs::write(h.root().join("data.txt"), "finished-reading").unwrap();
    std::fs::write(
        h.root().join("lazyhand.toml"),
        "[workspace]\nworkflows = ['.']\n[approvals]\nchannel = 'terminal'\n",
    )
    .unwrap();
    let script = r#"
import fcntl, os, pty, re, select, struct, subprocess, sys, termios, time
master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 120, 0, 0))
original = termios.tcgetattr(slave)
proc = subprocess.Popen(sys.argv[1:], stdin=slave, stdout=slave, stderr=slave)
buf = b''
def expect(marker, reply):
    global buf
    deadline = time.monotonic() + 12
    while marker not in buf:
        if time.monotonic() > deadline or proc.poll() is not None:
            os.write(master, b'\x03\x03')
            raise RuntimeError((marker, re.sub(rb'\x1b\[[0-9;?]*[a-zA-Z]', b' ', buf).decode(errors='replace')[:1200]))
        if select.select([master], [], [], 0.1)[0]:
            buf += os.read(master, 65536)
    assert b'neverdisplay' not in buf
    buf = b''
    os.write(master, reply)
expect(b'Collect', b'\r')
expect(b'Access and models', b'\x13')
if len(sys.argv) > 2:
    expect(b'Private', b'neverdisplay\x13')
    expect(b'overrides', b'o')
    expect(b'Result', b'v')
    expect(b'finished-reading', b'q')
else:
    expect(b'Private', b'\x03')
    expect(b'cancelled', b'\x03')
# Keep draining: a full PTY buffer blocks the TUI's writes before it reads the key (macOS buffers are small).
deadline = time.monotonic() + 5
while proc.poll() is None and time.monotonic() < deadline:
    if select.select([master], [], [], 0.1)[0]:
        try:
            os.read(master, 65536)
        except OSError:
            break
assert proc.wait(timeout=5) == 0
assert original == termios.tcgetattr(slave)
"#;
    let status = Command::new("python3")
        .args(["-c", script, BIN, "run"])
        .current_dir(h.root())
        .status()
        .unwrap();
    assert!(status.success());
    let saved = std::fs::read_to_string(h.root().join(".lazyhand/last-trace.jsonl")).unwrap();
    assert!(!saved.contains("neverdisplay"));
    assert!(saved.contains("finished-reading"));
    assert!(
        h.root()
            .join("overrides")
            .read_dir()
            .unwrap()
            .next()
            .is_some()
    );
    let replay = AssertCommand::new(BIN)
        .current_dir(h.root())
        .args(["graph", "--view", "steps", "--from-trace", "last"])
        .assert()
        .success();
    let graph: Value = serde_json::from_slice(&replay.get_output().stdout).unwrap();
    assert_eq!(graph["nodes"][1]["status"], "ok");
    AssertCommand::new(BIN)
        .current_dir(h.root())
        .args(["run", "--events", "jsonl", "--approve", "deny"])
        .assert()
        .success()
        .stdout(predicate::str::contains("approval.requested").not());
    assert!(
        Command::new("python3")
            .args(["-c", script, BIN])
            .current_dir(h.root())
            .status()
            .unwrap()
            .success()
    );
    let replay = AssertCommand::new(BIN)
        .current_dir(h.root())
        .args(["graph", "--view", "steps", "--from-trace", "last"])
        .assert()
        .success();
    let graph: Value = serde_json::from_slice(&replay.get_output().stdout).unwrap();
    assert_eq!(graph["nodes"][1]["status"], "error", "{graph}");
}
