use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use chrono::{DateTime, Utc};
use lazyhand_secrets::Redactor;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::trace::SdkTracerProvider;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tracing_subscriber::layer::SubscriberExt;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum TelemetryError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("OpenTelemetry setup error: {0}")]
    Otel(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpanStatus {
    Ok,
    Error,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpanEvent {
    pub timestamp: DateTime<Utc>,
    pub level: String,
    pub message: String,
    pub fields: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpanRecord {
    pub trace_id: String,
    pub span_id: String,
    pub parent_span_id: Option<String>,
    pub name: String,
    pub start_time: DateTime<Utc>,
    pub duration_ms: u64,
    pub status: SpanStatus,
    pub attributes: BTreeMap<String, Value>,
    pub events: Vec<SpanEvent>,
}

/// Redact all string values inside a JSON tree using `Redactor`.
pub fn redact_json_value(redactor: &Redactor, val: Value) -> Value {
    match val {
        Value::String(s) => Value::String(redactor.redact(&s)),
        Value::Array(arr) => Value::Array(
            arr.into_iter()
                .map(|v| redact_json_value(redactor, v))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (k, redact_json_value(redactor, v)))
                .collect(),
        ),
        other => other,
    }
}

#[derive(Clone)]
pub struct TraceRecorder {
    trace_id: String,
    redactor: Redactor,
    spans: Arc<Mutex<Vec<SpanRecord>>>,
    stack: Arc<Mutex<Vec<String>>>,
}

impl std::fmt::Debug for TraceRecorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TraceRecorder")
            .field("trace_id", &self.trace_id)
            .finish()
    }
}

impl TraceRecorder {
    pub fn new(redactor: Redactor) -> Self {
        Self {
            trace_id: Uuid::new_v4().simple().to_string(),
            redactor,
            spans: Arc::new(Mutex::new(Vec::new())),
            stack: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn trace_id(&self) -> &str {
        &self.trace_id
    }

    pub fn redactor(&self) -> &Redactor {
        &self.redactor
    }

    pub fn start_span(
        &self,
        name: impl Into<String>,
        attributes: BTreeMap<String, Value>,
    ) -> ActiveSpan {
        let name = name.into();
        let span_id = Uuid::new_v4().simple().to_string()[..16].to_string();
        let parent_span_id = self.stack.lock().unwrap().last().cloned();
        self.stack.lock().unwrap().push(span_id.clone());

        let redacted_attrs: BTreeMap<String, Value> = attributes
            .into_iter()
            .map(|(k, v)| (k, redact_json_value(&self.redactor, v)))
            .collect();

        // Emit a real tracing span so OpenTelemetry / tracing-subscriber layers see it too.
        let tracing_span = tracing::info_span!(
            "lazyhand.span",
            otel.name = %name,
            lazyhand.trace_id = %self.trace_id,
            lazyhand.span_id = %span_id,
        );

        ActiveSpan {
            recorder: self.clone(),
            span_id,
            parent_span_id,
            name,
            start_time: Utc::now(),
            started_at: Instant::now(),
            attributes: redacted_attrs,
            events: Vec::new(),
            status: SpanStatus::Ok,
            finished: false,
            _tracing_span: tracing_span,
        }
    }

    pub fn record_event(
        &self,
        level: impl Into<String>,
        message: impl Into<String>,
        fields: BTreeMap<String, Value>,
    ) {
        let msg = self.redactor.redact(&message.into());
        let level_str = level.into();
        let redacted_fields: BTreeMap<String, Value> = fields
            .into_iter()
            .map(|(k, v)| (k, redact_json_value(&self.redactor, v)))
            .collect();

        tracing::info!(
            target: "lazyhand.log",
            level = %level_str,
            message = %msg,
        );

        let event = SpanEvent {
            timestamp: Utc::now(),
            level: level_str,
            message: msg,
            fields: redacted_fields,
        };

        let parent = self.stack.lock().unwrap().last().cloned();
        // Store standalone log span if no active span, or record as instant event span.
        let span = SpanRecord {
            trace_id: self.trace_id.clone(),
            span_id: Uuid::new_v4().simple().to_string()[..16].to_string(),
            parent_span_id: parent,
            name: "lazyhand.log".into(),
            start_time: event.timestamp,
            duration_ms: 0,
            status: SpanStatus::Ok,
            attributes: {
                let mut m = BTreeMap::new();
                m.insert("level".into(), Value::String(event.level.clone()));
                m.insert("message".into(), Value::String(event.message.clone()));
                if !event.fields.is_empty() {
                    m.insert(
                        "fields".into(),
                        Value::Object(event.fields.clone().into_iter().collect()),
                    );
                }
                m
            },
            events: vec![event],
        };
        self.spans.lock().unwrap().push(span);
    }

    pub fn spans(&self) -> Vec<SpanRecord> {
        self.spans.lock().unwrap().clone()
    }

    pub fn write_jsonl(&self, path: &Path) -> Result<(), TelemetryError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)?;
        for span in self.spans() {
            let line = serde_json::to_string(&span)?;
            writeln!(f, "{line}")?;
        }
        Ok(())
    }

