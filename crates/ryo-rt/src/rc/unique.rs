//! [`Unique`] and [`UniqueMut`]: changing a value that nothing else holds.

use core::cmp::Ordering;
use core::fmt;
use core::marker::PhantomData;
use core::mem;
use core::ptr::{self, NonNull};

use super::copy::{copy_list_contents, list_cap, set_list_cap, shallow_copy};
use super::release::{free_moved, release_raw};
use super::{CopyError, MIN_LIST_CAP, UpdateError};
use crate::abi::{Item, NativeCx, Owned, Val, Value, WriteError};
use crate::desc::{Body, DescId, DescTable, Kind, TypeDesc};
use crate::layout::{
    BitLoc, COUNT_UNIQUE, FieldLayout, LIST_ELEMS_OFFSET, ListLayout, MAX_LEN, ObjHeader, Repr,
    Scalar, Slot,
};

/// A count of an object that was its only count when the `Unique` was
/// made: the receiver of an updating method (§6.2(3), Annex B.1).
///
/// Made by [`super::make_unique`], or by [`Unique::try_from_owned`] for an
/// object already held once. [`Unique::as_mut`] gives the access that
/// changes it; [`Unique::into_owned`] makes it a value again; dropping it
/// gives its count back.
///
/// Every change made through a [`UniqueMut`] first checks that the count
/// is still one, and changes a copy if it is not: a [`Val`] lent by
/// [`Unique::val`] can be counted again (by [`super::copy_out`] keeping an
/// object that is already in its target region, for instance), and the
/// value then has another holder who must not see the change.
///
/// A `Unique` is not `Send`: it is a count of a region's object.
///
/// ```compile_fail,E0277
/// fn send<T: Send>(_: T) {}
/// fn give(u: ryo_rt::rc::Unique<'static>) {
///     send(u); // error: `Unique` is not `Send`
/// }
/// ```
#[repr(transparent)]
pub struct Unique<'r> {
    ptr: NonNull<ObjHeader>,
    _region: PhantomData<&'r ObjHeader>,
}

impl<'r> Unique<'r> {
    /// `v` as a `Unique` if it is its object's only count; otherwise `v`
    /// back. A module that copies its own bodies (a map, T-RT-07) starts
    /// here and makes its copy itself when `v` is shared.
    #[inline]
    pub fn try_from_owned(v: Owned<'r>) -> Result<Unique<'r>, Owned<'r>> {
        if v.val().count() == COUNT_UNIQUE {
            Ok(Unique {
                ptr: v.into_raw(),
                _region: PhantomData,
            })
        } else {
            Err(v)
        }
    }

    /// Takes over the count of the object at `ptr`.
    ///
    /// # Safety
    ///
    /// As [`Owned::from_raw`], for a count that is the object's only one.
    #[inline]
    pub(crate) unsafe fn from_raw(ptr: NonNull<ObjHeader>) -> Unique<'r> {
        Unique {
            ptr,
            _region: PhantomData,
        }
    }

    /// The value, borrowed for as long as `self` is.
    #[inline]
    pub fn val(&self) -> Val<'_> {
        // SAFETY: the count `self` holds keeps the object live while it is
        // borrowed, and nothing changes it while a shared borrow exists
        // (changes need `&mut self`).
        unsafe { Val::from_raw(self.ptr) }
    }

    /// The access that changes the value.
    #[inline]
    pub fn as_mut(&mut self) -> UniqueMut<'_, 'r> {
        UniqueMut {
            // `NonNull<ObjHeader>` has the layout of `*mut ObjHeader`, and
            // every pointer written through this place is non-null.
            place: NonNull::from(&mut self.ptr).cast::<*mut ObjHeader>(),
            _borrow: PhantomData,
            _region: PhantomData,
        }
    }

    /// The value as an [`Owned`], with the count.
    #[inline]
    pub fn into_owned(self) -> Owned<'r> {
        let ptr = self.ptr;
        mem::forget(self);
        // SAFETY: the count `self` held is handed over.
        unsafe { Owned::from_raw(ptr) }
    }
}

impl Drop for Unique<'_> {
    /// Gives the count back.
    fn drop(&mut self) {
        // SAFETY: `self` holds one count of a live object, given up here.
        unsafe { release_raw(self.ptr) }
    }
}

impl fmt::Debug for Unique<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Unique({:?})", self.val())
    }
}

/// Exclusive access to an object held once, through the place that holds
/// its address: a [`Unique`] ([`Unique::as_mut`]), or a field or element
/// of an object reached through another `UniqueMut`
/// ([`UniqueMut::field_mut`], [`UniqueMut::elem_mut`]).
///
/// Its methods are the operations that updating methods (Annex B.1) and
/// assignments to a path (§7.4(2)) are made of. Each begins by checking
/// that the object's count is one, and copies it into the place first if
/// it is not (see [`Unique`]). A list that must grow moves to a block of at
/// least twice its capacity and writes the new address into the place.
///
/// A method that stores a value takes it as a [`Value`] of `'r` (its
/// count moves into the object), checks it against the static type of the
/// slot ([`DescTable::accepts`]), and on an error drops it. A method that
/// removes an element returns it with its count. A method that needs the
/// descriptor table or allocates takes the native context, whose table
/// must be the object's: otherwise [`CopyError::ForeignTable`].
///
/// A `UniqueMut` is invariant in `'r`: it stores values of `'r` into an
/// object that a longer-lived holder may reach (the `Unique` it was lent
/// from, or a parent object), so shortening `'r` would let a value of a
/// shorter lifetime be stored where a longer-lived count reaches it.
///
/// ```compile_fail
/// use ryo_rt::rc::UniqueMut;
///
/// fn shorten<'a, 'long: 'short, 'short>(u: UniqueMut<'a, 'long>) -> UniqueMut<'a, 'short> {
///     u // error: lifetime may not live long enough
/// }
/// ```
///
/// A [`Unique`] owns its count, so it may be shortened (the control of the
/// case above): what it holds lives for the longer lifetime too.
///
/// ```
/// use ryo_rt::rc::Unique;
///
/// fn shorten<'long: 'short, 'short>(u: Unique<'long>) -> Unique<'short> {
///     u
/// }
/// ```
pub struct UniqueMut<'a, 'r> {
    place: NonNull<*mut ObjHeader>,
    _borrow: PhantomData<&'a mut *mut ObjHeader>,
    /// Invariant in `'r`: values of `'r` are stored in the object.
    _region: PhantomData<fn(&'r ObjHeader) -> &'r ObjHeader>,
}

/// What is about to be stored, for the checks against a slot.
#[derive(Clone, Copy)]
enum Probe<'x> {
    Void,
    Null,
    Scalar(Scalar),
    Obj(&'x TypeDesc),
}

impl<'x> Probe<'x> {
    fn of_value(v: &'x Value<'_>) -> Probe<'x> {
        match v {
            Value::Void => Probe::Void,
            Value::Null => Probe::Null,
            Value::Scalar(s) => Probe::Scalar(*s),
            Value::Obj(o) => Probe::Obj(o.val().desc()),
        }
    }

