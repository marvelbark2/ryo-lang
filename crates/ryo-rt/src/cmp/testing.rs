//! A stand-in for the owning modules' bodies in tests: maps whose entries
//! a [`TestBodies`] keeps itself.
//!
//! A map's body is T-RT-07's (T-RT-01: [`crate::desc::Body::Owner`]); until
//! it lands, this lets tests build maps, compare and hash them through the
//! routines of [`super`], and lets other lanes test code that meets maps.
//! Like [`crate::abi::testing`], it is not part of any runtime path.

use core::fmt;
use core::hash::Hasher;
use std::collections::BTreeMap;

use super::{Bodies, MapCursor, NoBodies, stored_key};
use crate::abi::{Item, NativeCx, Owned, Val, Value, WriteError};
use crate::desc::{Body, Kind, TyRef, TypeDesc};
use crate::handle;
use crate::layout::{HEADER_SIZE, Repr};

/// Maps for tests, and a [`Bodies`] that reads them.
///
/// A map made by [`TestBodies::map`] is an object of its map descriptor
/// whose header's `aux` is its number of entries (T-RT-01) and whose body
/// is empty: the entries stay here, sorted by key, and
/// [`Bodies::next_entry`] reads them. `json`, `html` and opaque values are
/// not read ([`Bodies::eq_owned`] answers `None`).
///
/// The values held by its maps are kept by their counts here, so they live
/// as long as this `TestBodies` (and their region).
#[derive(Default)]
pub struct TestBodies<'r> {
    /// Each map's entries, sorted by key, keys unique.
    maps: Vec<Vec<(Value<'r>, Value<'r>)>>,
    /// Each map object's address, to its index in `maps`.
    index: BTreeMap<usize, usize>,
}

impl<'r> TestBodies<'r> {
    /// No maps yet.
    pub fn new() -> TestBodies<'r> {
        TestBodies::default()
    }

    /// Makes a map of descriptor `desc` (a `map<K, V>`) holding `entries`.
    ///
    /// Entries are sorted by key with [`super::cmp`]; where several keys
    /// are equal, the last one given is kept with its value, as a map
    /// literal would. A `float` key is stored as [`stored_key`] gives it
    /// (§6.3(6)). Each key and value is checked against `K` and `V` as a
    /// field would be ([`crate::desc::DescTable::accepts`]).
    ///
    /// [`WriteError::WrongBody`] for a map type with hooks: they would read
    /// a body that this object does not have.
    pub fn map(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        desc: &'r TypeDesc,
        entries: Vec<(Value<'r>, Value<'r>)>,
    ) -> Result<Owned<'r>, WriteError> {
        let Kind::Map { key, value } = desc.kind() else {
            return Err(WriteError::WrongBody);
        };
        if desc.hooks().is_some() {
            return Err(WriteError::WrongBody);
        }
        let (key, value) = (*key, *value);
        let mut kept: Vec<(Value<'r>, Value<'r>)> = Vec::with_capacity(entries.len());
        for (k, v) in entries {
            check(cx, key, &k)?;
            check(cx, value, &v)?;
            let k = match k {
                Value::Scalar(s) => Value::Scalar(stored_key(s)),
                other => other,
            };
            kept.push((k, v));
        }
        // A stable sort keeps equal keys in the order given, so the last of
        // each run is the one a literal keeps.
        let mut failed = None;
        kept.sort_by(|(a, _), (b, _)| {
            super::cmp(&NoBodies, as_item(a), as_item(b)).unwrap_or_else(|e| {
                failed.get_or_insert(e);
                core::cmp::Ordering::Equal
            })
        });
        if failed.is_some() {
            return Err(WriteError::WrongType);
        }
        let mut sorted: Vec<(Value<'r>, Value<'r>)> = Vec::with_capacity(kept.len());
        for (k, v) in kept {
            if let Some(last) = sorted.last_mut()
                && super::eq(&NoBodies, as_item(&last.0), as_item(&k)) == Ok(true)
            {
                *last = (k, v);
                continue;
            }
            sorted.push((k, v));
        }
        let len = u32::try_from(sorted.len()).map_err(|_| WriteError::TooLong)?;
        let ptr = cx.alloc(desc, HEADER_SIZE);
        // SAFETY: `Host::alloc` returns a fresh object with its header
        // written, which nothing else references yet.
        unsafe { ptr.as_ref() }.aux.set(len);
        self.index.insert(ptr.as_ptr() as usize, self.maps.len());
        self.maps.push(sorted);
        // SAFETY: the object is fresh, from a region outliving 'r; its count
        // of one from `Host::alloc` is handed over here. Its body (empty)
        // is the one this stand-in defines for maps, and its `aux` is its
        // number of entries, as T-RT-01 fixes for maps.
        Ok(unsafe { Owned::from_raw(ptr) })
    }

    /// The number of maps made.
    pub fn maps(&self) -> usize {
        self.maps.len()
    }
}

