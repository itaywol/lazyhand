mod builtins;
mod fs;
mod http;
mod judge;
mod permissions;
mod shell;

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};

use lazyhand_format::{EffectiveConfig, HarnessPackage};
use lazyhand_policy::{Action, PolicyEngine};
use lazyhand_providers::ProviderRegistry;
use lazyhand_secrets::{SecretProvider, SecretRef};
use lazyhand_telemetry::{TraceRecorder, emit_tty_progress};
use mlua::{Lua, MetaMethod, Table, UserData, UserDataMethods, Value as LuaValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value as JsonValue, json};
use tokio_util::sync::CancellationToken;

use crate::engine::RunMode;
use crate::step::{StepAction, StepController};
use crate::stubs::{DryRunStubs, HttpStub, ShellStub};

use builtins::{CheckCapability, JsonCapability, LogCapability, SecretsCapability, StepCapability};
use fs::FsCapability;
use http::HttpCapability;
use judge::JudgeCapability;
use permissions::PermissionsCapability;
use shell::ShellCapability;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckRecord {
    pub name: String,
    pub passed: bool,
    pub details: JsonValue,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CallCounts {
    pub judge: u32,
    pub shell: u32,
    pub http: u32,
    pub approvals: u32,
    pub fs_read: u32,
    pub fs_write: u32,
}

#[derive(Debug, Default)]
pub struct TestMockState {
    pub shell_mocks: Mutex<Vec<ShellStub>>,
    pub http_mocks: Mutex<Vec<HttpStub>>,
    pub calls: Mutex<CallCounts>,
}

impl TestMockState {
    pub fn reset_calls(&self) {
        *self.calls.lock().unwrap() = CallCounts::default();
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
    pub(crate) pkg: HarnessPackage,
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
}

impl CapabilityCx {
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

    pub(crate) fn record_approval_span(
        &self,
        kind: &str,
        channel: &str,
        outcome: &str,
        wait_ms: u64,
    ) {
        let s = self.trace.start_span(
            "lazyhand.approval",
            BTreeMap::from([
                ("approval.kind".into(), JsonValue::String(kind.into())),
                ("approval.channel".into(), JsonValue::String(channel.into())),
                ("approval.outcome".into(), JsonValue::String(outcome.into())),
                ("wait_ms".into(), json!(wait_ms)),
            ]),
        );
        s.finish();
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
            self.policy
                .authorize(
                    sec_action,
                    &self.run_id,
                    &format!("use secret `{}` in {purpose} `{k}`", sref.name),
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

pub(super) fn tty_progress(mode: RunMode, line: &str) {
    if mode == RunMode::Test {
        return;
    }
    emit_tty_progress(line);
}

pub(crate) fn register_all_capabilities(lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
    let caps: Vec<Box<dyn Capability>> = vec![
        Box::new(FsCapability),
        Box::new(ShellCapability),
        Box::new(HttpCapability),
        Box::new(JsonCapability),
        Box::new(JudgeCapability),
        Box::new(PermissionsCapability),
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
