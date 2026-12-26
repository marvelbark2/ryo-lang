//! Lines and columns as the editor counts them.
//!
//! The front end knows a place as an offset in a [`SourceFile::text`]. The
//! editor counts lines and columns in the text that it has, and the two texts
//! differ in two ways:
//!
//! - **A line ends at a lone CR too.** §2.1(2) and [`LineIndex`] know no such
//!   end, so the lines are counted here. Within a line the units are
//!   [`LineIndex`]'s to count: a column is the difference between two of its
//!   columns.
//! - **A byte order mark** is no part of [`SourceFile::text`], and is the
//!   first character of a document that begins with one.
//!
//! Rejected: *counting a column from the start of its line each time*. A file
//! can be one line of a mebibyte with an error in every word.
//!
//! [`LineIndex`]: ryo_base::LineIndex

use ryo_base::{Encoding, SourceFile, TextRange};
use serde::Serialize;

/// A place in a text: both numbers count from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize)]
pub(crate) struct Position {
    pub(crate) line: u32,
    pub(crate) character: u32,
}

/// The place between two positions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize)]
pub(crate) struct Range {
    pub(crate) start: Position,
    pub(crate) end: Position,
}

impl Range {
    /// The same range where a byte order mark stands before the text.
    pub(crate) fn behind_mark(self, encoding: Encoding) -> Range {
        let moved = |one: Position| match one.line {
            0 => Position {
                line: 0,
                character: one.character + mark(encoding),
            },
            _ => one,
        };
        Range {
            start: moved(self.start),
            end: moved(self.end),
        }
    }
}

/// How many units a byte order mark takes.
fn mark(encoding: Encoding) -> u32 {
    match encoding {
        Encoding::Utf8 => '\u{feff}'.len_utf8() as u32,
        Encoding::Utf16 | Encoding::Utf32 => 1,
    }
}

/// The lines of a file, as an editor sees them.
#[derive(Debug)]
pub(crate) struct Lines<'a> {
    file: &'a SourceFile,
    encoding: Encoding,
    /// Where each line begins.
    starts: Vec<u32>,
    /// How many units the byte order mark takes on the first line.
    mark: u32,
}

