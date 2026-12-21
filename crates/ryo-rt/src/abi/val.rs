//! Region values: references to objects that carry their region's lifetime.

use core::fmt;
use core::marker::PhantomData;
use core::ptr::NonNull;

use crate::desc::{Body, ErrorMessage, Kind, TypeDesc};
use crate::layout::{
    BYTES_DATA_OFFSET, BYTES_FLAG, BYTES_LEN_MASK, BitLoc, FieldLayout, HEADER_SIZE,
    LIST_CAP_OFFSET, ListLayout, ObjHeader, Scalar, Slot, Storage, Word,
};

/// A reference to a live object of a region, valid for `'r`.
///
/// `'r` is bounded by the lifetime of the region that holds the object
/// (plan ch. 4.5 "Leaving a turn"), so a `Val` cannot be stored in anything
/// that outlives its region; in particular it cannot be stored in a
/// `'static` structure:
///
/// ```compile_fail
/// use ryo_rt::abi::Val;
///
/// struct Cache {
///     kept: Option<Val<'static>>,
/// }
///
/// fn keep<'r>(cache: &mut Cache, v: Val<'r>) {
///     cache.kept = Some(v); // error: lifetime may not live long enough
/// }
/// ```
///
/// The same code with a cache that lives no longer than the region
/// compiles, which shows that the lifetime alone is what the compiler
/// rejects above:
///
/// ```
/// use ryo_rt::abi::Val;
///
/// struct Cache<'r> {
///     kept: Option<Val<'r>>,
/// }
///
/// fn keep<'r>(cache: &mut Cache<'r>, v: Val<'r>) {
///     cache.kept = Some(v);
/// }
/// ```
///
/// A value cannot outlive its region either. Here the region is a
/// [`super::testing::TestArena`], and a value made in it is used after it
/// is dropped:
///
/// ```compile_fail,E0597
/// use ryo_rt::abi::testing::TestArena;
/// use ryo_rt::abi::{NativeCx, NewObj, Owned};
/// use ryo_rt::desc::{DescBuilder, DescId};
///
/// let descs = DescBuilder::new().build().unwrap();
/// let kept: Owned<'_>;
/// {
///     let arena = TestArena::new();
///     let mut host = arena.host(&descs);
///     let mut cx = NativeCx::new(&mut host);
///     kept = NewObj::byte_string(&mut cx, &descs[DescId::STR], b"hi").unwrap();
/// } // error: `arena` does not live long enough
/// assert_eq!(kept.val().bytes(), Some(&b"hi"[..]));
/// ```
///
/// and the same code that uses the value inside the region compiles:
///
/// ```
/// use ryo_rt::abi::testing::TestArena;
/// use ryo_rt::abi::{NativeCx, NewObj, Owned};
/// use ryo_rt::desc::{DescBuilder, DescId};
///
/// let descs = DescBuilder::new().build().unwrap();
/// {
///     let arena = TestArena::new();
///     let mut host = arena.host(&descs);
///     let mut cx = NativeCx::new(&mut host);
///     let kept: Owned<'_> = NewObj::byte_string(&mut cx, &descs[DescId::STR], b"hi").unwrap();
///     assert_eq!(kept.val().bytes(), Some(&b"hi"[..]));
/// }
/// ```
///
/// A value from a longer-lived region may be stored in a shorter-lived one
/// (`Val` is covariant in `'r`), never the reverse.
///
/// A `Val` is `!Send` and `!Sync`: a task, and its region, never leave
/// their worker (ch. 4.5). Values that every worker reads are frozen
/// (T-RT-02) and reach a worker through their own handle.
///
/// ```compile_fail,E0277
/// fn send<T: Send>(_: T) {}
/// fn give(v: ryo_rt::abi::Val<'static>) {
///     send(v); // error: `Val` is not `Send`
/// }
/// ```
///
/// ```
/// fn copy<T: Copy>(_: T) {}
/// fn give(v: ryo_rt::abi::Val<'static>) {
///     copy(v);
/// }
/// ```
///
/// # Owning and borrowing
///
/// A `Val` does not own a count: it is a borrowed view, like a shared
/// reference. Whoever creates one guarantees that for all of `'r` the
/// object stays live (some owner holds a count, or it is frozen), is not
/// changed (an in-place update needs `&mut` access to the only [`Owned`]
/// of it, so no `Val` of it is outstanding), and that its descriptor stays
/// alive. An argument of a native function is a `Val` for the duration of
/// the call; an [`Owned`] lends a `Val` for the duration of a borrow of
/// itself.
///
/// A count is an [`Owned`]. Everything in this contract that transfers a
/// count takes or returns one: a result ([`super::Results::put`]), a field
/// being set ([`super::NewObj::set`]), a thrown error
/// ([`super::Failure::Error`]). Dropping an `Owned` gives its count back
/// (see [`Owned`]); giving one count away twice is impossible without
/// `unsafe`.
#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct Val<'r> {
    ptr: NonNull<ObjHeader>,
    _region: PhantomData<&'r ObjHeader>,
}

