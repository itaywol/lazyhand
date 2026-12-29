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

fn mcp_tool_ok(list: &Option<Vec<String>>, tool: &str) -> bool {
    match list {
        None => true,
        Some(items) if tool.is_empty() => items.iter().any(|item| item == "*"),
        Some(_) => matches_wildcard(list, tool),
    }
}

fn matches_wildcard(list: &Option<Vec<String>>, value: &str) -> bool {
    list.as_ref()
        .is_none_or(|items| items.iter().any(|item| item == "*" || item == value))
}

fn norm_target(value: &str) -> String {
    let value = value.trim().trim_end_matches('/');
    let value = value.strip_prefix("./").unwrap_or(value);
    if value.is_empty() {
        ".".into()
    } else {
        value.to_string()
    }
}

fn target_matches(pattern: &str, target: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    let pattern = norm_target(pattern);
    let target = norm_target(target);
    if pattern == target {
        return true;
    }
    globset::Glob::new(&pattern)
        .ok()
        .is_some_and(|glob| glob.compile_matcher().is_match(&target))
}

pub(in crate::engine) struct CompiledWhen {
    programs: Option<Vec<ProgramMatcher>>,
    dirs: Option<Vec<FolderRule>>,
    paths_within: Option<Vec<FolderRule>>,
    hosts: Option<Vec<String>>,
    providers: Option<Vec<String>>,
    secrets: Option<Vec<String>>,
    custom_names: Option<Vec<String>>,
    targets: Option<Vec<String>>,
    prompts: Option<Vec<String>>,
    servers: Option<Vec<String>>,
    tools: Option<Vec<String>>,
    valid: bool,
}

impl CompiledWhen {
    pub(in crate::engine) fn compile(spec: &WhenSpec, resolver: &PathResolver) -> Self {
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
            targets: spec.target.clone(),
            prompts: spec.prompt.clone(),
            servers: spec.server.clone(),
            tools: spec.tool.clone(),
            valid,
        }
    }

    pub(in crate::engine) fn is_open(&self) -> bool {
        self.valid
            && self.programs.is_none()
            && self.dirs.is_none()
            && self.paths_within.is_none()
            && self.hosts.is_none()
            && self.providers.is_none()
            && self.secrets.is_none()
            && self.custom_names.is_none()
            && self.targets.is_none()
            && self.prompts.is_none()
            && self.servers.is_none()
            && self.tools.is_none()
    }

    pub(in crate::engine) fn matches(&self, action: &Action, resolver: &PathResolver) -> bool {
        if !self.valid {
            return false;
        }
        match action {
            Action::FsRead { path } | Action::FsWrite { path } => {
                self.paths_within.as_ref().is_none_or(|rules| {
                    let canon = resolver
                        .canonicalize_path(path)
                        .unwrap_or_else(|_| path.clone());
                    rules.iter().any(|r| r.matches(&canon))
                })
            }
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
                let dir_ok = self.dirs.as_ref().is_none_or(|dirs| {
                    let canon = resolver
                        .canonicalize_path(cwd)
                        .unwrap_or_else(|_| cwd.clone());
                    dirs.iter().any(|d| d.matches(&canon))
                });
                prog_ok && dir_ok
            }
            Action::HttpRequest { host, .. } => self
                .hosts
                .as_ref()
                .is_none_or(|hosts| hosts.iter().any(|h| HostEnforcer::host_matches(h, host))),
            Action::JudgeCall { provider, prompt } => {
                matches_wildcard(&self.providers, provider)
                    && matches_wildcard(&self.prompts, prompt)
            }
            Action::SecretUse { name } => matches_wildcard(&self.secrets, name),
            Action::DisableStrictMode => true,
            Action::WorkflowRun { target } => self.targets.as_ref().is_none_or(|patterns| {
                patterns
                    .iter()
                    .any(|pattern| target_matches(pattern, target))
            }),
            Action::Introspect { method } => self.targets.as_ref().is_none_or(|patterns| {
                patterns.iter().any(|pattern| {
                    pattern == "*"
                        || pattern == method
                        || pattern == &format!("introspect.{method}")
                })
            }),
            Action::DraftsWrite { name, path, .. }
            | Action::DraftsCheck { name, path }
            | Action::DraftsTest { name, path } => {
                let name_ok = self.targets.as_ref().is_none_or(|patterns| {
                    patterns.iter().any(|pattern| target_matches(pattern, name))
                });
                let path_ok = self.paths_within.as_ref().is_none_or(|rules| {
                    let canon = resolver
                        .canonicalize_path(path)
                        .unwrap_or_else(|_| path.clone());
                    rules.iter().any(|rule| rule.matches(&canon))
                });
                name_ok && path_ok
            }
            Action::Mcp { server, tool, .. } => {
                matches_wildcard(&self.servers, server) && mcp_tool_ok(&self.tools, tool)
            }
            Action::Custom { name, .. } => matches_wildcard(&self.custom_names, name),
        }
    }
}

pub(in crate::engine) struct CompiledGrant {
    pub(in crate::engine) id: String,
    pub(in crate::engine) action: ActionKind,
    pub(in crate::engine) when: CompiledWhen,
    pub(in crate::engine) duration: GrantDuration,
    pub(in crate::engine) max_uses: Option<u32>,
}

pub(in crate::engine) struct CompiledRule {
    pub(in crate::engine) id: String,
    pub(in crate::engine) action: ActionKind,
    pub(in crate::engine) when: CompiledWhen,
    pub(in crate::engine) channel: String,
    pub(in crate::engine) effect: RuleEffect,
    pub(in crate::engine) reason: Option<String>,
}
