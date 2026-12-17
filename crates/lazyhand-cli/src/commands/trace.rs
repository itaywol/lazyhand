use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Result, bail};
use clap::Args;
use lazyhand_format::Workspace;
use lazyhand_telemetry::{TraceRecorder, format_trace_summary_line, format_trace_tree};

use crate::trace_io::default_last_trace_path;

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
    if target == "last" {
        return Ok(default_last_trace_path());
    }
    let path = PathBuf::from(target);
    if path.exists() {
        return Ok(path);
    }
    if let Ok(cwd) = std::env::current_dir()
        && let Some(workspace) = Workspace::discover(&cwd)
    {
        let candidate = workspace.run_trace_path(target);
        if candidate.exists() {
            return Ok(candidate);
        }
    }
    bail!("trace `{target}` does not exist (looked for a file and runs/{target}.jsonl)")
}
