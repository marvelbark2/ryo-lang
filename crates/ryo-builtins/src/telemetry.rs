use ryo_value::value::{GcCell, ResourceDef, ResourceKind, Value};
use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, Mutex};

use std::time::Instant;

fn map_key_to_string(key: &Value) -> String {
    key.as_str_val()
        .map(str::to_owned)
        .unwrap_or_else(|| key.stringify())
}

// ─── Thread-local trace context for trace-correlated logging ──

thread_local! {
    /// Current request's trace_id, set by the server runtime.
    static CURRENT_TRACE_ID: std::cell::RefCell<Option<String>> =
        std::cell::RefCell::new(None);

    /// Active span stack for `trace "Name" { ... }` blocks.
    /// Each entry is a Value::resource(SpanData).
    static ACTIVE_SPAN_STACK: std::cell::RefCell<Vec<Value>> =
        std::cell::RefCell::new(Vec::new());

    /// Trace block entries recorded during request handling.
    /// Drained by the server auto-instrumentation tree.
    static TRACE_BLOCK_ENTRIES: std::cell::RefCell<Vec<(String, u128)>> =
        std::cell::RefCell::new(Vec::new());
}

// ─── Span data stored in the resource handle ──────────────────

struct SpanData {
    name: String,
    start: Instant,
    attributes: HashMap<String, Value>,
    events: Vec<SpanEvent>,
    children: Vec<SpanSnapshot>,
    status: SpanStatus,
}

#[allow(dead_code)]
struct SpanEvent {
    name: String,
    timestamp_us: u128,
    attributes: HashMap<String, Value>,
}

#[derive(Clone)]
struct SpanSnapshot {
    name: String,
    duration_us: u128,
    attributes: HashMap<String, Value>,
    events: Vec<(String, HashMap<String, Value>)>,
    children: Vec<SpanSnapshot>,
    status: SpanStatus,
}

#[derive(Clone)]
#[allow(dead_code)]
enum SpanStatus {
    Ok,
    Error(String),
    Unset,
}

impl SpanData {
    fn snapshot(&self, end: Instant) -> SpanSnapshot {
        SpanSnapshot {
            name: self.name.clone(),
            duration_us: end.duration_since(self.start).as_micros(),
            attributes: self.attributes.clone(),
            events: self
                .events
                .iter()
                .map(|e| (e.name.clone(), e.attributes.clone()))
                .collect(),
            children: self.children.clone(),
            status: self.status.clone(),
        }
    }
}

// ─── Console sink (stdout + optional file) ────────────────────

struct ConsoleSink {
    file: Option<Mutex<std::fs::File>>,
    silent: bool,
}

// SAFETY: file handle is Send and behind Mutex.
unsafe impl Send for ConsoleSink {}
unsafe impl Sync for ConsoleSink {}

static CONSOLE_SINK: Mutex<Option<Arc<ConsoleSink>>> = Mutex::new(None);

// ─── Dispatch ─────────────────────────────────────────────────

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    match name {
        // ── Span lifecycle ─────────────────────────────────────
        "__telemetry_span_start" => span_start(args),
        "__telemetry_span_end" => span_end(args),
        "__telemetry_span_set_attribute" => span_set_attribute(args),
        "__telemetry_span_add_event" => span_add_event(args),
        "__telemetry_span_set_status" => span_set_status(args),
        "__telemetry_span_add_child" => span_add_child(args),

        // ── Active span (trace block context) ──────────────────
        "__telemetry_active_set_attribute" => active_set_attribute(args),
        "__telemetry_active_add_event" => active_add_event(args),
        "__telemetry_active_set_status" => active_set_status(args),

        // ── Metrics ────────────────────────────────────────────
        "__telemetry_counter_inc" => counter_inc(args),
        "__telemetry_histogram_record" => histogram_record(args),
        "__telemetry_gauge_set" => gauge_set(args),

        // ── Logging ────────────────────────────────────────────
        "__telemetry_log" => telemetry_log(args),

        // ── Console exporter ───────────────────────────────────
        "__telemetry_console_init" => console_init(args),
        "__telemetry_console_print_span" => console_print_span(args),
        "__telemetry_console_print_metric" => console_print_metric(args),
        "__telemetry_console_print_log" => console_print_log(args),

        // ── Timing helpers ─────────────────────────────────────
        "__telemetry_now_us" => now_us(),
        "__telemetry_duration_us" => duration_us(args),

        // ── Metrics snapshot ───────────────────────────────────
        "__telemetry_metrics_snapshot" => metrics_snapshot(),

        _ => None,
    }
}

// ═════════════════════════════════════════════════════════════════
//  Span lifecycle
// ═════════════════════════════════════════════════════════════════

fn span_start(args: &[Value]) -> Option<Result<Value, String>> {
    let name = args.first()?.as_str_val()?.to_string();

    let span = SpanData {
        name,
        start: Instant::now(),
        attributes: HashMap::new(),
        events: Vec::new(),
        children: Vec::new(),
        status: SpanStatus::Unset,
    };

    let resource = ResourceDef {
        kind: ResourceKind::Span,
        handle: Arc::new(Mutex::new(Some(Box::new(span)))),
        fields: GcCell::new(HashMap::new()),
    };

    Some(Ok(Value::resource(resource)))
}