    fn of_item(v: Item<'x>) -> Probe<'x> {
        match v {
            Item::Null => Probe::Null,
            Item::Scalar(s) => Probe::Scalar(s),
            Item::Obj(o) => Probe::Obj(o.desc()),
        }
    }
}

/// Whether a value may be stored in a slot `slot` whose static type is
/// `declared`.
fn check(descs: &DescTable, declared: DescId, slot: Slot, p: Probe<'_>) -> Result<(), WriteError> {
    match p {
        Probe::Void => Err(WriteError::WrongKind),
        Probe::Null if slot.nullable => Ok(()),
        Probe::Null => Err(WriteError::NotNullable),
        Probe::Scalar(s) => match slot.repr {
            Repr::Scalar(kind) if s.is_of(kind) => Ok(()),
            _ => Err(WriteError::WrongKind),
        },
        Probe::Obj(d) if !slot.storage().is_ref() => {
            let _ = d;
            Err(WriteError::WrongKind)
        }
        Probe::Obj(d) if !descs.accepts(declared, d) => Err(WriteError::WrongType),
        Probe::Obj(_) => Ok(()),
    }
}

/// The address of byte `offset` of `obj`.
///
/// # Safety
///
/// `offset` lies inside the object.
#[inline]
unsafe fn at(obj: NonNull<ObjHeader>, offset: usize) -> *mut u8 {
    // SAFETY: as stated; the pointer keeps the object's provenance.
    unsafe { obj.as_ptr().cast::<u8>().add(offset) }
}

/// Bit `i` of the validity bitmap of list `obj` of capacity `cap`.
///
/// # Safety
///
/// `obj` is a list of layout `l` with a bitmap, `i` < `cap`.
#[inline]
unsafe fn bit(obj: NonNull<ObjHeader>, l: &ListLayout, cap: usize, i: usize) -> bool {
    let (offset, b) = l.bit_of(cap, i);
    // SAFETY: the bitmap's words are 8-aligned `u64`s inside the list.
    unsafe { at(obj, offset).cast::<u64>().read() >> b & 1 == 1 }
}

/// Sets bit `i` of the validity bitmap of list `obj` of capacity `cap`.
///
/// # Safety
///
/// As [`bit`], and the list is held once.
#[inline]
unsafe fn set_bit(obj: NonNull<ObjHeader>, l: &ListLayout, cap: usize, i: usize, on: bool) {
    let (offset, b) = l.bit_of(cap, i);
    // SAFETY: as in `bit`; nothing else reads the list while it changes.
    unsafe {
        let p = at(obj, offset).cast::<u64>();
        let w = p.read();
        p.write(if on { w | 1 << b } else { w & !(1 << b) });
    }
}

/// Sets or clears a bit of a record's header or bitmap.
///
/// # Safety
///
/// `loc` is a bit of `obj`'s layout, and the object is held once.
unsafe fn set_loc(obj: NonNull<ObjHeader>, loc: Option<BitLoc>, on: bool) {
    match loc {
        None => {}
        Some(BitLoc::Aux { bit }) => {
            // SAFETY: the header is live.
            let h = unsafe { obj.as_ref() };
            let a = h.aux();
            h.aux.set(if on { a | 1 << bit } else { a & !(1 << bit) });
        }
        Some(BitLoc::Word { offset, bit }) => {
            // SAFETY: bitmap words are 8-aligned `u64`s inside the object,
            // which nothing else reads while it changes.
            unsafe {
                let p = at(obj, offset as usize).cast::<u64>();
                let w = p.read();
                p.write(if on { w | 1 << bit } else { w & !(1 << bit) });
            }
        }
    }
}

/// Writes scalar `s` of `kind`'s storage at byte `offset` of `obj`.
///
/// # Safety
///
/// The slot lies inside the object, which is held once.
unsafe fn write_scalar(obj: NonNull<ObjHeader>, offset: usize, s: Scalar, slot: Slot) {
    let storage = slot.storage();
    let b = s.to_mem(storage);
    // SAFETY: as stated.
    unsafe { ptr::copy_nonoverlapping(b.as_ptr(), at(obj, offset), storage.size() as usize) };
}

/// Reads the scalar of `slot` at byte `offset` of `obj`.
///
/// # Safety
///
/// The slot lies inside the object and holds a value written for it.
unsafe fn read_scalar(obj: NonNull<ObjHeader>, offset: usize, slot: Slot) -> Scalar {
    let Repr::Scalar(kind) = slot.repr else {
        unreachable!("a scalar slot")
    };
    let mut b = [0u8; 16];
    // SAFETY: as stated.
    unsafe {
        ptr::copy_nonoverlapping(
            at(obj, offset),
            b.as_mut_ptr(),
            slot.storage().size() as usize,
        )
    };
    Scalar::from_mem(kind, &b).expect("a well-formed scalar")
}

/// Writes `v` (checked) into element `i` of list `obj`, with its bit; its
/// count moves into the list. The slot's old content is overwritten.
///
/// # Safety
///
/// `obj` is a list of layout `l` and capacity `cap`, held once; `i` <
/// `cap`; `v` was checked against the element slot, and its object lives
/// at least as long as the list.
unsafe fn write_elem(obj: NonNull<ObjHeader>, l: &ListLayout, cap: usize, i: usize, v: Value<'_>) {
    let off = l.elem_offset(i);
    let slot = l.elem();
    match v {
        Value::Obj(o) => {
            // SAFETY: element `i` is an 8-aligned pointer slot of the list.
            unsafe {
                at(obj, off)
                    .cast::<*mut ObjHeader>()
                    .write(o.into_raw().as_ptr())
            };
        }
        Value::Scalar(s) => {
            // SAFETY: element `i` lies inside the list.
            unsafe { write_scalar(obj, off, s, slot) };
            if l.has_bitmap() {
                // SAFETY: `i` < `cap`.
                unsafe { set_bit(obj, l, cap, i, true) };
            }
        }
        Value::Null | Value::Void => {
            // SAFETY: element `i` lies inside the list.
            unsafe { ptr::write_bytes(at(obj, off), 0, l.elem_size()) };
            if l.has_bitmap() {
                // SAFETY: `i` < `cap`.
                unsafe { set_bit(obj, l, cap, i, false) };
            }
        }
    }
}

/// Moves element `i` out of list `obj` (with its count), leaving its slot
/// as it was: the caller overwrites or clears it.
///
/// # Safety
///
/// `obj` is a list of layout `l` and capacity `cap`, held once, and `i` is
/// below its length.
unsafe fn take_elem<'r>(
    obj: NonNull<ObjHeader>,
    l: &ListLayout,
    cap: usize,
    i: usize,
) -> Value<'r> {
    let off = l.elem_offset(i);
    let slot = l.elem();
    // SAFETY: `i` < length ≤ `cap`.
    if l.has_bitmap() && !unsafe { bit(obj, l, cap, i) } {
        return Value::Null;
    }
    match slot.repr {
        Repr::Ref => {
            // SAFETY: element `i` is an 8-aligned pointer slot.
            let p = unsafe { at(obj, off).cast::<*mut ObjHeader>().read() };
            match NonNull::new(p) {
                // SAFETY: the list held this count; it moves to the result,
                // and the caller overwrites the slot. Its object lives at
                // least as long as the list.
                Some(p) => Value::Obj(unsafe { Owned::from_raw(p) }),
                None => Value::Null,
            }
        }
        // SAFETY: element `i` < length holds a value of its slot.
        Repr::Scalar(_) => Value::Scalar(unsafe { read_scalar(obj, off, slot) }),
    }
}

