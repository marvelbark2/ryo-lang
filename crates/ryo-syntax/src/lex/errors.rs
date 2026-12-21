//! The errors of the lexer: one function for each kind of mistake, so that
//! its code and its wording are in one place. Only malformed text calls
//! them, so they may allocate.

use std::borrow::Cow;

use ryo_base::{Code, TextRange, codes};

use super::bytes::{is_control, is_lone_return};
use crate::token::LexError;

/// The range `start..end`.
#[inline]
pub(super) fn range(start: usize, end: usize) -> TextRange {
    TextRange::new(start as u32, end as u32)
}

#[cold]
pub(super) fn error(code: Code, range: TextRange, message: impl Into<String>) -> LexError {
    LexError {
        code,
        range,
        message: message.into(),
    }
}

/// The most characters of the source that a message repeats.
const ECHO: usize = 40;

/// `text` as a message repeats it: whole when it is short, else its first
/// [`ECHO`] characters and `…`. The diagnostic's range covers all of it, and a
/// malformed run can be as long as its file.
pub(super) fn echo(text: &str) -> Cow<'_, str> {
    match text.char_indices().nth(ECHO) {
        None => Cow::Borrowed(text),
        Some((end, _)) => Cow::Owned(format!("{}…", &text[..end])),
    }
}

/// `c` as a message names it: itself where it can be seen, else its number.
fn shown(c: char) -> String {
    if c.is_control() || c.is_whitespace() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{feff}') {
        format!("U+{:04X}", u32::from(c))
    } else {
        format!("`{c}`")
    }
}

/// §2.1(2).
#[cold]
pub(super) fn lone_return(at: TextRange) -> LexError {
    error(
        codes::LEX0001,
        at,
        "a carriage return must be followed by a line feed",
    )
}

/// §2.1(3).
#[cold]
pub(super) fn control(at: usize, b: u8) -> LexError {
    error(
        codes::LEX0002,
        range(at, at + 1),
        format!("the control character U+{b:04X} cannot be written in a source file"),
    )
}

/// The errors of §2.1(2) and (3) in `start..end`, in text order.
#[cold]
pub(super) fn bad_characters(bytes: &[u8], start: usize, end: usize, errors: &mut Vec<LexError>) {
    for i in start..end {
        if is_control(bytes[i]) {
            errors.push(control(i, bytes[i]));
        } else if is_lone_return(bytes, i) {
            errors.push(lone_return(range(i, i + 1)));
        }
    }
}

/// A character that begins no token of code.
#[cold]
pub(super) fn no_code_token(at: usize, c: char) -> LexError {
    let r = range(at, at + c.len_utf8());
    let message = match c {
        '\u{feff}' => "a byte order mark can only stand once, at the start of a file".to_owned(),
        '&' => "`&` begins no token: the operator is `&&`".to_owned(),
        c if c.is_whitespace() => format!(
            "{} is not white space in a program: write a space or a tab",
            shown(c)
        ),
        c => format!("{} begins no token", shown(c)),
    };
    error(codes::LEX0003, r, message)
}

/// A character that begins no token of a tag.
#[cold]
pub(super) fn no_tag_token(at: TextRange, first: char) -> LexError {
    error(
        codes::LEX0046,
        at,
        format!(
            "{} begins neither an attribute, a value nor the end of a tag",
            shown(first)
        ),
    )
}

/// §2.4(2).
#[cold]
pub(super) fn not_a_name(at: TextRange, text: &str) -> LexError {
    let hint = if text.starts_with(|c: char| c.is_ascii_uppercase()) {
        "a name that begins with a capital holds letters and digits only"
    } else {
        "a name that begins with a small letter or `_` holds no capital"
    };
    error(
        codes::LEX0004,
        at,
        format!("`{}` is not a name: {hint}", echo(text)),
    )
}

/// §2.4(4).
#[cold]
pub(super) fn wide_name(at: TextRange, text: &str) -> LexError {
    error(
        codes::LEX0005,
        at,
        format!(
            "`{}` is not a name: names are written with ASCII letters, digits and `_`",
            echo(text)
        ),
    )
}

/// §2.6(6).
#[cold]
pub(super) fn number(at: TextRange, text: &str) -> LexError {
    error(
        codes::LEX0010,
        at,
        format!("`{}` is not a number, a duration or a size", echo(text)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_repeats_a_long_text_in_part() {
        for text in ["", "a", "né", &"é".repeat(ECHO)] {
            assert_eq!(echo(text), text);
        }
        let shown = format!("{}…", "é".repeat(ECHO));
        assert_eq!(echo(&"é".repeat(ECHO + 1)), shown);
        assert_eq!(echo(&"é".repeat(100_000)), shown);
    }
}
