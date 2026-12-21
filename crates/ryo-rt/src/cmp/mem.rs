//! Reading scalars, references and presence bits in place, by the layouts
//! of the T-RT-01 contract, without decoding them into [`Scalar`]s.
//!
//! Every function here takes a [`Val`] and a byte offset that the value's
//! own descriptor gives (a field of its body, an element of its list), so
//! each read stays inside the object [`Val::from_raw`] vouches for.
//!
//! [`Scalar`]: crate::layout::Scalar

use core::cmp::Ordering;
use core::hash::Hasher;
use core::ptr::NonNull;

use super::{float_cmp, float_eq, float_hash_bits};
use crate::abi::{Item, Val};
use crate::layout::{
    BitLoc, BodyLayout, HEADER_SIZE, LIST_ELEMS_OFFSET, ListLayout, ObjHeader, Repr, ScalarKind,
    Storage,
};

/// Reads the `T` at byte `offset` of `v`'s object.
///
/// # Safety
///
/// `offset .. offset + size_of::<T>()` lies inside `v`'s object, is aligned
/// for `T` and holds an initialised `T`.
#[inline(always)]
unsafe fn read<T: Copy>(v: Val<'_>, offset: usize) -> T {
    // SAFETY: `Val::from_raw` gives `v`'s pointer provenance over the whole
    // object, which the caller says contains the bytes read; the object is
    // not changed while `v` lives.
    unsafe {
        v.as_ptr()
            .as_ptr()
            .cast::<u8>()
            .add(offset)
            .cast::<T>()
            .read()
    }
}

/// Reads a 16-byte scalar as its two little-endian words, low first. Two
/// `u64` reads, because a `u128` needs 16-byte alignment and memory gives 8.
///
/// # Safety
///
/// As [`read`], for 16 bytes at an 8-aligned offset.
#[inline(always)]
unsafe fn read_wide(v: Val<'_>, offset: usize) -> u128 {
    // SAFETY: the caller's obligation, for each half.
    let (lo, hi) = unsafe { (read::<u64>(v, offset), read::<u64>(v, offset + 8)) };
    u128::from(lo) | (u128::from(hi) << 64)
}

/// The reference stored at byte `offset` of `v`'s object: `None` for the
/// null pointer.
///
/// # Safety
///
/// `offset` is the offset of a reference slot of `v`'s layout (a field, or
/// an element below the list's length).
#[inline(always)]
pub(super) unsafe fn ref_at<'v>(v: Val<'v>, offset: usize) -> Option<Val<'v>> {
    // SAFETY: a reference slot is an 8-aligned pointer inside the object
    // (the caller's obligation), written with its provenance.
    let p = unsafe { read::<*mut ObjHeader>(v, offset) };
    // SAFETY: a reference held by a live, unchanged object is live for as
    // long as that object, which owns a count of it, and its descriptor
    // belongs to the same table; it obeys `Val::from_raw` for 'v.
    NonNull::new(p).map(|p| unsafe { Val::from_raw(p) })
}

/// Whether two references read from two objects are one value without
/// reading them: both `null`, or one object.
#[inline(always)]
pub(super) fn same(a: Option<Val<'_>>, b: Option<Val<'_>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.ptr_eq(b),
        _ => false,
    }
}