/// Clears element `i` of list `obj`: zero bytes and a clear bit.
///
/// # Safety
///
/// As [`set_bit`]; whatever count the slot held has been moved out.
unsafe fn clear_elem(obj: NonNull<ObjHeader>, l: &ListLayout, cap: usize, i: usize) {
    // SAFETY: element `i` < `cap` lies inside the list.
    unsafe { ptr::write_bytes(at(obj, l.elem_offset(i)), 0, l.elem_size()) };
    if l.has_bitmap() {
        // SAFETY: as stated.
        unsafe { set_bit(obj, l, cap, i, false) };
    }
}

impl<'a, 'r> UniqueMut<'a, 'r> {
    /// The object.
    #[inline]
    fn obj(&self) -> NonNull<ObjHeader> {
        // SAFETY: the place is valid for `'a` and holds a non-null object
        // pointer (a `Unique`'s, or a field or element checked non-null).
        unsafe { NonNull::new_unchecked(self.place.as_ptr().read()) }
    }

    /// Writes a new address into the place.
    #[inline]
    fn set_obj(&mut self, p: NonNull<ObjHeader>) {
        // SAFETY: the place is valid and exclusively ours for `'a`.
        unsafe { self.place.as_ptr().write(p.as_ptr()) }
    }

    /// The length of the list (the header's `aux`).
    #[inline]
    fn len_of(&self) -> usize {
        // SAFETY: the object is live.
        unsafe { self.obj().as_ref() }.aux() as usize
    }

    #[inline]
    fn set_len(&mut self, len: usize) {
        debug_assert!(len <= MAX_LEN as usize);
        // SAFETY: the object is live and held once.
        unsafe { self.obj().as_ref() }.aux.set(len as u32);
    }

