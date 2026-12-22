//! Lists (§5.3(1)): indexing, sub-lists, the typed handle that changes one
//! ([`ListMut`]) and the state of a `for` ([`ListIter`]).

use core::cmp::Ordering;
use core::fmt;
use core::iter::FusedIterator;
use core::ptr::{self, NonNull};

use super::key::Key;
use super::raw::{
    Place, Settled, copy_bits, in_table, open_bit, own, read_scalar, slot_mut, write_scalar,
};
use super::{CollError, RangeEnd, bounds};
use crate::abi::{Item, NativeCx, Owned, Val, Value, WriteError};
use crate::cmp;
use crate::desc::{Body, DescTable, Kind, OwnerBodies, TypeDesc};
use crate::layout::{ListLayout, MAX_LEN, ObjHeader, Repr};
use crate::rc::copy::{list_cap, set_list_cap, shallow_copy};
use crate::rc::{CopyError, UniqueMut, stable_order};

/// The layout of a list, or [`WriteError::WrongBody`] for another object.
#[inline]
fn layout_of(desc: &TypeDesc) -> Result<ListLayout, CollError> {
    match desc.body() {
        Body::List(l) => Ok(*l),
        _ => Err(WriteError::WrongBody.into()),
    }
}

/// The index `i` as a position below `len`.
#[inline]
fn position_in(i: i64, len: usize) -> Result<usize, CollError> {
    match usize::try_from(i) {
        Ok(at) if at < len => Ok(at),
        _ => Err(CollError::Index { index: i, len }),
    }
}

/// The elements of one list.
#[derive(Clone, Copy)]
struct Elems {
    obj: NonNull<ObjHeader>,
    l: ListLayout,
    cap: usize,
}

impl Elems {
    /// # Safety
    ///
    /// `obj` is a live list of layout `l`.
    #[inline]
    unsafe fn new(obj: NonNull<ObjHeader>, l: ListLayout) -> Elems {
        Elems {
            obj,
            l,
            // SAFETY: as stated.
            cap: unsafe { list_cap(obj) },
        }
    }

    /// The address of element `i`.
    ///
    /// # Safety
    ///
    /// `i` ≤ the capacity.
    #[inline]
    unsafe fn at(self, i: usize) -> *mut u8 {
        // SAFETY: the elements up to the capacity lie inside the list.
        unsafe { self.obj.as_ptr().cast::<u8>().add(self.l.elem_offset(i)) }
    }

    /// The validity bitmap, of a list that has one.
    #[inline]
    fn bits(self) -> *mut u64 {
        debug_assert!(self.l.has_bitmap());
        // SAFETY: the bitmap follows the elements, inside the list.
        unsafe {
            self.obj
                .as_ptr()
                .cast::<u8>()
                .add(self.l.bitmap_offset(self.cap))
                .cast()
        }
    }

    /// # Safety
    ///
    /// The list has a bitmap and is held once; `i` < the capacity.
    #[inline]
    unsafe fn set_bit(self, i: usize, on: bool) {
        // SAFETY: bit `i` lies in the bitmap, whose words are aligned.
        unsafe {
            let p = self.bits().add(i / 64);
            let w = p.read();
            let b = 1 << (i % 64);
            p.write(if on { w | b } else { w & !b });
        }
    }

    /// Writes `v` into element `i`, whose old content is overwritten.
    ///
    /// # Safety
    ///
    /// The list is held once, `i` < the capacity, and `v` may be held where
    /// the element type stands and lives as long as the list.
    #[inline]
    unsafe fn put(self, i: usize, v: Value<'_>) {
        // SAFETY: element `i` lies inside the list, at the width and the
        // alignment of its storage; bit `i` in its bitmap, if it has one.
        unsafe {
            let p = self.at(i);
            match v {
                Value::Scalar(s) => {
                    write_scalar(p, self.l.elem().storage(), s);
                    if self.l.has_bitmap() {
                        self.set_bit(i, true);
                    }
                }
                Value::Obj(o) => p.cast::<*mut ObjHeader>().write(o.into_raw().as_ptr()),
                Value::Null | Value::Void => self.clear(i),
            }
        }
    }

