use std::collections::VecDeque;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use globset::Glob;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::action::Action;
use crate::interaction::{
    InputStatus, InteractionChannel, InteractionPayload, InteractionRequest, InteractionResponse,
    PersistTarget,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalKind {
    Action,
    Custom,
    DisableStrictMode,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalOutcome {
    Approved,
    #[default]
    Denied,
    Timeout,
    Unavailable,
}

impl ApprovalOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            ApprovalOutcome::Approved => "approved",
            ApprovalOutcome::Denied => "denied",
            ApprovalOutcome::Timeout => "timeout",
            ApprovalOutcome::Unavailable => "unavailable",
        }
    }
}

impl std::fmt::Display for ApprovalOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How long an explicit approval remains in effect.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApprovalScope {
    /// Consumed by the next matching call.
    #[default]
    #[serde(alias = "once")]
    Once,
    /// Kept for every matching call in this run.
    #[serde(alias = "run")]
    Run,
}

impl ApprovalScope {
    pub fn as_str(self) -> &'static str {
        match self {
            ApprovalScope::Once => "once",
            ApprovalScope::Run => "run",
        }
    }
}

/// A channel's answer. `scope` applies when `outcome` is approved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalDecision {
    pub outcome: ApprovalOutcome,
    pub scope: ApprovalScope,
    pub persist: Option<PersistTarget>,
    /// Channel that answered. Absent for automatic or unanswered decisions.
    pub source: Option<String>,
}

impl ApprovalDecision {
    pub fn once(outcome: ApprovalOutcome) -> Self {
        Self {
            outcome,
            scope: ApprovalScope::Once,
            persist: None,
            source: None,
        }
    }

    pub fn approved(scope: ApprovalScope) -> Self {
        Self {
            outcome: ApprovalOutcome::Approved,
            scope,
            persist: None,
            source: None,
        }
    }
}

/// Map a terminal answer to a decision. Empty input and anything unrecognized deny.
pub(crate) fn parse_approval_choice(line: &str) -> ApprovalDecision {
    match line.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => ApprovalDecision::approved(ApprovalScope::Once),
        "a" | "always" => ApprovalDecision::approved(ApprovalScope::Run),
        _ => ApprovalDecision::once(ApprovalOutcome::Denied),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub kind: ApprovalKind,
    pub action: Option<Action>,
    pub reason: String,
    pub run_id: String,
    pub details: Value,
}

/// Terminal prompt: `[y]es once`, `[a]lways` for this run, `[n]o`.
/// Non-interactive stdin is denied immediately.
#[derive(Debug, Clone)]
pub struct TerminalChannel {
    id: String,
    personal: bool,
}

impl TerminalChannel {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            personal: false,
        }
    }

    pub fn project() -> Self {
        Self {
            personal: true,
            ..Self::default()
        }
    }
}

impl Default for TerminalChannel {
    fn default() -> Self {
        Self::new("terminal")
    }
}

/// Terminal leg used when no terminal is attached. Keeps the leg replaceable
/// without answering the interaction, so another leg can still respond.
#[derive(Debug, Clone)]
pub struct UnavailableTerminalChannel {
    id: String,
}

impl UnavailableTerminalChannel {
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into() }
    }
}

#[async_trait]
impl InteractionChannel for UnavailableTerminalChannel {
    fn id(&self) -> &str {
        &self.id
    }

    fn is_terminal(&self) -> bool {
        true
    }

    async fn request(&self, req: InteractionRequest, _deadline: Duration) -> InteractionResponse {
        InteractionResponse::closed_for(&req.payload, false)
    }

    async fn finish(&self, _request_id: &str, _end: crate::PromptEnd) {}
}

#[async_trait]
impl InteractionChannel for TerminalChannel {
    fn id(&self) -> &str {
        &self.id
    }

    fn is_terminal(&self) -> bool {
        true
    }

    fn records_answer(&self) -> bool {
        true
    }

    async fn request(&self, req: InteractionRequest, deadline: Duration) -> InteractionResponse {
        crate::terminal::request(req.payload, deadline, self.personal).await
    }

    async fn finish(&self, _request_id: &str, _end: crate::PromptEnd) {}
}

/// Automatic channel: always returns a fixed decision (`--approve deny` or `--approve allow`).
#[derive(Debug, Clone)]
pub struct AutoChannel {
    id: String,
    outcome: ApprovalOutcome,
}

impl AutoChannel {
    pub fn deny() -> Self {
        Self {
            id: "auto-deny".into(),
            outcome: ApprovalOutcome::Denied,
        }
    }

    pub fn allow() -> Self {
        Self {
            id: "auto-allow".into(),
            outcome: ApprovalOutcome::Approved,
        }
    }

    pub fn new(id: impl Into<String>, outcome: ApprovalOutcome) -> Self {
        Self {
            id: id.into(),
            outcome,
        }
    }
}

#[async_trait]
impl InteractionChannel for AutoChannel {
    fn id(&self) -> &str {
        &self.id
    }

    fn records_answer(&self) -> bool {
        false
    }

    async fn request(&self, req: InteractionRequest, _deadline: Duration) -> InteractionResponse {
        match req.payload {
            InteractionPayload::Approval { .. } => ApprovalDecision::once(self.outcome).into(),
            InteractionPayload::UserInput { .. } => {
                InteractionResponse::unanswered(InputStatus::Unavailable)
            }
            other => InteractionResponse::closed_for(&other, false),
        }
    }