    /// The value, borrowed for as long as `self` is.
    #[inline]
    pub fn val(&self) -> Val<'_> {
        // SAFETY: the object is live while the place holds it, and it
        // changes only through `&mut self`.
        unsafe { Val::from_raw(self.obj()) }
    }

    /// A shorter access to the same place.
    #[inline]
    pub fn reborrow(&mut self) -> UniqueMut<'_, 'r> {
        UniqueMut {
            place: self.place,
            _borrow: PhantomData,
            _region: PhantomData,
        }
    }

    /// The place itself, which holds a non-null address for `'a`: for the
    /// typed handles of [`crate::coll`], which check a list's type once and
    /// not at each push.
    #[inline]
    pub(crate) fn into_place(self) -> NonNull<*mut ObjHeader> {
        self.place
    }

    /// The object's descriptor, as an entry of `cx`'s table.
    fn desc_in(&self, cx: &NativeCx<'_, 'r>) -> Result<&'r TypeDesc, UpdateError> {
        let descs = cx.descs();
        let d = self.val().desc();
        if !descs.contains(d) {
            return Err(CopyError::ForeignTable.into());
        }
        Ok(&descs[d.id()])
    }

    /// The list's descriptor and layout, in `cx`'s table.
    fn list_in(
        &self,
        cx: &NativeCx<'_, 'r>,
    ) -> Result<(&'r TypeDesc, &'r ListLayout), UpdateError> {
        let d = self.desc_in(cx)?;
        match d.body() {
            Body::List(l) => Ok((d, l)),
            _ => Err(WriteError::WrongBody.into()),
        }
    }

    /// The element type of list descriptor `d`.
    fn elem_type(d: &TypeDesc) -> Result<DescId, UpdateError> {
        match d.kind() {
            Kind::List { elem } => Ok(elem.desc),
            _ => Err(WriteError::WrongBody.into()),
        }
    }

    /// Makes the object the place's alone: a shallow copy (a list with room
    /// for `extra` more elements) if its count is not one.
    fn own(&mut self, cx: &mut NativeCx<'_, 'r>, extra: usize) -> Result<(), UpdateError> {
        let obj = self.obj();
        // SAFETY: the object is live.
        if unsafe { obj.as_ref() }.count() == COUNT_UNIQUE {
            return Ok(());
        }
        let copy = shallow_copy(cx, self.val(), extra)?;
        self.set_obj(copy);
        // SAFETY: the place held one count of `obj`, given back now that it
        // holds the copy's; the count was not one, so `obj` stays live for
        // its other holders.
        unsafe { release_raw(obj) };
        Ok(())
    }

    /// Makes room in the list for `additional` more elements: grows it in
    /// place if it has the capacity, or moves it to a block of at least
    /// twice its capacity (and at least [`MIN_LIST_CAP`]), so a loop of `n`
    /// pushes allocates O(log n) times.
    pub fn reserve(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        additional: usize,
    ) -> Result<(), UpdateError> {
        let (d, l) = self.list_in(cx)?;
        let len = self.len_of();
        let need = len
            .checked_add(additional)
            .filter(|&n| n <= MAX_LEN as usize)
            .ok_or(WriteError::TooLong)?;
        let obj = self.obj();
        // SAFETY: the object is live.
        if unsafe { obj.as_ref() }.count() != COUNT_UNIQUE {
            return self.own(cx, additional);
        }
        // SAFETY: `obj` is a list.
        let cap = unsafe { list_cap(obj) };
        if need <= cap {
            return Ok(());
        }
        let new_cap = need
            .max(cap.saturating_mul(2))
            .max(MIN_LIST_CAP)
            .min(MAX_LEN as usize);
        let size = l.size(new_cap).ok_or(WriteError::TooLong)?;
        let new = cx.alloc(d, size);
        // SAFETY: `new` is a fresh, zeroed list of `d` (its count one) of
        // capacity `new_cap` ≥ `len`; `obj` is the list held once, whose
        // contents (and counts) move to `new` before its block is freed.
        unsafe {
            set_list_cap(new, new_cap);
            copy_list_contents(obj, new, l, len, cap, new_cap);
            new.as_ref().aux.set(len as u32);
            free_moved(obj);
        }
        self.set_obj(new);
        Ok(())
    }

    /// Appends `v`: the list followed by `v` (`xs.push(x)`, Annex B.1).
    pub fn push(&mut self, cx: &mut NativeCx<'_, 'r>, v: Value<'r>) -> Result<(), UpdateError> {
        let (d, l) = self.list_in(cx)?;
        check(
            cx.descs(),
            Self::elem_type(d)?,
            l.elem(),
            Probe::of_value(&v),
        )?;
        self.reserve(cx, 1)?;
        let obj = self.obj();
        let len = self.len_of();
        // SAFETY: the list is held once with room for element `len`; `v`
        // was checked and lives for 'r.
        unsafe { write_elem(obj, l, list_cap(obj), len, v) };
        self.set_len(len + 1);
        Ok(())
    }

    /// Appends every element of `ys`: the list followed by them
    /// (`xs.extend(ys)`, Annex B.1). Each element is checked first, so an
    /// element of the wrong type changes nothing. `ys` may be this list's
    /// own object (counted again, by [`super::copy_out`] for instance): the
    /// list is then shared, so it is copied before it changes, and the
    /// result is `xs ++ xs`.
    ///
    /// # Panics
    ///
    /// If `ys` is still this list's object once the list has been made the
    /// place's alone: both would then hold the object's only count, which
    /// takes a forged count.
    pub fn extend(&mut self, cx: &mut NativeCx<'_, 'r>, ys: &Owned<'r>) -> Result<(), UpdateError> {
        let (d, l) = self.list_in(cx)?;
        let ys = ys.val();
        let Some(n) = ys.list_len() else {
            return Err(WriteError::WrongBody.into());
        };
        if n == 0 {
            return Ok(());
        }
        let same = ptr::eq(ys.desc(), d);
        if !same {
            let declared = Self::elem_type(d)?;
            for i in 0..n {
                let item = ys.list_get(i).expect("an element below the length");
                check(cx.descs(), declared, l.elem(), Probe::of_item(item))?;
            }
        }
        // `ys` holds a count of its object, so if it is this list's object
        // the count is at least two and `reserve` moves the list to a copy.
        self.reserve(cx, n)?;
        assert!(
            !ys.ptr_eq(self.val()),
            "a list extended with itself while held once"
        );
        let obj = self.obj();
        let len = self.len_of();
        // SAFETY: `obj` is a list.
        let cap = unsafe { list_cap(obj) };
        if same {
            let src = ys.as_ptr();
            let src_cap = ys.list_cap().expect("a list");
            // SAFETY: both lists have layout `l`; `ys` holds `n` elements
            // and `obj` room for `len + n`; they are distinct objects.
            unsafe {
                ptr::copy_nonoverlapping(
                    at(src, l.elem_offset(0)),
                    at(obj, l.elem_offset(len)),
                    n * l.elem_size(),
                )
            };
            for i in 0..n {
                if l.has_bitmap() {
                    // SAFETY: `i` < `n` ≤ `src_cap`, `len + i` < `cap`.
                    unsafe { set_bit(obj, l, cap, len + i, bit(src, l, src_cap, i)) };
                } else if l.elem().storage().is_ref() {
                    // SAFETY: the slot was just copied from `ys`, whose
                    // reference is live; the list takes a count of it.
                    let p = unsafe {
                        at(obj, l.elem_offset(len + i))
                            .cast::<*mut ObjHeader>()
                            .read()
                    };
                    if let Some(p) = NonNull::new(p) {
                        // SAFETY: as above.
                        unsafe { p.as_ref() }.retain();
                    }
                }
            }
        } else {
            for i in 0..n {
                let v = match ys.list_get(i).expect("an element below the length") {
                    Item::Null => Value::Null,
                    Item::Scalar(s) => Value::Scalar(s),
                    // SAFETY: an element of `ys`, an `Owned<'r>`, lives in
                    // a region that outlives 'r.
                    Item::Obj(o) => Value::Obj(unsafe { Owned::retain(o) }),
                };
                // SAFETY: room was reserved; `v` was checked above.
                unsafe { write_elem(obj, l, cap, len + i, v) };
            }
        }
        self.set_len(len + n);
        Ok(())
    }

    /// Places `v` before element `i` (`xs.insert(i, x)`, Annex B.1): any
    /// `i` up to and including the length; otherwise [`UpdateError::Index`].
    pub fn insert(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        i: usize,
        v: Value<'r>,
    ) -> Result<(), UpdateError> {
        let (d, l) = self.list_in(cx)?;
        check(
            cx.descs(),
            Self::elem_type(d)?,
            l.elem(),
            Probe::of_value(&v),
        )?;
        let len = self.len_of();
        if i > len {
            return Err(UpdateError::Index { index: i, len });
        }
        self.reserve(cx, 1)?;
        let obj = self.obj();
        // SAFETY: `obj` is a list held once with room for `len + 1`
        // elements; the elements from `i` move up one, bits included, and
        // `v` (checked) is written into the slot freed.
        unsafe {
            let cap = list_cap(obj);
            ptr::copy(
                at(obj, l.elem_offset(i)),
                at(obj, l.elem_offset(i + 1)),
                (len - i) * l.elem_size(),
            );
            if l.has_bitmap() {
                for k in (i..len).rev() {
                    set_bit(obj, l, cap, k + 1, bit(obj, l, cap, k));
                }
            }
            write_elem(obj, l, cap, i, v);
        }
        self.set_len(len + 1);
        Ok(())
    }

    /// Removes element `i` and returns it (`xs.remove_at(i)`, Annex B.1);
    /// [`UpdateError::Index`] if `i` is not below the length.
    pub fn remove_at(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        i: usize,
    ) -> Result<Value<'r>, UpdateError> {
        let (_, l) = self.list_in(cx)?;
        let len = self.len_of();
        if i >= len {
            return Err(UpdateError::Index { index: i, len });
        }
        self.own(cx, 0)?;
        let obj = self.obj();
        // SAFETY: `obj` is a list held once and `i` < `len`; the element's
        // count moves to the result, the elements above it move down one,
        // bits included, and the last slot is cleared.
        let v = unsafe {
            let cap = list_cap(obj);
            let v = take_elem(obj, l, cap, i);
            ptr::copy(
                at(obj, l.elem_offset(i + 1)),
                at(obj, l.elem_offset(i)),
                (len - i - 1) * l.elem_size(),
            );
            if l.has_bitmap() {
                for k in i..len - 1 {
                    set_bit(obj, l, cap, k, bit(obj, l, cap, k + 1));
                }
            }
            clear_elem(obj, l, cap, len - 1);
            v
        };
        self.set_len(len - 1);
        Ok(v)
    }

    /// Removes the last element and returns it, or `None` (and no change)
    /// if the list is empty (`xs.pop()`, Annex B.1).
    pub fn pop(&mut self, cx: &mut NativeCx<'_, 'r>) -> Result<Option<Value<'r>>, UpdateError> {
        let (_, l) = self.list_in(cx)?;
        let len = self.len_of();
        if len == 0 {
            return Ok(None);
        }
        self.own(cx, 0)?;
        let obj = self.obj();
        // SAFETY: `obj` is a list held once; element `len − 1` moves out
        // and its slot is cleared.
        let v = unsafe {
            let cap = list_cap(obj);
            let v = take_elem(obj, l, cap, len - 1);
            clear_elem(obj, l, cap, len - 1);
            v
        };
        self.set_len(len - 1);
        Ok(Some(v))
    }

    /// Keeps the first `len` elements and gives the counts of the rest
    /// back; nothing changes if the list is no longer.
    pub fn truncate(&mut self, cx: &mut NativeCx<'_, 'r>, len: usize) -> Result<(), UpdateError> {
        let (_, l) = self.list_in(cx)?;
        let old = self.len_of();
        if len >= old {
            return Ok(());
        }
        self.own(cx, 0)?;
        let obj = self.obj();
        // SAFETY: `obj` is a list.
        let cap = unsafe { list_cap(obj) };
        if !l.elem().storage().is_ref() {
            // SAFETY: elements `len..old` lie inside the list; scalars hold
            // no counts.
            unsafe {
                ptr::write_bytes(at(obj, l.elem_offset(len)), 0, (old - len) * l.elem_size());
            }
            if l.has_bitmap() {
                for i in len..old {
                    // SAFETY: `i` < `old` ≤ `cap`.
                    unsafe { set_bit(obj, l, cap, i, false) };
                }
            }
            self.set_len(len);
            return Ok(());
        }
        // From the end, one at a time, the list shortened before each count
        // is given back: releasing can run a resource's `close`, which may
        // panic, and the list stays well formed if it does.
        for i in (len..old).rev() {
            // SAFETY: `i` < the current length; its count moves out and its
            // slot is cleared.
            let v = unsafe {
                let v = take_elem(obj, l, cap, i);
                clear_elem(obj, l, cap, i);
                v
            };
            self.set_len(i);
            drop(v);
        }
        Ok(())
    }

    /// Makes the list empty (`xs.clear()`, Annex B.1), giving back the
    /// counts of its elements. The capacity is kept.
    pub fn clear(&mut self, cx: &mut NativeCx<'_, 'r>) -> Result<(), UpdateError> {
        self.truncate(cx, 0)
    }

    /// Exchanges elements `i` and `j`; [`UpdateError::Index`] if either is
    /// missing.
    pub fn swap(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        i: usize,
        j: usize,
    ) -> Result<(), UpdateError> {
        let (_, l) = self.list_in(cx)?;
        let len = self.len_of();
        for k in [i, j] {
            if k >= len {
                return Err(UpdateError::Index { index: k, len });
            }
        }
        if i == j {
            return Ok(());
        }
        self.own(cx, 0)?;
        let obj = self.obj();
        // SAFETY: two distinct elements below the length of a list held
        // once; their bytes and bits are exchanged, counts with them.
        unsafe { swap_elems(obj, l, list_cap(obj), i, j) };
        Ok(())
    }

    /// Reverses the order of the elements (`xs.reverse()`, Annex B.1).
    pub fn reverse(&mut self, cx: &mut NativeCx<'_, 'r>) -> Result<(), UpdateError> {
        let (_, l) = self.list_in(cx)?;
        let len = self.len_of();
        if len < 2 {
            return Ok(());
        }
        self.own(cx, 0)?;
        let obj = self.obj();
        // SAFETY: `obj` is a list held once; pairs of distinct elements
        // below its length are exchanged.
        unsafe {
            let cap = list_cap(obj);
            for i in 0..len / 2 {
                swap_elems(obj, l, cap, i, len - 1 - i);
            }
        }
        Ok(())
    }

    /// Sorts the elements, stably, by `cmp` (`xs.sort()` and
    /// `xs.sort_by(f, dir)`, Annex B.1, give the order of §6.3 or of `f`).
    /// `cmp` receives the context, so it can call a function value
    /// ([`NativeCx::call_fn`]); its first error stops the sort and is
    /// returned, and the list is then unchanged, as it is if `cmp` panics.
    /// An order that is not total (a comparison that contradicts itself)
    /// gives some permutation of the elements, never a panic. The order is
    /// found first by a stable merge sort over the indices, then applied
    /// in one pass: O(n log n) comparisons, with buffers of
    /// the list's size (this method allocates).
    pub fn sort_by<E: From<UpdateError>>(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        mut cmp: impl FnMut(&mut NativeCx<'_, 'r>, Item<'_>, Item<'_>) -> Result<Ordering, E>,
    ) -> Result<(), E> {
        self.list_in(cx)?;
        let order = stable_order(self.val(), |a, b| cmp(cx, a, b))?;
        // SAFETY: `order` is a permutation of the list's indices.
        Ok(unsafe { self.reorder(cx, &order) }?)
    }

    /// Puts the elements in another order: element `k` becomes the one that
    /// was element `order[k]`. For [`UniqueMut::sort_by`], and for
    /// [`crate::coll`], which finds the order of scalars and strings by
    /// other means than comparing two elements at a time. An order that
    /// leaves every element where it is changes nothing and copies nothing.
    ///
    /// # Safety
    ///
    /// `order` is a permutation of the indices of the list.
    pub(crate) unsafe fn reorder(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        order: &[u32],
    ) -> Result<(), UpdateError> {
        let (_, l) = self.list_in(cx)?;
        debug_assert_eq!(order.len(), self.len_of());
        // A permutation that ascends is the one that moves nothing.
        if order.is_sorted() {
            return Ok(());
        }
        self.own(cx, 0)?;
        let obj = self.obj();
        // SAFETY: `obj` is a list held once, and `order` as stated; elements
        // move as bytes, counts with them.
        unsafe { permute(obj, l, list_cap(obj), order) };
        Ok(())
    }

    /// Replaces element `i` with `v` (`xs[i] = v`, §7.4(2)), giving the old
    /// element's count back; [`UpdateError::Index`] if there is no element
    /// `i` (§7.4(3)).
    pub fn set(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        i: usize,
        v: Value<'r>,
    ) -> Result<(), UpdateError> {
        let (d, l) = self.list_in(cx)?;
        check(
            cx.descs(),
            Self::elem_type(d)?,
            l.elem(),
            Probe::of_value(&v),
        )?;
        let len = self.len_of();
        if i >= len {
            return Err(UpdateError::Index { index: i, len });
        }
        self.own(cx, 0)?;
        let obj = self.obj();
        // SAFETY: `obj` is a list held once and `i` < its length; the old
        // element moves out, then `v` (checked) is written in its place.
        let old = unsafe {
            let cap = list_cap(obj);
            let old = take_elem(obj, l, cap, i);
            write_elem(obj, l, cap, i, v);
            old
        };
        drop(old);
        Ok(())
    }

    /// Access to element `i`, an object, to change it in place
    /// (`xs[i].f = v`, §7.4(2)): if it is shared it is first replaced in
    /// the list by a shallow copy held once. [`UpdateError::Index`] if
    /// there is no element `i`, [`UpdateError::Null`] if it is `null`.
    pub fn elem_mut(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        i: usize,
    ) -> Result<UniqueMut<'_, 'r>, UpdateError> {
        let (_, l) = self.list_in(cx)?;
        if !l.elem().storage().is_ref() {
            return Err(WriteError::WrongKind.into());
        }
        let len = self.len_of();
        if i >= len {
            return Err(UpdateError::Index { index: i, len });
        }
        self.own(cx, 0)?;
        // SAFETY: element `i` of the list held once is an 8-aligned pointer
        // slot, exclusively ours while `self` is borrowed.
        let place = unsafe { at(self.obj(), l.elem_offset(i)) }.cast::<*mut ObjHeader>();
        // SAFETY: as above.
        unsafe { self.child(cx, place) }
    }

    /// Replaces field `index` (in the order of the object's descriptor) of
    /// a record, row, error or case with `v` (`x.f = v`, §7.4(2)), giving
    /// the old value's count back. `null` is for a nullable field, and
    /// makes an optional one present.
    pub fn set_field(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        index: usize,
        v: Value<'r>,
    ) -> Result<(), UpdateError> {
        let (d, f) = self.field_in(cx, index)?;
        check(
            cx.descs(),
            d.field_decls()[index].ty.desc,
            f.slot,
            Probe::of_value(&v),
        )?;
        self.own(cx, 0)?;
        let obj = self.obj();
        let off = f.offset as usize;
        if f.slot.storage().is_ref() {
            let new = match v {
                Value::Obj(o) => o.into_raw().as_ptr(),
                _ => ptr::null_mut(),
            };
            // SAFETY: the field is an 8-aligned pointer slot of the object
            // held once; the old count moves out, the new one (checked) in.
            let old = unsafe {
                let p = at(obj, off).cast::<*mut ObjHeader>();
                let old = p.read();
                p.write(new);
                set_loc(obj, f.present_bit, true);
                old
            };
            if let Some(old) = NonNull::new(old) {
                // SAFETY: the count the field held is given back.
                unsafe { release_raw(old) };
            }
        } else {
            // SAFETY: the field's bytes and bits belong to the object held
            // once.
            unsafe {
                match v {
                    Value::Scalar(s) => {
                        write_scalar(obj, off, s, f.slot);
                        set_loc(obj, f.value_bit, true);
                    }
                    _ => {
                        ptr::write_bytes(at(obj, off), 0, f.slot.storage().size() as usize);
                        set_loc(obj, f.value_bit, false);
                    }
                }
                set_loc(obj, f.present_bit, true);
            }
        }
        Ok(())
    }

    /// Makes optional field `index` absent, giving its value's count back.
    pub fn set_field_absent(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        index: usize,
    ) -> Result<(), UpdateError> {
        let (_, f) = self.field_in(cx, index)?;
        if !f.optional {
            return Err(WriteError::NotOptional.into());
        }
        self.own(cx, 0)?;
        let obj = self.obj();
        let off = f.offset as usize;
        let mut old = ptr::null_mut();
        // SAFETY: the field's bytes and bits belong to the object held
        // once; a reference's count moves out.
        unsafe {
            if f.slot.storage().is_ref() {
                let p = at(obj, off).cast::<*mut ObjHeader>();
                old = p.read();
                p.write(ptr::null_mut());
            } else {
                ptr::write_bytes(at(obj, off), 0, f.slot.storage().size() as usize);
                set_loc(obj, f.value_bit, false);
            }
            set_loc(obj, f.present_bit, false);
        }
        if let Some(old) = NonNull::new(old) {
            // SAFETY: the count the field held is given back.
            unsafe { release_raw(old) };
        }
        Ok(())
    }

    /// Access to field `index`, an object, to change it in place
    /// (a nested path such as `a.b[i].c = e`, §7.4(2)): if it is shared it is first
    /// replaced in the object by a shallow copy held once.
    /// [`UpdateError::Null`] if the field has no value.
    pub fn field_mut(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        index: usize,
    ) -> Result<UniqueMut<'_, 'r>, UpdateError> {
        let (_, f) = self.field_in(cx, index)?;
        if !f.slot.storage().is_ref() {
            return Err(WriteError::WrongKind.into());
        }
        self.own(cx, 0)?;
        // SAFETY: the field is an 8-aligned pointer slot of the object held
        // once, exclusively ours while `self` is borrowed.
        let place = unsafe { at(self.obj(), f.offset as usize) }.cast::<*mut ObjHeader>();
        // SAFETY: as above.
        unsafe { self.child(cx, place) }
    }

    /// The descriptor and the layout of field `index` of a record, row,
    /// error or case, in `cx`'s table.
    fn field_in(
        &self,
        cx: &NativeCx<'_, 'r>,
        index: usize,
    ) -> Result<(&'r TypeDesc, FieldLayout), UpdateError> {
        let d = self.desc_in(cx)?;
        if matches!(d.kind(), Kind::Closure { .. }) {
            return Err(WriteError::WrongBody.into());
        }
        let b = d.fields_layout().ok_or(WriteError::WrongBody)?;
        let f = *b.field(index).ok_or(WriteError::NoSuchField)?;
        Ok((d, f))
    }

    /// Access to the object a slot of this one holds, copied into the slot
    /// first if it is shared.
    ///
    /// # Safety
    ///
    /// `place` is a reference slot of this object, which is held once.
    unsafe fn child(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        place: *mut *mut ObjHeader,
    ) -> Result<UniqueMut<'_, 'r>, UpdateError> {
        // SAFETY: as stated.
        let Some(c) = NonNull::new(unsafe { place.read() }) else {
            return Err(UpdateError::Null);
        };
        // SAFETY: a reference held by a live object is live.
        if unsafe { c.as_ref() }.count() != COUNT_UNIQUE {
            // SAFETY: as above.
            let copy = shallow_copy(cx, unsafe { Val::from_raw(c) }, 0)?;
            // SAFETY: the slot's count moves to the copy; the child's is
            // given back, and it stays live for its other holders.
            unsafe {
                place.write(copy.as_ptr());
                release_raw(c);
            }
        }
        Ok(UniqueMut {
            // SAFETY: `place` is a non-null slot address.
            place: unsafe { NonNull::new_unchecked(place) },
            _borrow: PhantomData,
            _region: PhantomData,
        })
    }
}

