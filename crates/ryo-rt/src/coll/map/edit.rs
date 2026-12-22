//! Changing a map in the place that holds it: the search, then a block that
//! is the place's alone and has room, then a change that cannot fail.

use core::ptr::{self, NonNull};

use super::body::{Body, BodyMut, Layout, SMALL_MAX, Shape};
use super::table;
use crate::abi::{Item, NativeCx, Owned, Value, WriteError};
use crate::cmp::stored_key;
use crate::coll::CollError;
use crate::coll::key::Key;
use crate::coll::raw::{Place, Settled, as_item, in_table};
use crate::desc::{DescTable, TypeDesc};
use crate::layout::{ObjHeader, Repr};
use crate::rc::CopyError;
use crate::rc::release::free_moved;

/// The capacity of a map that gets its first entry without being told how
/// many follow.
const FIRST_CAP: usize = 4;

/// What a map's descriptor says, looked up once.
#[derive(Clone, Copy)]
pub(super) struct Types<'r> {
    pub(super) descs: &'r DescTable,
    pub(super) desc: &'r TypeDesc,
    pub(super) shape: Shape,
    pub(super) key: Settled<'r>,
    pub(super) value: Settled<'r>,
}

impl<'r> Types<'r> {
    /// Checks that `desc` is a map of the context's table that has the hooks
    /// of this module.
    pub(super) fn new(cx: &NativeCx<'_, 'r>, desc: &TypeDesc) -> Result<Types<'r>, CollError> {
        let desc = in_table(cx, desc)?;
        let descs = cx.descs();
        let (shape, key, value) = Shape::of_desc(descs, desc)?;
        Ok(Types {
            descs,
            desc,
            shape,
            key: Settled::new(descs, key),
            value: Settled::new(descs, value),
        })
    }

    /// An empty map with room for `cap` entries.
    pub(super) fn empty(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        cap: usize,
    ) -> Result<Owned<'r>, CollError> {
        self.same_table(cx)?;
        if cap > self.shape.most() {
            return Err(CollError::TooLong);
        }
        let l = Layout::new(self.shape, cap);
        let obj = cx.alloc(self.desc, l.size());
        // SAFETY: a fresh, zeroed block of the size of `l`, which is an
        // empty map once it says its layout; its one count is handed over.
        unsafe {
            BodyMut::init(obj, &l);
            Ok(Owned::from_raw(obj))
        }
    }

    fn same_table(&self, cx: &NativeCx<'_, 'r>) -> Result<(), CollError> {
        if ptr::eq(cx.descs(), self.descs) {
            Ok(())
        } else {
            Err(CopyError::ForeignTable.into())
        }
    }
}

/// The map in `place`. The caller changes it only through `&mut` of the
/// place, and drops the result before.
#[inline]
fn body<'b>(place: &'b Place<'_, '_>) -> Body<'b> {
    // SAFETY: every place given to this module holds a map of it
    // (`Types::new` checked its descriptor), borrowed for 'b.
    unsafe { Body::read(place.obj()) }
}

/// Moves the map to a block with room for `cap` entries, at least as many as
/// it has. If it is shared, the block is a copy, with a count of its own of
/// everything the entries refer to, and the other holders keep the old one.
///
/// Entries keep their numbers unless the map becomes small, where they take
/// their places in key order.
fn remake<'r>(
    place: &mut Place<'_, 'r>,
    t: &Types<'r>,
    cx: &mut NativeCx<'_, 'r>,
    cap: usize,
) -> Result<(), CollError> {
    let new = t.empty(cx, cap)?;
    let from = body(place);
    let n = from.len;
    debug_assert!(n <= cap);
    // SAFETY: the fresh block, which only `new` refers to.
    let mut to = unsafe { BodyMut::new(new.val().as_ptr()) };
    if to.read().l.is_large() {
        // The indexes come first: hashing a key is the one step that can
        // fail, and `new` is still an empty map then.
        let (mut tree, buckets) = to.indexes();
        if from.l.is_large() {
            table::refill(buckets, from.table());
            tree.pack(from.tree().walk());
        } else {
            for id in 0..n {
                table::insert(buckets, from.key(id).hash()?, id as u32);
            }
            tree.pack((0..n).map(|id| (from.key(id).image(), id as u32)));
        }
        // SAFETY: two maps of one shape; `n` entries lie in both.
        unsafe { to.copy_entries(&from, 0, 0, n) };
    } else {
        let mut at = [0; 2];
        let mut place = 0;
        while let Some(id) = from.step(&mut at) {
            // SAFETY: as above, for one entry.
            unsafe { to.copy_entries(&from, id, place, 1) };
            place += 1;
        }
        debug_assert_eq!(place, n);
    }
    let shared = !place.is_own();
    if shared {
        // SAFETY: the slots just copied name what the old map keeps alive.
        unsafe { to.retain(n) };
    }
    // SAFETY: `n` entries are written, whose counts are the new map's: taken
    // just now, or moved, as the old block is freed below without them.
    unsafe { to.set_len(n) };
    let old = place.replace(new);
    if shared {
        drop(old);
    } else {
        // SAFETY: the old map's only count; its contents have moved.
        unsafe { free_moved(old.into_raw()) };
    }
    Ok(())
}

