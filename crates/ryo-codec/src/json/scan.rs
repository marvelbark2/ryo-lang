//! The one tokenizer: JSON text, piece by piece, by the grammar of RFC 8259.
//!
//! [`Scanner`] goes over a text from the left and never back. It keeps no
//! tree and no list of what it is in: whoever drives it knows whether an array
//! or an object is open, and asks for the next element or the next member.
//! What must be passed over goes through [`Scanner::pass`], which checks it as
//! strictly as anything that is read.
//!
//! The text is a `&str`: that all of it is UTF-8 was made sure of once, by a
//! routine that is many times faster than this one. A name or a string comes
//! out as a part of the text ([`Text`]), and is copied only if it has an
//! escape.
//!
//! The functions on bytes ([`string`], [`number`]) are the same tokenizer for
//! those who hold a part of a `json` and no text: they look at one token.

use std::borrow::Cow;
use std::cmp::Ordering;

use super::NotJson;
use super::number::Number;

/// How many arrays and objects may lie in one another (§24.4(6)), the
/// outermost counted.
pub(super) const MAX_DEPTH: usize = 64;

/// What a value begins with. Of an array or an object only the bracket was
/// read.
#[derive(Clone, Copy)]
pub(super) enum Token<'t> {
    Null,
    Bool(bool),
    Number(Number<'t>),
    Text(Text<'t>),
    Array,
    Object,
}

/// A string as it was written, without its quotes. It was checked.
#[derive(Clone, Copy)]
pub(super) struct Text<'t> {
    raw: &'t str,
    escaped: bool,
}

impl<'t> Text<'t> {
    /// What stands between the quotes.
    pub(super) fn new(raw: &'t str, escaped: bool) -> Text<'t> {
        Text { raw, escaped }
    }

    /// The characters that it stands for. Allocates only if there is an
    /// escape.
    #[inline]
    pub(super) fn read(self) -> Cow<'t, str> {
        match self.escaped {
            false => Cow::Borrowed(self.raw),
            true => Cow::Owned(unescaped(self.raw)),
        }
    }

    /// Whether it stands for the characters of `name`.
    #[inline]
    pub(super) fn is(self, name: &str) -> bool {
        match self.escaped {
            false => self.raw == name,
            true => decoded(self.raw.as_bytes()).eq(name.bytes()),
        }
    }

    /// What stands between the quotes, if that is also how the encoder writes
    /// it: it has no escape.
    #[inline]
    pub(super) fn plain(self) -> Option<&'t str> {
        (!self.escaped).then_some(self.raw)
    }
}

/// A place in a JSON text, and how deep it is.
#[derive(Clone)]
pub(super) struct Scanner<'t> {
    text: &'t str,
    at: usize,
    /// How many arrays and objects are open.
    depth: usize,
    /// How many may be.
    limit: usize,
}

impl<'t> Scanner<'t> {
    /// Before a text that came from somewhere: 64 levels are allowed.
    pub(super) fn new(text: &'t str) -> Scanner<'t> {
        Scanner {
            text,
            at: 0,
            depth: 0,
            limit: MAX_DEPTH,
        }
    }

    /// Before a text that this program wrote, which may be as deep as it is.
    pub(super) fn unlimited(text: &'t str) -> Scanner<'t> {
        Scanner {
            limit: usize::MAX,
            ..Scanner::new(text)
        }
    }

    /// Where it stands, in bytes.
    #[inline]
    pub(super) fn at(&self) -> usize {
        self.at
    }

    /// The same scanner at another place, which is as deep.
    pub(super) fn moved(&self, at: usize) -> Scanner<'t> {
        Scanner { at, ..self.clone() }
    }

    /// The next byte that is no blank, which stays to be read.
    #[inline]
    fn peek(&mut self) -> Result<u8, NotJson> {
        let bytes = self.text.as_bytes();
        loop {
            match bytes.get(self.at) {
                Some(b' ' | b'\t' | b'\n' | b'\r') => self.at += 1,
                Some(&b) => return Ok(b),
                None => return Err(NotJson::Malformed),
            }
        }
    }

    /// Reads a scalar, or the bracket that opens an array or an object.
    #[inline]
    pub(super) fn value(&mut self) -> Result<Token<'t>, NotJson> {
        match self.peek()? {
            b'"' => self.string().map(Token::Text),
            b'-' | b'0'..=b'9' => {
                let number = number(self.text.as_bytes(), self.at).ok_or(NotJson::Malformed)?;
                self.at += number.len();
                Ok(Token::Number(number))
            }
            b'{' => self.open(Token::Object),
            b'[' => self.open(Token::Array),
            b't' => self.word("true", Token::Bool(true)),
            b'f' => self.word("false", Token::Bool(false)),
            b'n' => self.word("null", Token::Null),
            _ => Err(NotJson::Malformed),
        }
    }