/// The item a reference read by [`ref_at`] stands for.
#[inline(always)]
pub(super) fn item(v: Option<Val<'_>>) -> Item<'_> {
    match v {
        Some(v) => Item::Obj(v),
        None => Item::Null,
    }
}

/// Whether the scalars of kind `kind` at `oa` in `a` and `ob` in `b` are
/// equal (§6.3(2)). Every kind but `float` is equal exactly when its
/// stored bytes are.
///
/// # Safety
///
/// Each offset is that of a scalar of kind `kind` in its object's layout.
#[inline(always)]
pub(super) unsafe fn eq(kind: ScalarKind, a: Val<'_>, oa: usize, b: Val<'_>, ob: usize) -> bool {
    // SAFETY: the caller's obligation: each read is a scalar of this
    // kind's storage, inside its object and aligned for it.
    unsafe {
        match kind.storage() {
            Storage::U8 => read::<u8>(a, oa) == read::<u8>(b, ob),
            Storage::U16 => read::<u16>(a, oa) == read::<u16>(b, ob),
            Storage::I32 => read::<u32>(a, oa) == read::<u32>(b, ob),
            Storage::I64 => read::<u64>(a, oa) == read::<u64>(b, ob),
            Storage::F64 => float_eq(read::<f64>(a, oa), read::<f64>(b, ob)),
            Storage::I128 | Storage::U128 => read_wide(a, oa) == read_wide(b, ob),
            Storage::Ptr => unreachable!("a scalar kind is never stored as a pointer"),
        }
    }
}

/// The order of the scalars of kind `kind` at `oa` in `a` and `ob` in `b`
/// (§6.3(2)): signed for `int`, `time`, `duration`, `date` and `decimal`;
/// unsigned for `bool`, plain enums (by case index) and generated ids (by
/// their bytes in order); [`float_cmp`] for `float`.
///
/// # Safety
///
/// As [`eq`].
#[inline(always)]
pub(super) unsafe fn order(
    kind: ScalarKind,
    a: Val<'_>,
    oa: usize,
    b: Val<'_>,
    ob: usize,
) -> Ordering {
    // SAFETY: as in `eq`.
    unsafe {
        match kind.storage() {
            Storage::U8 => read::<u8>(a, oa).cmp(&read::<u8>(b, ob)),
            Storage::U16 => read::<u16>(a, oa).cmp(&read::<u16>(b, ob)),
            Storage::I32 => read::<i32>(a, oa).cmp(&read::<i32>(b, ob)),
            Storage::I64 => read::<i64>(a, oa).cmp(&read::<i64>(b, ob)),
            Storage::F64 => float_cmp(read::<f64>(a, oa), read::<f64>(b, ob)),
            Storage::I128 => (read_wide(a, oa) as i128).cmp(&(read_wide(b, ob) as i128)),
            Storage::U128 => read_wide(a, oa).cmp(&read_wide(b, ob)),
            Storage::Ptr => unreachable!("a scalar kind is never stored as a pointer"),
        }
    }
}

/// Feeds the scalar of kind `kind` at `offset` of `v` into `h`, agreeing
/// with [`eq`].
///
/// # Safety
///
/// `offset` is that of a scalar of kind `kind` in `v`'s layout.
#[inline(always)]
pub(super) unsafe fn hash<H: Hasher + ?Sized>(
    kind: ScalarKind,
    v: Val<'_>,
    offset: usize,
    h: &mut H,
) {
    // SAFETY: as in `eq`.
    unsafe {
        match kind.storage() {
            Storage::U8 => h.write_u8(read::<u8>(v, offset)),
            Storage::U16 => h.write_u16(read::<u16>(v, offset)),
            Storage::I32 => h.write_u32(read::<u32>(v, offset)),
            Storage::I64 => h.write_u64(read::<u64>(v, offset)),
            Storage::F64 => h.write_u64(float_hash_bits(read::<f64>(v, offset))),
            Storage::I128 | Storage::U128 => h.write_u128(read_wide(v, offset)),
            Storage::Ptr => unreachable!("a scalar kind is never stored as a pointer"),
        }
    }
}

/// The presence bits of a body that are not in its header's `aux`: its
/// bitmap word `w` (T-RT-01: little-endian `u64`s right after the header).
///
/// # Safety
///
/// `v`'s object has body `layout` and `w < layout.bitmap_words()`.
#[inline(always)]
pub(super) unsafe fn body_bitmap(v: Val<'_>, w: u32) -> u64 {
    // SAFETY: the bitmap words are 8-aligned `u64`s inside the object, at
    // the offsets `BitLoc::Word` gives.
    unsafe { read::<u64>(v, HEADER_SIZE + 8 * w as usize) }
}

/// Whether two objects of body `layout` have different presence bits:
/// their headers' `aux` words (a record's `aux` holds only presence bits)
/// or their bitmap words.
///
/// # Safety
///
/// Both objects have body `layout`.
#[inline(always)]
pub(super) unsafe fn presence_differs(a: Val<'_>, b: Val<'_>, layout: &BodyLayout) -> bool {
    if a.aux() != b.aux() {
        return true;
    }
    // SAFETY: each `w` is below the layout's bitmap words, in both objects.
    (0..layout.bitmap_words()).any(|w| unsafe { body_bitmap(a, w) != body_bitmap(b, w) })
}

/// Whether the bytes of the scalar of kind `kind` at `offset` of `v` are
/// zero.
///
/// # Safety
///
/// `offset` is that of a scalar of kind `kind` in `v`'s layout.
unsafe fn is_zero(kind: ScalarKind, v: Val<'_>, offset: usize) -> bool {
    // SAFETY: the scalar's bytes lie inside the object, initialised.
    (0..kind.storage().size() as usize).all(|i| unsafe { read::<u8>(v, offset + i) } == 0)
}

/// Asserts, in debug builds, that every scalar field of `v` without a value
/// has zero bytes: the rule of T-RT-01 ([`crate::layout::FieldLayout`]) that
/// equality and hashing rest on. Whatever writes a body keeps it; a writer
/// that does not makes equal values compare unequal, and is found here, in
/// time linear in the fields.
///
/// # Safety
///
/// `v`'s object has body `layout`.
#[inline(always)]
pub(super) unsafe fn debug_check_fields(v: Val<'_>, layout: &BodyLayout) {
    if !cfg!(debug_assertions) {
        return;
    }
    for f in layout.fields() {
        let (Some(bit), Repr::Scalar(kind)) = (f.value_bit, f.slot.repr) else {
            continue;
        };
        let has_value = match bit {
            BitLoc::Aux { bit } => v.aux() >> bit & 1 == 1,
            BitLoc::Word { offset, bit } => {
                // SAFETY: a bitmap word of the object's body.
                let word = unsafe { read::<u64>(v, offset as usize) };
                word >> bit & 1 == 1
            }
        };
        // SAFETY: field `f` of the body is a scalar of kind `kind`.
        let zero = unsafe { is_zero(kind, v, f.offset as usize) };
        assert!(has_value || zero, "{NOT_ZERO}");
    }
}

/// [`debug_check_fields`] for the `null` elements of a list.
///
/// # Safety
///
/// `v` is a list of scalars of kind `kind`, of layout `layout` and capacity
/// `cap`, with at least `n` elements.
#[inline(always)]
pub(super) unsafe fn debug_check_elems(
    kind: ScalarKind,
    v: Val<'_>,
    layout: &ListLayout,
    cap: usize,
    n: usize,
) {
    if !cfg!(debug_assertions) || !layout.has_bitmap() {
        return;
    }
    for i in 0..n {
        // SAFETY: `i` is below the length of a list of nullable scalars.
        let has_value = unsafe { list_present(v, layout, cap, i) };
        // SAFETY: element `i` is a scalar of kind `kind`.
        let zero = unsafe { is_zero(kind, v, layout.elem_offset(i)) };
        assert!(has_value || zero, "{NOT_ZERO}");
    }
}

const NOT_ZERO: &str =
    "a scalar without a value whose bytes are not zero: whatever wrote it broke the layout";

/// Equality of two objects of body `layout`, which has no reference fields:
/// their presence bits, then their bodies word by word, bitmap words
/// included. Equal words are equal values: `null` and absent scalars are
/// zero, padding is zero (objects are zeroed when made), and equal bits are
/// equal scalars, a NaN's included (§6.3(2)). Unequal words are unequal
/// values, unless they are two NaNs or two zeros of a `float` field.
///
/// So a word that differs is first read as two `float`s. Unless those are
/// equal, which few pairs of unequal words are, the answer is "unequal"
/// whatever the word holds; only otherwise is the field looked up
/// ([`flat_body_eq_from`]).
///
/// # Safety
///
/// Both objects have body `layout`, which has no reference fields.
#[inline(always)]
pub(super) unsafe fn flat_body_eq(a: Val<'_>, b: Val<'_>, layout: &BodyLayout) -> bool {
    debug_assert!(layout.refs().is_empty());
    // SAFETY: the caller's obligation.
    unsafe {
        debug_check_fields(a, layout);
        debug_check_fields(b, layout);
    }
    if a.aux() != b.aux() {
        return false;
    }
    let size = layout.size() as usize;
    let mut offset = HEADER_SIZE;
    while offset < size {
        // SAFETY: a body's size is a multiple of 8 (OBJECT_ALIGN) and starts
        // at the 8-aligned end of the header, so this word lies inside both
        // objects, 8-aligned; it holds presence bits, scalars or padding,
        // all initialised (zeroed when the object was made).
        let (x, y) = unsafe { (read::<u64>(a, offset), read::<u64>(b, offset)) };
        if x != y {
            return float_eq(f64::from_bits(x), f64::from_bits(y))
                // SAFETY: the caller's obligation; `offset` is a word of
                // both bodies.
                && unsafe { flat_body_eq_from(a, b, layout, offset) };
        }
        offset += 8;
    }
    true
}

/// The rest of [`flat_body_eq`], from the word at `offset` on, once a word
/// has differed whose two values are equal as `float`s: whether every word
/// that differs is a `float` field with equal values. (Fields are placed
/// without padding at their alignment, so a `float` fills its word alone.)
///
/// The field that begins at a word is found from the word's own index.
/// Fields are placed by ascending offset and the 8-aligned ones come first,
/// each one or two words wide, so before the narrow fields the field at
/// word `w` has place `w - wide`, where `wide` counts the two-word fields
/// before it. That count only grows from word to word, which makes the pass
/// linear in the body however many of its words differ.
///
/// # Safety
///
/// As [`flat_body_eq`]; `offset` is a multiple of 8, from the end of the
/// header to `layout.size()`.
#[inline(never)]
unsafe fn flat_body_eq_from(
    a: Val<'_>,
    b: Val<'_>,
    layout: &BodyLayout,
    mut offset: usize,
) -> bool {
    let size = layout.size() as usize;
    let first = HEADER_SIZE + 8 * layout.bitmap_words() as usize;
    let (fields, placement) = (layout.fields(), layout.placement());
    // At most the number of two-word fields that begin before `offset`.
    let mut wide = 0;
    while offset < size {
        // SAFETY: as in `flat_body_eq`.
        let (x, y) = unsafe { (read::<u64>(a, offset), read::<u64>(b, offset)) };
        if x != y {
            if !float_eq(f64::from_bits(x), f64::from_bits(y)) {
                return false;
            }
            let Some(at) = offset.checked_sub(first) else {
                // A word of presence bits.
                return false;
            };
            // The last field that begins at or before this word, or, among
            // the narrow fields, one before it: no `float` either way unless
            // it begins here. The first field begins at `first`, so the
            // search ends at place 0 at the latest.
            let field = loop {
                match placement.get(at / 8 - wide).map(|&i| &fields[i as usize]) {
                    Some(f) if f.offset as usize <= offset => break f,
                    _ => wide += 1,
                }
            };
            if field.offset as usize != offset || field.slot.repr != Repr::Scalar(ScalarKind::Float)
            {
                return false;
            }
        }
        offset += 8;
    }
    true
}

/// Whether two bodies place the same fields at the same offsets, with the
/// same slots and presence bits: what two descriptors of one record type
/// share, whatever order each declares its fields in. (`BodyLayout`'s own
/// `==` also compares the declared order.) O(fields).
pub(super) fn same_placement(a: &BodyLayout, b: &BodyLayout) -> bool {
    let (fa, fb) = (a.fields(), b.fields());
    a.size() == b.size()
        && a.bit_count() == b.bit_count()
        && a.aux_bits() == b.aux_bits()
        && a.bitmap_words() == b.bitmap_words()
        && a.refs() == b.refs()
        && a.placement().len() == b.placement().len()
        && a.placement()
            .iter()
            .zip(b.placement())
            .all(|(&i, &j)| fa[i as usize] == fb[j as usize])
}

/// The `n · size` stored bytes of a list's first `n` elements.
///
/// # Safety
///
/// `v` is a list of scalar elements of layout `layout` with at least `n`
/// elements.
#[inline(always)]
pub(super) unsafe fn elem_bytes<'v>(v: Val<'v>, layout: &ListLayout, n: usize) -> &'v [u8] {
    // SAFETY: a list holds `capacity ≥ length ≥ n` initialised elements of
    // `elem_size` bytes from `LIST_ELEMS_OFFSET`, unchanged while `v` lives;
    // the pointer has provenance over the whole object.
    unsafe {
        core::slice::from_raw_parts(
            v.as_ptr().as_ptr().cast::<u8>().add(LIST_ELEMS_OFFSET),
            n * layout.elem_size(),
        )
    }
}

