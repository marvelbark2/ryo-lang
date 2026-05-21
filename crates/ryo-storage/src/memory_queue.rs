//! In-memory queue driver for `config queue { driver: "memory" }`.
//!
//! Full API:
//!   publish/push(topic, payload)       → {id, topic, timestamp}
//!   publish_many(topic, [payloads])    → number (count enqueued)
//!   pop(topic)                         → message | null
//!   wait/pop_wait(topic, timeout_ms?)  → message | null
//!   pop_many(topic, n)                 → [message]
//!   peek(topic)                        → message | null (no remove)
//!   peek_many(topic, n)               → [message]
//!   ack(topic, msg_id)                 → bool
//!   nack(topic, msg_id)                → bool (re-queue)
//!   retry(topic, msg_id)               → bool (re-queue with incremented retries)
//!   dead_letter(topic, msg_id, reason) → bool
//!   count/len(topic)                   → number
//!   pending(topic)                     → number (in-flight unacked)
//!   dead_count(topic)                  → number
//!   dead_letters(topic)                → [message]
//!   drain(topic)                       → [message]
//!   drain(topic, n)                    → [message] (up to n)
//!   topics()                           → [string]
//!   has_topic(topic)                   → bool
//!   purge(topic)                       → null (alias for clear(topic))
//!   clear(topic?)                      → null
//!   stats(topic?)                      → {enqueued, delivered, acked, dead, ...}

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use tokio::sync::Notify;
use tokio::time::{Duration, Instant, timeout_at};

use ryo_value::value::Value;

// ── Message type ─────────────────────────────────────────────────────────

static MSG_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

fn next_msg_id() -> u64 {
    MSG_ID_COUNTER.fetch_add(1, Ordering::Relaxed)
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as f64
}

#[derive(Clone)]
struct Message {
    id: u64,
    topic: String,
    payload: Value,
    timestamp: f64,
    retries: u32,
}

impl Message {
    fn new(topic: &str, payload: Value) -> Self {
        Self {
            id: next_msg_id(),
            topic: topic.to_string(),
            payload,
            timestamp: now_ms(),
            retries: 0,
        }
    }

    fn to_value(&self) -> Value {
        let mut m = HashMap::new();
        m.insert(Arc::<str>::from("id"), Value::number(self.id as f64));
        m.insert(Arc::<str>::from("topic"), Value::str(&self.topic));
        m.insert(Arc::<str>::from("payload"), self.payload.clone());
        m.insert(Arc::<str>::from("timestamp"), Value::number(self.timestamp));
        m.insert(
            Arc::<str>::from("retries"),
            Value::number(self.retries as f64),
        );
        Value::map(m)
    }
}

// ── Per-topic statistics ─────────────────────────────────────────────────

struct TopicStats {
    enqueued: AtomicU64,
    delivered: AtomicU64,
    acked: AtomicU64,
    nacked: AtomicU64,
    dead: AtomicU64,
}

impl TopicStats {
    fn new() -> Self {
        Self {
            enqueued: AtomicU64::new(0),
            delivered: AtomicU64::new(0),
            acked: AtomicU64::new(0),
            nacked: AtomicU64::new(0),
            dead: AtomicU64::new(0),
        }
    }
}

// ── Storage ──────────────────────────────────────────────────────────────

struct TopicState {
    /// Ready messages waiting to be consumed (FIFO).
    queue: VecDeque<Message>,
    /// Wakes workers blocked in wait/pop_wait when a ready message is enqueued.
    notify: Arc<Notify>,
    /// In-flight messages: popped but not yet acked.
    in_flight: HashMap<u64, Message>,
    /// Dead letter queue for failed messages.
    dead_letters: VecDeque<Message>,
    /// Per-topic stats.
    stats: TopicStats,
}

impl TopicState {
    fn new() -> Self {
        Self {
            queue: VecDeque::new(),
            notify: Arc::new(Notify::new()),
            in_flight: HashMap::new(),
            dead_letters: VecDeque::new(),
            stats: TopicStats::new(),
        }
    }
}

type QueueMap = HashMap<String, HashMap<String, TopicState>>;

static STORE: OnceLock<Mutex<QueueMap>> = OnceLock::new();

