#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use assert_cmd::Command as AssertCommand;
use predicates::prelude::*;
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const FACTORY_MANIFEST: &str = include_str!("fixtures/software-factory/manifest.yaml");
const FACTORY_LUA: &str = include_str!("fixtures/software-factory/workflow.lua");
const FACTORY_DEV_PROMPT: &str = include_str!("fixtures/software-factory/prompts/developer.md");
const FACTORY_REV_PROMPT: &str = include_str!("fixtures/software-factory/prompts/reviewer.md");
const FACTORY_TEST_LUA: &str =
    include_str!("fixtures/software-factory/tests/software-factory.test.lua");

fn lazyhand_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_lazyhand"))
}

struct IsolatedEnv {
    _root: tempfile::TempDir,
    home: PathBuf,
    config: PathBuf,
    data: PathBuf,
    state: PathBuf,
}

impl IsolatedEnv {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("tempdir");
        let home = root.path().join("home");
        let config = root.path().join("config");
        let data = root.path().join("data");
        let state = root.path().join("state");
        for dir in [&home, &config, &state] {
            std::fs::create_dir_all(dir).expect("create isolated dir");
        }
        Self {
            _root: root,
            home,
            config,
            data,
            state,
        }
    }

    fn root(&self) -> &Path {
        self._root.path()
    }

    fn write_user_config(&self, toml: &str) {
        std::fs::write(self.config.join("lazyhand.toml"), toml).expect("write user config");
    }

    fn env_pairs(&self) -> Vec<(&'static str, PathBuf)> {
        vec![
            ("HOME", self.home.clone()),
            ("XDG_CONFIG_HOME", self.config.clone()),
            ("XDG_DATA_HOME", self.data.clone()),
            ("XDG_STATE_HOME", self.state.clone()),
            ("LAZYHAND_CONFIG_DIR", self.config.clone()),
            ("LAZYHAND_DATA_DIR", self.data.clone()),
            ("LAZYHAND_STATE_DIR", self.state.clone()),
        ]
    }

    fn cmd(&self) -> AssertCommand {
        let mut cmd = AssertCommand::new(lazyhand_bin());
        for (key, val) in self.env_pairs() {
            cmd.env(key, val);
        }
        cmd.env("LAZYHAND_DISABLE_KEYCHAIN", "1");
        cmd
    }

    async fn run_pty(&self, cwd: &Path, args: &[String], steps: &[(&str, &str)]) -> PtyResult {
        let bin = lazyhand_bin();
        let cwd = cwd.to_path_buf();
        let args = args.to_vec();
        let env = self.env_pairs();
        let steps: Vec<(String, String)> = steps
            .iter()
            .map(|(expect, reply)| ((*expect).to_string(), (*reply).to_string()))
            .collect();

        tokio::task::spawn_blocking(move || run_on_pty_sync(&bin, &cwd, &args, &env, &steps))
            .await
            .expect("join pty task")
    }
}

struct PtyResult {
    exit_code: i32,
    steps_matched: usize,
    steps_total: usize,
    transcript: String,
}

