use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Result, bail};
use clap::Args;
use lazyhand_telemetry::{TraceRecorder, format_trace_tree};

use crate::trace_io::default_last_trace_path;

#[derive(Args)]
pub(crate) struct TraceArgs {
    /// Path to a JSONL trace file, or `last` to view the most recent trace.
    pub(crate) target: String,
}

pub(crate) fn execute(args: TraceArgs) -> Result<ExitCode> {
    let path = if args.target == "last" {
        default_last_trace_path()
    } else {
        PathBuf::from(&args.target)
    };
    if !path.exists() {
        bail!("trace file `{}` does not exist", path.display());
    }
    let spans = TraceRecorder::read_jsonl(&path)?;
    print!("{}", format_trace_tree(&spans));
    Ok(ExitCode::SUCCESS)
}
