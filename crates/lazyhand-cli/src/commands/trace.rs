use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Result, bail};
use clap::Args;
use lazyhand_format::Workspace;
use lazyhand_telemetry::{TraceRecorder, format_trace_summary_line, format_trace_tree};

use crate::trace_io::{resolve_last_trace_path_with_state_dir, resolve_trace_id_with_state_dir};

#[derive(Args)]
pub(crate) struct TraceArgs {
    /// Path to a JSONL trace, a run id under `runs/`, or `last`.
    pub(crate) target: String,

    /// Print one line: elapsed time, model turns, tool steps, tokens, and cost when the provider reported it.
    #[arg(long)]
    pub(crate) summary: bool,
}

pub(crate) fn execute(args: TraceArgs) -> Result<ExitCode> {
    let path = resolve_trace_path(&args.target)?;
    if !path.exists() {
        bail!("trace file `{}` does not exist", path.display());
    }
    let spans = TraceRecorder::read_jsonl(&path)?;
    if args.summary {
        let trace_id = spans
            .first()
            .map(|span| span.trace_id.as_str())
            .unwrap_or("unknown");
        println!("trace {trace_id} · {}", format_trace_summary_line(&spans));
    } else {
        print!("{}", format_trace_tree(&spans));
    }
    Ok(ExitCode::SUCCESS)
}

fn resolve_trace_path(target: &str) -> Result<PathBuf> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let state = lazyhand_secrets::state_dir();
    resolve_trace_path_in(state.as_deref(), &cwd, target)
}

fn resolve_trace_path_in(state_dir: Option<&Path>, cwd: &Path, target: &str) -> Result<PathBuf> {
    if target == "last" {
        return Ok(resolve_last_trace_path_with_state_dir(state_dir, cwd));
    }
    let path = PathBuf::from(target);
    if path.exists() {
        return Ok(path);
    }
    if let Some(found) = resolve_trace_id_with_state_dir(state_dir, cwd, target)? {
        return Ok(found);
    }
    if let Some(workspace) = Workspace::discover(cwd) {
        let candidate = workspace.run_trace_path(target);
        if candidate.exists() {
            return Ok(candidate);
        }
    }
    bail!(
        "trace `{target}` does not exist (looked for a file, private history, and runs/{target}.jsonl)"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_trace_path_supports_project_scoped_last_and_legacy_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path().join("state");
        let proj = tmp.path().join("proj");
        std::fs::create_dir_all(&proj).unwrap();

        let legacy = proj.join(".lazyhand/last-trace.jsonl");
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(&legacy, "").unwrap();
        assert_eq!(
            resolve_trace_path_in(Some(&state), &proj, "last").unwrap(),
            legacy
        );

        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(ws.join("runs")).unwrap();
        std::fs::write(ws.join("lazyhand.toml"), "[workspace]\n").unwrap();
        let ws_run = ws.join("runs/legacy-run.jsonl");
        std::fs::write(&ws_run, "").unwrap();
        assert_eq!(
            resolve_trace_path_in(Some(&state), &ws, "legacy-run").unwrap(),
            ws_run
        );
    }
}
