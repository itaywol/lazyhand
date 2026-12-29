use std::sync::Mutex;

use lazyhand_policy::{
    ApprovalDecision, ApprovalScope, CompositeInteractionChannel, InputStatus, InteractionChannel,
    InteractionPayload, InteractionRequest, InteractionResponse, PersistTarget,
};
use lazyhand_telemetry::{EventKind, MemoryEventSink};
use tokio_util::sync::CancellationToken;

use super::*;

const BASE: &str = "schema: lazyhand/1\nname: interact\nversion: 0.1.0\n";

fn runtime() -> Runtime {
    Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()))
}

#[tokio::test]
async fn input_mock_queues_typed_answers_and_resets_between_cases() {
    let root = tempfile::tempdir().unwrap();
    let pkg = write_workflow(
        root.path(),
        BASE,
        r#"
function workflow.main()
  assert(io == nil)
  assert(not pcall(input.ask, { prompt = "invalid", type = "choice" }))
  assert(not pcall(input.ask, { prompt = "invalid", type = "confirm", default = "yes" }))
  local text = input.ask { prompt = "Password", secret = true }
  if text.value then log.info(text.value) end
  local choice = input.ask { prompt = "Color", type = "choice", options = {"red", "blue"} }
  local confirm = input.ask { prompt = "Yes?", type = "confirm", default = true }
  local cancel = input.ask { prompt = "Try", default = "x", fallback_default = true }
  local fallback = input.ask { prompt = "No?", type = "confirm", default = false, fallback_default = true }
  return { text = text.status, choice = choice.value, confirm = confirm.value,
           cancelled = cancel.status, fallback = fallback.value }
end"#,
        &[],
        &[(
            "tests/input.test.lua",
            r#"
local t = require("lazyhand.test")
t.test("answered", function()
  t.mock.input("private answer")
  t.mock.input({"blue", false, {status="cancelled"}})
  local out = t.run()
  t.expect(out):equals({text="answered",choice="blue",confirm=false,cancelled="cancelled",fallback=false})
  t.expect(t.calls.input):equals(5)
  t.expect(t.history[1].capability):equals("input.ask")
  local trace = json.encode(t.trace)
  assert(not trace:find("private answer", 1, true))
  assert(trace:find("[sensitive]", 1, true))
  t.expect(t.run()):equals(out)
end)
t.test("unavailable", function()
  local out = t.run()
  t.expect(out.text):equals("unavailable")
  t.expect(out.confirm):is_nil()
  t.expect(out.fallback):equals(false)
end)"#,
        )],
    );
    let suite = run_lua_tests(&pkg, Arc::new(MapSecretProvider::new()))
        .await
        .unwrap();
    assert_eq!(suite.passed_count(), 2, "{suite:?}");
}

