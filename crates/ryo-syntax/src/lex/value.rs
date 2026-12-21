//! The values of literals and text runs (§2.7, §2.10): pure functions from
//! the exact text a token keeps to what it stands for.
//!
//! The checker, the formatter and the code generator read tokens from the
//! tree, whose text is the source's. These functions turn that text into its
//! value. They accept any text and never panic: what is malformed (an
//! unknown escape, a missing quote), which the lexer has reported, stands
//! for itself. A value equal to a part of the text borrows it; only a value
//! that is not allocates.
//!
//! | Token | Function |
//! |---|---|
//! | `STRING`, `SQL`, `SH` | [`string_value`] |
//! | `STRING_START`, `SQL_START` or `SH_START`, its `STRING_PART`s and holes | [`template_value`] |
//! | `RAW_STRING` | [`raw_string_value`] |
//! | `REGEX` | [`regex_value`] |
//! | `CRON` | [`cron_value`] |
//! | `TEXT` | [`text_value`] |
//! | `RAW_TEXT` | none: its text is its value |
//!
//! Numbers have no function here: converting them is where their range is
//! checked (§2.6(1), (2)), which is the checker's.

use std::borrow::Cow;

use super::bytes::blanks;
use super::markup::is_element;
use super::strings::{Escape, Stop, escape, scan_raw, scan_string};

/// A piece of a string literal with holes, in the order written: a run of
/// text (`T` is its text as written, or its value) or a hole.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StringPiece<T> {
    /// The text of one `STRING_PART`.
    Text(T),
    /// A hole, whatever it holds.
    Hole,
}

/// How the white space of a markup text run is read (§2.10).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextSpace {
    /// A run of several lines becomes one line.
    Collapsed,
    /// White space is kept as written: inside the elements that
    /// [`keeps_space`] names.
    Kept,
}

/// Whether the text inside the element `name` keeps its white space (§2.10):
/// `pre` and `textarea`. Names are compared as in
/// [`is_void_element`](super::is_void_element).
#[must_use]
pub fn keeps_space(name: &str) -> bool {
    is_element(name)
        && ["pre", "textarea"]
            .iter()
            .any(|n| n.eq_ignore_ascii_case(name))
}

/// The escapes that stand for something else in a text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Escapes {
    /// None: a raw string.
    None,
    /// Those of a double-quoted literal.
    String,
    /// `\"` alone: an `re` literal.
    Quote,
    /// `\{` and `\}`: markup text.
    Braces,
}

impl Escapes {
    /// The character that the `\` at `at` of `text` stands for with what
    /// follows it, and where that ends; `None` when it stands for itself.
    fn read(self, text: &str, at: usize) -> (Option<char>, usize) {
        let next = text.as_bytes().get(at + 1).copied();
        match (self, next) {
            (Escapes::String, _) => match escape(text, at) {
                (Escape::Is(c), end) => (Some(c), end),
                (Escape::Unknown | Escape::BadUnicode, end) => (None, end),
            },
            (Escapes::Quote, Some(b'"')) => (Some('"'), at + 2),
            (Escapes::Braces, Some(c @ (b'{' | b'}'))) => (Some(char::from(c)), at + 2),
            _ => (None, at + 1),
        }
    }
}

/// A value being built from ranges of `source`, in increasing order. It is a
/// slice of `source` for as long as the ranges touch.
struct Value<'a> {
    source: &'a str,
    start: usize,
    end: usize,
    owned: Option<String>,
}

impl<'a> Value<'a> {
    fn new(source: &'a str) -> Value<'a> {
        Value {
            source,
            start: 0,
            end: 0,
            owned: None,
        }
    }

    /// Whether nothing was added yet.
    fn is_empty(&self) -> bool {
        self.start == self.end && self.owned.is_none()
    }

    /// The value as an owned string, to which anything can be added.
    fn owned(&mut self) -> &mut String {
        self.owned
            .get_or_insert_with(|| self.source[self.start..self.end].to_owned())
    }

    /// Adds `source[start..end]`.
    fn keep(&mut self, start: usize, end: usize) {
        if start == end {
            return;
        }
        if self.is_empty() {
            (self.start, self.end) = (start, end);
        } else if self.owned.is_none() && self.end == start {
            self.end = end;
        } else {
            let source = self.source;
            self.owned().push_str(&source[start..end]);
        }
    }

    /// Adds `source[start..end]`, its escapes read.
    fn read(&mut self, start: usize, end: usize, escapes: Escapes) {
        let text = &self.source[..end];
        let mut from = start;
        let mut i = start;
        while escapes != Escapes::None
            && let Some(at) = text.get(i..).and_then(|rest| rest.find('\\'))
        {
            let at = i + at;
            let (c, stop) = escapes.read(text, at);
            if let Some(c) = c {
                self.keep(from, at);
                self.owned().push(c);
                from = stop;
            }
            i = stop;
        }
        self.keep(from, end);
    }

    fn finish(self) -> Cow<'a, str> {
        match self.owned {
            Some(value) => Cow::Owned(value),
            None => Cow::Borrowed(&self.source[self.start..self.end]),
        }
    }
}

