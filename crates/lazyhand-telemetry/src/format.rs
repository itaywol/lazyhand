use std::collections::{BTreeMap, HashSet};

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

fn truncate_display(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = text.chars().take(keep).collect();
    out.push_str("...");
    out
}

/// One line: elapsed time, model turns (judge + agent), tool/code steps, tokens, and cost when every reported usage includes it.
pub fn format_trace_summary_line(spans: &[SpanRecord]) -> String {
    let elapsed_ms = elapsed_ms(spans);
    let mut judge_calls = 0u64;
    let mut agent_turns = 0u64;
    let mut tool_steps = 0u64;
    let mut code_steps = 0u64;
    let mut tokens = 0u64;
    let mut cost = Some(0.0f64);
    let mut saw_usage = false;

    for span in spans {
        match span.name.as_str() {
            "lazyhand.judge" => judge_calls += 1,
            "lazyhand.agent" => {
                agent_turns += span
                    .attributes
                    .get("turns_used")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
            }
            "lazyhand.capability" => tool_steps += 1,
            "lazyhand.step" => code_steps += 1,
            _ => {}
        }
        if let Some(usage) = span_usage(span) {
            saw_usage = true;
            tokens += usage.tokens;
            cost = match (cost, usage.cost) {
                (Some(total), Some(next)) => Some(total + next),
                _ => None,
            };
        }
    }
    if !saw_usage {
        cost = None;
    }

    let model_turns = judge_calls + agent_turns;
    let mut line = format!(
        "{} · {} ({} judge, {} agent) · {} · {} tokens",
        format_elapsed(elapsed_ms),
        plural(model_turns, "model turn", "model turns"),
        judge_calls,
        agent_turns,
        format_steps(tool_steps, code_steps),
        tokens
    );
    if let Some(cost) = cost {
        line.push_str(&format!(" · cost {}", format_cost(cost)));
    }
    line
}

fn elapsed_ms(spans: &[SpanRecord]) -> u64 {
    if let Some(run) = spans
        .iter()
        .find(|span| span.name == "lazyhand.run" && span.parent_span_id.is_none())
    {
        return run.duration_ms;
    }
    spans
        .iter()
        .find(|span| span.name == "lazyhand.run")
        .map(|span| span.duration_ms)
        .unwrap_or_else(|| spans.iter().map(|span| span.duration_ms).max().unwrap_or(0))
}

struct SpanUsage {
    tokens: u64,
    cost: Option<f64>,
}

fn span_usage(span: &SpanRecord) -> Option<SpanUsage> {
    if let Some(object) = span.attributes.get("usage").and_then(Value::as_object) {
        let tokens = object
            .get("input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .saturating_add(
                object
                    .get("output_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            );
        return Some(SpanUsage {
            tokens,
            cost: object.get("cost").and_then(Value::as_f64),
        });
    }
    let input = span.attributes.get("usage.input_tokens");
    let output = span.attributes.get("usage.output_tokens");
    let cost = span.attributes.get("usage.cost");
    if input.is_none() && output.is_none() && cost.is_none() {
        return None;
    }
    Some(SpanUsage {
        tokens: input
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .saturating_add(output.and_then(Value::as_u64).unwrap_or(0)),
        cost: cost.and_then(Value::as_f64),
    })
}

fn format_elapsed(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 10_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        format!("{}s", ms / 1000)
    }
}

fn format_cost(cost: f64) -> String {
    let text = format!("{cost:.6}");
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

fn format_steps(tool_steps: u64, code_steps: u64) -> String {
    if code_steps == 0 {
        plural(tool_steps, "tool step", "tool steps")
    } else {
        format!(
            "{} ({} tool, {} code)",
            plural(tool_steps + code_steps, "step", "steps"),
            tool_steps,
            code_steps
        )
    }
}

fn plural(n: u64, singular: &str, plural: &str) -> String {
    if n == 1 {
        format!("{n} {singular}")
    } else {
        format!("{n} {plural}")
    }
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
            if root.name == "lazyhand.run"
                && root.status == SpanStatus::Error
                && let Some(error) = root.attributes.get("error").and_then(Value::as_str)
            {
                out.push_str("Error: ");
                out.extend(
                    error
                        .chars()
                        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t')),
                );
                out.push('\n');
            }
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
            push_kv(&mut parts, attrs, "workflow.name", "workflow");
            if attrs.get("run.authoring").and_then(Value::as_bool) == Some(true) {
                push_kv(&mut parts, attrs, "run.id", "id");
                push_kv(&mut parts, attrs, "run.dir", "project");
            }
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
        "lazyhand.agent" | "lazyhand.judge" => {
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use chrono::Utc;
    use serde_json::{Value, json};

    use super::*;

    fn span(name: &str, duration_ms: u64, attributes: BTreeMap<String, Value>) -> SpanRecord {
        SpanRecord {
            trace_id: "trace".into(),
            span_id: name.into(),
            parent_span_id: None,
            name: name.into(),
            start_time: Utc::now(),
            duration_ms,
            status: SpanStatus::Ok,
            attributes,
            events: Vec::new(),
        }
    }

    #[test]
    fn summary_counts_model_turns_steps_tokens_and_reported_cost() {
        let run = span(
            "lazyhand.run",
            1200,
            BTreeMap::from([("workflow.name".into(), json!("root"))]),
        );
        let judge = span(
            "lazyhand.judge",
            10,
            BTreeMap::from([
                ("usage.input_tokens".into(), json!(8)),
                ("usage.output_tokens".into(), json!(2)),
                ("usage.cost".into(), json!(0.25)),
            ]),
        );
        let agent = span(
            "lazyhand.agent",
            20,
            BTreeMap::from([
                ("turns_used".into(), json!(2)),
                (
                    "usage".into(),
                    json!({ "input_tokens": 10, "output_tokens": 10, "cost": 0.25 }),
                ),
            ]),
        );
        let tool = span(
            "lazyhand.capability",
            5,
            BTreeMap::from([("action.kind".into(), json!("shell.run"))]),
        );
        let tool_two = span("lazyhand.capability", 5, BTreeMap::new());
        let line = format_trace_summary_line(&[run, judge, agent.clone(), tool.clone(), tool_two]);
        assert_eq!(
            line,
            "1.2s · 3 model turns (1 judge, 2 agent) · 2 tool steps · 30 tokens · cost 0.5"
        );

        let partial = span(
            "lazyhand.judge",
            1,
            BTreeMap::from([
                ("usage.input_tokens".into(), json!(4)),
                ("usage.output_tokens".into(), json!(1)),
            ]),
        );
        let hidden = format_trace_summary_line(&[partial, agent]);
        assert!(!hidden.contains("cost"), "{hidden}");
        assert!(hidden.contains("25 tokens"), "{hidden}");

        let code = span("lazyhand.step", 1, BTreeMap::new());
        let mixed = format_trace_summary_line(&[tool, code]);
        assert!(mixed.contains("2 steps (1 tool, 1 code)"), "{mixed}");
        assert!(!mixed.contains("cost"), "{mixed}");
    }
}
