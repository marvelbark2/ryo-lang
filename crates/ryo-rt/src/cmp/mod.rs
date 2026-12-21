//! Equality, order and hashing by descriptor (§6.3; T-RT-03).
//!
//! Generic routines that read two values through their type descriptors
//! ([`crate::desc::TypeDesc`]) and apply the rule of §6.3 the descriptor
//! names ([`crate::desc::Compare`]). Every consumer that compares, sorts
//! or hashes values at run time goes through here: the `==`, `!=`, `<`,
//! `<=`, `>` and `>=` of the interpreter and the native tier, sorting, and
//! the keys of maps (T-RT-07).
//!
//! # What a value is here
//!
//! A value is an [`Item`]: `null`, a decoded [`Scalar`], or an object
//! ([`crate::abi::Val`]). No static type is passed in. A scalar carries its
//! kind, an object names its own descriptor in its header, and `null` is
//! `null` whatever the type, so two items say everything a comparison
//! needs. Values held as slot words (registers, argument arrays) become
//! items through [`slot_item`].
//!
//! - [`eq`]: the equality of §6.3(2), for every data type.
//! - [`cmp`]: the order of §6.3(2) and §6.3(3), for the ordered types,
//!   with `null` first (the place sorting and map keys give it).
//! - [`hash`]: a hash that agrees with [`eq`] (§6.3(4)), fed into any
//!   [`Hasher`]. Which hasher is the caller's choice (see below).
//!
//! Each returns a [`CmpError`] where the checker should have stopped the
//! program: operands of two types (§6.3(1)), a value that is not data
//! (§6.1: functions and handles have no `==`), an order asked of a type
//! that has none (§6.3(3)), or a body whose owning module is not
//! available. Callers raise it as the fault `internal` (`From<CmpError>
//! for Fault`); no program that type-checks meets one, except through the
//! open question listed under "Error values" below.
//!
//! # The rules, type by type
//!
//! | Type | Equality | Order |
//! |---|---|---|
//! | `bool`, `int`, `time`, `date`, `duration`, plain enum, `decimal`, generated `id` | the value; in memory, the stored bytes | numeric, signed except `bool`, enums and ids |
//! | `float` | [`float_eq`] (§6.6(2)) | [`float_cmp`] (§6.6(2)) |
//! | `str`, `bytes` | the same bytes | bytewise, a proper prefix first; on `str` this is the order by scalar value, which UTF-8 preserves |
//! | `secret` | the bytes, through `subtle::ConstantTimeEq` | none |
//! | `[T]` | lengths, then the elements pairwise | the elements pairwise, a shorter list first on a tie; only for an ordered element type |
//! | `map<K, V>` | length, then entry by entry in ascending key order | none |
//! | record, row, error, case | one type (see "Error values"), the same presence bits, then field by field | none |
//! | `json`, `html`, other opaque data | through the owning module ([`Bodies`]) | none |
//! | function, closure, query, stream, handle | [`CmpError::NotData`] | [`CmpError::NotData`] |
//!
//! Two objects that are one object are equal without being read: equality
//! is reflexive (§6.3(2)), for floats holding NaN too.
//!
//! ## Records of one type, several descriptors
//!
//! Record types are structural, so two objects of one record type may name
//! two descriptors (fields declared in another order, a projection). Their
//! layouts are equal, because layouts are canonical (T-RT-01): the
//! routines check that the two layouts are equal (once per pair of
//! objects, only when the descriptors differ) and then compare the two
//! bodies offset by offset. Hashing walks a body in its canonical
//! placement, never in a descriptor's declaration order, so every
//! descriptor of a type hashes a value alike.
//!
//! ## Error values
//!
//! A value of the standard type `Error` is an object of any declared error
//! type. §6.3 leaves open how two of them compare (issue SFI-16).
//! The binding interim reading, implemented here: two error objects are
//! equal only if they name one descriptor (one declared error type), and
//! then field by field, as records are. Two error types that
//! share a name are not equal. The hash agrees: an error hashes its type
//! class, then its fields. Two values of an enum with payloads compare the
//! same way by case: another case is unequal, not a type error.
//!
//! The descriptor table derives "data" for an error type from its fields
//! (§6.1(1)), while the static type `Error` is data. An error type with a
//! field that is not data would make `==` on `Error` meet a value without
//! equality; such a pair is [`CmpError::NotData`] when it is read. Whether
//! an error type may declare such a field at all is a question for the
//! specification (§5.7, §6.1), not settled here.
//!
//! # Bodies this crate does not define
//!
//! A map, a `json`, an `html` and an opaque standard type have bodies their
//! owning modules define ([`crate::desc::Body::Owner`]). The routines reach
//! them through a [`Bodies`]: for a map, its entries in ascending key order
//! (§5.3(2)), from which this module compares and hashes maps itself, by
//! the same rules as everything else; for the others, the owning module's
//! own equality and hash. [`NoBodies`] answers none of them;
//! [`testing::TestBodies`] stands in for maps in tests until T-RT-07 lands.
//! The number of entries of a map is its header's `aux` (T-RT-01).
//!
//! # Hashing
//!
//! [`hash`] feeds a value into the caller's [`Hasher`]. Equal values feed
//! equal sequences of writes; that is the whole of §6.3(4). Which hasher
//! to use is the caller's choice: programs cannot see hash values
//! (§6.3(4)), and a map whose keys come from requests needs a hasher
//! keyed per process against collision flooding (T-RT-07's choice, for
//! example the standard library's `RandomState`). Tests use a fixed one.
//!
//! - A `float` hashes [`float_hash_bits`]: every NaN alike, `-0` as `+0`.
//! - A `secret` hashes the same constant whatever its content: hashing its
//!   text would leave a fingerprint of it in every hash table it passes
//!   through, against §6.9. A constant agrees with equality.
//! - A map hashes its length, then its entries in key order, so equal maps
//!   hash alike (0.1 hashed every map to one constant).
//!
//! # Cost
//!
//! Allocation-free for values nested at most eight deep: a value's
//! composite parts are walked with an explicit stack whose first eight
//! frames are inline. Deeper values put the rest of the stack on the heap,
//! one frame per level of nesting, never one per element, so a value
//! nested a million deep is compared without a stack overflow. Scalar
//! fields and elements are compared in place, by their stored width,
//! without decoding. A record without reference fields is compared word
//! by word, first without a branch per word: equal bytes are equal values,
//! so two equal records of eight scalar fields cost their presence bits and
//! eight pairs of words. If some word differs, a second pass decides: a
//! differing word is an unequal value unless it holds a `float` field
//! (which fills its word alone), whose two NaNs or two zeros are equal.
//! `benches/cmp_record8.rs` measures both cases.
//!
//! The fast paths rely on the contract's zero rule (T-RT-01): the bytes of
//! a `null` or absent scalar, of padding, and of a list's elements beyond
//! its length are zero, so equal values have equal bytes; and equal bytes
//! are equal values, since equal float bits are equal floats.
//!
//! # Alternatives rejected
//!
//! - **Recursion on the native stack**: the natural code, but a value
//!   nested deeply enough (a long linked list of records) overflows the
//!   stack, which aborts the worker instead of raising a fault. An explicit
//!   stack with inline frames costs nothing for shallow values.
//! - **Comparison plans precomputed per table** (byte ranges to compare
//!   wholesale, whether a body holds a float): with them unequal bytes of a
//!   float-free body would answer "unequal" at once, but they are a second
//!   structure beside the descriptors to build and keep in step, and the
//!   frozen descriptors carry no such flag. Reading the layouts directly
//!   keeps equal records within the bench line; compiled specialisations
//!   can come later from a native tier.
//! - **Function pointers per descriptor**: descriptors are data that
//!   generic routines interpret (the crate's design note).
//! - **Comparing whole bodies with one `memcmp` as the answer**: wrong for
//!   floats (NaN, `-0`) and for references, which compare by content. Equal
//!   bytes are only a shortcut to "equal", for bodies without references.
//! - **Matching the fields of two descriptors by name**: canonical layouts
//!   make the offsets of one type's fields equal, so a check that the two
//!   layouts are equal replaces a lookup per field.
//! - **`bool` results that panic on misuse**: a panic in the dispatch loop
//!   is the wrong tool for a checker defect. Errors are values, raised as
//!   the fault `internal`.
//! - **Hashing float bits, or maps to a constant, as 0.1 did**: the first
//!   breaks §6.3(4) for NaN and `-0`, the second makes every map collide.
//! - **One hasher fixed by this module**: either predictable (flooding) or
//!   random (no reproducible tests). The caller passes one.
//! - **A static type argument**: items carry what is needed; passing the
//!   type would duplicate it and let the two disagree.

