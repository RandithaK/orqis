use crate::events::EventBus;
use orqis_protocol::ApprovalRequestView;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ApprovalRequest {
    pub id: String,
    pub tool: String,
    pub group: String,
    pub title: String,
    pub detail: String,
    pub context: Value,
    pub created_at: f64,
}

impl From<&ApprovalRequest> for ApprovalRequestView {
    fn from(r: &ApprovalRequest) -> Self {
        Self {
            id: r.id.clone(),
            tool: r.tool.clone(),
            group: r.group.clone(),
            title: r.title.clone(),
            detail: r.detail.clone(),
            context: r.context.clone(),
            created_at: r.created_at,
        }
    }
}

#[derive(Debug)]
struct PendingEntry {
    request: ApprovalRequest,
    seq: u64,
    tx: oneshot::Sender<(bool, bool)>,
}

#[derive(Debug, Default)]
struct PendingState {
    entries: HashMap<String, PendingEntry>,
    next_seq: u64,
}

#[derive(Debug, Clone)]
pub struct ApprovalQueue {
    bus: Option<EventBus>,
    pending: Arc<Mutex<PendingState>>,
}

struct RequestCleanup<'a> {
    queue: &'a ApprovalQueue,
    id: String,
    disarmed: bool,
}

impl<'a> Drop for RequestCleanup<'a> {
    fn drop(&mut self) {
        if !self.disarmed {
            {
                let mut guard = self
                    .queue
                    .pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                guard.entries.remove(&self.id);
            }
            if let Some(bus) = &self.queue.bus {
                bus.publish("approval.resolved", json!({ "id": self.id }));
            }
        }
    }
}

impl ApprovalQueue {
    pub fn new(bus: Option<EventBus>) -> Self {
        Self {
            bus,
            pending: Arc::new(Mutex::new(PendingState::default())),
        }
    }

    pub fn list(&self) -> Vec<ApprovalRequestView> {
        let guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let mut items: Vec<(u64, ApprovalRequestView)> = guard
            .entries
            .values()
            .map(|e| (e.seq, ApprovalRequestView::from(&e.request)))
            .collect();
        items.sort_by_key(|(seq, _)| *seq);
        items.into_iter().map(|(_, view)| view).collect()
    }

    pub fn pending(&self) -> Vec<ApprovalRequestView> {
        self.list()
    }

    /// Enqueue an approval request, emit `approval.requested`, wait up to `timeout_s`,
    /// and emit `approval.resolved`. Returns `(approved, remember)`.
    pub async fn request(&self, req: ApprovalRequest, timeout_s: f64) -> (bool, bool) {
        let (tx, rx) = oneshot::channel::<(bool, bool)>();
        let id = req.id.clone();
        {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let seq = guard.next_seq;
            guard.next_seq += 1;
            guard.entries.insert(
                id.clone(),
                PendingEntry {
                    request: req.clone(),
                    seq,
                    tx,
                },
            );
        }

        if let Some(bus) = &self.bus {
            let payload = serde_json::to_value(&req).unwrap_or_else(|_| json!({ "id": id }));
            bus.publish("approval.requested", payload);
        }

        let mut cleanup = RequestCleanup {
            queue: self,
            id: id.clone(),
            disarmed: false,
        };

        let secs = if timeout_s.is_finite() && timeout_s > 0.0 {
            timeout_s
        } else {
            0.001
        };

        let result = match tokio::time::timeout(Duration::from_secs_f64(secs), rx).await {
            Ok(Ok(decision)) => decision,
            Ok(Err(_)) | Err(_) => (false, false),
        };

        cleanup.disarmed = true;
        {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            guard.entries.remove(&id);
        }
        if let Some(bus) = &self.bus {
            bus.publish("approval.resolved", json!({ "id": id }));
        }
        result
    }

    /// Resolve a pending approval request. Returns `false` if unknown or already resolved.
    pub fn resolve(&self, approval_id: &str, approve: bool, remember: bool) -> bool {
        let entry = {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            guard.entries.remove(approval_id)
        };
        match entry {
            Some(e) => e.tx.send((approve, remember)).is_ok(),
            None => false,
        }
    }
}
