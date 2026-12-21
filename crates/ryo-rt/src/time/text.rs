//! Helpers shared by the text forms and `format`: a fixed buffer of ASCII
//! that is written without allocating, and a cursor that reads fixed
//! fields and reports the byte offset of a mismatch.

use std::fmt;

use super::error::{ParseError, ParseErrorKind};

/// A fixed-capacity buffer of ASCII bytes on the stack.
pub(crate) struct AsciiBuf<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> AsciiBuf<N> {
    pub(crate) const fn new() -> Self {
        AsciiBuf {
            bytes: [0; N],
            len: 0,
        }
    }

    /// Appends one ASCII byte.
    ///
    /// # Panics
    ///
    /// If the buffer is full: each caller sizes its buffer for the longest
    /// text it writes.
    #[inline]
    pub(crate) fn push(&mut self, b: u8) {
        debug_assert!(b.is_ascii());
        self.bytes[self.len] = b;
        self.len += 1;
    }

    /// Appends ASCII text.
    pub(crate) fn push_str(&mut self, s: &str) {
        for b in s.bytes() {
            self.push(b);
        }
    }

    /// Appends `v` in decimal, padded with zeros to at least `width`
    /// digits.
    pub(crate) fn push_padded(&mut self, v: u64, width: usize) {
        let mut digits = [0u8; 20];
        let mut n = 0;
        let mut x = v;
        loop {
            digits[n] = b'0' + (x % 10) as u8;
            n += 1;
            x /= 10;
            if x == 0 {
                break;
            }
        }
        for _ in n..width {
            self.push(b'0');
        }
        for i in (0..n).rev() {
            self.push(digits[i]);
        }
    }

    /// Appends a year: four digits, zero-padded, for the years of §6.8;
    /// more digits, or a `-` sign, for a year outside them (written only
    /// for values outside the range, which no text form reads back).
    pub(crate) fn push_year(&mut self, year: i64) {
        if year < 0 {
            self.push(b'-');
        }
        self.push_padded(year.unsigned_abs(), 4);
    }

    /// The text written so far.
    pub(crate) fn as_str(&self) -> &str {
        // Only ASCII bytes are ever pushed.
        std::str::from_utf8(&self.bytes[..self.len]).expect("an AsciiBuf holds only ASCII")
    }

    /// Writes the text to a formatter or any other sink.
    pub(crate) fn write_to<W: fmt::Write + ?Sized>(&self, out: &mut W) -> fmt::Result {
        out.write_str(self.as_str())
    }
}

/// A cursor over a text being read as a fixed form.
pub(crate) struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    pub(crate) const fn new(text: &'a str) -> Self {
        Cursor {
            bytes: text.as_bytes(),
            pos: 0,
        }
    }

    pub(crate) const fn pos(&self) -> usize {
        self.pos
    }

    pub(crate) fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    /// The byte after the one [`Cursor::peek`] gives.
    pub(crate) fn peek_next(&self) -> Option<u8> {
        self.bytes.get(self.pos + 1).copied()
    }

    /// The byte read last.
    pub(crate) fn previous(&self) -> Option<u8> {
        self.bytes.get(self.pos.checked_sub(1)?).copied()
    }

    pub(crate) fn at_end(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    pub(crate) fn bump(&mut self) {
        self.pos += 1;
    }

    pub(crate) fn error(&self, kind: ParseErrorKind) -> ParseError {
        ParseError::new(kind, self.pos)
    }

    /// Reads exactly `n` ASCII digits as a number.
    pub(crate) fn digits(&mut self, n: usize, what: &'static str) -> Result<u32, ParseError> {
        let mut v = 0u32;
        for _ in 0..n {
            match self.peek() {
                Some(b @ b'0'..=b'9') => {
                    v = v * 10 + u32::from(b - b'0');
                    self.bump();
                }
                Some(_) => return Err(self.error(ParseErrorKind::Expected(what))),
                None => return Err(self.error(ParseErrorKind::UnexpectedEnd)),
            }
        }
        Ok(v)
    }

    /// Fails unless an ASCII digit comes next. Reads nothing.
    pub(crate) fn expect_digit(&self) -> Result<(), ParseError> {
        match self.peek() {
            Some(b'0'..=b'9') => Ok(()),
            Some(_) => Err(self.error(ParseErrorKind::Expected("a digit"))),
            None => Err(self.error(ParseErrorKind::UnexpectedEnd)),
        }
    }

    /// Reads the digits of a fraction of a second, after its point: one to
    /// six of them, as a number of microseconds.
    pub(crate) fn fraction(&mut self) -> Result<u32, ParseError> {
        self.expect_digit()?;
        let mut micros = 0;
        let mut scale = 100_000;
        while let Some(b @ b'0'..=b'9') = self.peek() {
            if scale == 0 {
                return Err(self.error(ParseErrorKind::TooPrecise));
            }
            micros += u32::from(b - b'0') * scale;
            scale /= 10;
            self.bump();
        }
        Ok(micros)
    }

    /// Reads the byte `b`.
    pub(crate) fn expect(&mut self, b: u8, what: &'static str) -> Result<(), ParseError> {
        match self.peek() {
            Some(c) if c == b => {
                self.bump();
                Ok(())
            }
            Some(_) => Err(self.error(ParseErrorKind::Expected(what))),
            None => Err(self.error(ParseErrorKind::UnexpectedEnd)),
        }
    }

    /// Fails unless the whole text has been read.
    pub(crate) fn finish(&self) -> Result<(), ParseError> {
        if self.at_end() {
            Ok(())
        } else {
            Err(self.error(ParseErrorKind::Trailing))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padding_and_years() {
        let mut b = AsciiBuf::<64>::new();
        b.push_padded(7, 2);
        b.push(b' ');
        b.push_padded(123, 2);
        b.push(b' ');
        b.push_year(1);
        b.push(b' ');
        b.push_year(12_345);
        b.push(b' ');
        b.push_year(-3);
        b.push(b' ');
        b.push_padded(u64::MAX, 1);
        assert_eq!(b.as_str(), "07 123 0001 12345 -0003 18446744073709551615");
    }

    #[test]
    fn cursor_reports_offsets() {
        let mut c = Cursor::new("12x");
        assert_eq!(c.digits(2, "a digit"), Ok(12));
        assert_eq!(
            c.digits(1, "a digit"),
            Err(ParseError::new(ParseErrorKind::Expected("a digit"), 2))
        );
        assert_eq!(
            c.expect(b'-', "`-`"),
            Err(ParseError::new(ParseErrorKind::Expected("`-`"), 2))
        );
        assert_eq!((c.previous(), c.peek_next()), (Some(b'2'), None));
        c.bump();
        assert_eq!(
            c.digits(1, "a digit"),
            Err(ParseError::new(ParseErrorKind::UnexpectedEnd, 3))
        );
        assert_eq!(c.finish(), Ok(()));
        assert_eq!(Cursor::new("1").previous(), None);
    }

    #[test]
    fn fractions_are_microseconds() {
        let read = |s| Cursor::new(s).fraction().map_err(|e| (e.kind, e.offset));
        assert_eq!(read("5"), Ok(500_000));
        assert_eq!(read("000001Z"), Ok(1));
        assert_eq!(read("123456"), Ok(123_456));
        assert_eq!(read("999999"), Ok(999_999));
        assert_eq!(read("0000000"), Err((ParseErrorKind::TooPrecise, 6)));
        assert_eq!(read(""), Err((ParseErrorKind::UnexpectedEnd, 0)));
        assert_eq!(read("Z"), Err((ParseErrorKind::Expected("a digit"), 0)));
    }
}
