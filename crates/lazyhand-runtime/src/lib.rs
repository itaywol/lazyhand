pub mod capabilities;
pub mod engine;
pub mod error;
pub mod step;
pub mod strict;
pub mod stubs;
pub mod test_runner;
pub mod watcher;

pub use capabilities::{CallCounts, CheckRecord, SecretHandle, SensitiveValue, TestMockState};
pub use engine::{ReplSession, RunMode, RunOptions, RunResult, RunStatus, Runtime};
pub use error::RuntimeError;
pub use step::{StepAction, StepController};
pub use strict::{apply_strict_mode, check_lua_syntax, setup_non_strict_package_path};
pub use stubs::{DryRunStubs, HttpStub, ShellStub};
pub use test_runner::{run_lua_tests, LuaTestCaseResult, LuaTestSuiteResult, LAZYHAND_TEST_LUA};
pub use watcher::{is_watched_path, start_debounced_watcher, WatcherHandle, DEFAULT_DEBOUNCE_MS};

pub const LAZYHAND_D_LUA: &str = include_str!("../../../lua/lazyhand.d.lua");

/// Run full static checks on a harness package: manifest & prompt checks + Lua syntax checks.
pub fn check_package(pkg: &lazyhand_format::HarnessPackage) -> Vec<lazyhand_format::Diagnostic> {
    let mut diags = pkg.check();
    diags.extend(check_lua_syntax(pkg));
    diags
}

#[cfg(test)]
mod tests {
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
            &[("lib/math_helper.lua", "return { add = function(a, b) return a + b end }")],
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
        // Module load recorded in trace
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

        // Denied by default / deny channel -> refused before main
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

        // Approved -> runs with strict_mode = false and io present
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
        reg.register("ollama", Arc::new(OllamaProvider::new("ollama", server.uri(), "test")));
        let rt = Runtime::new(reg, Arc::new(MapSecretProvider::new()));

        // Case 1: limitRuntimeHosts: true with hosts: [] -> refused!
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

        // Case 2: limitRuntimeHosts: false (default) with hosts: [] -> allowed!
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
        std::fs::write(tmp.path().join("harness.lua"), "function harness.main() return {} end\n")
            .unwrap();

        // Pure filter checks
        assert!(is_watched_path(tmp.path(), &[], &tmp.path().join("harness.lua")));
        assert!(is_watched_path(tmp.path(), &[], &tmp.path().join("manifest.yaml")));
        assert!(is_watched_path(tmp.path(), &[], &prompts_dir.join("p.md")));
        assert!(!is_watched_path(tmp.path(), &[], &work_dir.join("report.md")));
        assert!(!is_watched_path(tmp.path(), &[], &tmp.path().join("run.trace.jsonl")));

        // Real debounced watcher test
        let (_handle, mut rx) =
            start_debounced_watcher(tmp.path().to_path_buf(), vec![], 80).unwrap();

        // Give OS watcher a brief moment to register
        tokio::time::sleep(Duration::from_millis(80)).await;

        // Write inside ./work -> MUST NOT trigger
        std::fs::write(work_dir.join("report.md"), "ignored").unwrap();
        let no_event = tokio::time::timeout(Duration::from_millis(250), rx.recv()).await;
        assert!(no_event.is_err(), "writes inside ./work must be ignored");

        // Write harness.lua -> MUST trigger
        std::fs::write(tmp.path().join("harness.lua"), "-- updated\n").unwrap();
        let changed = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .expect("watcher should fire on harness.lua change")
            .expect("channel open");
        assert!(changed.ends_with("harness.lua"));
    }
}
