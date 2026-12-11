use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;
use lazyhand_format::{
    merge_strict, ConfigOverride, EffectiveConfig, HarnessPackage,
};
use lazyhand_policy::{Action, ApprovalChannel, PathResolver, PolicyEngine};
use lazyhand_providers::ProviderRegistry;
use lazyhand_secrets::{Redactor, SecretProvider};
use lazyhand_telemetry::{SpanRecord, SpanStatus, TraceRecorder};
use mlua::chunk::ChunkMode;
use mlua::{Function, HookTriggers, Lua, LuaSerdeExt, Table, Value as LuaValue};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as JsonValue};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::capabilities::{
    register_all_capabilities, CapabilityCx, CheckRecord, TestMockState,
};
use crate::error::RuntimeError;
use crate::step::{StepAction, StepController};
use crate::strict::{apply_strict_mode, setup_non_strict_package_path};
use crate::stubs::DryRunStubs;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunMode {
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
}

pub struct RunOptions {
    pub inputs: IndexMap<String, JsonValue>,
    pub mode: RunMode,
    pub provider_override: Option<String>,
    pub no_strict: bool,
    pub stubs: DryRunStubs,
    pub step_mode: bool,
    pub step_lines: bool,
    pub cancel: CancellationToken,
    pub approval_channel: Option<Arc<dyn ApprovalChannel>>,
    pub test_mocks: Option<Arc<TestMockState>>,
    pub work_base_override: Option<PathBuf>,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            inputs: IndexMap::new(),
            mode: RunMode::Normal,
            provider_override: None,
            no_strict: false,
            stubs: DryRunStubs::default(),
            step_mode: false,
            step_lines: false,
            cancel: CancellationToken::new(),
            approval_channel: None,
            test_mocks: None,
            work_base_override: None,
        }
    }
}

pub struct Runtime {
    pub providers: ProviderRegistry,
    pub secrets: Arc<dyn SecretProvider>,
}

impl Runtime {
    pub fn new(providers: ProviderRegistry, secrets: Arc<dyn SecretProvider>) -> Self {
        Self { providers, secrets }
    }

    /// Execute the config phase of `harness.lua` in an isolated strict Lua VM
    /// where capabilities are unavailable, returning the captured `ConfigOverride`.
    pub fn run_config_phase(&self, pkg: &HarnessPackage) -> Result<ConfigOverride, RuntimeError> {
        let lua = Lua::new();
        apply_strict_mode(&lua, pkg.root.as_std_path(), None)?;

        let captured: Arc<Mutex<Option<ConfigOverride>>> = Arc::new(Mutex::new(None));
        let cap_clone = Arc::clone(&captured);

        let harness_tbl = lua.create_table()?;
        let config_fn = lua.create_function(move |lua, val: LuaValue| {
            let ov: ConfigOverride = lua.from_value(val).map_err(|e| {
                mlua::Error::RuntimeError(format!("invalid harness.config{{}} table: {e}"))
            })?;
            *cap_clone.lock().unwrap() = Some(ov);
            Ok(())
        })?;
        harness_tbl.set("config", config_fn)?;
        lua.globals().set("harness", harness_tbl)?;

        // Guard capabilities so calling them at top-level during config phase fails clearly
        for cap_name in ["fs", "shell", "http", "judge", "permissions", "secrets"] {
            let cname = cap_name.to_string();
            let guard = lua.create_table()?;
            let mt = lua.create_table()?;
            let c1 = cname.clone();
            mt.set(
                "__index",
                lua.create_function(move |_, (_t, _k): (LuaValue, LuaValue)| -> mlua::Result<LuaValue> {
                    Err(mlua::Error::RuntimeError(format!(
                        "capability `{c1}` cannot be used during the config phase (call it inside harness.main)"
                    )))
                })?,
            )?;
            let c2 = cname;
            mt.set(
                "__call",
                lua.create_function(move |_, _: mlua::MultiValue| -> mlua::Result<LuaValue> {
                    Err(mlua::Error::RuntimeError(format!(
                        "capability `{c2}` cannot be used during the config phase (call it inside harness.main)"
                    )))
                })?,
            )?;
            guard.set_metatable(Some(mt))?;
            lua.globals().set(cap_name, guard)?;
        }

        lua.load(&pkg.lua_source.text)
            .set_name(pkg.lua_source.path.as_str())
            .set_mode(ChunkMode::Text)
            .exec()?;

        let ov = captured.lock().unwrap().take().unwrap_or_default();
        Ok(ov)
    }

