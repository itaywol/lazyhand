use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::FormatError;
use crate::manifest::{
    ApprovalConfigSpec, ByteSizeSpec, DurationSpec, FolderLimitsSpec, GrantSpec, LimitsSpec,
    Manifest, ProviderPolicy, WhenSpec,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Relation {
    Tighter,
    Equal,
    Looser,
    Incomparable,
}

pub trait Tighten {
    /// Compare `other` (proposed override) against `self` (configured baseline).
    /// Returns `Tighter` if `other` is strictly more restrictive than `self`.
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

/// For `limit_runtime_hosts` and `strict`: `true` is tighter than `false`.
pub fn relation_bool_true_is_tighter(base: bool, other: bool) -> Relation {
    match (base, other) {
        (false, true) => Relation::Tighter,
        (true, false) => Relation::Looser,
        _ => Relation::Equal,
    }
}

/// Compare two allow-lists: a subset is tighter; adding anything not in baseline is looser/incomparable.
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
    // Duration: Once is tighter than Ongoing; Ongoing cannot tighten Once.
    use crate::manifest::GrantDuration;
    if matches!(
        (base.duration, candidate.duration),
        (GrantDuration::Once, GrantDuration::Ongoing)
    ) {
        return false;
    }
    // max_uses: candidate cannot exceed base.
    match (base.max_uses, candidate.max_uses) {
        (Some(b), Some(c)) if c > b => return false,
        (Some(_), None) => return false,
        _ => {}
    }

    let check_when = |b: &WhenSpec, c: &WhenSpec| {
        let fields = [
            opt_allowlist_relation(&b.program, &c.program),
            opt_allowlist_relation(&b.dir, &c.dir),
            opt_allowlist_relation(&b.path_within, &c.path_within),
            opt_allowlist_relation(&b.host, &c.host),
            opt_allowlist_relation(&b.provider, &c.provider),
            opt_allowlist_relation(&b.secret, &c.secret),
            opt_allowlist_relation(&b.custom_name, &c.custom_name),
        ];
        fields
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

pub fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{:02x}", b);
    }
    s
}

/// Merge manifest configuration with a Lua `ConfigOverride`, classifying every change as
/// tightening or loosening/incomparable. Does NOT apply loosening overrides to `EffectiveConfig`.
pub fn merge(manifest: &Manifest, over: ConfigOverride) -> (EffectiveConfig, MergeReport) {
    let mut effective = EffectiveConfig::from_manifest(manifest);
    let mut report = MergeReport::default();

    // strict
    if let Some(ov_strict) = over.strict {
        match relation_bool_true_is_tighter(effective.strict, ov_strict) {
            Relation::Tighter => {
                report.tightened.push(Tightening {
                    field: "strict".into(),
                    configured: effective.strict.to_string(),
                    lua_value: ov_strict.to_string(),
                });
                effective.strict = ov_strict;
            }
            Relation::Equal => {}
            rel @ (Relation::Looser | Relation::Incomparable) => {
                report.loosened.push(Loosening {
                    field: "strict".into(),
                    configured: effective.strict.to_string(),
                    lua_value: ov_strict.to_string(),
                    relation: rel,
                });
            }
        }
    }

    // limits
    if let Some(lim) = over.limits {
        if let Some(ov_timeout) = lim.timeout {
            match effective.limits.timeout.relation(&ov_timeout) {
                Relation::Tighter => {
                    report.tightened.push(Tightening {
                        field: "limits.timeout".into(),
                        configured: effective.limits.timeout.to_string(),
                        lua_value: ov_timeout.to_string(),
                    });
                    effective.limits.timeout = ov_timeout;
                }
                Relation::Equal => {}
                rel @ (Relation::Looser | Relation::Incomparable) => {
                    report.loosened.push(Loosening {
                        field: "limits.timeout".into(),
                        configured: effective.limits.timeout.to_string(),
                        lua_value: ov_timeout.to_string(),
                        relation: rel,
                    });
                }
            }
        }

        if let Some(ov_mem) = lim.memory {
            let proposed = Some(ov_mem);
            match effective.limits.memory.relation(&proposed) {
                Relation::Tighter => {
                    report.tightened.push(Tightening {
                        field: "limits.memory".into(),
                        configured: effective
                            .limits
                            .memory
                            .map(|m| m.to_string())
                            .unwrap_or_else(|| "none".into()),
                        lua_value: ov_mem.to_string(),
                    });
                    effective.limits.memory = proposed;
                }
                Relation::Equal => {}
                rel @ (Relation::Looser | Relation::Incomparable) => {
                    report.loosened.push(Loosening {
                        field: "limits.memory".into(),
                        configured: effective
                            .limits
                            .memory
                            .map(|m| m.to_string())
                            .unwrap_or_else(|| "none".into()),
                        lua_value: ov_mem.to_string(),
                        relation: rel,
                    });
                }
            }
        }

        if let Some(folders) = lim.folders {
            if let Some(ov_read) = folders.read {
                match relation_allowlist(&effective.limits.folders.read, &ov_read) {
                    Relation::Tighter => {
                        report.tightened.push(Tightening {
                            field: "limits.folders.read".into(),
                            configured: format!("{:?}", effective.limits.folders.read),
                            lua_value: format!("{:?}", ov_read),
                        });
                        effective.limits.folders.read = ov_read;
                    }
                    Relation::Equal => {}
                    rel @ (Relation::Looser | Relation::Incomparable) => {
                        report.loosened.push(Loosening {
                            field: "limits.folders.read".into(),
                            configured: format!("{:?}", effective.limits.folders.read),
                            lua_value: format!("{:?}", ov_read),
                            relation: rel,
                        });
                    }
                }
            }
            if let Some(ov_write) = folders.write {
                match relation_allowlist(&effective.limits.folders.write, &ov_write) {
                    Relation::Tighter => {
                        report.tightened.push(Tightening {
                            field: "limits.folders.write".into(),
                            configured: format!("{:?}", effective.limits.folders.write),
                            lua_value: format!("{:?}", ov_write),
                        });
                        effective.limits.folders.write = ov_write;
                    }
                    Relation::Equal => {}
                    rel @ (Relation::Looser | Relation::Incomparable) => {
                        report.loosened.push(Loosening {
                            field: "limits.folders.write".into(),
                            configured: format!("{:?}", effective.limits.folders.write),
                            lua_value: format!("{:?}", ov_write),
                            relation: rel,
                        });
                    }
                }
            }
        }

        if let Some(ov_hosts) = lim.hosts {
            match relation_allowlist(&effective.limits.hosts, &ov_hosts) {
                Relation::Tighter => {
                    report.tightened.push(Tightening {
                        field: "limits.hosts".into(),
                        configured: format!("{:?}", effective.limits.hosts),
                        lua_value: format!("{:?}", ov_hosts),
                    });
                    effective.limits.hosts = ov_hosts;
                }
                Relation::Equal => {}
                rel @ (Relation::Looser | Relation::Incomparable) => {
                    report.loosened.push(Loosening {
                        field: "limits.hosts".into(),
                        configured: format!("{:?}", effective.limits.hosts),
                        lua_value: format!("{:?}", ov_hosts),
                        relation: rel,
                    });
                }
            }
        }

        if let Some(ov_lrh) = lim.limit_runtime_hosts {
            match relation_bool_true_is_tighter(effective.limits.limit_runtime_hosts, ov_lrh) {
                Relation::Tighter => {
                    report.tightened.push(Tightening {
                        field: "limits.limitRuntimeHosts".into(),
                        configured: effective.limits.limit_runtime_hosts.to_string(),
                        lua_value: ov_lrh.to_string(),
                    });
                    effective.limits.limit_runtime_hosts = ov_lrh;
                }
                Relation::Equal => {}
                rel @ (Relation::Looser | Relation::Incomparable) => {
                    report.loosened.push(Loosening {
                        field: "limits.limitRuntimeHosts".into(),
                        configured: effective.limits.limit_runtime_hosts.to_string(),
                        lua_value: ov_lrh.to_string(),
                        relation: rel,
                    });
                }
            }
        }

        if let Some(ov_out) = lim.max_output_bytes {
            match effective.limits.max_output_bytes.relation(&ov_out) {
                Relation::Tighter => {
                    report.tightened.push(Tightening {
                        field: "limits.max_output_bytes".into(),
                        configured: effective.limits.max_output_bytes.to_string(),
                        lua_value: ov_out.to_string(),
                    });
                    effective.limits.max_output_bytes = ov_out;
                }
                Relation::Equal => {}
                rel @ (Relation::Looser | Relation::Incomparable) => {
                    report.loosened.push(Loosening {
                        field: "limits.max_output_bytes".into(),
                        configured: effective.limits.max_output_bytes.to_string(),
                        lua_value: ov_out.to_string(),
                        relation: rel,
                    });
                }
            }
        }

        if let Some(ov_jc) = lim.max_judge_calls {
            match effective.limits.max_judge_calls.relation(&ov_jc) {
                Relation::Tighter => {
                    report.tightened.push(Tightening {
                        field: "limits.max_judge_calls".into(),
                        configured: effective.limits.max_judge_calls.to_string(),
                        lua_value: ov_jc.to_string(),
                    });
                    effective.limits.max_judge_calls = ov_jc;
                }
                Relation::Equal => {}
                rel @ (Relation::Looser | Relation::Incomparable) => {
                    report.loosened.push(Loosening {
                        field: "limits.max_judge_calls".into(),
                        configured: effective.limits.max_judge_calls.to_string(),
                        lua_value: ov_jc.to_string(),
                        relation: rel,
                    });
                }
            }
        }
    }

    // providers
    if let Some(prov) = over.providers {
        if let Some(ov_allow) = prov.allow {
            match relation_allowlist(&effective.providers.allow, &ov_allow) {
                Relation::Tighter => {
                    report.tightened.push(Tightening {
                        field: "providers.allow".into(),
                        configured: format!("{:?}", effective.providers.allow),
                        lua_value: format!("{:?}", ov_allow),
                    });
                    effective.providers.allow = ov_allow;
                }
                Relation::Equal => {}
                rel @ (Relation::Looser | Relation::Incomparable) => {
                    report.loosened.push(Loosening {
                        field: "providers.allow".into(),
                        configured: format!("{:?}", effective.providers.allow),
                        lua_value: format!("{:?}", ov_allow),
                        relation: rel,
                    });
                }
            }
        }
        if let Some(ov_default) = prov.default {
            if effective.providers.default.as_deref() == Some(ov_default.as_str()) {
                // Equal
            } else if effective.providers.allow.contains(&ov_default) {
                report.tightened.push(Tightening {
                    field: "providers.default".into(),
                    configured: format!("{:?}", effective.providers.default),
                    lua_value: ov_default.clone(),
                });
                effective.providers.default = Some(ov_default);
            } else {
                report.loosened.push(Loosening {
                    field: "providers.default".into(),
                    configured: format!("{:?}", effective.providers.default),
                    lua_value: ov_default,
                    relation: Relation::Looser,
                });
            }
        }
    }

    // grants: every grant in Lua override must be covered by an existing manifest grant
    if let Some(ov_grants) = over.grants {
        let all_covered = ov_grants
            .iter()
            .all(|cand| effective.grants.iter().any(|base| grant_covered_by(cand, base)));
        if ov_grants == effective.grants {
            // Equal
        } else if all_covered {
            report.tightened.push(Tightening {
                field: "grants".into(),
                configured: format!("{} grant(s)", effective.grants.len()),
                lua_value: format!("{} grant(s)", ov_grants.len()),
            });
            effective.grants = ov_grants;
        } else {
            report.loosened.push(Loosening {
                field: "grants".into(),
                configured: format!("{} grant(s)", effective.grants.len()),
                lua_value: format!("{} grant(s)", ov_grants.len()),
                relation: Relation::Incomparable,
            });
        }
    }

    // Silence unused import warning for FolderLimitsSpec if not directly named
    let _: &FolderLimitsSpec = &effective.limits.folders;
    effective.recompute_hash();
    (effective, report)
}

/// Apply the narrowing rule (section 0.1 & 3.3):
/// Tightening applies silently. Any loosening or incomparable override is rejected
/// with a `FormatError::ConfigLoosening` before the run starts.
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
