//! Versioned grant overlays loaded from `overrides/*.yaml`.

use std::fs;
use std::path::{Path, PathBuf};

use camino::{Utf8Path, Utf8PathBuf};

use crate::error::{FormatError, SourceLocation};
use indexmap::IndexMap;

use crate::manifest::{GrantSpec, Manifest, McpAllow, WhenSpec};
use crate::merge::{ConfigOverride, LimitsOverride, Relation, mcp_relation, merge_strict};
use crate::yaml::parse_yaml;

/// One `overrides/*.yaml` document. Limits may only narrow the manifest.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestOverlay {
    pub v: u32,
    pub created_at: String,
    #[serde(default)]
    pub source_run_id: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub grants: Vec<GrantSpec>,
    #[serde(default)]
    pub limits: Option<LimitsOverride>,
    #[serde(default)]
    pub mcp: Option<IndexMap<String, McpAllow>>,
}

/// Where a confirmed batch of grants is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantPersistMode {
    Overrides,
    Manifest,
}

/// A grant nominated in a `grant.proposed` event.
#[derive(Debug, Clone, PartialEq)]
pub struct ProposedGrant {
    pub grant: GrantSpec,
    pub reason: String,
    pub workflow_dir: String,
    pub run_id: String,
}

/// Inputs for writing one overlay file or appending `manifest.yaml`.
#[derive(Debug, Clone)]
pub struct GrantPersistRequest {
    pub root: PathBuf,
    pub mode: GrantPersistMode,
    pub grants: Vec<GrantSpec>,
    pub source_run_id: Option<String>,
    pub reason: Option<String>,
}

impl ManifestOverlay {
    pub fn validate(&self, source: &Utf8Path) -> Result<(), FormatError> {
        if self.v != 1 {
            return Err(FormatError::Validation {
                location: SourceLocation::file(source.to_path_buf()),
                message: format!("unsupported overlay version {}; expected 1", self.v),
            });
        }
        if self.created_at.trim().is_empty() {
            return Err(FormatError::Validation {
                location: SourceLocation::file(source.to_path_buf()),
                message: "overlay created_at must be a non-empty timestamp".into(),
            });
        }
        Ok(())
    }
}

/// Append `overlay` onto `manifest`. Grants are added. Limits that widen fail.
pub fn apply_overlay(
    manifest: &mut Manifest,
    overlay: &ManifestOverlay,
    source: &Utf8Path,
) -> Result<(), FormatError> {
    overlay.validate(source)?;
    if let Some(limits) = overlay.limits.clone() {
        let over = ConfigOverride {
            limits: Some(limits),
            ..Default::default()
        };
        match merge_strict(manifest, over) {
            Ok((effective, _)) => manifest.limits = effective.limits,
            Err(FormatError::ConfigLoosening {
                field,
                configured,
                lua_value,
                reason,
            }) => {
                return Err(FormatError::Validation {
                    location: SourceLocation::file(source.to_path_buf()),
                    message: format!(
                        "overlay cannot widen `{field}` from `{configured}` to `{lua_value}` ({reason})"
                    ),
                });
            }
            Err(err) => return Err(err),
        }
    }
    if let Some(mcp) = overlay.mcp.clone() {
        let relation = mcp_relation(&manifest.mcp, &mcp);
        if matches!(relation, Relation::Looser | Relation::Incomparable) {
            return Err(FormatError::Validation {
                location: SourceLocation::file(source.to_path_buf()),
                message: "overlay cannot widen `mcp`".into(),
            });
        }
        manifest.mcp = mcp;
    }
    manifest.grants.extend(overlay.grants.clone());
    Ok(())
}