    /// Element `i`, with the count that its slot holds. The slot stays as it
    /// was, so the caller writes it anew.
    ///
    /// # Safety
    ///
    /// The list is held once, and `i` < its length.
    #[inline]
    unsafe fn take<'r>(self, i: usize) -> Value<'r> {
        // SAFETY: element `i` holds a value of its slot; a reference's count
        // moves to the caller, and its object lives as long as the list.
        unsafe {
            let p = self.at(i);
            match self.l.elem().repr {
                Repr::Ref => match NonNull::new(p.cast::<*mut ObjHeader>().read()) {
                    Some(o) => Value::Obj(Owned::from_raw(o)),
                    None => Value::Null,
                },
                Repr::Scalar(_)
                    if self.l.has_bitmap()
                        && self.bits().add(i / 64).read() >> (i % 64) & 1 == 0 =>
                {
                    Value::Null
                }
                Repr::Scalar(kind) => Value::Scalar(read_scalar(p, kind)),
            }
        }
    }

    /// Makes element `i` what an unused one is: zero, with a clear bit. A
    /// `null` is stored so too, since lists of scalars are compared by their
    /// bytes.
    ///
    /// # Safety
    ///
    /// The list is held once, `i` < the capacity, and any count that the
    /// slot held has moved out.
    #[inline]
    unsafe fn clear(self, i: usize) {
        // SAFETY: as in `put`.
        unsafe {
            let p = self.at(i);
            match self.l.elem_size() {
                8 => p.cast::<u64>().write(0),
                n => ptr::write_bytes(p, 0, n),
            }
            if self.l.has_bitmap() {
                self.set_bit(i, false);
            }
        }
    }
}

/// An empty list of `desc` with room for `cap` elements.
///
/// [`CollError::TooLong`] past [`MAX_LEN`], before any memory is taken.
pub fn list_with_capacity<'r>(
    cx: &mut NativeCx<'_, 'r>,
    desc: &TypeDesc,
    cap: usize,
) -> Result<Owned<'r>, CollError> {
    let l = layout_of(desc)?;
    let desc = in_table(cx, desc)?;
    Ok(new_list(cx, desc, l, cap)?.0)
}

/// A new list of `desc`, of length 0.
fn new_list<'r>(
    cx: &mut NativeCx<'_, 'r>,
    desc: &'r TypeDesc,
    l: ListLayout,
    cap: usize,
) -> Result<(Owned<'r>, Elems), CollError> {
    let size = l.size(cap).ok_or(CollError::TooLong)?;
    let obj = cx.alloc(desc, size);
    // SAFETY: a fresh, zeroed block of the size of a list of capacity `cap`;
    // with its capacity written it is an empty list, whose count of one is
    // handed over.
    unsafe {
        set_list_cap(obj, cap);
        Ok((Owned::from_raw(obj), Elems::new(obj, l)))
    }
}

/// `xs[i]` (§7.6(4)): element `i`, borrowed from the list, or
/// [`CollError::Index`].
#[inline]
pub fn list_get<'v>(xs: Val<'v>, i: i64) -> Result<Item<'v>, CollError> {
    let len = xs.list_len().ok_or(WriteError::WrongBody)?;
    let at = position_in(i, len)?;
    Ok(xs.list_get(at).unwrap_or(Item::Null))
}

/// `xs[i]`, with a count of its own: a value that outlives the borrow, the
/// list, and any change of the variable that held it.
#[inline]
pub fn list_get_owned<'r>(xs: &Owned<'r>, i: i64) -> Result<Value<'r>, CollError> {
    let item = list_get(xs.val(), i)?;
    // SAFETY: read through `xs`, a count of 'r.
    Ok(unsafe { own(item) })
}