#![warn(missing_docs)]
#![warn(clippy::undocumented_unsafe_blocks)]

mod mem;
pub mod testing;
mod walk;

use core::cmp::Ordering;
use core::fmt;
use core::hash::Hasher;

use crate::abi::{Fault, FaultKind, Item, Val};
use crate::desc::{DescId, TypeDesc};
use crate::layout::{Repr, Scalar, Word};

/// Why two values could not be compared or one could not be hashed. Each
/// is a defect the checker or the image builder should have prevented;
/// callers raise it as the fault `internal`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum CmpError {
    /// A value of a type that is not data: a function, a closure, a query,
    /// a stream or another handle (§6.1). `desc` is its descriptor.
    NotData {
        /// The value's descriptor.
        desc: DescId,
    },
    /// An order asked of a type that has none (§6.3(3)).
    NotOrdered {
        /// The descriptor of the unordered type.
        desc: DescId,
    },
    /// Two operands of different types (§6.3(1)): scalars of two kinds, a
    /// scalar and an object, or objects of two types.
    Mismatch,
    /// A body defined by its owning module that the [`Bodies`] given does
    /// not read: a map, `json`, `html` or an opaque standard type.
    NoBody {
        /// The descriptor of the object.
        desc: DescId,
    },
    /// Words or an object that are not a value of their type: a slot of the
    /// wrong number of words, a presence word other than `0` or `1`, a
    /// scalar outside its kind, `null` in a slot that is not nullable, or a
    /// header that names a descriptor no object may name.
    Malformed {
        /// The descriptor involved.
        desc: DescId,
    },
}

