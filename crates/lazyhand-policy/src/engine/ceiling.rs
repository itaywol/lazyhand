use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};

use lazyhand_format::{
    ActionKind, GrantSpec, RUNS_DIR, WORKFLOWS_DIR, Workspace, blocks_promoted_source,
    is_workflow_source_rel,
};

use super::matcher::{CompiledGrant, CompiledWhen};
use super::{PolicyEngine, Verdict};
use crate::action::Action;
use crate::limits::{AccessMode, LimitError};
use crate::resolver::{PathResolver, canonical_root};

pub(super) struct ProjectCeiling {
    project: PathBuf,
    package: PathBuf,
    drafts: Option<PathBuf>,
    authoring: bool,
    authoring_workspace: Option<Arc<OnceLock<Workspace>>>,
    workspace: Option<Workspace>,
    host_roots: Vec<PathBuf>,
}

impl ProjectCeiling {
    fn new(project: &Path, package: &Path, drafts: Option<&Path>) -> Self {
        let project = canonical_root(project);
        let workspace = Workspace::discover(&project);
        Self {
            project,
            package: canonical_root(package),
            drafts: drafts.map(canonical_root),
            authoring: false,
            authoring_workspace: None,
            workspace,
            host_roots: host_store_roots(),
        }
    }

    fn drafts_root(&self) -> Option<PathBuf> {
        if let Some(binding) = &self.authoring_workspace {
            binding
                .get()
                .map(|workspace| canonical_root(&workspace.drafts_dir()))
        } else {
            self.drafts.clone()
        }
    }

    fn deny_action(&self, action: &Action, resolver: &PathResolver) -> Option<String> {
        if self.authoring {
            match action {
                Action::FsWrite { .. } => {
                    return Some("restricted authoring runs forbid fs.write".into());
                }
                Action::ShellRun { .. } => {
                    return Some("restricted authoring runs forbid shell.run".into());
                }
                Action::WorkflowRun { .. } => {
                    return Some("restricted authoring runs forbid workflow.run".into());
                }
                _ => {}
            }
        }
        match action {
            Action::DisableStrictMode => Some("restricted runs cannot disable strict mode".into()),
            Action::FsRead { path } => self
                .check_read(path, resolver)
                .err()
                .map(|err| err.to_string()),
            Action::FsWrite { path } => self
                .check_write(path, resolver)
                .err()
                .map(|err| err.to_string()),
            Action::ShellRun { cwd, .. } => self
                .check_shell_cwd(cwd, resolver)
                .err()
                .map(|err| err.to_string()),
            Action::DraftsWrite { path, .. }
            | Action::DraftsCheck { path, .. }
            | Action::DraftsTest { path, .. } => self
                .check_drafts(path, resolver)
                .err()
                .map(|err| err.to_string()),
            _ => None,
        }
    }

    fn check_path(
        &self,
        resolved: &Path,
        mode: AccessMode,
        resolver: &PathResolver,
    ) -> Result<(), LimitError> {
        match mode {
            AccessMode::Read => self.check_read(resolved, resolver),
            AccessMode::Write => self.check_write(resolved, resolver),
        }
    }

    fn check_read(&self, path: &Path, resolver: &PathResolver) -> Result<(), LimitError> {
        let resolved = secure_path(path, resolver)?;
        if self.in_host_store(&resolved) {
            return Err(path_denied(&resolved, AccessMode::Read));
        }
        if resolved.starts_with(&self.project) || resolved.starts_with(&self.package) {
            return Ok(());
        }
        if self
            .drafts_root()
            .as_ref()
            .is_some_and(|drafts| resolved.starts_with(drafts))
        {
            return Ok(());
        }
        Err(path_denied(&resolved, AccessMode::Read))
    }

    fn check_write(&self, path: &Path, resolver: &PathResolver) -> Result<(), LimitError> {
        if self.authoring {
            return Err(path_denied(path, AccessMode::Write));
        }
        let resolved = secure_path(path, resolver)?;
        if !resolved.starts_with(&self.project) {
            return Err(path_denied(&resolved, AccessMode::Write));
        }
        if self.write_protected(&resolved) {
            return Err(path_denied(&resolved, AccessMode::Write));
        }
        Ok(())
    }

    fn check_shell_cwd(&self, cwd: &Path, resolver: &PathResolver) -> Result<(), LimitError> {
        let resolved = secure_path(cwd, resolver)?;
        if resolved.starts_with(&self.project) && !self.in_host_store(&resolved) {
            Ok(())
        } else {
            Err(path_denied(&resolved, AccessMode::Read))
        }
    }

    fn check_drafts(&self, path: &Path, resolver: &PathResolver) -> Result<(), LimitError> {
        let Some(drafts) = self.drafts_root() else {
            return Err(LimitError::PathNotAllowed {
                path: path.display().to_string(),
                mode: AccessMode::Write,
            });
        };
        let resolved = secure_path(path, resolver)?;
        if resolved.starts_with(&drafts)
            && !has_git_component(&resolved)
            && !self.in_host_store(&resolved)
        {
            Ok(())
        } else {
            Err(path_denied(&resolved, AccessMode::Write))
        }
    }

