//! The names and values of a query string or a form, as they were submitted.

use std::borrow::Cow;
use std::fmt;

use crate::text::Exceeded;
use crate::text::percent::{self, Plus};

/// The most pairs that a text which fills parameters may have (*interim*).
pub const MAX_PAIRS: usize = 10_000;

/// Why a query string or a form is refused as a whole: the answer is
/// `BadRequest`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum BadRequest {
    /// It is not UTF-8, or has a malformed escape.
    Malformed,
    /// It has more than [`MAX_PAIRS`] pairs.
    TooManyPairs,
    /// It gives a value of more than [`super::MAX_DEPTH`] records and lists
    /// inside one another.
    TooDeep,
    /// The records that its names open, and those that have to be there, have
    /// more than [`super::MAX_FIELDS`] fields together.
    TooManyFields,
    /// The paths of these fields have more than [`super::MAX_PATHS`] bytes
    /// together.
    PathsTooLong,
}

impl From<Exceeded> for BadRequest {
    fn from(what: Exceeded) -> Self {
        match what {
            Exceeded::Fields => BadRequest::TooManyFields,
            Exceeded::Paths => BadRequest::PathsTooLong,
        }
    }
}

impl fmt::Display for BadRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            BadRequest::Malformed => "the text has a malformed escape or is not UTF-8",
            BadRequest::TooManyPairs => "there are too many names",
            BadRequest::TooDeep => "a name leads too deep",
            BadRequest::TooManyFields => "the names open too many records",
            BadRequest::PathsTooLong => "the names of the fields are too long",
        })
    }
}

impl std::error::Error for BadRequest {}

/// What was submitted under a name.
#[derive(Clone, PartialEq, Eq)]
pub enum Given<'a> {
    /// A text.
    Text(Cow<'a, str>),
    /// The file of this number, which whoever has read the parts of the form
    /// keeps.
    File(u32),
}

impl Given<'_> {
    /// The text, if it is one.
    pub fn text(&self) -> Option<&str> {
        match self {
            Given::Text(s) => Some(s),
            Given::File(_) => None,
        }
    }
}

impl<'a, T: Into<Cow<'a, str>>> From<T> for Given<'a> {
    fn from(text: T) -> Self {
        Given::Text(text.into())
    }
}

/// Without the text: it can be a password.
impl fmt::Debug for Given<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Given::Text(s) => write!(f, "Text({} bytes)", s.len()),
            Given::File(n) => write!(f, "File({n})"),
        }
    }
}

/// The pairs of a query string or a form, in the order in which they were
/// submitted ([this module's parent](super) has the notes).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Pairs<'a> {
    list: Vec<(Cow<'a, str>, Given<'a>)>,
}

impl<'a> Pairs<'a> {
    /// None yet.
    pub const fn new() -> Pairs<'a> {
        Pairs { list: Vec::new() }
    }

    /// The pairs of a query string or of an `application/x-www-form-urlencoded`
    /// body that fills parameters. All of the text has to be well formed, also
    /// under names that nobody asks for.
    pub fn strict(raw: &'a [u8]) -> Result<Pairs<'a>, BadRequest> {
        let raw = std::str::from_utf8(raw).map_err(|_| BadRequest::Malformed)?;
        let decode = |part: &'a str, changes| {
            if changes {
                percent::decode(part, Plus::Space).map_err(|_| BadRequest::Malformed)
            } else {
                Ok(Cow::Borrowed(part))
            }
        };
        let mut pairs = Pairs::with_room_for(raw.len());
        for piece in Pieces::of(raw.as_bytes()) {
            let name = decode(&raw[piece.name], piece.name_changes)?;
            let value = decode(&raw[piece.value], piece.value_changes)?;
            pairs.push(name, value)?;
        }
        Ok(pairs)
    }

    /// The pairs of a query string for `req.query`, which refuses nothing: what
    /// is not well formed is kept as [`percent::decode_lossy`] does.
    pub fn lossy(raw: &'a [u8]) -> Pairs<'a> {
        let mut pairs = Pairs::with_room_for(raw.len());
        for piece in Pieces::of(raw) {
            let decode = |part| percent::decode_lossy(part, Plus::Space);
            pairs.push_any(decode(&raw[piece.name]), decode(&raw[piece.value]));
        }
        pairs
    }

    /// Room for the usual number of pairs in a text of this length: it is a
    /// few times the text at most.
    fn with_room_for(len: usize) -> Pairs<'a> {
        Pairs {
            list: Vec::with_capacity((len / 16 + 1).min(256)),
        }
    }

    /// Adds a pair that is decoded already: a part of a `multipart/form-data`
    /// body.
    pub fn push(
        &mut self,
        name: impl Into<Cow<'a, str>>,
        value: impl Into<Given<'a>>,
    ) -> Result<(), BadRequest> {
        if self.list.len() >= MAX_PAIRS {
            return Err(BadRequest::TooManyPairs);
        }
        self.push_any(name, value);
        Ok(())
    }

    /// Adds a pair, however many there are.
    pub(super) fn push_any(&mut self, name: impl Into<Cow<'a, str>>, value: impl Into<Given<'a>>) {
        self.list.push((name.into(), value.into()));
    }

    /// The number of pairs.
    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// All pairs, in order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&str, &Given<'a>)> + '_ {
        self.list.iter().map(|(name, value)| (&**name, value))
    }

    /// What was submitted under pair number `i`.
    pub(super) fn value(&self, i: u32) -> &Given<'a> {
        &self.list[i as usize].1
    }

    /// The value first given under `name`, as `req.query` finds it.
    pub fn first(&self, name: &str) -> Option<&Given<'a>> {
        self.iter().find(|(n, _)| *n == name).map(|(_, v)| v)
    }

    /// The value last given under `name`, which is the one that counts for a
    /// parameter (§15.4(5)): for a `Form`, and for the names that the runtime
    /// itself looks for.
    pub fn last(&self, name: &str) -> Option<&Given<'a>> {
        self.list.iter().rfind(|(n, _)| *n == name).map(|(_, v)| v)
    }

    /// Every value given under `name`, in order.
    pub fn all<'p>(&'p self, name: &'p str) -> impl Iterator<Item = &'p Given<'a>> + 'p {
        self.iter().filter(move |(n, _)| *n == name).map(|(_, v)| v)
    }

    /// The pairs as a query string, without a `?`, or as the body of a form.
    /// Read again, it gives the same pairs. A file has no text, and is left
    /// out.
    pub fn to_query(&self) -> String {
        let mut out = String::new();
        for (name, value) in self.iter() {
            let Given::Text(value) = value else { continue };
            if !out.is_empty() {
                out.push('&');
            }
            percent::encode_to(name, &mut out);
            out.push('=');
            percent::encode_to(value, &mut out);
        }
        out
    }
}