/// `xs[from..to]` and `xs[from..<to]` (§7.6(4)): a new list of exactly the
/// elements named, or [`CollError::Range`]. The range that names every
/// element gives another count of `xs`, without a copy.
pub fn list_slice<'r>(
    cx: &mut NativeCx<'_, 'r>,
    xs: &Owned<'r>,
    from: i64,
    to: i64,
    end: RangeEnd,
) -> Result<Owned<'r>, CollError> {
    let v = xs.val();
    let l = layout_of(v.desc())?;
    let len = v.aux() as usize;
    let part = bounds(from, to, end, len)?;
    if part.len() == len {
        return Ok(xs.clone());
    }
    let desc = in_table(cx, v.desc())?;
    let (new, dst) = new_list(cx, desc, l, part.len())?;
    // SAFETY: `v` is a live list of layout `l`, and `dst` the fresh one just
    // made, with room for the elements of `part`.
    unsafe { append(dst, 0, Elems::new(v.as_ptr(), l), part.start, part.len()) };
    // SAFETY: the header of the fresh list.
    unsafe { dst.obj.as_ref() }.aux.set(part.len() as u32);
    Ok(new)
}

/// Copies elements `from..from + n` of `src` over the unused elements of
/// `dst` from `to` on, with their bits; every object among them gets one
/// holder more.
/// The length of `dst` stays the caller's to write.
///
/// # Safety
///
/// Two lists of one layout, of distinct blocks; the elements lie below the
/// length of `src` and within the capacity of `dst`, which is held once.
unsafe fn append(dst: Elems, to: usize, src: Elems, from: usize, n: usize) {
    // SAFETY: as stated.
    unsafe {
        ptr::copy_nonoverlapping(src.at(from), dst.at(to), n * src.l.elem_size());
        if src.l.has_bitmap() {
            copy_bits(src.bits(), from, dst.bits(), to, n);
        } else if src.l.elem().storage().is_ref() {
            for i in to..to + n {
                if let Some(o) = NonNull::new(dst.at(i).cast::<*mut ObjHeader>().read()) {
                    o.as_ref().retain();
                }
            }
        }
    }
}

/// The index of the first element equal to `x` (§6.3), or `None`.
///
/// `x` is a value of the element type, `null` among them where it is
/// nullable.
pub fn list_position(xs: Val<'_>, x: Item<'_>) -> Result<Option<usize>, CollError> {
    let len = xs.list_len().ok_or(WriteError::WrongBody)?;
    let x = Key::of(x);
    for i in 0..len {
        let item = xs.list_get(i).unwrap_or(Item::Null);
        if x.same(Key::of(item))? {
            return Ok(Some(i));
        }
    }
    Ok(None)
}

/// `x in xs`: whether some element equals `x`.
pub fn list_contains(xs: Val<'_>, x: Item<'_>) -> Result<bool, CollError> {
    Ok(list_position(xs, x)?.is_some())
}

/// The positions of the elements of `xs` in the order of §6.3, equal ones as
/// they stand, by their [`Key`]s: each position once. `None` for elements
/// that only [`crate::cmp`] compares, and where every element is `null`.
fn key_order(xs: Val<'_>) -> Option<Vec<u32>> {
    let len = xs.list_len()?;
    let key = |i| Key::of(xs.list_get(i).unwrap_or(Item::Null));
    // Every other element is `null` or has the form of the first that is not.
    let first = (0..len).map(key).find(|k| !matches!(k, Key::Null))?;
    match first {
        Key::Word(_) => order_by(len, key, |k| match k {
            Key::Word(w) => Some(w),
            _ => None,
        }),
        Key::Wide(_) => order_by(len, key, |k| match k {
            Key::Wide(w) => Some(w),
            _ => None,
        }),
        // The image tells most strings apart without a look at their bytes.
        Key::Bytes(_) => order_by(len, key, |k| match k {
            Key::Bytes(b) => Some((k.image(), b)),
            _ => None,
        }),
        Key::Null | Key::Obj(_) => None,
    }
}

/// [`key_order`] of `len` elements, by the part of their keys that `part`
/// takes out. `None` if a key has none.
fn order_by<'v, K: Ord>(
    len: usize,
    key: impl Fn(usize) -> Key<'v>,
    part: impl Fn(Key<'v>) -> Option<K>,
) -> Option<Vec<u32>> {
    let mut order = Vec::with_capacity(len);
    let mut keyed = Vec::with_capacity(len);
    for i in 0..len {
        match key(i) {
            Key::Null => order.push(i as u32),
            k => keyed.push((part(k)?, i as u32)),
        }
    }
    // The position decides between equal keys, so equal ones stay as they
    // stand.
    keyed.sort_unstable();
    order.extend(keyed.into_iter().map(|(_, i)| i));
    Some(order)
}

