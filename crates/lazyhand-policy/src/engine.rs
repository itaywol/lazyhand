mod ceiling;
mod matcher;

use std::collections::HashMap;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use lazyhand_format::{
    ActionKind, ApprovalChannelSpec, ApprovalChannelType, ApprovalConfigSpec, EffectiveConfig,
    GrantDuration, GrantSpec, RuleEffect,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::action::Action;
use crate::approval::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, ApprovalScope, AutoChannel,
    ScriptedChannel, TerminalChannel, UnavailableTerminalChannel,
};
use crate::composite::CompositeInteractionChannel;
use crate::grants::{GrantRecordSource, RecordedGrant, action_to_grant};
use crate::limits::{AccessMode, HostEnforcer, LimitEnforcer, LimitError};
use crate::resolver::PathResolver;
use crate::{
    InteractionChannel as ApprovalChannel, InteractionPayload, InteractionRequest,
    InteractionResponse,
};

use matcher::{CompiledGrant, CompiledRule, CompiledWhen};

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

pub type RequestOutcome = ApprovalOutcome;

#[derive(Debug, Clone)]
pub struct AuthRecord {
    pub verdict: Verdict,
    pub channel_used: Option<String>,
    pub approval_outcome: Option<ApprovalOutcome>,
    pub wait_ms: u64,
    pub approved_by_channel: bool,
    pub scope: Option<ApprovalScope>,
    pub recorded: Option<RecordedGrant>,
}

fn approval_rejected_message(
    outcome: &ApprovalOutcome,
    action: &str,
    answer_source: Option<&str>,
) -> String {
    match answer_source.filter(|source| !source.is_empty()) {
        Some(channel) if matches!(outcome, ApprovalOutcome::Approved | ApprovalOutcome::Denied) => {
            format!("approval {outcome} for {action} via channel `{channel}`")
        }
        _ => format!("approval {outcome} for {action}"),
    }
}

#[derive(Debug, Error)]
pub enum PermissionError {
    #[error("permission denied for {action}: {reason}")]
    Denied { action: String, reason: String },

    #[error("{}", approval_rejected_message(.outcome, .action, .answer_source.as_deref()))]
    ApprovalRejected {
        action: String,
        channel: String,
        outcome: ApprovalOutcome,
        answer_source: Option<String>,
    },

    #[error("limit error: {0}")]
    Limit(#[from] LimitError),
}

#[derive(Debug, Clone)]
pub struct PermissionRequest {
    pub action: Action,
    pub reason: String,
    pub details: Value,
    /// `Run` keeps the approval for the rest of the run. Defaults to one shot.
    pub scope: ApprovalScope,
}

struct ChannelEntry {
    channel: Arc<dyn ApprovalChannel>,
    timeout: Duration,
}

type ChannelAdapter =
    Box<dyn Fn(Arc<dyn ApprovalChannel>) -> Arc<dyn ApprovalChannel> + Send + Sync>;

pub struct PolicyEngine {
    resolver: PathResolver,
    grants: Vec<CompiledGrant>,
    deny_rules: Vec<CompiledRule>,
    ask_rules: Vec<CompiledRule>,
    default_channel: String,
    channels: HashMap<String, ChannelEntry>,
    override_channel: Option<Arc<dyn ApprovalChannel>>,
    channel_adapter: Option<ChannelAdapter>,
    allow_persist: bool,
    enforcer: Arc<dyn LimitEnforcer>,
    /// Parent sandbox checked even when an approval would bypass the child enforcer.
    sandbox: Option<Arc<dyn LimitEnforcer>>,
    ceiling: Option<ceiling::ProjectCeiling>,
    parent_policy: Option<Arc<PolicyEngine>>,
    delegation: Option<Vec<CompiledGrant>>,
    approval_tag: Mutex<Option<String>>,
    workflow_name: String,
    workflow_dir: String,
    workflow_root: PathBuf,
    grant_uses: Mutex<HashMap<String, u32>>,
    approved_once: Mutex<Vec<Action>>,
    approved_for_run: Mutex<Vec<Action>>,
    recorded: Mutex<Vec<RecordedGrant>>,
    cancel: Mutex<CancellationToken>,
}

impl PolicyEngine {
    pub fn from_effective(
        effective: &EffectiveConfig,
        resolver: PathResolver,
        override_channel: Option<Arc<dyn ApprovalChannel>>,
        workflow_root: &Path,
    ) -> Result<Self, String> {
        let enforcer = Arc::new(HostEnforcer::new(&effective.limits, &resolver));
        Self::new(
            &effective.grants,
            &effective.approvals,
            resolver,
            enforcer,
            override_channel,
            workflow_root,
        )
    }

