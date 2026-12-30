use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Canonicalize `path`, following symlinks. Missing paths keep their original spelling.
pub fn normalize_path(path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// True when both paths resolve to the same filesystem location.
pub fn same_path(left: impl AsRef<Path>, right: impl AsRef<Path>) -> bool {
    resolved_path(left) == resolved_path(right)
}

/// Canonical identity of `path`, including when the leaf does not exist yet.
///
/// Existing prefixes are canonicalized so OS aliases such as `/var` and `/private/var`
/// compare equal. Missing tails are reattached to the nearest existing ancestor.
pub fn resolved_path(path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    if let Ok(canon) = dunce::canonicalize(path) {
        return canon;
    }
    let mut tail: Vec<OsString> = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        if let Ok(canon) = dunce::canonicalize(&current) {
            let mut resolved = canon;
            for name in tail.iter().rev() {
                resolved.push(name);
            }
            return resolved;
        }
        match current.file_name() {
            Some(name) => {
                tail.push(name.to_os_string());
                if !current.pop() {
                    break;
                }
            }
            None => break,
        }
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symlink_aliases_resolve_to_the_same_location() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let alias = tmp.path().join("alias");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(&real, &alias).unwrap();

        assert!(same_path(&real, &alias));
        assert_eq!(
            resolved_path(alias.join("missing")),
            normalize_path(&real).join("missing")
        );
        assert!(!same_path(&real, tmp.path().join("other")));
    }
}
