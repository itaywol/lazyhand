use std::path::{Component, Path, PathBuf};

use camino::{Utf8Path, Utf8PathBuf};

use crate::manifest::{GrantDuration, GrantSpec};

pub const HARNESSES_DIR: &str = "harnesses";
pub const DRAFTS_DIR: &str = "_drafts";
pub const RUNS_DIR: &str = "runs";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    pub root: Utf8PathBuf,
}

impl Workspace {
    pub fn discover(start: &Path) -> Option<Self> {
        let mut cur = if start.is_file() {
            start.parent()?.to_path_buf()
        } else {
            start.to_path_buf()
        };
        loop {
            if cur.join("lazyhand.toml").is_file() {
                let root = Utf8PathBuf::from_path_buf(cur).ok()?;
                return Some(Self { root });
            }
            if !cur.pop() {
                return None;
            }
        }
    }

    pub fn at(root: impl AsRef<Utf8Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }

    pub fn harnesses_dir(&self) -> PathBuf {
        self.root.join(HARNESSES_DIR).into()
    }

    pub fn drafts_dir(&self) -> PathBuf {
        self.root.join(DRAFTS_DIR).into()
    }

    pub fn runs_dir(&self) -> PathBuf {
        self.root.join(RUNS_DIR).into()
    }

    pub fn harness_dir(&self, name: &str) -> PathBuf {
        self.harnesses_dir().join(name)
    }

    pub fn draft_dir(&self, name: &str) -> PathBuf {
        self.drafts_dir().join(name)
    }

    pub fn run_trace_path(&self, run_id: &str) -> PathBuf {
        self.runs_dir().join(format!("{run_id}.jsonl"))
    }

    pub fn promoted_names(&self) -> Vec<String> {
        child_dir_names(&self.harnesses_dir())
    }

    pub fn draft_names(&self) -> Vec<String> {
        child_dir_names(&self.drafts_dir())
    }
}

fn child_dir_names(dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return names;
    };
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if validate_harness_name(&name).is_ok() {
            names.push(name);
        }
    }
    names.sort();
    names
}

pub fn validate_harness_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 128
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!("invalid harness name `{name}`"));
    }
    Ok(())
}

pub fn is_logical_harness_name(target: &str) -> bool {
    validate_harness_name(target.trim()).is_ok()
}

pub fn mentions_drafts(target: &str) -> bool {
    let norm = target
        .trim()
        .trim_matches('/')
        .trim_start_matches("./")
        .replace('\\', "/");
    norm == DRAFTS_DIR || norm.starts_with("_drafts/") || norm.contains("/_drafts/")
}

pub fn path_is_drafts(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, Component::Normal(name) if name == DRAFTS_DIR))
}

pub fn is_harness_source_rel(rel: &Path) -> bool {
    let mut comps = rel.components().filter(|c| !matches!(c, Component::CurDir));
    match comps.next() {
        Some(Component::Normal(name))
            if (name == "manifest.yaml" || name == "harness.lua" || name == "workflow.lua")
                && comps.next().is_none() =>
        {
            true
        }
        Some(Component::Normal(name))
            if name == "overrides" || name == "prompts" || name == "tests" =>
        {
            true
        }
        _ => false,
    }
}

pub fn blocks_promoted_source(workspace: &Workspace, resolved: &Path) -> bool {
    let Ok(rel) = resolved.strip_prefix(workspace.harnesses_dir()) else {
        return false;
    };
    let mut comps = rel.components();
    if comps.next().is_none() {
        return false;
    }
    let rest: PathBuf = comps.collect();
    !rest.as_os_str().is_empty() && is_harness_source_rel(&rest)
}

pub fn resolve_draft_file(workspace: &Workspace, name: &str, rel: &str) -> Result<PathBuf, String> {
    validate_harness_name(name)?;
    let clean = clean_draft_rel(rel)?;
    if !allowed_draft_rel(&clean) {
        return Err(format!(
            "drafts.write only allows manifest.yaml, workflow.lua, harness.lua, prompts/*.md, and tests/*.lua (got `{}`)",
            clean.display()
        ));
    }
    let path = workspace.draft_dir(name).join(&clean);
    let drafts = workspace.drafts_dir();
    if !path.starts_with(&drafts) {
        return Err("drafts.write path escapes `_drafts/`".into());
    }
    Ok(path)
}

