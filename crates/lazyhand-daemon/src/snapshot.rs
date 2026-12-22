use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

const SKIP_DIRS: &[&str] = &[
    "work",
    ".git",
    "target",
    "node_modules",
    "runs",
    ".lazyhand",
    "_drafts",
];

/// Copy workflow sources into `dest` and return a content hash of that snapshot.
/// Symbolic links are skipped so a link inside a root cannot pull in files from outside it.
pub fn snapshot_workflow(src: &Path, dest: &Path) -> Result<String, String> {
    if dest.exists() {
        fs::remove_dir_all(dest)
            .map_err(|err| format!("failed to clear snapshot {}: {err}", dest.display()))?;
    }
    copy_tree(src, dest)?;
    Ok(content_hash(dest))
}

pub fn content_hash(dir: &Path) -> String {
    let mut files = Vec::new();
    collect(dir, dir, &mut files);
    files.sort();
    let mut hasher = Sha256::new();
    for (rel, path) in files {
        hasher.update(rel.as_bytes());
        hasher.update([0]);
        if let Ok(bytes) = fs::read(&path) {
            hasher.update(&bytes);
            hasher.update((bytes.len() as u64).to_le_bytes());
        }
        hasher.update([0]);
    }
    hex_encode(&hasher.finalize())
}

fn copy_tree(src: &Path, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest)
        .map_err(|err| format!("failed to create {}: {err}", dest.display()))?;
    let entries =
        fs::read_dir(src).map_err(|err| format!("failed to read {}: {err}", src.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("failed to read {}: {err}", src.display()))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if SKIP_DIRS.contains(&name_str.as_ref()) {
            continue;
        }
        let from = entry.path();
        let to = dest.join(&name);
        let meta = match fs::symlink_metadata(&from) {
            Ok(meta) => meta,
            Err(err) => {
                return Err(format!("failed to stat {}: {err}", from.display()));
            }
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            copy_tree(&from, &to)?;
        } else if meta.is_file() {
            fs::copy(&from, &to).map_err(|err| {
                format!(
                    "failed to copy {} to {}: {err}",
                    from.display(),
                    to.display()
                )
            })?;
        }
    }
    Ok(())
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if SKIP_DIRS.contains(&name_str.as_ref()) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect(root, &path, out);
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xf) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_skips_symlinks_that_point_outside_the_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("workflow");
        let outside = tmp.path().join("outside.txt");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("workflow.lua"), "ok").unwrap();
        std::fs::write(&outside, "secret-from-outside").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("leak.txt")).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&outside, root.join("leak.txt")).unwrap();
        let dest = tmp.path().join("snap");
        snapshot_workflow(&root, &dest).unwrap();
        assert!(dest.join("workflow.lua").is_file());
        assert!(!dest.join("leak.txt").exists());
        let hashed = content_hash(&dest);
        assert!(!hashed.is_empty());
        let leaked = std::fs::read_to_string(dest.join("leak.txt")).unwrap_or_default();
        assert!(!leaked.contains("secret-from-outside"));
    }
}
