pub(crate) mod agent;
mod builtins;
mod drafts;
mod fault;
mod fs;
mod http;
mod input;
mod interaction;
pub(crate) mod introspect;
mod judge;
pub(crate) mod mcp;
mod permissions;
mod prompt;
mod shell;
pub(crate) mod subworkflow;

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use lazyhand_format::{EffectiveConfig, WorkflowPackage};
use lazyhand_policy::{
    Action, AuthRecord, PermissionError, PermissionRequest, PolicyEngine, RecordedGrant,
    RequestOutcome, Verdict,
};
use lazyhand_providers::ProviderRegistry;
use lazyhand_secrets::{Redactor, SecretProvider, SecretRef};
use lazyhand_telemetry::{ActiveSpan, EventKind, SpanStatus, TraceRecorder, redact_json_value};
use mlua::{Lua, MetaMethod, Table, UserData, UserDataMethods, Value as LuaValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value as JsonValue, json};
use tokio_util::sync::CancellationToken;

use crate::engine::RunMode;
use crate::step::{StepAction, StepController};
use crate::stubs::{DryRunStubs, HttpStub, ShellStub};

pub(crate) use builtins::register_json;
use builtins::{CheckCapability, JsonCapability, LogCapability, SecretsCapability, StepCapability};

use drafts::DraftsCapability;
pub(crate) use fault::{KIND_CHILD, install_fault_guards};
use fs::FsCapability;
use http::HttpCapability;
use introspect::IntrospectCapability;
use judge::JudgeCapability;
use mcp::McpCapability;
use permissions::PermissionsCapability;
use shell::ShellCapability;

pub(crate) use interaction::{await_authoring_prompt, prepare_prompts};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckSeverity {
    Info,
    Warn,
    Fail,
}

