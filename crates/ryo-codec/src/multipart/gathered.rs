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

    /// Begins again, in the same memory.
    pub(super) fn clear(&mut self) {
        self.text.clear();
        self.held = 0;
    }

    /// The text, without room that it does not need.
    pub(super) fn into_text(mut self) -> String {
        self.text.shrink_to_fit();
        self.text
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
