use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lazyhand_format::{
    ActionKind, ApprovalChannelType, ApprovalConfigSpec, EffectiveConfig, GrantDuration, GrantSpec,
    RuleEffect, WhenSpec,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::action::Action;
use crate::approval::{
    ApprovalChannel, ApprovalKind, ApprovalOutcome, ApprovalRequest, AutoChannel, TerminalChannel,
};
use crate::limits::{AccessMode, FolderRule, HostEnforcer, LimitEnforcer, LimitError};
use crate::resolver::PathResolver;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    Allow { grant: String },
    Ask { rule: String, channel: String },
    Deny { reason: String },
}

impl Verdict {
    pub fn label(&self) -> &'static str {
        match self {
            Verdict::Allow { .. } => "allow",
            Verdict::Ask { .. } => "ask",
            Verdict::Deny { .. } => "deny",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RequestOutcome {
    Approved,
    Denied,
    Timeout,
    Unavailable,
}

impl RequestOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            RequestOutcome::Approved => "approved",
            RequestOutcome::Denied => "denied",
            RequestOutcome::Timeout => "timeout",
            RequestOutcome::Unavailable => "unavailable",
        }
    }
}

impl From<ApprovalOutcome> for RequestOutcome {
    fn from(value: ApprovalOutcome) -> Self {
        match value {
            ApprovalOutcome::Approved => RequestOutcome::Approved,
            ApprovalOutcome::Denied => RequestOutcome::Denied,
            ApprovalOutcome::Timeout => RequestOutcome::Timeout,
            ApprovalOutcome::Unavailable => RequestOutcome::Unavailable,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AuthRecord {
    pub verdict: Verdict,
    pub channel_used: Option<String>,
    pub approval_outcome: Option<ApprovalOutcome>,
    pub wait_ms: u64,
    pub approved_by_channel: bool,
}

#[derive(Debug, Error)]
pub enum PermissionError {
    #[error("permission denied for {action}: {reason}")]
    Denied { action: String, reason: String },

    #[error("approval {outcome} for {action} via channel `{channel}`")]
    ApprovalRejected {
        action: String,
        channel: String,
        outcome: ApprovalOutcome,
    },

    #[error("limit error: {0}")]
    Limit(#[from] LimitError),
}

#[derive(Debug, Clone)]
pub struct PermissionRequest {
    pub action: Action,
    pub reason: String,
    pub details: Value,
}

struct CompiledWhen {
    programs: Option<Vec<ProgramMatcher>>,
    dirs: Option<Vec<FolderRule>>,
    paths_within: Option<Vec<FolderRule>>,
    hosts: Option<Vec<String>>,
    providers: Option<Vec<String>>,
    secrets: Option<Vec<String>>,
    custom_names: Option<Vec<String>>,
    valid: bool,
}

#[derive(Debug, Clone)]
enum ProgramMatcher {
    Any,
    Resolved { canonical: PathBuf, raw_name: String },
}

impl CompiledWhen {
    fn compile(spec: &WhenSpec, resolver: &PathResolver) -> Self {
        let mut valid = true;

        let programs = spec.program.as_ref().map(|list| {
            let mut out = Vec::new();
            for p in list {
                if p == "*" {
                    out.push(ProgramMatcher::Any);
                } else if let Ok(canon) = resolver.resolve_program(p) {
                    out.push(ProgramMatcher::Resolved {
                        canonical: canon,
                        raw_name: p.clone(),
                    });
                }
            }
            // If every program failed to resolve, this condition matches nothing (fail closed).
            if out.is_empty() && !list.is_empty() {
                valid = false;
            }
            out
        });

        let dirs = spec.dir.as_ref().map(|list| {
            let mut out = Vec::new();
            for d in list {
                if let Ok(r) = FolderRule::compile(d, resolver) {
                    out.push(r);
                }
            }
            if out.is_empty() && !list.is_empty() {
                valid = false;
            }
            out
        });

        let paths_within = spec.path_within.as_ref().map(|list| {
            let mut out = Vec::new();
            for d in list {
                if let Ok(r) = FolderRule::compile(d, resolver) {
                    out.push(r);
                }
            }
            if out.is_empty() && !list.is_empty() {
                valid = false;
            }
            out
        });

        Self {
            programs,
            dirs,
            paths_within,
            hosts: spec.host.clone(),
            providers: spec.provider.clone(),
            secrets: spec.secret.clone(),
            custom_names: spec.custom_name.clone(),
            valid,
        }
    }

    fn matches(&self, action: &Action) -> bool {
        if !self.valid {
            return false;
        }
        match action {
            Action::FsRead { path } | Action::FsWrite { path } => {
                if let Some(rules) = &self.paths_within {
                    if !rules.iter().any(|r| r.matches(path)) {
                        return false;
                    }
                }
                true
            }
            Action::ShellRun {
                program,
                program_name,
                cwd,
                ..
            } => {
                if let Some(progs) = &self.programs {
                    let ok = progs.iter().any(|pm| match pm {
                        ProgramMatcher::Any => true,
                        ProgramMatcher::Resolved {
                            canonical,
                            raw_name,
                        } => canonical == program || raw_name == program_name,
                    });
                    if !ok {
                        return false;
                    }
                }
                if let Some(dirs) = &self.dirs {
                    if !dirs.iter().any(|d| d.matches(cwd)) {
                        return false;
                    }
                }
                true
            }
            Action::HttpRequest { host, .. } => {
                if let Some(hosts) = &self.hosts {
                    if !hosts.iter().any(|h| HostEnforcer::host_matches(h, host)) {
                        return false;
                    }
                }
                true
            }
            Action::JudgeCall { provider, .. } => {
                if let Some(provs) = &self.providers {
                    if !provs.iter().any(|p| p == "*" || p == provider) {
                        return false;
                    }
                }
                true
            }
            Action::SecretUse { name } => {
                if let Some(secrets) = &self.secrets {
                    if !secrets.iter().any(|s| s == "*" || s == name) {
                        return false;
                    }
                }
                true
            }
            Action::DisableStrictMode => true,
            Action::Custom { name, .. } => {
                if let Some(names) = &self.custom_names {
                    if !names.iter().any(|n| n == "*" || n == name) {
                        return false;
                    }
                }
                true
            }
        }
    }
}

struct CompiledGrant {
    id: String,
    action: ActionKind,
    when: CompiledWhen,
    duration: GrantDuration,
    max_uses: Option<u32>,
}

struct CompiledRule {
    id: String,
    action: ActionKind,
    when: CompiledWhen,
    channel: String,
    effect: RuleEffect,
    reason: Option<String>,
}

struct ChannelEntry {
    channel: Arc<dyn ApprovalChannel>,
    timeout: Duration,
}

#[derive(Debug, Clone)]
struct ApprovedOnce {
    action: Action,
}

pub struct PolicyEngine {
    resolver: PathResolver,
    grants: Vec<CompiledGrant>,
    deny_rules: Vec<CompiledRule>,
    ask_rules: Vec<CompiledRule>,
    default_channel: String,
    channels: HashMap<String, ChannelEntry>,
    override_channel: Option<Arc<dyn ApprovalChannel>>,
    enforcer: Arc<dyn LimitEnforcer>,
    grant_uses: Mutex<HashMap<String, u32>>,
    approved_once: Mutex<Vec<ApprovedOnce>>,
}

impl PolicyEngine {
    pub fn from_effective(
        effective: &EffectiveConfig,
        resolver: PathResolver,
        override_channel: Option<Arc<dyn ApprovalChannel>>,
    ) -> Self {
        let enforcer = Arc::new(HostEnforcer::new(&effective.limits, &resolver));
        Self::new(
            &effective.grants,
            &effective.approvals,
            resolver,
            enforcer,
            override_channel,
        )
    }

    pub fn new(
        grants: &[GrantSpec],
        approvals: &ApprovalConfigSpec,
        resolver: PathResolver,
        enforcer: Arc<dyn LimitEnforcer>,
        override_channel: Option<Arc<dyn ApprovalChannel>>,
    ) -> Self {
        let compiled_grants = grants
            .iter()
            .enumerate()
            .map(|(i, g)| CompiledGrant {
                id: g.id.clone().unwrap_or_else(|| format!("grant-{i}")),
                action: g.action,
                when: CompiledWhen::compile(&g.when, &resolver),
                duration: g.duration,
                max_uses: g.max_uses,
            })
            .collect();

        let default_channel = approvals
            .default_channel
            .clone()
            .unwrap_or_else(|| "terminal".into());

        let mut deny_rules = Vec::new();
        let mut ask_rules = Vec::new();
        for (i, r) in approvals.rules.iter().enumerate() {
            let compiled = CompiledRule {
                id: r.id.clone().unwrap_or_else(|| format!("rule-{i}")),
                action: r.action,
                when: CompiledWhen::compile(&r.when, &resolver),
                channel: r
                    .channel
                    .clone()
                    .unwrap_or_else(|| default_channel.clone()),
                effect: r.effect,
                reason: r.reason.clone(),
            };
            match compiled.effect {
                RuleEffect::Deny => deny_rules.push(compiled),
                RuleEffect::Ask => ask_rules.push(compiled),
            }
        }

        let mut channels = HashMap::new();
        for (name, spec) in &approvals.channels {
            let ch: Arc<dyn ApprovalChannel> = match spec.channel_type {
                ApprovalChannelType::Terminal => Arc::new(TerminalChannel::new(name.clone())),
                ApprovalChannelType::Deny => Arc::new(AutoChannel::deny()),
                ApprovalChannelType::Allow => Arc::new(AutoChannel::allow()),
                ApprovalChannelType::Scripted => Arc::new(AutoChannel::deny()),
            };
            channels.insert(
                name.clone(),
                ChannelEntry {
                    channel: ch,
                    timeout: spec.timeout.as_duration(),
                },
            );
        }
        channels
            .entry("terminal".into())
            .or_insert_with(|| ChannelEntry {
                channel: Arc::new(TerminalChannel::default()),
                timeout: Duration::from_secs(120),
            });

        Self {
            resolver,
            grants: compiled_grants,
            deny_rules,
            ask_rules,
            default_channel,
            channels,
            override_channel,
            enforcer,
            grant_uses: Mutex::new(HashMap::new()),
            approved_once: Mutex::new(Vec::new()),
        }
    }

    pub fn resolver(&self) -> &PathResolver {
        &self.resolver
    }

    pub fn enforcer(&self) -> &Arc<dyn LimitEnforcer> {
        &self.enforcer
    }

    pub fn register_channel(
        &mut self,
        name: impl Into<String>,
        channel: Arc<dyn ApprovalChannel>,
        timeout: Duration,
    ) {
        self.channels
            .insert(name.into(), ChannelEntry { channel, timeout });
    }

    /// Pure policy evaluation:
    /// 1. Explicit deny rules
    /// 2. One-time approvals already granted for this exact action
    /// 3. Active grants (respecting `Once` and `max_uses`)
    /// 4. Approval rules (ask)
    /// 5. Special case: `DisableStrictMode` always asks on default channel if not explicitly denied/granted
    /// 6. Default deny
    pub fn evaluate(&self, action: &Action) -> Verdict {
        let kind = action.kind();

        // 1. Explicit deny
        for rule in &self.deny_rules {
            if rule.action == kind && rule.when.matches(action) {
                return Verdict::Deny {
                    reason: rule
                        .reason
                        .clone()
                        .unwrap_or_else(|| format!("denied by rule `{}`", rule.id)),
                };
            }
        }

        // 2. Pending one-time approval (from a prior permissions.request)
        {
            let approved = self.approved_once.lock().unwrap();
            if approved.iter().any(|e| &e.action == action) {
                return Verdict::Allow {
                    grant: "approval-once".into(),
                };
            }
        }

        // 3. Declared grants
        let uses = self.grant_uses.lock().unwrap();
        for g in &self.grants {
            if g.action == kind && g.when.matches(action) {
                let count = uses.get(&g.id).copied().unwrap_or(0);
                let exhausted = match g.duration {
                    GrantDuration::Once => count >= 1,
                    GrantDuration::Ongoing => g.max_uses.is_some_and(|max| count >= max),
                };
                if !exhausted {
                    return Verdict::Allow {
                        grant: g.id.clone(),
                    };
                }
            }
        }
        drop(uses);

        // 4. Approval rules (ask)
        for rule in &self.ask_rules {
            if rule.action == kind && rule.when.matches(action) {
                return Verdict::Ask {
                    rule: rule.id.clone(),
                    channel: rule.channel.clone(),
                };
            }
        }

        // 5. Disabling strict mode always requires approval if not covered
        if matches!(action, Action::DisableStrictMode) {
            return Verdict::Ask {
                rule: "strict-mode-loosening".into(),
                channel: self.default_channel.clone(),
            };
        }

        // 6. Default deny
        Verdict::Deny {
            reason: format!(
                "no grant or approval rule covers {} ({})",
                kind,
                action.target_summary()
            ),
        }
    }

    fn consume_grant_if_applicable(&self, grant_id: &str, action: &Action) -> bool {
        if grant_id == "approval-once" {
            let mut approved = self.approved_once.lock().unwrap();
            if let Some(pos) = approved.iter().position(|e| &e.action == action) {
                approved.remove(pos);
                return true;
            }
            return false;
        }
        let mut uses = self.grant_uses.lock().unwrap();
        *uses.entry(grant_id.to_string()).or_insert(0) += 1;
        false
    }

    fn resolve_channel(&self, channel_name: &str) -> (Arc<dyn ApprovalChannel>, Duration) {
        let timeout = self
            .channels
            .get(channel_name)
            .map(|c| c.timeout)
            .unwrap_or_else(|| Duration::from_secs(120));

        if let Some(ov) = &self.override_channel {
            return (Arc::clone(ov), timeout);
        }
        if let Some(entry) = self.channels.get(channel_name) {
            (Arc::clone(&entry.channel), entry.timeout)
        } else {
            (Arc::new(AutoChannel::deny()), timeout)
        }
    }

    /// Evaluate and, if `Ask`, consult the approval channel.
    /// Consumes a `Once` grant or one-time approval if allowed.
    pub async fn authorize(
        &self,
        action: Action,
        run_id: &str,
        reason: &str,
    ) -> Result<AuthRecord, PermissionError> {
        let verdict = self.evaluate(&action);
        match &verdict {
            Verdict::Allow { grant } => {
                let approved_by_channel = self.consume_grant_if_applicable(grant, &action);
                Ok(AuthRecord {
                    verdict,
                    channel_used: None,
                    approval_outcome: None,
                    wait_ms: 0,
                    approved_by_channel,
                })
            }
            Verdict::Deny { reason } => Err(PermissionError::Denied {
                action: format!("{} ({})", action.kind(), action.target_summary()),
                reason: reason.clone(),
            }),
            Verdict::Ask { channel, .. } => {
                let (ch, timeout) = self.resolve_channel(channel);
                let kind = match &action {
                    Action::DisableStrictMode => ApprovalKind::DisableStrictMode,
                    Action::Custom { .. } => ApprovalKind::Custom,
                    _ => ApprovalKind::Action,
                };
                let req = ApprovalRequest {
                    kind,
                    action: Some(action.clone()),
                    reason: reason.to_string(),
                    run_id: run_id.to_string(),
                    details: Value::Null,
                };
                let started = Instant::now();
                let outcome = ch.ask(req, timeout).await;
                let wait_ms = started.elapsed().as_millis() as u64;

                if outcome == ApprovalOutcome::Approved {
                    Ok(AuthRecord {
                        verdict,
                        channel_used: Some(ch.id().to_string()),
                        approval_outcome: Some(outcome),
                        wait_ms,
                        approved_by_channel: true,
                    })
                } else {
                    Err(PermissionError::ApprovalRejected {
                        action: format!("{} ({})", action.kind(), action.target_summary()),
                        channel: ch.id().to_string(),
                        outcome,
                    })
                }
            }
        }
    }

    /// Explicit form for `permissions.request{...}` from Lua.
    /// Returns the outcome instead of throwing an error; if approved by a channel,
    /// installs a one-time approval for that exact action so the immediately following
    /// capability call proceeds without prompting a second time.
    pub async fn request(
        &self,
        req: PermissionRequest,
        run_id: &str,
    ) -> (RequestOutcome, AuthRecord) {
        let verdict = self.evaluate(&req.action);
        match &verdict {
            Verdict::Allow { .. } => (
                RequestOutcome::Approved,
                AuthRecord {
                    verdict,
                    channel_used: None,
                    approval_outcome: Some(ApprovalOutcome::Approved),
                    wait_ms: 0,
                    approved_by_channel: false,
                },
            ),
            Verdict::Deny { .. } => (
                RequestOutcome::Denied,
                AuthRecord {
                    verdict,
                    channel_used: None,
                    approval_outcome: Some(ApprovalOutcome::Denied),
                    wait_ms: 0,
                    approved_by_channel: false,
                },
            ),
            Verdict::Ask { channel, .. } => {
                let (ch, timeout) = self.resolve_channel(channel);
                let kind = match &req.action {
                    Action::Custom { .. } => ApprovalKind::Custom,
                    Action::DisableStrictMode => ApprovalKind::DisableStrictMode,
                    _ => ApprovalKind::Action,
                };
                let approval_req = ApprovalRequest {
                    kind,
                    action: Some(req.action.clone()),
                    reason: req.reason,
                    run_id: run_id.to_string(),
                    details: req.details,
                };
                let started = Instant::now();
                let outcome = ch.ask(approval_req, timeout).await;
                let wait_ms = started.elapsed().as_millis() as u64;

                if outcome == ApprovalOutcome::Approved {
                    self.approved_once
                        .lock()
                        .unwrap()
                        .push(ApprovedOnce { action: req.action });
                }

                (
                    RequestOutcome::from(outcome),
                    AuthRecord {
                        verdict,
                        channel_used: Some(ch.id().to_string()),
                        approval_outcome: Some(outcome),
                        wait_ms,
                        approved_by_channel: outcome == ApprovalOutcome::Approved,
                    },
                )
            }
        }
    }

    /// Enforce folder limits on a path. An explicit one-time channel approval for that
    /// exact action authorizes that single path access; declared grants and unapproved
    /// accesses must stay within `limits.folders`.
    pub fn check_path_limit(
        &self,
        resolved: &Path,
        mode: AccessMode,
        approved_by_channel: bool,
    ) -> Result<(), LimitError> {
        if approved_by_channel {
            return Ok(());
        }
        self.enforcer.check_path(resolved, mode)
    }
}
