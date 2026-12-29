mod log;

pub use log::{ActivityLog, ActivityRow, StepSummary};
use serde_json::Value;

use crate::{EventKind, GraphEvent, RunFinishedStatus};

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
    if event.event == EventKind::AgentProgress {
        let d = &event.data;
        let text = d["text"].as_str().filter(|text| !text.is_empty())?;
        let kind = d["kind"].as_str().unwrap_or("text");
        let (summary, detail) = if kind == "tool" {
            let args = d
                .get("arguments")
                .filter(|v| !v.is_null())
                .and_then(|v| serde_json::to_string_pretty(v).ok());
            (format!("Tool · {text}"), args)
        } else {
            let label = if kind == "thinking" {
                "Reasoning"
            } else {
                "Writing"
            };
            let summary = match d["prompt"].as_str() {
                Some(prompt) if !prompt.is_empty() => format!("{label} · {prompt}"),
                _ => label.to_owned(),
            };
            (summary, Some(text.to_owned()))
        };
        return Some(ActivityEntry {
            kind: ActivityLevel::Message,
            summary,
            collapsed: detail.is_some(),
            detail,
            repeat_count: 1,
        });
    }
    let mut line = format_activity_line(event, true)?;
    if event.data["status"] == "error"
        && matches!(
            event.event,
            EventKind::CapabilityFinished
                | EventKind::JudgeFinished
                | EventKind::McpFinished
                | EventKind::AgentEnd
        )
    {
        line.level = ActivityLevel::Error;
    }
    let mut summary = format_activity_line(event, false)
        .map(|line| line.text)
        .unwrap_or_else(|| line.text.clone());
    let mut detail = line
        .json
        .or_else(|| (line.text != summary && !line.text.is_empty()).then_some(line.text.clone()));
    if line.level == ActivityLevel::Result {
        summary = summary.lines().collect::<Vec<_>>().join(" · ");
    }
    if matches!(line.level, ActivityLevel::Result | ActivityLevel::Message)
        && (summary.contains('\n') || summary.chars().count() > 100)
    {
        let mut short: String = summary
            .lines()
            .find(|s| !s.trim().is_empty())
            .unwrap_or_default()
            .chars()
            .take(96)
            .collect();
        short.push('…');
        detail.get_or_insert(summary);
        summary = short;
    }
    Some(ActivityEntry {
        kind: line.level,
        summary,
        collapsed: detail.is_some(),
        detail,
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
                "warn" | "warning" => ActivityLevel::Warn,
                _ => ActivityLevel::Message,
            };
            line(level, text)
        }),
        EventKind::RunStarted if event.is_root_run() && detailed => Some(line(
            ActivityLevel::Detail,
            format!("Inputs  {}", d["inputs"]),
        )),
        EventKind::RunFinished if event.is_root_finished() => run_result(event),
        EventKind::InteractionResolved => interaction_result(d),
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
            let mut text = format!("Status: {status}");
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
                format!("Evaluate {prompt} via {provider}"),
            )
        }),
        EventKind::JudgeFinished if detailed => d["prompt"].as_str().map(|prompt| {
            let status = d["status"].as_str().unwrap_or("ok");
            line(ActivityLevel::Detail, format!("judge {prompt} {status}"))
        }),
        EventKind::AgentStart => d["prompt"]
            .as_str()
            .map(|prompt| line(ActivityLevel::Message, format!("Agent · {prompt}"))),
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
            let stop = d["stop_reason"]
                .as_str()
                .or_else(|| d["status"].as_str())
                .unwrap_or("finished");
            line(ActivityLevel::Message, format!("Agent · {prompt} · {stop}"))
        }),
        EventKind::McpCall | EventKind::McpList | EventKind::McpSearch => {
            let server = d["server"].as_str().unwrap_or("mcp");
            let tool = match event.event {
                EventKind::McpList => "list tools",
                EventKind::McpSearch => "search tools",
                _ => d["tool"].as_str().unwrap_or("call"),
            };
            Some(line(
                ActivityLevel::Message,
                format!("MCP · {server} · {tool}"),
            ))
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

fn run_result(event: &GraphEvent) -> Option<ActivityLine> {
    let outputs = &event.data["outputs"];
    let status = event.root_finished_status();
    let empty = outputs.is_null() || outputs.as_object().is_some_and(|obj| obj.is_empty());
    let title = match status {
        Some(RunFinishedStatus::Cancelled) => "Run cancelled",
        Some(RunFinishedStatus::Error | RunFinishedStatus::Interrupted) if !empty => {
            "Partial result"
        }
        Some(RunFinishedStatus::Ok) if empty => "Run completed · No output",
        _ if empty => return None,
        _ => "Result",
    };
    if empty {
        return Some(line(ActivityLevel::Result, title));
    }
    Some(ActivityLine {
        level: ActivityLevel::Result,
        text: format!("{title} · {}", result_summary(outputs)),
        json: serde_json::to_string_pretty(outputs).ok(),
    })
}

fn result_summary(outputs: &Value) -> String {
    let text = |key: &str| {
        outputs
            .get(key)
            .and_then(Value::as_str)
            .or_else(|| outputs.get("result")?.get(key)?.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let mut parts = Vec::new();
    if let Some(status) = text("status") {
        parts.push(status.to_owned());
    }
    if let Some(summary) = ["error", "reason", "summary", "message", "result"]
        .into_iter()
        .find_map(text)
    {
        parts.push(summary.to_owned());
    }
    if let Some(next) = text("next_step") {
        parts.push(format!("Next: {next}"));
    }
    if parts.is_empty() {
        preview(outputs)
    } else {
        parts.join(" · ")
    }
}

fn interaction_result(data: &Value) -> Option<ActivityLine> {
    let kind = data["kind"].as_str()?;
    let status = data["status"].as_str()?;
    let (level, summary) = match (kind, status) {
        ("plan_review", "accept") => (ActivityLevel::Pass, "Plan accepted"),
        ("plan_review", "deny") if data["has_feedback"] == true => {
            (ActivityLevel::Message, "Plan changes requested")
        }
        ("plan_review", "deny") => (ActivityLevel::Message, "Plan declined"),
        ("user_input", "answered") => (ActivityLevel::Message, "Answer received"),
        ("user_input" | "plan_review", "timeout") => (
            ActivityLevel::Warn,
            "Request timed out · No response received",
        ),
        ("user_input" | "plan_review", "unavailable") => {
            (ActivityLevel::Warn, "Could not request input")
        }
        ("user_input", "cancelled") => (ActivityLevel::Message, "Input cancelled"),
        _ => return None,
    };
    Some(line(level, summary))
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
    fn activity_generation_updates_the_active_agent_without_adding_rows() {
        use EventKind::*;
        let mut log = ActivityLog::default();
        log.event(&event(AgentStart, json!({"prompt":"plan"})));
        for bytes in [5, 3000] {
            let mut update = event(
                AgentProgress,
                json!({"kind":"generation","prompt":"plan","bytes":bytes}),
            );
            update.parent_span_id = Some("s".into());
            log.event(&update);
            assert_eq!(log.entries().len(), 1);
            assert!(log.entries()[0].summary.contains(&format!("{bytes} bytes")));
        }
        log.event(&event(AgentEnd, json!({"status":"ok"})));
        assert_eq!(log.entries()[0].summary, "Done · Agent · plan");
    }

    #[test]
    fn calls_update_in_place_and_failed_invocations_surface_outside_the_step() {
        use EventKind::*;
        let mut log = ActivityLog::default();
        log.event(&event(StepStarted, json!({"name":"collect"})));
        for (kind, id, data) in [
            (AgentStart, "agent", json!({"prompt":"plan"})),
            (
                AgentEnd,
                "agent",
                json!({"status":"ok","duration_ms":240,"model":"planner"}),
            ),
            (
                CapabilityStarted,
                "cmd",
                json!({"action":"shell.run","target":"test"}),
            ),
            (
                CapabilityFinished,
                "cmd",
                json!({"status":"ok","exit_code":2}),
            ),
            (AgentStart, "review", json!({"prompt":"qa"})),
            (
                AgentEnd,
                "review",
                json!({"status":"error","stop_reason":"timeout"}),
            ),
        ] {
            let mut e = event(kind, data);
            e.span_id = id.into();
            e.parent_span_id = Some("s".into());
            log.event(&e);
        }
        assert_eq!(log.entries().len(), 4);
        let rows = log.rows(false);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].step.unwrap().count, 1);
        assert_eq!(
            log.entries()[rows[1].index].summary,
            "Exit 2 · shell.run test"
        );
        assert_eq!(
            log.entries()[rows[2].index].summary,
            "Timed out · Agent · qa"
        );
        log.entries_mut()[0].collapsed = false;
        let expanded = log.rows(false);
        assert_eq!(expanded.len(), 4);
        let call = &log.entries()[expanded[1].index];
        assert_eq!(call.summary, "Done · Agent · plan");
        assert!(call.collapsed && call.detail.as_deref().unwrap().contains("240ms"));
    }

    #[test]
    fn results_lead_with_the_outcome_and_keep_the_full_payload_for_expansion() {
        let result = |data| activity_entry(&event(EventKind::RunFinished, data)).unwrap();
        let blocked = result(json!({"status":"ok","outputs":{
            "audit":[0,1,2], "result":{"status":"blocked","reason":"Tests failed"},
            "next_step":"Review the failing case"
        }}));
        assert_eq!(
            blocked.summary,
            "Result · blocked · Tests failed · Next: Review the failing case"
        );
        assert!(blocked.collapsed && blocked.detail.unwrap().contains("audit"));
        let empty = result(json!({"status":"ok","outputs":{}}));
        assert_eq!(empty.summary, "Run completed · No output");
        assert!(empty.detail.is_none());
        assert_eq!(
            result(json!({"status":"cancelled"})).summary,
            "Run cancelled"
        );
        assert!(
            activity_entry(&event(EventKind::RunFinished, json!({"status":"error"}))).is_none()
        );
    }

    #[test]
    fn waiting_steps_clear_on_resolution_without_repeating_sensitive_input() {
        let mut log = ActivityLog::default();
        log.event(&event(EventKind::StepStarted, json!({"name":"confirm"})));
        let mut question = event(
            EventKind::InteractionRequested,
            json!({"kind":"user_input","secret":true}),
        );
        question.span_id = "ask".into();
        question.parent_span_id = Some("s".into());
        log.event(&question);
        assert_eq!(log.rows(false)[0].step.unwrap().pending, 1);
        question.event = EventKind::InteractionResolved;
        question.data = json!({"kind":"user_input","status":"answered","value":"private-value"});
        log.event(&question);
        assert_eq!(log.rows(false)[0].step.unwrap().pending, 0);
        assert_eq!(log.entries()[1].summary, "Answer received");
        assert!(log.entries()[1].detail.is_none());
        let timeout = event(
            EventKind::InteractionResolved,
            json!({"kind":"plan_review","status":"timeout"}),
        );
        log.event(&timeout);
        assert_eq!(log.rows(false).len(), 2);
        assert_eq!(log.entries()[2].kind, ActivityLevel::Warn);
    }

    #[test]
    fn activity_stream_preserves_deltas_and_separates_turns_prompts_and_spans() {
        use EventKind::*;
        let mut log = ActivityLog::default();
        let delta = |parent: &str, prompt: &str, kind: &str, text: &str| {
            let mut e = event(
                AgentProgress,
                json!({"kind":kind,"text":text,"prompt":prompt}),
            );
            e.parent_span_id = Some(parent.to_owned());
            e
        };
        log.event(&delta("a", "plan", "thinking", "Hello"));
        log.entries_mut()[0].collapsed = false;
        for text in [" ", "世", "界", "!", "!", "\n", "Next."] {
            log.event(&delta("a", "plan", "thinking", text));
        }
        log.event(&delta("a", "plan", "text", "Result"));
        log.event(&delta("a", "plan", "text", " one"));
        log.event(&delta("b", "plan", "text", "Result"));
        log.event(&delta("b", "edit", "text", "Result"));
        log.event(&event(AgentTurn, json!({"turn":2})));
        log.event(&delta("b", "edit", "text", "Result"));
        let rows = log.entries();
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0].detail.as_deref(), Some("Hello 世界!!\nNext."));
        assert!(!rows[0].collapsed);
        assert_eq!(rows[1].detail.as_deref(), Some("Result one"));
        assert!(rows[1].collapsed);
        assert_eq!(rows[2].summary, "Writing · plan");
        assert_eq!(rows[3].summary, "Writing · edit");
        assert_eq!(rows[5].summary, "Writing · edit");
    }

    #[test]
    fn activity_groups_interleaved_steps_by_span_and_keeps_diagnostics_visible() {
        use EventKind::*;
        let mut log = ActivityLog::default();
        for (kind, span, parent, data) in [
            (StepStarted, "a", "root", json!({"name":"first"})),
            (StepStarted, "b", "root", json!({"name":"second"})),
            (OutputMessage, "one", "a", json!({"message":"same"})),
            (OutputMessage, "two", "b", json!({"message":"same"})),
            (
                LogEmitted,
                "warn",
                "a",
                json!({"level":"warn","message":"check this"}),
            ),
            (
                CapabilityFinished,
                "failure",
                "b",
                json!({"action":"fs.read","status":"error"}),
            ),
            (ApprovalResolved, "choice", "a", json!({"outcome":"denied"})),
        ] {
            let mut e = event(kind, data);
            e.span_id = span.into();
            e.parent_span_id = Some(parent.into());
            log.event(&e);
        }
        let indices = |log: &ActivityLog, details| {
            log.rows(details)
                .into_iter()
                .map(|r| r.index)
                .collect::<Vec<_>>()
        };
        assert_eq!(indices(&log, false), [0, 1, 4, 5, 6]);
        log.entries_mut()[0].collapsed = false;
        assert_eq!(indices(&log, false), [0, 2, 1, 4, 5, 6]);
        assert_eq!(indices(&log, true), [0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(log.parent(3), Some(1));
    }

    #[test]
    fn step_finish_updates_the_existing_row_and_keeps_errors_visible() {
        let mut log = ActivityLog::default();
        log.event(&event(EventKind::StepStarted, json!({"name":"collect"})));
        log.event(&event(
            EventKind::LogEmitted,
            json!({"level":"error","message":"missing key"}),
        ));
        log.event(&event(
            EventKind::StepFinished,
            json!({"name":"collect","status":"error"}),
        ));
        let rows = log.entries();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].kind, ActivityLevel::Error);
        assert!(rows[0].collapsed);
        assert_eq!(rows[1].summary, "missing key");
        assert!(!rows[1].collapsed);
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