fn run_on_pty_sync(
    bin: &Path,
    cwd: &Path,
    args: &[String],
    env: &[(&'static str, PathBuf)],
    steps: &[(String, String)],
) -> PtyResult {
    let script = r#"
import json, os, pty, select, subprocess, sys, time

steps = json.loads(sys.argv[1])
cmd = sys.argv[2:]
master, slave = pty.openpty()
proc = subprocess.Popen(
    cmd,
    stdin=slave,
    stdout=slave,
    stderr=slave,
    close_fds=True,
)
os.close(slave)

buf = b""
cursor = 0
idx = 0
deadline = time.time() + 60.0

def drain_nonblocking():
    global buf
    while select.select([master], [], [], 0.05)[0]:
        try:
            chunk = os.read(master, 4096)
        except OSError:
            break
        if not chunk:
            break
        buf += chunk

while time.time() < deadline:
    if idx < len(steps):
        needle = steps[idx][0].encode("utf-8")
        pos = buf.find(needle, cursor)
        if pos != -1:
            cursor = pos + len(needle)
            reply = (steps[idx][1] + "\n").encode("utf-8")
            os.write(master, reply)
            idx += 1
            continue
    if proc.poll() is not None:
        drain_nonblocking()
        break
    ready, _, _ = select.select([master], [], [], 0.1)
    if not ready:
        continue
    try:
        chunk = os.read(master, 4096)
    except OSError:
        break
    if not chunk:
        break
    buf += chunk

if proc.poll() is None:
    proc.terminate()
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=5)
else:
    proc.wait(timeout=5)

try:
    os.close(master)
except OSError:
    pass

result = {
    "exit_code": proc.returncode if proc.returncode is not None else -1,
    "steps_matched": idx,
    "steps_total": len(steps),
    "transcript": buf.decode("utf-8", errors="replace"),
}
sys.stdout.write(json.dumps(result))
"#;

    let steps_json = serde_json::to_string(steps).expect("serialize pty steps");
    let mut command = Command::new("python3");
    command
        .arg("-c")
        .arg(script)
        .arg(steps_json)
        .arg(bin)
        .current_dir(cwd);
    for arg in args {
        command.arg(arg);
    }
    for (key, val) in env {
        command.env(key, val);
    }
    command.env("LAZYHAND_DISABLE_KEYCHAIN", "1");

    let output = command.output().expect("spawn python3 pty helper");
    assert!(
        output.status.success(),
        "python3 pty helper failed: status={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: Value = serde_json::from_slice(&output.stdout).expect("parse pty json");
    PtyResult {
        exit_code: parsed["exit_code"].as_i64().unwrap_or(-1) as i32,
        steps_matched: parsed["steps_matched"].as_u64().unwrap_or(0) as usize,
        steps_total: parsed["steps_total"].as_u64().unwrap_or(0) as usize,
        transcript: parsed["transcript"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
    }
}

fn extract_last_json_object(transcript: &str) -> Value {
    let mut candidate_starts: Vec<usize> =
        transcript.match_indices('{').map(|(idx, _)| idx).collect();
    candidate_starts.reverse();
    for start in candidate_starts {
        let slice = &transcript[start..];
        let mut de = serde_json::Deserializer::from_str(slice).into_iter::<Value>();
        if let Some(Ok(val)) = de.next()
            && val.is_object()
        {
            return val;
        }
    }
    panic!("no JSON object found in PTY transcript:\n{transcript}");
}

#[derive(Clone)]
struct RecordedCall {
    model: String,
    system: String,
    user: String,
}

#[derive(Clone, Default)]
struct FactoryStub {
    calls: Arc<Mutex<Vec<RecordedCall>>>,
}

impl FactoryStub {
    fn calls(&self) -> Vec<RecordedCall> {
        self.calls.lock().unwrap().clone()
    }
}

fn json_stop_response(model: &str, payload: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "model": model,
        "choices": [{
            "finish_reason": "stop",
            "message": {
                "role": "assistant",
                "content": serde_json::to_string(&payload).expect("serialize artifact"),
            }
        }],
        "usage": { "prompt_tokens": 16, "completion_tokens": 12 }
    }))
}

fn tool_calls_response(model: &str, calls: Vec<(&str, &str, Value)>) -> ResponseTemplate {
    let tool_calls: Vec<Value> = calls
        .into_iter()
        .map(|(id, name, args)| {
            json!({
                "id": id,
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": serde_json::to_string(&args).expect("serialize tool args"),
                }
            })
        })
        .collect();
    ResponseTemplate::new(200).set_body_json(json!({
        "model": model,
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": tool_calls,
            }
        }],
        "usage": { "prompt_tokens": 16, "completion_tokens": 12 }
    }))
}

