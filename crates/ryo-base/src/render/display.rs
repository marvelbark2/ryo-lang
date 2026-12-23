//! How text from sources and messages is shown on a terminal: what each
//! character becomes and how many columns it takes.
//!
//! Source lines are shown exactly as written except for characters that a
//! terminal would act on rather than show, which matters because §2.1(3)
//! makes control characters compile errors, so the renderer must print the
//! very lines that hold them:
//!
//! - a tab becomes four spaces, so carets under it line up;
//! - a C0 control character (other than tab) or U+007F becomes its Unicode
//!   control picture (U+2400 to U+241F, U+2421): `␛` for escape;
//! - a C1 control character, a bidirectional formatting character, U+2028,
//!   U+2029 or U+FEFF becomes an escape such as `\u{202E}`, so a line cannot
//!   reorder itself on screen ("Trojan Source").
//!
//! Column widths follow the usual terminal convention, approximated by a
//! small table: East Asian wide and fullwidth characters and common emoji
//! take two columns, combining marks and zero-width characters none,
//! everything else one. Layout of terminal output is implementation-defined
//! (§1.3), so an approximation that is right for common text is enough.

use std::borrow::Cow;
use std::fmt::{self, Write};

/// How a character is shown.
enum Shown {
    /// As itself, taking this many columns.
    Itself(usize),
    /// As four spaces.
    Tab,
    /// As this other character, one column wide.
    Picture(char),
    /// As an escape `\u{…}`.
    Escape,
}

fn shown(c: char) -> Shown {
    let cp = c as u32;
    match cp {
        0x09 => Shown::Tab,
        0x00..=0x1F => Shown::Picture(char::from_u32(0x2400 + cp).unwrap_or('\u{FFFD}')),
        0x7F => Shown::Picture('\u{2421}'),
        0x20..=0x7E => Shown::Itself(1),
        0x80..=0x9F | 0x061C | 0x200E | 0x200F | 0x2028..=0x202E | 0x2066..=0x2069 | 0xFEFF => {
            Shown::Escape
        }
        _ => Shown::Itself(char_width(cp)),
    }
}