    fn write_protected(&self, resolved: &Path) -> bool {
        if has_git_component(resolved)
            || self.in_host_store(resolved)
            || resolved == self.project.join("lazyhand.toml")
            || self.package_source(resolved)
            || self
                .drafts_root()
                .as_ref()
                .is_some_and(|drafts| resolved.starts_with(drafts))
        {
            return true;
        }
        if let Some(workspace) = &self.workspace {
            let ws_root = canonical_root(workspace.root.as_std_path());
            let ws_drafts = canonical_root(&workspace.drafts_dir());
            if resolved == ws_root.join("lazyhand.toml")
                || resolved.starts_with(ws_root.join(RUNS_DIR))
                || resolved.starts_with(&ws_drafts)
                || blocks_promoted_source(workspace, resolved)
                || live_workflow_source(&ws_root, resolved)
            {
                return true;
            }
        }
        false
    }

    fn package_source(&self, resolved: &Path) -> bool {
        resolved
            .strip_prefix(&self.package)
            .ok()
            .is_some_and(|rel| {
                !rel.as_os_str().is_empty()
                    && (is_workflow_source_rel(rel) || rel == Path::new("mcp.lock.json"))
            })
    }

    fn allows_package_read(&self, resolved: &Path, resolver: &PathResolver) -> bool {
        secure_path(resolved, resolver)
            .ok()
            .is_some_and(|path| path.starts_with(&self.package) && !self.in_host_store(&path))
    }

    fn in_host_store(&self, resolved: &Path) -> bool {
        self.host_roots.iter().any(|root| {
            let in_subtree =
                |dir: &Path| dir != root && dir.starts_with(root) && resolved.starts_with(dir);
            resolved.starts_with(root)
                && !in_subtree(&self.package)
                && !self.drafts_root().as_deref().is_some_and(in_subtree)
        })
    }
}

impl PolicyEngine {
    /// Bind this engine to a restricted project run. Later approvals cannot widen the ceiling.
    pub fn restrict_project(
        &mut self,
        project: &Path,
        package: &Path,
        drafts: Option<&Path>,
        parent: Option<Arc<PolicyEngine>>,
        delegation: Option<&[GrantSpec]>,
    ) {
        self.ceiling = Some(ProjectCeiling::new(project, package, drafts));
        self.parent_policy = parent;
        self.delegation = delegation.map(|grants| compile_delegation(grants, &self.resolver));
    }

    /// Bind this engine to restricted authoring with a one-time destination workspace.
    /// Forbids `fs.write`, `shell.run`, and `workflow.run` independent of manifest grants.
    pub fn restrict_authoring(&mut self, workspace: Arc<OnceLock<Workspace>>) {
        let ceiling = self.ceiling.get_or_insert_with(|| {
            let package = if self.workflow_root.as_os_str().is_empty() {
                self.resolver.base_dir()
            } else {
                self.workflow_root.as_path()
            };
            ProjectCeiling::new(self.resolver.base_dir(), package, None)
        });
        ceiling.authoring = true;
        ceiling.drafts = None;
        ceiling.authoring_workspace = Some(workspace);
    }

    pub(super) fn restricted(&self) -> bool {
        self.ceiling.is_some()
    }

    pub(super) fn restricted_denial(&self, action: &Action) -> Option<String> {
        if let Some(ceiling) = &self.ceiling
            && let Some(reason) = ceiling.deny_action(action, &self.resolver)
        {
            return Some(reason);
        }
        if self.restricted() {
            let access = match action {
                Action::FsRead { path } => self.check_path_limit(path, AccessMode::Read, false),
                Action::FsWrite { path } => self.check_path_limit(path, AccessMode::Write, false),
                _ => Ok(()),
            };
            if let Err(err) = access {
                return Some(err.to_string());
            }
        }
        if let Some(parent) = &self.parent_policy
            && (parent.restricted() || self.restricted())
        {
            if let Some(reason) = parent.explicit_denial(action) {
                return Some(reason);
            }
            if let Verdict::Deny { reason } = parent.evaluate(action) {
                return Some(format!("parent policy does not permit action: {reason}"));
            }
        }
        if self.restricted()
            && let Some(delegation) = &self.delegation
            && !delegation_covers(delegation, action, &self.resolver)
        {
            return Some(format!(
                "action is outside delegated grants for {} ({})",
                action.kind(),
                action.target_summary()
            ));
        }
        None
    }

    pub(super) fn parent_ask_verdict(&self, action: &Action) -> Option<Verdict> {
        let parent = self.parent_policy.as_ref()?;
        if !self.restricted() && !parent.restricted() {
            return None;
        }
        match parent.evaluate(action) {
            Verdict::Ask { rule, channel } => {
                let channel = if self.channels.contains_key(&channel) {
                    channel
                } else {
                    self.default_channel.clone()
                };
                Some(Verdict::Ask { rule, channel })
            }
            _ => None,
        }
    }

