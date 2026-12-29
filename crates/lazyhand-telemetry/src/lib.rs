mod activity;
mod events;
mod format;
mod kind;
mod otel;
mod projector;
mod recorder;
mod replay;
mod status;

use thiserror::Error;

pub use activity::{
    ActivityEntry, ActivityLevel, ActivityLine, ActivityLog, ActivityRow, StepSummary,
    activity_entry, coalesce_activity, format_activity_line, recorded_run_inputs,
    reusable_input_text,
};
pub use events::{
    EVENT_PROTOCOL_VERSION, EventSink, EventsTarget, GraphEvent, JsonlEventSink, MemoryEventSink,
    TtyProgressSink,
};
pub use format::{format_shell_args_display, format_trace_summary_line, format_trace_tree};
pub use kind::{EventKind, GraphEffect, NodeRef};
pub use otel::{OtelGuard, TraceTarget, init_otlp_tracer, init_stdout_otel_tracer};
pub use projector::{GraphProjector, GraphSnapshot, GraphUsage, NodeSnapshot, NodeStatus};
pub use recorder::{
    ActiveSpan, SpanEvent, SpanRecord, SpanStatus, TraceRecorder, redact_json_value,
    write_spans_jsonl,
};
pub use replay::read_events;
pub use status::RunFinishedStatus;