/// The value of a `STRING`, `SQL` or `SH` token: its text between the
/// quotes, its lines adjusted and its escapes read (§2.7).
#[must_use]
pub fn string_value(token: &str) -> Cow<'_, str> {
    let start = token.find('"').map_or(0, |i| i + 1);
    let mut scan = scan_string(token, start);
    while scan.stop == Stop::Hole {
        // The lexer makes no such token; the brace stands for itself.
        scan = scan_string(token, scan.end + 1);
    }
    one_piece(&token[start..scan.end], Escapes::String)
}

/// The values of the pieces of a string literal with holes, in the same
/// order: `pieces` are the texts of its `STRING_PART` tokens and its holes,
/// without the tokens that open and close it. Lines are adjusted over the
/// whole literal, in which a hole is never blank and never holds a line's
/// end; then escapes are read (§2.7).
#[must_use]
pub fn template_value<'a>(pieces: &[StringPiece<&'a str>]) -> Vec<StringPiece<Cow<'a, str>>> {
    let lines = Lines::of(pieces);
    let mut line = 0;
    let mut starts_line = true;
    let mut values = Vec::with_capacity(pieces.len());
    for (i, piece) in pieces.iter().enumerate() {
        values.push(match piece {
            StringPiece::Hole => {
                starts_line = false;
                StringPiece::Hole
            }
            StringPiece::Text(text) => {
                let last = i + 1 == pieces.len();
                StringPiece::Text(lines.value(
                    text,
                    Escapes::String,
                    &mut line,
                    &mut starts_line,
                    last,
                ))
            }
        });
    }
    values
}

/// The value of a `RAW_STRING` token: its text between the quotes, its lines
/// adjusted (§2.7).
#[must_use]
pub fn raw_string_value(token: &str) -> Cow<'_, str> {
    let start = token.find('\'').map_or(0, |i| i + 1);
    let end = scan_raw(token.as_bytes(), start, b'\'', false).end;
    one_piece(&token[start..end], Escapes::None)
}

/// The pattern of a `REGEX` token: its text between the quotes, each `\"`
/// read as `"` (§2.7). Every other `\` is the pattern's, and so are line
/// terminators.
#[must_use]
pub fn regex_value(token: &str) -> Cow<'_, str> {
    let start = token.find('"').map_or(0, |i| i + 1);
    let end = scan_raw(token.as_bytes(), start, b'"', true).end;
    let mut value = Value::new(token);
    value.read(start, end, Escapes::Quote);
    value.finish()
}

/// The schedule of a `CRON` token: its text between the quotes (§2.7).
#[must_use]
pub fn cron_value(token: &str) -> &str {
    let start = token.find('"').map_or(0, |i| i + 1);
    let end = scan_raw(token.as_bytes(), start, b'"', false).end;
    &token[start..end]
}

/// The text a `TEXT` token stands for: `\{` and `\}` read as braces, and,
/// unless its white space is kept, a run of several lines made one (§2.10).
/// It is empty for a run that only lays out the tags around it.
#[must_use]
pub fn text_value(token: &str, space: TextSpace) -> Cow<'_, str> {
    let mut value = Value::new(token);
    if space == TextSpace::Kept || !token.contains('\n') {
        value.read(0, token.len(), Escapes::Braces);
        return value.finish();
    }
    let b = token.as_bytes();
    let mut at = 0;
    loop {
        let (end, next) = line_end(b, at);
        let start = if at == 0 { 0 } else { blanks(b, at).min(end) };
        let mut stop = end;
        if next.is_some() {
            while stop > start && matches!(b[stop - 1], b' ' | b'\t') {
                stop -= 1;
            }
        }
        if stop > start {
            if !value.is_empty() {
                value.owned().push(' ');
            }
            value.read(start, stop, Escapes::Braces);
        }
        match next {
            Some(next) => at = next,
            None => return value.finish(),
        }
    }
}

