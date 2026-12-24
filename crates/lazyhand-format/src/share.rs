use std::path::{Path, PathBuf};

pub const SHARE_DIR_ENV: &str = "LAZYHAND_SHARE_DIR";

/// Resolve packaged or user-installed shared assets.
///
/// Order: `$LAZYHAND_SHARE_DIR`, `<current_exe>/../share/lazyhand`, then
/// `$XDG_DATA_HOME/lazyhand`.
pub fn resolve_share_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var(SHARE_DIR_ENV) {
        let dir = dir.trim();
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let packaged = parent.join("..").join("share").join("lazyhand");
        if packaged.is_dir() {
            return packaged.canonicalize().ok().or(Some(packaged));
        }
    }
    user_share_dir().filter(|dir| dir.is_dir())
}

pub fn user_share_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("XDG_DATA_HOME") {
        let dir = dir.trim();
        if !dir.is_empty() {
            return Some(PathBuf::from(dir).join("lazyhand"));
        }
    }
    dirs_data_home().map(|dir| dir.join("lazyhand"))
}

fn dirs_data_home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local").join("share"))
}

pub fn share_schema_path(name: &str) -> Option<PathBuf> {
    resolve_share_dir().map(|dir| dir.join("schemas").join(name))
}

pub fn share_lua_path(name: &str) -> Option<PathBuf> {
    resolve_share_dir().map(|dir| dir.join("lua").join(name))
}

pub fn schema_header_path(name: &str) -> Option<String> {
    share_schema_path(name).map(|path| path.display().to_string())
}

pub fn write_share_assets(dir: &Path, files: &[(&str, &str)]) -> Result<Vec<PathBuf>, String> {
    let mut written = Vec::new();
    for (rel, content) in files {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        std::fs::write(&path, content)
            .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
        written.push(path);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_dir_prefers_explicit_env() {
        let tmp = tempfile::tempdir().unwrap();
        unsafe {
            std::env::set_var(SHARE_DIR_ENV, tmp.path());
        }
        assert_eq!(resolve_share_dir().as_deref(), Some(tmp.path()));
        unsafe {
            std::env::remove_var(SHARE_DIR_ENV);
        }
    }

    #[test]
    fn schema_header_is_absent_without_share_dir() {
        unsafe {
            std::env::remove_var(SHARE_DIR_ENV);
        }
        if resolve_share_dir().is_none() {
            assert!(schema_header_path("lazyhand.toml.schema.json").is_none());
        }
    }
}
