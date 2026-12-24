use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use lazyhand_secrets::MapSecretProvider;
use serde_json::{Value, json};
use tokio_stream::StreamExt;

use crate::DaemonAuthenticator;
use crate::auth::{AuthPrincipal, HeaderTokenAuthenticator, Scope};
use crate::server::{DaemonOptions, RunningDaemon};

struct TestServer {
    daemon: RunningDaemon,
    base: String,
    token: Option<String>,
    _tmp: tempfile::TempDir,
    state: PathBuf,
    config: PathBuf,
}

impl TestServer {
    async fn start(spec: ServerSpec) -> Self {
        let tmp = spec.tmp;
        let config = tmp.path().join("lazyhand.toml");
        std::fs::write(&config, &spec.toml).unwrap();
        let mut options = DaemonOptions {
            config: Some(config.clone()),
            bind: spec.bind,
            secrets: Arc::new(spec.secrets),
            authenticators: spec.authenticators,
        };
        if options.bind.is_none() {
            options.bind = Some("127.0.0.1:0".into());
        }
        let daemon = crate::serve(options).await.expect("daemon starts");
        let base = format!("http://{}", daemon.addr());
        Self {
            daemon,
            base,
            token: spec.token,
            _tmp: tmp,
            state: spec.state,
            config,
        }
    }

    fn client(&self) -> reqwest::Client {
        reqwest::Client::new()
    }

    fn auth(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.token {
            Some(token) => request.header("authorization", format!("Bearer {token}")),
            None => request,
        }
    }

    async fn get(&self, path: &str) -> reqwest::Response {
        self.auth(self.client().get(format!("{}{path}", self.base)))
            .send()
            .await
            .unwrap()
    }

    async fn post(&self, path: &str, body: &Value) -> reqwest::Response {
        self.auth(self.client().post(format!("{}{path}", self.base)))
            .json(body)
            .send()
            .await
            .unwrap()
    }

    async fn delete(&self, path: &str) -> reqwest::Response {
        self.auth(self.client().delete(format!("{}{path}", self.base)))
            .send()
            .await
            .unwrap()
    }

    async fn shutdown(self) {
        self.daemon.shutdown().await.unwrap();
    }
}

struct ServerSpec {
    tmp: tempfile::TempDir,
    toml: String,
    state: PathBuf,
    secrets: MapSecretProvider,
    token: Option<String>,
    bind: Option<String>,
    authenticators: Vec<Arc<dyn DaemonAuthenticator>>,
}

fn write_workflow(dir: &Path, name: &str, description: &str, lua: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("manifest.yaml"),
        format!(
            "schema: lazyhand/1\nname: {name}\nversion: 0.1.0\ndescription: {description}\ninputs:\n  note:\n    type: string\n    required: false\n    description: A note\n"
        ),
    )
    .unwrap();
    std::fs::write(dir.join("workflow.lua"), lua).unwrap();
}

const RETURN_OK: &str = "function workflow.main()\n  return { ok = true }\nend\n";
const ASK: &str = "function workflow.main()\n  local reply = input.ask { prompt = \"Approve deploy?\", timeout = \"30s\" }\n  return { status = reply.status, value = reply.value }\nend\n";

fn bearer_spec(roots: &[(&str, &Path)], extra: &str) -> ServerSpec {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    let mut root_lines = String::new();
    for (id, path) in roots {
        root_lines.push_str(&format!(
            "  {{ id = \"{id}\", path = \"{}\" }},\n",
            path.display()
        ));
    }
    let toml = format!(
        r#"[approvals]
channel = "terminal"

[daemon]
bind = "127.0.0.1:0"
state_dir = "{state}"
max_concurrent_runs = 4
shutdown_drain = "2s"
event_retention_runs = 100
roots = [
{root_lines}]

[daemon.auth]
methods = ["bearer"]

[daemon.auth.bearer]
token_secret = "LAZYHAND_DAEMON_TOKEN"
{extra}
"#,
        state = state.display()
    );
    ServerSpec {
        tmp,
        toml,
        state,
        secrets: MapSecretProvider::new().with("LAZYHAND_DAEMON_TOKEN", "test-token"),
        token: Some("test-token".into()),
        bind: None,
        authenticators: Vec::new(),
    }
}

async fn wait_for<F, Fut>(mut probe: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if probe().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

async fn read_sse(response: reqwest::Response, until: impl Fn(&str) -> bool) -> String {
    let mut stream = response.bytes_stream();
    let mut body = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(remaining, stream.next()).await {
            Ok(Some(Ok(bytes))) => {
                body.push_str(&String::from_utf8_lossy(&bytes));
                if until(&body) {
                    break;
                }
            }
            _ => break,
        }
    }
    body
}

fn seq_of(body: &str, needle: &str) -> Option<u64> {
    for block in body.split("\n\n") {
        if block.contains(needle) {
            for line in block.lines() {
                if let Some(id) = line.trim().strip_prefix("id:") {
                    return id.trim().parse().ok();
                }
            }
        }
    }
    None
}

#[tokio::test]
async fn auth_scopes_and_non_loopback_bind() {
    let tmp = tempfile::tempdir().unwrap();
    let workflow = tmp.path().join("workflow");
    write_workflow(&workflow, "demo", "first", RETURN_OK);
    let mut spec = bearer_spec(&[("local", workflow.as_path())], "");
    let open_dir = tempfile::tempdir().unwrap();
    let open_state = open_dir.path().join("state");
    std::fs::create_dir_all(&open_state).unwrap();
    std::fs::write(
        open_dir.path().join("lazyhand.toml"),
        format!(
            "[daemon]\nbind = \"0.0.0.0:9\"\nstate_dir = \"{}\"\nroots = [{{ id = \"local\", path = \"{}\" }}]\n",
            open_state.display(),
            workflow.display()
        ),
    )
    .unwrap();
    let err = match crate::serve(DaemonOptions {
        config: Some(open_dir.path().join("lazyhand.toml")),
        bind: Some("0.0.0.0:9".into()),
        secrets: Arc::new(MapSecretProvider::new()),
        authenticators: Vec::new(),
    })
    .await
    {
        Ok(_) => panic!("non-loopback bind was accepted"),
        Err(err) => err,
    };
    let message = err.to_string();
    assert!(
        message.contains("refusing to bind") && message.contains("0.0.0.0:9"),
        "{message}"
    );

    spec.toml = spec.toml.replace(
        "methods = [\"bearer\"]",
        "methods = [\"bearer\", \"limited\"]",
    );
    let mut scopes = BTreeSet::new();
    scopes.insert(Scope::WorkflowsRead);
    spec.authenticators
        .push(Arc::new(HeaderTokenAuthenticator::new(
            "limited",
            "x-test-token",
            "limited-token",
            AuthPrincipal {
                id: "limited".into(),
                method: "limited".into(),
                scopes,
            },
        )));
    let server = TestServer::start(spec).await;
    let health = server.client().get(format!("{}/v1/health", server.base));
    assert_eq!(health.send().await.unwrap().status(), 200);

    let missing = server
        .client()
        .get(format!("{}/v1/workflows", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 401);

    let bad = server
        .client()
        .get(format!("{}/v1/workflows", server.base))
        .header("authorization", "Bearer wrong")
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 401);

    let listed = server.get("/v1/workflows").await;
    assert_eq!(listed.status(), 200);
    let body: Value = listed.json().await.unwrap();
    assert_eq!(body["workflows"][0]["id"], "local/demo");
    assert_eq!(body["workflows"][0]["description"], "first");
    assert_eq!(
        body["workflows"][0]["inputs"]["properties"]["note"]["type"],
        "string"
    );
    assert_eq!(body["workflows"][0]["trust"], "trusted");

    let limited = server
        .client()
        .get(format!("{}/v1/workflows", server.base))
        .header("x-test-token", "limited-token")
        .send()
        .await
        .unwrap();
    assert_eq!(limited.status(), 200);
    let denied = server
        .client()
        .post(format!("{}/v1/runs", server.base))
        .header("x-test-token", "limited-token")
        .json(&json!({"workflow": "demo", "inputs": {}}))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 403);

    let rejected = server
        .client()
        .get(format!("{}/v1/workflows", server.base))
        .header("authorization", "Bearer wrong")
        .header("x-test-token", "limited-token")
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), 401);
    assert!(
        server
            .daemon
            .approval_warning()
            .unwrap()
            .contains("terminal")
    );
    server.shutdown().await;
}

