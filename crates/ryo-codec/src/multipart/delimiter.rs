//! What stands between the parts of a body, and how it is found.

use std::fmt;

use super::BadRequest;
use super::params::{BLANKS, Params};

/// What a delimiter begins with, before the boundary.
const LEAD: &[u8; 4] = b"\r\n--";

/// The most characters of a boundary (RFC 2046 §5.1.1).
const MAX_BOUNDARY: usize = 70;

/// The delimiter of a form: a line end, two hyphens and the boundary that the
/// `Content-Type` names.
#[derive(Clone, PartialEq, Eq)]
pub struct Delimiter {
    bytes: [u8; LEAD.len() + MAX_BOUNDARY],
    len: usize,
}

impl Delimiter {
    /// The delimiter that a `Content-Type` states, for example
    /// `multipart/form-data; boundary=----7f3a`. Whether the media type is that
    /// of a form is for the caller to look at.
    ///
    /// [`BadRequest::NoBoundary`] if there is no parameter `boundary`, if there
    /// are two, if it is none that RFC 2046 allows, or if the parameters are not
    /// well formed (the [notes](super) say what is).
    pub fn of(content_type: &str) -> Result<Delimiter, BadRequest> {
        let params = content_type.find(';').map_or("", |at| &content_type[at..]);
        let mut params = Params::new(params);
        let mut found = None;
        while let Some((name, value)) = params.next().map_err(|_| BadRequest::NoBoundary)? {
            if name.eq_ignore_ascii_case("boundary") && found.replace(value).is_some() {
                return Err(BadRequest::NoBoundary);
            }
        }
        let boundary = found.ok_or(BadRequest::NoBoundary)?;
        let fits = (1..=MAX_BOUNDARY).contains(&boundary.len())
            && boundary.bytes().all(in_boundary)
            && !boundary.ends_with(BLANKS);
        if !fits {
            return Err(BadRequest::NoBoundary);
        }
        let mut bytes = [0; LEAD.len() + MAX_BOUNDARY];
        let len = LEAD.len() + boundary.len();
        bytes[..LEAD.len()].copy_from_slice(LEAD);
        bytes[LEAD.len()..len].copy_from_slice(boundary.as_bytes());
        Ok(Delimiter { bytes, len })
    }

    /// All of it.
    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    /// What a line begins with that is one: all of it but the line end.
    pub(super) fn line(&self) -> &[u8] {
        &self.bytes()[2..]
    }

    /// How many of `bytes` go on with a delimiter that has begun with `matched`
    /// bytes.
    pub(super) fn goes_on(&self, matched: usize, bytes: &[u8]) -> usize {
        let expected = self.bytes()[matched..].iter();
        expected.zip(bytes).take_while(|(a, b)| a == b).count()
    }

    /// The first place in `bytes` where a delimiter begins, and how many of its
    /// bytes are there: all of them, or those up to the end of `bytes`.
    ///
    /// Its first byte is a CR, and no other one of it is. So a place where the
    /// comparison fails needs no second look: the next delimiter begins behind
    /// the bytes that were the same.
    pub(super) fn find(&self, bytes: &[u8]) -> Option<(usize, usize)> {
        let mut from = 0;
        loop {
            let at = from + candidate(&bytes[from..])?;
            let same = self.goes_on(0, &bytes[at..]);
            if same == self.len || at + same == bytes.len() {
                return Some((at, same));
            }
            from = at + same;
        }
    }
}

/// Without the boundary, which the client has chosen.
impl fmt::Debug for Delimiter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Delimiter")
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}

/// Whether RFC 2046 §5.1.1 lets `b` stand in a boundary.
const fn in_boundary(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'\''
                | b'('
                | b')'
                | b'+'
                | b'_'
                | b','
                | b'-'
                | b'.'
                | b'/'
                | b':'
                | b'='
                | b'?'
                | b' '
        )
}

/// How many bytes are looked at together.
const BLOCK: usize = 32;

/// How far the second byte that is looked at lies behind the first: a CR, and
/// the first hyphen of [`LEAD`].
const APART: usize = 2;

