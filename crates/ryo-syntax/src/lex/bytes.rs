//! Classes of bytes and characters, and the loops over them.

/// `a` to `z`.
pub(super) const LOWER: u8 = 1;
/// `A` to `Z`.
pub(super) const UPPER: u8 = 1 << 1;
/// `0` to `9`.
pub(super) const DIGIT: u8 = 1 << 2;
/// `_`.
pub(super) const UNDERSCORE: u8 = 1 << 3;
/// `-`.
pub(super) const HYPHEN: u8 = 1 << 4;
/// `:`, `@` and `.`, which attribute names hold besides the above (§2.10).
pub(super) const ATTRIBUTE: u8 = 1 << 5;
/// A byte of a character outside ASCII.
pub(super) const WIDE: u8 = 1 << 6;

/// A letter (§2.4).
pub(super) const LETTER: u8 = LOWER | UPPER;
/// What names and words are made of (§2.4(2)).
pub(super) const WORD: u8 = LETTER | DIGIT | UNDERSCORE;

const fn class_table() -> [u8; 256] {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = match i as u8 {
            b'a'..=b'z' => LOWER,
            b'A'..=b'Z' => UPPER,
            b'0'..=b'9' => DIGIT,
            b'_' => UNDERSCORE,
            b'-' => HYPHEN,
            b':' | b'@' | b'.' => ATTRIBUTE,
            0x80..=0xff => WIDE,
            _ => 0,
        };
        i += 1;
    }
    t
}

static CLASS: [u8; 256] = class_table();

/// The class of `b`.
#[inline]
pub(super) fn class(b: u8) -> u8 {
    CLASS[usize::from(b)]
}

/// The class of the byte at `i`; 0 at the end.
#[inline]
pub(super) fn class_at(bytes: &[u8], i: usize) -> u8 {
    bytes.get(i).map_or(0, |b| class(*b))
}

/// The end of the run of bytes of the classes `of` that begins at `i`, and
/// the union of the classes found in it.
#[inline]
pub(super) fn run(bytes: &[u8], mut i: usize, of: u8) -> (usize, u8) {
    let mut found = 0;
    while let Some(&b) = bytes.get(i) {
        let c = class(b);
        if c & of == 0 {
            break;
        }
        found |= c;
        i += 1;
    }
    (i, found)
}

// What each kind of text stops at, apart from the characters that are errors
// everywhere (§2.1(2) and (3): a carriage return, which may be half of a line
// terminator, and the control characters), at which every kind stops.

/// A double-quoted literal: `"`, `{` and `\`.
pub(super) const IN_STRING: u8 = 1;
/// A raw string: `'`.
pub(super) const IN_RAW_STRING: u8 = 1 << 1;
/// The literals `re` and `cron`: `"` and `\`.
pub(super) const IN_RAW_TAGGED: u8 = 1 << 2;
/// Markup text: `<`, `{` and `\`.
pub(super) const IN_TEXT: u8 = 1 << 3;
/// Raw text: `<`.
pub(super) const IN_RAW_TEXT: u8 = 1 << 4;
/// A markup comment: `-`.
pub(super) const IN_COMMENT: u8 = 1 << 5;
/// A `//` comment: the line feed.
pub(super) const IN_LINE: u8 = 1 << 6;
/// A path: `"` and the line feed.
pub(super) const IN_PATH: u8 = 1 << 7;

const fn stop_table() -> [u8; 256] {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = match i as u8 {
            b'"' => IN_STRING | IN_RAW_TAGGED | IN_PATH,
            b'\\' => IN_STRING | IN_RAW_TAGGED | IN_TEXT,
            b'{' => IN_STRING | IN_TEXT,
            b'\'' => IN_RAW_STRING,
            b'<' => IN_TEXT | IN_RAW_TEXT,
            b'-' => IN_COMMENT,
            b'\n' => IN_LINE | IN_PATH,
            b'\t' => 0,
            0..=0x1f | 0x7f => 0xff,
            _ => 0,
        };
        i += 1;
    }
    t
}

