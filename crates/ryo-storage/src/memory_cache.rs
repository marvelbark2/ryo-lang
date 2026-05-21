//! In-memory cache driver for `config cache { driver: "memory" }`.
//!
//! Full API:
//!   get(key)                → value | null
//!   set(key, value, ttl?)   → null
//!   del/delete(key)         → bool  (true if existed)
//!   has(key)                → bool
//!   keys()                  → [value]
//!   values()                → [value]
//!   entries()               → [{key, value}]
//!   entry(key)                → {key, value} | null
//!   size/len()              → number
//!   clear()                 → null
//!   get_or_set(key, default, ttl?)  → value
//!   get_many([keys])        → {key: value}
//!   set_many({k:v}, ttl?)   → null
//!   del_many([keys])        → number (count deleted)
//!   take(key)               → value | null  (get + remove)
//!   rename(old, new)        → bool
//!   increment(key, amount?) → number
//!   decrement(key, amount?) → number
//!   ttl(key)                → number (ms remaining) | null
//!   expire(key, ttl_ms)     → bool
//!   persist(key)            → bool (remove TTL)
//!   stats()                 → {size, hits, misses, hit_rate, evictions}

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use ryo_value::value::Value;

struct CacheEntry {
    value: Value,
    expires_at: Option<Instant>,
}

/// Per-config-name statistics.
struct CacheStats {
    hits: AtomicU64,
    misses: AtomicU64,
    evictions: AtomicU64,
}

/// Primitive keys use by-value semantics; heap/object-like keys use identity
/// semantics via their tagged raw bits so mutable containers remain stable as
/// keys after insertion.
#[derive(Clone)]
struct CacheKey(Value);

impl CacheKey {
    #[inline]
    fn new(key: &Value) -> Self {
        Self(key.clone())
    }

    #[inline]
    fn to_value(&self) -> Value {
        self.0.clone()
    }
}

impl PartialEq for CacheKey {
    fn eq(&self, other: &Self) -> bool {
        let left = &self.0;
        let right = &other.0;

        if left.is_null() || right.is_null() {
            return left.is_null() && right.is_null();
        }
        if let (Some(a), Some(b)) = (left.as_bool(), right.as_bool()) {
            return a == b;
        }
        if let (Some(a), Some(b)) = (left.as_number(), right.as_number()) {
            return a.to_bits() == b.to_bits();
        }
        if let (Some(a), Some(b)) = (left.as_duration_nanos(), right.as_duration_nanos()) {
            return a == b;
        }
        if let (Some(a), Some(b)) = (left.as_str_val(), right.as_str_val()) {
            return a == b;
        }
        if let (Some(a), Some(b)) = (left.as_bytes_buf(), right.as_bytes_buf()) {
            return *a == *b;
        }

        left.to_bits() == right.to_bits()
    }
}

impl Eq for CacheKey {}

impl Hash for CacheKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let key = &self.0;

        if key.is_null() {
            0u8.hash(state);
            return;
        }
        if let Some(boolean) = key.as_bool() {
            1u8.hash(state);
            boolean.hash(state);
            return;
        }
        if let Some(number) = key.as_number() {
            2u8.hash(state);
            number.to_bits().hash(state);
            return;
        }
        if let Some(duration) = key.as_duration_nanos() {
            17u8.hash(state);
            duration.hash(state);
            return;
        }
        if let Some(text) = key.as_str_val() {
            3u8.hash(state);
            text.hash(state);
            return;
        }
        if let Some(bytes) = key.as_bytes_buf() {
            16u8.hash(state);
            bytes.hash(state);
            return;
        }

        255u8.hash(state);
        key.to_bits().hash(state);
    }
}

impl CacheStats {
    fn new() -> Self {
        Self {
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            evictions: AtomicU64::new(0),
        }
    }
}

type CacheMap = HashMap<String, HashMap<CacheKey, CacheEntry>>;
type StatsMap = HashMap<String, CacheStats>;