impl Respond for FactoryStub {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        let model = body["model"].as_str().unwrap_or("unknown").to_string();
        let messages = body["messages"].as_array().cloned().unwrap_or_default();
        let system = messages
            .iter()
            .find(|m| m["role"] == "system")
            .and_then(|m| m["content"].as_str())
            .unwrap_or_default()
            .to_string();
        let user = messages
            .iter()
            .find(|m| m["role"] == "user")
            .and_then(|m| m["content"].as_str())
            .unwrap_or_default()
            .to_string();
        let has_tool_result = messages.iter().any(|m| m["role"] == "tool");
        let last_tool_content = messages
            .iter()
            .rev()
            .find(|m| m["role"] == "tool")
            .and_then(|m| m["content"].as_str())
            .unwrap_or_default()
            .to_string();

        self.calls.lock().unwrap().push(RecordedCall {
            model: model.clone(),
            system: system.clone(),
            user: user.clone(),
        });

        if system.contains("Explore the user's goal before writing a plan") {
            let lookups = if user.contains("github.search_repositories") {
                json!([{"server":"github","tool":"search_repositories","arguments":"{\"query\":\"org:fixture\"}"}])
            } else {
                json!([])
            };
            return json_stop_response(
                &model,
                json!({
                    "recommendation": "Start with a ticket or idea and implement through QA.",
                    "alternative": "Generate a specification only.",
                    "question": "Should the reviewer run the tests?",
                    "integrations": "Consider GitHub for repository scope and Linear for ticket intake.",
                    "inspect_project": user.contains("portable multi-role software factory"),
                    "lookups": lookups
                }),
            );
        }

        if system.contains("Draft a structured workflow plan before any files are written") {
            let revised = user.contains("Add bounded QA retries and explicit publish opt-in");
            let plan = if revised {
                json!({
                    "title": "Software Factory v2",
                    "summary": "Multi-role factory with bounded QA retries and opt-in publish",
                    "content": "# Software Factory v2\n- Roles: developer (dev_model), reviewer (rev_model)\n- Bounded QA retries\n- Explicit publish confirmation"
                })
            } else {
                json!({
                    "title": "Software Factory v1",
                    "summary": "Initial multi-role factory plan",
                    "content": "# Software Factory v1\n- Roles: developer, reviewer"
                })
            };
            return json_stop_response(&model, plan);
        }

        if system.contains("Set acceptance criteria before any implementation exists") {
            return json_stop_response(
                &model,
                json!({
                    "contract": "Scoped ./src edits with independent review, bounded QA retries, and opt-in publish.",
                    "typical": "Developer repairs after one reviewer rejection and passes on attempt 2.",
                    "edge": "Stops after max_retries rejections without publishing."
                }),
            );
        }

        if system.contains("This evolve step writes workflows as sandboxed Lazyhand Lua workflows")
        {
            if !has_tool_result {
                if user.contains("\"stage\":\"core\"") {
                    let lua = if user.contains("Review budget exhausted:")
                        || user.contains("Clarify the failure summary")
                    {
                        FACTORY_LUA.replace("QA retries exhausted:", "Review budget exhausted:")
                    } else {
                        FACTORY_LUA.to_string()
                    };
                    return tool_calls_response(
                        &model,
                        vec![
                            (
                                "call_manifest",
                                "drafts_write",
                                json!({
                                    "name": "software-factory",
                                    "path": "manifest.yaml",
                                    "content": FACTORY_MANIFEST,
                                }),
                            ),
                            (
                                "call_lua",
                                "drafts_write",
                                json!({
                                    "name": "software-factory",
                                    "path": "workflow.lua",
                                    "content": lua,
                                }),
                            ),
                        ],
                    );
                }
                if user.contains("\"stage\":\"prompts\"") {
                    return tool_calls_response(
                        &model,
                        vec![
                            (
                                "call_dev_prompt",
                                "drafts_write",
                                json!({
                                    "name": "software-factory",
                                    "path": "prompts/developer.md",
                                    "content": FACTORY_DEV_PROMPT,
                                }),
                            ),
                            (
                                "call_rev_prompt",
                                "drafts_write",
                                json!({
                                    "name": "software-factory",
                                    "path": "prompts/reviewer.md",
                                    "content": FACTORY_REV_PROMPT,
                                }),
                            ),
                        ],
                    );
                }
                if user.contains("\"stage\":\"tests\"") {
                    return tool_calls_response(
                        &model,
                        vec![(
                            "call_test_lua",
                            "drafts_write",
                            json!({
                                "name": "software-factory",
                                "path": "tests/software-factory.test.lua",
                                "content": FACTORY_TEST_LUA,
                            }),
                        )],
                    );
                }
            }
            return json_stop_response(
                &model,
                json!({
                    "created": true,
                    "slugs": ["software-factory"],
                    "parent": "software-factory",
                    "summary": "Staged software-factory files"
                }),
            );
        }

