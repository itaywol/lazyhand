use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use camino::{Utf8Path, Utf8PathBuf};
use serde::Deserialize;
use serde::de::{self, Deserializer};

use crate::manifest::{DurationSpec, GrantDuration, GrantSpec};
use crate::secrets_config::{SecretsConfig, secrets_from_toml};

pub const WORKFLOWS_DIR: &str = "workflows";
pub const DRAFTS_DIR: &str = "_drafts";
pub const RUNS_DIR: &str = "runs";

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct WorkspaceConfig {
    #[serde(default)]
    pub workflows: Option<Vec<String>>,
    #[serde(default)]
    pub promote_to: Option<String>,
    #[serde(default)]
    pub default: Option<String>,
}

/// `[approvals].channel` in `lazyhand.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalChannelSetting {
    Terminal,
    Deny,
    Script(String),
}

impl<'de> Deserialize<'de> for ApprovalChannelSetting {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        let value = raw.trim();
        match value {
            "terminal" => Ok(Self::Terminal),
            "deny" => Ok(Self::Deny),
            other if is_approval_script_path(other) => Ok(Self::Script(other.to_string())),
            _ => Err(de::Error::custom(
                "approvals.channel must be \"terminal\", \"deny\", or a path to an approval script",
            )),
        }
    }
}

fn is_approval_script_path(value: &str) -> bool {
    if value.is_empty() {
        return false;
    }
    let path = Path::new(value);
    path.extension().is_some() || value.contains('/') || value.contains('\\')
}

pub const DEFAULT_TELEGRAM_BOT_TOKEN_SECRET: &str = "TELEGRAM_BOT_TOKEN";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TelegramApprovalsConfig {
    pub enabled: bool,
    pub bot_token_secret: String,
    pub allowed_chat_ids: Vec<i64>,
    pub api_base_url: Option<String>,
    pub poll_timeout_secs: u64,
    pub request_timeout: DurationSpec,
}