/// The length of the runs [`stable_order`] sorts by insertion before it
/// merges them.
const RUN: usize = 16;

/// The indices of the list `xs` in a stable order by `cmp`, which compares
/// two elements: a bottom-up merge sort that stops at `cmp`'s first error.
/// Nothing for an object that is no list. Equal elements keep their order (a merge takes from the
/// left run unless the right element is strictly less). Whatever `cmp`
/// answers, the result is a permutation of `0..len`: indices are only
/// swapped or moved, and every loop ends by its bounds, not by the
/// answers. O(n log n) comparisons (runs of [`RUN`] by insertion, then
/// merges, each skipped with one comparison when its runs are already in
/// order); two buffers of `len` indices.
///
/// The library's `slice::sort_by` is not used: it may panic on an order
/// that is not total, and after an error there is no consistent answer to
/// give it for the comparisons it still makes.
pub(crate) fn stable_order<E>(
    xs: Val<'_>,
    mut cmp: impl FnMut(Item<'_>, Item<'_>) -> Result<Ordering, E>,
) -> Result<Vec<u32>, E> {
    let len = xs.list_len().unwrap_or(0);
    debug_assert!(len <= MAX_LEN as usize);
    let at = |i: u32| {
        xs.list_get(i as usize)
            .expect("an element below the length")
    };
    let mut cmp = |a: u32, b: u32| cmp(at(a), at(b));
    let mut a: Vec<u32> = (0..len as u32).collect();
    for start in (0..len).step_by(RUN) {
        let end = (start + RUN).min(len);
        for i in start + 1..end {
            let mut j = i;
            while j > start && cmp(a[j - 1], a[j])? == Ordering::Greater {
                a.swap(j - 1, j);
                j -= 1;
            }
        }
    }
    if len <= RUN {
        return Ok(a);
    }
    let mut b = vec![0u32; len];
    let mut width = RUN;
    while width < len {
        for lo in (0..len).step_by(2 * width) {
            let mid = (lo + width).min(len);
            let hi = (lo + 2 * width).min(len);
            if mid == hi || cmp(a[mid - 1], a[mid])? != Ordering::Greater {
                b[lo..hi].copy_from_slice(&a[lo..hi]);
                continue;
            }
            let (mut i, mut j, mut k) = (lo, mid, lo);
            while i < mid && j < hi {
                if cmp(a[i], a[j])? == Ordering::Greater {
                    b[k] = a[j];
                    j += 1;
                } else {
                    b[k] = a[i];
                    i += 1;
                }
                k += 1;
            }
            b[k..k + (mid - i)].copy_from_slice(&a[i..mid]);
            k += mid - i;
            b[k..hi].copy_from_slice(&a[j..hi]);
        }
        mem::swap(&mut a, &mut b);
        width *= 2;
    }
    Ok(a)
}

