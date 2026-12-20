//! Lines and columns of a text, in UTF-8, UTF-16 or UTF-32 units.

use crate::TextRange;
use std::fmt;

/// The unit in which a [`Position`]'s column counts.
///
/// **Why three.** Offsets are bytes (UTF-8). The Language Server Protocol
/// counts columns in UTF-16 code units unless client and server agree on
/// UTF-8 or UTF-32 (`positionEncoding`, LSP 3.17), and a human counts
/// characters, which is UTF-32. The editor server negotiates one of the three
/// and converts with the same index as everyone else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Encoding {
    /// Columns count bytes.
    Utf8,
    /// Columns count UTF-16 code units: a character outside the Basic
    /// Multilingual Plane counts 2.
    Utf16,
    /// Columns count Unicode scalar values (characters).
    Utf32,
}

/// A line and a column, both counted from 0; the column's unit is the
/// [`Encoding`] it was computed in.
///
/// This is the shape of an LSP position. Tools that show positions to people
/// add 1 to both (see [`crate::render`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Position {
    /// The line, from 0.
    pub line: u32,
    /// The column within the line, from 0.
    pub column: u32,
}

impl Position {
    /// The position at `line` and `column`.
    #[inline]
    #[must_use]
    pub const fn new(line: u32, column: u32) -> Position {
        Position { line, column }
    }
}

/// Why an offset or a position does not name a place in the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PositionError {
    /// The offset is past the end of the text.
    OffsetOutOfBounds {
        /// The offset.
        offset: u32,
        /// The length of the text.
        len: u32,
    },
    /// The offset falls inside the UTF-8 encoding of a character.
    NotCharBoundary {
        /// The offset.
        offset: u32,
    },
    /// The line does not exist.
    LineOutOfBounds {
        /// The line.
        line: u32,
        /// How many lines the text has.
        line_count: u32,
    },
    /// The column is past the end of the line.
    ColumnOutOfBounds {
        /// The line.
        line: u32,
        /// The column.
        column: u32,
    },
    /// The column falls inside a character: inside its UTF-8 bytes, or
    /// between the two UTF-16 code units of a surrogate pair.
    InsideCharacter {
        /// The line.
        line: u32,
        /// The column.
        column: u32,
    },
}

impl fmt::Display for PositionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            PositionError::OffsetOutOfBounds { offset, len } => {
                write!(
                    f,
                    "offset {offset} is past the end of a text of {len} bytes"
                )
            }
            PositionError::NotCharBoundary { offset } => {
                write!(f, "offset {offset} falls inside a character")
            }
            PositionError::LineOutOfBounds { line, line_count } => {
                write!(
                    f,
                    "line {line} does not exist in a text of {line_count} lines"
                )
            }
            PositionError::ColumnOutOfBounds { line, column } => {
                write!(f, "column {column} is past the end of line {line}")
            }
            PositionError::InsideCharacter { line, column } => {
                write!(f, "column {column} of line {line} falls inside a character")
            }
        }
    }
}

impl std::error::Error for PositionError {}

/// Where a column lands within a line, before bounds are applied.
enum Landing {
    /// At this offset (as `u64`, since a column from an editor may be huge).
    At(u64),
    /// Inside the character that starts at this offset.
    Inside(u32),
}

