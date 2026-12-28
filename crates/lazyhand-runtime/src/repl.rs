use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use lazyhand_format::{WorkflowPackage, Workspace};
use lazyhand_policy::{ApprovalChannel, PolicyEngine};
use lazyhand_secrets::Redactor;
use lazyhand_telemetry::{MemoryEventSink, TraceRecorder, TtyProgressSink};
use mlua::chunk::ChunkMode;
use mlua::{Lua, LuaSerdeExt, Value as LuaValue};
use serde_json::Value as JsonValue;
use tokio_util::sync::CancellationToken;

use crate::capabilities::subworkflow::install_workflow_run;
use crate::capabilities::{CapabilityCx, install_fault_guards, register_all_capabilities};
use crate::engine::{ExecutionContext, RunMode, Runtime};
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
    /// Build a dry-run Lua REPL session loaded with the workflow and capabilities.
    pub fn build_repl_session(
        &self,
        pkg: &WorkflowPackage,
        provider_override: Option<String>,
        approval_channel: Option<Arc<dyn ApprovalChannel>>,
    ) -> Result<ReplSession, RuntimeError> {
        self.build_repl_session_with_context(pkg, provider_override, approval_channel, None)
    }

    /// Build a REPL session bound to an execution target.
    pub fn build_repl_session_with_context(
        &self,
        pkg: &WorkflowPackage,
        provider_override: Option<String>,
        approval_channel: Option<Arc<dyn ApprovalChannel>>,
        execution: Option<Arc<ExecutionContext>>,
    ) -> Result<ReplSession, RuntimeError> {
        let effective = Arc::new(self.resolve_config(pkg, false)?);
        if execution.as_ref().is_some_and(|ctx| ctx.restricted) && !effective.strict {
            return Err(crate::engine::restricted_strict_error());
        }
        let trace = TraceRecorder::new(Redactor::new());
        trace.add_sink(Arc::new(TtyProgressSink));
        let events = MemoryEventSink::new();
        trace.add_sink(Arc::new(events.clone()));
        let workspace = Workspace::discover(pkg.root.as_std_path());
        let resolver = crate::engine::path_resolver_for_run(
            pkg,
            workspace.as_ref(),
            None,
            None,
            HashMap::new(),
            execution.as_deref(),
        )
        .with_unresolved_programs(true);
        let mut engine = PolicyEngine::from_effective(
            &effective,
            resolver,
            approval_channel.clone(),
            pkg.root.as_std_path(),
        )
        .map_err(RuntimeError::ApprovalScript)?;
        crate::capabilities::prepare_prompts(&mut engine, trace.clone());
        engine.set_identity(&pkg.manifest.name, ".", pkg.root.as_std_path());
        if let Some(ctx) = execution.as_ref()
            && ctx.restricted
        {
            let drafts = ctx.drafts_dir(workspace.as_ref());
            engine.restrict_project(
                &ctx.run_dir,
                pkg.root.as_std_path(),
                drafts.as_deref(),
                None,
                None,
            );
        }
        let policy = Arc::new(engine);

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
            depth: 0,
            max_depth: 0,
            workflow_dir: ".".into(),
            approval_channel,
            terminal_channel: None,
            companion_channel: None,
            nested_grants: Mutex::new(Vec::new()),
            work_base: None,
            execution,
            consent: None,
            protected_roots: vec![pkg.root.as_std_path().to_path_buf()],
            workspace,
            events,
            events_flow: false,
            events_locals: false,
            flow_line_cap: 0,
            mcp: crate::capabilities::mcp::load_hub(
                pkg.root.as_std_path(),
                Arc::clone(&self.secrets),
            ),
            mcp_state: Mutex::new(crate::capabilities::mcp::McpState::default()),
            pending_fault: Mutex::new(None),
            raised_detail: Mutex::new(None),
            resume: None,
            debug: false,
            step_outputs: Mutex::new(std::collections::BTreeMap::new()),
        });

        register_all_capabilities(&lua, Arc::clone(&cx))?;

        let workflow_tbl = lua.create_table()?;
        workflow_tbl.set("config", lua.create_function(|_, _: LuaValue| Ok(()))?)?;
        install_workflow_run(&lua, &workflow_tbl, Arc::clone(&cx))?;
        lua.globals().set("workflow", workflow_tbl)?;
        install_fault_guards(&lua, &cx)?;

        lua.load(&pkg.lua_source.text)
            .set_name(pkg.lua_chunk_name())
            .set_mode(ChunkMode::Text)
            .exec()?;

        Ok(ReplSession { lua, trace })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use camino::Utf8Path;
    use lazyhand_format::WorkflowPackage;
    use lazyhand_providers::ProviderRegistry;
    use lazyhand_secrets::MapSecretProvider;

    use super::*;
    use crate::engine::ExecutionContext;

    fn write_pkg(dir: &std::path::Path, manifest: &str) -> WorkflowPackage {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("manifest.yaml"), manifest).unwrap();
        std::fs::write(
            dir.join("workflow.lua"),
            "function workflow.main() return {} end\n",
        )
        .unwrap();
        WorkflowPackage::load(Utf8Path::from_path(dir).unwrap()).unwrap()
    }

    #[test]
    fn restricted_repl_denies_non_strict() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        let project = tmp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let pkg = write_pkg(
            &source,
            "schema: lazyhand/1\nname: loose-repl\nversion: 0.1.0\nstrict: false\n",
        );
        let ctx = ExecutionContext::resolve(&source, &project, Some(&project), false).unwrap();
        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let err = rt
            .build_repl_session_with_context(&pkg, None, None, Some(Arc::new(ctx)))
            .err()
            .expect("restricted REPL must reject non-strict Lua");
        assert!(
            err.to_string()
                .contains("restricted project runs require strict mode"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn legacy_repl_session_still_builds() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = write_pkg(
            tmp.path(),
            "schema: lazyhand/1\nname: repl-legacy\nversion: 0.1.0\n",
        );
        let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
        let repl = rt.build_repl_session(&pkg, None, None).unwrap();
        assert_eq!(repl.eval_line("1 + 2").await.unwrap(), Some("3".into()));
    }
}