/// Exchanges elements `i` and `j` of list `obj`, bits included.
///
/// # Safety
///
/// `obj` is a list of layout `l` and capacity `cap` held once; `i` and `j`
/// are distinct and below its length.
unsafe fn swap_elems(obj: NonNull<ObjHeader>, l: &ListLayout, cap: usize, i: usize, j: usize) {
    // SAFETY: as stated: two distinct elements, so their bytes do not
    // overlap.
    unsafe {
        ptr::swap_nonoverlapping(
            at(obj, l.elem_offset(i)),
            at(obj, l.elem_offset(j)),
            l.elem_size(),
        );
        if l.has_bitmap() {
            let (a, b) = (bit(obj, l, cap, i), bit(obj, l, cap, j));
            set_bit(obj, l, cap, i, b);
            set_bit(obj, l, cap, j, a);
        }
    }
}

/// Reorders the elements of list `obj`: element `k` becomes the old
/// element `order[k]`.
///
/// # Safety
///
/// `obj` is a list of layout `l` and capacity `cap` held once, and `order`
/// a permutation of `0..len`.
unsafe fn permute(obj: NonNull<ObjHeader>, l: &ListLayout, cap: usize, order: &[u32]) {
    let es = l.elem_size();
    let len = order.len();
    let mut buf = vec![0u8; len * es];
    for (k, &i) in order.iter().enumerate() {
        // SAFETY: element `i` < `len` lies inside the list.
        unsafe {
            ptr::copy_nonoverlapping(
                at(obj, l.elem_offset(i as usize)),
                buf.as_mut_ptr().add(k * es),
                es,
            )
        };
    }
    // SAFETY: the `len` elements lie inside the list.
    unsafe { ptr::copy_nonoverlapping(buf.as_ptr(), at(obj, LIST_ELEMS_OFFSET), len * es) };
    if l.has_bitmap() {
        // SAFETY: indices below `len` ≤ `cap`.
        let bits: Vec<bool> = order
            .iter()
            .map(|&i| unsafe { bit(obj, l, cap, i as usize) })
            .collect();
        for (k, b) in bits.into_iter().enumerate() {
            // SAFETY: as above.
            unsafe { set_bit(obj, l, cap, k, b) };
        }
    }
}

impl fmt::Debug for UniqueMut<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "UniqueMut({:?})", self.val())
    }
}
