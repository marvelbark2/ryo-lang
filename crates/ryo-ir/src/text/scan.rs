//! The scanner: a place in the text, and the smallest things that are read.
//!
//! What is read is asked for by the parser, so there are no tokens. Each
//! function here steps over the blanks before it looks. None steps over the
//! end of a line but [`Scan::empty_lines`] and [`Scan::end_of_line`], and to
//! the others a comment is the end of its line.

use super::error::{ParseError, ParseErrorKind as K};
use super::quote::is_escaped;

/// A kind of error, and the byte it stands at.
pub(super) type Error = (usize, K);

pub(super) type Result<T> = core::result::Result<T, Error>;

pub(super) struct Scan<'t> {
    text: &'t str,
    /// Where it is. It is always the start of a character.
    at: usize,
}

impl<'t> Scan<'t> {
    pub(super) fn new(text: &'t str) -> Scan<'t> {
        Scan { text, at: 0 }
    }

    pub(super) fn error(&self, (at, kind): Error) -> ParseError {
        ParseError::at(self.text, at, kind)
    }

    fn rest(&self) -> &'t [u8] {
        self.text.as_bytes().get(self.at..).unwrap_or_default()
    }

    /// The next byte that is no blank.
    pub(super) fn peek(&mut self) -> Option<u8> {
        let blanks = self.rest().iter().take_while(|b| b" \t\r".contains(b));
        self.at += blanks.count();
        self.rest().first().copied()
    }

    /// Where the next thing stands.
    pub(super) fn place(&mut self) -> usize {
        self.peek();
        self.at
    }

    pub(super) fn expected<T>(&mut self, what: &'static str) -> Result<T> {
        Err((self.place(), K::Expected(what)))
    }

    /// Steps over `what` if it stands right here, without a blank before it.
    pub(super) fn follows(&mut self, what: &str) -> bool {
        let is = self.rest().starts_with(what.as_bytes());
        self.at += if is { what.len() } else { 0 };
        is
    }

    /// Steps over a mark.
    pub(super) fn eat(&mut self, mark: &'static str) -> bool {
        self.peek();
        self.follows(mark)
    }

    pub(super) fn mark(&mut self, mark: &'static str) -> Result<()> {
        if self.eat(mark) {
            Ok(())
        } else {
            self.expected(mark)
        }
    }

    /// Whether there is nothing more on this line.
    pub(super) fn is_line_end(&mut self) -> bool {
        matches!(self.peek(), None | Some(b'\n' | b';'))
    }

    /// Steps over a comment and the end of its line.
    pub(super) fn end_of_line(&mut self) -> Result<()> {
        if !self.is_line_end() {
            return self.expected("the end of the line");
        }
        let left = self.rest().iter().position(|b| *b == b'\n');
        self.at = left.map_or(self.text.len(), |n| self.at + n + 1);
        Ok(())
    }

    /// Steps over lines without anything but comments.
    pub(super) fn empty_lines(&mut self) -> Result<()> {
        while self.is_line_end() && self.at < self.text.len() {
            self.end_of_line()?;
        }
        Ok(())
    }

    /// Goes back to where [`Scan::place`] was.
    pub(super) fn back(&mut self, place: usize) {
        self.at = place;
    }

    pub(super) fn is_end(&self) -> bool {
        self.at == self.text.len()
    }

    /// A word of small letters, digits and `_`; empty if none is here.
    pub(super) fn word(&mut self) -> &'t str {
        self.peek();
        let is_part = |b: &&u8| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_');
        let n = self.rest().iter().take_while(is_part).count();
        let word = &self.text[self.at..self.at + n];
        self.at += n;
        word
    }

    /// Steps over this word, if it is the next one.
    pub(super) fn eat_word(&mut self, word: &str) -> bool {
        let at = self.place();
        let is = self.word() == word;
        if !is {
            self.at = at;
        }
        is
    }

    /// Whether an index with this prefix comes next.
    pub(super) fn is_index(&mut self, prefix: &str) -> bool {
        self.peek();
        let rest = self.rest();
        rest.starts_with(prefix.as_bytes())
            && rest.get(prefix.len()).is_some_and(u8::is_ascii_digit)
    }

    /// An index: its prefix and a number, with nothing between them.
    pub(super) fn index(&mut self, prefix: &str, what: &'static str) -> Result<u32> {
        if !self.is_index(prefix) {
            return self.expected(what);
        }
        self.at += prefix.len();
        self.number()
    }

    /// A number that stands right here.
    pub(super) fn number(&mut self) -> Result<u32> {
        let at = self.at;
        let digits = self.rest().iter().take_while(|b| b.is_ascii_digit());
        let n = digits.count();
        self.at += n;
        match &self.text[at..self.at] {
            "" => Err((at, K::Expected("a number"))),
            digits if n > 1 && digits.starts_with('0') => Err((at, K::Number)),
            digits => digits.parse().map_err(|_| (at, K::Number)),
        }
    }

    /// A quoted text.
    pub(super) fn quoted(&mut self) -> Result<String> {
        let start = self.place();
        if !self.follows("\"") {
            return self.expected("a name in quotes");
        }
        let mut out = String::new();
        loop {
            let rest = &self.text[self.at..];
            let n = rest.find(is_escaped).unwrap_or(rest.len());
            out.push_str(&rest[..n]);
            self.at += n;
            let at = self.at;
            if self.follows("\"") {
                return Ok(out);
            }
            if matches!(self.rest().first(), None | Some(b'\n')) {
                return Err((start, K::OpenQuote));
            }
            if !self.follows("\\") {
                return Err((at, K::Escape));
            }
            out.push(self.escaped().ok_or((at, K::Escape))?);
        }
    }

    /// What stands after a backslash.
    fn escaped(&mut self) -> Option<char> {
        let simple = [
            ("\"", '"'),
            ("\\", '\\'),
            ("n", '\n'),
            ("r", '\r'),
            ("t", '\t'),
        ];
        if let Some((_, c)) = simple.iter().find(|(name, _)| self.follows(name)) {
            return Some(*c);
        }
        if !self.follows("u{") {
            return None;
        }
        let is_digit = |b: &&u8| b.is_ascii_hexdigit();
        let n = self.rest().iter().take_while(is_digit).count();
        let digits = &self.text[self.at..self.at + n];
        self.at += n;
        // `from_str_radix` would refuse a longer one too, but one of a
        // thousand zeros it takes.
        let c = u32::from_str_radix(digits, 16).ok().filter(|_| n <= 6)?;
        self.follows("}").then_some(())?;
        char::from_u32(c)
    }
}
