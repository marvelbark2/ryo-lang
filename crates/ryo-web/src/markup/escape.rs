//! What is written instead of a byte, by the position of the text.
//!
//! All of it is one loop ([`replace`]), which works in runs: as many bytes as
//! can stay go out together, and then what is written for the one that ends the
//! run. Such a byte is ASCII or begins a character, so a text that was UTF-8
//! still is.

/// Where a text of the program stands.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Position {
    /// Between tags.
    Content,
    /// Inside the quotes of an attribute.
    Attribute,
    /// Inside the quotes of an attribute that takes a `Raw` (§14.3(4)).
    TrustedAttribute,
}

/// Hands `text` to `push`, piece by piece, as it is written at `position`
/// (§14.8(10)).
#[inline]
pub(super) fn markup<E>(
    text: &[u8],
    position: Position,
    push: &mut impl FnMut(&[u8]) -> Result<(), E>,
) -> Result<(), E> {
    let entity = |rest: &[u8]| {
        let entity: &'static [u8] = match rest[0] {
            b'&' => b"&amp;",
            b'<' => b"&lt;",
            b'>' => b"&gt;",
            _ => b"&quot;",
        };
        Some((entity, 1))
    };
    // A closure for each position, so that each has a loop without a question
    // about it.
    match position {
        Position::Content => replace(text, |b| matches!(b, b'&' | b'<' | b'>'), entity, push),
        Position::Attribute => {
            let hit = |b| matches!(b, b'&' | b'<' | b'>' | b'"');
            replace(text, hit, entity, push)
        }
        Position::TrustedAttribute => replace(text, |b| matches!(b, b'&' | b'"'), entity, push),
    }
}

/// What a control character is inside of a JSON string, by its number.
const CONTROLS: [&[u8]; 32] = [
    b"\\u0000", b"\\u0001", b"\\u0002", b"\\u0003", b"\\u0004", b"\\u0005", b"\\u0006", b"\\u0007",
    b"\\b", b"\\t", b"\\n", b"\\u000b", b"\\f", b"\\r", b"\\u000e", b"\\u000f", b"\\u0010",
    b"\\u0011", b"\\u0012", b"\\u0013", b"\\u0014", b"\\u0015", b"\\u0016", b"\\u0017", b"\\u0018",
    b"\\u0019", b"\\u001a", b"\\u001b", b"\\u001c", b"\\u001d", b"\\u001e", b"\\u001f",
];

/// Hands `text` to `push` as the inside of a JSON string (§24.3).
#[inline]
pub(super) fn json_string<E>(
    text: &[u8],
    push: &mut impl FnMut(&[u8]) -> Result<(), E>,
) -> Result<(), E> {
    let hit = |b| b < 0x20 || b == b'"' || b == b'\\';
    let escape = |rest: &[u8]| {
        let escape = match rest[0] {
            b'"' => b"\\\"",
            b'\\' => b"\\\\",
            control => CONTROLS[usize::from(control)],
        };
        Some((escape, 1))
    };
    replace(text, hit, escape, push)
}

/// Hands `json`, a whole JSON text, to `push` so that it can stand in a
/// `script` element (§14.6). None of these characters occurs in JSON outside of
/// a string, so each of them can be an escape.
#[inline]
pub(super) fn script<E>(
    json: &[u8],
    push: &mut impl FnMut(&[u8]) -> Result<(), E>,
) -> Result<(), E> {
    // U+2028 and U+2029 are E2 80 A8 and E2 80 A9.
    let hit = |b| matches!(b, b'&' | b'<' | b'>' | 0xe2);
    let escape = |rest: &[u8]| match rest {
        [b'<', ..] => Some((&b"\\u003c"[..], 1)),
        [b'>', ..] => Some((&b"\\u003e"[..], 1)),
        [b'&', ..] => Some((&b"\\u0026"[..], 1)),
        [0xe2, 0x80, 0xa8, ..] => Some((&b"\\u2028"[..], 3)),
        [0xe2, 0x80, 0xa9, ..] => Some((&b"\\u2029"[..], 3)),
        _ => None,
    };
    replace(json, hit, escape, push)
}

/// Goes through `text`. Of what begins with a byte that `hit` picks, `instead`
/// says what is written for it and how many bytes that takes the place of, or
/// `None` if it stays after all.
#[inline]
fn replace<E>(
    text: &[u8],
    hit: impl Fn(u8) -> bool,
    instead: impl Fn(&[u8]) -> Option<(&'static [u8], usize)>,
    push: &mut impl FnMut(&[u8]) -> Result<(), E>,
) -> Result<(), E> {
    let (mut done, mut at) = (0, 0);
    while let Some(n) = find(&text[at..], &hit) {
        at += n;
        match instead(&text[at..]) {
            Some((new, length)) => {
                push(&text[done..at])?;
                push(new)?;
                at += length;
                done = at;
            }
            None => at += 1,
        }
    }
    push(&text[done..])
}

/// The place of the first byte that `hit` picks.
#[inline]
fn find(text: &[u8], hit: &impl Fn(u8) -> bool) -> Option<usize> {
    let mut at = 0;
    // All 16 are asked, without a way out between them: so the compiler makes
    // it one step for the processor.
    while let Some(block) = text[at..].first_chunk::<16>() {
        if block.iter().fold(false, |any, &b| any | hit(b)) {
            break;
        }
        at += block.len();
    }
    let n = text[at..].iter().position(|&b| hit(b))?;
    Some(at + n)
}