#[derive(Debug, Error)]
pub enum TelemetryError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("OpenTelemetry setup error: {0}")]
    Otel(String),

    #[error("{0}")]
    Events(String),
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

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
                ("workflow.name".into(), Value::String("demo".into())),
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
    }

    #[test]
    fn graph_events_are_versioned_nested_and_redacted() {
        let redactor = Redactor::new();
        redactor.register_secret(&Secret::new("my-api-secret"));
        let rec = TraceRecorder::new(redactor);
        rec.set_run_id("run-1");
        let memory = MemoryEventSink::new();
        rec.add_sink(Arc::new(memory.clone()));

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("events.jsonl");
        rec.add_sink(Arc::new(JsonlEventSink::file(&path).unwrap()));

        let run = rec.start_span(
            "lazyhand.run",
            BTreeMap::from([
                ("workflow.name".into(), Value::String("demo".into())),
                ("workflow.version".into(), Value::String("0.1.0".into())),
                ("run.mode".into(), Value::String("normal".into())),
                ("strict_mode".into(), Value::Bool(true)),
                (
                    "inputs".into(),
                    serde_json::json!({ "token": "my-api-secret" }),
                ),
            ]),
        );
        let mut cap = rec.start_span(
            "lazyhand.capability",
            BTreeMap::from([
                ("capability".into(), Value::String("http".into())),
                ("action.kind".into(), Value::String("http.request".into())),
                (
                    "target".into(),
                    Value::String("Bearer my-api-secret".into()),
                ),
                ("verdict".into(), Value::String("allow".into())),
            ]),
        );
        cap.set_attr("status", serde_json::json!(204));
        cap.finish();
        rec.record_event(
            "info",
            "leaked my-api-secret",
            BTreeMap::from([("note".into(), Value::String("my-api-secret".into()))]),
        );
        run.finish();

        let events = memory.snapshot();
        assert_eq!(read_events(&path).unwrap(), events);
        let names: Vec<&str> = events.iter().map(|e| e.event.as_str()).collect();
        assert_eq!(
            names,
            [
                "run.started",
                "capability.started",
                "capability.finished",
                "log.emitted",
                "run.finished",
            ]
        );
        for (i, event) in events.iter().enumerate() {
            assert_eq!(event.v, 1);
            assert_eq!(event.seq, (i as u64) + 1);
            assert_eq!(event.run_id, "run-1");
            assert!(!event.span_id.is_empty());
            assert!(event.ts_ms > 0);
        }
        assert!(events[0].parent_span_id.is_none());
        assert_eq!(
            events[1].parent_span_id.as_deref(),
            Some(events[0].span_id.as_str())
        );
        assert_eq!(events[2].span_id, events[1].span_id);
        assert_eq!(events[2].data["http_status"], serde_json::json!(204));
        assert_eq!(
            events[3].parent_span_id.as_deref(),
            Some(events[0].span_id.as_str())
        );

        let blob = serde_json::to_string(&events).unwrap();
        assert!(!blob.contains("my-api-secret"), "{blob}");
        assert!(blob.contains("[redacted]"));

        let text = std::fs::read_to_string(&path).unwrap();
        let mut prev = 0;
        for (i, line) in text.lines().enumerate() {
            let value: Value = serde_json::from_str(line).expect("each line is JSON");
            assert_eq!(value["v"], 1);
            let seq = value["seq"].as_u64().unwrap();
            assert!(seq > prev);
            prev = seq;
            assert_eq!(seq, (i as u64) + 1);
            assert!(!line.contains("my-api-secret"));
        }

        let started = GraphEvent {
            v: 1,
            seq: 1,
            ts_ms: 1,
            trace_id: "t".into(),
            run_id: "r".into(),
            span_id: "s".into(),
            parent_span_id: None,
            event: EventKind::CapabilityStarted,
            data: serde_json::json!({
                "action": "shell.run",
                "target": "/usr/bin/cargo",
                "args": ["build", "--locked"]
            }),
        };
        assert_eq!(
            crate::events::progress_line(&started).as_deref(),
            Some("shell.run cargo build --locked")
        );
        TtyProgressSink.emit(&started).unwrap();
    }

    #[test]
    fn replayed_approval_keeps_the_answering_channel() {
        let rec = TraceRecorder::new(Redactor::new());
        rec.set_run_id("run-1");
        let mut span = rec.start_span(
            "lazyhand.approval",
            BTreeMap::from([
                ("approval.kind".into(), Value::String("action".into())),
                ("approval.channel".into(), Value::String("terminal".into())),
                ("target".into(), Value::String("fs.read".into())),
            ]),
        );
        span.set_attr("approval.outcome", Value::String("approved".into()));
        span.set_attr("approval.source", Value::String("telegram".into()));
        span.set_attr("wait_ms", serde_json::json!(12));
        span.finish();

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("trace.jsonl");
        rec.write_jsonl(&path).unwrap();
        let events = read_events(&path).unwrap();
        let resolved = events
            .iter()
            .find(|event| event.event == EventKind::ApprovalResolved)
            .unwrap();
        assert_eq!(resolved.data["source"], "telegram");
        assert_eq!(
            crate::events::progress_line(resolved).as_deref(),
            Some("approval approved via telegram (12ms)")
        );
    }

    #[test]
    fn replayed_workflow_approval_projects_source_onto_the_capability() {
        let rec = TraceRecorder::new(Redactor::new());
        rec.set_run_id("run-1");
        let run = rec.start_span(
            "lazyhand.run",
            BTreeMap::from([("workflow.name".into(), Value::String("demo".into()))]),
        );
        let step = rec.start_span(
            "lazyhand.step",
            BTreeMap::from([("step.name".into(), Value::String("work".into()))]),
        );
        let cap = rec.start_span(
            "lazyhand.capability",
            BTreeMap::from([
                ("action.kind".into(), Value::String("fs.read".into())),
                ("target".into(), Value::String("./note.txt".into())),
            ]),
        );
        let mut approval = rec.start_span(
            "lazyhand.approval",
            BTreeMap::from([
                ("approval.kind".into(), Value::String("fs.read".into())),
                ("approval.channel".into(), Value::String("terminal".into())),
                ("target".into(), Value::String("./note.txt".into())),
            ]),
        );
        approval.set_attr("approval.outcome", Value::String("approved".into()));
        approval.set_attr("approval.source", Value::String("telegram".into()));
        approval.set_attr("wait_ms", serde_json::json!(8));
        approval.finish();
        cap.finish();
        step.finish();
        run.finish();

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("trace.jsonl");
        rec.write_jsonl(&path).unwrap();
        let events = read_events(&path).unwrap();
        let approval = events
            .iter()
            .find(|event| event.event == EventKind::ApprovalRequested)
            .unwrap();
        let capability = events
            .iter()
            .find(|event| event.event == EventKind::CapabilityStarted)
            .unwrap();
        assert_eq!(
            approval.parent_span_id.as_deref(),
            Some(capability.span_id.as_str())
        );

        let graph = serde_json::from_value(serde_json::json!({
            "v": 1,
            "workflow": "demo",
            "version": "0.1.0",
            "nodes": [
                {"id":"n0","kind":"step","label":"work","file":"workflow.lua","line_start":1,"line_end":10,"meta":{"id":"work"}},
                {"id":"n1","kind":"capability","label":"fs.read","file":"workflow.lua","line_start":2,"line_end":2,"meta":{"action":"fs.read"}}
            ],
            "edges": []
        }))
        .unwrap();
        let mut projector = GraphProjector::new(graph);
        for event in &events {
            projector.apply(event);
        }
        let detailed = projector.snapshot(lazyhand_format::GraphView::Detailed);
        let read = detailed
            .nodes
            .iter()
            .find(|node| node.node.kind == lazyhand_format::NodeKind::Capability)
            .unwrap();
        assert_eq!(read.source.as_deref(), Some("telegram"));
        let step = projector
            .snapshot(lazyhand_format::GraphView::Steps)
            .nodes
            .into_iter()
            .find(|node| node.node.kind == lazyhand_format::NodeKind::Step)
            .unwrap();
        assert_eq!(step.source.as_deref(), Some("telegram"));
    }
}