    pub fn new(
        grants: &[GrantSpec],
        approvals: &ApprovalConfigSpec,
        resolver: PathResolver,
        enforcer: Arc<dyn LimitEnforcer>,
        override_channel: Option<Arc<dyn ApprovalChannel>>,
        workflow_root: &Path,
    ) -> Result<Self, String> {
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
                channel: r.channel.clone().unwrap_or_else(|| default_channel.clone()),
                effect: r.effect,
                reason: r.reason.clone(),
            };
            match compiled.effect {
                RuleEffect::Deny => deny_rules.push(compiled),
                RuleEffect::Ask => ask_rules.push(compiled),
            }
        }

        let channels = build_channels(approvals, workflow_root)?;

        Ok(Self {
            resolver,
            grants: compiled_grants,
            deny_rules,
            ask_rules,
            default_channel,
            channels,
            override_channel,
            channel_adapter: None,
            allow_persist: false,
            enforcer,
            sandbox: None,
            ceiling: None,
            parent_policy: None,
            delegation: None,
            approval_tag: Mutex::new(None),
            workflow_name: String::new(),
            workflow_dir: ".".into(),
            workflow_root: PathBuf::new(),
            grant_uses: Mutex::new(HashMap::new()),
            approved_once: Mutex::new(Vec::new()),
            approved_for_run: Mutex::new(Vec::new()),
            recorded: Mutex::new(Vec::new()),
            cancel: Mutex::new(CancellationToken::new()),
        })
    }

    /// Run cancellation. A prompt waiting on a channel ends as cancelled.
    pub fn set_cancel(&self, cancel: CancellationToken) {
        *self.cancel.lock().unwrap() = cancel;
    }

    pub fn set_identity(&mut self, name: impl Into<String>, dir: impl Into<String>, root: &Path) {
        self.workflow_name = name.into();
        let dir = dir.into();
        self.workflow_dir = if dir.is_empty() { ".".into() } else { dir };
        self.workflow_root = root.to_path_buf();
    }

    pub fn set_approval_tag(&self, tag: impl Into<String>) {
        *self.approval_tag.lock().unwrap() = Some(tag.into());
    }

    /// Swap the approval tag. The previous value is restored by the caller.
    pub fn replace_approval_tag(&self, tag: Option<String>) -> Option<String> {
        std::mem::replace(&mut *self.approval_tag.lock().unwrap(), tag)
    }

    /// `sandbox` is enforced for path checks even after a channel approval.
    pub fn set_sandbox(&mut self, sandbox: Arc<dyn LimitEnforcer>) {
        self.sandbox = Some(sandbox);
    }

    /// Prefix approval text with `[tag]` when this engine is a nested workflow.
    pub fn tagged_reason(&self, reason: &str) -> String {
        let Some(tag) = self.approval_tag.lock().unwrap().clone() else {
            return reason.to_string();
        };
        let prefix = format!("[{tag}] ");
        if reason.starts_with(&prefix) {
            reason.to_string()
        } else {
            format!("{prefix}{reason}")
        }
    }

    pub fn recorded_grants(&self) -> Vec<RecordedGrant> {
        self.recorded.lock().unwrap().clone()
    }

    /// Nominate a grant for end-of-run review without granting it.
    pub fn record_proposal(
        &self,
        grant: lazyhand_format::GrantSpec,
        reason: impl Into<String>,
        run_id: &str,
    ) -> RecordedGrant {
        let recorded = RecordedGrant {
            grant,
            reason: reason.into(),
            source: GrantRecordSource::Proposal,
            scope: None,
            persist: None,
            workflow: self.workflow_name.clone(),
            workflow_dir: self.workflow_dir.clone(),
            run_id: run_id.to_string(),
            workflow_root: self.workflow_root.clone(),
        };
        self.recorded.lock().unwrap().push(recorded.clone());
        recorded
    }

    pub fn resolver(&self) -> &PathResolver {
        &self.resolver
    }

    pub fn enforcer(&self) -> &Arc<dyn LimitEnforcer> {
        &self.enforcer
    }

    /// Replace terminal I/O only. Names (including "terminal") are user-defined.
    /// A fan-out channel keeps its other legs and swaps only the terminal leg.
    pub fn replace_terminal_channel(&mut self, channel: Arc<dyn ApprovalChannel>) {
        for candidate in self
            .override_channel
            .iter_mut()
            .chain(self.channels.values_mut().map(|entry| &mut entry.channel))
        {
            if candidate.replace_terminal_leg(&channel) {
                continue;
            }
            if candidate.is_terminal() {
                *candidate = Arc::clone(&channel);
            }
        }
    }

    /// Ask `companion` alongside every terminal leg. An existing fan-out is left as-is.
    /// With no terminal attached, the terminal leg answers unavailable so the companion
    /// can still decide.
    pub fn attach_companion(&mut self, companion: Arc<dyn ApprovalChannel>) {
        let wrap = |channel: Arc<dyn ApprovalChannel>| -> Arc<dyn ApprovalChannel> {
            if channel.fans_out() || !channel.is_terminal() {
                return channel;
            }
            let primary = if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
                channel
            } else {
                Arc::new(UnavailableTerminalChannel::new(channel.id().to_string()))
                    as Arc<dyn ApprovalChannel>
            };
            Arc::new(CompositeInteractionChannel::new(vec![
                primary,
                Arc::clone(&companion),
            ]))
        };
        if let Some(channel) = self.override_channel.take() {
            self.override_channel = Some(wrap(channel));
        }
        for entry in self.channels.values_mut() {
            entry.channel = wrap(Arc::clone(&entry.channel));
        }
    }

    pub fn set_channel_adapter(
        &mut self,
        adapter: impl Fn(Arc<dyn ApprovalChannel>) -> Arc<dyn ApprovalChannel> + Send + Sync + 'static,
    ) {
        self.channel_adapter = Some(Box::new(adapter));
    }

    pub fn set_allow_persist(&mut self, allow: bool) {
        self.allow_persist = allow;
    }

    /// Input uses the attached UI even when an approval override automates decisions.
    /// A fan-out channel already contains that UI plus its other legs.
    pub fn input_channel(
        &self,
        terminal: Option<Arc<dyn ApprovalChannel>>,
    ) -> Arc<dyn ApprovalChannel> {
        let resolved = self.raw_channel(&self.default_channel);
        if resolved.fans_out() {
            return self.adapt(resolved);
        }
        match terminal {
            Some(channel) => self.adapt(channel),
            None => self.adapt(resolved),
        }
    }

    /// Whether the parent policy can ever authorize `kind` (a grant or ask rule).
    /// A blanket deny rule for that kind rejects it.
    pub fn permits_action_kind(&self, kind: ActionKind) -> bool {
        if self.restricted_kind_blocked(kind) {
            return false;
        }
        if self.blanket_denies(kind) {
            return false;
        }
        if self.has_grant_or_ask(kind) {
            return true;
        }
        (is_introspect_method(kind)
            && !self.blanket_denies(ActionKind::Introspect)
            && self.has_grant_or_ask(ActionKind::Introspect))
            || (is_mcp_method(kind)
                && !self.blanket_denies(ActionKind::Mcp)
                && self.has_grant_or_ask(ActionKind::Mcp))
    }

    fn blanket_denies(&self, kind: ActionKind) -> bool {
        self.deny_rules
            .iter()
            .any(|rule| rule.action == kind && rule.when.is_open())
    }

    fn has_grant_or_ask(&self, kind: ActionKind) -> bool {
        self.grants.iter().any(|grant| grant.action == kind)
            || self.ask_rules.iter().any(|rule| rule.action == kind)
    }

    /// Explicit deny rule matching `action`, when one exists.
    pub fn explicit_denial(&self, action: &Action) -> Option<String> {
        if let Some(reason) = self.restricted_denial(action) {
            return Some(reason);
        }
        for rule in &self.deny_rules {
            if kind_covers(rule.action, action) && rule.when.matches(action, &self.resolver) {
                return Some(
                    rule.reason
                        .clone()
                        .unwrap_or_else(|| format!("denied by rule `{}`", rule.id)),
                );
            }
        }
        None
    }

    pub fn default_channel_name(&self) -> &str {
        &self.default_channel
    }

    pub fn matches_grant(&self, grant: &GrantSpec, action: &Action) -> bool {
        kind_covers(grant.action, action)
            && matcher::CompiledWhen::compile(&grant.when, &self.resolver)
                .matches(action, &self.resolver)
    }

    /// Ask the approval channel for a call the standing grants do not cover.
    /// An explicit deny rule is not elevated.
    pub async fn elevate(
        &self,
        action: Action,
        reason: &str,
        run_id: &str,
    ) -> Result<AuthRecord, PermissionError> {
        if let Some(reason) = self.explicit_denial(&action) {
            return Err(PermissionError::Denied {
                action: format!("{} ({})", action.kind(), action.target_summary()),
                reason,
            });
        }
        if self.restricted() && matches!(self.evaluate(&action), Verdict::Deny { .. }) {
            return Err(PermissionError::Denied {
                action: format!("{} ({})", action.kind(), action.target_summary()),
                reason: format!(
                    "restricted runs cannot widen beyond declared grants or asks for {} ({})",
                    action.kind(),
                    action.target_summary()
                ),
            });
        }
        let channel = self.default_channel.clone();
        let (ch_id, decision, wait_ms) = self
            .ask_channel(&channel, &action, reason.to_string(), run_id, Value::Null)
            .await;
        if decision.outcome == ApprovalOutcome::Approved {
            let scope = decision.scope;
            self.remember_approval(action.clone(), scope);
            let recorded = self.record_approval(&action, decision.clone(), reason, run_id);
            Ok(AuthRecord {
                verdict: Verdict::Ask {
                    rule: "agent-elevation".into(),
                    channel,
                },
                channel_used: decision.source.clone(),
                approval_outcome: Some(decision.outcome),
                wait_ms,
                approved_by_channel: true,
                scope: Some(scope),
                recorded: Some(recorded),
            })
        } else {
            Err(PermissionError::ApprovalRejected {
                action: format!("{reason} — {} ({})", action.kind(), action.target_summary()),
                channel: ch_id,
                outcome: decision.outcome,
                answer_source: decision.source.clone(),
            })
        }
    }

    /// Evaluate policy in precedence order: explicit deny -> run-scoped approval ->
    /// one-time approval -> active grants -> ask rules -> strict-mode loosening -> default deny.
    pub fn evaluate(&self, action: &Action) -> Verdict {
        let verdict = self.evaluate_local(action);
        if matches!(verdict, Verdict::Allow { .. })
            && let Some(ask) = self.parent_ask_verdict(action)
        {
            return ask;
        }
        verdict
    }

    fn evaluate_local(&self, action: &Action) -> Verdict {
        let kind = action.kind();

        if let Some(reason) = self.restricted_denial(action) {
            return Verdict::Deny { reason };
        }

        for rule in &self.deny_rules {
            if kind_covers(rule.action, action) && rule.when.matches(action, &self.resolver) {
                return Verdict::Deny {
                    reason: rule
                        .reason
                        .clone()
                        .unwrap_or_else(|| format!("denied by rule `{}`", rule.id)),
                };
            }
        }

        if self
            .approved_for_run
            .lock()
            .unwrap()
            .iter()
            .any(|stored| approval_covers(stored, action))
        {
            return Verdict::Allow {
                grant: "approval-run".into(),
            };
        }

        if self
            .approved_once
            .lock()
            .unwrap()
            .iter()
            .any(|stored| approval_covers(stored, action))
        {
            return Verdict::Allow {
                grant: "approval-once".into(),
            };
        }

        {
            let uses = self.grant_uses.lock().unwrap();
            for g in &self.grants {
                if kind_covers(g.action, action) && g.when.matches(action, &self.resolver) {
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
        }

        for rule in &self.ask_rules {
            if kind_covers(rule.action, action) && rule.when.matches(action, &self.resolver) {
                return Verdict::Ask {
                    rule: rule.id.clone(),
                    channel: rule.channel.clone(),
                };
            }
        }

        if matches!(action, Action::DisableStrictMode) {
            if self.restricted() {
                return Verdict::Deny {
                    reason: "restricted runs cannot disable strict mode".into(),
                };
            }
            return Verdict::Ask {
                rule: "strict-mode-loosening".into(),
                channel: self.default_channel.clone(),
            };
        }

        Verdict::Deny {
            reason: format!(
                "no grant or approval rule covers {} ({})",
                kind,
                action.target_summary()
            ),
        }
    }

    fn consume_grant_if_applicable(&self, grant_id: &str, action: &Action) -> bool {
        if grant_id == "approval-run" {
            return true;
        }
        if grant_id == "approval-once" {
            let mut approved = self.approved_once.lock().unwrap();
            if let Some(pos) = approved
                .iter()
                .position(|stored| approval_covers(stored, action))
            {
                approved.remove(pos);
                return true;
            }
            return false;
        }
        *self
            .grant_uses
            .lock()
            .unwrap()
            .entry(grant_id.to_string())
            .or_insert(0) += 1;
        false
    }

    fn resolve_channel(&self, channel_name: &str) -> (Arc<dyn ApprovalChannel>, Duration) {
        let timeout = self
            .channels
            .get(channel_name)
            .map_or(Duration::from_secs(120), |c| c.timeout);
        (self.adapt(self.raw_channel(channel_name)), timeout)
    }

    fn raw_channel(&self, channel_name: &str) -> Arc<dyn ApprovalChannel> {
        self.override_channel
            .clone()
            .or_else(|| {
                self.channels
                    .get(channel_name)
                    .map(|entry| Arc::clone(&entry.channel))
            })
            .unwrap_or_else(|| Arc::new(AutoChannel::deny()))
    }

    fn adapt(&self, channel: Arc<dyn ApprovalChannel>) -> Arc<dyn ApprovalChannel> {
        match &self.channel_adapter {
            Some(adapter) => adapter(channel),
            None => channel,
        }
    }

    async fn ask_channel(
        &self,
        channel_name: &str,
        action: &Action,
        reason: String,
        run_id: &str,
        details: Value,
    ) -> (String, ApprovalDecision, u64) {
        let (ch, timeout) = self.resolve_channel(channel_name);
        let kind = match action {
            Action::DisableStrictMode => ApprovalKind::DisableStrictMode,
            Action::Custom { .. } => ApprovalKind::Custom,
            _ => ApprovalKind::Action,
        };
        let request = ApprovalRequest {
            kind,
            action: Some(action.clone()),
            reason,
            run_id: run_id.to_string(),
            details,
        };
        let allow_persist = self.allow_persist && !matches!(action, Action::DisableStrictMode);
        let req = InteractionRequest::new(
            run_id,
            InteractionPayload::Approval {
                request,
                allow_persist,
            },
            timeout,
        );
        let started = Instant::now();
        let cancel = self.cancel.lock().unwrap().clone();
        let response = crate::await_prompt(ch.as_ref(), req, timeout, Some(&cancel)).await;
        let source = response.source().map(str::to_owned);
        let mut decision = match response {
            InteractionResponse::Approval {
                outcome,
                scope,
                persist,
                ..
            } => ApprovalDecision {
                outcome,
                scope,
                persist: if allow_persist { persist } else { None },
                source: None,
            },
            _ => ApprovalDecision::once(ApprovalOutcome::Unavailable),
        };
        if matches!(
            decision.outcome,
            ApprovalOutcome::Approved | ApprovalOutcome::Denied
        ) {
            decision.source = source;
        }
        (
            ch.id().to_string(),
            decision,
            started.elapsed().as_millis() as u64,
        )
    }

    fn remember_approval(&self, action: Action, scope: ApprovalScope) {
        match scope {
            ApprovalScope::Run => self.approved_for_run.lock().unwrap().push(action),
            ApprovalScope::Once => self.approved_once.lock().unwrap().push(action),
        }
    }

    fn record_approval(
        &self,
        action: &Action,
        decision: ApprovalDecision,
        reason: &str,
        run_id: &str,
    ) -> RecordedGrant {
        let scope = decision.scope;
        let recorded = RecordedGrant {
            grant: action_to_grant(action, scope, self.resolver.base_dir()),
            reason: reason.to_string(),
            source: GrantRecordSource::Approval,
            scope: Some(scope),
            persist: decision.persist,
            workflow: self.workflow_name.clone(),
            workflow_dir: self.workflow_dir.clone(),
            run_id: run_id.to_string(),
            workflow_root: self.workflow_root.clone(),
        };
        self.recorded.lock().unwrap().push(recorded.clone());
        recorded
    }

    /// Evaluate and, if `Ask`, consult the approval channel. Consumes `Once` grants on allow.
    pub async fn authorize(
        &self,
        action: Action,
        run_id: &str,
        reason: &str,
    ) -> Result<AuthRecord, PermissionError> {
        let verdict = self.evaluate_local(&action);
        if !matches!(verdict, Verdict::Deny { .. })
            && let Some(parent) = &self.parent_policy
        {
            Box::pin(parent.authorize(action.clone(), run_id, reason)).await?;
        }
        match &verdict {
            Verdict::Allow { grant } => {
                let approved_by_channel = self.consume_grant_if_applicable(grant, &action);
                Ok(AuthRecord {
                    verdict,
                    channel_used: None,
                    approval_outcome: None,
                    wait_ms: 0,
                    approved_by_channel,
                    scope: None,
                    recorded: None,
                })
            }
            Verdict::Deny { reason } => Err(PermissionError::Denied {
                action: format!("{} ({})", action.kind(), action.target_summary()),
                reason: reason.clone(),
            }),
            Verdict::Ask { channel, .. } => {
                let (ch_id, decision, wait_ms) = self
                    .ask_channel(channel, &action, reason.to_string(), run_id, Value::Null)
                    .await;
                if decision.outcome == ApprovalOutcome::Approved {
                    if decision.scope == ApprovalScope::Run {
                        self.remember_approval(action.clone(), ApprovalScope::Run);
                    }
                    let recorded = self.record_approval(&action, decision.clone(), reason, run_id);
                    Ok(AuthRecord {
                        verdict,
                        channel_used: decision.source.clone(),
                        approval_outcome: Some(decision.outcome),
                        wait_ms,
                        approved_by_channel: true,
                        scope: Some(decision.scope),
                        recorded: Some(recorded),
                    })
                } else {
                    Err(PermissionError::ApprovalRejected {
                        action: format!(
                            "{reason} — {} ({})",
                            action.kind(),
                            action.target_summary()
                        ),
                        channel: ch_id,
                        outcome: decision.outcome,
                        answer_source: decision.source.clone(),
                    })
                }
            }
        }
    }

    /// Install an approval from `permissions.request`. `scope = "run"`, or an "always" answer,
    /// lasts for the run; `"once"` is consumed by the next matching call.
    /// A `judge.call` with an empty prompt matches any prompt for that provider.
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
                    scope: None,
                    recorded: None,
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
                    scope: None,
                    recorded: None,
                },
            ),
            Verdict::Ask { channel, .. } => {
                let reason = req.reason.clone();
                let (_ch_id, decision, wait_ms) = self
                    .ask_channel(channel, &req.action, reason.clone(), run_id, req.details)
                    .await;
                let scope = if (!self.restricted() && req.scope == ApprovalScope::Run)
                    || decision.scope == ApprovalScope::Run
                {
                    ApprovalScope::Run
                } else {
                    ApprovalScope::Once
                };
                let source = decision.source.clone();
                let recorded = (decision.outcome == ApprovalOutcome::Approved).then(|| {
                    self.remember_approval(req.action.clone(), scope);
                    self.record_approval(
                        &req.action,
                        ApprovalDecision { scope, ..decision },
                        &reason,
                        run_id,
                    )
                });
                (
                    decision.outcome,
                    AuthRecord {
                        verdict,
                        channel_used: source,
                        approval_outcome: Some(decision.outcome),
                        wait_ms,
                        approved_by_channel: recorded.is_some(),
                        scope: recorded.as_ref().map(|_| scope),
                        recorded,
                    },
                )
            }
        }
    }

    /// Enforce folder limits. A channel approval bypasses this engine's own enforcer
    /// unless the run is restricted. A parent sandbox set with [`Self::set_sandbox`]
    /// still applies, as does the project ceiling.
    pub fn check_path_limit(
        &self,
        resolved: &Path,
        mode: AccessMode,
        approved_by_channel: bool,
    ) -> Result<(), LimitError> {
        self.enforce_restricted_path(resolved, mode)?;
        let checked = if self.restricted() {
            self.resolver.canonicalize_path(resolved)?
        } else {
            resolved.to_path_buf()
        };
        if let Some(sandbox) = &self.sandbox {
            sandbox.check_path(&checked, mode)?;
        }
        if self.restricted() {
            if mode == AccessMode::Read && self.package_read_exception(&checked) {
                return Ok(());
            }
            return self.enforcer.check_path(&checked, mode);
        }
        if approved_by_channel {
            return Ok(());
        }
        self.enforcer.check_path(&checked, mode)
    }
}

