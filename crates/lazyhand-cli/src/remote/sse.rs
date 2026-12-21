use std::collections::VecDeque;
use std::time::Duration;

use anyhow::Result;
use lazyhand_telemetry::{EventKind, WorkflowEvent};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::{RemoteClient, StreamError};

const INITIAL_BACKOFF: Duration = Duration::from_millis(200);
const MAX_BACKOFF: Duration = Duration::from_secs(2);

/// One server-sent event from `GET /v1/runs/{id}/events`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct EventEnvelope {
    pub id: Option<u64>,
    pub event: String,
    pub data: Value,
}

/// Parsed daemon stream event.
///
/// Workflow frames are the same `WorkflowEvent` values the local TUI projects.
/// `interaction` carries the prompt payload announced beside that frame.
/// `reset` means the retained log no longer contains `Last-Event-ID`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum DaemonEvent {
    Workflow { sse_id: u64, event: WorkflowEvent },
    Interaction { sse_id: u64, data: Value },
    Reset { reason: String },
}

impl DaemonEvent {
    pub(crate) fn sse_id(&self) -> Option<u64> {
        match self {
            Self::Workflow { sse_id, .. } | Self::Interaction { sse_id, .. } => Some(*sse_id),
            Self::Reset { .. } => None,
        }
    }

    pub(crate) fn is_root_finished(&self) -> bool {
        matches!(
            self,
            Self::Workflow { event, .. }
                if event.event == EventKind::RunFinished && event.parent_span_id.is_none()
        )
    }

    pub(crate) fn finish_status(&self) -> Option<&str> {
        match self {
            Self::Workflow { event, .. } if self.is_root_finished() => {
                event.data.get("status").and_then(Value::as_str)
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FollowItem {
    Connected,
    Reconnecting,
    Event(Box<DaemonEvent>),
}

pub(crate) struct EventFollow {
    client: RemoteClient,
    run_id: String,
    last_id: Option<u64>,
    cancel: CancellationToken,
    response: Option<reqwest::Response>,
    parser: SseParser,
    pending: VecDeque<DaemonEvent>,
    backoff: Duration,
    wait: bool,
    terminal: bool,
}

impl EventFollow {
    pub(crate) fn new(
        client: RemoteClient,
        run_id: String,
        last_id: Option<u64>,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            client,
            run_id,
            last_id,
            cancel,
            response: None,
            parser: SseParser::default(),
            pending: VecDeque::new(),
            backoff: INITIAL_BACKOFF,
            wait: false,
            terminal: false,
        }
    }

    pub(crate) async fn next(&mut self) -> Result<Option<FollowItem>> {
        loop {
            if self.cancel.is_cancelled() {
                return Ok(None);
            }
            if let Some(event) = self.pending.pop_front() {
                self.observe(&event);
                return Ok(Some(FollowItem::Event(Box::new(event))));
            }
            if self.terminal {
                return Ok(None);
            }
            if self.response.is_none() {
                if self.wait {
                    self.wait = false;
                    if !self.pause().await {
                        return Ok(None);
                    }
                }
                match self.client.open_events(&self.run_id, self.last_id).await {
                    Ok(response) => {
                        self.response = Some(response);
                        self.backoff = INITIAL_BACKOFF;
                        return Ok(Some(FollowItem::Connected));
                    }
                    Err(StreamError {
                        retryable: true, ..
                    }) => {
                        self.wait = true;
                        return Ok(Some(FollowItem::Reconnecting));
                    }
                    Err(err) => return Err(anyhow::anyhow!(err)),
                }
            }
            let cancel = self.cancel.clone();
            let Some(response) = self.response.as_mut() else {
                continue;
            };
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Ok(None),
                chunk = response.chunk() => chunk,
            };
            match chunk {
                Ok(Some(bytes)) => {
                    let text = String::from_utf8_lossy(&bytes);
                    self.pending.extend(self.parser.push(&text));
                }
                Ok(None) | Err(_) => {
                    self.response = None;
                    self.parser.reset();
                    if self.terminal {
                        return Ok(None);
                    }
                    self.wait = true;
                    return Ok(Some(FollowItem::Reconnecting));
                }
            }
        }
    }

    fn observe(&mut self, event: &DaemonEvent) {
        if let Some(id) = event.sse_id() {
            self.last_id = Some(self.last_id.map(|prev| prev.max(id)).unwrap_or(id));
        }
        if event.is_root_finished() {
            self.terminal = true;
        }
    }

    async fn pause(&mut self) -> bool {
        let delay = self.backoff;
        self.backoff = (self.backoff * 2).min(MAX_BACKOFF);
        tokio::select! {
            _ = self.cancel.cancelled() => false,
            _ = tokio::time::sleep(delay) => true,
        }
    }
}

#[derive(Default)]
struct SseParser {
    buf: String,
}

impl SseParser {
    fn push(&mut self, chunk: &str) -> Vec<DaemonEvent> {
        self.buf.push_str(chunk);
        let mut events = Vec::new();
        while let Some(index) = self.buf.find("\n\n") {
            let block = self.buf[..index].to_string();
            self.buf.drain(..index + 2);
            if let Some(event) = parse_block(&block).and_then(EventEnvelope::into_daemon_event) {
                events.push(event);
            }
        }
        events
    }

    fn reset(&mut self) {
        self.buf.clear();
    }
}

fn parse_block(block: &str) -> Option<EventEnvelope> {
    let mut id = None;
    let mut event = "message".to_string();
    let mut data = String::new();
    for line in block.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("id:") {
            id = rest.trim().parse().ok();
        } else if let Some(rest) = line.strip_prefix("event:") {
            event = rest.trim().to_string();
        } else if let Some(rest) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest.strip_prefix(' ').unwrap_or(rest));
        }
    }
    if data.is_empty() {
        return None;
    }
    Some(EventEnvelope {
        id,
        event,
        data: serde_json::from_str(&data).ok()?,
    })
}

