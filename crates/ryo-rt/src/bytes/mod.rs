//! `bytes` (§6.9(1), §7.6(6), §26.6; task T-RT-05): length, `+`, indexing
//! and ranges, and the conversions to and from text.
//!
//! The functions work on `&[u8]`. A range and [`text`] borrow from their
//! argument; [`value`] makes the runtime values. The encoding of a `str` as
//! `bytes` is [`crate::text::to_bytes`]. The cryptographic functions of
//! §26.6 and `secret` are elsewhere (T-SL-04).
//!
//! # Faults and errors
//!
//! An index or a range out of bounds is the fault `index` (§7.6(4), (6)):
//! nothing is clamped and a negative index does not count from the end. A
//! result past [`MAX_LEN`] bytes is refused before its memory is taken, as
//! in [`crate::text`]. [`BytesFault`] has both.
//!
//! Reading text that a caller sent is different: [`text`], [`from_hex`] and
//! [`from_base64`] return a [`DecodeError`], from which the binding makes
//! the `Invalid` they throw.
//!
//! # Encodings
//!
//! | Written by | Form |
//! |---|---|
//! | [`hex`](hex()) | Two lower-case digits for each byte |
//! | [`base64`](base64()) | RFC 4648 §4: `+` and `/`, with `=` padding, as §24.3 writes `bytes` in JSON |
//! | [`base64`](base64()), `url_safe` | RFC 4648 §5: `-` and `_`, with the padding too, which RFC 4648 §3.2 asks for where nothing else is said |
//!
//! [`from_hex`] reads digits of either case. [`from_base64`] reads what
//! `base64()` writes and nothing else: the standard alphabet, complete
//! padding, no white space, and no bits set that belong to no byte, so
//! that each value has one text.
//!
//! # Alternatives rejected
//!
//! - **A `bytes` that shares the buffer of another**, as the 0.1 `RyoBytes`
//!   did for ranges: the counted object holds its bytes inline (T-RT-01).
//!   A second form waits for the contract that lets an object release a
//!   buffer it refers to.
//! - **Negative indexes from the end and clamped ranges**, as in 0.1:
//!   §7.6(4) makes both a fault.
//! - **A lenient base 64 reader** (either alphabet, optional padding, line
//!   breaks): a reader that accepts less can be widened later.

#![warn(missing_docs)]

pub mod value;

use std::borrow::Cow;
use std::fmt;

use ::base64::Engine as _;
use ::base64::engine::general_purpose::{STANDARD, URL_SAFE};

use crate::abi::{Fault, FaultKind};
use crate::layout::MAX_LEN;

/// A fault of an operation on `bytes`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum BytesFault {
    /// `index`: no byte has this index.
    Index {
        /// The index asked for.
        index: i64,
        /// The number of bytes.
        len: usize,
    },
    /// `index`: a range that is not within the bytes, or ends before it
    /// starts.
    Range {
        /// Where the range starts.
        from: i64,
        /// Its last index, as written after `..` or `..<`.
        to: i64,
        /// The number of bytes.
        len: usize,
    },
    /// `overflow`: a result longer than [`MAX_LEN`] bytes. §9.3 names no
    /// fault for it; [`crate::text::TextFault::TooLong`] is the same.
    TooLong,
}

impl BytesFault {
    /// The fault's kind, which gives its `name` (§9.3).
    pub const fn kind(self) -> FaultKind {
        match self {
            BytesFault::Index { .. } | BytesFault::Range { .. } => FaultKind::Index,
            BytesFault::TooLong => FaultKind::Overflow,
        }
    }

    /// The [`Fault`] a native reports, with the numbers in its message.
    pub fn fault(self) -> Fault {
        Fault::new(self.kind(), self.message())
    }

    fn message(self) -> Cow<'static, str> {
        match self {
            BytesFault::Index { index, len } => {
                format!("index {index} is out of range for {len} bytes").into()
            }
            BytesFault::Range { from, to, len } => {
                format!("the range from {from} to {to} is out of range for {len} bytes").into()
            }
            BytesFault::TooLong => "the result is longer than 2147483647 bytes".into(),
        }
    }
}

impl From<BytesFault> for Fault {
    fn from(f: BytesFault) -> Fault {
        f.fault()
    }
}

impl fmt::Display for BytesFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind().name(), self.message())
    }
}

impl std::error::Error for BytesFault {}