impl Default for TelegramApprovalsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bot_token_secret: DEFAULT_TELEGRAM_BOT_TOKEN_SECRET.to_string(),
            allowed_chat_ids: Vec::new(),
            api_base_url: None,
            poll_timeout_secs: 25,
            request_timeout: DurationSpec(Duration::from_secs(30)),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ApprovalsConfig {
    pub channel: Option<ApprovalChannelSetting>,
    pub telegram: TelegramApprovalsConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceMember {
    pub name: String,
    pub rel_path: String,
    pub dir: PathBuf,
}

#[derive(Debug, Default, Deserialize)]
struct LazyhandToml {
    #[serde(default)]
    workspace: Option<WorkspaceConfig>,
    #[serde(default)]
    approvals: Option<ApprovalsConfig>,
}

#[derive(Debug, Default, Deserialize)]
struct ManifestNameOnly {
    #[serde(default)]
    name: Option<String>,
}

pub fn is_workflow_dir(dir: &Path) -> bool {
    dir.join("manifest.yaml").is_file() && dir.join("workflow.lua").is_file()
}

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

    pub fn toml_path(&self) -> PathBuf {
        self.root.join("lazyhand.toml").into()
    }

    pub fn config(&self) -> Result<WorkspaceConfig, String> {
        Ok(self.read_toml()?.workspace.unwrap_or_default())
    }

    pub fn approvals(&self) -> Result<ApprovalsConfig, String> {
        Ok(self.read_toml()?.approvals.unwrap_or_default())
    }

    /// `[secrets]` from this workspace file. `Ok(None)` when the table is absent.
    pub fn secrets(&self) -> Result<Option<SecretsConfig>, String> {
        let path = self.toml_path();
        if !path.is_file() {
            return Ok(None);
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        secrets_from_toml(&text).map_err(|e| format!("invalid TOML in {}: {e}", path.display()))
    }

    fn read_toml(&self) -> Result<LazyhandToml, String> {
        let path = self.toml_path();
        if !path.is_file() {
            return Ok(LazyhandToml::default());
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        toml::from_str(&text).map_err(|e| format!("invalid TOML in {}: {e}", path.display()))
    }

    pub fn member_patterns(&self) -> Result<Vec<String>, String> {
        Ok(self
            .config()?
            .workflows
            .unwrap_or_else(|| vec![format!("{WORKFLOWS_DIR}/*")]))
    }

    pub fn promote_to_rel(&self) -> Result<String, String> {
        let raw = self
            .config()?
            .promote_to
            .unwrap_or_else(|| WORKFLOWS_DIR.to_string());
        let segs = normalize_rel_segments(&raw, false)?;
        if segs.is_empty() {
            Ok(".".to_string())
        } else {
            Ok(segs.join("/"))
        }
    }

    pub fn promote_dest(&self, name: &str) -> Result<(String, PathBuf), String> {
        validate_workflow_name(name)?;
        let base = self.promote_to_rel()?;
        let rel = if base == "." {
            name.to_string()
        } else {
            format!("{base}/{name}")
        };
        let dir = self.root.join(&rel).into_std_path_buf();
        Ok((rel, dir))
    }

    pub fn members(&self) -> Result<Vec<WorkspaceMember>, String> {
        let patterns = self.member_patterns()?;
        let mut seen_rel = HashSet::new();
        let mut by_name: BTreeMap<String, WorkspaceMember> = BTreeMap::new();
        for pattern in &patterns {
            for (rel_path, dir) in expand_pattern(self.root.as_std_path(), pattern)? {
                if !seen_rel.insert(rel_path.clone()) {
                    continue;
                }
                let name = read_member_name(&dir);
                if let Some(prev) = by_name.get(&name) {
                    return Err(format!(
                        "duplicate workflow name `{name}` in workspace `{}`: `{}` and `{}`",
                        self.root, prev.rel_path, rel_path
                    ));
                }
                by_name.insert(
                    name.clone(),
                    WorkspaceMember {
                        name,
                        rel_path,
                        dir,
                    },
                );
            }
        }
        Ok(by_name.into_values().collect())
    }

    pub fn find_member(&self, name: &str) -> Result<Option<WorkspaceMember>, String> {
        Ok(self.members()?.into_iter().find(|m| m.name == name))
    }

    pub fn pattern_matches_rel(&self, rel: &str) -> Result<bool, String> {
        patterns_match_rel(&self.member_patterns()?, rel)
    }

    pub fn append_member_to_toml(&self, rel: &str) -> Result<bool, String> {
        let Some((_, updated)) = self.plan_append_members_to_toml(&[rel])? else {
            return Ok(false);
        };
        let path = self.toml_path();
        std::fs::write(&path, updated)
            .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
        Ok(true)
    }

    pub fn plan_append_members_to_toml(
        &self,
        rels: &[&str],
    ) -> Result<Option<(Vec<String>, String)>, String> {
        let path = self.toml_path();
        let existing = match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
                return Err(format!(
                    "cannot update {}: must be a regular file",
                    path.display()
                ));
            }
            Ok(_) => std::fs::read_to_string(&path)
                .map_err(|e| format!("failed to read {}: {e}", path.display()))?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(err) => return Err(format!("failed to inspect {}: {err}", path.display())),
        };
        let mut patterns = self.member_patterns()?;
        let mut updated = existing;
        let mut added = Vec::new();
        for &rel in rels {
            if patterns_match_rel(&patterns, rel)? {
                continue;
            }
            updated = insert_workspace_workflow(&updated, rel)?;
            patterns.push(rel.to_string());
            added.push(rel.to_string());
        }
        if added.is_empty() {
            return Ok(None);
        }
        toml::from_str::<toml::Value>(&updated)
            .map_err(|e| format!("failed to update {}: {e}", path.display()))?;
        Ok(Some((added, updated)))
    }

    pub fn is_draft_file_rel(rel: &Path) -> bool {
        allowed_draft_rel(rel)
    }

    pub fn workflows_dir(&self) -> PathBuf {
        self.root.join(WORKFLOWS_DIR).into()
    }

    pub fn drafts_dir(&self) -> PathBuf {
        self.root.join(DRAFTS_DIR).into()
    }

    pub fn runs_dir(&self) -> PathBuf {
        self.root.join(RUNS_DIR).into()
    }

    pub fn workflow_dir(&self, name: &str) -> PathBuf {
        if let Ok(Some(member)) = self.find_member(name) {
            return member.dir;
        }
        self.workflows_dir().join(name)
    }

    pub fn draft_dir(&self, name: &str) -> PathBuf {
        self.drafts_dir().join(name)
    }

    pub fn inspect_draft(&self, name: &str) -> Result<(), String> {
        validate_workflow_name(name)?;
        assert_real_dir(&self.drafts_dir(), "`_drafts`")?;
        let draft = self.draft_dir(name);
        assert_real_dir(&draft, &format!("`_drafts/{name}`"))?;
        inspect_draft_tree(&draft, Path::new(""))
    }

    pub fn run_trace_path(&self, run_id: &str) -> PathBuf {
        self.runs_dir().join(format!("{run_id}.jsonl"))
    }

    pub fn promoted_names(&self) -> Vec<String> {
        match self.members() {
            Ok(members) => members.into_iter().map(|m| m.name).collect(),
            Err(_) => child_dir_names(&self.workflows_dir()),
        }
    }

    pub fn draft_names(&self) -> Vec<String> {
        child_dir_names(&self.drafts_dir())
    }
}

