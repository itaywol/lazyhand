use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;
use lazyhand_format::{ConfigOverride, EffectiveConfig, HarnessPackage, ParamType, merge_strict};
use lazyhand_policy::{Action, ApprovalChannel, PathResolver, PolicyEngine};
use lazyhand_providers::ProviderRegistry;
use lazyhand_secrets::{Redactor, SecretProvider};
use lazyhand_telemetry::{SpanRecord, SpanStatus, TraceRecorder};
use mlua::chunk::ChunkMode;
use mlua::{Function, HookTriggers, Lua, LuaSerdeExt, Table, Value as LuaValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value as JsonValue, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::capabilities::{CapabilityCx, CheckRecord, TestMockState, register_all_capabilities};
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

        install_config_phase_guards(&lua)?;

        lua.load(&pkg.lua_source.text)
            .set_name(pkg.lua_source.path.as_str())
            .set_mode(ChunkMode::Text)
            .exec()?;

        let ov = captured.lock().unwrap().take().unwrap_or_default();
        Ok(ov)
    }

    /// Resolve effective configuration before `main`, rejecting any Lua loosening override.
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

    pub async fn run(
        &self,
        pkg: &HarnessPackage,
        opts: RunOptions,
    ) -> Result<RunResult, RuntimeError> {
        let run_id = Uuid::new_v4().simple().to_string()[..12].to_string();
        let redactor = Redactor::new();
        let validated = validate_inputs(pkg, &opts.inputs, &redactor)?;
        let effective = Arc::new(self.resolve_config(pkg, opts.no_strict)?);

        let trace = TraceRecorder::new(redactor);
        let trace_id = trace.trace_id().to_string();

        let base_dir = opts
            .work_base_override
            .clone()
            .unwrap_or_else(|| pkg.root.as_std_path().to_path_buf());
        let mut resolver = PathResolver::new(&base_dir, validated.string_map);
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

        if !effective.strict
            && let Err(e) = authorize_disable_strict(&policy, &trace, &run_id).await
        {
            run_span.set_status(SpanStatus::Error);
            run_span.finish();
            return Err(e);
        }

        let enforcer_handle = policy.enforcer().start(opts.cancel.clone());
        let run_cancel = enforcer_handle.cancel.clone();

        let lua = Lua::new();
        if let Some(mem_bytes) = policy.enforcer().memory_limit_bytes() {
            let _ = lua.set_memory_limit(mem_bytes);
        }

        if effective.strict {
            apply_strict_mode(&lua, pkg.root.as_std_path(), Some(trace.clone()))?;
        } else {
            setup_non_strict_package_path(&lua, pkg.root.as_std_path())?;
        }

        let step_ctrl = opts
            .step_mode
            .then(|| Arc::new(StepController::new(opts.step_lines)));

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
            sensitive_input_values: validated.sensitive_values,
        });

        register_all_capabilities(&lua, Arc::clone(&cx))?;

        // `harness.config` is a no-op during top-level load (already resolved), then frozen before `main`.
        let config_frozen = Arc::new(AtomicBool::new(false));
        let cf_clone = Arc::clone(&config_frozen);
        let harness_tbl = lua.create_table()?;
        harness_tbl.set(
            "config",
            lua.create_function(move |_, _: LuaValue| {
                if cf_clone.load(Ordering::SeqCst) {
                    return Err(mlua::Error::RuntimeError(
                        "harness.config() can only be called during the config phase, before harness.main".into(),
                    ));
                }
                Ok(())
            })?,
        )?;
        lua.globals().set("harness", harness_tbl)?;

        lua.load(&pkg.lua_source.text)
            .set_name(pkg.lua_source.path.as_str())
            .set_mode(ChunkMode::Text)
            .exec()?;

        config_frozen.store(true, Ordering::SeqCst);
        install_execution_hook(&lua, run_cancel.clone(), step_ctrl)?;

        let harness_tbl: Table = lua.globals().get("harness")?;
        let main_fn: Function = harness_tbl.get("main").map_err(|_| {
            RuntimeError::Lua("harness.lua must define `function harness.main(inputs)`".into())
        })?;

        let lua_inputs = lua.to_value(&validated.resolved)?;

        let exec_res = tokio::select! {
            _ = run_cancel.cancelled() => Err(RuntimeError::Cancelled),
            res = main_fn.call_async::<LuaValue>(lua_inputs) => match res {
                Ok(val) => Ok(lua.from_value::<JsonValue>(val)?),
                Err(e) => {
                    if run_cancel.is_cancelled() {
                        Err(RuntimeError::Cancelled)
                    } else {
                        Err(RuntimeError::Lua(trace.redactor().redact(&e.to_string())))
                    }
                }
            }
        };

        let checks = cx.checks.lock().unwrap().clone();

        match exec_res {
            Ok(mut outputs) => {
                if let Err(e) = validate_outputs(pkg, &mut outputs, &trace) {
                    run_span.set_status(SpanStatus::Error);
                    run_span.finish();
                    return Err(e);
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
}

fn install_config_phase_guards(lua: &Lua) -> mlua::Result<()> {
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
    Ok(())
}

fn validate_inputs(
    pkg: &HarnessPackage,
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
            return Err(RuntimeError::InputValidation(format!(
                "input `{name}` does not match declared type {:?}",
                spec.param_type
            )));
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

fn validate_outputs(
    pkg: &HarnessPackage,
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
            if spec.sensitive
                && let Some(s) = val.as_str()
            {
                trace.redactor().register_sensitive(s);
            }
        }
    }
    Ok(())
}

async fn authorize_disable_strict(
    policy: &PolicyEngine,
    trace: &TraceRecorder,
    run_id: &str,
) -> Result<(), RuntimeError> {
    let rec = policy
        .authorize(
            Action::DisableStrictMode,
            run_id,
            "Disable strict mode (restores Lua io, os, debug, and native loaders)",
        )
        .await?;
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
    Ok(())
}

fn install_execution_hook(
    lua: &Lua,
    cancel: CancellationToken,
    step_ctrl: Option<Arc<StepController>>,
) -> mlua::Result<()> {
    if step_ctrl.as_ref().is_some_and(|s| s.step_lines()) {
        lua.set_hook(HookTriggers::new().every_line(), move |_lua, debug| {
            if cancel.is_cancelled() {
                return Err(mlua::Error::RuntimeError("run cancelled".into()));
            }
            if let Some(sc) = &step_ctrl {
                let line = debug.current_line().unwrap_or(0);
                let src = debug
                    .source()
                    .short_src
                    .map(|s| s.into_owned())
                    .unwrap_or_default();
                if sc.pause("lua.line", &format!("{src}:{line}")) == StepAction::Quit {
                    cancel.cancel();
                    return Err(mlua::Error::RuntimeError("aborted in --step mode".into()));
                }
            }
            Ok(mlua::VmState::Continue)
        })
    } else {
        // Periodic instruction hook so timeouts/cancellations abort pure-Lua loops.
        lua.set_hook(
            HookTriggers::new().every_nth_instruction(10_000),
            move |_lua, _debug| {
                if cancel.is_cancelled() {
                    return Err(mlua::Error::RuntimeError("run cancelled".into()));
                }
                Ok(mlua::VmState::Continue)
            },
        )
    }
}