fn store() -> &'static Mutex<QueueMap> {
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn with_topic<F, R>(config_name: &str, topic: &str, f: F) -> R
where
    F: FnOnce(&mut TopicState) -> R,
{
    let mut s = store().lock().unwrap();
    let queues = s.entry(config_name.to_string()).or_default();
    let state = queues
        .entry(topic.to_string())
        .or_insert_with(TopicState::new);
    f(state)
}

fn pop_ready(state: &mut TopicState) -> Option<Value> {
    state.queue.pop_front().map(|msg| {
        state.stats.delivered.fetch_add(1, Ordering::Relaxed);
        let val = msg.to_value();
        state.in_flight.insert(msg.id, msg);
        val
    })
}

// ── Core operations ──────────────────────────────────────────────────────

pub fn publish(config_name: &str, topic: &str, value: Value) -> Value {
    let (result, notify) = with_topic(config_name, topic, |state| {
        let msg = Message::new(topic, value);
        let result = msg.to_value();
        state.stats.enqueued.fetch_add(1, Ordering::Relaxed);
        state.queue.push_back(msg);
        (result, Arc::clone(&state.notify))
    });
    notify.notify_one();
    result
}

pub fn publish_many(config_name: &str, topic: &str, values: &[Value]) -> usize {
    let (count, notify) = with_topic(config_name, topic, |state| {
        let count = values.len();
        for v in values {
            let msg = Message::new(topic, v.clone());
            state.queue.push_back(msg);
        }
        state
            .stats
            .enqueued
            .fetch_add(count as u64, Ordering::Relaxed);
        (count, Arc::clone(&state.notify))
    });
    if count > 0 {
        notify.notify_waiters();
    }
    count
}

pub fn pop(config_name: &str, topic: &str) -> Value {
    with_topic(config_name, topic, |state| {
        pop_ready(state).unwrap_or(Value::null())
    })
}

pub async fn wait(config_name: &str, topic: &str, timeout_ms: Option<u64>) -> Value {
    let deadline = timeout_ms.map(|ms| Instant::now() + Duration::from_millis(ms));

    loop {
        let notify = {
            let mut s = store().lock().unwrap();
            let queues = s.entry(config_name.to_string()).or_default();
            let state = queues
                .entry(topic.to_string())
                .or_insert_with(TopicState::new);
            if let Some(msg) = pop_ready(state) {
                return msg;
            }
            Arc::clone(&state.notify)
        };

        if let Some(deadline) = deadline {
            if Instant::now() >= deadline {
                return Value::null();
            }
            if timeout_at(deadline, notify.notified()).await.is_err() {
                return Value::null();
            }
        } else {
            notify.notified().await;
        }
    }
}

pub fn pop_many(config_name: &str, topic: &str, n: usize) -> Value {
    with_topic(config_name, topic, |state| {
        let take = n.min(state.queue.len());
        let mut results = Vec::with_capacity(take);
        for _ in 0..take {
            if let Some(msg) = state.queue.pop_front() {
                state.stats.delivered.fetch_add(1, Ordering::Relaxed);
                results.push(msg.to_value());
                state.in_flight.insert(msg.id, msg);
            }
        }
        Value::list(results)
    })
}

pub fn peek(config_name: &str, topic: &str) -> Value {
    with_topic(config_name, topic, |state| {
        state
            .queue
            .front()
            .map(|m| m.to_value())
            .unwrap_or(Value::null())
    })
}

pub fn peek_many(config_name: &str, topic: &str, n: usize) -> Value {
    with_topic(config_name, topic, |state| {
        let take = n.min(state.queue.len());
        let results: Vec<Value> = state
            .queue
            .iter()
            .take(take)
            .map(|m| m.to_value())
            .collect();
        Value::list(results)
    })
}

// ── Acknowledgement ──────────────────────────────────────────────────────

pub fn ack(config_name: &str, topic: &str, msg_id: u64) -> bool {
    with_topic(config_name, topic, |state| {
        if state.in_flight.remove(&msg_id).is_some() {
            state.stats.acked.fetch_add(1, Ordering::Relaxed);
            true
        } else {
            false
        }
    })
}

