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
async fn project_consent_explains_home_cli_provider_and_auto_approval_before_start() {
    let env = IsolatedEnv::new();
    write_workspace(&env.data);
    env.write_user_config("[providers.grok_cli]\nkind = 'grok_cli'\n");
    let source = env.data.join("workflows/share");
    write_basic_workflow(
        &source,
        "share",
        "function workflow.main() error('should not start') end\n",
        r#"providers: { default: grok_cli }
approvals:
  rules:
    - action: fs.write
      when: { path_within: ["./reports"] }
      effect: ask
"#,
    );
    let args = ["run", "personal/share", "--no-tui", "--approve", "allow"].map(String::from);
    let choices = "[cancel] / [once] / [remember]";
    let result = env.run_pty(&env.home, &args, &[(choices, "")]).await;
    let text = result.transcript;
    assert_eq!(result.steps_matched, 1, "{text}");
    assert_ne!(result.exit_code, 0, "{text}");
    assert_eq!(text.matches(choices).count(), 1, "{text}");
    for expected in [
        "Run share in this folder?",
        &format!("Run in: {}", env.home.canonicalize().unwrap().display()),
        &format!(
            "Workflow source: {}",
            source.canonicalize().unwrap().display()
        ),
        "This is your home folder",
        "Restricted runs require isolated grok_build",
        "Auto-approved: Write files (within: ./reports)",
        "default: cancel",
        "project consent cancelled",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
    assert!(
        !text.contains("WhenSpec") && !text.contains("should not start"),
        "{text}"
    );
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

fn write_author_user_config(env: &IsolatedEnv, uri: &str) {
    env.write_user_config(&format!(
        r#"
[defaults]
provider = "author"

[providers.author]
kind = "openai_compat"
base_url = "{uri}/v1"
model = "author-model"
max_context_tokens = 32768
max_output_tokens = 4096

[providers.dev_model]
kind = "openai_compat"
base_url = "{uri}/v1"
model = "dev-model"
max_context_tokens = 32768
max_output_tokens = 4096

[providers.rev_model]
kind = "openai_compat"
base_url = "{uri}/v1"
model = "rev-model"
max_context_tokens = 32768
max_output_tokens = 4096
"#
    ));
}

fn write_custom_author(dir: &Path) {
    write_basic_workflow(
        dir,
        "custom",
        r##"function workflow.main(inputs)
  local asked = input.ask {
    prompt = "CUSTOM_AUTHOR_ACTIVE: " .. tostring(inputs.task),
  }
  local plan = input.plan {
    title = "Custom Author Plan",
    summary = "Plan from personal/custom",
    content = "# Custom Plan\n" .. tostring(asked.value or ""),
  }
  if plan.decision ~= "accept" then
    return { next_step = "custom-cancelled" }
  end
  drafts.write(
    "custom-built",
    "manifest.yaml",
    "schema: lazyhand/1\nname: custom-built\nversion: 0.1.0\noutputs:\n  note: { type: string }\n"
  )
  drafts.write(
    "custom-built",
    "workflow.lua",
    "function workflow.main() return { note = " .. json.encode(tostring(inputs.task)) .. " } end\n"
  )
  drafts.write(
    "custom-built",
    "tests/custom-built.test.lua",
    "require('lazyhand.test').test('ok', function() end)\n"
  )
  return { draft_created = "custom-built", next_step = "custom-done" }
end
"##,
        r#"inputs:
  task: { type: string, required: true }
outputs:
  draft_created: { type: string }
  next_step: { type: string }
grants:
  - action: introspect.policy
  - action: drafts.write
  - action: drafts.check
  - action: drafts.test
"#,
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_evolve_install_edit_persistence_and_reuse() {
    let env = IsolatedEnv::new();
    let server = MockServer::start().await;
    let stub = FactoryStub::default();
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(stub.clone())
        .mount(&server)
        .await;
    write_author_user_config(&env, &server.uri());

    let project = create_sample_project(env.root(), "edit-target");
    let evolve_args: Vec<String> = [
        "evolve",
        "Build a portable multi-role software factory workflow",
        "--provider",
        "author",
        "--role",
        "developer=dev_model",
        "--role",
        "reviewer=rev_model",
    ]
    .into_iter()
    .map(String::from)
    .collect();

    let declined = env
        .run_pty(&project, &evolve_args, &[("Install personal/evolve", "n")])
        .await;
    assert_eq!(declined.steps_matched, 1, "{}", declined.transcript);
    assert!(!env.data.join("workflows/evolve").exists());
    assert!(!env.data.join("_drafts").exists());

    let installed = env
        .run_pty(
            &project,
            &evolve_args,
            &[
                ("Install personal/evolve", "y"),
                ("[cancel] / [once] / [remember]", "once"),
                ("What should this workflow do", "initial install run"),
                ("Share a directory map", "n"),
                ("[d]eny [reason]:", "d"),
            ],
        )
        .await;
    assert_eq!(installed.steps_matched, 5, "{}", installed.transcript);
    let evolve_dir = env.data.join("workflows/evolve");
    let lua_path = evolve_dir.join("workflow.lua");
    let prompt_path = evolve_dir.join("prompts/brainstorm.md");
    assert!(evolve_dir.join("manifest.yaml").is_file());
    assert!(lua_path.is_file());
    assert!(prompt_path.is_file());
    assert!(!env.data.join("_drafts").exists());

    let original_lua = std::fs::read_to_string(&lua_path).unwrap();
    assert!(original_lua.contains("What should this workflow do"));
    let edited_lua = original_lua.replacen(
        "What should this workflow do",
        "CUSTOM_LUA_MARKER: What should this workflow do",
        1,
    );
    std::fs::write(&lua_path, &edited_lua).unwrap();

    let edited_prompt = format!(
        "{}\nCUSTOM_PROMPT_MARKER: always-preserve-marker\n",
        std::fs::read_to_string(&prompt_path).unwrap()
    );
    std::fs::write(&prompt_path, &edited_prompt).unwrap();

    let reused = env
        .run_pty(
            &project,
            &evolve_args,
            &[
                ("[cancel] / [once] / [remember]", "once"),
                ("CUSTOM_LUA_MARKER:", "edited author run"),
                ("Share a directory map", "n"),
                ("[d]eny [reason]:", "d"),
            ],
        )
        .await;
    assert_eq!(reused.steps_matched, 4, "{}", reused.transcript);
    assert!(!reused.transcript.contains("Install personal/evolve"));
    assert!(
        stub.calls().iter().any(|c| c
            .user
            .contains("CUSTOM_PROMPT_MARKER: always-preserve-marker")),
        "edited brainstorm prompt must take effect"
    );
    assert_eq!(std::fs::read_to_string(&lua_path).unwrap(), edited_lua);
    assert_eq!(
        std::fs::read_to_string(&prompt_path).unwrap(),
        edited_prompt
    );
}

async fn enable_repository_discovery(env: &IsolatedEnv, server: &MockServer) {
    use wiremock::matchers::body_string_contains;
    let manifest = env.data.join("workflows/evolve/manifest.yaml");
    let original = std::fs::read_to_string(&manifest).unwrap();
    let with_mcp = original.replace(
        "\ngrants:\n",
        r#"
mcp:
  github: [search_repositories]
grants:
  - action: mcp.call
    when: { server: [github], tool: [search_repositories] }
"#,
    );
    std::fs::write(manifest, with_mcp).unwrap();
    let config = env.data.join("lazyhand.toml");
    let original = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        config,
        format!("{original}\n[mcp.github]\nurl = \"{}/mcp\"\n", server.uri()),
    )
    .unwrap();
    for (rpc, result) in [
        (
            "initialize",
            json!({"protocolVersion":"2025-03-26","capabilities":{}}),
        ),
        (
            "tools/list",
            json!({"tools":[{"name":"search_repositories","description":"Find repositories","inputSchema":{"type":"object","properties":{"query":{"type":"string"}}}}]}),
        ),
        (
            "tools/call",
            json!({"content":[{"type":"text","text":"fixture/discovered-repo"}],"isError":false}),
        ),
    ] {
        let mut request = Mock::given(method("POST"))
            .and(path("/mcp"))
            .and(body_string_contains(format!("\"method\":\"{rpc}\"")));
        if rpc == "tools/call" {
            request = request
                .and(body_string_contains("org:fixture"))
                .and(body_string_contains("search_repositories"));
        }
        request
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"jsonrpc":"2.0","id":1,"result":result})),
            )
            .expect(1)
            .mount(server)
            .await;
    }
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_string_contains("notifications/initialized"))
        .respond_with(ResponseTemplate::new(202))
        .expect(1)
        .mount(server)
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_evolve_paused_plan_is_context_for_a_fresh_review() {
    let env = IsolatedEnv::new();
    let server = MockServer::start().await;
    let stub = FactoryStub::default();
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(stub.clone())
        .mount(&server)
        .await;
    write_author_user_config(&env, &server.uri());
    let project = create_sample_project(env.root(), "planning");
    let args = [
        "evolve",
        "Design a portable multi-role software factory for org:fixture",
        "--provider",
        "author",
    ]
    .map(String::from);
    let consent = ("[cancel] / [once] / [remember]", "once");
    let paused = env
        .run_pty(
            &project,
            &args,
            &[
                ("Install personal/evolve", "y"),
                consent,
                ("What should this workflow do", "Develop and verify"),
                ("Share a directory map", "n"),
                (
                    "[d]eny [reason]:",
                    "d Add bounded QA retries and explicit publish opt-in",
                ),
                ("Use your feedback for another model turn?", "pause"),
            ],
        )
        .await;
    assert_eq!(paused.exit_code, 0, "{}", paused.transcript);
    assert_eq!(
        paused.steps_matched, paused.steps_total,
        "{}",
        paused.transcript
    );
    assert!(
        paused.transcript.contains("Planning paused"),
        "{}",
        paused.transcript
    );
    assert_eq!(stub.calls().len(), 2);
    let trace = std::fs::read_dir(env.state.join("history/projects"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
        .join("last-trace.jsonl");
    let spans = lazyhand_telemetry::TraceRecorder::read_jsonl(&trace).unwrap();
    let root = spans.iter().find(|s| s.name == "lazyhand.run").unwrap();
    let id = root.attributes["run.id"].as_str().unwrap();
    assert!(paused.transcript.contains(id));
    let events = lazyhand_telemetry::read_events(&trace).unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.event == "interaction.resolved"
                && event.data["has_feedback"] == true
                && event.data.get("feedback").is_none())
    );
    enable_repository_discovery(&env, &server).await;
    let args = ["evolve", "--provider", "author", "--continue-plan", id].map(String::from);
    let resumed = env
        .run_pty(
            &project,
            &args,
            &[
                consent,
                ("What should this workflow do", "Continue development"),
                ("Share a directory map", "n"),
                ("Call github.search_repositories once", "y"),
                ("[d]eny [reason]:", "d"),
            ],
        )
        .await;
    assert_eq!(resumed.exit_code, 0, "{}", resumed.transcript);
    assert_eq!(
        resumed.steps_matched, resumed.steps_total,
        "{}",
        resumed.transcript
    );
    assert!(
        resumed.transcript.contains("Software Factory v2"),
        "{}",
        resumed.transcript
    );
    assert!(
        !resumed
            .transcript
            .contains("Where should this workflow be saved?")
    );
    let calls = stub.calls();
    assert_eq!(calls.len(), 4);
    assert!(calls[2].user.contains("Add bounded QA retries"));
    assert!(calls[3].user.contains("Software Factory v1"));
    assert!(calls[3].user.contains("Develop and verify"));
    assert!(calls[3].user.contains("fixture/discovered-repo"));
    assert!(!calls[1].user.contains("fixture/discovered-repo"));
    assert!(!calls.iter().any(|call| call.user.contains("app.txt")));
    assert!(!env.data.join("_drafts").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_evolve_custom_author_from_user_defaults() {
    let env = IsolatedEnv::new();
    write_workspace(&env.data);
    write_custom_author(&env.data.join("workflows/custom"));
    env.write_user_config("[defaults]\nevolve = \"personal/custom\"\n");

    let project = create_sample_project(env.root(), "custom-target");
    let args: Vec<String> = ["evolve", "Build custom widget"]
        .into_iter()
        .map(String::from)
        .collect();
    let res = env
        .run_pty(
            &project,
            &args,
            &[
                ("[cancel] / [once] / [remember]", "once"),
                ("CUSTOM_AUTHOR_ACTIVE:", "use custom author"),
                ("[d]eny [reason]:", "a"),
                ("Where should this workflow be saved?", "personal"),
                ("Write these files?", "y"),
            ],
        )
        .await;
    assert_eq!(res.exit_code, 0, "{}", res.transcript);
    assert_eq!(res.steps_matched, res.steps_total, "{}", res.transcript);
    assert!(!res.transcript.contains("Install personal/evolve"));
    assert!(res.transcript.contains("saved draft"), "{}", res.transcript);
    assert!(!env.data.join("workflows/evolve").exists());
    let saved_lua =
        std::fs::read_to_string(env.data.join("_drafts/custom-built/workflow.lua")).unwrap();
    assert!(saved_lua.contains("Build custom widget"));
    assert!(!project.join("_drafts").exists());
    assert!(!project.join("lazyhand.toml").exists());
    assert_eq!(count_jsonl_files(&env.state.join("history/runs")), 1);
    env.cmd()
        .current_dir(&project)
        .args(["trace", "last"])
        .assert()
        .success()
        .stdout(predicate::str::contains("workflow=custom"))
        .stdout(predicate::str::contains("[ERROR]").not());
    let project_trace = std::fs::read_dir(env.state.join("history/projects"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
        .join("last-trace.jsonl");
    let events = lazyhand_telemetry::read_events(&project_trace).unwrap();
    let waits = events
        .iter()
        .filter(|e| e.event == "interaction.requested")
        .filter_map(|e| e.data["action"].as_str().map(|action| (action, &e.data)))
        .collect::<Vec<_>>();
    assert_eq!(
        waits.iter().map(|(action, _)| *action).collect::<Vec<_>>(),
        ["input.plan", "drafts.destination", "drafts.confirm"]
    );
    for (_, data) in waits {
        for field in [
            "content",
            "feedback",
            "value",
            "options",
            "prompt",
            "path_hint",
        ] {
            assert!(data.get(field).is_none(), "{field} in authoring wait");
        }
    }
}

#[tokio::test]
async fn evolve_history_keeps_failures_private_and_diagnosable_after_exit() {
    let env = IsolatedEnv::new();
    write_workspace(&env.data);
    let author = env.data.join("workflows/evolve");
    let task = "private-authoring-task";
    let consent = "[cancel] / [once] / [remember]";
    let cases = [
        (
            "error('provider unavailable: ' .. inputs.task)",
            "provider unavailable",
        ),
        (
            "return { draft_created = 'missing' }",
            "did not write the reported draft",
        ),
        (
            "return { draft_created = 42 }",
            "does not match declared type",
        ),
    ];
    for (i, (body, expected)) in cases.into_iter().enumerate() {
        write_basic_workflow(
            &author,
            "evolve",
            &format!("function workflow.main(inputs) {body} end\n"),
            "inputs:\n  task: { type: string, required: true, sensitive: true }\noutputs:\n  draft_created: { type: string }\n",
        );
        let args = if i == 1 {
            vec![
                "run".into(),
                "personal/evolve".into(),
                task.into(),
                "--no-tui".into(),
            ]
        } else {
            vec!["evolve".into(), task.into()]
        };
        if i == 0 {
            let denied = env.run_pty(&env.data, &args, &[(consent, "cancel")]).await;
            assert_eq!(denied.steps_matched, 1, "{}", denied.transcript);
            assert!(!env.state.join("history").exists());
        }
        let failed = env.run_pty(&env.data, &args, &[(consent, "once")]).await;
        assert_ne!(failed.exit_code, 0, "{}", failed.transcript);
        assert!(
            failed.transcript.contains(expected),
            "{}",
            failed.transcript
        );
        assert_eq!(count_jsonl_files(&env.state.join("history/runs")), i + 1);
        assert!(!env.data.join("runs").exists());
        assert!(!env.data.join(".lazyhand").exists());
        let projects = env.state.join("history/projects");
        let project = std::fs::read_dir(projects)
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        let last = std::fs::read_to_string(project.path().join("last-trace.jsonl")).unwrap();
        assert!(!last.contains(task));
        let root = last
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .find(|span| span["name"] == "lazyhand.run")
            .unwrap();
        assert_eq!(root["status"], "error");
        let attrs = &root["attributes"];
        assert_eq!(attrs["run.authoring"], true);
        assert_eq!(attrs["run.dir"], json!(env.data.canonicalize().unwrap()));
        assert_eq!(
            attrs["workflow.source"],
            json!(author.canonicalize().unwrap())
        );
        for target in ["last", attrs["run.id"].as_str().unwrap()] {
            env.cmd()
                .current_dir(&env.data)
                .args(["trace", target])
                .assert()
                .success()
                .stdout(predicate::str::contains("[ERROR]"))
                .stdout(predicate::str::contains(expected))
                .stdout(predicate::str::contains(task).not());
        }
    }
    env.cmd()
        .current_dir(&env.data)
        .args([
            "run",
            "personal/evolve",
            task,
            "--resume",
            "last",
            "--from-step",
            "example",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("evolve --from"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_evolve_cancel_on_plan_destination_or_confirm_writes_nothing() {
    let env = IsolatedEnv::new();
    write_workspace(&env.data);
    write_custom_author(&env.data.join("workflows/custom"));
    env.write_user_config("[defaults]\nevolve = \"personal/custom\"\n");

    let project = create_sample_project(env.root(), "cancel-target");
    let args: Vec<String> = ["evolve", "Cancel test workflow"]
        .into_iter()
        .map(String::from)
        .collect();

    let plan_cancel = env
        .run_pty(
            &project,
            &args,
            &[
                ("[cancel] / [once] / [remember]", "once"),
                ("CUSTOM_AUTHOR_ACTIVE:", "cancel at plan"),
                ("[d]eny [reason]:", "d"),
            ],
        )
        .await;
    assert_eq!(plan_cancel.steps_matched, 3, "{}", plan_cancel.transcript);
    assert!(
        !plan_cancel
            .transcript
            .contains("Where should this workflow be saved?")
    );
    assert!(!env.data.join("_drafts").exists());
    assert!(!project.join("_drafts").exists());
    assert!(!project.join("lazyhand.toml").exists());

    let dest_cancel = env
        .run_pty(
            &project,
            &args,
            &[
                ("[cancel] / [once] / [remember]", "once"),
                ("CUSTOM_AUTHOR_ACTIVE:", "cancel at destination"),
                ("[d]eny [reason]:", "a"),
                ("Where should this workflow be saved?", "cancel"),
            ],
        )
        .await;
    assert_eq!(dest_cancel.steps_matched, 4, "{}", dest_cancel.transcript);
    assert!(!dest_cancel.transcript.contains("Write these files?"));
    assert!(!env.data.join("_drafts").exists());
    assert!(!project.join("_drafts").exists());
    assert!(!project.join("lazyhand.toml").exists());

    let confirm_cancel = env
        .run_pty(
            &project,
            &args,
            &[
                ("[cancel] / [once] / [remember]", "once"),
                ("CUSTOM_AUTHOR_ACTIVE:", "decline write confirmation"),
                ("[d]eny [reason]:", "a"),
                ("Where should this workflow be saved?", "project"),
                ("Write these files?", "n"),
            ],
        )
        .await;
    assert_eq!(
        confirm_cancel.steps_matched, 5,
        "{}",
        confirm_cancel.transcript
    );
    assert!(!env.data.join("_drafts").exists());
    assert!(!project.join("_drafts").exists());
    assert!(!project.join("lazyhand.toml").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_evolve_draft_collision_refused_unless_from_points_to_draft() {
    let env = IsolatedEnv::new();
    write_workspace(&env.data);
    write_custom_author(&env.data.join("workflows/custom"));
    env.write_user_config("[defaults]\nevolve = \"personal/custom\"\n");

    let project = create_sample_project(env.root(), "collision-target");
    let draft_dir = env.data.join("_drafts/custom-built");
    write_basic_workflow(
        &draft_dir,
        "custom-built",
        "function workflow.main() return { note = 'original-draft-v1' } end\n",
        "outputs:\n  note: { type: string }\n",
    );

    let collide_args: Vec<String> = ["evolve", "overwrite attempt"]
        .into_iter()
        .map(String::from)
        .collect();
    let collision = env
        .run_pty(
            &project,
            &collide_args,
            &[
                ("[cancel] / [once] / [remember]", "once"),
                ("CUSTOM_AUTHOR_ACTIVE:", "try overwrite"),
                ("[d]eny [reason]:", "a"),
                ("Where should this workflow be saved?", "personal"),
                ("Write these files?", "y"),
            ],
        )
        .await;
    assert_ne!(
        collision.exit_code, 0,
        "existing draft collision must be refused:\n{}",
        collision.transcript
    );
    assert!(
        std::fs::read_to_string(draft_dir.join("workflow.lua"))
            .unwrap()
            .contains("original-draft-v1")
    );

    let update_args: Vec<String> = [
        "evolve",
        "update existing draft",
        "--from",
        draft_dir.to_str().unwrap(),
    ]
    .into_iter()
    .map(String::from)
    .collect();
    let updated = env
        .run_pty(
            &project,
            &update_args,
            &[
                ("[cancel] / [once] / [remember]", "once"),
                ("CUSTOM_AUTHOR_ACTIVE:", "update in place"),
                ("[d]eny [reason]:", "a"),
                ("Where should this workflow be saved?", "personal"),
                ("Write these files?", "y"),
            ],
        )
        .await;
    assert_eq!(updated.exit_code, 0, "{}", updated.transcript);
    assert_eq!(
        updated.steps_matched, updated.steps_total,
        "{}",
        updated.transcript
    );
    assert!(
        updated.transcript.contains("saved draft"),
        "{}",
        updated.transcript
    );
    assert!(
        std::fs::read_to_string(draft_dir.join("workflow.lua"))
            .unwrap()
            .contains("update existing draft")
    );
}