/// The end of the line that `at` is in, and where the next one begins; the
/// end of the text and `None` in the last line (§2.1(2)).
fn line_end(b: &[u8], at: usize) -> (usize, Option<usize>) {
    match b[at..].iter().position(|c| *c == b'\n') {
        None => (b.len(), None),
        Some(i) => {
            let feed = at + i;
            let paired = feed > at && b[feed - 1] == b'\r';
            (feed - usize::from(paired), Some(feed + 1))
        }
    }
}

/// The value of a literal that is one piece of text.
fn one_piece(text: &str, escapes: Escapes) -> Cow<'_, str> {
    Lines::of(&[StringPiece::Text(text)]).value(text, escapes, &mut 0, &mut true, true)
}

/// What §2.7 "Lines and indentation" needs to know of the lines of a
/// literal before any can be adjusted.
#[derive(Clone, Copy, Debug)]
struct Lines {
    /// The number of lines; with one, nothing is adjusted.
    count: usize,
    /// The lines not removed: from `first` up to, not including, `end`.
    /// `end` is `first` when a literal of two lines loses both.
    first: usize,
    end: usize,
    /// The length of the white space removed from each line.
    indent: usize,
}

impl Lines {
    fn of(pieces: &[StringPiece<&str>]) -> Lines {
        let mut count = 1;
        let mut first = 0;
        let mut indent: Option<&str> = None;
        // The white space at the start of the current line, until something
        // that is not blank is found on it.
        let mut blank: Option<&str> = Some("");
        let mut starts_line = true;
        for piece in pieces {
            let StringPiece::Text(text) = piece else {
                narrow(&mut indent, &mut blank);
                starts_line = false;
                continue;
            };
            let b = text.as_bytes();
            let mut at = 0;
            loop {
                let (end, next) = line_end(b, at);
                let stop = blanks(b, at).min(end);
                if starts_line {
                    blank = Some(&text[at..stop]);
                }
                if stop < end {
                    narrow(&mut indent, &mut blank);
                }
                let Some(next) = next else {
                    starts_line &= at == end;
                    break;
                };
                if count == 1 && blank.is_some() {
                    first = 1;
                }
                count += 1;
                blank = Some("");
                starts_line = true;
                at = next;
            }
        }
        Lines {
            count,
            first,
            end: if blank.is_some() { count - 1 } else { count },
            indent: indent.map_or(0, str::len),
        }
    }

    /// The value of the piece `text`, which begins on line `line`, at its
    /// start if `starts_line`; both are left as they are after it. `last`
    /// says that the literal ends with it.
    fn value<'a>(
        &self,
        text: &'a str,
        escapes: Escapes,
        line: &mut usize,
        starts_line: &mut bool,
        last: bool,
    ) -> Cow<'a, str> {
        let mut value = Value::new(text);
        if self.count == 1 {
            value.read(0, text.len(), escapes);
            return value.finish();
        }
        let b = text.as_bytes();
        let mut at = 0;
        loop {
            let (end, next) = line_end(b, at);
            let mut start = at;
            if *starts_line {
                let stop = blanks(b, at).min(end);
                let blank = stop == end && (next.is_some() || last);
                start = if blank {
                    end
                } else {
                    stop.min(at + self.indent)
                };
            }
            value.read(start, end, escapes);
            let Some(next) = next else {
                *starts_line &= at == end;
                return value.finish();
            };
            // The terminator joins two lines that are both kept.
            if *line >= self.first && *line + 1 < self.end {
                if next == end + 1 {
                    value.keep(end, next);
                } else {
                    value.owned().push('\n');
                }
            }
            *line += 1;
            *starts_line = true;
            at = next;
        }
    }
}

/// Takes into account a line that is not blank: `indent` becomes what it and
/// `space`, the white space the line begins with, both begin with. `space` is
/// taken, so that this happens once for a line.
fn narrow<'t>(indent: &mut Option<&'t str>, space: &mut Option<&'t str>) {
    if let Some(space) = space.take() {
        *indent = Some(indent.map_or(space, |indent| common_start(indent, space)));
    }
}

/// The longest text with which both `a` and `b`, which are ASCII, begin.
fn common_start<'a>(a: &'a str, b: &str) -> &'a str {
    let n = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
    &a[..n]
}
