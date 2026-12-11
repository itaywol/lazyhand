use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::FormatError;
use crate::manifest::{
    ApprovalConfigSpec, ByteSizeSpec, DurationSpec, GrantDuration, GrantSpec, LimitsSpec, Manifest,
    ProviderPolicy, WhenSpec,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Relation {
    Tighter,
    Equal,
    Looser,
    Incomparable,
}

pub trait Tighten {
    /// Compare a proposed override (`other`) against a configured baseline (`self`).
    fn relation(&self, other: &Self) -> Relation;
}

impl Tighten for DurationSpec {
    fn relation(&self, other: &Self) -> Relation {
        match other.0.cmp(&self.0) {
            std::cmp::Ordering::Less => Relation::Tighter,
            std::cmp::Ordering::Equal => Relation::Equal,
            std::cmp::Ordering::Greater => Relation::Looser,
        }
    }
}

impl Tighten for Option<ByteSizeSpec> {
    fn relation(&self, other: &Self) -> Relation {
        match (self, other) {
            (None, None) => Relation::Equal,
            (None, Some(_)) => Relation::Tighter,
            (Some(_), None) => Relation::Looser,
            (Some(base), Some(ov)) => match ov.0.cmp(&base.0) {
                std::cmp::Ordering::Less => Relation::Tighter,
                std::cmp::Ordering::Equal => Relation::Equal,
                std::cmp::Ordering::Greater => Relation::Looser,
            },
        }
    }
}

impl Tighten for u64 {
    fn relation(&self, other: &Self) -> Relation {
        match other.cmp(self) {
            std::cmp::Ordering::Less => Relation::Tighter,
            std::cmp::Ordering::Equal => Relation::Equal,
            std::cmp::Ordering::Greater => Relation::Looser,
        }
    }
}

impl Tighten for u32 {
    fn relation(&self, other: &Self) -> Relation {
        match other.cmp(self) {
            std::cmp::Ordering::Less => Relation::Tighter,
            std::cmp::Ordering::Equal => Relation::Equal,
            std::cmp::Ordering::Greater => Relation::Looser,
        }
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

fn grant_covered_by(candidate: &GrantSpec, base: &GrantSpec) -> bool {
    if candidate.action != base.action {
        return false;
    }
    if matches!(
        (base.duration, candidate.duration),
        (GrantDuration::Once, GrantDuration::Ongoing)
    ) {
        return false;
    }
    match (base.max_uses, candidate.max_uses) {
        (Some(b), Some(c)) if c > b => return false,
        (Some(_), None) => return false,
        _ => {}
    }

    let check_when = |b: &WhenSpec, c: &WhenSpec| {
        [
            opt_allowlist_relation(&b.program, &c.program),
            opt_allowlist_relation(&b.dir, &c.dir),
            opt_allowlist_relation(&b.path_within, &c.path_within),
            opt_allowlist_relation(&b.host, &c.host),
            opt_allowlist_relation(&b.provider, &c.provider),
            opt_allowlist_relation(&b.secret, &c.secret),
            opt_allowlist_relation(&b.custom_name, &c.custom_name),
        ]
        .iter()
        .all(|r| matches!(r, Relation::Equal | Relation::Tighter))
    };

    check_when(&base.when, &candidate.when)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderLimitsOverride {
    #[serde(default)]
    pub read: Option<Vec<String>>,
    #[serde(default)]
    pub write: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProvidersOverride {
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub allow: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectiveConfig {
    pub strict: bool,
    pub limits: LimitsSpec,
    pub grants: Vec<GrantSpec>,
    pub approvals: ApprovalConfigSpec,
    pub providers: ProviderPolicy,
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
            config_hash: String::new(),
        };
        cfg.recompute_hash();
        cfg
    }

    pub fn recompute_hash(&mut self) {
        self.config_hash.clear();
        let bytes = serde_json::to_vec(self).unwrap_or_default();
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        let digest = hasher.finalize();
        self.config_hash = hex_encode(&digest[..12]);
    }
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{:02x}", b);
    }
    s
}

/// Merge a Lua `ConfigOverride` onto `manifest`, applying only tightenings and recording any
/// loosenings or incomparable overrides in the returned report.
pub fn merge(manifest: &Manifest, over: ConfigOverride) -> (EffectiveConfig, MergeReport) {
    let mut effective = EffectiveConfig::from_manifest(manifest);
    let mut report = MergeReport::default();

    if let Some(ov_strict) = over.strict {
        let rel = relation_bool_true_is_tighter(effective.strict, ov_strict);
        let configured = effective.strict.to_string();
        report.apply(
            "strict",
            rel,
            configured,
            ov_strict.to_string(),
            &mut effective.strict,
            ov_strict,
        );
    }

    if let Some(lim) = over.limits {
        if let Some(ov_timeout) = lim.timeout {
            let rel = effective.limits.timeout.relation(&ov_timeout);
            let configured = effective.limits.timeout.to_string();
            report.apply(
                "limits.timeout",
                rel,
                configured,
                ov_timeout.to_string(),
                &mut effective.limits.timeout,
                ov_timeout,
            );
        }

        if let Some(ov_mem) = lim.memory {
            let proposed = Some(ov_mem);
            let rel = effective.limits.memory.relation(&proposed);
            let configured = effective
                .limits
                .memory
                .map(|m| m.to_string())
                .unwrap_or_else(|| "none".into());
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
                let rel = relation_allowlist(&effective.limits.folders.read, &ov_read);
                let configured = format!("{:?}", effective.limits.folders.read);
                let lua_val = format!("{:?}", ov_read);
                report.apply(
                    "limits.folders.read",
                    rel,
                    configured,
                    lua_val,
                    &mut effective.limits.folders.read,
                    ov_read,
                );
            }
            if let Some(ov_write) = folders.write {
                let rel = relation_allowlist(&effective.limits.folders.write, &ov_write);
                let configured = format!("{:?}", effective.limits.folders.write);
                let lua_val = format!("{:?}", ov_write);
                report.apply(
                    "limits.folders.write",
                    rel,
                    configured,
                    lua_val,
                    &mut effective.limits.folders.write,
                    ov_write,
                );
            }
        }

        if let Some(ov_hosts) = lim.hosts {
            let rel = relation_allowlist(&effective.limits.hosts, &ov_hosts);
            let configured = format!("{:?}", effective.limits.hosts);
            let lua_val = format!("{:?}", ov_hosts);
            report.apply(
                "limits.hosts",
                rel,
                configured,
                lua_val,
                &mut effective.limits.hosts,
                ov_hosts,
            );
        }

        if let Some(ov_lrh) = lim.limit_runtime_hosts {
            let rel = relation_bool_true_is_tighter(effective.limits.limit_runtime_hosts, ov_lrh);
            let configured = effective.limits.limit_runtime_hosts.to_string();
            report.apply(
                "limits.limitRuntimeHosts",
                rel,
                configured,
                ov_lrh.to_string(),
                &mut effective.limits.limit_runtime_hosts,
                ov_lrh,
            );
        }

        if let Some(ov_out) = lim.max_output_bytes {
            let rel = effective.limits.max_output_bytes.relation(&ov_out);
            let configured = effective.limits.max_output_bytes.to_string();
            report.apply(
                "limits.max_output_bytes",
                rel,
                configured,
                ov_out.to_string(),
                &mut effective.limits.max_output_bytes,
                ov_out,
            );
        }

        if let Some(ov_jc) = lim.max_judge_calls {
            let rel = effective.limits.max_judge_calls.relation(&ov_jc);
            let configured = effective.limits.max_judge_calls.to_string();
            report.apply(
                "limits.max_judge_calls",
                rel,
                configured,
                ov_jc.to_string(),
                &mut effective.limits.max_judge_calls,
                ov_jc,
            );
        }
    }

    if let Some(prov) = over.providers {
        if let Some(ov_allow) = prov.allow {
            let rel = relation_allowlist(&effective.providers.allow, &ov_allow);
            let configured = format!("{:?}", effective.providers.allow);
            let lua_val = format!("{:?}", ov_allow);
            report.apply(
                "providers.allow",
                rel,
                configured,
                lua_val,
                &mut effective.providers.allow,
                ov_allow,
            );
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
