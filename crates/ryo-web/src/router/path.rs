//! A path, read once from the left.
//!
//! [`read`] goes over the bytes one time. It finds out where the segments end,
//! hashes them, and sees whether the path needs any of the tests that few
//! paths need: whether something in it has to be decoded or refused, and
//! whether a segment is empty, `.` or `..`. So the usual path pays for none of
//! them, and a search that goes back in the trie never looks for a slash again.

use std::borrow::Cow;

use super::names;
use super::segment::{SegmentError, decode};

/// The end of a segment, and its hash.
#[derive(Clone, Copy, Default)]
pub(super) struct Mark {
    end: usize,
    hash: u64,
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
#[derive(Clone, Copy)]
pub(super) struct Path<'p> {
    text: &'p [u8],
    marks: &'p [Mark],
    pub count: usize,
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
    pub fn new(path: &'p str, marks: &'p [Mark], count: usize) -> Path<'p> {
        Path {
            text: path.as_bytes(),
            marks,
            count,
        }
    }

    /// The segment number `n`, and its hash, if there was a mark for it.
    #[inline]
    pub fn segment(&self, n: usize) -> Option<(&'p [u8], u64)> {
        let mark = self.marks.get(n + 1)?;
        let start = self.marks[n].end + 1;
        Some((self.text.get(start..mark.end)?, mark.hash))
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
