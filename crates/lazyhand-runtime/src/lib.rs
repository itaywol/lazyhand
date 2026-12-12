mod capabilities;
mod engine;

mod error;
#[cfg(test)]
mod graph_align;
mod observe;
mod repl;
mod step;
mod strict;
mod stubs;
mod test_runner;
mod watcher;

pub use capabilities::{CallCounts, CheckRecord, SecretHandle, SensitiveValue, TestMockState};
pub use engine::{RunMode, RunOptions, RunResult, RunStatus, Runtime};
pub use error::RuntimeError;
pub use repl::ReplSession;
pub use step::{StepAction, StepController};
pub use strict::{apply_strict_mode, check_lua_syntax, setup_non_strict_package_path};
pub use stubs::{DryRunStubs, HttpStub, ShellStub};
pub use test_runner::{LAZYHAND_TEST_LUA, LuaTestCaseResult, LuaTestSuiteResult, run_lua_tests};
pub use watcher::{DEFAULT_DEBOUNCE_MS, WatcherHandle, is_watched_path, start_debounced_watcher};

pub const LAZYHAND_D_LUA: &str = include_str!("../../../lua/lazyhand.d.lua");

/// Run static checks on a harness package: manifest, prompts, module graph, and Lua syntax.
pub fn check_package(pkg: &lazyhand_format::HarnessPackage) -> Vec<lazyhand_format::Diagnostic> {
    let mut diags = pkg.check();
    diags.extend(check_lua_syntax(pkg));
    diags
}

#[cfg(test)]
mod tests {
    use std::io::IsTerminal;
    use std::sync::Arc;
    use std::time::Duration;

    use camino::Utf8Path;
    use indexmap::IndexMap;
    use lazyhand_format::HarnessPackage;
    use lazyhand_policy::{ApprovalOutcome, AutoChannel, ScriptedChannel};
    use lazyhand_providers::{Answer, MockProvider, OllamaProvider, ProviderRegistry};
    use lazyhand_secrets::{MapSecretProvider, Secret};
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    fn write_harness(
        dir: &std::path::Path,
        manifest: &str,
        lua: &str,
        prompts: &[(&str, &str)],
        extra_files: &[(&str, &str)],
    ) -> HarnessPackage {
        std::fs::write(dir.join("manifest.yaml"), manifest).unwrap();
        std::fs::write(dir.join("harness.lua"), lua).unwrap();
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
        HarnessPackage::load(Utf8Path::from_path(dir).unwrap()).unwrap()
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
function harness.main(inputs)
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
        let pkg = write_harness(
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
harness.config { limits = { timeout = "60s" } }
function harness.main(inputs)
  return {}
end
"#;
        let pkg = write_harness(tmp.path(), manifest, lua, &[], &[]);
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
function harness.main(inputs)
  return { has_io = (io ~= nil) }
end
"#;
        let pkg = write_harness(tmp.path(), manifest, lua, &[], &[]);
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
function harness.main(inputs)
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
        let pkg1 = write_harness(tmp1.path(), m1, lua, &[("p1.md", prompt)], &[]);
        let err = rt.run(&pkg1, RunOptions::default()).await.unwrap_err();
        assert!(err.to_string().contains("limitRuntimeHosts"));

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
        let pkg2 = write_harness(tmp2.path(), m2, lua, &[("p1.md", prompt)], &[]);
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
function harness.main(inputs)
  log.info("fetched", { body = sensitive("PRIVATE_LOG_DATA") })
  local v = judge { prompt = "sec-prompt", inputs = { api_response = inputs.token_page } }
  return { ok = v.ok.value }
end
"#;
        let pkg = write_harness(tmp.path(), manifest, lua, &[("sec-prompt.md", prompt)], &[]);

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
            tmp.path().join("harness.lua"),
            "function harness.main() return {} end\n",
        )
        .unwrap();

        assert!(is_watched_path(
            tmp.path(),
            &[],
            &tmp.path().join("harness.lua")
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
        let no_event = tokio::time::timeout(Duration::from_millis(250), rx.recv()).await;
        assert!(no_event.is_err(), "writes inside ./work must be ignored");

        std::fs::write(tmp.path().join("harness.lua"), "-- updated\n").unwrap();
        let changed = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .expect("watcher should fire on harness.lua change")
            .expect("channel open");
        assert!(changed.ends_with("harness.lua"));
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
function harness.main()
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
        let pkg = write_harness(tmp.path(), manifest, &lua, &[], &[]);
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
function harness.main()
  return {
    missing = message("echo", "./no-such-workdir"),
    notdir = message("echo", "./not-a-dir"),
    spawn = message("./not-a-dir", "./"),
  }
end
"#;
        let pkg = write_harness(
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
function harness.main()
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
        let pkg = write_harness(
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
function harness.main(inputs)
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
        let pkg = write_harness(tmp.path(), manifest, lua, &[("p.md", prompt)], &[]);
        let mock = Arc::new(MockProvider::new("mock"));
        let mut ans = IndexMap::new();
        ans.insert(
            "ok".into(),
            Answer::Noul {
                value: true,
                probability: None,
            },
        );
        mock.set_sticky_response("p", MockProvider::simple_response("jev-test", ans));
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
        assert!(judge_done.data.get("duration_ms").is_some());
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
    async fn flow_events_trace_harness_lines_and_skip_mlua_frames() {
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
function harness.main(inputs)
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
  fs.exists("./harness.lua")
  return { n = n }
end
"#;
        let pkg = write_harness(tmp.path(), manifest, lua, &[], &[]);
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
function harness.main()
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
        let pkg = write_harness(tmp.path(), manifest, lua, &[], &[]);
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
}
