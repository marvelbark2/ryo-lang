//! Maps (§5.3(2)): reading ([`MapRef`]), changing ([`MapMut`]), building
//! ([`MapBuilder`], [`AscendingBuilder`]) and the state of a `for`
//! ([`MapIter`]). The body is described in `body`, and the design in the
//! notes of [`crate::coll`].

mod body;
mod edit;
mod table;
mod tree;

#[cfg(test)]
mod tests;

pub use body::MAP_HOOKS;

use core::cmp::Ordering;
use core::fmt;
use core::iter::FusedIterator;

use self::body::{Body, MOST};
use self::edit::Types;
use super::CollError;
use super::key::Key;
use super::raw::{Place, as_item, own, slot_mut};
use crate::abi::{Item, NativeCx, Owned, Val, Value};
use crate::cmp::MapCursor;
use crate::desc::TypeDesc;
use crate::rc::UniqueMut;

/// A map, read: a borrow whose header has been checked once.
///
/// Lookup takes O(1) in a map with room for more than 32 entries and
/// O(log n) in a smaller one; neither allocates.
#[derive(Clone, Copy)]
pub struct MapRef<'v> {
    map: Val<'v>,
    body: Body<'v>,
}

impl<'v> MapRef<'v> {
    /// `v` as a map. An object of another type is
    /// [`CollError::Write`], and a map without [`MAP_HOOKS`], which none of
    /// this module's functions makes, [`CollError::NoHooks`].
    #[inline]
    pub fn of(v: Val<'v>) -> Result<MapRef<'v>, CollError> {
        Ok(MapRef {
            map: v,
            body: Body::of(v)?,
        })
    }

    /// The object.
    pub fn val(self) -> Val<'v> {
        self.map
    }

    /// The number of entries.
    pub fn len(self) -> usize {
        self.body.len
    }

    /// Whether there is no entry.
    pub fn is_empty(self) -> bool {
        self.body.len == 0
    }

    /// `m[k]` (§7.6(5)): the value for `k`.
    ///
    /// `None` is an absent key, and `Some(Item::Null)` a key whose value is
    /// `null`. The language gives `null` for both.
    #[inline]
    pub fn get(self, k: Item<'_>) -> Result<Option<Item<'v>>, CollError> {
        Ok(self.find(k)?.map(|id| self.body.value_item(id)))
    }

    /// Whether `k` is a key: `m.has(k)`, and `k in m`.
    #[inline]
    pub fn has(self, k: Item<'_>) -> Result<bool, CollError> {
        Ok(self.find(k)?.is_some())
    }

    #[inline]
    fn find(self, k: Item<'_>) -> Result<Option<usize>, CollError> {
        self.body.l.shape.key.check(k)?;
        Ok(self.body.seek(Key::of(k))?.found)
    }

    /// The entry at `at`, moving `at` to the next: in ascending key order
    /// from [`MapCursor::START`] on, and `None` past the last. O(1), without
    /// allocation.
    ///
    /// A cursor is two numbers that anyone can make up. One that this map
    /// did not give names some entry of the map or none.
    #[inline]
    pub fn entry(self, at: &mut MapCursor) -> Option<(Item<'v>, Item<'v>)> {
        let id = self.body.step(&mut at.state)?;
        Some((self.body.key_item(id), self.body.value_item(id)))
    }

    /// The entries in ascending key order, borrowed from the map.
    pub fn iter(self) -> MapEntries<'v> {
        MapEntries {
            map: self,
            at: MapCursor::START,
            left: self.len(),
        }
    }
}

impl<'v> IntoIterator for MapRef<'v> {
    type Item = (Item<'v>, Item<'v>);
    type IntoIter = MapEntries<'v>;

    fn into_iter(self) -> MapEntries<'v> {
        self.iter()
    }
}

impl fmt::Debug for MapRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MapRef({:?})", self.map)
    }
}