#[tokio::test]
async fn ambiguous_names_return_conflict_and_canonical_ids_run() {
    let tmp = tempfile::tempdir().unwrap();
    let left = tmp.path().join("left");
    let right = tmp.path().join("right");
    write_workflow(&left, "demo", "left", RETURN_OK);
    write_workflow(&right, "demo", "right", RETURN_OK);
    let server = TestServer::start(bearer_spec(
        &[("a", left.as_path()), ("b", right.as_path())],
        "",
    ))
    .await;
    let conflict = server
        .post("/v1/runs", &json!({"workflow": "demo", "inputs": {}}))
        .await;
    assert_eq!(conflict.status(), 409);
    let body: Value = conflict.json().await.unwrap();
    let matches = body["matches"].as_array().unwrap();
    let ids: Vec<_> = matches.iter().filter_map(Value::as_str).collect();
    assert_eq!(ids, vec!["a/demo", "b/demo"]);

    let started = server
        .post("/v1/runs", &json!({"workflow": "b/demo", "inputs": {}}))
        .await;
    assert_eq!(started.status(), 202);
    let started: Value = started.json().await.unwrap();
    let id = started["id"].as_str().unwrap();
    assert!(
        wait_for(|| {
            let server = &server;
            async move {
                server.get(&format!("/v1/runs/{id}")).await.status() == 200
                    && server
                        .get(&format!("/v1/runs/{id}"))
                        .await
                        .json::<Value>()
                        .await
                        .unwrap()["status"]
                        == "succeeded"
            }
        })
        .await
    );
    server.shutdown().await;
}

#[tokio::test]
async fn nested_workflow_run_sees_the_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(workspace.join("workflows")).unwrap();
    std::fs::write(
        workspace.join("lazyhand.toml"),
        "[workspace]\nworkflows = [\"workflows/*\"]\n",
    )
    .unwrap();
    let project = workspace.join("workflows/project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(
        project.join("manifest.yaml"),
        "schema: lazyhand/1\nname: project\nversion: 0.1.0\ngrants:\n  - action: introspect.workspace\n",
    )
    .unwrap();
    std::fs::write(
        project.join("workflow.lua"),
        "function workflow.main()\n  local ws = introspect.workspace()\n  return { count = #ws.workflows }\nend\n",
    )
    .unwrap();
    let server = TestServer::start(bearer_spec(&[("local", workspace.as_path())], "")).await;
    let started = server
        .post("/v1/runs", &json!({"workflow": "project", "inputs": {}}))
        .await;
    assert_eq!(started.status(), 202);
    let started: Value = started.json().await.unwrap();
    let id = started["id"].as_str().unwrap().to_string();
    assert!(
        wait_for(|| {
            let server = &server;
            let id = id.clone();
            async move {
                server
                    .get(&format!("/v1/runs/{id}"))
                    .await
                    .json::<Value>()
                    .await
                    .unwrap()["status"]
                    == "succeeded"
            }
        })
        .await,
        "nested workflow run did not succeed"
    );
    let finished: Value = server
        .get(&format!("/v1/runs/{id}"))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(finished["outputs"]["count"], 1);
    server.shutdown().await;
}

#[tokio::test]
async fn daemon_run_reads_workspace_and_workflow_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(workspace.join("workflows/root")).unwrap();
    std::fs::write(
        workspace.join("lazyhand.toml"),
        "[workspace]\nworkflows = [\"workflows/*\"]\n",
    )
    .unwrap();
    std::fs::write(workspace.join("README.md"), "from-workspace").unwrap();
    let workflow = workspace.join("workflows/root");
    std::fs::write(workflow.join("local.txt"), "from-workflow").unwrap();
    std::fs::write(
        workflow.join("manifest.yaml"),
        "schema: lazyhand/1\nname: root\nversion: 0.1.0\nlimits:\n  folders:\n    read: [\"./\", \"workflow://\"]\ngrants:\n  - action: fs.read\n    when: { path_within: [\"./\", \"workflow://\"] }\n",
    )
    .unwrap();
    std::fs::write(
        workflow.join("workflow.lua"),
        "function workflow.main()\n  return { workspace = fs.read(\"./README.md\"), local_file = fs.read(\"workflow://local.txt\") }\nend\n",
    )
    .unwrap();
    let server = TestServer::start(bearer_spec(&[("local", workspace.as_path())], "")).await;
    let started = server
        .post("/v1/runs", &json!({"workflow": "root", "inputs": {}}))
        .await;
    assert_eq!(started.status(), 202);
    let id = started.json::<Value>().await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        wait_for(|| {
            let server = &server;
            let id = id.clone();
            async move {
                server
                    .get(&format!("/v1/runs/{id}"))
                    .await
                    .json::<Value>()
                    .await
                    .unwrap()["status"]
                    == "succeeded"
            }
        })
        .await,
        "daemon workspace path run did not succeed"
    );
    let finished: Value = server
        .get(&format!("/v1/runs/{id}"))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(finished["outputs"]["workspace"], "from-workspace");
    assert_eq!(finished["outputs"]["local_file"], "from-workflow");
    server.shutdown().await;
}