impl fmt::Display for CmpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CmpError::NotData { desc } => {
                write!(f, "a value of type {desc} has no equality (§6.1)")
            }
            CmpError::NotOrdered { desc } => write!(f, "type {desc} has no order (§6.3)"),
            CmpError::Mismatch => f.write_str("operands of two different types (§6.3)"),
            CmpError::NoBody { desc } => write!(
                f,
                "no reader for the body of a value of type {desc}, which its owning module defines"
            ),
            CmpError::Malformed { desc } => {
                write!(f, "words or an object that are not a value of type {desc}")
            }
        }
    }
}

impl std::error::Error for CmpError {}

impl From<CmpError> for Fault {
    /// The fault `internal`: a comparison the checker should have refused.
    fn from(e: CmpError) -> Fault {
        Fault::new(FaultKind::Internal, e.to_string())
    }
}

/// Reads the bodies that their owning modules define
/// ([`crate::desc::Body::Owner`]), for the routines of this module.
///
/// Maps are compared and hashed here, from their entries; `json`, `html`
/// and the opaque standard data types are compared and hashed by their
/// owners. A method that does not handle a value answers `None` (or
/// `false`), which the routines report as [`CmpError::NoBody`].
pub trait Bodies {
    /// Entry `i` of the map `map` in ascending key order (§5.3(2)): its key
    /// and its value. `None` if `map` is not a map this reader knows or `i`
    /// is not below its number of entries (its header's `aux`).
    ///
    /// Map equality and hashing walk the entries by rank, so the order must
    /// be the order of [`cmp`] on the keys, each key once.
    fn map_entry<'v>(&'v self, map: Val<'v>, i: usize) -> Option<(Item<'v>, Item<'v>)>;

    /// The equality of §6.3 of two objects of one data type whose body the
    /// owning module defines, other than a map: `json` (§6.3, row `json`),
    /// `html` (serialised forms), an opaque type (`Password` in constant
    /// time). `None` if this reader does not handle their type.
    fn eq_owned<'v>(&'v self, a: Val<'v>, b: Val<'v>) -> Option<bool>;

    /// Feeds a hash of `a` that agrees with [`Bodies::eq_owned`] into `h`.
    /// `false` if this reader does not handle its type.
    fn hash_owned(&self, a: Val<'_>, h: &mut dyn Hasher) -> bool;
}

/// A [`Bodies`] that reads none: comparing a map, `json`, `html` or opaque
/// value through it is [`CmpError::NoBody`]. Enough for every other type.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct NoBodies;

