use std::path::PathBuf;

use lazyhand_format::{ActionKind, GrantDuration, RuleEffect, WhenSpec};

use crate::action::Action;
use crate::limits::{FolderRule, HostEnforcer};
use crate::resolver::PathResolver;

#[derive(Debug, Clone)]
enum ProgramMatcher {
    Any,
    Resolved {
        canonical: PathBuf,
        raw_name: String,
    },
}

pub(super) struct CompiledWhen {
    programs: Option<Vec<ProgramMatcher>>,
    dirs: Option<Vec<FolderRule>>,
    paths_within: Option<Vec<FolderRule>>,
    hosts: Option<Vec<String>>,
    providers: Option<Vec<String>>,
    secrets: Option<Vec<String>>,
    custom_names: Option<Vec<String>>,
    valid: bool,
}

impl CompiledWhen {
    pub(super) fn compile(spec: &WhenSpec, resolver: &PathResolver) -> Self {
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
            // Fail closed if none of the declared programs resolved.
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

    pub(super) fn matches(&self, action: &Action) -> bool {
        if !self.valid {
            return false;
        }
        match action {
            Action::FsRead { path } | Action::FsWrite { path } => self
                .paths_within
                .as_ref()
                .is_none_or(|rules| rules.iter().any(|r| r.matches(path))),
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
                if let Some(dirs) = &self.dirs
                    && !dirs.iter().any(|d| d.matches(cwd))
                {
                    return false;
                }
                true
            }
            Action::HttpRequest { host, .. } => self
                .hosts
                .as_ref()
                .is_none_or(|hosts| hosts.iter().any(|h| HostEnforcer::host_matches(h, host))),
            Action::JudgeCall { provider, .. } => self
                .providers
                .as_ref()
                .is_none_or(|provs| provs.iter().any(|p| p == "*" || p == provider)),
            Action::SecretUse { name } => self
                .secrets
                .as_ref()
                .is_none_or(|secrets| secrets.iter().any(|s| s == "*" || s == name)),
            Action::DisableStrictMode => true,
            Action::Custom { name, .. } => self
                .custom_names
                .as_ref()
                .is_none_or(|names| names.iter().any(|n| n == "*" || n == name)),
        }
    }
}

pub(super) struct CompiledGrant {
    pub(super) id: String,
    pub(super) action: ActionKind,
    pub(super) when: CompiledWhen,
    pub(super) duration: GrantDuration,
    pub(super) max_uses: Option<u32>,
}

pub(super) struct CompiledRule {
    pub(super) id: String,
    pub(super) action: ActionKind,
    pub(super) when: CompiledWhen,
    pub(super) channel: String,
    pub(super) effect: RuleEffect,
    pub(super) reason: Option<String>,
}
