mod format;
mod otel;
mod recorder;

use thiserror::Error;

pub use format::{emit_tty_progress, format_shell_args_display, format_trace_tree};
pub use otel::{OtelGuard, TraceTarget, init_otlp_tracer, init_stdout_otel_tracer};
pub use recorder::{
    ActiveSpan, SpanEvent, SpanRecord, SpanStatus, TraceRecorder, redact_json_value,
    write_spans_jsonl,
};

#[derive(Debug, Error)]
pub enum TelemetryError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("OpenTelemetry setup error: {0}")]
    Otel(String),
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use lazyhand_secrets::{Redactor, Secret};
    use serde_json::Value;

    use super::*;

    #[test]
    fn recorder_redacts_secrets_and_renders_tree() {
        let redactor = Redactor::new();
        redactor.register_secret(&Secret::new("my-api-secret"));
        let rec = TraceRecorder::new(redactor);

        let run_span = rec.start_span(
            "lazyhand.run",
            BTreeMap::from([
                ("harness.name".into(), Value::String("demo".into())),
                ("run.mode".into(), Value::String("normal".into())),
                ("strict_mode".into(), Value::Bool(true)),
            ]),
        );

        let mut cap = rec.start_span(
            "lazyhand.capability",
            BTreeMap::from([
                ("action.kind".into(), Value::String("http.request".into())),
                (
                    "target".into(),
                    Value::String("Bearer my-api-secret".into()),
                ),
                ("verdict".into(), Value::String("allow".into())),
            ]),
        );
        cap.set_attr("note", Value::String("leaked my-api-secret here".into()));
        cap.finish();
        run_span.finish();

        let spans = rec.spans();
        assert_eq!(spans.len(), 2);
        let serialized = serde_json::to_string(&spans).unwrap();
        assert!(!serialized.contains("my-api-secret"));
        assert!(serialized.contains("[redacted]"));

        let tree = format_trace_tree(&spans);
        assert!(tree.contains("lazyhand.run"));
        assert!(tree.contains("lazyhand.capability"));
        assert!(!tree.contains("my-api-secret"));

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("trace.jsonl");
        rec.write_jsonl(&path).unwrap();
        let reloaded = TraceRecorder::read_jsonl(&path).unwrap();
        assert_eq!(reloaded.len(), 2);
    }

    #[test]
    fn trace_tree_shows_shell_args_and_log_fields() {
        let rec = TraceRecorder::new(Redactor::new());
        let shell = rec.start_span(
            "lazyhand.capability",
            BTreeMap::from([
                ("action.kind".into(), Value::String("shell.run".into())),
                ("target".into(), Value::String("/usr/bin/cargo".into())),
                (
                    "args".into(),
                    Value::Array(vec![
                        Value::String("build".into()),
                        Value::String("--locked".into()),
                    ]),
                ),
                ("verdict".into(), Value::String("allow".into())),
                ("exit_code".into(), serde_json::json!(0)),
            ]),
        );
        shell.finish();
        rec.record_event(
            "info",
            "audit finished",
            BTreeMap::from([("findings".into(), serde_json::json!(0))]),
        );

        let tree = format_trace_tree(&rec.spans());
        assert!(
            tree.contains("args=build --locked"),
            "shell.run args missing from:\n{tree}"
        );
        assert!(tree.contains("exit=0"), "exit code missing from:\n{tree}");
        assert!(
            tree.contains("{ findings = 0 }"),
            "log fields missing from:\n{tree}"
        );

        let shown = format_shell_args_display(&["build", "--locked"]);
        assert_eq!(shown, "build --locked");
        let long = "x".repeat(200);
        let truncated = format_shell_args_display(&[long.as_str()]);
        assert_eq!(truncated.chars().count(), 72, "{truncated}");
        assert!(truncated.ends_with("..."));
        emit_tty_progress("shell.run cargo build");
    }
}