fn is_excluded_segment(seg: &str) -> bool {
    seg.starts_with('.') || seg == DRAFTS_DIR || seg == RUNS_DIR
}

fn patterns_match_rel(patterns: &[String], rel: &str) -> Result<bool, String> {
    let target = normalize_rel_segments(rel, false)?;
    for pattern in patterns {
        let pat = normalize_rel_segments(pattern, true)?;
        if pat.len() == target.len()
            && pat
                .iter()
                .zip(target.iter())
                .all(|(p, t)| p == "*" || p == t)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn normalize_rel_segments(raw: &str, allow_wildcard: bool) -> Result<Vec<String>, String> {
    let trimmed = raw.trim().replace('\\', "/");
    if trimmed.starts_with('/') {
        return Err(format!("workspace path `{raw}` must be relative"));
    }
    let mut out = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(format!(
                "workspace path `{raw}` cannot escape workspace root"
            ));
        }
        if seg == "*" {
            if !allow_wildcard {
                return Err(format!("workspace path `{raw}` cannot contain `*`"));
            }
            out.push("*".to_string());
            continue;
        }
        if seg.contains('*') {
            return Err(format!(
                "unsupported glob `{raw}`; only single-segment `*` wildcards are supported"
            ));
        }
        if is_excluded_segment(seg) && !allow_wildcard {
            return Err(format!(
                "workspace path `{raw}` uses reserved segment `{seg}`"
            ));
        }
        out.push(seg.to_string());
    }
    Ok(out)
}

fn expand_pattern(root: &Path, pattern: &str) -> Result<Vec<(String, PathBuf)>, String> {
    let segs = normalize_rel_segments(pattern, true)?;
    let mut out = Vec::new();
    if segs.is_empty() {
        if is_workflow_dir(root) && !path_is_drafts(root) {
            out.push((".".to_string(), root.to_path_buf()));
        }
        return Ok(out);
    }
    let mut rel_parts = Vec::with_capacity(segs.len());
    walk_segments(root, &segs, 0, &mut rel_parts, &mut out);
    Ok(out)
}

fn walk_segments(
    cur: &Path,
    segs: &[String],
    idx: usize,
    rel_parts: &mut Vec<String>,
    out: &mut Vec<(String, PathBuf)>,
) {
    if idx == segs.len() {
        if is_workflow_dir(cur) && !path_is_drafts(cur) {
            out.push((rel_parts.join("/"), cur.to_path_buf()));
        }
        return;
    }
    let seg = &segs[idx];
    if seg == "*" {
        let Ok(rd) = std::fs::read_dir(cur) else {
            return;
        };
        let mut names = Vec::new();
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
            if !is_excluded_segment(&name) {
                names.push(name);
            }
        }
        names.sort();
        for name in names {
            let next = cur.join(&name);
            rel_parts.push(name);
            walk_segments(&next, segs, idx + 1, rel_parts, out);
            rel_parts.pop();
        }
    } else {
        if is_excluded_segment(seg) {
            return;
        }
        let next = cur.join(seg);
        if next.is_dir() {
            rel_parts.push(seg.clone());
            walk_segments(&next, segs, idx + 1, rel_parts, out);
            rel_parts.pop();
        }
    }
}

