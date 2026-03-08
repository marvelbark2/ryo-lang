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

// ── EventBus ─────────────────────────────────────────────────

/// Fire-and-forget event bus.
///
/// Each incoming `PendingEvent` is dispatched on its own blocking thread
/// so every handler runs concurrently. Under the hood this uses
/// `tokio::task::spawn_blocking` because `Executor` is `!Send` (Rc/RefCell).
#[derive(Clone)]
pub struct EventBus {
    tx: mpsc::UnboundedSender<PendingEvent>,
}

impl EventBus {
    /// Start the bus. Must be called from within a Tokio runtime.
    ///
    /// Spawns a background listener that, for every received event,
    /// launches a concurrent blocking task to execute the handler(s).
    pub fn start(shared: Arc<SharedExecutorState>) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<PendingEvent>();

        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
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
                    let _ = rt.block_on(exec.dispatch_event_from_send(&ev.event_name, &ev.fields));
                });
            }
        });

        Self { tx }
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
}
