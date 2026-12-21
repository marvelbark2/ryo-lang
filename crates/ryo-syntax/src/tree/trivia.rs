//! Trivia: the white space, line terminators and comments between tokens.

use ryo_base::TextRange;

/// The kind of one piece of trivia.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TriviaKind {
    /// A run of spaces and tabs (§2.1(4)).
    Whitespace,
    /// One line terminator: `\n` or `\r\n` (§2.1(2)).
    LineEnd,
    /// A `//` comment up to, not including, its line terminator (§2.3(1)).
    Comment,
    /// A `///` comment that did not become a `DOC` token (§2.3(2)).
    DocComment,
}

/// One piece of trivia with its range in the tree's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TriviaPiece {
    /// What the piece is.
    pub kind: TriviaKind,
    /// Where it is.
    pub range: TextRange,
}

/// Whether `text` consists only of trivia: spaces, tabs, line terminators
/// (`\n` or `\r\n`) and `//` comments, a comment running up to the next
/// `\n` or `\r`. The gap before every token of a tree satisfies this. A
/// `\r` that no `\n` follows is never trivia, also inside a comment; the
/// lexer makes it an `ERROR_TOKEN` (see [`crate::token`], item 8).
#[must_use]
pub fn is_trivia(text: &str) -> bool {
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b' ' | b'\t' | b'\n' => i += 1,
            b'\r' if b.get(i + 1) == Some(&b'\n') => i += 2,
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' && b[i] != b'\r' {
                    i += 1;
                }
            }
            _ => return false,
        }
    }
    true
}

/// The pieces of the trivia `text`, which begins at offset `base` of the
/// tree's text. Stops at the first byte that is not trivia.
pub fn trivia_pieces(text: &str, base: u32) -> TriviaPieces<'_> {
    TriviaPieces { text, pos: 0, base }
}

/// An iterator over the pieces of a run of trivia; see [`trivia_pieces`].
#[derive(Clone, Debug)]
pub struct TriviaPieces<'a> {
    text: &'a str,
    pos: usize,
    base: u32,
}

impl Iterator for TriviaPieces<'_> {
    type Item = TriviaPiece;

    fn next(&mut self) -> Option<TriviaPiece> {
        let b = self.text.as_bytes();
        let start = self.pos;
        let kind = match *b.get(start)? {
            b' ' | b'\t' => {
                while self.pos < b.len() && matches!(b[self.pos], b' ' | b'\t') {
                    self.pos += 1;
                }
                TriviaKind::Whitespace
            }
            b'\n' => {
                self.pos += 1;
                TriviaKind::LineEnd
            }
            b'\r' if b.get(start + 1) == Some(&b'\n') => {
                self.pos += 2;
                TriviaKind::LineEnd
            }
            b'/' if b.get(start + 1) == Some(&b'/') => {
                while self.pos < b.len() && b[self.pos] != b'\n' && b[self.pos] != b'\r' {
                    self.pos += 1;
                }
                if b.get(start + 2) == Some(&b'/') {
                    TriviaKind::DocComment
                } else {
                    TriviaKind::Comment
                }
            }
            _ => return None,
        };
        let range = TextRange::new(self.base + start as u32, self.base + self.pos as u32);
        Some(TriviaPiece { kind, range })
    }
}

/// The length of the trailing trivia of the token before the gap `gap`,
/// which begins at offset `start` of the tree's text `text` (see
/// [`crate::tree::SyntaxToken::trailing_trivia`]): zero when the gap begins
/// a line, that is at the start of the text or right after a line
/// terminator (the byte before the gap is the last byte of the previous
/// token's text, since only `EOF`, the last token, has empty text);
/// otherwise the part of the gap before its first line terminator.
pub(crate) fn trailing_len(text: &str, start: u32, gap: &str) -> usize {
    match start.checked_sub(1) {
        Some(before) if text.as_bytes()[before as usize] != b'\n' => {
            gap.find(['\n', '\r']).unwrap_or(gap.len())
        }
        _ => 0,
    }
}