        if system.contains(
            "Independently review a proposed workflow after its checks and mocked tests pass",
        ) {
            return json_stop_response(
                &model,
                json!({
                    "contract": true,
                    "typical": true,
                    "edge": true,
                    "evidence": "Manifest, Lua orchestration, role bindings, prompts, and mocked tests satisfy the contract."
                }),
            );
        }

        if system.contains("Implement the requested scoped edit inside `./src/`") {
            let field = |name: &str| {
                let prefix = format!("<input name=\"{name}\">");
                user.split_once(prefix.as_str())?
                    .1
                    .split_once("</input>")
                    .map(|(text, _)| text)
            };
            let task = field("task").expect("framed developer task");
            let attempt = field("attempt").expect("framed attempt");

            if !has_tool_result {
                let content = if task.contains("force-qa-exhaust") {
                    format!("broken-draft-attempt-{attempt}\n")
                } else if task.contains("add-banner-a") && attempt == "1" {
                    "draft-without-banner\n".to_string()
                } else {
                    format!("BANNER: {task}\nbody\n")
                };
                return tool_calls_response(
                    &model,
                    vec![(
                        "call_write_app",
                        "fs_write",
                        json!({
                            "path": "src/app.txt",
                            "content": content,
                        }),
                    )],
                );
            }
            return json_stop_response(
                &model,
                json!({
                    "summary": format!("developer updated src/app.txt on attempt {attempt}"),
                    "path": "src/app.txt",
                }),
            );
        }

        if system.contains("Independently review the edited file using `fs.read`") {
            if !has_tool_result {
                return tool_calls_response(
                    &model,
                    vec![("call_read_app", "fs_read", json!({ "path": "src/app.txt" }))],
                );
            }
            let approved = last_tool_content.contains("BANNER:");
            return json_stop_response(
                &model,
                json!({
                    "approved": approved,
                    "issues": if approved { json!([]) } else { json!(["missing BANNER header"]) },
                    "summary": if approved { "verified BANNER header in src/app.txt" } else { "rejected: missing BANNER header" },
                }),
            );
        }

        ResponseTemplate::new(500).set_body_string(format!(
            "unexpected completion request for model={model}, system={system}"
        ))
    }
}

fn create_sample_project(root: &Path, name: &str) -> PathBuf {
    let project = root.join(name);
    std::fs::create_dir_all(project.join("src")).expect("create project src");
    std::fs::write(project.join("src/app.txt"), format!("initial-{name}\n"))
        .expect("write initial app.txt");
    std::fs::write(project.join("notes.txt"), format!("untouched-{name}\n"))
        .expect("write notes.txt");
    project
}