fn span_end(args: &[Value]) -> Option<Result<Value, String>> {
    let res = args.first()?.as_resource()?;
    let mut lock = res.handle.lock().unwrap();
    let any = lock.as_mut()?;
    let span = any.downcast_mut::<SpanData>()?;
    let end = Instant::now();
    let dur_us = end.duration_since(span.start).as_micros();

    // Build result map
    let mut m = HashMap::new();
    m.insert(Arc::from("name"), Value::str(&span.name));
    m.insert(
        Arc::from("duration_ms"),
        Value::number(dur_us as f64 / 1000.0),
    );
    m.insert(Arc::from("duration_us"), Value::number(dur_us as f64));

    // Attributes as map
    let attrs: HashMap<Arc<str>, Value> = span
        .attributes
        .iter()
        .map(|(k, v)| (Arc::from(k.as_str()), v.clone()))
        .collect();
    m.insert(Arc::from("attributes"), Value::map(attrs));

    // Events as list of maps
    let events: Vec<Value> = span
        .events
        .iter()
        .map(|e| {
            let mut em: HashMap<Arc<str>, Value> = HashMap::new();
            em.insert(Arc::from("name"), Value::str(&e.name));
            let ea: HashMap<Arc<str>, Value> = e
                .attributes
                .iter()
                .map(|(k, v)| (Arc::from(k.as_str()), v.clone()))
                .collect();
            em.insert(Arc::from("attributes"), Value::map(ea));
            Value::map(em)
        })
        .collect();
    m.insert(Arc::from("events"), Value::list(events));

    // Status
    let status_str = match &span.status {
        SpanStatus::Ok => "ok",
        SpanStatus::Error(_) => "error",
        SpanStatus::Unset => "unset",
    };
    m.insert(Arc::from("status"), Value::str(status_str));

    // Children count
    m.insert(
        Arc::from("children_count"),
        Value::number(span.children.len() as f64),
    );

    // Auto-print to console sink if active
    let snapshot = span.snapshot(end);
    if let Some(sink) = CONSOLE_SINK.lock().unwrap().as_ref() {
        print_span_tree(&snapshot, sink, 0);
    }

    Some(Ok(Value::map(m)))
}

fn span_set_attribute(args: &[Value]) -> Option<Result<Value, String>> {
    let res = args.first()?.as_resource()?;
    let key = args.get(1)?.as_str_val()?.to_string();
    let val = args.get(2)?.clone();
    let mut lock = res.handle.lock().unwrap();
    let any = lock.as_mut()?;
    let span = any.downcast_mut::<SpanData>()?;
    span.attributes.insert(key, val);
    Some(Ok(Value::null()))
}

fn span_add_event(args: &[Value]) -> Option<Result<Value, String>> {
    let res = args.first()?.as_resource()?;
    let event_name = args.get(1)?.as_str_val()?.to_string();

    let attrs = if let Some(map_val) = args.get(2) {
        if let Some(m) = map_val.as_map() {
            m.iter()
                .map(|(k, v)| (map_key_to_string(k), v.clone()))
                .collect()
        } else {
            HashMap::new()
        }
    } else {
        HashMap::new()
    };

    let mut lock = res.handle.lock().unwrap();
    let any = lock.as_mut()?;
    let span = any.downcast_mut::<SpanData>()?;
    span.events.push(SpanEvent {
        name: event_name,
        timestamp_us: span.start.elapsed().as_micros(),
        attributes: attrs,
    });
    Some(Ok(Value::null()))
}

fn span_set_status(args: &[Value]) -> Option<Result<Value, String>> {
    let res = args.first()?.as_resource()?;
    let status = args.get(1)?.as_str_val()?.to_string();

    let mut lock = res.handle.lock().unwrap();
    let any = lock.as_mut()?;
    let span = any.downcast_mut::<SpanData>()?;

    span.status = match status.as_str() {
        "ok" => SpanStatus::Ok,
        "error" => {
            let msg = args
                .get(2)
                .and_then(|v| v.as_str_val())
                .map(|s| s.to_string())
                .unwrap_or_default();
            SpanStatus::Error(msg)
        }
        _ => SpanStatus::Unset,
    };
    Some(Ok(Value::null()))
}

fn span_add_child(args: &[Value]) -> Option<Result<Value, String>> {
    // args[0] = parent span resource, args[1] = child span end-result map
    let res = args.first()?.as_resource()?;
    let child_map = args.get(1)?;

    // Build a lightweight snapshot from the child map
    let child_name = child_map
        .as_map()
        .and_then(|m| {
            m.get("name")
                .and_then(|v| v.as_str_val().map(|s| s.to_string()))
        })
        .unwrap_or_else(|| "unknown".to_string());
    let child_dur = child_map
        .as_map()
        .and_then(|m| m.get("duration_us").and_then(|v| v.as_number()))
        .unwrap_or(0.0);

    let mut lock = res.handle.lock().unwrap();
    let any = lock.as_mut()?;
    let span = any.downcast_mut::<SpanData>()?;
    span.children.push(SpanSnapshot {
        name: child_name,
        duration_us: child_dur as u128,
        attributes: HashMap::new(),
        events: Vec::new(),
        children: Vec::new(),
        status: SpanStatus::Unset,
    });
    Some(Ok(Value::null()))
}

// ═════════════════════════════════════════════════════════════════
//  Active span stack (trace block context)
// ═════════════════════════════════════════════════════════════════

/// Push a span resource onto the active span stack (called when entering a trace block).
pub fn push_active_span(span: Value) {
    ACTIVE_SPAN_STACK.with(|stack| {
        stack.borrow_mut().push(span);
    });
}

