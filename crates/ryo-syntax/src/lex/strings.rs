//! String literals of every kind (§2.7): where they end, their holes, their
//! escapes, and path strings.

use ryo_base::codes;

use super::Lexer;
use super::bytes::{self, char_len, is_lone_return, plain};
use super::errors::{self, error, range};
use super::modes::Mode;
use crate::kinds::SyntaxKind as K;
use crate::token::{LexError, Token, TokenFlags};

/// What ended a scan of text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stop {
    /// The character that closes the literal.
    Close,
    /// The `{` of a hole.
    Hole,
    /// The end of the file.
    End,
}

/// The result of a scan of text.
#[derive(Clone, Copy, Debug)]
pub(super) struct Scan {
    /// Where it stopped: at the closing character, at the `{` or at the end.
    pub end: usize,
    pub stop: Stop,
    /// Whether the text scanned holds no error.
    pub clean: bool,
}

/// What a `\` in a double-quoted literal begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Escape {
    /// An escape that stands for this character.
    Is(char),
    /// No escape of §2.7.
    Unknown,
    /// `\u` without one to six hexadecimal digits in braces that name a
    /// scalar value.
    BadUnicode,
}

/// Reads the escape whose `\` is at `at`: what it is, and where it ends. An
/// unknown escape is the `\` and the character after it, unless that one
/// ends the line or is an error of its own.
pub(super) fn escape(text: &str, at: usize) -> (Escape, usize) {
    let b = text.as_bytes();
    let is = |c| (Escape::Is(c), at + 2);
    match b.get(at + 1) {
        Some(c @ (b'"' | b'\\' | b'{' | b'}')) => is(char::from(*c)),
        Some(b'n') => is('\n'),
        Some(b'r') => is('\r'),
        Some(b't') => is('\t'),
        Some(b'u') => unicode_escape(text, at),
        None | Some(b'\n' | b'\r') => (Escape::Unknown, at + 1),
        Some(&c) if bytes::is_control(c) => (Escape::Unknown, at + 1),
        Some(_) => (Escape::Unknown, at + 1 + char_len(text, at + 1)),
    }
}

/// [`escape`] for `\u`: it ends after the `}`, or where the digits stop.
fn unicode_escape(text: &str, at: usize) -> (Escape, usize) {
    let b = text.as_bytes();
    if b.get(at + 2) != Some(&b'{') {
        return (Escape::BadUnicode, at + 2);
    }
    let digits = at + 3;
    let (stop, _) = bytes::run(b, digits, bytes::WORD);
    if b.get(stop) != Some(&b'}') {
        return (Escape::BadUnicode, stop);
    }
    let number = &text[digits..stop];
    // `from_str_radix` would accept a sign, which `run` leaves out.
    let value = if (1..=6).contains(&number.len()) {
        u32::from_str_radix(number, 16).ok()
    } else {
        None
    };
    match value.and_then(char::from_u32) {
        Some(c) => (Escape::Is(c), stop + 1),
        None => (Escape::BadUnicode, stop + 1),
    }
}

/// Reads the text of a double-quoted, `sql` or `sh` literal from `i`, up to
/// its closing quote, a hole or the end.
pub(super) fn scan_string(text: &str, mut i: usize) -> Scan {
    let b = text.as_bytes();
    let mut clean = true;
    let stop = loop {
        i = plain(b, i, bytes::IN_STRING);
        match b.get(i) {
            None => break Stop::End,
            Some(b'"') => break Stop::Close,
            Some(b'{') => break Stop::Hole,
            Some(b'\\') => {
                let (what, end) = escape(text, i);
                clean &= matches!(what, Escape::Is(_));
                i = end;
            }
            // A carriage return or a control character.
            Some(_) => {
                clean &= b[i] == b'\r' && !is_lone_return(b, i);
                i += 1;
            }
        }
    };
    Scan {
        end: i,
        stop,
        clean,
    }
}

