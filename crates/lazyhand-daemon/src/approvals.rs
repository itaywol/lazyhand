use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use lazyhand_policy::{
    InteractionChannel, InteractionPayload, InteractionRequest, InteractionResponse,
};
use tokio::sync::oneshot;

struct Pending {
    request: InteractionRequest,
    tx: oneshot::Sender<InteractionResponse>,
}

pub struct ApprovalHub {
    pending: Mutex<HashMap<String, Pending>>,
    closed: AtomicBool,
}

impl ApprovalHub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            pending: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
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
                | (InteractionPayload::UserInput { .. }, InteractionResponse::UserInput { .. }) => {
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

    /// Resolve every waiting prompt as `Unavailable`. Dropping an SSE client does not call this.
    pub fn close_unavailable(&self) {
        let pending = {
            let mut pending = self.pending.lock().unwrap_or_else(|err| err.into_inner());
            self.closed.store(true, Ordering::SeqCst);
            std::mem::take(&mut *pending)
        };
        for (_, pending) in pending {
            let approval = matches!(pending.request.payload, InteractionPayload::Approval { .. });
            let _ = pending
                .tx
                .send(InteractionResponse::closed(approval, false));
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

    async fn request(&self, req: InteractionRequest, _deadline: Duration) -> InteractionResponse {
        let approval = matches!(req.payload, InteractionPayload::Approval { .. });
        let (tx, rx) = oneshot::channel();
        let id = req.request_id.clone();
        {
            let mut pending = self.pending.lock().unwrap_or_else(|err| err.into_inner());
            if self.closed.load(Ordering::SeqCst) {
                return InteractionResponse::closed(approval, false);
            }
            pending.insert(id.clone(), Pending { request: req, tx });
        }
        let _guard = RemoveOnDrop {
            hub: self,
            id: id.clone(),
        };
        match rx.await {
            Ok(response) => response,
            Err(_) => InteractionResponse::closed(approval, false),
        }
    }
}

/// Removes a still-pending prompt when the run future is dropped.
/// Answering the prompt removes the entry first, so this becomes a no-op.
struct RemoveOnDrop<'a> {
    hub: &'a ApprovalHub,
    id: String,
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
