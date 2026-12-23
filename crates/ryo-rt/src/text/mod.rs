//! `str` and patterns (§6.7, §7.11, §26.4; task T-RT-05).
//!
//! - The functions of §26.4 on `&str`, one for each row: [`len`],
//!   [`trim`], [`lower`], [`slice`](slice()), [`split`], [`replace`],
//!   [`slug`] and the others below; and [`concat`](concat()), the `+` of
//!   §6.7(3).
//! - [`Pattern`], a compiled `re"…"`, with the four functions of §26.4 that
//!   take one: [`Pattern::matches`], [`Pattern::find`],
//!   [`Pattern::find_all`] and [`Pattern::replace_all`].
//! - [`literal`], the value of a `re"…"` in a running program, which names
//!   a compiled pattern of the image.
//! - [`re2`], the check of a pattern's syntax. It stands alone, so that the
//!   compiler can use it.
//! - [`TextBuilder`], the one buffer a string with holes is built in
//!   (§7.11), and [`FloatText`], the text form of a `float` (§24.2).
//! - [`form`], the text form of a value of any type that has one (§24.2),
//!   by its descriptor: read and written.
//! - [`value`], the step from these results to runtime values.
//!
//! Comparison and order (§6.7(2)) are in [`crate::cmp`].
//!
//! # Units
//!
//! A `str` is stored as UTF-8 and measured in scalar values (§6.7(1)):
//! every position and length here is a number of `char`s, as an `i64`, the
//! `int` of the language. Text is counted 32 bytes at a time, by its bytes
//! that begin a character; when those are all of them the text is ASCII and
//! a position is a byte offset. Reaching a position reads the text before
//! it and no more, and one at or past the length in bytes is the end
//! without reading anything.
//!
//! # What allocates
//!
//! A result that is a part of the input is borrowed: [`trim`], [`take`],
//! [`skip`], [`slice`](slice()), the parts of [`split`], [`lines`] and
//! [`chars`], and the text and groups of a [`Match`]. A result that may be
//! the input unchanged is a [`Cow`], borrowed when it is: `"abc".lower()`
//! copies nothing. The others allocate their result once, at its size,
//! except [`lower`] and [`upper`] of a text that grows,
//! [`Pattern::replace_all`] and [`TextBuilder`], which grow a buffer. A
//! search allocates for the groups of a pattern that has any, and for a
//! sweep (below). [`value`] then copies the bytes, once, into a counted
//! object of that size.
//!
//! A [`Pattern`] keeps the scratch memory of its searches for as long as it
//! lives, once for each thread that searched while others did, and a clone
//! of it, which each worker has, keeps its own: up to a few
//! MiB, and a few hundred bytes more for each unit of the pattern's weight
//! ([`re2::Syntax::weight`]), whatever the text and however many groups the
//! pattern has (`tests/text_memory.rs`).
//!
//! # Faults
//!
//! [`TextFault`] lists them. §9.3 names no fault for most: see each case for
//! the one chosen. Where the specification leaves a meaning open, the
//! function faults or does the least, so that a later meaning can only add:
//!
//! - A negative position of [`take`], [`skip`] and [`slice`](slice()), and
//!   a slice that ends before it starts, are the fault `index`, as in a
//!   range of a list (§7.6(4)). Only positions past the end are clamped.
//! - A negative count of [`repeat`], [`pad_start`] and [`pad_end`], an empty
//!   separator of [`split`], an empty `from` of [`replace`] and a `fill`
//!   that is not one character are the fault `refinement`, as if the
//!   parameters had the types `int(0..)`, `str(1..)` and `str(1..1)`.
//! - [`lines`] ends a line at a line feed, with a carriage return just
//!   before it if there is one, and at nothing else. A line end at the end
//!   of the text begins no further line.
//! - [`slug`] takes an accented letter for a character like any other that
//!   is neither an ASCII letter nor a digit: `é` becomes `-`.
//! - [`Match::groups`] holds the groups only, `$1` first.
//!
//! All arguments are checked before the text is looked at, so whether a
//! call faults does not depend on `s`; only the size of a result does.
//!
//! # Limits
//!
//! No function returns more than [`MAX_LEN`] bytes (§1.4). The size of a
//! result is known before its memory is taken, and one that is too long is
//! refused then. [`Pattern::replace_all`] and [`TextBuilder`] learn the size
//! as they go: they refuse the part that would pass the limit.
//!
//! # Time
//!
//! Every function is linear in the text, the ones that take a pattern
//! included. That holds for all the matches of a text together, which
//! repeated searches do not give: once the searches of the `regex` crate
//! may have read a text 16 times over, [`Pattern::find_all`] and
//! [`Pattern::replace_all`] find the remaining matches in one sweep (module
//! `sweep`). With a pattern of weight m, at most [`re2::MAX_WEIGHT`], and a
//! text of n bytes the bound is O(m · n).
//!
//! What g groups matched may cost the crate g + 1 times that, because it
//! copies the notes of every group at each step. It is asked for them only
//! while m · (g + 1) is at most [`re2::MAX_WEIGHT`] too: no more steps for a
//! byte than the largest pattern without groups may take. Beyond that the
//! crate finds where a match is, and a sweep of the match finds its groups,
//! in O(m) for each of its bytes.
//!
//! # Unicode
//!
//! Three tables are involved, and their versions can differ:
//! [`CASE_MAPPING_UNICODE`], [`WHITE_SPACE_UNICODE`] and
//! [`PATTERN_UNICODE`]. The first two are the standard library's and move
//! with the toolchain; the third is `regex-syntax`'s. A character assigned
//! between two versions is a letter to one table and unassigned to another.
//!
//! # Design note
//!
//! One string form exists, the counted object with its bytes inline, and
//! this module adds none: it works on `&str` and leaves the object to
//! [`crate::abi`].
//!
//! ## Alternatives rejected
//!
//! - **A second form for short strings**, held in the slot or in a smaller
//!   object: making a string of up to 64 bytes takes about 30 ns as it is,
//!   and every reader of a string would first have to ask which form it has.
//! - **A second form that shares the bytes of a large string**: it saves
//!   less than a microsecond for a part of 16 KiB and some 40 for one of
//!   1 MiB, and a small part would keep the whole alive. The
//!   descriptor's hooks allow it ([`crate::layout::BYTES_FLAG`]) should a
//!   program need it. It would have to keep its bytes in one piece, because
//!   [`crate::cmp`] and the codecs read a string as one slice.
//! - **Positions in bytes or UTF-16 units**: not what §6.7(1) says, and a
//!   position could then fall inside a character.
//! - **An index of character positions kept beside each string**: the
//!   object's header has no room for it (T-RT-01), and most strings are
//!   short or ASCII, where counting takes nanoseconds.
//! - **Normalising text, or grapheme clusters as units**: §6.7(1) and (2)
//!   exclude both.
//! - **Simple case mapping, one character for one**: `ß` would have no
//!   upper case, and a sigma at the end of a word the wrong lower case. The
//!   full mapping is what §26.4 names.
//! - **Returning [`Fault`] from each function**: it carries a message and is
//!   several words. [`TextFault`] is one byte and becomes a [`Fault`] on the
//!   failing path only, as [`crate::num::NumFault`] does.
//! - **A pattern engine of our own for every search**: see `sweep`.
//! - **A `Result` from each append of [`TextBuilder`]**: twenty checks for a
//!   string of twenty holes. The builder remembers the refusal instead, and
//!   [`TextBuilder::finish`] reports it.

