//! The codecs between plain Rust types and PostgreSQL's binary formats, one
//! for each PostgreSQL type of the storage table of §17.8(2). Owned by
//! T-PG-02 (Connections, TLS and the binary codecs).
//!
//! | Codec | PostgreSQL | Rust value |
//! |---|---|---|
//! | [`Bool`] | `boolean` | `bool` |
//! | [`Int8`] | `bigint` | `i64` (a duration: microseconds) |
//! | [`Numeric`] | `numeric` | `i128`, a count of 10⁻¹⁸ (§6.5) |
//! | [`Float8`] | `double precision` | `f64` |
//! | [`Text`] | `text` | `&str` |
//! | [`Bytea`] | `bytea` | `&[u8]` |
//! | [`Timestamptz`] | `timestamptz` | `i64`, microseconds from 1970 (§6.8) |
//! | [`Date`] | `date` | `i32`, days from 1970-01-01 (§6.8) |
//! | [`Uuid`] | `uuid` | `[u8; 16]` |
//! | [`Jsonb`] | `jsonb` | `&str`, the JSON text |
//!
//! Each has a one-dimensional array beside it ([`Array`], [`push_array`]).
//! `null` is not a codec's business: it is the `None` of [`push`],
//! [`read`] and the elements of an array, the same for every type.
//!
//! # Encoding
//!
//! [`push`] and [`push_array`] append one parameter. They check the value
//! first and then write it, so a refused value leaves the parameters as they
//! were: `Params` can only grow. A string with U+0000 is refused here, as
//! [`EncodeError::Nul`], before anything is sent (§17.8(7)). `jsonb` cannot
//! hold that character either, so its escape `\u0000` is refused the same
//! way.
//!
//! # Decoding
//!
//! A decoder takes any bytes and never panics; [`DecodeError`] tells what is
//! wrong apart. Two ways, for a program that knows the column types:
//!
//! - [`read`] checks the column's type for every value;
//! - [`check_column`] checks it once for the whole result, and
//!   [`Codec::decode`] then takes each value's bytes. This is for generated
//!   decoders: no value carries its type, and none is looked at twice.
//!
//! Nothing here allocates: values are numbers, or views of the result's
//! buffer.
//!
//! A `numeric` can have more places than a decimal. The error for it,
//! [`DecodeError::MorePlaces`], carries the nearest decimal, and the caller
//! chooses between the two.
//!
//! # Alternatives rejected
//!
//! - **The `ToSql` and `FromSql` of `postgres-types`**: a trait object and a
//!   boxed error for each value, a type looked up at run time, and a decimal
//!   type of another crate, of another range.
//! - **`numeric` through text**: twice the work, and what the text looks
//!   like depends on the scale.
//! - **One enum of values**: the caller knows the type of each column when
//!   it is compiled; an enum would make it ask again for each value.
//! - **One pass for encoding**, taking back what was written before an
//!   error: `Params` has no way back, by contract.
//! - **Accepting other types that look alike** (`integer` for `bigint`,
//!   `varchar` for `text`): the storage table has one PostgreSQL type for
//!   each Ryo type, and a silent widening would hide a table that does not
//!   follow it. [`Codec::decode`] by itself checks no type, for a caller that
//!   has decided otherwise (the formats of `text`, `varchar` and `name` are
//!   the same).
//! - **Decoding the elements of an array into a `Vec`**: the caller has its
//!   own memory to put them in.

mod array;
mod numeric;
mod scalar;

use std::fmt;

use crate::api::{Column, Params, Row, TypeOid};

pub use array::{Array, ArrayIter, push_array, read_array};
pub use numeric::Numeric;
pub use scalar::{Bool, Bytea, Date, Float8, Int8, Jsonb, Text, Timestamptz, Uuid};

/// The binary format of one PostgreSQL type.
pub trait Codec {
    /// The type.
    const OID: TypeOid;
    /// The type of its arrays.
    const ARRAY_OID: TypeOid;

    /// The value in Rust. What is longer than a machine word or two is a view
    /// of the bytes it was decoded from.
    type Value<'a>: Copy;

