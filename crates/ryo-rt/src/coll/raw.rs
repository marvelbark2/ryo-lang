//! What lists and maps share: the place that holds a collection, the check
//! of a value against a type settled once, and the bytes of one slot.

use core::marker::PhantomData;
use core::ptr::NonNull;

use crate::abi::{Item, NativeCx, Owned, Val, Value, WriteError};
use crate::desc::{DescTable, TyRef, TypeDesc};
use crate::layout::{
    COUNT_UNIQUE, Date, Decimal, Duration, ObjHeader, Repr, Scalar, ScalarKind, Slot, Storage,
    Time, Uuid, Word,
};
use crate::rc::copy::shallow_copy;
use crate::rc::{CopyError, Unique, UniqueMut};

use super::CollError;

/// The place that holds one count of a collection: a variable
/// (`&mut Owned`), or a field or an element of an object that is held once
/// ([`UniqueMut`]).
///
/// The object may have other counts. What changes it asks
/// [`Place::is_own`] first and puts a copy in its place if not, so that a
/// copy can be made with room for what is added.
pub(super) struct Place<'a, 'r> {
    /// Valid for reads and writes for `'a`, and holds a count.
    at: NonNull<NonNull<ObjHeader>>,
    /// Exclusive for `'a`, and invariant in `'r`.
    _place: PhantomData<&'a mut Owned<'r>>,
}

impl<'a, 'r> Place<'a, 'r> {
    #[inline]
    pub(super) fn of(v: &'a mut Owned<'r>) -> Place<'a, 'r> {
        Place {
            // `Owned` is a transparent `NonNull<ObjHeader>`.
            at: NonNull::from(v).cast(),
            _place: PhantomData,
        }
    }

    #[inline]
    pub(super) fn at(v: UniqueMut<'a, 'r>) -> Place<'a, 'r> {
        Place {
            // The place of a `UniqueMut` never holds null, so it can be
            // read as a `NonNull`.
            at: v.into_place().cast(),
            _place: PhantomData,
        }
    }

    /// The object.
    #[inline]
    pub(super) fn obj(&self) -> NonNull<ObjHeader> {
        // SAFETY: the place is valid for 'a (the field's invariant).
        unsafe { self.at.as_ptr().read() }
    }

    /// The object, borrowed for as long as `self` is.
    #[inline]
    pub(super) fn val(&self) -> Val<'_> {
        // SAFETY: the place's count keeps the object live, and it changes
        // only through `&mut self`.
        unsafe { Val::from_raw(self.obj()) }
    }

    /// Whether the place holds the object's only count.
    #[inline]
    pub(super) fn is_own(&self) -> bool {
        self.val().count() == COUNT_UNIQUE
    }

    /// Puts `new` in the place and returns what it held. The caller drops
    /// that last: a release can run a resource's `close`, which may panic.
    #[inline]
    pub(super) fn replace(&mut self, new: Owned<'r>) -> Owned<'r> {
        let old = self.obj();
        // SAFETY: the place is valid and exclusively ours for 'a; the count
        // `new` held is the place's now.
        unsafe { self.at.as_ptr().write(new.into_raw()) };
        // SAFETY: the count that the place held is handed over; its object
        // lives for 'r, as everything a place of 'r holds.
        unsafe { Owned::from_raw(old) }
    }

    /// The access of [`crate::rc`] to the object.
    ///
    /// # Safety
    ///
    /// The place holds the object's only count ([`Place::is_own`]).
    #[inline]
    pub(super) unsafe fn unique(&mut self) -> UniqueMut<'_, 'r> {
        // SAFETY: a place holds a non-null object pointer with a count, the
        // only one as stated, which is what a `Unique` is, and `Unique` is
        // a transparent `NonNull<ObjHeader>`. The place is ours while
        // `self` is borrowed.
        unsafe { &mut *self.at.as_ptr().cast::<Unique<'r>>() }.as_mut()
    }
}

/// The static type of a key, a value or an element, looked up once.
#[derive(Clone, Copy)]
pub(super) struct Settled<'r> {
    ty: TyRef,
    pub(super) slot: Slot,
    /// The descriptor of the object accepted last: most objects given to
    /// one collection have one.
    last: Option<&'r TypeDesc>,
}

