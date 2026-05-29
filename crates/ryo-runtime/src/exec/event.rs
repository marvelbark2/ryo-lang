use ryo_compiler::ast::*;
use ryo_value::control::RuntimeControl;
use ryo_value::value::Value;

use super::{CallFrame, Executor, PendingEvent, SendValue, send_fields_to_value, truthy};

impl Executor {
    /// Enable async event mode: events are queued instead of running inline.
    pub fn set_async_events(&mut self, enabled: bool) {
        self.async_events = enabled;
    }

    /// Take all pending events (drain), for the caller to dispatch in the background.
    pub fn take_pending_events(&mut self) -> Vec<PendingEvent> {
        std::mem::take(&mut self.pending_events)
    }

    /// Synchronously dispatch a single event to all matching handlers.
    #[async_recursion::async_recursion]
    pub(super) async fn dispatch_event(
        &mut self,
        event_name: &str,
        event_data: &Value,
    ) -> Result<(), RuntimeControl> {
        let handlers = match self.funcs.get_event_handlers(event_name) {
            Some(h) => h.clone(),
            None => {
                eprintln!("[event] no handlers registered for '{event_name}'");
                return Ok(());
            }
        };

        for handler in &handlers {
            match handler {
                EventHandler::Block {
                    guard,
                    body,
                    local_count,
                    ..
                } => {
                    let base = self.locals_slab.len();
                    let slots = (*local_count as usize).max(1);
                    self.locals_slab.resize(base + slots, Value::null());
                    self.locals_slab[base] = event_data.clone();
                    self.frames.push(CallFrame { base });

                    let should_run = if let Some(guard_expr) = guard {
                        match self.eval_expr(guard_expr).await {
                            Ok(v) => truthy(&v),
                            Err(RuntimeControl::Error(e)) => {
                                eprintln!("[event:{event_name}] guard error: {e}");
                                false
                            }
                            _ => false,
                        }
                    } else {
                        true
                    };

                    if should_run {
                        match self.execute_block(body).await {
                            Ok(()) | Err(RuntimeControl::Return(_)) => {}
                            Err(RuntimeControl::Error(e)) => {
                                eprintln!("[event:{event_name}] handler error: {e}");
                            }
                            _ => {}
                        }
                    }

                    self.frames.pop();
                    self.locals_slab.truncate(base);
                }
                EventHandler::Pipeline {
                    pipeline,
                    local_count,
                    ..
                } => {
                    let base = self.locals_slab.len();
                    let slots = (*local_count as usize).max(1);
                    self.locals_slab.resize(base + slots, Value::null());
                    self.locals_slab[base] = Value::list(vec![event_data.clone()]);
                    self.frames.push(CallFrame { base });

                    match self.eval_expr(pipeline).await {
                        Ok(_) => {}
                        Err(RuntimeControl::Error(e)) => {
                            eprintln!("[event:{event_name}] pipeline error: {e}");
                        }
                        _ => {}
                    }

                    self.frames.pop();
                    self.locals_slab.truncate(base);
                }
            }
        }
        Ok(())
    }

    #[async_recursion::async_recursion]
    async fn handle_event_thread(
        &mut self,
        fields: Vec<(String, SendValue)>,
        event_name: &str,
    ) -> Result<(), String> {
        let event_data = send_fields_to_value(&fields);
        self.dispatch_event(event_name, &event_data)
            .await
            .map_err(|e| match e {
                RuntimeControl::Error(msg) => msg,
                _ => format!("Unexpected control flow in event handler for '{event_name}'"),
            })
    }

    /// Run event handlers for a single event, using Send-safe data.
    /// Called from background threads — creates its own scope.
    #[async_recursion::async_recursion]
    pub async fn dispatch_events(&mut self, pending_events: &[PendingEvent]) -> Result<(), String> {
        for ev in pending_events {
            self.handle_event_thread(ev.fields.clone(), &ev.event_name)
                .await?;
        }
        Ok(())
    }

    /// Public entry-point for the EventBus: dispatch a single event from Send-safe data.
    /// Converts `SendValue` fields back to `Value` and runs all matching handlers.
    #[async_recursion::async_recursion]
    pub async fn dispatch_event_from_send(
        &mut self,
        event_name: &str,
        fields: &[(String, SendValue)],
    ) {
        let event_data = send_fields_to_value(fields);
        if let Err(e) = self.dispatch_event(event_name, &event_data).await {
            let msg = match e {
                RuntimeControl::Error(msg) => msg,
                _ => format!("Unexpected control flow in handler for '{event_name}'"),
            };
            eprintln!("[event-bus] {event_name}: {msg}");
        }
    }
}