fn read_member_name(dir: &Path) -> String {
    let manifest_path = dir.join("manifest.yaml");
    if let Ok(text) = std::fs::read_to_string(&manifest_path)
        && let Ok(parsed) = serde_saphyr::from_str::<ManifestNameOnly>(&text)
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

fn insert_workspace_workflow(text: &str, rel: &str) -> Result<String, String> {
    let escaped = toml_string_literal(rel);
    let mut section_start: Option<usize> = None;
    let mut section_end = text.len();
    let mut pos = 0;

    for raw_line in text.split_inclusive('\n') {
        let trimmed = raw_line.trim();
        if section_start.is_none() {
            if is_workspace_header(trimmed) {
                section_start = Some(pos + raw_line.len());
            }
        } else if trimmed.starts_with('[') {
            section_end = pos;
            break;
        }
        pos += raw_line.len();
    }

    let Some(body_start) = section_start else {
        let mut out = text.to_string();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!(
            "[workspace]\nworkflows = [\"{WORKFLOWS_DIR}/*\", {escaped}]\n"
        ));
        return Ok(out);
    };

    let section = &text[body_start..section_end];
    if let Some((open_rel, close_rel)) = find_workflows_array(section) {
        let open_abs = body_start + open_rel;
        let close_abs = body_start + close_rel;
        let inner = &text[open_abs + 1..close_abs];
        let mut out = String::with_capacity(text.len() + escaped.len() + 8);
        if inner.contains('\n') {
            let has_items = strip_toml_comments(inner).trim().chars().any(|c| c != ',');
            let indent = detect_array_indent(inner);
            let before_close = &text[..close_abs];
            if !has_items {
                out.push_str(before_close);
                if !before_close.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str(&format!("{indent}{escaped},\n"));
                out.push_str(&text[close_abs..]);
            } else {
                let last_code = last_code_byte_in_array(inner).map(|i| open_abs + 1 + i);
                let trailing_ws_start = inner
                    .rfind('\n')
                    .map(|i| open_abs + 1 + i + 1)
                    .unwrap_or(close_abs);
                let needs_comma = last_code
                    .map(|i| text.as_bytes()[i] != b',')
                    .unwrap_or(false);
                if needs_comma {
                    let comma_pos = last_code.unwrap() + 1;
                    out.push_str(&text[..comma_pos]);
                    out.push(',');
                    out.push_str(&text[comma_pos..trailing_ws_start]);
                } else {
                    out.push_str(&text[..trailing_ws_start]);
                }
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str(&format!("{indent}{escaped},\n"));
                out.push_str(&text[trailing_ws_start..]);
            }
        } else {
            let trimmed_inner = inner.trim();
            out.push_str(&text[..close_abs]);
            if trimmed_inner.is_empty() {
                out.push_str(&escaped);
            } else if trimmed_inner.ends_with(',') {
                out.push(' ');
                out.push_str(&escaped);
            } else {
                out.push_str(", ");
                out.push_str(&escaped);
            }
            out.push_str(&text[close_abs..]);
        }
        return Ok(out);
    }

    let mut out = String::with_capacity(text.len() + escaped.len() + 32);
    out.push_str(&text[..body_start]);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&format!("workflows = [\"{WORKFLOWS_DIR}/*\", {escaped}]\n"));
    out.push_str(&text[body_start..]);
    Ok(out)
}

fn is_workspace_header(trimmed: &str) -> bool {
    let Some(rest) = trimmed.strip_prefix("[workspace]") else {
        return false;
    };
    let rest = rest.trim();
    rest.is_empty() || rest.starts_with('#')
}

fn find_workflows_array(section: &str) -> Option<(usize, usize)> {
    let mut offset = 0;
    for raw_line in section.split_inclusive('\n') {
        let trimmed = raw_line.trim_start();
        if let Some(after_key) = trimmed.strip_prefix("workflows") {
            let after_ws = after_key.trim_start();
            if let Some(after_eq) = after_ws.strip_prefix('=') {
                let line_start = offset + (raw_line.len() - trimmed.len());
                let eq_pos = line_start + (trimmed.len() - after_eq.len());
                let rest = &section[eq_pos..];
                let open_rel = rest.find('[')?;
                let open_idx = eq_pos + open_rel;
                let close_idx = find_matching_bracket(section, open_idx)?;
                return Some((open_idx, close_idx));
            }
        }
        offset += raw_line.len();
    }
    None
}

