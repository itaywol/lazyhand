mod format;
mod otel;
mod recorder;

use thiserror::Error;

pub use format::format_trace_tree;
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
}