impl<'r> Settled<'r> {
    pub(super) fn new(descs: &'r DescTable, ty: TyRef) -> Settled<'r> {
        let desc = &descs[ty.desc];
        Settled {
            ty,
            slot: desc.slot(ty.nullable),
            last: None,
        }
    }

    /// Whether `v` may be held where this type stands.
    #[inline]
    pub(super) fn check(&mut self, descs: &'r DescTable, v: Item<'_>) -> Result<(), WriteError> {
        match v {
            Item::Scalar(s) => match self.slot.repr {
                Repr::Scalar(kind) if s.is_of(kind) => Ok(()),
                _ => Err(WriteError::WrongKind),
            },
            Item::Null if self.slot.nullable => Ok(()),
            Item::Null => Err(WriteError::NotNullable),
            Item::Obj(o) => {
                if self.last.is_some_and(|d| core::ptr::eq(d, o.desc())) {
                    return Ok(());
                }
                self.accept(descs, o.desc())
            }
        }
    }

    /// [`Settled::check`] of a value about to be stored.
    #[inline]
    pub(super) fn check_value(
        &mut self,
        descs: &'r DescTable,
        v: &Value<'_>,
    ) -> Result<(), WriteError> {
        match v {
            Value::Void => Err(WriteError::NoValue),
            v => self.check(descs, as_item(v)),
        }
    }

    fn accept(&mut self, descs: &'r DescTable, desc: &TypeDesc) -> Result<(), WriteError> {
        if !matches!(self.slot.repr, Repr::Ref) {
            return Err(WriteError::WrongKind);
        }
        if !descs.accepts(self.ty.desc, desc) {
            return Err(WriteError::WrongType);
        }
        // `accepts` says that the descriptor belongs to `descs`.
        self.last = descs.get(desc.id());
        Ok(())
    }
}

/// The value, borrowed. `void` reads as null; no slot holds it.
#[inline]
pub(super) fn as_item<'v>(v: &'v Value<'_>) -> Item<'v> {
    match v {
        Value::Void | Value::Null => Item::Null,
        Value::Scalar(s) => Item::Scalar(*s),
        Value::Obj(o) => Item::Obj(o.val()),
    }
}

/// An item read from a value of `'r`, with a count of its own.
///
/// # Safety
///
/// The item was read through a count of `'r`: nothing reached through one
/// lives shorter than `'r`.
#[inline]
pub(super) unsafe fn own<'r>(item: Item<'_>) -> Value<'r> {
    match item {
        Item::Null => Value::Null,
        Item::Scalar(s) => Value::Scalar(s),
        // SAFETY: as stated.
        Item::Obj(o) => Value::Obj(unsafe { Owned::retain(o) }),
    }
}

/// The access to the object that the reference slot `slot` holds, after a
/// copy has taken its place if it is shared: for a path that goes on
/// through an element or a value (§7.4(2)). [`CollError::Null`] for null.
///
/// # Safety
///
/// `slot` is a reference slot of a well-formed object held once, which
/// lives for `'r`, and is the caller's alone for `'s`.
pub(super) unsafe fn slot_mut<'s, 'r: 's>(
    cx: &mut NativeCx<'_, 'r>,
    slot: *mut Option<NonNull<ObjHeader>>,
) -> Result<UniqueMut<'s, 'r>, CollError> {
    // SAFETY: as stated: the slot holds null or a live object.
    let held = unsafe { slot.read() }.ok_or(CollError::Null)?;
    // SAFETY: as above.
    let val = unsafe { Val::from_raw(held) };
    if val.count() != COUNT_UNIQUE {
        let copy = shallow_copy(cx, val, 0)?;
        // SAFETY: the slot holds the copy's one count from here on, and the
        // count it held is given back; that object has other holders.
        unsafe {
            slot.write(Some(copy));
            drop(Owned::from_raw(held));
        }
    }
    // SAFETY: the slot holds the only count of an object of 'r, which is
    // what a `Unique` is, and `Unique` is a transparent
    // `NonNull<ObjHeader>`; the slot is ours for 's.
    Ok(unsafe { &mut *slot.cast::<Unique<'r>>() }.as_mut())
}

/// Whether `desc` is a descriptor of `cx`'s table; as an entry of it, which
/// lives for `'r`.
pub(super) fn in_table<'r>(
    cx: &NativeCx<'_, 'r>,
    desc: &TypeDesc,
) -> Result<&'r TypeDesc, CollError> {
    let descs = cx.descs();
    match descs.get(desc.id()) {
        Some(d) if core::ptr::eq(d, desc) => Ok(d),
        _ => Err(CopyError::ForeignTable.into()),
    }
}