impl CheckSeverity {
    pub fn default_for(passed: bool) -> Self {
        if passed { Self::Info } else { Self::Fail }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "info" => Some(Self::Info),
            "warn" => Some(Self::Warn),
            "fail" => Some(Self::Fail),
            _ => None,
        }
    }

    pub fn from_event(raw: Option<&str>, passed: bool) -> Self {
        raw.and_then(Self::parse)
            .unwrap_or_else(|| Self::default_for(passed))
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Fail => "fail",
        }
    }

    pub fn summary_label(self, passed: bool) -> &'static str {
        match self {
            Self::Fail => "FAIL",
            Self::Warn => "WARN",
            Self::Info if passed => "PASS",
            Self::Info => "INFO",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckRecord {
    pub name: String,
    pub passed: bool,
    pub details: JsonValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<CheckSeverity>,
}

impl CheckRecord {
    pub fn severity(&self) -> CheckSeverity {
        self.severity
            .unwrap_or_else(|| CheckSeverity::default_for(self.passed))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CallCounts {
    pub judge: u32,
    pub shell: u32,
    pub http: u32,
    pub approvals: u32,
    #[serde(default)]
    pub input: u32,
    pub fs_read: u32,
    pub fs_write: u32,
    pub mcp: u32,
    pub agent: u32,
    pub workflow: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CallRecord {
    pub capability: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<JsonValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs: Option<JsonValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WorkflowStub {
    pub target: Option<String>,
    pub result: JsonValue,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IntrospectMock {
    #[serde(default)]
    pub run: Option<JsonValue>,
    #[serde(default)]
    pub spec: Option<JsonValue>,
    #[serde(default)]
    pub workspace: Option<JsonValue>,
    #[serde(default)]
    pub policy: Option<JsonValue>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DraftsMock {
    #[serde(default)]
    pub check: Vec<JsonValue>,
    #[serde(default)]
    pub test: Vec<JsonValue>,
}

#[derive(Debug, Default)]
pub struct TestMockState {
    pub(crate) inputs: Mutex<Vec<(lazyhand_policy::InputStatus, JsonValue)>>,
    pub(crate) plans: Mutex<Vec<JsonValue>>,
    pub shell_mocks: Mutex<Vec<ShellStub>>,
    pub http_mocks: Mutex<Vec<HttpStub>>,
    pub workflow_mocks: Mutex<Vec<WorkflowStub>>,
    pub introspect: Mutex<IntrospectMock>,
    pub drafts: Mutex<DraftsMock>,
    pub(crate) mcp_tools: Mutex<Vec<mcp::McpToolFixture>>,
    pub(crate) mcp_calls: Mutex<Vec<mcp::McpCallFixture>>,
    pub calls: Mutex<CallCounts>,
    pub history: Mutex<Vec<CallRecord>>,
    allow_real: Mutex<HashSet<String>>,
}

impl TestMockState {
    pub fn reset_calls(&self) {
        *self.calls.lock().unwrap() = CallCounts::default();
        self.history.lock().unwrap().clear();
    }

    pub fn reset_allow_real(&self) {
        self.allow_real.lock().unwrap().clear();
    }

    pub fn set_allow_real(&self, cap: &str, enabled: bool) {
        let mut allow = self.allow_real.lock().unwrap();
        if enabled {
            allow.insert(cap.to_string());
        } else {
            allow.remove(cap);
        }
    }

    pub fn allows_real(&self, cap: &str) -> bool {
        self.allow_real.lock().unwrap().contains(cap)
    }

    pub fn record(&self, redactor: &Redactor, mut entry: CallRecord) {
        if let Some(target) = entry.target.take() {
            entry.target = Some(redactor.redact(&target));
        }
        if let Some(prompt) = entry.prompt.take() {
            entry.prompt = Some(redactor.redact(&prompt));
        }
        if let Some(args) = entry.args.take() {
            entry.args = Some(redact_json_value(redactor, args));
        }
        if let Some(inputs) = entry.inputs.take() {
            entry.inputs = Some(redact_json_value(redactor, inputs));
        }
        self.history.lock().unwrap().push(entry);
    }

    pub fn introspect_mock(&self) -> IntrospectMock {
        self.introspect.lock().unwrap().clone()
    }

    pub fn next_drafts_check(&self) -> Option<JsonValue> {
        pop_or_sticky(&mut self.drafts.lock().unwrap().check)
    }

    pub fn next_drafts_test(&self) -> Option<JsonValue> {
        pop_or_sticky(&mut self.drafts.lock().unwrap().test)
    }

    pub fn match_shell(&self, program: &str, args: &[String]) -> Option<ShellStub> {
        self.shell_mocks
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|stub| stub.matches(program, args))
            .cloned()
    }

    pub fn match_workflow(&self, target: &str) -> Option<JsonValue> {
        let norm = |value: &str| {
            value
                .trim()
                .trim_start_matches("./")
                .trim_end_matches('/')
                .to_string()
        };
        let wanted = norm(target);
        self.workflow_mocks
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|stub| {
                stub.target
                    .as_deref()
                    .is_none_or(|pattern| pattern == "*" || norm(pattern) == wanted)
            })
            .map(|stub| stub.result.clone())
    }

    pub fn match_http(&self, method: &str, url: &str) -> Option<HttpStub> {
        self.http_mocks
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|stub| stub.matches(method, url))
            .cloned()
    }
}

fn pop_or_sticky(queue: &mut Vec<JsonValue>) -> Option<JsonValue> {
    if queue.len() > 1 {
        Some(queue.remove(0))
    } else {
        queue.first().cloned()
    }
}

/// Opaque secret reference UserData for Lua; never exposes the secret value.
#[derive(Debug, Clone)]
pub struct SecretHandle(pub SecretRef);

impl UserData for SecretHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(
            MetaMethod::ToString,
            |_, _, ()| Ok("[redacted]".to_string()),
        );
    }
}

/// Wrapper UserData marking a value as sensitive (`sensitive(val)` in Lua).
#[derive(Debug, Clone)]
pub struct SensitiveValue(pub String);

impl UserData for SensitiveValue {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(MetaMethod::ToString, |_, _, ()| {
            Ok("[sensitive]".to_string())
        });
    }
}

pub(super) struct KvWithSecrets {
    pub(super) plain: Vec<(String, String)>,
    pub(super) secrets: Vec<(String, SecretRef)>,
}

pub(super) fn extract_kv_with_secrets(opts: &Table, field: &str) -> mlua::Result<KvWithSecrets> {
    let mut plain = Vec::new();
    let mut secrets = Vec::new();
    if let Some(tbl) = opts.get::<Option<Table>>(field)? {
        for pair in tbl.pairs::<String, LuaValue>() {
            let (k, v) = pair?;
            match v {
                LuaValue::String(s) => plain.push((k, s.to_str()?.to_string())),
                LuaValue::UserData(ud) => {
                    if let Ok(sh) = ud.borrow::<SecretHandle>() {
                        secrets.push((k, sh.0.clone()));
                    } else {
                        return Err(mlua::Error::RuntimeError(format!(
                            "unsupported {field} value for `{k}`"
                        )));
                    }
                }
                _ => {
                    return Err(mlua::Error::RuntimeError(format!(
                        "{field} `{k}` must be string or secret handle"
                    )));
                }
            }
        }
    }
    Ok(KvWithSecrets { plain, secrets })
}

pub(crate) struct CapabilityCx {
    pub(crate) run_id: String,
    pub(crate) pkg: WorkflowPackage,
    pub(crate) effective: Arc<EffectiveConfig>,
    pub(crate) policy: Arc<PolicyEngine>,
    pub(crate) providers: ProviderRegistry,
    pub(crate) provider_override: Option<String>,
    pub(crate) secrets: Arc<dyn SecretProvider>,
    pub(crate) trace: TraceRecorder,
    pub(crate) cancel: CancellationToken,
    pub(crate) mode: RunMode,
    pub(crate) stubs: DryRunStubs,
    pub(crate) checks: Mutex<Vec<CheckRecord>>,
    pub(crate) step_controller: Option<Arc<StepController>>,
    pub(crate) test_mocks: Option<Arc<TestMockState>>,
    pub(crate) http_client: reqwest::Client,
    pub(crate) sensitive_input_values: HashSet<String>,
    pub(crate) depth: u32,
    pub(crate) max_depth: u32,
    pub(crate) workflow_dir: String,
    pub(crate) approval_channel: Option<Arc<dyn lazyhand_policy::ApprovalChannel>>,
    pub(crate) terminal_channel: Option<Arc<dyn lazyhand_policy::InteractionChannel>>,
    pub(crate) companion_channel: Option<Arc<dyn lazyhand_policy::InteractionChannel>>,
    pub(crate) nested_grants: Mutex<Vec<RecordedGrant>>,
    pub(crate) work_base: Option<std::path::PathBuf>,
    pub(crate) execution: Option<std::sync::Arc<crate::engine::ExecutionContext>>,
    pub(crate) consent: Option<std::sync::Arc<crate::consent::ProjectConsent>>,
    pub(crate) authoring_session: Option<Arc<crate::AuthoringSession>>,
    pub(crate) protected_roots: Vec<std::path::PathBuf>,
    pub(crate) workspace: Option<lazyhand_format::Workspace>,
    pub(crate) events: lazyhand_telemetry::MemoryEventSink,
    pub(crate) events_flow: bool,
    pub(crate) events_locals: bool,
    pub(crate) flow_line_cap: u32,
    pub(crate) mcp: lazyhand_mcp::McpHub,
    pub(crate) mcp_state: Mutex<mcp::McpState>,
    pub(crate) pending_fault: Mutex<Option<fault::Fault>>,
    pub(crate) raised_detail: Mutex<Option<serde_json::Value>>,
    pub(crate) resume: Option<crate::ResumePlan>,
    pub(crate) debug: bool,
    pub(crate) step_outputs: Mutex<BTreeMap<String, JsonValue>>,
}

impl CapabilityCx {
    fn check_model_host(
        &self,
        provider: &dyn lazyhand_providers::DecisionProvider,
    ) -> Result<(), String> {
        let limits = self.policy.enforcer();
        if !limits.limit_runtime_hosts() || !provider.capabilities().uses_network {
            return Ok(());
        }
        let alias = provider.id();
        let host = provider.base_url().and_then(lazyhand_providers::extract_host_from_url)
            .ok_or_else(|| format!("provider `{alias}` has no fixed endpoint enforceable by limits.limitRuntimeHosts"))?;
        for host in std::iter::once(host.as_str()).chain(provider.session_host()) {
            limits.check_host(host).map_err(|err| {
                format!(
                    "provider `{alias}` host `{host}` refused by limits.limitRuntimeHosts: {err}"
                )
            })?;
        }
        Ok(())
    }

    pub(crate) fn project_dir(&self) -> &std::path::Path {
        if let Some(base) = &self.work_base {
            base
        } else if let Some(execution) = &self.execution {
            &execution.run_dir
        } else {
            self.policy.resolver().base_dir()
        }
    }

    pub(crate) fn draft_workspace(&self) -> Option<&lazyhand_format::Workspace> {
        if let Some(session) = &self.authoring_session {
            session.workspace()
        } else if self
            .execution
            .as_ref()
            .is_some_and(|execution| execution.authoring)
        {
            None
        } else {
            self.workspace.as_ref()
        }
    }

    pub(crate) fn require_draft_workspace(
        &self,
        method: &str,
    ) -> Result<&lazyhand_format::Workspace, String> {
        if let Some(workspace) = self.draft_workspace() {
            return Ok(workspace);
        }
        if self.authoring_session.is_some()
            || self
                .execution
                .as_ref()
                .is_some_and(|execution| execution.authoring)
        {
            Err(format!(
                "{method} is unavailable until a plan is accepted and an authoring destination is confirmed"
            ))
        } else {
            Err(format!("{method} requires a workspace (lazyhand.toml)"))
        }
    }

    pub(crate) fn check_step(&self, label: &str, detail: &str) -> mlua::Result<()> {
        if self.cancel.is_cancelled() {
            return Err(mlua::Error::RuntimeError("run cancelled".into()));
        }
        if let Some(step) = &self.step_controller {
            let scrubbed = self.trace.redactor().redact(detail);
            if step.pause(label, &scrubbed) == StepAction::Quit {
                self.cancel.cancel();
                return Err(mlua::Error::RuntimeError(
                    "aborted by user in --step mode".into(),
                ));
            }
        }
        Ok(())
    }

    /// Shared policy → step → span → authorize ceremony for every capability.
    ///
    /// `capability.started` is emitted when the span opens. If the verdict is `ask`,
    /// `approval.requested` is emitted before `authorize` blocks and `approval.resolved`
    /// when it returns. The caller finishes the returned span, which emits `*.finished`.
    pub(crate) async fn open_capability(
        &self,
        action: Action,
        spec: CapSpec,
    ) -> mlua::Result<OpenedCapability> {
        let verdict = self.policy.evaluate(&action);
        let detail = format!("{} verdict={}", spec.step_detail, verdict.label());
        self.check_step(spec.step_label, &detail)?;

        let mut attributes = spec.attributes;
        attributes.insert("verdict".into(), JsonValue::String(verdict.label().into()));
        let mut span = self.trace.start_span(spec.span_name, attributes);

        let auth = match authorize_with_events(
            &self.trace,
            &self.policy,
            action.clone(),
            &self.run_id,
            &spec.reason,
            &verdict,
        )
        .await
        {
            Ok(auth) => auth,
            Err(err) => {
                let span_id = span.span_id().to_string();
                let fault = fault::Fault::from_permission(&err, &action, &span_id, &self.run_id);
                span.set_status(SpanStatus::Error);
                span.set_attr("error", json!(fault.message));
                span.finish();
                return Err(self.fail(fault));
            }
        };
        if self.cancel.is_cancelled() {
            span.set_status(SpanStatus::Cancelled);
            span.finish();
            return Err(mlua::Error::runtime("run cancelled"));
        }
        Ok(OpenedCapability { span, auth })
    }

    pub(crate) async fn request_with_events(
        &self,
        req: PermissionRequest,
        verdict: &Verdict,
    ) -> (RequestOutcome, AuthRecord) {
        let action = req.action.clone();
        let reason = self.policy.tagged_reason(&req.reason);
        let mut req = req;
        req.reason = reason.clone();
        let pending = arm_approval(&self.trace, &action, &reason, verdict);
        let started = Instant::now();
        let (outcome, auth) = self.policy.request(req, &self.run_id).await;
        disarm_approval(
            &self.trace,
            pending,
            outcome.as_str(),
            auth.scope.map(|s| s.as_str()),
            auth.channel_used.as_deref(),
            if auth.wait_ms > 0 {
                auth.wait_ms
            } else {
                started.elapsed().as_millis() as u64
            },
            false,
        );
        if let Some(recorded) = &auth.recorded {
            emit_grant_proposed(&self.trace, recorded);
        }
        (outcome, auth)
    }

    pub(super) async fn resolve_secret_kv(
        &self,
        secrets: Vec<(String, SecretRef)>,
        purpose: &str,
    ) -> mlua::Result<Vec<(String, String)>> {
        let mut resolved = Vec::with_capacity(secrets.len());
        for (k, sref) in secrets {
            let sec_action = Action::SecretUse {
                name: sref.name.as_str().to_string(),
            };
            let verdict = self.policy.evaluate(&sec_action);
            let reason = format!("use secret `{}` in {purpose} `{k}`", sref.name);
            authorize_with_events(
                &self.trace,
                &self.policy,
                sec_action,
                &self.run_id,
                &reason,
                &verdict,
            )
            .await
            .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
            let sec = self
                .secrets
                .resolve(&sref.name)
                .await
                .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
            self.trace.redactor().register_secret(&sec);
            resolved.push((k, sref.format_secret(&sec).to_string()));
        }
        Ok(resolved)
    }
}

pub(crate) trait Capability: Send + Sync {
    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()>;
}

pub(crate) struct CapSpec {
    pub span_name: &'static str,
    pub step_label: &'static str,
    pub step_detail: String,
    pub reason: String,
    pub attributes: BTreeMap<String, JsonValue>,
}

pub(crate) struct OpenedCapability {
    pub span: ActiveSpan,
    pub auth: AuthRecord,
}

struct PendingApproval {
    span: ActiveSpan,
    action: String,
    target: String,
    reason: String,
    channel: String,
}

pub(crate) fn emit_grant_proposed(trace: &TraceRecorder, grant: &RecordedGrant) {
    let data = serde_json::to_value(grant).unwrap_or(JsonValue::Null);
    trace.emit(EventKind::GrantProposed, data);
}

pub(crate) fn emit_grant_persisted(trace: &TraceRecorder, data: JsonValue) {
    trace.emit(EventKind::GrantPersisted, data);
}

pub(crate) async fn authorize_with_events(
    trace: &TraceRecorder,
    policy: &PolicyEngine,
    action: Action,
    run_id: &str,
    reason: &str,
    verdict: &Verdict,
) -> Result<AuthRecord, PermissionError> {
    let reason = policy.tagged_reason(reason);
    let pending = arm_approval(trace, &action, &reason, verdict);
    let started = Instant::now();
    let result = policy.authorize(action, run_id, &reason).await;
    let elapsed = started.elapsed().as_millis() as u64;
    match &result {
        Ok(auth) => disarm_approval(
            trace,
            pending,
            auth.approval_outcome
                .map(|o| o.as_str())
                .unwrap_or("approved"),
            auth.scope.map(|s| s.as_str()),
            auth.channel_used.as_deref(),
            if auth.wait_ms > 0 {
                auth.wait_ms
            } else {
                elapsed
            },
            false,
        ),
        Err(PermissionError::ApprovalRejected {
            outcome,
            answer_source,
            ..
        }) => disarm_approval(
            trace,
            pending,
            outcome.as_str(),
            None,
            answer_source.as_deref(),
            elapsed,
            true,
        ),
        Err(PermissionError::Denied { .. }) => {
            disarm_approval(trace, pending, "denied", None, None, elapsed, true);
        }
        Err(_) => disarm_approval(trace, pending, "error", None, None, elapsed, true),
    }
    if let Ok(auth) = &result
        && let Some(recorded) = &auth.recorded
    {
        emit_grant_proposed(trace, recorded);
    }
    result
}

/// Ask the active approval channel for an in-allow agent call the standing grants do not cover.
pub(crate) async fn elevate_with_events(
    cx: &CapabilityCx,
    action: Action,
    reason: &str,
) -> Result<AuthRecord, PermissionError> {
    if let Some(reason) = cx.policy.explicit_denial(&action) {
        return Err(PermissionError::Denied {
            action: format!("{} ({})", action.kind(), action.target_summary()),
            reason,
        });
    }
    let reason = cx.policy.tagged_reason(reason);
    let verdict = Verdict::Ask {
        rule: "agent-elevation".into(),
        channel: cx.policy.default_channel_name().to_string(),
    };
    let pending = arm_approval(&cx.trace, &action, &reason, &verdict);
    let started = Instant::now();
    let result = cx.policy.elevate(action, &reason, &cx.run_id).await;
    let elapsed = started.elapsed().as_millis() as u64;
    match &result {
        Ok(auth) => disarm_approval(
            &cx.trace,
            pending,
            auth.approval_outcome
                .map(|o| o.as_str())
                .unwrap_or("approved"),
            auth.scope.map(|s| s.as_str()),
            auth.channel_used.as_deref(),
            if auth.wait_ms > 0 {
                auth.wait_ms
            } else {
                elapsed
            },
            false,
        ),
        Err(PermissionError::ApprovalRejected {
            outcome,
            answer_source,
            ..
        }) => disarm_approval(
            &cx.trace,
            pending,
            outcome.as_str(),
            None,
            answer_source.as_deref(),
            elapsed,
            true,
        ),
        Err(PermissionError::Denied { .. }) => {
            disarm_approval(&cx.trace, pending, "denied", None, None, elapsed, true);
        }
        Err(_) => disarm_approval(&cx.trace, pending, "error", None, None, elapsed, true),
    }
    if let Ok(auth) = &result
        && let Some(recorded) = &auth.recorded
    {
        emit_grant_proposed(&cx.trace, recorded);
    }
    result
}

fn arm_approval(
    trace: &TraceRecorder,
    action: &Action,
    reason: &str,
    verdict: &Verdict,
) -> Option<PendingApproval> {
    let Verdict::Ask { channel, .. } = verdict else {
        return None;
    };
    let span = trace.start_span(
        "lazyhand.approval",
        BTreeMap::from([
            ("approval.kind".into(), json!(action.kind().to_string())),
            ("approval.channel".into(), json!(channel)),
            ("target".into(), json!(action.target_summary())),
            ("reason".into(), json!(reason)),
        ]),
    );
    trace.emit_at(
        EventKind::ApprovalRequested,
        span.span_id(),
        span.parent_span_id(),
        json!({
            "action": action.kind().to_string(),
            "target": action.target_summary(),
            "reason": reason,
            "channel": channel,
        }),
    );
    Some(PendingApproval {
        span,
        action: action.kind().to_string(),
        target: action.target_summary(),
        reason: reason.to_string(),
        channel: channel.clone(),
    })
}

fn disarm_approval(
    trace: &TraceRecorder,
    pending: Option<PendingApproval>,
    outcome: &str,
    scope: Option<&str>,
    channel: Option<&str>,
    wait_ms: u64,
    failed: bool,
) {
    let Some(mut pending) = pending else {
        return;
    };
    let answered = matches!(outcome, "approved" | "denied");
    let source = channel.filter(|id| answered && !id.is_empty());
    let channel = source.unwrap_or(pending.channel.as_str());
    pending.span.set_attr("approval.channel", json!(channel));
    pending.span.set_attr("approval.outcome", json!(outcome));
    pending.span.set_attr("wait_ms", json!(wait_ms));
    if let Some(source) = source {
        pending.span.set_attr("approval.source", json!(source));
    }
    if let Some(scope) = scope {
        pending.span.set_attr("approval.scope", json!(scope));
    }
    if failed {
        pending.span.set_status(SpanStatus::Error);
    }
    let mut data = json!({
        "action": pending.action,
        "target": pending.target,
        "reason": pending.reason,
        "channel": channel,
        "outcome": outcome,
        "wait_ms": wait_ms,
    });
    if let Some(source) = source {
        data["source"] = json!(source);
    }
    if let Some(scope) = scope {
        data["scope"] = json!(scope);
    }
    trace.emit_at(
        EventKind::ApprovalResolved,
        pending.span.span_id(),
        pending.span.parent_span_id(),
        data,
    );
    pending.span.finish();
}

pub(crate) fn register_all_capabilities(lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
    let caps: Vec<Box<dyn Capability>> = vec![
        Box::new(FsCapability),
        Box::new(DraftsCapability),
        Box::new(IntrospectCapability),
        Box::new(ShellCapability),
        Box::new(HttpCapability),
        Box::new(McpCapability),
        Box::new(JsonCapability),
        Box::new(JudgeCapability),
        Box::new(PermissionsCapability),
        Box::new(input::InputCapability),
        Box::new(SecretsCapability),
        Box::new(LogCapability),
        Box::new(CheckCapability),
        Box::new(StepCapability),
    ];
    for cap in caps {
        cap.register(lua, Arc::clone(&cx))?;
    }
    Ok(())
}
