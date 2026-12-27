//! Text that comes in pieces, which may be cut inside of a character.

use std::str;

use super::BadRequest;

/// The characters so far, and the first bytes of one that is not whole yet.
#[derive(Default)]
pub(super) struct Gathered {
    text: String,
    part: [u8; 4],
    /// How many bytes of `part` there are: 3 at most between two calls.
    held: usize,
}

impl Gathered {
    /// Adds `bytes`. [`BadRequest::NotUtf8`] as soon as a byte shows that no
    /// text begins so; a character that only lacks its end is no error.
    pub(super) fn push(&mut self, mut bytes: &[u8]) -> Result<(), BadRequest> {
        while self.held > 0 {
            let Some((&b, rest)) = bytes.split_first() else {
                return Ok(());
            };
            self.part[self.held] = b;
            self.held += 1;
            match str::from_utf8(&self.part[..self.held]) {
                Ok(whole) => {
                    self.text.push_str(whole);
                    self.held = 0;
                }
                Err(e) if e.error_len().is_none() => {}
                Err(_) => return Err(BadRequest::NotUtf8),
            }
            bytes = rest;
        }
        let end = match str::from_utf8(bytes) {
            Ok(text) => {
                self.text.push_str(text);
                return Ok(());
            }
            Err(e) if e.error_len().is_none() => e.valid_up_to(),
            Err(_) => return Err(BadRequest::NotUtf8),
        };
        let (whole, part) = bytes.split_at(end);
        self.text
            .push_str(str::from_utf8(whole).map_err(|_| BadRequest::NotUtf8)?);
        self.part[..part.len()].copy_from_slice(part);
        self.held = part.len();
        Ok(())
    }

    /// Makes room for `len` more bytes, of at most `most` that can still come.
    /// What there is doubles, so that it is seldom copied, but never beyond
    /// what the text can have in the end.
    pub(super) fn reserve(&mut self, len: usize, most: usize) {
        let has = self.text.len() + self.held;
        let room = self.text.capacity();
        if has + len > room {
            let room = (2 * room).clamp(has + len, has + most);
            self.text.reserve_exact(room - self.text.len());
        }
    }

    /// The byte that comes next is a character of its own, so the one before
    /// has to be whole.
    pub(super) fn whole(&self) -> Result<(), BadRequest> {
        match self.held {
            0 => Ok(()),
            _ => Err(BadRequest::NotUtf8),
        }
    }

    /// The characters so far.
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    /// How many bytes it has memory for.
    #[cfg(test)]
    pub(super) fn room(&self) -> usize {
        self.text.capacity()
    }

    /// Begins again, in the same memory.
    pub(super) fn clear(&mut self) {
        self.text.clear();
        self.held = 0;
    }

    /// The text, in memory of its own size.
    pub(super) fn into_text(self) -> String {
        match self.text.capacity() == self.text.len() {
            true => self.text,
            // Not `shrink_to_fit`: many allocators leave a block as it is
            // unless more than half of it is given back. A text that has just
            // outgrown its room would keep twice its length.
            false => self.text.as_str().to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_the_same_wherever_it_is_cut() {
        let text = "a\0é€\u{10ffff}\r\n\u{feff}z";
        let bytes = text.as_bytes();
        for i in 0..=bytes.len() {
            for j in i..=bytes.len() {
                let mut gathered = Gathered::default();
                for piece in [&bytes[..i], &bytes[i..j], &bytes[j..]] {
                    gathered.push(piece).unwrap();
                }
                assert_eq!(gathered.whole(), Ok(()));
                assert_eq!(gathered.into_text(), text, "cut at {i} and {j}");
            }
        }
    }

    /// Twice as much each time, and at the end only what can still come.
    #[test]
    fn the_room_for_a_text_grows_up_to_what_it_can_have() {
        const MOST: usize = 100_000;
        let mut gathered = Gathered::default();
        let mut rooms = vec![0];
        let mut has = 0;
        for piece in "aé€".as_bytes().iter().cycle().take(MOST) {
            gathered.reserve(1, MOST - has);
            gathered.push(&[*piece]).unwrap();
            has += 1;
            let room = gathered.room();
            assert!(
                (has - gathered.held..=MOST).contains(&room),
                "{room} for {has}"
            );
            if rooms.last() != Some(&room) {
                rooms.push(room);
            }
        }
        assert_eq!(rooms.last(), Some(&MOST));
        assert!(rooms.len() < 25, "{rooms:?}");
    }

    #[test]
    fn a_text_that_is_complete_has_no_room_to_grow() {
        let mut gathered = Gathered::default();
        for n in 0..1_000 {
            gathered.reserve(1, 1_000_000 - n);
            gathered.push(b"a").unwrap();
        }
        assert!(gathered.room() > 1_000);
        let before = gathered.text().as_ptr();
        let text = gathered.into_text();
        assert_eq!(text.capacity(), 1_000);
        assert_ne!(text.as_ptr(), before, "the same block");
    }

    #[test]
    fn what_is_broken_is_seen_at_the_byte_that_breaks_it() {
        // A surrogate, a long form, a lead without its end, a byte too many,
        // one past the last character, one that never stands in UTF-8.
        let broken: [(&[u8], usize); 7] = [
            (b"a\xed\xa0\x80", 2),
            (b"\xc0\x80", 0),
            (b"\xe0\x80\x80", 1),
            (b"\xe2\x82A", 2),
            (b"ok\x80", 2),
            (b"\xf4\x90\x80\x80", 1),
            (b"\xff", 0),
        ];
        for (bytes, at) in broken {
            let mut one_by_one = Gathered::default();
            for (i, b) in bytes.iter().enumerate().take(at + 1) {
                let expected = match i == at {
                    true => Err(BadRequest::NotUtf8),
                    false => Ok(()),
                };
                assert_eq!(one_by_one.push(&[*b]), expected, "{bytes:x?} at {i}");
            }
            assert!(Gathered::default().push(bytes).is_err(), "{bytes:x?}");
        }
        let mut cut_off = Gathered::default();
        cut_off.push(b"a\xe2\x82").unwrap();
        assert_eq!(cut_off.text(), "a");
        assert_eq!(cut_off.whole(), Err(BadRequest::NotUtf8));
        cut_off.clear();
        assert_eq!((cut_off.whole(), cut_off.text()), (Ok(()), ""));
    }
}
