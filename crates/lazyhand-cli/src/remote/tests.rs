use std::time::Duration;

use lazyhand_secrets::{MapSecretProvider, Secret};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::{DaemonEvent, FollowItem, RemoteClient, resolve_daemon_token};

#[tokio::test]
async fn token_resolution_prefers_explicit_then_config_then_default() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("lazyhand.toml");
    std::fs::write(
        &path,
        "[daemon.auth.bearer]\ntoken_secret = \"FROM_CONFIG\"\n",
    )
    .unwrap();
    let secrets = MapSecretProvider::new()
        .with("EXPLICIT", "explicit-token")
        .with("FROM_CONFIG", "config-token")
        .with("LAZYHAND_DAEMON_TOKEN", "default-token");

    let explicit = resolve_daemon_token(&secrets, Some("EXPLICIT"), Some(&path))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(explicit.expose(), "explicit-token");
    assert!(!format!("{explicit:?}").contains("explicit-token"));

    let configured = resolve_daemon_token(&secrets, None, Some(&path))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(configured.expose(), "config-token");

    let fallback_only = MapSecretProvider::new().with("LAZYHAND_DAEMON_TOKEN", "default-token");
    let fallback = resolve_daemon_token(&fallback_only, None, Some(&path))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fallback.expose(), "default-token");

    let missing = resolve_daemon_token(&MapSecretProvider::new(), Some("MISSING"), None)
        .await
        .unwrap_err();
    assert!(missing.to_string().contains("MISSING"), "{missing}");
    let raw = "sk-live-raw-token-value";
    let leaked = resolve_daemon_token(&MapSecretProvider::new(), Some(raw), None)
        .await
        .unwrap_err()
        .to_string();
    assert!(!leaked.contains(raw), "{leaked}");
    assert!(leaked.contains("not the raw token"), "{leaked}");
    assert!(
        resolve_daemon_token(&MapSecretProvider::new(), None, Some(&path))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn daemon_errors_do_not_include_the_token() {
    let token = "super-secret-token-value";
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let _ = read_headers(&mut socket).await;
        let body = r#"{"error":"unauthorized","message":"invalid bearer token"}"#;
        let response = format!(
            "HTTP/1.1 401 Unauthorized\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(response.as_bytes()).await;
    });
    let client = RemoteClient::new(&format!("http://{addr}"), Some(Secret::new(token))).unwrap();
    let err = client.workflows().await.unwrap_err().to_string();
    assert!(!err.contains(token), "{err}");
    assert!(!format!("{client:?}").contains(token));
}

#[tokio::test]
async fn event_follow_reconnects_with_last_event_id() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let mut streams = 0;
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let headers = read_headers(&mut socket).await;
            let (content_type, body) = if headers.contains("GET /v1/runs/run")
                && !headers.contains("/events")
            {
                (
                        "application/json",
                        r#"{"id":"run","workflow":"local/demo","status":"running","inputs":{},"outputs":null,"error":null,"started_at_ms":1,"finished_at_ms":null,"snapshot_hash":""}"#.to_string(),
                    )
            } else {
                streams += 1;
                let body = if headers.to_ascii_lowercase().contains("last-event-id: 1") {
                    workflow_frame(2, "run.finished", Some("succeeded"))
                } else {
                    workflow_frame(1, "run.started", None)
                };
                ("text/event-stream", body)
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            if streams >= 2 {
                return;
            }
        }
    });

    let client = RemoteClient::new(&format!("http://{addr}"), None).unwrap();
    let mut follow = client.follow("run", tokio_util::sync::CancellationToken::new());
    let events = collect_until(&mut follow, DaemonEvent::is_root_finished).await;
    let seqs: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            DaemonEvent::Workflow {
                event: workflow, ..
            } => Some(workflow.seq),
            _ => None,
        })
        .collect();
    assert_eq!(seqs, vec![1, 2], "{events:?}");
    assert_eq!(
        events.last().and_then(DaemonEvent::finish_status),
        Some(lazyhand_telemetry::RunFinishedStatus::Ok)
    );
}