/// One value read from a slot: `null` (or an absent field), a scalar, or a
/// reference.
#[derive(Clone, Copy, Debug)]
pub enum Item<'r> {
    /// `null`, or an optional field that is absent.
    Null,
    /// A scalar.
    Scalar(Scalar),
    /// A reference to an object.
    Obj(Val<'r>),
}

impl<'r> Item<'r> {
    /// Whether the item is `null`.
    #[inline]
    pub fn is_null(&self) -> bool {
        matches!(self, Item::Null)
    }

    /// The scalar, if the item is one.
    #[inline]
    pub fn as_scalar(&self) -> Option<Scalar> {
        match self {
            Item::Scalar(s) => Some(*s),
            _ => None,
        }
    }

    /// The reference, if the item is one.
    #[inline]
    pub fn as_obj(&self) -> Option<Val<'r>> {
        match self {
            Item::Obj(v) => Some(*v),
            _ => None,
        }
    }
}

impl<'r> Val<'r> {
    /// A value for the object at `ptr`.
    ///
    /// # Safety
    ///
    /// For all of `'r`: `ptr` points to a live object whose header and body
    /// are well formed for the descriptor its header names (every reference
    /// in it obeys this same contract), which is not changed, and whose
    /// descriptor stays alive. `ptr` has provenance over the whole object.
    #[inline]
    pub const unsafe fn from_raw(ptr: NonNull<ObjHeader>) -> Val<'r> {
        Val {
            ptr,
            _region: PhantomData,
        }
    }

    /// The value held by a reference word, or `None` for the null pointer.
    ///
    /// # Safety
    ///
    /// As [`Val::from_raw`], for a word written by [`Word::from_ptr`].
    #[inline]
    pub unsafe fn from_word(word: Word) -> Option<Val<'r>> {
        // SAFETY: the caller's obligation is that of `from_raw`.
        NonNull::new(word.as_ptr()).map(|p| unsafe { Val::from_raw(p) })
    }

    /// The value as a reference word.
    #[inline]
    pub fn word(self) -> Word {
        Word::from_ptr(self.ptr.as_ptr())
    }

    /// The object's address.
    #[inline]
    pub fn as_ptr(self) -> NonNull<ObjHeader> {
        self.ptr
    }

    /// Whether two values are the same object. Not the equality of §6.3,
    /// which no program can use to observe identity (§6.2(1)).
    #[inline]
    pub fn ptr_eq(self, other: Val<'_>) -> bool {
        self.ptr == other.ptr
    }

    /// The object's header.
    #[inline]
    pub fn header(self) -> &'r ObjHeader {
        // SAFETY: by the contract of `from_raw` the object, and so its
        // header, is live for 'r; the header's fields are `Cell`s, so a
        // shared reference to it permits the count's changes.
        unsafe { self.ptr.as_ref() }
    }

    /// The object's own descriptor.
    #[inline]
    pub fn desc(self) -> &'r TypeDesc {
        // SAFETY: by the contract of `from_raw` the descriptor stays alive
        // for 'r.
        unsafe { self.header().desc_ptr().as_ref() }
    }

    /// The object's count.
    #[inline]
    pub fn count(self) -> u32 {
        self.header().count()
    }

    /// The header's kind-specific word.
    #[inline]
    pub fn aux(self) -> u32 {
        self.header().aux()
    }

    /// The address of byte `offset` of the object, derived from the
    /// object's pointer so it keeps provenance over the body.
    #[inline]
    fn at(self, offset: usize) -> *const u8 {
        // SAFETY: callers pass offsets inside the object, as its layout
        // gives them, so the result stays inside the same allocation.
        unsafe { self.ptr.as_ptr().cast::<u8>().add(offset) }
    }

    fn read_slot(self, offset: usize, slot: Slot) -> Item<'r> {
        match slot.repr {
            crate::layout::Repr::Ref => {
                // SAFETY: a reference slot is an 8-aligned pointer inside
                // the object (layouts place every 8-byte value 8-aligned on
                // an 8-aligned object).
                let p = unsafe { self.at(offset).cast::<*mut ObjHeader>().read() };
                match NonNull::new(p) {
                    // SAFETY: a reference held by a live, unchanged object
                    // is live for as long as that object (it owns a count).
                    Some(p) => Item::Obj(unsafe { Val::from_raw(p) }),
                    None => Item::Null,
                }
            }
            crate::layout::Repr::Scalar(kind) => {
                let size = kind.storage().size() as usize;
                let mut b = [0u8; 16];
                // SAFETY: the scalar's `size` bytes lie inside the object.
                unsafe { core::ptr::copy_nonoverlapping(self.at(offset), b.as_mut_ptr(), size) };
                match Scalar::from_mem(kind, &b) {
                    Some(s) => Item::Scalar(s),
                    None => panic!(
                        "malformed {kind:?} at offset {offset} of a `{}`",
                        self.desc().name()
                    ),
                }
            }
        }
    }

    fn read_bit(self, loc: BitLoc) -> bool {
        match loc {
            BitLoc::Aux { bit } => self.aux() >> bit & 1 == 1,
            BitLoc::Word { offset, bit } => {
                // SAFETY: bitmap words are 8-aligned `u64`s inside the
                // object.
                let w = unsafe { self.at(offset as usize).cast::<u64>().read() };
                w >> bit & 1 == 1
            }
        }
    }

    fn field_layout(self, index: usize) -> Option<&'r FieldLayout> {
        self.desc().fields_layout()?.field(index)
    }

    fn has_value(self, f: &FieldLayout) -> bool {
        if let Some(bit) = f.value_bit {
            return self.read_bit(bit);
        }
        if f.slot.storage().is_ref() && (f.slot.nullable || f.optional) {
            // SAFETY: as in `read_slot`.
            let p = unsafe { self.at(f.offset as usize).cast::<*mut ObjHeader>().read() };
            return !p.is_null();
        }
        true
    }

    /// Field `index` (in the order of the object's descriptor) of a record,
    /// row, error or case, or capture `index` of a closure. A field without
    /// a value (`null`, or absent) reads as [`Item::Null`] (§5.4(3)).
    /// `None` if the object has no such field.
    pub fn field(self, index: usize) -> Option<Item<'r>> {
        let f = self.field_layout(index)?;
        if !self.has_value(f) {
            return Some(Item::Null);
        }
        Some(self.read_slot(f.offset as usize, f.slot))
    }

    /// Whether field `index` is present: always for a field that is not
    /// optional; for `f?: T`, whether it has a value; for `f?: T?`, its
    /// present bit. `None` if the object has no such field.
    pub fn field_present(self, index: usize) -> Option<bool> {
        let f = self.field_layout(index)?;
        Some(match (f.optional, f.present_bit) {
            (false, _) => true,
            (true, Some(bit)) => self.read_bit(bit),
            (true, None) => self.has_value(f),
        })
    }

    /// The length of a byte string (its body is [`Body::Bytes`]): `aux`
    /// bits 0 to 30. Every accessor that reads the length goes through
    /// here, which debug-asserts that [`BYTES_FLAG`] is clear: the second
    /// form of string it marks is T-RT-05's, and T-RT-05 updates the
    /// readers when it sets it.
    #[inline]
    fn byte_len(self) -> usize {
        let aux = self.aux();
        debug_assert!(
            aux & BYTES_FLAG == 0,
            "a `{}` with BYTES_FLAG set, a form of string this accessor does not read",
            self.desc().name()
        );
        (aux & BYTES_LEN_MASK) as usize
    }

    fn byte_string(self) -> Option<&'r [u8]> {
        if !matches!(self.desc().body(), Body::Bytes) {
            return None;
        }
        let len = self.byte_len();
        // SAFETY: a byte string holds `len` initialised bytes from offset
        // 16, unchanged for 'r.
        Some(unsafe { core::slice::from_raw_parts(self.at(BYTES_DATA_OFFSET), len) })
    }

    fn is_secret(self) -> bool {
        matches!(self.desc().kind(), Kind::Secret)
    }

    /// The bytes of a `str` or `bytes`. `None` for anything else, a
    /// `secret` included: a secret's text is reached only through
    /// [`Val::reveal`] (§6.9(3)).
    pub fn bytes(self) -> Option<&'r [u8]> {
        if self.is_secret() {
            return None;
        }
        self.byte_string()
    }

    /// The text of a `secret`: the one way out of one (§6.9(3)), for the
    /// natives that the specification lets see it, `reveal()` and the
    /// database codec (§17.2(1)). Named apart from [`Val::bytes`] so that
    /// every use can be listed by searching for it. `None` for anything
    /// but a `secret`.
    pub fn reveal(self) -> Option<&'r str> {
        if !self.is_secret() {
            return None;
        }
        let b = self.byte_string()?;
        // SAFETY: a `secret` object holds valid UTF-8 (§6.9(3) makes it
        // text); `NewObj::byte_string` checks it.
        Some(unsafe { core::str::from_utf8_unchecked(b) })
    }

    /// The text of a `str`. (A `secret` is revealed only through
    /// [`Val::reveal`], §6.9(3).)
    pub fn str(self) -> Option<&'r str> {
        if !matches!(self.desc().kind(), Kind::Str) {
            return None;
        }
        let b = self.bytes()?;
        // SAFETY: a `str` object holds valid UTF-8 (§6.7(1)); writers of
        // `str` objects check it.
        Some(unsafe { core::str::from_utf8_unchecked(b) })
    }

    fn list_layout(self) -> Option<&'r ListLayout> {
        match self.desc().body() {
            Body::List(l) => Some(l),
            _ => None,
        }
    }

    /// The number of elements of a list.
    pub fn list_len(self) -> Option<usize> {
        self.list_layout().map(|_| self.aux() as usize)
    }

    /// The capacity of a list.
    pub fn list_cap(self) -> Option<usize> {
        self.list_layout()?;
        // SAFETY: a list holds its capacity as a 4-aligned `u32` at offset
        // 16.
        Some(unsafe { self.at(LIST_CAP_OFFSET).cast::<u32>().read() } as usize)
    }

    /// Element `i` of a list; `None` if the object is not a list or `i` is
    /// not below its length.
    pub fn list_get(self, i: usize) -> Option<Item<'r>> {
        let l = self.list_layout()?;
        if i >= self.aux() as usize {
            return None;
        }
        if l.has_bitmap() {
            let cap = self.list_cap()?;
            let (offset, bit) = l.bit_of(cap, i);
            // SAFETY: the bitmap's words lie inside the list.
            let w = unsafe { self.at(offset).cast::<u64>().read() };
            if w >> bit & 1 == 0 {
                return Some(Item::Null);
            }
        }
        Some(self.read_slot(l.elem_offset(i), l.elem()))
    }

    /// The index of a closure's function in the image's function table.
    pub fn closure_function(self) -> Option<u32> {
        matches!(self.desc().kind(), Kind::Closure { .. }).then(|| self.aux())
    }

    /// The `message` of an error object (§5.7(2)), whatever static type
    /// holds it (the standard type `Error` included): its declared field
    /// `message`, or the text its descriptor gives. Its `name` and
    /// `status` are in [`TypeDesc::error`] of [`Val::desc`]. `None` if the
    /// object is not an error.
    pub fn error_message(self) -> Option<&'r str> {
        match self.desc().error()?.message {
            ErrorMessage::Field(i) => self.field(i)?.as_obj()?.str(),
            ErrorMessage::Text(text) => Some(text),
        }
    }

    /// The object's minimal size in bytes, as its layout gives it: the size
    /// of a field body, of a byte string of its length, of a list of its
    /// capacity. `None` for a body defined by its owning module.
    pub fn size(self) -> Option<usize> {
        match self.desc().body() {
            Body::Fields(b) => Some(b.size() as usize),
            Body::Bytes => crate::layout::bytes_size(self.byte_len()),
            Body::List(l) => l.size(self.list_cap()?),
            Body::Owner | Body::Scalar | Body::Abstract => None,
        }
    }

    /// A copy of the object's bytes, header included, for a layout this
    /// contract fixes (see [`Val::size`]). A copy, not a slice: the count
    /// in the header may change while the value is live. `None` for a
    /// `secret`, whose bytes are its text ([`Val::reveal`]).
    pub fn copy_bytes(self) -> Option<Vec<u8>> {
        if self.is_secret() {
            return None;
        }
        let size = self.size()?;
        debug_assert!(size >= HEADER_SIZE);
        let mut v = vec![0u8; size];
        // SAFETY: a live object is at least as large as its layout says,
        // its bytes are initialised (objects are zeroed when made), and the
        // copy is a plain read through the object's own pointer.
        unsafe { core::ptr::copy_nonoverlapping(self.at(0), v.as_mut_ptr(), size) };
        Some(v)
    }
}

