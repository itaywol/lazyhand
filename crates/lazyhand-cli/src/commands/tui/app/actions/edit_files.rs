use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use lazyhand_format::{is_builtin_module, scan_require_calls};

pub(super) fn collect(root: &Path) -> Result<Vec<(String, PathBuf)>> {
    let canon_root = canonical_root(root)?;
    let mut files = Vec::new();
    let mut seen = HashSet::new();

    for core in ["workflow.lua", "manifest.yaml"] {
        if let Some((path, canon)) = safe_file(root, &canon_root, Path::new(core))
            && seen.insert(canon)
        {
            files.push((core.to_string(), path));
        }
    }

    for (label, path, canon) in collect_dir_files(root, &canon_root, "prompts", |name| {
        Path::new(name).extension().and_then(|e| e.to_str()) == Some("md")
    }) {
        if seen.insert(canon) {
            files.push((label, path));
        }
    }

    for (label, path, canon) in collect_lua_modules(root, &canon_root) {
        if seen.insert(canon) {
            files.push((label, path));
        }
    }

    for (label, path, canon) in collect_dir_files(root, &canon_root, "tests", |name| {
        name.ends_with(".test.lua")
    }) {
        if seen.insert(canon) {
            files.push((label, path));
        }
    }

    for (label, path, canon) in collect_dir_files(root, &canon_root, "overrides", |name| {
        Path::new(name).extension().and_then(|e| e.to_str()) == Some("yaml")
    }) {
        if seen.insert(canon) {
            files.push((label, path));
        }
    }

    ensure!(
        !files.is_empty(),
        "No safe editable files in {}",
        root.display()
    );
    Ok(files)
}

pub(super) fn validate(root: &Path, path: &Path) -> Result<PathBuf> {
    let canon_root = canonical_root(root)?;
    let Ok(rel) = path.strip_prefix(root) else {
        bail!("path escapes workflow directory");
    };
    let Some((checked, _)) = safe_file(root, &canon_root, rel) else {
        bail!("path is missing, hidden, a symlink, or outside the workflow directory");
    };
    Ok(checked)
}

fn canonical_root(root: &Path) -> Result<PathBuf> {
    let meta = fs::symlink_metadata(root)
        .with_context(|| format!("cannot inspect workflow directory `{}`", root.display()))?;
    ensure!(
        !meta.file_type().is_symlink() && meta.is_dir(),
        "workflow directory `{}` must be a real directory",
        root.display()
    );
    root.canonicalize()
        .with_context(|| format!("cannot resolve workflow directory `{}`", root.display()))
}

fn safe_file(root: &Path, canon_root: &Path, rel: &Path) -> Option<(PathBuf, PathBuf)> {
    let mut cur = root.to_path_buf();
    let mut count = 0usize;
    let mut last_is_file = false;
    for comp in rel.components() {
        let Component::Normal(name) = comp else {
            return None;
        };
        let name_str = name.to_str()?;
        if name_str.is_empty() || name_str.starts_with('.') {
            return None;
        }
        cur.push(name);
        let meta = fs::symlink_metadata(&cur).ok()?;
        if meta.file_type().is_symlink() {
            return None;
        }
        last_is_file = meta.is_file();
        count += 1;
    }
    if count == 0 || !last_is_file {
        return None;
    }
    let canon = cur.canonicalize().ok()?;
    if !canon.starts_with(canon_root) || canon == canon_root {
        return None;
    }
    Some((cur, canon))
}

fn collect_dir_files(
    root: &Path,
    canon_root: &Path,
    subdir: &str,
    predicate: impl Fn(&str) -> bool,
) -> Vec<(String, PathBuf, PathBuf)> {
    let dir = root.join(subdir);
    let Ok(meta) = fs::symlink_metadata(&dir) else {
        return Vec::new();
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with('.') || !predicate(name_str) {
            continue;
        }
        let rel = Path::new(subdir).join(name_str);
        if let Some((path, canon)) = safe_file(root, canon_root, &rel) {
            out.push((format!("{subdir}/{name_str}"), path, canon));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn collect_lua_modules(root: &Path, canon_root: &Path) -> Vec<(String, PathBuf, PathBuf)> {
    let Some((entry_path, entry_canon)) = safe_file(root, canon_root, Path::new("workflow.lua"))
    else {
        return Vec::new();
    };
    let Ok(entry_src) = fs::read_to_string(&entry_path) else {
        return Vec::new();
    };
    let mut visited = HashSet::from([entry_canon]);
    let mut stack = vec![entry_src];
    let mut modules = Vec::new();

    while let Some(src) = stack.pop() {
        for (req_name, _) in scan_require_calls(&src) {
            if is_builtin_module(&req_name)
                || req_name.is_empty()
                || req_name.starts_with('.')
                || req_name.ends_with('.')
                || req_name.contains('/')
                || req_name.contains('\\')
                || req_name.contains("..")
            {
                continue;
            }
            let rel_base = req_name.replace('.', "/");
            let candidates = [
                format!("{rel_base}.lua"),
                format!("{rel_base}/init.lua"),
                format!("lib/{rel_base}.lua"),
                format!("lib/{rel_base}/init.lua"),
            ];
            let Some(rel_str) = candidates
                .into_iter()
                .find(|cand| fs::symlink_metadata(root.join(cand)).is_ok())
            else {
                continue;
            };
            let Some((path, canon)) = safe_file(root, canon_root, Path::new(&rel_str)) else {
                continue;
            };
            if visited.insert(canon.clone()) {
                if let Ok(text) = fs::read_to_string(&path) {
                    stack.push(text);
                }
                modules.push((rel_str, path, canon));
            }
        }
    }

    modules.sort_by(|a, b| a.0.cmp(&b.0));
    modules
}