/// The lines of one text and the non-ASCII characters on them, for
/// converting between offsets and [`Position`]s in any [`Encoding`].
///
/// **Line terminators.** A line ends at U+000A, or at U+000D U+000A taken as
/// one terminator (§2.1(2)). A lone U+000D does not end a line: §2.1(2) makes
/// it a compile error, which the lexer reports, and until it is fixed it
/// counts as an ordinary character of its line. (Editors count a lone
/// U+000D as a line break, so on such a file the editor's line numbers past
/// it differ from ours; the file is rejected anyway.) A text with *n*
/// terminators has *n* + 1 lines, the last possibly empty.
///
/// **Columns** count from the start of the line. The positions of a line are
/// the character boundaries from its start up to and including the offset of
/// its terminating U+000A (so the place between U+000D and U+000A has a
/// position too, and every offset converts and converts back). The *content*
/// of a line excludes its terminator; [`LineIndex::offset_clamped`] clamps to
/// the end of the content, as LSP asks.
///
/// **Representation and cost.** The index stores the offset of each line
/// start, a bit per line for CRLF, and, for every non-ASCII character, its
/// offset and running totals of how many fewer UTF-16 and UTF-32 units than
/// bytes the characters before it take. An ASCII text therefore costs 4
/// bytes per line, and a non-ASCII character 12 bytes more. Building is one
/// pass (`memchr` for line feeds, plus one byte scan if the text is not
/// ASCII); every conversion is a few binary searches, O(log n), whatever the
/// encoding. The index does not keep the text.
#[derive(Clone, PartialEq, Eq)]
pub struct LineIndex {
    len: u32,
    line_starts: Vec<u32>,
    crlf: Vec<u64>,
    wide: Vec<u32>,
    less16: Vec<u32>,
    less32: Vec<u32>,
}

impl LineIndex {
    /// Indexes `text`.
    ///
    /// # Panics
    ///
    /// If `text` is longer than `u32::MAX` bytes. [`crate::SourceDb`] never
    /// passes such a text.
    #[must_use]
    pub fn new(text: &str) -> LineIndex {
        let bytes = text.as_bytes();
        let len =
            u32::try_from(bytes.len()).expect("LineIndex::new: text longer than u32::MAX bytes");
        let mut line_starts = vec![0u32];
        let mut crlf: Vec<u64> = Vec::new();
        for i in memchr::memchr_iter(b'\n', bytes) {
            let line = line_starts.len() - 1;
            if i > 0 && bytes[i - 1] == b'\r' {
                let word = line / 64;
                if crlf.len() <= word {
                    crlf.resize(word + 1, 0);
                }
                crlf[word] |= 1 << (line % 64);
            }
            // `i < len <= u32::MAX`, so `i + 1` fits.
            line_starts.push(i as u32 + 1);
        }
        let mut wide = Vec::new();
        let mut less16 = vec![0u32];
        let mut less32 = vec![0u32];
        if !text.is_ascii() {
            let (mut l16, mut l32) = (0u32, 0u32);
            for (i, &b) in bytes.iter().enumerate() {
                // In UTF-8 every byte from 0xC0 up starts a character of 2 to 4 bytes.
                if b >= 0xC0 {
                    let len8: u32 = if b >= 0xF0 {
                        4
                    } else if b >= 0xE0 {
                        3
                    } else {
                        2
                    };
                    l32 += len8 - 1;
                    l16 += if len8 == 4 { 2 } else { len8 - 1 };
                    wide.push(i as u32);
                    less16.push(l16);
                    less32.push(l32);
                }
            }
        }
        LineIndex {
            len,
            line_starts,
            crlf,
            wide,
            less16,
            less32,
        }
    }

    /// The length in bytes of the indexed text.
    #[inline]
    #[must_use]
    pub fn len(&self) -> u32 {
        self.len
    }

    /// Whether the indexed text is empty.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The number of lines; at least 1.
    #[inline]
    #[must_use]
    pub fn line_count(&self) -> u32 {
        self.line_starts.len() as u32
    }

    /// The line that holds `offset`. An offset past the end of the text
    /// counts as on the last line.
    #[inline]
    #[must_use]
    pub fn line_of(&self, offset: u32) -> u32 {
        (self.line_starts.partition_point(|&s| s <= offset) - 1) as u32
    }

    /// The offset at which `line` starts, if the line exists.
    #[inline]
    #[must_use]
    pub fn line_start(&self, line: u32) -> Option<u32> {
        self.line_starts.get(line as usize).copied()
    }

    /// The content of `line`, without its terminator, if the line exists.
    #[must_use]
    pub fn line_range(&self, line: u32) -> Option<TextRange> {
        let start = self.line_start(line)?;
        Some(TextRange::new(start, self.content_end(line as usize)))
    }