#[tokio::test]
async fn event_follow_stops_when_the_run_record_is_finished() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let headers = read_headers(&mut socket).await;
            let (content_type, body) = if headers.contains("GET /v1/runs/run")
                && !headers.contains("/events")
            {
                (
                        "application/json",
                        r#"{"id":"run","workflow":"local/demo","status":"failed","inputs":{},"outputs":null,"error":"missing required input `note`","started_at_ms":1,"finished_at_ms":2,"snapshot_hash":""}"#.to_string(),
                    )
            } else {
                ("text/event-stream", workflow_frame(1, "run.started", None))
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
        }
    });

    let client = RemoteClient::new(&format!("http://{addr}"), None).unwrap();
    let mut follow = client.follow("run", tokio_util::sync::CancellationToken::new());
    let ended = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if follow.next().await.unwrap().is_none() {
                return;
            }
        }
    })
    .await;
    assert!(
        ended.is_ok(),
        "follow kept reconnecting after the run was already finished"
    );
}

#[tokio::test]
async fn cli_follow_stops_after_a_bounded_outage() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let Ok((mut socket, _)) = listener.accept().await else {
            return;
        };
        let _ = read_headers(&mut socket).await;
        let body = workflow_frame(1, "run.started", None);
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(response.as_bytes()).await;
        drop(listener);
    });

    let client = RemoteClient::new(&format!("http://{addr}"), None).unwrap();
    let mut follow = client
        .follow("run-outage", tokio_util::sync::CancellationToken::new())
        .with_outage_limit(Duration::from_millis(250));
    let started = tokio::time::Instant::now();
    let err = loop {
        match follow.next().await {
            Ok(Some(_)) => {}
            Ok(None) => panic!("bounded follow ended without an outage error"),
            Err(err) => break err,
        }
        if started.elapsed() > Duration::from_secs(3) {
            panic!("bounded follow kept retrying");
        }
    };
    let text = format!("{err:#}");
    assert!(text.contains("run-outage"), "{text}");
    assert!(text.contains("lazyhand remote logs run-outage"), "{text}");
}

fn workflow_frame(seq: u64, event: &str, status: Option<&str>) -> String {
    let data = match status {
        Some(status) => format!(r#"{{"status":"{status}"}}"#),
        None => "{}".into(),
    };
    format!(
        "id: {seq}\ndata: {{\"v\":1,\"seq\":{seq},\"ts_ms\":{seq},\"trace_id\":\"t\",\"run_id\":\"r\",\"span_id\":\"s{seq}\",\"parent_span_id\":null,\"event\":\"{event}\",\"data\":{data}}}\n\n"
    )
}

async fn read_headers(socket: &mut tokio::net::TcpStream) -> String {
    let mut received = Vec::new();
    let mut buf = [0u8; 1024];
    while !received.windows(4).any(|window| window == b"\r\n\r\n") {
        let n = socket.read(&mut buf).await.unwrap();
        assert!(n > 0, "client closed before sending headers");
        received.extend_from_slice(&buf[..n]);
    }
    String::from_utf8_lossy(&received).into_owned()
}

async fn collect_until(
    follow: &mut super::EventFollow,
    done: impl Fn(&DaemonEvent) -> bool,
) -> Vec<DaemonEvent> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut events = Vec::new();
    while tokio::time::Instant::now() < deadline {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let item = tokio::time::timeout(left, follow.next())
            .await
            .expect("event stream timed out")
            .expect("event stream failed")
            .expect("event stream ended");
        if let FollowItem::Event(event) = item {
            let finished = done(&event);
            events.push(*event);
            if finished {
                return events;
            }
        }
    }
    panic!("timed out waiting for events: {events:?}");
}

#[cfg(feature = "daemon")]
mod daemon_api {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use indexmap::IndexMap;
    use lazyhand_daemon::DaemonOptions;
    use lazyhand_policy::{ApprovalOutcome, ApprovalScope, InputStatus, InteractionResponse};
    use lazyhand_secrets::{MapSecretProvider, Secret};
    use lazyhand_telemetry::EventKind;
    use serde_json::{Value, json};

    use super::super::{DaemonEvent, EventFollow, FollowItem, RemoteClient, response_body};