impl fmt::Debug for Val<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Val({:p}: {}, count {})",
            self.ptr,
            self.desc().name(),
            self.count()
        )
    }
}

const _: () = assert!(Storage::Ptr.size() as usize == size_of::<*mut ObjHeader>());

/// One count of an object of a region that lives at least as long as
/// `'r` (or of a frozen object): the object stays live while the `Owned`
/// is held.
///
/// An `Owned` lends a [`Val`] ([`Owned::val`]) and is consumed by what
/// takes a count. Cloning it takes another count.
///
/// # Dropping
///
/// Dropping an `Owned` gives its count back (D-21), and frees the object
/// when the count reaches zero ([`crate::rc`]). Code that wants to keep an
/// object alive keeps its `Owned` (or stores it, returns it, or gives it
/// to a result). This keeps in-place update reachable from natives: an
/// updating method changes a value in place only while its count is one
/// (plan ch. 4.5, `xs.push(x)` in a loop), so a temporary count a native
/// took and dropped does not stay on the object.
///
/// Nothing reached through a count of lifetime `'r` lives shorter than `'r`
/// (the invariant of [`Val::from_raw`]), so a field or element of an
/// `Owned<'r>` may be owned for `'r` too ([`Owned::own_field`],
/// [`Owned::own_elem`]). An object's region alone does not bound what it
/// refers to ([`crate::rc`], "What keeps region values safe").
///
/// An `Owned` is not `Copy`, so one count cannot be given away twice:
///
/// ```compile_fail,E0382
/// use ryo_rt::abi::{Owned, Results};
///
/// fn twice<'r>(r: &mut Results<'_, 'r>, v: Owned<'r>) {
///     let _ = r.put(v);
///     let _ = r.put(v); // error: use of moved value
/// }
/// ```
///
/// Giving away two counts takes two:
///
/// ```
/// use ryo_rt::abi::{Owned, Results};
///
/// fn twice<'r>(r: &mut Results<'_, 'r>, v: Owned<'r>) {
///     let _ = r.put(v.clone());
///     let _ = r.put(v);
/// }
/// ```
#[repr(transparent)]
#[must_use = "an `Owned` is a count of its object: keep it, store it, return it or give \
              it to a result; dropping it gives the count back"]