#[tokio::test]
async fn input_ui_is_independent_of_approval_routes_and_observes_nested_step_names() {
    let root = tempfile::tempdir().unwrap();
    let pkg = write_workflow(
        root.path(),
        &format!("{BASE}approvals:\n  rules:\n    - {{ action: fs.read, effect: ask }}\n"),
        r#"
function workflow.main()
  return step("outer", function()
    local text = step("inner", function()
      return input.ask { prompt = "Who?", type = "text", secret = true }
    end)
    local access = permissions.request { action="fs.read", path=".", reason=text.value }
    local blocked = permissions.request { action="fs.write", path="." }
    return { entered=text.status, permission=access.status, blocked=blocked.status }
  end)
end"#,
        &[],
        &[],
    );
    let routes: [(Arc<dyn InteractionChannel>, &str); 2] = [
        (Arc::new(AutoChannel::deny()), "denied"),
        (
            Arc::new(ScriptedChannel::from_queue([ApprovalOutcome::Approved])),
            "approved",
        ),
    ];
    for (channel, expected) in routes {
        let sink = MemoryEventSink::new();
        let input = ScriptedChannel::from_queue([])
            .with_inputs([(InputStatus::Answered, json!("private answer"))]);
        let res = runtime()
            .run(
                &pkg,
                RunOptions {
                    approval_channel: Some(channel),
                    terminal_channel: Some(Arc::new(input)),
                    event_sinks: vec![Arc::new(sink.clone())],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            res.outputs,
            json!({"entered":"answered","permission":expected,"blocked":"denied"}),
            "{:?}",
            res.error
        );
        let events = sink.snapshot();
        assert!(
            !serde_json::to_string(&events)
                .unwrap()
                .contains("private answer")
        );
        let requested: Vec<_> = events
            .iter()
            .filter(|e| e.event == EventKind::InteractionRequested)
            .collect();
        assert_eq!(requested.len(), 2);
        assert_eq!(requested[0].data["step_id"], "inner");
        assert_eq!(requested[1].data["step_id"], "outer");
        for req in requested {
            assert!(
                events
                    .iter()
                    .any(|e| e.event == EventKind::InteractionResolved
                        && e.span_id == req.span_id
                        && e.data["request_id"] == req.data["request_id"])
            );
        }
        assert_eq!(
            events
                .iter()
                .filter(|e| e.event == EventKind::ApprovalRequested)
                .count(),
            1
        );
    }
}

struct SaveChannel {
    target: PersistTarget,
    requests: Mutex<Vec<InteractionRequest>>,
}

#[async_trait::async_trait]
impl InteractionChannel for SaveChannel {
    fn id(&self) -> &str {
        "test-ui"
    }

    async fn finish(&self, _: &str, _: lazyhand_policy::PromptEnd) {}

    async fn request(&self, req: InteractionRequest, _: Duration) -> InteractionResponse {
        self.requests.lock().unwrap().push(req.clone());
        match req.payload {
            InteractionPayload::Approval { .. } => InteractionResponse::Approval {
                outcome: ApprovalOutcome::Approved,
                scope: ApprovalScope::Run,
                persist: Some(self.target),
                source: None,
            },
            InteractionPayload::UserInput { .. } => InteractionResponse::UserInput {
                status: InputStatus::Answered,
                value: serde_json::Value::Null,
                source: None,
            },
            other => InteractionResponse::closed_for(&other, false),
        }
    }
}

#[tokio::test]
async fn child_uses_redacted_ui_and_persists_only_its_approved_grant() {
    for target in [PersistTarget::Manifest, PersistTarget::Overrides] {
        let root = tempfile::tempdir().unwrap();
        let manifest = format!(
            "{BASE}limits:\n  folders:\n    read: ['./']\ngrants:\n  - action: workflow.run\n"
        );
        let pkg = write_workflow(
            root.path(),
            &manifest,
            r#"
function workflow.main()
  permissions.propose({action="fs.write"})
  return workflow.run("./child")
end"#,
            &[],
            &[
                (
                    "child/manifest.yaml",
                    r#"
schema: lazyhand/1
name: child
version: 0.1.0
approvals:
  channels:
    review: { type: terminal }
  rules:
    - { action: fs.read, effect: ask, channel: review }
"#,
                ),
                (
                    "child/workflow.lua",
                    r#"
function workflow.main()
  return step("review", function()
    local s = input.ask { prompt="Password", default="hidden answer", secret=true }
    assert(s.value == "hidden answer")
    local a = permissions.request {action="fs.read", path=".", reason=s.value}
    return {status=a.status}
  end)
end"#,
                ),
            ],
        );
        let ui = Arc::new(SaveChannel {
            target,
            requests: Mutex::default(),
        });
        let sink = MemoryEventSink::new();
        let res = runtime()
            .run(
                &pkg,
                RunOptions {
                    terminal_channel: Some(ui.clone()),
                    event_sinks: vec![Arc::new(sink.clone())],
                    on_pending_grants: Some(Arc::new(|pending| {
                        assert_eq!(pending.len(), 1);
                        assert_eq!(pending[0].workflow, "interact");
                        vec![]
                    })),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            res.outputs["output"]["status"], "approved",
            "{:?} {:?}",
            res.error, res.outputs
        );
        let requests = ui.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(
            requests
                .iter()
                .all(|r| r.run_id != res.run_id && r.step_id.as_deref() == Some("review"))
        );
        assert!(matches!(
            requests[1].payload,
            InteractionPayload::Approval {
                allow_persist: true,
                ..
            }
        ));
        assert!(
            !serde_json::to_string(&*requests)
                .unwrap()
                .contains("hidden answer")
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join("manifest.yaml")).unwrap(),
            manifest
        );
        let child = root.path().join("child");
        let saved = match target {
            PersistTarget::Manifest => child.join("manifest.yaml"),
            PersistTarget::Overrides => std::fs::read_dir(child.join("overrides"))
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path(),
            PersistTarget::Personal => {
                panic!("personal persist is covered by host consent tests")
            }
        };
        let saved = std::fs::read_to_string(saved).unwrap();
        assert!(saved.contains("grants:") && !saved.contains("hidden answer"));
        assert!(
            sink.snapshot()
                .iter()
                .any(|e| e.event == EventKind::GrantPersisted)
        );
    }
}

struct AnswerChannel;

#[async_trait::async_trait]
impl InteractionChannel for AnswerChannel {
    fn id(&self) -> &str {
        "tui"
    }

    fn records_answer(&self) -> bool {
        true
    }

    async fn finish(&self, _: &str, _: lazyhand_policy::PromptEnd) {}

    async fn request(&self, req: InteractionRequest, _: Duration) -> InteractionResponse {
        match req.payload {
            InteractionPayload::Approval { .. } => {
                lazyhand_policy::ApprovalDecision::once(lazyhand_policy::ApprovalOutcome::Approved)
                    .into()
            }
            InteractionPayload::UserInput { .. } => InteractionResponse::UserInput {
                status: InputStatus::Answered,
                value: json!("north"),
                source: None,
            },
            other => InteractionResponse::closed_for(&other, false),
        }
    }
}

struct Recording {
    ends: Mutex<Vec<lazyhand_policy::PromptEnd>>,
}

#[async_trait::async_trait]
impl InteractionChannel for Recording {
    fn id(&self) -> &str {
        "recording"
    }

    async fn request(&self, _: InteractionRequest, _: Duration) -> InteractionResponse {
        std::future::pending().await
    }

    async fn finish(&self, _: &str, end: lazyhand_policy::PromptEnd) {
        self.ends.lock().unwrap().push(end);
    }
}

#[tokio::test]
async fn shared_prompt_lifecycle_finishes_expiry_and_cancel() {
    let root = tempfile::tempdir().unwrap();
    let pkg = write_workflow(
        root.path(),
        BASE,
        r#"
function workflow.main()
  return input.ask {prompt="?", timeout="80ms"}
end"#,
        &[],
        &[],
    );
    let expired = Arc::new(Recording {
        ends: Mutex::new(Vec::new()),
    });
    let started = std::time::Instant::now();
    let res = runtime()
        .run(
            &pkg,
            RunOptions {
                terminal_channel: Some(expired.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(res.outputs, json!({"status":"timeout"}));
    assert_eq!(
        expired.ends.lock().unwrap().as_slice(),
        [lazyhand_policy::PromptEnd::Expired]
    );
    assert!(
        started.elapsed() < Duration::from_millis(80) + Duration::from_millis(500),
        "responsive expiry took {:?}",
        started.elapsed()
    );

    let cancelled = Arc::new(Recording {
        ends: Mutex::new(Vec::new()),
    });
    let token = CancellationToken::new();
    let stop = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        stop.cancel();
    });
    let res = runtime()
        .run(
            &pkg,
            RunOptions {
                terminal_channel: Some(cancelled.clone()),
                cancel: token,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(res.status, RunStatus::Cancelled);
    assert_eq!(
        cancelled.ends.lock().unwrap().as_slice(),
        [lazyhand_policy::PromptEnd::Cancelled]
    );
}

struct Pending(CancellationToken, bool);

#[async_trait::async_trait]
impl InteractionChannel for Pending {
    fn id(&self) -> &str {
        "pending"
    }

    async fn request(&self, _: InteractionRequest, _: Duration) -> InteractionResponse {
        if self.1 {
            self.0.cancel();
        }
        std::future::pending().await
    }

    async fn finish(&self, _: &str, _: lazyhand_policy::PromptEnd) {}
}

#[tokio::test]
async fn timeout_and_cancellation_close_interactions_without_using_default() {
    let root = tempfile::tempdir().unwrap();
    let pkg = write_workflow(
        root.path(),
        BASE,
        r#"
function workflow.main()
  return input.ask {prompt="?", timeout="10ms", default="fallback", fallback_default=true}
end"#,
        &[],
        &[],
    );
    for cancelled in [false, true] {
        let token = CancellationToken::new();
        let sink = MemoryEventSink::new();
        let res = runtime()
            .run(
                &pkg,
                RunOptions {
                    terminal_channel: Some(Arc::new(Pending(token.clone(), cancelled))),
                    cancel: token,
                    event_sinks: vec![Arc::new(sink.clone())],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        if cancelled {
            assert_eq!(res.status, RunStatus::Cancelled);
        } else {
            assert_eq!(res.outputs, json!({"status":"timeout"}));
        }
        let events = sink.snapshot();
        let resolved = events
            .iter()
            .find(|e| e.event == EventKind::InteractionResolved)
            .unwrap();
        assert_eq!(
            resolved.data["status"],
            if cancelled { "cancelled" } else { "timeout" }
        );
    }
}

struct ReasonLog(Mutex<Vec<String>>);

#[async_trait::async_trait]
impl InteractionChannel for ReasonLog {
    fn id(&self) -> &str {
        "reason-log"
    }

    async fn finish(&self, _: &str, _: lazyhand_policy::PromptEnd) {}

    async fn request(&self, req: InteractionRequest, _: Duration) -> InteractionResponse {
        match req.payload {
            InteractionPayload::Approval { request, .. } => {
                self.0.lock().unwrap().push(request.reason);
                ApprovalDecision::once(ApprovalOutcome::Approved).into()
            }
            InteractionPayload::UserInput { .. } => InteractionResponse::UserInput {
                status: InputStatus::Answered,
                value: json!("private answer"),
                source: None,
            },
            other => InteractionResponse::closed_for(&other, false),
        }
    }
}

#[tokio::test]
async fn composite_channel_receives_the_redacted_request() {
    let root = tempfile::tempdir().unwrap();
    let pkg = write_workflow(
        root.path(),
        &format!("{BASE}approvals:\n  rules:\n    - {{ action: fs.read, effect: ask }}\n"),
        r#"
function workflow.main()
  local text = input.ask { prompt = "Who?", type = "text", secret = true }
  local access = permissions.request { action = "fs.read", path = ".", reason = text.value }
  return { permission = access.status }
end"#,
        &[],
        &[],
    );
    let log = Arc::new(ReasonLog(Mutex::new(Vec::new())));
    let channel = Arc::new(CompositeInteractionChannel::new(vec![
        log.clone() as Arc<dyn InteractionChannel>,
        log.clone(),
    ]));
    let res = runtime()
        .run(
            &pkg,
            RunOptions {
                approval_channel: Some(channel),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        res.outputs,
        json!({"permission": "approved"}),
        "{:?}",
        res.error
    );
    let reasons = log.0.lock().unwrap().clone();
    assert!(!reasons.is_empty());
    for reason in reasons {
        assert!(!reason.contains("private answer"), "{reason}");
        assert!(reason.contains("[sensitive]"), "{reason}");
    }
}

#[tokio::test]
async fn resolved_events_name_the_answering_channel() {
    let root = tempfile::tempdir().unwrap();
    let pkg = write_workflow(
        root.path(),
        &format!(
            "{BASE}approvals:\n  default_channel: terminal\n  channels:\n    terminal:\n      type: terminal\n      timeout: 40ms\n  rules:\n    - {{ action: fs.read, effect: ask }}\n"
        ),
        r#"
function workflow.main()
  local access = permissions.request { action="fs.read", path=".", reason="need" }
  local reply = input.ask { prompt="Ship?", type="choice", options={"north","south"}, timeout="200ms" }
  return { permission=access.status, choice=reply.value }
end"#,
        &[],
        &[],
    );

    let sink = MemoryEventSink::new();
    let answer = ScriptedChannel::from_queue([ApprovalOutcome::Denied])
        .with_inputs([(InputStatus::Answered, json!("north"))]);
    let res = runtime()
        .run(
            &pkg,
            RunOptions {
                approval_channel: Some(Arc::new(answer)),
                terminal_channel: Some(Arc::new(
                    ScriptedChannel::from_queue([])
                        .with_inputs([(InputStatus::Answered, json!("north"))]),
                )),
                event_sinks: vec![Arc::new(sink.clone())],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(res.outputs["choice"], "north");
    let events = sink.snapshot();
    let approval = events
        .iter()
        .find(|e| e.event == EventKind::ApprovalResolved)
        .unwrap();
    assert_eq!(approval.data["outcome"], "denied");
    assert!(approval.data.get("source").is_none());
    let input = events
        .iter()
        .find(|e| e.event == EventKind::InteractionResolved && e.data["kind"] == "user_input")
        .unwrap();
    assert_eq!(input.data["status"], "answered");
    assert!(input.data.get("source").is_none());
    assert!(input.data.get("value").is_none());

    let answered = MemoryEventSink::new();
    let approved = runtime()
        .run(
            &pkg,
            RunOptions {
                approval_channel: Some(Arc::new(AnswerChannel)),
                terminal_channel: Some(Arc::new(AnswerChannel)),
                event_sinks: vec![Arc::new(answered.clone())],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(approved.outputs["permission"], "approved");
    let approved_event = answered
        .snapshot()
        .into_iter()
        .find(|e| e.event == EventKind::ApprovalResolved)
        .unwrap();
    assert_eq!(approved_event.data["source"], "tui");

    let auto = MemoryEventSink::new();
    let _ = runtime()
        .run(
            &pkg,
            RunOptions {
                approval_channel: Some(Arc::new(AutoChannel::deny())),
                event_sinks: vec![Arc::new(auto.clone())],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let denied = auto
        .snapshot()
        .into_iter()
        .find(|e| e.event == EventKind::ApprovalResolved)
        .unwrap();
    assert_eq!(denied.data["outcome"], "denied");
    assert!(denied.data.get("source").is_none());

    let expired = MemoryEventSink::new();
    let pending = Arc::new(Recording {
        ends: Mutex::new(Vec::new()),
    });
    let _ = runtime()
        .run(
            &pkg,
            RunOptions {
                approval_channel: Some(pending),
                event_sinks: vec![Arc::new(expired.clone())],
                ..Default::default()
            },
        )
        .await;
    let timeout = expired
        .snapshot()
        .into_iter()
        .find(|e| e.event == EventKind::ApprovalResolved)
        .unwrap();
    assert!(timeout.data.get("source").is_none());
}

struct ConsentChannel {
    answer: &'static str,
    asks: Mutex<u32>,
    trusted: bool,
}

#[async_trait::async_trait]
impl InteractionChannel for ConsentChannel {
    fn id(&self) -> &str {
        "tui"
    }

    fn is_terminal(&self) -> bool {
        self.trusted
    }

    fn records_answer(&self) -> bool {
        self.trusted
    }

    async fn finish(&self, _: &str, _: lazyhand_policy::PromptEnd) {}

    async fn request(&self, req: InteractionRequest, _: Duration) -> InteractionResponse {
        *self.asks.lock().unwrap() += 1;
        match req.payload {
            InteractionPayload::UserInput { input, prompt } => {
                let review = req.project_access.expect("local host consent");
                assert!(prompt.starts_with(&review.summary()), "{prompt}");
                assert_eq!(input.kind, lazyhand_policy::InputKind::Choice);
                assert_eq!(input.default, Some(json!("cancel")));
                InteractionResponse::UserInput {
                    status: InputStatus::Answered,
                    value: json!(self.answer),
                    source: None,
                }
            }
            InteractionPayload::Approval { .. } => InteractionResponse::Approval {
                outcome: ApprovalOutcome::Approved,
                scope: ApprovalScope::Run,
                persist: Some(PersistTarget::Personal),
                source: None,
            },
            other => InteractionResponse::closed_for(&other, false),
        }
    }
}

struct StateDirGuard {
    prev: Option<std::ffi::OsString>,
    _tmp: tempfile::TempDir,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl StateDirGuard {
    fn new() -> Self {
        static LOCK: Mutex<()> = Mutex::new(());
        let lock = LOCK.lock().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let prev = std::env::var_os(lazyhand_secrets::STATE_DIR_ENV);
        unsafe {
            std::env::set_var(lazyhand_secrets::STATE_DIR_ENV, tmp.path());
        }
        Self {
            prev,
            _tmp: tmp,
            _lock: lock,
        }
    }
}

impl Drop for StateDirGuard {
    fn drop(&mut self) {
        unsafe {
            match &self.prev {
                Some(val) => std::env::set_var(lazyhand_secrets::STATE_DIR_ENV, val),
                None => std::env::remove_var(lazyhand_secrets::STATE_DIR_ENV),
            }
        }
    }
}

#[test]
fn consent_preview_names_conditions_and_models_without_exposing_credentials() {
    let root = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let pkg = write_workflow(
        root.path(),
        &format!(
            r#"{BASE}providers:
  default: local_cli
  allow: [local_cli, reviewer]
grants:
  - action: shell.run
    when: {{ program: [git], dir: ["./"] }}
    max_uses: 2
approvals:
  rules:
    - action: fs.write
      when: {{ path_within: ["./src"] }}
      effect: ask
    - action: fs.read
      when: {{ path_within: ["./private"] }}
      effect: deny
"#
        ),
        "function workflow.main() return {} end\n",
        &[],
        &[(
            "lazyhand.toml",
            r#"
[workspace]
workflows = ["."]
[providers.local_cli]
kind = "grok_cli"
[providers.reviewer]
kind = "openai_compat"
model = "review-model"
base_url = "https://user:password@api.example.com/v1?token=hidden"
api_key = { secret = "REVIEW_KEY" }
"#,
        )],
    );
    let mut ctx = ExecutionContext::resolve(root.path(), target.path(), None, false).unwrap();
    ctx.roles.insert("qa".into(), "reviewer".into());
    let text = project_access_summary(&pkg, &ctx);
    for expected in [
        "local_cli (CLI unavailable)",
        "qa → reviewer · review-model · api.example.com",
        "secret: REVIEW_KEY",
        "Run commands",
        "working folder: project folder",
        "program: git",
        "up to 2 uses",
        "May ask: Write files (within: ./src)",
        "Denied: Read files (within: ./private)",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
    for hidden in ["WhenSpec", "None", "Some(", "password", "hidden", "Run in:"] {
        assert!(!text.contains(hidden), "{hidden}: {text}");
    }
}

#[tokio::test]
async fn host_consent_headless_untrusted_cancel_and_remember() {
    let _state = StateDirGuard::new();
    let root = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let pkg = write_workflow(
        root.path(),
        BASE,
        "function workflow.main() return {} end\n",
        &[],
        &[],
    );
    let mut ctx =
        crate::ExecutionContext::resolve(root.path(), root.path(), Some(target.path()), true)
            .unwrap();
    let effective = runtime().resolve_config(&pkg, false).unwrap();
    let cancel = CancellationToken::new();

    let headless = ProjectConsent::authorize(&pkg, &ctx, &effective, None, None, None, &cancel)
        .await
        .unwrap();
    assert!(headless.is_none());

    ctx.restricted = false;
    ctx.authoring = false;
    let local = ProjectConsent::authorize(
        &pkg,
        &ctx,
        &effective,
        None,
        None,
        Some(Arc::new(ConsentChannel {
            answer: "once",
            asks: Mutex::new(0),
            trusted: true,
        })),
        &cancel,
    )
    .await
    .unwrap();
    assert!(local.is_none());

    ctx.restricted = true;
    let untrusted = ProjectConsent::authorize(
        &pkg,
        &ctx,
        &effective,
        None,
        None,
        Some(Arc::new(ConsentChannel {
            answer: "once",
            asks: Mutex::new(0),
            trusted: false,
        })),
        &cancel,
    )
    .await
    .unwrap_err();
    assert!(untrusted.to_string().contains("trusted"), "{untrusted}");

    let cancelled = ProjectConsent::authorize(
        &pkg,
        &ctx,
        &effective,
        None,
        None,
        Some(Arc::new(ConsentChannel {
            answer: "cancel",
            asks: Mutex::new(0),
            trusted: true,
        })),
        &cancel,
    )
    .await
    .unwrap_err();
    assert!(matches!(cancelled, ConsentError::Cancelled), "{cancelled}");

    let once = Arc::new(ConsentChannel {
        answer: "once",
        asks: Mutex::new(0),
        trusted: true,
    });
    assert!(
        ProjectConsent::authorize(
            &pkg,
            &ctx,
            &effective,
            None,
            None,
            Some(once.clone()),
            &cancel
        )
        .await
        .unwrap()
        .is_some()
    );
    assert_eq!(*once.asks.lock().unwrap(), 1);

    let remember = Arc::new(ConsentChannel {
        answer: "remember",
        asks: Mutex::new(0),
        trusted: true,
    });
    assert!(
        ProjectConsent::authorize(
            &pkg,
            &ctx,
            &effective,
            None,
            None,
            Some(remember.clone()),
            &cancel
        )
        .await
        .unwrap()
        .is_some()
    );
    let skipped = Arc::new(ConsentChannel {
        answer: "cancel",
        asks: Mutex::new(0),
        trusted: true,
    });
    assert!(
        ProjectConsent::authorize(
            &pkg,
            &ctx,
            &effective,
            None,
            None,
            Some(skipped.clone()),
            &cancel
        )
        .await
        .unwrap()
        .is_some()
    );
    assert_eq!(*skipped.asks.lock().unwrap(), 0);

    std::fs::write(
        root.path().join("workflow.lua"),
        "function workflow.main() return { changed = true } end\n",
    )
    .unwrap();
    let drifted = WorkflowPackage::load(camino::Utf8Path::from_path(root.path()).unwrap()).unwrap();
    let drifted_effective = runtime().resolve_config(&drifted, false).unwrap();
    let again = Arc::new(ConsentChannel {
        answer: "once",
        asks: Mutex::new(0),
        trusted: true,
    });
    assert!(
        ProjectConsent::authorize(
            &drifted,
            &ctx,
            &drifted_effective,
            None,
            None,
            Some(again.clone()),
            &cancel
        )
        .await
        .unwrap()
        .is_some()
    );
    assert_eq!(*again.asks.lock().unwrap(), 1);
}

#[tokio::test]
async fn remembered_consent_personal_grants_and_revocation() {
    let _state = StateDirGuard::new();

    let root = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    std::fs::write(target.path().join("note.txt"), "ok").unwrap();
    let pkg = write_workflow(
        root.path(),
        &format!(
            "{BASE}limits:\n  folders:\n    read: ['./']\napprovals:\n  rules:\n    - action: fs.read\n      effect: ask\n"
        ),
        r#"
function workflow.main()
  return { body = fs.read("./note.txt") }
end"#,
        &[],
        &[],
    );
    let ctx = Arc::new(
        crate::ExecutionContext::resolve(root.path(), root.path(), Some(target.path()), false)
            .unwrap(),
    );
    let effective = runtime().resolve_config(&pkg, false).unwrap();
    let cancel = CancellationToken::new();
    let ui = Arc::new(ConsentChannel {
        answer: "remember",
        asks: Mutex::new(0),
        trusted: true,
    });
    let consent = ProjectConsent::authorize(
        &pkg,
        &ctx,
        &effective,
        None,
        None,
        Some(ui.clone()),
        &cancel,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(*ui.asks.lock().unwrap(), 1);
    let skipped = Arc::new(ConsentChannel {
        answer: "cancel",
        asks: Mutex::new(0),
        trusted: true,
    });
    assert!(
        ProjectConsent::authorize(
            &pkg,
            &ctx,
            &effective,
            None,
            None,
            Some(skipped.clone()),
            &cancel
        )
        .await
        .unwrap()
        .is_some()
    );
    assert_eq!(*skipped.asks.lock().unwrap(), 0);

    let summary = project_access_summary(&pkg, &ctx);
    assert!(
        summary.contains("Source:") && summary.contains("Read files"),
        "{summary}"
    );

    let first = runtime()
        .run(
            &pkg,
            RunOptions {
                execution: Some(Arc::clone(&ctx)),
                consent: Some(Arc::clone(&consent)),
                terminal_channel: Some(ui.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(first.outputs["body"], json!("ok"), "{:?}", first.error);
    assert_eq!(
        std::fs::read_to_string(root.path().join("manifest.yaml")).unwrap(),
        format!(
            "{BASE}limits:\n  folders:\n    read: ['./']\napprovals:\n  rules:\n    - action: fs.read\n      effect: ask\n"
        )
    );
    assert!(!root.path().join("overrides").exists());

    let listed = list_personal_approvals().unwrap();
    assert!(listed.iter().any(|item| item.kind == "host"));
    let grant_id = listed
        .iter()
        .find(|item| item.kind == "grant")
        .map(|item| item.id.clone())
        .expect("personal grant");

    let deny_pkg = write_workflow(
        root.path(),
        &format!(
            "{BASE}limits:\n  folders:\n    read: ['./']\napprovals:\n  rules:\n    - action: fs.read\n      effect: deny\n      reason: blocked\n"
        ),
        r#"
function workflow.main()
  return { body = fs.read("./note.txt") }
end"#,
        &[],
        &[],
    );
    let denied = runtime()
        .run(
            &deny_pkg,
            RunOptions {
                execution: Some(Arc::clone(&ctx)),
                consent: Some(Arc::clone(&consent)),
                terminal_channel: Some(ui.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(denied.to_string().contains("changed after consent"));

    assert!(revoke_personal_approval(&grant_id).unwrap());
    assert!(
        list_personal_approvals()
            .unwrap()
            .iter()
            .all(|item| item.id != grant_id)
    );
}
