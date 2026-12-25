use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use lazyhand_policy::{
    InteractionChannel, InteractionPayload, InteractionRequest, InteractionResponse, PromptEnd,
};
use tokio::sync::{Notify, oneshot};

struct Pending {
    request: InteractionRequest,
    tx: oneshot::Sender<InteractionResponse>,
}

pub struct ApprovalHub {
    pending: Mutex<HashMap<String, Pending>>,
    closed: AtomicBool,
    in_flight: AtomicUsize,
    idle: Notify,
}

impl ApprovalHub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            pending: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
            in_flight: AtomicUsize::new(0),
            idle: Notify::new(),
        })
    }

    pub fn get(&self, id: &str) -> Option<InteractionRequest> {
        self.pending
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get(id)
            .map(|item| item.request.clone())
    }

    pub fn list(&self) -> Vec<InteractionRequest> {
        let pending = self.pending.lock().unwrap_or_else(|err| err.into_inner());
        let mut requests: Vec<_> = pending.values().map(|item| item.request.clone()).collect();
        requests.sort_by(|left, right| left.request_id.cmp(&right.request_id));
        requests
    }

    pub fn answer(&self, id: &str, response: InteractionResponse) -> Result<(), String> {
        let pending = {
            let mut pending = self.pending.lock().unwrap_or_else(|err| err.into_inner());
            let Some(existing) = pending.get(id) else {
                return Err(format!("approval `{id}` was not found"));
            };
            match (&existing.request.payload, &response) {
                (InteractionPayload::Approval { .. }, InteractionResponse::Approval { .. })
                | (InteractionPayload::UserInput { .. }, InteractionResponse::UserInput { .. })
                | (InteractionPayload::PlanReview { .. }, InteractionResponse::PlanReview { .. })
                | (InteractionPayload::StepDebug { .. }, InteractionResponse::StepDebug { .. }) => {
                }
                _ => {
                    return Err(
                        "response does not match the pending approval or input request".into(),
                    );
                }
            }
            pending.remove(id).expect("pending entry")
        };
        pending
            .tx
            .send(response)
            .map_err(|_| format!("approval `{id}` is no longer waiting"))
    }

    /// Wait until every `request` call has returned, so the runtime can record `unavailable`.
    pub async fn wait_idle(&self) {
        loop {
            let notified = self.idle.notified();
            if self.in_flight.load(Ordering::SeqCst) == 0 {
                return;
            }
            notified.await;
        }
    }

    /// Resolve every waiting prompt as `Unavailable`. Dropping an SSE client does not call this.
    pub fn close_unavailable(&self) {
        let pending = {
            let mut pending = self.pending.lock().unwrap_or_else(|err| err.into_inner());
            self.closed.store(true, Ordering::SeqCst);
            std::mem::take(&mut *pending)
        };
        for (_, pending) in pending {
            let _ = pending.tx.send(InteractionResponse::closed_for(
                &pending.request.payload,
                false,
            ));
        }
    }
}

#[async_trait]
impl InteractionChannel for ApprovalHub {
    fn id(&self) -> &str {
        "daemon"
    }

    fn is_terminal(&self) -> bool {
        true
    }

    fn records_answer(&self) -> bool {
        true
    }

    async fn request(&self, req: InteractionRequest, _deadline: Duration) -> InteractionResponse {
        let payload = req.payload.clone();
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        let _leave = InFlight(self);
        let (tx, rx) = oneshot::channel();
        let id = req.request_id.clone();
        {
            let mut pending = self.pending.lock().unwrap_or_else(|err| err.into_inner());
            if self.closed.load(Ordering::SeqCst) {
                return InteractionResponse::closed_for(&payload, false);
            }
            pending.insert(id.clone(), Pending { request: req, tx });
        }
        let _guard = RemoveOnDrop {
            hub: self,
            id: id.clone(),
        };
        match rx.await {
            Ok(response) => response,
            Err(_) => InteractionResponse::closed_for(&payload, false),
        }
    }

    async fn finish(&self, _request_id: &str, _end: PromptEnd) {}
}

/// Removes a still-pending prompt when the run future is dropped.
/// Answering the prompt removes the entry first, so this becomes a no-op.
struct RemoveOnDrop<'a> {
    hub: &'a ApprovalHub,
    id: String,
}

struct InFlight<'a>(&'a ApprovalHub);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        if self.0.in_flight.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.0.idle.notify_waiters();
        }
    }
}

impl Drop for RemoveOnDrop<'_> {
    fn drop(&mut self) {
        let mut pending = self
            .hub
            .pending
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        pending.remove(&self.id);
    }
}
