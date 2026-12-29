use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::format::format_shell_args_display;
use crate::recorder::SpanStatus;
use crate::{EventKind, TelemetryError};

/// Protocol version written on every graph event.
pub const EVENT_PROTOCOL_VERSION: u32 = 1;

/// One versioned NDJSON graph event.
///
/// External visualizers can follow a live stream or replay a saved file.
/// Every string inside `data` is scrubbed by the run redactor before it reaches a sink.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphEvent {
    pub v: u32,
    pub seq: u64,
    pub ts_ms: u64,
    pub trace_id: String,
    pub run_id: String,
    pub span_id: String,
    pub parent_span_id: Option<String>,
    pub event: EventKind,
    pub data: Value,
}

/// Receives graph events as they happen.
pub trait EventSink: Send + Sync {
    fn emit(&self, event: &GraphEvent) -> Result<(), TelemetryError>;
}

/// Where `--events` writes the NDJSON stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventsTarget {
    None,
    Jsonl,
    File(PathBuf),
}

impl EventsTarget {
    pub fn parse(spec: &str) -> Result<Self, TelemetryError> {
        let trimmed = spec.trim();
        if trimmed.is_empty() || trimmed == "none" {
            Ok(Self::None)
        } else if trimmed == "jsonl" {
            Ok(Self::Jsonl)
        } else if let Some(path) = trimmed.strip_prefix("file:") {
            if path.is_empty() {
                Err(TelemetryError::Events(
                    "missing path in `--events file:<path>`".into(),
                ))
            } else {
                Ok(Self::File(PathBuf::from(path)))
            }
        } else {
            Err(TelemetryError::Events(format!(
                "unknown --events target `{spec}`; expected `none`, `jsonl`, or `file:<path>`"
            )))
        }
    }
}

/// Writes one flushed NDJSON line per event.
pub struct JsonlEventSink {
    out: Mutex<Box<dyn Write + Send>>,
}

impl JsonlEventSink {
    pub fn stdout() -> Self {
        Self {
            out: Mutex::new(Box::new(std::io::stdout())),
        }
    }

    pub fn file(path: impl AsRef<Path>) -> Result<Self, TelemetryError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Self {
            out: Mutex::new(Box::new(file)),
        })
    }
}

impl EventSink for JsonlEventSink {
    fn emit(&self, event: &GraphEvent) -> Result<(), TelemetryError> {
        let line = serde_json::to_string(event)?;
        let mut out = self.out.lock().unwrap_or_else(|e| e.into_inner());
        writeln!(out, "{line}")?;
        out.flush()?;
        Ok(())
    }
}

/// In-memory sink for tests and embedders that want to inspect the stream.
#[derive(Clone, Default)]
pub struct MemoryEventSink {
    events: Arc<Mutex<Vec<GraphEvent>>>,
}