/// The errors in the text `start..end` of a double-quoted, `sql` or `sh`
/// literal, in text order.
#[cold]
fn string_errors(text: &str, start: usize, end: usize, errors: &mut Vec<LexError>) {
    let b = text.as_bytes();
    let mut i = start;
    let mut plain_from = start;
    while i < end {
        if b[i] != b'\\' {
            i += 1;
            continue;
        }
        errors::bad_characters(b, plain_from, i, errors);
        let (what, stop) = escape(text, i);
        let written = &text[i..stop];
        match what {
            Escape::Is(_) => {}
            Escape::Unknown if stop == i + 1 => errors.push(error(
                codes::LEX0021,
                range(i, stop),
                "a `\\` begins an escape: write `\\\\` for a backslash",
            )),
            Escape::Unknown => errors.push(error(
                codes::LEX0021,
                range(i, stop),
                format!("`{written}` is not an escape: write `\\\\` for a backslash"),
            )),
            Escape::BadUnicode => errors.push(error(
                codes::LEX0022,
                range(i, stop),
                format!(
                    "`{}` names no character: write `\\u{{…}}` with one to six \
                     hexadecimal digits of a Unicode scalar value",
                    errors::echo(written)
                ),
            )),
        }
        i = stop;
        plain_from = stop;
    }
    errors::bad_characters(b, plain_from, end, errors);
}

/// Reads a raw literal's text from `i`, up to `close` or the end. In an `re`
/// literal (`quotes`), `\"` does not close it.
pub(super) fn scan_raw(b: &[u8], mut i: usize, close: u8, quotes: bool) -> Scan {
    let of = if close == b'\'' {
        bytes::IN_RAW_STRING
    } else {
        bytes::IN_RAW_TAGGED
    };
    let mut clean = true;
    let stop = loop {
        i = plain(b, i, of);
        match b.get(i) {
            None => break Stop::End,
            Some(c) if *c == close => break Stop::Close,
            Some(b'\\') => {
                i += if quotes && b.get(i + 1) == Some(&b'"') {
                    2
                } else {
                    1
                }
            }
            Some(_) => {
                clean &= b[i] == b'\r' && !is_lone_return(b, i);
                i += 1;
            }
        }
    };
    Scan {
        end: i,
        stop,
        clean,
    }
}

/// The kinds of raw literal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Raw {
    String,
    Regex,
    Cron,
}

