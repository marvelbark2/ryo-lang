//! Interned struct field layouts — the slot-indexing foundation (roadmap #3).
//!
//! A [`StructLayout`] names a struct *shape*'s fields in slot order and is shared
//! (`Arc`) across every instance of that shape — whether a declared type or a
//! projection's selection shape. Per-instance storage then holds only a
//! `[Value]` slot array (no per-field keys), turning construction into one
//! allocation + N writes and field access into a slot index.
//!
//! Field names are stored as `Value::str` so a slot store can iterate
//! `(&Value, &Value)` pairs (matching `RyoMap::iter`) by borrowing the shared
//! layout's keys — the keys live once in the layout, never per instance.

use std::sync::Arc;

use super::Value;
use super::defs::RcStr;

/// An ordered, shareable set of field names defining a struct shape's slots.
/// `keys()[i]` is the name of slot `i` (as a `Value::str`).
#[derive(Debug, Clone)]
pub struct StructLayout {
    /// The struct's type name (or the model name, for a projection shape).
    pub type_name: RcStr,
    keys: Box<[Value]>,
}

impl StructLayout {
    /// Build a shared layout from a type name and its fields in slot order.
    pub fn new(type_name: RcStr, names: impl IntoIterator<Item = RcStr>) -> Arc<Self> {
        Arc::new(Self {
            type_name,
            keys: names.into_iter().map(|n| Value::str(n.as_ref())).collect(),
        })
    }

    /// Number of slots (fields).
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// The field-name key occupying `slot` (a `Value::str`), for iteration.
    pub fn key_at(&self, slot: usize) -> Option<&Value> {
        self.keys.get(slot)
    }

    /// All field-name keys, in slot order.
    pub fn keys(&self) -> &[Value] {
        &self.keys
    }

    /// The slot index for `name`, if present. Linear scan — struct shapes are
    /// small (matching the existing `SmallVec` map cost), and resolver/JIT can
    /// bypass it entirely once a slot is known at compile time.
    pub fn slot_of(&self, name: &str) -> Option<usize> {
        self.keys.iter().position(|k| k.as_str_val() == Some(name))
    }
}