/// The entries of a [`MapRef`] in ascending key order.
#[derive(Clone, Debug)]
pub struct MapEntries<'v> {
    map: MapRef<'v>,
    at: MapCursor,
    left: usize,
}

impl<'v> Iterator for MapEntries<'v> {
    type Item = (Item<'v>, Item<'v>);

    #[inline]
    fn next(&mut self) -> Option<(Item<'v>, Item<'v>)> {
        let entry = self.map.entry(&mut self.at)?;
        self.left -= 1;
        Some(entry)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl ExactSizeIterator for MapEntries<'_> {}
impl FusedIterator for MapEntries<'_> {}

/// `m[k]`, with a count of its own: a value that outlives the borrow, the
/// map, and any change of the variable that held it. Absent and `null` are
/// told apart as by [`MapRef::get`].
pub fn map_get_owned<'r>(m: &Owned<'r>, k: Item<'_>) -> Result<Option<Value<'r>>, CollError> {
    let v = MapRef::of(m.val())?.get(k)?;
    // SAFETY: read through `m`, a count of 'r.
    Ok(v.map(|v| unsafe { own(v) }))
}

/// The entry at `at`, as [`MapRef::entry`], with counts of its own, so that
/// key and value stay valid whatever becomes of the cursor and the map. For whoever keeps a
/// map and a cursor apart; [`MapIter`] keeps them together. `None` for an
/// object that is not a map.
pub fn map_entry_owned<'r>(m: &Owned<'r>, at: &mut MapCursor) -> Option<(Value<'r>, Value<'r>)> {
    let (k, v) = MapRef::of(m.val()).ok()?.entry(at)?;
    // SAFETY: read through `m`, a count of 'r.
    Some(unsafe { (own(k), own(v)) })
}

/// The empty map of `desc`, a descriptor of the context's table with
/// [`MAP_HOOKS`].
pub fn map_empty<'r>(cx: &mut NativeCx<'_, 'r>, desc: &TypeDesc) -> Result<Owned<'r>, CollError> {
    Types::new(cx, desc)?.empty(cx, 0)
}

/// A map literal (§5.3): these entries, taken in order. Of two entries with
/// equal keys the later one gives the value (SFI-121).
pub fn map_from_entries<'r>(
    cx: &mut NativeCx<'_, 'r>,
    desc: &TypeDesc,
    entries: impl IntoIterator<Item = (Value<'r>, Value<'r>)>,
) -> Result<Owned<'r>, CollError> {
    let entries = entries.into_iter();
    let mut b = MapBuilder::with_capacity(cx, desc, entries.size_hint().0)?;
    for (k, v) in entries {
        b.push(cx, k, v)?;
    }
    Ok(b.finish())
}

/// `m.with(k, v)`. A map that is held only by the count given here changes
/// in place; otherwise one copy is made. A key that is there stays, as with
/// [`MapMut::insert`].
pub fn map_with<'r>(
    cx: &mut NativeCx<'_, 'r>,
    mut m: Owned<'r>,
    k: Value<'r>,
    v: Value<'r>,
) -> Result<Owned<'r>, CollError> {
    let old = MapMut::of(cx, &mut m)?.insert(cx, k, v)?;
    drop(old);
    Ok(m)
}

/// `m.without(k)`: as [`map_with`]. Without an entry for `k` it is `m`
/// itself.
pub fn map_without<'r>(
    cx: &mut NativeCx<'_, 'r>,
    mut m: Owned<'r>,
    k: Item<'_>,
) -> Result<Owned<'r>, CollError> {
    let old = MapMut::of(cx, &mut m)?.remove(cx, k)?;
    drop(old);
    Ok(m)
}

