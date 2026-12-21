#![cfg_attr(not(any(feature = "setup", feature = "init")), allow(dead_code))]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::detect::{EditorKind, Environment, FoundEditor};
use super::jsonc::{Document, Edit};
use super::{Layout, Report, sha256_hex};

const EXTENSIONS: [&str; 3] = [
    "sumneko.lua",
    "redhat.vscode-yaml",
    "tamasfe.even-better-toml",
];
const LIST_TIMEOUT: Duration = Duration::from_secs(20);
const INSTALL_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Debug, Default, Serialize, Deserialize)]
struct EditorReceipt {
    #[serde(default)]
    records: Vec<EditorRecord>,
    #[serde(default)]
    workspaces: Vec<WorkspaceRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EditorRecord {
    id: String,
    settings_path: String,
    #[serde(default)]
    created_file: bool,
    #[serde(default)]
    backups: Vec<String>,
    #[serde(default)]
    managed: Vec<ManagedKey>,
    #[serde(default)]
    created_paths: Vec<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ManagedKey {
    Object { path: Vec<String> },
    ArrayItem { path: Vec<String>, value: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WorkspaceRecord {
    dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    settings_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    extensions_sha256: Option<String>,
}

struct SchemaLocations {
    manifest: String,
    toml_schema: String,
    library: String,
}

impl SchemaLocations {
    fn from_lazyhand(dir: &Path) -> Self {
        Self {
            manifest: dir.join("manifest.schema.json").display().to_string(),
            toml_schema: dir.join("lazyhand.toml.schema.json").display().to_string(),
            library: dir.display().to_string(),
        }
    }
}

pub(crate) fn apply_detected(
    layout: &Layout,
    env: &Environment,
    dry_run: bool,
    force: bool,
) -> Result<Report> {
    let mut report = Report::default();
    if !dry_run {
        write_user_assets(&layout.lazyhand)?;
    } else {
        report.line(format!(
            "would write schemas to {}",
            layout.lazyhand.display()
        ));
    }
    let configurable = env
        .editors
        .iter()
        .filter(|editor| editor.kind.configures_settings())
        .count();
    if configurable == 0
        && env
            .editors
            .iter()
            .all(|editor| editor.kind.configures_settings())
    {
        report.line("no configurable editors detected".to_string());
    }
    for editor in &env.editors {
        if editor.kind.configures_settings() {
            report.extend(install_extensions(editor, dry_run)?);
            report.extend(merge_user_settings(layout, editor.kind, dry_run, force)?);
        } else {
            report.line(snippet(editor.kind, &layout.lazyhand));
        }
    }
    if env.lua_language_server.is_none() {
        report.line(lua_language_server_snippet());
    }
    Ok(report)
}

#[cfg(feature = "setup")]
pub(crate) fn uninstall_editors(layout: &Layout, force: bool, dry_run: bool) -> Result<Report> {
    let mut receipt = load_receipt(layout)?;
    let mut report = Report::default();
    if receipt.records.is_empty() {
        report.line("no editor setup receipt".to_string());
        return Ok(report);
    }
    let records = std::mem::take(&mut receipt.records);
    for record in records {
        match revert_settings(&record, dry_run) {
            Ok(lines) => {
                report.extend(lines);
                if dry_run {
                    receipt.records.push(record);
                }
            }
            Err(err) if !force => return Err(err),
            Err(err) => {
                report.line(format!("warning: {err:#}"));
                receipt.records.push(record);
            }
        }
    }
    if !dry_run {
        save_receipt(layout, &receipt)?;
    }
    Ok(report)
}

pub(crate) fn write_workspace(
    layout: &Layout,
    dir: &Path,
    force: bool,
    dry_run: bool,
) -> Result<Report> {
    let vscode = dir.join(".vscode");
    let mut report = Report::default();
    let settings = write_workspace_file(
        &vscode.join("settings.json"),
        &workspace_settings_json(),
        force,
        dry_run,
        &mut report,
    )?;
    let extensions = write_workspace_file(
        &vscode.join("extensions.json"),
        &workspace_extensions_json(),
        force,
        dry_run,
        &mut report,
    )?;
    if !dry_run && (settings.is_some() || extensions.is_some()) {
        let mut receipt = load_receipt(layout)?;
        let dir_key = dir.display().to_string();
        receipt.workspaces.retain(|record| record.dir != dir_key);
        receipt.workspaces.push(WorkspaceRecord {
            dir: dir_key,
            settings_sha256: settings,
            extensions_sha256: extensions,
        });
        save_receipt(layout, &receipt)?;
    }
    Ok(report)
}

#[cfg(feature = "setup")]
pub(crate) fn uninstall_workspace(
    layout: &Layout,
    dir: &Path,
    force: bool,
    dry_run: bool,
) -> Result<Report> {
    let mut receipt = load_receipt(layout)?;
    let dir_key = dir.display().to_string();
    let Some(record) = receipt
        .workspaces
        .iter()
        .find(|record| record.dir == dir_key)
        .cloned()
    else {
        let mut report = Report::default();
        report.line(format!("no workspace receipt for {}", dir.display()));
        return Ok(report);
    };
    let mut report = Report::default();
    remove_workspace_file(
        &dir.join(".vscode/settings.json"),
        record.settings_sha256.as_deref(),
        &workspace_settings_json(),
        force,
        dry_run,
        &mut report,
    )?;
    remove_workspace_file(
        &dir.join(".vscode/extensions.json"),
        record.extensions_sha256.as_deref(),
        &workspace_extensions_json(),
        force,
        dry_run,
        &mut report,
    )?;
    if !dry_run {
        receipt.workspaces.retain(|item| item.dir != dir_key);
        save_receipt(layout, &receipt)?;
        let vscode = dir.join(".vscode");
        if vscode.is_dir() && std::fs::read_dir(&vscode)?.next().is_none() {
            std::fs::remove_dir(&vscode)?;
        }
    }
    Ok(report)
}

#[cfg(feature = "setup")]
pub(crate) fn snippets(lazyhand: &Path) -> String {
    format!(
        "{}\n\n{}\n\n{}\n\n{}",
        snippet(EditorKind::Neovim, lazyhand),
        snippet(EditorKind::Zed, lazyhand),
        snippet(EditorKind::Helix, lazyhand),
        lua_language_server_snippet()
    )
}

pub(crate) fn merge_user_settings(
    layout: &Layout,
    kind: EditorKind,
    dry_run: bool,
    force: bool,
) -> Result<Vec<String>> {
    let Some(product) = kind.product_dir() else {
        return Ok(Vec::new());
    };
    let path = layout
        .config
        .join(product)
        .join("User")
        .join("settings.json");
    let locations = SchemaLocations::from_lazyhand(&layout.lazyhand);
    let existed = path.is_file();
    let original = if existed {
        std::fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?
    } else {
        String::new()
    };
    let mut doc = if original.trim().is_empty() {
        Document::parse("{\n}\n")?
    } else {
        match Document::parse(&original) {
            Ok(doc) => doc,
            Err(_) if force => Document::parse("{\n}\n")?,
            Err(err) => {
                return Err(err).context(format!(
                    "could not parse {} (re-run with --force to replace it)",
                    path.display()
                ));
            }
        }
    };
    let edit = apply_schema_edits(&mut doc, &locations)?;
    let rendered = doc.render();
    let mut lines = Vec::new();
    if existed && rendered == original {
        lines.push(format!(
            "{} settings already up to date ({})",
            kind.label(),
            path.display()
        ));
        if !dry_run {
            remember_settings(layout, kind, &path, false, &edit, &locations, &[])?;
        }
        return Ok(lines);
    }
    if dry_run {
        lines.push(format!(
            "would update {} settings ({})",
            kind.label(),
            path.display()
        ));
        return Ok(lines);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut backups = Vec::new();
    if existed {
        let backup = backup_file(&path)?;
        lines.push(format!(
            "backed up {} settings to {}",
            kind.label(),
            backup.display()
        ));
        backups.push(backup.display().to_string());
    }
    std::fs::write(&path, &rendered)
        .with_context(|| format!("failed to write {}", path.display()))?;
    remember_settings(layout, kind, &path, !existed, &edit, &locations, &backups)?;
    lines.push(format!(
        "updated {} settings ({})",
        kind.label(),
        path.display()
    ));
    Ok(lines)
}

fn apply_schema_edits(doc: &mut Document, locations: &SchemaLocations) -> Result<Edit> {
    let mut changed = false;
    let mut created = Vec::new();
    for edit in [
        doc.upsert(
            &["yaml.schemas".to_string(), locations.manifest.clone()],
            &json!("manifest.yaml"),
        )?,
        doc.upsert(
            &[
                "evenBetterToml.schema.associations".to_string(),
                "lazyhand.toml".to_string(),
            ],
            &json!(locations.toml_schema),
        )?,
    ] {
        changed |= edit.changed;
        created.extend(edit.created);
    }
    let library =
        doc.ensure_array_item(&["Lua.workspace.library".to_string()], &locations.library)?;
    changed |= library.changed;
    created.extend(library.created);
    Ok(Edit { changed, created })
}

fn managed_keys(locations: &SchemaLocations) -> Vec<ManagedKey> {
    vec![
        ManagedKey::Object {
            path: vec!["yaml.schemas".to_string(), locations.manifest.clone()],
        },
        ManagedKey::Object {
            path: vec![
                "evenBetterToml.schema.associations".to_string(),
                "lazyhand.toml".to_string(),
            ],
        },
        ManagedKey::ArrayItem {
            path: vec!["Lua.workspace.library".to_string()],
            value: locations.library.clone(),
        },
    ]
}

fn remember_settings(
    layout: &Layout,
    kind: EditorKind,
    path: &Path,
    created_file: bool,
    edit: &Edit,
    locations: &SchemaLocations,
    backups: &[String],
) -> Result<()> {
    let mut receipt = load_receipt(layout)?;
    let id = kind.id().to_string();
    let mut record = receipt
        .records
        .iter()
        .find(|record| record.id == id)
        .cloned()
        .unwrap_or(EditorRecord {
            id: id.clone(),
            settings_path: path.display().to_string(),
            created_file: false,
            backups: Vec::new(),
            managed: Vec::new(),
            created_paths: Vec::new(),
        });
    record.settings_path = path.display().to_string();
    record.created_file |= created_file;
    for backup in backups {
        if !record.backups.contains(backup) {
            record.backups.push(backup.clone());
        }
    }
    for key in managed_keys(locations) {
        if !record.managed.contains(&key) {
            record.managed.push(key);
        }
    }
    for created in &edit.created {
        if !record.created_paths.contains(created) {
            record.created_paths.push(created.clone());
        }
    }
    receipt.records.retain(|existing| existing.id != id);
    receipt.records.push(record);
    save_receipt(layout, &receipt)
}

#[cfg(feature = "setup")]
fn revert_settings(record: &EditorRecord, dry_run: bool) -> Result<Vec<String>> {
    let path = PathBuf::from(&record.settings_path);
    let mut lines = Vec::new();
    if !path.is_file() {
        lines.push(format!("{} is already gone", path.display()));
        return Ok(lines);
    }
    let original = std::fs::read_to_string(&path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    let mut doc = Document::parse(&original).with_context(|| {
        format!(
            "could not parse {} during uninstall (re-run with --force does not delete an unreadable file)",
            path.display()
        )
    })?;
    for key in &record.managed {
        match key {
            ManagedKey::Object { path } => {
                doc.remove_path(path);
            }
            ManagedKey::ArrayItem { path, value } => {
                doc.remove_array_item(path, value)?;
            }
        }
    }
    let mut created = record.created_paths.clone();
    created.sort_by_key(|path| std::cmp::Reverse(path.len()));
    for path in created {
        if doc.is_empty_container(&path) {
            doc.remove_path(&path);
        }
    }
    let rendered = doc.render();
    if dry_run {
        lines.push(format!("would update {}", path.display()));
        return Ok(lines);
    }
    if record.created_file && empty_object(&rendered) {
        std::fs::remove_file(&path)?;
        lines.push(format!("removed {}", path.display()));
        return Ok(lines);
    }
    if rendered != original {
        std::fs::write(&path, rendered)
            .with_context(|| format!("failed to write {}", path.display()))?;
        lines.push(format!("removed lazyhand keys from {}", path.display()));
    } else {
        lines.push(format!("{} already had no lazyhand keys", path.display()));
    }
    Ok(lines)
}

#[cfg(feature = "setup")]
fn empty_object(text: &str) -> bool {
    matches!(text.trim(), "{}" | "{\n}")
}

fn install_extensions(editor: &FoundEditor, dry_run: bool) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    if dry_run {
        for id in EXTENSIONS {
            lines.push(format!(
                "would run {} --install-extension {id}",
                editor.bin.display()
            ));
        }
        return Ok(lines);
    }
    let installed = match command_output(
        Command::new(&editor.bin).arg("--list-extensions"),
        LIST_TIMEOUT,
    ) {
        Ok(output) if output.status.success() => parse_extensions(&output.stdout),
        Ok(output) => {
            lines.push(format!(
                "warning: {} --list-extensions failed ({})",
                editor.kind.label(),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
            Vec::new()
        }
        Err(err) => {
            lines.push(format!(
                "warning: could not list {} extensions: {err:#}",
                editor.kind.label()
            ));
            Vec::new()
        }
    };
    for id in EXTENSIONS {
        if installed.iter().any(|have| have.eq_ignore_ascii_case(id)) {
            lines.push(format!(
                "skipped installed {} extension {id}",
                editor.kind.label()
            ));
            continue;
        }
        match command_output(
            Command::new(&editor.bin).arg("--install-extension").arg(id),
            INSTALL_TIMEOUT,
        ) {
            Ok(output) if output.status.success() => {
                lines.push(format!("installed {} extension {id}", editor.kind.label()));
            }
            Ok(output) => lines.push(format!(
                "warning: failed to install {id} for {} ({})",
                editor.kind.label(),
                String::from_utf8_lossy(&output.stderr).trim()
            )),
            Err(err) => lines.push(format!(
                "warning: failed to install {id} for {}: {err:#}",
                editor.kind.label()
            )),
        }
    }
    Ok(lines)
}

struct Captured {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn command_output(cmd: &mut Command, timeout: Duration) -> Result<Captured> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to spawn {}", cmd.get_program().to_string_lossy()))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_thread = std::thread::spawn(move || read_pipe(stdout));
    let err_thread = std::thread::spawn(move || read_pipe(stderr));
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            let _ = out_thread.join();
            let _ = err_thread.join();
            bail!("command timed out after {}s", timeout.as_secs());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Ok(Captured {
        status,
        stdout: out_thread.join().unwrap_or_default(),
        stderr: err_thread.join().unwrap_or_default(),
    })
}

fn read_pipe(pipe: Option<impl std::io::Read>) -> Vec<u8> {
    let Some(mut pipe) = pipe else {
        return Vec::new();
    };
    let mut buf = Vec::new();
    let _ = std::io::Read::read_to_end(&mut pipe, &mut buf);
    buf
}

fn parse_extensions(stdout: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

fn write_user_assets(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    for (name, content) in crate::commands::init_lsp::user_editor_files()? {
        std::fs::write(dir.join(name), content)
            .with_context(|| format!("failed to write {}", dir.join(name).display()))?;
    }
    Ok(())
}

fn write_workspace_file(
    path: &Path,
    canonical: &str,
    force: bool,
    dry_run: bool,
    report: &mut Report,
) -> Result<Option<String>> {
    if path.is_file() {
        let current = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        if current == canonical {
            report.line(format!("{} already matches", path.display()));
            return Ok(Some(sha256_hex(canonical.as_bytes())));
        }
        if !force {
            report.line(format!(
                "left existing {} unchanged (pass --force to replace)",
                path.display()
            ));
            return Ok(None);
        }
    }
    if dry_run {
        report.line(format!("would write {}", path.display()));
        return Ok(Some(sha256_hex(canonical.as_bytes())));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, canonical)
        .with_context(|| format!("failed to write {}", path.display()))?;
    report.line(format!("wrote {}", path.display()));
    Ok(Some(sha256_hex(canonical.as_bytes())))
}

#[cfg(feature = "setup")]
fn remove_workspace_file(
    path: &Path,
    receipt_hash: Option<&str>,
    canonical: &str,
    force: bool,
    dry_run: bool,
    report: &mut Report,
) -> Result<()> {
    if !path.is_file() {
        report.line(format!("{} is already gone", path.display()));
        return Ok(());
    }
    let current = std::fs::read(path)?;
    let hash = sha256_hex(&current);
    let matches = Some(hash.as_str()) == receipt_hash || current == canonical.as_bytes();
    if !matches && !force {
        bail!(
            "refusing to remove modified file `{}` (re-run with --force)",
            path.display()
        );
    }
    if dry_run {
        report.line(format!("would remove {}", path.display()));
        return Ok(());
    }
    std::fs::remove_file(path)?;
    report.line(format!("removed {}", path.display()));
    Ok(())
}

fn workspace_settings_json() -> String {
    let value = json!({
        "yaml.schemas": {
            "./manifest.schema.json": "manifest.yaml"
        },
        "evenBetterToml.schema.associations": {
            "lazyhand.toml": "./lazyhand.toml.schema.json"
        },
        "Lua.workspace.library": ["${workspaceFolder}"]
    });
    serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_string()) + "\n"
}

fn workspace_extensions_json() -> String {
    let value = json!({
        "recommendations": EXTENSIONS,
    });
    serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_string()) + "\n"
}

fn snippet(kind: EditorKind, lazyhand: &Path) -> String {
    let dir = lazyhand.display();
    match kind {
        EditorKind::Neovim => format!(
            "# Neovim\nvim.lsp.config(\"lua_ls\", {{\n  settings = {{\n    Lua = {{\n      workspace = {{\n        library = {{ \"{dir}\" }},\n      }},\n    }},\n  }},\n}})"
        ),
        EditorKind::Zed => format!(
            "# Zed\n{{\n  \"lsp\": {{\n    \"lua-language-server\": {{\n      \"settings\": {{\n        \"Lua\": {{\n          \"workspace\": {{\n            \"library\": [\"{dir}\"]\n          }}\n        }}\n      }}\n    }}\n  }}\n}}"
        ),
        EditorKind::Helix => format!(
            "# Helix\n[language-server.lua-language-server]\ncommand = \"lua-language-server\"\n\n[[language]]\nname = \"lua\"\nlanguage-servers = [\"lua-language-server\"]\n\n# lazyhand.toml: first line `#:schema {dir}/lazyhand.toml.schema.json`\n# manifest.yaml: yaml-language-server schema {dir}/manifest.schema.json"
        ),
        _ => String::new(),
    }
}

fn lua_language_server_snippet() -> String {
    "# lua-language-server\nlua-language-server was not found.\n  macOS:   brew install lua-language-server\n  Linux:   install a release from https://github.com/LuaLS/lua-language-server\n  Windows: winget install --id LuaLS.lua-language-server"
        .to_string()
}

fn backup_file(path: &Path) -> Result<PathBuf> {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let stem = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("settings.json");
    let mut dest = path.with_file_name(format!("{stem}.bak-{millis}"));
    let mut extra = 0u32;
    while dest.exists() {
        extra += 1;
        dest = path.with_file_name(format!("{stem}.bak-{millis}-{extra}"));
    }
    std::fs::copy(path, &dest).with_context(|| format!("failed to back up {}", path.display()))?;
    Ok(dest)
}

fn receipt_path(layout: &Layout) -> PathBuf {
    layout.lazyhand.join("editor-receipt.json")
}

fn load_receipt(layout: &Layout) -> Result<EditorReceipt> {
    let path = receipt_path(layout);
    if !path.is_file() {
        return Ok(EditorReceipt::default());
    }
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    serde_json::from_str(&text)
        .with_context(|| format!("invalid editor receipt {}", path.display()))
}

fn save_receipt(layout: &Layout, receipt: &EditorReceipt) -> Result<()> {
    let path = receipt_path(layout);
    if receipt.records.is_empty() && receipt.workspaces.is_empty() {
        if path.is_file() {
            std::fs::remove_file(&path)?;
        }
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, serde_json::to_string_pretty(receipt)? + "\n")?;
    Ok(())
}

#[cfg(all(test, feature = "setup"))]
mod tests {
    use super::*;

    fn layout(root: &Path) -> Layout {
        Layout {
            home: root.join("home"),
            config: root.join("xdg"),
            lazyhand: root.join("xdg/lazyhand"),
        }
    }

    #[test]
    fn jsonc_settings_round_trip_backup_and_uninstall() {
        let tmp = tempfile::tempdir().unwrap();
        let layout = layout(tmp.path());
        std::fs::create_dir_all(&layout.lazyhand).unwrap();
        std::fs::write(layout.lazyhand.join("manifest.schema.json"), "{}\n").unwrap();
        std::fs::write(layout.lazyhand.join("lazyhand.toml.schema.json"), "{}\n").unwrap();
        let settings = layout.config.join("Code/User/settings.json");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        let original = "{\n  // keep me\n  \"editor.tabSize\": 2,\n  \"yaml.schemas\": {\n    \"other.json\": \"other.yaml\",\n  },\n}\n";
        std::fs::write(&settings, original).unwrap();

        let lines = merge_user_settings(&layout, EditorKind::VsCode, false, false).unwrap();
        assert!(
            lines.iter().any(|line| line.contains("backed up")),
            "{lines:?}"
        );
        let merged = std::fs::read_to_string(&settings).unwrap();
        assert!(merged.contains("// keep me"), "{merged}");
        assert!(merged.contains("\"editor.tabSize\": 2"), "{merged}");
        assert!(
            merged.contains("\"other.json\": \"other.yaml\""),
            "{merged}"
        );
        assert!(merged.contains("manifest.schema.json"), "{merged}");
        assert!(merged.contains("lazyhand.toml"), "{merged}");
        assert!(merged.contains("Lua.workspace.library"), "{merged}");
        assert_eq!(
            std::fs::read_dir(settings.parent().unwrap())
                .unwrap()
                .filter(|entry| {
                    entry
                        .as_ref()
                        .ok()
                        .and_then(|entry| entry.file_name().into_string().ok())
                        .is_some_and(|name| name.contains(".bak-"))
                })
                .count(),
            1
        );

        let again = merge_user_settings(&layout, EditorKind::VsCode, false, false).unwrap();
        assert!(
            again.iter().any(|line| line.contains("already up to date")),
            "{again:?}"
        );
        assert_eq!(
            std::fs::read_dir(settings.parent().unwrap())
                .unwrap()
                .filter(|entry| {
                    entry
                        .as_ref()
                        .ok()
                        .and_then(|entry| entry.file_name().into_string().ok())
                        .is_some_and(|name| name.contains(".bak-"))
                })
                .count(),
            1
        );

        let dry = layout.config.join("Cursor/User/settings.json");
        let dry_lines = merge_user_settings(&layout, EditorKind::Cursor, true, false).unwrap();
        assert!(
            dry_lines.iter().any(|line| line.contains("would update")),
            "{dry_lines:?}"
        );
        assert!(!dry.exists());

        let removed = uninstall_editors(&layout, false, false).unwrap();
        assert!(
            removed
                .lines
                .iter()
                .any(|line| line.contains("removed lazyhand keys") || line.contains("removed ")),
            "{removed:?}"
        );
        let restored = std::fs::read_to_string(&settings).unwrap();
        assert!(restored.contains("// keep me"), "{restored}");
        assert!(restored.contains("\"editor.tabSize\": 2"), "{restored}");
        assert!(
            restored.contains("\"other.json\": \"other.yaml\""),
            "{restored}"
        );
        assert!(!restored.contains("manifest.schema.json"), "{restored}");
        assert!(!restored.contains("Lua.workspace.library"), "{restored}");
        assert!(!restored.contains("evenBetterToml"), "{restored}");
    }

    #[test]
    fn workspace_files_are_not_replaced_without_force() {
        let tmp = tempfile::tempdir().unwrap();
        let layout = layout(tmp.path());
        let dir = tmp.path().join("proj");
        std::fs::create_dir_all(dir.join(".vscode")).unwrap();
        std::fs::write(dir.join(".vscode/settings.json"), "{\"keep\":true}\n").unwrap();
        let report = write_workspace(&layout, &dir, false, false).unwrap();
        let text = report.lines.join("\n");
        assert!(text.contains("left existing"), "{text}");
        assert!(text.contains("wrote"), "{text}");
        assert_eq!(
            std::fs::read_to_string(dir.join(".vscode/settings.json")).unwrap(),
            "{\"keep\":true}\n"
        );
        assert!(dir.join(".vscode/extensions.json").is_file());
        let err = uninstall_workspace(&layout, &dir, false, false).unwrap_err();
        assert!(err.to_string().contains("--force") || !dir.join(".vscode/settings.json").exists());
        // settings were not receipt-tracked because we skipped them. extensions were written.
        assert!(dir.join(".vscode/settings.json").is_file());
    }
}
