//! Quoted texts, and texts of which only the beginning is written.

use core::fmt::{self, Write};

/// Whether a character stands in a quoted text only in its escaped form: the
/// quote, the backslash, and whatever a reader would not see, or would see in
/// another order. The list is this one, and not that of `char::escape_debug`,
/// which changes with the version of Unicode, and with it the golden files.
pub(super) const fn is_escaped(c: char) -> bool {
    matches!(
        c,
        '"' | '\\'
            | '\0'..='\x1f'
            | '\x7f'..='\u{9f}'
            // The marks and embeddings that change the direction of a text.
            | '\u{61c}'
            | '\u{200e}' | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
            // The ends of a line and of a paragraph.
            | '\u{2028}' | '\u{2029}'
            // The byte order mark.
            | '\u{feff}'
    )
}

/// Writes a text in quotes. Each escaped character is written whole by one
/// call.
pub(super) fn quoted(out: &mut (impl Write + ?Sized), text: &str) -> fmt::Result {
    out.write_char('"')?;
    let mut rest = text;
    while let Some(i) = rest.find(is_escaped) {
        out.write_str(&rest[..i])?;
        let mut chars = rest[i..].chars();
        match chars.next() {
            Some('"') => out.write_str("\\\"")?,
            Some('\\') => out.write_str("\\\\")?,
            Some('\n') => out.write_str("\\n")?,
            Some('\r') => out.write_str("\\r")?,
            Some('\t') => out.write_str("\\t")?,
            Some(c) => write!(out, "{}", c.escape_unicode())?,
            None => {}
        }
        rest = chars.as_str();
    }
    out.write_str(rest)?;
    out.write_char('"')
}

/// The beginning of a text: what is written after it is full is left out, and
/// a mark stands in its place.
pub(super) struct Short<'a> {
    out: &'a mut String,
    left: usize,
}

impl Short<'_> {
    /// How many characters are kept.
    const MOST: usize = 48;

    /// Appends the beginning of what `write` writes.
    pub(super) fn write(out: &mut String, write: impl FnOnce(&mut Short<'_>) -> fmt::Result) {
        let mut s = Short {
            out,
            left: Short::MOST,
        };
        if write(&mut s).is_err() {
            out.push_str("...");
        }
    }
}

impl Write for Short<'_> {
    /// An error says that it is full, so that whoever writes stops there.
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for c in text.chars() {
            self.left = self.left.checked_sub(1).ok_or(fmt::Error)?;
            self.out.push(c);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quote(text: &str) -> String {
        let mut out = String::new();
        quoted(&mut out, text).unwrap();
        out
    }

    #[test]
    fn what_a_reader_does_not_see_is_escaped() {
        assert_eq!(quote(""), r#""""#);
        assert_eq!(quote("Zoë 日本"), r#""Zoë 日本""#);
        assert_eq!(quote("a\"b\\c"), r#""a\"b\\c""#);
        assert_eq!(quote("\n\r\t\0"), r#""\n\r\t\u{0}""#);
        assert_eq!(quote("a\u{202e}b\u{2028}"), r#""a\u{202e}b\u{2028}""#);
    }

    #[test]
    fn a_long_text_is_cut_and_marked() {
        let short = |text: &str| {
            let mut out = String::new();
            Short::write(&mut out, |s| quoted(s, text));
            out
        };
        let most = "x".repeat(Short::MOST - 2);
        assert_eq!(short(&most), format!("\"{most}\""));
        assert_eq!(short(&format!("{most}x")), format!("\"{most}x..."));
        // An end of a line is escaped before it is counted, so a cut cannot
        // let one through.
        let ends = short(&"\n".repeat(1000));
        assert!(!ends.contains('\n') && ends.len() == Short::MOST + 3);
    }
}
