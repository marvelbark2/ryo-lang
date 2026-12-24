//! A path, read once from the left.
//!
//! [`read`] goes over the bytes one time. It finds out where the segments end,
//! hashes them, and sees whether the path needs any of the tests that few
//! paths need: whether something in it has to be decoded or refused, and
//! whether a segment is empty, `.` or `..`. So the usual path pays for none of
//! them, and a search that goes back in the trie never looks for a slash again.
//!
//! What it finds out of a segment is in a [`Mark`]. There is a number of them on
//! the stack, so no path needs a list of its own. In a longer path they belong
//! to a part of the segments, and move when a search comes to another one: so
//! far that half of them are on either side of it. To move them again the search
//! has to go over as many segments as half of the marks, and it comes to a node
//! for each segment that it goes down.

use std::borrow::Cow;
use std::cell::Cell;

use ryo_codec::text::segment::{SegmentError, decode};

use super::names;

/// What is known of a segment.
pub(super) struct Mark {
    end: usize,
    hash: u64,
    compared: Compared,
}

impl Mark {
    /// One for which no segment was read yet.
    pub const fn unset() -> Mark {
        Mark {
            end: 0,
            hash: 0,
            compared: Compared(Cell::new(0)),
        }
    }
}

/// The text of the program that a segment was compared with last, by its place
/// among the [`Names`](names::Names), and what came of it: zero before the
/// first time, else twice the place, and 2 if they were equal or 1 if not.
///
/// Many nodes can have a child under one name, and that name can be long. As
/// equal names are stored once, the first comparison is enough for all. It takes
/// more only if the program has two names with one hash, or if the mark moves to
/// another segment and comes back.
struct Compared(Cell<usize>);

impl Compared {
    fn is(&self, segment: &[u8], place: usize, name: &[u8]) -> bool {
        let (equal, other) = (2 * place + 2, 2 * place + 1);
        if self.0.get() != equal && self.0.get() != other {
            #[cfg(test)]
            super::table::visits::read(segment.len());
            self.0.set(if name == segment { equal } else { other });
        }
        self.0.get() == equal
    }
}

/// What [`read`] finds out about a whole path.
#[derive(Clone, Copy, Default)]
pub(super) struct Facts {
    /// How many segments it has.
    pub count: usize,
    /// It has a byte for which [`decode`] could do anything but give its text
    /// back: a `%`, a `\` or a control character. In a path that is decoded
    /// already this says nothing.
    pub is_coded: bool,
    /// A segment is empty.
    pub has_empty: bool,
    /// A segment is `.` or `..`.
    pub has_dots: bool,
}

/// A path that has been read.
pub(super) struct Path<'p> {
    text: &'p [u8],
    /// The first is for the slash before the segment number `first`, and each
    /// further one for a segment from there on.
    marks: &'p mut [Mark],
    first: usize,
    pub count: usize,
}

/// A segment of a [`Path`], to look a name up.
pub(super) struct Part<'p> {
    text: &'p [u8],
    pub hash: u64,
    compared: &'p Compared,
}

impl Part<'_> {
    /// Whether it is this name, which has this place among the names.
    #[inline]
    pub fn is(&self, place: usize, name: &[u8]) -> bool {
        self.compared.is(self.text, place, name)
    }
}

const SLASH: u8 = 1;
const CODED: u8 = 2;

/// What a byte means for a path.
const SORTS: [u8; 256] = {
    let mut sorts = [0; 256];
    let mut b = 0;
    while b < 256 {
        sorts[b] = match b as u8 {
            b'/' => SLASH,
            b'%' | b'\\' | 0..=0x1f | 0x7f => CODED,
            _ => 0,
        };
        b += 1;
    }
    sorts
};