impl Bodies for NoBodies {
    fn map_entry<'v>(&'v self, _: Val<'v>, _: usize) -> Option<(Item<'v>, Item<'v>)> {
        None
    }

    fn eq_owned<'v>(&'v self, _: Val<'v>, _: Val<'v>) -> Option<bool> {
        None
    }

    fn hash_owned(&self, _: Val<'_>, _: &mut dyn Hasher) -> bool {
        false
    }
}

/// Whether `a` equals `b` by §6.3(2). Both are values of one data type.
///
/// O(size of the smaller value); allocation-free for values nested at most
/// eight deep (see the module's "Cost").
#[inline]
pub fn eq<'v, B: Bodies + ?Sized>(
    bodies: &'v B,
    a: Item<'v>,
    b: Item<'v>,
) -> Result<bool, CmpError> {
    walk::compare(bodies, walk::Mode::Eq, a, b).map(|o| o == Ordering::Equal)
}

/// The order of `a` and `b` by §6.3(2): both values of one ordered type,
/// `null` first (§6.3(3), the place sorting and map keys give it). Agrees
/// with [`eq`]: `Equal` exactly when the two are equal.
#[inline]
pub fn cmp<'v, B: Bodies + ?Sized>(
    bodies: &'v B,
    a: Item<'v>,
    b: Item<'v>,
) -> Result<Ordering, CmpError> {
    walk::compare(bodies, walk::Mode::Ord, a, b)
}

/// Feeds `a` into `h` so that equal values (by [`eq`]) feed equal writes
/// (§6.3(4)). On an error, part of `a` may have been fed.
#[inline]
pub fn hash<'v, B: Bodies + ?Sized, H: Hasher>(
    bodies: &'v B,
    a: Item<'v>,
    h: &mut H,
) -> Result<(), CmpError> {
    walk::hash(bodies, a, h)
}

/// §6.3 equality of two `float`s (§6.6(2)): IEEE 754 `==`, under which
/// the two zeros are already equal, except that every NaN, whatever its
/// sign and payload, is equal to every other.
///
/// ```
/// use ryo_rt::cmp::float_eq;
///
/// assert!(float_eq(f64::NAN, -f64::NAN));
/// assert!(float_eq(-0.0, 0.0));
/// assert!(!float_eq(1.0, f64::NAN));
/// ```
#[inline]
pub fn float_eq(a: f64, b: f64) -> bool {
    a == b || (a.is_nan() && b.is_nan())
}

/// §6.3 order of two `float`s (§6.6(2)): IEEE 754 comparison where it is
/// defined; every NaN is one value, placed above `+∞`. Agrees with
/// [`float_eq`].
///
/// ```
/// use core::cmp::Ordering;
/// use ryo_rt::cmp::float_cmp;
///
/// assert_eq!(float_cmp(f64::INFINITY, f64::NAN), Ordering::Less);
/// assert_eq!(float_cmp(-0.0, 0.0), Ordering::Equal);
/// assert_eq!(float_cmp(f64::NAN, -f64::NAN), Ordering::Equal);
/// ```
#[inline]
pub fn float_cmp(a: f64, b: f64) -> Ordering {
    match a.partial_cmp(&b) {
        Some(o) => o,
        // At least one is NaN: NaN after everything else, and equal to NaN.
        None => a.is_nan().cmp(&b.is_nan()),
    }
}

/// The bits a `float` is hashed by: one pattern for every NaN, `0` for
/// both zeros, the value's own bits otherwise. Equal floats ([`float_eq`])
/// have equal hash bits.
#[inline]
pub fn float_hash_bits(a: f64) -> u64 {
    if a.is_nan() {
        CANONICAL_NAN
    } else if a == 0.0 {
        0
    } else {
        a.to_bits()
    }
}

/// The quiet NaN every NaN hashes as.
const CANONICAL_NAN: u64 = 0x7ff8_0000_0000_0000;

