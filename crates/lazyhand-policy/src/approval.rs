use std::collections::VecDeque;
use std::io::IsTerminal;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use globset::Glob;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::action::Action;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalKind {
    Action,
    Custom,
    DisableStrictMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalOutcome {
    Approved,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub kind: ApprovalKind,
    pub action: Option<Action>,
    pub reason: String,
    pub run_id: String,
    pub details: Value,
}

#[async_trait]
pub trait ApprovalChannel: Send + Sync {
    fn id(&self) -> &str;
    async fn ask(&self, req: ApprovalRequest, deadline: Duration) -> ApprovalOutcome;
}

/// Built-in terminal approval prompt using `inquire`.
/// Returns `Unavailable` immediately if stdin is not a TTY.
#[derive(Debug, Clone)]
pub struct TerminalChannel {
    id: String,
}

impl TerminalChannel {
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into() }
    }
}

impl Default for TerminalChannel {
    fn default() -> Self {
        Self::new("terminal")
    }
}

#[async_trait]
impl ApprovalChannel for TerminalChannel {
    fn id(&self) -> &str {
        &self.id
    }

    async fn ask(&self, req: ApprovalRequest, deadline: Duration) -> ApprovalOutcome {
        if !std::io::stdin().is_terminal() {
            return ApprovalOutcome::Unavailable;
        }

        let summary = match &req.action {
            Some(a) => format!("{} ({})", a.kind(), a.target_summary()),
            None => format!("{:?}", req.kind),
        };
        let prompt = format!(
            "[lazyhand approval] Allow {summary}?\n  Reason: {}",
            req.reason
        );

        let handle = tokio::task::spawn_blocking(move || {
            inquire::Confirm::new(&prompt).with_default(false).prompt()
        });

        match tokio::time::timeout(deadline, handle).await {
            Err(_) => ApprovalOutcome::Timeout,
            Ok(Err(_)) => ApprovalOutcome::Unavailable,
            Ok(Ok(Ok(true))) => ApprovalOutcome::Approved,
            Ok(Ok(Ok(false))) => ApprovalOutcome::Denied,
            Ok(Ok(Err(_))) => ApprovalOutcome::Denied,
        }
    }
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
impl ApprovalChannel for AutoChannel {
    fn id(&self) -> &str {
        &self.id
    }

    async fn ask(&self, _req: ApprovalRequest, _deadline: Duration) -> ApprovalOutcome {
        self.outcome
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptRule {
    pub action: String,
    #[serde(default)]
    pub target_glob: Option<String>,
    pub outcome: ApprovalOutcome,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalScript {
    #[serde(default = "default_deny")]
    pub default: ApprovalOutcome,
    #[serde(default)]
    pub rules: Vec<ScriptRule>,
}

fn default_deny() -> ApprovalOutcome {
    ApprovalOutcome::Denied
}

/// Scripted approval channel for tests and `--approve <script.yaml>`.
pub struct ScriptedChannel {
    id: String,
    queue: Mutex<VecDeque<ApprovalOutcome>>,
    rules: Vec<ScriptRule>,
    default: ApprovalOutcome,
}

impl ScriptedChannel {
    pub fn from_queue(outcomes: impl IntoIterator<Item = ApprovalOutcome>) -> Self {
        Self {
            id: "scripted".into(),
            queue: Mutex::new(outcomes.into_iter().collect()),
            rules: Vec::new(),
            default: ApprovalOutcome::Denied,
        }
    }

    pub fn from_script(script: ApprovalScript) -> Self {
        Self {
            id: "scripted".into(),
            queue: Mutex::new(VecDeque::new()),
            rules: script.rules,
            default: script.default,
        }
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
        Ok(Self::from_script(script))
    }
}

#[async_trait]
impl ApprovalChannel for ScriptedChannel {
    fn id(&self) -> &str {
        &self.id
    }

    async fn ask(&self, req: ApprovalRequest, _deadline: Duration) -> ApprovalOutcome {
        if let Some(next) = self.queue.lock().unwrap().pop_front() {
            return next;
        }
        if let Some(action) = &req.action {
            let kind_str = action.kind().to_string();
            let target = action.target_summary();
            for rule in &self.rules {
                if rule.action == "*" || rule.action == kind_str {
                    let target_ok = match &rule.target_glob {
                        None => true,
                        Some(pat) => Glob::new(pat)
                            .ok()
                            .map(|g| g.compile_matcher().is_match(&target))
                            .unwrap_or(false),
                    };
                    if target_ok {
                        return rule.outcome;
                    }
                }
            }
        }
        self.default
    }
}