/// Writes `s` at `p`, as [`Slot`] stores it.
///
/// # Safety
///
/// `p` is valid for a write of `storage`'s size, aligned as it asks, and `s`
/// is a value of a kind stored so.
#[inline]
pub(super) unsafe fn write_scalar(p: *mut u8, storage: Storage, s: Scalar) {
    let wide = |[lo, hi]: [Word; 2]| {
        // SAFETY: a two-word scalar has 16 bytes, 8-aligned.
        unsafe { p.cast::<[u64; 2]>().write([lo.bits(), hi.bits()]) }
    };
    // SAFETY: each kind is written at the width and the alignment of its
    // storage, which are what the caller gives.
    unsafe {
        match s {
            Scalar::Int(v) => p.cast::<i64>().write(v),
            Scalar::Float(v) => p.cast::<u64>().write(v.to_bits()),
            Scalar::Bool(v) => p.write(u8::from(v)),
            Scalar::Time(v) => p.cast::<i64>().write(v.0),
            Scalar::Duration(v) => p.cast::<i64>().write(v.0),
            Scalar::Date(v) => p.cast::<i32>().write(v.0),
            Scalar::Enum(v) if matches!(storage, Storage::U8) => p.write(v as u8),
            Scalar::Enum(v) => p.cast::<u16>().write(v as u16),
            Scalar::Decimal(v) => wide(v.to_words()),
            Scalar::Uuid(v) => wide(v.to_words()),
        }
    }
}

/// Reads a value of `kind` from `p`.
///
/// # Safety
///
/// `p` holds a value that [`write_scalar`] wrote for `kind`, or zeros.
#[inline]
pub(super) unsafe fn read_scalar(p: *const u8, kind: ScalarKind) -> Scalar {
    let wide = || {
        // SAFETY: a two-word scalar has 16 bytes, 8-aligned.
        let [lo, hi] = unsafe { p.cast::<[u64; 2]>().read() };
        [Word::from_bits(lo), Word::from_bits(hi)]
    };
    // SAFETY: each kind is read at the width and the alignment it was
    // written with.
    unsafe {
        match kind {
            ScalarKind::Int => Scalar::Int(p.cast::<i64>().read()),
            ScalarKind::Float => Scalar::Float(f64::from_bits(p.cast::<u64>().read())),
            ScalarKind::Bool => Scalar::Bool(p.read() != 0),
            ScalarKind::Time => Scalar::Time(Time(p.cast::<i64>().read())),
            ScalarKind::Duration => Scalar::Duration(Duration(p.cast::<i64>().read())),
            ScalarKind::Date => Scalar::Date(Date(p.cast::<i32>().read())),
            ScalarKind::Enum { cases } if cases <= 256 => Scalar::Enum(u32::from(p.read())),
            ScalarKind::Enum { .. } => Scalar::Enum(u32::from(p.cast::<u16>().read())),
            ScalarKind::Decimal => {
                let [lo, hi] = wide();
                Scalar::Decimal(Decimal::from_words(lo, hi))
            }
            ScalarKind::Uuid => {
                let [lo, hi] = wide();
                Scalar::Uuid(Uuid::from_words(lo, hi))
            }
        }
    }
}

/// Copies `n` bits, from bit `from` of the bitmap `src` to bit `to` of the
/// bitmap `dst`, whose words are written whole: every other bit of a word
/// stays as it was.
///
/// The two may be one bitmap, if the bits move to lower places or do not
/// overlap.
///
/// # Safety
///
/// Both are bitmaps of 8-aligned words that hold the bits named; `dst` is
/// not read by anyone else.
pub(super) unsafe fn copy_bits(
    src: *const u64,
    mut from: usize,
    dst: *mut u64,
    mut to: usize,
    mut n: usize,
) {
    while n > 0 {
        // Up to the end of the word written.
        let k = (64 - to % 64).min(n);
        let mask = u64::MAX >> (64 - k);
        let shift = from % 64;
        // SAFETY: the words that hold bits `from..from + k`, the second only
        // where the bits reach into it, and the word that holds
        // `to..to + k`.
        unsafe {
            let mut w = src.add(from / 64).read() >> shift;
            if shift + k > 64 {
                w |= src.add(from / 64 + 1).read() << (64 - shift);
            }
            let d = dst.add(to / 64);
            let at = to % 64;
            d.write(d.read() & !(mask << at) | (w & mask) << at);
        }
        from += k;
        to += k;
        n -= k;
    }
}