/// Load `overrides/*.yaml` in lexical order and apply each one.
pub fn apply_overrides(
    manifest: &mut Manifest,
    root: &Utf8Path,
) -> Result<Vec<Utf8PathBuf>, FormatError> {
    let dir = root.join("overrides");
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut paths: Vec<Utf8PathBuf> = fs::read_dir(&dir)
        .map_err(|source| FormatError::Io {
            location: SourceLocation::file(dir.clone()),
            source,
        })?
        .filter_map(|entry| {
            let path = Utf8PathBuf::from_path_buf(entry.ok()?.path()).ok()?;
            (path.extension() == Some("yaml")).then_some(path)
        })
        .collect();
    paths.sort();
    for path in &paths {
        let text = fs::read_to_string(path).map_err(|source| FormatError::Io {
            location: SourceLocation::file(path.clone()),
            source,
        })?;
        let overlay: ManifestOverlay = parse_yaml(path, &text, 0)?;
        apply_overlay(manifest, &overlay, path)?;
    }
    Ok(paths)
}

/// Return the file `persist_grants` would write, without creating or changing it.
pub fn persist_grants_destination(req: &GrantPersistRequest) -> Result<Utf8PathBuf, FormatError> {
    if req.grants.is_empty() {
        return Err(FormatError::Validation {
            location: loc(&req.root.join("manifest.yaml")),
            message: "no grants to persist".into(),
        });
    }
    match req.mode {
        GrantPersistMode::Overrides => override_destination(req),
        GrantPersistMode::Manifest => manifest_destination(req),
    }
}

/// Write `req` and return the file that changed.
pub fn persist_grants(req: &GrantPersistRequest) -> Result<Utf8PathBuf, FormatError> {
    persist_grants_destination(req)?;
    match req.mode {
        GrantPersistMode::Overrides => write_override_file(req),
        GrantPersistMode::Manifest => append_manifest_file(req),
    }
}

