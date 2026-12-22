use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use lazyhand_telemetry::{EventKind, TelemetryError, WorkflowEvent};
use serde_json::Value;
use tokio::sync::broadcast;

use crate::runs::RunPhase;
use crate::runs::RunRecord;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveKind {
    Workflow,
    Interaction,
}

#[derive(Debug, Clone)]
pub struct LiveEvent {
    /// SSE `id:` for this frame. Unique and increasing across a run's stream.
    pub id: u64,
    pub kind: LiveKind,
    pub payload: Value,
}

/// Workflow event `seq` and a separate interaction frame must not share an SSE id.
/// Interaction frames use `2*seq - 1` and the workflow frame uses `2*seq`.
pub fn frames_for(event: &WorkflowEvent) -> Vec<LiveEvent> {
    let workflow_id = event.seq.saturating_mul(2);
    let mut frames = Vec::new();
    if event.event == EventKind::InteractionRequested && workflow_id > 0 {
        frames.push(LiveEvent {
            id: workflow_id - 1,
            kind: LiveKind::Interaction,
            payload: event.data.clone(),
        });
    }
    frames.push(LiveEvent {
        id: workflow_id,
        kind: LiveKind::Workflow,
        payload: serde_json::to_value(event).unwrap_or(Value::Null),
    });
    frames
}

pub struct EventLog {
    dir: PathBuf,
    live: Mutex<std::collections::HashMap<String, broadcast::Sender<LiveEvent>>>,
}

impl EventLog {
    pub fn new(dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&dir);
        Self {
            dir,
            live: Mutex::new(std::collections::HashMap::new()),
        }
    }

    pub fn append(&self, event: &WorkflowEvent) -> Result<(), TelemetryError> {
        let path = self.path(&event.run_id);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let line = serde_json::to_string(event)?;
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        writeln!(file, "{line}")?;
        file.flush()?;

        let sender = self.sender(&event.run_id);
        for frame in frames_for(event) {
            let _ = sender.send(frame);
        }
        Ok(())
    }

    pub fn read(&self, run_id: &str) -> Vec<WorkflowEvent> {
        let Ok(text) = fs::read_to_string(self.path(run_id)) else {
            return Vec::new();
        };
        text.lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    pub fn exists(&self, run_id: &str) -> bool {
        self.path(run_id).is_file()
    }

    pub fn subscribe(&self, run_id: &str) -> broadcast::Receiver<LiveEvent> {
        self.sender(run_id).subscribe()
    }

    /// Drop event files for finished runs outside the newest `retention` records.
    pub fn prune(&self, records: &[RunRecord], retention: u32) {
        let mut finished: Vec<&RunRecord> = records
            .iter()
            .filter(|record| record.status != RunPhase::Running)
            .collect();
        finished.sort_by_key(|record| record.started_at_ms);
        let keep = retention as usize;
        if finished.len() <= keep {
            return;
        }
        let drop_count = finished.len() - keep;
        for record in &finished[..drop_count] {
            self.drop_run(&record.id);
        }
    }

    pub fn drop_run(&self, run_id: &str) {
        let _ = fs::remove_file(self.path(run_id));
        self.live
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .remove(run_id);
    }

    fn path(&self, run_id: &str) -> PathBuf {
        self.dir.join(format!("{run_id}.jsonl"))
    }

    fn sender(&self, run_id: &str) -> broadcast::Sender<LiveEvent> {
        let mut live = self.live.lock().unwrap_or_else(|err| err.into_inner());
        live.entry(run_id.to_string())
            .or_insert_with(|| broadcast::channel(256).0)
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lazyhand_telemetry::EventKind;
    use serde_json::json;

    #[test]
    fn interaction_frames_do_not_reuse_the_workflow_id() {
        let event = WorkflowEvent {
            v: 1,
            seq: 4,
            ts_ms: 1,
            trace_id: "t".into(),
            run_id: "r".into(),
            span_id: "s".into(),
            parent_span_id: None,
            event: EventKind::InteractionRequested,
            data: json!({"prompt": "go"}),
        };
        let frames = frames_for(&event);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].id, 7);
        assert_eq!(frames[0].kind, LiveKind::Interaction);
        assert_eq!(frames[1].id, 8);
        assert_eq!(frames[1].kind, LiveKind::Workflow);
        assert!(frames[0].id < frames[1].id);

        let plain = WorkflowEvent {
            event: EventKind::RunStarted,
            seq: 1,
            data: json!({}),
            ..event
        };
        let frames = frames_for(&plain);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].id, 2);
    }
}
