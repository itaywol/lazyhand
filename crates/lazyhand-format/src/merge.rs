use std::cmp::Ordering;
use std::collections::HashSet;
use std::fmt::{Debug, Display};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::FormatError;
use indexmap::IndexMap;

use crate::manifest::{
    ApprovalConfigSpec, ByteSizeSpec, DurationSpec, GrantDuration, GrantSpec, LimitsSpec, Manifest,
    McpAllow, ProviderPolicy, WhenSpec,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Relation {
    Tighter,
    Equal,
    Looser,
    Incomparable,
}

impl Relation {
    fn from_ordering(ord: Ordering) -> Self {
        match ord {
            Ordering::Less => Relation::Tighter,
            Ordering::Equal => Relation::Equal,
            Ordering::Greater => Relation::Looser,
        }
    }
}

pub trait Tighten {
    /// Compare a proposed override (`other`) against a configured baseline (`self`).
    fn relation(&self, other: &Self) -> Relation;
}

impl Tighten for DurationSpec {
    fn relation(&self, other: &Self) -> Relation {
        Relation::from_ordering(other.0.cmp(&self.0))
    }
}

impl Tighten for Option<ByteSizeSpec> {
    fn relation(&self, other: &Self) -> Relation {
        match (self, other) {
            (None, None) => Relation::Equal,
            (None, Some(_)) => Relation::Tighter,
            (Some(_), None) => Relation::Looser,
            (Some(base), Some(ov)) => Relation::from_ordering(ov.0.cmp(&base.0)),
        }
    }
}

impl Tighten for u64 {
    fn relation(&self, other: &Self) -> Relation {
        Relation::from_ordering(other.cmp(self))
    }
}

impl Tighten for u32 {
    fn relation(&self, other: &Self) -> Relation {
        Relation::from_ordering(other.cmp(self))
    }
}

pub fn relation_bool_true_is_tighter(base: bool, other: bool) -> Relation {
    match (base, other) {
        (false, true) => Relation::Tighter,
        (true, false) => Relation::Looser,
        _ => Relation::Equal,
    }
}

pub fn relation_allowlist(base: &[String], other: &[String]) -> Relation {
    let base_set: HashSet<&str> = base.iter().map(String::as_str).collect();
    let other_set: HashSet<&str> = other.iter().map(String::as_str).collect();

    if other_set == base_set {
        Relation::Equal
    } else if other_set.is_subset(&base_set) {
        Relation::Tighter
    } else if base_set.is_subset(&other_set) {
        Relation::Looser
    } else {
        Relation::Incomparable
    }
}

fn opt_allowlist_relation(base: &Option<Vec<String>>, other: &Option<Vec<String>>) -> Relation {
    match (base, other) {
        (None, None) => Relation::Equal,
        (None, Some(_)) => Relation::Tighter,
        (Some(_), None) => Relation::Looser,
        (Some(b), Some(o)) => relation_allowlist(b, o),
    }
}

/// `candidate` is no broader than `base` (same action, tighter or equal constraints).
pub fn grant_is_covered(candidate: &GrantSpec, base: &GrantSpec) -> bool {
    grant_covered_by(candidate, base)
}

fn grant_covered_by(candidate: &GrantSpec, base: &GrantSpec) -> bool {
    if candidate.action != base.action
        || matches!(
            (base.duration, candidate.duration),
            (GrantDuration::Once, GrantDuration::Ongoing)
        )
        || matches!((base.max_uses, candidate.max_uses), (Some(b), Some(c)) if c > b)
        || matches!((base.max_uses, candidate.max_uses), (Some(_), None))
    {
        return false;
    }

    let (b, c): (&WhenSpec, &WhenSpec) = (&base.when, &candidate.when);
    [
        opt_allowlist_relation(&b.program, &c.program),
        opt_allowlist_relation(&b.dir, &c.dir),
        opt_allowlist_relation(&b.path_within, &c.path_within),
        opt_allowlist_relation(&b.host, &c.host),
        opt_allowlist_relation(&b.provider, &c.provider),
        opt_allowlist_relation(&b.secret, &c.secret),
        opt_allowlist_relation(&b.custom_name, &c.custom_name),
        opt_allowlist_relation(&b.target, &c.target),
        opt_allowlist_relation(&b.prompt, &c.prompt),
        opt_allowlist_relation(&b.server, &c.server),
        opt_allowlist_relation(&b.tool, &c.tool),
    ]
    .iter()
    .all(|r| matches!(r, Relation::Equal | Relation::Tighter))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FolderLimitsOverride {
    #[serde(default)]
    pub read: Option<Vec<String>>,
    #[serde(default)]
    pub write: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LimitsOverride {
    #[serde(default)]
    pub timeout: Option<DurationSpec>,
    #[serde(default)]
    pub memory: Option<ByteSizeSpec>,
    #[serde(default)]
    pub folders: Option<FolderLimitsOverride>,
    #[serde(default)]
    pub hosts: Option<Vec<String>>,
    #[serde(default, rename = "limitRuntimeHosts", alias = "limit_runtime_hosts")]
    pub limit_runtime_hosts: Option<bool>,
    #[serde(default)]
    pub max_output_bytes: Option<u64>,
    #[serde(default)]
    pub max_judge_calls: Option<u32>,
    #[serde(default)]
    pub max_agent_steps: Option<u32>,
    #[serde(default)]
    pub max_agent_tokens: Option<u64>,
    #[serde(default)]
    pub max_context_tokens: Option<u64>,
    #[serde(default)]
    pub max_output_tokens: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProvidersOverride {
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub allow: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfigOverride {
    #[serde(default)]
    pub strict: Option<bool>,
    #[serde(default)]
    pub limits: Option<LimitsOverride>,
    #[serde(default)]
    pub providers: Option<ProvidersOverride>,
    #[serde(default)]
    pub grants: Option<Vec<GrantSpec>>,
    #[serde(default)]
    #[schemars(with = "Option<std::collections::BTreeMap<String, McpAllow>>")]
    pub mcp: Option<IndexMap<String, McpAllow>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tightening {
    pub field: String,
    pub configured: String,
    pub lua_value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Loosening {
    pub field: String,
    pub configured: String,
    pub lua_value: String,
    pub relation: Relation,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeReport {
    pub tightened: Vec<Tightening>,
    pub loosened: Vec<Loosening>,
}

impl MergeReport {
    pub fn has_loosening(&self) -> bool {
        !self.loosened.is_empty()
    }

    fn apply<T>(
        &mut self,
        field: &str,
        rel: Relation,
        configured: String,
        lua_value: String,
        target: &mut T,
        proposed: T,
    ) {
        match rel {
            Relation::Tighter => {
                self.tightened.push(Tightening {
                    field: field.into(),
                    configured,
                    lua_value,
                });
                *target = proposed;
            }
            Relation::Equal => {}
            Relation::Looser | Relation::Incomparable => {
                self.loosened.push(Loosening {
                    field: field.into(),
                    configured,
                    lua_value,
                    relation: rel,
                });
            }
        }
    }

    fn apply_tighten<T: Tighten + Display>(&mut self, field: &str, target: &mut T, proposed: T) {
        let rel = target.relation(&proposed);
        self.apply(
            field,
            rel,
            target.to_string(),
            proposed.to_string(),
            target,
            proposed,
        );
    }

    fn apply_bool(&mut self, field: &str, target: &mut bool, proposed: bool) {
        let rel = relation_bool_true_is_tighter(*target, proposed);
        self.apply(
            field,
            rel,
            target.to_string(),
            proposed.to_string(),
            target,
            proposed,
        );
    }

    fn apply_allowlist(&mut self, field: &str, target: &mut Vec<String>, proposed: Vec<String>) {
        let rel = relation_allowlist(target, &proposed);
        let configured = format!("{target:?}");
        let lua_val = format!("{proposed:?}");
        self.apply(field, rel, configured, lua_val, target, proposed);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectiveConfig {
    pub strict: bool,
    pub limits: LimitsSpec,
    pub grants: Vec<GrantSpec>,
    pub approvals: ApprovalConfigSpec,
    pub providers: ProviderPolicy,
    #[serde(default)]
    pub mcp: IndexMap<String, McpAllow>,
    pub config_hash: String,
}

impl EffectiveConfig {
    pub fn from_manifest(manifest: &Manifest) -> Self {
        let mut cfg = Self {
            strict: manifest.strict,
            limits: manifest.limits.clone(),
            grants: manifest.grants.clone(),
            approvals: manifest.approvals.clone(),
            providers: manifest.providers.clone(),
            mcp: manifest.mcp.clone(),
            config_hash: String::new(),
        };
        cfg.recompute_hash();
        cfg
    }

    pub fn recompute_hash(&mut self) {
        self.config_hash.clear();
        let bytes = serde_json::to_vec(self).unwrap_or_default();
        self.config_hash = sha256_hex_prefix(&bytes, 12);
    }
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

pub(crate) fn sha256_hex_prefix(data: &[u8], prefix_bytes: usize) -> String {
    let digest = Sha256::digest(data);
    hex_encode(&digest[..prefix_bytes.min(digest.len())])
}

/// Merge a Lua `ConfigOverride` onto `manifest`, applying only tightenings and recording any
/// loosenings or incomparable overrides in the returned report.
pub fn merge(manifest: &Manifest, over: ConfigOverride) -> (EffectiveConfig, MergeReport) {
    let mut effective = EffectiveConfig::from_manifest(manifest);
    let mut report = MergeReport::default();

    if let Some(ov_strict) = over.strict {
        report.apply_bool("strict", &mut effective.strict, ov_strict);
    }

    if let Some(lim) = over.limits {
        if let Some(ov_timeout) = lim.timeout {
            report.apply_tighten("limits.timeout", &mut effective.limits.timeout, ov_timeout);
        }
        if let Some(ov_mem) = lim.memory {
            let proposed = Some(ov_mem);
            let rel = effective.limits.memory.relation(&proposed);
            let configured = effective
                .limits
                .memory
                .map_or_else(|| "none".into(), |m| m.to_string());
            report.apply(
                "limits.memory",
                rel,
                configured,
                ov_mem.to_string(),
                &mut effective.limits.memory,
                proposed,
            );
        }
        if let Some(folders) = lim.folders {
            if let Some(ov_read) = folders.read {
                report.apply_allowlist(
                    "limits.folders.read",
                    &mut effective.limits.folders.read,
                    ov_read,
                );
            }
            if let Some(ov_write) = folders.write {
                report.apply_allowlist(
                    "limits.folders.write",
                    &mut effective.limits.folders.write,
                    ov_write,
                );
            }
        }
        if let Some(ov_hosts) = lim.hosts {
            report.apply_allowlist("limits.hosts", &mut effective.limits.hosts, ov_hosts);
        }
        if let Some(ov_lrh) = lim.limit_runtime_hosts {
            report.apply_bool(
                "limits.limitRuntimeHosts",
                &mut effective.limits.limit_runtime_hosts,
                ov_lrh,
            );
        }
        if let Some(ov_out) = lim.max_output_bytes {
            report.apply_tighten(
                "limits.max_output_bytes",
                &mut effective.limits.max_output_bytes,
                ov_out,
            );
        }
        if let Some(ov_jc) = lim.max_judge_calls {
            report.apply_tighten(
                "limits.max_judge_calls",
                &mut effective.limits.max_judge_calls,
                ov_jc,
            );
        }
        if let Some(ov_steps) = lim.max_agent_steps {
            report.apply_tighten(
                "limits.max_agent_steps",
                &mut effective.limits.max_agent_steps,
                ov_steps,
            );
        }
        if let Some(ov_tokens) = lim.max_agent_tokens {
            report.apply_tighten(
                "limits.max_agent_tokens",
                &mut effective.limits.max_agent_tokens,
                ov_tokens,
            );
        }
        if let Some(ov_ctx) = lim.max_context_tokens {
            report.apply_tighten(
                "limits.max_context_tokens",
                &mut effective.limits.max_context_tokens,
                ov_ctx,
            );
        }
        if let Some(ov_out) = lim.max_output_tokens {
            report.apply_tighten(
                "limits.max_output_tokens",
                &mut effective.limits.max_output_tokens,
                ov_out,
            );
        }
    }

    if let Some(prov) = over.providers {
        if let Some(ov_allow) = prov.allow {
            report.apply_allowlist("providers.allow", &mut effective.providers.allow, ov_allow);
        }
        if let Some(ov_default) = prov.default {
            let rel = if effective.providers.default.as_deref() == Some(ov_default.as_str()) {
                Relation::Equal
            } else if effective.providers.allow.contains(&ov_default) {
                Relation::Tighter
            } else {
                Relation::Looser
            };
            let configured = format!("{:?}", effective.providers.default);
            let lua_val = ov_default.clone();
            report.apply(
                "providers.default",
                rel,
                configured,
                lua_val,
                &mut effective.providers.default,
                Some(ov_default),
            );
        }
    }

    if let Some(ov_mcp) = over.mcp {
        let rel = mcp_relation(&effective.mcp, &ov_mcp);
        let configured = format_mcp(&effective.mcp);
        let lua_val = format_mcp(&ov_mcp);
        report.apply("mcp", rel, configured, lua_val, &mut effective.mcp, ov_mcp);
    }

    if let Some(ov_grants) = over.grants {
        let rel = if ov_grants == effective.grants {
            Relation::Equal
        } else if ov_grants.iter().all(|cand| {
            effective
                .grants
                .iter()
                .any(|base| grant_covered_by(cand, base))
        }) {
            Relation::Tighter
        } else {
            Relation::Incomparable
        };
        let configured = format!("{} grant(s)", effective.grants.len());
        let lua_val = format!("{} grant(s)", ov_grants.len());
        report.apply(
            "grants",
            rel,
            configured,
            lua_val,
            &mut effective.grants,
            ov_grants,
        );
    }

    effective.recompute_hash();
    (effective, report)
}

pub fn mcp_relation(
    base: &IndexMap<String, McpAllow>,
    other: &IndexMap<String, McpAllow>,
) -> Relation {
    let mut saw_tighter = false;
    let mut saw_looser = false;
    let mut saw_incomparable = false;
    for (server, proposed) in other {
        match base.get(server) {
            None => saw_looser = true,
            Some(current) => match server_relation(current, proposed) {
                Relation::Equal => {}
                Relation::Tighter => saw_tighter = true,
                Relation::Looser => saw_looser = true,
                Relation::Incomparable => saw_incomparable = true,
            },
        }
    }
    for server in base.keys() {
        if !other.contains_key(server) {
            saw_tighter = true;
        }
    }
    if saw_incomparable || (saw_looser && saw_tighter) {
        Relation::Incomparable
    } else if saw_looser {
        Relation::Looser
    } else if saw_tighter {
        Relation::Tighter
    } else {
        Relation::Equal
    }
}

pub fn mcp_allow_covered(
    base: &IndexMap<String, McpAllow>,
    proposed: &IndexMap<String, McpAllow>,
) -> bool {
    matches!(
        mcp_relation(base, proposed),
        Relation::Equal | Relation::Tighter
    )
}

fn server_relation(base: &McpAllow, other: &McpAllow) -> Relation {
    match (base, other) {
        (McpAllow::All, McpAllow::All) => Relation::Equal,
        (McpAllow::All, McpAllow::Tools(_)) => Relation::Tighter,
        (McpAllow::Tools(_), McpAllow::All) => Relation::Looser,
        (McpAllow::Tools(base), McpAllow::Tools(other)) => relation_allowlist(base, other),
    }
}

fn format_mcp(mcp: &IndexMap<String, McpAllow>) -> String {
    let mut parts: Vec<_> = mcp
        .iter()
        .map(|(server, allow)| match allow {
            McpAllow::All => format!("{server}=*"),
            McpAllow::Tools(tools) => format!("{server}=[{}]", tools.join(",")),
        })
        .collect();
    parts.sort();
    if parts.is_empty() {
        "(none)".into()
    } else {
        parts.join(" ")
    }
}

/// Apply narrowing merge and reject any loosening or incomparable override.
pub fn merge_strict(
    manifest: &Manifest,
    over: ConfigOverride,
) -> Result<(EffectiveConfig, MergeReport), FormatError> {
    let (effective, report) = merge(manifest, over);
    if let Some(first) = report.loosened.first() {
        let reason = match first.relation {
            Relation::Looser => "override loosens configured value",
            Relation::Incomparable => "override cannot be compared with configured value",
            _ => "invalid override",
        };
        return Err(FormatError::ConfigLoosening {
            field: first.field.clone(),
            configured: first.configured.clone(),
            lua_value: first.lua_value.clone(),
            reason: reason.into(),
        });
    }
    Ok((effective, report))
}