/// `m.merged(other)`: the entries of both, those of `other` where both have
/// a key, under the key of `m` ([`MapMut::merge`]). As [`map_with`], `m`
/// changes in place where nobody else holds it.
pub fn map_merged<'r>(
    cx: &mut NativeCx<'_, 'r>,
    mut m: Owned<'r>,
    other: &Owned<'r>,
) -> Result<Owned<'r>, CollError> {
    MapMut::of(cx, &mut m)?.merge(cx, other)?;
    Ok(m)
}

/// The variable, field or element that holds a map, to change it: entry
/// assignment (§7.4(3)) and the methods of Annex B.1 that update it.
///
/// The map may be shared: the first change then puts a copy in the place,
/// made once, and the other holders keep what they have (§6.2). With one
/// holder, putting an entry in or taking one out is O(log n), amortised.
///
/// A method that fails leaves the map as it was and drops the values it was
/// given.
///
/// ```
/// use ryo_rt::abi::{Item, Value};
/// use ryo_rt::coll::{MAP_HOOKS, MapMut, MapRef, map_empty};
/// use ryo_rt::desc::{DescBuilder, DescId, Kind, TyRef};
/// use ryo_rt::layout::Scalar;
/// use ryo_rt::region::{Region, RegionHost};
///
/// let mut b = DescBuilder::new();
/// let int = TyRef::of(DescId::INT);
/// let squares = b.add("map<int, int>", Kind::Map { key: int, value: int });
/// b.set_hooks(squares, &MAP_HOOKS).unwrap();
/// let descs = b.build().unwrap();
/// let region = Region::new();
/// let mut host = RegionHost::new(&region, &descs);
/// let mut cx = host.cx();
///
/// let int = |n| Value::Scalar(Scalar::Int(n));
/// let mut m = map_empty(&mut cx, &descs[squares]).unwrap();
/// for i in (0..100).rev() {
///     MapMut::of(&cx, &mut m).unwrap().insert(&mut cx, int(i), int(i * i)).unwrap();
/// }
/// let read = MapRef::of(m.val()).unwrap();
/// let nine = read.get(Item::Scalar(Scalar::Int(9))).unwrap();
/// assert!(matches!(nine, Some(Item::Scalar(Scalar::Int(81)))));
/// let (first, _) = read.iter().next().unwrap();
/// assert!(matches!(first, Item::Scalar(Scalar::Int(0))));
/// ```
pub struct MapMut<'a, 'r> {
    /// Holds a map of the descriptor of `types`.
    place: Place<'a, 'r>,
    types: Types<'r>,
}

impl<'a, 'r> MapMut<'a, 'r> {
    /// The map in the variable `m`.
    #[inline]
    pub fn of(cx: &NativeCx<'_, 'r>, m: &'a mut Owned<'r>) -> Result<MapMut<'a, 'r>, CollError> {
        MapMut::new(cx, Place::of(m))
    }

    /// The map in a field, an element or a value that a path reached.
    #[inline]
    pub fn at(cx: &NativeCx<'_, 'r>, m: UniqueMut<'a, 'r>) -> Result<MapMut<'a, 'r>, CollError> {
        MapMut::new(cx, Place::at(m))
    }

    fn new(cx: &NativeCx<'_, 'r>, place: Place<'a, 'r>) -> Result<MapMut<'a, 'r>, CollError> {
        Ok(MapMut {
            types: Types::new(cx, place.val().desc())?,
            place,
        })
    }

