use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use camino::Utf8Path;
use lazyhand_format::{
    PERSONAL_ALIAS, PROJECT_ALIAS, WORKFLOWS_DIR, WorkflowPackage, Workspace, WorkspaceMember,
    WorkspaceSet, load_effective_config, personal_workspace_dir, validate_workflow_name,
    validate_workspace_alias,
};

use super::require_real_dir;
use crate::commands::new;
use crate::setup::schema;

const EVOLVE_WORKFLOW_NAME: &str = "evolve";
const PERSONAL_TOML: &str = "[workspace]\nworkflows = [\"workflows/*\"]\npromote_to = \"workflows\"\n\n[approvals]\nchannel = \"terminal\"\n";
const PERSONAL_IGNORE: &str = "/_drafts/\n/runs/\n";

pub(crate) fn install_default(provider: Option<&str>) -> Result<PathBuf> {
    let personal =
        personal_workspace_dir().context("personal workspace directory is unavailable")?;
    let utf8_personal = Utf8Path::from_path(&personal).with_context(|| {
        format!(
            "personal workspace path `{}` is not valid UTF-8",
            personal.display()
        )
    })?;

    if let Some(existing) = inspect_existing_personal(&personal, utf8_personal)? {
        return Ok(existing);
    }

    let workflow_files = new::render_evolve_workflow_files(provider)?;
    install_files(&personal, &workflow_files)
}

pub(crate) fn configured_author() -> Result<Option<PathBuf>> {
    let effective = load_effective_config(None).map_err(anyhow::Error::msg)?;
    if let Some((alias, name)) = read_configured_ref(&effective.raw)? {
        let catalog = WorkspaceSet::user_sources().map_err(anyhow::Error::msg)?;
        let root = catalog
            .entry(&alias)
            .with_context(|| format!("unknown workspace alias {alias} in [defaults].evolve"))?
            .root
            .clone();
        require_real_dir(&root, &format!("workspace `{alias}`"))?;
        let Some(member) = find_workspace_member(&root, &name)? else {
            bail!(
                "configured evolve workflow `{alias}/{name}` was not found in workspace `{alias}` (`{}`)",
                root.display()
            );
        };
        validate_workflow_package(&member.dir, &name)?;
        return Ok(Some(member.dir));
    }

    let personal =
        personal_workspace_dir().context("personal workspace directory is unavailable")?;
    let utf8 = Utf8Path::from_path(&personal).context("personal workspace path is not UTF-8")?;
    inspect_existing_personal(&personal, utf8)
}

pub(crate) fn is_author(dir: &Path) -> bool {
    if personal_workspace_dir().is_some_and(|root| root.join("workflows/evolve") == dir) {
        return true;
    }
    let Ok(user) = load_effective_config(None) else {
        return false;
    };
    let Ok(Some((alias, name))) = read_configured_ref(&user.raw) else {
        return false;
    };
    let Ok(sources) = WorkspaceSet::user_sources() else {
        return false;
    };
    sources
        .resolve_workflow(&format!("{alias}/{name}"))
        .is_ok_and(|source| {
            source.dir == dir || source.dir.canonicalize().is_ok_and(|path| path == dir)
        })
}

fn inspect_existing_personal(personal: &Path, utf8_personal: &Utf8Path) -> Result<Option<PathBuf>> {
    match std::fs::symlink_metadata(personal) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(err).with_context(|| {
                format!(
                    "failed to inspect personal workspace `{}`",
                    personal.display()
                )
            });
        }
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            bail!(
                "personal workspace `{}` must be a real directory",
                personal.display()
            );
        }
        Ok(_) => {}
    }

    if let Some(member) = find_workspace_member(personal, EVOLVE_WORKFLOW_NAME)? {
        validate_workflow_package(&member.dir, EVOLVE_WORKFLOW_NAME)?;
        return Ok(Some(member.dir));
    }

    let ws = Workspace::at(utf8_personal);
    let rel = format!("{WORKFLOWS_DIR}/{EVOLVE_WORKFLOW_NAME}");
    if !ws.pattern_matches_rel(&rel).map_err(anyhow::Error::msg)? {
        bail!(
            "personal workspace `{}` does not include `{rel}` in `[workspace].workflows`; add it or set `[defaults].evolve` in user config",
            personal.display()
        );
    }

    let workflows_dir = personal.join(WORKFLOWS_DIR);
    match std::fs::symlink_metadata(&workflows_dir) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            bail!("`{}` must be a real directory", workflows_dir.display());
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err)
                .with_context(|| format!("failed to inspect `{}`", workflows_dir.display()));
        }
    }

    let default_dir = workflows_dir.join(EVOLVE_WORKFLOW_NAME);
    match std::fs::symlink_metadata(&default_dir) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err)
                .with_context(|| format!("failed to inspect `{}`", default_dir.display()));
        }
        Ok(_) => {
            validate_workflow_package(&default_dir, EVOLVE_WORKFLOW_NAME)?;
            bail!("refusing to overwrite existing `{}`", default_dir.display());
        }
    }

    require_regular_file_if_exists(&personal.join(".gitignore"), "personal `.gitignore`")?;
    Ok(None)
}

