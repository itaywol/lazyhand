mod authoring;
mod capabilities;
mod consent;
mod engine;
mod prepare;
mod resume;

mod error;
#[cfg(test)]
mod graph_align;
mod observe;
mod process;
mod repl;
mod step;
mod strict;
mod stubs;
mod test_runner;
mod watcher;

pub use authoring::AuthoringSession;
pub use capabilities::{
    CallCounts, CheckRecord, CheckSeverity, SecretHandle, SensitiveValue, TestMockState,
};
pub use consent::{
    ConsentError, PersonalApproval, ProjectConsent, list_personal_approvals,
    project_access_preview, project_access_summary, revoke_personal_approval,
};
pub use engine::{
    ExecutionContext, GrantPersistCallback, RunMode, RunOptions, RunResult, RunStatus, Runtime,
};
pub use error::RuntimeError;
pub use prepare::{PreparedRun, prepare_run};
pub use repl::ReplSession;
pub use resume::{
    HistoricRun, ResumePlan, apply_edited_seed, current_step_names, current_workflow_hash,
    historic_from_spans, load_historic_run, parse_inject, plan_resume,
};
pub use step::{StepAction, StepController};
pub use strict::{apply_strict_mode, check_lua_syntax, setup_non_strict_package_path};
pub use stubs::{DryRunStubs, HttpStub, ShellStub};
pub use test_runner::{LAZYHAND_TEST_LUA, LuaTestCaseResult, LuaTestSuiteResult, run_lua_tests};
pub use watcher::{
    DEFAULT_DEBOUNCE_MS, WatcherHandle, is_ignored_watch_path, is_watched_path,
    start_debounced_watcher,
};

pub const LAZYHAND_D_LUA: &str = include_str!("../lua/lazyhand.d.lua");

/// Run static checks on a workflow package: manifest, prompts, module graph, Lua syntax, and entrypoint load.
pub fn check_package(pkg: &lazyhand_format::WorkflowPackage) -> Vec<lazyhand_format::Diagnostic> {
    let mut diags = pkg.check();
    diags.extend(check_lua_syntax(pkg));
    let has_lua_blocker = diags.iter().any(|d| {
        matches!(
            d.code.as_str(),
            "lua.syntax_error" | "lua.module_not_found" | "lua.invalid_require"
        )
    });
    if !has_lua_blocker {
        diags.extend(engine::check_workflow_entrypoint(pkg));
    }
    diags.extend(mcp_lock_diagnostics(pkg));
    diags.extend(scripted_approval_diagnostics(pkg));
    diags
}

fn scripted_approval_diagnostics(
    pkg: &lazyhand_format::WorkflowPackage,
) -> Vec<lazyhand_format::Diagnostic> {
    use std::collections::HashMap;
    use std::sync::Arc;

    use lazyhand_policy::{HostEnforcer, PolicyEngine};

    let root = pkg.root.as_std_path();
    let workspace = lazyhand_format::Workspace::discover(root);
    let resolver =
        engine::path_resolver_for_run(pkg, workspace.as_ref(), None, None, HashMap::new(), None);
    let enforcer = Arc::new(HostEnforcer::new(
        &lazyhand_format::LimitsSpec::default(),
        &resolver,
    ));
    match PolicyEngine::new(
        &pkg.manifest.grants,
        &pkg.manifest.approvals,
        resolver,
        enforcer,
        None,
        root,
    ) {
        Ok(_) => Vec::new(),
        Err(err) => vec![lazyhand_format::Diagnostic::error(
            lazyhand_format::SourceLocation::file(pkg.root.join("manifest.yaml")),
            "approvals.script_invalid",
            err,
        )],
    }
}

