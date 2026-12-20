//! Ranges that name their file.

use crate::{FileId, TextRange};
use std::fmt;

/// A range of bytes in one source file.
///
/// **Why a span names its file.** Diagnostics point into any file of a
/// package, `ryo.toml` included, and a related range or an edit often points
/// into a file other than the primary one; a span that carries its file can
/// be passed anywhere without a separate "current file". A [`FileId`] is the
/// file's index in its [`crate::SourceDb`], so naming the file costs 4 bytes.
///
/// **Why small.** Every token, tree node and checked expression carries a
/// span, so a `Span` is `Copy` and 12 bytes, and `Option<Span>` is 12 bytes
/// too (a `FileId` is never zero inside). There is deliberately no "dummy"
/// span: something without a source position holds `Option<Span>`.
///
/// Spans order by file (in the order files were added to the database), then
/// by range. To order diagnostics for output, use
/// [`crate::sort_diagnostics`], which orders files by name.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Span {
    /// The file the range is in.
    pub file: FileId,
    /// The range of bytes within the file's text.
    pub range: TextRange,
}

const _: () = assert!(std::mem::size_of::<Span>() == 12);
const _: () = assert!(std::mem::size_of::<Option<Span>>() == 12);

impl Span {
    /// The span of `range` in `file`.
    #[inline]
    #[must_use]
    pub const fn new(file: FileId, range: TextRange) -> Span {
        Span { file, range }
    }

    /// The empty span at `offset` in `file`.
    #[inline]
    #[must_use]
    pub const fn empty(file: FileId, offset: u32) -> Span {
        Span {
            file,
            range: TextRange::empty(offset),
        }
    }

    /// The first offset of the span.
    #[inline]
    #[must_use]
    pub const fn start(self) -> u32 {
        self.range.start()
    }

    /// The offset just past the span.
    #[inline]
    #[must_use]
    pub const fn end(self) -> u32 {
        self.range.end()
    }

    /// The number of bytes in the span.
    #[inline]
    #[must_use]
    pub const fn len(self) -> u32 {
        self.range.len()
    }

    /// Whether the span holds no byte.
    #[inline]
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.range.is_empty()
    }

    /// The smallest span covering both spans, which must be in one file.
    ///
    /// # Panics
    ///
    /// If the spans are in different files: covering them is a defect of
    /// the caller, and answering with either file would hide it.
    #[inline]
    #[must_use]
    pub fn cover(self, other: Span) -> Span {
        assert_eq!(
            self.file, other.file,
            "Span::cover: spans in different files"
        );
        Span {
            file: self.file,
            range: self.range.cover(other.range),
        }
    }

    /// Whether `other` is in the same file and lies entirely within this span.
    #[inline]
    #[must_use]
    pub fn contains_span(self, other: Span) -> bool {
        self.file == other.file && self.range.contains_range(other.range)
    }
}

impl fmt::Debug for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Span({}, {:?})", self.file.index(), self.range)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SourceDb;

    fn two_files() -> (FileId, FileId) {
        let mut db = SourceDb::new();
        let a = db.add("a.ryo", "0123456789").unwrap();
        let b = db.add("b.ryo", "0123456789").unwrap();
        (a, b)
    }

    #[test]
    fn spans_are_small_and_shareable() {
        fn send_sync<T: Send + Sync + Copy>() {}
        send_sync::<Span>();
        assert_eq!(std::mem::size_of::<Span>(), 12);
        assert_eq!(std::mem::size_of::<Option<Span>>(), 12);
    }

    #[test]
    fn cover_and_contain() {
        let (a, b) = two_files();
        let s = Span::new(a, TextRange::new(2, 4));
        let t = Span::new(a, TextRange::new(6, 8));
        assert_eq!(s.cover(t), Span::new(a, TextRange::new(2, 8)));
        assert!(s.cover(t).contains_span(t));
        assert!(!s.contains_span(Span::new(b, TextRange::new(2, 3))));
        assert_eq!((s.start(), s.end(), s.len()), (2, 4, 2));
        assert!(Span::empty(a, 3).is_empty());
        assert_eq!(format!("{s:?}"), "Span(0, 2..4)");
    }

    #[test]
    #[should_panic(expected = "different files")]
    fn covering_two_files_panics() {
        let (a, b) = two_files();
        let _ = Span::empty(a, 0).cover(Span::empty(b, 0));
    }
}
