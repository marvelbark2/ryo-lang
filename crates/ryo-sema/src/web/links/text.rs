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

/// Whether the piece leads nowhere, whatever a route has in its place: it is
/// empty, `.` or `..`.
pub(super) fn fits_nothing(piece: Piece<'_>) -> bool {
    piece == Piece::Literal("") || is_dots(piece)
}

/// Whether the piece is `.` or `..`.
fn is_dots(piece: Piece<'_>) -> bool {
    matches!(piece, Piece::Literal("." | ".."))
}

#[cfg(test)]
mod tests {
    use super::Written;
    use crate::web::routes::Piece;
    use std::borrow::Cow;

    /// A character, or a hole.
    type Atom = Option<char>;

    /// The segments of a path, each as what it is made of: `None` if it is
    /// none, and no segment for `/` alone.
    fn segments(own: &[Atom]) -> Option<Vec<Vec<Atom>>> {
        let [Some('/'), rest @ ..] = own else {
            return None;
        };
        let has = |one: char| own.contains(&Some(one));
        if rest.first() == Some(&Some('/')) || has('#') || has('\\') {
            return None;
        }
        let end = rest.iter().position(|&atom| atom == Some('?'));
        let path = &rest[..end.unwrap_or(rest.len())];
        if path.is_empty() {
            return Some(Vec::new());
        }
        let all: Vec<Vec<Atom>> = path
            .split(|&atom| atom == Some('/'))
            .map(<[Atom]>::to_vec)
            .collect();
        let is_mixed = |one: &Vec<Atom>| one.len() > 1 && one.contains(&None);
        (!all.iter().any(is_mixed)).then_some(all)
    }

    #[test]
    fn every_short_text_is_split_as_it_is_written() {
        const LONGEST: usize = 7;
        const ATOMS: [Atom; 8] = [
            Some('/'),
            Some('?'),
            Some('#'),
            Some('\\'),
            Some('.'),
            Some('a'),
            Some('é'),
            None,
        ];
        let mut count = 0;
        for length in 0..=LONGEST {
            for n in 0..ATOMS.len().pow(length as u32) {
                let own: Vec<Atom> = (0..length)
                    .map(|at| ATOMS[n / ATOMS.len().pow(at as u32) % ATOMS.len()])
                    .collect();
                let mut text = String::new();
                let mut holes = Vec::new();
                for atom in &own {
                    match atom {
                        Some(one) => text.push(*one),
                        None => holes.push(text.len()),
                    }
                }
                let written = Written {
                    text: Cow::Owned(text),
                    holes,
                };
                let path = written.path();
                let expected = segments(&own);
                let found = path.as_ref().map(|path| {
                    path.pieces
                        .iter()
                        .map(|piece| match piece {
                            Piece::Literal(text) => text.chars().map(Some).collect(),
                            Piece::Hole => vec![None],
                        })
                        .collect::<Vec<Vec<Atom>>>()
                });
                assert_eq!(found, expected, "{own:?}");
                count += usize::from(expected.is_some());
                let (Some(path), Some(all)) = (path, expected) else {
                    continue;
                };
                let has = |one: &[Atom]| all.iter().any(|own| own == one);
                let dot = Some('.');
                assert_eq!(path.has_dots(), has(&[dot]) || has(&[dot, dot]), "{own:?}");
                assert_eq!(path.has_hole, has(&[None]), "{own:?}");
                let before = own.split(|&atom| atom == Some('?')).next();
                let before = before.unwrap_or_default().iter().flatten();
                assert_eq!(path.text, before.collect::<String>(), "{own:?}");
            }
        }
        assert!(count > 20_000, "{count} of them are paths");
    }
}