static STORE: OnceLock<Mutex<CacheMap>> = OnceLock::new();
static STATS: OnceLock<Mutex<StatsMap>> = OnceLock::new();

fn store() -> &'static Mutex<CacheMap> {
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn stats_store() -> &'static Mutex<StatsMap> {
    STATS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn record_hit(config_name: &str) {
    let mut sm = stats_store().lock().unwrap();
    sm.entry(config_name.to_string())
        .or_insert_with(CacheStats::new)
        .hits
        .fetch_add(1, Ordering::Relaxed);
}

fn record_miss(config_name: &str) {
    let mut sm = stats_store().lock().unwrap();
    sm.entry(config_name.to_string())
        .or_insert_with(CacheStats::new)
        .misses
        .fetch_add(1, Ordering::Relaxed);
}

fn record_eviction(config_name: &str) {
    let mut sm = stats_store().lock().unwrap();
    sm.entry(config_name.to_string())
        .or_insert_with(CacheStats::new)
        .evictions
        .fetch_add(1, Ordering::Relaxed);
}

/// Check if an entry is expired and remove it if so. Returns true if alive.
fn is_alive(cache: &mut HashMap<CacheKey, CacheEntry>, key: &Value, config_name: &str) -> bool {
    let cache_key = CacheKey::new(key);
    if let Some(entry) = cache.get(&cache_key) {
        if let Some(expires) = entry.expires_at {
            if Instant::now() >= expires {
                cache.remove(&cache_key);
                record_eviction(config_name);
                return false;
            }
        }
        true
    } else {
        false
    }
}

// ── Core CRUD ────────────────────────────────────────────────────────────

pub fn get(config_name: &str, key: &Value) -> Value {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    let cache_key = CacheKey::new(key);
    if is_alive(cache, key, config_name) {
        // record_hit(config_name);
        cache.get(&cache_key).unwrap().value.clone()
    } else {
        // record_miss(config_name);
        Value::null()
    }
}

pub fn set(config_name: &str, key: &Value, value: Value, ttl_ms: Option<u64>) {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    let expires_at = ttl_ms.map(|ms| Instant::now() + Duration::from_millis(ms));
    cache.insert(CacheKey::new(key), CacheEntry { value, expires_at });
}

pub fn del(config_name: &str, key: &Value) -> bool {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    cache.remove(&CacheKey::new(key)).is_some()
}

pub fn has(config_name: &str, key: &Value) -> bool {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    is_alive(cache, key, config_name)
}

pub fn clear(config_name: &str) {
    let mut s = store().lock().unwrap();
    s.remove(config_name);
    // Reset stats for this config
    let mut sm = stats_store().lock().unwrap();
    sm.remove(config_name);
}

pub fn keys(config_name: &str) -> Value {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    // Evict expired entries first
    evict_expired(cache, config_name);
    let keys: Vec<Value> = cache.keys().map(CacheKey::to_value).collect();
    Value::list(keys)
}

// ── Extended read operations ─────────────────────────────────────────────

pub fn values(config_name: &str) -> Value {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    evict_expired(cache, config_name);
    let vals: Vec<Value> = cache.values().map(|e| e.value.clone()).collect();
    Value::list(vals)
}

pub fn entries(config_name: &str) -> Value {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    evict_expired(cache, config_name);
    let pairs: Vec<Value> = cache
        .iter()
        .map(|(k, e)| {
            let mut m = HashMap::new();
            m.insert(Arc::<str>::from("key"), k.to_value());
            m.insert(Arc::<str>::from("value"), e.value.clone());
            Value::map(m)
        })
        .collect();
    Value::list(pairs)
}

pub fn entry(config_name: &str, key: &Value) -> Value {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    evict_expired(cache, config_name);
    let cache_key = CacheKey::new(key);
    if let Some(e) = cache.get(&cache_key) {
        let mut m = HashMap::new();
        m.insert(Arc::<str>::from("key"), cache_key.to_value());
        m.insert(Arc::<str>::from("value"), e.value.clone());
        Value::map(m)
    } else {
        Value::null()
    }
}