    /// `line` with its terminator, if the line exists.
    #[must_use]
    pub fn line_range_with_terminator(&self, line: u32) -> Option<TextRange> {
        let start = self.line_start(line)?;
        let end = self
            .line_starts
            .get(line as usize + 1)
            .copied()
            .unwrap_or(self.len);
        Some(TextRange::new(start, end))
    }

    /// Whether `offset` is at most the length and not inside a character.
    #[must_use]
    pub fn is_char_boundary(&self, offset: u32) -> bool {
        offset <= self.len && self.inside_char(offset).is_none()
    }

    /// The greatest character boundary at or before `offset` (the length of
    /// the text if `offset` is past it).
    #[must_use]
    pub fn floor_char_boundary(&self, offset: u32) -> u32 {
        let offset = offset.min(self.len);
        self.inside_char(offset).unwrap_or(offset)
    }

    /// The position of `offset`, its column counted in `encoding`.
    ///
    /// # Errors
    ///
    /// [`PositionError::OffsetOutOfBounds`] past the end of the text;
    /// [`PositionError::NotCharBoundary`] inside a character.
    pub fn position(&self, offset: u32, encoding: Encoding) -> Result<Position, PositionError> {
        if offset > self.len {
            return Err(PositionError::OffsetOutOfBounds {
                offset,
                len: self.len,
            });
        }
        let before = self.wide_before(offset);
        if before > 0 && self.wide[before - 1] + self.len8(before - 1) > offset {
            return Err(PositionError::NotCharBoundary { offset });
        }
        let line = self.line_of(offset);
        let start = self.line_starts[line as usize];
        let mut column = offset - start;
        if encoding != Encoding::Utf8 {
            let first = self.wide_before(start);
            column -= self.less(encoding, before) - self.less(encoding, first);
        }
        Ok(Position { line, column })
    }

    /// The offset of `position`, whose column counts in `encoding`.
    ///
    /// # Errors
    ///
    /// [`PositionError::LineOutOfBounds`] for a line that does not exist;
    /// [`PositionError::ColumnOutOfBounds`] past the line's last position
    /// (its terminating U+000A); [`PositionError::InsideCharacter`] inside a
    /// character.
    pub fn offset(&self, position: Position, encoding: Encoding) -> Result<u32, PositionError> {
        let Position { line, column } = position;
        let Some(&start) = self.line_starts.get(line as usize) else {
            return Err(PositionError::LineOutOfBounds {
                line,
                line_count: self.line_count(),
            });
        };
        let limit = self.line_limit(line as usize);
        match self.land(start, limit, column, encoding) {
            Landing::At(offset) if offset <= u64::from(limit) => Ok(offset as u32),
            Landing::At(_) => Err(PositionError::ColumnOutOfBounds { line, column }),
            Landing::Inside(_) => Err(PositionError::InsideCharacter { line, column }),
        }
    }

    /// The offset of `position` with the leniency LSP specifies: a line past
    /// the last gives the end of the text, a column past the end of the
    /// line's content gives the end of the content (before its terminator),
    /// and a column inside a character gives the start of that character.
    #[must_use]
    pub fn offset_clamped(&self, position: Position, encoding: Encoding) -> u32 {
        let line = position.line as usize;
        let Some(&start) = self.line_starts.get(line) else {
            return self.len;
        };
        let end = self.content_end(line);
        match self.land(start, end, position.column, encoding) {
            Landing::At(offset) => offset.min(u64::from(end)) as u32,
            Landing::Inside(char_start) => char_start,
        }
    }

    /// Converts `position` from one column encoding to another.
    ///
    /// # Errors
    ///
    /// As [`LineIndex::offset`].
    pub fn convert(
        &self,
        position: Position,
        from: Encoding,
        to: Encoding,
    ) -> Result<Position, PositionError> {
        let offset = self.offset(position, from)?;
        self.position(offset, to)
    }

