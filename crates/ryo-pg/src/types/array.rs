//! One-dimensional arrays of any codec's type.
//!
//! The binary format: the number of dimensions, a flag that a null may be
//! among the elements, the type of the elements, for each dimension its
//! length and its lower bound, and then for each element its length (-1 for
//! `NULL`) and its bytes.

use std::fmt;
use std::marker::PhantomData;

use super::{Codec, DecodeError, EncodeError, expect};
use crate::api::{Params, Row, TypeOid};

/// The most dimensions an array of the server can have.
const MAX_DIMENSIONS: i32 = 6;

/// Appends an array as one parameter; `None` elements are `NULL`. When an
/// element is refused, `params` is unchanged.
///
/// The elements are gone through three times (to check them, to count them
/// and see whether one is null, and to write them), hence the `Clone`.
/// Nothing is allocated but the room in `params`.
pub fn push_array<'v, C: Codec>(
    params: &mut Params,
    values: impl IntoIterator<Item = Option<C::Value<'v>>, IntoIter: Clone>,
) -> Result<(), EncodeError> {
    let values = values.into_iter();
    let (mut count, mut nulls) = (0_i32, false);
    for value in values.clone() {
        count = count.checked_add(1).ok_or(EncodeError::TooLong)?;
        match value {
            Some(value) => C::check(value)?,
            None => nulls = true,
        }
    }
    params.push_with(C::ARRAY_OID, |out| write::<C>(values, count, nulls, out));
    Ok(())
}

fn write<'v, C: Codec>(
    values: impl Iterator<Item = Option<C::Value<'v>>>,
    count: i32,
    nulls: bool,
    out: &mut Vec<u8>,
) {
    let word = |out: &mut Vec<u8>, word: i32| out.extend_from_slice(&word.to_be_bytes());
    // An array without elements has no dimension, as the server sends it.
    word(out, i32::from(count > 0));
    word(out, i32::from(nulls));
    out.extend_from_slice(&C::OID.0.to_be_bytes());
    if count == 0 {
        return;
    }
    word(out, count);
    word(out, 1);
    for value in values {
        match value {
            None => word(out, -1),
            Some(value) => {
                let start = out.len();
                word(out, 0);
                C::write(value, out);
                // `check` has bounded it.
                let len = (out.len() - start - 4) as i32;
                out[start..start + 4].copy_from_slice(&len.to_be_bytes());
            }
        }
    }
}

/// Reads the array in column `index` of a row, `None` for a `NULL` in place
/// of the array, after checking the column's type.
///
/// # Panics
///
/// If the row has no column `index`, as [`Row::get`] does.
pub fn read_array<'a, C: Codec>(
    row: &Row<'a>,
    index: usize,
) -> Result<Option<Array<'a, C>>, DecodeError> {
    expect(C::ARRAY_OID, row.ty(index))?;
    row.get(index).map(Array::decode).transpose()
}

/// An array as it arrived: a view, whose elements are decoded as they are
/// asked for.
///
/// Its lower bound is not kept: an array is a sequence, and starts with its
/// first element.
pub struct Array<'a, C> {
    /// The elements, each with its length: checked, so `count` of them are
    /// there and nothing else.
    elements: &'a [u8],
    count: usize,
    codec: PhantomData<fn() -> C>,
}

impl<'a, C: Codec> Array<'a, C> {
    /// Checks the array's form: its header, the element type, and every
    /// element's length. What it announces is compared with the bytes that
    /// are there, and nothing is allocated.
    pub fn decode(bytes: &'a [u8]) -> Result<Array<'a, C>, DecodeError> {
        let mut rest = bytes;
        let dimensions = word(&mut rest)?;
        let nulls = match word(&mut rest)? {
            0 => false,
            1 => true,
            _ => return Err(DecodeError::Malformed),
        };
        let element = TypeOid(word(&mut rest)? as u32);
        if !(0..=MAX_DIMENSIONS).contains(&dimensions) {
            return Err(DecodeError::Malformed);
        }
        expect(C::OID, element)?;
        let count = match dimensions {
            0 => 0,
            1 => {
                let count = usize::try_from(word(&mut rest)?);
                word(&mut rest)?;
                count.map_err(|_| DecodeError::Malformed)?
            }
            more => {
                return Err(DecodeError::Dimensions {
                    found: more.unsigned_abs(),
                });
            }
        };
        let elements = rest;
        // Each takes 4 bytes at least, so this ends with the bytes, whatever
        // the count says.
        for _ in 0..count {
            if take_element(&mut rest)?.is_none() && !nulls {
                return Err(DecodeError::Malformed);
            }
        }
        if !rest.is_empty() {
            return Err(DecodeError::Malformed);
        }
        Ok(Array {
            elements,
            count,
            codec: PhantomData,
        })
    }

    /// The number of elements, nulls included.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// The elements in order, `None` for a null.
    pub fn iter(&self) -> ArrayIter<'a, C> {
        ArrayIter {
            elements: self.elements,
            count: self.count,
            codec: PhantomData,
        }
    }
}

impl<C> Clone for Array<'_, C> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<C> Copy for Array<'_, C> {}

impl<'a, C: Codec> IntoIterator for Array<'a, C> {
    type Item = Result<Option<C::Value<'a>>, DecodeError>;
    type IntoIter = ArrayIter<'a, C>;

    fn into_iter(self) -> ArrayIter<'a, C> {
        self.iter()
    }
}

impl<C> fmt::Debug for Array<'_, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Array")
            .field("len", &self.count)
            .finish_non_exhaustive()
    }
}

/// The elements of an [`Array`], decoded one at a time.
pub struct ArrayIter<'a, C> {
    elements: &'a [u8],
    count: usize,
    codec: PhantomData<fn() -> C>,
}

impl<'a, C: Codec> Iterator for ArrayIter<'a, C> {
    type Item = Result<Option<C::Value<'a>>, DecodeError>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.count = self.count.checked_sub(1)?;
        Some(
            take_element(&mut self.elements).and_then(|element| element.map(C::decode).transpose()),
        )
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.count, Some(self.count))
    }
}

impl<C: Codec> ExactSizeIterator for ArrayIter<'_, C> {}

impl<C> Clone for ArrayIter<'_, C> {
    fn clone(&self) -> Self {
        ArrayIter { ..*self }
    }
}

impl<C> fmt::Debug for ArrayIter<'_, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArrayIter")
            .field("len", &self.count)
            .finish_non_exhaustive()
    }
}

#[inline]
fn word(rest: &mut &[u8]) -> Result<i32, DecodeError> {
    let (word, tail) = rest
        .split_first_chunk::<4>()
        .ok_or(DecodeError::Malformed)?;
    *rest = tail;
    Ok(i32::from_be_bytes(*word))
}

#[inline]
fn take_element<'a>(rest: &mut &'a [u8]) -> Result<Option<&'a [u8]>, DecodeError> {
    let len = word(rest)?;
    if len == -1 {
        return Ok(None);
    }
    let len = usize::try_from(len).map_err(|_| DecodeError::Malformed)?;
    let (element, tail) = rest.split_at_checked(len).ok_or(DecodeError::Malformed)?;
    *rest = tail;
    Ok(Some(element))
}