impl MemoryEventSink {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&self) -> Vec<GraphEvent> {
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl EventSink for MemoryEventSink {
    fn emit(&self, event: &GraphEvent) -> Result<(), TelemetryError> {
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(event.clone());
        Ok(())
    }
}

/// Prints short stderr progress for shell, judge, and approval waits when stderr is a terminal.
pub struct TtyProgressSink;

impl EventSink for TtyProgressSink {
    fn emit(&self, event: &GraphEvent) -> Result<(), TelemetryError> {
        if !std::io::stderr().is_terminal() {
            return Ok(());
        }
        if let Some(line) = progress_line(event) {
            eprintln!("{line}");
        }
        Ok(())
    }
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(crate) fn span_to_graph(
    name: &str,
    finished: bool,
    status: SpanStatus,
    duration_ms: u64,
    attrs: &BTreeMap<String, Value>,
) -> Option<(EventKind, Value)> {
    use EventKind::*;
    let (start, end) = match name {
        "lazyhand.run" => (RunStarted, RunFinished),
        "lazyhand.step" => (StepStarted, StepFinished),
        "lazyhand.capability" => (CapabilityStarted, CapabilityFinished),
        "lazyhand.judge" => (JudgeStarted, JudgeFinished),
        "lazyhand.agent" => (AgentStart, AgentEnd),
        "lazyhand.output" if !finished => (OutputMessage, OutputMessage),
        "mcp.call" => (McpCall, McpFinished),
        "mcp.list" => (McpList, McpFinished),
        "mcp.search" => (McpSearch, McpFinished),
        _ => return None,
    };
    Some((
        if finished { end } else { start },
        shape_span_data(name, finished, status, duration_ms, attrs),
    ))
}

fn shape_span_data(
    name: &str,
    finished: bool,
    status: SpanStatus,
    duration_ms: u64,
    attrs: &BTreeMap<String, Value>,
) -> Value {
    let mut data = Map::new();
    match name {
        "lazyhand.run" => {
            copy_attr(&mut data, attrs, "workflow.name", "workflow");
            copy_attr(&mut data, attrs, "workflow.version", "version");
            copy_attr(&mut data, attrs, "run.mode", "mode");
            copy_attr(&mut data, attrs, "run.authoring", "authoring");
            copy_attr(&mut data, attrs, "strict_mode", "strict");
            copy_attr(&mut data, attrs, "inputs", "inputs");
            if finished {
                copy_attr(&mut data, attrs, "outputs", "outputs");
                copy_attr(&mut data, attrs, "error", "error");
            }
        }
        "lazyhand.step" => {
            copy_attr(&mut data, attrs, "step.name", "name");
            if finished {
                copy_attr(
                    &mut data,
                    attrs,
                    "step.input_overridden",
                    "input_overridden",
                );
                copy_attr(&mut data, attrs, "step.input_original", "input_original");
                copy_attr(&mut data, attrs, "step.input_override", "input_override");
            }
        }
        "lazyhand.output" => copy_attr(&mut data, attrs, "message", "message"),
        "lazyhand.capability" => {
            copy_attr(&mut data, attrs, "capability", "capability");
            copy_attr(&mut data, attrs, "action.kind", "action");
            copy_attr(&mut data, attrs, "target", "target");
            copy_attr(&mut data, attrs, "args", "args");
            copy_attr(&mut data, attrs, "verdict", "verdict");
            if finished {
                copy_attr(&mut data, attrs, "exit_code", "exit_code");
                copy_attr(&mut data, attrs, "child.run_id", "child_run_id");
                if attrs.get("capability").and_then(Value::as_str) == Some("http") {
                    copy_attr(&mut data, attrs, "status", "http_status");
                }
            }
        }
        "lazyhand.judge" => {
            copy_attr(&mut data, attrs, "prompt.name", "prompt");
            copy_attr(&mut data, attrs, "provider.alias", "provider");
            copy_attr(&mut data, attrs, "model", "model");
            copy_attr(&mut data, attrs, "answers", "answers");
            let mut usage = Map::new();
            copy_attr(&mut usage, attrs, "usage.input_tokens", "input_tokens");
            copy_attr(&mut usage, attrs, "usage.output_tokens", "output_tokens");
            copy_attr(
                &mut usage,
                attrs,
                "usage.reasoning_tokens",
                "reasoning_tokens",
            );
            copy_attr(&mut usage, attrs, "usage.cost", "cost");
            if !usage.is_empty() {
                data.insert("usage".into(), Value::Object(usage));
            }
        }
        "lazyhand.agent" => {
            copy_attr(&mut data, attrs, "prompt.name", "prompt");
            copy_attr(&mut data, attrs, "provider.alias", "provider");
            copy_attr(&mut data, attrs, "allow", "allow");
            copy_attr(&mut data, attrs, "max_steps", "max_steps");
            copy_attr(&mut data, attrs, "max_tokens", "max_tokens");
            copy_attr(&mut data, attrs, "max_output_tokens", "max_output_tokens");
            copy_attr(&mut data, attrs, "max_context_tokens", "max_context_tokens");
            copy_attr(&mut data, attrs, "inputs", "inputs");
            if finished {
                copy_attr(&mut data, attrs, "stop_reason", "stop_reason");
                copy_attr(&mut data, attrs, "artifact", "artifact");
                copy_attr(&mut data, attrs, "steps", "steps");
                copy_attr(&mut data, attrs, "turns_used", "turns_used");
                copy_attr(&mut data, attrs, "usage", "usage");
                copy_attr(&mut data, attrs, "token_budget", "token_budget");
                copy_attr(&mut data, attrs, "context.compacted", "compacted");
                copy_attr(&mut data, attrs, "truncated_turn", "truncated_turn");
            }
        }
        "mcp.call" | "mcp.list" | "mcp.search" => {
            copy_attr(&mut data, attrs, "server", "server");
            copy_attr(&mut data, attrs, "tool", "tool");
            copy_attr(&mut data, attrs, "query", "query");
            copy_attr(&mut data, attrs, "verdict", "verdict");
            if finished {
                copy_attr(&mut data, attrs, "drift", "drift");
            }
        }
        _ => {}
    }
    if finished {
        data.insert("status".into(), Value::String(status.as_str().into()));
        data.insert("duration_ms".into(), Value::from(duration_ms));
    }
    Value::Object(data)
}

fn copy_attr(data: &mut Map<String, Value>, attrs: &BTreeMap<String, Value>, from: &str, to: &str) {
    if let Some(v) = attrs.get(from) {
        data.insert(to.into(), v.clone());
    }
}

pub(crate) fn progress_line(event: &GraphEvent) -> Option<String> {
    let data = event.data.as_object()?;
    match event.event {
        EventKind::CapabilityStarted | EventKind::CapabilityFinished => {
            let action = data.get("action")?.as_str()?;
            if action != "shell.run" {
                return None;
            }
            let target = data.get("target").and_then(Value::as_str).unwrap_or("");
            let label = shell_progress_label(target, data.get("args"));
            if event.event == EventKind::CapabilityStarted {
                return Some(format!("shell.run {label}"));
            }
            let status = data.get("status").and_then(Value::as_str).unwrap_or("ok");
            if let Some(code) = data.get("exit_code").and_then(Value::as_i64) {
                Some(format!("shell.run {label} exit={code}"))
            } else if status == "ok" {
                Some(format!("shell.run {label}"))
            } else {
                Some(format!("shell.run {label} {status}"))
            }
        }
        EventKind::JudgeStarted => {
            let prompt = data.get("prompt")?.as_str()?;
            let provider = data.get("provider").and_then(Value::as_str).unwrap_or("?");
            Some(format!("judge {prompt} via {provider}"))
        }
        EventKind::JudgeFinished => {
            let prompt = data.get("prompt")?.as_str()?;
            let provider = data.get("provider").and_then(Value::as_str).unwrap_or("?");
            let status = data.get("status").and_then(Value::as_str).unwrap_or("ok");
            let tail = if status == "ok" { "done" } else { status };
            Some(format!("judge {prompt} via {provider} {tail}"))
        }
        EventKind::ApprovalRequested => {
            let action = data
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("action");
            let target = data.get("target").and_then(Value::as_str).unwrap_or("");
            let channel = data
                .get("channel")
                .and_then(Value::as_str)
                .unwrap_or("approval");
            Some(format!(
                "waiting for approval: {action} {target} ({channel})"
            ))
        }
        EventKind::ApprovalResolved => {
            let outcome = data
                .get("outcome")
                .and_then(Value::as_str)
                .unwrap_or("done");
            let wait = data.get("wait_ms").and_then(Value::as_u64).unwrap_or(0);
            Some(match data.get("source").and_then(Value::as_str) {
                Some(source) if !source.is_empty() => {
                    format!("approval {outcome} via {source} ({wait}ms)")
                }
                _ => format!("approval {outcome} ({wait}ms)"),
            })
        }
        _ => None,
    }
}

fn shell_progress_label(target: &str, args: Option<&Value>) -> String {
    let program = Path::new(target)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(target);
    let args_disp = match args {
        Some(Value::Array(items)) => {
            let parts: Vec<String> = items
                .iter()
                .map(|item| match item {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .collect();
            format_shell_args_display(&parts)
        }
        Some(Value::String(s)) => format_shell_args_display(std::slice::from_ref(s)),
        _ => String::new(),
    };
    if args_disp.is_empty() {
        program.to_string()
    } else {
        format!("{program} {args_disp}")
    }
}

impl SpanStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            SpanStatus::Ok => "ok",
            SpanStatus::Error => "error",
            SpanStatus::Cancelled => "cancelled",
        }
    }
}