/// Pop a span resource from the active span stack (called when leaving a trace block).
pub fn pop_active_span() -> Option<Value> {
    ACTIVE_SPAN_STACK.with(|stack| stack.borrow_mut().pop())
}

/// Record a trace block entry (name + duration) for auto-instrumentation tree.
pub fn push_trace_block_entry(label: &str, duration_us: u128) {
    TRACE_BLOCK_ENTRIES.with(|entries| {
        entries.borrow_mut().push((label.to_string(), duration_us));
    });
}

/// Drain all trace block entries recorded during the current request.
pub fn drain_trace_block_entries() -> Vec<(String, u128)> {
    TRACE_BLOCK_ENTRIES.with(|entries| std::mem::take(&mut *entries.borrow_mut()))
}

/// Set attribute on the current active span (top of stack).
fn active_set_attribute(args: &[Value]) -> Option<Result<Value, String>> {
    let key = args.first()?.as_str_val()?.to_string();
    let val = args.get(1)?.clone();
    ACTIVE_SPAN_STACK.with(|stack| {
        let stack = stack.borrow();
        if let Some(span_val) = stack.last() {
            if let Some(res) = span_val.as_resource() {
                let mut lock = res.handle.lock().unwrap();
                if let Some(any) = lock.as_mut() {
                    if let Some(span) = any.downcast_mut::<SpanData>() {
                        span.attributes.insert(key, val);
                    }
                }
            }
        }
    });
    Some(Ok(Value::null()))
}

/// Add event on the current active span.
fn active_add_event(args: &[Value]) -> Option<Result<Value, String>> {
    let event_name = args.first()?.as_str_val()?.to_string();
    let attrs = if let Some(map_val) = args.get(1) {
        if let Some(m) = map_val.as_map() {
            m.iter()
                .map(|(k, v)| (map_key_to_string(k), v.clone()))
                .collect()
        } else {
            HashMap::new()
        }
    } else {
        HashMap::new()
    };
    ACTIVE_SPAN_STACK.with(|stack| {
        let stack = stack.borrow();
        if let Some(span_val) = stack.last() {
            if let Some(res) = span_val.as_resource() {
                let mut lock = res.handle.lock().unwrap();
                if let Some(any) = lock.as_mut() {
                    if let Some(span) = any.downcast_mut::<SpanData>() {
                        span.events.push(SpanEvent {
                            name: event_name,
                            timestamp_us: span.start.elapsed().as_micros(),
                            attributes: attrs,
                        });
                    }
                }
            }
        }
    });
    Some(Ok(Value::null()))
}

/// Set status on the current active span.
fn active_set_status(args: &[Value]) -> Option<Result<Value, String>> {
    let status = args.first()?.as_str_val()?.to_string();
    ACTIVE_SPAN_STACK.with(|stack| {
        let stack = stack.borrow();
        if let Some(span_val) = stack.last() {
            if let Some(res) = span_val.as_resource() {
                let mut lock = res.handle.lock().unwrap();
                if let Some(any) = lock.as_mut() {
                    if let Some(span) = any.downcast_mut::<SpanData>() {
                        span.status = match status.as_str() {
                            "ok" => SpanStatus::Ok,
                            "error" => {
                                let msg = args
                                    .get(1)
                                    .and_then(|v| v.as_str_val())
                                    .map(|s| s.to_string())
                                    .unwrap_or_default();
                                SpanStatus::Error(msg)
                            }
                            _ => SpanStatus::Unset,
                        };
                    }
                }
            }
        }
    });
    Some(Ok(Value::null()))
}

// ═════════════════════════════════════════════════════════════════
//  Metrics (in-process counters / gauges / histograms)
// ═════════════════════════════════════════════════════════════════

// Metrics store

struct MetricStore {
    counters: Mutex<HashMap<String, f64>>,
    gauges: Mutex<HashMap<String, f64>>,
    histograms: Mutex<HashMap<String, Vec<f64>>>,
}

static METRICS: std::sync::LazyLock<MetricStore> = std::sync::LazyLock::new(|| MetricStore {
    counters: Mutex::new(HashMap::new()),
    gauges: Mutex::new(HashMap::new()),
    histograms: Mutex::new(HashMap::new()),
});

fn counter_inc(args: &[Value]) -> Option<Result<Value, String>> {
    let name = args.first()?.as_str_val()?.to_string();
    let amount = args.get(1).and_then(|v| v.as_number()).unwrap_or(1.0);

    // Optional labels (arg 2) — stored as name{k=v,…}
    let key = if let Some(labels) = args.get(2).and_then(|v| v.as_map()) {
        let mut parts: Vec<String> = labels
            .iter()
            .map(|(k, v)| format!("{}={}", map_key_to_string(k), v.stringify()))
            .collect();
        parts.sort();
        format!("{}{{{}}}", name, parts.join(","))
    } else {
        name
    };

    let mut counters = METRICS.counters.lock().unwrap();
    *counters.entry(key.clone()).or_insert(0.0) += amount;
    let new_val = counters[&key];

    // Print to console sink if active
    if let Some(sink) = CONSOLE_SINK.lock().unwrap().as_ref() {
        let line = format!("  metric: {} +{}\n", key, amount);
        print_to_sink(sink, &line);
    }

    Some(Ok(Value::number(new_val)))
}

