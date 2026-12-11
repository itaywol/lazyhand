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
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let mut buf = String::new();
    for s in spans {
        buf.push_str(&serde_json::to_string(s)?);
        buf.push('\n');
    }
    std::fs::write(path, buf)?;
    Ok(())
}