fn install_files(personal: &Path, workflow_files: &[(PathBuf, String)]) -> Result<PathBuf> {
    let mut guard = InstallGuard::default();
    ensure_dir_chain(personal, &mut guard)?;

    let personal_toml = schema::ensure_shared_schema_header(PERSONAL_TOML);
    create_file_if_missing(&personal.join("lazyhand.toml"), &personal_toml, &mut guard)?;
    create_file_if_missing(&personal.join(".gitignore"), PERSONAL_IGNORE, &mut guard)?;

    let workflows_dir = personal.join(WORKFLOWS_DIR);
    ensure_real_dir_or_create(&workflows_dir, &mut guard)?;

    let evolve_dir = workflows_dir.join(EVOLVE_WORKFLOW_NAME);
    if std::fs::symlink_metadata(&evolve_dir).is_ok() {
        bail!("refusing to overwrite existing `{}`", evolve_dir.display());
    }
    std::fs::create_dir(&evolve_dir)
        .with_context(|| format!("failed to create `{}`", evolve_dir.display()))?;
    guard.created_dirs.push(evolve_dir.clone());

    for (rel, content) in workflow_files {
        let dest = evolve_dir.join(rel);
        if let Some(parent) = dest.parent()
            && parent != evolve_dir
        {
            ensure_subdirs_within(&evolve_dir, parent, &mut guard)?;
        }
        let mut file = std::fs::File::create_new(&dest)
            .with_context(|| format!("failed to create `{}`", dest.display()))?;
        guard.created_files.push(dest.clone());
        file.write_all(content.as_bytes())
            .with_context(|| format!("failed to write `{}`", dest.display()))?;
    }

    validate_workflow_package(&evolve_dir, EVOLVE_WORKFLOW_NAME)?;
    guard.committed = true;
    Ok(evolve_dir)
}

#[derive(Default)]
struct InstallGuard {
    created_files: Vec<PathBuf>,
    created_dirs: Vec<PathBuf>,
    committed: bool,
}

impl Drop for InstallGuard {
    fn drop(&mut self) {
        if !self.committed {
            for path in self.created_files.iter().rev() {
                let _ = std::fs::remove_file(path);
            }
            for path in self.created_dirs.iter().rev() {
                let _ = std::fs::remove_dir(path);
            }
        }
    }
}

fn ensure_dir_chain(target: &Path, guard: &mut InstallGuard) -> Result<()> {
    let mut pending = Vec::new();
    let mut cur = target;
    loop {
        match std::fs::symlink_metadata(cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    bail!("`{}` must be a real directory", cur.display());
                }
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                pending.push(cur.to_path_buf());
                match cur.parent() {
                    Some(parent) if !parent.as_os_str().is_empty() => cur = parent,
                    _ => break,
                }
            }
            Err(err) => {
                return Err(err).with_context(|| format!("failed to inspect `{}`", cur.display()));
            }
        }
    }
    pending.reverse();
    for dir in pending {
        std::fs::create_dir(&dir)
            .with_context(|| format!("failed to create `{}`", dir.display()))?;
        guard.created_dirs.push(dir);
    }
    Ok(())
}

fn ensure_real_dir_or_create(path: &Path, guard: &mut InstallGuard) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if !meta.file_type().is_symlink() && meta.is_dir() => Ok(()),
        Ok(_) => bail!("`{}` must be a real directory", path.display()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir(path)
                .with_context(|| format!("failed to create `{}`", path.display()))?;
            guard.created_dirs.push(path.to_path_buf());
            Ok(())
        }
        Err(err) => Err(err).with_context(|| format!("failed to inspect `{}`", path.display())),
    }
}

fn ensure_subdirs_within(root: &Path, target: &Path, guard: &mut InstallGuard) -> Result<()> {
    let rel = target
        .strip_prefix(root)
        .with_context(|| format!("path `{}` escapes `{}`", target.display(), root.display()))?;
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        cur.push(comp);
        ensure_real_dir_or_create(&cur, guard)?;
    }
    Ok(())
}