fn find_matching_bracket(src: &str, open_idx: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut i = open_idx + 1;
    let mut in_double = false;
    let mut in_single = false;
    let mut in_comment = false;
    let mut depth = 1usize;

    while i < bytes.len() {
        let b = bytes[i];
        if in_comment {
            if b == b'\n' {
                in_comment = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'#' => in_comment = true,
            b'"' => in_double = true,
            b'\'' => in_single = true,
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn last_code_byte_in_array(inner: &str) -> Option<usize> {
    let bytes = inner.as_bytes();
    let mut i = 0;
    let mut in_double = false;
    let mut in_single = false;
    let mut in_comment = false;
    let mut last = None;
    while i < bytes.len() {
        let b = bytes[i];
        if in_comment {
            if b == b'\n' {
                in_comment = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if b == b'\\' {
                last = Some((i + 1).min(bytes.len().saturating_sub(1)));
                i += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
            last = Some(i);
            i += 1;
            continue;
        }
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            last = Some(i);
            i += 1;
            continue;
        }
        match b {
            b'#' => in_comment = true,
            b'"' => {
                in_double = true;
                last = Some(i);
            }
            b'\'' => {
                in_single = true;
                last = Some(i);
            }
            b if !b.is_ascii_whitespace() => last = Some(i),
            _ => {}
        }
        i += 1;
    }
    last
}

fn strip_toml_comments(inner: &str) -> String {
    let mut out = String::new();
    for line in inner.lines() {
        let mut in_double = false;
        let mut in_single = false;
        let mut escaped = false;
        for ch in line.chars() {
            if escaped {
                out.push(ch);
                escaped = false;
                continue;
            }
            if in_double {
                if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_double = false;
                }
                out.push(ch);
                continue;
            }
            if in_single {
                if ch == '\'' {
                    in_single = false;
                }
                out.push(ch);
                continue;
            }
            match ch {
                '#' => break,
                '"' => {
                    in_double = true;
                    out.push(ch);
                }
                '\'' => {
                    in_single = true;
                    out.push(ch);
                }
                _ => out.push(ch),
            }
        }
        out.push('\n');
    }
    out
}

fn detect_array_indent(inner: &str) -> String {
    for line in inner.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let ws_len = line.len() - line.trim_start().len();
        if ws_len > 0 {
            return line[..ws_len].to_string();
        }
    }
    "  ".to_string()
}

fn toml_string_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c => out.push(c),
        }
    }
    out.push('"');
    out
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
        if validate_workflow_name(&name).is_ok() {
            names.push(name);
        }
    }
    names.sort();
    names
}

pub fn validate_workflow_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 128
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!("invalid workflow name `{name}`"));
    }
    Ok(())
}

pub fn is_logical_workflow_name(target: &str) -> bool {
    validate_workflow_name(target.trim()).is_ok()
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
    if path_has_drafts_component(path) {
        return true;
    }
    path.canonicalize()
        .ok()
        .is_some_and(|canon| path_has_drafts_component(&canon))
}

fn path_has_drafts_component(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, Component::Normal(name) if name == DRAFTS_DIR))
}

pub fn is_workflow_source_rel(rel: &Path) -> bool {
    let mut comps = rel.components().filter(|c| !matches!(c, Component::CurDir));
    match comps.next() {
        Some(Component::Normal(name))
            if (name == "manifest.yaml" || name == "workflow.lua") && comps.next().is_none() =>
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
    if let Ok(members) = workspace.members() {
        for member in &members {
            if let Ok(rel) = resolved.strip_prefix(&member.dir)
                && !rel.as_os_str().is_empty()
                && is_workflow_source_rel(rel)
            {
                return true;
            }
        }
    }
    let Ok(rel) = resolved.strip_prefix(workspace.workflows_dir()) else {
        return false;
    };
    let mut comps = rel.components();
    if comps.next().is_none() {
        return false;
    }
    let rest: PathBuf = comps.collect();
    !rest.as_os_str().is_empty() && is_workflow_source_rel(&rest)
}

pub fn resolve_draft_file(workspace: &Workspace, name: &str, rel: &str) -> Result<PathBuf, String> {
    validate_workflow_name(name)?;
    let clean = clean_draft_rel(rel)?;
    if !allowed_draft_rel(&clean) {
        return Err(format!(
            "drafts.write only allows manifest.yaml, workflow.lua, prompts/*.md, and tests/*.lua (got `{}`)",
            clean.display()
        ));
    }
    workspace.assert_drafts_root()?;
    let draft_dir = workspace.draft_dir(name);
    reject_symlink_if_present(&draft_dir, &format!("`_drafts/{name}`"))?;
    let path = draft_dir.join(&clean);
    let drafts = workspace.drafts_dir();
    if !path.starts_with(&drafts) {
        return Err("drafts.write path escapes `_drafts/`".into());
    }
    reject_symlink_chain(&drafts, &path)?;
    if let Ok(meta) = std::fs::symlink_metadata(&path)
        && (meta.file_type().is_symlink() || !meta.is_file())
    {
        return Err(format!(
            "draft path `{}` must be a regular file",
            path.display()
        ));
    }
    Ok(path)
}

impl Workspace {
    fn assert_drafts_root(&self) -> Result<(), String> {
        let drafts = self.drafts_dir();
        match std::fs::symlink_metadata(&drafts) {
            Ok(meta) if !meta.file_type().is_symlink() && meta.is_dir() => Ok(()),
            Ok(_) => Err("`_drafts` must be a real directory".into()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(format!("failed to inspect `_drafts`: {err}")),
        }
    }
}

fn assert_real_dir(path: &Path, label: &str) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("{label} is not a readable directory: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!("{label} must be a real directory"));
    }
    Ok(())
}

fn reject_symlink_if_present(path: &Path, label: &str) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(format!("{label} must not be a symlink")),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("failed to inspect {label}: {err}")),
    }
}