pub struct Owned<'r> {
    ptr: NonNull<ObjHeader>,
    _region: PhantomData<&'r ObjHeader>,
}

impl<'r> Owned<'r> {
    /// Takes over one count of the object at `ptr`.
    ///
    /// # Safety
    ///
    /// `ptr` is a live, well-formed object (as [`Val::from_raw`] requires,
    /// while the count is held) of a region that outlives `'r`, or a frozen
    /// object; the caller gives up one count of it.
    #[inline]
    pub const unsafe fn from_raw(ptr: NonNull<ObjHeader>) -> Owned<'r> {
        Owned {
            ptr,
            _region: PhantomData,
        }
    }

    /// Takes over the count held by a reference word, or `None` for the
    /// null pointer.
    ///
    /// # Safety
    ///
    /// As [`Owned::from_raw`], for a word written by [`Word::from_ptr`] or
    /// [`Owned::into_word`].
    #[inline]
    pub unsafe fn from_word(word: Word) -> Option<Owned<'r>> {
        // SAFETY: the caller's obligation is that of `from_raw`.
        NonNull::new(word.as_ptr()).map(|p| unsafe { Owned::from_raw(p) })
    }

    /// Takes a new count of the object `v` refers to.
    ///
    /// # Safety
    ///
    /// `v`'s object lives in a region that outlives `'r`, or is frozen.
    pub(crate) unsafe fn retain(v: Val<'_>) -> Owned<'r> {
        v.header().retain();
        // SAFETY: the count just taken is the new `Owned`'s; the caller
        // vouches for the region.
        unsafe { Owned::from_raw(v.as_ptr()) }
    }

    /// The object, borrowed for as long as `self` is.
    #[inline]
    pub fn val(&self) -> Val<'_> {
        // SAFETY: the count `self` holds keeps the object live while it is
        // borrowed, and nothing changes it while a shared borrow exists.
        unsafe { Val::from_raw(self.ptr) }
    }

    /// Gives up the count with the pointer: whoever receives the pointer
    /// owns the count.
    #[inline]
    pub fn into_raw(self) -> NonNull<ObjHeader> {
        let ptr = self.ptr;
        core::mem::forget(self);
        ptr
    }

    /// Gives up the count as a reference word, as results and fields hold
    /// it.
    #[inline]
    pub fn into_word(self) -> Word {
        Word::from_ptr(self.into_raw().as_ptr())
    }

    /// Takes a count of the object held by field `index`; `None` if the
    /// field is a scalar, has no value, or does not exist.
    pub fn own_field(&self, index: usize) -> Option<Owned<'r>> {
        let v = self.val().field(index)?.as_obj()?;
        // SAFETY: nothing reached through a count of 'r lives shorter
        // than 'r (the invariant of `Val::from_raw`), and `v` is reached
        // through `self`, a count of 'r.
        Some(unsafe { Owned::retain(v) })
    }

    /// Takes a count of the object held by list element `i`; `None` if the
    /// element is a scalar, `null`, or does not exist.
    pub fn own_elem(&self, i: usize) -> Option<Owned<'r>> {
        let v = self.val().list_get(i)?.as_obj()?;
        // SAFETY: as in `own_field`.
        Some(unsafe { Owned::retain(v) })
    }
}

