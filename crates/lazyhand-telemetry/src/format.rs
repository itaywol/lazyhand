use std::collections::{BTreeMap, HashSet};
use std::io::IsTerminal;

use serde_json::Value;

use crate::recorder::{SpanRecord, SpanStatus};

const DISPLAY_CHARS: usize = 72;

/// Join shell arguments into one short display string.
pub fn format_shell_args_display(args: &[impl AsRef<str>]) -> String {
    truncate_display(
        &args
            .iter()
            .map(|arg| arg.as_ref())
            .collect::<Vec<_>>()
            .join(" "),
        DISPLAY_CHARS,
    )
}

/// Print a one-line progress note on stderr when it is a terminal.
/// Stdout is left untouched so structured run output stays clean.
pub fn emit_tty_progress(line: &str) {
    if std::io::stderr().is_terminal() {
        eprintln!("{line}");
    }
}

fn truncate_display(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = text.chars().take(keep).collect();
    out.push_str("...");
    out
}

/// Render recorded spans as an indented ASCII/Unicode tree.
pub fn format_trace_tree(spans: &[SpanRecord]) -> String {
    if spans.is_empty() {
        return "(empty trace)\n".to_string();
    }

    let mut children: BTreeMap<Option<String>, Vec<&SpanRecord>> = BTreeMap::new();
    let known_ids: HashSet<&str> = spans.iter().map(|s| s.span_id.as_str()).collect();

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

    let mut out = format!("Trace {}\n", spans[0].trace_id);
    if let Some(roots) = children.get(&None) {
        for (idx, root) in roots.iter().enumerate() {
            render_node(root, "", idx + 1 == roots.len(), &children, &mut out);
        }
    }
    out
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

fn push_kv(parts: &mut Vec<String>, attrs: &BTreeMap<String, Value>, key: &str, label: &str) {
    if let Some(v) = attrs.get(key) {
        let formatted = match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        if label.is_empty() {
            parts.push(formatted);
        } else {
            parts.push(format!("{label}={formatted}"));
        }
    }
}

fn summarize_span(span: &SpanRecord) -> String {
    let attrs = &span.attributes;
    let mut parts = Vec::new();

    match span.name.as_str() {
        "lazyhand.run" => {
            push_kv(&mut parts, attrs, "harness.name", "harness");
            push_kv(&mut parts, attrs, "run.mode", "mode");
            push_kv(&mut parts, attrs, "strict_mode", "strict");
        }
        "lazyhand.step" => push_kv(&mut parts, attrs, "step.name", "step"),
        "lazyhand.capability" => {
            push_kv(&mut parts, attrs, "action.kind", "");
            push_kv(&mut parts, attrs, "target", "target");
            if attrs.get("action.kind").and_then(Value::as_str) == Some("shell.run")
                && let Some(args) = attrs.get("args")
            {
                let display = format_shell_args_value(args);
                if !display.is_empty() {
                    parts.push(format!("args={display}"));
                }
            }
            push_kv(&mut parts, attrs, "verdict", "verdict");
            push_kv(&mut parts, attrs, "exit_code", "exit");
        }
        "lazyhand.judge" => {
            push_kv(&mut parts, attrs, "prompt.name", "prompt");
            push_kv(&mut parts, attrs, "provider.alias", "provider");
            push_kv(&mut parts, attrs, "model", "model");
            push_kv(&mut parts, attrs, "answers", "answers");
        }
        "lazyhand.approval" => {
            push_kv(&mut parts, attrs, "approval.channel", "channel");
            push_kv(&mut parts, attrs, "approval.outcome", "outcome");
            if let Some(v) = attrs.get("wait_ms").and_then(Value::as_u64) {
                parts.push(format!("wait={v}ms"));
            }
        }
        "lazyhand.log" => {
            if let Some(lvl) = attrs.get("level").and_then(Value::as_str) {
                parts.push(format!("[{lvl}]"));
            }
            push_kv(&mut parts, attrs, "message", "");
            if let Some(fields) = attrs.get("fields").and_then(Value::as_object) {
                let rendered = format_log_fields(fields);
                if !rendered.is_empty() {
                    parts.push(rendered);
                }
            }
        }
        "lazyhand.module" => push_kv(&mut parts, attrs, "module.name", "module"),
        _ => {}
    }

    if parts.is_empty() {
        String::new()
    } else {
        format!("  {}", parts.join(" "))
    }
}

fn format_shell_args_value(value: &Value) -> String {
    match value {
        Value::Array(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|item| match item {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .collect();
            format_shell_args_display(&parts)
        }
        Value::String(s) => format_shell_args_display(std::slice::from_ref(s)),
        other => truncate_display(&other.to_string(), DISPLAY_CHARS),
    }
}

fn format_log_fields(fields: &serde_json::Map<String, Value>) -> String {
    if fields.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = fields
        .iter()
        .map(|(key, value)| format!("{key} = {}", format_field_value(value)))
        .collect();
    format!("{{ {} }}", parts.join(", "))
}

fn format_field_value(value: &Value) -> String {
    let raw = match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    truncate_display(&raw, 60)
}
