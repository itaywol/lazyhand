use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use eventsource_stream2::{Event, EventStreamError, Eventsource};
use futures_util::StreamExt;
use lazyhand_telemetry::GraphEvent;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::{RemoteClient, StreamError};

const INITIAL_BACKOFF: Duration = Duration::from_millis(200);
const MAX_BACKOFF: Duration = Duration::from_secs(2);
/// Daemon keep-alives are 15s. Three missed intervals means the connection is dead.
const IDLE_TIMEOUT: Duration = Duration::from_secs(45);
pub(crate) const CLI_OUTAGE_LIMIT: Duration = Duration::from_secs(120);

/// Parsed daemon stream event.
///
/// Workflow frames are the same `GraphEvent` values the local TUI projects.
/// `interaction` carries the prompt payload announced beside that frame.
/// `reset` means the retained log no longer contains `Last-Event-ID`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum DaemonEvent {
    Workflow { sse_id: u64, event: GraphEvent },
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
        matches!(self, Self::Workflow { event, .. } if event.is_root_finished())
    }

    pub(crate) fn finish_status(&self) -> Option<lazyhand_telemetry::RunFinishedStatus> {
        match self {
            Self::Workflow { event, .. } => event.root_finished_status(),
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

type EventStream = Pin<
    Box<dyn futures_util::Stream<Item = Result<Event, EventStreamError<reqwest::Error>>> + Send>,
>;

pub(crate) struct EventFollow {
    client: RemoteClient,
    run_id: String,
    last_id: Option<u64>,
    cancel: CancellationToken,
    stream: Option<EventStream>,
    last_byte_ms: Arc<AtomicU64>,
    pending: VecDeque<DaemonEvent>,
    backoff: Duration,
    wait: bool,
    terminal: bool,
    outage_limit: Option<Duration>,
    outage_since: Option<std::time::Instant>,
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
            stream: None,
            last_byte_ms: Arc::new(AtomicU64::new(now_ms())),
            pending: VecDeque::new(),
            backoff: INITIAL_BACKOFF,
            wait: false,
            terminal: false,
            outage_limit: None,
            outage_since: None,
        }
    }

    pub(crate) fn with_outage_limit(mut self, limit: Duration) -> Self {
        self.outage_limit = Some(limit);
        self
    }

    fn mark_outage(&mut self) -> Result<()> {
        let Some(limit) = self.outage_limit else {
            return Ok(());
        };
        let started = *self
            .outage_since
            .get_or_insert_with(std::time::Instant::now);
        if started.elapsed() >= limit {
            anyhow::bail!(
                "daemon unreachable for run `{}`; reconnect with `lazyhand remote logs {}`",
                self.run_id,
                self.run_id
            );
        }
        Ok(())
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
            if self.stream.is_none() {
                if self.wait {
                    self.wait = false;
                    if !self.pause().await {
                        return Ok(None);
                    }
                }
                let opened = tokio::select! {
                    _ = self.cancel.cancelled() => return Ok(None),
                    opened = self.client.open_events(&self.run_id, self.last_id) => opened,
                };
                match opened {
                    Ok(response) => {
                        self.last_byte_ms.store(now_ms(), Ordering::Relaxed);
                        let last = Arc::clone(&self.last_byte_ms);
                        let bytes = ActivityStream {
                            inner: Box::pin(response.bytes_stream()),
                            last_byte_ms: last,
                        };
                        self.stream = Some(Box::pin(bytes.eventsource()));
                        self.backoff = INITIAL_BACKOFF;
                        self.outage_since = None;
                        return Ok(Some(FollowItem::Connected));
                    }
                    Err(StreamError {
                        retryable: true, ..
                    }) => {
                        self.mark_outage()?;
                        self.wait = true;
                        return Ok(Some(FollowItem::Reconnecting));
                    }
                    Err(err) => return Err(anyhow::anyhow!(err)),
                }
            }
            let idle = self.idle_remaining();
            let cancel = self.cancel.clone();
            let Some(stream) = self.stream.as_mut() else {
                continue;
            };
            let next = tokio::select! {
                _ = cancel.cancelled() => return Ok(None),
                _ = tokio::time::sleep(idle) => None,
                event = stream.next() => Some(event),
            };
            match next {
                None => {
                    if self.idle_remaining().is_zero() {
                        self.drop_stream();
                        if self.terminal {
                            return Ok(None);
                        }
                        if self.run_is_over().await? {
                            return Ok(None);
                        }
                        self.mark_outage()?;
                        self.wait = true;
                        return Ok(Some(FollowItem::Reconnecting));
                    }
                }
                Some(Some(Ok(event))) => {
                    if let Some(parsed) = parse_event(event) {
                        self.pending.push_back(parsed);
                    }
                }
                Some(Some(Err(_))) | Some(None) => {
                    self.drop_stream();
                    if self.terminal {
                        return Ok(None);
                    }
                    if self.run_is_over().await? {
                        return Ok(None);
                    }
                    self.mark_outage()?;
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

    async fn run_is_over(&mut self) -> Result<bool> {
        match self.client.run(&self.run_id).await {
            Ok(record) if record.status != "running" => {
                self.terminal = true;
                Ok(true)
            }
            Ok(_) => Ok(false),
            Err(err) => {
                let text = err.to_string();
                if text.contains("404") || text.contains("was not found") {
                    Err(err)
                } else {
                    Ok(false)
                }
            }
        }
    }

    fn drop_stream(&mut self) {
        self.stream = None;
    }

    fn idle_remaining(&self) -> Duration {
        let last = self.last_byte_ms.load(Ordering::Relaxed);
        let elapsed = now_ms().saturating_sub(last);
        IDLE_TIMEOUT.saturating_sub(Duration::from_millis(elapsed))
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

struct ActivityStream {
    inner: Pin<Box<dyn futures_util::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Send>>,
    last_byte_ms: Arc<AtomicU64>,
}

impl futures_util::Stream for ActivityStream {
    type Item = Result<bytes::Bytes, reqwest::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(bytes))) => {
                self.last_byte_ms.store(now_ms(), Ordering::Relaxed);
                Poll::Ready(Some(Ok(bytes)))
            }
            other => other,
        }
    }
}

fn parse_event(event: Event) -> Option<DaemonEvent> {
    let data: Value = serde_json::from_str(&event.data).ok()?;
    let sse_id = event.id.parse().unwrap_or(0);
    match event.event.as_str() {
        "interaction" => Some(DaemonEvent::Interaction { sse_id, data }),
        "reset" => Some(DaemonEvent::Reset {
            reason: data
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("retention")
                .to_string(),
        }),
        _ => {
            let event = serde_json::from_value(data).ok()?;
            Some(DaemonEvent::Workflow { sse_id, event })
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod parse_tests {
    use super::{Event, Eventsource, StreamExt, parse_event};

    #[tokio::test]
    async fn stream_preserves_first_interaction_id_after_utf8_bom() {
        let frame =
            "\u{feff}id: 42\r\nevent: interaction\r\ndata: {\"request_id\":\"r-1\"}\r\n\r\n";
        let mut stream =
            futures_util::stream::iter([Ok::<_, reqwest::Error>(frame.as_bytes())]).eventsource();
        let event = stream.next().await.unwrap().unwrap();
        assert!(matches!(
            parse_event(event),
            Some(super::DaemonEvent::Interaction { sse_id: 42, data }) if data["request_id"] == "r-1"
        ));
    }

    #[test]
    fn parser_reads_workflow_interaction_and_reset() {
        let workflow = parse_event(Event {
            event: "message".into(),
            data: r#"{"v":1,"seq":4,"ts_ms":1,"trace_id":"t","run_id":"r","span_id":"s","parent_span_id":null,"event":"run.started","data":{}}"#.into(),
            id: "4".into(),
            retry: None,
        })
        .unwrap();
        assert!(matches!(
            workflow,
            super::DaemonEvent::Workflow { sse_id: 4, .. }
        ));
        let interaction = parse_event(Event {
            event: "interaction".into(),
            data: r#"{"request_id":"r-1","kind":"user_input"}"#.into(),
            id: "3".into(),
            retry: None,
        })
        .unwrap();
        assert!(matches!(
            interaction,
            super::DaemonEvent::Interaction { sse_id: 3, .. }
        ));
        let reset = parse_event(Event {
            event: "reset".into(),
            data: r#"{"reason":"retention"}"#.into(),
            id: String::new(),
            retry: None,
        })
        .unwrap();
        assert!(matches!(
            reset,
            super::DaemonEvent::Reset { ref reason } if reason == "retention"
        ));
        let finished = parse_event(Event {
            event: "message".into(),
            data: r#"{"v":1,"seq":5,"ts_ms":2,"trace_id":"t","run_id":"r","span_id":"s5","parent_span_id":null,"event":"run.finished","data":{"status":"interrupted"}}"#.into(),
            id: "10".into(),
            retry: None,
        })
        .unwrap();
        assert!(finished.is_root_finished());
        assert_eq!(
            finished.finish_status(),
            Some(lazyhand_telemetry::RunFinishedStatus::Interrupted)
        );
    }
}
