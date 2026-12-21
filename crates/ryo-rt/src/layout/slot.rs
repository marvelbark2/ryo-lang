//! Words, storages and slots: the untagged units every value is made of.

use core::fmt;

use super::header::ObjHeader;
use super::scalar::ScalarKind;

/// One machine word of a slot: the unit of registers, frames, argument and
/// result arrays.
///
/// A word carries no tag; the static type says what it holds (§5, plan
/// ch. 4.5). It is a union so that a word written from an object pointer
/// keeps that pointer's provenance and can be read back as a pointer
/// ([`Word::as_ptr`]); a word written from bits reads back as a pointer
/// without provenance, which may be compared but never dereferenced.
///
/// Words are `!Send` and `!Sync`: they live in the frames of one task, and
/// a task never leaves its worker (plan ch. 4.5).
#[derive(Clone, Copy)]
#[repr(C)]
pub union Word {
    bits: u64,
    ptr: *mut ObjHeader,
}

const _: () = assert!(size_of::<Word>() == 8 && align_of::<Word>() == 8);

impl Word {
    /// The word whose bits are all zero: `false`, `0`, a null pointer, an
    /// absent presence word.
    pub const ZERO: Word = Word { bits: 0 };

    /// A word holding `bits`.
    #[inline]
    pub const fn from_bits(bits: u64) -> Word {
        Word { bits }
    }

    /// The word's bits. For a word written from a pointer this is the
    /// pointer's address, without its provenance.
    #[inline]
    pub const fn bits(self) -> u64 {
        // SAFETY: both fields are 8 initialised bytes, and every bit pattern
        // is a valid `u64`. Reading pointer bytes at an integer type strips
        // their provenance, which is defined behaviour.
        unsafe { self.bits }
    }

    /// A word holding an object pointer (or null), keeping its provenance.
    #[inline]
    pub const fn from_ptr(ptr: *mut ObjHeader) -> Word {
        Word { ptr }
    }

    /// The word read as an object pointer. Only a word written by
    /// [`Word::from_ptr`] yields a pointer that may be dereferenced.
    #[inline]
    pub const fn as_ptr(self) -> *mut ObjHeader {
        // SAFETY: both fields are 8 initialised bytes, and every bit pattern
        // is a valid raw pointer; reading one does not dereference it.
        unsafe { self.ptr }
    }

    /// A word holding a signed integer (`int`, `time`, `duration`, or a
    /// `date` sign-extended).
    #[inline]
    pub const fn from_i64(v: i64) -> Word {
        Word { bits: v as u64 }
    }

    /// The word read as a signed integer.
    #[inline]
    pub const fn as_i64(self) -> i64 {
        self.bits() as i64
    }

    /// A word holding the bits of a `float`.
    #[inline]
    pub const fn from_f64(v: f64) -> Word {
        Word { bits: v.to_bits() }
    }

    /// The word read as a `float`.
    #[inline]
    pub const fn as_f64(self) -> f64 {
        f64::from_bits(self.bits())
    }

    /// A word holding a `bool`: `0` or `1`.
    #[inline]
    pub const fn from_bool(v: bool) -> Word {
        Word { bits: v as u64 }
    }
}

impl Default for Word {
    fn default() -> Word {
        Word::ZERO
    }
}

impl PartialEq for Word {
    /// Compares bits; provenance is not part of a word's value.
    fn eq(&self, other: &Word) -> bool {
        self.bits() == other.bits()
    }
}

impl Eq for Word {}

impl core::hash::Hash for Word {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.bits().hash(state);
    }
}

impl fmt::Debug for Word {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Word({:#018x})", self.bits())
    }
}

/// How one non-null value is stored in memory: its width, alignment and
/// number of register words.
///
/// Memory is little-endian. A two-word value is stored as its low word at
/// the lower address and its high word eight bytes above, both 8-aligned,
/// so no field needs 16-byte alignment and an object needs only 8.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum Storage {
    /// One byte: a `bool` (`0` or `1`), or a plain enum of at most 256
    /// cases (the case's index in declaration order).
    U8,
    /// Two bytes: a plain enum of 257 to 65 536 cases.
    U16,
    /// Four bytes, signed: a `date` (days from 1970-01-01).
    I32,
    /// Eight bytes, signed: an `int`, a `time` or a `duration`.
    I64,
    /// Eight bytes: the bits of a `float`.
    F64,
    /// Sixteen bytes, signed: a `decimal` (§6.5).
    I128,
    /// Sixteen bytes, unsigned: a generated `id` (§17.4(2)).
    U128,
    /// Eight bytes: a pointer to a counted object, or null.
    Ptr,
}

