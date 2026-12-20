//! Byte ranges within one text.

use std::fmt;
use std::ops::Range;

/// A range of byte offsets `start..end` within one text, `start <= end`.
///
/// **Why bytes and `u32`.** The lexer works over bytes, Rust strings are
/// sliced by bytes, and an edit applies at byte offsets, so a byte offset is
/// the one unit that needs no conversion on the hot paths; lines and columns
/// are derived from it when a human or an editor needs them (see
/// [`crate::LineIndex`]). Thirty-two bits cover any file the source database
/// accepts ([`crate::MAX_FILE_LEN`]) and keep a [`crate::Span`] at 12 bytes,
/// which matters because every token and tree node carries one.
///
/// The invariant `start <= end` is checked on construction and cannot be
/// broken afterwards, since the fields are private. Ordering is by `start`,
/// then `end`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TextRange {
    start: u32,
    end: u32,
}

impl TextRange {
    /// The range `start..end`.
    ///
    /// # Panics
    ///
    /// If `start > end`: such a range is a defect of the caller.
    #[inline]
    #[must_use]
    pub const fn new(start: u32, end: u32) -> TextRange {
        assert!(start <= end, "TextRange::new: start is after end");
        TextRange { start, end }
    }

    /// The empty range at `offset`, for an insertion point or a position.
    #[inline]
    #[must_use]
    pub const fn empty(offset: u32) -> TextRange {
        TextRange {
            start: offset,
            end: offset,
        }
    }

    /// The range of `len` bytes starting at `start`.
    ///
    /// # Panics
    ///
    /// If `start + len` overflows `u32`.
    #[inline]
    #[must_use]
    pub const fn at(start: u32, len: u32) -> TextRange {
        match start.checked_add(len) {
            Some(end) => TextRange { start, end },
            None => panic!("TextRange::at: the end overflows u32"),
        }
    }

    /// The first offset of the range.
    #[inline]
    #[must_use]
    pub const fn start(self) -> u32 {
        self.start
    }

    /// The offset just past the range.
    #[inline]
    #[must_use]
    pub const fn end(self) -> u32 {
        self.end
    }

    /// The number of bytes in the range.
    #[inline]
    #[must_use]
    pub const fn len(self) -> u32 {
        self.end - self.start
    }

    /// Whether the range holds no byte.
    #[inline]
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.start == self.end
    }

    /// Whether `offset` is one of the bytes of the range (`start <= offset < end`).
    #[inline]
    #[must_use]
    pub const fn contains(self, offset: u32) -> bool {
        self.start <= offset && offset < self.end
    }

    /// Whether `offset` lies within the range or at its end
    /// (`start <= offset <= end`), as a cursor touching the range does.
    #[inline]
    #[must_use]
    pub const fn touches(self, offset: u32) -> bool {
        self.start <= offset && offset <= self.end
    }

    /// Whether `other` lies entirely within this range.
    #[inline]
    #[must_use]
    pub const fn contains_range(self, other: TextRange) -> bool {
        self.start <= other.start && other.end <= self.end
    }

    /// The smallest range that covers both ranges.
    #[inline]
    #[must_use]
    pub const fn cover(self, other: TextRange) -> TextRange {
        TextRange {
            start: if self.start < other.start {
                self.start
            } else {
                other.start
            },
            end: if self.end > other.end {
                self.end
            } else {
                other.end
            },
        }
    }

    /// The bytes both ranges hold, if the ranges meet; two ranges that only
    /// touch give an empty range at the meeting point.
    #[inline]
    #[must_use]
    pub fn intersect(self, other: TextRange) -> Option<TextRange> {
        let start = self.start.max(other.start);
        let end = self.end.min(other.end);
        (start <= end).then_some(TextRange { start, end })
    }

    /// The range as `usize` offsets, for slicing a `str`.
    #[inline]
    #[must_use]
    pub const fn to_usize(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }
}

impl From<TextRange> for Range<usize> {
    #[inline]
    fn from(r: TextRange) -> Range<usize> {
        r.to_usize()
    }
}

impl fmt::Debug for TextRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}..{}", self.start, self.end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basics() {
        let r = TextRange::new(3, 7);
        assert_eq!((r.start(), r.end(), r.len()), (3, 7, 4));
        assert!(!r.is_empty());
        assert!(r.contains(3) && r.contains(6) && !r.contains(7) && !r.contains(2));
        assert!(r.touches(7) && !r.touches(8));
        assert!(TextRange::empty(5).is_empty());
        assert_eq!(TextRange::at(2, 3), TextRange::new(2, 5));
        assert_eq!(format!("{r:?}"), "3..7");
        assert_eq!(Range::<usize>::from(r), 3..7);
        assert_eq!(&"0123456789"[r.to_usize()], "3456");
    }

    #[test]
    fn cover_and_intersect() {
        let a = TextRange::new(2, 5);
        let b = TextRange::new(4, 9);
        assert_eq!(a.cover(b), TextRange::new(2, 9));
        assert_eq!(b.cover(a), TextRange::new(2, 9));
        assert_eq!(a.intersect(b), Some(TextRange::new(4, 5)));
        assert_eq!(a.intersect(TextRange::new(5, 6)), Some(TextRange::empty(5)));
        assert_eq!(a.intersect(TextRange::new(6, 7)), None);
        assert!(TextRange::new(0, 10).contains_range(a));
        assert!(!a.contains_range(b));
    }

    #[test]
    fn ordering_is_by_start_then_end() {
        let mut v = vec![
            TextRange::new(4, 5),
            TextRange::new(1, 9),
            TextRange::new(1, 2),
        ];
        v.sort();
        assert_eq!(
            v,
            [
                TextRange::new(1, 2),
                TextRange::new(1, 9),
                TextRange::new(4, 5)
            ]
        );
    }

    #[test]
    #[should_panic(expected = "start is after end")]
    fn reversed_range_panics() {
        let _ = TextRange::new(5, 4);
    }

    #[test]
    #[should_panic(expected = "overflows")]
    fn overflowing_range_panics() {
        let _ = TextRange::at(u32::MAX, 1);
    }
}
