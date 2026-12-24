use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use indexmap::IndexMap;
use lazyhand_format::{WorkflowPackage, Workspace};
use lazyhand_policy::{ApprovalChannel, InteractionChannel};
use lazyhand_runtime::{RunOptions, RunStatus, Runtime};
use lazyhand_secrets::Redactor;
use lazyhand_telemetry::{EventSink, GraphEvent, TelemetryError, redact_json_value};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::approvals::ApprovalHub;
use crate::events::EventLog;
use crate::registry::{ResolveError, TrustState, WorkflowRegistry};
use crate::snapshot::snapshot_workflow;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunPhase {
    Running,
    Succeeded,
    Failed,
    Cancelled,
    Interrupted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRecord {
    pub id: String,
    pub workflow: String,
    pub status: RunPhase,
    pub inputs: Value,
    pub outputs: Option<Value>,
    pub error: Option<String>,
    pub started_at_ms: u64,
    pub finished_at_ms: Option<u64>,
    pub snapshot_hash: String,
}

#[derive(Debug)]
pub enum StartError {
    NotFound,
    Ambiguous(Vec<String>),
    Quarantined(String),
    Busy { limit: u32 },
    ShuttingDown,
    BadRequest(String),
    Internal(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StopReason {
    None,
    User,
    Shutdown,
}

struct Slot {
    record: RunRecord,
    reason: StopReason,
    cancel: Option<CancellationToken>,
}

struct RunInner {
    dir: PathBuf,
    max_concurrent: u32,
    retention: u32,
    drain: Duration,
    registry: WorkflowRegistry,
    events: Arc<EventLog>,
    approvals: Arc<ApprovalHub>,
    terminal_channel: Arc<dyn InteractionChannel>,
    runtime: Runtime,
    approval_override: Option<Arc<dyn ApprovalChannel>>,
    redactor: Redactor,
    gate: Mutex<Gate>,
    active: AtomicUsize,
    drained: Notify,
}

struct Gate {
    accepting: bool,
    runs: HashMap<String, Slot>,
}

pub struct RunDeps {
    pub state_dir: PathBuf,
    pub max_concurrent: u32,
    pub retention: u32,
    pub drain: Duration,
    pub registry: WorkflowRegistry,
    pub events: Arc<EventLog>,
    pub approvals: Arc<ApprovalHub>,
    pub terminal_channel: Arc<dyn InteractionChannel>,
    pub runtime: Runtime,
    pub approval_override: Option<Arc<dyn ApprovalChannel>>,
    pub redactor: Redactor,
}

#[derive(Clone)]
pub struct RunService {
    inner: Arc<RunInner>,
}

impl RunService {
    pub fn new(deps: RunDeps) -> Self {
        let RunDeps {
            state_dir,
            max_concurrent,
            retention,
            drain,
            registry,
            events,
            approvals,
            terminal_channel,
            runtime,
            approval_override,
            redactor,
        } = deps;
        let dir = state_dir.join("runs");
        let _ = fs::create_dir_all(&dir);
        let service = Self {
            inner: Arc::new(RunInner {
                dir,
                max_concurrent,
                retention,
                drain,
                registry,
                events,
                approvals,
                terminal_channel,
                runtime,
                approval_override,
                redactor,
                gate: Mutex::new(Gate {
                    accepting: true,
                    runs: HashMap::new(),
                }),
                active: AtomicUsize::new(0),
                drained: Notify::new(),
            }),
        };
        service.recover_interrupted();
        service
    }

    pub fn registry(&self) -> &WorkflowRegistry {
        &self.inner.registry
    }

    pub fn events(&self) -> &Arc<EventLog> {
        &self.inner.events
    }

    pub fn approvals(&self) -> &Arc<ApprovalHub> {
        &self.inner.approvals
    }

    pub fn redactor(&self) -> &Redactor {
        &self.inner.redactor
    }

    pub fn list(&self) -> Vec<RunRecord> {
        let gate = self.lock();
        let mut records: Vec<_> = gate.runs.values().map(|slot| slot.record.clone()).collect();
        records.sort_by_key(|record| std::cmp::Reverse(record.started_at_ms));
        records
    }

    pub fn get(&self, id: &str) -> Option<RunRecord> {
        self.lock().runs.get(id).map(|slot| slot.record.clone())
    }

    pub async fn start(
        &self,
        workflow: &str,
        inputs: IndexMap<String, Value>,
    ) -> Result<RunRecord, StartError> {
        let entry = match self.inner.registry.resolve(workflow) {
            Ok(entry) => entry,
            Err(ResolveError::NotFound) => return Err(StartError::NotFound),
            Err(ResolveError::Ambiguous(matches)) => return Err(StartError::Ambiguous(matches)),
        };
        if entry.trust == TrustState::Quarantined {
            return Err(StartError::Quarantined(entry.id));
        }
        let id = new_run_id();
        let stored_inputs = mask_run_inputs(
            &self.inner.redactor,
            &entry.inputs,
            serde_json::to_value(&inputs).unwrap_or(Value::Null),
        );
        self.admit(RunRecord {
            id: id.clone(),
            workflow: entry.id.clone(),
            status: RunPhase::Running,
            inputs: stored_inputs,
            outputs: None,
            error: None,
            started_at_ms: now_ms(),
            finished_at_ms: None,
            snapshot_hash: String::new(),
        })?;

        let snapshot_dir = self.snapshot_dir(&id);
        let hash = match snapshot_workflow(&entry.dir, &snapshot_dir) {
            Ok(hash) => hash,
            Err(err) => {
                self.fail_now(&id, &err);
                return Err(StartError::Internal(err));
            }
        };
        let utf8 = match camino::Utf8PathBuf::from_path_buf(snapshot_dir.clone()) {
            Ok(path) => path,
            Err(_) => {
                let message = format!("snapshot path `{}` is not UTF-8", snapshot_dir.display());
                self.fail_now(&id, &message);
                return Err(StartError::Internal(message));
            }
        };
        let pkg = match WorkflowPackage::load(&utf8) {
            Ok(pkg) => pkg,
            Err(err) => {
                let message = err.to_string();
                self.fail_now(&id, &message);
                return Err(StartError::BadRequest(message));
            }
        };
        self.set_hash(&id, &hash);
        let cancel = CancellationToken::new();
        self.store_cancel(&id, cancel.clone());

        let service = self.clone();
        let run_id = id.clone();
        let runtime = Runtime::new(
            self.inner.runtime.providers.clone(),
            Arc::clone(&self.inner.runtime.secrets),
        );
        let terminal_channel = Arc::clone(&self.inner.terminal_channel);
        let events = Arc::clone(&self.inner.events);
        let approval_override = self.inner.approval_override.clone();
        tokio::spawn(async move {
            let result = runtime
                .run(
                    &pkg,
                    RunOptions {
                        inputs,
                        cancel,
                        run_id: Some(run_id.clone()),
                        approval_channel: approval_override,
                        terminal_channel: Some(terminal_channel),
                        event_sinks: vec![Arc::new(DaemonEventSink {
                            events,
                            run_id: run_id.clone(),
                        })],
                        workspace: Workspace::discover(&entry.dir),
                        workflow_root_override: Some(snapshot_dir.clone()),
                        ..Default::default()
                    },
                )
                .await;
            service.finish(run_id, result);
        });
        self.get(&id)
            .ok_or_else(|| StartError::Internal("run disappeared".into()))
    }

    pub fn cancel(&self, id: &str) -> Result<RunRecord, StartError> {
        let mut gate = self.lock_mut();
        let Some(slot) = gate.runs.get_mut(id) else {
            return Err(StartError::NotFound);
        };
        if slot.record.status != RunPhase::Running {
            return Err(StartError::BadRequest(format!(
                "run `{id}` is {}",
                phase_name(slot.record.status)
            )));
        }
        slot.reason = StopReason::User;
        slot.record.status = RunPhase::Cancelled;
        slot.record.finished_at_ms = Some(now_ms());
        if let Some(cancel) = &slot.cancel {
            cancel.cancel();
        }
        let record = slot.record.clone();
        drop(gate);
        self.persist(&record);
        Ok(record)
    }

    pub async fn shutdown_and_drain(&self) {
        let tokens = {
            let mut gate = self.lock_mut();
            gate.accepting = false;
            let mut tokens = Vec::new();
            for slot in gate.runs.values_mut() {
                if slot.record.status == RunPhase::Running {
                    slot.reason = StopReason::Shutdown;
                    if let Some(cancel) = &slot.cancel {
                        tokens.push(cancel.clone());
                    }
                }
            }
            tokens
        };
        self.inner.approvals.close_unavailable();
        let _ = tokio::time::timeout(self.inner.drain, async {
            self.inner.approvals.wait_idle().await;
            for token in tokens {
                token.cancel();
            }
            loop {
                let notified = self.inner.drained.notified();
                if self.inner.active.load(Ordering::SeqCst) == 0 {
                    return;
                }
                notified.await;
            }
        })
        .await;
        self.mark_remaining_interrupted();
    }

    fn recover_interrupted(&self) {
        let Ok(entries) = fs::read_dir(&self.inner.dir) else {
            return;
        };
        let mut recovered = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(mut record) = serde_json::from_str::<RunRecord>(&text) else {
                continue;
            };
            if record.status == RunPhase::Running {
                record.status = RunPhase::Interrupted;
                record.finished_at_ms = Some(now_ms());
                record.error = Some("interrupted by daemon restart".into());
                self.persist(&record);
            }
            if record.status != RunPhase::Running {
                self.ensure_finished_event(&record);
            }
            recovered.push(record);
        }
        let mut gate = self.lock_mut();
        for record in recovered {
            gate.runs.insert(
                record.id.clone(),
                Slot {
                    record,
                    reason: StopReason::None,
                    cancel: None,
                },
            );
        }
        drop(gate);
        let records = self.list();
        self.prune_finished(&records);
    }

    fn admit(&self, record: RunRecord) -> Result<(), StartError> {
        let mut gate = self.lock_mut();
        if !gate.accepting {
            return Err(StartError::ShuttingDown);
        }
        let running = gate
            .runs
            .values()
            .filter(|slot| slot.record.status == RunPhase::Running)
            .count();
        if running >= self.inner.max_concurrent as usize {
            return Err(StartError::Busy {
                limit: self.inner.max_concurrent,
            });
        }
        self.inner.active.fetch_add(1, Ordering::SeqCst);
        let id = record.id.clone();
        self.persist(&record);
        gate.runs.insert(
            id,
            Slot {
                record,
                reason: StopReason::None,
                cancel: None,
            },
        );
        Ok(())
    }

    fn fail_now(&self, id: &str, message: &str) {
        let mut gate = self.lock_mut();
        let Some(slot) = gate.runs.get_mut(id) else {
            return;
        };
        slot.record.status = RunPhase::Failed;
        slot.record.error = Some(self.inner.redactor.redact(message));
        slot.record.finished_at_ms = Some(now_ms());
        let record = slot.record.clone();
        drop(gate);
        self.persist(&record);
        self.ensure_finished_event(&record);
        self.release_active();
        let _ = fs::remove_dir_all(self.snapshot_dir(id));
    }

    fn set_hash(&self, id: &str, hash: &str) {
        let mut gate = self.lock_mut();
        if let Some(slot) = gate.runs.get_mut(id) {
            slot.record.snapshot_hash = hash.to_string();
            let record = slot.record.clone();
            drop(gate);
            self.persist(&record);
        }
    }

    fn store_cancel(&self, id: &str, cancel: CancellationToken) {
        if let Some(slot) = self.lock_mut().runs.get_mut(id) {
            slot.cancel = Some(cancel);
        }
    }

    fn finish(
        &self,
        id: String,
        result: Result<lazyhand_runtime::RunResult, lazyhand_runtime::RuntimeError>,
    ) {
        let (outputs, error, runtime_status) = match result {
            Ok(result) => (
                Some(redact_json_value(&self.inner.redactor, result.outputs)),
                result.error.map(|error| self.inner.redactor.redact(&error)),
                Some(result.status),
            ),
            Err(err) => (
                None,
                Some(self.inner.redactor.redact(&err.to_string())),
                None,
            ),
        };
        let mut gate = self.lock_mut();
        let Some(slot) = gate.runs.get_mut(&id) else {
            return;
        };
        if slot.record.status == RunPhase::Running {
            slot.record.status = match slot.reason {
                StopReason::Shutdown => RunPhase::Interrupted,
                StopReason::User => RunPhase::Cancelled,
                StopReason::None => match runtime_status {
                    Some(RunStatus::Ok) => RunPhase::Succeeded,
                    Some(RunStatus::Cancelled) => RunPhase::Cancelled,
                    _ => RunPhase::Failed,
                },
            };
            slot.record.finished_at_ms = Some(now_ms());
        } else if slot.reason == StopReason::Shutdown {
            slot.record.status = RunPhase::Interrupted;
        }
        slot.record.outputs = outputs;
        if slot.record.error.is_none() {
            slot.record.error = error;
        }
        slot.cancel = None;
        let record = slot.record.clone();
        let records: Vec<_> = gate.runs.values().map(|slot| slot.record.clone()).collect();
        drop(gate);
        self.persist(&record);
        self.ensure_finished_event(&record);
        self.prune_finished(&records);
        self.release_active();
        let _ = fs::remove_dir_all(self.snapshot_dir(&id));
    }

    fn mark_remaining_interrupted(&self) {
        let mut gate = self.lock_mut();
        let mut changed = Vec::new();
        for slot in gate.runs.values_mut() {
            if slot.record.status == RunPhase::Running {
                slot.record.status = RunPhase::Interrupted;
                slot.record.finished_at_ms = Some(now_ms());
                slot.record.error = Some("interrupted during daemon shutdown".into());
                slot.cancel = None;
                changed.push(slot.record.clone());
            }
        }
        drop(gate);
        for record in &changed {
            self.persist(record);
            self.ensure_finished_event(record);
        }
    }

    fn release_active(&self) {
        let previous = self.inner.active.fetch_sub(1, Ordering::SeqCst);
        if previous == 0 {
            self.inner.active.fetch_add(1, Ordering::SeqCst);
            return;
        }
        if previous == 1 {
            self.inner.drained.notify_waiters();
        }
    }

    fn snapshot_dir(&self, id: &str) -> PathBuf {
        self.inner
            .dir
            .parent()
            .unwrap_or(&self.inner.dir)
            .join("snapshots")
            .join(id)
    }

    fn persist(&self, record: &RunRecord) {
        let path = self.inner.dir.join(format!("{}.json", record.id));
        if let Ok(body) = serde_json::to_vec_pretty(record) {
            let _ = crate::fs::write_atomic(&path, &body);
        }
    }

    fn prune_finished(&self, records: &[RunRecord]) {
        let mut finished: Vec<&RunRecord> = records
            .iter()
            .filter(|record| record.status != RunPhase::Running)
            .collect();
        finished.sort_by_key(|record| record.started_at_ms);
        let keep = self.inner.retention as usize;
        if finished.len() <= keep {
            self.inner.events.prune(records, self.inner.retention);
            return;
        }
        let drop_ids: Vec<String> = finished[..finished.len() - keep]
            .iter()
            .map(|record| record.id.clone())
            .collect();
        {
            let mut gate = self.lock_mut();
            for id in &drop_ids {
                if gate
                    .runs
                    .get(id)
                    .is_some_and(|slot| slot.record.status != RunPhase::Running)
                {
                    gate.runs.remove(id);
                }
            }
        }
        for id in &drop_ids {
            let _ = fs::remove_file(self.inner.dir.join(format!("{id}.json")));
            self.inner.events.drop_run(id);
        }
        let remaining: Vec<_> = self.list();
        self.inner.events.prune(&remaining, self.inner.retention);
    }

    fn ensure_finished_event(&self, record: &RunRecord) {
        if record.status == RunPhase::Running {
            return;
        }
        let existing = self.inner.events.read(&record.id);
        if existing
            .iter()
            .any(|event| event.event == lazyhand_telemetry::EventKind::RunFinished)
        {
            return;
        }
        let seq = existing.last().map(|event| event.seq + 1).unwrap_or(1);
        let trace_id = existing
            .first()
            .map(|event| event.trace_id.clone())
            .unwrap_or_else(|| record.id.clone());
        let span_id = existing
            .iter()
            .find(|event| event.event == lazyhand_telemetry::EventKind::RunStarted)
            .map(|event| event.span_id.clone())
            .unwrap_or_else(|| record.id.clone());
        let mut data = json!({
            "status": phase_name(record.status),
            "workflow": record.workflow,
        });
        if let Some(error) = &record.error {
            data["error"] = json!(self.inner.redactor.redact(error));
        }
        let event = lazyhand_telemetry::GraphEvent {
            v: lazyhand_telemetry::EVENT_PROTOCOL_VERSION,
            seq,
            ts_ms: now_ms(),
            trace_id,
            run_id: record.id.clone(),
            span_id,
            parent_span_id: None,
            event: lazyhand_telemetry::EventKind::RunFinished,
            data,
        };
        let _ = self.inner.events.append(&event);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Gate> {
        self.inner
            .gate
            .lock()
            .unwrap_or_else(|err| err.into_inner())
    }

    fn lock_mut(&self) -> std::sync::MutexGuard<'_, Gate> {
        self.lock()
    }
}

struct DaemonEventSink {
    events: Arc<EventLog>,
    run_id: String,
}

impl EventSink for DaemonEventSink {
    fn emit(&self, event: &GraphEvent) -> Result<(), TelemetryError> {
        if event.event == lazyhand_telemetry::EventKind::RunFinished && event.run_id == self.run_id
        {
            return Ok(());
        }
        self.events.append(event)
    }
}

fn mask_run_inputs(redactor: &Redactor, schema: &Value, mut inputs: Value) -> Value {
    if let Some(object) = inputs.as_object_mut()
        && let Some(properties) = schema.get("properties").and_then(Value::as_object)
    {
        for (name, spec) in properties {
            if spec.get("sensitive").and_then(Value::as_bool) != Some(true) {
                continue;
            }
            let Some(value) = object.get_mut(name) else {
                continue;
            };
            if let Some(text) = value.as_str() {
                redactor.register_sensitive(text);
            }
            *value = json!("[sensitive]");
        }
    }
    redact_json_value(redactor, inputs)
}

fn new_run_id() -> String {
    let generated = Uuid::new_v4().simple().to_string();
    generated[..12.min(generated.len())].to_string()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

fn phase_name(phase: RunPhase) -> &'static str {
    match phase {
        RunPhase::Running => "running",
        RunPhase::Succeeded => "succeeded",
        RunPhase::Failed => "failed",
        RunPhase::Cancelled => "cancelled",
        RunPhase::Interrupted => "interrupted",
    }
}

pub fn redact_record(redactor: &Redactor, mut record: RunRecord) -> RunRecord {
    record.inputs = redact_json_value(redactor, record.inputs);
    if let Some(outputs) = record.outputs {
        record.outputs = Some(redact_json_value(redactor, outputs));
    }
    if let Some(error) = record.error {
        record.error = Some(redactor.redact(&error));
    }
    record
}

pub fn busy_body(limit: u32) -> Value {
    json!({
        "error": "too_many_requests",
        "message": format!("max_concurrent_runs ({limit}) reached"),
    })
}
