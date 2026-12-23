//! Percent coding (RFC 3986, section 2.1): of a segment of a path, of a key
//! and a value of a query string or a form, and of a cookie.
//!
//! An escape is `%` and two hexadecimal digits of either case. In query
//! strings and in `application/x-www-form-urlencoded` a `+` is a space
//! ([`Plus::Space`]); elsewhere it is itself.
//!
//! | For | Use |
//! |---|---|
//! | Whatever fills a parameter | [`decode`]: a malformed escape, and bytes that are not UTF-8, are refused |
//! | `req.query`, `req.cookie`, `cookies.get` | [`decode_lossy`]: it refuses nothing |
//! | A segment, a key or a value that is sent | [`encode`], [`encode_to`] |
//!
//! *Interim* readings, where the specification says nothing:
//!
//! - A `%` without two digits is refused where a parameter is filled, like
//!   text that is not UTF-8.
//! - Where nothing is refused, such a `%` stays as it is written, and each
//!   invalid sequence of bytes becomes U+FFFD, as
//!   [`String::from_utf8_lossy`] does.
//! - Everything but the letters, the digits and `-`, `.`, `_`, `~` is
//!   escaped, in upper case, and a space is `%20`: what is written is right
//!   in a segment, in a query string and in a form alike.
//!
//! # Cost
//!
//! Text that does not change is borrowed, and costs one look at each byte.
//! Other text takes one buffer.
//!
//! # Alternatives rejected
//!
//! - **One function with a flag for lossy**: it could be called wrongly in
//!   silence. What fills a parameter must not repair anything, since the
//!   text that a guard has seen and the text that a query uses would differ.
//! - **A table of what each place allows unescaped**: a query string may hold
//!   `/` and `?` as they are, a segment `:` and `@`. Text would be a little
//!   shorter, and one function would become three that must not be mixed up.
//! - **A `+` for a space when writing**: right in a query string only.

use std::borrow::Cow;
use std::fmt;

/// What a `+` stands for.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Plus {
    /// A space: in a query string and in a form.
    Space,
    /// Itself: in a path and in a cookie.
    Itself,
}

/// Text that is not well formed: an escape without two digits, or bytes that
/// are not UTF-8.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub struct Malformed;

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the text has a malformed escape or is not UTF-8")
    }
}

impl std::error::Error for Malformed {}

/// Decodes `raw`, and refuses what is not well formed. That `raw` itself is
/// UTF-8 is known: bytes of a text that is not are refused before it is cut
/// into pieces, whatever escapes stand beside them.
pub fn decode(raw: &str, plus: Plus) -> Result<Cow<'_, str>, Malformed> {
    match first_change(raw.as_bytes(), plus) {
        None => Ok(Cow::Borrowed(raw)),
        Some(at) => {
            let mut out = Vec::with_capacity(raw.len());
            let whole = unescape(raw.as_bytes(), at, plus, &mut out);
            match String::from_utf8(out) {
                Ok(s) if whole => Ok(Cow::Owned(s)),
                _ => Err(Malformed),
            }
        }
    }
}

/// Decodes `raw` and keeps what is not well formed as this module's notes
/// say. For text that fills no parameter.
pub fn decode_lossy(raw: &[u8], plus: Plus) -> Cow<'_, str> {
    // A malformed escape is no change: it stays.
    let changes = |at: &usize| match raw[*at..] {
        [b'%', high, low, ..] => byte(high, low).is_some(),
        [b'+', ..] => plus == Plus::Space,
        _ => false,
    };
    let first = first_change(raw, plus).and_then(|from| (from..raw.len()).find(changes));
    match first {
        None => String::from_utf8_lossy(raw),
        Some(at) => {
            let mut out = Vec::with_capacity(raw.len());
            unescape(raw, at, plus, &mut out);
            // Valid bytes become the string without a copy.
            Cow::Owned(
                String::from_utf8(out)
                    .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
            )
        }
    }
}

/// Where the first byte stands that decoding may change, or refuse.
fn first_change(raw: &[u8], plus: Plus) -> Option<usize> {
    raw.iter()
        .position(|&b| b == b'%' || b == b'+' && plus == Plus::Space)
}

/// Appends `raw`, whose first `from` bytes stay as they are, to `out` with its
/// escapes resolved. A malformed one is appended as it is. Says whether there
/// was none.
fn unescape(raw: &[u8], from: usize, plus: Plus, out: &mut Vec<u8>) -> bool {
    out.extend_from_slice(&raw[..from]);
    let mut whole = true;
    let mut rest = &raw[from..];
    loop {
        rest = match rest {
            [] => return whole,
            [b'%', high, low, after @ ..] if let Some(b) = byte(*high, *low) => {
                out.push(b);
                after
            }
            [b'%', after @ ..] => {
                whole = false;
                out.push(b'%');
                after
            }
            [b'+', after @ ..] if plus == Plus::Space => {
                out.push(b' ');
                after
            }
            [b, after @ ..] => {
                out.push(*b);
                after
            }
        }
    }
}

/// The byte of two hexadecimal digits.
fn byte(high: u8, low: u8) -> Option<u8> {
    let digit = |b: u8| char::from(b).to_digit(16);
    // Two digits are below 256.
    Some((digit(high)? * 16 + digit(low)?) as u8)
}

/// Escapes `text` for a segment of a path, or for a key or a value of a query
/// string or a form.
pub fn encode(text: &str) -> Cow<'_, str> {
    if text.bytes().all(stays) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + text.len() / 2 + 8);
    encode_to(text, &mut out);
    Cow::Owned(out)
}

/// Appends what [`encode`] gives for `text` to `out`.
pub fn encode_to(text: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut rest = text;
    while let Some(at) = rest.bytes().position(|b| !stays(b)) {
        // What stays is ASCII, so the text can be cut here.
        let (same, changed) = rest.split_at(at);
        out.push_str(same);
        let mut chars = changed.chars();
        let first = chars.next().unwrap_or_default();
        for &b in first.encode_utf8(&mut [0; 4]).as_bytes() {
            out.push('%');
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 15)]));
        }
        rest = chars.as_str();
    }
    out.push_str(rest);
}

/// Whether a byte is written as it is: RFC 3986 calls these unreserved.
const fn stays(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}