impl Storage {
    /// Width in memory, in bytes.
    #[inline]
    pub const fn size(self) -> u32 {
        match self {
            Storage::U8 => 1,
            Storage::U16 => 2,
            Storage::I32 => 4,
            Storage::I64 | Storage::F64 | Storage::Ptr => 8,
            Storage::I128 | Storage::U128 => 16,
        }
    }

    /// Alignment in memory, in bytes (never more than 8).
    #[inline]
    pub const fn align(self) -> u32 {
        match self {
            Storage::U8 => 1,
            Storage::U16 => 2,
            Storage::I32 => 4,
            Storage::I64 | Storage::F64 | Storage::Ptr | Storage::I128 | Storage::U128 => 8,
        }
    }

    /// Words the value occupies in a register or an argument array: 1, or
    /// 2 for `I128` and `U128` (low word first).
    #[inline]
    pub const fn words(self) -> u32 {
        match self {
            Storage::I128 | Storage::U128 => 2,
            _ => 1,
        }
    }

    /// Whether the value is a pointer to a counted object.
    #[inline]
    pub const fn is_ref(self) -> bool {
        matches!(self, Storage::Ptr)
    }
}

/// The representation of a non-nullable type: a scalar of a known kind, or
/// a reference to a counted object (plan ch. 4.5).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Repr {
    /// A one-word or two-word scalar.
    Scalar(ScalarKind),
    /// A pointer to a counted object: `str`, `bytes`, `secret`, lists,
    /// maps, records, errors, enums with payloads, `json`, `html`,
    /// functions, queries, streams and the standard library's opaque types.
    Ref,
}

impl Repr {
    /// How a value of this representation is stored.
    #[inline]
    pub const fn storage(self) -> Storage {
        match self {
            Repr::Scalar(k) => k.storage(),
            Repr::Ref => Storage::Ptr,
        }
    }
}

/// The shape of one value where it is held: a representation, and whether
/// `null` is a possible value (`T?`, §5.2).
///
/// A slot is the unit of a register, of a parameter in an argument array,
/// of a field and of a list element:
///
/// | Slot | Words | Memory | `null` |
/// |---|---|---|---|
/// | one-word scalar | 1 | its storage | — |
/// | two-word scalar | 2 (low, high) | 16 bytes | — |
/// | reference | 1 | 8 bytes | — |
/// | nullable reference | 1 | 8 bytes | the null pointer |
/// | nullable one-word scalar | 2 (value, presence) | its storage | presence word `0`, or a clear bit beside it |
/// | nullable two-word scalar | 3 (low, high, presence) | 16 bytes | as above |
///
/// The presence word is `1` for a value and `0` for `null`. When it is `0`
/// the value words are `0`; in memory the bytes of a null or absent scalar
/// are `0` too, so equal values have equal bytes. Where the presence bit of
/// a scalar in memory lives is decided by the container: a bit in a
/// record's header or bitmap ([`super::BodyLayout`]), a bitmap in a list
/// ([`super::ListLayout`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Slot {
    /// The representation of the non-null values.
    pub repr: Repr,
    /// Whether `null` is a possible value.
    pub nullable: bool,
}

impl Slot {
    /// A slot of representation `repr`.
    #[inline]
    pub const fn new(repr: Repr, nullable: bool) -> Slot {
        Slot { repr, nullable }
    }

    /// A non-nullable scalar slot.
    #[inline]
    pub const fn scalar(kind: ScalarKind) -> Slot {
        Slot::new(Repr::Scalar(kind), false)
    }

    /// A non-nullable reference slot.
    pub const REF: Slot = Slot::new(Repr::Ref, false);

    /// A nullable reference slot.
    pub const NULLABLE_REF: Slot = Slot::new(Repr::Ref, true);

    /// How a non-null value of this slot is stored.
    #[inline]
    pub const fn storage(self) -> Storage {
        self.repr.storage()
    }

    /// Whether `null` is represented by a presence word or bit beside the
    /// value (a nullable scalar), rather than by a null pointer.
    #[inline]
    pub const fn has_presence(self) -> bool {
        self.nullable && !self.storage().is_ref()
    }

    /// Words the slot occupies in a register file or an argument array:
    /// the value's words, plus one presence word for a nullable scalar.
    #[inline]
    pub const fn words(self) -> u32 {
        self.storage().words() + self.has_presence() as u32
    }
}