    pub fn read_jsonl(path: &Path) -> Result<Vec<SpanRecord>, TelemetryError> {
        let f = File::open(path)?;
        let reader = BufReader::new(f);
        let mut out = Vec::new();
        for line in reader.lines() {
            let line = line?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            out.push(serde_json::from_str(trimmed)?);
        }
        Ok(out)
    }
}

pub struct ActiveSpan {
    recorder: TraceRecorder,
    span_id: String,
    parent_span_id: Option<String>,
    name: String,
    start_time: DateTime<Utc>,
    started_at: Instant,
    attributes: BTreeMap<String, Value>,
    events: Vec<SpanEvent>,
    status: SpanStatus,
    finished: bool,
    _tracing_span: tracing::Span,
}

impl ActiveSpan {
    pub fn set_attr(&mut self, key: impl Into<String>, value: Value) {
        let v = redact_json_value(&self.recorder.redactor, value);
        self.attributes.insert(key.into(), v);
    }

    pub fn set_status(&mut self, status: SpanStatus) {
        self.status = status;
    }

    pub fn finish(mut self) {
        self.finish_inner();
    }

    fn finish_inner(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        let duration_ms = self.started_at.elapsed().as_millis() as u64;
        {
            let mut st = self.recorder.stack.lock().unwrap();
            if let Some(pos) = st.iter().rposition(|id| id == &self.span_id) {
                st.remove(pos);
            }
        }
        let record = SpanRecord {
            trace_id: self.recorder.trace_id.clone(),
            span_id: self.span_id.clone(),
            parent_span_id: self.parent_span_id.clone(),
            name: self.name.clone(),
            start_time: self.start_time,
            duration_ms,
            status: self.status,
            attributes: self.attributes.clone(),
            events: self.events.clone(),
        };
        self.recorder.spans.lock().unwrap().push(record);
    }
}

impl Drop for ActiveSpan {
    fn drop(&mut self) {
        self.finish_inner();
    }
}

/// Format a trace's spans as a human-readable indented tree.
pub fn format_trace_tree(spans: &[SpanRecord]) -> String {
    if spans.is_empty() {
        return "(empty trace)\n".to_string();
    }

    let mut children: BTreeMap<Option<String>, Vec<&SpanRecord>> = BTreeMap::new();
    let known_ids: std::collections::HashSet<&str> =
        spans.iter().map(|s| s.span_id.as_str()).collect();

    for s in spans {
        let parent_key = s
            .parent_span_id
            .as_ref()
            .filter(|pid| known_ids.contains(pid.as_str()))
            .cloned();
        children.entry(parent_key).or_default().push(s);
    }

    for list in children.values_mut() {
        list.sort_by_key(|s| s.start_time);
    }

    let mut out = String::new();
    if let Some(first) = spans.first() {
        out.push_str(&format!("Trace {}\n", first.trace_id));
    }

    fn render_node(
        span: &SpanRecord,
        prefix: &str,
        is_last: bool,
        children: &BTreeMap<Option<String>, Vec<&SpanRecord>>,
        out: &mut String,
    ) {
        let branch = if is_last { "└─ " } else { "├─ " };
        let status_tag = match span.status {
            SpanStatus::Ok => "",
            SpanStatus::Error => " [ERROR]",
            SpanStatus::Cancelled => " [CANCELLED]",
        };

        let summary = summarize_span(span);
        out.push_str(&format!(
            "{prefix}{branch}{} ({}ms){status_tag}{summary}\n",
            span.name, span.duration_ms
        ));

        let next_prefix = format!("{prefix}{}", if is_last { "   " } else { "│  " });
        if let Some(kids) = children.get(&Some(span.span_id.clone())) {
            for (idx, kid) in kids.iter().enumerate() {
                render_node(kid, &next_prefix, idx + 1 == kids.len(), children, out);
            }
        }
    }

    if let Some(roots) = children.get(&None) {
        for (idx, root) in roots.iter().enumerate() {
            render_node(root, "", idx + 1 == roots.len(), &children, &mut out);
        }
    }
    out
}

