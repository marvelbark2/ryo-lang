use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use super::{RcStr, Value};

/// Map key wrapper with value-key semantics.
///
/// Primitive keys compare by value; heap/object-like keys compare by identity
/// via raw bits so mutable containers remain stable as keys after insertion.
#[derive(Debug, Clone)]
pub struct MapValueKey(Value);

impl MapValueKey {
    #[inline]
    pub fn new(key: &Value) -> Self {
        Self(key.clone())
    }

    #[inline]
    pub fn from_value(key: Value) -> Self {
        Self(key)
    }

    #[inline]
    pub fn from_str(key: RcStr) -> Self {
        Self(Value::str(key.as_ref()))
    }

    #[inline]
    pub fn as_value(&self) -> &Value {
        &self.0
    }

    #[inline]
    pub fn to_value(&self) -> Value {
        self.0.clone()
    }

    #[inline]
    pub fn as_str(&self) -> Option<&str> {
        self.0.as_str_val()
    }
}

impl PartialEq for MapValueKey {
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

impl Eq for MapValueKey {}

impl Hash for MapValueKey {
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

const MAX_MAP_POOL: usize = 64;
const MAX_SMALL_VEC_POOL: usize = 128;
pub const SMALL_MAP_MAX: usize = 8;

thread_local! {
    static MAP_POOL: std::cell::RefCell<Vec<FxHashMap<MapValueKey, Value>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static SMALL_VEC_POOL: std::cell::RefCell<Vec<SmallVec<[(MapValueKey, Value); SMALL_MAP_MAX]>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[inline]
pub(crate) fn take_pooled_map() -> FxHashMap<MapValueKey, Value> {
    MAP_POOL
        .with(|pool| pool.borrow_mut().pop())
        .unwrap_or_default()
}

#[inline]
pub(crate) fn take_pooled_small_vec() -> SmallVec<[(MapValueKey, Value); SMALL_MAP_MAX]> {
    SMALL_VEC_POOL
        .with(|pool| pool.borrow_mut().pop())
        .unwrap_or_default()
}

/// A map that uses a flat `Vec` for small sizes (≤8 entries) and promotes to
/// `HashMap` when it grows beyond that threshold. Eliminates SipHash overhead
/// for the common 3-field response maps.
#[derive(Debug)]
pub enum RyoMap {
    Small(SmallVec<[(MapValueKey, Value); SMALL_MAP_MAX]>),
    Large(FxHashMap<MapValueKey, Value>),
}

impl RyoMap {
    #[inline]
    pub fn new() -> Self {
        RyoMap::Small(SmallVec::new())
    }

    #[inline]
    pub fn with_capacity(n: usize) -> Self {
        if n <= SMALL_MAP_MAX {
            let mut v = take_pooled_small_vec();
            if v.capacity() < n {
                v.reserve(n - v.capacity());
            }
            RyoMap::Small(v)
        } else {
            RyoMap::Large(FxHashMap::with_capacity_and_hasher(n, Default::default()))
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        match self {
            RyoMap::Small(v) => v.len(),
            RyoMap::Large(m) => m.len(),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        match self {
            RyoMap::Small(v) => v.is_empty(),
            RyoMap::Large(m) => m.is_empty(),
        }
    }

    #[inline]
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            RyoMap::Small(v) => {
                for (k, val) in v {
                    if k.as_str() == Some(key) {
                        return Some(val);
                    }
                }
                None
            }
            RyoMap::Large(m) => m
                .iter()
                .find_map(|(k, v)| (k.as_str() == Some(key)).then_some(v)),
        }
    }

    #[inline]
    pub fn get_value(&self, key: &Value) -> Option<&Value> {
        let key = MapValueKey::new(key);
        match self {
            RyoMap::Small(v) => v.iter().find(|(k, _)| k == &key).map(|(_, val)| val),
            RyoMap::Large(m) => m.get(&key),
        }
    }

    #[inline]
    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    #[inline]
    pub fn contains_value_key(&self, key: &Value) -> bool {
        self.get_value(key).is_some()
    }

    #[inline]
    pub fn insert(&mut self, key: RcStr, value: Value) {
        self.insert_value(Value::str(key.as_ref()), value);
    }

    #[inline]
    pub fn insert_value(&mut self, key: Value, value: Value) {
        let key = MapValueKey::from_value(key);
        match self {
            RyoMap::Small(v) => {
                for (k, existing) in v.iter_mut() {
                    if *k == key {
                        *existing = value;
                        return;
                    }
                }
                if v.len() >= SMALL_MAP_MAX {
                    let mut map =
                        FxHashMap::with_capacity_and_hasher(v.len() + 1, Default::default());
                    for (k, val) in v.drain(..) {
                        map.insert(k, val);
                    }
                    map.insert(key, value);
                    *self = RyoMap::Large(map);
                } else {
                    v.push((key, value));
                }
            }
            RyoMap::Large(m) => {
                m.insert(key, value);
            }
        }
    }

    /// Insert a key that is guaranteed to be absent (skips the duplicate scan).
    /// Calling this with a key that already exists is safe but may produce a map
    /// with duplicate entries in the Small variant — only call when the key is
    /// provably new (e.g. struct field initialisation where each field name is
    /// unique by construction).
    #[inline]
    pub fn insert_new(&mut self, key: RcStr, value: Value) {
        self.insert_new_value(Value::str(key.as_ref()), value);
    }

    #[inline]
    pub fn insert_new_value(&mut self, key: Value, value: Value) {
        let key = MapValueKey::from_value(key);
        self.insert_new_key(key, value);
    }

    /// Insert with a **pre-built** `MapValueKey`. Used by the typed-DB
    /// decoder (Phase 6.3) where the key is interned once at boot and
    /// only cloned per row — skips the `Value::str + from_value` wrap
    /// the generic `insert_new` path goes through.
    #[inline]
    pub fn insert_new_key(&mut self, key: MapValueKey, value: Value) {
        match self {
            RyoMap::Small(v) => {
                if v.len() >= SMALL_MAP_MAX {
                    let mut map =
                        FxHashMap::with_capacity_and_hasher(v.len() + 1, Default::default());
                    for (k, val) in v.drain(..) {
                        map.insert(k, val);
                    }
                    map.insert(key, value);
                    *self = RyoMap::Large(map);
                } else {
                    v.push((key, value));
                }
            }
            RyoMap::Large(m) => {
                m.insert(key, value);
            }
        }
    }

    #[inline]
    pub fn reserve(&mut self, additional: usize) {
        match self {
            RyoMap::Small(v) => {
                if v.len() + additional > SMALL_MAP_MAX {
                    let mut map = FxHashMap::with_capacity_and_hasher(
                        v.len() + additional,
                        Default::default(),
                    );
                    for (k, val) in v.drain(..) {
                        map.insert(k, val);
                    }
                    *self = RyoMap::Large(map);
                } else {
                    v.reserve(additional);
                }
            }
            RyoMap::Large(m) => m.reserve(additional),
        }
    }

    #[inline]
    pub fn clear(&mut self) {
        match self {
            RyoMap::Small(v) => v.clear(),
            RyoMap::Large(m) => m.clear(),
        }
    }

    #[inline]
    pub fn iter(&self) -> RyoMapIter<'_> {
        match self {
            RyoMap::Small(v) => RyoMapIter::Small(v.iter()),
            RyoMap::Large(m) => RyoMapIter::Large(m.iter()),
        }
    }

    #[inline]
    pub fn remove(&mut self, key: &str) {
        match self {
            RyoMap::Small(v) => {
                if let Some(pos) = v.iter().position(|(k, _)| k.as_str() == Some(key)) {
                    v.remove(pos);
                }
            }
            RyoMap::Large(m) => {
                if let Some(existing_key) = m.keys().find(|k| k.as_str() == Some(key)).cloned() {
                    m.remove(&existing_key);
                }
            }
        }
    }

    #[inline]
    pub fn remove_value(&mut self, key: &Value) {
        let key = MapValueKey::new(key);
        match self {
            RyoMap::Small(v) => {
                if let Some(pos) = v.iter().position(|(k, _)| k == &key) {
                    v.remove(pos);
                }
            }
            RyoMap::Large(m) => {
                m.remove(&key);
            }
        }
    }

    pub fn keys(&self) -> impl Iterator<Item = &Value> + '_ {
        self.iter().map(|(k, _)| k)
    }