/// Parse `grant.proposed` lines from a workflow NDJSON log.
pub fn proposed_grants_from_jsonl(text: &str) -> Result<Vec<ProposedGrant>, FormatError> {
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value: serde_json::Value =
            serde_json::from_str(trimmed).map_err(|err| FormatError::Validation {
                location: SourceLocation::with_pos("events.jsonl", idx + 1, 1),
                message: format!("invalid graph event JSON: {err}"),
            })?;
        if value.get("event").and_then(|v| v.as_str()) != Some("grant.proposed") {
            continue;
        }
        let data = value
            .get("data")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let grant = serde_json::from_value(
            data.get("grant")
                .cloned()
                .unwrap_or(serde_json::Value::Null),
        )
        .map_err(|err| FormatError::Validation {
            location: SourceLocation::with_pos("events.jsonl", idx + 1, 1),
            message: format!("grant.proposed event has an invalid grant: {err}"),
        })?;
        out.push(ProposedGrant {
            grant,
            reason: data
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            workflow_dir: data
                .get("workflow_dir")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(".")
                .to_string(),
            run_id: value
                .get("run_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        });
    }
    Ok(out)
}

fn override_destination(req: &GrantPersistRequest) -> Result<Utf8PathBuf, FormatError> {
    let dir = req.root.join("overrides");
    let seq = next_override_seq(&dir);
    let slug = slug_for(req.reason.as_deref(), &req.grants);
    let name = format!("{seq:03}-{slug}.yaml");
    Utf8PathBuf::from_path_buf(dir.join(&name)).map_err(|_| FormatError::Validation {
        location: SourceLocation::file("overrides"),
        message: format!("override path `{name}` is not UTF-8"),
    })
}

fn manifest_destination(req: &GrantPersistRequest) -> Result<Utf8PathBuf, FormatError> {
    let path = req.root.join("manifest.yaml");
    let utf8 = Utf8PathBuf::from_path_buf(path).map_err(|_| FormatError::Validation {
        location: SourceLocation::file("manifest.yaml"),
        message: "manifest.yaml path is not UTF-8".into(),
    })?;
    if !utf8.is_file() {
        return Err(FormatError::Io {
            location: SourceLocation::file(utf8.clone()),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "manifest.yaml not found"),
        });
    }
    Ok(utf8)
}

fn write_override_file(req: &GrantPersistRequest) -> Result<Utf8PathBuf, FormatError> {
    let path = override_destination(req)?;
    let dir = req.root.join("overrides");
    fs::create_dir_all(&dir).map_err(|source| FormatError::Io {
        location: loc(&dir),
        source,
    })?;
    let path = path.into_std_path_buf();
    let body = render_overlay(req);
    fs::write(&path, &body).map_err(|source| FormatError::Io {
        location: loc(&path),
        source,
    })?;
    let utf8 = Utf8PathBuf::from_path_buf(path.clone()).map_err(|_| FormatError::Validation {
        location: SourceLocation::file("overrides"),
        message: format!("override path `{}` is not UTF-8", path.display()),
    })?;
    let parsed: ManifestOverlay = parse_yaml(&utf8, &body, 0)?;
    parsed.validate(&utf8)?;
    Ok(utf8)
}

fn append_manifest_file(req: &GrantPersistRequest) -> Result<Utf8PathBuf, FormatError> {
    let utf8 = manifest_destination(req)?;
    let path = utf8.as_std_path();
    let original = fs::read_to_string(path).map_err(|source| FormatError::Io {
        location: SourceLocation::file(utf8.clone()),
        source,
    })?;
    let updated = append_grant_yaml(&original, &req.grants)?;
    let _: Manifest = parse_yaml(&utf8, &updated, 0)?;
    fs::write(path, updated).map_err(|source| FormatError::Io {
        location: SourceLocation::file(utf8.clone()),
        source,
    })?;
    Ok(utf8)
}

pub(crate) fn append_grant_yaml(
    manifest_yaml: &str,
    grants: &[GrantSpec],
) -> Result<String, FormatError> {
    if grants.is_empty() {
        return Ok(manifest_yaml.to_string());
    }
    let block = render_grants(grants);
    let mut lines: Vec<String> = manifest_yaml.split('\n').map(str::to_string).collect();
    let ends_nl = manifest_yaml.ends_with('\n');
    if ends_nl && lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    let grants_at = lines
        .iter()
        .position(|line| is_top_level_key(line, "grants"));
    let Some(start) = grants_at else {
        if !lines.is_empty() && !lines.last().is_some_and(|l| l.is_empty()) {
            lines.push(String::new());
        }
        lines.push("grants:".into());
        for line in block.trim_end().lines() {
            lines.push(line.to_string());
        }
        lines.push(String::new());
        return Ok(lines.join("\n"));
    };
    if lines[start].trim() == "grants: []" {
        lines[start] = "grants:".into();
    }
    let mut end = start + 1;
    while end < lines.len() && !is_any_top_level_key(&lines[end]) {
        end += 1;
    }
    while end > start + 1 && lines[end - 1].trim().is_empty() {
        end -= 1;
    }
    let mut inserted = Vec::new();
    for line in block.trim_end().lines() {
        inserted.push(line.to_string());
    }
    lines.splice(end..end, inserted);
    if ends_nl || manifest_yaml.is_empty() {
        lines.push(String::new());
    }
    Ok(lines.join("\n"))
}

fn is_top_level_key(line: &str, key: &str) -> bool {
    let trimmed = line.trim_end();
    if trimmed.starts_with([' ', '\t']) {
        return false;
    }
    trimmed == key || trimmed.starts_with(&format!("{key}:"))
}

fn is_any_top_level_key(line: &str) -> bool {
    let trimmed = line.trim_end();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with([' ', '\t']) {
        return false;
    }
    trimmed.contains(':')
}

fn render_overlay(req: &GrantPersistRequest) -> String {
    let created = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let mut out = format!("v: 1\ncreated_at: {}\n", yaml_quote(&created));
    if let Some(run_id) = req.source_run_id.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("source_run_id: {}\n", yaml_quote(run_id)));
    }
    if let Some(reason) = req.reason.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("reason: {}\n", yaml_quote(reason)));
    }
    out.push_str("grants:\n");
    out.push_str(&render_grants(&req.grants));
    out
}

fn render_grants(grants: &[GrantSpec]) -> String {
    let mut out = String::new();
    for grant in grants {
        out.push_str(&render_grant(grant));
    }
    out
}