pub fn size(config_name: &str) -> usize {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    evict_expired(cache, config_name);
    cache.len()
}

// ── Batch operations ─────────────────────────────────────────────────────

pub fn get_many(config_name: &str, keys_list: &[String]) -> Value {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    let mut result = HashMap::new();
    for key in keys_list {
        let key_value = Value::str(key);
        let cache_key = CacheKey::new(&key_value);
        if is_alive(cache, &key_value, config_name) {
            record_hit(config_name);
            result.insert(
                Arc::<str>::from(key.as_str()),
                cache.get(&cache_key).unwrap().value.clone(),
            );
        } else {
            record_miss(config_name);
            result.insert(Arc::<str>::from(key.as_str()), Value::null());
        }
    }
    Value::map(result)
}

pub fn set_many(config_name: &str, pairs: &[(String, Value)], ttl_ms: Option<u64>) {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    let expires_at = ttl_ms.map(|ms| Instant::now() + Duration::from_millis(ms));
    for (key, value) in pairs {
        cache.insert(
            CacheKey::new(&Value::str(key)),
            CacheEntry {
                value: value.clone(),
                expires_at,
            },
        );
    }
}

pub fn del_many(config_name: &str, keys_list: &[String]) -> usize {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    let mut count = 0;
    for key in keys_list {
        if cache.remove(&CacheKey::new(&Value::str(key))).is_some() {
            count += 1;
        }
    }
    count
}

// ── Atomic operations ────────────────────────────────────────────────────

pub fn take(config_name: &str, key: &Value) -> Value {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    if let Some(entry) = cache.remove(&CacheKey::new(key)) {
        if let Some(expires) = entry.expires_at {
            if Instant::now() >= expires {
                record_eviction(config_name);
                record_miss(config_name);
                return Value::null();
            }
        }
        record_hit(config_name);
        entry.value
    } else {
        record_miss(config_name);
        Value::null()
    }
}

pub fn get_or_set(config_name: &str, key: &Value, default: Value, ttl_ms: Option<u64>) -> Value {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    let cache_key = CacheKey::new(key);
    // Check if existing and alive
    if is_alive(cache, key, config_name) {
        record_hit(config_name);
        return cache.get(&cache_key).unwrap().value.clone();
    }
    // Not found or expired — set the default
    record_miss(config_name);
    let expires_at = ttl_ms.map(|ms| Instant::now() + Duration::from_millis(ms));
    cache.insert(
        cache_key,
        CacheEntry {
            value: default.clone(),
            expires_at,
        },
    );
    default
}

pub fn rename(config_name: &str, old_key: &Value, new_key: &Value) -> bool {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    if let Some(entry) = cache.remove(&CacheKey::new(old_key)) {
        // Check not expired
        if let Some(expires) = entry.expires_at {
            if Instant::now() >= expires {
                record_eviction(config_name);
                return false;
            }
        }
        cache.insert(CacheKey::new(new_key), entry);
        true
    } else {
        false
    }
}

pub fn increment(config_name: &str, key: &Value, amount: f64) -> Value {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    let cache_key = CacheKey::new(key);
    let current = if is_alive(cache, key, config_name) {
        cache
            .get(&cache_key)
            .and_then(|e| e.value.as_number())
            .unwrap_or(0.0)
    } else {
        0.0
    };
    let new_val = current + amount;
    // Preserve existing TTL if the entry exists
    let expires_at = cache.get(&cache_key).and_then(|e| e.expires_at);
    cache.insert(
        cache_key,
        CacheEntry {
            value: Value::number(new_val),
            expires_at,
        },
    );
    Value::number(new_val)
}

pub fn decrement(config_name: &str, key: &Value, amount: f64) -> Value {
    increment(config_name, key, -amount)
}

// ── TTL management ───────────────────────────────────────────────────────

