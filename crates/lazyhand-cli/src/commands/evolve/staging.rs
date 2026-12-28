use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use camino::Utf8Path;
use lazyhand_format::{WorkflowPackage, validate_workflow_name};
use serde_json::{Value, json};

use super::require_real_dir;

pub(super) fn seed_existing(staging: &Path, existing: &Path) -> Result<Value> {
    require_real_dir(existing, "workflow")?;
    let files = snapshot_files(existing)?;
    let utf8 = Utf8Path::from_path(existing).context("workflow path is not UTF-8")?;
    let pkg = WorkflowPackage::load(utf8)?;
    let name = pkg.manifest.name.trim();
    if name.is_empty() {
        bail!("existing workflow is missing a name");
    }
    validate_workflow_name(name).map_err(anyhow::Error::msg)?;

    let draft = staging.join("_drafts").join(name);
    if draft.exists() {
        bail!("staging draft `_drafts/{name}` already exists");
    }
    copy_allowed_files(&files, &draft)?;
    Ok(json!({
        "name": name,
        "files": files_json(&files)?,
    }))
}

fn snapshot_files(root: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    let mut files = BTreeMap::new();
    let mut stack = vec![PathBuf::new()];
    let mut bytes = 0u64;
    while let Some(rel) = stack.pop() {
        let dir = root.join(&rel);
        for entry in std::fs::read_dir(&dir)
            .with_context(|| format!("failed to read `{}`", dir.display()))?
        {
            let entry = entry?;
            let child = rel.join(entry.file_name());
            let is_source_dir = child == Path::new("prompts") || child == Path::new("tests");
            if !is_source_dir && !allowed_seed_rel(&child) {
                continue;
            }
            let meta = std::fs::symlink_metadata(entry.path())?;
            if meta.file_type().is_symlink() {
                bail!("workflow path `{}` must not be a symlink", child.display());
            }
            if is_source_dir && meta.is_dir() {
                stack.push(child);
                continue;
            }
            if is_source_dir || !meta.is_file() {
                bail!("workflow path `{}` must be a regular file", child.display());
            }
            bytes = bytes.saturating_add(meta.len());
            if bytes > 512 * 1024 {
                bail!("workflow source exceeds the 512 KiB authoring limit");
            }
            files.insert(child, std::fs::read(entry.path())?);
        }
    }
    if !files.contains_key(Path::new("manifest.yaml"))
        || !files.contains_key(Path::new("workflow.lua"))
    {
        bail!("existing workflow must include manifest.yaml and workflow.lua");
    }
    Ok(files)
}

fn copy_allowed_files(files: &BTreeMap<PathBuf, Vec<u8>>, dest: &Path) -> Result<()> {
    std::fs::create_dir_all(dest)
        .with_context(|| format!("failed to create `{}`", dest.display()))?;
    for (rel, content) in files {
        if !allowed_seed_rel(rel) {
            continue;
        }
        let path = dest.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, content)
            .with_context(|| format!("failed to write `{}`", path.display()))?;
    }
    Ok(())
}

fn files_json(files: &BTreeMap<PathBuf, Vec<u8>>) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for (rel, content) in files {
        let key = rel
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("workflow path `{}` is not UTF-8", rel.display()))?
            .replace('\\', "/");
        let text = String::from_utf8(content.clone())
            .map_err(|_| anyhow::anyhow!("workflow file `{}` is not valid UTF-8", rel.display()))?;
        out.insert(key, text);
    }
    Ok(out)
}

fn allowed_seed_rel(rel: &Path) -> bool {
    let mut comps = rel.components();
    match (comps.next(), comps.next(), comps.next()) {
        (Some(std::path::Component::Normal(name)), None, None) => {
            name == "manifest.yaml" || name == "workflow.lua"
        }
        (
            Some(std::path::Component::Normal(dir)),
            Some(std::path::Component::Normal(file)),
            None,
        ) => {
            let file = file.to_string_lossy();
            (dir == "prompts" && file.ends_with(".md") && file != ".md")
                || (dir == "tests" && file.ends_with(".lua") && file != ".lua")
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_workflow(dir: &Path, name: &str) {
        std::fs::create_dir_all(dir.join("prompts")).unwrap();
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        std::fs::create_dir_all(dir.join("data")).unwrap();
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
        std::fs::write(dir.join("prompts/evolve.md"), "evolve\n").unwrap();
        std::fs::write(dir.join("tests/root.test.lua"), "return {}\n").unwrap();
        std::fs::write(dir.join("data/notes.txt"), "keep in seed\n").unwrap();
    }

    #[test]
    fn seed_exposes_only_reviewable_source_files() {
        let tmp = tempfile::tempdir().unwrap();
        let staging = tmp.path().join("staging");
        let existing = tmp.path().join("triage");
        std::fs::create_dir_all(staging.join("_drafts")).unwrap();
        write_workflow(&existing, "triage");

        let seed = seed_existing(&staging, &existing).unwrap();
        assert_eq!(seed["name"], "triage");
        assert!(seed["files"].get("data/notes.txt").is_none());
        assert!(staging.join("_drafts/triage/manifest.yaml").is_file());
        assert!(staging.join("_drafts/triage/prompts/evolve.md").is_file());
        assert!(staging.join("_drafts/triage/tests/root.test.lua").is_file());
        assert!(!staging.join("_drafts/triage/data/notes.txt").exists());
    }

    #[test]
    fn seed_rejects_symlinks_and_missing_names() {
        let tmp = tempfile::tempdir().unwrap();
        let staging = tmp.path().join("staging");
        let existing = tmp.path().join("triage");
        std::fs::create_dir_all(staging.join("_drafts")).unwrap();
        write_workflow(&existing, "triage");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("workflow.lua", existing.join("prompts/link.md")).unwrap();
            let err = seed_existing(&staging, &existing).unwrap_err();
            assert!(err.to_string().contains("symlink"), "{err}");
            std::fs::remove_file(existing.join("prompts/link.md")).unwrap();
        }

        std::fs::write(
            existing.join("manifest.yaml"),
            "schema: lazyhand/1\nname: \"\"\nversion: 0.1.0\n",
        )
        .unwrap();
        let err = seed_existing(&staging, &existing).unwrap_err();
        assert!(
            err.to_string().contains("name") || err.to_string().contains("invalid"),
            "{err}"
        );
    }
}