fn render_grant(grant: &GrantSpec) -> String {
    let mut out = format!("  - action: {}\n", grant.action);
    let when = render_when(&grant.when);
    if !when.is_empty() {
        out.push_str("    when:\n");
        out.push_str(&when);
    }
    out.push_str(&format!(
        "    duration: {}\n",
        match grant.duration {
            crate::manifest::GrantDuration::Once => "once",
            crate::manifest::GrantDuration::Ongoing => "ongoing",
        }
    ));
    if let Some(max) = grant.max_uses {
        out.push_str(&format!("    max_uses: {max}\n"));
    }
    if let Some(id) = &grant.id {
        out.push_str(&format!("    id: {}\n", yaml_quote(id)));
    }
    out
}

fn render_when(when: &WhenSpec) -> String {
    let mut out = String::new();
    emit_list(&mut out, "program", &when.program);
    emit_list(&mut out, "dir", &when.dir);
    emit_list(&mut out, "path_within", &when.path_within);
    emit_list(&mut out, "host", &when.host);
    emit_list(&mut out, "provider", &when.provider);
    emit_list(&mut out, "secret", &when.secret);
    emit_list(&mut out, "custom_name", &when.custom_name);
    emit_list(&mut out, "target", &when.target);
    emit_list(&mut out, "prompt", &when.prompt);
    out
}

fn emit_list(out: &mut String, key: &str, values: &Option<Vec<String>>) {
    let Some(values) = values.as_ref().filter(|v| !v.is_empty()) else {
        return;
    };
    out.push_str(&format!("      {key}:\n"));
    for value in values {
        out.push_str(&format!("        - {}\n", yaml_quote(value)));
    }
}

fn yaml_quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn next_override_seq(dir: &Path) -> u32 {
    let mut max = 0u32;
    let Ok(entries) = fs::read_dir(dir) else {
        return 1;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some((head, _)) = name.split_once('-') else {
            continue;
        };
        if let Ok(n) = head.parse::<u32>() {
            max = max.max(n);
        }
    }
    max + 1
}

fn slug_for(reason: Option<&str>, grants: &[GrantSpec]) -> String {
    let raw = reason
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            grants
                .iter()
                .map(|g| g.action.to_string())
                .collect::<Vec<_>>()
                .join("-")
        });
    let mut slug = String::new();
    let mut dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !dash && !slug.is_empty() {
            slug.push('-');
            dash = true;
        }
        if slug.len() >= 40 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        "grants".into()
    } else {
        slug.to_string()
    }
}

