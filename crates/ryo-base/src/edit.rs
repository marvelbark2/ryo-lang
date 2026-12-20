//! Edits and fixes: the rewrites a diagnostic offers, and applying them.

use crate::{FileId, Span, TextRange};
use std::fmt;

/// Replace the text of a span with new text.
///
/// **Why one shape.** An insertion is an edit of an empty span and a
/// deletion an edit with empty replacement, so `ryo fix`, the editor's quick
/// fixes and the formatter's results are all lists of `Edit`. The span names
/// its file, so one fix can change several files (a rename, a moved import).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Edit {
    /// The text to replace.
    pub span: Span,
    /// The new text.
    pub replacement: String,
}

impl Edit {
    /// Replace `span` with `replacement`.
    #[must_use]
    pub fn replace(span: Span, replacement: impl Into<String>) -> Edit {
        Edit {
            span,
            replacement: replacement.into(),
        }
    }

    /// Insert `text` at `offset` of `file`.
    #[must_use]
    pub fn insert(file: FileId, offset: u32, text: impl Into<String>) -> Edit {
        Edit::replace(Span::empty(file, offset), text)
    }

    /// Delete `span`.
    #[must_use]
    pub fn delete(span: Span) -> Edit {
        Edit::replace(span, String::new())
    }
}

/// Whether a fix may be applied without a person looking at it.
///
/// **Why.** `ryo fix` applies fixes mechanically (§29.2), so it must apply
/// only those that cannot change what the program means beyond what the
/// diagnostic describes; the editor offers every fix as a quick fix, and
/// the person chooses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Applicability {
    /// `ryo fix` applies the fix.
    Automatic,
    /// The fix is offered (as an editor quick fix, or listed by the
    /// terminal renderer) but never applied without a person choosing it.
    Manual,
}

/// One rewrite a diagnostic offers: a title and the edits that together
/// make it.
///
/// **Why grouped.** A diagnostic may offer alternatives ("add `?`" or "wrap
/// in `try`"), each made of several edits that must be applied together or
/// not at all. A fix is that unit; its edits must not overlap.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Fix {
    /// What the fix does, in a few words, as an editor shows it.
    pub title: String,
    /// Whether `ryo fix` applies it.
    pub applicability: Applicability,
    /// The edits, in any order.
    pub edits: Vec<Edit>,
}

impl Fix {
    /// A fix that `ryo fix` applies.
    #[must_use]
    pub fn automatic(title: impl Into<String>, edits: Vec<Edit>) -> Fix {
        Fix {
            title: title.into(),
            applicability: Applicability::Automatic,
            edits,
        }
    }

    /// A fix that is only offered.
    #[must_use]
    pub fn manual(title: impl Into<String>, edits: Vec<Edit>) -> Fix {
        Fix {
            title: title.into(),
            applicability: Applicability::Manual,
            edits,
        }
    }
}

/// Why a set of edits cannot be applied to a text.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EditError {
    /// An edit ends past the end of the text.
    OutOfBounds {
        /// The edit's range.
        range: TextRange,
        /// The text's length.
        len: u32,
    },
    /// An edit starts or ends inside a character.
    NotCharBoundary {
        /// The offending offset.
        offset: u32,
    },
    /// Two edits overlap.
    Overlap {
        /// The edit that comes first in the text.
        first: TextRange,
        /// The edit that overlaps it.
        second: TextRange,
    },
    /// An edit names a file that is not in the source database.
    UnknownFile,
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EditError::OutOfBounds { range, len } => {
                write!(
                    f,
                    "the edit at {range:?} ends past the end of a text of {len} bytes"
                )
            }
            EditError::NotCharBoundary { offset } => {
                write!(
                    f,
                    "an edit boundary at offset {offset} falls inside a character"
                )
            }
            EditError::Overlap { first, second } => {
                write!(f, "the edits at {first:?} and {second:?} overlap")
            }
            EditError::UnknownFile => {
                write!(f, "the edit names a file that is not in the database")
            }
        }
    }
}

impl std::error::Error for EditError {}

/// An [`EditError`] in a named file, from [`crate::SourceDb::apply_edits`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEditError {
    /// The file whose edits failed.
    pub file: FileId,
    /// Why.
    pub error: EditError,
}

impl fmt::Display for FileEditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.file, self.error)
    }
}

impl std::error::Error for FileEditError {}