    /// Whether the type can hold `value`.
    fn check(value: Self::Value<'_>) -> Result<(), EncodeError>;

    /// Appends the binary form of `value`, one that [`Codec::check`] accepts.
    /// ([`push`] does both. The form of any other value is refused by the
    /// server, or is another value.)
    fn write(value: Self::Value<'_>, out: &mut Vec<u8>);

    /// The value whose binary form is `bytes`, all of them.
    fn decode(bytes: &[u8]) -> Result<Self::Value<'_>, DecodeError>;
}

/// Appends a parameter: `value`, or `NULL` for `None`. When the value is
/// refused, `params` is unchanged.
#[inline]
pub fn push<C: Codec>(params: &mut Params, value: Option<C::Value<'_>>) -> Result<(), EncodeError> {
    match value {
        Some(value) => {
            C::check(value)?;
            params.push_with(C::OID, |out| C::write(value, out));
        }
        None => {
            params.push_null(C::OID);
        }
    }
    Ok(())
}

/// Reads the value of column `index` of a row, `None` for `NULL`, after
/// checking the column's type.
///
/// # Panics
///
/// If the row has no column `index`, as [`Row::get`] does.
#[inline]
pub fn read<'a, C: Codec>(
    row: &Row<'a>,
    index: usize,
) -> Result<Option<C::Value<'a>>, DecodeError> {
    expect(C::OID, row.ty(index))?;
    row.get(index).map(C::decode).transpose()
}

/// Checks that column `index` of a result has the type of `C`: once, instead
/// of [`read`]'s check for each value. A column that does not exist is
/// [`DecodeError::NoColumn`].
pub fn check_column<C: Codec>(columns: &[Column], index: usize) -> Result<(), DecodeError> {
    let column = columns.get(index).ok_or(DecodeError::NoColumn { index })?;
    expect(C::OID, column.ty())
}

#[inline]
fn expect(expected: TypeOid, found: TypeOid) -> Result<(), DecodeError> {
    if found == expected {
        Ok(())
    } else {
        Err(DecodeError::WrongType { expected, found })
    }
}

/// Why a value was not encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncodeError {
    /// The text contains U+0000, or the JSON text its escape. PostgreSQL
    /// stores neither (§17.8(7)).
    Nul {
        /// The byte offset of the first one.
        offset: usize,
    },
    /// A time or date outside the range of §6.8.
    OutOfRange,
    /// More bytes, or more elements, than the protocol can count.
    TooLong,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EncodeError::Nul { offset } => write!(
                f,
                "the text contains U+0000 at byte {offset}, which the database cannot store"
            ),
            EncodeError::OutOfRange => {
                f.write_str("the time or date is outside the years 0001 to 9999")
            }
            EncodeError::TooLong => f.write_str("the value is too long for the database"),
        }
    }
}

impl std::error::Error for EncodeError {}

/// Why a value was not decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DecodeError {
    /// The column, or the elements of an array, have another type.
    WrongType {
        /// The type of the codec.
        expected: TypeOid,
        /// The type of the column.
        found: TypeOid,
    },
    /// The result has no such column.
    NoColumn {
        /// The index, from 0.
        index: usize,
    },
    /// The bytes are not a value of the type; for text also: not UTF-8.
    Malformed,
    /// A `numeric` that is NaN or infinite, or an infinite `timestamptz` or
    /// `date`: values that PostgreSQL has and §6.5 and §6.8 do not.
    NotFinite,
    /// A `numeric` too large or too small for a decimal (§6.5), or a time or
    /// date that is too early or too late (§6.8).
    OutOfRange,
    /// A `numeric` that is not zero past the 18th place.
    MorePlaces {
        /// The nearest decimal, for a caller that accepts the loss. Where
        /// two are equally near it is the one with an even last digit.
        rounded: i128,
    },
    /// An array of more than one dimension.
    Dimensions {
        /// The number of dimensions.
        found: u32,
    },
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::WrongType { expected, found } => write!(
                f,
                "the column has the type {found:?} where {expected:?} is expected"
            ),
            DecodeError::NoColumn { index } => write!(f, "the result has no column {index}"),
            DecodeError::Malformed => f.write_str("the bytes are not a value of the column's type"),
            DecodeError::NotFinite => f.write_str("the value is NaN or infinite"),
            DecodeError::OutOfRange => {
                f.write_str("the value is outside the range of a decimal, time or date")
            }
            DecodeError::MorePlaces { .. } => f.write_str("the number has more than 18 places"),
            DecodeError::Dimensions { found } => {
                write!(f, "an array of {found} dimensions where one is expected")
            }
        }
    }
}

impl std::error::Error for DecodeError {}

/// The bytes as an array of `N`, or [`DecodeError::Malformed`].
#[inline]
fn exactly<const N: usize>(bytes: &[u8]) -> Result<[u8; N], DecodeError> {
    bytes.try_into().map_err(|_| DecodeError::Malformed)
}