#![warn(missing_docs)]

mod build;
pub mod form;
pub mod literal;
mod ops;
mod pattern;
pub mod re2;
mod sweep;
pub mod value;

pub use build::{FloatText, TextBuilder};
pub use ops::{
    chars, concat, contains, ends_with, index_of, is_empty, len, lines, lower, pad_end, pad_start,
    repeat, replace, skip, slice, slug, split, starts_with, take, to_bytes, trim, trim_end,
    trim_start, upper,
};
pub use pattern::{Match, Matches, Pattern};

use std::fmt;

#[cfg(doc)]
use std::borrow::Cow;

use crate::abi::{Fault, FaultKind};
#[cfg(doc)]
use crate::layout::MAX_LEN;

/// The Unicode version of the case mapping of [`lower`] and [`upper`].
pub const CASE_MAPPING_UNICODE: (u8, u8, u8) = char::UNICODE_VERSION;

/// The Unicode version of the white space property [`trim`] goes by.
pub const WHITE_SPACE_UNICODE: (u8, u8, u8) = char::UNICODE_VERSION;

/// The Unicode version of the tables patterns use, for `\p{…}` and `(?i)`.
pub const PATTERN_UNICODE: (u8, u8, u8) = re2::UNICODE_VERSION;

/// A fault of a text function.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum TextFault {
    /// `index`: a negative position.
    NegativePosition,
    /// `index`: a slice whose end is before its start.
    Backwards,
    /// `index`: a `$n` for a group the pattern does not have.
    NoSuchGroup,
    /// `refinement`: a negative length or number of times.
    NegativeCount,
    /// `refinement`: an empty text to split at or to replace.
    EmptySearch,
    /// `refinement`: a `fill` that is not exactly one character.
    BadFill,
    /// `overflow`: a result longer than [`MAX_LEN`] bytes.
    TooLong,
}