fn fixture_git(project: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(project)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn sandbox_available() -> bool {
    cfg!(target_os = "linux")
        && Command::new("bwrap")
            .args(["--unshare-all", "--ro-bind", "/", "/", "--", "true"])
            .status()
            .is_ok_and(|status| status.success())
}

fn write_basic_workflow(dir: &Path, name: &str, lua: &str, extra_manifest: &str) {
    std::fs::create_dir_all(dir).expect("create workflow dir");
    std::fs::write(
        dir.join("manifest.yaml"),
        format!("schema: lazyhand/1\nname: {name}\nversion: 0.1.0\n{extra_manifest}"),
    )
    .expect("write manifest");
    std::fs::write(dir.join("workflow.lua"), lua).expect("write workflow.lua");
}

fn write_workspace(root: &Path) {
    std::fs::create_dir_all(root.join("workflows")).expect("create workspace workflows");
    std::fs::write(
        root.join("lazyhand.toml"),
        "[workspace]\nworkflows = [\"workflows/*\"]\npromote_to = \"workflows\"\n",
    )
    .expect("write workspace lazyhand.toml");
}

fn count_jsonl_files(dir: &Path) -> usize {
    if !dir.is_dir() {
        return 0;
    }
    let mut count = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "jsonl") {
                count += 1;
            }
        }
    }
    count
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn software_factory_e2e_author_promote_execute_and_deny() {
    let env = IsolatedEnv::new();
    let server = MockServer::start().await;
    let stub = FactoryStub::default();
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(stub.clone())
        .mount(&server)
        .await;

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
"#,
        uri = server.uri()
    ));

    let project_a = create_sample_project(env.root(), "project-a");
    let project_b = create_sample_project(env.root(), "project-b");
    fixture_git(&project_a, &["init", "-q", "-b", "main"]);
    fixture_git(&project_a, &["add", "."]);
    fixture_git(&project_a, &["commit", "-qm", "Fixture"]);
    let base = fixture_git(&project_a, &["rev-parse", "main"]);
    fixture_git(&project_a, &["switch", "-qc", "factory-feature"]);
    assert!(!project_a.join("lazyhand.toml").exists());
    assert!(!env.data.join("workflows/evolve").exists());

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
    let evolve_res = env
        .run_pty(
            &project_a,
            &evolve_args,
            &[
                ("Install personal/evolve", "y"),
                ("[cancel] / [once] / [remember]", "once"),
                (
                    "What should this workflow do",
                    "Developer edits ./src, reviewer verifies, bounded QA retries, opt-in publish",
                ),
                ("Share a directory map", "y"),
                (
                    "[lazyhand plan] [a]ccept / [e]dit / [s]ave / [d]eny [reason]:",
                    "d Add bounded QA retries and explicit publish opt-in",
                ),
                ("Use your feedback for another model turn?", "revise"),
                (
                    "[lazyhand plan] [a]ccept / [e]dit / [s]ave / [d]eny [reason]:",
                    "a",
                ),
                ("Where should this workflow be saved?", "personal"),
                ("Write these files?", "y"),
            ],
        )
        .await;
    assert_eq!(
        evolve_res.exit_code, 0,
        "evolve failed (matched {}/{}):\n{}",
        evolve_res.steps_matched, evolve_res.steps_total, evolve_res.transcript
    );
    assert_eq!(evolve_res.steps_matched, evolve_res.steps_total);
    assert!(
        evolve_res.transcript.contains("saved draft"),
        "{}",
        evolve_res.transcript
    );
    assert!(env.data.join("workflows/evolve/manifest.yaml").is_file());
    assert!(env.data.join("workflows/evolve/workflow.lua").is_file());
    assert_eq!(count_jsonl_files(&env.state.join("history/runs")), 1);
    env.cmd()
        .current_dir(&project_a)
        .args(["trace", "last"])
        .assert()
        .success()
        .stdout(predicate::str::contains("workflow=evolve"))
        .stdout(predicate::str::contains("provider=author"));
    let author_graph = env
        .cmd()
        .current_dir(&project_a)
        .args([
            "graph",
            "personal/evolve",
            "--from-trace",
            "last",
            "--view",
            "steps",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let author_graph: Value = serde_json::from_slice(&author_graph).unwrap();
    let nodes = author_graph["nodes"].as_array().unwrap();
    for step in [
        "plan_workflow",
        "draft_workflow",
        "validate_drafts",
        "review_drafts",
    ] {
        let matches: Vec<_> = nodes.iter().filter(|n| n["meta"]["id"] == step).collect();
        assert_eq!(matches.len(), 1, "{step}: {nodes:?}");
        assert_eq!(matches[0]["status"], "ok", "{step}: {nodes:?}");
        assert_ne!(
            matches[0]["meta"]["runtime"], true,
            "missing static helper step {step}"
        );
    }
    assert!(!nodes.iter().any(|n| n["meta"]["id"] == "route_task"));

    let draft_dir = env.data.join("_drafts/software-factory");
    for rel in [
        "manifest.yaml",
        "workflow.lua",
        "prompts/developer.md",
        "prompts/reviewer.md",
        "tests/software-factory.test.lua",
    ] {
        assert!(draft_dir.join(rel).is_file(), "missing saved file {rel}");
    }
    assert!(!project_a.join("lazyhand.toml").exists());
    assert!(!project_a.join("_drafts").exists());
    assert!(fixture_git(&project_a, &["status", "--porcelain"]).is_empty());
    assert_eq!(
        std::fs::read_to_string(project_a.join("src/app.txt")).unwrap(),
        "initial-project-a\n"
    );

    let authoring_calls = stub.calls();
    assert!(
        authoring_calls.iter().all(|c| c.model == "author-model"),
        "all authoring calls must use the authoring provider"
    );
    let brainstorm_calls: Vec<_> = authoring_calls
        .iter()
        .filter(|c| c.system.contains("Draft a structured workflow plan"))
        .collect();
    assert_eq!(brainstorm_calls.len(), 2);
    assert!(brainstorm_calls[0].user.contains("app.txt"));
    assert!(!brainstorm_calls[0].user.contains("initial-project-a"));
    assert!(
        brainstorm_calls[0]
            .user
            .contains("Should the reviewer run the tests?")
    );
    assert!(
        brainstorm_calls[1]
            .user
            .contains("Add bounded QA retries and explicit publish opt-in"),
        "second brainstorm call must preserve cumulative plan feedback"
    );

    // 2. Validate, review diff, and promote via separate CLI invocations.
    env.cmd()
        .current_dir(&project_a)
        .args(["workflow", "check", "personal/_drafts/software-factory"])
        .assert()
        .success();

    env.cmd()
        .current_dir(&project_a)
        .args(["workflow", "diff", "personal/software-factory"])
        .assert()
        .success()
        .stdout(predicate::str::contains("manifest.yaml"))
        .stdout(predicate::str::contains("workflow.lua"))
        .stdout(predicate::str::contains("fs.write"));

    env.cmd()
        .current_dir(&project_a)
        .args(["workflow", "promote", "personal/software-factory"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("refusing to promote"));

    env.cmd()
        .current_dir(&project_a)
        .args(["workflow", "promote", "personal/software-factory", "--yes"])
        .assert()
        .success();

    assert!(
        env.data
            .join("workflows/software-factory/manifest.yaml")
            .is_file()
    );
    assert!(!draft_dir.exists());

    let listed = env
        .cmd()
        .current_dir(&project_a)
        .args(["workflow", "list", "--all", "--format", "json"])
        .output()
        .expect("workflow list --all");
    assert!(listed.status.success());
    let listed_json: Value = serde_json::from_slice(&listed.stdout).expect("parse workflow list");
    assert!(
        listed_json
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["alias"] == "personal" && row["name"] == "evolve"),
        "expected personal/evolve in {listed_json}"
    );
    assert!(
        listed_json
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["alias"] == "personal" && row["name"] == "software-factory"),
        "expected personal/software-factory in {listed_json}"
    );

    // 3. Execute on Project A: force QA failure on attempt 1, repair on attempt 2, pass.
    let mut run_a_args: Vec<String> = [
        "run",
        "personal/software-factory",
        "--dir",
        project_a.to_str().unwrap(),
        "--no-tui",
        "--output",
        "json",
        "--input",
        "task=add-banner-a",
        "--input",
        "publish=false",
        "--input",
        "max_retries=2",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    if sandbox_available() {
        run_a_args.extend(["--input", "verify_file=true"].map(String::from));
    }
    let run_a = env
        .run_pty(
            &project_a,
            &run_a_args,
            &[("[cancel] / [once] / [remember]", "once")],
        )
        .await;
    assert_eq!(
        run_a.exit_code, 0,
        "run on project A failed:\n{}",
        run_a.transcript
    );
    let out_a = extract_last_json_object(&run_a.transcript);
    assert_eq!(out_a["status"], json!("ok"));
    assert_eq!(out_a["attempts"], json!(2));
    assert_eq!(out_a["published"], json!(false));
    assert_eq!(
        std::fs::read_to_string(project_a.join("src/app.txt")).unwrap(),
        "BANNER: add-banner-a\nbody\n"
    );
    assert_eq!(
        std::fs::read_to_string(project_a.join("notes.txt")).unwrap(),
        "untouched-project-a\n"
    );
    assert_eq!(
        std::fs::read_to_string(project_b.join("src/app.txt")).unwrap(),
        "initial-project-b\n"
    );
    assert!(!project_a.join(".lazyhand").exists());
    assert_eq!(
        fixture_git(&project_a, &["diff", "--name-only"]),
        "src/app.txt"
    );
    assert_eq!(
        fixture_git(&project_a, &["branch", "--show-current"]),
        "factory-feature"
    );
    assert_eq!(fixture_git(&project_a, &["rev-parse", "main"]), base);
    assert_eq!(count_jsonl_files(&env.state.join("history/runs")), 2);

    env.cmd()
        .current_dir(&project_a)
        .args(["trace", "last"])
        .assert()
        .success()
        .stdout(predicate::str::contains("software-factory"));

    let after_a = stub.calls();
    assert!(after_a.iter().any(|c| c.model == "dev-model"));
    assert!(after_a.iter().any(|c| c.model == "rev-model"));

    // 4. Execute the SAME promoted workflow unchanged on Project B with fresh consent.
    let run_b_args: Vec<String> = [
        "run",
        "personal/software-factory",
        "--dir",
        project_b.to_str().unwrap(),
        "--no-tui",
        "--output",
        "json",
        "--input",
        "task=add-banner-b",
        "--input",
        "publish=false",
        "--input",
        "max_retries=2",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    let run_b = env
        .run_pty(
            &project_b,
            &run_b_args,
            &[("[cancel] / [once] / [remember]", "once")],
        )
        .await;
    assert_eq!(
        run_b.exit_code, 0,
        "run on project B failed:\n{}",
        run_b.transcript
    );
    assert_eq!(
        run_b.steps_matched, 1,
        "project B must prompt fresh consent"
    );
    let out_b = extract_last_json_object(&run_b.transcript);
    assert_eq!(out_b["status"], json!("ok"));
    assert_eq!(out_b["attempts"], json!(1));
    assert_eq!(out_b["published"], json!(false));
    assert_eq!(
        std::fs::read_to_string(project_b.join("src/app.txt")).unwrap(),
        "BANNER: add-banner-b\nbody\n"
    );
    assert_eq!(
        std::fs::read_to_string(project_a.join("src/app.txt")).unwrap(),
        "BANNER: add-banner-a\nbody\n"
    );
    assert!(!project_b.join(".lazyhand").exists());
    assert_eq!(count_jsonl_files(&env.state.join("history/runs")), 3);

    env.cmd()
        .current_dir(&project_b)
        .args(["trace", "last"])
        .assert()
        .success()
        .stdout(predicate::str::contains("software-factory"));

    // 5a. Denied publish: user answers `n` to explicit publish confirmation.
    let deny_pub_args: Vec<String> = [
        "run",
        "personal/software-factory",
        "--dir",
        project_a.to_str().unwrap(),
        "--no-tui",
        "--output",
        "json",
        "--input",
        "task=add-banner-no-pub",
        "--input",
        "publish=true",
        "--input",
        "max_retries=2",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    let deny_pub = env
        .run_pty(
            &project_a,
            &deny_pub_args,
            &[
                ("[cancel] / [once] / [remember]", "once"),
                ("Publish verified changes for src/app.txt?", "n"),
            ],
        )
        .await;
    assert_eq!(
        deny_pub.exit_code, 0,
        "denied publish run failed:\n{}",
        deny_pub.transcript
    );
    assert_eq!(deny_pub.steps_matched, 2);
    let out_no_pub = extract_last_json_object(&deny_pub.transcript);
    assert_eq!(out_no_pub["status"], json!("ok"));
    assert_eq!(out_no_pub["published"], json!(false));
    assert!(!project_a.join("src/published.txt").exists());

    // 5b. QA retry exhaustion: stops cleanly at max_retries without publishing.
    let exhaust_args: Vec<String> = [
        "run",
        "personal/software-factory",
        "--dir",
        project_a.to_str().unwrap(),
        "--no-tui",
        "--output",
        "json",
        "--input",
        "task=force-qa-exhaust",
        "--input",
        "publish=true",
        "--input",
        "max_retries=2",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    let exhaust = env
        .run_pty(
            &project_a,
            &exhaust_args,
            &[("[cancel] / [once] / [remember]", "once")],
        )
        .await;
    assert_eq!(
        exhaust.exit_code, 0,
        "QA exhaustion run failed:\n{}",
        exhaust.transcript
    );
    let out_exhaust = extract_last_json_object(&exhaust.transcript);
    assert_eq!(out_exhaust["status"], json!("qa_exhausted"));
    assert_eq!(out_exhaust["attempts"], json!(2));
    assert_eq!(out_exhaust["published"], json!(false));
    assert!(!project_a.join("src/published.txt").exists());

    let live = env.data.join("workflows/software-factory/workflow.lua");
    let mut revision = evolve_args.clone();
    revision[1] = "Clarify the failure summary when the review budget is exhausted".into();
    revision.extend(["--from", "personal/software-factory"].map(String::from));
    let decline = env
        .run_pty(
            &project_b,
            &revision,
            &[
                ("[cancel] / [once] / [remember]", "once"),
                (
                    "What should this workflow do",
                    "Keep the contract and clarify the error",
                ),
                ("[d]eny [reason]:", "d"),
            ],
        )
        .await;
    assert_eq!(decline.steps_matched, 3, "{}", decline.transcript);
    assert!(!decline.transcript.contains("Install personal/evolve"));
    assert!(
        !decline
            .transcript
            .contains("Where should this workflow be saved?")
    );
    assert!(!draft_dir.exists());
    assert_eq!(std::fs::read_to_string(&live).unwrap(), FACTORY_LUA);

    let team = env.root().join("team");
    write_workspace(&team);
    env.cmd()
        .current_dir(&project_b)
        .args(["workspace", "add", "team"])
        .arg(&team)
        .assert()
        .success();
    for (destination, root) in [
        ("team", &team),
        ("project", &project_b),
        ("personal", &env.data),
    ] {
        let result = env
            .run_pty(
                &project_b,
                &revision,
                &[
                    ("[cancel] / [once] / [remember]", "once"),
                    (
                        "What should this workflow do",
                        "Keep the contract and clarify the error",
                    ),
                    ("[d]eny [reason]:", "a"),
                    ("Where should this workflow be saved?", destination),
                    ("Write these files?", "y"),
                ],
            )
            .await;
        assert_eq!(result.exit_code, 0, "{}", result.transcript);
        assert_eq!(result.steps_matched, 5, "{}", result.transcript);
        assert!(!result.transcript.contains("Install personal/evolve"));
        assert!(
            result.transcript.contains("saved draft"),
            "{}",
            result.transcript
        );
        let edited =
            std::fs::read_to_string(root.join("_drafts/software-factory/workflow.lua")).unwrap();
        assert!(edited.contains("Review budget exhausted:"));
        assert_eq!(std::fs::read_to_string(&live).unwrap(), FACTORY_LUA);
    }
    env.cmd()
        .current_dir(&project_b)
        .args(["workflow", "promote", "personal/software-factory", "--yes"])
        .assert()
        .success();
    assert!(
        std::fs::read_to_string(live)
            .unwrap()
            .contains("Review budget exhausted:")
    );
}

#[path = "software_factory_e2e/regressions.rs"]
mod regressions;
