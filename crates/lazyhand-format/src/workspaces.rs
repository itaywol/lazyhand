use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};

use camino::Utf8Path;
use serde::{Deserialize, Serialize};

use crate::share::user_share_dir;
use crate::workspace::{
    DRAFTS_DIR, Workspace, WorkspaceMember, is_workflow_dir, validate_workflow_name,
};

pub const DATA_DIR_ENV: &str = "LAZYHAND_DATA_DIR";
pub const PROJECT_ALIAS: &str = "project";
pub const PERSONAL_ALIAS: &str = "personal";
pub const WORKSPACES_STATE_FILE: &str = "workspaces.toml";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceSource {
    Project,
    Personal,
    UserConfig,
    State,
}

impl WorkspaceSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Personal => "personal",
            Self::UserConfig => "config",
            Self::State => "state",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceEntry {
    pub alias: String,
    pub root: PathBuf,
    pub available: bool,
}

impl WorkspaceEntry {
    pub fn workspace(&self) -> Option<Workspace> {
        if !self.available {
            return None;
        }
        let utf8 = Utf8Path::from_path(&self.root)?;
        Some(Workspace::at(utf8))
    }

    pub fn members(&self) -> Result<Vec<WorkspaceMember>, String> {
        entry_members(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedWorkflow {
    pub alias: String,
    pub name: String,
    pub dir: PathBuf,
    pub is_draft: bool,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceRefConfig {
    path: String,
}

#[derive(Debug, Default, Deserialize)]
struct UserWorkspacesFile {
    #[serde(default)]
    workspaces: BTreeMap<String, WorkspaceRefConfig>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StateWorkspacesFile {
    #[serde(default)]
    workspaces: BTreeMap<String, WorkspaceRefConfig>,
}

#[derive(Debug, Clone)]
pub struct WorkspaceSet {
    pub entries: Vec<WorkspaceEntry>,
    cwd: PathBuf,
    sources: Vec<WorkspaceSource>,
    alias_to_entry: BTreeMap<String, usize>,
    user_aliases: BTreeSet<String>,
}

pub fn personal_workspace_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var(DATA_DIR_ENV) {
        let dir = dir.trim();
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    user_share_dir()
}

pub fn validate_workspace_alias(alias: &str) -> Result<(), String> {
    if alias == DRAFTS_DIR
        || alias.is_empty()
        || alias.len() > 128
        || !alias
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!("invalid workspace alias `{alias}`"));
    }
    Ok(())
}

fn is_reserved_alias(alias: &str) -> bool {
    alias == PROJECT_ALIAS || alias == PERSONAL_ALIAS
}

impl WorkspaceSet {
    pub fn load(cwd: &Path) -> Result<Self, String> {
        Self::load_sources(cwd, true)
    }

    pub fn user_sources() -> Result<Self, String> {
        let cwd = std::env::current_dir().map_err(|err| err.to_string())?;
        Self::load_sources(&cwd, false)
    }

    fn load_sources(cwd: &Path, include_project: bool) -> Result<Self, String> {
        let mut entries = Vec::new();
        let mut sources = Vec::new();
        let mut seen_keys: HashMap<PathBuf, usize> = HashMap::new();
        let mut alias_to_entry: BTreeMap<String, usize> = BTreeMap::new();
        let mut user_aliases = BTreeSet::new();

        let mut push_entry = |alias: String, root: PathBuf, source: WorkspaceSource| {
            let key = canonical_key(&root);
            if let Some(&idx) = seen_keys.get(&key) {
                alias_to_entry.entry(alias).or_insert(idx);
                return;
            }
            let available = root.is_dir();
            let idx = entries.len();
            entries.push(WorkspaceEntry {
                alias: alias.clone(),
                root,
                available,
            });
            sources.push(source);
            seen_keys.insert(key, idx);
            alias_to_entry.insert(alias, idx);
        };

        if include_project && let Some(ws) = Workspace::discover(cwd) {
            push_entry(
                PROJECT_ALIAS.to_string(),
                ws.root.into_std_path_buf(),
                WorkspaceSource::Project,
            );
        }

        if let Some(personal) = personal_workspace_dir() {
            push_entry(
                PERSONAL_ALIAS.to_string(),
                personal,
                WorkspaceSource::Personal,
            );
        }

        for (alias, root) in load_user_workspaces()? {
            user_aliases.insert(alias.clone());
            push_entry(alias, root, WorkspaceSource::UserConfig);
        }

        for (alias, root) in load_state_workspaces()? {
            if is_reserved_alias(&alias) || user_aliases.contains(&alias) {
                continue;
            }
            push_entry(alias, root, WorkspaceSource::State);
        }

        Ok(Self {
            entries,
            cwd: cwd.to_path_buf(),
            sources,
            alias_to_entry,
            user_aliases,
        })
    }

    pub fn entry(&self, alias: &str) -> Option<&WorkspaceEntry> {
        let idx = *self.alias_to_entry.get(alias)?;
        self.entries.get(idx)
    }

    pub fn entry_source(&self, index: usize) -> Option<WorkspaceSource> {
        self.sources.get(index).copied()
    }

    pub fn aliases_for_entry(&self, index: usize) -> Vec<&str> {
        let primary = self.entries.get(index).map(|entry| entry.alias.as_str());
        let mut out = Vec::new();
        if let Some(alias) = primary {
            out.push(alias);
        }
        for (alias, &idx) in &self.alias_to_entry {
            if idx == index && Some(alias.as_str()) != primary {
                out.push(alias.as_str());
            }
        }
        out
    }

    pub fn add(&mut self, alias: &str, path: &Path) -> Result<(), String> {
        let alias = alias.trim();
        validate_workspace_alias(alias)?;
        if is_reserved_alias(alias) {
            return Err(format!("workspace alias `{alias}` is reserved"));
        }
        if self.user_aliases.contains(alias) {
            return Err(format!(
                "workspace alias `{alias}` is already defined in user config"
            ));
        }

        let resolved = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.cwd.join(path)
        };
        if !resolved.is_dir() {
            return Err(format!(
                "workspace path `{}` does not exist or is not a directory",
                path.display()
            ));
        }
        let canonical = resolved.canonicalize().unwrap_or(resolved);
        let path_str = canonical
            .to_str()
            .ok_or_else(|| {
                format!(
                    "workspace path `{}` is not valid UTF-8",
                    canonical.display()
                )
            })?
            .to_string();

        let state_path = state_workspaces_path()?;
        let mut state = read_state_file(&state_path)?;
        if state.workspaces.contains_key(alias) {
            return Err(format!("workspace alias `{alias}` is already registered"));
        }
        state
            .workspaces
            .insert(alias.to_string(), WorkspaceRefConfig { path: path_str });
        write_state_file(&state_path, &state)?;

        *self = Self::load(&self.cwd)?;
        Ok(())
    }

    pub fn remove(&mut self, alias: &str) -> Result<(), String> {
        let alias = alias.trim();
        if is_reserved_alias(alias) {
            return Err(format!(
                "workspace alias `{alias}` is reserved and cannot be removed"
            ));
        }

        let state_path = state_workspaces_path()?;
        let mut state = read_state_file(&state_path)?;
        if state.workspaces.remove(alias).is_none() {
            if self.user_aliases.contains(alias) {
                return Err(format!(
                    "workspace alias `{alias}` is configured in user lazyhand.toml; remove it there"
                ));
            }
            return Err(format!("workspace alias `{alias}` is not registered"));
        }
        write_state_file(&state_path, &state)?;

        *self = Self::load(&self.cwd)?;
        Ok(())
    }

    pub fn resolve_workspace(&self, spec: &str) -> Result<Workspace, String> {
        let trimmed = spec.trim();
        if let Some(entry) = self.entry(trimmed) {
            if !entry.available {
                return Err(format!(
                    "workspace `{trimmed}` at `{}` is not available",
                    entry.root.display()
                ));
            }
            let utf8 = Utf8Path::from_path(&entry.root).ok_or_else(|| {
                format!(
                    "workspace `{trimmed}` path `{}` is not valid UTF-8",
                    entry.root.display()
                )
            })?;
            return Ok(Workspace::at(utf8));
        }
        let path = Path::new(trimmed);
        let candidate = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.cwd.join(path)
        };
        if !candidate.is_dir() {
            return Err(format!("workspace `{trimmed}` does not exist"));
        }
        let utf8 = Utf8Path::from_path(&candidate).ok_or_else(|| {
            format!(
                "workspace path `{}` is not valid UTF-8",
                candidate.display()
            )
        })?;
        Ok(Workspace::at(utf8))
    }

    pub fn resolve_workflow(&self, target: &str) -> Result<ResolvedWorkflow, String> {
        self.resolve(target, false)
    }

    pub fn resolve_check_target(&self, target: &str) -> Result<ResolvedWorkflow, String> {
        self.resolve(target, true)
    }

    pub fn try_resolve(
        &self,
        target: &str,
        allow_drafts: bool,
    ) -> Result<Option<ResolvedWorkflow>, String> {
        self.resolve_inner(target, allow_drafts, false)
    }

    pub fn resolve(&self, target: &str, allow_drafts: bool) -> Result<ResolvedWorkflow, String> {
        match self.resolve_inner(target, allow_drafts, true)? {
            Some(found) => Ok(found),
            None => Err(format!("workflow `{}` not found", target.trim())),
        }
    }

    fn resolve_inner(
        &self,
        target: &str,
        allow_drafts: bool,
        strict_unknown_alias: bool,
    ) -> Result<Option<ResolvedWorkflow>, String> {
        let trimmed = target.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('.')
            || trimmed.starts_with('/')
            || trimmed.starts_with('~')
            || trimmed.contains('\\')
        {
            return Ok(None);
        }

        let parts: Vec<&str> = trimmed.split('/').collect();
        match parts.as_slice() {
            [alias, middle, name]
                if *middle == DRAFTS_DIR
                    && validate_workspace_alias(alias).is_ok()
                    && validate_workflow_name(name).is_ok() =>
            {
                if !allow_drafts {
                    return Err(format!(
                        "draft target `{trimmed}` is only supported for `check` and `test`"
                    ));
                }
                let Some(entry) = self.entry(alias) else {
                    return Err(format!("unknown workspace alias `{alias}` in `{trimmed}`"));
                };
                if !entry.available {
                    return Err(format!(
                        "workspace `{alias}` at `{}` is not available",
                        entry.root.display()
                    ));
                }
                let Some(ws) = entry.workspace() else {
                    return Err(format!(
                        "workspace `{alias}` path `{}` is not valid UTF-8",
                        entry.root.display()
                    ));
                };
                let draft = ws.draft_dir(name);
                if draft.is_dir() {
                    Ok(Some(ResolvedWorkflow {
                        alias: (*alias).to_string(),
                        name: (*name).to_string(),
                        dir: draft,
                        is_draft: true,
                    }))
                } else {
                    Err(format!("draft `{name}` not found in workspace `{alias}`"))
                }
            }
            [alias, name]
                if validate_workspace_alias(alias).is_ok()
                    && validate_workflow_name(name).is_ok() =>
            {
                let Some(entry) = self.entry(alias) else {
                    if strict_unknown_alias {
                        return Err(format!("unknown workspace alias `{alias}` in `{trimmed}`"));
                    }
                    return Ok(None);
                };
                if !entry.available {
                    return Err(format!(
                        "workspace `{alias}` at `{}` is not available",
                        entry.root.display()
                    ));
                }
                let members = entry_members(entry)?;
                if let Some(member) = members.into_iter().find(|m| m.name == *name) {
                    Ok(Some(ResolvedWorkflow {
                        alias: (*alias).to_string(),
                        name: member.name,
                        dir: member.dir,
                        is_draft: false,
                    }))
                } else {
                    Err(format!(
                        "workflow `{name}` not found in workspace `{alias}`"
                    ))
                }
            }
            [name] if validate_workflow_name(name).is_ok() => {
                let mut matches = Vec::new();
                for entry in &self.entries {
                    if !entry.available {
                        continue;
                    }
                    let members = entry_members(entry)?;
                    if let Some(member) = members.into_iter().find(|m| m.name == *name) {
                        matches.push((entry.alias.clone(), member));
                    }
                }
                match matches.len() {
                    0 => Ok(None),
                    1 => {
                        let (alias, member) = matches.pop().unwrap();
                        Ok(Some(ResolvedWorkflow {
                            alias,
                            name: member.name,
                            dir: member.dir,
                            is_draft: false,
                        }))
                    }
                    _ => {
                        let listed: Vec<String> = matches
                            .iter()
                            .map(|(alias, member)| format!("{alias}/{}", member.name))
                            .collect();
                        Err(format!(
                            "ambiguous workflow `{name}` (matches: {})",
                            listed.join(", ")
                        ))
                    }
                }
            }
            _ => Ok(None),
        }
    }
}

fn entry_members(entry: &WorkspaceEntry) -> Result<Vec<WorkspaceMember>, String> {
    if !entry.available || !entry.root.is_dir() {
        return Ok(Vec::new());
    }
    let Some(utf8) = Utf8Path::from_path(&entry.root) else {
        return Ok(Vec::new());
    };
    let ws = Workspace::at(utf8);
    let members = ws.members()?;
    if !members.is_empty() || ws.toml_path().is_file() || !is_workflow_dir(&entry.root) {
        return Ok(members);
    }
    let name = read_standalone_name(&entry.root);
    Ok(vec![WorkspaceMember {
        name,
        rel_path: ".".to_string(),
        dir: entry.root.clone(),
    }])
}

fn read_standalone_name(dir: &Path) -> String {
    #[derive(Deserialize)]
    struct NameOnly {
        #[serde(default)]
        name: Option<String>,
    }
    if let Ok(text) = std::fs::read_to_string(dir.join("manifest.yaml"))
        && let Ok(parsed) = serde_saphyr::from_str::<NameOnly>(&text)
        && let Some(name) = parsed.name
    {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    dir.file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("workflow")
        .to_string()
}

fn load_user_workspaces() -> Result<Vec<(String, PathBuf)>, String> {
    let Some(path) = lazyhand_secrets::user_config_path() else {
        return Ok(Vec::new());
    };
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("failed to read user config {}: {e}", path.display()))?;
    let parsed: UserWorkspacesFile = toml::from_str(&text)
        .map_err(|e| format!("invalid TOML in user config {}: {e}", path.display()))?;
    let base = path.parent().unwrap_or_else(|| Path::new("."));
    let mut out = Vec::with_capacity(parsed.workspaces.len());
    for (alias, spec) in parsed.workspaces {
        validate_workspace_alias(&alias)?;
        if is_reserved_alias(&alias) {
            return Err(format!(
                "workspace alias `{alias}` in {} is reserved",
                path.display()
            ));
        }
        let root = resolve_configured_path(base, &spec.path, &alias)?;
        out.push((alias, root));
    }
    Ok(out)
}

fn state_workspaces_path() -> Result<PathBuf, String> {
    lazyhand_secrets::state_dir()
        .map(|dir| dir.join(WORKSPACES_STATE_FILE))
        .ok_or_else(|| "could not determine Lazyhand state directory".to_string())
}

fn read_state_file(path: &Path) -> Result<StateWorkspacesFile, String> {
    if !path.is_file() {
        return Ok(StateWorkspacesFile::default());
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read workspace state {}: {e}", path.display()))?;
    toml::from_str(&text)
        .map_err(|e| format!("invalid TOML in workspace state {}: {e}", path.display()))
}

fn write_state_file(path: &Path, state: &StateWorkspacesFile) -> Result<(), String> {
    if state.workspaces.is_empty() {
        if path.exists() {
            std::fs::remove_file(path).map_err(|e| {
                format!(
                    "failed to remove empty workspace state {}: {e}",
                    path.display()
                )
            })?;
        }
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create state directory {}: {e}", parent.display()))?;
    }
    let text = toml::to_string_pretty(state)
        .map_err(|e| format!("failed to serialize workspace state: {e}"))?;
    std::fs::write(path, text)
        .map_err(|e| format!("failed to write workspace state {}: {e}", path.display()))
}

fn load_state_workspaces() -> Result<Vec<(String, PathBuf)>, String> {
    let Some(path) = lazyhand_secrets::state_dir().map(|dir| dir.join(WORKSPACES_STATE_FILE))
    else {
        return Ok(Vec::new());
    };
    let state = read_state_file(&path)?;
    let base = path.parent().unwrap_or_else(|| Path::new("."));
    let mut out = Vec::with_capacity(state.workspaces.len());
    for (alias, spec) in state.workspaces {
        validate_workspace_alias(&alias)?;
        let root = resolve_configured_path(base, &spec.path, &alias)?;
        out.push((alias, root));
    }
    Ok(out)
}

fn resolve_configured_path(base: &Path, raw: &str, alias: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("workspace `{alias}` has an empty path"));
    }
    let expanded = expand_tilde(trimmed);
    if expanded.is_absolute() {
        Ok(expanded)
    } else {
        Ok(base.join(expanded))
    }
}

fn expand_tilde(raw: &str) -> PathBuf {
    if raw == "~"
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home);
    }
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(raw)
}

fn canonical_key(path: &Path) -> PathBuf {
    if let Ok(canon) = path.canonicalize() {
        return canon;
    }
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests;