fn build_channels(
    approvals: &ApprovalConfigSpec,
    workflow_root: &Path,
) -> Result<HashMap<String, ChannelEntry>, String> {
    let mut channels = HashMap::new();
    for (name, spec) in &approvals.channels {
        channels.insert(
            name.clone(),
            ChannelEntry {
                channel: open_manifest_channel(name, spec, workflow_root)?,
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
    Ok(channels)
}

fn open_manifest_channel(
    name: &str,
    spec: &ApprovalChannelSpec,
    workflow_root: &Path,
) -> Result<Arc<dyn ApprovalChannel>, String> {
    let script = spec
        .script
        .as_deref()
        .map(str::trim)
        .filter(|script| !script.is_empty());
    match spec.channel_type {
        ApprovalChannelType::Terminal => {
            reject_script_path(name, "terminal", script)?;
            Ok(Arc::new(TerminalChannel::new(name.to_string())))
        }
        ApprovalChannelType::Allow => {
            reject_script_path(name, "allow", script)?;
            Ok(Arc::new(AutoChannel::allow()))
        }
        ApprovalChannelType::Deny => {
            reject_script_path(name, "deny", script)?;
            Ok(Arc::new(AutoChannel::deny()))
        }
        ApprovalChannelType::Scripted => {
            let script = script.ok_or_else(|| {
                format!("approvals channel `{name}` has type scripted but no `script` path")
            })?;
            let path = workflow_script_path(workflow_root, script)
                .map_err(|err| format!("approvals channel `{name}`: {err}"))?;
            let channel = ScriptedChannel::from_file(&path)
                .map_err(|err| format!("approvals channel `{name}`: {err}"))?
                .with_id(name.to_string());
            Ok(Arc::new(channel))
        }
    }
}

fn reject_script_path(name: &str, kind: &str, script: Option<&str>) -> Result<(), String> {
    if script.is_some() {
        return Err(format!(
            "approvals channel `{name}` sets `script` but type is {kind}; `script` is only valid when type is scripted"
        ));
    }
    Ok(())
}

fn workflow_script_path(root: &Path, script: &str) -> Result<PathBuf, String> {
    let rel = Path::new(script);
    if rel.is_absolute() {
        return Err(format!(
            "script `{script}` must be a path relative to the workflow directory"
        ));
    }
    Ok(root.join(rel))
}

fn is_introspect_method(kind: ActionKind) -> bool {
    matches!(
        kind,
        ActionKind::IntrospectRun
            | ActionKind::IntrospectSpec
            | ActionKind::IntrospectWorkspace
            | ActionKind::IntrospectPolicy
    )
}

fn is_mcp_method(kind: ActionKind) -> bool {
    matches!(
        kind,
        ActionKind::McpCall | ActionKind::McpList | ActionKind::McpSearch
    )
}

fn kind_covers(rule: ActionKind, action: &Action) -> bool {
    rule == action.kind()
        || (rule == ActionKind::Introspect && matches!(action, Action::Introspect { .. }))
        || (rule == ActionKind::Mcp && matches!(action, Action::Mcp { .. }))
}

/// An empty `judge.call` prompt is a wildcard for that provider. Every other approval is exact.
fn approval_covers(stored: &Action, action: &Action) -> bool {
    match (stored, action) {
        (
            Action::JudgeCall {
                provider: stored_provider,
                prompt,
            },
            Action::JudgeCall { provider, .. },
        ) if prompt.is_empty() && stored_provider == provider => true,
        _ => stored == action,
    }
}