/// Reads `path`, which begins with `/`. The first of the `marks` is for the
/// slash there, and each further one for a segment; of those for which there
/// are none left, only the [`Facts`] are found.
#[inline]
pub(super) fn read(path: &str, marks: &mut [Mark]) -> Facts {
    let text = path.as_bytes();
    let mut facts = Facts::default();
    if text.len() <= 1 {
        return facts;
    }
    let mut marks = marks.iter_mut().skip(1);
    let mut start = 1;
    let mut sorts = 0;
    let mut segment = |start: usize, end: usize| {
        facts.count += 1;
        facts.has_empty |= start == end;
        facts.has_dots |= end - start <= 2 && matches!(&text[start..end], b"." | b"..");
        if let Some(mark) = marks.next() {
            *mark = Mark {
                end,
                hash: names::hash(text, start, end),
                ..Mark::unset()
            };
        }
    };
    for (at, b) in text.iter().enumerate().skip(1) {
        let sort = SORTS[usize::from(*b)];
        sorts |= sort;
        if sort == SLASH {
            segment(start, at);
            start = at + 1;
        }
    }
    segment(start, text.len());
    facts.is_coded = sorts & CODED != 0;
    facts
}

impl<'p> Path<'p> {
    /// The path of which `read` made these marks, and found that it has
    /// `count` segments.
    pub fn new(path: &'p str, marks: &'p mut [Mark], count: usize) -> Path<'p> {
        Path {
            text: path.as_bytes(),
            marks,
            first: 0,
            count,
        }
    }

    /// The segment number `n`, which is less than `count`.
    #[inline]
    pub fn segment(&mut self, n: usize) -> Option<Part<'_>> {
        let at = match n.checked_sub(self.first) {
            Some(at) if at + 1 < self.marks.len() => at,
            _ => {
                self.move_marks(n)?;
                n - self.first
            }
        };
        let mark = &self.marks[at + 1];
        let start = self.marks[at].end + 1;
        Some(Part {
            text: self.text.get(start..mark.end)?,
            hash: mark.hash,
            compared: &mark.compared,
        })
    }

    /// Gives the marks to the segment number `n` and to those around it.
    #[cold]
    #[inline(never)]
    fn move_marks(&mut self, n: usize) -> Option<()> {
        let is_slash = |b: &u8| *b == b'/';
        let first = n.saturating_sub(self.marks.len() / 2);
        // The slash before that one.
        let (mut at, mut slash) = (self.first, self.marks[0].end);
        #[cfg(test)]
        let from = slash;
        while at < first {
            slash += 1 + self.text.get(slash + 1..)?.iter().position(is_slash)?;
            at += 1;
        }
        while at > first {
            slash = self.text[..slash].iter().rposition(is_slash)?;
            at -= 1;
        }
        self.first = first;
        self.marks[0].end = slash;
        let mut start = slash + 1;
        for mark in &mut self.marks[1..] {
            // After the last segment there is no slash, so this is past the end.
            let Some(rest) = self.text.get(start..) else {
                break;
            };
            let end = start + rest.iter().position(is_slash).unwrap_or(rest.len());
            *mark = Mark {
                end,
                hash: names::hash(self.text, start, end),
                ..Mark::unset()
            };
            start = end + 1;
        }
        #[cfg(test)]
        super::table::visits::moved(from.abs_diff(slash) + start - slash);
        Some(())
    }
}

/// `path` with each segment decoded. As no segment has a slash then, they are
/// still those between the slashes. It is borrowed if no segment changes.
/// `BadRequest` goes before `NotFound`, wherever the two are.
pub(super) fn decode_all(path: &str) -> Result<Cow<'_, str>, SegmentError> {
    let mut decoded: Option<String> = None;
    let mut has_separator = false;
    let mut start = 0;
    for raw in path.split('/') {
        match (decode(raw), &mut decoded) {
            (Err(SegmentError::BadRequest), _) => return Err(SegmentError::BadRequest),
            (Err(SegmentError::NotFound), _) => has_separator = true,
            (Ok(Cow::Borrowed(_)), None) => {}
            (Ok(Cow::Owned(text)), None) => {
                let mut all = String::with_capacity(path.len());
                all.push_str(&path[..start]);
                all.push_str(&text);
                decoded = Some(all);
            }
            (Ok(text), Some(all)) => {
                all.push('/');
                all.push_str(&text);
            }
        }
        start += raw.len() + 1;
    }
    if has_separator {
        return Err(SegmentError::NotFound);
    }
    Ok(decoded.map_or(Cow::Borrowed(path), Cow::Owned))
}