/// Moves the bits `at..len` of a bitmap up one place, bit `at` keeping its
/// value.
///
/// # Safety
///
/// `bits` is a bitmap of 8-aligned words with room for bit `len`, that
/// nobody else reads.
pub(super) unsafe fn open_bit(bits: *mut u64, at: usize, len: usize) {
    let mut w = len / 64;
    let first = at / 64;
    // SAFETY: the words `first..=len / 64` lie in the bitmap.
    unsafe {
        while w > first {
            let carry = bits.add(w - 1).read() >> 63;
            let p = bits.add(w);
            p.write(p.read() << 1 | carry);
            w -= 1;
        }
        let p = bits.add(first);
        let v = p.read();
        let low = (1u64 << (at % 64)) - 1;
        let keep = v & (low << 1 | 1);
        p.write(keep | (v & !low) << 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bit(b: &[u64], i: usize) -> bool {
        b[i / 64] >> (i % 64) & 1 == 1
    }

    /// A pattern in which no two near places look alike.
    fn pattern(words: usize) -> Vec<u64> {
        (0..words as u64)
            .map(|i| (i + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15))
            .collect()
    }

    #[test]
    fn copied_bits_match_bit_by_bit() {
        let src = pattern(5);
        let other = pattern(9)[4..].to_vec();
        for from in [0, 1, 5, 63, 64, 65, 100, 127, 128] {
            for to in [0, 1, 7, 62, 63, 64, 99, 128] {
                for n in [0, 1, 2, 63, 64, 65, 100, 127, 128, 130] {
                    // Of these, every tenth or so.
                    if cfg!(miri) && (from + to + n) % 11 != 0 {
                        continue;
                    }
                    let mut dst = other.clone();
                    // SAFETY: both hold 320 bits, and no copy ends past 258.
                    unsafe { copy_bits(src.as_ptr(), from, dst.as_mut_ptr(), to, n) };
                    for i in 0..320 {
                        let want = if (to..to + n).contains(&i) {
                            bit(&src, from + i - to)
                        } else {
                            bit(&other, i)
                        };
                        assert_eq!(bit(&dst, i), want, "{from} {to} {n}: bit {i}");
                    }
                }
            }
        }
    }

    #[test]
    fn bits_move_down_within_one_bitmap() {
        let src = pattern(4);
        for at in [0, 1, 62, 63, 64, 65, 127, 128, 190] {
            for len in [at + 1, 191, 200, 255] {
                let mut b = src.clone();
                let p = b.as_mut_ptr();
                // SAFETY: 256 bits; those from `at + 1` move down one.
                unsafe { copy_bits(p, at + 1, p, at, len - at - 1) };
                for i in 0..len - 1 {
                    let want = bit(&src, if i < at { i } else { i + 1 });
                    assert_eq!(bit(&b, i), want, "{at} {len}: bit {i}");
                }
            }
        }
    }

    #[test]
    fn a_place_opens_in_a_bitmap() {
        let src = pattern(4);
        for at in [0, 1, 62, 63, 64, 65, 127, 128, 190] {
            for len in [at, at + 1, 191, 200, 254] {
                let mut b = src.clone();
                // SAFETY: 256 bits, and `len` is below that.
                unsafe { open_bit(b.as_mut_ptr(), at, len) };
                for i in 0..=len {
                    let want = bit(&src, if i <= at { i } else { i - 1 });
                    assert_eq!(bit(&b, i), want, "{at} {len}: bit {i}");
                }
            }
        }
    }

    #[test]
    fn scalars_are_written_as_the_layout_stores_them() {
        let cases = [
            (ScalarKind::Bool, Scalar::Bool(true)),
            (ScalarKind::Int, Scalar::Int(-5)),
            (ScalarKind::Float, Scalar::Float(-0.0)),
            (ScalarKind::Time, Scalar::Time(Time::MIN)),
            (ScalarKind::Date, Scalar::Date(Date(-1))),
            (ScalarKind::Duration, Scalar::Duration(Duration(i64::MIN))),
            (ScalarKind::Enum { cases: 256 }, Scalar::Enum(255)),
            (ScalarKind::Enum { cases: 257 }, Scalar::Enum(256)),
            (ScalarKind::Decimal, Scalar::Decimal(Decimal(-2))),
            (ScalarKind::Uuid, Scalar::Uuid(Uuid(u128::MAX - 7))),
        ];
        for (kind, v) in cases {
            let mut words = [0u64; 2];
            // SAFETY: 16 bytes, 8-aligned.
            unsafe { write_scalar(words.as_mut_ptr().cast(), kind.storage(), v) };
            let mut bytes = [0u8; 16];
            bytes[..8].copy_from_slice(&words[0].to_le_bytes());
            bytes[8..].copy_from_slice(&words[1].to_le_bytes());
            assert_eq!(bytes, v.to_mem(kind.storage()), "{kind:?}");
            // SAFETY: just written for `kind`.
            let back = unsafe { read_scalar(words.as_ptr().cast(), kind) };
            assert_eq!(back, v, "{kind:?}");
        }
    }
}
