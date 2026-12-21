//! The functions of §26.4 that take no pattern, and `+`.

use std::borrow::Cow;

use super::{TextFault, count, offset};
use crate::layout::MAX_LEN;

/// `s.len()`: how many characters `s` has.
pub fn len(s: &str) -> i64 {
    count(s)
}

/// `s.is_empty()`.
pub fn is_empty(s: &str) -> bool {
    s.is_empty()
}

/// `s.trim()`: `s` without the white space at its ends, by the Unicode
/// property `White_Space` ([`super::WHITE_SPACE_UNICODE`]).
pub fn trim(s: &str) -> &str {
    s.trim()
}

/// `s.trim_start()`: as [`trim`], at the start only.
pub fn trim_start(s: &str) -> &str {
    s.trim_start()
}

/// `s.trim_end()`: as [`trim`], at the end only.
pub fn trim_end(s: &str) -> &str {
    s.trim_end()
}

/// `s.lower()`: the full default lower-case mapping
/// ([`super::CASE_MAPPING_UNICODE`]). A capital sigma that ends a word
/// becomes `ς`.
pub fn lower(s: &str) -> Result<Cow<'_, str>, TextFault> {
    let ascii = !s.bytes().any(|b| b.is_ascii_uppercase());
    let map = |c: char| c.to_lowercase().map(char::len_utf8).sum();
    mapped(s, ascii, MAX_LEN as usize, map, str::to_lowercase)
}

/// `s.upper()`: the full default upper-case mapping. It can add characters:
/// `ß` becomes `SS`.
pub fn upper(s: &str) -> Result<Cow<'_, str>, TextFault> {
    let ascii = !s.bytes().any(|b| b.is_ascii_lowercase());
    let map = |c: char| c.to_uppercase().map(char::len_utf8).sum();
    mapped(s, ascii, MAX_LEN as usize, map, str::to_uppercase)
}

/// The most a case mapping multiplies the size of a text by: `ΐ` (2 bytes)
/// has an upper case of 6 bytes.
const CASE_GROWTH: usize = 3;

/// `s` in another case. `same` says that no ASCII letter changes, `size`
/// gives the bytes a character becomes.
fn mapped<'s>(
    s: &'s str,
    same: bool,
    limit: usize,
    size: fn(char) -> usize,
    map: fn(&str) -> String,
) -> Result<Cow<'s, str>, TextFault> {
    if same && s.is_ascii() {
        return Ok(Cow::Borrowed(s));
    }
    // The size is worked out first only where it could matter.
    if s.len() > limit / CASE_GROWTH && s.chars().map(size).sum::<usize>() > limit {
        return Err(TextFault::TooLong);
    }
    let out = map(s);
    Ok(if out == s {
        Cow::Borrowed(s)
    } else {
        Cow::Owned(out)
    })
}

/// `s.contains(t)`. The empty text is in every text.
pub fn contains(s: &str, t: &str) -> bool {
    s.contains(t)
}

/// `s.starts_with(t)`.
pub fn starts_with(s: &str, t: &str) -> bool {
    s.starts_with(t)
}

/// `s.ends_with(t)`.
pub fn ends_with(s: &str, t: &str) -> bool {
    s.ends_with(t)
}

/// `s.index_of(t)`: the position of the first `t` in `s`, or `None`. The
/// empty text is at 0.
pub fn index_of(s: &str, t: &str) -> Option<i64> {
    s.find(t).map(|at| count(&s[..at]))
}

/// A position given by the program.
fn position(n: i64) -> Result<usize, TextFault> {
    // One that does not fit is past any end.
    if n < 0 {
        Err(TextFault::NegativePosition)
    } else {
        Ok(usize::try_from(n).unwrap_or(usize::MAX))
    }
}

/// `s.take(n)`: the first `n` characters, or all of `s` if it has fewer.
pub fn take(s: &str, n: i64) -> Result<&str, TextFault> {
    Ok(&s[..offset(s, position(n)?)])
}

/// `s.skip(n)`: what follows the first `n` characters; nothing if `s` has
/// fewer.
pub fn skip(s: &str, n: i64) -> Result<&str, TextFault> {
    Ok(&s[offset(s, position(n)?)..])
}