/// Columns taken by a character shown as itself.
fn char_width(cp: u32) -> usize {
    const ZERO: &[(u32, u32)] = &[
        (0x0300, 0x036F),
        (0x0483, 0x0489),
        (0x0591, 0x05BD),
        (0x0610, 0x061A),
        (0x064B, 0x065F),
        (0x1AB0, 0x1AFF),
        (0x1DC0, 0x1DFF),
        (0x200B, 0x200D),
        (0x20D0, 0x20FF),
        (0xFE00, 0xFE0F),
        (0xFE20, 0xFE2F),
        (0xE0100, 0xE01EF),
    ];
    const WIDE: &[(u32, u32)] = &[
        (0x1100, 0x115F),
        (0x2E80, 0x303E),
        (0x3041, 0x33FF),
        (0x3400, 0x4DBF),
        (0x4E00, 0x9FFF),
        (0xA000, 0xA4CF),
        (0xAC00, 0xD7A3),
        (0xF900, 0xFAFF),
        (0xFE30, 0xFE4F),
        (0xFF00, 0xFF60),
        (0xFFE0, 0xFFE6),
        (0x1F300, 0x1F64F),
        (0x1F900, 0x1F9FF),
        (0x20000, 0x2FFFD),
        (0x30000, 0x3FFFD),
    ];
    let within = |table: &[(u32, u32)]| {
        table
            .binary_search_by(|&(lo, hi)| {
                if hi < cp {
                    std::cmp::Ordering::Less
                } else if lo > cp {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .is_ok()
    };
    if cp < 0x0300 {
        1
    } else if within(ZERO) {
        0
    } else if within(WIDE) {
        2
    } else {
        1
    }
}

/// Whether `s` can be written as it is: printable ASCII only.
fn plain(s: &str) -> bool {
    s.bytes().all(|b| (0x20..0x7F).contains(&b))
}

/// The number of columns `\u{XXXX}` takes for `c`.
fn escape_width(c: char) -> usize {
    // "\u{" + hex digits (at least 4) + "}"
    let mut rest = c as u32;
    let mut digits = 0;
    while rest > 0 {
        digits += 1;
        rest >>= 4;
    }
    digits.max(4) + 4
}

/// `text` as [`render_terminal`](super::render_terminal) shows a message: a
/// character that a terminal would act on becomes one that can be seen. What a
/// command writes beside its diagnostics goes through here, for the name of a
/// file can hold every character but `/` and NUL. The result has no line feed.
#[must_use]
pub fn visible(text: &str) -> Cow<'_, str> {
    if plain(text) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    // Writing to a string does not fail.
    let _ = write_shown(&mut out, text);
    Cow::Owned(out)
}

/// Writes `s` as it is shown.
pub(super) fn write_shown<W: Write + ?Sized>(out: &mut W, s: &str) -> fmt::Result {
    if plain(s) {
        return out.write_str(s);
    }
    for c in s.chars() {
        match shown(c) {
            Shown::Itself(_) => out.write_char(c)?,
            Shown::Tab => out.write_str("    ")?,
            Shown::Picture(p) => out.write_char(p)?,
            Shown::Escape => write!(out, "\\u{{{:04X}}}", c as u32)?,
        }
    }
    Ok(())
}

/// The columns at which byte offsets `a` and `b` (`a <= b`, both character
/// boundaries of `line`, `b` at most its length) are shown.
pub(super) fn columns(line: &str, a: usize, b: usize) -> (usize, usize) {
    if plain(&line[..b]) {
        return (a, b);
    }
    let (mut col, mut col_a) = (0usize, 0usize);
    for (i, c) in line[..b].char_indices() {
        if i == a {
            col_a = col;
        }
        col += match shown(c) {
            Shown::Itself(w) => w,
            Shown::Tab => 4,
            Shown::Picture(_) => 1,
            Shown::Escape => escape_width(c),
        };
    }
    if a == b {
        col_a = col;
    }
    (col_a, col)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(s: &str) -> String {
        let mut out = String::new();
        write_shown(&mut out, s).unwrap();
        out
    }

    #[test]
    fn printable_text_is_unchanged() {
        assert_eq!(show("let x = \"é€😀\""), "let x = \"é€😀\"");
    }

    #[test]
    fn controls_tabs_and_bidi_are_neutralised() {
        assert_eq!(show("a\tb"), "a    b");
        assert_eq!(show("\u{1B}[31m"), "\u{241B}[31m");
        assert_eq!(show("\u{0}\u{7F}\r"), "\u{2400}\u{2421}\u{240D}");
        assert_eq!(show("x\u{202E}y"), "x\\u{202E}y");
        assert_eq!(show("\u{85}"), "\\u{0085}");
    }

    #[test]
    fn a_name_is_visible_on_one_line() {
        assert!(matches!(visible("a/b.ryo"), Cow::Borrowed("a/b.ryo")));
        assert_eq!(visible("a\nb"), "a\u{240A}b");
        assert_eq!(visible("\u{1B}[31mé.ryo"), "\u{241B}[31mé.ryo");
    }

    #[test]
    fn columns_count_display_width() {
        assert_eq!(columns("abc def", 4, 7), (4, 7));
        assert_eq!(columns("\tx", 1, 2), (4, 5));
        // é is 2 bytes, 1 column; 漢 is 3 bytes, 2 columns; 😀 4 bytes, 2 columns.
        assert_eq!(columns("é漢😀x", 9, 10), (5, 6));
        assert_eq!(columns("e\u{301}x", 3, 4), (1, 2));
        assert_eq!(columns("\u{202E}x", 3, 4), (8, 9));
        assert_eq!(columns("é", 2, 2), (1, 1));
        // The width table matches what `write_shown` produces for escapes.
        assert_eq!(show("\u{202E}").len(), escape_width('\u{202E}'));
        assert_eq!(show("\u{85}").len(), escape_width('\u{85}'));
    }
}