/// Applies `edits` (ranges of `text`, with their replacements) to `text`
/// and returns the new text.
///
/// The edits may come in any order. They are applied in order of their
/// ranges (start, then end); edits at the same position keep the order in
/// which they were given, so several insertions at one offset appear in
/// that order, and an insertion at the start of a replaced range goes before
/// the replacement. Two edits overlap, and are refused, when one starts
/// before the other ends: replacements that share bytes, or an insertion
/// strictly inside a replaced range. Edits that only touch are fine.
///
/// Costs O(k log k) for k edits plus one pass over the text.
///
/// # Errors
///
/// [`EditError::OutOfBounds`], [`EditError::NotCharBoundary`],
/// [`EditError::Overlap`].
pub fn apply_edits(text: &str, edits: &[(TextRange, &str)]) -> Result<String, EditError> {
    let len = u32::try_from(text.len()).unwrap_or(u32::MAX);
    let mut order: Vec<usize> = (0..edits.len()).collect();
    order.sort_by_key(|&i| edits[i].0);
    let mut grow = 0usize;
    let mut previous: Option<TextRange> = None;
    for &i in &order {
        let (range, replacement) = edits[i];
        if range.end() > len {
            return Err(EditError::OutOfBounds { range, len });
        }
        for offset in [range.start(), range.end()] {
            if !text.is_char_boundary(offset as usize) {
                return Err(EditError::NotCharBoundary { offset });
            }
        }
        if let Some(first) = previous
            && range.start() < first.end()
        {
            return Err(EditError::Overlap {
                first,
                second: range,
            });
        }
        previous = Some(range);
        grow += replacement.len();
    }
    let mut out = String::with_capacity(text.len() + grow);
    let mut at = 0usize;
    for &i in &order {
        let (range, replacement) = edits[i];
        out.push_str(&text[at..range.start() as usize]);
        out.push_str(replacement);
        at = range.end() as usize;
    }
    out.push_str(&text[at..]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(start: u32, end: u32) -> TextRange {
        TextRange::new(start, end)
    }

    #[test]
    fn edits_apply_in_range_order() {
        let text = "let x = 1";
        let edits = [(r(8, 9), "2"), (r(4, 5), "y"), (r(0, 0), "// a\n")];
        assert_eq!(apply_edits(text, &edits), Ok("// a\nlet y = 2".to_owned()));
        assert_eq!(apply_edits(text, &[]), Ok(text.to_owned()));
    }

    #[test]
    fn insertions_at_one_offset_keep_their_order() {
        let edits = [
            (r(1, 1), "b"),
            (r(1, 1), "c"),
            (r(1, 2), "X"),
            (r(0, 1), ""),
        ];
        // "a" deleted, then "b" and "c" inserted before the replacement of "-".
        assert_eq!(apply_edits("a-z", &edits), Ok("bcXz".to_owned()));
    }

    #[test]
    fn touching_edits_are_fine_and_overlaps_are_refused() {
        assert_eq!(
            apply_edits("abcd", &[(r(0, 2), "X"), (r(2, 4), "Y")]),
            Ok("XY".to_owned())
        );
        assert_eq!(
            apply_edits("abcd", &[(r(1, 3), "X"), (r(0, 2), "Y")]),
            Err(EditError::Overlap {
                first: r(0, 2),
                second: r(1, 3)
            })
        );
        assert_eq!(
            apply_edits("abcd", &[(r(0, 3), "X"), (r(2, 2), "Y")]),
            Err(EditError::Overlap {
                first: r(0, 3),
                second: r(2, 2)
            })
        );
    }

    #[test]
    fn edits_must_lie_on_character_boundaries_within_the_text() {
        assert_eq!(
            apply_edits("ab", &[(r(1, 3), "")]),
            Err(EditError::OutOfBounds {
                range: r(1, 3),
                len: 2
            })
        );
        assert_eq!(
            apply_edits("é", &[(r(1, 2), "")]),
            Err(EditError::NotCharBoundary { offset: 1 })
        );
        assert_eq!(apply_edits("é", &[(r(0, 2), "e")]), Ok("e".to_owned()));
    }

    #[test]
    fn fix_constructors() {
        let mut db = crate::SourceDb::new();
        let file = db.add("a.ryo", "x").unwrap();
        let fix = Fix::automatic("rename", vec![Edit::replace(Span::empty(file, 0), "y")]);
        assert_eq!(fix.applicability, Applicability::Automatic);
        assert_eq!(
            Fix::manual("m", vec![]).applicability,
            Applicability::Manual
        );
        assert_eq!(Edit::delete(Span::empty(file, 0)).replacement, "");
        assert_eq!(Edit::insert(file, 1, "z").span, Span::empty(file, 1));
    }
}
