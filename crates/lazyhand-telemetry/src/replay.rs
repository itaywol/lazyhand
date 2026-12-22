use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::events::span_to_workflow;
use crate::{EVENT_PROTOCOL_VERSION, EventKind, SpanRecord, TelemetryError, WorkflowEvent};

#[derive(Deserialize)]
#[serde(untagged)]
enum Record {
    Event(WorkflowEvent),
    Span(SpanRecord),
}

/// Read workflow events or reconstruct them from a saved span trace.
pub fn read_events(path: &Path) -> Result<Vec<WorkflowEvent>, TelemetryError> {
    let mut events = Vec::new();
    let mut spans = Vec::new();
    for (index, line) in BufReader::new(File::open(path)?).lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let invalid =
            |why: &str| TelemetryError::Events(format!("{}:{}: {why}", path.display(), index + 1));
        match serde_json::from_str(&line)
            .map_err(|_| invalid("invalid workflow event or span record"))?
        {
            Record::Event(event) if spans.is_empty() => {
                if event.v != EVENT_PROTOCOL_VERSION {
                    return Err(invalid(&format!(
                        "unsupported workflow event version {}",
                        event.v
                    )));
                }
                events.push(event);
            }
            Record::Span(span) if events.is_empty() => spans.push(span),
            _ => return Err(invalid("mixed span and workflow event records")),
        }
    }
    if !events.is_empty() {
        return Ok(events);
    }
    if spans.is_empty() {
        return Err(TelemetryError::Events("empty trace".into()));
    }
    replay(&spans)
}

// Spans are persisted on completion, often in the same millisecond as their
// parents. Walk parent links instead of guessing nesting from timestamps.
fn replay(spans: &[SpanRecord]) -> Result<Vec<WorkflowEvent>, TelemetryError> {
    let ids: HashSet<_> = spans.iter().map(|span| span.span_id.as_str()).collect();
    if ids.len() != spans.len() {
        return Err(TelemetryError::Events("duplicate span ID in trace".into()));
    }
    let mut children: HashMap<_, Vec<_>> = HashMap::new();
    for span in spans {
        let parent = span.parent_span_id.as_deref().filter(|id| ids.contains(id));
        children.entry(parent).or_default().push(span);
    }
    for group in children.values_mut() {
        group.sort_by_key(|s| s.start_time);
    }
    let roots = children.remove(&None).unwrap_or_default();
    let mut pending: Vec<_> = roots
        .into_iter()
        .rev()
        .map(|s| (s, false, "", None))
        .collect();
    let mut events = Vec::new();
    while let Some((span, finished, inherited, parent)) = pending.pop() {
        let run_id = if span.name == "lazyhand.run" {
            span.attributes
                .get("run.id")
                .and_then(Value::as_str)
                .unwrap_or(&span.span_id)
        } else {
            inherited
        };
        let mut nested_parent = parent;
        if let Some((event, data)) = replay_event(span, finished) {
            let start = span.start_time.timestamp_millis().max(0) as u64;
            events.push(WorkflowEvent {
                v: EVENT_PROTOCOL_VERSION,
                seq: events.len() as u64 + 1,
                ts_ms: if finished {
                    start.saturating_add(span.duration_ms)
                } else {
                    start
                },
                trace_id: span.trace_id.clone(),
                run_id: run_id.to_owned(),
                span_id: span.span_id.clone(),
                parent_span_id: parent.map(str::to_owned),
                event,
                data,
            });
            nested_parent = Some(span.span_id.as_str());
        }
        if !finished {
            pending.push((span, true, run_id, parent));
            if let Some(group) = children.remove(&Some(span.span_id.as_str())) {
                pending.extend(
                    group
                        .into_iter()
                        .rev()
                        .map(|s| (s, false, run_id, nested_parent)),
                );
            }
        }
    }
    if !children.is_empty() || events.is_empty() {
        return Err(TelemetryError::Events("invalid workflow span tree".into()));
    }
    Ok(events)
}

fn replay_event(span: &SpanRecord, finished: bool) -> Option<(EventKind, Value)> {
    let attrs = &span.attributes;
    match span.name.as_str() {
        "lazyhand.interaction" => {
            let mut data = json!(attrs);
            if finished {
                data["wait_ms"] = json!(span.duration_ms);
                Some((EventKind::InteractionResolved, data))
            } else {
                data.as_object_mut()?.remove("status");
                Some((EventKind::InteractionRequested, data))
            }
        }
        "lazyhand.approval" => {
            let mut data = json!({
                "action": attrs.get("approval.kind"),
                "target": attrs.get("target"),
                "channel": attrs.get("approval.channel"),
            });
            if finished {
                data["outcome"] = json!(attrs.get("approval.outcome"));
                data["wait_ms"] = json!(attrs.get("wait_ms"));
                if let Some(source) = attrs.get("approval.source") {
                    data["source"] = json!(source);
                }
                Some((EventKind::ApprovalResolved, data))
            } else {
                Some((EventKind::ApprovalRequested, data))
            }
        }
        "lazyhand.log" if !finished => {
            if let Some(fields) = attrs.get("fields")
                && fields.get("check.name").is_some()
            {
                return Some((
                    EventKind::CheckRecorded,
                    json!({
                        "name": fields["check.name"],
                        "passed": fields["check.passed"],
                    }),
                ));
            }
            Some((EventKind::LogEmitted, json!(attrs)))
        }
        _ => span_to_workflow(&span.name, finished, span.status, span.duration_ms, attrs),
    }
}
