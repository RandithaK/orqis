use orqis_protocol::{Event, EventKind, HelloData, HelloEvent, ResourceSample, SystemResponse};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;

pub const DEFAULT_EVENT_QUEUE_SIZE: usize = 256;

#[derive(Debug)]
struct QueueInner {
    buf: Mutex<VecDeque<Event>>,
    notify: Notify,
    cap: usize,
}

type SubscriberList = Arc<Mutex<Vec<(u64, Arc<QueueInner>)>>>;

#[derive(Clone, Debug)]
pub struct EventSubscriber {
    id: u64,
    inner: Arc<QueueInner>,
    bus: SubscriberList,
}

impl EventSubscriber {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub async fn recv(&self) -> Option<Event> {
        loop {
            {
                let mut guard = self.inner.buf.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(ev) = guard.pop_front() {
                    return Some(ev);
                }
            }
            self.inner.notify.notified().await;
        }
    }

    pub fn try_recv(&self) -> Option<Event> {
        let mut guard = self.inner.buf.lock().unwrap_or_else(|e| e.into_inner());
        guard.pop_front()
    }

    pub fn len(&self) -> usize {
        self.inner
            .buf
            .lock()
            .map(|g| g.len())
            .unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Drop for EventSubscriber {
    fn drop(&mut self) {
        if let Ok(mut subs) = self.bus.lock() {
            subs.retain(|(id, _)| *id != self.id);
        }
    }
}

#[derive(Clone, Debug)]
pub struct EventBus {
    queue_size: usize,
    next_id: Arc<AtomicU64>,
    subscribers: SubscriberList,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(DEFAULT_EVENT_QUEUE_SIZE)
    }
}

impl EventBus {
    pub fn new(queue_size: usize) -> Self {
        Self {
            queue_size: queue_size.max(1),
            next_id: Arc::new(AtomicU64::new(1)),
            subscribers: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn queue_size(&self) -> usize {
        self.queue_size
    }

    pub fn subscribe(&self) -> EventSubscriber {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let inner = Arc::new(QueueInner {
            buf: Mutex::new(VecDeque::with_capacity(self.queue_size)),
            notify: Notify::new(),
            cap: self.queue_size,
        });
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.push((id, Arc::clone(&inner)));
        }
        EventSubscriber {
            id,
            inner,
            bus: Arc::clone(&self.subscribers),
        }
    }

    pub fn unsubscribe(&self, subscriber: &EventSubscriber) {
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.retain(|(id, _)| *id != subscriber.id);
        }
    }

    pub fn subscriber_count(&self) -> usize {
        self.subscribers.lock().map(|s| s.len()).unwrap_or(0)
    }

    pub fn publish(&self, event_type: &str, data: Value) -> Event {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        let event = Event::new(event_type, data, ts);
        if let Ok(subs) = self.subscribers.lock() {
            for (_, q) in subs.iter() {
                if let Ok(mut buf) = q.buf.lock() {
                    if buf.len() >= q.cap {
                        buf.pop_front();
                    }
                    buf.push_back(event.clone());
                }
                q.notify.notify_one();
            }
        }
        event
    }

    pub fn publish_kind(&self, kind: EventKind, data: Value) -> Event {
        self.publish(kind.as_str(), data)
    }

    pub fn hello_event(
        version: impl Into<String>,
        system: SystemResponse,
        history: Vec<ResourceSample>,
    ) -> HelloEvent {
        HelloEvent::new(HelloData {
            version: version.into(),
            system,
            history,
        })
    }
}