/// The names, and of what they were given its size, for the same reason as for
/// [`Given`]. A name without a value may be no name at all, as in `/?k3y`, or
/// in `/?k3y==` where the text is padded, so of such a one only the size is
/// shown too.
impl fmt::Debug for Pairs<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut map = f.debug_map();
        for (name, value) in self.iter() {
            let nothing = |text: &str| text.bytes().all(|b| b == b'=');
            match value.text().is_some_and(nothing) {
                true => map.key(&format_args!("{} bytes", name.len())),
                false => map.key(&name),
            };
            map.value(value);
        }
        map.finish()
    }
}

/// Where a name and its value stand in a text, and whether they have
/// something to decode.
struct Piece {
    name: std::ops::Range<usize>,
    value: std::ops::Range<usize>,
    name_changes: bool,
    value_changes: bool,
}

/// The pieces between the `&` of a text, but for the empty ones.
struct Pieces<'a> {
    raw: &'a [u8],
    at: usize,
}

impl<'a> Pieces<'a> {
    fn of(raw: &'a [u8]) -> Pieces<'a> {
        Pieces { raw, at: 0 }
    }
}

impl Iterator for Pieces<'_> {
    type Item = Piece;

    /// One look at each byte.
    fn next(&mut self) -> Option<Piece> {
        let raw = self.raw;
        let mut i = self.at;
        while raw.get(i) == Some(&b'&') {
            i += 1;
        }
        let start = i;
        if start == raw.len() {
            return None;
        }
        // Up to the next byte that is not plain, but for an escape.
        let scan = |i: &mut usize, changes: &mut bool| {
            while let Some(&b) = raw.get(*i) {
                match ROLES[usize::from(b)] {
                    Role::Plain => {}
                    Role::Escape => *changes = true,
                    role => return role,
                }
                *i += 1;
            }
            Role::End
        };
        let mut name_changes = false;
        let mut value_changes = false;
        let mut role = scan(&mut i, &mut name_changes);
        let name = start..i;
        let mut value = i..i;
        if role == Role::Parting {
            i += 1;
            value.start = i;
            role = scan(&mut i, &mut value_changes);
            // Only the first one parts.
            while role == Role::Parting {
                i += 1;
                role = scan(&mut i, &mut value_changes);
            }
            value.end = i;
        }
        self.at = i;
        Some(Piece {
            name,
            value,
            name_changes,
            value_changes,
        })
    }
}

/// What a byte does in a text of pairs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Plain,
    /// It is decoded: `%` and `+`.
    Escape,
    /// `=`.
    Parting,
    /// `&`, and what comes after the last byte.
    End,
}

static ROLES: [Role; 256] = {
    let mut roles = [Role::Plain; 256];
    roles[b'%' as usize] = Role::Escape;
    roles[b'+' as usize] = Role::Escape;
    roles[b'=' as usize] = Role::Parting;
    roles[b'&' as usize] = Role::End;
    roles
};