fn loc(path: &Path) -> SourceLocation {
    match Utf8PathBuf::from_path_buf(path.to_path_buf()) {
        Ok(path) => SourceLocation::file(path),
        Err(path) => SourceLocation::file(path.to_string_lossy().to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{ActionKind, GrantDuration, GrantSpec, WhenSpec};
    use crate::package::WorkflowPackage;

    fn grant(action: ActionKind, path: &str) -> GrantSpec {
        GrantSpec {
            id: None,
            action,
            when: WhenSpec {
                path_within: Some(vec![path.into()]),
                ..Default::default()
            },
            duration: GrantDuration::Ongoing,
            max_uses: None,
        }
    }

    fn write_pkg(dir: &Path, manifest: &str, lua: &str) {
        fs::write(dir.join("manifest.yaml"), manifest).unwrap();
        fs::write(dir.join("workflow.lua"), lua).unwrap();
    }

    #[test]
    fn overlays_apply_in_lexical_order_and_reject_widening() {
        let tmp = tempfile::tempdir().unwrap();
        write_pkg(
            tmp.path(),
            "schema: lazyhand/1\nname: base\nversion: 0.1.0\nlimits:\n  timeout: 60s\n  hosts: [\"a.example\", \"b.example\"]\n",
            "function workflow.main() return {} end\n",
        );
        let over = tmp.path().join("overrides");
        fs::create_dir(&over).unwrap();
        fs::write(
            over.join("002-tighter.yaml"),
            "v: 1\ncreated_at: \"2026-12-12T20:00:00Z\"\nreason: second\ngrants:\n  - action: fs.write\n    when: { path_within: [\"./work\"] }\nlimits:\n  timeout: 20s\n",
        )
        .unwrap();
        fs::write(
            over.join("001-first.yaml"),
            "v: 1\ncreated_at: \"2026-12-12T19:00:00Z\"\nreason: first\ngrants:\n  - action: fs.read\n    when:\n      path_within: [\"./src\"]\nlimits:\n  timeout: 30s\n  hosts: [\"a.example\"]\n",
        )
        .unwrap();

        let root = Utf8Path::from_path(tmp.path()).unwrap();
        let pkg = WorkflowPackage::load(root).unwrap();
        assert_eq!(
            pkg.overlay_paths
                .iter()
                .map(|p| p.file_name().unwrap())
                .collect::<Vec<_>>(),
            vec!["001-first.yaml", "002-tighter.yaml"]
        );
        assert_eq!(
            pkg.manifest.limits.timeout.0,
            std::time::Duration::from_secs(20)
        );
        assert_eq!(pkg.manifest.limits.hosts, vec!["a.example".to_string()]);
        assert_eq!(pkg.manifest.grants.len(), 2);
        assert_eq!(pkg.manifest.grants[0].action, ActionKind::FsRead);
        assert_eq!(pkg.manifest.grants[1].action, ActionKind::FsWrite);

        fs::write(
            over.join("003-widen.yaml"),
            "v: 1\ncreated_at: \"2026-12-12T21:00:00Z\"\nlimits:\n  timeout: 90s\n",
        )
        .unwrap();
        let err = WorkflowPackage::load(root).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("cannot widen"), "{msg}");
        assert!(msg.contains("003-widen.yaml"), "{msg}");
    }

    #[test]
    fn persist_writes_override_and_appends_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        write_pkg(
            tmp.path(),
            "schema: lazyhand/1\nname: base\nversion: 0.1.0\ngrants:\n  - action: fs.read\n    when:\n      path_within:\n        - \"./src\"\n",
            "function workflow.main() return {} end\n",
        );
        let added = grant(ActionKind::FsWrite, "./reports");
        let overlay = persist_grants(&GrantPersistRequest {
            root: tmp.path().to_path_buf(),
            mode: GrantPersistMode::Overrides,
            grants: vec![added.clone()],
            source_run_id: Some("run-1".into()),
            reason: Some("save reports".into()),
        })
        .unwrap();
        assert!(overlay.file_name().unwrap().starts_with("001-save-reports"));
        let second = persist_grants(&GrantPersistRequest {
            root: tmp.path().to_path_buf(),
            mode: GrantPersistMode::Overrides,
            grants: vec![grant(ActionKind::HttpRequest, "./unused")],
            source_run_id: None,
            reason: Some("next".into()),
        })
        .unwrap();
        assert!(second.file_name().unwrap().starts_with("002-"));

        let preview = persist_grants_destination(&GrantPersistRequest {
            root: tmp.path().to_path_buf(),
            mode: GrantPersistMode::Overrides,
            grants: vec![added.clone()],
            source_run_id: None,
            reason: Some("preview".into()),
        })
        .unwrap();
        assert!(preview.file_name().unwrap().starts_with("003-preview"));
        assert!(!preview.exists());

        persist_grants(&GrantPersistRequest {
            root: tmp.path().to_path_buf(),
            mode: GrantPersistMode::Manifest,
            grants: vec![added.clone()],
            source_run_id: None,
            reason: None,
        })
        .unwrap();
        let text = fs::read_to_string(tmp.path().join("manifest.yaml")).unwrap();
        assert!(text.contains("fs.read"), "{text}");
        assert!(text.contains("./reports"), "{text}");

        let events = format!(
            "{}\n{line}\n",
            r#"{"v":1,"seq":1,"ts_ms":1,"trace_id":"t","run_id":"run-9","span_id":"s","event":"run.started","data":{}}"#,
            line = serde_json::json!({
                "v": 1,
                "seq": 2,
                "ts_ms": 2,
                "trace_id": "t",
                "run_id": "run-9",
                "span_id": "s2",
                "event": "grant.proposed",
                "data": {
                    "reason": "from events",
                    "workflow_dir": ".",
                    "grant": added,
                }
            })
        );
        let parsed = proposed_grants_from_jsonl(&events).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].run_id, "run-9");
        assert_eq!(parsed[0].grant.action, ActionKind::FsWrite);
    }
}
