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

fn compile_folder_rules(
    spec: &Option<Vec<String>>,
    resolver: &PathResolver,
    valid: &mut bool,
) -> Option<Vec<FolderRule>> {
    spec.as_ref().map(|list| {
        let out: Vec<_> = list
            .iter()
            .filter_map(|d| FolderRule::compile(d, resolver).ok())
            .collect();
        if out.is_empty() && !list.is_empty() {
            *valid = false;
        }
        out
    })
}

fn matches_wildcard(list: &Option<Vec<String>>, value: &str) -> bool {
    list.as_ref()
        .is_none_or(|items| items.iter().any(|item| item == "*" || item == value))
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
            let out: Vec<_> =
                list.iter()
                    .filter_map(|p| {
                        if p == "*" {
                            Some(ProgramMatcher::Any)
                        } else {
                            resolver.resolve_program(p).ok().map(|canonical| {
                                ProgramMatcher::Resolved {
                                    canonical,
                                    raw_name: p.clone(),
                                }
                            })
                        }
                    })
                    .collect();
            // Fail closed if none of the declared programs resolved.
            if out.is_empty() && !list.is_empty() {
                valid = false;
            }
            out
        });

        let dirs = compile_folder_rules(&spec.dir, resolver, &mut valid);
        let paths_within = compile_folder_rules(&spec.path_within, resolver, &mut valid);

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
                let prog_ok = self.programs.as_ref().is_none_or(|progs| {
                    progs.iter().any(|pm| match pm {
                        ProgramMatcher::Any => true,
                        ProgramMatcher::Resolved {
                            canonical,
                            raw_name,
                        } => canonical == program || raw_name == program_name,
                    })
                });
                let dir_ok = self
                    .dirs
                    .as_ref()
                    .is_none_or(|dirs| dirs.iter().any(|d| d.matches(cwd)));
                prog_ok && dir_ok
            }
            Action::HttpRequest { host, .. } => self
                .hosts
                .as_ref()
                .is_none_or(|hosts| hosts.iter().any(|h| HostEnforcer::host_matches(h, host))),
            Action::JudgeCall { provider, .. } => matches_wildcard(&self.providers, provider),
            Action::SecretUse { name } => matches_wildcard(&self.secrets, name),
            Action::DisableStrictMode => true,
            Action::Custom { name, .. } => matches_wildcard(&self.custom_names, name),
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
