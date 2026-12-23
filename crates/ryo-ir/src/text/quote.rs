//! Quoted texts, and texts of which only the beginning is written.

use core::fmt::{self, Write};

/// Whether a character stands in a quoted text only in its escaped form: the
/// quote, the backslash, and what is not shown or would show the others in
/// another order. The list is this one, and not that of `char::escape_debug`,
/// which changes with the version of Unicode, and with it the golden files.
pub(super) const fn is_escaped(c: char) -> bool {
    matches!(
        c,
        '"' | '\\'
            | '\0'..='\x1f'
            | '\x7f'..='\u{9f}'
            // A hyphen and a joiner that are not shown.
            | '\u{ad}' | '\u{34f}'
            // Letters that only fill a place, and vowels that are not shown.
            | '\u{115f}' | '\u{1160}' | '\u{3164}' | '\u{ffa0}'
            | '\u{17b4}' | '\u{17b5}'
            // What chooses the form of the character before it.
            | '\u{180b}'..='\u{180f}'
            | '\u{fe00}'..='\u{fe0f}'
            // The marks of a direction, and joiners and spaces without width.
            | '\u{61c}'
            | '\u{200b}'..='\u{200f}'
            // The ends of a line and of a paragraph, and the embeddings that
            // change the direction.
            | '\u{2028}'..='\u{202e}'
            // The word joiner, signs for formulas that are not shown, and
            // the isolates, which change the direction too.
            | '\u{2060}'..='\u{206f}'
            // The byte order mark, and the marks of notes between lines.
            | '\u{feff}'
            | '\u{fff0}'..='\u{fffb}'
            // Signs of shorthand and of music that only control others.
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            // The tags, a second ASCII that is not shown, and more that
            // choose a form.
            | '\u{e0000}'..='\u{e0fff}'
    )
}

/// How many bytes of a text are looked at before they are written.
const PIECE: usize = 64;

/// Writes a text in quotes. Each escaped character is written whole by one
/// call.
///
/// It goes on piece by piece, so whoever stops it, as [`Short`] does, has
/// paid for what was written and not for the rest: a comment that names a
/// long text costs the same as one that names a short one.
pub(super) fn quoted(out: &mut (impl Write + ?Sized), text: &str) -> fmt::Result {
    out.write_char('"')?;
    let mut rest = text;
    while !rest.is_empty() {
        let piece = &rest[..rest.floor_char_boundary(PIECE)];
        let plain = piece.find(is_escaped).unwrap_or(piece.len());
        out.write_str(&piece[..plain])?;
        let mut chars = piece[plain..].chars();
        match chars.next() {
            Some('"') => out.write_str("\\\"")?,
            Some('\\') => out.write_str("\\\\")?,
            Some('\n') => out.write_str("\\n")?,
            Some('\r') => out.write_str("\\r")?,
            Some('\t') => out.write_str("\\t")?,
            Some(c) => write!(out, "{}", c.escape_unicode())?,
            None => {}
        }
        rest = &rest[piece.len() - chars.as_str().len()..];
    }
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
        for c in [
            '\x7f',
            '\u{85}',
            '\u{ad}',
            '\u{34f}',
            '\u{61c}',
            '\u{1160}',
            '\u{17b4}',
            '\u{180b}',
            '\u{180e}',
            '\u{200b}',
            '\u{200d}',
            '\u{200e}',
            '\u{2029}',
            '\u{2060}',
            '\u{2069}',
            '\u{3164}',
            '\u{fe0f}',
            '\u{feff}',
            '\u{ffa0}',
            '\u{fffa}',
            '\u{1bca0}',
            '\u{1d17a}',
            '\u{e0041}',
            '\u{e0100}',
        ] {
            let escaped = format!("\"a{}\"", c.escape_unicode());
            assert_eq!(quote(&format!("a{c}")), escaped);
        }
    }

    /// What takes the pieces that are written, and stops after some.
    struct Pieces {
        lengths: Vec<usize>,
        most: usize,
    }

    impl Write for Pieces {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            self.lengths.push(text.len());
            if self.lengths.len() < self.most {
                Ok(())
            } else {
                Err(fmt::Error)
            }
        }
    }

    /// Nothing is looked at that is far behind what was written.
    #[test]
    fn whoever_stops_has_paid_for_what_was_written() {
        for text in ["x".repeat(1_000), "日".repeat(1_000), "x\n".repeat(1_000)] {
            for most in [2, 5, usize::MAX] {
                let mut pieces = Pieces {
                    lengths: Vec::new(),
                    most,
                };
                let is_whole = quoted(&mut pieces, &text).is_ok();
                assert_eq!(is_whole, most == usize::MAX);
                assert!(pieces.lengths.iter().all(|n| *n <= PIECE), "{text:.9}");
            }
            // And the pieces come to the whole.
            let whole = quote(&text);
            let plain = whole.trim_matches('"').replace("\\n", "\n");
            assert_eq!(plain, text);
        }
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