    /// The map, borrowed for as long as `self` is.
    pub fn read(&self) -> MapRef<'_> {
        let map = self.place.val();
        MapRef {
            map,
            // SAFETY: the place holds a map of this module, borrowed with
            // `self`.
            body: unsafe { Body::read(map.as_ptr()) },
        }
    }

    /// The number of entries.
    pub fn len(&self) -> usize {
        self.place.val().aux() as usize
    }

    /// Whether there is no entry.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// `m[k] = v` (§7.4(2), (3)): replaces the value for `k`, or adds the
    /// entry. The answer is the value that was there, for the caller to
    /// drop.
    ///
    /// An entry that was there keeps its key, and `k` is dropped. That shows
    /// only where equal keys are not the same in every bit: lists of which
    /// one has +0 where the other has -0 (§6.3(6), SFI-289).
    ///
    /// [`CollError::TooLong`] for an entry too many.
    pub fn insert(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        k: Value<'r>,
        v: Value<'r>,
    ) -> Result<Option<Value<'r>>, CollError> {
        edit::insert(&mut self.place, &mut self.types, cx, k, v)
    }

    /// `m.remove(k)`: the value removed. `None` is an absent key (for which
    /// the call yields `null`, SFI-61); the map is then neither changed nor
    /// copied.
    pub fn remove(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        k: Item<'_>,
    ) -> Result<Option<Value<'r>>, CollError> {
        edit::remove(&mut self.place, &mut self.types, cx, k)
    }

    /// `m.clear()`.
    pub fn clear(&mut self, cx: &mut NativeCx<'_, 'r>) -> Result<(), CollError> {
        if !self.is_empty() {
            let empty = self.types.empty(cx, 0)?;
            drop(self.place.replace(empty));
        }
        Ok(())
    }

    /// Makes room for `additional` more entries. [`CollError::TooLong`] for
    /// more than a map can have, before any memory is taken.
    pub fn reserve(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        additional: usize,
    ) -> Result<(), CollError> {
        edit::reserve(&mut self.place, &self.types, cx, additional)
    }

    /// The access to the value for `k`, an object, to change it where it is:
    /// for a path that goes on through it, and for a map of lists that grow
    /// one by one. Copied into the map first if it is shared.
    ///
    /// `None` for an absent key, [`CollError::Null`] for a `null` value.
    pub fn value_mut(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        k: Item<'_>,
    ) -> Result<Option<UniqueMut<'_, 'r>>, CollError> {
        match edit::value_slot(&mut self.place, &mut self.types, cx, k)? {
            // SAFETY: a reference slot of a map held once, which is ours
            // while `self` is borrowed and lives for 'r.
            Some(slot) => unsafe { slot_mut(cx, slot) }.map(Some),
            None => Ok(None),
        }
    }

    /// `m = m.merged(other)`: adds the entries of `other`, whose values win.
    /// For a key that both have, the one of this map stays, as with
    /// [`MapMut::insert`]; an empty map takes the keys of `other`.
    ///
    /// `other` may be of another type than this map: its entries are then
    /// checked first, and nothing is added unless all of them fit.
    ///
    /// Few entries are inserted one by one; otherwise both maps are walked
    /// once, side by side, into a new one: O(n) in all.
    pub fn merge(&mut self, cx: &mut NativeCx<'_, 'r>, other: &Owned<'r>) -> Result<(), CollError> {
        let theirs = MapRef::of(other.val())?;
        if theirs.is_empty() || theirs.val().ptr_eq(self.place.val()) {
            return Ok(());
        }
        let types = &mut self.types;
        if core::ptr::eq(other.val().desc(), types.desc) {
            if self.place.val().aux() == 0 {
                drop(self.place.replace(other.clone()));
                return Ok(());
            }
        } else if !(types.descs.contains(other.val().desc())
            && types
                .descs
                .same_type(types.desc.id(), other.val().desc().id()))
        {
            // Another type whose entries may fit all the same: all are
            // checked before the first is added.
            for (k, v) in theirs {
                types.key.check(types.descs, k)?;
                types.value.check(types.descs, v)?;
            }
        }
        // One by one only where the sum fits, so that nothing is added if
        // the result has too many entries.
        let fits = MOST - self.len() >= theirs.len();
        if fits && theirs.len() < self.len() / 8 {
            for (k, v) in MapIter::new(other.clone())? {
                drop(self.insert(cx, k, v)?);
            }
            return Ok(());
        }
        let ours = self.read();
        let mut b = AscendingBuilder {
            map: self.types.empty(cx, ours.len().max(theirs.len()))?,
            types: self.types,
        };
        let (mut left, mut right) = (ours.iter().peekable(), theirs.iter().peekable());
        loop {
            let order = match (left.peek(), right.peek()) {
                (Some(l), Some(r)) => Key::of(l.0).order(Key::of(r.0))?,
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => break,
            };
            let l = if order.is_le() { left.next() } else { None };
            let r = if order.is_ge() { right.next() } else { None };
            // The key that was there stays, with the value of `other`.
            let k = l.or(r).map_or(Item::Null, |(k, _)| k);
            let v = r.or(l).map_or(Item::Null, |(_, v)| v);
            // SAFETY: both maps are held by counts of 'r.
            let (k, v) = unsafe { (own(k), own(v)) };
            b.push(cx, k, v)?;
        }
        let merged = b.finish();
        drop(self.place.replace(merged));
        Ok(())
    }
}