/// The variable, field or element that holds a list, to change it: element
/// assignment (§7.4(2)) and the methods of Annex B.1 that update it.
///
/// The list's descriptor is looked at once, when the handle is made, so a
/// loop of [`ListMut::push`] pays only for the push. The list may be shared:
/// the first change then puts a copy in the place, made once and with room
/// for what is added, and the other holders keep what they have (§6.2).
///
/// A method that fails leaves the list as it was and drops the value it was
/// given.
///
/// ```
/// use ryo_rt::abi::Value;
/// use ryo_rt::coll::{ListMut, list_with_capacity};
/// use ryo_rt::desc::{DescBuilder, DescId, Kind, TyRef};
/// use ryo_rt::layout::Scalar;
/// use ryo_rt::region::{Region, RegionHost};
///
/// let mut b = DescBuilder::new();
/// let ints = b.add("[int]", Kind::List { elem: TyRef::of(DescId::INT) });
/// let descs = b.build().unwrap();
/// let region = Region::new();
/// let mut host = RegionHost::new(&region, &descs);
/// let mut cx = host.cx();
///
/// let mut xs = list_with_capacity(&mut cx, &descs[ints], 0).unwrap();
/// let before = xs.clone();
/// let mut m = ListMut::of(&cx, &mut xs).unwrap();
/// for i in 0..10 {
///     m.push(&mut cx, Value::Scalar(Scalar::Int(i))).unwrap();
/// }
/// assert_eq!(xs.val().list_len(), Some(10));
/// assert_eq!(before.val().list_len(), Some(0));
/// ```
pub struct ListMut<'a, 'r> {
    /// Holds a list of `desc`.
    place: Place<'a, 'r>,
    descs: &'r DescTable,
    desc: &'r TypeDesc,
    l: ListLayout,
    elem: Settled<'r>,
}

impl<'a, 'r> ListMut<'a, 'r> {
    /// The list in the variable `xs`.
    pub fn of(cx: &NativeCx<'_, 'r>, xs: &'a mut Owned<'r>) -> Result<ListMut<'a, 'r>, CollError> {
        ListMut::new(cx, Place::of(xs))
    }

    /// The list in a field or an element that a path reached.
    pub fn at(cx: &NativeCx<'_, 'r>, xs: UniqueMut<'a, 'r>) -> Result<ListMut<'a, 'r>, CollError> {
        ListMut::new(cx, Place::at(xs))
    }

    fn new(cx: &NativeCx<'_, 'r>, place: Place<'a, 'r>) -> Result<ListMut<'a, 'r>, CollError> {
        let desc = in_table(cx, place.val().desc())?;
        let l = layout_of(desc)?;
        let Kind::List { elem } = desc.kind() else {
            return Err(WriteError::WrongBody.into());
        };
        Ok(ListMut {
            elem: Settled::new(cx.descs(), *elem),
            place,
            descs: cx.descs(),
            desc,
            l,
        })
    }