    fn open(&mut self, token: Token<'t>) -> Result<Token<'t>, NotJson> {
        if self.depth == self.limit {
            return Err(NotJson::TooDeep);
        }
        self.depth += 1;
        self.at += 1;
        Ok(token)
    }

    fn word(&mut self, word: &str, token: Token<'t>) -> Result<Token<'t>, NotJson> {
        // What follows is looked at next, so `nullx` does not pass.
        if !self.text.as_bytes()[self.at..].starts_with(word.as_bytes()) {
            return Err(NotJson::Malformed);
        }
        self.at += word.len();
        Ok(token)
    }

    /// Reads a string, of which the first quote is next.
    #[inline]
    fn string(&mut self) -> Result<Text<'t>, NotJson> {
        let from = self.at + 1;
        let (end, escaped) = string(self.text.as_bytes(), from).ok_or(NotJson::Malformed)?;
        self.at = end + 1;
        // Quotes stand on both sides, so this is never `None`.
        let raw = self.text.get(from..end).ok_or(NotJson::Malformed)?;
        Ok(Text { raw, escaped })
    }

    /// In an array: whether there is one more element, which is then next.
    /// `first` says that none was read yet. If there is none, the array is
    /// closed.
    #[inline]
    pub(super) fn element(&mut self, first: bool) -> Result<bool, NotJson> {
        match self.peek()? {
            b']' => self.close(),
            _ if first => return Ok(true),
            b',' => {
                self.at += 1;
                return Ok(true);
            }
            _ => return Err(NotJson::Malformed),
        }
        Ok(false)
    }

    /// In an object: the name of the next member, whose value is then next.
    /// `first` says that none was read yet. If there is none, the object is
    /// closed.
    #[inline]
    pub(super) fn member(&mut self, first: bool) -> Result<Option<Text<'t>>, NotJson> {
        let mut next = self.peek()?;
        if next == b'}' {
            self.close();
            return Ok(None);
        }
        if !first {
            if next != b',' {
                return Err(NotJson::Malformed);
            }
            self.at += 1;
            next = self.peek()?;
        }
        if next != b'"' {
            return Err(NotJson::Malformed);
        }
        let name = self.string()?;
        if self.peek()? != b':' {
            return Err(NotJson::Malformed);
        }
        self.at += 1;
        Ok(Some(name))
    }

    /// In an object, after its first member: goes past the name `name` if that
    /// comes next, written without a blank and without an escape. If it does
    /// not, nothing was read, and [`Scanner::member`] finds out what does.
    ///
    /// Most objects were written by a program and have their members in the
    /// order of the declaration, so this looks at most names once, where a
    /// token would be searched for its end and compared then.
    #[inline]
    pub(super) fn member_is(&mut self, name: &str) -> bool {
        let rest = &self.text.as_bytes()[self.at..];
        let len = name.len();
        let found = rest.len() > len + 3
            && rest[0] == b','
            && rest[1] == b'"'
            && rest[len + 2] == b'"'
            && rest[len + 3] == b':'
            && rest[2..len + 2] == *name.as_bytes()
            // Else that quote is not the one that ends the name.
            && plain(&rest[2..]) == len;
        if found {
            self.at += len + 4;
        }
        found
    }

