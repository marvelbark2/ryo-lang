//! Hybrid struct field storage (slot-indexing, roadmap #3 phase 1b).
//!
//! `Map` is the existing name-keyed [`RyoMap`] — the dynamic fallback, used for
//! everything until later phases migrate hot paths. `Slots` shares an
//! `Arc<StructLayout>` across all instances of a shape and stores only a
//! `Box<[Value]>` (no per-instance keys), so construction is one allocation +
//! N writes and access is a slot index.
//!
//! The map-like API mirrors `RyoMap` so call sites that lock struct `.fields`
//! compile unchanged. A mutation whose key is outside the layout promotes
//! `Slots` → `Map`, so dynamic field addition still works.

use std::sync::Arc;

use super::Value;
use super::defs::RcStr;
use super::layout::StructLayout;
use super::map::{RyoMap, RyoMapIter};

/// `#[repr(u8)]` (Move 3b): readable discriminant at offset 0 so the JIT can
/// guard on `Slots` before inlining a slot load. Field offsets are probed, not
/// hardcoded. Keep `Map` first (disc 0) and `Slots` second (disc 1) for clarity;
/// the probe reads the real values regardless of order.
#[derive(Debug)]
#[repr(u8)]
pub enum FieldStore {
    /// Dynamic, name-keyed (the current representation; the fallback).
    Map(RyoMap),
    /// Slot-indexed against a shared layout; per-instance carries only values.
    Slots {
        layout: Arc<StructLayout>,
        values: Box<[Value]>,
    },
}

impl FieldStore {
    pub fn new() -> Self {
        FieldStore::Map(RyoMap::new())
    }

    pub fn with_capacity(n: usize) -> Self {
        FieldStore::Map(RyoMap::with_capacity(n))
    }

    /// Build a slot-backed store from a shared layout and values in slot order.
    /// `values.len()` must equal `layout.len()`.
    pub fn from_slots(layout: Arc<StructLayout>, values: Box<[Value]>) -> Self {
        debug_assert_eq!(layout.len(), values.len(), "slot count must match layout");
        FieldStore::Slots { layout, values }
    }

    pub fn len(&self) -> usize {
        match self {
            FieldStore::Map(m) => m.len(),
            FieldStore::Slots { values, .. } => values.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            FieldStore::Map(m) => m.get(key),
            FieldStore::Slots { layout, values } => layout.slot_of(key).map(|i| &values[i]),
        }
    }

    /// Direct slot access by compile-time-resolved index (roadmap #3, Move 3).
    /// Only meaningful for `Slots` (the JIT routes here only for declared/sealed
    /// structs, which are always slot-backed). Returns `None` for `Map` so the
    /// caller can fall back to a name lookup rather than read a wrong field.
    #[inline]
    pub fn get_slot(&self, slot: usize) -> Option<&Value> {
        match self {
            FieldStore::Slots { values, .. } => values.get(slot),
            FieldStore::Map(_) => None,
        }
    }

    pub fn get_value(&self, key: &Value) -> Option<&Value> {
        match self {
            FieldStore::Map(m) => m.get_value(key),
            FieldStore::Slots { .. } => key.as_str_val().and_then(|k| self.get(k)),
        }
    }

    pub fn contains_key(&self, key: &str) -> bool {
        match self {
            FieldStore::Map(m) => m.contains_key(key),
            FieldStore::Slots { layout, .. } => layout.slot_of(key).is_some(),
        }
    }

    /// Set or add `key`. On `Slots`, a key in the layout sets its slot; an
    /// unknown key promotes to `Map` first.
    pub fn insert(&mut self, key: RcStr, value: Value) {
        match self {
            FieldStore::Map(m) => m.insert(key, value),
            FieldStore::Slots { layout, values } => match layout.slot_of(&key) {
                Some(i) => values[i] = value,
                None => {
                    self.promote();
                    self.insert(key, value);
                }
            },
        }
    }

    pub fn insert_value(&mut self, key: Value, value: Value) {
        match self {
            FieldStore::Map(m) => m.insert_value(key, value),
            FieldStore::Slots { layout, values } => {
                match key.as_str_val().and_then(|k| layout.slot_of(k)) {
                    Some(i) => values[i] = value,
                    None => {
                        self.promote();
                        self.insert_value(key, value);
                    }
                }
            }
        }
    }