impl Clone for Owned<'_> {
    /// Takes another count.
    fn clone(&self) -> Self {
        self.val().header().retain();
        // SAFETY: the count just taken is the clone's.
        unsafe { Owned::from_raw(self.ptr) }
    }
}

impl Drop for Owned<'_> {
    /// Gives the count back (D-21).
    fn drop(&mut self) {
        // SAFETY: `self` holds one count of a live object (contract of
        // `from_raw`), given up here and never used again.
        unsafe { crate::rc::release_raw(self.ptr) }
    }
}

impl fmt::Debug for Owned<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Owned({:?})", self.val())
    }
}

/// The check these tests make is a `debug_assert!`, so they exist in debug
/// builds only.
#[cfg(all(test, debug_assertions))]
mod tests {
    use std::panic::{self, AssertUnwindSafe};

    use crate::abi::testing::TestArena;
    use crate::abi::{NativeCx, NewObj};
    use crate::desc::{DescBuilder, DescId};
    use crate::layout::BYTES_FLAG;

    /// Every accessor that reads a byte string's length from `aux` bits 0
    /// to 30 debug-asserts that [`BYTES_FLAG`] is clear, so the second form
    /// of string that T-RT-05 may mark with it is never read as the first.
    #[test]
    fn length_readers_refuse_the_bytes_flag() {
        let descs = DescBuilder::new().build().unwrap();
        let arena = TestArena::new();
        let mut host = arena.host(&descs);
        let mut cx = NativeCx::new(&mut host);
        let s = NewObj::byte_string(&mut cx, &descs[DescId::STR], b"abc").unwrap();
        let pw = NewObj::byte_string(&mut cx, &descs[DescId::SECRET], b"pw").unwrap();
        assert_eq!(s.val().str(), Some("abc"));
        assert_eq!(s.val().size(), Some(24));
        assert_eq!(pw.val().reveal(), Some("pw"));

        for o in [&s, &pw] {
            let h = o.val().header();
            h.aux.set(h.aux() | BYTES_FLAG);
        }
        let readers: [(&str, &dyn Fn() -> bool); 5] = [
            ("bytes", &|| s.val().bytes().is_some()),
            ("str", &|| s.val().str().is_some()),
            ("size", &|| s.val().size().is_some()),
            ("copy_bytes", &|| s.val().copy_bytes().is_some()),
            ("reveal", &|| pw.val().reveal().is_some()),
        ];
        for (name, read) in readers {
            let payload = panic::catch_unwind(AssertUnwindSafe(read))
                .expect_err(&format!("`{name}` read a byte string with BYTES_FLAG set"));
            let message = payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| payload.downcast_ref::<&str>().map(|m| (*m).to_owned()))
                .unwrap_or_default();
            assert!(message.contains("BYTES_FLAG"), "{name}: {message}");
        }
    }
}
