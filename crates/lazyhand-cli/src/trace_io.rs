use std::path::{Path, PathBuf};

use anyhow::Result;
use lazyhand_telemetry::SpanRecord;

pub(crate) fn default_last_trace_path() -> PathBuf {
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".lazyhand")
        .join("last-trace.jsonl")
}

pub(crate) fn write_spans_jsonl(path: &Path, spans: &[SpanRecord]) -> Result<()> {
    lazyhand_telemetry::write_spans_jsonl(path, spans)?;
    Ok(())
}