impl fmt::Debug for MapMut<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MapMut({:?})", self.place.val())
    }
}

/// A map being built from entries in any order: a literal, `index_by`, an
/// object whose members come as they were sent.
///
/// As with a literal, a later entry replaces the value of an earlier one
/// with an equal key, and the earlier key stays. Dropped before
/// [`MapBuilder::finish`], it gives back what it was given.
pub struct MapBuilder<'r> {
    /// A map of the descriptor of `types` that nothing else holds.
    map: Owned<'r>,
    types: Types<'r>,
}

impl<'r> MapBuilder<'r> {
    /// A builder of a map of `desc`.
    pub fn new(cx: &mut NativeCx<'_, 'r>, desc: &TypeDesc) -> Result<MapBuilder<'r>, CollError> {
        MapBuilder::with_capacity(cx, desc, 0)
    }

    /// The same, with room for `cap` entries: a map of as many is made in
    /// one block. [`CollError::TooLong`] for more than a map can have,
    /// before any memory is taken.
    pub fn with_capacity(
        cx: &mut NativeCx<'_, 'r>,
        desc: &TypeDesc,
        cap: usize,
    ) -> Result<MapBuilder<'r>, CollError> {
        let types = Types::new(cx, desc)?;
        Ok(MapBuilder {
            map: types.empty(cx, cap)?,
            types,
        })
    }

    /// Takes the next entry. An entry that is refused is dropped, and the
    /// builder goes on without it.
    pub fn push(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        k: Value<'r>,
        v: Value<'r>,
    ) -> Result<(), CollError> {
        let old = edit::insert(&mut Place::of(&mut self.map), &mut self.types, cx, k, v)?;
        drop(old);
        Ok(())
    }

    /// The entries taken so far, for `group_by` and whoever else looks one
    /// up before adding it.
    pub fn as_mut(&mut self) -> MapMut<'_, 'r> {
        MapMut {
            types: self.types,
            place: Place::of(&mut self.map),
        }
    }

    /// The map.
    pub fn finish(self) -> Owned<'r> {
        self.map
    }
}

impl fmt::Debug for MapBuilder<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MapBuilder({:?})", self.map)
    }
}

/// A map being built from entries whose keys ascend: `filter`,
/// `map_values`, a decoder of a form written in key order. O(1) an entry,
/// amortised, with one comparison.
///
/// Dropped before [`AscendingBuilder::finish`], it gives back what it was
/// given.
pub struct AscendingBuilder<'r> {
    /// A map of the descriptor of `types` that nothing else holds, whose
    /// entries were added in order: the one added last is the greatest and
    /// has the highest number.
    map: Owned<'r>,
    types: Types<'r>,
}

