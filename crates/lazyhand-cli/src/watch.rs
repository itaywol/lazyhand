use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use camino::Utf8Path;
use chrono::Local;
use lazyhand_format::WorkflowPackage;
use lazyhand_providers::UserConfig;
use lazyhand_runtime::{DEFAULT_DEBOUNCE_MS, RunResult, start_debounced_watcher};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::commands::check::{print_check_summary, run_check_once};

pub(crate) fn collect_config_paths(workflow_dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(user_cfg) = UserConfig::default_config_path() {
        out.push(user_cfg);
    }
    out.push(workflow_dir.join("lazyhand.toml"));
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

pub(crate) async fn run_check_watch(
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
    println!(
        "Watching `{}` for changes (Ctrl+C to stop)...",
        dir.display()
    );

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

/// Cancels any in-flight run when watched files change, re-validates, and starts a fresh run.
pub(crate) async fn run_hot_loop<F, Fut>(
    dir: PathBuf,
    no_clear: bool,
    shutdown: CancellationToken,
    mut change_rx: mpsc::UnboundedReceiver<PathBuf>,
    run_once: F,
    mut on_event: impl FnMut(&str),
) -> Result<()>
where
    F: Fn(WorkflowPackage, CancellationToken) -> Fut + Send + Sync + 'static,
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

        let summary = run_check_once(&dir);
        if !summary.is_ok() {
            print_check_summary(&dir, &summary, true);
            println!("Waiting for files to become valid...");
            tokio::select! {
                _ = shutdown.cancelled() => break,
                changed = change_rx.recv() => match changed {
                    Some(p) => {
                        trigger_label = Some(p.display().to_string());
                        continue;
                    }
                    None => break,
                }
            }
        }

        let utf8 = Utf8Path::from_path(&dir).context("workflow path is not UTF-8")?;
        let pkg = WorkflowPackage::load(utf8)?;

        let run_cancel = CancellationToken::new();
        let child_cancel = run_cancel.clone();
        let runner = Arc::clone(&run_once);

        let mut handle = tokio::spawn(async move { runner(pkg, child_cancel).await });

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
            res = &mut handle => match res {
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

        if let Some(p) = reload_triggered {
            trigger_label = Some(p.display().to_string());
            continue;
        }

        println!(
            "Watching `{}` for changes (Ctrl+C to stop)...",
            dir.display()
        );
        tokio::select! {
            _ = shutdown.cancelled() => break,
            changed = change_rx.recv() => match changed {
                Some(p) => trigger_label = Some(p.display().to_string()),
                None => break,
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
    use lazyhand_runtime::RunStatus;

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
            tmp.path().join("workflow.lua"),
            "function workflow.main() return { v = 1 } end\n",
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
                                error_detail: None,
                                recorded_grants: vec![],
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
                            error_detail: None,
                            recorded_grants: vec![],
                        })
                    }
                },
                |_| {},
            )
            .await
        });

        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(runs.load(Ordering::SeqCst), 1);

        tx.send(tmp.path().join("workflow.lua")).unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(cancelled_count.load(Ordering::SeqCst), 1);
        assert_eq!(runs.load(Ordering::SeqCst), 2);

        std::fs::write(tmp.path().join("workflow.lua"), "function broken(\n").unwrap();
        tx.send(tmp.path().join("workflow.lua")).unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(runs.load(Ordering::SeqCst), 2);

        std::fs::write(
            tmp.path().join("workflow.lua"),
            "function workflow.main() return { v = 3 } end\n",
        )
        .unwrap();
        tx.send(tmp.path().join("workflow.lua")).unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(runs.load(Ordering::SeqCst), 3);

        shutdown.cancel();
        let _ = task.await;
    }
}