    #[inline]
    fn close(&mut self) {
        self.at += 1;
        self.depth -= 1;
    }

    /// Goes to the end of the value that `token` begins, and checks all of it.
    pub(super) fn pass(&mut self, token: Token<'t>) -> Result<(), NotJson> {
        let mut open = Kinds::default();
        match token {
            Token::Array => open.push(false),
            Token::Object => open.push(true),
            _ => return Ok(()),
        }
        let mut first = true;
        while let Some(object) = open.last() {
            let more = match object {
                true => self.member(first)?.is_some(),
                false => self.element(first)?,
            };
            first = false;
            if !more {
                open.pop();
                continue;
            }
            match self.value()? {
                Token::Array => open.push(false),
                Token::Object => open.push(true),
                _ => continue,
            }
            first = true;
        }
        Ok(())
    }

    /// Whether nothing but blanks follows.
    pub(super) fn end(&mut self) -> Result<(), NotJson> {
        match self.peek() {
            Ok(_) => Err(NotJson::Malformed),
            Err(_) => Ok(()),
        }
    }
}

/// What the open arrays and objects are: one bit each, true for an object.
/// Allocates only for more than 64.
#[derive(Default)]
struct Kinds {
    /// The last ones, up to 64, the last in the lowest bit.
    last: u64,
    /// Full words before those.
    before: Vec<u64>,
    len: usize,
}

impl Kinds {
    #[inline]
    fn push(&mut self, object: bool) {
        if self.len != 0 && self.len.is_multiple_of(64) {
            self.before.push(self.last);
        }
        self.last = self.last << 1 | u64::from(object);
        self.len += 1;
    }

    #[inline]
    fn pop(&mut self) {
        self.len -= 1;
        self.last >>= 1;
        if self.len != 0 && self.len.is_multiple_of(64) {
            self.last = self.before.pop().unwrap_or_default();
        }
    }

    #[inline]
    fn last(&self) -> Option<bool> {
        (self.len != 0).then_some(self.last & 1 == 1)
    }
}

/// The string whose characters begin at `from`, after its quote: where its
/// other quote stands, and whether there is an escape in between. `None` if it
/// is not well formed.
#[inline]
pub(super) fn string(bytes: &[u8], from: usize) -> Option<(usize, bool)> {
    let end = from + plain(&bytes[from..]);
    match bytes.get(end)? {
        b'"' => Some((end, false)),
        b'\\' => Some((escaped_string(bytes, end)?, true)),
        // A raw control character.
        _ => None,
    }
}

/// The same from the first backslash on.
fn escaped_string(bytes: &[u8], mut at: usize) -> Option<usize> {
    loop {
        match bytes.get(at)? {
            b'"' => return Some(at),
            b'\\' => {}
            _ => return None,
        }
        at += match bytes.get(at + 1)? {
            b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => 2,
            b'u' => match unit(bytes, at + 2)? {
                // A second half without a first one.
                0xDC00..=0xDFFF => return None,
                0xD800..=0xDBFF => {
                    let pair = bytes.get(at + 6..at + 8)? == b"\\u";
                    let low = unit(bytes, at + 8)?;
                    if !pair || !(0xDC00..=0xDFFF).contains(&low) {
                        return None;
                    }
                    12
                }
                _ => 6,
            },
            _ => return None,
        };
        at += plain(bytes.get(at..)?);
    }
}

/// The four hexadecimal digits at `at`.
fn unit(bytes: &[u8], at: usize) -> Option<u32> {
    let digits = bytes.get(at..at + 4)?;
    digits
        .iter()
        .try_fold(0, |n, &d| Some(n << 4 | char::from(d).to_digit(16)?))
}