fn histogram_record(args: &[Value]) -> Option<Result<Value, String>> {
    let name = args.first()?.as_str_val()?.to_string();
    let value = args.get(1)?.as_number()?;

    let key = if let Some(labels) = args.get(2).and_then(|v| v.as_map()) {
        let mut parts: Vec<String> = labels
            .iter()
            .map(|(k, v)| format!("{}={}", map_key_to_string(k), v.stringify()))
            .collect();
        parts.sort();
        format!("{}{{{}}}", name, parts.join(","))
    } else {
        name
    };

    let mut histograms = METRICS.histograms.lock().unwrap();
    histograms.entry(key).or_default().push(value);

    Some(Ok(Value::null()))
}

fn gauge_set(args: &[Value]) -> Option<Result<Value, String>> {
    let name = args.first()?.as_str_val()?.to_string();
    let value = args.get(1)?.as_number()?;

    let key = if let Some(labels) = args.get(2).and_then(|v| v.as_map()) {
        let mut parts: Vec<String> = labels
            .iter()
            .map(|(k, v)| format!("{}={}", map_key_to_string(k), v.stringify()))
            .collect();
        parts.sort();
        format!("{}{{{}}}", name, parts.join(","))
    } else {
        name
    };

    METRICS.gauges.lock().unwrap().insert(key, value);

    Some(Ok(Value::null()))
}

// ═════════════════════════════════════════════════════════════════
//  Structured logging
// ═════════════════════════════════════════════════════════════════

fn telemetry_log(args: &[Value]) -> Option<Result<Value, String>> {
    let level = args.first()?.as_str_val()?.to_string();
    let message = args.get(1)?.as_str_val()?.to_string();

    // Optional context map (arg 2)
    let ctx = args.get(2).and_then(|v| v.as_map());

    let timestamp = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ");

    // Get current trace_id from thread-local (auto-injected by server runtime)
    let trace_id = CURRENT_TRACE_ID.with(|t| t.borrow().clone());

    // Build structured JSON line
    let level_upper = level.to_uppercase();
    let mut json_parts = vec![
        format!("\"timestamp\":\"{}\"", timestamp),
        format!("\"level\":\"{}\"", level_upper),
        format!("\"message\":\"{}\"", escape_json(&message)),
    ];

    // Auto-inject trace_id if available (Pillar 3: Trace-Correlated Logging)
    if let Some(ref tid) = trace_id {
        json_parts.push(format!("\"trace_id\":\"{}\"", tid));
    }

    if let Some(m) = &ctx {
        for (k, v) in m.iter() {
            let val_str = match v.as_str_val() {
                Some(s) => format!("\"{}\"", escape_json(&s)),
                None => v.stringify(),
            };
            let key = map_key_to_string(k);
            json_parts.push(format!("\"{}\":{}", escape_json(&key), val_str));
        }
    }

    let json_line = format!("{{{}}}", json_parts.join(","));

    // Pretty terminal output
    let color = match level.as_str() {
        "debug" => "\x1b[36m", // cyan
        "info" => "\x1b[32m",  // green
        "warn" => "\x1b[33m",  // yellow
        "error" => "\x1b[31m", // red
        _ => "\x1b[0m",
    };
    let reset = "\x1b[0m";

    let mut pretty = format!("  {}[{}]{} {}", color, level_upper, reset, message);
    if let Some(m) = &ctx {
        let ctx_parts: Vec<String> = m
            .iter()
            .map(|(k, v)| format!("{}={}", map_key_to_string(k), v.stringify()))
            .collect();
        if !ctx_parts.is_empty() {
            pretty.push_str(&format!(" \x1b[2m{{{}}}\x1b[0m", ctx_parts.join(", ")));
        }
    }
    if let Some(ref tid) = trace_id {
        pretty.push_str(&format!(" \x1b[2m[trace_id={}]\x1b[0m", tid));
    }
    // Check if stdout is suppressed
    let is_silent = CONSOLE_SINK
        .lock()
        .unwrap()
        .as_ref()
        .map_or(false, |s| s.silent);
    if !is_silent {
        println!("{}", pretty);
    }

    // Also write to console sink file if active
    if let Some(sink) = CONSOLE_SINK.lock().unwrap().as_ref() {
        if let Some(file_mutex) = &sink.file {
            let mut f = file_mutex.lock().unwrap();
            let _ = writeln!(f, "{}", json_line);
        }
    }

    Some(Ok(Value::null()))
}

// ═════════════════════════════════════════════════════════════════
//  Console exporter
// ═════════════════════════════════════════════════════════════════