impl EventEnvelope {
    fn into_daemon_event(self) -> Option<DaemonEvent> {
        match self.event.as_str() {
            "interaction" => Some(DaemonEvent::Interaction {
                sse_id: self.id.unwrap_or(0),
                data: self.data,
            }),
            "reset" => Some(DaemonEvent::Reset {
                reason: self
                    .data
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("retention")
                    .to_string(),
            }),
            _ => {
                let event = serde_json::from_value(self.data).ok()?;
                Some(DaemonEvent::Workflow {
                    sse_id: self.id.unwrap_or(0),
                    event,
                })
            }
        }
    }
}

#[cfg(test)]
mod parse_tests {
    use super::SseParser;

    #[test]
    fn parser_reads_workflow_interaction_reset_and_a_split_chunk() {
        let mut parser = SseParser::default();
        let first = parser.push(
            "id: 4\ndata: {\"v\":1,\"seq\":4,\"ts_ms\":1,\"trace_id\":\"t\",\"run_id\":\"r\",\"span_id\":\"s\",\"parent_span_id\":null,\"event\":\"run.started\",\"data\":{}}\n\n\
event: interaction\nid: 4\ndata: {\"request_id\":\"r-1\",\"kind\":\"user_input\"}\n\n\
event: reset\ndata: {\"reason\":\"retention\"}\n\nid: 5\ndata: {\"v\":1",
        );
        assert_eq!(first.len(), 3);
        assert!(matches!(
            first[0],
            super::DaemonEvent::Workflow { sse_id: 4, .. }
        ));
        assert!(matches!(
            first[1],
            super::DaemonEvent::Interaction { sse_id: 4, .. }
        ));
        assert!(matches!(
            first[2],
            super::DaemonEvent::Reset { ref reason } if reason == "retention"
        ));
        let rest = parser.push(
            ",\"seq\":5,\"ts_ms\":2,\"trace_id\":\"t\",\"run_id\":\"r\",\"span_id\":\"s5\",\"parent_span_id\":null,\"event\":\"run.finished\",\"data\":{\"status\":\"ok\"}}\n\n",
        );
        assert!(rest[0].is_root_finished());
        assert_eq!(rest[0].finish_status(), Some("ok"));
    }
}