impl<'r> AscendingBuilder<'r> {
    /// A builder of a map of `desc`.
    pub fn new(
        cx: &mut NativeCx<'_, 'r>,
        desc: &TypeDesc,
    ) -> Result<AscendingBuilder<'r>, CollError> {
        AscendingBuilder::with_capacity(cx, desc, 0)
    }

    /// The same, with room for `cap` entries ([`MapBuilder::with_capacity`]).
    pub fn with_capacity(
        cx: &mut NativeCx<'_, 'r>,
        desc: &TypeDesc,
        cap: usize,
    ) -> Result<AscendingBuilder<'r>, CollError> {
        let types = Types::new(cx, desc)?;
        Ok(AscendingBuilder {
            map: types.empty(cx, cap)?,
            types,
        })
    }

    /// Takes the next entry. [`CollError::NotAscending`] for a key that does
    /// not come after the one before it, one equal to it among them; the
    /// entry is dropped, and the builder goes on without it.
    pub fn push(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        k: Value<'r>,
        v: Value<'r>,
    ) -> Result<(), CollError> {
        let types = &mut self.types;
        types.key.check_value(types.descs, &k)?;
        types.value.check_value(types.descs, &v)?;
        let k = edit::stored(k);
        let key = Key::of(as_item(&k));
        // SAFETY: the builder's map, read only here.
        let map = unsafe { Body::read(self.map.val().as_ptr()) };
        if map.len > 0 && key.order(map.key(map.len - 1))? != Ordering::Greater {
            return Err(CollError::NotAscending);
        }
        // What a search would leave (`body::Seek`).
        let at = if map.l.is_large() {
            key.hash()?
        } else {
            map.len as u32
        };
        edit::add(&mut Place::of(&mut self.map), types, cx, at, k, v, true)
    }

    /// The map.
    pub fn finish(self) -> Owned<'r> {
        self.map
    }
}

impl fmt::Debug for AscendingBuilder<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AscendingBuilder({:?})", self.map)
    }
}

/// The state of a `for` over a map (§7.7(1)): a count of the map and the
/// position of the next entry, in ascending key order.
///
/// As [`super::ListIter`], it is an ordinary value that a waiting task keeps,
/// and no change of the variable the map came from reaches it (§7.7(2)).
pub struct MapIter<'r> {
    map: Owned<'r>,
    at: MapCursor,
    left: usize,
}

impl<'r> MapIter<'r> {
    /// Before the first entry of `map`.
    pub fn new(map: Owned<'r>) -> Result<MapIter<'r>, CollError> {
        let left = MapRef::of(map.val())?.len();
        Ok(MapIter {
            map,
            at: MapCursor::START,
            left,
        })
    }

    /// The next entry, borrowed until the next step: without counts.
    #[inline]
    pub fn next_item(&mut self) -> Option<(Item<'_>, Item<'_>)> {
        let entry = MapRef::of(self.map.val()).ok()?.entry(&mut self.at)?;
        self.left -= 1;
        Some(entry)
    }

    /// The map that the loop goes over.
    pub fn source(&self) -> &Owned<'r> {
        &self.map
    }
}

/// Each entry with counts of its own.
impl<'r> Iterator for MapIter<'r> {
    type Item = (Value<'r>, Value<'r>);

    #[inline]
    fn next(&mut self) -> Option<(Value<'r>, Value<'r>)> {
        let entry = map_entry_owned(&self.map, &mut self.at)?;
        self.left -= 1;
        Some(entry)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl ExactSizeIterator for MapIter<'_> {}
impl FusedIterator for MapIter<'_> {}

impl fmt::Debug for MapIter<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MapIter")
            .field("map", &self.map)
            .field("left", &self.left)
            .finish()
    }
}

/// Checks a map's own rules, for [`super::testing`].
pub(super) fn check(v: Val<'_>) -> Result<(), String> {
    body::check(v)
}

/// What the block of a map is, for [`super::testing`].
pub(super) fn block(v: Val<'_>) -> Result<super::testing::MapBlock, CollError> {
    let body = Body::of(v)?;
    Ok(super::testing::MapBlock {
        capacity: body.l.cap,
        bytes: body.l.size(),
        indexed: body.l.is_large(),
    })
}