fn summarize_span(span: &SpanRecord) -> String {
    let mut parts = Vec::new();
    match span.name.as_str() {
        "lazyhand.run" => {
            if let Some(v) = span.attributes.get("harness.name").and_then(Value::as_str) {
                parts.push(format!("harness={v}"));
            }
            if let Some(v) = span.attributes.get("run.mode").and_then(Value::as_str) {
                parts.push(format!("mode={v}"));
            }
            if let Some(v) = span.attributes.get("strict_mode").and_then(Value::as_bool) {
                parts.push(format!("strict={v}"));
            }
        }
        "lazyhand.step" => {
            if let Some(v) = span.attributes.get("step.name").and_then(Value::as_str) {
                parts.push(format!("step={v}"));
            }
        }
        "lazyhand.capability" => {
            if let Some(v) = span.attributes.get("action.kind").and_then(Value::as_str) {
                parts.push(v.to_string());
            }
            if let Some(v) = span.attributes.get("target").and_then(Value::as_str) {
                parts.push(format!("target={v}"));
            }
            if let Some(v) = span.attributes.get("verdict").and_then(Value::as_str) {
                parts.push(format!("verdict={v}"));
            }
            if let Some(v) = span.attributes.get("exit_code").and_then(Value::as_i64) {
                parts.push(format!("exit={v}"));
            }
        }
        "lazyhand.judge" => {
            if let Some(v) = span.attributes.get("prompt.name").and_then(Value::as_str) {
                parts.push(format!("prompt={v}"));
            }
            if let Some(v) = span.attributes.get("provider.alias").and_then(Value::as_str) {
                parts.push(format!("provider={v}"));
            }
            if let Some(v) = span.attributes.get("model").and_then(Value::as_str) {
                parts.push(format!("model={v}"));
            }
            if let Some(v) = span.attributes.get("answers") {
                parts.push(format!("answers={v}"));
            }
        }
        "lazyhand.approval" => {
            if let Some(v) = span.attributes.get("approval.channel").and_then(Value::as_str) {
                parts.push(format!("channel={v}"));
            }
            if let Some(v) = span.attributes.get("approval.outcome").and_then(Value::as_str) {
                parts.push(format!("outcome={v}"));
            }
            if let Some(v) = span.attributes.get("wait_ms").and_then(Value::as_u64) {
                parts.push(format!("wait={v}ms"));
            }
        }
        "lazyhand.log" => {
            if let Some(lvl) = span.attributes.get("level").and_then(Value::as_str) {
                parts.push(format!("[{lvl}]"));
            }
            if let Some(msg) = span.attributes.get("message").and_then(Value::as_str) {
                parts.push(msg.to_string());
            }
        }
        "lazyhand.module" => {
            if let Some(m) = span.attributes.get("module.name").and_then(Value::as_str) {
                parts.push(format!("module={m}"));
            }
        }
        _ => {}
    }

    if parts.is_empty() {
        String::new()
    } else {
        format!("  {}", parts.join(" "))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TraceTarget {
    None,
    Console,
    File(PathBuf),
    Otlp(String),
    StdoutOtel,
}

impl TraceTarget {
    pub fn parse(spec: &str) -> Result<Self, TelemetryError> {
        let trimmed = spec.trim();
        if trimmed.is_empty() || trimmed == "none" {
            Ok(TraceTarget::None)
        } else if trimmed == "console" {
            Ok(TraceTarget::Console)
        } else if trimmed == "stdout-otel" {
            Ok(TraceTarget::StdoutOtel)
        } else if let Some(path) = trimmed.strip_prefix("file:") {
            Ok(TraceTarget::File(PathBuf::from(path)))
        } else if let Some(url) = trimmed.strip_prefix("otlp:") {
            Ok(TraceTarget::Otlp(url.to_string()))
        } else {
            Err(TelemetryError::Otel(format!(
                "unknown --trace target `{spec}`; expected `console`, `file:<path>`, `otlp:<url>`, or `stdout-otel`"
            )))
        }
    }
}

/// Guard holding an active OpenTelemetry `SdkTracerProvider` so spans flush on drop.
pub struct OtelGuard {
    provider: SdkTracerProvider,
}

impl OtelGuard {
    pub fn shutdown(self) {
        let _ = self.provider.shutdown();
    }
}

impl Drop for OtelGuard {
    fn drop(&mut self) {
        let _ = self.provider.shutdown();
    }
}

/// Initialize global tracing subscriber bridged to OpenTelemetry OTLP HTTP exporter.
pub fn init_otlp_tracer(endpoint: &str) -> Result<OtelGuard, TelemetryError> {
    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_endpoint(endpoint.to_string())
        .build()
        .map_err(|e| TelemetryError::Otel(e.to_string()))?;

    let provider = SdkTracerProvider::builder()
        .with_batch_exporter(exporter)
        .build();
    let tracer = provider.tracer("lazyhand");
    let otel_layer = tracing_opentelemetry::layer().with_tracer(tracer);
    let subscriber = tracing_subscriber::registry().with(otel_layer);
    let _ = tracing::subscriber::set_global_default(subscriber);
    Ok(OtelGuard { provider })
}

/// Initialize global tracing subscriber bridged to OpenTelemetry stdout exporter.
pub fn init_stdout_otel_tracer() -> Result<OtelGuard, TelemetryError> {
    let exporter = opentelemetry_stdout::SpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter)
        .build();
    let tracer = provider.tracer("lazyhand");
    let otel_layer = tracing_opentelemetry::layer().with_tracer(tracer);
    let subscriber = tracing_subscriber::registry().with(otel_layer);
    let _ = tracing::subscriber::set_global_default(subscriber);
    Ok(OtelGuard { provider })
}

#[cfg(test)]
mod tests {
    use lazyhand_secrets::Secret;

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
                ("target".into(), Value::String("Bearer my-api-secret".into())),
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