    pub fn values(&self) -> impl Iterator<Item = &Value> + '_ {
        self.iter().map(|(_, v)| v)
    }
}

impl Clone for RyoMap {
    fn clone(&self) -> Self {
        match self {
            RyoMap::Small(v) => RyoMap::Small(v.clone()),
            RyoMap::Large(m) => RyoMap::Large(m.clone()),
        }
    }
}

impl PartialEq for RyoMap {
    fn eq(&self, other: &Self) -> bool {
        if self.len() != other.len() {
            return false;
        }
        self.iter().all(|(k, v)| other.get_value(k) == Some(v))
    }
}

impl Eq for RyoMap {}

impl Default for RyoMap {
    fn default() -> Self {
        RyoMap::new()
    }
}

impl From<HashMap<RcStr, Value>> for RyoMap {
    fn from(m: HashMap<RcStr, Value>) -> Self {
        if m.len() <= SMALL_MAP_MAX {
            let mut v = take_pooled_small_vec();
            v.extend(m.into_iter().map(|(k, v)| (MapValueKey::from_str(k), v)));
            RyoMap::Small(v)
        } else {
            let mut fx = FxHashMap::with_capacity_and_hasher(m.len(), Default::default());
            for (k, v) in m {
                fx.insert(MapValueKey::from_str(k), v);
            }
            RyoMap::Large(fx)
        }
    }
}