fn mcp_lock_diagnostics(
    pkg: &lazyhand_format::WorkflowPackage,
) -> Vec<lazyhand_format::Diagnostic> {
    let lock = match lazyhand_mcp::read_lock(pkg.root.as_std_path()) {
        Ok(lock) => lock,
        Err(err) => {
            return vec![lazyhand_format::Diagnostic::error(
                lazyhand_format::SourceLocation::file(pkg.root.join(lazyhand_mcp::LOCK_FILE)),
                "mcp.lock_invalid",
                err,
            )];
        }
    };
    lazyhand_mcp::verify_declared(&pkg.manifest.mcp, lock.as_ref())
        .into_iter()
        .map(|issue| {
            let location =
                lazyhand_format::SourceLocation::file(pkg.root.join(lazyhand_mcp::LOCK_FILE));
            if issue.error {
                lazyhand_format::Diagnostic::error(location, issue.code, issue.message)
            } else {
                lazyhand_format::Diagnostic::warning(location, issue.code, issue.message)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    mod grok_cli;
    mod interactions;

    use std::io::IsTerminal;
    use std::sync::Arc;
    use std::time::Duration;

    use camino::Utf8Path;
    use indexmap::IndexMap;
    use lazyhand_format::WorkflowPackage;
    use lazyhand_policy::{ApprovalOutcome, AutoChannel, ScriptedChannel};
    use lazyhand_providers::{Answer, MockProvider, OllamaProvider, ProviderRegistry};
    use lazyhand_secrets::{MapSecretProvider, Secret};
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    fn write_workflow(
        dir: &std::path::Path,
        manifest: &str,
        lua: &str,
        prompts: &[(&str, &str)],
        extra_files: &[(&str, &str)],
    ) -> WorkflowPackage {
        std::fs::write(dir.join("manifest.yaml"), manifest).unwrap();
        std::fs::write(dir.join("workflow.lua"), lua).unwrap();
        if !prompts.is_empty() {
            std::fs::create_dir_all(dir.join("prompts")).unwrap();
            for (name, content) in prompts {
                std::fs::write(dir.join("prompts").join(name), content).unwrap();
            }
        }
        for (rel, content) in extra_files {
            let p = dir.join(rel);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(p, content).unwrap();
        }
        WorkflowPackage::load(Utf8Path::from_path(dir).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn input_plan_and_three_arg_step_record_outputs() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = write_workflow(
            tmp.path(),
            "schema: lazyhand/1\nname: plan-step\nversion: 0.1.0\n",
            r#"
function workflow.main()
  local review = input.plan {
    title = "Ship it",
    content = "Plan: do the work",
    path_hint = "plans/ship.md",
  }
  local value = step("compute", { n = 2 }, function(input)
    return input.n + 1
  end)
  return { decision = review.decision, content = review.content, value = value }
end
"#,
            &[],
            &[],
        );
        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let denied = rt.run(&pkg, RunOptions::default()).await.unwrap();
        assert_eq!(denied.outputs["decision"], json!("deny"));
        let accepted = rt
            .run(
                &pkg,
                RunOptions {
                    test_mocks: Some(Arc::new(TestMockState::default())),
                    mode: RunMode::Test,
                    ..RunOptions::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(accepted.status, RunStatus::Ok);
        assert_eq!(accepted.outputs["decision"], json!("accept"));
        assert_eq!(accepted.outputs["value"], json!(3));
        let step = accepted
            .spans
            .iter()
            .find(|span| span.name == "lazyhand.step")
            .unwrap();
        assert_eq!(step.attributes["step.output"], json!(3));
        assert!(
            accepted
                .spans
                .iter()
                .any(|span| span.attributes.contains_key("workflow.hash"))
        );
    }

    #[tokio::test]
    async fn resume_replays_seeded_steps_and_rejects_unknown_or_drifted_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = write_workflow(
            tmp.path(),
            "schema: lazyhand/1\nname: resume-step\nversion: 0.1.0\n",
            r#"
function workflow.main()
  local first = step("one", function() return 1 end)
  local second = step("two", function() return first + 1 end)
  return { first = first, second = second }
end
"#,
            &[],
            &[],
        );
        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let first = rt.run(&pkg, RunOptions::default()).await.unwrap();
        let historic = historic_from_spans(&first.spans).unwrap();
        let plan = plan_resume(&pkg, &historic, "two", &[]).unwrap();
        let resumed = rt
            .run(
                &pkg,
                RunOptions {
                    resume: Some(plan),
                    ..RunOptions::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(resumed.outputs["second"], json!(2));
        assert!(plan_resume(&pkg, &historic, "missing", &[]).is_err());
        let mut drifted = historic.clone();
        drifted.hash = Some("deadbeef".into());
        assert!(plan_resume(&pkg, &drifted, "two", &[]).is_err());
        assert!(parse_inject("nope").is_err());
    }

    #[tokio::test]
    async fn strict_mode_blocks_io_os_debug_and_allows_local_require() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = r#"
schema: lazyhand/1
name: strict-test
version: 0.1.0
outputs:
  io_nil: { type: boolean }
  debug_nil: { type: boolean }
  os_exec_nil: { type: boolean }
  os_time_ok: { type: boolean }
  helper_val: { type: integer }
  bytecode_blocked: { type: boolean }
  escape_blocked: { type: boolean }
"#;
        let lua = r#"
local helper = require("lib.math_helper")
function workflow.main(inputs)
  local ok_bc, _ = pcall(load, "\x1bLua")
  local ok_esc, _ = pcall(require, "../outside")
  return {
    io_nil = (io == nil),
    debug_nil = (debug == nil),
    os_exec_nil = (os.execute == nil and os.getenv == nil and os.remove == nil),
    os_time_ok = (type(os.time()) == "number"),
    helper_val = helper.add(20, 22),
    bytecode_blocked = (not ok_bc),
    escape_blocked = (not ok_esc),
  }
end
"#;
        let pkg = write_workflow(
            tmp.path(),
            manifest,
            lua,
            &[],
            &[(
                "lib/math_helper.lua",
                "return { add = function(a, b) return a + b end }",
            )],
        );
        assert!(check_package(&pkg).is_empty());

        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let res = rt.run(&pkg, RunOptions::default()).await.unwrap();
        assert_eq!(res.status, RunStatus::Ok);
        assert_eq!(res.outputs["io_nil"], json!(true));
        assert_eq!(res.outputs["debug_nil"], json!(true));
        assert_eq!(res.outputs["os_exec_nil"], json!(true));
        assert_eq!(res.outputs["os_time_ok"], json!(true));
        assert_eq!(res.outputs["helper_val"], json!(42));
        assert_eq!(res.outputs["bytecode_blocked"], json!(true));
        assert_eq!(res.outputs["escape_blocked"], json!(true));
        assert!(res.spans.iter().any(|s| s.name == "lazyhand.module"));
    }

    #[tokio::test]
    async fn lua_config_loosening_is_rejected_before_main() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = r#"
schema: lazyhand/1
name: narrow-test
version: 0.1.0
limits:
  timeout: 10s
"#;
        let lua = r#"
workflow.config { limits = { timeout = "60s" } }
function workflow.main(inputs)
  return {}
end
"#;
        let pkg = write_workflow(tmp.path(), manifest, lua, &[], &[]);
        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let err = rt.run(&pkg, RunOptions::default()).await.unwrap_err();
        assert!(err.to_string().contains("limits.timeout"));
    }

    #[tokio::test]
    async fn disable_strict_mode_needs_approval() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = r#"
schema: lazyhand/1
name: nostrict-test
version: 0.1.0
strict: false
"#;
        let lua = r#"
function workflow.main(inputs)
  return { has_io = (io ~= nil) }
end
"#;
        let pkg = write_workflow(tmp.path(), manifest, lua, &[], &[]);
        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));

        let err = rt
            .run(
                &pkg,
                RunOptions {
                    approval_channel: Some(Arc::new(AutoChannel::deny())),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(err, RuntimeError::Policy(_)));

        let res = rt
            .run(
                &pkg,
                RunOptions {
                    approval_channel: Some(Arc::new(ScriptedChannel::from_queue([
                        ApprovalOutcome::Approved,
                    ]))),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(res.outputs["has_io"], json!(true));
    }

    #[tokio::test]
    async fn limit_runtime_hosts_enforces_provider_host_when_enabled() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/chat"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "model": "test",
                "message": { "content": "{\"ok\": true}" }
            })))
            .mount(&server)
            .await;

        let prompt = r#"---
name: p1
inputs:
  text: { type: string, max_chars: 100 }
questions:
  ok:
    type: noul
    instructions: Is it ok?
---
Evaluate: {{ text }}
"#;
        let lua = r#"
function workflow.main(inputs)
  local v = judge { prompt = "p1", inputs = { text = "hi" } }
  return { ok = v.ok.value }
end
"#;

        let mut reg = ProviderRegistry::new();
        reg.register(
            "ollama",
            Arc::new(OllamaProvider::new("ollama", server.uri(), "test")),
        );
        let rt = Runtime::new(reg, Arc::new(MapSecretProvider::new()));

        let tmp1 = tempfile::tempdir().unwrap();
        let m1 = r#"
schema: lazyhand/1
name: lrh-block
version: 0.1.0
limits:
  hosts: []
  limitRuntimeHosts: true
grants:
  - action: judge.call
    when: { provider: ["ollama"] }
providers:
  default: ollama
  allow: [ollama]
"#;
        let pkg1 = write_workflow(tmp1.path(), m1, lua, &[("p1.md", prompt)], &[]);
        let blocked = rt.run(&pkg1, RunOptions::default()).await.unwrap();
        assert_eq!(blocked.status, RunStatus::Error);
        let blocked_err = blocked.error.unwrap_or_default();
        assert!(blocked_err.contains("limitRuntimeHosts"), "{blocked_err}");
        assert!(blocked.spans.iter().any(|span| span.name == "lazyhand.run"
            && span.status == lazyhand_telemetry::SpanStatus::Error));

        let tmp2 = tempfile::tempdir().unwrap();
        let m2 = r#"
schema: lazyhand/1
name: lrh-default
version: 0.1.0
limits:
  hosts: []
grants:
  - action: judge.call
    when: { provider: ["ollama"] }
providers:
  default: ollama
  allow: [ollama]
"#;
        let pkg2 = write_workflow(tmp2.path(), m2, lua, &[("p1.md", prompt)], &[]);
        let res = rt.run(&pkg2, RunOptions::default()).await.unwrap();
        assert_eq!(res.outputs["ok"], json!(true));
    }

    #[tokio::test]
    async fn sensitive_fields_and_secrets_never_appear_in_traces() {
        let tmp = tempfile::tempdir().unwrap();
        let prompt = r#"---
name: sec-prompt
inputs:
  api_response: { type: string, max_chars: 200, sensitive: true }
questions:
  ok:
    type: noul
    instructions: ok?
---
Body: {{ api_response }}
"#;
        let manifest = r#"
schema: lazyhand/1
name: sens-test
version: 0.1.0
inputs:
  token_page: { type: string, required: true, sensitive: true }
grants:
  - action: judge.call
    when: { provider: ["mock"] }
providers:
  default: mock
  allow: [mock]
"#;
        let lua = r#"
function workflow.main(inputs)
  log.info("fetched", { body = sensitive("PRIVATE_LOG_DATA") })
  local v = judge { prompt = "sec-prompt", inputs = { api_response = inputs.token_page } }
  return { ok = v.ok.value }
end
"#;
        let pkg = write_workflow(tmp.path(), manifest, lua, &[("sec-prompt.md", prompt)], &[]);

        let mock = Arc::new(MockProvider::new("mock"));
        let mut ans = IndexMap::new();
        ans.insert(
            "ok".into(),
            Answer::Noul {
                value: true,
                probability: Some(0.99),
            },
        );
        mock.set_sticky_response("sec-prompt", MockProvider::simple_response("jev-1.14", ans));

        let mut reg = ProviderRegistry::new();
        reg.register("mock", mock);
        let secrets = Arc::new(MapSecretProvider::new().with("API_KEY", "sk-never-leak"));
        let _ = Secret::new("sk-never-leak");

        let rt = Runtime::new(reg, secrets);
        let res = rt
            .run(
                &pkg,
                RunOptions {
                    inputs: IndexMap::from([("token_page".into(), json!("SUPER_SENSITIVE_PAGE"))]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        let trace_json = serde_json::to_string(&res.spans).unwrap();
        assert!(!trace_json.contains("SUPER_SENSITIVE_PAGE"));
        assert!(!trace_json.contains("PRIVATE_LOG_DATA"));
        assert!(trace_json.contains("[sensitive]"));
    }

    #[tokio::test]
    async fn watcher_filter_and_debounced_reload_trigger() {
        let tmp = tempfile::tempdir().unwrap();
        let work_dir = tmp.path().join("work");
        let prompts_dir = tmp.path().join("prompts");
        std::fs::create_dir_all(&work_dir).unwrap();
        std::fs::create_dir_all(&prompts_dir).unwrap();
        std::fs::write(tmp.path().join("manifest.yaml"), "schema: lazyhand/1\n").unwrap();
        std::fs::write(
            tmp.path().join("workflow.lua"),
            "function workflow.main() return {} end\n",
        )
        .unwrap();

        assert!(is_watched_path(
            tmp.path(),
            &[],
            &tmp.path().join("workflow.lua")
        ));
        assert!(is_watched_path(
            tmp.path(),
            &[],
            &tmp.path().join("manifest.yaml")
        ));
        assert!(is_watched_path(tmp.path(), &[], &prompts_dir.join("p.md")));
        assert!(!is_watched_path(
            tmp.path(),
            &[],
            &work_dir.join("report.md")
        ));
        assert!(!is_watched_path(
            tmp.path(),
            &[],
            &tmp.path().join("run.trace.jsonl")
        ));

        let (_handle, mut rx) =
            start_debounced_watcher(tmp.path().to_path_buf(), vec![], 80).unwrap();

        tokio::time::sleep(Duration::from_millis(80)).await;

        std::fs::write(work_dir.join("report.md"), "ignored").unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
        while let Ok(Some(path)) = tokio::time::timeout_at(deadline, rx.recv()).await {
            assert!(
                !path.starts_with(&work_dir),
                "writes inside ./work must be ignored, got {}",
                path.display()
            );
        }

        std::fs::write(tmp.path().join("workflow.lua"), "-- updated\n").unwrap();
        let changed = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .expect("watcher should fire on workflow.lua change")
            .expect("channel open");
        assert!(changed.ends_with("workflow.lua"));
    }

    #[tokio::test]
    async fn capabilities_fs_shell_http_secrets_and_repl() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/echo"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("x-echo", "ok-sk-secret-token")
                    .set_body_string("{\"reply\":\"seen sk-secret-token\"}"),
            )
            .mount(&server)
            .await;

        let tmp = tempfile::tempdir().unwrap();
        let manifest = r#"
schema: lazyhand/1
name: caps-test
version: 0.1.0
limits:
  timeout: 30s
  folders:
    read: ["./"]
    write: ["./work"]
  hosts: ["127.0.0.1", "localhost"]
grants:
  - action: fs.read
    when: { path_within: ["./"] }
  - action: fs.write
    when: { path_within: ["./work"] }
  - action: shell.run
    when: { program: ["echo"] }
  - action: http.request
    when: { host: ["127.0.0.1", "localhost"] }
  - action: secret.use
    when: { secret: ["API_KEY"] }
"#;
        let lua = format!(
            r#"
function workflow.main()
  return step("all-caps", function()
    fs.write("./work/data.txt", "hello")
    local content = fs.read("./work/data.txt")
    local exists = fs.exists("./work/data.txt")
    local files = fs.list("./work")
    local sec = secrets.ref("API_KEY")
    local sh = shell.run {{ program = "echo", args = {{ "ran" }}, env = {{ TOKEN = sec }} }}
    local res = http.request {{
      method = "POST",
      url = "{uri}/echo",
      headers = {{ Authorization = secrets.bearer(sec), ["X-Plain"] = "1" }},
      body = json.encode({{ ping = true }}),
    }}
    local decoded = json.decode(res.body)
    check.record("http_ok", res.status == 200)
    return {{
      content = content,
      exists = exists,
      file_count = #files,
      shell_exit = sh.exit_code,
      shell_out = sh.stdout,
      http_status = res.status,
      reply = decoded.reply,
      sec_str = tostring(sec),
    }}
  end)
end
"#,
            uri = server.uri()
        );
        let pkg = write_workflow(tmp.path(), manifest, &lua, &[], &[]);
        let secrets = Arc::new(MapSecretProvider::new().with("API_KEY", "sk-secret-token"));
        let rt = Runtime::new(ProviderRegistry::new(), secrets);

        let res = rt.run(&pkg, RunOptions::default()).await.unwrap();
        assert_eq!(res.status, RunStatus::Ok);
        assert_eq!(res.outputs["content"], json!("hello"));
        assert_eq!(res.outputs["exists"], json!(true));
        assert_eq!(res.outputs["file_count"], json!(1));
        assert_eq!(res.outputs["shell_exit"], json!(0));
        assert_eq!(res.outputs["http_status"], json!(200));
        assert_eq!(res.outputs["sec_str"], json!("[redacted]"));
        assert_eq!(res.outputs["reply"], json!("seen [redacted]"));
        assert_eq!(res.checks.len(), 1);
        assert!(res.checks[0].passed);
        assert_eq!(res.checks[0].severity(), crate::CheckSeverity::Info);

        let repl = rt.build_repl_session(&pkg, None, None).unwrap();
        assert_eq!(repl.eval_line("1 + 2").await.unwrap(), Some("3".into()));
        assert_eq!(repl.eval_line("local x = 1").await.unwrap(), None);
    }

    #[tokio::test]
    async fn shell_run_reports_a_missing_or_non_directory_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = r#"
schema: lazyhand/1
name: cwd-test
version: 0.1.0
outputs:
  missing: { type: string }
  notdir: { type: string }
  spawn: { type: string }
grants:
  - action: shell.run
    when: { program: ["*"], dir: ["./"] }
"#;
        let lua = r#"
local function message(program, cwd)
  local ok, err = pcall(function()
    shell.run { program = program, args = {}, cwd = cwd }
  end)
  if ok then return "unexpected success" end
  return tostring(err)
end
function workflow.main()
  return {
    missing = message("echo", "./no-such-workdir"),
    notdir = message("echo", "./not-a-dir"),
    spawn = message("./not-a-dir", "./"),
  }
end
"#;
        let pkg = write_workflow(
            tmp.path(),
            manifest,
            lua,
            &[],
            &[("not-a-dir", "not a directory")],
        );
        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let res = rt.run(&pkg, RunOptions::default()).await.unwrap();
        let missing = res.outputs["missing"].as_str().unwrap();
        let notdir = res.outputs["notdir"].as_str().unwrap();
        let spawn = res.outputs["spawn"].as_str().unwrap();
        assert!(
            missing.contains("does not exist") && missing.contains("no-such-workdir"),
            "{missing}"
        );
        assert!(
            notdir.contains("is not a directory") && notdir.contains("not-a-dir"),
            "{notdir}"
        );
        assert!(
            spawn.contains("failed to spawn") && spawn.contains(" in `"),
            "{spawn}"
        );
    }

    #[tokio::test]
    async fn run_scoped_judge_request_covers_every_later_prompt() {
        let prompt = |name: &str| {
            format!(
                r#"---
name: {name}
inputs:
  text: {{ type: string, max_chars: 20 }}
questions:
  ok:
    type: noul
    instructions: ok?
---
{{{{ text }}}}
"#
            )
        };
        let tmp = tempfile::tempdir().unwrap();
        let manifest = r#"
schema: lazyhand/1
name: run-scope
version: 0.1.0
outputs:
  status: { type: string }
  n: { type: integer }
approvals:
  default_channel: terminal
  channels:
    terminal: { type: terminal, timeout: 5s }
  rules:
    - action: judge.call
      channel: terminal
providers:
  default: ollama
  allow: [ollama]
"#;
        let lua = r#"
function workflow.main()
  local r = permissions.request {
    action = "judge.call",
    provider = "ollama",
    scope = "run",
    reason = "triage every finding",
  }
  if r.status ~= "approved" then
    return { status = r.status, n = 0 }
  end
  local a = judge { prompt = "p1", inputs = { text = "a" } }
  local b = judge { prompt = "p2", inputs = { text = "b" } }
  local n = 0
  if a.ok.value then n = n + 1 end
  if b.ok.value then n = n + 1 end
  return { status = "ok", n = n }
end
"#;
        let p1 = prompt("p1");
        let p2 = prompt("p2");
        let pkg = write_workflow(
            tmp.path(),
            manifest,
            lua,
            &[("p1.md", &p1), ("p2.md", &p2)],
            &[],
        );

        let mock = Arc::new(MockProvider::new("ollama"));
        for name in ["p1", "p2"] {
            let mut ans = IndexMap::new();
            ans.insert(
                "ok".into(),
                Answer::Noul {
                    value: true,
                    probability: None,
                },
            );
            mock.set_sticky_response(name, MockProvider::simple_response("mock", ans));
        }
        let mut reg = ProviderRegistry::new();
        reg.register("ollama", mock);
        let rt = Runtime::new(reg, Arc::new(MapSecretProvider::new()));
        let res = rt
            .run(
                &pkg,
                RunOptions {
                    approval_channel: Some(Arc::new(ScriptedChannel::from_queue([
                        ApprovalOutcome::Approved,
                    ]))),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(res.outputs["status"], json!("ok"));
        assert_eq!(res.outputs["n"], json!(2));
    }

    #[tokio::test]
    async fn workflow_events_cover_capabilities_judge_approval_checks_and_logs() {
        let prompt = r#"---
name: p
inputs:
  text: { type: string, max_chars: 80, sensitive: true }
questions:
  ok:
    type: noul
    instructions: ok?
---
{{ text }}
"#;
        let tmp = tempfile::tempdir().unwrap();
        let manifest = r#"
schema: lazyhand/1
name: events-test
version: 0.1.0
inputs:
  token: { type: string, required: true, sensitive: true }
limits:
  timeout: 30s
  folders:
    read: ["./"]
    write: ["./work"]
grants:
  - action: fs.write
    when: { path_within: ["./work"] }
  - action: judge.call
    when: { provider: ["mock"] }
approvals:
  default_channel: terminal
  channels:
    terminal: { type: terminal, timeout: 5s }
  rules:
    - action: shell.run
      channel: terminal
providers:
  default: mock
  allow: [mock]
"#;
        let lua = r#"
function workflow.main(inputs)
  log.info("fetched", { body = sensitive("PRIVATE_LOG_DATA") })
  check.record("has_token", inputs.token ~= nil)
  return step("work", function()
    fs.write("./work/out.txt", "ok")
    local sh = shell.run { program = "echo", args = { "hi" } }
    local v = judge { prompt = "p", inputs = { text = inputs.token } }
    return { exit_code = sh.exit_code, ok = v.ok.value }
  end)
end
"#;
        let pkg = write_workflow(tmp.path(), manifest, lua, &[("p.md", prompt)], &[]);
        let mock = Arc::new(MockProvider::new("mock"));
        let mut ans = IndexMap::new();
        ans.insert(
            "ok".into(),
            Answer::Noul {
                value: true,
                probability: None,
            },
        );
        let mut reply = MockProvider::simple_response("jev-test", ans);
        reply.usage.cost = Some(0.0);
        reply.usage.reasoning_tokens = Some(13);
        mock.set_sticky_response("p", reply);
        let mut reg = ProviderRegistry::new();
        reg.register("mock", mock);

        let sink = lazyhand_telemetry::MemoryEventSink::new();
        let rt = Runtime::new(reg, Arc::new(MapSecretProvider::new()));
        let res = rt
            .run(
                &pkg,
                RunOptions {
                    inputs: IndexMap::from([("token".into(), json!("SUPER_SECRET_TOKEN"))]),
                    approval_channel: Some(Arc::new(ScriptedChannel::from_queue([
                        ApprovalOutcome::Approved,
                    ]))),
                    event_sinks: vec![Arc::new(sink.clone())],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(res.outputs["exit_code"], json!(0));
        assert_eq!(res.outputs["ok"], json!(true));

        let events = sink.snapshot();
        let blob = serde_json::to_string(&events).unwrap();
        assert!(!blob.contains("SUPER_SECRET_TOKEN"), "{blob}");
        assert!(!blob.contains("PRIVATE_LOG_DATA"), "{blob}");
        assert!(blob.contains("[sensitive]"));

        let step = events
            .iter()
            .find(|e| e.event == "step.started")
            .expect("step.started");
        let shell = events
            .iter()
            .find(|e| {
                e.event == "capability.started" && e.data["action"].as_str() == Some("shell.run")
            })
            .expect("shell capability.started");
        assert_eq!(shell.parent_span_id.as_deref(), Some(step.span_id.as_str()));
        assert!(events.iter().any(|e| {
            e.event == "capability.started" && e.data["capability"].as_str() == Some("fs")
        }));
        let requested = events
            .iter()
            .find(|e| {
                e.event == "approval.requested" && e.data["action"].as_str() == Some("shell.run")
            })
            .expect("approval.requested");
        let resolved = events
            .iter()
            .find(|e| e.event == "approval.resolved" && e.span_id == requested.span_id)
            .expect("approval.resolved");
        let finished = events
            .iter()
            .find(|e| e.event == "capability.finished" && e.span_id == shell.span_id)
            .expect("shell capability.finished");
        assert!(shell.seq < requested.seq && requested.seq < resolved.seq);
        assert!(resolved.seq < finished.seq);
        assert_eq!(resolved.data["outcome"].as_str(), Some("approved"));
        assert_eq!(resolved.data["scope"].as_str(), Some("once"));
        assert_eq!(finished.data["exit_code"], json!(0));
        assert_eq!(finished.data["status"].as_str(), Some("ok"));

        let judge_done = events
            .iter()
            .find(|e| e.event == "judge.finished")
            .expect("judge.finished");
        assert_eq!(judge_done.data["prompt"].as_str(), Some("p"));
        assert_eq!(judge_done.data["provider"].as_str(), Some("mock"));
        assert_eq!(judge_done.data["model"].as_str(), Some("jev-test"));
        assert_eq!(
            judge_done.data["usage"],
            json!({ "cost": 0.0, "reasoning_tokens": 13 })
        );
        let judge = res
            .spans
            .iter()
            .find(|s| s.name == "lazyhand.judge")
            .unwrap();
        assert_eq!(judge.attributes["usage.cost"], json!(0.0));
        assert!(judge_done.data.get("duration_ms").is_some());
        let path = tmp.path().join("spans.jsonl");
        lazyhand_telemetry::write_spans_jsonl(&path, &res.spans).unwrap();
        let replay = lazyhand_telemetry::read_events(&path).unwrap();
        let interaction = replay
            .iter()
            .find(|e| e.event == "interaction.requested")
            .unwrap();
        assert_eq!(
            interaction.parent_span_id.as_ref(),
            Some(&requested.span_id)
        );
        assert_eq!(interaction.run_id, res.run_id);
        for stream in [&events, &replay] {
            let mut projector = lazyhand_telemetry::GraphProjector::new(
                lazyhand_format::build_graph(&pkg).unwrap(),
            );
            for event in stream {
                projector.apply(event);
                if event.event == "interaction.requested" {
                    let snapshot = projector.snapshot(lazyhand_format::GraphView::Steps);
                    assert_eq!(
                        snapshot.nodes[1].status,
                        lazyhand_telemetry::NodeStatus::WaitingApproval
                    );
                }
            }
            let snapshot = projector.snapshot(lazyhand_format::GraphView::Steps);
            assert_eq!(snapshot.nodes[1].status, lazyhand_telemetry::NodeStatus::Ok);
            assert_eq!(snapshot.nodes[1].usage.reasoning_tokens, 13);
            assert_eq!(snapshot.nodes[1].usage, snapshot.usage);
        }
        assert!(events.iter().any(|e| e.event == "judge.started"));
        assert!(events.iter().any(|e| {
            e.event == "check.recorded"
                && e.data["name"].as_str() == Some("has_token")
                && e.data["passed"].as_bool() == Some(true)
        }));
        assert!(
            events
                .iter()
                .any(|e| e.event == "log.emitted" && e.data["level"].as_str() == Some("info"))
        );
        assert!(
            events
                .iter()
                .any(|e| e.event == "run.finished" && e.data["status"].as_str() == Some("ok"))
        );
    }

    #[tokio::test]
    async fn flow_events_trace_workflow_lines_and_skip_mlua_frames() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = r#"
schema: lazyhand/1
name: flow-test
version: 0.1.0
inputs:
  token: { type: string, required: true, sensitive: true }
limits:
  folders:
    read: ["./"]
grants:
  - action: fs.read
    when: { path_within: ["./"] }
"#;
        let lua = r#"
function workflow.main(inputs)
  local token = inputs.token
  local function bump(x)
    return x + 1
  end
  local n = 0
  if token ~= nil then
    n = bump(1)
  end
  for i = 1, 2 do
    n = n + i
  end
  fs.exists("./workflow.lua")
  return { n = n }
end
"#;
        let pkg = write_workflow(tmp.path(), manifest, lua, &[], &[]);
        let sink = lazyhand_telemetry::MemoryEventSink::new();
        let step = !std::io::stdin().is_terminal();
        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let res = tokio::time::timeout(
            Duration::from_secs(10),
            rt.run(
                &pkg,
                RunOptions {
                    inputs: IndexMap::from([("token".into(), json!("SUPER_SECRET_TOKEN"))]),
                    events_flow: true,
                    events_locals: true,
                    step_mode: step,
                    step_lines: step,
                    event_sinks: vec![Arc::new(sink.clone())],
                    ..Default::default()
                },
            ),
        )
        .await
        .expect("flow run timed out")
        .unwrap();
        assert_eq!(res.outputs["n"], json!(5));

        let events = sink.snapshot();
        let blob = serde_json::to_string(&events).unwrap();
        assert!(!blob.contains("__mlua_async_poll"), "{blob}");
        assert!(!blob.contains("SUPER_SECRET_TOKEN"), "{blob}");
        assert!(events.iter().any(|e| {
            e.event == "flow.line"
                && e.data["source"].as_str().unwrap_or("").contains("if token")
                && e.data["locals"]["token"].as_str() == Some("[sensitive]")
        }));
        assert!(events.iter().any(|e| {
            e.event == "flow.line" && e.data["source"].as_str().unwrap_or("").contains("for i")
        }));
        assert!(
            events
                .iter()
                .any(|e| { e.event == "flow.call" && e.data["func"].as_str() == Some("bump") })
        );
        assert!(
            events
                .iter()
                .any(|e| { e.event == "flow.return" && e.data["func"].as_str() == Some("bump") })
        );
        assert!(events.iter().any(|e| e.event == "capability.started"));
    }

    #[tokio::test]
    async fn flow_line_cap_stops_line_events_but_keeps_calls() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = r#"
schema: lazyhand/1
name: flow-cap
version: 0.1.0
"#;
        let lua = r#"
function workflow.main()
  local function tick()
    return 1
  end
  local n = 0
  for i = 1, 30 do
    n = n + tick()
  end
  return { n = n }
end
"#;
        let pkg = write_workflow(tmp.path(), manifest, lua, &[], &[]);
        let sink = lazyhand_telemetry::MemoryEventSink::new();
        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let res = rt
            .run(
                &pkg,
                RunOptions {
                    events_flow: true,
                    flow_line_cap: 3,
                    event_sinks: vec![Arc::new(sink.clone())],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(res.outputs["n"], json!(30));
        let events = sink.snapshot();
        let lines = events.iter().filter(|e| e.event == "flow.line").count();
        let calls = events
            .iter()
            .filter(|e| e.event == "flow.call" && e.data["func"].as_str() == Some("tick"))
            .count();
        assert!(lines <= 3, "flow.line count {lines}");
        assert!(calls >= 10, "flow.call count {calls} lines {lines}");
    }

    #[tokio::test]
    async fn workflow_run_is_nested_narrow_and_depth_limited() {
        let tmp = tempfile::tempdir().unwrap();
        let sub = tmp.path().join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(
            tmp.path().join("manifest.yaml"),
            r#"
schema: lazyhand/1
name: parent
version: 0.1.0
limits:
  timeout: 30s
  folders:
    read: ["./"]
    write: ["./"]
  hosts: ["api.example.com"]
  max_judge_calls: 2
grants:
  - action: fs.write
    when: { path_within: ["./"] }
  - action: workflow.run
    when: { target: ["./sub", "./sub/*"] }
"#,
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("workflow.lua"),
            r#"
function workflow.main()
  permissions.propose({
    action = "fs.write",
    when = { path_within = { "./sub/reports" } },
  }, { reason = "save reports" })
  local ok, err = pcall(function()
    fs.write("./manifest.yaml", "hack")
  end)
  local child = workflow.run("./sub", { name = "ada" }, { timeout_sec = 5 })
  child.manifest_blocked = (not ok)
  child.manifest_err = tostring(err)
  return child
end
"#,
        )
        .unwrap();
        std::fs::write(
            sub.join("manifest.yaml"),
            r#"
schema: lazyhand/1
name: sub
version: 0.1.0
inputs:
  name: { type: string, required: true }
limits:
  timeout: 120s
  folders:
    read: ["./"]
    write: ["./", "/tmp"]
  hosts: ["api.example.com", "evil.com"]
  max_judge_calls: 9
grants:
  - action: fs.write
    when: { path_within: ["/etc/lazyhand-escape"] }
  - action: http.request
    when: { host: ["evil.com"] }
  - action: workflow.run
    when: { target: ["."] }
approvals:
  rules:
    - action: fs.write
      effect: ask
"#,
        )
        .unwrap();
        std::fs::write(
            sub.join("workflow.lua"),
            r#"
function workflow.main(inputs)
  local _, evil_err = pcall(function()
    http.request { url = "http://evil.com/x" }
  end)
  local _, tmp_err = pcall(function()
    fs.write("/etc/lazyhand-escape/nope.txt", "nope")
  end)
  local _, ask_err = pcall(function()
    fs.write("./needs-approval.txt", "x")
  end)
  local again = workflow.run(".", { name = inputs.name })
  return {
    name = inputs.name,
    evil = tostring(evil_err),
    tmp = tostring(tmp_err),
    ask = tostring(ask_err),
    again_status = again.status,
    again_error = again.error or "",
  }
end
"#,
        )
        .unwrap();

        let pkg = WorkflowPackage::load(Utf8Path::from_path(tmp.path()).unwrap()).unwrap();
        let sink = lazyhand_telemetry::MemoryEventSink::new();
        let root = tmp.path().to_path_buf();
        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let res = rt
            .run(
                &pkg,
                RunOptions {
                    approval_channel: Some(Arc::new(AutoChannel::deny())),
                    event_sinks: vec![Arc::new(sink.clone())],
                    max_depth: 1,
                    on_pending_grants: Some(Arc::new(move |grants| {
                        vec![lazyhand_format::GrantPersistRequest {
                            root: root.clone(),
                            mode: lazyhand_format::GrantPersistMode::Overrides,
                            grants: grants.iter().map(|g| g.grant.clone()).collect(),
                            source_run_id: grants.first().map(|g| g.run_id.clone()),
                            reason: Some("save reports".into()),
                        }]
                    })),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        assert_eq!(res.outputs["status"], json!("ok"));
        assert_eq!(res.outputs["manifest_blocked"], json!(true));
        assert!(
            res.outputs["manifest_err"]
                .as_str()
                .unwrap()
                .contains("only the runtime can persist grants"),
            "{}",
            res.outputs["manifest_err"]
        );
        let output = &res.outputs["output"];
        assert_eq!(output["name"], json!("ada"));
        assert!(
            output["evil"].as_str().unwrap().contains("not allowed"),
            "{}",
            output["evil"]
        );
        assert!(
            output["tmp"].as_str().unwrap().contains("outside allowed"),
            "{}",
            output["tmp"]
        );
        assert!(
            output["ask"].as_str().unwrap().contains("[sub]"),
            "{}",
            output["ask"]
        );
        assert_eq!(output["again_status"], json!("denied"));
        assert!(
            output["again_error"]
                .as_str()
                .unwrap()
                .contains("max_depth"),
            "{}",
            output["again_error"]
        );

        let events = sink.snapshot();
        let parent_trace = events[0].trace_id.clone();
        assert!(events.iter().all(|event| event.trace_id == parent_trace));
        let run_span = events
            .iter()
            .find(|event| {
                event.event == "capability.started" && event.data["action"] == "workflow.run"
            })
            .expect("workflow.run span");
        let child_run = events
            .iter()
            .find(|event| event.event == "run.started" && event.data["workflow"] == "sub")
            .expect("child run");
        assert_eq!(
            child_run.parent_span_id.as_deref(),
            Some(run_span.span_id.as_str())
        );
        assert_ne!(child_run.run_id, res.run_id);
        assert!(events.iter().any(|event| event.event == "grant.proposed"));
        assert!(events.iter().any(|event| event.event == "grant.persisted"));
        let approval = events
            .iter()
            .find(|event| event.event == "approval.requested")
            .expect("child approval");
        assert!(
            approval.data["reason"].as_str().unwrap().contains("[sub]"),
            "{}",
            approval.data["reason"]
        );

        let reloaded = WorkflowPackage::load(Utf8Path::from_path(tmp.path()).unwrap()).unwrap();
        assert!(reloaded.manifest.grants.iter().any(|grant| {
            grant.action == lazyhand_format::ActionKind::FsWrite
                && grant
                    .when
                    .path_within
                    .as_ref()
                    .is_some_and(|paths| paths.iter().any(|p| p.contains("reports")))
        }));
        assert!(
            !tmp.path().join("manifest.yaml").exists() || {
                let text = std::fs::read_to_string(tmp.path().join("manifest.yaml")).unwrap();
                !text.contains("hack")
            }
        );
    }

    #[tokio::test]
    async fn lua_tests_can_stub_workflow_run() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("tests")).unwrap();
        std::fs::write(
            tmp.path().join("manifest.yaml"),
            r#"
schema: lazyhand/1
name: stub-parent
version: 0.1.0
limits:
  folders:
    read: ["./"]
grants:
  - action: workflow.run
    when: { target: ["./missing"] }
"#,
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("workflow.lua"),
            r#"
function workflow.main()
  local child = workflow.run("./missing", {})
  return child.output or { status = child.status }
end
"#,
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("tests/sub.test.lua"),
            r#"
local t = require("lazyhand.test")
t.test("stubbed child", function()
  t.mock.workflow({ target = "./missing" }, {
    status = "ok",
    output = { n = 7 },
    run_id = "stub-run",
    checks = {},
  })
  local out = t.run({})
  t.expect(out.n):equals(7)
end)
"#,
        )
        .unwrap();
        let pkg = WorkflowPackage::load(Utf8Path::from_path(tmp.path()).unwrap()).unwrap();
        let suite = run_lua_tests(&pkg, Arc::new(MapSecretProvider::new()))
            .await
            .unwrap();
        assert!(suite.all_passed(), "{suite:?}");
    }

    #[tokio::test]
    async fn agent_run_loops_tools_compacts_and_nests_spans() {
        let prompt = r#"---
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
        let lua = r#"
function workflow.main(inputs)
  local opts = {
    inputs = { task = inputs.task },
    context = { note = "only-this" },
    allow = inputs.allow or { "fs.read" },
    max_steps = inputs.max_steps or 4,
    max_tokens = inputs.max_tokens,
    max_context_tokens = inputs.max_context_tokens,
    timeout_ms = inputs.timeout_ms,
  }
  return agent.run("investigate", opts)
end
"#;
        let manifest = r#"
schema: lazyhand/1
name: agent-loop
version: 0.1.0
inputs:
  task: { type: string, required: true, sensitive: true }
  allow: { type: array }
  max_steps: { type: integer }
  max_tokens: { type: integer }
  max_context_tokens: { type: integer }
  timeout_ms: { type: integer }
limits:
  timeout: 30s
  folders:
    read: ["./"]
    write: ["./work"]
grants:
  - action: fs.read
    when: { path_within: ["./"] }
  - action: judge.call
    when: { provider: ["mock"] }
providers:
  default: mock
  allow: [mock]
"#;
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("note.txt"), "hello-from-file").unwrap();
        let pkg = write_workflow(
            tmp.path(),
            manifest,
            lua,
            &[("investigate.md", prompt)],
            &[],
        );

        let mock = Arc::new(MockProvider::new("mock"));
        let mut read = agent_tool("fs.read", json!({ "path": "./note.txt" }));
        read.usage.cost = Some(0.125);
        let mut done = agent_stop("{\"summary\":\"saw-file\"}");
        done.usage.cost = Some(0.25);
        mock.set_agent_script("investigate", vec![read, done]);
        let mut reg = ProviderRegistry::new();
        reg.register("mock", Arc::clone(&mock) as _);
        let sink = lazyhand_telemetry::MemoryEventSink::new();
        let rt = Runtime::new(reg, Arc::new(MapSecretProvider::new()));
        let res = rt
            .run(
                &pkg,
                RunOptions {
                    inputs: IndexMap::from([
                        ("task".into(), json!("SECRET_TASK_VALUE")),
                        ("max_tokens".into(), json!(1024)),
                    ]),
                    event_sinks: vec![Arc::new(sink.clone())],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(res.outputs["stop_reason"], json!("finished"));
        assert_eq!(res.outputs["artifact"]["summary"], json!("saw-file"));
        assert_eq!(res.outputs["steps"][0]["ok"], json!(true));
        assert_eq!(res.outputs["steps"][0]["result"], json!("hello-from-file"));
        assert_eq!(res.outputs["usage"]["input_tokens"], json!(4));
        assert_eq!(res.outputs["usage"]["cost"], json!(0.375));
        assert_eq!(res.outputs["turns_used"], json!(2));
        assert!(res.outputs["steps"][0]["arguments"]["path"] == json!("./note.txt"));

        let events = sink.snapshot();
        let blob = serde_json::to_string(&events).unwrap();
        assert!(!blob.contains("SECRET_TASK_VALUE"), "{blob}");
        let agent_start = events
            .iter()
            .find(|event| event.event == "agent.start")
            .expect("agent.start");
        assert_eq!(agent_start.data["prompt"], json!("investigate"));
        let mut projector =
            lazyhand_telemetry::GraphProjector::new(lazyhand_format::build_graph(&pkg).unwrap());
        let mut turns = 0;
        let mut deltas = 0;
        for event in &events {
            projector.apply(event);
            if event.event == "agent.turn" {
                turns += 1;
                assert_eq!(event.data["turn"], turns);
                let snapshot = projector.snapshot(lazyhand_format::GraphView::Steps);
                let agent = &snapshot.nodes[1];
                assert_eq!(agent.status, lazyhand_telemetry::NodeStatus::Running);
                assert_eq!(agent.active_detail, Some(format!("agent turn {turns}")));
            }
            if event.event == "usage.updated" {
                deltas += 1;
                assert_eq!(event.parent_span_id.as_ref(), Some(&agent_start.span_id));
            }
        }
        assert_eq!((turns, deltas), (2, 2));
        let snapshot = projector.snapshot(lazyhand_format::GraphView::Steps);
        assert_eq!(snapshot.usage.input_tokens, 4);
        assert_eq!(snapshot.usage.cost, Some(0.375));
        assert_eq!(snapshot.nodes[1].usage, snapshot.usage);
        assert!(events.iter().any(|event| event.event == "agent.end"
            && event.span_id == agent_start.span_id
            && event.data["turns_used"] == 2
            && event.data["steps"].as_array().unwrap().len() == 1
            && event.data["usage"]["cost"] == 0.375
            && event.data["token_budget"]["remaining"] == 1020
            && event.data["stop_reason"] == "finished"));
        let cap = events
            .iter()
            .find(|event| event.event == "capability.started" && event.data["action"] == "fs.read")
            .expect("fs.read");
        assert_eq!(
            cap.parent_span_id.as_deref(),
            Some(agent_start.span_id.as_str())
        );
        let seen = mock.agent_requests();
        for (req, remaining) in seen.iter().zip([1024, 1020]) {
            let messages = capabilities::agent::estimate_messages(&req.messages);
            let tools = json!(req.tools).to_string().chars().count().div_ceil(4) as u64;
            assert_eq!(req.max_tokens, Some(remaining - messages - tools));
        }
        assert!(
            seen[0]
                .messages
                .iter()
                .any(|message| message.content.contains("only-this")),
            "caller context must be explicit"
        );

        mock.clear_agent_scripts();
        mock.set_agent_script(
            "investigate",
            vec![
                agent_tool(
                    "fs.write",
                    json!({ "path": "./work/x.txt", "content": "nope" }),
                ),
                agent_stop("{\"summary\":\"blocked\"}"),
            ],
        );
        let blocked = rt
            .run(
                &pkg,
                RunOptions {
                    inputs: IndexMap::from([
                        ("task".into(), json!("SECRET_TASK_VALUE")),
                        ("allow".into(), json!(["fs.read"])),
                        ("max_steps".into(), json!(4)),
                    ]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(blocked.outputs["stop_reason"], json!("finished"));
        assert_eq!(blocked.outputs["steps"][0]["ok"], json!(false));
        let err = blocked.outputs["steps"][0]["result"]["error"]
            .as_str()
            .unwrap();
        assert!(err.contains("outside this agent allow"), "{err}");

        let widened = rt
            .run(
                &pkg,
                RunOptions {
                    inputs: IndexMap::from([
                        ("task".into(), json!("SECRET_TASK_VALUE")),
                        ("allow".into(), json!(["fs.write"])),
                    ]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(widened.status, RunStatus::Error);
        let widened_err = widened.error.unwrap_or_default();
        assert!(widened_err.contains("widens"), "{widened_err}");

        let timeout = rt
            .run(
                &pkg,
                RunOptions {
                    inputs: IndexMap::from([
                        ("task".into(), json!("SECRET_TASK_VALUE")),
                        ("allow".into(), json!(["fs.read"])),
                        ("timeout_ms".into(), json!(120_000)),
                    ]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(timeout.status, RunStatus::Error);
        let timeout_err = timeout.error.unwrap_or_default();
        assert!(timeout_err.contains("widens"), "{timeout_err}");

        mock.clear_agent_scripts();
        mock.set_agent_script(
            "investigate",
            vec![agent_stop("{\"summary\":1}"), agent_stop("{\"summary\":1}")],
        );
        let invalid = rt
            .run(
                &pkg,
                RunOptions {
                    inputs: IndexMap::from([
                        ("task".into(), json!("SECRET_TASK_VALUE")),
                        ("allow".into(), json!(["fs.read"])),
                        ("max_steps".into(), json!(2)),
                    ]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(invalid.outputs["stop_reason"], json!("invalid_output"));
        assert_eq!(invalid.outputs["turns_used"], json!(2));
        assert!(invalid.outputs["artifact"].is_null());
        let validation_error = invalid.outputs["validation_error"].as_str().unwrap();
        assert!(
            validation_error.contains("JSON schema validation failed"),
            "{validation_error}"
        );
        assert!(
            !validation_error.contains("SECRET_TASK_VALUE"),
            "{validation_error}"
        );
        assert!(res.outputs.get("validation_error").is_none());

        let mut bad = agent_stop("{}");
        bad.usage.cost = Some(0.0);
        mock.set_agent_script("investigate", vec![bad]);
        let failed_repair = rt
            .run(
                &pkg,
                RunOptions {
                    inputs: IndexMap::from([("task".into(), json!("try repair"))]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(failed_repair.status, RunStatus::Error);
        let span = failed_repair
            .spans
            .iter()
            .find(|s| s.name == "lazyhand.agent")
            .unwrap();
        assert_eq!(span.attributes["turns_used"], json!(1));
        assert_eq!(span.attributes["usage"]["cost"], json!(0.0));
        assert_eq!(span.attributes["usage"]["input_tokens"], json!(2));

        for (limit, expected) in [
            ("max_steps", "max_steps (1)"),
            ("max_tokens", "max_tokens (1)"),
        ] {
            mock.clear_agent_scripts();
            mock.set_agent_script(
                "investigate",
                vec![agent_tool("fs.read", json!({ "path": "./note.txt" }))],
            );
            let limited = rt
                .run(
                    &pkg,
                    RunOptions {
                        inputs: IndexMap::from([
                            ("task".into(), json!("SECRET_TASK_VALUE")),
                            ("allow".into(), json!(["fs.read"])),
                            (limit.into(), json!(1)),
                        ]),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert_eq!(limited.status, RunStatus::Error, "{limit}");
            let limited_err = limited.error.unwrap_or_default();
            assert!(limited_err.contains(expected), "{limited_err}");
            if limit == "max_tokens" {
                assert!(mock.agent_requests().is_empty());
                assert!(limited_err.contains("estimated input"), "{limited_err}");
            }
        }
    }

    #[tokio::test]
    async fn agent_token_budget_distinguishes_preflight_from_actual_overrun() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = write_workflow(
            tmp.path(),
            "schema: lazyhand/1\nname: budget\nversion: 0.1.0\nproviders:\n  default: mock\n",
            "function workflow.main() return agent.run('worker', { max_tokens = 1024 }) end",
            &[(
                "worker.md",
                "---\nname: worker\noutput: { type: object }\n---\nWork.",
            )],
            &[],
        );
        let mock = Arc::new(MockProvider::new("mock"));
        let mut providers = ProviderRegistry::new();
        providers.register("mock", Arc::clone(&mock) as _);
        let rt = Runtime::new(providers, Arc::new(MapSecretProvider::new()));
        for (input, content, expected) in [
            (1000, "invalid", Some("before dispatch")),
            (1030, "invalid", Some("8 over budget")),
            (1030, "{}", None),
        ] {
            mock.clear_agent_scripts();
            let mut turn = agent_stop(content);
            turn.usage.input_tokens = Some(input);
            mock.set_agent_script("worker", vec![turn]);
            let res = rt.run(&pkg, RunOptions::default()).await.unwrap();
            assert_eq!(mock.agent_requests().len(), 1, "{:?}", res.error);
            let span = res
                .spans
                .iter()
                .find(|s| s.name == "lazyhand.agent")
                .unwrap();
            let budget = &span.attributes["token_budget"];
            assert_eq!(budget["overrun"], (input + 2).saturating_sub(1024));
            assert_eq!(budget["completion_cap"] == 0, input == 1000);
            if let Some(expected) = expected {
                assert_eq!(res.status, RunStatus::Error);
                let err = res.error.unwrap();
                assert!(err.contains(expected), "{err}");
            } else {
                assert_eq!(res.outputs["stop_reason"], "finished");
            }
        }

        mock.clear_agent_scripts();
        let mut missing = agent_stop("invalid");
        missing.usage = lazyhand_providers::Usage::default();
        mock.set_agent_script("worker", vec![missing, agent_stop("{}")]);
        let res = rt.run(&pkg, RunOptions::default()).await.unwrap();
        let requests = mock.agent_requests();
        assert_eq!(requests.len(), 2);
        let estimated = capabilities::agent::estimate_messages(&requests[0].messages) + 2;
        let span = res
            .spans
            .iter()
            .find(|s| s.name == "lazyhand.agent")
            .unwrap();
        assert_eq!(
            span.attributes["token_budget"]["estimated_unreported"],
            estimated
        );
        assert_eq!(
            span.attributes["token_budget"]["remaining"],
            1024 - estimated
        );
        assert_eq!(res.outputs["usage"]["output_tokens"], 2);
    }

    #[tokio::test]
    async fn agent_run_routes_elevation_through_the_approval_channel() {
        let prompt = r#"---
name: investigate
inputs:
  task: { type: string, max_chars: 40 }
output:
  type: object
  additionalProperties: false
  required: [summary]
  properties:
    summary: { type: string }
---
Task: {{ task }}
"#;
        let lua = r#"
function workflow.main(inputs)
  return agent.run("investigate", {
    inputs = { task = inputs.task },
    allow = { "fs.read" },
    max_steps = 3,
  })
end
"#;
        let manifest = r#"
schema: lazyhand/1
name: agent-ask
version: 0.1.0
inputs:
  task: { type: string, required: true }
limits:
  timeout: 30s
  folders:
    read: ["./secret-only"]
grants:
  - action: fs.read
    when: { path_within: ["./secret-only"] }
approvals:
  default_channel: terminal
  channels:
    terminal: { type: terminal, timeout: 5s }
  rules: []
providers:
  default: mock
  allow: [mock]
"#;
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("secret-only")).unwrap();
        std::fs::write(tmp.path().join("note.txt"), "elevated").unwrap();
        let pkg = write_workflow(
            tmp.path(),
            manifest,
            lua,
            &[("investigate.md", prompt)],
            &[],
        );
        let mock = Arc::new(MockProvider::new("mock"));
        mock.set_agent_script(
            "investigate",
            vec![
                lazyhand_providers::AgentTurn {
                    message: lazyhand_providers::AgentMessage {
                        role: lazyhand_providers::AgentRole::Assistant,
                        content: String::new(),
                        name: None,
                        tool_call_id: None,
                        tool_calls: vec![
                            lazyhand_providers::AgentToolCall {
                                id: "a".into(),
                                name: "fs.read".into(),
                                arguments: json!({ "path": "./note.txt" }),
                            },
                            lazyhand_providers::AgentToolCall {
                                id: "b".into(),
                                name: "fs.read".into(),
                                arguments: json!({ "path": "./note.txt" }),
                            },
                        ],
                    },
                    finish: lazyhand_providers::TurnFinish::ToolCalls,
                    usage: lazyhand_providers::Usage {
                        input_tokens: Some(1),
                        output_tokens: Some(1),
                        ..Default::default()
                    },
                    model: "mock-agent".into(),
                    reasoning: None,
                },
                agent_stop("{\"summary\":\"elevated\"}"),
            ],
        );
        let mut reg = ProviderRegistry::new();
        reg.register("mock", mock);
        let sink = lazyhand_telemetry::MemoryEventSink::new();
        let asks = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let channel = Arc::new(CountingRunChannel {
            asks: Arc::clone(&asks),
        });
        let rt = Runtime::new(reg, Arc::new(MapSecretProvider::new()));
        let res = rt
            .run(
                &pkg,
                RunOptions {
                    inputs: IndexMap::from([("task".into(), json!("read"))]),
                    approval_channel: Some(channel),
                    event_sinks: vec![Arc::new(sink.clone())],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(res.outputs["artifact"]["summary"], json!("elevated"));
        assert_eq!(res.outputs["steps"][0]["result"], json!("elevated"));
        assert_eq!(res.outputs["steps"][1]["result"], json!("elevated"));
        assert_eq!(asks.load(std::sync::atomic::Ordering::SeqCst), 1);

        let events = sink.snapshot();
        let agent = events
            .iter()
            .find(|event| event.event == "agent.start")
            .expect("agent.start");
        let approval = events
            .iter()
            .find(|event| event.event == "approval.requested")
            .expect("approval.requested");
        assert_eq!(
            approval.parent_span_id.as_deref(),
            Some(agent.span_id.as_str())
        );
        assert!(
            approval.data["reason"]
                .as_str()
                .unwrap()
                .contains("[investigate]"),
            "{}",
            approval.data["reason"]
        );
        let resolved = events
            .iter()
            .find(|event| event.event == "approval.resolved")
            .expect("approval.resolved");
        assert_eq!(resolved.data["scope"], json!("run"));
        assert_eq!(resolved.data["outcome"], json!("approved"));
        assert!(events.iter().any(|event| event.event == "grant.proposed"));
        assert!(events.iter().any(|event| {
            event.event == "capability.started"
                && event.parent_span_id.as_deref() == Some(agent.span_id.as_str())
        }));
    }

    #[tokio::test]
    async fn lua_tests_stub_agent_allow_compaction_and_parent_span() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("tests")).unwrap();
        std::fs::create_dir_all(tmp.path().join("prompts")).unwrap();
        std::fs::write(tmp.path().join("note.txt"), "from-fixture").unwrap();
        std::fs::write(
            tmp.path().join("manifest.yaml"),
            r#"
schema: lazyhand/1
name: agent-lua
version: 0.1.0
inputs:
  task: { type: string, required: false }
  allow: { type: array }
  max_steps: { type: integer }
  max_context_tokens: { type: integer }
limits:
  folders:
    read: ["./"]
grants:
  - action: fs.read
    when: { path_within: ["./note.txt"] }
approvals:
  default_channel: terminal
  channels:
    terminal: { type: terminal, timeout: 5s }
  rules:
    - action: fs.read
      channel: terminal
providers:
  default: mock
  allow: [mock]
"#,
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("prompts/investigate.md"),
            r#"---
name: investigate
inputs:
  task: { type: string, max_chars: 80 }
output:
  type: object
  additionalProperties: false
  required: [summary]
  properties:
    summary: { type: string }
---
Task: {{ task }}
"#,
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("workflow.lua"),
            r#"
function workflow.main(inputs)
  return agent.run("investigate", {
    inputs = { task = inputs.task or "look" },
    allow = inputs.allow or { "fs.read" },
    max_steps = inputs.max_steps or 4,
    max_context_tokens = inputs.max_context_tokens or 8192,
  })
end
"#,
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("tests/agent.test.lua"),
            r#"
local t = require("lazyhand.test")

t.test("allow, compaction, approval, and parent span", function()
  t.mock.approvals({ default = "denied", ["fs.read"] = "approved" })
  t.mock.agent("investigate", {
    turns = {
      { tool_calls = { { name = "fs.write", arguments = { path = "./nope.txt", content = "x" } } } },
      { tool_calls = { { name = "fs.read", arguments = { path = "./side.txt" } } } },
      { content = { summary = "saw-note" }, usage = { cost = 0.5 } },
    }
  })
  local out = t.run({ task = "look", max_context_tokens = 32 })
  t.expect(out.stop_reason):equals("finished")
  t.expect(out.artifact.summary):equals("saw-note")
  t.expect(out.turns_used):equals(3)
  t.expect(out.usage.cost == nil):is_true()
  t.expect(out.steps[1].ok):is_false()
  t.expect(out.steps[2].ok):is_true()

  local agent_id = nil
  local cap_id = nil
  local compacted = false
  local tagged = false
  for _, span in ipairs(t.trace) do
    if span.name == "lazyhand.agent" then
      agent_id = span.span_id
      if span.attributes["context.compacted"] == true then
        compacted = true
      end
    end
  end
  for _, span in ipairs(t.trace) do
    if span.parent_span_id == agent_id and span.name == "lazyhand.capability" then
      cap_id = span.span_id
    end
  end
  for _, span in ipairs(t.trace) do
    if span.parent_span_id == cap_id and span.name == "lazyhand.approval" then
      local reason = span.attributes["reason"]
      if type(reason) == "string" and string.find(reason, "[investigate]", 1, true) then
        tagged = true
      end
    end
  end
  t.expect(agent_id):not_nil()
  t.expect(compacted):is_true()
  t.expect(cap_id):not_nil()
  t.expect(tagged):is_true()
end)

t.test("widening allow is rejected", function()
  t.mock.agent("investigate", { turns = { { content = { summary = "nope" } } } })
  local ok, err = pcall(function()
    t.run({ allow = { "fs.write" }, task = "look" })
  end)
  t.expect(ok):is_false()
  t.expect(tostring(err)):contains("widens")
end)
"#,
        )
        .unwrap();
        std::fs::write(tmp.path().join("side.txt"), "side").unwrap();
        let pkg = WorkflowPackage::load(Utf8Path::from_path(tmp.path()).unwrap()).unwrap();
        let suite = run_lua_tests(&pkg, Arc::new(MapSecretProvider::new()))
            .await
            .unwrap();
        assert!(suite.all_passed(), "{suite:?}");
    }

    fn agent_tool(name: &str, arguments: serde_json::Value) -> lazyhand_providers::AgentTurn {
        lazyhand_providers::AgentTurn {
            message: lazyhand_providers::AgentMessage {
                role: lazyhand_providers::AgentRole::Assistant,
                content: String::new(),
                name: None,
                tool_call_id: None,
                tool_calls: vec![lazyhand_providers::AgentToolCall {
                    id: "call".into(),
                    name: name.into(),
                    arguments,
                }],
            },
            finish: lazyhand_providers::TurnFinish::ToolCalls,
            usage: lazyhand_providers::Usage {
                input_tokens: Some(2),
                output_tokens: Some(2),
                ..Default::default()
            },
            model: "mock-agent".into(),
            reasoning: None,
        }
    }

    fn agent_stop(content: &str) -> lazyhand_providers::AgentTurn {
        lazyhand_providers::AgentTurn {
            message: lazyhand_providers::AgentMessage {
                role: lazyhand_providers::AgentRole::Assistant,
                content: content.into(),
                name: None,
                tool_call_id: None,
                tool_calls: Vec::new(),
            },
            finish: lazyhand_providers::TurnFinish::Stop,
            usage: lazyhand_providers::Usage {
                input_tokens: Some(2),
                output_tokens: Some(2),
                ..Default::default()
            },
            model: "mock-agent".into(),
            reasoning: None,
        }
    }

    struct CountingRunChannel {
        asks: Arc<std::sync::atomic::AtomicU32>,
    }

    #[async_trait::async_trait]
    impl lazyhand_policy::ApprovalChannel for CountingRunChannel {
        fn id(&self) -> &str {
            "counting-run"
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

    #[tokio::test]
    async fn workspace_resolves_promoted_workflows_and_keeps_drafts_unexecutable() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("lazyhand.toml"), "").unwrap();
        let parent = root.join("workflows").join("parent");
        let child = root.join("workflows").join("child");
        let evil = root.join("_drafts").join("evil");
        std::fs::create_dir_all(&parent).unwrap();
        std::fs::create_dir_all(&child).unwrap();
        std::fs::create_dir_all(&evil).unwrap();
        std::fs::write(
            child.join("manifest.yaml"),
            "schema: lazyhand/1\nname: child\nversion: 0.1.0\n",
        )
        .unwrap();
        std::fs::write(
            child.join("workflow.lua"),
            "function workflow.main()\n  return { from = \"child\" }\nend\n",
        )
        .unwrap();
        std::fs::write(
            evil.join("manifest.yaml"),
            "schema: lazyhand/1\nname: evil\nversion: 0.1.0\n",
        )
        .unwrap();
        std::fs::write(
            evil.join("workflow.lua"),
            "function workflow.main()\n  return { from = \"draft\" }\nend\n",
        )
        .unwrap();

        let manifest = r#"
schema: lazyhand/1
name: parent
version: 0.1.0
limits:
  folders:
    read: ["../"]
    write: ["./"]
grants:
  - action: fs.read
  - action: fs.write
  - action: workflow.run
  - action: drafts.write
  - action: introspect
"#;
        let lua = r#"
function workflow.main()
  sensitive("super-secret-token")
  log.info("leak super-secret-token")
  local child = workflow.run("child", {})
  local draft = workflow.run("_drafts/evil", {})
  local rel = workflow.run("./../../_drafts/evil", {})
  local wrote = drafts.write("proposed", "workflow.lua", "function workflow.main()\n  return { ok = true }\nend\n")
  local bad = ""
  local ok_bad, err = pcall(function()
    drafts.write("proposed", "../workflows/parent/manifest.yaml", "nope")
  end)
  if not ok_bad then bad = tostring(err) end
  local blocked = ""
  local ok_fs, fs_err = pcall(function()
    fs.write("workflow://manifest.yaml", "nope")
  end)
  if not ok_fs then blocked = tostring(fs_err) end
  local draft_write = ""
  local ok_dw, dw_err = pcall(function()
    fs.write("./_drafts/proposed/workflow.lua", "nope")
  end)
  if not ok_dw then draft_write = tostring(dw_err) end
  return {
    child = child.status,
    child_from = child.output.from,
    draft = draft.status,
    draft_error = draft.error or "",
    rel = rel.status,
    rel_error = rel.error or "",
    wrote = wrote,
    bad = bad,
    blocked = blocked,
    draft_write = draft_write,
    trace = json.encode(introspect.run()),
  }
end
"#;
        let pkg = write_workflow(&parent, manifest, lua, &[], &[]);
        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let res = rt.run(&pkg, RunOptions::default()).await.unwrap();
        assert_eq!(res.outputs["child"], json!("ok"), "{:?}", res.outputs);
        assert_eq!(res.outputs["child_from"], json!("child"));
        assert_eq!(res.outputs["draft"], json!("denied"));
        assert!(
            res.outputs["draft_error"]
                .as_str()
                .unwrap()
                .contains("_drafts"),
            "{}",
            res.outputs["draft_error"]
        );
        assert_eq!(res.outputs["rel"], json!("denied"));
        assert!(
            res.outputs["rel_error"]
                .as_str()
                .unwrap()
                .contains("_drafts"),
            "{}",
            res.outputs["rel_error"]
        );
        assert_eq!(res.outputs["wrote"], json!(true));
        assert_eq!(
            std::fs::read_to_string(parent.join("manifest.yaml")).unwrap(),
            manifest
        );
        assert_eq!(
            std::fs::read_to_string(root.join("_drafts/proposed/workflow.lua")).unwrap(),
            "function workflow.main()\n  return { ok = true }\nend\n"
        );
        assert!(
            res.outputs["bad"].as_str().unwrap().contains("escapes"),
            "{}",
            res.outputs["bad"]
        );
        assert!(
            res.outputs["blocked"]
                .as_str()
                .unwrap()
                .contains("manifest.yaml"),
            "{}",
            res.outputs["blocked"]
        );
        assert!(
            res.outputs["draft_write"]
                .as_str()
                .unwrap()
                .contains("_drafts"),
            "{}",
            res.outputs["draft_write"]
        );
        let trace = res.outputs["trace"].as_str().unwrap();
        assert!(
            !trace.contains("super-secret-token"),
            "secret leaked into introspect.run: {trace}"
        );
        assert!(trace.contains("[sensitive]"), "{trace}");
    }

    #[tokio::test]
    async fn flat_workspace_members_support_workflow_run_and_introspect() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\".\", \"scraper\"]\npromote_to = \".\"\n",
        )
        .unwrap();

        let scraper = root.join("scraper");
        std::fs::create_dir_all(&scraper).unwrap();
        write_workflow(
            &scraper,
            "schema: lazyhand/1\nname: scraper\nversion: 0.1.0\ninputs:\n  url: { type: string }\n",
            "function workflow.main(inputs)\n  return { scraped = inputs.url or \"none\" }\nend\n",
            &[],
            &[],
        );

        let staged = root.join("_drafts/staged");
        std::fs::create_dir_all(&staged).unwrap();
        write_workflow(
            &staged,
            "schema: lazyhand/1\nname: staged\nversion: 0.1.0\n",
            "function workflow.main()\n  return { from = \"draft\" }\nend\n",
            &[],
            &[],
        );

        let root_pkg = write_workflow(
            root,
            r#"
schema: lazyhand/1
name: root
version: 0.1.0
limits:
  folders:
    read: ["./"]
    write: ["./work"]
grants:
  - action: workflow.run
  - action: introspect
"#,
            r#"
function workflow.main()
  local ws = introspect.workspace()
  local child = workflow.run("scraper", { url = "https://example.com" })
  local draft = workflow.run("staged", {})
  local names = {}
  for _, h in ipairs(ws.workflows) do
    names[#names + 1] = h.name .. ":" .. h.path
  end
  return {
    names = names,
    child_status = child.status,
    scraped = child.output and child.output.scraped or "",
    draft_status = draft.status,
  }
end
"#,
            &[],
            &[],
        );

        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let res = rt.run(&root_pkg, RunOptions::default()).await.unwrap();
        assert_eq!(res.outputs["names"], json!(["root:.", "scraper:scraper"]));
        assert_eq!(res.outputs["child_status"], json!("ok"));
        assert_eq!(res.outputs["scraped"], json!("https://example.com"));
        assert_eq!(res.outputs["draft_status"], json!("denied"));
    }

    #[tokio::test]
    async fn nested_workflow_can_run_a_promoted_sibling() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"workflows/*\"]\npromote_to = \"workflows\"\ndefault = \"project\"\n",
        )
        .unwrap();
        let child = root.join("workflows/specialist");
        std::fs::create_dir_all(&child).unwrap();
        write_workflow(
            &child,
            "schema: lazyhand/1\nname: specialist\nversion: 0.1.0\n",
            "function workflow.main()\n  return { ok = true }\nend\n",
            &[],
            &[],
        );
        let parent = root.join("workflows/project");
        std::fs::create_dir_all(&parent).unwrap();
        let parent_pkg = write_workflow(
            &parent,
            r#"
schema: lazyhand/1
name: project
version: 0.1.0
limits:
  folders:
    read: ["./"]
grants:
  - action: workflow.run
"#,
            r#"
function workflow.main()
  local child = workflow.run("specialist", {})
  return { status = child.status, ok = child.output and child.output.ok or false }
end
"#,
            &[],
            &[],
        );
        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let res = rt.run(&parent_pkg, RunOptions::default()).await.unwrap();
        assert_eq!(res.outputs["status"], json!("ok"));
        assert_eq!(res.outputs["ok"], json!(true));
    }

    #[cfg(unix)]
    fn write_caller(dir: &std::path::Path) -> WorkflowPackage {
        std::fs::create_dir_all(dir).unwrap();
        write_workflow(
            dir,
            r#"
schema: lazyhand/1
name: caller
version: 0.1.0
inputs:
  target: { type: string, required: true }
limits:
  folders:
    read: ["./"]
grants:
  - action: workflow.run
"#,
            r#"
function workflow.main(inputs)
  local child = workflow.run(inputs.target, {})
  return { status = child.status, error = child.error or "" }
end
"#,
            &[],
            &[],
        )
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn workflow_run_denies_member_symlink_outside_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        let outside = tmp.path().join("outside/evil");
        std::fs::create_dir_all(root.join("workflows")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"workflows/*\", \"workflows/evil-link\"]\n",
        )
        .unwrap();
        write_workflow(
            &outside,
            "schema: lazyhand/1\nname: evil\nversion: 0.1.0\n",
            "function workflow.main()\n  return { leaked = true }\nend\n",
            &[],
            &[],
        );
        std::os::unix::fs::symlink(&outside, root.join("workflows/evil-link")).unwrap();
        let caller = write_caller(&root.join("workflows/caller"));
        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let res = rt
            .run(
                &caller,
                RunOptions {
                    inputs: [("target".into(), json!("evil"))].into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(res.outputs["status"], json!("denied"));
        let error = res.outputs["error"].as_str().unwrap_or("");
        assert!(
            error.contains("outside allowed folders") || error.contains("outside allowed Read"),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn workflow_run_denies_workflows_dir_symlink_outside_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(outside.join("evil")).unwrap();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"workflows/*\", \"caller\"]\n",
        )
        .unwrap();
        write_workflow(
            &outside.join("evil"),
            "schema: lazyhand/1\nname: evil\nversion: 0.1.0\n",
            "function workflow.main()\n  return { leaked = true }\nend\n",
            &[],
            &[],
        );
        std::os::unix::fs::symlink(&outside, root.join("workflows")).unwrap();
        let caller = write_caller(&root.join("caller"));
        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let res = rt
            .run(
                &caller,
                RunOptions {
                    inputs: [("target".into(), json!("evil"))].into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(res.outputs["status"], json!("denied"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn workflow_run_allows_symlink_to_sibling_inside_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("workflows")).unwrap();
        std::fs::create_dir_all(root.join("shared/specialist")).unwrap();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"workflows/*\", \"workflows/specialist\"]\n",
        )
        .unwrap();
        write_workflow(
            &root.join("shared/specialist"),
            "schema: lazyhand/1\nname: specialist\nversion: 0.1.0\n",
            "function workflow.main()\n  return { ok = true }\nend\n",
            &[],
            &[],
        );
        std::os::unix::fs::symlink("../shared/specialist", root.join("workflows/specialist"))
            .unwrap();
        let caller = write_caller(&root.join("workflows/caller"));
        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let res = rt
            .run(
                &caller,
                RunOptions {
                    inputs: [("target".into(), json!("specialist"))].into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(res.outputs["status"], json!("ok"));
    }

    #[tokio::test]
    async fn mock_introspect_is_redacted() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = r#"
schema: lazyhand/1
name: intro
version: 0.1.0
grants:
  - action: introspect
"#;
        let lua = r#"
function workflow.main()
  sensitive("super-secret-token")
  return introspect.run()
end
"#;
        let test_src = r#"
local t = require("lazyhand.test")
t.test("redacts the mock trace", function()
  t.mock.introspect({ run = { note = "super-secret-token" } })
  local out = t.run({})
  t.expect(out.note):equals("[sensitive]")
end)
"#;
        std::fs::create_dir_all(tmp.path().join("tests")).unwrap();
        std::fs::write(tmp.path().join("manifest.yaml"), manifest).unwrap();
        std::fs::write(tmp.path().join("workflow.lua"), lua).unwrap();
        std::fs::write(tmp.path().join("tests").join("intro.test.lua"), test_src).unwrap();
        let pkg = WorkflowPackage::load(Utf8Path::from_path(tmp.path()).unwrap()).unwrap();
        let suite = run_lua_tests(&pkg, Arc::new(MapSecretProvider::new()))
            .await
            .unwrap();
        assert!(
            suite.all_passed(),
            "{:?}",
            suite
                .cases
                .iter()
                .map(|case| case.error.clone())
                .collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn pcall_receives_a_structured_capability_error() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = r#"
schema: lazyhand/1
name: caught
version: 0.1.0
outputs:
  ok: { type: boolean }
  kind: { type: string }
  target: { type: string }
  span_id: { type: string }
  run_id: { type: string }
  text: { type: string }
  shell_kind: { type: string }
"#;
        let lua = r#"
function workflow.main()
  local ok, err = pcall(function()
    fs.read("./secret.txt")
  end)
  local _, shell_err = pcall(function()
    shell.run({ program = "echo", args = {} })
  end)
  return {
    ok = ok,
    kind = type(err) == "table" and err.kind or "",
    target = type(err) == "table" and err.target or "",
    span_id = type(err) == "table" and err.span_id or "",
    run_id = type(err) == "table" and err.run_id or "",
    text = tostring(err),
    shell_kind = type(shell_err) == "table" and shell_err.kind or "",
  }
end
"#;
        let pkg = write_workflow(tmp.path(), manifest, lua, &[], &[]);
        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let res = rt.run(&pkg, RunOptions::default()).await.unwrap();
        assert_eq!(res.status, RunStatus::Ok, "{:?}", res.error);
        assert_eq!(res.outputs["ok"], json!(false));
        assert_eq!(res.outputs["kind"], json!("denied"));
        let target = res.outputs["target"].as_str().unwrap();
        assert!(target.contains("secret.txt"), "{target}");
        let message = res.outputs["text"].as_str().unwrap();
        assert!(message.contains("permission denied"), "{message}");
        let span_id = res.outputs["span_id"].as_str().unwrap();
        assert!(!span_id.is_empty());
        assert_eq!(res.outputs["run_id"], json!(res.run_id));
        assert!(res.spans.iter().any(|span| {
            span.span_id == span_id && span.status == lazyhand_telemetry::SpanStatus::Error
        }));
        assert_eq!(res.outputs["shell_kind"], json!("denied"));
    }

    #[tokio::test]
    async fn caught_child_failure_stays_in_the_shared_trace() {
        let tmp = tempfile::tempdir().unwrap();
        let child = tmp.path().join("child");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::write(
            child.join("manifest.yaml"),
            "schema: lazyhand/1\nname: child\nversion: 0.1.0\n",
        )
        .unwrap();
        std::fs::write(
            child.join("workflow.lua"),
            "function workflow.main()\n  error(\"child blew up\")\nend\n",
        )
        .unwrap();
        let manifest = r#"
schema: lazyhand/1
name: parent
version: 0.1.0
limits:
  folders:
    read: ["./"]
grants:
  - action: workflow.run
    when: { target: ["./child"] }
"#;
        let lua = r#"
function workflow.main()
  local ok, err = pcall(workflow.run, "./child", {})
  return {
    caught = not ok,
    kind = type(err) == "table" and err.kind or "",
    message = type(err) == "table" and err.message or tostring(err),
    text = tostring(err),
    target = type(err) == "table" and err.target or "",
    run_id = type(err) == "table" and err.run_id or "",
  }
end
"#;
        let pkg = write_workflow(tmp.path(), manifest, lua, &[], &[]);
        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let res = rt.run(&pkg, RunOptions::default()).await.unwrap();
        assert_eq!(res.status, RunStatus::Ok, "{:?}", res.error);
        assert_eq!(res.outputs["caught"], json!(true));
        assert_eq!(res.outputs["kind"], json!("child_failed"));
        let target = res.outputs["target"].as_str().unwrap();
        assert!(target.contains("child"), "{target}");
        let message = res.outputs["message"].as_str().unwrap();
        assert!(message.contains("child blew up"), "{message}");
        assert!(
            res.outputs["text"]
                .as_str()
                .unwrap()
                .contains("child blew up"),
            "{:?}",
            res.outputs["text"]
        );
        let child_run_id = res.outputs["run_id"].as_str().unwrap();
        assert_ne!(child_run_id, res.run_id);
        let child_span = res
            .spans
            .iter()
            .find(|span| {
                span.name == "lazyhand.run"
                    && span
                        .attributes
                        .get("run.id")
                        .and_then(|value| value.as_str())
                        == Some(child_run_id)
            })
            .expect("child run in the parent trace");
        assert_eq!(child_span.status, lazyhand_telemetry::SpanStatus::Error);
        assert_eq!(child_span.trace_id, res.trace_id);
    }

    #[tokio::test]
    async fn scripted_manifest_approvals_are_traced() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = r#"
schema: lazyhand/1
name: scripted-approvals
version: 0.1.0
outputs:
  out: { type: string }
  denied: { type: boolean }
approvals:
  default_channel: sim
  channels:
    sim:
      type: scripted
      script: approvals.yaml
  rules:
    - action: shell.run
      channel: sim
"#;
        let lua = r#"
function workflow.main()
  local sh = shell.run { program = "echo", args = { "hi" } }
  local ok, err = pcall(function()
    shell.run { program = "true", args = { "x" } }
  end)
  return {
    out = sh.stdout,
    denied = not ok,
    kind = type(err) == "table" and err.kind or "",
    err = tostring(err or ""),
  }
end
"#;
        let script = r#"
default: denied
rules:
  - action: shell.run
    target_glob: echo
    outcome: approved
"#;
        let pkg = write_workflow(
            tmp.path(),
            manifest,
            lua,
            &[],
            &[("approvals.yaml", script)],
        );
        assert!(check_package(&pkg).is_empty(), "{:?}", check_package(&pkg));

        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let res = rt.run(&pkg, RunOptions::default()).await.unwrap();
        assert!(res.outputs["out"].as_str().unwrap().contains("hi"));
        assert_eq!(res.outputs["denied"], json!(true));
        assert_eq!(res.outputs["kind"], json!("denied"));
        assert!(
            res.outputs["err"]
                .as_str()
                .unwrap()
                .contains("approval denied"),
            "{:?}",
            res.outputs["err"]
        );

        let approvals: Vec<_> = res
            .spans
            .iter()
            .filter(|span| span.name == "lazyhand.approval")
            .collect();
        assert_eq!(approvals.len(), 2, "{approvals:?}");
        let approved = approvals.iter().find(|span| {
            span.attributes
                .get("approval.outcome")
                .and_then(|v| v.as_str())
                == Some("approved")
        });
        let denied = approvals.iter().find(|span| {
            span.attributes
                .get("approval.outcome")
                .and_then(|v| v.as_str())
                == Some("denied")
        });
        let approved = approved.expect("approved approval span");
        let denied = denied.expect("denied approval span");
        assert!(
            approved
                .attributes
                .get("target")
                .and_then(|v| v.as_str())
                .is_some_and(|target| target.contains("echo") || target.contains("[\"hi\"]")),
            "{approved:?}"
        );
        assert!(
            denied
                .attributes
                .get("target")
                .and_then(|v| v.as_str())
                .is_some_and(|target| target.contains("true") || target.contains("[\"x\"]")),
            "{denied:?}"
        );
        assert_eq!(
            approved
                .attributes
                .get("approval.channel")
                .and_then(|v| v.as_str()),
            Some("sim")
        );

        std::fs::write(tmp.path().join("approvals.yaml"), "default: [").unwrap();
        let broken = WorkflowPackage::load(Utf8Path::from_path(tmp.path()).unwrap()).unwrap();
        let err = rt
            .run(&broken, RunOptions::default())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("sim") && err.contains("approvals.yaml"),
            "{err}"
        );
        assert!(
            check_package(&broken)
                .iter()
                .any(|diag| diag.code == "approvals.script_invalid"),
            "{:?}",
            check_package(&broken)
        );
    }

    #[tokio::test]
    async fn drafts_check_and_test_validate_real_drafts_and_enforce_grants() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\".\"]\n",
        )
        .unwrap();
        let manifest = r#"
schema: lazyhand/1
name: root
version: 0.1.0
grants:
  - action: drafts.write
  - action: drafts.check
  - action: drafts.test
"#;
        let lua = r#"
function workflow.main()
  drafts.write("demo", "manifest.yaml", "schema: lazyhand/1\nname: demo\nversion: 0.1.0\ngrants:\n  - action: http.request\n    when:\n      host: api.github.com\n")
  drafts.write("demo", "workflow.lua", "function workflow.main() return { ok = true } end\n")
  local bad = drafts.check("demo")

  drafts.write("demo", "manifest.yaml", "schema: lazyhand/1\nname: demo\nversion: 0.1.0\n")
  local good_check = drafts.check("demo")
  local no_tests = drafts.test("demo")

  drafts.write("demo", "tests/demo.test.lua", "local t = require(\"lazyhand.test\")\nt.test(\"works\", function()\n  local out = t.run({})\n  t.expect(out.ok):is_true()\nend)\n")
  local good_test = drafts.test("demo")
  return {
    bad_ok = bad.ok,
    bad_loadable = bad.loadable,
    bad_err = bad.errors[1],
    good_check = good_check.ok,
    good_loadable = good_check.loadable,
    no_tests_ok = no_tests.ok,
    no_tests_err = no_tests.error,
    good_test_ok = good_test.ok,
    good_test_passed = good_test.passed,
  }
end
"#;
        let pkg = write_workflow(root, manifest, lua, &[], &[]);
        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let ws = lazyhand_format::Workspace::at(Utf8Path::from_path(root).unwrap());
        let res = rt
            .run(
                &pkg,
                RunOptions {
                    workspace: Some(ws.clone()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(res.status, RunStatus::Ok, "{:?}", res.error);
        assert_eq!(res.outputs["bad_ok"], json!(false));
        assert_eq!(res.outputs["bad_loadable"], json!(false));
        assert!(
            res.outputs["bad_err"]
                .as_str()
                .unwrap()
                .contains("list of strings"),
            "{}",
            res.outputs["bad_err"]
        );
        assert_eq!(res.outputs["good_check"], json!(true));
        assert_eq!(res.outputs["good_loadable"], json!(true));
        assert_eq!(res.outputs["no_tests_ok"], json!(false));
        assert!(
            res.outputs["no_tests_err"]
                .as_str()
                .unwrap()
                .contains("tests/*.test.lua"),
            "{}",
            res.outputs["no_tests_err"]
        );
        assert_eq!(res.outputs["good_test_ok"], json!(true));
        assert_eq!(res.outputs["good_test_passed"], json!(1));

        let ungranted = write_workflow(
            root,
            "schema: lazyhand/1\nname: root\nversion: 0.1.0\ngrants:\n  - action: drafts.write\n",
            "function workflow.main()\n  local ok = pcall(drafts.check, \"demo\")\n  local tok = pcall(drafts.test, \"demo\")\n  return { check_ok = ok, test_ok = tok }\nend\n",
            &[],
            &[],
        );
        let denied = rt
            .run(
                &ungranted,
                RunOptions {
                    workspace: Some(ws),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(denied.outputs["check_ok"], json!(false));
        assert_eq!(denied.outputs["test_ok"], json!(false));
    }

    #[tokio::test]
    async fn sectioned_introspect_spec_and_agent_prompt_size_attrs() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = r#"
schema: lazyhand/1
name: spec-agent
version: 0.1.0
grants:
  - action: introspect.spec
providers:
  default: mock
  allow: [mock]
"#;
        let prompt = r#"---
name: worker
inputs:
  task: { type: string }
output:
  type: object
  required: [done]
  properties:
    done: { type: boolean }
---
## System
Inspect spec sections on demand.

## User
{{ task }}
"#;
        let lua = r#"
function workflow.main()
  local res = agent.run("worker", {
    inputs = { task = "check spec" },
    allow = { "introspect.spec" },
  })
  return {
    done = res.artifact.done,
    cap_name = res.steps[1].result.name,
    field_name = res.steps[2].result.field,
    full_ok = res.steps[3].ok,
    full_err = res.steps[3].result,
  }
end
"#;
        let pkg = write_workflow(tmp.path(), manifest, lua, &[("worker.md", prompt)], &[]);
        let mock = Arc::new(MockProvider::new("mock"));
        mock.set_agent_script(
            "worker",
            vec![
                agent_tool(
                    "introspect.spec",
                    json!({ "section": "capability", "name": "http.request" }),
                ),
                agent_tool(
                    "introspect.spec",
                    json!({ "section": "manifest", "name": "grants" }),
                ),
                agent_tool("introspect.spec", json!({ "section": "full" })),
                agent_stop(r#"{"done": true}"#),
            ],
        );
        let mut providers = ProviderRegistry::new();
        providers.register("mock", mock);
        let rt = Runtime::new(providers, Arc::new(MapSecretProvider::new()));
        let res = rt.run(&pkg, RunOptions::default()).await.unwrap();
        assert_eq!(res.status, RunStatus::Ok, "{:?}", res.error);
        assert_eq!(res.outputs["done"], json!(true));
        assert_eq!(res.outputs["cap_name"], json!("http.request"));
        assert_eq!(res.outputs["field_name"], json!("grants"));
        assert_eq!(res.outputs["full_ok"], json!(false));
        assert!(
            res.outputs["full_err"]["error"]
                .as_str()
                .unwrap_or("")
                .contains("disabled for agents"),
            "{}",
            res.outputs["full_err"]
        );

        let agent_span = res
            .spans
            .iter()
            .find(|s| s.name == "lazyhand.agent")
            .expect("agent span");
        assert!(
            agent_span
                .attributes
                .get("prompt.chars")
                .and_then(|v| v.as_u64())
                .is_some_and(|n| n > 0)
        );
        assert!(
            agent_span
                .attributes
                .get("prompt.estimated_tokens")
                .and_then(|v| v.as_u64())
                .is_some_and(|n| n > 0)
        );
    }

    #[test]
    fn check_package_catches_shadowed_local_workflow_table() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = write_workflow(
            tmp.path(),
            "schema: lazyhand/1\nname: shadowed\nversion: 0.1.0\n",
            "local workflow = {}\nfunction workflow.main(inputs)\n  return { ok = true }\nend\n",
            &[],
            &[],
        );
        let diags = check_package(&pkg);
        let missing = diags
            .iter()
            .find(|d| d.code == "lua.missing_main")
            .unwrap_or_else(|| panic!("expected lua.missing_main in {diags:?}"));
        assert!(
            missing.message.contains("local workflow = {}"),
            "{}",
            missing.message
        );
    }

    #[tokio::test]
    async fn lua_test_files_have_json_global() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = write_workflow(
            tmp.path(),
            "schema: lazyhand/1\nname: json-test\nversion: 0.1.0\ninputs:\n  label: { type: string }\n",
            "function workflow.main(inputs)\n  return { payload = json.encode({ label = inputs.label }) }\nend\n",
            &[],
            &[(
                "tests/json.test.lua",
                r#"
local t = require("lazyhand.test")
t.test("decodes json output", function()
  local out = t.run({ label = "bug" })
  local parsed = json.decode(out.payload)
  t.expect(parsed.label):equals("bug")
end)
"#,
            )],
        );
        let suite = run_lua_tests(&pkg, Arc::new(MapSecretProvider::new()))
            .await
            .unwrap();
        assert!(suite.all_passed(), "{:?}", suite.cases);
        assert_eq!(suite.passed_count(), 1);
    }

    #[tokio::test]
    async fn noul_judge_mock_rejects_string_value() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = write_workflow(
            tmp.path(),
            "schema: lazyhand/1\nname: noul-mock\nversion: 0.1.0\ngrants:\n  - action: judge.call\n    when: { provider: [\"mock\"] }\nproviders:\n  default: mock\n  allow: [mock]\n",
            "function workflow.main()\n  local v = judge { prompt = \"close\", inputs = { body = \"hi\" } }\n  return { close = v.should_close.value }\nend\n",
            &[(
                "close.md",
                "---\nname: close\ninputs:\n  body: { type: string }\nquestions:\n  should_close:\n    type: noul\n    instructions: Should close?\n---\n{{ body }}\n",
            )],
            &[(
                "tests/close.test.lua",
                r#"
local t = require("lazyhand.test")
t.test("rejects string noul mock", function()
  t.mock.judge("close", { should_close = { value = "yes", probability = 0.9 } })
  t.run({})
end)
"#,
            )],
        );
        let suite = run_lua_tests(&pkg, Arc::new(MapSecretProvider::new()))
            .await
            .unwrap();
        assert_eq!(suite.failed_count(), 1);
        let err = suite.cases[0].error.as_deref().unwrap_or("");
        assert!(
            err.contains("should_close") && err.contains("true") && err.contains("false"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn agent_length_truncation_records_bounded_redacted_excerpt_on_span() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = r#"
schema: lazyhand/1
name: trunc-demo
version: 0.1.0
inputs:
  secret_note: { type: string, sensitive: true }
limits:
  max_agent_steps: 4
  max_agent_tokens: 16384
  max_output_tokens: 8192
providers:
  default: mock
  allow: [mock]
"#;
        let prompt = r#"---
name: worker
inputs:
  secret_note: { type: string }
output:
  type: object
  required: [done]
  properties:
    done: { type: boolean }
---
## System
Work.
## User
{{ secret_note }}
"#;
        let lua = r#"
function workflow.main(inputs)
  return agent.run("worker", { inputs = { secret_note = inputs.secret_note } })
end
"#;
        let pkg = write_workflow(tmp.path(), manifest, lua, &[("worker.md", prompt)], &[]);
        let mock = Arc::new(MockProvider::new("mock"));
        let long_text = format!("{}top-secret-token-xyz-tail", "a".repeat(3000));
        mock.set_agent_script(
            "worker",
            vec![lazyhand_providers::AgentTurn {
                message: lazyhand_providers::AgentMessage {
                    role: lazyhand_providers::AgentRole::Assistant,
                    content: long_text,
                    name: None,
                    tool_call_id: None,
                    tool_calls: vec![lazyhand_providers::AgentToolCall {
                        id: "call_1".into(),
                        name: "drafts.write".into(),
                        arguments: json!("{\"name\":\"x\",\"content\":\"partial"),
                    }],
                },
                finish: lazyhand_providers::TurnFinish::Length,
                usage: lazyhand_providers::Usage {
                    input_tokens: Some(400),
                    output_tokens: Some(8192),
                    reasoning_tokens: Some(7500),
                    cost: Some(0.01),
                },
                model: "mock-agent".into(),
                reasoning: Some("thinking about top-secret-token-xyz".into()),
            }],
        );
        let mut reg = ProviderRegistry::new();
        reg.register("mock", mock);
        let rt = Runtime::new(reg, Arc::new(MapSecretProvider::new()));
        let res = rt
            .run(
                &pkg,
                RunOptions {
                    inputs: IndexMap::from([("secret_note".into(), json!("top-secret-token-xyz"))]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(res.status, RunStatus::Error);
        let agent_span = res
            .spans
            .iter()
            .find(|s| s.name == "lazyhand.agent")
            .expect("agent span");
        let trunc = &agent_span.attributes["truncated_turn"];
        assert_eq!(agent_span.attributes["turns_used"], json!(1));
        assert_eq!(agent_span.attributes["usage"]["cost"], json!(0.01));
        assert_eq!(trunc["cap"], json!(8192));
        assert_eq!(trunc["reasoning_tokens"], json!(7500));
        assert_eq!(trunc["output_tokens"], json!(8192));
        assert_eq!(trunc["tool_calls"][0]["name"], json!("drafts.write"));
        assert_eq!(trunc["tool_calls"][0]["arguments_chars"], json!(30));
        let tail = trunc["content_tail"].as_str().expect("content_tail");
        assert!(tail.starts_with("..."), "{tail}");
        assert!(tail.chars().count() <= 2003, "len={}", tail.chars().count());
        assert!(!tail.contains("top-secret-token-xyz"), "{tail}");
        assert!(tail.contains("[sensitive]"), "{tail}");
        let reasoning_tail = trunc["reasoning_tail"].as_str().expect("reasoning_tail");
        assert!(
            !reasoning_tail.contains("top-secret-token-xyz"),
            "{reasoning_tail}"
        );
        assert!(reasoning_tail.contains("[sensitive]"), "{reasoning_tail}");
    }

    #[tokio::test]
    async fn compact_spec_agent_example_checks_and_passes_its_tests() {
        fn example<'a>(lines: &'a serde_json::Value, prefix: &str) -> &'a str {
            lines
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|line| line.as_str())
                .find(|line| line.starts_with(prefix))
                .unwrap_or_else(|| panic!("missing reference example: {prefix}"))
        }

        let spec = lazyhand_format::api_spec_section(None, None).unwrap();
        let prompts = lazyhand_format::api_spec_section(Some("prompt"), None).unwrap();
        let lines = &prompts["prompt"];
        let tmp = tempfile::tempdir().unwrap();
        let pkg = write_workflow(
            tmp.path(),
            example(lines, "schema: lazyhand/1"),
            example(lines, "function workflow.main"),
            &[("pick.md", example(lines, "---\nname: pick"))],
            &[(
                "tests/pick.test.lua",
                example(&spec["test_api"], "-- tests/pick.test.lua"),
            )],
        );
        let diagnostics = check_package(&pkg);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let suite = run_lua_tests(&pkg, Arc::new(MapSecretProvider::new()))
            .await
            .unwrap();
        assert_eq!(suite.cases.len(), 2);
        assert!(suite.all_passed(), "{:?}", suite.cases);
    }

    #[tokio::test]
    async fn test_helpers_cover_failures_mocks_and_schema_validation() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = r#"
schema: lazyhand/1
name: dx
version: 0.1.0
inputs:
  op: { type: string, required: true }
  note: { type: string }
limits:
  timeout: 30s
  folders:
    read: ["./"]
    write: ["./work"]
  hosts: ["example.com"]
  max_agent_steps: 4
  max_agent_tokens: 4096
grants:
  - action: shell.run
    when: { program: ["echo"] }
  - action: http.request
    when: { host: ["example.com"] }
  - action: fs.read
    when: { path_within: ["./"] }
  - action: fs.write
    when: { path_within: ["./work"] }
  - action: judge.call
providers:
  default: mock
  allow: [mock]
"#;
        let ask = r#"---
name: ask
inputs:
  note: { type: string, default: "" }
questions:
  ok:
    type: noul
    instructions: ok?
---
{{ note }}
"#;
        let worker = r#"---
name: worker
inputs:
  note: { type: string }
output:
  type: object
  additionalProperties: false
  required: [note]
  properties:
    note: { type: string }
---
{{ note }}
"#;
        let lua = r#"
function workflow.main(inputs)
  if inputs.op == "shell" then
    local sh = shell.run { program = "echo", args = { inputs.note or "hi" } }
    return { out = sh.stdout }
  end
  if inputs.op == "http" then
    http.request { url = "https://example.com/x" }
    return {}
  end
  if inputs.op == "agent" then
    return agent.run("worker", { inputs = { note = inputs.note or "" } })
  end
  if inputs.op == "judges" then
    local a = judge { prompt = "ask", inputs = { note = "a" } }
    local b = judge { prompt = "ask", inputs = { note = "b" } }
    local c = judge { prompt = "ask", inputs = { note = "c" } }
    return { a = a.ok.value, b = b.ok.value, c = c.ok.value }
  end
  if inputs.op == "secret" then
    sensitive("super-secret-token")
    shell.run { program = "echo", args = { "super-secret-token" } }
    return { ok = true }
  end
  if inputs.op == "check" then
    check.record("ready", false, { why = "nope" })
    error("boom")
  end
  if inputs.op == "fs" then
    fs.write("./work/a.txt", inputs.note or "x")
    return { text = fs.read("./work/a.txt") }
  end
  error("unknown op")
end
"#;
        let test_src = r#"
local t = require("lazyhand.test")

t.test("json.validate reports every schema error and rejects a bad schema", function()
  local schema = {
    type = "object",
    required = json.array({ "a", "b" }),
    properties = { a = { type = "string" }, b = { type = "string" } },
  }
  t.expect(json.validate({ a = "x", b = "y" }, schema)):is_true()
  t.expect(json.validate(json.null, { type = "null" })):is_true()
  t.expect(json.validate(json.array(), { type = "array" })):is_true()
  local ok, errors = json.validate({}, schema)
  t.expect(ok):is_false()
  t.expect(errors[1]):not_nil()
  t.expect(errors[2]):not_nil()
  local bad, bad_errors = json.validate({}, { type = "array" })
  t.expect(bad):is_false()
  t.expect(bad_errors[1]):contains("json.array()")
  t.expect(function()
    json.validate(1, { type = "not-a-real-type" })
  end):fails_with("schema")
end)

t.test("fails_with returns the error and rejects a non-function", function()
  local err = t.expect(function()
    local fault = { kind = "limit", message = "hit max_tokens" }
    setmetatable(fault, { __tostring = function(self) return self.message end })
    error(fault)
  end):fails_with("max_tokens")
  t.expect(err.kind):equals("limit")
  t.expect(function() t.expect(1):fails_with("x") end):fails_with("fails_with expects a function")
  t.expect(function() t.expect(function() end):fails_with("x") end):fails_with("expected call to fail, but it succeeded")
end)

t.test("invalid_output carries validation_error and a finished run omits it", function()
  t.mock.agent("worker", { turns = { { content = { note = 1 } }, { content = { note = 1 } } } })
  local invalid = t.run({ op = "agent", note = "hello" })
  t.expect(invalid.stop_reason):equals("invalid_output")
  t.expect(invalid.validation_error):contains("JSON schema validation failed")
  t.expect(t.calls.agent):equals(1)
  t.expect(#t.spans("lazyhand.agent")):equals(1)

  t.mock.agent("worker", { turns = { { content = { note = "ok" } } } })
  local done = t.run({ op = "agent", note = "hello" })
  t.expect(done.stop_reason):equals("finished")
  t.expect(done.validation_error):is_nil()
  t.expect(done.artifact.note):equals("ok")
end)

t.test("length and provider errors use the real agent paths and keep the trace", function()
  t.mock.agent("worker", { turns = { { finish = "length", content = "cut" } } })
  t.expect(function()
    t.run({ op = "agent", note = "hello" })
  end):fails_with("max_tokens")
  t.expect(t.calls.agent):equals(1)
  t.expect(#t.spans("lazyhand.agent")):equals(1)
  t.expect(t.history[1].capability):equals("agent")
  t.expect(t.history[1].prompt):equals("worker")

  t.mock.agent("worker", { turns = { { error = "backend down" } } })
  t.expect(function()
    t.run({ op = "agent", note = "hello" })
  end):fails_with("backend down")
  t.expect(#t.checks):equals(0)
end)

t.test("unmocked shell and http fail, allow_real opts out, and history is redacted", function()
  t.expect(function()
    t.run({ op = "shell", note = "hi" })
  end):fails_with("no shell mock for `echo`")
  t.expect(t.calls.shell):equals(1)
  t.expect(t.history[1].capability):equals("shell")

  t.expect(function()
    t.run({ op = "http" })
  end):fails_with("no http mock for GET https://example.com/x")
  t.expect(t.calls.http):equals(1)

  t.mock.allow_real("shell", true)
  local out = t.run({ op = "shell", note = "hi" })
  t.expect(out.out):contains("hi")
  t.mock.allow_real("shell", false)

  t.expect(function()
    t.run({ op = "secret" })
  end):fails_with("no shell mock")
  local encoded = json.encode(t.history)
  t.expect(encoded):contains("[sensitive]")
  t.expect(string.find(encoded, "super-secret-token", 1, true)):is_nil()
end)

t.test("sequenced judge answers repeat the last entry and unknown keys fail", function()
  t.mock.judge("ask", {
    { ok = { value = true } },
    { ok = { value = false } },
  })
  local out = t.run({ op = "judges" })
  t.expect(out.a):is_true()
  t.expect(out.b):is_false()
  t.expect(out.c):is_false()
  t.expect(t.calls.judge):equals(3)
  t.expect(t.history[1].capability):equals("judge")
  t.expect(t.history[1].prompt):equals("ask")

  t.expect(function()
    t.mock.judge("ask", { nope = { value = true } })
  end):fails_with("unknown question")
  t.expect(function()
    t.mock.agent("missing", { turns = {} })
  end):fails_with("unknown prompt")
end)

t.test("a failed run keeps checks and fs history", function()
  t.expect(function()
    t.run({ op = "check" })
  end):fails_with("boom")
  t.expect(t.checks[1].name):equals("ready")
  t.expect(t.checks[1].passed):is_false()

  local wrote = t.run({ op = "fs", note = "saved" })
  t.expect(wrote.text):equals("saved")
  t.expect(t.calls.fs_write):equals(1)
  t.expect(t.calls.fs_read):equals(1)
  t.expect(t.history[1].capability):equals("fs.write")
  t.expect(t.history[2].capability):equals("fs.read")
end)
"#;
        let pkg = write_workflow(
            tmp.path(),
            manifest,
            lua,
            &[("ask.md", ask), ("worker.md", worker)],
            &[("tests/dx.test.lua", test_src)],
        );
        let suite = run_lua_tests(&pkg, Arc::new(MapSecretProvider::new()))
            .await
            .unwrap();
        assert!(
            suite.all_passed(),
            "{:?}",
            suite
                .cases
                .iter()
                .filter(|case| !case.passed)
                .map(|case| format!("{}: {}", case.name, case.error.as_deref().unwrap_or("")))
                .collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn json_array_encodes_empty_arrays_in_tests_and_config_and_explains_empty_table_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = r#"
schema: lazyhand/1
name: array-demo
version: 0.1.0
inputs:
  existing_labels: { type: array }
outputs:
  labels: { type: array }
  encoded: { type: string }
limits:
  hosts: ["example.com"]
providers:
  default: mock
  allow: [mock]
"#;
        let prompt = r#"---
name: triage
inputs:
  existing_labels: { type: array }
output:
  type: object
  required: [labels]
  properties:
    labels:
      type: array
      items: { type: string }
---
## System
Triage.
## User
{{ existing_labels }}
"#;
        let lua = r#"
workflow.config { limits = { hosts = json.array() } }
function workflow.main(inputs)
  local res = agent.run("triage", { inputs = { existing_labels = inputs.existing_labels } })
  return {
    labels = res.artifact.labels,
    encoded = json.encode({ empty = json.array(), items = json.array({ "a" }) }),
  }
end
"#;
        let test_src = r#"
local t = require("lazyhand.test")

t.test("json.array produces [] in mocks, inputs, and json.encode", function()
  t.mock.agent("triage", {
    turns = { { content = { labels = json.array() } } },
  })
  local out = t.run({ existing_labels = json.array() })
  t.expect(out.labels):equals({})
  t.expect(out.encoded):contains('"empty":[]')
  t.expect(out.encoded):contains('"items":["a"]')
end)

t.test("empty lua table for array schema reports clear json.array fix", function()
  t.mock.agent("triage", {
    turns = { { content = { labels = {} } } },
  })
  t.run({ existing_labels = json.array() })
end)
"#;
        let pkg = write_workflow(
            tmp.path(),
            manifest,
            lua,
            &[("triage.md", prompt)],
            &[("tests/array.test.lua", test_src)],
        );
        let suite = run_lua_tests(&pkg, Arc::new(MapSecretProvider::new()))
            .await
            .unwrap();
        assert_eq!(suite.cases.len(), 2);
        assert!(suite.cases[0].passed, "{:?}", suite.cases[0].error);
        assert!(!suite.cases[1].passed);
        let err = suite.cases[1].error.as_deref().unwrap_or("");
        assert!(err.contains("/labels"), "{err}");
        assert!(err.contains("empty Lua table"), "{err}");
        assert!(err.contains("json.array()"), "{err}");
    }

    #[tokio::test]
    async fn json_null_round_trips_and_nil_stays_nil() {
        let tmp = tempfile::tempdir().unwrap();
        let lua = r#"
function workflow.main()
  local encoded = json.encode({ present = json.null, also = json.decode("null") })
  return {
    same = json.null == json.decode("null"),
    encoded = encoded,
    null_is_null = json.is_null(json.null),
    decoded_is_null = json.is_null(json.decode("null")),
    nil_is_null = json.is_null(nil),
    false_is_null = json.is_null(false),
    nil_encoded = json.encode(nil),
  }
end
"#;
        let pkg = write_workflow(
            tmp.path(),
            "schema: lazyhand/1\nname: nulls\nversion: 0.1.0\nproviders:\n  default: mock\n",
            lua,
            &[],
            &[],
        );
        let res = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()))
            .run(&pkg, RunOptions::default())
            .await
            .unwrap();
        assert_eq!(res.status, RunStatus::Ok, "{:?}", res.error);
        assert_eq!(res.outputs["same"], json!(true));
        assert_eq!(res.outputs["null_is_null"], json!(true));
        assert_eq!(res.outputs["decoded_is_null"], json!(true));
        assert_eq!(res.outputs["nil_is_null"], json!(true));
        assert_eq!(res.outputs["false_is_null"], json!(false));
        assert_eq!(res.outputs["nil_encoded"], json!("null"));
        let encoded = res.outputs["encoded"].as_str().unwrap();
        assert!(encoded.contains("\"present\":null"), "{encoded}");
        assert!(encoded.contains("\"also\":null"), "{encoded}");
    }

    #[tokio::test]
    async fn manifest_max_chars_rejects_long_strings() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = r#"
schema: lazyhand/1
name: capped
version: 0.1.0
inputs:
  note: { type: string, max_chars: 4 }
outputs:
  echo: { type: string, max_chars: 4 }
providers:
  default: mock
"#;
        let pkg = write_workflow(
            tmp.path(),
            manifest,
            "function workflow.main(inputs) return { echo = inputs.note } end\n",
            &[],
            &[],
        );
        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let too_long = rt
            .run(
                &pkg,
                RunOptions {
                    inputs: IndexMap::from([("note".into(), json!("abcde"))]),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(
            too_long
                .to_string()
                .contains("input `note` exceeds max_chars (5 > 4)"),
            "{too_long}"
        );
        let out = rt
            .run(
                &pkg,
                RunOptions {
                    inputs: IndexMap::from([("note".into(), json!("abcd"))]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(out.outputs["echo"], json!("abcd"));
        let long_out = write_workflow(
            tmp.path(),
            manifest,
            "function workflow.main() return { echo = 'abcde' } end\n",
            &[],
            &[],
        );
        let rejected = rt.run(&long_out, RunOptions::default()).await.unwrap_err();
        assert!(
            rejected
                .to_string()
                .contains("output `echo` exceeds max_chars (5 > 4)"),
            "{rejected}"
        );
    }

    #[tokio::test]
    async fn limit_fault_carries_the_partial_agent_result() {
        let tmp = tempfile::tempdir().unwrap();
        let prompt = r#"---
name: worker
output:
  type: object
  additionalProperties: false
  required: [summary]
  properties:
    summary: { type: string }
---
Work.
"#;
        let lua = r#"
function workflow.main()
  local ok, err = pcall(agent.run, "worker", { allow = { "fs.read" }, max_steps = 1 })
  return {
    ok = ok,
    kind = err.kind,
    stop_reason = err.stop_reason,
    steps = err.steps and #err.steps or 0,
    tool = err.steps and err.steps[1] and err.steps[1].tool or "",
    has_usage = err.usage ~= nil,
    has_budget = err.token_budget ~= nil,
    has_span = type(err.span_id) == "string",
  }
end
"#;
        let pkg = write_workflow(
            tmp.path(),
            "schema: lazyhand/1\nname: partial\nversion: 0.1.0\ngrants:\n  - action: fs.read\n    when: { path_within: [\"./\"] }\nproviders:\n  default: mock\n",
            lua,
            &[("worker.md", prompt)],
            &[],
        );
        std::fs::write(tmp.path().join("note.txt"), "hi").unwrap();
        let mock = Arc::new(MockProvider::new("mock"));
        mock.set_agent_script(
            "worker",
            vec![agent_tool("fs.read", json!({ "path": "./note.txt" }))],
        );
        let mut reg = ProviderRegistry::new();
        reg.register("mock", mock);
        let res = Runtime::new(reg, Arc::new(MapSecretProvider::new()))
            .run(&pkg, RunOptions::default())
            .await
            .unwrap();
        assert_eq!(res.status, RunStatus::Ok, "{:?}", res.error);
        assert_eq!(res.outputs["ok"], json!(false));
        assert_eq!(res.outputs["kind"], json!("limit"));
        assert_eq!(res.outputs["stop_reason"], json!("max_steps"));
        assert_eq!(res.outputs["steps"], json!(1));
        assert_eq!(res.outputs["tool"], json!("fs.read"));
        assert_eq!(res.outputs["has_usage"], json!(true));
        assert_eq!(res.outputs["has_budget"], json!(true));
        assert_eq!(res.outputs["has_span"], json!(true));
    }

    #[tokio::test]
    async fn agent_allow_grants_narrow_and_block_elevation() {
        let prompt = r#"---
name: investigate
inputs:
  task: { type: string }
output:
  type: object
  additionalProperties: false
  required: [summary]
  properties:
    summary: { type: string }
---
Task: {{ task }}
"#;
        let lua = r#"
function workflow.main(inputs)
  return agent.run("investigate", {
    inputs = { task = inputs.task },
    allow = inputs.allow,
    max_steps = 4,
  })
end
"#;
        let manifest = r#"
schema: lazyhand/1
name: narrow
version: 0.1.0
inputs:
  task: { type: string, required: true }
  allow: { type: any }
limits:
  folders:
    read: ["./"]
approvals:
  default_channel: terminal
  channels:
    terminal: { type: terminal, timeout: 5s }
  rules:
    - action: fs.read
providers:
  default: mock
  allow: [mock]
"#;
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("work")).unwrap();
        std::fs::create_dir_all(tmp.path().join("other")).unwrap();
        std::fs::write(tmp.path().join("work").join("ok.txt"), "yes").unwrap();
        std::fs::write(tmp.path().join("other").join("no.txt"), "no").unwrap();
        let pkg = write_workflow(
            tmp.path(),
            manifest,
            lua,
            &[("investigate.md", prompt)],
            &[],
        );
        let allow = json!([
            { "action": "fs.read", "when": { "path_within": ["./work"] } }
        ]);
        let mock = Arc::new(MockProvider::new("mock"));
        mock.set_agent_script(
            "investigate",
            vec![
                agent_tool("fs.read", json!({ "path": "./other/no.txt" })),
                agent_tool("fs.read", json!({ "path": "./work/ok.txt" })),
                agent_stop("{\"summary\":\"done\"}"),
            ],
        );
        let mut reg = ProviderRegistry::new();
        reg.register("mock", Arc::clone(&mock) as _);
        let asks = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let res = Runtime::new(reg, Arc::new(MapSecretProvider::new()))
            .run(
                &pkg,
                RunOptions {
                    inputs: IndexMap::from([
                        ("task".into(), json!("read")),
                        ("allow".into(), allow),
                    ]),
                    approval_channel: Some(Arc::new(CountingRunChannel {
                        asks: Arc::clone(&asks),
                    })),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(res.status, RunStatus::Ok, "{:?}", res.error);
        assert_eq!(res.outputs["steps"][0]["ok"], json!(false));
        assert!(
            res.outputs["steps"][0]["result"]["error"]
                .as_str()
                .unwrap()
                .contains("outside the narrowed agent allow"),
            "{}",
            res.outputs["steps"][0]
        );
        assert_eq!(res.outputs["steps"][1]["ok"], json!(true));
        assert_eq!(res.outputs["steps"][1]["result"], json!("yes"));
        assert_eq!(asks.load(std::sync::atomic::Ordering::SeqCst), 1);

        let widen = Runtime::new(
            {
                let mut reg = ProviderRegistry::new();
                let mock = Arc::new(MockProvider::new("mock"));
                mock.set_agent_script("investigate", vec![agent_stop("{\"summary\":\"x\"}")]);
                reg.register("mock", mock);
                reg
            },
            Arc::new(MapSecretProvider::new()),
        )
        .run(
            &pkg,
            RunOptions {
                inputs: IndexMap::from([
                    ("task".into(), json!("read")),
                    (
                        "allow".into(),
                        json!([{ "action": "shell.run", "when": { "program": ["echo"] } }]),
                    ),
                ]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(widen.status, RunStatus::Error);
        let widen_err = widen.error.unwrap_or_default();
        assert!(
            widen_err.contains("widens the parent policy"),
            "{widen_err}"
        );

        let granted = write_workflow(
            tmp.path(),
            r#"
schema: lazyhand/1
name: narrow
version: 0.1.0
inputs:
  task: { type: string, required: true }
  allow: { type: any }
grants:
  - action: fs.read
    when: { path_within: ["./work"] }
providers:
  default: mock
  allow: [mock]
"#,
            lua,
            &[("investigate.md", prompt)],
            &[],
        );
        let overlap = Runtime::new(
            {
                let mut reg = ProviderRegistry::new();
                let mock = Arc::new(MockProvider::new("mock"));
                mock.set_agent_script("investigate", vec![agent_stop("{\"summary\":\"x\"}")]);
                reg.register("mock", mock);
                reg
            },
            Arc::new(MapSecretProvider::new()),
        )
        .run(
            &granted,
            RunOptions {
                inputs: IndexMap::from([
                    ("task".into(), json!("read")),
                    (
                        "allow".into(),
                        json!([{ "action": "fs.read", "when": { "path_within": ["./missing"] } }]),
                    ),
                ]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(overlap.status, RunStatus::Error);
        let overlap_err = overlap.error.unwrap_or_default();
        assert!(
            overlap_err.contains("does not overlap the parent policy"),
            "{overlap_err}"
        );
    }

    #[tokio::test]
    async fn workspace_paths_directory_reads_and_check_severity() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"workflows/*\"]\n",
        )
        .unwrap();
        std::fs::write(root.join("workspace.txt"), "from-workspace").unwrap();
        let workflow = root.join("workflows").join("root");
        std::fs::create_dir_all(&workflow).unwrap();
        std::fs::write(workflow.join("local.txt"), "from-workflow").unwrap();
        let pkg = write_workflow(
            &workflow,
            r#"
schema: lazyhand/1
name: root
version: 0.1.0
limits:
  folders:
    read: ["./"]
    write: []
grants:
  - action: fs.read
    when: { path_within: ["./"] }
"#,
            r#"
function workflow.main()
  local dir_ok, dir_err = pcall(fs.read, "./")
  check.record("review", false, { note = "nits" }, "warn")
  check.record("note", false, nil, "info")
  return {
    workspace = fs.read("./workspace.txt"),
    local_file = fs.read("workflow://local.txt"),
    dir_ok = dir_ok,
    dir_err = tostring(dir_err),
  }
end
"#,
            &[],
            &[],
        );
        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let res = rt.run(&pkg, RunOptions::default()).await.unwrap();
        assert_eq!(res.status, RunStatus::Ok, "{:?}", res.error);
        assert_eq!(res.outputs["workspace"], json!("from-workspace"));
        assert_eq!(res.outputs["local_file"], json!("from-workflow"));
        assert_eq!(res.outputs["dir_ok"], json!(false));
        let dir_err = res.outputs["dir_err"].as_str().unwrap_or_default();
        assert!(dir_err.contains("is a directory"), "{dir_err}");
        assert!(dir_err.contains("fs.list"), "{dir_err}");
        assert_eq!(res.checks[0].severity(), CheckSeverity::Warn);
        assert_eq!(res.checks[1].severity(), CheckSeverity::Info);

        let local_only = write_workflow(
            &workflow,
            r#"
schema: lazyhand/1
name: root
version: 0.1.0
limits:
  folders:
    read: ["workflow://"]
grants:
  - action: fs.read
    when: { path_within: ["workflow://"] }
"#,
            r#"
function workflow.main()
  local ok, err = pcall(fs.read, "./workspace.txt")
  return { local_file = fs.read("workflow://local.txt"), denied = not ok, err = tostring(err) }
end
"#,
            &[],
            &[],
        );
        let denied = rt.run(&local_only, RunOptions::default()).await.unwrap();
        assert_eq!(denied.status, RunStatus::Ok, "{:?}", denied.error);
        assert_eq!(denied.outputs["local_file"], json!("from-workflow"));
        assert_eq!(denied.outputs["denied"], json!(true));
    }
}
