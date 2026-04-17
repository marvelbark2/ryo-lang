//! In-memory cache driver for `config cache { driver: "memory" }`.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::runtime::value::Value;

struct CacheEntry {
    value: Value,
    expires_at: Option<Instant>,
}

type CacheMap = HashMap<String, HashMap<String, CacheEntry>>;

static STORE: OnceLock<Mutex<CacheMap>> = OnceLock::new();

fn store() -> &'static Mutex<CacheMap> {
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn get(config_name: &str, key: &str) -> Value {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    if let Some(entry) = cache.get(key) {
        if let Some(expires) = entry.expires_at {
            if Instant::now() >= expires {
                cache.remove(key);
                return Value::null();
            }
        }
        entry.value.clone()
    } else {
        Value::null()
    }
}

pub fn set(config_name: &str, key: &str, value: Value, ttl_ms: Option<u64>) {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    let expires_at = ttl_ms.map(|ms| Instant::now() + Duration::from_millis(ms));
    cache.insert(key.to_string(), CacheEntry { value, expires_at });
}

pub fn del(config_name: &str, key: &str) -> bool {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    cache.remove(key).is_some()
}

pub fn has(config_name: &str, key: &str) -> bool {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    if let Some(entry) = cache.get(key) {
        if let Some(expires) = entry.expires_at {
            if Instant::now() >= expires {
                cache.remove(key);
                return false;
            }
        }
        true
    } else {
        false
    }
}

pub fn clear(config_name: &str) {
    let mut s = store().lock().unwrap();
    s.remove(config_name);
}

pub fn keys(config_name: &str) -> Value {
    let s = store().lock().unwrap();
    if let Some(cache) = s.get(config_name) {
        let keys: Vec<Value> = cache.keys().map(|k| Value::str(k)).collect();
        Value::list(keys)
    } else {
        Value::list(vec![])
    }
}
