use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};

pub(super) fn editor_command() -> Result<Vec<String>> {
    let editor = ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok())
        .find(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "vi".into());
    let parts = shlex::split(&editor).context("invalid $VISUAL/$EDITOR")?;
    ensure!(!parts.is_empty(), "empty editor");
    Ok(parts)
}

pub(super) fn edit_path(path: &Path) -> Result<()> {
    let parts = editor_command()?;
    let status = Command::new(&parts[0])
        .args(&parts[1..])
        .arg(path)
        .status()
        .with_context(|| format!("cannot start {}", parts.join(" ")))?;
    if !status.success() {
        bail!("editor exited with {status}");
    }
    Ok(())
}

pub(super) fn edit_text(initial: &str, suffix: &str) -> Result<String> {
    let dir = tempfile_dir()?;
    let path = dir.join(format!("lazyhand-edit{suffix}"));
    std::fs::write(&path, initial)?;
    match edit_path(&path) {
        Ok(()) => std::fs::read_to_string(&path).context("failed to reload edited file"),
        Err(err) => {
            let _ = std::fs::remove_file(&path);
            Err(err)
        }
    }
}

fn tempfile_dir() -> Result<PathBuf> {
    let dir = std::env::temp_dir().join("lazyhand-editor");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}