/// Returns remaining TTL in milliseconds, or null if no TTL or key doesn't exist.
pub fn ttl(config_name: &str, key: &Value) -> Value {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    if !is_alive(cache, key, config_name) {
        return Value::null();
    }
    match cache.get(&CacheKey::new(key)).and_then(|e| e.expires_at) {
        Some(expires) => {
            let now = Instant::now();
            if expires > now {
                Value::number((expires - now).as_millis() as f64)
            } else {
                Value::null()
            }
        }
        None => Value::number(-1.0), // -1 means no TTL (persistent)
    }
}

/// Set or update TTL on an existing key. Returns false if key doesn't exist.
pub fn expire(config_name: &str, key: &Value, ttl_ms: u64) -> bool {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    if !is_alive(cache, key, config_name) {
        return false;
    }
    if let Some(entry) = cache.get_mut(&CacheKey::new(key)) {
        entry.expires_at = Some(Instant::now() + Duration::from_millis(ttl_ms));
        true
    } else {
        false
    }
}

/// Remove TTL from a key (make persistent). Returns false if key doesn't exist.
pub fn persist(config_name: &str, key: &Value) -> bool {
    let mut s = store().lock().unwrap();
    let cache = s.entry(config_name.to_string()).or_default();
    if !is_alive(cache, key, config_name) {
        return false;
    }
    if let Some(entry) = cache.get_mut(&CacheKey::new(key)) {
        entry.expires_at = None;
        true
    } else {
        false
    }
}

// ── Statistics ───────────────────────────────────────────────────────────

pub fn stats(config_name: &str) -> Value {
    let s = store().lock().unwrap();
    let sm = stats_store().lock().unwrap();
    let cache_size = s.get(config_name).map(|c| c.len()).unwrap_or(0);

    let (hits, misses, evictions) = if let Some(st) = sm.get(config_name) {
        (
            st.hits.load(Ordering::Relaxed),
            st.misses.load(Ordering::Relaxed),
            st.evictions.load(Ordering::Relaxed),
        )
    } else {
        (0, 0, 0)
    };

    let total = hits + misses;
    let hit_rate = if total > 0 {
        (hits as f64) / (total as f64)
    } else {
        0.0
    };

    let mut m = HashMap::new();
    m.insert(Arc::<str>::from("size"), Value::number(cache_size as f64));
    m.insert(Arc::<str>::from("hits"), Value::number(hits as f64));
    m.insert(Arc::<str>::from("misses"), Value::number(misses as f64));
    m.insert(
        Arc::<str>::from("evictions"),
        Value::number(evictions as f64),
    );
    m.insert(Arc::<str>::from("hit_rate"), Value::number(hit_rate));
    Value::map(m)
}

// ── Internal helpers ─────────────────────────────────────────────────────

fn evict_expired(cache: &mut HashMap<CacheKey, CacheEntry>, config_name: &str) {
    let now = Instant::now();
    let expired: Vec<CacheKey> = cache
        .iter()
        .filter(|(_, e)| e.expires_at.map_or(false, |exp| now >= exp))
        .map(|(k, _)| k.clone())
        .collect();
    for key in &expired {
        cache.remove(key);
        record_eviction(config_name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_supports_scalar_and_identity_value_keys() {
        let config_name = "value_keys";
        clear(config_name);

        let number_key = Value::number(42.0);
        set(config_name, &number_key, Value::str("answer"), None);
        assert_eq!(
            get(config_name, &Value::number(42.0)).as_str_val(),
            Some("answer")
        );

        let object_key = Value::list(vec![Value::number(1.0)]);
        set(config_name, &object_key, Value::str("object"), None);
        assert_eq!(get(config_name, &object_key).as_str_val(), Some("object"));
        assert!(get(config_name, &Value::list(vec![Value::number(1.0)])).is_null());

        let key_values = keys(config_name);
        let key_list = key_values.as_list().unwrap();
        assert_eq!(key_list.len(), 2);
        assert!(key_list.iter().any(|key| key.as_number() == Some(42.0)));
        assert!(
            key_list
                .iter()
                .any(|key| key.to_bits() == object_key.to_bits())
        );
        drop(key_list);

        clear(config_name);
    }
}