/// An object of `desc` with an empty body, for a type whose body its owning
/// module defines and no code of this crate reads: `json`, `html`, a query,
/// an opaque standard type that is data or a function. Its header's `aux`
/// is zero. Such an object can be passed along, released, and compared
/// through a [`Bodies`] that answers for its type.
///
/// [`WriteError::WrongBody`] for any other descriptor, two kinds with an
/// owned body among them:
///
/// - a map, which [`TestBodies::map`] makes;
/// - a handle (`Socket`, an atom, any stream), whose body this crate defines
///   and its release reads: [`crate::handle::new_object`] makes those, in a
///   region;
/// - a type with hooks ([`TypeDesc::hooks`]), which would read a body that
///   this object does not have: its owner makes its objects.
pub fn owner_object<'r>(
    cx: &mut NativeCx<'_, 'r>,
    desc: &'r TypeDesc,
) -> Result<Owned<'r>, WriteError> {
    if !matches!(desc.body(), Body::Owner)
        || matches!(desc.kind(), Kind::Map { .. })
        || handle::is_handle_desc(desc)
        || desc.hooks().is_some()
    {
        return Err(WriteError::WrongBody);
    }
    let ptr = cx.alloc(desc, HEADER_SIZE);
    // SAFETY: the object is fresh, from a region outliving 'r, with its
    // header written; its count of one from `Host::alloc` is handed over
    // here. Its body is empty, and none of this crate's code reads it: it
    // is `json`, `html`, a query or an opaque type that is no handle, whose
    // body and size only the owning module knows. Release leaves such an
    // object's memory to its region, and copying and freezing refuse it.
    // The two owned bodies this crate does read were refused above: a map's
    // entries, and a handle's id, which releasing the handle reads.
    Ok(unsafe { Owned::from_raw(ptr) })
}

/// Whether `v` may be held where the static type is `ty`.
fn check<'r>(cx: &NativeCx<'_, 'r>, ty: TyRef, v: &Value<'r>) -> Result<(), WriteError> {
    let descs = cx.descs();
    let declared = descs.get(ty.desc).ok_or(WriteError::WrongType)?;
    match (v, declared.repr()) {
        (Value::Void, _) => Err(WriteError::NoValue),
        (Value::Null, _) if ty.nullable => Ok(()),
        (Value::Null, _) => Err(WriteError::NotNullable),
        (Value::Scalar(s), Repr::Scalar(kind)) if s.is_of(kind) => Ok(()),
        (Value::Obj(o), Repr::Ref) if descs.accepts(ty.desc, o.val().desc()) => Ok(()),
        (Value::Obj(_), Repr::Ref) => Err(WriteError::WrongType),
        _ => Err(WriteError::WrongKind),
    }
}

fn as_item<'a>(v: &'a Value<'_>) -> Item<'a> {
    match v {
        Value::Void | Value::Null => Item::Null,
        Value::Scalar(s) => Item::Scalar(*s),
        Value::Obj(o) => Item::Obj(o.val()),
    }
}

impl Bodies for TestBodies<'_> {
    /// The cursor's first word is the number of entries already given.
    fn next_entry<'v>(&'v self, map: Val<'v>, at: &mut MapCursor) -> Option<(Item<'v>, Item<'v>)> {
        let entries = &self.maps[*self.index.get(&(map.as_ptr().as_ptr() as usize))?];
        let (k, v) = entries.get(usize::try_from(at.state[0]).ok()?)?;
        at.state[0] += 1;
        Some((as_item(k), as_item(v)))
    }

    fn eq_owned<'v>(&'v self, _: Val<'v>, _: Val<'v>) -> Option<bool> {
        None
    }

    fn hash_owned(&self, _: Val<'_>, _: &mut dyn Hasher) -> bool {
        false
    }
}

impl fmt::Debug for TestBodies<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestBodies")
            .field("maps", &self.maps.len())
            .finish()
    }
}
