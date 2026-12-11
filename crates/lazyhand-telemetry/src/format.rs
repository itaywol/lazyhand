use std::collections::{BTreeMap, HashSet};

use serde_json::Value;

use crate::recorder::{SpanRecord, SpanStatus};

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

    let mut out = String::new();
    if let Some(first) = spans.first() {
        out.push_str(&format!("Trace {}\n", first.trace_id));
    }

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
            if let Some(v) = span
                .attributes
                .get("provider.alias")
                .and_then(Value::as_str)
            {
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
            if let Some(v) = span
                .attributes
                .get("approval.channel")
                .and_then(Value::as_str)
            {
                parts.push(format!("channel={v}"));
            }
            if let Some(v) = span
                .attributes
                .get("approval.outcome")
                .and_then(Value::as_str)
            {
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