    /// The number of non-ASCII characters that start before `offset`.
    #[inline]
    fn wide_before(&self, offset: u32) -> usize {
        self.wide.partition_point(|&s| s < offset)
    }

    /// The UTF-8 length of non-ASCII character `k`.
    #[inline]
    fn len8(&self, k: usize) -> u32 {
        self.less32[k + 1] - self.less32[k] + 1
    }

    /// The units fewer than bytes taken by the non-ASCII characters before `k`.
    #[inline]
    fn less(&self, encoding: Encoding, k: usize) -> u32 {
        match encoding {
            Encoding::Utf8 => 0,
            Encoding::Utf16 => self.less16[k],
            Encoding::Utf32 => self.less32[k],
        }
    }

    /// The units non-ASCII character `k` takes.
    #[inline]
    fn width(&self, encoding: Encoding, k: usize) -> u32 {
        let len8 = self.len8(k);
        match encoding {
            Encoding::Utf8 => len8,
            Encoding::Utf16 => {
                if len8 == 4 {
                    2
                } else {
                    1
                }
            }
            Encoding::Utf32 => 1,
        }
    }

    /// The start of the character `offset` falls strictly inside, if any.
    fn inside_char(&self, offset: u32) -> Option<u32> {
        let before = self.wide_before(offset);
        if before == 0 {
            return None;
        }
        let start = self.wide[before - 1];
        (start + self.len8(before - 1) > offset).then_some(start)
    }

    /// The last position of `line`: the offset of its U+000A, or the end of
    /// the text for the last line.
    fn line_limit(&self, line: usize) -> u32 {
        match self.line_starts.get(line + 1) {
            Some(&next) => next - 1,
            None => self.len,
        }
    }

    /// The end of `line`'s content.
    fn content_end(&self, line: usize) -> u32 {
        let limit = self.line_limit(line);
        let crlf = self
            .crlf
            .get(line / 64)
            .is_some_and(|w| (w >> (line % 64)) & 1 == 1);
        if crlf { limit - 1 } else { limit }
    }