/// `s.slice(from, to)`: the characters from position `from` up to, and
/// without, position `to`: `s.slice(m.start, m.end)` is the text of the
/// match `m`. Positions past the end are the end.
pub fn slice(s: &str, from: i64, to: i64) -> Result<&str, TextFault> {
    let (from, to) = (position(from)?, position(to)?);
    if to < from {
        return Err(TextFault::Backwards);
    }
    let rest = &s[offset(s, from)..];
    Ok(&rest[..offset(rest, to - from)])
}

/// `s.split(sep)`: the parts of `s` between one `sep` and the next. A text
/// without `sep` is one part, the empty text included.
pub fn split<'a>(
    s: &'a str,
    sep: &'a str,
) -> Result<impl Iterator<Item = &'a str> + Clone, TextFault> {
    if sep.is_empty() {
        return Err(TextFault::EmptySearch);
    }
    Ok(s.split(sep))
}

/// `s.lines()`: the lines of `s` without their ends, which are a line feed
/// or a carriage return and a line feed.
pub fn lines(s: &str) -> impl Iterator<Item = &str> + Clone {
    s.lines()
}

/// `s.chars()`: each character as a text of its own.
pub fn chars(s: &str) -> impl Iterator<Item = &str> + Clone {
    s.char_indices().map(|(i, c)| &s[i..i + c.len_utf8()])
}

/// `s.replace(from, to)`: every `from` in `s`, from left to right,
/// replaced.
pub fn replace<'s>(s: &'s str, from: &str, to: &str) -> Result<Cow<'s, str>, TextFault> {
    replace_within(s, from, to, MAX_LEN as usize)
}

fn replace_within<'s>(
    s: &'s str,
    from: &str,
    to: &str,
    limit: usize,
) -> Result<Cow<'s, str>, TextFault> {
    if from.is_empty() {
        return Err(TextFault::EmptySearch);
    }
    let found = s.matches(from).count();
    if found == 0 {
        return Ok(Cow::Borrowed(s));
    }
    let size = found
        .checked_mul(to.len())
        .and_then(|n| n.checked_add(s.len() - found * from.len()))
        .filter(|&n| n <= limit)
        .ok_or(TextFault::TooLong)?;
    let mut out = String::with_capacity(size);
    let mut copied = 0;
    for (at, _) in s.match_indices(from) {
        out.push_str(&s[copied..at]);
        out.push_str(to);
        copied = at + from.len();
    }
    out.push_str(&s[copied..]);
    Ok(Cow::Owned(out))
}

/// `s.repeat(n)`: `s`, `n` times.
pub fn repeat(s: &str, n: i64) -> Result<Cow<'_, str>, TextFault> {
    if n < 0 {
        return Err(TextFault::NegativeCount);
    }
    if n == 0 || s.is_empty() {
        return Ok(Cow::Borrowed(""));
    }
    if n == 1 {
        return Ok(Cow::Borrowed(s));
    }
    let n = usize::try_from(n).map_err(|_| TextFault::TooLong)?;
    match s.len().checked_mul(n) {
        Some(size) if size <= MAX_LEN as usize => Ok(Cow::Owned(s.repeat(n))),
        _ => Err(TextFault::TooLong),
    }
}

/// `s.pad_start(n, fill)`: `s` with `fill`, one character, in front as often
/// as it takes to make `n` characters. A text that has them is unchanged.
pub fn pad_start<'s>(s: &'s str, n: i64, fill: &str) -> Result<Cow<'s, str>, TextFault> {
    pad(s, n, fill, true)
}

/// `s.pad_end(n, fill)`: as [`pad_start`], at the end.
pub fn pad_end<'s>(s: &'s str, n: i64, fill: &str) -> Result<Cow<'s, str>, TextFault> {
    pad(s, n, fill, false)
}

fn pad<'s>(s: &'s str, n: i64, fill: &str, start: bool) -> Result<Cow<'s, str>, TextFault> {
    if n < 0 {
        return Err(TextFault::NegativeCount);
    }
    let mut one = fill.chars();
    if one.next().is_none() || one.next().is_some() {
        return Err(TextFault::BadFill);
    }
    let missing = n - count(s);
    if missing <= 0 {
        return Ok(Cow::Borrowed(s));
    }
    let size = usize::try_from(missing)
        .ok()
        .and_then(|m| m.checked_mul(fill.len()))
        .and_then(|n| n.checked_add(s.len()))
        .filter(|&n| n <= MAX_LEN as usize)
        .ok_or(TextFault::TooLong)?;
    let mut out = String::with_capacity(size);
    if !start {
        out.push_str(s);
    }
    out.extend(std::iter::repeat_n(fill, missing as usize));
    if start {
        out.push_str(s);
    }
    Ok(Cow::Owned(out))
}

