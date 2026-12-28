use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use lazyhand_format::Workspace;

use super::Draft;

struct AppliedItem {
    dest: PathBuf,
    backup: Option<PathBuf>,
    draft: PathBuf,
    retired: Option<PathBuf>,
    dest_placed: bool,
}

pub(super) fn validate_dest_path(workspace: &Workspace, dest: &Path) -> Result<()> {
    let root = workspace.root.as_std_path();
    if !dest.starts_with(root) {
        bail!("cannot promote outside workspace root `{}`", root.display());
    }
    let rel = dest
        .strip_prefix(root)
        .context("destination escapes workspace root")?;
    let mut cur = root.to_path_buf();
    for component in rel.components() {
        cur.push(component);
        match cur.symlink_metadata() {
            Ok(meta) if meta.file_type().is_symlink() => {
                bail!("cannot promote through symlink `{}`", cur.display());
            }
            Ok(meta) if cur != dest && !meta.is_dir() => {
                bail!("cannot promote through non-directory `{}`", cur.display());
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            Err(err) => return Err(err.into()),
        }
    }
    match dest.symlink_metadata() {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                bail!(
                    "cannot replace `{}` because it is not a real directory",
                    dest.display()
                );
            }
            if !is_real_workflow_dir(dest)? {
                bail!(
                    "cannot replace `{}` because it is not a workflow directory",
                    dest.display()
                );
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    Ok(())
}

fn is_real_workflow_dir(dir: &Path) -> Result<bool> {
    for required in ["manifest.yaml", "workflow.lua"] {
        let path = dir.join(required);
        match path.symlink_metadata() {
            Ok(meta) if !meta.file_type().is_symlink() && meta.is_file() => {}
            Ok(meta) if meta.file_type().is_symlink() => {
                bail!(
                    "cannot replace `{}` because `{required}` is a symlink",
                    dir.display()
                );
            }
            Ok(_) => return Ok(false),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(err.into()),
        }
    }
    Ok(true)
}

pub(super) fn copy_draft_snapshot(draft_root: &Path, snapshot_root: &Path) -> Result<()> {
    let meta = std::fs::symlink_metadata(draft_root)
        .with_context(|| format!("failed to inspect `{}`", draft_root.display()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        bail!("draft `{}` must be a real directory", draft_root.display());
    }
    std::fs::create_dir_all(snapshot_root)
        .with_context(|| format!("failed to create `{}`", snapshot_root.display()))?;
    copy_draft_tree(draft_root, snapshot_root, Path::new(""))
}

fn copy_draft_tree(src_root: &Path, dst_root: &Path, rel: &Path) -> Result<()> {
    let cur = src_root.join(rel);
    for entry in
        std::fs::read_dir(&cur).with_context(|| format!("failed to read `{}`", cur.display()))?
    {
        let entry = entry?;
        let child_rel = rel.join(entry.file_name());
        let src = entry.path();
        let meta = std::fs::symlink_metadata(&src)
            .with_context(|| format!("failed to inspect `{}`", src.display()))?;
        if meta.file_type().is_symlink() {
            bail!("draft path `{}` must not be a symlink", child_rel.display());
        }
        if meta.is_dir() {
            if child_rel.components().count() != 1
                || !matches!(
                    child_rel.file_name().and_then(|n| n.to_str()),
                    Some("prompts" | "tests")
                )
            {
                bail!("draft directory `{}` is not allowed", child_rel.display());
            }
            copy_draft_tree(src_root, dst_root, &child_rel)?;
            continue;
        }
        if !meta.is_file() {
            bail!(
                "draft path `{}` must be a regular file",
                child_rel.display()
            );
        }
        if !Workspace::is_draft_file_rel(&child_rel) {
            bail!(
                "draft path `{}` is not an allowed draft file",
                child_rel.display()
            );
        }
        let dst = dst_root.join(&child_rel);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&src, &dst).with_context(|| format!("failed to copy `{}`", src.display()))?;
    }
    Ok(())
}

pub(super) fn stage_replacement(
    workspace: &Workspace,
    item: &Draft,
    checked_dir: &Path,
    staged_dir: &Path,
) -> Result<()> {
    copy_draft_snapshot(checked_dir, staged_dir)?;
    match item.dest.symlink_metadata() {
        Ok(_) => {
            validate_dest_path(workspace, &item.dest)?;
            copy_preserved_dest_entries(&item.dest, staged_dir, Path::new(""))?;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    Ok(())
}

fn copy_preserved_dest_entries(dest_root: &Path, staged_root: &Path, rel: &Path) -> Result<()> {
    let cur = dest_root.join(rel);
    for entry in
        std::fs::read_dir(&cur).with_context(|| format!("failed to read `{}`", cur.display()))?
    {
        let entry = entry?;
        let child_rel = rel.join(entry.file_name());
        let src = entry.path();
        let meta = std::fs::symlink_metadata(&src)
            .with_context(|| format!("failed to inspect `{}`", src.display()))?;
        if meta.file_type().is_symlink() {
            bail!(
                "cannot promote over `{}` containing symlink `{}`",
                dest_root.display(),
                child_rel.display()
            );
        }
        if meta.is_dir() {
            let is_draft_dir = child_rel.components().count() == 1
                && matches!(
                    child_rel.file_name().and_then(|n| n.to_str()),
                    Some("prompts" | "tests")
                );
            if !is_draft_dir {
                std::fs::create_dir_all(staged_root.join(&child_rel))?;
            }
            copy_preserved_dest_entries(dest_root, staged_root, &child_rel)?;
            continue;
        }
        if !meta.is_file() {
            bail!(
                "cannot promote over `{}` containing special file `{}`",
                dest_root.display(),
                child_rel.display()
            );
        }
        if Workspace::is_draft_file_rel(&child_rel) {
            continue;
        }
        let dst = staged_root.join(&child_rel);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&src, &dst)
            .with_context(|| format!("failed to preserve `{}`", src.display()))?;
    }
    Ok(())
}

pub(super) fn commit_promotion_txn(
    workspace: &Workspace,
    txn_dir: tempfile::TempDir,
    ready: &[Draft],
    staged_dirs: &[PathBuf],
    toml_plan: Option<(Vec<String>, String)>,
    report: bool,
) -> Result<()> {
    if staged_dirs.len() != ready.len() {
        bail!("staged replacement count mismatch");
    }

    let toml_path = workspace.toml_path();
    let original_toml = match std::fs::symlink_metadata(&toml_path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            bail!(
                "cannot update `{}` because it is not a regular file",
                toml_path.display()
            );
        }
        Ok(_) => Some(
            std::fs::read(&toml_path)
                .with_context(|| format!("failed to read `{}`", toml_path.display()))?,
        ),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(err.into()),
    };

    let backup_root = txn_dir.path().join("backup");
    let retired_root = txn_dir.path().join("retired");
    let failed_root = txn_dir.path().join("failed");
    std::fs::create_dir_all(&backup_root)?;
    std::fs::create_dir_all(&retired_root)?;
    std::fs::create_dir_all(&failed_root)?;

    let mut applied: Vec<AppliedItem> = Vec::with_capacity(ready.len());
    let mut toml_written = false;

    let commit_result: Result<()> = (|| {
        for (idx, (item, staged)) in ready.iter().zip(staged_dirs.iter()).enumerate() {
            validate_dest_path(workspace, &item.dest)?;
            if let Some(parent) = item.dest.parent() {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!("failed to create parent directory `{}`", parent.display())
                })?;
            }
            let dest_existed = match item.dest.symlink_metadata() {
                Ok(_) => true,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
                Err(err) => return Err(err.into()),
            };
            let backup = if dest_existed {
                let target = backup_root.join(idx.to_string());
                std::fs::rename(&item.dest, &target).with_context(|| {
                    format!("failed to stage replacement of `{}`", item.dest_rel)
                })?;
                Some(target)
            } else {
                None
            };
            applied.push(AppliedItem {
                dest: item.dest.clone(),
                backup,
                draft: item.draft.clone(),
                retired: None,
                dest_placed: false,
            });
            std::fs::rename(staged, &item.dest).with_context(|| {
                format!(
                    "failed to move `_drafts/{}` to `{}`",
                    item.name, item.dest_rel
                )
            })?;
            if let Some(last) = applied.last_mut() {
                last.dest_placed = true;
            }

            let retired = retired_root.join(idx.to_string());
            std::fs::rename(&item.draft, &retired)
                .with_context(|| format!("failed to retire `_drafts/{}`", item.name))?;
            if let Some(last) = applied.last_mut() {
                last.retired = Some(retired);
            }
        }

        if let Some((_, updated_toml)) = &toml_plan {
            let toml_tmp = txn_dir.path().join("lazyhand.toml.new");
            std::fs::write(&toml_tmp, updated_toml)
                .with_context(|| format!("failed to write `{}`", toml_tmp.display()))?;
            std::fs::rename(&toml_tmp, &toml_path)
                .with_context(|| format!("failed to update `{}`", toml_path.display()))?;
            toml_written = true;
        }

        Ok(())
    })();

    if let Err(err) = commit_result {
        let mut rollback_errors = Vec::new();

        if toml_written {
            let restore_toml = match &original_toml {
                Some(bytes) => {
                    let restore_tmp = txn_dir.path().join("lazyhand.toml.restore");
                    std::fs::write(&restore_tmp, bytes)
                        .and_then(|()| std::fs::rename(&restore_tmp, &toml_path))
                }
                None => match std::fs::remove_file(&toml_path) {
                    Ok(()) => Ok(()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    Err(e) => Err(e),
                },
            };
            if let Err(e) = restore_toml {
                rollback_errors.push(format!("failed to restore `{}`: {e}", toml_path.display()));
            }
        }

        for (idx, entry) in applied.into_iter().enumerate().rev() {
            if let Some(retired) = entry.retired
                && let Err(e) = std::fs::rename(&retired, &entry.draft)
            {
                rollback_errors.push(format!(
                    "failed to restore `{}` from `{}`: {e}",
                    entry.draft.display(),
                    retired.display()
                ));
            }
            if entry.dest_placed {
                let parked = failed_root.join(idx.to_string());
                if let Err(e) = std::fs::rename(&entry.dest, &parked) {
                    rollback_errors.push(format!(
                        "failed to remove partial `{}`: {e}",
                        entry.dest.display()
                    ));
                    continue;
                }
            }
            if let Some(backup) = entry.backup
                && let Err(e) = std::fs::rename(&backup, &entry.dest)
            {
                rollback_errors.push(format!(
                    "failed to restore `{}` from `{}`: {e}",
                    entry.dest.display(),
                    backup.display()
                ));
            }
        }

        if rollback_errors.is_empty() {
            drop(txn_dir);
            return Err(err).context("promotion failed; rolled back all changes");
        }
        let preserved = txn_dir.keep();
        bail!(
            "promotion failed ({err}); rollback incomplete ({}); backups preserved at `{}`",
            rollback_errors.join("; "),
            preserved.display()
        );
    }

    if report {
        if let Some((added, _)) = &toml_plan {
            for rel in added {
                println!("added `{rel}` to lazyhand.toml");
            }
        }
        for item in ready {
            println!("promoted `_drafts/{}` -> `{}`", item.name, item.dest_rel);
        }
    }
    drop(txn_dir);
    Ok(())
}