    async fn finish(&self, _request_id: &str, _end: crate::PromptEnd) {}
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptRule {
    pub action: String,
    #[serde(default)]
    pub target_glob: Option<String>,
    pub outcome: ApprovalOutcome,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ApprovalScript {
    #[serde(default)]
    pub default: ApprovalOutcome,
    #[serde(default)]
    pub rules: Vec<ScriptRule>,
}

struct CompiledScriptRule {
    action: String,
    target: Option<globset::GlobMatcher>,
    outcome: ApprovalOutcome,
}

/// Scripted approval channel for tests and `--approve <script.yaml>`.
pub struct ScriptedChannel {
    id: String,
    queue: Mutex<VecDeque<ApprovalOutcome>>,
    inputs: Mutex<VecDeque<(InputStatus, Value)>>,
    rules: Vec<CompiledScriptRule>,
    default: ApprovalOutcome,
}

impl ScriptedChannel {
    pub fn from_queue(outcomes: impl IntoIterator<Item = ApprovalOutcome>) -> Self {
        Self {
            id: "scripted".into(),
            queue: Mutex::new(outcomes.into_iter().collect()),
            inputs: Mutex::default(),
            rules: Vec::new(),
            default: ApprovalOutcome::Denied,
        }
    }

    pub fn from_script(script: ApprovalScript) -> Result<Self, String> {
        Ok(Self {
            id: "scripted".into(),
            queue: Mutex::new(VecDeque::new()),
            inputs: Mutex::default(),
            rules: compile_script_rules(script.rules)?,
            default: script.default,
        })
    }

    pub fn from_file(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("failed to read approval script {}: {e}", path.display()))?;
        let script: ApprovalScript = if path.extension().and_then(|s| s.to_str()) == Some("json") {
            serde_json::from_str(&text)
                .map_err(|e| format!("invalid JSON approval script {}: {e}", path.display()))?
        } else {
            lazyhand_format::yaml::parse_yaml(
                camino::Utf8Path::from_path(path)
                    .unwrap_or_else(|| camino::Utf8Path::new("script.yaml")),
                &text,
                0,
            )
            .map_err(|e| e.to_string())?
        };
        Self::from_script(script)
    }

    pub fn with_inputs(mut self, inputs: impl IntoIterator<Item = (InputStatus, Value)>) -> Self {
        self.inputs = Mutex::new(inputs.into_iter().collect());
        self
    }

    pub(crate) fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }
}

fn compile_script_rules(rules: Vec<ScriptRule>) -> Result<Vec<CompiledScriptRule>, String> {
    let mut compiled = Vec::with_capacity(rules.len());
    for rule in rules {
        if rule.action.is_empty() {
            return Err("approval script rule `action` must be non-empty".into());
        }
        let target = match rule.target_glob.as_deref() {
            None => None,
            Some("") => {
                return Err("approval script `target_glob` must be non-empty when set".into());
            }
            Some(pat) => Some(
                Glob::new(pat)
                    .map_err(|e| format!("invalid approval script target_glob `{pat}`: {e}"))?
                    .compile_matcher(),
            ),
        };
        compiled.push(CompiledScriptRule {
            action: rule.action,
            target,
            outcome: rule.outcome,
        });
    }
    Ok(compiled)
}

fn script_rule_matches(rule: &CompiledScriptRule, action: &Action) -> bool {
    if rule.action != "*" && rule.action != action.kind().to_string() {
        return false;
    }
    match &rule.target {
        None => true,
        Some(matcher) => action
            .glob_targets()
            .iter()
            .any(|target| matcher.is_match(target)),
    }
}

#[async_trait]
impl InteractionChannel for ScriptedChannel {
    fn id(&self) -> &str {
        &self.id
    }

    fn matches_raw_target(&self) -> bool {
        true
    }

    async fn request(&self, req: InteractionRequest, _deadline: Duration) -> InteractionResponse {
        let InteractionPayload::Approval { request, .. } = req.payload else {
            let (status, value) = self
                .inputs
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or((InputStatus::Unavailable, Value::Null));
            return InteractionResponse::UserInput {
                status,
                value,
                source: None,
            };
        };
        if let Some(next) = self.queue.lock().unwrap().pop_front() {
            return ApprovalDecision::once(next).into();
        }
        if let Some(action) = &request.action {
            for rule in &self.rules {
                if script_rule_matches(rule, action) {
                    return ApprovalDecision::once(rule.outcome).into();
                }
            }
        }
        ApprovalDecision::once(self.default).into()
    }

    async fn finish(&self, _request_id: &str, _end: crate::PromptEnd) {}
}

#[cfg(test)]
mod scope_tests {
    use super::ApprovalScope;

    #[test]
    fn scope_accepts_variant_names_and_lowercase() {
        for (raw, expected) in [
            ("\"Once\"", ApprovalScope::Once),
            ("\"once\"", ApprovalScope::Once),
            ("\"Run\"", ApprovalScope::Run),
            ("\"run\"", ApprovalScope::Run),
        ] {
            assert_eq!(
                serde_json::from_str::<ApprovalScope>(raw).unwrap(),
                expected,
                "{raw}"
            );
        }
    }
}