    pub(super) fn restricted_kind_blocked(&self, kind: ActionKind) -> bool {
        if !self.restricted() {
            return false;
        }
        if kind == ActionKind::DisableStrictMode {
            return true;
        }
        if self.ceiling.as_ref().is_some_and(|c| c.authoring)
            && matches!(
                kind,
                ActionKind::FsWrite | ActionKind::ShellRun | ActionKind::WorkflowRun
            )
        {
            return true;
        }
        if let Some(delegation) = &self.delegation
            && !delegation.iter().any(|grant| {
                grant.action == kind
                    || (grant.action == ActionKind::Introspect && is_introspect_kind(kind))
                    || (grant.action == ActionKind::Mcp && is_mcp_kind(kind))
            })
        {
            return true;
        }
        self.parent_policy
            .as_ref()
            .is_some_and(|parent| !parent.permits_action_kind(kind))
    }

    pub(super) fn enforce_restricted_path(
        &self,
        resolved: &Path,
        mode: AccessMode,
    ) -> Result<(), LimitError> {
        if let Some(ceiling) = &self.ceiling {
            ceiling.check_path(resolved, mode, &self.resolver)?;
        }
        if let Some(parent) = &self.parent_policy {
            parent.check_path_limit(resolved, mode, false)?;
        }
        Ok(())
    }

    pub(super) fn package_read_exception(&self, resolved: &Path) -> bool {
        self.ceiling
            .as_ref()
            .is_some_and(|ceiling| ceiling.allows_package_read(resolved, &self.resolver))
    }
}

fn compile_delegation(grants: &[GrantSpec], resolver: &PathResolver) -> Vec<CompiledGrant> {
    grants
        .iter()
        .enumerate()
        .map(|(i, grant)| CompiledGrant {
            id: grant
                .id
                .clone()
                .unwrap_or_else(|| format!("delegation-{i}")),
            action: grant.action,
            when: CompiledWhen::compile(&grant.when, resolver),
            duration: grant.duration,
            max_uses: grant.max_uses,
        })
        .collect()
}

fn delegation_covers(
    delegation: &[CompiledGrant],
    action: &Action,
    resolver: &PathResolver,
) -> bool {
    delegation.iter().any(|grant| {
        super::kind_covers(grant.action, action) && grant.when.matches(action, resolver)
    })
}

fn secure_path(path: &Path, resolver: &PathResolver) -> Result<PathBuf, LimitError> {
    resolver.canonicalize_path(path).map_err(LimitError::from)
}

fn path_denied(path: &Path, mode: AccessMode) -> LimitError {
    LimitError::PathNotAllowed {
        path: path.display().to_string(),
        mode,
    }
}

fn has_git_component(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, Component::Normal(name) if name == ".git"))
}

fn live_workflow_source(project: &Path, resolved: &Path) -> bool {
    let Ok(rel) = resolved.strip_prefix(project.join(WORKFLOWS_DIR)) else {
        return false;
    };
    let mut comps = rel.components();
    if comps.next().is_none() {
        return false;
    }
    let rest: PathBuf = comps.collect();
    !rest.as_os_str().is_empty()
        && (is_workflow_source_rel(&rest) || rest == Path::new("mcp.lock.json"))
}

fn is_introspect_kind(kind: ActionKind) -> bool {
    matches!(
        kind,
        ActionKind::Introspect
            | ActionKind::IntrospectRun
            | ActionKind::IntrospectSpec
            | ActionKind::IntrospectWorkspace
            | ActionKind::IntrospectPolicy
    )
}

fn is_mcp_kind(kind: ActionKind) -> bool {
    matches!(
        kind,
        ActionKind::Mcp | ActionKind::McpCall | ActionKind::McpList | ActionKind::McpSearch
    )
}

fn host_store_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    push_env_path(&mut roots, "LAZYHAND_CONFIG_DIR");
    push_env_path(&mut roots, "LAZYHAND_STATE_DIR");
    push_env_path(&mut roots, "LAZYHAND_DATA_DIR");
    push_env_path(&mut roots, "LAZYHAND_SHARE_DIR");
    if let Some(dir) = xdg_dir("XDG_CONFIG_HOME", &[".config"]) {
        roots.push(canonical_root(&dir.join("lazyhand")));
    }
    if let Some(dir) = xdg_dir("XDG_STATE_HOME", &[".local", "state"]) {
        roots.push(canonical_root(&dir.join("lazyhand")));
    }
    if let Some(dir) = xdg_dir("XDG_DATA_HOME", &[".local", "share"]) {
        roots.push(canonical_root(&dir.join("lazyhand")));
    }
    roots
}

fn push_env_path(roots: &mut Vec<PathBuf>, key: &str) {
    if let Ok(dir) = std::env::var(key) {
        let dir = dir.trim();
        if !dir.is_empty() {
            roots.push(canonical_root(Path::new(dir)));
        }
    }
}

fn xdg_dir(env_key: &str, home_tail: &[&str]) -> Option<PathBuf> {
    if let Ok(dir) = std::env::var(env_key) {
        let dir = dir.trim();
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    let mut home = std::env::var_os("HOME").map(PathBuf::from)?;
    for part in home_tail {
        home.push(part);
    }
    Some(home)
}

#[cfg(test)]
mod ceiling_tests;
