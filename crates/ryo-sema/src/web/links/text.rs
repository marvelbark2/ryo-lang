//! The text of a literal with its holes, and the segments of a path in it.

use crate::hir::{Literal, LiteralKind, TemplatePart, Value};
use crate::web::routes::Piece;
use ryo_syntax::lex::{StringPiece, raw_string_value, string_value, template_value};
use std::borrow::Cow;

/// What a literal says. A hole is kept as the place in the text at which it
/// stands, for there is no character that no text has.
pub(super) struct Written<'b> {
    pub(super) text: Cow<'b, str>,
    /// In order; several may be at one place.
    pub(super) holes: Vec<usize>,
}

impl<'b> Written<'b> {
    /// The text of a literal without holes; `None` for one of another kind.
    pub(super) fn of_literal(literal: &'b Literal) -> Option<Written<'b>> {
        let read = match literal.kind {
            LiteralKind::Str => string_value,
            LiteralKind::RawStr => raw_string_value,
            _ => return None,
        };
        let text = match &literal.value {
            Some(Value::Text(text)) => Cow::Borrowed(&**text),
            _ => read(&literal.text),
        };
        Some(Written {
            text,
            holes: Vec::new(),
        })
    }

    /// The text of one with holes.
    pub(super) fn of_parts(parts: &'b [TemplatePart]) -> Written<'b> {
        let mut text = String::new();
        let mut holes = Vec::new();
        // How a piece is read depends on those before it (§2.7).
        let pieces: Vec<StringPiece<&str>> = parts
            .iter()
            .map(|part| match part {
                TemplatePart::Text(text) => StringPiece::Text(&*text.text),
                TemplatePart::Hole(_) => StringPiece::Hole,
            })
            .collect();
        for (part, read) in parts.iter().zip(template_value(&pieces)) {
            match (part, read) {
                (TemplatePart::Text(own), StringPiece::Text(read)) => {
                    text.push_str(own.value.as_deref().unwrap_or(&read));
                }
                _ => holes.push(text.len()),
            }
        }
        Written {
            text: Cow::Owned(text),
            holes,
        }
    }

    /// The text before the first hole.
    pub(super) fn start(&self) -> &str {
        &self.text[..self.holes.first().copied().unwrap_or(self.text.len())]
    }

    /// Whether there is a hole at one of these places, both ends included.
    pub(super) fn has_hole(&self, from: usize, to: usize) -> bool {
        let first = self.holes.partition_point(|&hole| hole < from);
        self.holes.get(first).is_some_and(|&hole| hole <= to)
    }

    /// Its path; `None` if the text is no path, or has a segment that is part
    /// text and part hole. T-SE-08 reports both (§13.5(2)).
    pub(super) fn path(&self) -> Option<Path<'_>> {
        let is_path = self.start().starts_with('/')
            && !self.start().starts_with("//")
            && !self.text.contains(['#', '\\']);
        if !is_path {
            return None;
        }
        // What is behind the first `?` is no part of it, whatever it says.
        let text = self.text.split('?').next().unwrap_or_default();
        let count = self.holes.partition_point(|&hole| hole <= text.len());
        let mut pieces = Vec::new();
        if (text, count) == ("/", 0) {
            return Some(Path {
                text,
                pieces,
                has_hole: false,
            });
        }
        let mut holes = self.holes[..count].iter().peekable();
        let mut start = 1;
        for segment in text[1..].split('/') {
            let end = start + segment.len();
            let mut own = 0;
            while holes.next_if(|&&hole| hole <= end).is_some() {
                own += 1;
            }
            pieces.push(match own {
                0 => Piece::Literal(segment),
                1 if segment.is_empty() => Piece::Hole,
                _ => return None,
            });
            start = end + 1;
        }
        Some(Path {
            text,
            pieces,
            has_hole: count > 0,
        })
    }
}

/// The path of a literal, without the query.
pub(super) struct Path<'w> {
    /// Without its holes.
    text: &'w str,
    /// None for `/`.
    pub(super) pieces: Vec<Piece<'w>>,
    has_hole: bool,
}

impl<'w> Path<'w> {
    /// What stands behind `/assets/`, where nothing in the path is a hole.
    pub(super) fn below_assets(&self) -> Option<&'w str> {
        let text = self.text;
        text.strip_prefix("/assets/").filter(|_| !self.has_hole)
    }

    /// Whether a segment is `.` or `..`. No request has one when its route is
    /// looked for.
    pub(super) fn has_dots(&self) -> bool {
        self.pieces.iter().any(|piece| is_dots(*piece))
    }
}

/// Whether the piece is `.` or `..`.
pub(super) fn is_dots(piece: Piece<'_>) -> bool {
    matches!(piece, Piece::Literal("." | ".."))
}