#[tokio::test]
async fn hot_reload_picks_up_added_and_edited_workflows() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(
        workspace.join("lazyhand.toml"),
        "[workspace]\nworkflows = [\"*\"]\n",
    )
    .unwrap();
    write_workflow(&workspace.join("alpha"), "alpha", "first", RETURN_OK);
    let server = TestServer::start(bearer_spec(&[("local", workspace.as_path())], "")).await;
    let initial: Value = server.get("/v1/workflows").await.json().await.unwrap();
    assert_eq!(initial["workflows"][0]["id"], "local/alpha");

    write_workflow(&workspace.join("beta"), "beta", "added", RETURN_OK);
    assert!(
        wait_for(|| {
            let server = &server;
            async move {
                let body: Value = server.get("/v1/workflows").await.json().await.unwrap();
                body["workflows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|item| item["id"] == "local/beta")
            }
        })
        .await,
        "added workflow did not appear"
    );

    std::fs::write(
        workspace.join("alpha").join("manifest.yaml"),
        "schema: lazyhand/1\nname: alpha\nversion: 0.1.0\ndescription: second\n",
    )
    .unwrap();
    assert!(
        wait_for(|| {
            let server = &server;
            async move {
                let body: Value = server.get("/v1/workflows").await.json().await.unwrap();
                body["workflows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|item| item["id"] == "local/alpha" && item["description"] == "second")
            }
        })
        .await,
        "edited description did not reload"
    );

    let extra = tmp.path().join("extra");
    write_workflow(&extra, "extra", "runtime", RETURN_OK);
    let created = server
        .post(
            "/v1/registry/roots",
            &json!({"id": "extra", "path": extra.display().to_string(), "trust": "quarantined"}),
        )
        .await;
    assert_eq!(created.status(), 201);
    let toml = std::fs::read_to_string(&server.config).unwrap();
    assert!(!toml.contains("extra"), "{toml}");
    assert!(server.state.join("roots.json").is_file());
    let roots: Value = server.get("/v1/registry/roots").await.json().await.unwrap();
    assert!(
        roots["roots"]
            .as_array()
            .unwrap()
            .iter()
            .any(|root| root["id"] == "extra" && root["source"] == "runtime")
    );
    let blocked = server
        .post(
            "/v1/runs",
            &json!({"workflow": "extra/extra", "inputs": {}}),
        )
        .await;
    assert_eq!(blocked.status(), 403);
    let removed = server.delete("/v1/registry/roots/extra").await;
    assert_eq!(removed.status(), 204);
    let config_root = server.delete("/v1/registry/roots/local").await;
    assert_eq!(config_root.status(), 409);
    server.shutdown().await;
}

#[tokio::test]
async fn runs_replay_events_cap_concurrency_and_keep_snapshots() {
    let tmp = tempfile::tempdir().unwrap();
    let workflow = tmp.path().join("workflow");
    write_workflow(&workflow, "demo", "snap", ASK);
    let mut spec = bearer_spec(&[("local", workflow.as_path())], "");
    spec.toml = spec
        .toml
        .replace("max_concurrent_runs = 4", "max_concurrent_runs = 1");
    spec.toml = spec
        .toml
        .replace("event_retention_runs = 100", "event_retention_runs = 1");
    let server = TestServer::start(spec).await;

    let first = server
        .post(
            "/v1/runs",
            &json!({"workflow": "demo", "inputs": {"note": "one"}}),
        )
        .await;
    let first_status = first.status();
    let first_body = first.text().await.unwrap();
    assert_eq!(first_status, 202, "{first_body}");
    let first: Value = serde_json::from_str(&first_body).unwrap();
    let first_id = first["id"].as_str().unwrap().to_string();
    let snapshot = server
        .state
        .join("snapshots")
        .join(&first_id)
        .join("workflow.lua");
    let original = std::fs::read_to_string(&snapshot).unwrap();
    assert!(original.contains("Approve deploy?"));
    std::fs::write(
        workflow.join("workflow.lua"),
        "function workflow.main()\n  return { edited = true }\nend\n",
    )
    .unwrap();
    assert_eq!(std::fs::read_to_string(&snapshot).unwrap(), original);

    let second = server
        .post("/v1/runs", &json!({"workflow": "demo", "inputs": {}}))
        .await;
    assert_eq!(second.status(), 429);
    let body: Value = second.json().await.unwrap();
    assert_eq!(body["error"], "too_many_requests");

    let stream = server
        .auth(
            server
                .client()
                .get(format!("{}/v1/runs/{first_id}/events", server.base)),
        )
        .send()
        .await
        .unwrap();
    let live = read_sse(stream, |body| body.contains("interaction")).await;
    let seq = seq_of(&live, "run.started").expect(&live);
    let interaction_id = seq_of(&live, "event: interaction").expect(&live);
    assert_ne!(
        interaction_id, seq,
        "interaction and workflow frames shared an SSE id:\n{live}"
    );
    drop(live);
    assert!(
        wait_for(|| {
            let server = &server;
            async move {
                !server
                    .get("/v1/approvals")
                    .await
                    .json::<Value>()
                    .await
                    .unwrap()["approvals"]
                    .as_array()
                    .unwrap()
                    .is_empty()
            }
        })
        .await,
        "prompt disappeared when the event stream disconnected"
    );

    let replay = server
        .auth(
            server
                .client()
                .get(format!("{}/v1/runs/{first_id}/events", server.base))
                .header("last-event-id", seq.to_string()),
        )
        .send()
        .await
        .unwrap();
    let replayed = read_sse(replay, |body| {
        body.contains("interaction") || body.contains("event: interaction")
    })
    .await;
    assert!(!replayed.contains("run.started"), "{replayed}");
    assert!(
        replayed.contains("interaction"),
        "replay missed later events: {replayed}"
    );

    let pending: Value = server.get("/v1/approvals").await.json().await.unwrap();
    let request_id = pending["approvals"][0]["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    let answered = server
        .post(
            &format!("/v1/approvals/{request_id}"),
            &json!({"status": "answered", "value": "yes", "scope": "once"}),
        )
        .await;
    let answered_status = answered.status();
    let answered_body = answered.text().await.unwrap();
    assert_eq!(answered_status, 200, "{answered_body}");
    assert!(
        wait_for(|| {
            let server = &server;
            let first_id = first_id.clone();
            async move {
                let body: Value = server
                    .get(&format!("/v1/runs/{first_id}"))
                    .await
                    .json()
                    .await
                    .unwrap();
                body["status"] == "succeeded" && body["outputs"]["value"] == "yes"
            }
        })
        .await,
        "run did not finish with the remote answer"
    );

    tokio::time::sleep(Duration::from_millis(20)).await;
    let quick = tmp.path().join("quick");
    write_workflow(&quick, "quick", "quick", RETURN_OK);
    server
        .post(
            "/v1/registry/roots",
            &json!({"id": "quick", "path": quick.display().to_string()}),
        )
        .await;
    let third = server
        .post(
            "/v1/runs",
            &json!({"workflow": "quick/quick", "inputs": {}}),
        )
        .await;
    let third_status = third.status();
    let third_body = third.text().await.unwrap();
    assert_eq!(third_status, 202, "{third_body}");
    let third: Value = serde_json::from_str(&third_body).unwrap();
    let third_id = third["id"].as_str().unwrap().to_string();
    assert!(
        wait_for(|| {
            let server = &server;
            let third_id = third_id.clone();
            async move {
                server
                    .get(&format!("/v1/runs/{third_id}"))
                    .await
                    .json::<Value>()
                    .await
                    .unwrap()["status"]
                    == "succeeded"
            }
        })
        .await
    );
    let pruned = server.get(&format!("/v1/runs/{first_id}")).await;
    assert_eq!(pruned.status(), 404);
    assert!(
        !server
            .state
            .join("runs")
            .join(format!("{first_id}.json"))
            .exists()
            && !server
                .state
                .join("events")
                .join(format!("{first_id}.jsonl"))
                .exists(),
        "pruned run files should be removed"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn shutdown_interrupts_active_runs_and_startup_recovers_them() {
    let tmp = tempfile::tempdir().unwrap();
    let workflow = tmp.path().join("workflow");
    write_workflow(&workflow, "demo", "block", ASK);
    let spec = bearer_spec(&[("local", workflow.as_path())], "");
    let state = spec.state.clone();
    std::fs::create_dir_all(state.join("runs")).unwrap();
    std::fs::write(
        state.join("runs/oldrun.json"),
        r#"{"id":"oldrun","workflow":"local/demo","status":"running","inputs":{},"outputs":null,"error":null,"started_at_ms":1,"finished_at_ms":null,"snapshot_hash":""}"#,
    )
    .unwrap();
    let server = TestServer::start(spec).await;
    let recovered: Value = server.get("/v1/runs/oldrun").await.json().await.unwrap();
    assert_eq!(recovered["status"], "interrupted");
    let recovered_events =
        std::fs::read_to_string(state.join("events").join("oldrun.jsonl")).unwrap();
    assert_eq!(
        recovered_events
            .lines()
            .filter(|line| line.contains("\"event\":\"run.finished\""))
            .count(),
        1,
        "{recovered_events}"
    );
    assert!(
        recovered_events.contains("\"status\":\"interrupted\""),
        "{recovered_events}"
    );

    let started = server
        .post("/v1/runs", &json!({"workflow": "demo", "inputs": {}}))
        .await;
    assert_eq!(started.status(), 202);
    let started: Value = started.json().await.unwrap();
    let id = started["id"].as_str().unwrap().to_string();
    assert!(
        wait_for(|| {
            let server = &server;
            async move {
                !server
                    .get("/v1/approvals")
                    .await
                    .json::<Value>()
                    .await
                    .unwrap()["approvals"]
                    .as_array()
                    .unwrap()
                    .is_empty()
            }
        })
        .await
    );
    let TestServer {
        daemon,
        state,
        _tmp,
        ..
    } = server;
    daemon.shutdown().await.unwrap();
    let record: Value = serde_json::from_str(
        &std::fs::read_to_string(state.join("runs").join(format!("{id}.json"))).unwrap(),
    )
    .unwrap();
    assert_eq!(record["status"], "interrupted", "{record}");
    let events = std::fs::read_to_string(state.join("events").join(format!("{id}.jsonl"))).unwrap();
    assert!(
        events.contains("\"status\":\"unavailable\""),
        "shutdown prompt was not resolved as unavailable: {events}"
    );
    drop(_tmp);
}

#[tokio::test]
async fn http_answers_record_daemon_as_the_approval_source() {
    let tmp = tempfile::tempdir().unwrap();
    let workflow = tmp.path().join("workflow");
    write_workflow(&workflow, "demo", "source", ASK);
    let server = TestServer::start(bearer_spec(&[("local", workflow.as_path())], "")).await;
    let started = server
        .post("/v1/runs", &json!({"workflow": "demo", "inputs": {}}))
        .await;
    assert_eq!(started.status(), 202);
    let id = started.json::<Value>().await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        wait_for(|| {
            let server = &server;
            async move {
                !server
                    .get("/v1/approvals")
                    .await
                    .json::<Value>()
                    .await
                    .unwrap()["approvals"]
                    .as_array()
                    .unwrap()
                    .is_empty()
            }
        })
        .await
    );
    let pending: Value = server.get("/v1/approvals").await.json().await.unwrap();
    let request_id = pending["approvals"][0]["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    let answered = server
        .post(
            &format!("/v1/approvals/{request_id}"),
            &json!({"status": "answered", "value": "yes"}),
        )
        .await;
    assert_eq!(answered.status(), 200);
    assert!(
        wait_for(|| {
            let server = &server;
            let id = id.clone();
            async move {
                server
                    .get(&format!("/v1/runs/{id}"))
                    .await
                    .json::<Value>()
                    .await
                    .unwrap()["status"]
                    == "succeeded"
            }
        })
        .await
    );
    let events =
        std::fs::read_to_string(server.state.join("events").join(format!("{id}.jsonl"))).unwrap();
    assert!(
        events.contains("\"source\":\"daemon\""),
        "HTTP answer did not record source: {events}"
    );
    server.shutdown().await;
}

#[cfg(all(unix, feature = "telegram"))]
#[tokio::test]
async fn telegram_can_answer_a_daemon_run_without_leaking_the_bot_token() {
    use std::sync::Mutex;

    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate, matchers::method};

    const TOKEN: &str = "12345:daemon-telegram-token";

    struct Api {
        sends: Mutex<Vec<Value>>,
        updates: Mutex<Vec<Value>>,
        next_id: Mutex<i64>,
        paths: Mutex<Vec<String>>,
    }

    #[derive(Clone)]
    struct SharedApi(Arc<Api>);

    impl Respond for SharedApi {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            let path = request.url.path().to_ascii_lowercase();
            self.0.paths.lock().unwrap().push(path.clone());
            let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
            if path.ends_with("/sendmessage") {
                self.0.sends.lock().unwrap().push(body.clone());
                let chat = body.get("chat_id").and_then(Value::as_i64).unwrap_or(1);
                let text = body.get("text").and_then(Value::as_str).unwrap_or("");
                let data = body
                    .pointer("/reply_markup/inline_keyboard/0")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .find(|button| {
                        button.get("text").and_then(Value::as_str) == Some("Approve once")
                            || button.get("text").and_then(Value::as_str) == Some("Yes")
                    })
                    .and_then(|button| button.get("callback_data").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_string();
                if !data.is_empty() {
                    let mut next = self.0.next_id.lock().unwrap();
                    *next += 1;
                    let id = *next;
                    self.0.updates.lock().unwrap().push(json!({
                        "update_id": id,
                        "callback_query": {
                            "id": format!("cq-{id}"),
                            "from": {"id": chat, "is_bot": false, "first_name": "User"},
                            "message": {
                                "message_id": 70,
                                "date": 1_700_000_000,
                                "chat": {"id": chat, "type": "private", "first_name": "User"},
                                "text": text
                            },
                            "chat_instance": "1",
                            "data": data
                        }
                    }));
                }
                return ResponseTemplate::new(200).set_body_json(json!({
                    "ok": true,
                    "result": {
                        "message_id": 70,
                        "date": 1_700_000_000,
                        "chat": {"id": chat, "type": "private", "first_name": "User"},
                        "text": text
                    }
                }));
            }
            if path.ends_with("/getupdates") {
                let offset = body.get("offset").and_then(Value::as_i64).unwrap_or(0);
                let updates: Vec<Value> = self
                    .0
                    .updates
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|update| {
                        update.get("update_id").and_then(Value::as_i64).unwrap_or(0) >= offset
                    })
                    .cloned()
                    .collect();
                return ResponseTemplate::new(200)
                    .set_body_json(json!({"ok": true, "result": updates}));
            }
            if path.ends_with("/answercallbackquery") || path.ends_with("/editmessagetext") {
                return ResponseTemplate::new(200)
                    .set_body_json(json!({"ok": true, "result": true}));
            }
            ResponseTemplate::new(404)
        }
    }

    let api = SharedApi(Arc::new(Api {
        sends: Mutex::new(Vec::new()),
        updates: Mutex::new(Vec::new()),
        next_id: Mutex::new(1),
        paths: Mutex::new(Vec::new()),
    }));
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(api.clone())
        .mount(&mock)
        .await;

    let tmp = tempfile::tempdir().unwrap();
    let workflow = tmp.path().join("workflow");
    std::fs::create_dir_all(&workflow).unwrap();
    std::fs::write(workflow.join("note.txt"), "from-disk").unwrap();
    std::fs::write(
        workflow.join("manifest.yaml"),
        "schema: lazyhand/1\nname: demo\nversion: 0.1.0\nlimits:\n  folders:\n    read: [\"./\"]\napprovals:\n  rules:\n    - action: fs.read\n      effect: ask\n",
    )
    .unwrap();
    std::fs::write(
        workflow.join("workflow.lua"),
        "function workflow.main()\n  return { text = fs.read(\"note.txt\") }\nend\n",
    )
    .unwrap();
    let extra = format!(
        "\n[approvals.telegram]\nenabled = true\nbot_token_secret = \"TELEGRAM_BOT_TOKEN\"\nallowed_chat_ids = [100]\napi_base_url = \"{}\"\npoll_timeout_secs = 0\nrequest_timeout = \"2s\"\n",
        mock.uri()
    );
    let mut spec = bearer_spec(&[("local", workflow.as_path())], &extra);
    spec.secrets = spec.secrets.with("TELEGRAM_BOT_TOKEN", TOKEN);
    let server = TestServer::start(spec).await;
    assert!(server.daemon.approval_warning().is_none());

    let started = server
        .post("/v1/runs", &json!({"workflow": "demo", "inputs": {}}))
        .await;
    assert_eq!(started.status(), 202);
    let id = started.json::<Value>().await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        wait_for(|| {
            let server = &server;
            let id = id.clone();
            async move {
                server
                    .get(&format!("/v1/runs/{id}"))
                    .await
                    .json::<Value>()
                    .await
                    .unwrap()["status"]
                    == "succeeded"
            }
        })
        .await,
        "telegram did not answer the daemon prompt"
    );
    let run = server
        .get(&format!("/v1/runs/{id}"))
        .await
        .text()
        .await
        .unwrap();
    let events =
        std::fs::read_to_string(server.state.join("events").join(format!("{id}.jsonl"))).unwrap();
    assert!(
        events.contains("\"source\":\"telegram\""),
        "telegram answer did not record source: {events}"
    );
    assert!(!run.contains(TOKEN), "{run}");
    assert!(!events.contains(TOKEN), "{events}");
    let paths = api.0.paths.lock().unwrap().clone();
    assert!(
        paths.iter().any(|path| path.contains(TOKEN)),
        "mock Telegram never saw the bot token: {paths:?}"
    );
    server.shutdown().await;
}

#[cfg(all(unix, feature = "onepassword"))]
#[tokio::test]
async fn daemon_resolves_its_bearer_token_through_onepassword() {
    const TOKEN: &str = "daemon-from-onepassword";
    let tmp = tempfile::tempdir().unwrap();
    let workflow = tmp.path().join("workflow");
    write_workflow(&workflow, "demo", "secrets", RETURN_OK);
    let op_dir = tmp.path().join("op");
    std::fs::create_dir_all(&op_dir).unwrap();
    let op = op_dir.join("op");
    std::fs::write(
        &op,
        "#!/bin/sh\ndir=$(CDPATH= cd -- \"$(dirname \"$0\")\" && pwd)\nprintf '%s\\n' \"$@\" > \"$dir/argv\"\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in\n    --account) shift; [ $# -gt 0 ] && shift ;;\n    *) break ;;\n  esac\ndone\n[ \"$1\" = read ] || exit 2\ncat \"$dir/value\"\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(&op).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&op, perms).unwrap();
    std::fs::write(op_dir.join("value"), TOKEN).unwrap();

    let state = tmp.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    let config = tmp.path().join("lazyhand.toml");
    std::fs::write(
        &config,
        format!(
            "[approvals]\nchannel = \"deny\"\n\n[daemon]\nbind = \"127.0.0.1:0\"\nstate_dir = \"{}\"\nroots = [{{ id = \"local\", path = \"{}\" }}]\n\n[daemon.auth]\nmethods = [\"bearer\"]\n\n[daemon.auth.bearer]\ntoken_secret = \"LAZYHAND_DAEMON_TOKEN\"\n\n[secrets.onepassword]\nenabled = true\nvault = \"Example\"\naccount = \"example.1password.com\"\nfield = \"credential\"\nop_bin = \"{}\"\ntimeout = \"5s\"\n\n[secrets.onepassword.refs]\nLAZYHAND_DAEMON_TOKEN = \"op://Example/Daemon/credential\"\n",
            state.display(),
            workflow.display(),
            op.display()
        ),
    )
    .unwrap();
    let daemon =
        crate::serve(DaemonOptions::from_env(Some(config), Some("127.0.0.1:0".into())).unwrap())
            .await
            .expect("daemon starts with a 1Password token");
    let response = reqwest::Client::new()
        .get(format!("http://{}/v1/workflows", daemon.addr()))
        .header("authorization", format!("Bearer {TOKEN}"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let argv = std::fs::read_to_string(op_dir.join("argv")).unwrap();
    assert!(argv.contains("op://Example/Daemon/credential"), "{argv}");
    assert!(!argv.contains(TOKEN), "{argv}");
    daemon.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn cancelling_a_run_kills_shell_grandchildren() {
    let tmp = tempfile::tempdir().unwrap();
    let workflow = tmp.path().join("workflow");
    let pidfile = tmp.path().join("pids");
    let pid_literal = pidfile.display().to_string().replace('\'', "");
    std::fs::create_dir_all(&workflow).unwrap();
    std::fs::write(
        workflow.join("manifest.yaml"),
        "schema: lazyhand/1\nname: sleepers\nversion: 0.1.0\ndescription: sleep\ngrants:\n  - action: shell.run\n    when: { program: [\"sh\"] }\n",
    )
    .unwrap();
    std::fs::write(
        workflow.join("workflow.lua"),
        format!(
            "function workflow.main()\n  shell.run {{\n    program = \"sh\",\n    args = {{ \"-c\", \"sleep 30 & echo $! >> '{pid_literal}'; sleep 30 & echo $! >> '{pid_literal}'; wait\" }},\n  }}\n  return {{}}\nend\n"
        ),
    )
    .unwrap();
    let server = TestServer::start(bearer_spec(&[("local", workflow.as_path())], "")).await;
    let started = server
        .post("/v1/runs", &json!({"workflow": "sleepers", "inputs": {}}))
        .await;
    let started_status = started.status();
    let started_body = started.text().await.unwrap();
    assert_eq!(started_status, 202, "{started_body}");
    let started: Value = serde_json::from_str(&started_body).unwrap();
    let id = started["id"].as_str().unwrap().to_string();

    let pids = wait_pid_file(&pidfile).await;
    let cancelled = server
        .post(&format!("/v1/runs/{id}/cancel"), &json!({}))
        .await;
    assert_eq!(
        cancelled.status(),
        200,
        "{}",
        cancelled.text().await.unwrap()
    );
    assert_pids_dead(&pids).await;
    server.shutdown().await;
}

#[cfg(unix)]
async fn wait_pid_file(path: &std::path::Path) -> Vec<i32> {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(text) = std::fs::read_to_string(path) {
            let pids: Vec<i32> = text
                .lines()
                .filter_map(|line| line.trim().parse().ok())
                .collect();
            if pids.len() >= 2 {
                return pids;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "grandchild pids were not recorded"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(unix)]
async fn assert_pids_dead(pids: &[i32]) {
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let alive: Vec<i32> = pids
            .iter()
            .copied()
            .filter(|pid| process_alive(*pid))
            .collect();
        if alive.is_empty() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "grandchildren still running after cancel: {alive:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn recovery_writes_run_finished_once_across_restarts() {
    let tmp = tempfile::tempdir().unwrap();
    let workflow = tmp.path().join("workflow");
    write_workflow(&workflow, "demo", "recover", RETURN_OK);
    let spec = bearer_spec(&[("local", workflow.as_path())], "");
    let state = spec.state.clone();
    let config = tmp.path().join("lazyhand.toml");
    std::fs::create_dir_all(state.join("runs")).unwrap();
    std::fs::write(
        state.join("runs/oldrun.json"),
        r#"{"id":"oldrun","workflow":"local/demo","status":"running","inputs":{},"outputs":null,"error":null,"started_at_ms":1,"finished_at_ms":null,"snapshot_hash":""}"#,
    )
    .unwrap();
    std::fs::write(&config, &spec.toml).unwrap();
    for _ in 0..2 {
        let daemon = crate::serve(DaemonOptions {
            config: Some(config.clone()),
            bind: Some("127.0.0.1:0".into()),
            secrets: Arc::new(MapSecretProvider::new().with("LAZYHAND_DAEMON_TOKEN", "test-token")),
            authenticators: Vec::new(),
        })
        .await
        .expect("daemon starts");
        daemon.shutdown().await.unwrap();
    }
    let events = std::fs::read_to_string(state.join("events").join("oldrun.jsonl")).unwrap();
    let finished: Vec<&str> = events
        .lines()
        .filter(|line| line.contains("\"event\":\"run.finished\""))
        .collect();
    assert_eq!(finished.len(), 1, "{events}");
    let event: Value = serde_json::from_str(finished[0]).unwrap();
    assert_eq!(event["event"], "run.finished");
    assert_eq!(event["run_id"], "oldrun");
    assert_eq!(event["data"]["status"], "interrupted");
    drop(tmp);
}

#[tokio::test]
async fn missing_required_input_emits_one_finished_event() {
    let tmp = tempfile::tempdir().unwrap();
    let workflow = tmp.path().join("workflow");
    std::fs::create_dir_all(&workflow).unwrap();
    std::fs::write(
        workflow.join("manifest.yaml"),
        "schema: lazyhand/1\nname: demo\nversion: 0.1.0\ninputs:\n  note:\n    type: string\n    required: true\n",
    )
    .unwrap();
    std::fs::write(workflow.join("workflow.lua"), RETURN_OK).unwrap();
    let server = TestServer::start(bearer_spec(&[("local", workflow.as_path())], "")).await;
    let started = server
        .post("/v1/runs", &json!({"workflow": "demo", "inputs": {}}))
        .await;
    assert_eq!(started.status(), 202);
    let started: Value = started.json().await.unwrap();
    let id = started["id"].as_str().unwrap().to_string();
    let stream = server
        .auth(
            server
                .client()
                .get(format!("{}/v1/runs/{id}/events", server.base)),
        )
        .send()
        .await
        .unwrap();
    let live = read_sse(stream, |body| body.contains("run.finished")).await;
    assert!(live.contains("run.finished"), "{live}");
    assert!(live.contains("missing required input"), "{live}");
    assert!(
        wait_for(|| {
            let server = &server;
            let id = id.clone();
            async move {
                server
                    .get(&format!("/v1/runs/{id}"))
                    .await
                    .json::<Value>()
                    .await
                    .unwrap()["status"]
                    == "failed"
            }
        })
        .await
    );
    let events = std::fs::read_to_string(server.state.join("events").join(format!("{id}.jsonl")))
        .unwrap_or_default();
    assert_eq!(
        events
            .lines()
            .filter(|line| line.contains("\"event\":\"run.finished\""))
            .count(),
        1,
        "{events}"
    );
    let replay = server
        .auth(
            server
                .client()
                .get(format!("{}/v1/runs/{id}/events", server.base))
                .header("last-event-id", "0"),
        )
        .send()
        .await
        .unwrap();
    let replayed = read_sse(replay, |body| body.contains("run.finished")).await;
    assert!(replayed.contains("run.finished"), "{replayed}");
    assert!(replayed.contains("missing required input"), "{replayed}");
    server.shutdown().await;
}

#[tokio::test]
async fn invalid_workflow_lua_sets_load_error_until_repaired() {
    let tmp = tempfile::tempdir().unwrap();
    let broken = tmp.path().join("broken");
    let good = tmp.path().join("good");
    write_workflow(&broken, "broken", "broken", "function workflow.main(\n");
    write_workflow(&good, "good", "good", RETURN_OK);
    let server = TestServer::start(bearer_spec(
        &[("broken", broken.as_path()), ("good", good.as_path())],
        "",
    ))
    .await;
    let listed: Value = server.get("/v1/workflows").await.json().await.unwrap();
    let entries = listed["workflows"].as_array().unwrap();
    let broken_entry = entries
        .iter()
        .find(|entry| entry["id"] == "broken/broken")
        .unwrap();
    let good_entry = entries
        .iter()
        .find(|entry| entry["id"] == "good/good")
        .unwrap();
    assert!(
        broken_entry["load_error"]
            .as_str()
            .is_some_and(|error| !error.is_empty()),
        "{broken_entry}"
    );
    assert!(good_entry.get("load_error").is_none(), "{good_entry}");

    std::fs::write(broken.join("workflow.lua"), RETURN_OK).unwrap();
    assert!(
        wait_for(|| {
            let server = &server;
            async move {
                let listed: Value = server.get("/v1/workflows").await.json().await.unwrap();
                listed["workflows"].as_array().unwrap().iter().any(|entry| {
                    entry["id"] == "broken/broken" && entry.get("load_error").is_none()
                })
            }
        })
        .await,
        "repaired workflow.lua did not clear load_error"
    );
    let listed: Value = server.get("/v1/workflows").await.json().await.unwrap();
    assert!(
        listed["workflows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == "good/good" && entry.get("load_error").is_none())
    );
    server.shutdown().await;
}

#[tokio::test]
async fn cancelling_an_unknown_run_says_the_run_was_not_found() {
    let tmp = tempfile::tempdir().unwrap();
    let workflow = tmp.path().join("workflow");
    write_workflow(&workflow, "demo", "demo", RETURN_OK);
    let server = TestServer::start(bearer_spec(&[("local", workflow.as_path())], "")).await;
    let cancelled = server.post("/v1/runs/missing-run/cancel", &json!({})).await;
    assert_eq!(cancelled.status(), 404);
    let body: Value = cancelled.json().await.unwrap();
    let message = body["message"].as_str().unwrap_or_default();
    assert!(message.contains("run"), "{body}");
    assert!(!message.contains("workflow"), "{body}");
    let missing = server.get("/v1/runs/missing-run").await;
    assert_eq!(missing.status(), 404);
    let missing_body: Value = missing.json().await.unwrap();
    assert!(
        missing_body["message"]
            .as_str()
            .is_some_and(|text| text.contains("run")),
        "{missing_body}"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn workflow_graph_serves_nested_ids_and_refuses_bad_ones() {
    let tmp = tempfile::tempdir().unwrap();
    let workflow = tmp.path().join("workflow");
    let broken = tmp.path().join("broken");
    write_workflow(&workflow, "demo", "graph", RETURN_OK);
    write_workflow(&broken, "broken", "broken", "function workflow.main(\n");
    let server = TestServer::start(bearer_spec(
        &[("local", workflow.as_path()), ("bad", broken.as_path())],
        "",
    ))
    .await;
    let listed = server.get("/v1/workflows").await;
    assert_eq!(listed.status(), 200);

    let graph = server.get("/v1/workflows/local/demo/graph").await;
    assert_eq!(graph.status(), 200);
    let body: Value = graph.json().await.unwrap();
    assert_eq!(body["workflow"], "demo");
    assert!(
        body["nodes"]
            .as_array()
            .is_some_and(|nodes| !nodes.is_empty())
    );

    let missing = server.get("/v1/workflows/local/missing/graph").await;
    assert_eq!(missing.status(), 404);
    let missing_body: Value = missing.json().await.unwrap();
    assert_eq!(missing_body["message"], "workflow was not found");

    let refused = server.get("/v1/workflows/bad/broken/graph").await;
    assert_eq!(refused.status(), 403);
    let refused_body: Value = refused.json().await.unwrap();
    assert!(
        refused_body["message"]
            .as_str()
            .is_some_and(|text| text.contains("quarantined")),
        "{refused_body}"
    );

    let unauth = server
        .client()
        .get(format!("{}/v1/workflows/local/demo/graph", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), 401);
    server.shutdown().await;
}

#[tokio::test]
async fn catalog_inputs_include_defaults_and_hide_sensitive_defaults() {
    let tmp = tempfile::tempdir().unwrap();
    let workflow = tmp.path().join("workflow");
    std::fs::create_dir_all(&workflow).unwrap();
    std::fs::write(
        workflow.join("manifest.yaml"),
        "schema: lazyhand/1\nname: demo\nversion: 0.1.0\ninputs:\n  zeta:\n    type: string\n    default: visible-default\n  alpha:\n    type: string\n    sensitive: true\n    default: hidden-secret-default\n",
    )
    .unwrap();
    std::fs::write(workflow.join("workflow.lua"), RETURN_OK).unwrap();
    let server = TestServer::start(bearer_spec(&[("local", workflow.as_path())], "")).await;
    let listed = server.get("/v1/workflows").await;
    assert_eq!(listed.status(), 200);
    let text = listed.text().await.unwrap();
    assert!(
        !text.contains("hidden-secret-default"),
        "sensitive default leaked: {text}"
    );
    let body: Value = serde_json::from_str(&text).unwrap();
    let inputs = &body["workflows"][0]["inputs"]["properties"];
    assert_eq!(inputs["zeta"]["default"], "visible-default");
    assert_eq!(inputs["alpha"]["sensitive"], true);
    assert_eq!(inputs["alpha"]["has_default"], true);
    assert!(inputs["alpha"].get("default").is_none(), "{inputs}");
    let keys: Vec<_> = inputs.as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys, ["zeta", "alpha"]);
    server.shutdown().await;
}

#[tokio::test]
async fn empty_catalog_starts_and_runtime_root_survives_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    let empty_ws = tmp.path().join("empty-ws");
    std::fs::create_dir_all(&empty_ws).unwrap();
    std::fs::write(
        empty_ws.join("lazyhand.toml"),
        "[workspace]\nworkflows = [\"*\"]\n",
    )
    .unwrap();
    let config = tmp.path().join("lazyhand.toml");
    std::fs::write(
        &config,
        format!(
            "[daemon]\nbind = \"127.0.0.1:0\"\nstate_dir = \"{}\"\nroots = []\n\n[daemon.auth]\nmethods = [\"bearer\"]\n\n[daemon.auth.bearer]\ntoken_secret = \"LAZYHAND_DAEMON_TOKEN\"\n",
            state.display()
        ),
    )
    .unwrap();
    let secrets = || MapSecretProvider::new().with("LAZYHAND_DAEMON_TOKEN", "test-token");
    let start = |config: PathBuf| {
        let secrets = secrets();
        async move {
            crate::serve(DaemonOptions {
                config: Some(config),
                bind: Some("127.0.0.1:0".into()),
                secrets: Arc::new(secrets),
                authenticators: Vec::new(),
            })
            .await
        }
    };

    let daemon = start(config.clone()).await.expect("empty roots start");
    let base = format!("http://{}", daemon.addr());
    let client = reqwest::Client::new();
    let listed: Value = client
        .get(format!("{base}/v1/workflows"))
        .header("authorization", "Bearer test-token")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["workflows"].as_array().unwrap().len(), 0, "{listed}");
    let roots: Value = client
        .get(format!("{base}/v1/registry/roots"))
        .header("authorization", "Bearer test-token")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(roots["roots"].as_array().unwrap().len(), 0, "{roots}");

    let workflow = tmp.path().join("added");
    write_workflow(&workflow, "demo", "added", RETURN_OK);
    let created = client
        .post(format!("{base}/v1/registry/roots"))
        .header("authorization", "Bearer test-token")
        .json(&json!({"id": "added", "path": workflow.display().to_string()}))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), 201);
    daemon.shutdown().await.unwrap();

    let daemon = start(config.clone()).await.expect("restart");
    let base = format!("http://{}", daemon.addr());
    let listed: Value = client
        .get(format!("{base}/v1/workflows"))
        .header("authorization", "Bearer test-token")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        listed["workflows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == "added/demo"),
        "{listed}"
    );
    daemon.shutdown().await.unwrap();

    let workspace_state = tmp.path().join("ws-state");
    std::fs::create_dir_all(&workspace_state).unwrap();
    std::fs::write(
        empty_ws.join("lazyhand.toml"),
        format!(
            "[workspace]\nworkflows = [\"*\"]\n\n[daemon]\nbind = \"127.0.0.1:0\"\nstate_dir = \"{}\"\n\n[daemon.auth]\nmethods = [\"bearer\"]\n\n[daemon.auth.bearer]\ntoken_secret = \"LAZYHAND_DAEMON_TOKEN\"\n",
            workspace_state.display()
        ),
    )
    .unwrap();
    let daemon = start(empty_ws.join("lazyhand.toml"))
        .await
        .expect("empty workspace starts");
    let listed: Value = client
        .get(format!("http://{}/v1/workflows", daemon.addr()))
        .header("authorization", "Bearer test-token")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["workflows"].as_array().unwrap().len(), 0, "{listed}");
    daemon.shutdown().await.unwrap();

    let missing = crate::serve(DaemonOptions {
        config: Some(tmp.path().join("missing.toml")),
        bind: Some("127.0.0.1:0".into()),
        secrets: Arc::new(secrets()),
        authenticators: Vec::new(),
    })
    .await;
    let missing = match missing {
        Ok(_) => panic!("missing config was accepted"),
        Err(err) => err.to_string(),
    };
    assert!(missing.contains("does not exist"), "{missing}");

    let invalid = tmp.path().join("invalid.toml");
    std::fs::write(&invalid, "[daemon\n").unwrap();
    let invalid_err = match crate::serve(DaemonOptions {
        config: Some(invalid),
        bind: Some("127.0.0.1:0".into()),
        secrets: Arc::new(secrets()),
        authenticators: Vec::new(),
    })
    .await
    {
        Ok(_) => panic!("invalid config was accepted"),
        Err(err) => err.to_string(),
    };
    assert!(
        invalid_err.contains("invalid TOML") || invalid_err.contains("failed to read"),
        "{invalid_err}"
    );

    let open = tmp.path().join("open.toml");
    std::fs::write(
        &open,
        format!(
            "[daemon]\nbind = \"0.0.0.0:9\"\nstate_dir = \"{}\"\nroots = []\n",
            state.display()
        ),
    )
    .unwrap();
    let bind_err = match crate::serve(DaemonOptions {
        config: Some(open),
        bind: Some("0.0.0.0:9".into()),
        secrets: Arc::new(MapSecretProvider::new()),
        authenticators: Vec::new(),
    })
    .await
    {
        Ok(_) => panic!("non-loopback bind was accepted"),
        Err(err) => err.to_string(),
    };
    assert!(bind_err.contains("refusing to bind"), "{bind_err}");
}

#[tokio::test]
async fn lua_failure_finished_event_matches_run_record() {
    let tmp = tempfile::tempdir().unwrap();
    let workflow = tmp.path().join("workflow");
    write_workflow(
        &workflow,
        "demo",
        "lua-fail",
        "function workflow.main()\n  error(\"lua-boom\")\nend\n",
    );
    let server = TestServer::start(bearer_spec(&[("local", workflow.as_path())], "")).await;
    let started = server
        .post("/v1/runs", &json!({"workflow": "demo", "inputs": {}}))
        .await;
    assert_eq!(started.status(), 202);
    let started: Value = started.json().await.unwrap();
    let id = started["id"].as_str().unwrap().to_string();
    let stream = server
        .auth(
            server
                .client()
                .get(format!("{}/v1/runs/{id}/events", server.base)),
        )
        .send()
        .await
        .unwrap();
    let live = read_sse(stream, |body| body.contains("run.finished")).await;
    assert!(live.contains("run.finished"), "{live}");
    assert!(live.contains("\"status\":\"error\""), "{live}");
    assert!(live.contains("lua-boom"), "{live}");
    assert!(
        wait_for(|| {
            let server = &server;
            let id = id.clone();
            async move {
                let body: Value = server
                    .get(&format!("/v1/runs/{id}"))
                    .await
                    .json()
                    .await
                    .unwrap();
                body["status"] == "failed"
                    && body["error"]
                        .as_str()
                        .is_some_and(|error| error.contains("lua-boom"))
            }
        })
        .await
    );
    let events =
        std::fs::read_to_string(server.state.join("events").join(format!("{id}.jsonl"))).unwrap();
    let finished: Vec<Value> = events
        .lines()
        .filter(|line| line.contains("\"event\":\"run.finished\""))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(finished.len(), 1, "{events}");
    assert_eq!(finished[0]["data"]["status"], "error");
    assert!(
        finished[0]["data"]["error"]
            .as_str()
            .is_some_and(|error| error.contains("lua-boom")),
        "{finished:?}"
    );
    let replay = server
        .auth(
            server
                .client()
                .get(format!("{}/v1/runs/{id}/events", server.base))
                .header("last-event-id", "0"),
        )
        .send()
        .await
        .unwrap();
    let replayed = read_sse(replay, |body| body.contains("run.finished")).await;
    assert!(replayed.contains("\"status\":\"error\""), "{replayed}");
    assert!(replayed.contains("lua-boom"), "{replayed}");
    server.shutdown().await;
}

#[tokio::test]
async fn sensitive_inputs_are_masked_in_run_records() {
    let tmp = tempfile::tempdir().unwrap();
    let workflow = tmp.path().join("workflow");
    std::fs::create_dir_all(&workflow).unwrap();
    std::fs::write(
        workflow.join("manifest.yaml"),
        "schema: lazyhand/1\nname: demo\nversion: 0.1.0\ninputs:\n  note:\n    type: string\n    required: true\n  token:\n    type: string\n    required: true\n    sensitive: true\n",
    )
    .unwrap();
    std::fs::write(workflow.join("workflow.lua"), RETURN_OK).unwrap();
    let server = TestServer::start(bearer_spec(&[("local", workflow.as_path())], "")).await;
    let started = server
        .post(
            "/v1/runs",
            &json!({"workflow": "demo", "inputs": {"note": "visible", "token": "super-secret-token"}}),
        )
        .await;
    assert_eq!(started.status(), 202);
    let started: Value = started.json().await.unwrap();
    let id = started["id"].as_str().unwrap().to_string();
    assert_eq!(started["inputs"]["note"], "visible");
    assert_eq!(started["inputs"]["token"], "[sensitive]");
    assert!(
        wait_for(|| {
            let server = &server;
            let id = id.clone();
            async move {
                server
                    .get(&format!("/v1/runs/{id}"))
                    .await
                    .json::<Value>()
                    .await
                    .unwrap()["status"]
                    == "succeeded"
            }
        })
        .await
    );
    let record: Value = server
        .get(&format!("/v1/runs/{id}"))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(record["inputs"]["token"], "[sensitive]");
    let listed: Value = server.get("/v1/runs").await.json().await.unwrap();
    let listed_text = listed.to_string();
    assert!(!listed_text.contains("super-secret-token"), "{listed_text}");
    let disk =
        std::fs::read_to_string(server.state.join("runs").join(format!("{id}.json"))).unwrap();
    assert!(!disk.contains("super-secret-token"), "{disk}");
    assert!(disk.contains("[sensitive]"), "{disk}");
    let events =
        std::fs::read_to_string(server.state.join("events").join(format!("{id}.jsonl"))).unwrap();
    assert!(!events.contains("super-secret-token"), "{events}");
    assert!(events.contains("[sensitive]"), "{events}");
    server.shutdown().await;
}

#[tokio::test]
async fn daemon_run_loads_workflow_workspace_providers() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    let workflow = workspace.join("workflows").join("demo");
    std::fs::create_dir_all(workflow.join("prompts")).unwrap();
    std::fs::write(
        workspace.join("lazyhand.toml"),
        "[workspace]\nworkflows = [\"workflows/*\"]\n\n[providers.workspace_only]\nkind = \"mock\"\n",
    )
    .unwrap();
    std::fs::write(
        workflow.join("manifest.yaml"),
        "schema: lazyhand/1\nname: demo\nversion: 0.1.0\nproviders:\n  default: workspace_only\n  allow: [workspace_only]\ngrants:\n  - action: judge.call\n    when: { provider: [\"workspace_only\"] }\n",
    )
    .unwrap();
    std::fs::write(
        workflow.join("prompts/p1.md"),
        "---\nname: p1\ninputs:\n  text: { type: string }\nquestions:\n  ok: { type: noul, instructions: ok? }\n---\n{{ text }}\n",
    )
    .unwrap();
    std::fs::write(
        workflow.join("workflow.lua"),
        "function workflow.main()\n  local v = judge { prompt = \"p1\", inputs = { text = \"hi\" } }\n  return { ok = v.ok.value }\nend\n",
    )
    .unwrap();
    let server = TestServer::start(bearer_spec(&[("local", workspace.as_path())], "")).await;
    let started = server
        .post("/v1/runs", &json!({"workflow": "demo", "inputs": {}}))
        .await;
    assert_eq!(started.status(), 202);
    let started: Value = started.json().await.unwrap();
    let id = started["id"].as_str().unwrap().to_string();
    assert!(
        wait_for(|| {
            let server = &server;
            let id = id.clone();
            async move {
                server
                    .get(&format!("/v1/runs/{id}"))
                    .await
                    .json::<Value>()
                    .await
                    .unwrap()["status"]
                    != "running"
            }
        })
        .await
    );
    let record: Value = server
        .get(&format!("/v1/runs/{id}"))
        .await
        .json()
        .await
        .unwrap();
    let error = record["error"].as_str().unwrap_or("");
    assert!(
        !error.contains("unknown provider alias"),
        "workspace provider was not loaded: {record}"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn daemon_reports_invalid_secrets_toml() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("lazyhand.toml");
    std::fs::write(
        &config,
        "[daemon]\nbind = \"127.0.0.1:0\"\nroots = []\n\n[secrets]\nnope = true\n",
    )
    .unwrap();
    let err = match DaemonOptions::from_env(Some(config), Some("127.0.0.1:0".into())) {
        Ok(_) => panic!("invalid secrets must fail"),
        Err(err) => err.to_string(),
    };
    assert!(
        err.contains("invalid TOML") || err.contains("unknown field") || err.contains("nope"),
        "{err}"
    );
}

#[tokio::test]
async fn finished_event_uses_typed_status_and_input_schema() {
    let tmp = tempfile::tempdir().unwrap();
    let workflow = tmp.path().join("workflow");
    std::fs::create_dir_all(&workflow).unwrap();
    std::fs::write(
        workflow.join("manifest.yaml"),
        "schema: lazyhand/1\nname: demo\nversion: 0.1.0\ninputs:\n  note:\n    type: string\n    required: true\n  token:\n    type: string\n    sensitive: true\n",
    )
    .unwrap();
    std::fs::write(workflow.join("workflow.lua"), RETURN_OK).unwrap();
    let server = TestServer::start(bearer_spec(&[("local", workflow.as_path())], "")).await;
    let listed: Value = server.get("/v1/workflows").await.json().await.unwrap();
    let schema: lazyhand_format::InputSchema =
        serde_json::from_value(listed["workflows"][0]["inputs"].clone()).unwrap();
    assert_eq!(
        schema.property("note").unwrap().declared_type(),
        lazyhand_format::ParamType::String
    );
    assert!(schema.property("token").unwrap().sensitive);
    let started = server
        .post(
            "/v1/runs",
            &json!({"workflow": "demo", "inputs": {"note": "42", "token": "secret-token"}}),
        )
        .await;
    assert_eq!(started.status(), 202);
    let started: Value = started.json().await.unwrap();
    assert_eq!(started["inputs"]["token"], "[sensitive]");
    let id = started["id"].as_str().unwrap().to_string();
    let stream = server
        .auth(
            server
                .client()
                .get(format!("{}/v1/runs/{id}/events", server.base)),
        )
        .send()
        .await
        .unwrap();
    let live = read_sse(stream, |body| body.contains("run.finished")).await;
    assert!(live.contains("\"status\":\"ok\""), "{live}");
    assert!(
        wait_for(|| {
            let server = &server;
            let id = id.clone();
            async move {
                server
                    .get(&format!("/v1/runs/{id}"))
                    .await
                    .json::<Value>()
                    .await
                    .unwrap()["status"]
                    == "succeeded"
            }
        })
        .await
    );
    server.shutdown().await;
}

#[cfg(unix)]
fn process_alive(pid: i32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}
