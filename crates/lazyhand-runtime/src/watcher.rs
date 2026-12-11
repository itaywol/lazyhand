use std::path::{Path, PathBuf};
use std::time::Duration;

use notify::RecursiveMode;
use notify_debouncer_mini::{new_debouncer, DebounceEventResult, DebouncedEventBatch, Debouncer};
use tokio::sync::mpsc;

pub const DEFAULT_DEBOUNCE_MS: u64 = 200;

/// Pure filter deciding whether a filesystem change should trigger `check --watch` or `run --hot`.
/// Watches:
/// - `manifest.yaml`, `harness.lua`, every `.lua` file inside harness folder
/// - everything under `prompts/` and `tests/`
/// - extra config files (`~/.config/lazyhand/lazyhand.toml`, `./lazyhand.toml`)
/// Ignores:
/// - `./work`, `.lazyhand`, `target`, `.git`, `fixtures` build outputs, recorded traces, swap files.
pub fn is_watched_path(
    harness_root: &Path,
    extra_configs: &[PathBuf],
    changed: &Path,
) -> bool {
    let canon_root = dunce::canonicalize(harness_root)
        .unwrap_or_else(|_| harness_root.to_path_buf());
    let norm_changed = dunce::canonicalize(changed).unwrap_or_else(|_| changed.to_path_buf());

    // Check extra config files first
    for cfg in extra_configs {
        let norm_cfg = dunce::canonicalize(cfg).unwrap_or_else(|_| cfg.clone());
        if norm_changed == norm_cfg {
            return true;
        }
    }

    let Ok(rel) = norm_changed.strip_prefix(&canon_root) else {
        return false;
    };

    // Ignore swap/temp files and trace files
    if let Some(fname) = rel.file_name().and_then(|s| s.to_str()) {
        if fname.ends_with(".swp")
            || fname.ends_with(".swo")
            || fname.ends_with('~')
            || fname.starts_with(".#")
            || fname.ends_with(".tmp")
            || fname.ends_with(".trace.jsonl")
            || fname.ends_with(".jsonl")
        {
            return false;
        }
    }

    // Ignore generated/harness side-effect directories
    for comp in rel.components() {
        if let Some(s) = comp.as_os_str().to_str() {
            if matches!(s, "work" | ".lazyhand" | "target" | ".git" | "node_modules") {
                return false;
            }
        }
    }

    let first = rel
        .components()
        .next()
        .and_then(|c| c.as_os_str().to_str())
        .unwrap_or("");

    if first == "manifest.yaml" || first == "harness.lua" {
        return true;
    }
    if first == "prompts" || first == "tests" {
        return true;
    }
    if rel.extension().and_then(|e| e.to_str()) == Some("lua") {
        return true;
    }

    false
}

pub struct WatcherHandle {
    _debouncer: Debouncer<notify::RecommendedWatcher>,
}

/// Start a debounced filesystem watcher for `harness_root` and optional config files.
/// Emits changed watched file paths on the returned channel.
pub fn start_debounced_watcher(
    harness_root: PathBuf,
    extra_configs: Vec<PathBuf>,
    debounce_ms: u64,
) -> Result<(WatcherHandle, mpsc::UnboundedReceiver<PathBuf>), String> {
    let (tx, rx) = mpsc::unbounded_channel();
    let root_clone = harness_root.clone();
    let configs_clone = extra_configs.clone();

    let mut debouncer = new_debouncer(
        Duration::from_millis(debounce_ms),
        move |res: DebounceEventResult| match res {
            Ok(DebouncedEventBatch::Events(events)) => {
                for ev in events {
                    if is_watched_path(&root_clone, &configs_clone, &ev.path) {
                        let _ = tx.send(ev.path);
                        break; // one notification per debounced batch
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
        .watch(&harness_root, RecursiveMode::Recursive)
        .map_err(|e| format!("failed to watch {}: {e}", harness_root.display()))?;

    for cfg in &extra_configs {
        if let Some(parent) = cfg.parent() {
            if parent.exists() {
                let _ = debouncer
                    .watcher()
                    .watch(parent, RecursiveMode::NonRecursive);
            }
        }
    }

    Ok((
        WatcherHandle {
            _debouncer: debouncer,
        },
        rx,
    ))
}