impl Lexer<'_> {
    /// Reads a double-quoted literal at `start`, whose opening (its tag and
    /// quote) is `opening` bytes long: all of it when it has no hole, else
    /// its opening, entering the string (§2.7; protocol item 6).
    pub(super) fn string(
        &mut self,
        gap: u32,
        start: usize,
        opening: usize,
        [whole, open]: [K; 2],
    ) -> Token {
        let text = self.text;
        let from = start + opening;
        let scan = scan_string(text, from);
        match scan.stop {
            Stop::Hole => {
                self.frames
                    .enter(&mut self.state, start as u32, Mode::Template);
                self.token(open, gap, start, from)
            }
            Stop::Close => {
                let mut token = self.token(whole, gap, start, scan.end + 1);
                if !scan.clean {
                    string_errors(text, from, scan.end, &mut token.errors);
                }
                token
            }
            Stop::End => {
                let mut token = self.token(whole, gap, start, scan.end);
                token.errors.push(error(
                    codes::LEX0020,
                    range(start, from),
                    "this string literal is not closed",
                ));
                string_errors(text, from, scan.end, &mut token.errors);
                token
            }
        }
    }

    /// Reads the next token between the quotes of a literal with holes.
    pub(super) fn template(&mut self) -> Token {
        let text = self.text;
        let gap = self.state.pos;
        let start = gap as usize;
        match text.as_bytes().get(start) {
            None => {
                let mut token = self.token(K::EOF, gap, start, start);
                let line = self.opening_line();
                token.errors.push(error(
                    codes::LEX0020,
                    range(start, start),
                    format!("the string literal that begins on line {line} is not closed"),
                ));
                token
            }
            Some(b'"') => {
                self.frames.leave(&mut self.state);
                self.token(K::STRING_END, gap, start, start + 1)
            }
            Some(b'{') => self.hole(gap, start),
            Some(_) => {
                let scan = scan_string(text, start);
                let mut token = self.token(K::STRING_PART, gap, start, scan.end);
                if !scan.clean {
                    string_errors(text, start, scan.end, &mut token.errors);
                }
                token
            }
        }
    }

    /// The line, from 1, on which the innermost open string begins. A parser
    /// that unwinds at the end of the file reads `EOF` in that string again
    /// and again, so the line found last is kept and counted once.
    #[cold]
    fn opening_line(&mut self) -> usize {
        let at = self.frames.get(self.state.frame).map_or(0, |f| f.at);
        if let Some((known, line)) = self.unclosed
            && known == at
        {
            return line;
        }
        let before = &self.text.as_bytes()[..at as usize];
        let line = 1 + before.iter().filter(|b| **b == b'\n').count();
        self.unclosed = Some((at, line));
        line
    }

    /// Reads the `{` at `start` that opens a hole.
    pub(super) fn hole(&mut self, gap: u32, start: usize) -> Token {
        self.frames.enter(&mut self.state, start as u32, Mode::Hole);
        let mut token = self.token(K::L_BRACE, gap, start, start + 1);
        token.flags = TokenFlags::OPENS_HOLE;
        token
    }

    /// Reads the `}` at `start` that closes the innermost hole. In a string
    /// a hole must hold something (§2.7(1)): when no token was read since
    /// its `{`, the gap begins right after it.
    pub(super) fn close_hole(&mut self, gap: u32, start: usize) -> Token {
        let hole = self.frames.get(self.state.frame);
        self.frames.leave(&mut self.state);
        let mut token = self.token(K::R_BRACE, gap, start, start + 1);
        if hole.is_some_and(|h| h.at + 1 == gap && h.outer == Mode::Template) {
            token.errors.push(error(
                codes::LEX0023,
                range(gap as usize, start + 1),
                "a hole in a string holds an expression: write `\\{` for a brace",
            ));
        }
        token
    }

    /// Reads a raw literal at `start`, whose opening is `opening` bytes long.
    pub(super) fn raw(&mut self, gap: u32, start: usize, opening: usize, raw: Raw) -> Token {
        let b = self.text.as_bytes();
        let (kind, close, code, what) = match raw {
            Raw::String => (K::RAW_STRING, b'\'', codes::LEX0024, "raw string"),
            Raw::Regex => (K::REGEX, b'"', codes::LEX0025, "`re`"),
            Raw::Cron => (K::CRON, b'"', codes::LEX0026, "`cron`"),
        };
        let from = start + opening;
        let scan = scan_raw(b, from, close, raw == Raw::Regex);
        let closed = scan.stop == Stop::Close;
        let mut token = self.token(kind, gap, start, scan.end + usize::from(closed));
        if !closed {
            token.errors.push(error(
                code,
                range(start, from),
                format!("this {what} literal is not closed"),
            ));
        }
        if !scan.clean {
            errors::bad_characters(b, from, scan.end, &mut token.errors);
        }
        token
    }

    /// Reads the path string at `start` (§2.7): one token up to its closing
    /// quote or the end of its line, whatever its form.
    pub(super) fn path(&mut self, gap: u32, start: usize) -> Token {
        let text = self.text;
        let b = text.as_bytes();
        let mut i = start + 1;
        let mut clean = true;
        let closed = loop {
            i = plain(b, i, bytes::IN_PATH);
            match b.get(i) {
                None | Some(b'\n') => break false,
                Some(b'"') => break true,
                Some(b'\r') if !is_lone_return(b, i) => break false,
                Some(_) => {
                    clean = false;
                    i += 1;
                }
            }
        };
        let mut token = self.token(K::PATH, gap, start, i + usize::from(closed));
        if !closed {
            token.errors.push(error(
                codes::LEX0030,
                range(start, start + 1),
                "this path is not closed on its line",
            ));
        } else {
            path_errors(text, start + 1, i, &mut token.errors);
        }
        if !clean {
            errors::bad_characters(b, start + 1, i, &mut token.errors);
            token.errors.sort_by_key(|e| e.range);
        }
        token
    }
}

