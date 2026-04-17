//! In-memory queue driver for `config queue { driver: "memory" }`.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};

use crate::runtime::value::Value;

/// Key: (config_name, topic) → queue of values
type QueueMap = HashMap<String, HashMap<String, VecDeque<Value>>>;

static STORE: OnceLock<Mutex<QueueMap>> = OnceLock::new();

fn store() -> &'static Mutex<QueueMap> {
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn publish(config_name: &str, topic: &str, value: Value) {
    let mut s = store().lock().unwrap();
    let queues = s.entry(config_name.to_string()).or_default();
    let queue = queues.entry(topic.to_string()).or_default();
    queue.push_back(value);
}

pub fn pop(config_name: &str, topic: &str) -> Value {
    let mut s = store().lock().unwrap();
    let queues = s.entry(config_name.to_string()).or_default();
    let queue = queues.entry(topic.to_string()).or_default();
    queue.pop_front().unwrap_or(Value::null())
}

pub fn count(config_name: &str, topic: &str) -> usize {
    let s = store().lock().unwrap();
    s.get(config_name)
        .and_then(|queues| queues.get(topic))
        .map(|q| q.len())
        .unwrap_or(0)
}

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