pub fn nack(config_name: &str, topic: &str, msg_id: u64) -> bool {
    let (ok, notify) = with_topic(config_name, topic, |state| {
        if let Some(msg) = state.in_flight.remove(&msg_id) {
            state.stats.nacked.fetch_add(1, Ordering::Relaxed);
            // Re-queue at front for immediate retry
            state.queue.push_front(msg);
            (true, Some(Arc::clone(&state.notify)))
        } else {
            (false, None)
        }
    });
    if let Some(notify) = notify {
        notify.notify_one();
    }
    ok
}

pub fn retry(config_name: &str, topic: &str, msg_id: u64) -> bool {
    let (ok, notify) = with_topic(config_name, topic, |state| {
        if let Some(mut msg) = state.in_flight.remove(&msg_id) {
            msg.retries += 1;
            state.stats.nacked.fetch_add(1, Ordering::Relaxed);
            // Re-queue at back
            state.queue.push_back(msg);
            (true, Some(Arc::clone(&state.notify)))
        } else {
            (false, None)
        }
    });
    if let Some(notify) = notify {
        notify.notify_one();
    }
    ok
}

pub fn dead_letter(config_name: &str, topic: &str, msg_id: u64, reason: &str) -> bool {
    with_topic(config_name, topic, |state| {
        if let Some(mut msg) = state.in_flight.remove(&msg_id) {
            // Attach the reason to the payload by wrapping it
            let mut wrapper = HashMap::new();
            wrapper.insert(Arc::<str>::from("original"), msg.payload.clone());
            wrapper.insert(Arc::<str>::from("reason"), Value::str(reason));
            wrapper.insert(Arc::<str>::from("failed_at"), Value::number(now_ms()));
            msg.payload = Value::map(wrapper);
            state.stats.dead.fetch_add(1, Ordering::Relaxed);
            state.dead_letters.push_back(msg);
            true
        } else {
            false
        }
    })
}

// ── Inspection ───────────────────────────────────────────────────────────

pub fn count(config_name: &str, topic: &str) -> usize {
    with_topic(config_name, topic, |state| state.queue.len())
}

pub fn pending(config_name: &str, topic: &str) -> usize {
    with_topic(config_name, topic, |state| state.in_flight.len())
}

pub fn dead_count(config_name: &str, topic: &str) -> usize {
    with_topic(config_name, topic, |state| state.dead_letters.len())
}

pub fn get_dead_letters(config_name: &str, topic: &str) -> Value {
    with_topic(config_name, topic, |state| {
        let msgs: Vec<Value> = state.dead_letters.iter().map(|m| m.to_value()).collect();
        Value::list(msgs)
    })
}

pub fn drain(config_name: &str, topic: &str, n: Option<usize>) -> Value {
    with_topic(config_name, topic, |state| {
        let take = n.unwrap_or(state.queue.len()).min(state.queue.len());
        let mut results = Vec::with_capacity(take);
        for _ in 0..take {
            if let Some(msg) = state.queue.pop_front() {
                state.stats.delivered.fetch_add(1, Ordering::Relaxed);
                results.push(msg.to_value());
            }
        }
        Value::list(results)
    })
}

pub fn topics(config_name: &str) -> Value {
    let s = store().lock().unwrap();
    if let Some(queues) = s.get(config_name) {
        let names: Vec<Value> = queues.keys().map(|t| Value::str(t)).collect();
        Value::list(names)
    } else {
        Value::list(vec![])
    }
}

pub fn has_topic(config_name: &str, topic: &str) -> bool {
    let s = store().lock().unwrap();
    s.get(config_name)
        .map(|queues| {
            queues
                .get(topic)
                .map(|state| !state.queue.is_empty() || !state.in_flight.is_empty())
                .unwrap_or(false)
        })
        .unwrap_or(false)
}

// ── Lifecycle ────────────────────────────────────────────────────────────

pub fn clear(config_name: &str, topic: Option<&str>) {
    let mut s = store().lock().unwrap();
    if let Some(topic) = topic {
        if let Some(queues) = s.get_mut(config_name) {
            queues.remove(topic);
        }
    } else {
        s.remove(config_name);
    }
}

// ── Statistics ───────────────────────────────────────────────────────────

