use std::sync::Arc;

use tokio::sync::mpsc;

use crate::runtime::exec::{Executor, PendingEvent, VarRef};
use crate::runtime::functions::FunctionRegistry;

// ── Shared state (Send + Sync) ───────────────────────────────────

/// Everything an Executor needs to be constructed on any thread.
/// All fields are cheaply clonable / Send + Sync.
#[derive(Clone)]
pub struct SharedExecutorState {
    pub funcs: Arc<FunctionRegistry>,
    pub resolutions: Arc<[Option<VarRef>]>,
    pub call_resolutions: Arc<[Option<usize>]>,
}

// ── Bounded channel capacities (production-readiness item #35) ───
// All event-bus channels are bounded so a stalled subscriber or a
// flooding publisher cannot exhaust process memory.

/// Capacity of the global publisher → dispatcher queue.
pub const EVENT_BUS_QUEUE_CAPACITY: usize = 1024;

/// Capacity of each per-subscriber SSE channel.
pub const EVENT_BUS_SUBSCRIBER_CAPACITY: usize = 256;

// ── Subscription registry ────────────────────────────────────

/// Thread-safe registry of SSE subscribers keyed by event name.
/// Each subscriber gets its own bounded channel sender; when an event fires,
/// every active subscriber for that event name receives a clone via `try_send`
/// (slow consumers drop messages instead of growing memory unboundedly).
type Subscribers =
    Arc<std::sync::Mutex<std::collections::HashMap<String, Vec<mpsc::Sender<PendingEvent>>>>>;

// ── EventBus ─────────────────────────────────────────────────

/// Fire-and-forget event bus with SSE subscription support.
///
/// Each incoming `PendingEvent` is dispatched on its own blocking thread
/// so every handler runs concurrently. Under the hood this uses
/// `tokio::task::spawn_blocking` because `Executor` is `!Send` (Rc/RefCell).
///
/// SSE routes subscribe via `subscribe()` and receive events through a
/// bounded `mpsc::Receiver`. Subscriptions are automatically cleaned up
/// when the receiver is dropped (client disconnects). When a subscriber
/// is too slow and its channel is full, the broadcast `try_send` drops
/// the event for that subscriber rather than blocking the dispatcher.
#[derive(Clone)]
pub struct EventBus {
    tx: mpsc::Sender<PendingEvent>,
    subscribers: Subscribers,
}

impl EventBus {
    /// Start the bus. Must be called from within a Tokio runtime.
    ///
    /// Spawns a background listener that, for every received event,
    /// launches a concurrent blocking task to execute the handler(s)
    /// AND broadcasts to all active SSE subscribers.
    pub fn start(shared: Arc<SharedExecutorState>) -> Self {
        let (tx, mut rx) = mpsc::channel::<PendingEvent>(EVENT_BUS_QUEUE_CAPACITY);
        let subscribers: Subscribers =
            Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let subs_clone = subscribers.clone();

        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                // ── Broadcast to SSE subscribers ──
                {
                    let mut subs = subs_clone.lock().unwrap();
                    if let Some(senders) = subs.get_mut(&ev.event_name) {
                        // try_send: drop the event for any subscriber whose
                        // channel is full (slow consumer) or closed (gone).
                        senders.retain(|sender| match sender.try_send(ev.clone()) {
                            Ok(()) => true,
                            Err(mpsc::error::TrySendError::Full(_)) => {
                                eprintln!(
                                    "[event-bus] dropping '{}' for slow SSE subscriber",
                                    ev.event_name
                                );
                                true
                            }
                            Err(mpsc::error::TrySendError::Closed(_)) => false,
                        });
                        if senders.is_empty() {
                            subs.remove(&ev.event_name);
                        }
                    }
                }

                // ── Fire-and-forget handler dispatch ──
                let shared = shared.clone();
                tokio::task::spawn_blocking(move || {
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap();
                    let mut exec = Executor::new_fast(
                        shared.funcs.clone(),
                        shared.resolutions.clone(),
                        shared.call_resolutions.clone(),
                    );
                    rt.block_on(exec.dispatch_event_from_send(&ev.event_name, &ev.fields));
                });
            }
        });

        Self { tx, subscribers }
    }

    /// Queue a single event for concurrent dispatch (non-blocking).
    /// On a full queue (overload) or closed dispatcher, the event is
    /// dropped and the failure is logged.
    pub fn emit(&self, ev: PendingEvent) {
        match self.tx.try_send(ev) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(dropped)) => {
                eprintln!(
                    "[event-bus] dispatcher queue full, dropping event '{}'",
                    dropped.event_name
                );
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                eprintln!("[event-bus] dispatcher closed, event dropped");
            }
        }
    }

    /// Queue multiple events for concurrent dispatch.
    pub fn emit_all(&self, events: Vec<PendingEvent>) {
        for ev in events {
            self.emit(ev);
        }
    }

    /// Subscribe to events of the given name. Returns a bounded receiver that
    /// yields `PendingEvent`s as they are published. The subscription
    /// is automatically removed when the receiver is dropped. Slow consumers
    /// will lose messages once their per-subscriber channel fills up.
    pub fn subscribe(&self, event_name: &str) -> mpsc::Receiver<PendingEvent> {
        let (tx, rx) = mpsc::channel(EVENT_BUS_SUBSCRIBER_CAPACITY);
        let mut subs = self.subscribers.lock().unwrap();
        subs.entry(event_name.to_string())
            .or_insert_with(Vec::new)
            .push(tx);
        rx
    }
}
