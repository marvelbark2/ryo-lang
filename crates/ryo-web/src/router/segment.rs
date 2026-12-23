//! A segment of a path as text.
//!
//! *Interim:* `ryo-codec` gets a function with the same signature and the same
//! answers. Once it is there, [`decode`] calls it, and what is below goes.
//! Nothing else in the router decodes.

use std::borrow::Cow;

/// Why a segment has no text that a route could see.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum SegmentError {
    /// It does not decode, or it holds a control character: 400.
    BadRequest,
    /// It holds a separator, escaped or not: 404.
    NotFound,
}

/// The text of the segment `raw`, which is borrowed if it has no escape.
/// Of the two errors, `BadRequest` goes first.
///
/// An escape is a `%` and two hexadecimal digits of either case. *Interim:* a
/// `%` that is none makes the segment one that does not decode, and it is
/// never taken for itself. A `+` stays a plus.
///
/// *Interim:* a CR that no LF follows is a control character here, as it is in
/// the lexer. A tab, an LF, and a CR with its LF are none.
pub(super) fn decode(raw: &str) -> Result<Cow<'_, str>, SegmentError> {
    let text = if raw.contains('%') {
        let bytes = unescape(raw.as_bytes()).ok_or(SegmentError::BadRequest)?;
        Cow::Owned(String::from_utf8(bytes).map_err(|_| SegmentError::BadRequest)?)
    } else {
        Cow::Borrowed(raw)
    };
    let mut has_separator = false;
    let mut bytes = text.bytes().peekable();
    // All that is looked for is ASCII, and no byte of another character is.
    while let Some(b) = bytes.next() {
        match b {
            b'\t' | b'\n' => {}
            b'\r' if bytes.peek() == Some(&b'\n') => {}
            0..=0x1f | 0x7f => return Err(SegmentError::BadRequest),
            b'/' | b'\\' => has_separator = true,
            _ => {}
        }
    }
    if has_separator {
        return Err(SegmentError::NotFound);
    }
    Ok(text)
}

/// The bytes that an escaped text stands for.
fn unescape(raw: &[u8]) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(raw.len());
    let mut raw = raw.iter().copied();
    while let Some(b) = raw.next() {
        bytes.push(match b {
            b'%' => (digit(raw.next()?)? << 4) | digit(raw.next()?)?,
            _ => b,
        });
    }
    Some(bytes)
}

fn digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