    /// Resolve effective configuration before `main`:
    /// 1. Run config phase to capture `harness.config{}`
    /// 2. Enforce narrowing rule (Lua may only tighten, never loosen)
    /// 3. Apply `--no-strict` flag (which will then require approval)
    pub fn resolve_config(
        &self,
        pkg: &HarnessPackage,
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

    /// Run a harness end-to-end once.
    pub async fn run(
        &self,
        pkg: &HarnessPackage,
        opts: RunOptions,
    ) -> Result<RunResult, RuntimeError> {
        let run_id = Uuid::new_v4().simple().to_string()[..12].to_string();
        let redactor = Redactor::new();

        // 1. Validate inputs, apply defaults, and register sensitive manifest inputs
        let mut resolved_inputs = IndexMap::new();
        let mut input_str_map = HashMap::new();
        let mut sensitive_input_values = HashSet::new();

        for (k, _) in &opts.inputs {
            if !pkg.manifest.inputs.contains_key(k) {
                return Err(RuntimeError::InputValidation(format!(
                    "unknown input `{k}`"
                )));
            }
        }

        for (name, spec) in &pkg.manifest.inputs {
            let val = if let Some(v) = opts.inputs.get(name) {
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
                return Err(RuntimeError::InputValidation(format!(
                    "input `{name}` does not match declared type {:?}",
                    spec.param_type
                )));
            }

            if let Some(s) = val.as_str() {
                if spec.sensitive {
                    redactor.register_sensitive(s);
                    sensitive_input_values.insert(s.to_string());
                }
                input_str_map.insert(name.clone(), s.to_string());
            } else {
                input_str_map.insert(name.clone(), val.to_string());
            }

            resolved_inputs.insert(name.clone(), val);
        }

        // 2. Resolve configuration BEFORE main
        let effective = Arc::new(self.resolve_config(pkg, opts.no_strict)?);

        let trace = TraceRecorder::new(redactor);
        let trace_id = trace.trace_id().to_string();

        let base_dir = opts
            .work_base_override
            .clone()
            .unwrap_or_else(|| pkg.root.as_std_path().to_path_buf());
        let mut resolver = PathResolver::new(&base_dir, input_str_map);
        if opts.mode == RunMode::Test || opts.mode == RunMode::DryRun {
            resolver = resolver.with_unresolved_programs(true);
        }

        let policy = Arc::new(PolicyEngine::from_effective(
            &effective,
            resolver,
            opts.approval_channel,
        ));

        let mut run_span = trace.start_span(
            "lazyhand.run",
            BTreeMap::from([
                ("harness.name".into(), json!(pkg.manifest.name)),
                ("harness.version".into(), json!(pkg.manifest.version)),
                ("run.id".into(), json!(run_id)),
                ("run.mode".into(), json!(opts.mode.as_str())),
                ("config.hash".into(), json!(effective.config_hash)),
                ("strict_mode".into(), json!(effective.strict)),
            ]),
        );

        // 3. If strict mode is turned off (manifest `strict: false` or `--no-strict`),
        //    require explicit approval before starting!
        if !effective.strict {
            let auth = policy
                .authorize(
                    Action::DisableStrictMode,
                    &run_id,
                    "Disable strict mode (restores Lua io, os, debug, and native loaders)",
                )
                .await;
            match auth {
                Ok(rec) => {
                    if let (Some(ch), Some(out)) = (&rec.channel_used, rec.approval_outcome) {
                        let s = trace.start_span(
                            "lazyhand.approval",
                            BTreeMap::from([
                                ("approval.kind".into(), json!("strict.disable")),
                                ("approval.channel".into(), json!(ch)),
                                ("approval.outcome".into(), json!(out.as_str())),
                                ("wait_ms".into(), json!(rec.wait_ms)),
                            ]),
                        );
                        s.finish();
                    }
                }
                Err(e) => {
                    run_span.set_status(SpanStatus::Error);
                    run_span.finish();
                    return Err(RuntimeError::Policy(e));
                }
            }
        }

        // 4. Start timeout enforcer
        let enforcer_handle = policy.enforcer().start(opts.cancel.clone());
        let run_cancel = enforcer_handle.cancel.clone();

        // 5. Build execution Lua VM with effective memory limit and strict mode
        let lua = Lua::new();
        if let Some(mem_bytes) = policy.enforcer().memory_limit_bytes() {
            let _ = lua.set_memory_limit(mem_bytes);
        }

        if effective.strict {
            apply_strict_mode(&lua, pkg.root.as_std_path(), Some(trace.clone()))?;
        } else {
            setup_non_strict_package_path(&lua, pkg.root.as_std_path())?;
        }

        let step_ctrl = if opts.step_mode {
            Some(Arc::new(StepController::new(opts.step_lines)))
        } else {
            None
        };

        let cx = Arc::new(CapabilityCx {
            run_id: run_id.clone(),
            pkg: pkg.clone(),
            effective: Arc::clone(&effective),
            policy: Arc::clone(&policy),
            providers: self.providers.clone(),
            provider_override: opts.provider_override,
            secrets: Arc::clone(&self.secrets),
            trace: trace.clone(),
            cancel: run_cancel.clone(),
            mode: opts.mode,
            stubs: opts.stubs,
            checks: Mutex::new(Vec::new()),
            step_controller: step_ctrl.clone(),
            test_mocks: opts.test_mocks,
            http_client: reqwest::Client::new(),
            sensitive_input_values,
        });

        register_all_capabilities(&lua, Arc::clone(&cx))?;

        // `harness.config` is a no-op during top-level execution phase load (already resolved),
        // then frozen to raise an error if called inside `harness.main`.
        let config_frozen = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cf_clone = Arc::clone(&config_frozen);
        let harness_tbl = lua.create_table()?;
        harness_tbl.set(
            "config",
            lua.create_function(move |_, _: LuaValue| {
                if cf_clone.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(mlua::Error::RuntimeError(
                        "harness.config() can only be called during the config phase, before harness.main".into(),
                    ));
                }
                Ok(())
            })?,
        )?;
        lua.globals().set("harness", harness_tbl)?;

        // Load harness.lua in text mode
        lua.load(&pkg.lua_source.text)
            .set_name(pkg.lua_source.path.as_str())
            .set_mode(ChunkMode::Text)
            .exec()?;

        config_frozen.store(true, std::sync::atomic::Ordering::SeqCst);

        // Optional line hook for cancellation and `--step --step-lines`
        let hook_cancel = run_cancel.clone();
        let hook_step = step_ctrl.clone();
        if hook_step.as_ref().is_some_and(|s| s.step_lines()) {
            lua.set_hook(HookTriggers::new().every_line(), move |_lua, debug| {
                if hook_cancel.is_cancelled() {
                    return Err(mlua::Error::RuntimeError("run cancelled".into()));
                }
                if let Some(sc) = &hook_step {
                    let line = debug.current_line().unwrap_or(0);
                    let src = debug
                        .source()
                        .short_src
                        .map(|s| s.into_owned())
                        .unwrap_or_default();
                    if sc.pause("lua.line", &format!("{src}:{line}")) == StepAction::Quit {
                        hook_cancel.cancel();
                        return Err(mlua::Error::RuntimeError("aborted in --step mode".into()));
                    }
                }
                Ok(mlua::VmState::Continue)
            })?;
        } else {
            // Lightweight instruction hook to abort pure-Lua infinite loops on timeout/cancel
            lua.set_hook(
                HookTriggers::new().every_nth_instruction(10_000),
                move |_lua, _debug| {
                    if hook_cancel.is_cancelled() {
                        return Err(mlua::Error::RuntimeError("run cancelled".into()));
                    }
                    Ok(mlua::VmState::Continue)
                },
            )?;
        }

        let harness_tbl: Table = lua.globals().get("harness")?;
        let main_fn: Function = harness_tbl.get("main").map_err(|_| {
            RuntimeError::Lua("harness.lua must define `function harness.main(inputs)`".into())
        })?;

        let lua_inputs = lua.to_value(&resolved_inputs)?;

        let exec_res = tokio::select! {
            _ = run_cancel.cancelled() => {
                Err(RuntimeError::Cancelled)
            }
            res = main_fn.call_async::<LuaValue>(lua_inputs) => {
                match res {
                    Ok(val) => {
                        let jv: JsonValue = lua.from_value(val)?;
                        Ok(jv)
                    }
                    Err(e) => {
                        if run_cancel.is_cancelled() {
                            Err(RuntimeError::Cancelled)
                        } else {
                            Err(RuntimeError::Lua(trace.redactor().redact(&e.to_string())))
                        }
                    }
                }
            }
        };

        let checks = cx.checks.lock().unwrap().clone();

        match exec_res {
            Ok(mut outputs) => {
                // Validate declared outputs, normalizing empty Lua `{}` tables to `[]` when declared as Array,
                // and register any `sensitive: true` outputs in redactor.
                if let Some(obj) = outputs.as_object_mut() {
                    for (name, spec) in &pkg.manifest.outputs {
                        if let Some(val) = obj.get_mut(name) {
                            if spec.param_type == lazyhand_format::ParamType::Array
                                && val.as_object().is_some_and(|m| m.is_empty())
                            {
                                *val = JsonValue::Array(Vec::new());
                            }
                            if !spec.matches_value(val) {
                                run_span.set_status(SpanStatus::Error);
                                run_span.finish();
                                return Err(RuntimeError::OutputValidation(format!(
                                    "output `{name}` does not match declared type {:?}",
                                    spec.param_type
                                )));
                            }
                            if spec.sensitive {
                                if let Some(s) = val.as_str() {
                                    trace.redactor().register_sensitive(s);
                                }
                            }
                        }
                    }
                }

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
                })
            }
            Err(RuntimeError::Cancelled) => {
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
                })
            }
            Err(err) => {
                let redacted_msg = trace.redactor().redact(&err.to_string());
                run_span.set_status(SpanStatus::Error);
                run_span.set_attr("error", json!(redacted_msg));
                run_span.finish();
                Err(RuntimeError::Lua(redacted_msg))
            }
        }
    }

    /// Build a configured dry-run Lua REPL session with capabilities registered for `lazyhand repl <dir>`.
    pub fn build_repl_session(
        &self,
        pkg: &HarnessPackage,
        provider_override: Option<String>,
        approval_channel: Option<Arc<dyn ApprovalChannel>>,
    ) -> Result<ReplSession, RuntimeError> {
        let effective = Arc::new(self.resolve_config(pkg, false)?);
        let trace = TraceRecorder::new(Redactor::new());
        let resolver = PathResolver::new(pkg.root.as_std_path(), HashMap::new())
            .with_unresolved_programs(true);
        let policy = Arc::new(PolicyEngine::from_effective(
            &effective,
            resolver,
            approval_channel,
        ));

        let lua = Lua::new();
        if effective.strict {
            apply_strict_mode(&lua, pkg.root.as_std_path(), Some(trace.clone()))?;
        } else {
            setup_non_strict_package_path(&lua, pkg.root.as_std_path())?;
        }

        let cx = Arc::new(CapabilityCx {
            run_id: "repl".into(),
            pkg: pkg.clone(),
            effective,
            policy,
            providers: self.providers.clone(),
            provider_override,
            secrets: Arc::clone(&self.secrets),
            trace: trace.clone(),
            cancel: CancellationToken::new(),
            mode: RunMode::DryRun,
            stubs: DryRunStubs::default(),
            checks: Mutex::new(Vec::new()),
            step_controller: None,
            test_mocks: None,
            http_client: reqwest::Client::new(),
            sensitive_input_values: HashSet::new(),
        });

        register_all_capabilities(&lua, cx)?;

        let harness_tbl = lua.create_table()?;
        harness_tbl.set("config", lua.create_function(|_, _: LuaValue| Ok(()))?)?;
        lua.globals().set("harness", harness_tbl)?;

        lua.load(&pkg.lua_source.text)
            .set_name(pkg.lua_source.path.as_str())
            .set_mode(ChunkMode::Text)
            .exec()?;

        Ok(ReplSession { lua, trace })
    }
}

pub struct ReplSession {
    lua: Lua,
    trace: TraceRecorder,
}

impl ReplSession {
    pub fn trace(&self) -> &TraceRecorder {
        &self.trace
    }

    pub async fn eval_line(&self, line: &str) -> Result<Option<String>, RuntimeError> {
        let expr_src = format!("return {line}");
        let chunk = if self
            .lua
            .load(&expr_src)
            .set_mode(ChunkMode::Text)
            .into_function()
            .is_ok()
        {
            self.lua.load(&expr_src).set_mode(ChunkMode::Text)
        } else {
            self.lua.load(line).set_mode(ChunkMode::Text)
        };

        let val: LuaValue = chunk.eval_async().await?;
        match val {
            LuaValue::Nil => Ok(None),
            other => match self.lua.from_value::<JsonValue>(other.clone()) {
                Ok(jv) => Ok(Some(
                    serde_json::to_string_pretty(&jv).unwrap_or_else(|_| jv.to_string()),
                )),
                Err(_) => Ok(Some(format!("{other:?}"))),
            },
        }
    }
}