fn console_init(args: &[Value]) -> Option<Result<Value, String>> {
    // Optional: args[0] = config map { file: "path/to/output.log" }
    let file_handle = if let Some(cfg) = args.first().and_then(|v| v.as_map()) {
        if let Some(path_val) = cfg.get("file") {
            if let Some(path) = path_val.as_str_val() {
                match std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(std::path::Path::new(&*path))
                {
                    Ok(f) => Some(Mutex::new(f)),
                    Err(e) => {
                        return Some(Err(format!(
                            "console(): cannot open file '{}': {}",
                            path, e
                        )));
                    }
                }
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    let silent = args
        .first()
        .and_then(|v| {
            v.as_map()
                .and_then(|m| m.get("silent").and_then(|v| v.as_bool()))
        })
        .unwrap_or(false);

    *CONSOLE_SINK.lock().unwrap() = Some(Arc::new(ConsoleSink {
        file: file_handle,
        silent,
    }));

    Some(Ok(Value::bool_(true)))
}

fn console_print_span(args: &[Value]) -> Option<Result<Value, String>> {
    let name = args.first()?.as_str_val()?.to_string();
    let dur_ms = args.get(1).and_then(|v| v.as_number()).unwrap_or(0.0);
    let status_code = args.get(2).and_then(|v| v.as_number()).map(|n| n as u16);

    let sink = CONSOLE_SINK.lock().unwrap();
    let sink = match sink.as_ref() {
        Some(s) => s.clone(),
        None => {
            return Some(Ok(Value::null()));
        }
    };
    drop(sink); // Release lock before printing
    let sink_ref = CONSOLE_SINK.lock().unwrap();
    let sink = sink_ref.as_ref().unwrap();

    let status_str = status_code
        .map(|c| format!(" ── {}", c))
        .unwrap_or_default();
    let header = format!("┌─ {} ─── {:.2}ms{}\n", name, dur_ms, status_str);
    let footer = "└──────────────────────────────────────────────────────\n".to_string();
    print_to_sink(sink, &header);
    print_to_sink(sink, &footer);

    Some(Ok(Value::null()))
}

fn console_print_metric(args: &[Value]) -> Option<Result<Value, String>> {
    let name = args.first()?.as_str_val()?.to_string();
    let value = args.get(1)?.as_number()?;
    let kind = args
        .get(2)
        .and_then(|v| v.as_str_val())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "counter".to_string());

    let line = match kind.as_str() {
        "gauge" => format!("  metric [gauge] {}: {}\n", name, value),
        "histogram" => format!("  metric [hist]  {}: {}\n", name, value),
        _ => format!("  metric {} +{}\n", name, value),
    };

    if let Some(sink) = CONSOLE_SINK.lock().unwrap().as_ref() {
        print_to_sink(sink, &line);
    }

    Some(Ok(Value::null()))
}

fn console_print_log(args: &[Value]) -> Option<Result<Value, String>> {
    // Delegate to telemetry_log which already handles console output
    telemetry_log(args)
}

// ═════════════════════════════════════════════════════════════════
//  Timing helpers
// ═════════════════════════════════════════════════════════════════

use std::time::UNIX_EPOCH;

fn now_us() -> Option<Result<Value, String>> {
    let us = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_micros() as f64;
    Some(Ok(Value::number(us)))
}

fn duration_us(args: &[Value]) -> Option<Result<Value, String>> {
    let start_us = args.first()?.as_number()?;
    let now = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_micros() as f64;
    Some(Ok(Value::number(now - start_us)))
}

// ═════════════════════════════════════════════════════════════════
//  Internal helpers
// ═════════════════════════════════════════════════════════════════

fn print_to_sink(sink: &ConsoleSink, text: &str) {
    if !sink.silent {
        print!("{}", text);
    }
    if let Some(file_mutex) = &sink.file {
        let mut f = file_mutex.lock().unwrap();
        let _ = f.write_all(text.as_bytes());
    }
}

fn print_span_tree(snap: &SpanSnapshot, sink: &ConsoleSink, depth: usize) {
    let indent = "│  ".repeat(depth);
    let dur_ms = snap.duration_us as f64 / 1000.0;

    let status_marker = match &snap.status {
        SpanStatus::Error(_) => " \x1b[31m✗\x1b[0m",
        SpanStatus::Ok => " \x1b[32m✓\x1b[0m",
        SpanStatus::Unset => "",
    };

    let line = format!(
        "{}├─ {} {:.2}ms{}\n",
        indent, snap.name, dur_ms, status_marker
    );
    print_to_sink(sink, &line);

    // Print attributes
    for (k, v) in &snap.attributes {
        let attr_line = format!("{}│  ├─ {}: {}\n", indent, k, v.stringify());
        print_to_sink(sink, &attr_line);
    }

    // Print events
    for (name, attrs) in &snap.events {
        let attr_str: Vec<String> = attrs
            .iter()
            .map(|(k, v)| format!("{}: {}", k, v.stringify()))
            .collect();
        let event_line = if attr_str.is_empty() {
            format!("{}│  ├─ event: {}\n", indent, name)
        } else {
            format!(
                "{}│  ├─ event: {} {{{}}}\n",
                indent,
                name,
                attr_str.join(", ")
            )
        };
        print_to_sink(sink, &event_line);
    }

    // Print children
    for child in &snap.children {
        print_span_tree(child, sink, depth + 1);
    }
}

fn escape_json(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

// ═════════════════════════════════════════════════════════════════
//  Public API for server auto-instrumentation (zero-code telemetry)
// ═════════════════════════════════════════════════════════════════

/// Initialize the console exporter for auto-telemetry.
/// Called by the server runtime when a `telemetry {}` block is present.
pub fn auto_init_console(file_path: Option<&str>, silent: bool) {
    let file_handle = file_path.and_then(|path| {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(std::path::Path::new(path))
            .ok()
            .map(Mutex::new)
    });
    *CONSOLE_SINK.lock().unwrap() = Some(Arc::new(ConsoleSink {
        file: file_handle,
        silent,
    }));
}

/// Entry for a single span in the auto-instrumentation trace tree.
pub struct AutoSpanEntry {
    pub label: String,
    pub duration_us: u128,
    pub detail: String, // e.g. "✓", "✗", "short-circuit", status code
}

/// Print the auto-instrumented request trace tree to the console exporter.
/// Format matches the spec's Section 10 console exporter output.
pub fn auto_print_request_tree(
    method: &str,
    path: &str,
    status_code: u16,
    total_duration_us: u128,
    entries: &[AutoSpanEntry],
    service_name: &str,
    trace_id: Option<&str>,
) {
    let total_ms = total_duration_us as f64 / 1000.0;

    // Color code by status
    let (status_color, reset) = if status_code >= 500 {
        ("\x1b[31m", "\x1b[0m") // red
    } else if status_code >= 400 {
        ("\x1b[33m", "\x1b[0m") // yellow
    } else {
        ("\x1b[32m", "\x1b[0m") // green
    };

    // Header line
    let trace_suffix = trace_id
        .map(|tid| format!(" ── trace_id={}", tid))
        .unwrap_or_default();
    let header = format!(
        "┌─ {} {} ─── {:.2}ms ── {}{}{}{}\n",
        method, path, total_ms, status_color, status_code, reset, trace_suffix
    );

    // Child entry lines
    let mut body = String::new();
    for entry in entries {
        let dur_ms = entry.duration_us as f64 / 1000.0;
        let detail = if entry.detail.is_empty() {
            String::new()
        } else {
            format!("  {}", entry.detail)
        };
        body.push_str(&format!(
            "│  ├─ {:36} {:>8.2}ms{}\n",
            entry.label, dur_ms, detail
        ));
    }

    // Footer
    let footer = "└──────────────────────────────────────────────────────\n".to_string();

    let full_output = format!("{}{}{}", header, body, footer);

    // Auto-record metrics
    {
        let method_lower = method.to_lowercase();
        let key_count = format!(
            "ryo.http.server.request_count{{method={},route={},status={}}}",
            method_lower, path, status_code
        );
        let mut counters = METRICS.counters.lock().unwrap();
        *counters.entry(key_count).or_insert(0.0) += 1.0;
    }
    {
        let method_lower = method.to_lowercase();
        let key_dur = format!(
            "ryo.http.server.request_duration_ms{{method={},route={},status={}}}",
            method_lower, path, status_code
        );
        METRICS
            .histograms
            .lock()
            .unwrap()
            .entry(key_dur)
            .or_default()
            .push(total_ms);
    }

    // Log line
    let trace_ctx = trace_id
        .map(|tid| format!(", trace_id={}", tid))
        .unwrap_or_default();
    let log_line = format!(
        "  \x1b[32m[INFO]\x1b[0m {} {} {} {:.2}ms \x1b[2m{{service={}{}}}\x1b[0m\n",
        method, path, status_code, total_ms, service_name, trace_ctx
    );

    // Print to console sink (stdout + file)
    if let Some(sink) = CONSOLE_SINK.lock().unwrap().as_ref() {
        print_to_sink(sink, &full_output);
        print_to_sink(sink, &log_line);
    }

    // Send to OTLP exporter if configured
    if let Some(otlp) = OTLP_EXPORTER.lock().unwrap().as_ref() {
        let otlp = otlp.clone();
        let method = method.to_string();
        let path = path.to_string();
        let service_name = service_name.to_string();
        let trace_id_owned = trace_id.map(|s| s.to_string());
        let entries_owned: Vec<_> = entries
            .iter()
            .map(|e| (e.label.clone(), e.duration_us, e.detail.clone()))
            .collect();
        let total_us = total_duration_us;
        let status = status_code;
        let resource_attrs = RESOURCE_ATTRS.lock().unwrap().clone();

        // Fire-and-forget: spawn a task to send the trace data
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                let _ = send_otlp_trace(
                    &otlp,
                    &method,
                    &path,
                    status,
                    total_us,
                    &entries_owned,
                    &service_name,
                    trace_id_owned.as_deref(),
                    &resource_attrs,
                )
                .await;
            });
        });
    }
}