fn clean_draft_rel(rel: &str) -> Result<PathBuf, String> {
    let raw = Path::new(rel.trim());
    if raw.as_os_str().is_empty() {
        return Err("draft path is empty".into());
    }
    if raw.is_absolute() {
        return Err("draft path must be relative to `_drafts/<name>/`".into());
    }
    let mut clean = PathBuf::new();
    for component in raw.components() {
        match component {
            Component::Normal(name) => clean.push(name),
            Component::CurDir => {}
            Component::ParentDir => {
                return Err("draft path escapes `_drafts/`".into());
            }
            _ => return Err("draft path escapes `_drafts/`".into()),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err("draft path is empty".into());
    }
    Ok(clean)
}

fn allowed_draft_rel(rel: &Path) -> bool {
    let mut comps = rel.components();
    match (comps.next(), comps.next(), comps.next()) {
        (Some(Component::Normal(name)), None, None) => {
            name == "manifest.yaml" || name == "workflow.lua" || name == "harness.lua"
        }
        (Some(Component::Normal(dir)), Some(Component::Normal(file)), None) => {
            let file = file.to_string_lossy();
            (dir == "prompts" && file.ends_with(".md") && !file.contains('/') && file != ".md")
                || (dir == "tests"
                    && file.ends_with(".lua")
                    && !file.contains('/')
                    && file != ".lua")
        }
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantDiff {
    pub added: Vec<GrantSpec>,
    pub removed: Vec<GrantSpec>,
    pub unchanged: Vec<GrantSpec>,
}

impl GrantDiff {
    pub fn between(previous: &[GrantSpec], next: &[GrantSpec]) -> Self {
        let mut added = Vec::new();
        let mut unchanged = Vec::new();
        let mut removed = Vec::new();
        for grant in next {
            if previous.iter().any(|old| grants_same(old, grant)) {
                unchanged.push(grant.clone());
            } else {
                added.push(grant.clone());
            }
        }
        for grant in previous {
            if !next.iter().any(|new| grants_same(grant, new)) {
                removed.push(grant.clone());
            }
        }
        Self {
            added,
            removed,
            unchanged,
        }
    }
}

fn grants_same(left: &GrantSpec, right: &GrantSpec) -> bool {
    left.action == right.action
        && left.when == right.when
        && left.duration == right.duration
        && left.max_uses == right.max_uses
}

pub fn format_grant(grant: &GrantSpec) -> String {
    let mut parts = vec![grant.action.to_string()];
    push_when(&mut parts, "program", grant.when.program.as_ref());
    push_when(&mut parts, "dir", grant.when.dir.as_ref());
    push_when(&mut parts, "path_within", grant.when.path_within.as_ref());
    push_when(&mut parts, "host", grant.when.host.as_ref());
    push_when(&mut parts, "provider", grant.when.provider.as_ref());
    push_when(&mut parts, "prompt", grant.when.prompt.as_ref());
    push_when(&mut parts, "secret", grant.when.secret.as_ref());
    push_when(&mut parts, "target", grant.when.target.as_ref());
    let duration = match grant.duration {
        GrantDuration::Once => "once",
        GrantDuration::Ongoing => "ongoing",
    };
    parts.push(format!("duration={duration}"));
    if let Some(max) = grant.max_uses {
        parts.push(format!("max_uses={max}"));
    }
    parts.join(" ")
}

fn push_when(parts: &mut Vec<String>, key: &str, values: Option<&Vec<String>>) {
    if let Some(values) = values
        && !values.is_empty()
    {
        parts.push(format!("{key}={}", values.join(",")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_names_and_draft_paths() {
        assert!(is_logical_harness_name("vuln-triage"));
        assert!(!is_logical_harness_name("./child"));
        assert!(!is_logical_harness_name("../child"));
        assert!(!is_logical_harness_name("a/b"));
        assert!(mentions_drafts("_drafts/proposed"));
        assert!(mentions_drafts("./_drafts/proposed"));
        assert!(path_is_drafts(Path::new("/ws/_drafts/proposed")));
        assert!(!path_is_drafts(Path::new("/ws/harnesses/proposed")));

        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        std::fs::write(root.join("lazyhand.toml"), "").unwrap();
        let nested = root.join("harnesses").join("demo");
        std::fs::create_dir_all(&nested).unwrap();
        let found = Workspace::discover(nested.as_std_path()).unwrap();
        assert_eq!(found.root, root);

        let ws = Workspace::at(&root);
        let ok = resolve_draft_file(&ws, "proposed", "prompts/triage.md").unwrap();
        assert!(ok.ends_with("_drafts/proposed/prompts/triage.md"));
        assert!(resolve_draft_file(&ws, "proposed", "../harnesses/demo/manifest.yaml").is_err());
        assert!(resolve_draft_file(&ws, "proposed", "prompts/../../manifest.yaml").is_err());
        assert!(resolve_draft_file(&ws, "proposed", "src/main.rs").is_err());
        assert!(resolve_draft_file(&ws, "proposed", "workflow.lua").is_ok());
        assert!(resolve_draft_file(&ws, "..", "manifest.yaml").is_err());

        let live = ws.harness_dir("demo").join("manifest.yaml");
        assert!(blocks_promoted_source(&ws, &live));
        let work = ws.harness_dir("demo").join("work").join("out.md");
        assert!(!blocks_promoted_source(&ws, &work));
    }
}