/// How many bytes at the front of `bytes` are written in a string as they are:
/// those before the first quote, backslash or control character.
#[inline]
pub(super) fn plain(bytes: &[u8]) -> usize {
    let mut at = 0;
    while let Some(word) = bytes[at..].first_chunk() {
        let found = special(u64::from_le_bytes(*word));
        if found != 0 {
            return at + found.trailing_zeros() as usize / 8;
        }
        at += 8;
    }
    // Fewer than eight are left. The last eight end with them, and hold no
    // others in which anything can be found.
    let len = bytes.len();
    if let Some(word) = bytes.last_chunk() {
        return match special(u64::from_le_bytes(*word)) {
            0 => len,
            found => len - 8 + found.trailing_zeros() as usize / 8,
        };
    }
    // The zeros behind a short text are found, but after all of it.
    let found = special(short(bytes));
    len.min(found.trailing_zeros() as usize / 8)
}

/// A text of less than eight bytes as the lowest bytes of a word, with zeros
/// above.
#[inline]
fn short(bytes: &[u8]) -> u64 {
    let len = bytes.len();
    // The two halves overlap where there are less than eight, and are equal
    // there.
    if let (Some(front), Some(back)) = (bytes.first_chunk(), bytes.last_chunk()) {
        let (front, back) = (u32::from_le_bytes(*front), u32::from_le_bytes(*back));
        return u64::from(front) | u64::from(back) << (8 * (len - 4));
    }
    let mut word = 0;
    for &b in bytes.iter().rev() {
        word = word << 8 | u64::from(b);
    }
    word
}

/// The highest bit of each byte of `word` that is a quote, a backslash or a
/// control character. Bits after the first one mean nothing.
#[inline]
fn special(word: u64) -> u64 {
    const ONES: u64 = u64::from_ne_bytes([1; 8]);
    const HIGH: u64 = ONES << 7;
    // A borrow reaches only bytes after one that was found.
    let zero = |x: u64| x.wrapping_sub(ONES) & !x;
    let quote = zero(word ^ (ONES * b'"' as u64));
    let backslash = zero(word ^ (ONES * b'\\' as u64));
    let control = word.wrapping_sub(ONES * 0x20) & !word;
    (quote | backslash | control) & HIGH
}

/// The number that begins at `at`: as much as belongs to it. `None` if there
/// is none that is well formed.
#[inline]
pub(super) fn number(bytes: &[u8], at: usize) -> Option<Number<'_>> {
    let bytes = &bytes[at..];
    let digits = |from: usize| {
        let mut end = from;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        (end > from).then_some(end)
    };
    let from = usize::from(bytes.first() == Some(&b'-'));
    let whole = digits(from)?;
    if bytes[from] == b'0' && whole > from + 1 {
        return None;
    }
    let point = bytes.get(whole) == Some(&b'.');
    let fraction = if point { digits(whole + 1)? } else { whole };
    let end = match bytes.get(fraction) {
        Some(b'e' | b'E') => {
            let sign = matches!(bytes.get(fraction + 1), Some(b'+' | b'-'));
            digits(fraction + 1 + usize::from(sign))?
        }
        _ => fraction,
    };
    Some(Number::new(&bytes[..end], whole, fraction))
}

/// The characters for which a checked string with an escape stands.
fn unescaped(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut from = 0;
    loop {
        let escape = from + plain(&bytes[from..]);
        out.push_str(raw.get(from..escape).unwrap_or_default());
        let Some((c, len)) = escape_at(bytes, escape) else {
            return out;
        };
        out.push(c);
        from = escape + len;
    }
}

/// The bytes of the characters for which a checked string stands, without
/// copying it.
pub(super) fn decoded(raw: &[u8]) -> impl Iterator<Item = u8> + '_ {
    let mut at = 0;
    let mut held = [0; 4];
    // What is left of `held`.
    let mut rest = 0..0;
    std::iter::from_fn(move || {
        if let Some(i) = rest.next() {
            return Some(held[i]);
        }
        let b = *raw.get(at)?;
        if b != b'\\' {
            at += 1;
            return Some(b);
        }
        let (c, len) = escape_at(raw, at)?;
        at += len;
        rest = 1..c.encode_utf8(&mut held).len();
        Some(held[0])
    })
}