impl<'a> Lines<'a> {
    /// The lines of `file`. An editor that has the file `open` sees its byte
    /// order mark.
    pub(crate) fn new(file: &'a SourceFile, open: bool, encoding: Encoding) -> Lines<'a> {
        let bytes = file.text().as_bytes();
        let mut starts = vec![0];
        for (at, &byte) in bytes.iter().enumerate() {
            if byte == b'\n' || (byte == b'\r' && bytes.get(at + 1) != Some(&b'\n')) {
                // The text is at most `u32::MAX` long, so its end fits.
                starts.push(at as u32 + 1);
            }
        }
        let mark = match open && file.has_bom() {
            true => mark(encoding),
            false => 0,
        };
        Lines {
            file,
            encoding,
            starts,
            mark,
        }
    }

    /// The line that `offset` is on. That of the end of the text if it is
    /// behind it.
    pub(crate) fn line(&self, offset: u32) -> u32 {
        // The first line begins at 0, so there is one.
        self.starts.partition_point(|&start| start <= offset) as u32 - 1
    }

    /// Where the line of `offset` begins.
    pub(crate) fn start_of_line(&self, offset: u32) -> u32 {
        self.starts[self.line(offset) as usize]
    }

    /// The position of `offset`, which is that of the text without the mark.
    /// An offset inside a character counts as the start of it, and one behind
    /// the end as the end.
    pub(crate) fn position(&self, offset: u32) -> Position {
        let offset = self.file.text().floor_char_boundary(offset as usize) as u32;
        let line = self.line(offset);
        let column = |offset| {
            let position = self.file.position(offset, self.encoding);
            position.map_or(0, |position| position.column)
        };
        // A line of `LineIndex` holds this one whole.
        let character = column(offset) - column(self.starts[line as usize]);
        let mark = if line == 0 { self.mark } else { 0 };
        Position {
            line,
            character: character + mark,
        }
    }

    /// The range between the positions of its ends.
    pub(crate) fn range(&self, range: TextRange) -> Range {
        Range {
            start: self.position(range.start()),
            end: self.position(range.end()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Lines, Position};
    use proptest::prelude::*;
    use ryo_base::{Encoding, SourceDb};

    /// The position of each character of `text`, and of its end, by its byte.
    /// The model goes through the characters one by one.
    fn counted(text: &str, encoding: Encoding) -> Vec<(usize, Position)> {
        let mut at = Position::default();
        let mut all = Vec::new();
        for (offset, one) in text.char_indices() {
            all.push((offset, at));
            let ends = match one {
                '\n' => true,
                '\r' => !text[offset + 1..].starts_with('\n'),
                _ => false,
            };
            if ends {
                at.line += 1;
                at.character = 0;
            } else {
                at.character += match encoding {
                    Encoding::Utf8 => one.len_utf8() as u32,
                    Encoding::Utf16 => one.len_utf16() as u32,
                    Encoding::Utf32 => 1,
                };
            }
        }
        all.push((text.len(), at));
        all
    }

    /// Compares every position of a text that an editor has open, and of the
    /// same text as a file that it has not.
    fn compare(text: &str) {
        let mut sources = SourceDb::new();
        let file = sources.add("a.ryo", text).unwrap();
        let file = sources.file(file);
        let mark = text.len() - file.text().len();
        for encoding in [Encoding::Utf8, Encoding::Utf16] {
            let open = Lines::new(file, true, encoding);
            for (offset, position) in counted(text, encoding) {
                if let Some(offset) = offset.checked_sub(mark) {
                    assert_eq!(open.position(offset as u32), position, "{text:?} {offset}");
                }
            }
            let closed = Lines::new(file, false, encoding);
            for (offset, position) in counted(file.text(), encoding) {
                let found = closed.position(offset as u32);
                assert_eq!(found, position, "{text:?} {offset}, on disk");
            }
        }
    }

    #[test]
    fn a_line_ends_at_each_of_the_three_ends() {
        let mut sources = SourceDb::new();
        let file = sources.add("a.ryo", "a\nb\r\nc\rd").unwrap();
        let lines = Lines::new(sources.file(file), true, Encoding::Utf16);
        let at = |offset| {
            let Position { line, character } = lines.position(offset);
            (line, character)
        };
        assert_eq!(at(0), (0, 0));
        assert_eq!(at(1), (0, 1));
        assert_eq!(at(2), (1, 0));
        // Between the CR and the LF of one end.
        assert_eq!(at(4), (1, 2));
        assert_eq!(at(5), (2, 0));
        assert_eq!(at(7), (3, 0));
        assert_eq!(at(8), (3, 1));
        assert_eq!(at(99), (3, 1));
    }

    #[test]
    fn the_encoding_decides_what_a_column_counts() {
        let mut sources = SourceDb::new();
        let file = sources.add("a.ryo", "é\u{1F600}x").unwrap();
        let file = sources.file(file);
        let column = |encoding| Lines::new(file, true, encoding).position(6).character;
        assert_eq!(column(Encoding::Utf8), 6);
        assert_eq!(column(Encoding::Utf16), 3);
        // Inside of the second character.
        let inside = Lines::new(file, true, Encoding::Utf16).position(4);
        assert_eq!(inside.character, 1);
    }

    #[test]
    fn the_mark_counts_on_the_first_line_of_an_open_document_alone() {
        let mut sources = SourceDb::new();
        let file = sources.add("a.ryo", "\u{feff}ab\nc").unwrap();
        let file = sources.file(file);
        let column = |open, encoding, offset| {
            let lines = Lines::new(file, open, encoding);
            lines.position(offset).character
        };
        assert_eq!(column(true, Encoding::Utf16, 0), 1);
        assert_eq!(column(true, Encoding::Utf8, 0), 3);
        assert_eq!(column(true, Encoding::Utf8, 2), 5);
        assert_eq!(column(true, Encoding::Utf8, 3), 0);
        assert_eq!(column(false, Encoding::Utf16, 0), 0);
        assert_eq!(column(false, Encoding::Utf8, 0), 0);
    }

    #[test]
    fn every_text_of_a_few_odd_characters_counts_as_the_model_does() {
        let odd = ["a", "\r", "\n", "é", "\u{1F600}", "\u{feff}"];
        for length in 0..6 {
            for mut number in 0..odd.len().pow(length) {
                let mut text = String::new();
                for _ in 0..length {
                    text.push_str(odd[number % odd.len()]);
                    number /= odd.len();
                }
                compare(&text);
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 2 * ProptestConfig::default().cases,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        #[test]
        fn a_random_text_counts_as_the_model_does(
            text in "\u{feff}?([a-c \r\n\u{e9}\u{4e2d}\u{1F600}\u{feff}]|\r\n){0,200}",
        ) {
            compare(&text);
        }
    }
}
