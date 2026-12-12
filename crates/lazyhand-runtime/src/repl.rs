use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use lazyhand_format::HarnessPackage;
use lazyhand_policy::{ApprovalChannel, PathResolver, PolicyEngine};
use lazyhand_secrets::Redactor;
use lazyhand_telemetry::{TraceRecorder, TtyProgressSink};
use mlua::chunk::ChunkMode;
use mlua::{Lua, LuaSerdeExt, Value as LuaValue};
use serde_json::Value as JsonValue;
use tokio_util::sync::CancellationToken;

use crate::capabilities::{CapabilityCx, register_all_capabilities};
use crate::engine::{RunMode, Runtime};
use crate::error::RuntimeError;
use crate::strict::{apply_strict_mode, setup_non_strict_package_path};
use crate::stubs::DryRunStubs;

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

impl Runtime {
    /// Build a dry-run Lua REPL session loaded with the harness and capabilities.
    pub fn build_repl_session(
        &self,
        pkg: &HarnessPackage,
        provider_override: Option<String>,
        approval_channel: Option<Arc<dyn ApprovalChannel>>,
    ) -> Result<ReplSession, RuntimeError> {
        let effective = Arc::new(self.resolve_config(pkg, false)?);
        let trace = TraceRecorder::new(Redactor::new());
        trace.add_sink(Arc::new(TtyProgressSink));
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