/// The character of the escape at `at` of a checked string, and the length of
/// that escape.
fn escape_at(bytes: &[u8], at: usize) -> Option<(char, usize)> {
    let c = match bytes.get(at + 1)? {
        b'b' => '\u{8}',
        b'f' => '\u{C}',
        b'n' => '\n',
        b'r' => '\r',
        b't' => '\t',
        b'u' => {
            let high = unit(bytes, at + 2)?;
            if !(0xD800..0xDC00).contains(&high) {
                return Some((char::from_u32(high)?, 6));
            }
            let low = unit(bytes, at + 8)?.checked_sub(0xDC00)?;
            let c = 0x10000 + ((high - 0xD800) << 10) + low;
            return Some((char::from_u32(c)?, 12));
        }
        &c => char::from(c),
    };
    Some((c, 2))
}

/// The order of the characters of two checked strings, which is that of their
/// bytes (§24.3), however they are escaped. It looks no further than to the
/// first difference: of two names one can be half a megabyte long, and be
/// compared with each of the others.
pub(super) fn text_order(a: &[u8], b: &[u8]) -> Ordering {
    let same = a.iter().zip(b).take_while(|(a, b)| a == b).count();
    let escape = |s: &[u8]| s.get(same) == Some(&b'\\');
    if escape(a) || escape(b) || a[..same].contains(&b'\\') {
        decoded(a).cmp(decoded(b))
    } else {
        a[same..].first().cmp(&b[same..].first())
    }
}

/// Appends `text` as a string, as §24.3 has it.
#[inline]
pub(super) fn put_text(out: &mut Vec<u8>, text: &str) {
    let text = text.as_bytes();
    let as_it_is = plain(text);
    // Most names and many texts are short. A copy whose size the compiler
    // knows costs less than the call for one whose size it does not.
    if text.len() <= 16 && as_it_is == text.len() {
        let mut quoted = [0; 18];
        match (text.first_chunk::<8>(), text.last_chunk::<8>()) {
            (Some(front), Some(back)) => {
                quoted[1..9].copy_from_slice(front);
                quoted[as_it_is - 7..][..8].copy_from_slice(back);
            }
            _ => quoted[1..9].copy_from_slice(&short(text).to_le_bytes()),
        }
        quoted[0] = b'"';
        quoted[as_it_is + 1] = b'"';
        let len = out.len();
        out.extend_from_slice(&quoted);
        out.truncate(len + as_it_is + 2);
        return;
    }
    out.reserve(text.len() + 2);
    out.push(b'"');
    out.extend_from_slice(&text[..as_it_is]);
    if as_it_is < text.len() {
        put_escaped(out, &text[as_it_is..]);
    }
    out.push(b'"');
}

/// The rest of a text, from the first byte on that needs an escape.
#[cold]
fn put_escaped(out: &mut Vec<u8>, mut rest: &[u8]) {
    while let Some((&b, after)) = rest.split_first() {
        put_escape(out, b);
        let (as_it_is, others) = after.split_at(plain(after));
        out.extend_from_slice(as_it_is);
        rest = others;
    }
}