/// The places where the text `start..end`, between a path's quotes, breaks
/// the form of a path (§2.7): one error for each segment that does, in text
/// order. The characters §2.1 rejects are left to the caller.
fn path_errors(text: &str, start: usize, end: usize, errors: &mut Vec<LexError>) {
    let content = &text[start..end];
    if content == "/" {
        return;
    }
    let mut segments = content.split('/');
    // What is before the first slash, where nothing may be.
    let first = segments.next().unwrap_or("");
    if !content.starts_with('/') {
        // An empty path has nothing between its quotes to point at.
        let c = first.chars().next().map_or(0, char::len_utf8);
        errors.push(error(
            codes::LEX0031,
            range(start, start + c),
            "a path begins with `/`",
        ));
    }
    let mut at = start + first.len() + 1;
    let mut empty = false;
    for segment in segments {
        if !segment.is_empty() {
            errors.extend(segment_error(segment, at));
        } else if !empty {
            // Several slashes in a row are one mistake.
            let slash = range(at - 1, at);
            errors.push(if at == end {
                error(
                    codes::LEX0034,
                    slash,
                    "write a path without the `/` at its end",
                )
            } else {
                error(codes::LEX0031, slash, "a segment of a path is not empty")
            });
        }
        empty = segment.is_empty();
        at += segment.len() + 1;
    }
}

/// The first place where `segment`, at `at`, breaks the form of a path's
/// segment: one parameter in braces, or characters that are none of those a
/// path cannot hold.
fn segment_error(segment: &str, at: usize) -> Option<LexError> {
    let whole = range(at, at + segment.len());
    let shared = || {
        error(
            codes::LEX0035,
            whole,
            "a parameter cannot share its segment: write it between two `/`",
        )
    };
    if let Some(inner) = segment.strip_prefix('{') {
        // Without a `}` there is no parameter.
        let (parameter, rest) = inner.split_once('}').unwrap_or(("", ""));
        return if !is_parameter(parameter) {
            Some(error(
                codes::LEX0032,
                whole,
                format!(
                    "`{}` is not a parameter: write `{{name}}`, `{{name.field}}` or \
                     `{{name...}}` as a whole segment",
                    errors::echo(segment)
                ),
            ))
        } else if rest.is_empty() {
            None
        } else {
            Some(shared())
        };
    }
    let (i, c) = segment
        .char_indices()
        .find(|(_, c)| matches!(c, '{' | '}' | '?' | '#' | '\\' | ' ' | '\t'))?;
    let message = match c {
        '{' => return Some(shared()),
        ' ' => "a path cannot hold a space".to_owned(),
        '\t' => "a path cannot hold a tab".to_owned(),
        c => format!("a path cannot hold `{c}`"),
    };
    Some(error(codes::LEX0033, range(at + i, at + i + 1), message))
}

/// Whether `text`, between a parameter's braces, names a parameter: a name,
/// or a name and a field's, or a name and `...`. A reserved word names no
/// parameter, but may name a field (§2.5(1)).
fn is_parameter(text: &str) -> bool {
    let name = text.strip_suffix("...").unwrap_or(text);
    let is_lower = |s: &str| super::code::name_kind(s) == Some(K::LOWER);
    match name.split_once('.') {
        None => is_lower(name),
        Some((name, field)) => {
            !text.ends_with("...")
                && is_lower(name)
                && (is_lower(field) || K::reserved_word(field).is_some())
        }
    }
}
