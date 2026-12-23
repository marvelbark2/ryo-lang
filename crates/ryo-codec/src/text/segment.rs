//! One segment of a request's path (§12.2(4)): from what stands between two
//! `/` to the text that is matched, or that fills a parameter.
//!
//! Whoever splits the path calls [`decode`] for each segment. Which segments
//! mean something else than themselves, such as `.`, `..` and the empty one
//! that a slash at the end leaves (§12.2(5)), is decided there: they are given
//! back as they are, also where they were written with escapes.
//!
//! *Interim:* of the control characters, a tab, a line feed, and a carriage
//! return before a line feed are let through, as in the source text of a
//! program, and an escape without two digits is refused like bytes that are
//! not UTF-8.
//!
//! # Alternatives rejected
//!
//! - **Decoding the whole path and splitting it then**: `%2F` would separate.
//! - **Refusing a separator before the characters are looked at**: the two
//!   have different answers, and a segment with both is not well formed in
//!   the first place.

use std::borrow::Cow;
use std::fmt;

use super::percent::{self, Plus};

/// Why a segment is answered without a route.
///
/// Exhaustive: each case is another answer.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SegmentError {
    /// It is not well formed, or holds a control character: the answer is
    /// `BadRequest`.
    BadRequest,
    /// It holds a separator: the answer is `NotFound`.
    NotFound,
}

impl fmt::Display for SegmentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SegmentError::BadRequest => "a segment of the path is not well formed",
            SegmentError::NotFound => "a segment of the path holds a separator",
        })
    }
}

impl std::error::Error for SegmentError {}

/// Decodes one segment. Text without escapes is borrowed.
pub fn decode(raw: &str) -> Result<Cow<'_, str>, SegmentError> {
    let text = percent::decode(raw, Plus::Itself).map_err(|_| SegmentError::BadRequest)?;
    let bytes = text.as_bytes();
    let mut separated = false;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'\t' | b'\n' => {}
            b'\r' if bytes.get(i + 1) == Some(&b'\n') => {}
            0..=0x1f | 0x7f => return Err(SegmentError::BadRequest),
            b'/' | b'\\' => separated = true,
            _ => {}
        }
    }
    if separated {
        return Err(SegmentError::NotFound);
    }
    Ok(text)
}