impl From<FxHashMap<RcStr, Value>> for RyoMap {
    #[inline]
    fn from(m: FxHashMap<RcStr, Value>) -> Self {
        if m.len() <= SMALL_MAP_MAX {
            let mut v = take_pooled_small_vec();
            v.extend(m.into_iter().map(|(k, v)| (MapValueKey::from_str(k), v)));
            RyoMap::Small(v)
        } else {
            let mut fx = FxHashMap::with_capacity_and_hasher(m.len(), Default::default());
            for (k, v) in m {
                fx.insert(MapValueKey::from_str(k), v);
            }
            RyoMap::Large(fx)
        }
    }
}

impl From<HashMap<MapValueKey, Value>> for RyoMap {
    fn from(m: HashMap<MapValueKey, Value>) -> Self {
        if m.len() <= SMALL_MAP_MAX {
            let mut v = take_pooled_small_vec();
            v.extend(m);
            RyoMap::Small(v)
        } else {
            let mut fx = FxHashMap::with_capacity_and_hasher(m.len(), Default::default());
            for (k, v) in m {
                fx.insert(k, v);
            }
            RyoMap::Large(fx)
        }
    }
}

impl From<FxHashMap<MapValueKey, Value>> for RyoMap {
    #[inline]
    fn from(m: FxHashMap<MapValueKey, Value>) -> Self {
        if m.len() <= SMALL_MAP_MAX {
            let mut v = take_pooled_small_vec();
            v.extend(m);
            RyoMap::Small(v)
        } else {
            RyoMap::Large(m)
        }
    }
}

pub enum RyoMapIter<'a> {
    Small(std::slice::Iter<'a, (MapValueKey, Value)>),
    Large(std::collections::hash_map::Iter<'a, MapValueKey, Value>),
}

impl<'a> Iterator for RyoMapIter<'a> {
    type Item = (&'a Value, &'a Value);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            RyoMapIter::Small(it) => it.next().map(|(k, v)| (k.as_value(), v)),
            RyoMapIter::Large(it) => it.next().map(|(k, v)| (k.as_value(), v)),
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            RyoMapIter::Small(it) => it.size_hint(),
            RyoMapIter::Large(it) => it.size_hint(),
        }
    }
}

pub enum RyoMapIntoIter {
    Small(smallvec::IntoIter<[(MapValueKey, Value); SMALL_MAP_MAX]>),
    Large(std::collections::hash_map::IntoIter<MapValueKey, Value>),
}

impl Iterator for RyoMapIntoIter {
    type Item = (Value, Value);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            RyoMapIntoIter::Small(it) => it.next().map(|(k, v)| (k.to_value(), v)),
            RyoMapIntoIter::Large(it) => it.next().map(|(k, v)| (k.to_value(), v)),
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            RyoMapIntoIter::Small(it) => it.size_hint(),
            RyoMapIntoIter::Large(it) => it.size_hint(),
        }
    }
}

impl IntoIterator for RyoMap {
    type Item = (Value, Value);
    type IntoIter = RyoMapIntoIter;

    fn into_iter(self) -> Self::IntoIter {
        match self {
            RyoMap::Small(v) => RyoMapIntoIter::Small(v.into_iter()),
            RyoMap::Large(m) => RyoMapIntoIter::Large(m.into_iter()),
        }
    }
}

#[inline]
pub(crate) fn recycle_ryo_map(ryo_map: &mut RyoMap) {
    ryo_map.clear();
    match ryo_map {
        RyoMap::Large(_) => {
            MAP_POOL.with(|pool| {
                if let Ok(mut p) = pool.try_borrow_mut()
                    && p.len() < MAX_MAP_POOL
                    && let RyoMap::Large(m) = std::mem::take(ryo_map) {
                        p.push(m);
                    }
            });
        }
        RyoMap::Small(_) => {
            SMALL_VEC_POOL.with(|pool| {
                if let Ok(mut p) = pool.try_borrow_mut()
                    && p.len() < MAX_SMALL_VEC_POOL
                    && let RyoMap::Small(v) = std::mem::take(ryo_map) {
                        p.push(v);
                    }
            });
        }
    }
}