/// `s.slug()`: the ASCII letters of `s`, in lower case, and its ASCII
/// digits, with one `-` for each run of anything else between them.
pub fn slug(s: &str) -> Cow<'_, str> {
    let b = s.as_bytes();
    let done = b.iter().enumerate().all(|(i, &c)| match c {
        b'a'..=b'z' | b'0'..=b'9' => true,
        // One that is neither first nor last nor beside another.
        b'-' => i > 0 && b[i - 1] != b'-' && i + 1 < b.len(),
        _ => false,
    });
    if done {
        return Cow::Borrowed(s);
    }
    // No longer than `s`: a run of at least one byte becomes one.
    let mut out = String::with_capacity(s.len());
    let mut apart = false;
    for &c in b {
        if c.is_ascii_alphanumeric() {
            if apart && !out.is_empty() {
                out.push('-');
            }
            apart = false;
            out.push(char::from(c.to_ascii_lowercase()));
        } else {
            apart = true;
        }
    }
    Cow::Owned(out)
}

/// `s.bytes()`: `s` in UTF-8, which is how it is stored.
pub fn to_bytes(s: &str) -> &[u8] {
    s.as_bytes()
}

/// `a + b` (§6.7(3)).
pub fn concat<'s>(a: &'s str, b: &'s str) -> Result<Cow<'s, str>, TextFault> {
    concat_within(a, b, MAX_LEN as usize)
}

fn concat_within<'s>(a: &'s str, b: &'s str, limit: usize) -> Result<Cow<'s, str>, TextFault> {
    if a.is_empty() {
        return Ok(Cow::Borrowed(b));
    }
    if b.is_empty() {
        return Ok(Cow::Borrowed(a));
    }
    // Two texts have at most 2³² bytes: no overflow.
    if a.len() + b.len() > limit {
        return Err(TextFault::TooLong);
    }
    Ok(Cow::Owned([a, b].concat()))
}

#[cfg(test)]
mod tests {
    use super::*;

    // The limit itself is 2 GiB: these reach the checks with a small one.

    #[test]
    fn a_case_mapping_past_the_limit_is_refused() {
        let size = |c: char| c.to_uppercase().map(char::len_utf8).sum();
        let up = |s, limit| mapped(s, false, limit, size, str::to_uppercase);
        assert_eq!(up("ΐΐ", 12).unwrap(), "\u{399}\u{308}\u{301}".repeat(2));
        assert_eq!(up("ΐΐ", 11), Err(TextFault::TooLong));
        assert_eq!(up("ab", 2).unwrap(), "AB");
    }

    #[test]
    fn no_character_grows_by_more_than_case_growth() {
        for c in '\0'..=char::MAX {
            for n in [
                c.to_lowercase().map(char::len_utf8).sum::<usize>(),
                c.to_uppercase().map(char::len_utf8).sum(),
            ] {
                assert!(n <= CASE_GROWTH * c.len_utf8(), "{c:?} grows to {n} bytes");
            }
            if cfg!(miri) && c > '\u{600}' {
                break;
            }
        }
    }

    #[test]
    fn a_replacement_past_the_limit_is_refused() {
        assert_eq!(replace_within("a-a-a", "-", "--", 7).unwrap(), "a--a--a");
        assert_eq!(
            replace_within("a-a-a", "-", "--", 6),
            Err(TextFault::TooLong)
        );
        assert_eq!(replace_within("a-a-a", "-", "", 3).unwrap(), "aaa");
        // Text that does not change is not measured.
        assert_eq!(replace_within("aaaa", "-", "", 3).unwrap(), "aaaa");
    }

    #[test]
    fn two_texts_past_the_limit_are_refused() {
        assert_eq!(concat_within("aé", "b", 4).unwrap(), "aéb");
        assert_eq!(concat_within("aé", "b", 3), Err(TextFault::TooLong));
    }
}
