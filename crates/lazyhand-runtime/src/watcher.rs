use std::path::{Path, PathBuf};
use std::time::Duration;

use notify::RecursiveMode;
use notify_debouncer_mini::{DebounceEventResult, DebouncedEventBatch, Debouncer, new_debouncer};
use tokio::sync::mpsc;

pub const DEFAULT_DEBOUNCE_MS: u64 = 200;

/// Returns `true` if a filesystem change should trigger `check --watch` or `run --hot`.
pub fn is_watched_path(workflow_root: &Path, extra_configs: &[PathBuf], changed: &Path) -> bool {
    let canon_root = canonicalize_lossy(workflow_root);
    let norm_changed = canonicalize_lossy(changed);

    for cfg in extra_configs {
        let norm_cfg = canonicalize_lossy(cfg);
        if norm_changed == norm_cfg {
            return true;
        }
    }

    let Ok(rel) = norm_changed.strip_prefix(&canon_root) else {
        return false;
    };

    if is_ignored_watch_path(rel) {
        return false;
    }

    let first = rel
        .components()
        .next()
        .and_then(|c| c.as_os_str().to_str())
        .unwrap_or("");

    if first == "manifest.yaml"
        || first == "workflow.lua"
        || first == "prompts"
        || first == "tests"
        || first == "overrides"
    {
        return true;
    }

    rel.extension().and_then(|e| e.to_str()) == Some("lua")
}

/// Editor swap files, traces, and generated directories that should not retrigger a watch.
pub fn is_ignored_watch_path(path: &Path) -> bool {
    if let Some(fname) = path.file_name().and_then(|s| s.to_str())
        && (fname.ends_with(".swp")
            || fname.ends_with(".swo")
            || fname.ends_with('~')
            || fname.starts_with(".#")
            || fname.ends_with(".tmp")
            || fname.ends_with(".trace.jsonl")
            || fname.ends_with(".jsonl"))
    {
        return true;
    }
    path.components().any(|comp| {
        matches!(
            comp.as_os_str().to_str(),
            Some("work" | ".lazyhand" | "target" | ".git" | "node_modules")
        )
    })
}

/// Canonicalizes the longest existing prefix, so deleted paths under a symlinked root still match it.
fn canonicalize_lossy(path: &Path) -> PathBuf {
    if let Ok(canon) = dunce::canonicalize(path) {
        return canon;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => canonicalize_lossy(parent).join(name),
        _ => path.to_path_buf(),
    }
}

pub struct WatcherHandle {
    _debouncer: Debouncer<notify::RecommendedWatcher>,
}

/// Start a debounced filesystem watcher for `workflow_root` and optional config files.
pub fn start_debounced_watcher(
    workflow_root: PathBuf,
    extra_configs: Vec<PathBuf>,
    debounce_ms: u64,
) -> Result<(WatcherHandle, mpsc::UnboundedReceiver<PathBuf>), String> {
    let (tx, rx) = mpsc::unbounded_channel();
    let root_clone = workflow_root.clone();
    let configs_clone = extra_configs.clone();

    let mut debouncer = new_debouncer(
        Duration::from_millis(debounce_ms),
        move |res: DebounceEventResult| match res {
            Ok(DebouncedEventBatch::Events(events)) => {
                for ev in events {
                    if is_watched_path(&root_clone, &configs_clone, &ev.path) {
                        let _ = tx.send(ev.path);
                        break;
                    }
                }
            }
            Ok(DebouncedEventBatch::Rescan) => {
                let _ = tx.send(root_clone.clone());
            }
            _ => {}
        },
    )
    .map_err(|e| format!("failed to initialize file watcher: {e}"))?;

    debouncer
        .watcher()
        .watch(&workflow_root, RecursiveMode::Recursive)
        .map_err(|e| format!("failed to watch {}: {e}", workflow_root.display()))?;

    for cfg in &extra_configs {
        if let Some(parent) = cfg.parent()
            && parent.exists()
        {
            let _ = debouncer
                .watcher()
                .watch(parent, RecursiveMode::NonRecursive);
        }
    }

    Ok((
        WatcherHandle {
            _debouncer: debouncer,
        },
        rx,
    ))
}
