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
    pub seq: u64,
    pub kind: LiveKind,
    pub payload: Value,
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
        let payload = serde_json::to_value(event).unwrap_or(Value::Null);
        let _ = sender.send(LiveEvent {
            seq: event.seq,
            kind: LiveKind::Workflow,
            payload,
        });
        if event.event == EventKind::InteractionRequested {
            let _ = sender.send(LiveEvent {
                seq: event.seq,
                kind: LiveKind::Interaction,
                payload: event.data.clone(),
            });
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
            let _ = fs::remove_file(self.path(&record.id));
        }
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