fn put_escape(out: &mut Vec<u8>, b: u8) {
    let short = match b {
        b'"' | b'\\' => b,
        0x8 => b'b',
        0xC => b'f',
        b'\n' => b'n',
        b'\r' => b'r',
        b'\t' => b't',
        _ => {
            let digit = b"0123456789abcdef"[usize::from(b & 15)];
            out.extend_from_slice(&[b'\\', b'u', b'0', b'0', b'0' + (b >> 4), digit]);
            return;
        }
    };
    out.extend_from_slice(&[b'\\', short]);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Texts of each length around those that are looked at in one piece, with
    /// and without something to escape at each place.
    fn texts() -> Vec<String> {
        let mut texts = Vec::new();
        for len in 0..36 {
            let plain: String = ('A'..).take(len).filter(|c| *c != '\\').collect();
            for at in 0..plain.len() {
                // Neighbours of those in question are none of them.
                for c in [
                    '"', '\\', '\0', '\u{1f}', '\n', ' ', '!', '#', '[', ']', '\u{7f}', 'é', '🎈',
                ] {
                    let mut text = plain.clone();
                    text.replace_range(at..=at, &c.to_string());
                    texts.push(text.clone() + "\"\u{1}");
                    texts.push(text);
                }
            }
            texts.push(plain);
        }
        texts
    }

    #[test]
    fn what_is_plain_ends_where_a_look_at_each_byte_says() {
        let odd = |b: u8| b < b' ' || b == b'"' || b == b'\\';
        for text in texts() {
            let expected = text.bytes().position(odd).unwrap_or(text.len());
            assert_eq!(plain(text.as_bytes()), expected, "{text:?}");
        }
    }

    #[test]
    fn what_is_written_is_read_again() {
        for text in texts() {
            let mut out = b"before".to_vec();
            put_text(&mut out, &text);
            let mut naive = String::from("before\"");
            for c in text.chars() {
                match c {
                    '"' | '\\' => naive.extend(['\\', c]),
                    '\n' => naive.push_str("\\n"),
                    '\0'..' ' => naive.push_str(&format!("\\u{:04x}", u32::from(c))),
                    c => naive.push(c),
                }
            }
            naive.push('"');
            let out = String::from_utf8(out).unwrap();
            assert_eq!(out, naive);
            let mut scan = Scanner::new(&out["before".len()..]);
            let Ok(Token::Text(read)) = scan.value() else {
                panic!("{out}")
            };
            assert_eq!(read.read(), text);
            assert!(read.is(&text) && !read.is(&format!("{text}x")));
        }
    }

    #[test]
    fn a_name_is_known_only_where_all_of_it_stands() {
        for name in texts() {
            if plain(name.as_bytes()) < name.len() {
                continue;
            }
            let after = format!(r#","{name}":1}}"#);
            let mut scan = Scanner::new(&after);
            assert!(scan.member_is(&name));
            assert_eq!(scan.at(), name.len() + 4);
            for other in [
                format!(r#", "{name}":1}}"#),
                format!(r#","{name}" :1}}"#),
                format!(r#","{name}x":1}}"#),
                format!(r#","x{name}":1}}"#),
                format!(r#""{name}":1}}"#),
                format!(r#","{name}""#),
                format!(r#"}}"{name}":"#),
            ] {
                let mut scan = Scanner::new(&other);
                assert!(!scan.member_is(&name), "{name:?} in {other}");
                assert_eq!(scan.at(), 0);
            }
        }
        // A quote that ends the name and one behind it are not the same.
        assert!(!Scanner::new(r#","a":"b":1"#).member_is(r#"a":"b"#));
    }

    #[test]
    fn names_are_ordered_by_their_characters() {
        let names = [
            "",
            "\\u0000",
            "\\t",
            "\\n",
            "\\u001f",
            " ",
            "\\\"",
            "a",
            "a\\n",
            "ab",
            "\\u0061c",
            "b",
            "\\\\",
            "\\u00e9",
            "é\\u0001",
            "\\uffff",
            "\\ud83c\\udf88",
            "🎈b",
        ];
        let text = |raw: &str| {
            let json = format!("\"{raw}\"");
            match Scanner::new(&json).value() {
                Ok(Token::Text(text)) => text.read().into_owned(),
                _ => panic!("{json}"),
            }
        };
        for a in names {
            for b in names {
                let order = text_order(a.as_bytes(), b.as_bytes());
                assert_eq!(order, text(a).cmp(&text(b)), "{a} and {b}");
            }
        }
    }
}
