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

// ── Subscription registry ────────────────────────────────────

/// Thread-safe registry of SSE subscribers keyed by event name.
/// Each subscriber gets its own channel sender; when an event fires,
/// every active subscriber for that event name receives a clone.
type Subscribers = Arc<
    std::sync::Mutex<std::collections::HashMap<String, Vec<mpsc::UnboundedSender<PendingEvent>>>>,
>;

// ── EventBus ─────────────────────────────────────────────────

/// Fire-and-forget event bus with SSE subscription support.
///
/// Each incoming `PendingEvent` is dispatched on its own blocking thread
/// so every handler runs concurrently. Under the hood this uses
/// `tokio::task::spawn_blocking` because `Executor` is `!Send` (Rc/RefCell).
///
/// SSE routes subscribe via `subscribe()` and receive events through an
/// `mpsc::UnboundedReceiver`. Subscriptions are automatically cleaned up
/// when the receiver is dropped (client disconnects).
#[derive(Clone)]
pub struct EventBus {
    tx: mpsc::UnboundedSender<PendingEvent>,
    subscribers: Subscribers,
}

impl EventBus {
    /// Start the bus. Must be called from within a Tokio runtime.
    ///
    /// Spawns a background listener that, for every received event,
    /// launches a concurrent blocking task to execute the handler(s)
    /// AND broadcasts to all active SSE subscribers.
    pub fn start(shared: Arc<SharedExecutorState>) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<PendingEvent>();
        let subscribers: Subscribers =
            Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let subs_clone = subscribers.clone();

        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                // ── Broadcast to SSE subscribers ──
                {
                    let mut subs = subs_clone.lock().unwrap();
                    if let Some(senders) = subs.get_mut(&ev.event_name) {
                        // Send to each subscriber; remove dead channels.
                        senders.retain(|sender| sender.send(ev.clone()).is_ok());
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
    pub fn emit(&self, ev: PendingEvent) {
        if let Err(e) = self.tx.send(ev) {
            eprintln!("[event-bus] failed to queue event: {}", e);
        }
    }

    /// Queue multiple events for concurrent dispatch.
    pub fn emit_all(&self, events: Vec<PendingEvent>) {
        for ev in events {
            self.emit(ev);
        }
    }

    /// Subscribe to events of the given name. Returns a receiver that
    /// yields `PendingEvent`s as they are published. The subscription
    /// is automatically removed when the receiver is dropped.
    pub fn subscribe(&self, event_name: &str) -> mpsc::UnboundedReceiver<PendingEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut subs = self.subscribers.lock().unwrap();
        subs.entry(event_name.to_string())
            .or_insert_with(Vec::new)
            .push(tx);
        rx
    }
}