    const ASK: &str = "function workflow.main()\n  local reply = input.ask { prompt = \"Approve deploy?\", timeout = \"30s\" }\n  return { status = reply.status, value = reply.value }\nend\n";
    const PERMIT: &str = "function workflow.main()\n  local access = permissions.request { action = \"fs.read\", path = \".\", reason = \"inspect\" }\n  return { status = access.status }\nend\n";
    const QUICK: &str = "function workflow.main()\n  return { ok = true }\nend\n";

    struct Server {
        daemon: lazyhand_daemon::RunningDaemon,
        client: RemoteClient,
        tmp: tempfile::TempDir,
    }

    impl Server {
        async fn start() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().join("root");
            write_workflow(&root.join("ask"), "ask", ASK, "");
            write_workflow(
                &root.join("permit"),
                "permit",
                PERMIT,
                "approvals:\n  rules:\n    - action: fs.read\n      effect: ask\n",
            );
            write_workflow(&root.join("quick"), "quick", QUICK, "");
            let state = tmp.path().join("state");
            std::fs::create_dir_all(&state).unwrap();
            let config = tmp.path().join("lazyhand.toml");
            std::fs::write(
                &config,
                format!(
                    r#"[daemon]
bind = "127.0.0.1:0"
state_dir = "{state}"
max_concurrent_runs = 4
shutdown_drain = "2s"
event_retention_runs = 100
roots = [
  {{ id = "local", path = "{root}" }},
]

[daemon.auth]
methods = ["bearer"]

[daemon.auth.bearer]
token_secret = "LAZYHAND_DAEMON_TOKEN"
"#,
                    state = state.display(),
                    root = root.display(),
                ),
            )
            .unwrap();
            let daemon = lazyhand_daemon::serve(DaemonOptions {
                config: Some(config),
                bind: Some("127.0.0.1:0".into()),
                secrets: Arc::new(
                    MapSecretProvider::new().with("LAZYHAND_DAEMON_TOKEN", "test-token"),
                ),
                authenticators: Vec::new(),
            })
            .await
            .expect("daemon starts");
            let client = RemoteClient::new(
                &format!("http://{}", daemon.addr()),
                Some(Secret::new("test-token")),
            )
            .unwrap();
            Self {
                daemon,
                client,
                tmp,
            }
        }