    /// Insert assuming the key is new (struct construction). On `Slots` this
    /// only applies to a layout slot; anything else promotes.
    pub fn insert_new(&mut self, key: RcStr, value: Value) {
        match self {
            FieldStore::Map(m) => m.insert_new(key, value),
            FieldStore::Slots { layout, values } => match layout.slot_of(&key) {
                Some(i) => values[i] = value,
                None => {
                    self.promote();
                    self.insert_new(key, value);
                }
            },
        }
    }

    pub fn insert_new_value(&mut self, key: Value, value: Value) {
        match self {
            FieldStore::Map(m) => m.insert_new_value(key, value),
            FieldStore::Slots { .. } => {
                self.promote();
                self.insert_new_value(key, value);
            }
        }
    }

    /// Empty the store (used by GC reset). A `Slots` store becomes an empty `Map`.
    pub fn clear(&mut self) {
        match self {
            FieldStore::Map(m) => m.clear(),
            FieldStore::Slots { .. } => *self = FieldStore::new(),
        }
    }

    pub fn remove(&mut self, key: &str) {
        match self {
            FieldStore::Map(m) => m.remove(key),
            FieldStore::Slots { .. } => {
                self.promote();
                self.remove(key);
            }
        }
    }

    /// Iterate `(&Value, &Value)` key/value pairs, matching `RyoMap::iter` so
    /// call sites are source-compatible.
    pub fn iter(&self) -> FieldStoreIter<'_> {
        match self {
            FieldStore::Map(m) => FieldStoreIter::Map(m.iter()),
            FieldStore::Slots { layout, values } => FieldStoreIter::Slots {
                keys: layout.keys(),
                values,
                i: 0,
            },
        }
    }

    pub fn values(&self) -> impl Iterator<Item = &Value> + '_ {
        self.iter().map(|(_, v)| v)
    }

    pub fn keys(&self) -> impl Iterator<Item = &Value> + '_ {
        self.iter().map(|(k, _)| k)
    }

    /// Convert a `Slots` store into an equivalent `Map` (no-op for `Map`), so a
    /// key outside the fixed layout can be inserted/removed.
    fn promote(&mut self) {
        if let FieldStore::Slots { layout, values } = self {
            let mut m = RyoMap::with_capacity(values.len());
            for (i, v) in values.iter().enumerate() {
                if let Some(k) = layout.key_at(i) {
                    m.insert_new_value(k.clone(), v.clone());
                }
            }
            *self = FieldStore::Map(m);
        }
    }
}

impl Default for FieldStore {
    fn default() -> Self {
        FieldStore::new()
    }
}

impl From<RyoMap> for FieldStore {
    fn from(m: RyoMap) -> Self {
        FieldStore::Map(m)
    }
}

impl Clone for FieldStore {
    fn clone(&self) -> Self {
        match self {
            FieldStore::Map(m) => FieldStore::Map(m.clone()),
            FieldStore::Slots { layout, values } => FieldStore::Slots {
                layout: Arc::clone(layout),
                values: values.clone(),
            },
        }
    }
}

impl PartialEq for FieldStore {
    fn eq(&self, other: &Self) -> bool {
        if self.len() != other.len() {
            return false;
        }
        // Order-independent set comparison by name, matching map equality.
        self.iter().all(|(k, v)| {
            k.as_str_val()
                .and_then(|name| other.get(name))
                .is_some_and(|ov| ov == v)
        })
    }
}

/// Iterator over `(&Value, &Value)` field pairs, for either backing variant.
pub enum FieldStoreIter<'a> {
    Map(RyoMapIter<'a>),
    Slots {
        keys: &'a [Value],
        values: &'a [Value],
        i: usize,
    },
}

impl<'a> Iterator for FieldStoreIter<'a> {
    type Item = (&'a Value, &'a Value);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            FieldStoreIter::Map(it) => it.next(),
            FieldStoreIter::Slots { keys, values, i } => {
                if *i < values.len() {
                    let pair = (&keys[*i], &values[*i]);
                    *i += 1;
                    Some(pair)
                } else {
                    None
                }
            }
        }
    }
}