    /// The list, borrowed for as long as `self` is.
    pub fn val(&self) -> Val<'_> {
        self.place.val()
    }

    /// The number of elements.
    #[inline]
    pub fn len(&self) -> usize {
        self.place.val().aux() as usize
    }

    /// Whether there is no element.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    fn elems(&self) -> Elems {
        // SAFETY: the place holds a live list of layout `l`.
        unsafe { Elems::new(self.place.obj(), self.l) }
    }

    /// Writes the length.
    ///
    /// # Safety
    ///
    /// The list is held once, and its elements are those of a list of `len`.
    #[inline]
    unsafe fn set_len(&mut self, len: usize) {
        debug_assert!(len <= MAX_LEN as usize);
        // SAFETY: the object is live.
        unsafe { self.place.obj().as_ref() }.aux.set(len as u32);
    }

    /// The list, held once and with room for `extra` more elements.
    #[inline]
    fn room(&mut self, cx: &mut NativeCx<'_, 'r>, extra: usize) -> Result<Elems, CollError> {
        let e = self.elems();
        if self.place.is_own() && e.cap - self.len() >= extra {
            return Ok(e);
        }
        self.make_room(cx, extra)?;
        Ok(self.elems())
    }

    #[cold]
    #[inline(never)]
    fn make_room(&mut self, cx: &mut NativeCx<'_, 'r>, extra: usize) -> Result<(), CollError> {
        if !ptr::eq(cx.descs(), self.descs) {
            return Err(CopyError::ForeignTable.into());
        }
        let need = self.len().checked_add(extra);
        if need.is_none_or(|n| n > MAX_LEN as usize) {
            return Err(CollError::TooLong);
        }
        if self.place.is_own() {
            // SAFETY: just checked.
            unsafe { self.place.unique() }.reserve(cx, extra)?;
            return Ok(());
        }
        let copy = shallow_copy(cx, self.place.val(), extra)?;
        // SAFETY: a fresh object of the region of `cx`, with a count of one
        // that is handed over.
        let copy = unsafe { Owned::from_raw(copy) };
        drop(self.place.replace(copy));
        Ok(())
    }

    /// Makes room for `additional` more elements, so that as many pushes do
    /// not move the list. [`CollError::TooLong`] past [`MAX_LEN`].
    pub fn reserve(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        additional: usize,
    ) -> Result<(), CollError> {
        self.room(cx, additional).map(|_| ())
    }

    /// `xs.push(x)`: amortised O(1), since a full list moves to a block of
    /// twice its size.
    #[inline]
    pub fn push(&mut self, cx: &mut NativeCx<'_, 'r>, v: Value<'r>) -> Result<(), CollError> {
        self.elem.check_value(self.descs, &v)?;
        let e = self.room(cx, 1)?;
        let len = self.len();
        // SAFETY: the list is held once, with room for element `len`; `v`
        // was checked. Every element from the length on is zero with a clear
        // bit ([`ListLayout`]), which is what `null` is.
        unsafe {
            if !matches!(v, Value::Null) {
                e.put(len, v);
            }
            self.set_len(len + 1);
        }
        Ok(())
    }

    /// `xs.extend(ys)`. An element that the list does not take changes
    /// nothing. `ys` may be the list itself.
    pub fn extend(&mut self, cx: &mut NativeCx<'_, 'r>, ys: &Owned<'r>) -> Result<(), CollError> {
        let ys = ys.val();
        let from = layout_of(ys.desc())?;
        let n = ys.aux() as usize;
        if n == 0 {
            return Ok(());
        }
        let one_type =
            self.descs.contains(ys.desc()) && self.descs.same_type(self.desc.id(), ys.desc().id());
        if !one_type {
            for i in 0..n {
                let item = ys.list_get(i).unwrap_or(Item::Null);
                self.elem.check(self.descs, item)?;
            }
        }
        // `ys` is borrowed from a count of its own, so if it is this very
        // list, the list is shared and `room` puts a copy in the place.
        let e = self.room(cx, n)?;
        let len = self.len();
        assert!(
            !ys.ptr_eq(self.place.val()),
            "a list held twice by one count"
        );
        // SAFETY: `self` is held once with room for `n` more elements, which
        // it takes as checked, or as elements of a list of its own type
        // (whose layout is then the same); `ys` is another object, which
        // lives for 'r.
        unsafe {
            if one_type && from == self.l {
                append(e, len, Elems::new(ys.as_ptr(), from), 0, n);
            } else {
                for i in 0..n {
                    e.put(len + i, own(ys.list_get(i).unwrap_or(Item::Null)));
                }
            }
            self.set_len(len + n);
        }
        Ok(())
    }

    /// `xs.insert(i, x)`: `x` before element `i`, or at the end for the
    /// length; [`CollError::Index`] for any other index.
    pub fn insert(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        i: i64,
        v: Value<'r>,
    ) -> Result<(), CollError> {
        self.elem.check_value(self.descs, &v)?;
        let len = self.len();
        let at = usize::try_from(i).ok().filter(|&at| at <= len);
        let at = at.ok_or(CollError::Index { index: i, len })?;
        let e = self.room(cx, 1)?;
        // SAFETY: the list is held once with room for `len + 1` elements:
        // those from `at` on move up one, their bits too, and `v` (checked)
        // is written over the slot left.
        unsafe {
            ptr::copy(e.at(at), e.at(at + 1), (len - at) * self.l.elem_size());
            if self.l.has_bitmap() {
                open_bit(e.bits(), at, len);
            }
            e.put(at, v);
            self.set_len(len + 1);
        }
        Ok(())
    }

    /// `xs.remove_at(i)`: the element removed, or [`CollError::Index`].
    pub fn remove_at(&mut self, cx: &mut NativeCx<'_, 'r>, i: i64) -> Result<Value<'r>, CollError> {
        let len = self.len();
        let at = position_in(i, len)?;
        let e = self.room(cx, 0)?;
        // SAFETY: the list is held once and `at` < `len`: the element's
        // count moves out, those after it move down one, their bits too, and
        // the last slot, whose content has moved, is cleared.
        Ok(unsafe {
            let v = e.take(at);
            ptr::copy(e.at(at + 1), e.at(at), (len - at - 1) * self.l.elem_size());
            if self.l.has_bitmap() {
                copy_bits(e.bits(), at + 1, e.bits(), at, len - at - 1);
            }
            e.clear(len - 1);
            self.set_len(len - 1);
            v
        })
    }

    /// `xs.pop()`: the last element, or `None` (which is not a `null`
    /// element) for an empty list.
    #[inline]
    pub fn pop(&mut self, cx: &mut NativeCx<'_, 'r>) -> Result<Option<Value<'r>>, CollError> {
        let len = self.len();
        if len == 0 {
            return Ok(None);
        }
        let e = self.room(cx, 0)?;
        // SAFETY: the list is held once; the last element's count moves out
        // and its slot is cleared.
        Ok(Some(unsafe {
            let v = e.take(len - 1);
            e.clear(len - 1);
            self.set_len(len - 1);
            v
        }))
    }

    /// `xs[i] = x` (§7.4(3)): the element that was there, for the caller to
    /// drop, or [`CollError::Index`].
    #[inline]
    pub fn set(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        i: i64,
        v: Value<'r>,
    ) -> Result<Value<'r>, CollError> {
        self.elem.check_value(self.descs, &v)?;
        let at = position_in(i, self.len())?;
        let e = self.room(cx, 0)?;
        // SAFETY: the list is held once and `at` is below its length: the
        // old element moves out, and `v` (checked) is written over it.
        Ok(unsafe {
            let old = e.take(at);
            e.put(at, v);
            old
        })
    }

    /// `xs.clear()`. A list held once keeps its room; a shared one is left
    /// to its other holders, uncopied.
    pub fn clear(&mut self, cx: &mut NativeCx<'_, 'r>) -> Result<(), CollError> {
        if self.is_empty() {
            return Ok(());
        }
        if self.place.is_own() {
            // SAFETY: just checked.
            unsafe { self.place.unique() }.clear(cx)?;
            return Ok(());
        }
        if !ptr::eq(cx.descs(), self.descs) {
            return Err(CopyError::ForeignTable.into());
        }
        let (empty, _) = new_list(cx, self.desc, self.l, 0)?;
        drop(self.place.replace(empty));
        Ok(())
    }

    /// `xs.reverse()`.
    pub fn reverse(&mut self, cx: &mut NativeCx<'_, 'r>) -> Result<(), CollError> {
        if self.len() < 2 {
            return Ok(());
        }
        self.room(cx, 0)?;
        // SAFETY: the list is held once.
        unsafe { self.place.unique() }.reverse(cx)?;
        Ok(())
    }

    /// `xs.sort()`: by the order of §6.3, `null` first; stable.
    /// [`CollError::Compare`] for elements that have no order.
    ///
    /// Scalars and byte strings are taken apart once each and not at every
    /// comparison.
    pub fn sort(&mut self, cx: &mut NativeCx<'_, 'r>) -> Result<(), CollError> {
        if self.len() < 2 {
            return Ok(());
        }
        let Some(order) = key_order(self.place.val()) else {
            return self.sort_by(cx, |_, a, b| {
                cmp::cmp(&OwnerBodies, a, b).map_err(CollError::Compare)
            });
        };
        // SAFETY: `key_order` gives each position once.
        unsafe { self.reorder(cx, &order) }
    }

    /// `xs.sort_by(f, dir)`, by the order that `cmp` gives: as
    /// [`UniqueMut::sort_by`]. If `cmp` fails, its error is the answer and
    /// the elements stay as they were. The order is found before the list is
    /// changed, so one that is in order already stays shared.
    pub fn sort_by<E: From<CollError>>(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        mut cmp: impl FnMut(&mut NativeCx<'_, 'r>, Item<'_>, Item<'_>) -> Result<Ordering, E>,
    ) -> Result<(), E> {
        let xs = self.place.val();
        let order = stable_order(xs, |a, b| cmp(cx, a, b))?;
        // SAFETY: `stable_order` gives each position once.
        Ok(unsafe { self.reorder(cx, &order) }?)
    }

    /// Puts the element at `order[k]` in place `k`, for every `k`; a list
    /// that this leaves as it is stays shared.
    ///
    /// # Safety
    ///
    /// `order` has each position of the list once.
    unsafe fn reorder(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        order: &[u32],
    ) -> Result<(), CollError> {
        if order.is_sorted() {
            return Ok(());
        }
        self.room(cx, 0)?;
        // SAFETY: the list is held once, and `order` as stated.
        unsafe { self.place.unique().reorder(cx, order) }?;
        Ok(())
    }

    /// The access to element `i`, an object, for a path that goes on through
    /// it (`xs[i].f = x`): copied into the list first if it is shared.
    /// [`CollError::Index`], or [`CollError::Null`] for a `null` element.
    pub fn elem_mut(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        i: i64,
    ) -> Result<UniqueMut<'_, 'r>, CollError> {
        let at = position_in(i, self.len())?;
        self.room(cx, 0)?;
        if !self.l.elem().storage().is_ref() {
            return Err(WriteError::WrongKind.into());
        }
        // SAFETY: the list is held once, and element `at` is a reference
        // slot of it, ours while `self` is borrowed.
        unsafe { slot_mut(cx, self.elems().at(at).cast()) }
    }
}