        async fn shutdown(self) {
            self.daemon.shutdown().await.unwrap();
        }
    }

    fn write_workflow(dir: &Path, name: &str, lua: &str, extra: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            format!(
                "schema: lazyhand/1\nname: {name}\nversion: 0.1.0\ndescription: {name}\ninputs:\n  note:\n    type: string\n    required: false\n{extra}"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("workflow.lua"), lua).unwrap();
    }

    async fn wait_for<F, Fut>(mut probe: F) -> bool
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        while tokio::time::Instant::now() < deadline {
            if probe().await {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        false
    }

    async fn next_matching(
        follow: &mut EventFollow,
        pred: impl Fn(&DaemonEvent) -> bool,
    ) -> Vec<DaemonEvent> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        let mut seen = Vec::new();
        while tokio::time::Instant::now() < deadline {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let item = tokio::time::timeout(left, follow.next())
                .await
                .expect("timed out")
                .expect("stream error")
                .expect("stream ended");
            if let FollowItem::Event(event) = item {
                let matched = pred(&event);
                seen.push(*event);
                if matched {
                    return seen;
                }
            }
        }
        panic!("timed out, saw {seen:?}");
    }

    #[tokio::test]
    async fn remote_client_runs_reconnects_approves_cancels_and_edits_roots() {
        let server = Server::start().await;
        let client = &server.client;
        let workflows = client.workflows().await.unwrap();
        let ids: Vec<_> = workflows
            .iter()
            .map(|workflow| workflow.id.as_str())
            .collect();
        assert!(ids.contains(&"local/ask"), "{ids:?}");
        let schema = client.workflow_inputs("local/quick").await.unwrap();
        let coerced = schema
            .parse_cli_inputs(&["note=42".into(), r#"{"note":"json"}"#.into()])
            .unwrap();
        assert_eq!(coerced["note"], json!("json"));
        let text = schema.parse_cli_inputs(&["note=42".into()]).unwrap();
        assert_eq!(text["note"], json!("42"));
        assert!(ids.contains(&"local/permit"), "{ids:?}");
        assert!(ids.contains(&"local/quick"), "{ids:?}");

        let quick = client.start("quick", Default::default()).await.unwrap();
        let mut follow = client.follow(&quick.id, tokio_util::sync::CancellationToken::new());
        let finished = next_matching(&mut follow, DaemonEvent::is_root_finished).await;
        assert_eq!(
            finished.last().and_then(DaemonEvent::finish_status),
            Some(lazyhand_telemetry::RunFinishedStatus::Ok),
            "{finished:?}"
        );
        drop(follow);

        let mut inputs = IndexMap::new();
        inputs.insert("note".to_string(), json!("one"));
        let asked = client.start("ask", inputs).await.unwrap();
        let mut live = client.follow(&asked.id, tokio_util::sync::CancellationToken::new());
        let started = next_matching(&mut live, |event| {
            matches!(event, DaemonEvent::Interaction { .. })
        })
        .await;
        let cursor = started
            .iter()
            .find_map(|event| match event {
                DaemonEvent::Workflow { sse_id, event }
                    if event.event == EventKind::RunStarted && event.parent_span_id.is_none() =>
                {
                    Some(*sse_id)
                }
                _ => None,
            })
            .expect("run.started sse id");
        drop(live);

        let mut resumed = client.follow_from(
            &asked.id,
            Some(cursor),
            tokio_util::sync::CancellationToken::new(),
        );
        let replayed = next_matching(&mut resumed, |event| {
            matches!(event, DaemonEvent::Interaction { .. })
        })
        .await;
        assert!(
            replayed
                .iter()
                .all(|event| event.sse_id().is_none_or(|id| id > cursor)),
            "replay included events at or before {cursor}: {replayed:?}"
        );
        let request_id = replayed
            .iter()
            .find_map(|event| match event {
                DaemonEvent::Interaction { data, .. } => data
                    .get("request_id")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                _ => None,
            })
            .expect("interaction event");
        drop(resumed);
        client
            .answer(
                &request_id,
                &response_body(&InteractionResponse::UserInput {
                    status: InputStatus::Answered,
                    value: json!("yes"),
                    source: None,
                }),
            )
            .await
            .unwrap();
        assert!(
            wait_for(|| async {
                let run = client.run(&asked.id).await.unwrap();
                run.status == "succeeded"
                    && run
                        .outputs
                        .as_ref()
                        .is_some_and(|out| out["value"] == "yes")
            })
            .await,
            "input.ask answer did not finish the run"
        );

        let permit = client.start("permit", Default::default()).await.unwrap();
        assert!(
            wait_for(|| async {
                client
                    .approvals()
                    .await
                    .unwrap()
                    .iter()
                    .any(|request| request.run_id == permit.id)
            })
            .await,
            "permissions.request did not reach the daemon"
        );
        let approval = client
            .approvals()
            .await
            .unwrap()
            .into_iter()
            .find(|request| request.run_id == permit.id)
            .unwrap();
        client
            .answer(
                &approval.request_id,
                &response_body(&InteractionResponse::Approval {
                    outcome: ApprovalOutcome::Approved,
                    scope: ApprovalScope::Once,
                    persist: None,
                    source: None,
                }),
            )
            .await
            .unwrap();
        assert!(
            wait_for(|| async {
                let run = client.run(&permit.id).await.unwrap();
                run.status == "succeeded"
                    && run
                        .outputs
                        .as_ref()
                        .is_some_and(|out| out["status"] == "approved")
            })
            .await,
            "permissions.request approval did not finish the run"
        );
        let mut permit_events =
            client.follow(&permit.id, tokio_util::sync::CancellationToken::new());
        let resolved = next_matching(&mut permit_events, |event| {
            matches!(
                event,
                DaemonEvent::Workflow { event, .. }
                    if event.event == EventKind::ApprovalResolved
            )
        })
        .await;
        let source = resolved.iter().find_map(|event| match event {
            DaemonEvent::Workflow { event, .. } if event.event == EventKind::ApprovalResolved => {
                event.data.get("source").and_then(Value::as_str)
            }
            _ => None,
        });
        assert_eq!(source, Some("daemon"), "{resolved:?}");
        drop(permit_events);

        let cancelled = client.start("ask", Default::default()).await.unwrap();
        assert!(
            wait_for(|| async {
                client
                    .approvals()
                    .await
                    .unwrap()
                    .iter()
                    .any(|request| request.run_id == cancelled.id)
            })
            .await
        );
        let record = client.cancel(&cancelled.id).await.unwrap();
        assert_eq!(record.status, "cancelled");

        let extra = server.tmp.path().join("extra");
        write_workflow(&extra, "extra", QUICK, "");
        client
            .add_root("extra", &extra.display().to_string(), Some("trusted"))
            .await
            .unwrap();
        let roots = client.roots().await.unwrap();
        assert!(roots.iter().any(|root| root.id == "extra"), "{roots:?}");
        let reloaded = client.reload().await.unwrap();
        assert!(reloaded["workflows"].as_u64().unwrap() >= 4, "{reloaded}");
        client.remove_root("extra").await.unwrap();
        let roots = client.roots().await.unwrap();
        assert!(roots.iter().all(|root| root.id != "extra"), "{roots:?}");

        server.shutdown().await;
    }

    #[tokio::test]
    async fn follow_reports_a_pruned_run() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        write_workflow(&root.join("quick"), "quick", QUICK, "");
        let state = tmp.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        let config = tmp.path().join("lazyhand.toml");
        std::fs::write(
            &config,
            format!(
                "[daemon]\nbind = \"127.0.0.1:0\"\nstate_dir = \"{}\"\nevent_retention_runs = 1\nroots = [{{ id = \"local\", path = \"{}\" }}]\n",
                state.display(),
                root.display()
            ),
        )
        .unwrap();
        let daemon = lazyhand_daemon::serve(DaemonOptions {
            config: Some(config),
            bind: Some("127.0.0.1:0".into()),
            secrets: Arc::new(MapSecretProvider::new()),
            authenticators: Vec::new(),
        })
        .await
        .unwrap();
        let client = RemoteClient::new(&format!("http://{}", daemon.addr()), None).unwrap();
        let first = client.start("quick", Default::default()).await.unwrap();
        assert!(
            wait_for(|| async { client.run(&first.id).await.unwrap().status == "succeeded" }).await
        );
        let second = client.start("quick", Default::default()).await.unwrap();
        assert!(
            wait_for(|| async { client.run(&second.id).await.unwrap().status == "succeeded" })
                .await
        );
        assert!(
            wait_for(|| async { client.run(&first.id).await.is_err() }).await,
            "first run was not pruned"
        );
        let mut follow = client.follow(&first.id, tokio_util::sync::CancellationToken::new());
        let err = follow.next().await.unwrap_err().to_string();
        assert!(err.contains("was not found"), "{err}");
        daemon.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn follow_stops_on_an_already_finished_run() {
        let server = Server::start().await;
        let client = &server.client;
        let graph = client.graph("local/quick").await.unwrap();
        assert_eq!(graph.workflow, "quick");
        assert!(
            graph.nodes.len() > 2,
            "expected the real graph, got {graph:?}"
        );
        let started = client.start("quick", Default::default()).await.unwrap();
        assert!(
            wait_for(|| async { client.run(&started.id).await.unwrap().status == "succeeded" })
                .await
        );
        let mut follow = client.follow(&started.id, tokio_util::sync::CancellationToken::new());
        let ended = tokio::time::timeout(Duration::from_secs(3), async {
            let mut status = None;
            loop {
                match follow.next().await.unwrap() {
                    None => return status,
                    Some(FollowItem::Event(event)) if event.is_root_finished() => {
                        status = event
                            .finish_status()
                            .map(|status| status.as_str().to_string());
                    }
                    Some(_) => {}
                }
            }
        })
        .await
        .expect("follow hung on an already finished run");
        assert!(ended.as_deref() == Some("ok"), "{ended:?}");
        server.shutdown().await;
    }
}
