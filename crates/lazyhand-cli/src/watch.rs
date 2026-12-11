use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use camino::Utf8Path;
use chrono::Local;
use lazyhand_format::{Diagnostic, DiagnosticLevel, HarnessPackage};
use lazyhand_providers::UserConfig;
use lazyhand_runtime::{
    check_package, start_debounced_watcher, RunResult, DEFAULT_DEBOUNCE_MS,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct CheckSummary {
    pub errors: usize,
    pub warnings: usize,
    pub diagnostics: Vec<Diagnostic>,
    pub load_error: Option<String>,
}

impl CheckSummary {
    pub fn is_ok(&self) -> bool {
        self.load_error.is_none() && self.errors == 0
    }
}

pub fn run_check_once(dir: &Path) -> CheckSummary {
    let utf8 = match Utf8Path::from_path(dir) {
        Some(p) => p,
        None => {
            return CheckSummary {
                errors: 1,
                warnings: 0,
                diagnostics: vec![],
                load_error: Some(format!("path `{}` is not valid UTF-8", dir.display())),
            };
        }
    };

    match HarnessPackage::load(utf8) {
        Err(e) => CheckSummary {
            errors: 1,
            warnings: 0,
            diagnostics: vec![],
            load_error: Some(e.to_string()),
        },
        Ok(pkg) => {
            let diags = check_package(&pkg);
            let errors = diags
                .iter()
                .filter(|d| d.level == DiagnosticLevel::Error)
                .count();
            let warnings = diags
                .iter()
                .filter(|d| d.level == DiagnosticLevel::Warning)
                .count();
            CheckSummary {
                errors,
                warnings,
                diagnostics: diags,
                load_error: None,
            }
        }
    }
}

pub fn print_check_summary(dir: &Path, summary: &CheckSummary, show_time: bool) {
    if let Some(err) = &summary.load_error {
        eprintln!("error: {err}");
    }
    for d in &summary.diagnostics {
        eprintln!("{d}");
    }

    let time_prefix = if show_time {
        format!("[{}] ", Local::now().format("%H:%M:%S"))
    } else {
        String::new()
    };

    if summary.is_ok() {
        println!(
            "{time_prefix}check `{}`: OK (0 errors, {} warnings)",
            dir.display(),
            summary.warnings
        );
    } else {
        println!(
            "{time_prefix}check `{}`: FAILED ({} errors, {} warnings)",
            dir.display(),
            summary.errors,
            summary.warnings
        );
    }
}

pub fn collect_config_paths(harness_dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(user_cfg) = UserConfig::default_config_path() {
        out.push(user_cfg);
    }
    out.push(harness_dir.join("lazyhand.toml"));
    if let Ok(cwd) = std::env::current_dir() {
        let cwd_cfg = cwd.join("lazyhand.toml");
        if !out.contains(&cwd_cfg) {
            out.push(cwd_cfg);
        }
    }
    out
}

fn maybe_clear_terminal(no_clear: bool) {
    if !no_clear && std::io::stdout().is_terminal() {
        print!("\x1B[2J\x1B[1;1H");
    }
}

/// `lazyhand check <dir> --watch`: re-runs static validation on every watched file change
/// without ever executing the harness. Stops on `shutdown` token (Ctrl+C).
pub async fn run_check_watch(
    dir: PathBuf,
    no_clear: bool,
    shutdown: CancellationToken,
) -> Result<()> {
    let extra_configs = collect_config_paths(&dir);
    let (_handle, mut rx) =
        start_debounced_watcher(dir.clone(), extra_configs, DEFAULT_DEBOUNCE_MS)
            .map_err(|e| anyhow::anyhow!(e))?;

    maybe_clear_terminal(no_clear);
    let initial = run_check_once(&dir);
    print_check_summary(&dir, &initial, true);
    println!("Watching `{}` for changes (Ctrl+C to stop)...", dir.display());

    loop {
        tokio::select! {
            _ = shutdown.cancelled() => {
                println!("Stopped watching.");
                break;
            }
            changed = rx.recv() => {
                let Some(path) = changed else { break; };
                maybe_clear_terminal(no_clear);
                println!("Change detected: {}", path.display());
                let summary = run_check_once(&dir);
                print_check_summary(&dir, &summary, true);
            }
        }
    }
    Ok(())
}

/// Generic hot-reload runner used by `lazyhand run <dir> --hot`.
/// Cancels the in-flight run (waiting for it and any child processes to exit),
/// reloads and re-checks the package from disk, and starts a new run.
pub async fn run_hot_loop<F, Fut>(
    dir: PathBuf,
    no_clear: bool,
    shutdown: CancellationToken,
    mut change_rx: mpsc::UnboundedReceiver<PathBuf>,
    run_once: F,
    mut on_event: impl FnMut(&str),
) -> Result<()>
where
    F: Fn(HarnessPackage, CancellationToken) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<RunResult>> + Send + 'static,
{
    let run_once = Arc::new(run_once);
    let mut trigger_label: Option<String> = None;

    loop {
        if shutdown.is_cancelled() {
            break;
        }

        maybe_clear_terminal(no_clear);
        if let Some(trig) = trigger_label.take() {
            let msg = format!(
                "[{}] Reloading due to change in `{trig}`",
                Local::now().format("%H:%M:%S")
            );
            println!("{msg}");
            on_event(&msg);
        }

        // Reload and statically check before running
        let summary = run_check_once(&dir);
        if !summary.is_ok() {
            print_check_summary(&dir, &summary, true);
            println!("Waiting for files to become valid...");
            tokio::select! {
                _ = shutdown.cancelled() => break,
                changed = change_rx.recv() => {
                    match changed {
                        Some(p) => {
                            trigger_label = Some(p.display().to_string());
                            continue;
                        }
                        None => break,
                    }
                }
            }
        }

        let utf8 = Utf8Path::from_path(&dir).context("harness path is not UTF-8")?;
        let pkg = HarnessPackage::load(utf8)?;

        let run_cancel = CancellationToken::new();
        let child_cancel = run_cancel.clone();
        let runner = Arc::clone(&run_once);

        let mut handle = tokio::spawn(async move { runner(pkg, child_cancel).await });

        // Wait for either: run finishes, file changes, or Ctrl+C shutdown
        let mut reload_triggered: Option<PathBuf> = None;
        tokio::select! {
            _ = shutdown.cancelled() => {
                run_cancel.cancel();
                let _ = handle.await;
                break;
            }
            changed = change_rx.recv() => {
                if let Some(p) = changed {
                    println!(
                        "[{}] File changed (`{}`), cancelling current run...",
                        Local::now().format("%H:%M:%S"),
                        p.display()
                    );
                    run_cancel.cancel();
                    let _ = handle.await;
                    reload_triggered = Some(p);
                } else {
                    run_cancel.cancel();
                    let _ = handle.await;
                    break;
                }
            }
            res = &mut handle => {
                match res {
                    Ok(Ok(run_res)) => {
                        let msg = format!(
                            "[{}] Run finished (status={:?}, trace_id={})",
                            Local::now().format("%H:%M:%S"),
                            run_res.status,
                            run_res.trace_id
                        );
                        on_event(&msg);
                    }
                    Ok(Err(e)) => {
                        eprintln!("[{}] Run error: {e}", Local::now().format("%H:%M:%S"));
                        on_event(&format!("error: {e}"));
                    }
                    Err(e) => {
                        eprintln!("Run task panicked: {e}");
                    }
                }
            }
        }

        if let Some(p) = reload_triggered {
            trigger_label = Some(p.display().to_string());
            continue;
        }

        // Run finished; now wait for next file change or Ctrl+C
        println!("Watching `{}` for changes (Ctrl+C to stop)...", dir.display());
        tokio::select! {
            _ = shutdown.cancelled() => break,
            changed = change_rx.recv() => {
                match changed {
                    Some(p) => trigger_label = Some(p.display().to_string()),
                    None => break,
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use lazyhand_format::EffectiveConfig;
    use lazyhand_runtime::{RunStatus, DEFAULT_DEBOUNCE_MS};

    use super::*;

    #[tokio::test]
    async fn hot_loop_cancels_in_flight_run_and_reloads_with_new_trace_id() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("manifest.yaml"),
            "schema: lazyhand/1\nname: hot-demo\nversion: 0.1.0\n",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("harness.lua"),
            "function harness.main() return { v = 1 } end\n",
        )
        .unwrap();

        let (tx, rx) = mpsc::unbounded_channel();
        let shutdown = CancellationToken::new();
        let runs = Arc::new(AtomicUsize::new(0));
        let cancelled_count = Arc::new(AtomicUsize::new(0));

        let runs_c = Arc::clone(&runs);
        let cancelled_c = Arc::clone(&cancelled_count);
        let shutdown_c = shutdown.clone();
        let dir = tmp.path().to_path_buf();

        let task = tokio::spawn(async move {
            run_hot_loop(
                dir,
                true,
                shutdown_c,
                rx,
                move |pkg, cancel| {
                    let n = runs_c.fetch_add(1, Ordering::SeqCst) + 1;
                    let cancelled_c = Arc::clone(&cancelled_c);
                    async move {
                        if n == 1 {
                            // First run waits until cancelled by file change!
                            cancel.cancelled().await;
                            cancelled_c.fetch_add(1, Ordering::SeqCst);
                            return Ok(RunResult {
                                run_id: "r1".into(),
                                trace_id: "trace-1".into(),
                                status: RunStatus::Cancelled,
                                outputs: serde_json::Value::Null,
                                checks: vec![],
                                effective: EffectiveConfig::from_manifest(&pkg.manifest),
                                spans: vec![],
                                error: Some("cancelled".into()),
                            });
                        }
                        Ok(RunResult {
                            run_id: format!("r{n}"),
                            trace_id: format!("trace-{n}"),
                            status: RunStatus::Ok,
                            outputs: serde_json::json!({ "v": n }),
                            checks: vec![],
                            effective: EffectiveConfig::from_manifest(&pkg.manifest),
                            spans: vec![],
                            error: None,
                        })
                    }
                },
                |_| {},
            )
            .await
        });

        // Wait until first run starts
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(runs.load(Ordering::SeqCst), 1);

        // Trigger file change -> cancels run 1, reloads, starts run 2
        tx.send(tmp.path().join("harness.lua")).unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(cancelled_count.load(Ordering::SeqCst), 1);
        assert_eq!(runs.load(Ordering::SeqCst), 2);

        // Break harness.lua syntax -> check fails -> does NOT start run 3
        std::fs::write(tmp.path().join("harness.lua"), "function broken(\n").unwrap();
        tx.send(tmp.path().join("harness.lua")).unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(runs.load(Ordering::SeqCst), 2);

        // Fix harness.lua -> check succeeds -> starts run 3
        std::fs::write(
            tmp.path().join("harness.lua"),
            "function harness.main() return { v = 3 } end\n",
        )
        .unwrap();
        tx.send(tmp.path().join("harness.lua")).unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(runs.load(Ordering::SeqCst), 3);

        shutdown.cancel();
        let _ = task.await;
        let _ = DEFAULT_DEBOUNCE_MS;
    }
}
