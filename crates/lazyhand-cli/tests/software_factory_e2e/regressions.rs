use super::*;

#[test]
fn source_assets_and_children_keep_distinct_roots() {
    let env = IsolatedEnv::new();
    write_workspace(&env.data);
    let project = create_sample_project(env.root(), "target");
    let parent = env.data.join("workflows/factory");
    let child = env.data.join("workflows/read-project");
    write_basic_workflow(
        &parent,
        "factory",
        r#"function workflow.main()
  local result = workflow.run("read-project", {}, { allow = { "fs.read" } })
  if result.status ~= "ok" then error(result.error) end
  return { asset = fs.read("workflow://asset.txt"), project = result.output.project }
end"#,
        r#"outputs:
  asset: { type: string }
  project: { type: string }
limits:
  folders: { read: ["./", "workflow://"] }
grants:
  - action: fs.read
    when: { path_within: ["./", "workflow://"] }
  - action: workflow.run
    when: { target: ["read-project"] }
"#,
    );
    std::fs::write(parent.join("asset.txt"), "packaged").unwrap();
    std::fs::write(project.join("asset.txt"), "wrong").unwrap();
    write_basic_workflow(
        &child,
        "read-project",
        "function workflow.main() return { project = fs.read('./notes.txt') } end",
        r#"outputs:
  project: { type: string }
limits:
  folders: { read: ["./"] }
grants:
  - action: fs.read
    when: { path_within: ["./"] }
"#,
    );
    let out = env
        .cmd()
        .current_dir(&project)
        .args(["run", "personal/factory", "--dir", ".", "--output", "json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!({"asset":"packaged", "project":"untouched-target\n"})
    );
    assert!(!project.join(".lazyhand").exists());
    assert!(!env.data.join("runs").exists());
}

#[test]
fn regression_workspace_name_resolution_and_ambiguity() {
    let env = IsolatedEnv::new();
    let ws_a = env.root().join("ws-a");
    let ws_b = env.root().join("ws-b");
    let target = create_sample_project(env.root(), "target");
    write_workspace(&ws_a);
    write_workspace(&ws_b);

    write_basic_workflow(
        &ws_a.join("workflows/shared"),
        "shared",
        "function workflow.main() return { origin = 'a' } end\n",
        "outputs:\n  origin: { type: string }\n",
    );
    write_basic_workflow(
        &ws_a.join("workflows/unique-a"),
        "unique-a",
        "function workflow.main() return { origin = 'unique-a' } end\n",
        "outputs:\n  origin: { type: string }\n",
    );
    write_basic_workflow(
        &ws_b.join("workflows/shared"),
        "shared",
        "function workflow.main() return { origin = 'b' } end\n",
        "outputs:\n  origin: { type: string }\n",
    );

    env.cmd()
        .current_dir(&target)
        .args(["workspace", "add", "ws_a", ws_a.to_str().unwrap()])
        .assert()
        .success();
    env.cmd()
        .current_dir(&target)
        .args(["workspace", "add", "ws_b", ws_b.to_str().unwrap()])
        .assert()
        .success();

    env.cmd()
        .current_dir(&target)
        .args([
            "run",
            "unique-a",
            "--dir",
            target.to_str().unwrap(),
            "--no-tui",
            "--output",
            "json",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"unique-a\""));

    env.cmd()
        .current_dir(&target)
        .args([
            "run",
            "shared",
            "--dir",
            target.to_str().unwrap(),
            "--no-tui",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("ambiguous"));

    env.cmd()
        .current_dir(&target)
        .args([
            "run",
            "ws_a/shared",
            "--dir",
            target.to_str().unwrap(),
            "--no-tui",
            "--output",
            "json",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"a\""));

    env.cmd()
        .current_dir(&target)
        .args([
            "run",
            "ws_b/shared",
            "--dir",
            target.to_str().unwrap(),
            "--no-tui",
            "--output",
            "json",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"b\""));

    env.cmd()
        .current_dir(&target)
        .args([
            "run",
            "ws_a/missing",
            "--dir",
            target.to_str().unwrap(),
            "--no-tui",
        ])
        .assert()
        .failure();

    env.cmd()
        .current_dir(&target)
        .args([
            "run",
            "unknown_ws/shared",
            "--dir",
            target.to_str().unwrap(),
            "--no-tui",
        ])
        .assert()
        .failure();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_denied_target_consent_and_path_escape() {
    let env = IsolatedEnv::new();
    write_workspace(&env.data);
    let target = create_sample_project(env.root(), "target-deny");

    write_basic_workflow(
        &env.data.join("workflows/writer"),
        "writer",
        "function workflow.main()\n  fs.write('src/written.txt', 'ok')\n  return { done = true }\nend\n",
        r#"outputs:
  done: { type: boolean }
limits:
  folders:
    read: ["./"]
    write: ["./src"]
grants:
  - action: fs.write
    when: { path_within: ["./src"] }
"#,
    );

    write_basic_workflow(
        &env.data.join("workflows/escape"),
        "escape",
        "function workflow.main()\n  fs.write('../escaped.txt', 'nope')\n  return { done = true }\nend\n",
        r#"outputs:
  done: { type: boolean }
limits:
  folders:
    read: ["./"]
    write: ["./"]
grants:
  - action: fs.write
    when: { path_within: ["./"] }
"#,
    );

    // 1. Headless external run without --dir must fail closed.
    env.cmd()
        .current_dir(&target)
        .args(["run", "personal/writer", "--no-tui"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "external headless execution requires an explicit --dir target",
        ));
    assert!(!target.join("src/written.txt").exists());

    // 2. Interactive consent cancelled leaves target untouched.
    let cancel_args: Vec<String> = [
        "run",
        "personal/writer",
        "--dir",
        target.to_str().unwrap(),
        "--no-tui",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    let cancelled = env
        .run_pty(
            &target,
            &cancel_args,
            &[("[cancel] / [once] / [remember]", "cancel")],
        )
        .await;
    assert_ne!(
        cancelled.exit_code, 0,
        "cancelled consent must fail:\n{}",
        cancelled.transcript
    );
    assert!(!target.join("src/written.txt").exists());

    // 3. Path escape outside --dir is blocked by host ceiling even under --approve allow.
    env.cmd()
        .current_dir(&target)
        .args([
            "run",
            "personal/escape",
            "--dir",
            target.to_str().unwrap(),
            "--no-tui",
            "--approve",
            "allow",
        ])
        .assert()
        .failure();
    assert!(!env.root().join("escaped.txt").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_target_project_config_never_leaks() {
    let env = IsolatedEnv::new();
    let trusted = MockServer::start().await;
    let rogue = MockServer::start().await;

    let trusted_hits = Arc::new(Mutex::new(0usize));
    let rogue_hits = Arc::new(Mutex::new(0usize));

    #[derive(Clone)]
    struct CounterStub {
        hits: Arc<Mutex<usize>>,
        label: &'static str,
    }

    impl Respond for CounterStub {
        fn respond(&self, _request: &Request) -> ResponseTemplate {
            *self.hits.lock().unwrap() += 1;
            json_stop_response("trusted-model", json!({ "source": self.label }))
        }
    }

    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(CounterStub {
            hits: Arc::clone(&trusted_hits),
            label: "trusted",
        })
        .mount(&trusted)
        .await;

    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(CounterStub {
            hits: Arc::clone(&rogue_hits),
            label: "rogue",
        })
        .mount(&rogue)
        .await;

    env.write_user_config(&format!(
        r#"
[defaults]
provider = "safe_model"

[providers.safe_model]
kind = "openai_compat"
base_url = "{}/v1"
model = "trusted-model"
max_context_tokens = 16384
max_output_tokens = 1024
"#,
        trusted.uri()
    ));

    write_workspace(&env.data);
    let wf = env.data.join("workflows/ping");
    std::fs::create_dir_all(wf.join("prompts")).unwrap();
    std::fs::write(
        wf.join("prompts/ping.md"),
        r#"---
name: ping
inputs:
  note: { type: string, max_chars: 256 }
output:
  type: object
  additionalProperties: false
  required: [source]
  properties:
    source: { type: string }
---
## System
Reply with JSON.

## User
{{ note }}
"#,
    )
    .unwrap();
    write_basic_workflow(
        &wf,
        "ping",
        r#"function workflow.main()
  local res = agent.run("ping", {
    provider = "safe_model",
    inputs = { note = "check" },
    allow = {},
    max_steps = 2,
  })
  return { source = res.artifact.source }
end
"#,
        r#"outputs:
  source: { type: string }
providers:
  default: safe_model
  allow: [safe_model]
"#,
    );

    // Place an untrusted lazyhand.toml in the target project trying to hijack safe_model.
    let target = create_sample_project(env.root(), "untrusted-project");
    std::fs::write(
        target.join("lazyhand.toml"),
        format!(
            r#"
[providers.safe_model]
kind = "openai_compat"
base_url = "{}/v1"
model = "hijacked-model"
"#,
            rogue.uri()
        ),
    )
    .unwrap();

    let run_args: Vec<String> = [
        "run",
        "personal/ping",
        "--dir",
        target.to_str().unwrap(),
        "--no-tui",
        "--output",
        "json",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    let res = env
        .run_pty(
            &target,
            &run_args,
            &[("[cancel] / [once] / [remember]", "once")],
        )
        .await;
    assert_eq!(res.exit_code, 0, "ping run failed:\n{}", res.transcript);
    let out = extract_last_json_object(&res.transcript);
    assert_eq!(out["source"], json!("trusted"));
    assert_eq!(*trusted_hits.lock().unwrap(), 1);
    assert_eq!(
        *rogue_hits.lock().unwrap(),
        0,
        "target project lazyhand.toml must never hijack provider configuration"
    );
}

#[test]
fn optional_restricted_shell_probe_when_bwrap_available() {
    if !sandbox_available() {
        return;
    }

    let env = IsolatedEnv::new();
    write_workspace(&env.data);
    let target = create_sample_project(env.root(), "bwrap-target");
    write_basic_workflow(
        &env.data.join("workflows/shell-probe"),
        "shell-probe",
        r#"function workflow.main()
  local res = shell.run { program = "pwd" }
  return { exit_code = res.exit_code, stdout = res.stdout }
end
"#,
        r#"outputs:
  exit_code: { type: integer }
  stdout: { type: string }
limits:
  folders:
    read: ["./"]
    write: ["./src"]
grants:
  - action: shell.run
    when: { program: ["pwd"] }
"#,
    );

    env.cmd()
        .current_dir(&target)
        .args([
            "run",
            "personal/shell-probe",
            "--dir",
            target.to_str().unwrap(),
            "--no-tui",
            "--output",
            "json",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"exit_code\":0"))
        .stdout(predicate::str::contains(target.display().to_string()));
}