/// The first place in `bytes` that may begin a delimiter: a CR with a hyphen
/// two bytes on, or one so near to the end that this cannot be seen.
///
/// Nearly all of the time for a file is spent here. In random bytes one of 256
/// is a CR, and in a text each line has one, but the two bytes together are
/// rare in both. The loop over a block has no branch, so that the compiler
/// makes vector instructions of it, on every machine and without `unsafe`.
fn candidate(bytes: &[u8]) -> Option<usize> {
    let mut at = 0;
    while let Some(window) = bytes[at..].first_chunk::<{ BLOCK + APART }>() {
        let (crs, hyphens) = (&window[..BLOCK], &window[APART..]);
        let pairs = crs.iter().zip(hyphens);
        let any = pairs.fold(0, |any, (a, b)| {
            any | (u8::from(*a == LEAD[0]) & u8::from(*b == LEAD[APART]))
        });
        if any != 0 {
            break;
        }
        at += BLOCK;
    }
    let rest = &bytes[at..];
    let begins =
        |i: usize| rest[i] == LEAD[0] && rest.get(i + APART).is_none_or(|b| *b == LEAD[APART]);
    (0..rest.len()).find(|&i| begins(i)).map(|i| at + i)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boundary(content_type: &str) -> Result<String, BadRequest> {
        let delimiter = Delimiter::of(content_type)?;
        let boundary = delimiter.bytes().strip_prefix(LEAD).unwrap();
        Ok(String::from_utf8(boundary.to_vec()).unwrap())
    }

    /// RFC 2046 §5.1.1, RFC 7578 §4.1.
    #[test]
    fn the_boundary_is_a_parameter_of_the_media_type() {
        for (content_type, expected) in [
            ("multipart/form-data; boundary=X", "X"),
            ("multipart/form-data;BOUNDARY=X", "X"),
            ("multipart/form-data; charset=utf-8; Boundary=\"X\" ;", "X"),
            ("multipart/form-data; boundary=\"a b\"", "a b"),
            ("multipart/form-data; boundary=a=b/c:d; x=y", "a=b/c:d"),
            ("multipart/form-data;;boundary=----7f3a\t", "----7f3a"),
            ("m/f; boundary=\"'()+_,-./:=? z\"", "'()+_,-./:=? z"),
            // Whatever the media type is.
            ("text/plain; boundary=X", "X"),
            ("; boundary=X", "X"),
            // A boundary of another name is another parameter.
            ("m/f; x-boundary=Y; boundary=X; boundary*=Z", "X"),
        ] {
            assert_eq!(boundary(content_type).as_deref(), Ok(expected));
        }
    }

    #[test]
    fn a_boundary_has_1_to_70_characters() {
        let of = |n| boundary(&format!("m/f; boundary={}", "x".repeat(n)));
        assert_eq!(of(0), Err(BadRequest::NoBoundary));
        assert_eq!(of(1).as_deref(), Ok("x"));
        assert_eq!(of(70), Ok("x".repeat(70)));
        assert_eq!(of(71), Err(BadRequest::NoBoundary));
    }

    #[test]
    fn what_is_no_boundary() {
        for content_type in [
            "",
            "multipart/form-data",
            "multipart/form-data;",
            "multipart/form-data boundary=X",
            "multipart/form-data; charset=utf-8",
            "multipart/form-data; boundary",
            "multipart/form-data; boundary =X",
            "multipart/form-data; boundary= X",
            "multipart/form-data; boundary=\"\"",
            "multipart/form-data; boundary=\"X",
            "multipart/form-data; boundary=\"X\"Y",
            "multipart/form-data; boundary=\"X \"",
            "multipart/form-data; boundary=\"a\tb\"",
            "multipart/form-data; boundary=\"a\\\"b\"",
            "multipart/form-data; boundary=a\"b",
            "multipart/form-data; boundary=a*b",
            "multipart/form-data; boundary=é",
            "multipart/form-data; boundary=X; boundary=X",
            "multipart/form-data; boundary=X; Boundary=Y",
            // One that cannot be read makes the others doubtful.
            "multipart/form-data; charset; boundary=X",
            "multipart/form-data; boundary=X; charset",
        ] {
            assert_eq!(boundary(content_type), Err(BadRequest::NoBoundary));
        }
    }

    /// The search over blocks against one that looks at each place.
    #[test]
    fn a_delimiter_is_found_at_every_place_and_cut_at_every_byte() {
        let delimiter = Delimiter::of("m/f; boundary=-a-").unwrap();
        let whole = delimiter.bytes();
        let slow = |bytes: &[u8]| {
            (0..bytes.len()).find_map(|at| {
                let rest = &bytes[at..];
                let n = rest.len().min(whole.len());
                (rest[..n] == whole[..n]).then_some((at, n))
            })
        };
        // What stands before it: nothing like it, or much.
        let fillers: [&[u8]; 6] = [b"x", b"\r", b"\r\n", b"\r\n--", b"\r\n--a", b"\r--"];
        for filler in fillers {
            for before in 0..120 {
                let mut bytes: Vec<u8> = filler.iter().copied().cycle().take(before).collect();
                for n in 0..=whole.len() {
                    bytes.truncate(before);
                    bytes.extend(&whole[..n]);
                    assert_eq!(delimiter.find(&bytes), slow(&bytes), "{bytes:?}");
                    bytes.extend(b"\r--");
                    assert_eq!(delimiter.find(&bytes), slow(&bytes), "{bytes:?}");
                }
            }
        }
    }

    #[test]
    fn it_is_shown_without_the_boundary() {
        let shown = format!("{:?}", Delimiter::of("m/f; boundary=s3cret").unwrap());
        assert_eq!(shown, "Delimiter { len: 10, .. }");
    }
}