// ═════════════════════════════════════════════════════════════════
//  OTLP Exporter
// ═════════════════════════════════════════════════════════════════

#[derive(Clone)]
struct OtlpExporterConfig {
    endpoint: String,
    headers: Vec<(String, String)>,
    is_grpc: bool,
}

static OTLP_EXPORTER: Mutex<Option<Arc<OtlpExporterConfig>>> = Mutex::new(None);

/// Resource attributes attached to all exported telemetry.
static RESOURCE_ATTRS: std::sync::LazyLock<Mutex<Vec<(String, String)>>> =
    std::sync::LazyLock::new(|| Mutex::new(Vec::new()));

/// Initialize the OTLP exporter with the given config.
pub fn init_otlp_exporter(cfg: &ryo_compiler::ast::OtlpConfig, is_grpc: bool) {
    let headers = cfg.headers.as_ref().map(|h| h.clone()).unwrap_or_default();
    let config = OtlpExporterConfig {
        endpoint: cfg.endpoint.clone(),
        headers,
        is_grpc,
    };
    *OTLP_EXPORTER.lock().unwrap() = Some(Arc::new(config));
    let protocol = if is_grpc { "gRPC" } else { "HTTP" };
    println!("  OTLP {} exporter initialized: {}", protocol, cfg.endpoint);
}