/// `v` as a map stores it as a key (§6.3(6)).
#[inline]
pub(super) fn stored(v: Value<'_>) -> Value<'_> {
    match v {
        Value::Scalar(s) => Value::Scalar(stored_key(s)),
        v => v,
    }
}

/// `m[k] = v`: the value that was there, or `None` for a new entry. The key
/// of an entry that is there stays as it is.
pub(super) fn insert<'r>(
    place: &mut Place<'_, 'r>,
    t: &mut Types<'r>,
    cx: &mut NativeCx<'_, 'r>,
    k: Value<'r>,
    v: Value<'r>,
) -> Result<Option<Value<'r>>, CollError> {
    t.key.check_value(t.descs, &k)?;
    t.value.check_value(t.descs, &v)?;
    let k = stored(k);
    let map = body(place);
    let seek = map.seek(Key::of(as_item(&k)))?;
    let Some(id) = seek.found else {
        add(place, t, cx, seek.at, k, v, false)?;
        return Ok(None);
    };
    if !place.is_own() {
        // As large as it is, so that the entry keeps its number.
        let cap = map.l.cap;
        remake(place, t, cx, cap)?;
    }
    // SAFETY: the map is the place's alone, `id` is an entry of it, and `v`
    // was checked and lives for 'r.
    Ok(Some(unsafe { BodyMut::new(place.obj()).swap_value(id, v) }))
}

/// Adds an entry whose key, stored as `k`, the map does not have. `at` is
/// what the search left ([`super::body::Seek::at`]); `last` says that the
/// key comes after every other. Both parts are of the map's types.
pub(super) fn add<'r>(
    place: &mut Place<'_, 'r>,
    t: &Types<'r>,
    cx: &mut NativeCx<'_, 'r>,
    at: u32,
    k: Value<'r>,
    v: Value<'r>,
    last: bool,
) -> Result<(), CollError> {
    let map = body(place);
    let (len, cap, was_large) = (map.len, map.l.cap, map.l.is_large());
    let full = len == cap;
    if full || !place.is_own() || (was_large && !map.tree().has_room()) {
        let cap = if full {
            let most = t.shape.most();
            if cap >= most {
                return Err(CollError::TooLong);
            }
            (cap * 2).clamp(FIRST_CAP, most)
        } else {
            cap
        };
        remake(place, t, cx, cap)?;
    }
    // SAFETY: the map is the place's alone.
    let mut m = unsafe { BodyMut::new(place.obj()) };
    let map = *m.read();
    let id = if map.l.is_large() {
        let key = Key::of(as_item(&k));
        let hash = if was_large { at } else { key.hash()? };
        let image = key.image();
        let path = if last {
            map.tree().end()
        } else {
            map.tree()
                .descend(image, |id| key.order(map.key(id as usize)))?
        };
        let (mut tree, buckets) = m.indexes();
        tree.insert(&path, image, len as u32);
        table::insert(buckets, hash, len as u32);
        len
    } else {
        // SAFETY: the place that the search found, at most the length, and
        // there is room.
        unsafe { m.open(at as usize) };
        at as usize
    };
    // SAFETY: slot `id` is free, below the capacity; both parts are of the
    // map's types and live for 'r. The entries are then those of `len + 1`.
    unsafe {
        m.put(id, k, v);
        m.set_len(len + 1);
    }
    Ok(())
}