/// Why bytes are not text, or a text is not an encoding of bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum DecodeError {
    /// Not UTF-8, from this byte on.
    Utf8 {
        /// The index of the first byte that is not.
        at: usize,
    },
    /// A character that is not a hexadecimal digit.
    HexDigit {
        /// Its position in the text.
        at: usize,
    },
    /// An odd number of hexadecimal digits.
    HexLength,
    /// A character that is not of the base 64 alphabet, or stands where it
    /// cannot.
    Base64 {
        /// Its position in the text.
        at: usize,
    },
    /// Base 64 text that is cut short, or whose padding is not complete.
    Base64Length,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::Utf8 { at } => write!(f, "not UTF-8 text at byte {at}"),
            DecodeError::HexDigit { at } => {
                write!(f, "not a hexadecimal digit at position {at}")
            }
            DecodeError::HexLength => f.write_str("an odd number of hexadecimal digits"),
            DecodeError::Base64 { at } => write!(f, "not base 64 at position {at}"),
            DecodeError::Base64Length => {
                f.write_str("base 64 text that is cut short or not padded")
            }
        }
    }
}

impl std::error::Error for DecodeError {}

/// `b.len()`: how many bytes there are.
pub fn len(b: &[u8]) -> i64 {
    b.len() as i64
}

/// `b[i]`: the byte with index `i`, from 0 to 255.
pub fn get(b: &[u8], i: i64) -> Result<i64, BytesFault> {
    usize::try_from(i)
        .ok()
        .and_then(|i| b.get(i))
        .map(|&b| i64::from(b))
        .ok_or(BytesFault::Index {
            index: i,
            len: b.len(),
        })
}

/// `b[from..to]`: the bytes from index `from` to index `to`, both included.
/// `b[n..n - 1]` is empty.
pub fn range(b: &[u8], from: i64, to: i64) -> Result<&[u8], BytesFault> {
    to.checked_add(1)
        .and_then(|end| part(b, from, end))
        .ok_or(BytesFault::Range {
            from,
            to,
            len: b.len(),
        })
}

/// `b[from..<to]`: the bytes from index `from` up to, and without, index
/// `to`.
pub fn range_before(b: &[u8], from: i64, to: i64) -> Result<&[u8], BytesFault> {
    part(b, from, to).ok_or(BytesFault::Range {
        from,
        to,
        len: b.len(),
    })
}

fn part(b: &[u8], from: i64, end: i64) -> Option<&[u8]> {
    b.get(usize::try_from(from).ok()?..usize::try_from(end).ok()?)
}

/// `a + b`.
pub fn concat<'b>(a: &'b [u8], b: &'b [u8]) -> Result<Cow<'b, [u8]>, BytesFault> {
    if a.is_empty() {
        return Ok(Cow::Borrowed(b));
    }
    if b.is_empty() {
        return Ok(Cow::Borrowed(a));
    }
    fits(a.len().checked_add(b.len()))?;
    Ok(Cow::Owned([a, b].concat()))
}

/// Refuses a size past the limit, or past `usize`.
fn fits(size: Option<usize>) -> Result<(), BytesFault> {
    match size {
        Some(size) if size <= MAX_LEN as usize => Ok(()),
        _ => Err(BytesFault::TooLong),
    }
}

/// `b.text()`: the bytes as text, if they are UTF-8.
pub fn text(b: &[u8]) -> Result<&str, DecodeError> {
    std::str::from_utf8(b).map_err(|e| DecodeError::Utf8 {
        at: e.valid_up_to(),
    })
}

/// `b.hex()`.
pub fn hex(b: &[u8]) -> Result<String, BytesFault> {
    fits(b.len().checked_mul(2))?;
    Ok(::hex::encode(b))
}

/// `b.base64(url_safe)`.
pub fn base64(b: &[u8], url_safe: bool) -> Result<String, BytesFault> {
    fits(::base64::encoded_len(b.len(), true))?;
    let engine = if url_safe { &URL_SAFE } else { &STANDARD };
    Ok(engine.encode(b))
}

/// `from_hex(s)`.
pub fn from_hex(s: &str) -> Result<Vec<u8>, DecodeError> {
    // A character that is no digit is reported before an odd length. All
    // before it are ASCII, so its byte is its position.
    if let Some(at) = s.bytes().position(|b| !b.is_ascii_hexdigit()) {
        return Err(DecodeError::HexDigit { at });
    }
    ::hex::decode(s).map_err(|_| DecodeError::HexLength)
}

/// `from_base64(s)`.
pub fn from_base64(s: &str) -> Result<Vec<u8>, DecodeError> {
    use ::base64::DecodeError as E;
    STANDARD.decode(s).map_err(|e| {
        // The decoder looks at the last byte before the others, but the
        // first character that is not base 64 is the one to report. All
        // before it are ASCII, so its byte is its position.
        let known = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=');
        if let Some(at) = s.bytes().position(|b| !known(b)) {
            return DecodeError::Base64 { at };
        }
        match e {
            E::InvalidByte(at, _) | E::InvalidLastSymbol(at, _) => DecodeError::Base64 { at },
            E::InvalidLength(_) | E::InvalidPadding => DecodeError::Base64Length,
        }
    })
}
