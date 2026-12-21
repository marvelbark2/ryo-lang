//! Where the values of each type live: registers, argument words and
//! memory (plan ch. 4.5; T-RT-01 contract).
//!
//! # Slots
//!
//! Every type is known statically (§5), so no slot holds a tag. A slot is
//! one of these four shapes:
//!
//! | Shape | For | Words in a register or argument array |
//! |---|---|---|
//! | Scalar of one word | `bool`, `int`, `float`, `time`, `date`, `duration`, plain enums | 1: the value itself ([`Word`]) |
//! | Scalar of two words | `decimal` (§6.5), generated `id`s (§17.4(2)) | 2: the value itself, low word first |
//! | Reference | `str`, `bytes`, `secret`, lists, maps, records, rows, errors, enums with payloads, `json`, `html`, functions, queries, streams, opaque standard types | 1: the address of a counted object |
//! | `T?` | any of the above | references: the null address stands for `null`; scalars: one more word, a presence flag, which a record keeps as a bit in its header or body and a list as a bit of its bitmap |
//!
//! [`Slot`] gives a slot's words; [`Storage`] gives its width in memory.
//! In memory a scalar takes only its width: a `bool` one byte, a `date`
//! four, a plain enum one or two. Memory is little-endian, every object is
//! 8-aligned, and nothing needs more than 8-byte alignment: a two-word
//! value is two 8-aligned words.
//!
//! # Objects
//!
//! Every counted object starts with a 16-byte [`ObjHeader`]: a 32-bit
//! non-atomic count, a 32-bit kind-specific word (`aux`) and a pointer to
//! the object's own [`crate::desc::TypeDesc`]. What follows depends on the
//! descriptor's [`crate::desc::Body`]:
//!
//! - **Fields** ([`BodyLayout`]): records, rows, errors, enum cases, closure
//!   environments. Computed from the set of fields, never their written
//!   order, so equal structural types (§5.4(1)) have equal layouts.
//! - **Bytes** ([`bytes_size`]): `str`, `bytes`, `secret`.
//! - **List** ([`ListLayout`]): elements at their storage width, then a
//!   validity bitmap for nullable scalars.
//! - **Owner**: maps, `json`, `html`, queries, streams and opaque standard
//!   types, whose body the owning module defines behind the descriptor.
//!
//! # The types of §5.1
//!
//! | Rule | Type | Slot (words) | Memory | Object body |
//! |---|---|---|---|---|
//! | `R-5.1-T1-1` | `bool` | one word: 0 or 1 | 1 byte | — |
//! | `R-5.1-T1-2` | `int` | one word: i64 | 8 bytes | — |
//! | `R-5.1-T1-3` | `decimal` | two words: i128 count of 10⁻¹⁸, low then high | 16 bytes, 8-aligned | — |
//! | `R-5.1-T1-4` | `float` | one word: binary64 bits | 8 bytes | — |
//! | `R-5.1-T1-5` | `str` | reference | 8 bytes | bytes: `aux` = length, UTF-8 from offset 16 |
//! | `R-5.1-T1-6` | `bytes` | reference | 8 bytes | bytes, as `str` |
//! | `R-5.1-T1-7` | `time` | one word: i64 µs from the epoch, UTC | 8 bytes | — |
//! | `R-5.1-T1-8` | `date` | one word: days from 1970-01-01, sign-extended | 4 bytes, i32 | — |
//! | `R-5.1-T1-9` | `duration` | one word: i64 µs | 8 bytes | — |
//! | `R-5.1-T1-10` | `id<T>` | generated key: two words, the UUID's bytes as a big-endian u128; declared key: the key's slot | 16 bytes; or the key's | —; or the key's (a `str` key is a `str` object) |
//! | `R-5.1-T1-11` | `json` | reference | 8 bytes | owner (T-SL-04, T-CD-01) |
//! | `R-5.1-T1-12` | `html` | reference | 8 bytes | owner (T-WR-04) |
//! | `R-5.1-T1-13` | `secret` | reference | 8 bytes | bytes, as `str`; read only through [`crate::abi::Val::reveal`], which the `reveal` native (T-SL-04) uses; the `secret` module is T-TL-06's |
//! | `R-5.1-T1-14` | `[T]` | reference | 8 bytes | list: `aux` = length, capacity, elements at `T`'s width, bitmap if `T` is a nullable scalar |
//! | `R-5.1-T1-15` | `map<K, V>` | reference | 8 bytes | owner (T-RT-07): `aux` = entries; keys and values at their widths, iterated in key order (§5.3(2)) |
//! | `R-5.1-T1-16` | `stream<T>` | reference | 8 bytes | owner (T-ST-01) |
//! | `R-5.1-T1-17` | `query<T>` | reference | 8 bytes | owner (the data runtime) |
//! | `R-5.1-T1-18` | `void` | no words; a function result only | — | — |
//!
//! And the other types of §5:
//!
//! | Type | Slot | Object body |
//! |---|---|---|
//! | `T?` | as `T`; a null pointer, or a presence word or bit | — |
//! | Record type, row, error | reference | fields; an error's `status`, `name` and default `message` are in its descriptor (§5.7) |
//! | The standard type `Error` | reference | none of its own: the object of a declared error type (§5.7(4)) |
//! | Plain enum | one word: the case's index | — (1 byte up to 256 cases, else 2) |
//! | Enum with payloads | reference | fields of the case; the header names the case's descriptor; a case without a payload is one frozen object |
//! | Function type | reference | closure: `aux` = function index, captured values as fields |
//! | `never` | no words: nothing is ever held | — |
//! | Refinements | as the base type (§5.5(3)) | — |
//! | Standard opaque types (`Path`, `Regex`, `Socket`, …) | reference | owner |
//!
//! Plan ch. 4.5 sizes list and map elements by their slot. This contract
//! takes that to mean the element's storage width ([`Storage::size`]), the
//! same width a record field of that type has: a `[bool]` spends one byte
//! per element, not eight. Registers always hold whole words.
//!
//! [`walkthrough`] draws, byte by byte, the three values the T-RT-01 entry
//! asks its review to walk through: a `[decimal?]`, a record holding
//! another record, and a closure that captures the two. A test builds them
//! and checks every byte drawn.

#![warn(missing_docs)]
#![warn(clippy::undocumented_unsafe_blocks)]

mod body;
mod header;
mod list;
mod scalar;
mod slot;
pub mod walkthrough;

pub use body::{AUX_BITS, BitLoc, BodyLayout, FieldLayout, FieldSpec, LayoutError, MAX_FIELDS};
pub use header::{
    AUX_OFFSET, COUNT_FROZEN, COUNT_MAX, COUNT_OFFSET, COUNT_UNIQUE, DESC_OFFSET, HEADER_SIZE,
    OBJECT_ALIGN, ObjHeader,
};
pub use list::{
    BYTES_DATA_OFFSET, BYTES_FLAG, BYTES_LEN_MASK, LIST_CAP_OFFSET, LIST_ELEMS_OFFSET,
    LIST_RESERVED_OFFSET, ListLayout, MAX_LEN, bytes_size,
};
pub use scalar::{Date, Decimal, Duration, MAX_ENUM_CASES, Scalar, ScalarKind, Time, Uuid};
pub use slot::{Repr, Slot, Storage, Word};