impl fmt::Debug for ListMut<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ListMut({:?})", self.val())
    }
}

/// The state of a `for` over a list (§7.7(1)): a count of the list and the
/// position of the next element.
///
/// It is an ordinary value without a borrow, so a task that waits inside
/// the body keeps it. The count is what §7.7(2) asks for: whatever happens
/// to the variable the list came from, the list held here does not change,
/// because a change of a list held twice is made on a copy.
pub struct ListIter<'r> {
    list: Owned<'r>,
    next: usize,
}

impl<'r> ListIter<'r> {
    /// Before the first element of `list`.
    pub fn new(list: Owned<'r>) -> Result<ListIter<'r>, CollError> {
        layout_of(list.val().desc())?;
        Ok(ListIter { list, next: 0 })
    }

    /// The index of the element that comes next: the first name of a `for`
    /// with two.
    pub fn position(&self) -> usize {
        self.next
    }

    /// The next element, borrowed until the next step: without a count.
    #[inline]
    pub fn next_item(&mut self) -> Option<Item<'_>> {
        let item = self.list.val().list_get(self.next)?;
        self.next += 1;
        Some(item)
    }

    /// The list that the loop goes over.
    pub fn source(&self) -> &Owned<'r> {
        &self.list
    }
}

/// Each element with a count of its own.
impl<'r> Iterator for ListIter<'r> {
    type Item = Value<'r>;

    #[inline]
    fn next(&mut self) -> Option<Value<'r>> {
        let item = self.list.val().list_get(self.next)?;
        self.next += 1;
        // SAFETY: read through `list`, a count of 'r.
        Some(unsafe { own(item) })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let left = self.list.val().aux() as usize - self.next;
        (left, Some(left))
    }
}

impl ExactSizeIterator for ListIter<'_> {}
impl FusedIterator for ListIter<'_> {}

impl fmt::Debug for ListIter<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ListIter")
            .field("list", &self.list)
            .field("next", &self.next)
            .finish()
    }
}