/// Takes out the entry for `k` and returns its value, or `None`, without a
/// copy or a change, if there is none.
pub(super) fn remove<'r>(
    place: &mut Place<'_, 'r>,
    t: &mut Types<'r>,
    cx: &mut NativeCx<'_, 'r>,
    k: Item<'_>,
) -> Result<Option<Value<'r>>, CollError> {
    t.key.check(t.descs, k)?;
    let key = Key::of(k);
    let map = body(place);
    let mut seek = map.seek(key)?;
    if seek.found.is_none() {
        return Ok(None);
    }
    // A map that keeps less than a quarter of its room gives the rest back,
    // which also keeps its tree as low as its entries ask. A block that is
    // copied anyway is made at that size at once.
    let (large, cap, left) = (map.l.is_large(), map.l.cap, map.len - 1);
    let fit = if large && left < cap / 4 {
        (left * 2).max(SMALL_MAX)
    } else {
        cap
    };
    if fit < cap || !place.is_own() {
        remake(place, t, cx, fit)?;
        if large && fit <= SMALL_MAX {
            seek = body(place).seek(key)?;
        }
    }
    let id = seek.found.expect("the key just found");
    // SAFETY: the map is the place's alone.
    let mut m = unsafe { BodyMut::new(place.obj()) };
    let map = *m.read();
    let (key, value) = if map.l.is_large() {
        // The last entry takes the number of the one that goes. Every
        // comparison comes before the first change.
        let way = |key: Key<'_>| {
            let path = map
                .tree()
                .descend(key.image(), |id| key.order(map.key(id as usize)))?;
            assert!(path.found, "an entry that its tree does not find");
            Ok::<_, CollError>(path)
        };
        let path = way(key)?;
        let moved = if id == left {
            None
        } else {
            let key = map.key(left);
            Some((key.hash()?, way(key)?))
        };
        let (mut tree, buckets) = m.indexes();
        table::remove(buckets, seek.at, id as u32);
        if let Some((hash, path)) = moved {
            table::renumber(buckets, hash, left as u32, id as u32);
            tree.renumber(&path, id as u32);
        }
        tree.remove(&path);
        // SAFETY: `id` is an entry of a map held once, whose parts live for
        // 'r; the indexes no longer name the last number.
        unsafe { m.swap_out(id) }
    } else {
        // SAFETY: as above.
        unsafe { m.close(id) }
    };
    // A key is data, whose release runs no code of anyone else's; the value
    // is the caller's to drop.
    drop(key);
    Ok(Some(value))
}

/// Makes room for `more` entries.
pub(super) fn reserve<'r>(
    place: &mut Place<'_, 'r>,
    t: &Types<'r>,
    cx: &mut NativeCx<'_, 'r>,
    more: usize,
) -> Result<(), CollError> {
    let map = body(place);
    let (cap, most) = (map.l.cap, t.shape.most());
    let need = map.len.checked_add(more).filter(|&n| n <= most);
    let need = need.ok_or(CollError::TooLong)?;
    if need <= cap {
        return Ok(());
    }
    remake(place, t, cx, need.max((cap * 2).min(most)))
}

/// The slot of the value for `k`, in a map that is the place's alone after
/// it; `None` if there is no entry.
pub(super) fn value_slot<'r>(
    place: &mut Place<'_, 'r>,
    t: &mut Types<'r>,
    cx: &mut NativeCx<'_, 'r>,
    k: Item<'_>,
) -> Result<Option<*mut Option<NonNull<ObjHeader>>>, CollError> {
    t.key.check(t.descs, k)?;
    let map = body(place);
    let cap = map.l.cap;
    let Some(id) = map.seek(Key::of(k))?.found else {
        return Ok(None);
    };
    if !matches!(t.value.slot.repr, Repr::Ref) {
        return Err(WriteError::WrongKind.into());
    }
    if !place.is_own() {
        remake(place, t, cx, cap)?;
    }
    // SAFETY: the map is the place's alone.
    let mut m = unsafe { BodyMut::new(place.obj()) };
    Ok(m.value_slot(id))
}