/// Word `w` of a list's validity bitmap, with the bits at and beyond `n`
/// cleared.
///
/// # Safety
///
/// `v` is a list of nullable scalar elements of layout `layout` and
/// capacity `cap`, and `w < n.div_ceil(64)` for an `n` not above its
/// length.
#[inline(always)]
pub(super) unsafe fn list_bitmap(
    v: Val<'_>,
    layout: &ListLayout,
    cap: usize,
    n: usize,
    w: usize,
) -> u64 {
    // SAFETY: the bitmap of a list of capacity `cap` holds `⌈cap ÷ 64⌉`
    // 8-aligned words from `bitmap_offset(cap)`, and `w` is below that.
    let word = unsafe { read::<u64>(v, layout.bitmap_offset(cap) + 8 * w) };
    let used = n - 64 * w;
    if used >= 64 {
        word
    } else {
        word & ((1u64 << used) - 1)
    }
}

/// Whether element `i` of a list of nullable scalars is present.
///
/// # Safety
///
/// As [`list_bitmap`], for `i` below the list's length.
#[inline(always)]
pub(super) unsafe fn list_present(v: Val<'_>, layout: &ListLayout, cap: usize, i: usize) -> bool {
    let (offset, bit) = layout.bit_of(cap, i);
    // SAFETY: the bitmap word holding element `i`'s bit lies inside the
    // list.
    let word = unsafe { read::<u64>(v, offset) };
    word >> bit & 1 == 1
}
