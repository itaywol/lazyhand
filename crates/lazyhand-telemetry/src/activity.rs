use serde_json::Value;

use crate::{EventKind, GraphEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityLevel {
    Detail,
    Message,
    Pass,
    Warn,
    Error,
    Result,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityLine {
    pub level: ActivityLevel,
    pub text: String,
    pub json: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityEntry {
    pub kind: ActivityLevel,
    pub summary: String,
    pub detail: Option<String>,
    pub collapsed: bool,
    pub repeat_count: u32,
}

pub fn activity_entry(event: &GraphEvent) -> Option<ActivityEntry> {
    let line = format_activity_line(event, true)?;
    let summary = format_activity_line(event, false)
        .map(|line| line.text)
        .unwrap_or_else(|| line.text.clone());
    let detail = line
        .json
        .or_else(|| (line.text != summary && !line.text.is_empty()).then_some(line.text.clone()));
    let collapsed = detail
        .as_ref()
        .is_some_and(|text| text.contains('\n') || text.len() > 80)
        || matches!(
            event.event,
            EventKind::StepFinished
                | EventKind::CapabilityFinished
                | EventKind::JudgeFinished
                | EventKind::AgentTurn
                | EventKind::McpFinished
        );
    Some(ActivityEntry {
        kind: line.level,
        summary,
        detail,
        collapsed,
        repeat_count: 1,
    })
}

pub fn coalesce_activity(entries: &mut Vec<ActivityEntry>, next: ActivityEntry) {
    if let Some(last) = entries.last_mut()
        && last.kind == next.kind
        && last.summary == next.summary
        && last.detail == next.detail
    {
        last.repeat_count = last.repeat_count.saturating_add(1);
        return;
    }
    entries.push(next);
}

pub fn format_activity_line(event: &GraphEvent, detailed: bool) -> Option<ActivityLine> {
    let d = &event.data;
    match event.event {
        EventKind::OutputMessage => d["message"]
            .as_str()
            .map(|text| line(ActivityLevel::Message, text)),
        EventKind::LogEmitted => d["message"].as_str().map(|text| {
            let level = match d["level"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str()
            {
                "debug" | "info" | "trace" => ActivityLevel::Detail,
                "error" => ActivityLevel::Error,
                _ => ActivityLevel::Message,
            };
            line(level, text)
        }),
        EventKind::RunStarted if event.is_root_run() && detailed => Some(line(
            ActivityLevel::Detail,
            format!("Inputs  {}", d["inputs"]),
        )),
        EventKind::RunFinished if event.is_root_finished() => {
            (!d["outputs"].is_null()).then(|| ActivityLine {
                level: ActivityLevel::Result,
                text: preview(&d["outputs"]),
                json: Some(serde_json::to_string_pretty(&d["outputs"]).unwrap_or_default()),
            })
        }
        EventKind::GrantPersisted => Some(line(
            ActivityLevel::Message,
            format!("Saved grant · {}", d["path"]),
        )),
        EventKind::CheckRecorded => Some(check_recorded_line(d)),
        EventKind::ApprovalResolved => d["outcome"].as_str().map(|outcome| {
            let text = match d["source"].as_str() {
                Some(source) if !source.is_empty() => format!("Approval · {outcome} via {source}"),
                _ => format!("Approval · {outcome}"),
            };
            line(
                if outcome == "approved" {
                    ActivityLevel::Pass
                } else {
                    ActivityLevel::Message
                },
                text,
            )
        }),
        EventKind::StepStarted => d["name"]
            .as_str()
            .map(|name| line(ActivityLevel::Message, format!("Step · {name}"))),
        EventKind::StepFinished => d["name"].as_str().map(|name| {
            let status = d["status"].as_str().unwrap_or("ok");
            let overridden = d["input_overridden"].as_bool() == Some(true);
            let badge = if overridden { " OVERRIDDEN" } else { "" };
            if !detailed {
                return line(ActivityLevel::Message, format!("Step · {name}{badge}"));
            }
            let mut text = format!("Step · {name} {status}{badge}");
            if overridden {
                text.push_str(&format!(
                    "\nOriginal  {}\nOverride  {}",
                    d["input_original"], d["input_override"]
                ));
            }
            line(
                if status == "ok" {
                    ActivityLevel::Detail
                } else {
                    ActivityLevel::Error
                },
                text,
            )
        }),
        EventKind::CapabilityStarted => capability_line(d, false),
        EventKind::CapabilityFinished if detailed => capability_line(d, true),
        EventKind::JudgeStarted => d["prompt"].as_str().map(|prompt| {
            let provider = d["provider"].as_str().unwrap_or("?");
            line(
                ActivityLevel::Message,
                format!("judge {prompt} via {provider}"),
            )
        }),
        EventKind::JudgeFinished if detailed => d["prompt"].as_str().map(|prompt| {
            let status = d["status"].as_str().unwrap_or("ok");
            line(ActivityLevel::Detail, format!("judge {prompt} {status}"))
        }),
        EventKind::AgentStart => d["prompt"]
            .as_str()
            .map(|prompt| line(ActivityLevel::Message, format!("agent {prompt}"))),
        EventKind::AgentProgress => agent_progress_line(d),
        EventKind::AgentTurn if detailed => d["turn"].as_u64().map(|turn| {
            line(
                ActivityLevel::Detail,
                format!(
                    "agent turn {turn} · {} tool calls",
                    d["tool_calls"].as_u64().unwrap_or(0)
                ),
            )
        }),
        EventKind::AgentEnd => d["prompt"].as_str().map(|prompt| {
            let stop = d["stop_reason"].as_str().unwrap_or("done");
            line(ActivityLevel::Message, format!("agent {prompt} · {stop}"))
        }),
        EventKind::McpCall => {
            let server = d["server"].as_str().unwrap_or("mcp");
            let tool = d["tool"].as_str().unwrap_or("call");
            Some(line(ActivityLevel::Message, format!("mcp {server}.{tool}")))
        }
        EventKind::McpFinished if detailed => Some(line(
            ActivityLevel::Detail,
            format!(
                "mcp {} {}",
                d["tool"].as_str().unwrap_or("call"),
                d["status"].as_str().unwrap_or("ok")
            ),
        )),
        _ => None,
    }
}

fn line(level: ActivityLevel, text: impl Into<String>) -> ActivityLine {
    ActivityLine {
        level,
        text: text.into(),
        json: None,
    }
}

fn capability_line(data: &Value, finished: bool) -> Option<ActivityLine> {
    let action = data["action"]
        .as_str()
        .or_else(|| data["capability"].as_str())?;
    let target = data["target"].as_str().unwrap_or("");
    let text = if finished {
        let status = data["status"].as_str().unwrap_or("ok");
        if target.is_empty() {
            format!("{action} {status}")
        } else {
            format!("{action} {target} {status}")
        }
    } else if target.is_empty() {
        action.to_string()
    } else {
        format!("{action} {target}")
    };
    Some(line(
        if finished {
            ActivityLevel::Detail
        } else {
            ActivityLevel::Message
        },
        text,
    ))
}

fn agent_progress_line(data: &Value) -> Option<ActivityLine> {
    let kind = data["kind"].as_str().unwrap_or("text");
    let text = data["text"].as_str().unwrap_or("").trim();
    if text.is_empty() {
        return None;
    }
    let prefix = match kind {
        "thinking" => "think",
        "tool" => "call",
        _ => "write",
    };
    let mut body = format!("{prefix}  {text}");
    if kind == "tool"
        && let Some(arguments) = data.get("arguments")
        && !arguments.is_null()
    {
        body.push(' ');
        body.push_str(&arguments.to_string());
    }
    Some(line(ActivityLevel::Message, truncate(&body, 240)))
}

fn check_recorded_line(data: &Value) -> ActivityLine {
    let name = data["name"].as_str().unwrap_or_default();
    let passed = data["passed"] == true;
    match data["severity"].as_str() {
        Some("warn") => line(ActivityLevel::Warn, format!("!  {name}")),
        Some("info") if passed => line(ActivityLevel::Pass, format!("✓  {name}")),
        Some("info") => line(ActivityLevel::Detail, format!("i  {name}")),
        _ if passed => line(ActivityLevel::Pass, format!("✓  {name}")),
        _ => line(ActivityLevel::Error, format!("✗  {name}")),
    }
}

fn preview(value: &Value) -> String {
    fn compact(value: &Value) -> String {
        match value {
            Value::Array(items)
                if !items.is_empty() && items.iter().take(3).all(Value::is_string) =>
            {
                let mut rows = items
                    .iter()
                    .take(3)
                    .map(|v| format!("  • {}", v.as_str().unwrap_or_default()))
                    .collect::<Vec<_>>();
                if items.len() > rows.len() {
                    rows.push(format!("  … {} more", items.len() - rows.len()));
                }
                format!("\n{}", rows.join("\n"))
            }
            Value::Array(items) => format!("{} items", items.len()),
            Value::Object(fields) => format!("{} fields", fields.len()),
            Value::String(text) => text.to_owned(),
            _ => value.to_string(),
        }
    }
    let text = if let Value::Object(fields) = value {
        let mut keys: Vec<_> = fields.keys().collect();
        keys.sort_unstable();
        let mut rows: Vec<_> = keys
            .iter()
            .take(5)
            .map(|key| format!("{key}  {}", compact(&fields[*key])))
            .collect();
        if fields.len() > rows.len() {
            rows.push(format!("… {} more fields", fields.len() - rows.len()));
        }
        if rows.is_empty() {
            return "{}".into();
        }
        rows.join("\n")
    } else {
        compact(value)
    };
    truncate(&text, 320)
}

fn truncate(text: &str, max_chars: usize) -> String {
    let mut short = text.lines().take(6).collect::<Vec<_>>().join("\n");
    if let Some((end, _)) = short.char_indices().nth(max_chars) {
        short.truncate(end);
        short.push('…');
    } else if short.len() < text.trim_end_matches('\n').len() {
        short.push('…');
    }
    short
}

pub fn recorded_run_inputs(spans: &[crate::SpanRecord]) -> Option<Value> {
    spans
        .iter()
        .find(|span| span.parent_span_id.is_none() && span.name == "lazyhand.run")
        .and_then(|span| span.attributes.get("inputs").cloned())
}

pub fn reusable_input_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text)
            if text == "[sensitive]" || text == "[redacted]" || text.contains("[sensitive]") =>
        {
            None
        }
        Value::String(text) => Some(text.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EventKind;
    use serde_json::json;

    fn event(kind: EventKind, data: Value) -> GraphEvent {
        GraphEvent {
            v: 1,
            seq: 0,
            ts_ms: 0,
            trace_id: "t".into(),
            run_id: "r".into(),
            span_id: "s".into(),
            parent_span_id: None,
            event: kind,
            data,
        }
    }

    #[test]
    fn activity_formats_live_step_and_agent_progress() {
        let step = format_activity_line(
            &event(EventKind::StepStarted, json!({"name": "collect"})),
            false,
        )
        .unwrap();
        assert_eq!(step.text, "Step · collect");
        let overridden = format_activity_line(
            &event(
                EventKind::StepFinished,
                json!({
                    "name": "collect",
                    "status": "ok",
                    "input_overridden": true,
                    "input_original": {"n": 1},
                    "input_override": {"n": 2}
                }),
            ),
            false,
        )
        .unwrap();
        assert!(
            overridden.text.contains("OVERRIDDEN"),
            "{}",
            overridden.text
        );
        let detail = format_activity_line(
            &event(
                EventKind::StepFinished,
                json!({
                    "name": "collect",
                    "status": "ok",
                    "input_overridden": true,
                    "input_original": {"n": 1},
                    "input_override": {"n": 2}
                }),
            ),
            true,
        )
        .unwrap();
        assert!(detail.text.contains("Original"), "{}", detail.text);
        let think = format_activity_line(
            &event(
                EventKind::AgentProgress,
                json!({"kind": "thinking", "text": "reading mail"}),
            ),
            false,
        )
        .unwrap();
        assert_eq!(think.level, ActivityLevel::Message);
        assert!(think.text.contains("reading mail"), "{}", think.text);
        let call = format_activity_line(
            &event(
                EventKind::AgentProgress,
                json!({"kind": "tool", "text": "fs.read", "arguments": {"path": "note.txt"}}),
            ),
            false,
        )
        .unwrap();
        assert!(call.text.contains("fs.read"), "{}", call.text);
        assert!(reusable_input_text(&json!("[sensitive]")).is_none());
        assert_eq!(reusable_input_text(&json!("ok")).as_deref(), Some("ok"));
    }
}