/// The order of two scalars of one kind (§6.3(2)); every scalar type is
/// ordered. [`CmpError::Mismatch`] for two kinds. (`int`, `time` and
/// `duration` are three kinds even though they are stored alike.)
#[inline]
pub fn scalar_cmp(a: Scalar, b: Scalar) -> Result<Ordering, CmpError> {
    Ok(match (a, b) {
        (Scalar::Bool(x), Scalar::Bool(y)) => x.cmp(&y),
        (Scalar::Int(x), Scalar::Int(y)) => x.cmp(&y),
        (Scalar::Float(x), Scalar::Float(y)) => float_cmp(x, y),
        (Scalar::Time(x), Scalar::Time(y)) => x.cmp(&y),
        (Scalar::Date(x), Scalar::Date(y)) => x.cmp(&y),
        (Scalar::Duration(x), Scalar::Duration(y)) => x.cmp(&y),
        (Scalar::Enum(x), Scalar::Enum(y)) => x.cmp(&y),
        (Scalar::Decimal(x), Scalar::Decimal(y)) => x.cmp(&y),
        (Scalar::Uuid(x), Scalar::Uuid(y)) => x.cmp(&y),
        _ => return Err(CmpError::Mismatch),
    })
}

/// Whether two scalars of one kind are equal (§6.3(2)).
#[inline]
pub fn scalar_eq(a: Scalar, b: Scalar) -> Result<bool, CmpError> {
    scalar_cmp(a, b).map(|o| o == Ordering::Equal)
}

/// Feeds a scalar into `h`, agreeing with [`scalar_eq`].
#[inline]
pub fn hash_scalar<H: Hasher + ?Sized>(s: Scalar, h: &mut H) {
    match s {
        Scalar::Bool(v) => h.write_u8(u8::from(v)),
        Scalar::Int(v) => h.write_i64(v),
        Scalar::Float(v) => h.write_u64(float_hash_bits(v)),
        Scalar::Time(v) => h.write_i64(v.0),
        Scalar::Date(v) => h.write_i32(v.0),
        Scalar::Duration(v) => h.write_i64(v.0),
        Scalar::Enum(v) => h.write_u32(v),
        Scalar::Decimal(v) => h.write_i128(v.0),
        Scalar::Uuid(v) => h.write_u128(v.0),
    }
}

/// The form in which a map stores the key `s` (§6.3(6)): a `float` zero as
/// `+0`; every other scalar, NaN included, unchanged. Equal keys stay
/// equal, so a map that stores keys in this form keeps one entry per key.
///
/// ```
/// use ryo_rt::cmp::stored_key;
/// use ryo_rt::layout::Scalar;
///
/// let Scalar::Float(k) = stored_key(Scalar::Float(-0.0)) else { unreachable!() };
/// assert!(k.is_sign_positive() && k == 0.0);
/// ```
#[inline]
pub fn stored_key(s: Scalar) -> Scalar {
    match s {
        // `-0.0 == 0.0`, so both zeros become `+0`.
        Scalar::Float(v) => Scalar::Float(if v == 0.0 { 0.0 } else { v }),
        other => other,
    }
}

/// The value held in the slot words `words` of a value of type `desc`,
/// nullable if `nullable` (T-RT-01's slot convention: one or two value
/// words, then a presence word for a nullable scalar; the null pointer for
/// `null` of a reference).
///
/// [`CmpError::Malformed`] if `words` is shorter than the slot, a presence
/// word is neither `0` nor `1`, a scalar is not of its kind, or a
/// reference slot that is not nullable holds the null pointer.
///
/// # Safety
///
/// A reference word is the null pointer or was written by
/// [`Word::from_ptr`] from an object that obeys the contract of
/// [`Val::from_raw`] for all of `'r`.
pub unsafe fn slot_item<'r>(
    desc: &TypeDesc,
    nullable: bool,
    words: &[Word],
) -> Result<Item<'r>, CmpError> {
    let malformed = CmpError::Malformed { desc: desc.id() };
    let slot = desc.slot(nullable);
    if words.len() < slot.words() as usize {
        return Err(malformed);
    }
    match desc.repr() {
        // SAFETY: the caller's obligation is that of `Val::from_word`.
        Repr::Ref => match unsafe { Val::from_word(words[0]) } {
            Some(v) => Ok(Item::Obj(v)),
            None if nullable => Ok(Item::Null),
            None => Err(malformed),
        },
        Repr::Scalar(kind) => {
            if slot.has_presence() {
                match words[kind.storage().words() as usize].bits() {
                    0 => return Ok(Item::Null),
                    1 => {}
                    _ => return Err(malformed),
                }
            }
            Scalar::read_words(kind, words)
                .map(Item::Scalar)
                .ok_or(malformed)
        }
    }
}