impl TextFault {
    /// The fault's kind, which gives its `name` (§9.3).
    pub const fn kind(self) -> FaultKind {
        match self {
            TextFault::NegativePosition | TextFault::Backwards | TextFault::NoSuchGroup => {
                FaultKind::Index
            }
            TextFault::NegativeCount | TextFault::EmptySearch | TextFault::BadFill => {
                FaultKind::Refinement
            }
            TextFault::TooLong => FaultKind::Overflow,
        }
    }

    /// The fault's `message`.
    pub const fn message(self) -> &'static str {
        match self {
            TextFault::NegativePosition => "a position in a text cannot be negative",
            TextFault::Backwards => "the slice ends before it starts",
            TextFault::NoSuchGroup => "the pattern has no group of that number",
            TextFault::NegativeCount => "a length or a number of times cannot be negative",
            TextFault::EmptySearch => "the text to look for is empty",
            TextFault::BadFill => "the text to fill with is not one character",
            TextFault::TooLong => "the result is longer than 2147483647 bytes",
        }
    }

    /// The [`Fault`] a native reports. Allocation-free: the message is
    /// static.
    pub fn fault(self) -> Fault {
        Fault::new(self.kind(), self.message())
    }
}

impl From<TextFault> for Fault {
    fn from(f: TextFault) -> Fault {
        f.fault()
    }
}

impl fmt::Display for TextFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind().name(), self.message())
    }
}

impl std::error::Error for TextFault {}

/// Whether a byte continues a character rather than beginning one.
#[inline]
const fn continues(b: u8) -> bool {
    b & 0xC0 == 0x80
}

/// The number of characters of `s`.
#[inline]
fn count(s: &str) -> i64 {
    // The standard library counts a word at a time.
    s.chars().count() as i64
}

/// The byte at which character `n` begins, or the end when there are not
/// that many.
fn offset(s: &str, n: usize) -> usize {
    if n >= s.len() {
        return s.len();
    }
    let bytes = s.as_bytes();
    let mut left = n;
    let mut at = 0;
    for chunk in bytes.as_chunks::<32>().0 {
        // How many characters begin in the chunk.
        let begun = 32 - usize::from(chunk.iter().map(|&b| u8::from(continues(b))).sum::<u8>());
        if begun > left {
            break;
        }
        left -= begun;
        at += 32;
    }
    for (i, &b) in bytes[at..].iter().enumerate() {
        if !continues(b) {
            if left == 0 {
                return at + i;
            }
            left -= 1;
        }
    }
    s.len()
}