fn create_file_if_missing(path: &Path, content: &str, guard: &mut InstallGuard) -> Result<()> {
    if require_regular_file_if_exists(path, "personal workspace file")? {
        return Ok(());
    }
    let mut file = std::fs::File::create_new(path)
        .with_context(|| format!("failed to create `{}`", path.display()))?;
    guard.created_files.push(path.to_path_buf());
    file.write_all(content.as_bytes())
        .with_context(|| format!("failed to write `{}`", path.display()))?;
    Ok(())
}

fn read_configured_ref(raw: &toml::Value) -> Result<Option<(String, String)>> {
    let Some(defaults) = raw.get("defaults") else {
        return Ok(None);
    };
    let Some(table) = defaults.as_table() else {
        bail!("`[defaults]` in user config must be a table");
    };
    let Some(value) = table.get("evolve") else {
        return Ok(None);
    };
    let Some(spec) = value.as_str() else {
        bail!("`[defaults].evolve` in user config must be a string");
    };
    parse_qualified_ref(spec).map(Some)
}

fn parse_qualified_ref(raw: &str) -> Result<(String, String)> {
    if raw.is_empty()
        || raw != raw.trim()
        || raw.starts_with('.')
        || raw.starts_with('/')
        || raw.starts_with('~')
        || raw.contains('\\')
    {
        bail!("invalid `[defaults].evolve` value `{raw}`: expected `<workspace>/<name>`");
    }
    let parts: Vec<&str> = raw.split('/').collect();
    let [alias, name] = parts.as_slice() else {
        bail!("invalid `[defaults].evolve` value `{raw}`: expected `<workspace>/<name>`");
    };
    if *alias == PROJECT_ALIAS {
        bail!(
            "`[defaults].evolve` cannot reference `{PROJECT_ALIAS}`; use `{PERSONAL_ALIAS}/<name>` or a user-registered workspace alias"
        );
    }
    validate_workspace_alias(alias)
        .map_err(|_| anyhow::anyhow!("invalid workspace alias `{alias}` in `[defaults].evolve`"))?;
    validate_workflow_name(name)
        .map_err(|_| anyhow::anyhow!("invalid workflow name `{name}` in `[defaults].evolve`"))?;
    Ok(((*alias).to_string(), (*name).to_string()))
}

fn find_workspace_member(root: &Path, name: &str) -> Result<Option<WorkspaceMember>> {
    let utf8 = Utf8Path::from_path(root)
        .with_context(|| format!("workspace path `{}` is not valid UTF-8", root.display()))?;
    let ws = Workspace::at(utf8);
    let has_toml = require_regular_file_if_exists(&ws.toml_path(), "workspace config")?;
    let members = ws.members().map_err(anyhow::Error::msg)?;
    if let Some(found) = members.into_iter().find(|member| member.name == name) {
        if !has_toml
            || lazyhand_format::path_is_drafts(&found.dir)
            || !found.dir.canonicalize()?.starts_with(root.canonicalize()?)
        {
            bail!(
                "the configured author must be a promoted member of {}",
                root.display()
            );
        }
        return Ok(Some(found));
    }
    Ok(None)
}

fn validate_workflow_package(dir: &Path, expected_name: &str) -> Result<()> {
    require_real_dir(dir, "evolve workflow")?;
    reject_workflow_symlinks(dir)?;
    let utf8 = Utf8Path::from_path(dir)
        .with_context(|| format!("workflow path `{}` is not valid UTF-8", dir.display()))?;
    let pkg = WorkflowPackage::load(utf8)
        .with_context(|| format!("evolve workflow at `{}` is invalid", dir.display()))?;
    if pkg.manifest.name.trim() != expected_name {
        bail!(
            "evolve workflow at `{}` has name `{}`, expected `{expected_name}`",
            dir.display(),
            pkg.manifest.name
        );
    }
    Ok(())
}

fn reject_workflow_symlinks(root: &Path) -> Result<()> {
    for file in ["manifest.yaml", "workflow.lua"] {
        let path = root.join(file);
        if let Ok(meta) = std::fs::symlink_metadata(&path)
            && (meta.file_type().is_symlink() || !meta.is_file())
        {
            bail!("workflow file `{}` must be a regular file", path.display());
        }
    }
    for subdir in ["prompts", "tests"] {
        let dir = root.join(subdir);
        match std::fs::symlink_metadata(&dir) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(err).with_context(|| format!("failed to inspect `{}`", dir.display()));
            }
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                bail!(
                    "workflow directory `{}` must be a real directory",
                    dir.display()
                );
            }
            Ok(_) => {}
        }
        for entry in std::fs::read_dir(&dir)
            .with_context(|| format!("failed to read `{}`", dir.display()))?
        {
            let entry = entry?;
            let meta = std::fs::symlink_metadata(entry.path())?;
            if meta.file_type().is_symlink() {
                bail!(
                    "workflow path `{}` must not be a symlink",
                    entry.path().display()
                );
            }
        }
    }
    Ok(())
}