pub fn stats(config_name: &str, topic: Option<&str>) -> Value {
    let s = store().lock().unwrap();
    if let Some(queues) = s.get(config_name) {
        if let Some(topic_name) = topic {
            // Stats for a single topic
            if let Some(state) = queues.get(topic_name) {
                return topic_stats_value(topic_name, state);
            }
            return Value::null();
        }
        // Aggregate stats across all topics
        let mut total_enqueued: u64 = 0;
        let mut total_delivered: u64 = 0;
        let mut total_acked: u64 = 0;
        let mut total_nacked: u64 = 0;
        let mut total_dead: u64 = 0;
        let mut total_ready: usize = 0;
        let mut total_in_flight: usize = 0;
        let mut topic_details = Vec::new();

        for (name, state) in queues {
            let enqueued = state.stats.enqueued.load(Ordering::Relaxed);
            let delivered = state.stats.delivered.load(Ordering::Relaxed);
            let acked = state.stats.acked.load(Ordering::Relaxed);
            let nacked = state.stats.nacked.load(Ordering::Relaxed);
            let dead = state.stats.dead.load(Ordering::Relaxed);

            total_enqueued += enqueued;
            total_delivered += delivered;
            total_acked += acked;
            total_nacked += nacked;
            total_dead += dead;
            total_ready += state.queue.len();
            total_in_flight += state.in_flight.len();
            topic_details.push(topic_stats_value(name, state));
        }

        let mut m = HashMap::new();
        m.insert(
            Arc::<str>::from("topics_count"),
            Value::number(queues.len() as f64),
        );
        m.insert(
            Arc::<str>::from("enqueued"),
            Value::number(total_enqueued as f64),
        );
        m.insert(
            Arc::<str>::from("delivered"),
            Value::number(total_delivered as f64),
        );
        m.insert(Arc::<str>::from("acked"), Value::number(total_acked as f64));
        m.insert(
            Arc::<str>::from("nacked"),
            Value::number(total_nacked as f64),
        );
        m.insert(Arc::<str>::from("dead"), Value::number(total_dead as f64));
        m.insert(Arc::<str>::from("ready"), Value::number(total_ready as f64));
        m.insert(
            Arc::<str>::from("in_flight"),
            Value::number(total_in_flight as f64),
        );
        m.insert(Arc::<str>::from("topics"), Value::list(topic_details));
        Value::map(m)
    } else {
        let mut m = HashMap::new();
        m.insert(Arc::<str>::from("topics_count"), Value::number(0.0));
        m.insert(Arc::<str>::from("enqueued"), Value::number(0.0));
        m.insert(Arc::<str>::from("delivered"), Value::number(0.0));
        m.insert(Arc::<str>::from("acked"), Value::number(0.0));
        m.insert(Arc::<str>::from("nacked"), Value::number(0.0));
        m.insert(Arc::<str>::from("dead"), Value::number(0.0));
        m.insert(Arc::<str>::from("ready"), Value::number(0.0));
        m.insert(Arc::<str>::from("in_flight"), Value::number(0.0));
        m.insert(Arc::<str>::from("topics"), Value::list(vec![]));
        Value::map(m)
    }
}

fn topic_stats_value(name: &str, state: &TopicState) -> Value {
    let mut m = HashMap::new();
    m.insert(Arc::<str>::from("topic"), Value::str(name));
    m.insert(
        Arc::<str>::from("ready"),
        Value::number(state.queue.len() as f64),
    );
    m.insert(
        Arc::<str>::from("in_flight"),
        Value::number(state.in_flight.len() as f64),
    );
    m.insert(
        Arc::<str>::from("dead"),
        Value::number(state.dead_letters.len() as f64),
    );
    m.insert(
        Arc::<str>::from("enqueued"),
        Value::number(state.stats.enqueued.load(Ordering::Relaxed) as f64),
    );
    m.insert(
        Arc::<str>::from("delivered"),
        Value::number(state.stats.delivered.load(Ordering::Relaxed) as f64),
    );
    m.insert(
        Arc::<str>::from("acked"),
        Value::number(state.stats.acked.load(Ordering::Relaxed) as f64),
    );
    m.insert(
        Arc::<str>::from("nacked"),
        Value::number(state.stats.nacked.load(Ordering::Relaxed) as f64),
    );
    Value::map(m)
}