/// Send a trace to the OTLP endpoint (OTLP/HTTP JSON format).
async fn send_otlp_trace(
    config: &OtlpExporterConfig,
    method: &str,
    path: &str,
    status_code: u16,
    total_us: u128,
    entries: &[(String, u128, String)],
    service_name: &str,
    trace_id: Option<&str>,
    resource_attrs: &[(String, String)],
) -> Result<(), String> {
    if config.is_grpc {
        // gRPC not yet implemented — log warning
        eprintln!("  [telemetry] otlp_grpc export not yet implemented, skipping");
        return Ok(());
    }

    let tid = trace_id.unwrap_or("00000000000000000000000000000000");

    // Build OTLP JSON payload (simplified)
    let resource_attrs_json: Vec<String> = resource_attrs
        .iter()
        .map(|(k, v)| {
            format!(
                r#"{{"key":"{}","value":{{"stringValue":"{}"}}}}"#,
                escape_json(k),
                escape_json(v)
            )
        })
        .collect();

    let mut spans_json = Vec::new();

    // Root span
    let root_span_id = &tid[..16]; // Use first 16 chars as span_id
    spans_json.push(format!(
        r#"{{"traceId":"{}","spanId":"{}","name":"{} {}","kind":2,"startTimeUnixNano":"{}","endTimeUnixNano":"{}","status":{{"code":{}}},"attributes":[{{"key":"http.method","value":{{"stringValue":"{}"}}}},{{"key":"http.route","value":{{"stringValue":"{}"}}}},{{"key":"http.status_code","value":{{"intValue":"{}"}}}}]}}"#,
        tid,
        root_span_id,
        method, path,
        0, // placeholder — we don't have absolute timestamps in this context
        total_us * 1000, // convert to nanos
        if status_code >= 400 { 2 } else { 1 },
        method, path, status_code
    ));

    // Child spans
    for (i, (label, dur_us, _detail)) in entries.iter().enumerate() {
        let child_span_id = format!("{:016x}", i + 1);
        spans_json.push(format!(
            r#"{{"traceId":"{}","spanId":"{}","parentSpanId":"{}","name":"{}","kind":1,"startTimeUnixNano":"0","endTimeUnixNano":"{}","status":{{"code":1}}}}"#,
            tid,
            child_span_id,
            root_span_id,
            escape_json(label),
            dur_us * 1000
        ));
    }

    let payload = format!(
        r#"{{"resourceSpans":[{{"resource":{{"attributes":[{{"key":"service.name","value":{{"stringValue":"{}"}}}}{resource_extra}]}},"scopeSpans":[{{"scope":{{"name":"ryo"}},"spans":[{spans}]}}]}}]}}"#,
        escape_json(service_name),
        resource_extra = if resource_attrs_json.is_empty() {
            String::new()
        } else {
            format!(",{}", resource_attrs_json.join(","))
        },
        spans = spans_json.join(",")
    );

    let url = format!("{}/v1/traces", config.endpoint.trim_end_matches('/'));

    let client = reqwest::Client::new();
    let mut req = client
        .post(&url)
        .header("Content-Type", "application/json")
        .body(payload);

    for (k, v) in &config.headers {
        req = req.header(k.as_str(), v.as_str());
    }

    match req.send().await {
        Ok(resp) if !resp.status().is_success() => {
            eprintln!(
                "  [telemetry] OTLP export failed: {} {}",
                resp.status(),
                resp.text().await.unwrap_or_default()
            );
        }
        Err(e) => {
            eprintln!("  [telemetry] OTLP export error: {}", e);
        }
        _ => {}
    }

    Ok(())
}

// ═════════════════════════════════════════════════════════════════
//  Prometheus Exporter
// ═════════════════════════════════════════════════════════════════

/// Start a Prometheus metrics scrape endpoint on the given port.
pub fn init_prometheus_endpoint(port: u16) {
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("prometheus runtime build failed");
        rt.block_on(async {
            let addr: std::net::SocketAddr = ([0, 0, 0, 0], port).into();
            let listener = match tokio::net::TcpListener::bind(addr).await {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("  [telemetry] prometheus: cannot bind port {}: {}", port, e);
                    return;
                }
            };
            println!("  Prometheus metrics endpoint: http://0.0.0.0:{}/metrics", port);

            loop {
                if let Ok((mut stream, _)) = listener.accept().await {
                    tokio::spawn(async move {
                        let mut buf = [0u8; 1024];
                        let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;

                        let body = format_prometheus_metrics();
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/plain; version=0.0.4; charset=utf-8\r\nContent-Length: {}\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ =
                            tokio::io::AsyncWriteExt::write_all(&mut stream, response.as_bytes())
                                .await;
                    });
                }
            }
        });
    });
}

/// Format all metrics in Prometheus exposition format.
fn format_prometheus_metrics() -> String {
    let mut out = String::new();

    // Counters
    let counters = METRICS.counters.lock().unwrap();
    for (k, v) in counters.iter() {
        // Convert ryo.http.server.request_count{method=get,...} format
        // to prometheus: ryo_http_server_request_count{method="get",...} value
        let (name, labels) = parse_metric_key(k);
        let prom_name = name.replace('.', "_");
        out.push_str(&format!("{}{} {}\n", prom_name, labels, v));
    }

    // Gauges
    let gauges = METRICS.gauges.lock().unwrap();
    for (k, v) in gauges.iter() {
        let (name, labels) = parse_metric_key(k);
        let prom_name = name.replace('.', "_");
        out.push_str(&format!("{}{} {}\n", prom_name, labels, v));
    }

    // Histograms (emit sum and count)
    let histograms = METRICS.histograms.lock().unwrap();
    for (k, values) in histograms.iter() {
        let (name, labels) = parse_metric_key(k);
        let prom_name = name.replace('.', "_");
        let sum: f64 = values.iter().sum();
        let count = values.len();
        out.push_str(&format!("{}_sum{} {}\n", prom_name, labels, sum));
        out.push_str(&format!("{}_count{} {}\n", prom_name, labels, count));
    }

    out
}