fn reject_symlink_chain(root: &Path, path: &Path) -> Result<(), String> {
    let rel = path
        .strip_prefix(root)
        .map_err(|_| "draft path escapes `_drafts/`".to_string())?;
    let mut cur = root.to_path_buf();
    reject_symlink_if_present(&cur, "`_drafts`")?;
    let components: Vec<_> = rel.components().collect();
    for (idx, component) in components.iter().enumerate() {
        cur.push(component);
        let is_parent = idx + 1 < components.len();
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!("{} must not be a symlink", cur.display()));
            }
            Ok(meta) if is_parent && !meta.is_dir() => {
                return Err(format!("{} must be a real directory", cur.display()));
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(format!("failed to inspect {}: {err}", cur.display())),
        }
    }
    Ok(())
}

fn inspect_draft_tree(root: &Path, rel: &Path) -> Result<(), String> {
    let dir = root.join(rel);
    for entry in
        std::fs::read_dir(&dir).map_err(|e| format!("failed to read `{}`: {e}", dir.display()))?
    {
        let entry = entry.map_err(|e| format!("failed to read `{}`: {e}", dir.display()))?;
        let name = entry.file_name();
        let child_rel = rel.join(&name);
        let meta = std::fs::symlink_metadata(entry.path())
            .map_err(|e| format!("failed to inspect `{}`: {e}", child_rel.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "draft path `{}` must not be a symlink",
                child_rel.display()
            ));
        }
        if meta.is_dir() {
            if !matches!(
                child_rel.components().next(),
                Some(Component::Normal(dir)) if (dir == "prompts" || dir == "tests") && child_rel.components().count() == 1
            ) {
                return Err(format!(
                    "draft directory `{}` is not allowed",
                    child_rel.display()
                ));
            }
            inspect_draft_tree(root, &child_rel)?;
            continue;
        }
        if !meta.is_file() {
            return Err(format!(
                "draft path `{}` must be a regular file",
                child_rel.display()
            ));
        }
        if !allowed_draft_rel(&child_rel) {
            return Err(format!(
                "draft path `{}` is not an allowed draft file",
                child_rel.display()
            ));
        }
    }
    Ok(())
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
            name == "manifest.yaml" || name == "workflow.lua"
        }
        (Some(Component::Normal(dir)), Some(Component::Normal(file)), None) => {
            let file = file.to_string_lossy();
            (dir == "prompts"
                && file.ends_with(".md")
                && !file.contains('/')
                && !file.contains('\\')
                && file != ".md")
                || (dir == "tests"
                    && file.ends_with(".lua")
                    && !file.contains('/')
                    && !file.contains('\\')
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

    fn write_minimal_workflow(dir: &Path, name: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            format!("schema: lazyhand/1\nname: {name}\nversion: 0.1.0\n"),
        )
        .unwrap();
        std::fs::write(
            dir.join("workflow.lua"),
            "function workflow.main()\n  return {}\nend\n",
        )
        .unwrap();
    }

    #[test]
    fn logical_names_and_draft_paths() {
        assert!(is_logical_workflow_name("sample-workflow"));
        assert!(!is_logical_workflow_name("./child"));
        assert!(!is_logical_workflow_name("../child"));
        assert!(!is_logical_workflow_name("a/b"));
        assert!(mentions_drafts("_drafts/proposed"));
        assert!(mentions_drafts("./_drafts/proposed"));
        assert!(path_is_drafts(Path::new("/ws/_drafts/proposed")));
        assert!(!path_is_drafts(Path::new("/ws/workflows/proposed")));

        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        std::fs::write(root.join("lazyhand.toml"), "").unwrap();
        let nested = root.join("workflows").join("demo");
        std::fs::create_dir_all(&nested).unwrap();
        let found = Workspace::discover(nested.as_std_path()).unwrap();
        assert_eq!(found.root, root);

        let ws = Workspace::at(&root);
        let ok = resolve_draft_file(&ws, "proposed", "prompts/triage.md").unwrap();
        assert!(ok.ends_with("_drafts/proposed/prompts/triage.md"));
        assert!(resolve_draft_file(&ws, "proposed", "../workflows/demo/manifest.yaml").is_err());
        assert!(resolve_draft_file(&ws, "proposed", "prompts/../../manifest.yaml").is_err());
        assert!(resolve_draft_file(&ws, "proposed", "src/main.rs").is_err());
        assert!(resolve_draft_file(&ws, "proposed", "workflow.lua").is_ok());
        assert!(resolve_draft_file(&ws, "..", "manifest.yaml").is_err());

        let draft = tmp.path().join("_drafts/proposed");
        std::fs::create_dir_all(draft.join("prompts")).unwrap();
        std::fs::write(draft.join("manifest.yaml"), "schema: lazyhand/1\n").unwrap();
        std::fs::write(draft.join("workflow.lua"), "function workflow.main() end\n").unwrap();
        std::fs::write(draft.join("prompts/triage.md"), "ok\n").unwrap();
        ws.inspect_draft("proposed").unwrap();
        std::fs::write(draft.join("notes.txt"), "nope\n").unwrap();
        assert!(
            ws.inspect_draft("proposed")
                .unwrap_err()
                .contains("notes.txt")
        );

        let live = ws.workflow_dir("demo").join("manifest.yaml");
        assert!(blocks_promoted_source(&ws, &live));
        let work = ws.workflow_dir("demo").join("work").join("out.md");
        assert!(!blocks_promoted_source(&ws, &work));
    }

    #[test]
    fn glob_member_discovery_excludes_reserved_dirs_and_supports_flat_layout() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\".\", \"*\"]\npromote_to = \".\"\n",
        )
        .unwrap();

        write_minimal_workflow(tmp.path(), "root");
        write_minimal_workflow(&tmp.path().join("scraper"), "scraper");
        write_minimal_workflow(&tmp.path().join("triage"), "triage");
        write_minimal_workflow(&tmp.path().join("_drafts/staged"), "staged");
        write_minimal_workflow(&tmp.path().join("runs/trace"), "trace");
        write_minimal_workflow(&tmp.path().join(".hidden"), "hidden");
        std::fs::create_dir_all(tmp.path().join("not-a-workflow")).unwrap();

        let ws = Workspace::at(&root);
        let members = ws.members().unwrap();
        let summary: Vec<(&str, &str)> = members
            .iter()
            .map(|m| (m.name.as_str(), m.rel_path.as_str()))
            .collect();
        assert_eq!(
            summary,
            vec![("root", "."), ("scraper", "scraper"), ("triage", "triage")]
        );
        assert!(blocks_promoted_source(
            &ws,
            &tmp.path().join("scraper/manifest.yaml")
        ));
        assert!(blocks_promoted_source(
            &ws,
            &tmp.path().join("workflow.lua")
        ));
        assert!(!blocks_promoted_source(
            &ws,
            &tmp.path().join("work/out.md")
        ));
    }

    #[test]
    fn duplicate_member_names_report_clear_error() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"a\", \"b\"]\n",
        )
        .unwrap();
        write_minimal_workflow(&tmp.path().join("a"), "dup");
        write_minimal_workflow(&tmp.path().join("b"), "dup");

        let ws = Workspace::at(&root);
        let err = ws.members().unwrap_err();
        assert!(err.contains("duplicate workflow name `dup`"), "{err}");
        assert!(err.contains("`a`") && err.contains("`b`"), "{err}");
    }

    #[test]
    fn append_member_to_toml_preserves_comments_and_other_sections() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        let original = "# keep me\n[workspace]\nworkflows = [\".\", \"scraper\"] # inline\npromote_to = \".\"\n\n[providers.ollama]\nkind = \"ollama\"\n";
        std::fs::write(root.join("lazyhand.toml"), original).unwrap();

        let ws = Workspace::at(&root);
        assert!(ws.append_member_to_toml("triage").unwrap());
        let updated = std::fs::read_to_string(root.join("lazyhand.toml")).unwrap();
        assert!(updated.contains("# keep me"), "{updated}");
        assert!(updated.contains("# inline"), "{updated}");
        assert!(updated.contains("[providers.ollama]"), "{updated}");
        assert!(ws.pattern_matches_rel("triage").unwrap());
        assert!(!ws.append_member_to_toml("triage").unwrap());
    }

    #[test]
    fn approvals_channel_parses_terminal_or_deny() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\".\"]\n\n[approvals]\nchannel = \"terminal\"\n",
        )
        .unwrap();
        let ws = Workspace::at(&root);
        assert_eq!(
            ws.approvals().unwrap().channel,
            Some(ApprovalChannelSetting::Terminal)
        );
        assert_eq!(ws.config().unwrap().workflows.unwrap(), vec!["."]);

        std::fs::write(
            root.join("lazyhand.toml"),
            "[approvals]\nchannel = \"deny\"\n",
        )
        .unwrap();
        assert_eq!(
            ws.approvals().unwrap().channel,
            Some(ApprovalChannelSetting::Deny)
        );

        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\".\"]\n",
        )
        .unwrap();
        assert_eq!(ws.approvals().unwrap().channel, None);

        std::fs::write(
            root.join("lazyhand.toml"),
            "[approvals]\nchannel = \"ci/approvals.yaml\"\n",
        )
        .unwrap();
        assert_eq!(
            ws.approvals().unwrap().channel,
            Some(ApprovalChannelSetting::Script("ci/approvals.yaml".into()))
        );

        std::fs::write(
            root.join("lazyhand.toml"),
            "[approvals]\nchannel = \"allow\"\n",
        )
        .unwrap();
        let err = ws.approvals().unwrap_err();
        assert!(err.contains("terminal") && err.contains("deny"), "{err}");
    }

    #[test]
    fn telegram_approvals_are_additive_and_reject_unknown_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[approvals]\nchannel = \"terminal\"\n",
        )
        .unwrap();
        let ws = Workspace::at(&root);
        let approvals = ws.approvals().unwrap();
        assert!(!approvals.telegram.enabled);
        assert_eq!(
            approvals.telegram.bot_token_secret,
            DEFAULT_TELEGRAM_BOT_TOKEN_SECRET
        );

        std::fs::write(
            root.join("lazyhand.toml"),
            "[approvals.telegram]\nenabled = true\nallowed_chat_ids = [100, -200]\nrequest_timeout = \"15s\"\n",
        )
        .unwrap();
        let telegram = ws.approvals().unwrap().telegram;
        assert!(telegram.enabled);
        assert_eq!(telegram.allowed_chat_ids, vec![100, -200]);
        assert_eq!(telegram.poll_timeout_secs, 25);
        assert_eq!(
            telegram.request_timeout.as_duration(),
            Duration::from_secs(15)
        );
        assert_eq!(telegram.bot_token_secret, DEFAULT_TELEGRAM_BOT_TOKEN_SECRET);
        assert_eq!(telegram.api_base_url, None);

        std::fs::write(
            root.join("lazyhand.toml"),
            "[approvals.telegram]\nenabled = true\nnope = 1\n",
        )
        .unwrap();
        let err = ws.approvals().unwrap_err();
        assert!(err.contains("nope"), "{err}");

        std::fs::write(
            root.join("lazyhand.toml"),
            "[approvals.telegram]\nenabled = true\nbot_token = \"123:abc\"\n",
        )
        .unwrap();
        let err = ws.approvals().unwrap_err();
        assert!(err.contains("bot_token"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn draft_paths_reject_symlinks_and_escaped_trees() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        std::fs::write(root.join("lazyhand.toml"), "").unwrap();
        let ws = Workspace::at(&root);
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "secret\n").unwrap();

        std::fs::create_dir_all(tmp.path().join("_drafts")).unwrap();
        symlink(&outside, tmp.path().join("_drafts/linked")).unwrap();
        assert!(ws.inspect_draft("linked").is_err());
        assert!(resolve_draft_file(&ws, "linked", "manifest.yaml").is_err());

        std::fs::remove_file(tmp.path().join("_drafts/linked")).unwrap();
        let draft = tmp.path().join("_drafts/proposed");
        std::fs::create_dir_all(&draft).unwrap();
        std::fs::write(draft.join("manifest.yaml"), "schema: lazyhand/1\n").unwrap();
        symlink(outside.join("secret.txt"), draft.join("workflow.lua")).unwrap();
        assert!(ws.inspect_draft("proposed").is_err());
        assert!(resolve_draft_file(&ws, "proposed", "workflow.lua").is_err());
        assert!(path_is_drafts(&draft.join("workflow.lua")));

        std::fs::remove_dir_all(tmp.path().join("_drafts")).unwrap();
        symlink(
            tmp.path().join("missing-target"),
            tmp.path().join("_drafts"),
        )
        .unwrap();
        assert!(resolve_draft_file(&ws, "proposed", "manifest.yaml").is_err());
    }

    #[test]
    fn plan_append_members_batches_updates_without_mutating_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        let original = "[workspace]\nworkflows = [\"live/existing\"]\npromote_to = \"live\"\n";
        std::fs::write(root.join("lazyhand.toml"), original).unwrap();
        let ws = Workspace::at(&root);

        let (added, updated) = ws
            .plan_append_members_to_toml(&[
                "live/existing",
                "live/child",
                "live/parent",
                "live/child",
            ])
            .unwrap()
            .unwrap();
        assert_eq!(added, vec!["live/child", "live/parent"]);
        assert!(updated.contains("live/child") && updated.contains("live/parent"));
        assert_eq!(
            std::fs::read_to_string(root.join("lazyhand.toml")).unwrap(),
            original
        );
    }
}
