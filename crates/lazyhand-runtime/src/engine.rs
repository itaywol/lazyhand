use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;
use lazyhand_format::{
    ConfigOverride, DurationSpec, EffectiveConfig, GrantPersistRequest, GrantSpec, LimitsSpec,
    ParamType, WorkflowPackage, Workspace, merge_strict,
};
use lazyhand_policy::{
    Action, ApprovalChannel, BoundedEnforcer, HostEnforcer, LimitEnforcer, PolicyEngine,
    RecordedGrant, constrain_grants, narrow_limits,
};
use lazyhand_providers::ProviderRegistry;
use lazyhand_secrets::{Redactor, SecretProvider};
use lazyhand_telemetry::{EventSink, MemoryEventSink, SpanRecord, SpanStatus, TraceRecorder};
use mlua::chunk::ChunkMode;
use mlua::{Function, HookTriggers, Lua, LuaSerdeExt, Table, Value as LuaValue, VmState};
use serde::{Deserialize, Serialize};
use serde_json::{Value as JsonValue, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::capabilities::agent::install_agent;
use crate::capabilities::subworkflow::install_workflow_run;
use crate::capabilities::{
    CapabilityCx, CheckRecord, TestMockState, authorize_with_events, install_fault_guards,
    register_all_capabilities,
};
use crate::error::RuntimeError;
use crate::observe::{FlowTracing, SourceCache, install_debug_locals, install_runtime_hook};
use crate::step::StepController;
use crate::strict::{apply_strict_mode, setup_non_strict_package_path};
use crate::stubs::DryRunStubs;

pub(crate) mod execution;
mod persistence;
pub use execution::ExecutionContext;
use execution::canonical_path_string;
pub(crate) use execution::path_resolver_for_run;
use persistence::promote_grants;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunMode {
    #[default]
    Normal,
    DryRun,
    Test,
}

impl RunMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            RunMode::Normal => "normal",
            RunMode::DryRun => "dry-run",
            RunMode::Test => "test",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    Ok,
    Error,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunResult {
    pub run_id: String,
    pub trace_id: String,
    pub status: RunStatus,
    pub outputs: JsonValue,
    pub checks: Vec<CheckRecord>,
    pub effective: EffectiveConfig,
    pub spans: Vec<SpanRecord>,
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_detail: Option<JsonValue>,
    /// Grants approved or proposed during this run, including nested workflows.
    pub recorded_grants: Vec<RecordedGrant>,
}

/// Default recursion ceiling for [`crate::capabilities`] `workflow.run`.
pub const DEFAULT_WORKFLOW_DEPTH: u32 = 8;

pub(crate) fn effective_max_depth(value: u32) -> u32 {
    if value == 0 {
        DEFAULT_WORKFLOW_DEPTH
    } else {
        value
    }
}

#[derive(Default)]
pub struct RunOptions {
    pub inputs: IndexMap<String, JsonValue>,
    pub mode: RunMode,
    pub provider_override: Option<String>,
    pub no_strict: bool,
    pub stubs: DryRunStubs,
    pub step_mode: bool,
    pub step_lines: bool,
    pub cancel: CancellationToken,
    /// When set, the run uses this id instead of generating one.
    pub run_id: Option<String>,
    pub approval_channel: Option<Arc<dyn ApprovalChannel>>,
    /// Replace terminal prompts without overriding automated or scripted channels.
    pub terminal_channel: Option<Arc<dyn lazyhand_policy::InteractionChannel>>,
    /// Asked together with each terminal leg. Terminal replacement keeps this leg.
    pub companion_channel: Option<Arc<dyn lazyhand_policy::InteractionChannel>>,
    pub test_mocks: Option<Arc<TestMockState>>,
    pub work_base_override: Option<PathBuf>,
    /// Snapshot or other workflow package root used only for `workflow://` paths.
    pub workflow_root_override: Option<PathBuf>,
    /// Shared execution target. Children inherit this unchanged.
    pub execution: Option<Arc<ExecutionContext>>,
    /// Host consent for a restricted or authoring run. Absent means no personal grants.
    pub consent: Option<Arc<crate::consent::ProjectConsent>>,
    /// Authoring destination session. When set, binds drafts after plan approval.
    pub authoring_session: Option<Arc<crate::AuthoringSession>>,
    /// Subscribers for the versioned graph event stream.
    pub event_sinks: Vec<Arc<dyn EventSink>>,
    /// Emit `flow.line`, `flow.call`, and `flow.return` while `main` runs.
    pub events_flow: bool,
    /// Attach a redacted locals map to each `flow.line` event. Implies [`Self::events_flow`].
    pub events_locals: bool,
    /// Maximum `flow.line` events per run. `0` uses the default of 10_000.
    pub flow_line_cap: u32,
    /// `0` means [`DEFAULT_WORKFLOW_DEPTH`].
    pub max_depth: u32,
    pub step_controller: Option<Arc<StepController>>,
    /// Interactive confirmation. Absent means grants stay ephemeral.
    pub on_pending_grants: Option<GrantPersistCallback>,
    /// Workflow roots whose `manifest.yaml` and `overrides/` Lua must not write.
    pub protected_roots: Vec<std::path::PathBuf>,
    /// Explicit workspace. When unset, the runtime walks up to `lazyhand.toml`.
    pub workspace: Option<Workspace>,
    /// Shared redactor. When unset, the run creates one.
    pub redactor: Option<Redactor>,
    /// Parent trace. When set, this run shares `trace_id`, sinks, and the span stack.
    pub(crate) shared_trace: Option<TraceRecorder>,
    pub(crate) depth: u32,
    pub(crate) parent_limits: Option<LimitsSpec>,
    pub(crate) parent_enforcer: Option<Arc<dyn LimitEnforcer>>,
    pub(crate) parent_policy: Option<Arc<PolicyEngine>>,
    pub(crate) approval_tag: Option<String>,
    /// Workflow directory relative to the top-level run. Empty means `.`.
    pub(crate) workflow_dir: String,
    pub(crate) allow_grants: Option<Vec<GrantSpec>>,
    pub(crate) timeout_cap: Option<DurationSpec>,
    /// Shared in-memory workflow collector. Nested runs reuse the parent's sink.
    pub(crate) event_memory: Option<MemoryEventSink>,
    /// Seed completed steps and start live execution at `start_live_at`.
    pub resume: Option<crate::ResumePlan>,
    /// Pause before each `step()` for Continue / Override / Skip / Abort.
    pub debug: bool,
}

pub type GrantPersistCallback =
    Arc<dyn Fn(&[RecordedGrant]) -> Vec<GrantPersistRequest> + Send + Sync>;

pub struct Runtime {
    pub providers: ProviderRegistry,
    pub secrets: Arc<dyn SecretProvider>,
}

struct ValidatedInputs {
    resolved: IndexMap<String, JsonValue>,
    string_map: HashMap<String, String>,
    sensitive_values: HashSet<String>,
}

impl Runtime {
    pub fn new(providers: ProviderRegistry, secrets: Arc<dyn SecretProvider>) -> Self {
        Self { providers, secrets }
    }

    /// Execute the pre-`main` config phase in an isolated strict Lua VM without capabilities.
    pub fn run_config_phase(&self, pkg: &WorkflowPackage) -> Result<ConfigOverride, RuntimeError> {
        load_config_phase_vm(pkg, None).map(|(_, ov)| ov)
    }

    /// Resolve effective configuration before `main`, rejecting any Lua loosening override.
    pub fn resolve_config(
        &self,
        pkg: &WorkflowPackage,
        no_strict_flag: bool,
    ) -> Result<EffectiveConfig, RuntimeError> {
        let ov = self.run_config_phase(pkg)?;
        let (mut effective, _report) = merge_strict(&pkg.manifest, ov)?;
        if no_strict_flag {
            effective.strict = false;
            effective.recompute_hash();
        }
        Ok(effective)
    }

    pub async fn run(
        &self,
        pkg: &WorkflowPackage,
        opts: RunOptions,
    ) -> Result<RunResult, RuntimeError> {
        if opts.authoring_session.is_some()
            && (!opts
                .execution
                .as_ref()
                .is_some_and(|ctx| ctx.authoring && ctx.restricted)
                || opts.mode != RunMode::Normal
                || opts.depth != 0)
        {
            return Err(RuntimeError::InputValidation(
                "authoring requires a restricted top-level run".into(),
            ));
        }
        let run_id = opts.run_id.clone().unwrap_or_else(|| {
            let generated = Uuid::new_v4().simple().to_string();
            generated[..12.min(generated.len())].to_string()
        });
        let trace = match opts.shared_trace.clone() {
            Some(trace) => trace,
            None => {
                let redactor = opts.redactor.clone().unwrap_or_default();
                let trace = TraceRecorder::new(redactor);
                for sink in &opts.event_sinks {
                    trace.add_sink(Arc::clone(sink));
                }
                trace
            }
        };
        let _restore_run_id = opts.shared_trace.is_some().then(|| RunIdGuard {
            trace: trace.clone(),
            previous: trace.run_id(),
        });
        trace.set_run_id(&run_id);
        let workspace = opts.workspace.clone().or_else(|| {
            opts.workflow_root_override
                .is_none()
                .then(|| Workspace::discover(pkg.root.as_std_path()))
                .flatten()
        });
        let events = opts.event_memory.clone().unwrap_or_default();
        if opts.event_memory.is_none() {
            trace.add_sink(Arc::new(events.clone()));
        }
        let validated = validate_inputs(pkg, &opts.inputs, trace.redactor())?;
        let mut resolved = self.resolve_config(pkg, opts.no_strict)?;
        if (opts
            .execution
            .as_ref()
            .is_some_and(|execution| execution.restricted)
            || opts.authoring_session.is_some())
            && !resolved.strict
        {
            return Err(restricted_strict_error());
        }
        if let Some(parent) = &opts.parent_limits {
            resolved.limits = narrow_limits(parent, &resolved.limits);
        }
        if let Some(allow) = &opts.allow_grants {
            resolved.grants = constrain_grants(&resolved.grants, allow);
        }
        if let Some(cap) = opts.timeout_cap
            && cap < resolved.limits.timeout
        {
            resolved.limits.timeout = cap;
        }
        if let Some(consent) = &opts.consent {
            let execution = opts.execution.as_ref().ok_or_else(|| {
                RuntimeError::InputValidation("project consent requires an execution target".into())
            })?;
            if opts.depth == 0
                && !consent
                    .matches_run(pkg, execution, &resolved, opts.provider_override.as_deref())
                    .map_err(RuntimeError::InputValidation)?
            {
                return Err(RuntimeError::InputValidation(
                    "workflow or project settings changed after consent; review again".into(),
                ));
            }
            let mut extra = consent.personal_grants(pkg, &resolved);
            if let Some(allow) = &opts.allow_grants {
                extra = constrain_grants(&extra, allow);
            }
            resolved.grants.extend(extra);
        }
        resolved.recompute_hash();
        let effective = Arc::new(resolved);
        let trace_id = trace.trace_id().to_string();

        let mut resolver = path_resolver_for_run(
            pkg,
            workspace.as_ref(),
            opts.work_base_override.as_deref(),
            opts.workflow_root_override.as_deref(),
            validated.string_map,
            opts.execution.as_deref(),
        );
        if opts.mode == RunMode::Test || opts.mode == RunMode::DryRun {
            resolver = resolver.with_unresolved_programs(true);
        }
        let run_dir = canonical_path_string(resolver.base_dir());
        let workflow_source = canonical_path_string(pkg.root.as_std_path());

        let host = HostEnforcer::new(&effective.limits, &resolver);
        let enforcer: Arc<dyn LimitEnforcer> = if let Some(parent) = opts.parent_enforcer.clone() {
            Arc::new(BoundedEnforcer::new(host, parent))
        } else {
            Arc::new(host)
        };
        let mut engine = PolicyEngine::new(
            &effective.grants,
            &effective.approvals,
            resolver,
            Arc::clone(&enforcer),
            opts.approval_channel.clone(),
            pkg.root.as_std_path(),
        )
        .map_err(RuntimeError::ApprovalScript)?;
        crate::capabilities::prepare_prompts(&mut engine, trace.clone());
        engine.set_cancel(opts.cancel.clone());
        engine.set_allow_persist(opts.mode == RunMode::Normal);
        if let Some(channel) = &opts.companion_channel {
            engine.attach_companion(Arc::clone(channel));
        }
        if let Some(channel) = &opts.terminal_channel {
            engine.replace_terminal_channel(Arc::clone(channel));
        }
        engine.set_identity(
            &pkg.manifest.name,
            &opts.workflow_dir,
            pkg.root.as_std_path(),
        );
        if let Some(tag) = &opts.approval_tag {
            engine.set_approval_tag(tag.clone());
        }
        if let Some(sandbox) = opts.parent_enforcer.clone() {
            engine.set_sandbox(sandbox);
        }
        if let Some(execution) = opts.execution.as_ref()
            && execution.restricted
        {
            let ceiling_root = opts
                .work_base_override
                .as_deref()
                .unwrap_or(&execution.run_dir);
            let package_root = opts
                .workflow_root_override
                .as_deref()
                .or(opts.work_base_override.as_deref())
                .unwrap_or(pkg.root.as_std_path());
            let test_drafts = if opts.mode == RunMode::Test {
                opts.work_base_override
                    .as_ref()
                    .map(|base| base.join(lazyhand_format::DRAFTS_DIR))
            } else {
                None
            };
            engine.restrict_project(
                ceiling_root,
                package_root,
                test_drafts.as_deref(),
                opts.parent_policy.clone(),
                opts.allow_grants.as_deref(),
            );
        }
        if let Some(session) = opts.authoring_session.as_ref() {
            engine.restrict_authoring(session.binding());
        } else if opts
            .execution
            .as_ref()
            .is_some_and(|execution| execution.restricted && execution.authoring)
        {
            engine.restrict_authoring(Arc::new(std::sync::OnceLock::new()));
        }
        let policy = Arc::new(engine);

        let workflow_path = if opts.workflow_dir.is_empty() {
            pkg.trace_path(workspace.as_ref())
        } else {
            opts.workflow_dir.clone()
        };
        let mut run_span = trace.start_span(
            "lazyhand.run",
            BTreeMap::from([
                ("workflow.name".into(), json!(pkg.manifest.name)),
                ("workflow.path".into(), json!(workflow_path)),
                ("workflow.version".into(), json!(pkg.manifest.version)),
                ("workflow.source".into(), json!(workflow_source)),
                ("run.id".into(), json!(run_id)),
                ("run.dir".into(), json!(run_dir)),
                ("run.mode".into(), json!(opts.mode.as_str())),
                (
                    "run.authoring".into(),
                    json!(opts.authoring_session.is_some()),
                ),
                ("config.hash".into(), json!(effective.config_hash)),
                (
                    "workflow.hash".into(),
                    json!(crate::current_workflow_hash(pkg).unwrap_or_default()),
                ),
                ("strict_mode".into(), json!(effective.strict)),
                (
                    "inputs".into(),
                    serde_json::to_value(&validated.resolved).unwrap_or(JsonValue::Null),
                ),
            ]),
        );

        if let Some(author) = &opts.authoring_session {
            let provider = opts
                .provider_override
                .as_ref()
                .or(effective.providers.default.as_ref());
            run_span.set_attr("authoring.provider", json!(provider));
            run_span.set_attr("authoring.from", json!(author.revision_path()));
            if let Some(execution) = &opts.execution {
                run_span.set_attr("authoring.roles", json!(execution.roles));
            }
        }
        let enforcer_handle = policy.enforcer().start(opts.cancel.clone());
        let run_cancel = enforcer_handle.cancel.clone();

        if !effective.strict {
            let strict = authorize_disable_strict(&policy, &trace, &run_id);
            tokio::pin!(strict);
            let result = tokio::select! {
                result = &mut strict => result,
                _ = run_cancel.cancelled() => {
                    let _ = tokio::time::timeout(
                        lazyhand_policy::PROMPT_CLEANUP_CAP,
                        &mut strict,
                    )
                    .await;
                    Err(RuntimeError::Cancelled)
                }
            };
            if let Err(e) = result {
                run_span.set_status(if run_cancel.is_cancelled() {
                    SpanStatus::Cancelled
                } else {
                    SpanStatus::Error
                });
                run_span.finish();
                return Err(e);
            }
        }

        let lua = Lua::new();
        if let Some(mem_bytes) = policy.enforcer().memory_limit_bytes() {
            let _ = lua.set_memory_limit(mem_bytes);
        }

        let events_flow = opts.events_flow || opts.events_locals;
        let debug_locals = if events_flow && opts.events_locals {
            Some(install_debug_locals(&lua).map_err(|e| RuntimeError::Lua(e.to_string()))?)
        } else {
            None
        };

        if effective.strict {
            apply_strict_mode(&lua, pkg.root.as_std_path(), Some(trace.clone()))?;
        } else {
            setup_non_strict_package_path(&lua, pkg.root.as_std_path())?;
        }

        let step_ctrl = opts.step_controller.clone().or_else(|| {
            opts.step_mode
                .then(|| Arc::new(StepController::new(opts.step_lines)))
        });

        let cx = Arc::new(CapabilityCx {
            run_id: run_id.clone(),
            pkg: pkg.clone(),
            effective: Arc::clone(&effective),
            policy: Arc::clone(&policy),
            providers: self.providers.clone(),
            provider_override: opts.provider_override.clone(),
            secrets: Arc::clone(&self.secrets),
            trace: trace.clone(),
            cancel: run_cancel.clone(),
            mode: opts.mode,
            stubs: opts.stubs.clone(),
            checks: Mutex::new(Vec::new()),
            step_controller: step_ctrl.clone(),
            test_mocks: opts.test_mocks.clone(),
            http_client: reqwest::Client::new(),
            sensitive_input_values: validated.sensitive_values,
            depth: opts.depth,
            max_depth: effective_max_depth(opts.max_depth),
            workflow_dir: if opts.workflow_dir.is_empty() {
                ".".into()
            } else {
                opts.workflow_dir.clone()
            },
            approval_channel: opts.approval_channel.clone(),
            terminal_channel: opts.terminal_channel.clone(),
            companion_channel: opts.companion_channel.clone(),
            nested_grants: Mutex::new(Vec::new()),
            work_base: opts.work_base_override.clone(),
            execution: opts.execution.clone(),
            consent: opts.consent.clone(),
            authoring_session: opts.authoring_session.clone(),
            workspace,
            events,
            events_flow,
            events_locals: opts.events_locals,
            flow_line_cap: opts.flow_line_cap,
            mcp: crate::capabilities::mcp::load_hub(
                pkg.root.as_std_path(),
                Arc::clone(&self.secrets),
            ),
            mcp_state: Mutex::new(crate::capabilities::mcp::McpState::default()),
            pending_fault: Mutex::new(None),
            raised_detail: Mutex::new(None),
            resume: opts.resume.clone(),
            debug: opts.debug,
            step_outputs: Mutex::new(BTreeMap::new()),
            protected_roots: {
                let mut roots = opts.protected_roots.clone();
                let own = pkg.root.as_std_path().to_path_buf();
                if !roots.iter().any(|root| root == &own) {
                    roots.push(own);
                }
                roots
            },
        });

        register_all_capabilities(&lua, Arc::clone(&cx))?;
        install_agent(&lua, Arc::clone(&cx))?;

        // `workflow.config` is a no-op during top-level load (already resolved), then frozen before `main`.
        let config_frozen = Arc::new(AtomicBool::new(false));
        let cf_clone = Arc::clone(&config_frozen);
        let workflow_tbl = lua.create_table()?;
        workflow_tbl.set(
            "config",
            lua.create_function(move |_, _: LuaValue| {
                if cf_clone.load(Ordering::SeqCst) {
                    return Err(mlua::Error::RuntimeError(
                        "workflow.config() can only be called during the config phase, before workflow.main".into(),
                    ));
                }
                Ok(())
            })?,
        )?;
        install_workflow_run(&lua, &workflow_tbl, Arc::clone(&cx))?;
        lua.globals().set("workflow", workflow_tbl)?;
        install_fault_guards(&lua, &cx)?;

        let chunk_name = pkg.lua_chunk_name();
        lua.load(&pkg.lua_source.text)
            .set_name(&chunk_name)
            .set_mode(ChunkMode::Text)
            .exec()?;

        config_frozen.store(true, Ordering::SeqCst);
        let flow = events_flow.then(|| {
            let cache = SourceCache::new();
            cache.insert_text(&chunk_name, &pkg.lua_source.text);
            FlowTracing::new(
                opts.events_locals,
                opts.flow_line_cap,
                cache,
                debug_locals,
                trace.clone(),
            )
        });
        install_runtime_hook(&lua, run_cancel.clone(), step_ctrl, flow)?;

        let workflow_tbl: Table = lua.globals().get("workflow")?;
        let main_fn: Function = workflow_tbl.get("main").map_err(|_| {
            RuntimeError::Lua(
                "workflow.lua must define global `function workflow.main(inputs)` (use the pre-registered global `workflow`, do not redeclare `local workflow = {}`)"
                    .into(),
            )
        })?;

        let lua_inputs = lua.to_value(&validated.resolved)?;

        let call = main_fn.call_async::<LuaValue>(lua_inputs);
        tokio::pin!(call);
        let mut exec_res = tokio::select! {
            res = &mut call => match res {
                Ok(val) => match lua.from_value::<JsonValue>(val) {
                    Ok(outputs) => Ok(outputs),
                    Err(err) => Err(RuntimeError::Lua(trace.redactor().redact(&err.to_string()))),
                },
                Err(e) => {
                    if run_cancel.is_cancelled() {
                        Err(RuntimeError::Cancelled)
                    } else {
                        Err(RuntimeError::Lua(trace.redactor().redact(&e.to_string())))
                    }
                }
            },
            _ = run_cancel.cancelled() => {
                let _ = tokio::time::timeout(lazyhand_policy::PROMPT_CLEANUP_CAP, &mut call).await;
                Err(RuntimeError::Cancelled)
            }
        };

        let checks = cx.checks.lock().unwrap().clone();
        let nested = cx.nested_grants.lock().unwrap().clone();
        let recorded_grants =
            promote_grants(&trace, &policy, &nested, &opts, run_cancel.is_cancelled());

        if let Ok(outputs) = &mut exec_res
            && let Err(err) = validate_outputs(pkg, outputs, &trace)
        {
            if opts.authoring_session.is_none() {
                run_span.set_attr("outputs", outputs.take());
                run_span.set_status(SpanStatus::Error);
                run_span.finish();
                return Err(err);
            }
            exec_res = Err(err);
        }
        match exec_res {
            Ok(outputs) => {
                run_span.set_attr("outputs", outputs.clone());
                run_span.set_status(SpanStatus::Ok);
                run_span.finish();

                Ok(RunResult {
                    run_id,
                    trace_id,
                    status: RunStatus::Ok,
                    outputs,
                    checks,
                    effective: (*effective).clone(),
                    spans: trace.spans(),
                    error: None,
                    error_detail: None,
                    recorded_grants,
                })
            }
            Err(RuntimeError::Cancelled) => {
                run_span.set_attr("outputs", JsonValue::Null);
                run_span.set_status(SpanStatus::Cancelled);
                run_span.finish();
                Ok(RunResult {
                    run_id,
                    trace_id,
                    status: RunStatus::Cancelled,
                    outputs: JsonValue::Null,
                    checks,
                    effective: (*effective).clone(),
                    spans: trace.spans(),
                    error: Some("run cancelled".into()),
                    error_detail: None,
                    recorded_grants,
                })
            }
            Err(err) => {
                let message = match &err {
                    RuntimeError::Lua(message) => message.clone(),
                    other => trace.redactor().redact(&other.to_string()),
                };
                run_span.set_attr("outputs", JsonValue::Null);
                run_span.set_attr("error", json!(message));
                run_span.set_status(SpanStatus::Error);
                run_span.finish();
                Ok(RunResult {
                    run_id,
                    trace_id,
                    status: RunStatus::Error,
                    outputs: JsonValue::Null,
                    checks,
                    effective: (*effective).clone(),
                    spans: trace.spans(),
                    error: Some(message),
                    error_detail: cx.raised_detail.lock().unwrap().clone(),
                    recorded_grants,
                })
            }
        }
    }
}

struct RunIdGuard {
    trace: TraceRecorder,
    previous: String,
}

impl Drop for RunIdGuard {
    fn drop(&mut self) {
        self.trace.set_run_id(&self.previous);
    }
}

pub(crate) fn load_config_phase_vm(
    pkg: &WorkflowPackage,
    instruction_limit: Option<u64>,
) -> Result<(Lua, ConfigOverride), RuntimeError> {
    let lua = Lua::new();
    apply_strict_mode(&lua, pkg.root.as_std_path(), None)?;
    crate::capabilities::register_json(&lua)?;
    lua.globals()
        .set("print", lua.create_function(|_, ()| Ok(()))?)?;

    let captured: Arc<Mutex<Option<ConfigOverride>>> = Arc::new(Mutex::new(None));
    let cap_clone = Arc::clone(&captured);

    let workflow_tbl = lua.create_table()?;
    let config_fn = lua.create_function(move |lua, val: LuaValue| {
        let ov: ConfigOverride = lua.from_value(val).map_err(|e| {
            mlua::Error::RuntimeError(format!("invalid workflow.config{{}} table: {e}"))
        })?;
        *cap_clone.lock().unwrap() = Some(ov);
        Ok(())
    })?;
    workflow_tbl.set("config", config_fn)?;
    lua.globals().set("workflow", workflow_tbl)?;

    install_config_phase_guards(&lua)?;

    if let Some(max_instructions) = instruction_limit {
        let count = Arc::new(AtomicU64::new(0));
        lua.set_global_hook(
            HookTriggers::new().every_nth_instruction(10_000),
            move |_lua, _debug| {
                if count.fetch_add(10_000, Ordering::Relaxed) >= max_instructions {
                    return Err(mlua::Error::RuntimeError(
                        "top-level workflow.lua load exceeded instruction budget; keep work inside workflow.main".into(),
                    ));
                }
                Ok(VmState::Continue)
            },
        )?;
    }

    lua.load(&pkg.lua_source.text)
        .set_name(pkg.lua_chunk_name())
        .set_mode(ChunkMode::Text)
        .exec()?;

    let ov = captured.lock().unwrap().take().unwrap_or_default();
    Ok((lua, ov))
}

pub(crate) fn check_workflow_entrypoint(pkg: &WorkflowPackage) -> Vec<lazyhand_format::Diagnostic> {
    let lua = match load_config_phase_vm(pkg, Some(1_000_000)) {
        Ok((lua, _)) => lua,
        Err(err) => {
            let msg = err.to_string();
            let loc = match crate::strict::parse_lua_error_line(&msg) {
                Some(line) => {
                    lazyhand_format::SourceLocation::with_pos(pkg.lua_source.path.clone(), line, 1)
                }
                None => lazyhand_format::SourceLocation::file(pkg.lua_source.path.clone()),
            };
            return vec![lazyhand_format::Diagnostic::error(
                loc,
                "lua.load_error",
                msg,
            )];
        }
    };

    match lua.globals().get::<LuaValue>("workflow") {
        Ok(LuaValue::Table(tbl)) => match tbl.get::<LuaValue>("main") {
            Ok(LuaValue::Function(_)) => Vec::new(),
            _ => vec![lazyhand_format::Diagnostic::error(
                lazyhand_format::SourceLocation::file(pkg.lua_source.path.clone()),
                "lua.missing_main",
                "workflow.lua must define global `function workflow.main(inputs) ... end`; use the pre-registered global `workflow` table directly and do not redeclare `local workflow = {}`",
            )],
        },
        _ => vec![lazyhand_format::Diagnostic::error(
            lazyhand_format::SourceLocation::file(pkg.lua_source.path.clone()),
            "lua.missing_main",
            "global `workflow` was overwritten; keep the pre-registered global `workflow` table and define `function workflow.main(inputs) ... end`",
        )],
    }
}

fn install_config_phase_guards(lua: &Lua) -> mlua::Result<()> {
    for cap_name in [
        "fs",
        "shell",
        "http",
        "judge",
        "input",
        "permissions",
        "secrets",
        "agent",
        "drafts",
        "introspect",
        "mcp",
    ] {
        let msg = format!(
            "capability `{cap_name}` cannot be used during the config phase (call it inside workflow.main)"
        );
        let guard = lua.create_table()?;
        let mt = lua.create_table()?;
        let m1 = msg.clone();
        mt.set(
            "__index",
            lua.create_function(move |_, _: mlua::MultiValue| -> mlua::Result<LuaValue> {
                Err(mlua::Error::RuntimeError(m1.clone()))
            })?,
        )?;
        mt.set(
            "__call",
            lua.create_function(move |_, _: mlua::MultiValue| -> mlua::Result<LuaValue> {
                Err(mlua::Error::RuntimeError(msg.clone()))
            })?,
        )?;
        guard.set_metatable(Some(mt))?;
        lua.globals().set(cap_name, guard)?;
    }
    Ok(())
}

fn validate_inputs(
    pkg: &WorkflowPackage,
    provided: &IndexMap<String, JsonValue>,
    redactor: &Redactor,
) -> Result<ValidatedInputs, RuntimeError> {
    let mut resolved = IndexMap::new();
    let mut string_map = HashMap::new();
    let mut sensitive_values = HashSet::new();

    for k in provided.keys() {
        if !pkg.manifest.inputs.contains_key(k) {
            return Err(RuntimeError::InputValidation(format!(
                "unknown input `{k}`"
            )));
        }
    }

    for (name, spec) in &pkg.manifest.inputs {
        let val = if let Some(v) = provided.get(name) {
            v.clone()
        } else if let Some(def) = &spec.default {
            def.clone()
        } else if spec.required {
            return Err(RuntimeError::InputValidation(format!(
                "missing required input `{name}`"
            )));
        } else {
            continue;
        };

        if !spec.matches_value(&val) {
            if spec.param_type == ParamType::Array && val.as_object().is_some_and(|m| m.is_empty())
            {
                return Err(RuntimeError::InputValidation(format!(
                    "input `{name}` expects an array, got empty object `{{}}` (an empty Lua table `{{}}` encodes as `{{}}`, not `[]`; use `json.array()` for an empty array)"
                )));
            }
            return Err(RuntimeError::InputValidation(format!(
                "input `{name}` does not match declared type {:?}",
                spec.param_type
            )));
        }
        if let Some(message) = max_chars_error("input", name, spec.max_chars, &val) {
            return Err(RuntimeError::InputValidation(message));
        }

        if let Some(s) = val.as_str() {
            if spec.sensitive {
                redactor.register_sensitive(s);
                sensitive_values.insert(s.to_string());
            }
            string_map.insert(name.clone(), s.to_string());
        } else {
            string_map.insert(name.clone(), val.to_string());
        }

        resolved.insert(name.clone(), val);
    }

    Ok(ValidatedInputs {
        resolved,
        string_map,
        sensitive_values,
    })
}

fn max_chars_error(
    side: &str,
    name: &str,
    limit: Option<usize>,
    value: &JsonValue,
) -> Option<String> {
    let limit = limit?;
    let text = value.as_str()?;
    let actual = text.chars().count();
    (actual > limit).then(|| format!("{side} `{name}` exceeds max_chars ({actual} > {limit})"))
}

fn validate_outputs(
    pkg: &WorkflowPackage,
    outputs: &mut JsonValue,
    trace: &TraceRecorder,
) -> Result<(), RuntimeError> {
    let Some(obj) = outputs.as_object_mut() else {
        return Ok(());
    };

    for (name, spec) in &pkg.manifest.outputs {
        if let Some(val) = obj.get_mut(name) {
            // Lua encodes empty `{}` tables as JSON objects; coerce to `[]` when declared as Array.
            if spec.param_type == ParamType::Array && val.as_object().is_some_and(|m| m.is_empty())
            {
                *val = JsonValue::Array(Vec::new());
            }
            if !spec.matches_value(val) {
                return Err(RuntimeError::OutputValidation(format!(
                    "output `{name}` does not match declared type {:?}",
                    spec.param_type
                )));
            }
            if let Some(message) = max_chars_error("output", name, spec.max_chars, val) {
                return Err(RuntimeError::OutputValidation(message));
            }
            if spec.sensitive
                && let Some(s) = val.as_str()
            {
                trace.redactor().register_sensitive(s);
            }
        }
    }
    Ok(())
}

pub(crate) fn restricted_strict_error() -> RuntimeError {
    RuntimeError::Policy(lazyhand_policy::PermissionError::Denied {
        action: "disable_strict_mode".into(),
        reason: "restricted project runs require strict mode".into(),
    })
}

async fn authorize_disable_strict(
    policy: &PolicyEngine,
    trace: &TraceRecorder,
    run_id: &str,
) -> Result<(), RuntimeError> {
    let action = Action::DisableStrictMode;
    let verdict = policy.evaluate(&action);
    authorize_with_events(
        trace,
        policy,
        action,
        run_id,
        "Disable strict mode (restores Lua io, os, debug, and native loaders)",
        &verdict,
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests;