/// Parse a metric key like `name{k=v,k2=v2}` into (name, `{k="v",k2="v2"}`)
fn parse_metric_key(key: &str) -> (&str, String) {
    if let Some(brace) = key.find('{') {
        let name = &key[..brace];
        let labels_raw = &key[brace + 1..key.len() - 1];
        // Re-quote label values for Prometheus format
        let parts: Vec<String> = labels_raw
            .split(',')
            .filter(|s| !s.is_empty())
            .map(|pair| {
                if let Some(eq) = pair.find('=') {
                    let k = &pair[..eq];
                    let v = &pair[eq + 1..];
                    format!("{}=\"{}\"", k, v)
                } else {
                    pair.to_string()
                }
            })
            .collect();
        (name, format!("{{{}}}", parts.join(",")))
    } else {
        (key, String::new())
    }
}

// ═════════════════════════════════════════════════════════════════
//  Per-signal exporter init (multi-exporter config)
// ═════════════════════════════════════════════════════════════════

/// Initialize a per-signal exporter (traces, metrics, or logs).
/// For `metrics: prometheus({port: N})` this actually spins up the scrape HTTP
/// listener; other signals currently only log the config (full per-signal
/// routing is tracked as future work).
pub fn init_signal_exporter(signal: &str, exporter: &ryo_compiler::ast::TelemetryExporter) {
    let desc = match exporter {
        ryo_compiler::ast::TelemetryExporter::Console => "console()".to_string(),
        ryo_compiler::ast::TelemetryExporter::ConsoleFile(f) => {
            format!("console({{file: \"{}\"}})", f)
        }
        ryo_compiler::ast::TelemetryExporter::Otlp(cfg) => {
            format!("otlp(\"{}\")", cfg.endpoint)
        }
        ryo_compiler::ast::TelemetryExporter::OtlpGrpc(cfg) => {
            format!("otlp_grpc(\"{}\")", cfg.endpoint)
        }
        ryo_compiler::ast::TelemetryExporter::Prometheus(cfg) => {
            // Only the metrics signal needs an HTTP scrape endpoint; binding it
            // for traces/logs would just leak a port without serving anything.
            if signal == "metrics" {
                init_prometheus_endpoint(cfg.port);
            }
            format!("prometheus({{port: {}}})", cfg.port)
        }
    };
    println!("  {signal} exporter: {desc}");
}

// ═════════════════════════════════════════════════════════════════
//  Resource attributes
// ═════════════════════════════════════════════════════════════════

/// Store resource attributes that are attached to all exported telemetry.
pub fn set_resource_attributes(attrs: Vec<(String, String)>) {
    *RESOURCE_ATTRS.lock().unwrap() = attrs;
}

// ═════════════════════════════════════════════════════════════════
//  Trace ID generation & thread-local management
// ═════════════════════════════════════════════════════════════════

/// Generate a 128-bit trace ID as a 32-char hex string.
pub fn generate_trace_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);

    // Combine timestamp bits + sequential counter for uniqueness
    let high = ts;
    let low = seq ^ (ts.wrapping_mul(6364136223846793005));
    format!("{:016x}{:016x}", high, low)
}

/// Set the current request's trace_id in the thread-local.
/// Called by the server runtime at the start of each request.
pub fn set_current_trace_id(trace_id: Option<String>) {
    CURRENT_TRACE_ID.with(|t| *t.borrow_mut() = trace_id);
}

/// Get the current request's trace_id from the thread-local.
pub fn get_current_trace_id() -> Option<String> {
    CURRENT_TRACE_ID.with(|t| t.borrow().clone())
}

// ═════════════════════════════════════════════════════════════════
//  Metrics snapshot (intrinsic)
// ═════════════════════════════════════════════════════════════════

fn metrics_snapshot() -> Option<Result<Value, String>> {
    let mut result: HashMap<Arc<str>, Value> = HashMap::new();

    // Counters
    let counters = METRICS.counters.lock().unwrap();
    let counter_map: HashMap<Arc<str>, Value> = counters
        .iter()
        .map(|(k, v)| (Arc::from(k.as_str()), Value::number(*v)))
        .collect();
    result.insert(Arc::from("counters"), Value::map(counter_map));

    // Gauges
    let gauges = METRICS.gauges.lock().unwrap();
    let gauge_map: HashMap<Arc<str>, Value> = gauges
        .iter()
        .map(|(k, v)| (Arc::from(k.as_str()), Value::number(*v)))
        .collect();
    result.insert(Arc::from("gauges"), Value::map(gauge_map));

    // Histograms (export as { key: { count, sum, min, max, avg } })
    let histograms = METRICS.histograms.lock().unwrap();
    let hist_map: HashMap<Arc<str>, Value> = histograms
        .iter()
        .map(|(k, values)| {
            let mut m: HashMap<Arc<str>, Value> = HashMap::new();
            let count = values.len() as f64;
            let sum: f64 = values.iter().sum();
            let min = values.iter().cloned().fold(f64::INFINITY, f64::min);
            let max = values.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
            let avg = if count > 0.0 { sum / count } else { 0.0 };
            m.insert(Arc::from("count"), Value::number(count));
            m.insert(Arc::from("sum"), Value::number(sum));
            m.insert(
                Arc::from("min"),
                Value::number(if min.is_finite() { min } else { 0.0 }),
            );
            m.insert(
                Arc::from("max"),
                Value::number(if max.is_finite() { max } else { 0.0 }),
            );
            m.insert(Arc::from("avg"), Value::number(avg));
            (Arc::from(k.as_str()), Value::map(m))
        })
        .collect();
    result.insert(Arc::from("histograms"), Value::map(hist_map));

    Some(Ok(Value::map(result)))
}
