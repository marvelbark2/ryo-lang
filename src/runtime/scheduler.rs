//! Event-driven scheduler.
//!
//! Reads the top-level `schedule { ... }` block from the program and spawns
//! one Tokio background task per entry. Each task waits for its trigger
//! (interval or cron), evaluates the emit-field expressions lazily on a
//! blocking thread, and dispatches the resulting event to the EventBus.

use std::sync::Arc;

use chrono::{Datelike, Timelike, Utc};
use tokio::time::{Duration as TokioDuration, sleep};

use crate::compiler::ast::{Expr, ScheduleBlock, ScheduleTrigger};
use crate::runtime::event_bus::{EventBus, SharedExecutorState};
use crate::runtime::exec::{Executor, PendingEvent, value_to_send};

// ── Duration helpers ──────────────────────────────────────────────────────────

/// Convert a `(value, unit)` duration literal to a floating-point seconds count.
fn duration_to_secs(value: f64, unit: &str) -> f64 {
    match unit {
        "ms" => value / 1000.0,
        "s" => value,
        "m" => value * 60.0,
        "h" => value * 3600.0,
        "d" => value * 86400.0,
        _ => {
            eprintln!("[scheduler] unknown duration unit '{unit}', treating as seconds");
            value
        }
    }
}

// ── Cron helpers ──────────────────────────────────────────────────────────────

/// Return how many seconds to sleep until the next cron-expression fire time.
/// Supports standard 5-field cron: `minute hour day-of-month month day-of-week`.
fn next_cron_sleep_secs(expr: &str) -> u64 {
    let parts: Vec<&str> = expr.split_whitespace().collect();
    if parts.len() != 5 {
        eprintln!("[scheduler] invalid cron expression (expected 5 fields): {expr:?}");
        return 60;
    }
    let now = Utc::now();
    // Scan forward minute-by-minute for up to one year.
    for delta_mins in 1u64..=525_960 {
        let candidate = now + chrono::Duration::minutes(delta_mins as i64);
        if cron_matches(&parts, &candidate) {
            return (candidate - now).num_seconds().max(0) as u64;
        }
    }
    3600 // fallback — should never happen for well-formed expressions
}

/// Return `true` if `dt` satisfies every field of the cron `parts` slice.
fn cron_matches(parts: &[&str], dt: &chrono::DateTime<Utc>) -> bool {
    cron_field_matches(parts[0], dt.minute())
        && cron_field_matches(parts[1], dt.hour())
        && cron_field_matches(parts[2], dt.day())
        && cron_field_matches(parts[3], dt.month())
        // weekday: 0 = Sunday … 6 = Saturday (chrono's num_days_from_sunday)
        && cron_field_matches(parts[4], dt.weekday().num_days_from_sunday())
}

/// Match one cron field against a numeric value.
/// Supports: `*`, plain numbers, comma-separated lists, `-` ranges.
fn cron_field_matches(pattern: &str, value: u32) -> bool {
    if pattern == "*" {
        return true;
    }
    for part in pattern.split(',') {
        if part == "*" {
            return true;
        }
        if let Some((start, end)) = part.split_once('-') {
            if let (Ok(s), Ok(e)) = (start.parse::<u32>(), end.parse::<u32>()) {
                if value >= s && value <= e {
                    return true;
                }
            }
        } else if let Ok(n) = part.parse::<u32>() {
            if n == value {
                return true;
            }
        }
    }
    false
}

// ── Emit helper ──────────────────────────────────────────────────────────────

/// Evaluate `fields` lazily in a fresh blocking Executor and dispatch the
/// resulting event to `bus`.  No-op (with logged error) on evaluation failure.
async fn fire_emit(
    shared: Arc<SharedExecutorState>,
    bus: &EventBus,
    event_name: String,
    fields: Vec<(String, Expr)>,
) {
    let name_for_error = event_name.clone();
    let result = tokio::task::spawn_blocking(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("scheduler: failed to build tokio runtime");

        let mut exec = Executor::new_fast(
            shared.funcs.clone(),
            shared.resolutions.clone(),
            shared.call_resolutions.clone(),
        );

        rt.block_on(async {
            let mut send_fields = Vec::with_capacity(fields.len());
            for (name, expr) in &fields {
                match exec.eval_one_expr(expr).await {
                    Ok(val) => send_fields.push((name.clone(), value_to_send(&val))),
                    Err(e) => {
                        eprintln!(
                            "[scheduler] emit '{name_for_error}': failed to evaluate field '{name}': {e}"
                        );
                        return None;
                    }
                }
            }
            Some(send_fields)
        })
    })
    .await;

    match result {
        Ok(Some(send_fields)) => bus.emit(PendingEvent {
            event_name,
            fields: send_fields,
        }),
        Ok(None) => {}
        Err(e) => eprintln!("[scheduler] spawn_blocking panicked: {e}"),
    }
}

// ── Public API ────────────────────────────────────────────────────────────────

/// Spawn one Tokio background task per schedule entry.
///
/// Must be called from inside a Tokio runtime (e.g. from `serve()`).
/// The tasks run forever until the process exits; no handles are returned
/// because the scheduler is fire-and-forget (like the EventBus listener).
pub fn start(schedule: &ScheduleBlock, shared: Arc<SharedExecutorState>, bus: EventBus) {
    for task in &schedule.tasks {
        let shared = shared.clone();
        let bus = bus.clone();
        let event_name = task.event_name.clone();
        let fields = task.fields.clone();
        let trigger = task.trigger.clone();

        tokio::spawn(async move {
            match trigger {
                ScheduleTrigger::Every(value, unit) => {
                    let secs = duration_to_secs(value, &unit);
                    if secs <= 0.0 {
                        eprintln!(
                            "[scheduler] 'every' duration must be positive, got {value}{unit}"
                        );
                        return;
                    }
                    let interval = TokioDuration::from_secs_f64(secs);
                    //println!("[scheduler] registered: every {value}{unit} => emit {event_name}");
                    loop {
                        sleep(interval).await;
                        fire_emit(shared.clone(), &bus, event_name.clone(), fields.clone()).await;
                    }
                }

                ScheduleTrigger::Cron(expr) => {
                    //println!("[scheduler] registered: cron {expr:?} => emit {event_name}");
                    loop {
                        let wait_secs = next_cron_sleep_secs(&expr);
                        sleep(TokioDuration::from_secs(wait_secs)).await;
                        fire_emit(shared.clone(), &bus, event_name.clone(), fields.clone()).await;
                    }
                }
            }
        });
    }
}