fn require_regular_file_if_exists(path: &Path, label: &str) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if !meta.file_type().is_symlink() && meta.is_file() => Ok(true),
        Ok(_) => bail!("{label} `{}` must be a regular file", path.display()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => {
            Err(err).with_context(|| format!("failed to inspect {label} `{}`", path.display()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct EnvGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
        saved: Vec<(&'static str, Option<OsString>)>,
    }

    impl EnvGuard {
        fn set(pairs: &[(&'static str, Option<&Path>)]) -> Self {
            let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let mut saved = Vec::with_capacity(pairs.len());
            for &(key, val) in pairs {
                saved.push((key, std::env::var_os(key)));
                // SAFETY: guarded by ENV_LOCK across tests in this module.
                unsafe {
                    match val {
                        Some(path) => std::env::set_var(key, path),
                        None => std::env::remove_var(key),
                    }
                }
            }
            Self { _lock: lock, saved }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (key, val) in self.saved.iter().rev() {
                // SAFETY: guarded by ENV_LOCK across tests in this module.
                unsafe {
                    match val {
                        Some(v) => std::env::set_var(key, v),
                        None => std::env::remove_var(key),
                    }
                }
            }
        }
    }

    fn write_minimal_workflow(dir: &Path, name: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            format!("schema: lazyhand/1\nname: {name}\nversion: 0.1.0\n"),
        )
        .unwrap();
        std::fs::write(
            dir.join("workflow.lua"),
            "function workflow.main() return {} end\n",
        )
        .unwrap();
    }

    #[test]
    fn install_is_idempotent_preserves_edits_and_allows_configured_providers() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config");
        let state = tmp.path().join("state");
        let personal = tmp.path().join("personal");
        let share = tmp.path().join("share");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::create_dir_all(share.join("schemas")).unwrap();
        std::fs::write(
            config.join("lazyhand.toml"),
            r#"[defaults]
provider = "openai"

[providers.openai]
kind = "openai_compat"
base_url = "https://api.openai.com/v1"
model = "gpt-4o-mini"

[providers.grok]
kind = "grok_cli"
model = "grok"
"#,
        )
        .unwrap();

        let _env = EnvGuard::set(&[
            (lazyhand_secrets::CONFIG_DIR_ENV, Some(&config)),
            (lazyhand_secrets::STATE_DIR_ENV, Some(&state)),
            (lazyhand_format::DATA_DIR_ENV, Some(&personal)),
            (lazyhand_format::SHARE_DIR_ENV, Some(&share)),
        ]);

        assert_eq!(configured_author().unwrap(), None);

        let installed = install_default(None).unwrap();
        assert_eq!(installed, personal.join("workflows/evolve"));
        assert_eq!(configured_author().unwrap(), Some(installed.clone()));

        let toml = std::fs::read_to_string(personal.join("lazyhand.toml")).unwrap();
        assert!(toml.contains("lazyhand.toml.schema.json"), "{toml}");
        assert!(!toml.contains("[providers."), "{toml}");

        let manifest = std::fs::read_to_string(installed.join("manifest.yaml")).unwrap();
        assert!(manifest.contains("name: evolve"), "{manifest}");
        assert!(manifest.contains("default: openai"), "{manifest}");
        assert!(manifest.contains("allow: [openai, grok]"), "{manifest}");
        assert!(
            manifest.contains("provider: [\"openai\", \"grok\"]"),
            "{manifest}"
        );
        assert!(manifest.contains("manifest.schema.json"), "{manifest}");

        let custom_prompt =
            "---\nname: evolve\noutput: { type: object }\n---\n# custom user prompt\n";
        std::fs::write(installed.join("prompts/evolve.md"), custom_prompt).unwrap();
        let custom_toml = format!("{toml}# user note\n");
        std::fs::write(personal.join("lazyhand.toml"), &custom_toml).unwrap();

        let again = install_default(Some("grok")).unwrap();
        assert_eq!(again, installed);
        assert_eq!(
            std::fs::read_to_string(installed.join("prompts/evolve.md")).unwrap(),
            custom_prompt
        );
        assert_eq!(
            std::fs::read_to_string(personal.join("lazyhand.toml")).unwrap(),
            custom_toml
        );
    }

    #[test]
    fn install_rolls_back_on_partial_failure_and_respects_custom_globs_and_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let fresh = tmp.path().join("fresh-personal");
        let broken_files = vec![
            (
                PathBuf::from("manifest.yaml"),
                "schema: lazyhand/1\nname: evolve\nversion: 0.1.0\n".into(),
            ),
            (PathBuf::from("prompts/a.md"), "ok\n".into()),
            (
                PathBuf::from("prompts/a.md"),
                "duplicate triggers create_new failure\n".into(),
            ),
        ];
        assert!(install_files(&fresh, &broken_files).is_err());
        assert!(!fresh.exists());

        let custom = tmp.path().join("custom-personal");
        let config = tmp.path().join("config");
        let state = tmp.path().join("state");
        std::fs::create_dir_all(&custom).unwrap();
        std::fs::create_dir_all(&config).unwrap();
        let custom_toml = "[workspace]\nworkflows = [\"custom/*\"]\n";
        std::fs::write(custom.join("lazyhand.toml"), custom_toml).unwrap();
        {
            let _env = EnvGuard::set(&[
                (lazyhand_secrets::CONFIG_DIR_ENV, Some(&config)),
                (lazyhand_secrets::STATE_DIR_ENV, Some(&state)),
                (lazyhand_format::DATA_DIR_ENV, Some(&custom)),
            ]);
            let err = install_default(Some("ollama")).unwrap_err();
            assert!(err.to_string().contains("workflows/evolve"), "{err}");
            assert_eq!(
                std::fs::read_to_string(custom.join("lazyhand.toml")).unwrap(),
                custom_toml
            );
            assert!(!custom.join("workflows/evolve").exists());
        }

        #[cfg(unix)]
        {
            let linked = tmp.path().join("linked-personal");
            let target = tmp.path().join("real-target");
            std::fs::create_dir_all(&target).unwrap();
            std::os::unix::fs::symlink(&target, &linked).unwrap();
            let _env = EnvGuard::set(&[
                (lazyhand_secrets::CONFIG_DIR_ENV, Some(&config)),
                (lazyhand_secrets::STATE_DIR_ENV, Some(&state)),
                (lazyhand_format::DATA_DIR_ENV, Some(&linked)),
            ]);
            let err = install_default(Some("ollama")).unwrap_err();
            assert!(err.to_string().contains("real directory"), "{err}");
        }
    }

    #[test]
    fn corrupt_package_and_custom_defaults_evolve_config() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config");
        let state = tmp.path().join("state");
        let personal = tmp.path().join("personal");
        let team = tmp.path().join("team");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::create_dir_all(personal.join("workflows/evolve")).unwrap();
        std::fs::write(personal.join("workflows/evolve/workflow.lua"), "-- keep\n").unwrap();

        let _env = EnvGuard::set(&[
            (lazyhand_secrets::CONFIG_DIR_ENV, Some(&config)),
            (lazyhand_secrets::STATE_DIR_ENV, Some(&state)),
            (lazyhand_format::DATA_DIR_ENV, Some(&personal)),
        ]);
        assert!(configured_author().is_err());
        assert!(install_default(Some("ollama")).is_err());
        assert_eq!(
            std::fs::read_to_string(personal.join("workflows/evolve/workflow.lua")).unwrap(),
            "-- keep\n"
        );

        std::fs::create_dir_all(&team).unwrap();
        std::fs::write(
            team.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"workflows/*\"]\n",
        )
        .unwrap();
        write_minimal_workflow(&team.join("workflows/author"), "author");
        std::fs::write(
            config.join("lazyhand.toml"),
            format!(
                "[defaults]\nevolve = \"team/author\"\n\n[workspaces.team]\npath = \"{}\"\n",
                team.display()
            ),
        )
        .unwrap();
        assert_eq!(
            configured_author().unwrap(),
            Some(team.join("workflows/author"))
        );

        for bad in [
            "evolve",
            "/abs/evolve",
            "./workflows/evolve",
            "personal/_drafts/evolve",
            "project/evolve",
            "unknown/evolve",
            "team/missing",
        ] {
            std::fs::write(
                config.join("lazyhand.toml"),
                format!(
                    "[defaults]\nevolve = \"{bad}\"\n\n[workspaces.team]\npath = \"{}\"\n",
                    team.display()
                ),
            )
            .unwrap();
            assert!(configured_author().is_err(), "expected error for `{bad}`");
        }
    }
}