static STOPS: [u8; 256] = stop_table();

/// The first byte from `i` on at which text of the kind `of` stops; the end
/// when there is none.
#[inline]
pub(super) fn plain(bytes: &[u8], mut i: usize, of: u8) -> usize {
    while let Some(&b) = bytes.get(i) {
        if STOPS[usize::from(b)] & of != 0 {
            break;
        }
        i += 1;
    }
    i
}

/// Whether `b` is one of the characters of §2.1(3).
#[inline]
pub(super) fn is_control(b: u8) -> bool {
    matches!(b, 0..=0x08 | 0x0b | 0x0c | 0x0e..=0x1f | 0x7f)
}

/// Whether the character at `i` is a carriage return that no line feed
/// follows (§2.1(2)).
#[inline]
pub(super) fn is_lone_return(bytes: &[u8], i: usize) -> bool {
    bytes.get(i) == Some(&b'\r') && bytes.get(i + 1) != Some(&b'\n')
}

/// The end of the white space at `i` (§2.1(4)).
#[inline]
pub(super) fn blanks(bytes: &[u8], mut i: usize) -> usize {
    while matches!(bytes.get(i), Some(b' ' | b'\t')) {
        i += 1;
    }
    i
}

/// Whether `c`, a character outside ASCII, has the shape of part of a name:
/// a letter or digit of any script, or a combining accent.
fn is_wordlike(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '\u{300}'..='\u{36f}')
}

/// The end of the run that begins at `i` of bytes of the classes `of` and of
/// characters outside ASCII that have the shape of part of a name. It is `i`
/// when nothing there has.
#[cold]
pub(super) fn wide_run(text: &str, mut i: usize, of: u8) -> usize {
    let bytes = text.as_bytes();
    loop {
        i = run(bytes, i, of).0;
        if class_at(bytes, i) & WIDE == 0 {
            return i;
        }
        match char_at(text, i) {
            Some(c) if is_wordlike(c) => i += c.len_utf8(),
            _ => return i,
        }
    }
}

/// The character at `i`, if `i` is where one begins.
pub(super) fn char_at(text: &str, i: usize) -> Option<char> {
    text.get(i..).and_then(|rest| rest.chars().next())
}

/// The length of the character at `i`; 1 at the end.
pub(super) fn char_len(text: &str, i: usize) -> usize {
    char_at(text, i).map_or(1, char::len_utf8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_control_characters_of_2_1_3_and_no_others() {
        for b in 0..=0xffu8 {
            let expected = (b <= 0x1f && !matches!(b, b'\t' | b'\n' | b'\r')) || b == 0x7f;
            assert_eq!(is_control(b), expected, "{b:#x}");
            // Every kind of text stops at them, and at a carriage return.
            assert_eq!(
                STOPS[usize::from(b)] == 0xff,
                expected || b == b'\r',
                "{b:#x}"
            );
        }
    }

    #[test]
    fn runs_end_where_their_classes_do() {
        assert_eq!(run(b"ab_1 c", 0, WORD), (4, LOWER | UNDERSCORE | DIGIT));
        assert_eq!(run(b"Ab-1", 0, WORD), (2, UPPER | LOWER));
        assert_eq!(run(b"Ab-1", 0, WORD | HYPHEN).0, 4);
        assert_eq!(run(b"", 0, WORD), (0, 0));
        assert_eq!(wide_run("né_1—x", 0, WORD), 5);
        assert_eq!(wide_run("e\u{301}a b", 0, WORD), 4);
        assert_eq!(wide_run("—x", 0, WORD), 0);
        assert_eq!(plain(b"ab\"c", 0, IN_STRING), 2);
        assert_eq!(plain(b"ab\"c", 0, IN_TEXT), 4);
    }
}
