use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use chrono::{DateTime, Utc};
use lazyhand_secrets::Redactor;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::TelemetryError;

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

pub fn write_spans_jsonl(path: &Path, spans: &[SpanRecord]) -> Result<(), TelemetryError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let mut f = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)?;
    for span in spans {
        writeln!(f, "{}", serde_json::to_string(span)?)?;
    }
    Ok(())
}

/// Recursively scrub string values inside a JSON tree using `redactor`.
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
        write_spans_jsonl(path, &self.spans())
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