    /// Where `column` (in `encoding`) of the line starting at `start` lands,
    /// considering the characters before `limit`. Between non-ASCII
    /// characters every byte is ASCII and takes one unit in every encoding,
    /// which is what makes the arithmetic below exact.
    fn land(&self, start: u32, limit: u32, column: u32, encoding: Encoding) -> Landing {
        if encoding == Encoding::Utf8 {
            let offset = u64::from(start) + u64::from(column);
            if offset <= u64::from(limit)
                && let Some(char_start) = self.inside_char(offset as u32)
            {
                return Landing::Inside(char_start);
            }
            return Landing::At(offset);
        }
        let first = self.wide_before(start);
        let end = self.wide_before(limit);
        let unit_start = |k: usize| {
            (self.wide[k] - start) - (self.less(encoding, k) - self.less(encoding, first))
        };
        // The number of non-ASCII characters of the line that start before `column`.
        let (mut lo, mut hi) = (first, end);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if unit_start(mid) < column {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo == first {
            return Landing::At(u64::from(start) + u64::from(column));
        }
        let k = lo - 1;
        let (begin, width) = (unit_start(k), self.width(encoding, k));
        if column < begin + width {
            return Landing::Inside(self.wide[k]);
        }
        Landing::At(
            u64::from(self.wide[k]) + u64::from(self.len8(k)) + u64::from(column - begin - width),
        )
    }
}

impl fmt::Debug for LineIndex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LineIndex")
            .field("len", &self.len)
            .field("lines", &self.line_starts.len())
            .field("non_ascii_chars", &self.wide.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Encoding::{Utf8, Utf16, Utf32};

    const ENCODINGS: [Encoding; 3] = [Utf8, Utf16, Utf32];

    /// Columns computed from the text itself, the slow and obvious way.
    fn naive_position(text: &str, offset: usize, encoding: Encoding) -> Option<Position> {
        if offset > text.len() || !text.is_char_boundary(offset) {
            return None;
        }
        let before = &text[..offset];
        let line = before.bytes().filter(|&b| b == b'\n').count();
        let start = before.rfind('\n').map_or(0, |i| i + 1);
        let segment = &text[start..offset];
        let column = match encoding {
            Utf8 => segment.len(),
            Utf16 => segment.encode_utf16().count(),
            Utf32 => segment.chars().count(),
        };
        Some(Position::new(line as u32, column as u32))
    }

    const MIXED: &str = "aé€😀b\r\nx\ry\n\n😀😀\tz\n€";

    #[test]
    fn every_offset_converts_like_the_naive_reference_and_back() {
        for text in [MIXED, "", "\n", "abc", "\r\n\r\n", "é", "😀\n", "a\r"] {
            let index = LineIndex::new(text);
            for offset in 0..=text.len() as u32 + 2 {
                for encoding in ENCODINGS {
                    let expected = naive_position(text, offset as usize, encoding);
                    let got = index.position(offset, encoding).ok();
                    assert_eq!(got, expected, "{text:?} offset {offset} {encoding:?}");
                    if let Some(position) = got {
                        assert_eq!(index.offset(position, encoding), Ok(offset));
                    }
                }
                assert_eq!(
                    index.is_char_boundary(offset),
                    (offset as usize) <= text.len() && text.is_char_boundary(offset as usize)
                );
            }
        }
    }

    #[test]
    fn every_position_is_accepted_exactly_when_the_reference_has_it() {
        let index = LineIndex::new(MIXED);
        for encoding in ENCODINGS {
            let valid: Vec<Position> = (0..=MIXED.len())
                .filter_map(|o| naive_position(MIXED, o, encoding))
                .collect();
            for line in 0..index.line_count() + 1 {
                for column in 0..40 {
                    let position = Position::new(line, column);
                    let got = index.offset(position, encoding);
                    assert_eq!(
                        got.is_ok(),
                        valid.contains(&position),
                        "{position:?} {encoding:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn lines_and_terminators() {
        let index = LineIndex::new("ab\r\ncd\ne\rf\n");
        assert_eq!(index.line_count(), 4);
        assert_eq!(index.line_range(0), Some(TextRange::new(0, 2)));
        assert_eq!(
            index.line_range_with_terminator(0),
            Some(TextRange::new(0, 4))
        );
        assert_eq!(index.line_range(1), Some(TextRange::new(4, 6)));
        // A lone CR is not a line terminator (§2.1(2)).
        assert_eq!(index.line_range(2), Some(TextRange::new(7, 10)));
        assert_eq!(index.line_range(3), Some(TextRange::new(11, 11)));
        assert_eq!(index.line_range(4), None);
        assert_eq!(index.line_of(0), 0);
        assert_eq!(index.line_of(3), 0);
        assert_eq!(index.line_of(4), 1);
        assert_eq!(index.line_of(11), 3);
        assert_eq!(index.line_of(99), 3);
        // The place between CR and LF has a position, one past the content.
        assert_eq!(index.position(3, Utf16), Ok(Position::new(0, 3)));
    }

    #[test]
    fn empty_text_and_final_newline() {
        let empty = LineIndex::new("");
        assert!(empty.is_empty());
        assert_eq!(empty.line_count(), 1);
        assert_eq!(empty.position(0, Utf16), Ok(Position::new(0, 0)));
        assert_eq!(empty.offset(Position::new(0, 0), Utf16), Ok(0));
        assert_eq!(
            empty.offset(Position::new(1, 0), Utf16),
            Err(PositionError::LineOutOfBounds {
                line: 1,
                line_count: 1
            })
        );
        let with = LineIndex::new("a\n");
        let without = LineIndex::new("a");
        assert_eq!(with.line_count(), 2);
        assert_eq!(without.line_count(), 1);
        assert_eq!(with.position(2, Utf8), Ok(Position::new(1, 0)));
        assert_eq!(without.position(1, Utf8), Ok(Position::new(0, 1)));
    }

    #[test]
    fn surrogate_pairs_and_multibyte_characters() {
        // "😀" is 4 bytes, 2 UTF-16 units, 1 character; "é" is 2 bytes.
        let index = LineIndex::new("😀é=x");
        assert_eq!(index.position(4, Utf16), Ok(Position::new(0, 2)));
        assert_eq!(index.position(6, Utf16), Ok(Position::new(0, 3)));
        assert_eq!(index.position(6, Utf32), Ok(Position::new(0, 2)));
        assert_eq!(index.position(6, Utf8), Ok(Position::new(0, 6)));
        assert_eq!(
            index.position(2, Utf16),
            Err(PositionError::NotCharBoundary { offset: 2 })
        );
        assert_eq!(
            index.offset(Position::new(0, 1), Utf16),
            Err(PositionError::InsideCharacter { line: 0, column: 1 })
        );
        assert_eq!(
            index.offset(Position::new(0, 5), Utf8),
            Err(PositionError::InsideCharacter { line: 0, column: 5 })
        );
        assert_eq!(index.offset(Position::new(0, 4), Utf16), Ok(7));
        assert_eq!(
            index.convert(Position::new(0, 3), Utf16, Utf32),
            Ok(Position::new(0, 2))
        );
        assert_eq!(index.floor_char_boundary(5), 4);
        assert_eq!(index.floor_char_boundary(99), 8);
    }

    #[test]
    fn errors_past_the_end() {
        let index = LineIndex::new("ab\ncd");
        assert_eq!(
            index.position(6, Utf8),
            Err(PositionError::OffsetOutOfBounds { offset: 6, len: 5 })
        );
        assert_eq!(
            index.offset(Position::new(0, 4), Utf16),
            Err(PositionError::ColumnOutOfBounds { line: 0, column: 4 })
        );
        assert_eq!(
            index.offset(Position::new(0, u32::MAX), Utf16),
            Err(PositionError::ColumnOutOfBounds {
                line: 0,
                column: u32::MAX
            })
        );
        assert!(
            PositionError::OffsetOutOfBounds { offset: 6, len: 5 }
                .to_string()
                .contains("past the end")
        );
    }

    #[test]
    fn clamped_offsets_follow_lsp() {
        let index = LineIndex::new("a😀b\r\ncd");
        // Past the end of the content: the end of the content, before CRLF.
        assert_eq!(index.offset_clamped(Position::new(0, 99), Utf16), 6);
        assert_eq!(index.offset_clamped(Position::new(0, u32::MAX), Utf8), 6);
        // Inside a surrogate pair: the start of the character.
        assert_eq!(index.offset_clamped(Position::new(0, 2), Utf16), 1);
        // A line past the last: the end of the text.
        assert_eq!(index.offset_clamped(Position::new(7, 0), Utf16), 10);
        assert_eq!(index.offset_clamped(Position::new(1, 1), Utf16), 9);
    }

    #[test]
    fn index_memory_is_proportional_to_lines_and_non_ascii_characters() {
        let ascii = LineIndex::new("abc\ndef\n");
        assert!(ascii.wide.is_empty());
        assert_eq!(ascii.line_starts, [0, 4, 8]);
        let text = "é\n".repeat(100);
        let index = LineIndex::new(&text);
        assert_eq!(index.wide.len(), 100);
        assert_eq!(index.line_count(), 101);
        assert_eq!(index.position(297, Utf32), Ok(Position::new(99, 0)));
        assert_eq!(index.position(299, Utf32), Ok(Position::new(99, 1)));
    }

    #[test]
    fn many_crlf_lines_use_every_bit_word() {
        let text = "x\r\n".repeat(200);
        let index = LineIndex::new(&text);
        for line in 0..200 {
            let range = index.line_range(line).expect("line exists");
            assert_eq!(range.len(), 1, "line {line}");
        }
    }
}
