//! Header names, header values, statuses and the response's header list.
//!
//! The invariants live in the types: a [`HeaderName`] is a lower-case token,
//! a [`HeaderValue`] holds only octets that are safe on every protocol, and a
//! [`HeaderList`] never holds a field that frames the message. A driver can
//! therefore write a response head without checking it again, and no value
//! that reaches this module can inject a header (§27 row 26).

use std::fmt;

use bytes::Bytes;
use smallvec::SmallVec;

/// `tchar` of RFC 9110 §5.6.2.
pub(crate) const fn is_tchar(b: u8) -> bool {
    matches!(b,
        b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.'
        | b'^' | b'_' | b'`' | b'|' | b'~'
        | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z')
}

/// A non-empty run of `tchar`.
pub(crate) fn is_token(s: &[u8]) -> bool {
    !s.is_empty() && s.iter().all(|&b| is_tchar(b))
}

/// An octet allowed inside a field value: HTAB, SP, VCHAR and `obs-text`
/// (RFC 9110 §5.5). Every other control octet, CR, LF, NUL and DEL included,
/// is refused.
pub(crate) const fn is_field_octet(b: u8) -> bool {
    b == b'\t' || (b >= 0x20 && b != 0x7f)
}

/// A field value as every protocol accepts it: allowed octets only, and no
/// white space at either end (RFC 9113 §8.2.1 makes that malformed in
/// HTTP/2; RFC 9110 §5.5 strips it in HTTP/1.1).
pub(crate) fn check_value(v: &[u8]) -> Result<(), HeaderError> {
    if let Some(&b) = v.iter().find(|&&b| !is_field_octet(b)) {
        return Err(HeaderError::ValueOctet(b));
    }
    match (v.first(), v.last()) {
        (Some(b' ' | b'\t'), _) | (_, Some(b' ' | b'\t')) => Err(HeaderError::ValueWhitespace),
        _ => Ok(()),
    }
}

/// Why a header name, a header value or a header list entry was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum HeaderError {
    /// The name is empty or holds an octet that is not a token character.
    Name,
    /// The value holds this octet, which no protocol may carry in a field
    /// value (a control octet, DEL, CR, LF or NUL).
    ValueOctet(u8),
    /// The value begins or ends with a space or a tab.
    ValueWhitespace,
    /// The name is one the transport writes itself from the body and the
    /// connection (`content-length`, `transfer-encoding`, `connection`,
    /// `keep-alive`, `proxy-connection`, `upgrade`, `te`, `trailer`).
    TransportOwned,
    /// A request head or a packed index refers outside its buffer, or the
    /// whole head is longer than `u32::MAX` bytes.
    Bounds,
}

impl fmt::Display for HeaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name => f.write_str("a header name must be a non-empty token"),
            Self::ValueOctet(b) => write!(f, "a header value must not contain the octet 0x{b:02x}"),
            Self::ValueWhitespace => {
                f.write_str("a header value must not begin or end with white space")
            }
            Self::TransportOwned => f.write_str("the transport writes this header itself"),
            Self::Bounds => f.write_str("a header refers outside its buffer"),
        }
    }
}

impl std::error::Error for HeaderError {}

/// Names the transport derives from the body and the connection. A handler
/// never sets them; HTTP/2 and HTTP/3 forbid the hop-by-hop ones outright
/// (RFC 9113 §8.2.2, RFC 9114 §4.2). §13.2 lists only three of these as the
/// runtime's (with `set-cookie`, which the runtime writes through this list);
/// the web runtime treats a program that sets any of the eight as it treats
/// those three (interim reading, reported as an SF candidate).
const TRANSPORT_OWNED: [&str; 8] = [
    "connection",
    "content-length",
    "keep-alive",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// A response header name: a token in lower case.
///
/// HTTP/2 and HTTP/3 require lower case on the wire; HTTP/1.1 compares names
/// without regard to case. Names are lower-cased on every protocol so that a
/// program's response is the same bytes whichever protocol carries it.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct HeaderName(Bytes);

impl HeaderName {
    /// A name known when the program is compiled. Panics (at compile time in
    /// a constant) unless `name` is a non-empty lower-case token.
    pub const fn from_static(name: &'static str) -> HeaderName {
        let b = name.as_bytes();
        assert!(!b.is_empty(), "header name is empty");
        let mut i = 0;
        while i < b.len() {
            assert!(
                is_tchar(b[i]) && !b[i].is_ascii_uppercase(),
                "header name must be a lower-case token"
            );
            i += 1;
        }
        HeaderName(Bytes::from_static(b))
    }

    /// Checks `name` and lower-cases it. Copies the name once.
    pub fn new(name: &str) -> Result<HeaderName, HeaderError> {
        if !is_token(name.as_bytes()) {
            return Err(HeaderError::Name);
        }
        Ok(HeaderName(Bytes::from(name.to_ascii_lowercase())))
    }

    /// The name, in lower case.
    pub fn as_str(&self) -> &str {
        // A token is ASCII, so this never takes the error branch.
        std::str::from_utf8(&self.0).unwrap_or_default()
    }

    /// The name's bytes, in lower case.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Whether the transport writes this name itself (see
    /// [`HeaderError::TransportOwned`]).
    pub fn is_transport_owned(&self) -> bool {
        TRANSPORT_OWNED.contains(&self.as_str())
    }
}

impl fmt::Debug for HeaderName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

/// A response header value: octets that are safe on every protocol, with no
/// white space at either end.
///
/// This is the transport's own rule and guarantees that no value can split a
/// header on the wire. The fault of §13.2 for a "control character" in a
/// value set by a program is the web runtime's to raise, before the value
/// reaches this type.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct HeaderValue(Bytes);

impl HeaderValue {
    /// A value known when the program is compiled. Panics (at compile time
    /// in a constant) unless the value is valid.
    pub const fn from_static(value: &'static str) -> HeaderValue {
        let b = value.as_bytes();
        let mut i = 0;
        while i < b.len() {
            assert!(is_field_octet(b[i]), "header value holds a control octet");
            i += 1;
        }
        if let (Some(first), Some(last)) = (b.first(), b.last()) {
            assert!(
                !matches!(*first, b' ' | b'\t') && !matches!(*last, b' ' | b'\t'),
                "header value begins or ends with white space"
            );
        }
        HeaderValue(Bytes::from_static(b))
    }

    /// Checks `value` and keeps it without copying it.
    pub fn new(value: impl Into<Bytes>) -> Result<HeaderValue, HeaderError> {
        let value = value.into();
        check_value(&value)?;
        Ok(HeaderValue(value))
    }

    /// The value's bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The value as shared bytes, for a driver that writes it.
    pub fn to_bytes(&self) -> Bytes {
        self.0.clone()
    }
}

impl fmt::Debug for HeaderValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match std::str::from_utf8(&self.0) {
            Ok(s) => fmt::Debug::fmt(s, f),
            Err(_) => fmt::Debug::fmt(&self.0, f),
        }
    }
}

/// A response status, 100 to 599.
///
/// A handler's [`Response`](super::Response) carries a final status (200 to
/// 599) or, for an accepted upgrade only, 101. The status line's reason
/// phrase is the driver's (HTTP/2 and HTTP/3 have none).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Status(u16);

impl Status {
    /// 101, for an accepted upgrade (see [`Upgrade::accept`](super::Upgrade::accept)).
    pub const SWITCHING_PROTOCOLS: Status = Status(101);
    /// 200.
    pub const OK: Status = Status(200);
    /// 201.
    pub const CREATED: Status = Status(201);
    /// 204, which carries no body.
    pub const NO_CONTENT: Status = Status(204);
    /// 205, which carries no body.
    pub const RESET_CONTENT: Status = Status(205);
    /// 304, which carries no body.
    pub const NOT_MODIFIED: Status = Status(304);
    /// 400.
    pub const BAD_REQUEST: Status = Status(400);
    /// 404.
    pub const NOT_FOUND: Status = Status(404);
    /// 413.
    pub const PAYLOAD_TOO_LARGE: Status = Status(413);
    /// 426.
    pub const UPGRADE_REQUIRED: Status = Status(426);
    /// 500.
    pub const INTERNAL_SERVER_ERROR: Status = Status(500);
    /// 503.
    pub const SERVICE_UNAVAILABLE: Status = Status(503);

    /// `Some` for 100 to 599.
    pub const fn new(code: u16) -> Option<Status> {
        if code >= 100 && code <= 599 {
            Some(Status(code))
        } else {
            None
        }
    }

    /// The code.
    pub const fn code(self) -> u16 {
        self.0
    }

    /// 100 to 199.
    pub const fn is_informational(self) -> bool {
        self.0 < 200
    }

    /// Whether a response with this status carries no body by definition
    /// (1xx; 204, RFC 9110 §15.3.5; 205, §15.3.6; 304, §15.4.5).
    pub const fn forbids_body(self) -> bool {
        self.0 < 200 || self.0 == 204 || self.0 == 205 || self.0 == 304
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

/// The header fields of a response, in the order they were added.
///
/// Eight fields are kept inline, which covers the headers §13.4 adds to
/// every response; a ninth moves the list to the heap. Names are compared
/// exactly, since every [`HeaderName`] is lower case. Order is kept, though
/// no conformance case asserts it (SF-13).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeaderList {
    fields: SmallVec<[(HeaderName, HeaderValue); 8]>,
}

impl HeaderList {
    /// An empty list.
    pub fn new() -> HeaderList {
        HeaderList::default()
    }

    /// Adds a field after the others, keeping fields of the same name.
    pub fn append(&mut self, name: HeaderName, value: HeaderValue) -> Result<(), HeaderError> {
        if name.is_transport_owned() {
            return Err(HeaderError::TransportOwned);
        }
        self.fields.push((name, value));
        Ok(())
    }

    /// Replaces every field of this name with one field, in the place of the
    /// first (or last, if there was none). This is the replacement rule of
    /// §13.4: the application's field wins over the runtime's.
    pub fn set(&mut self, name: HeaderName, value: HeaderValue) -> Result<(), HeaderError> {
        if name.is_transport_owned() {
            return Err(HeaderError::TransportOwned);
        }
        match self.fields.iter().position(|(n, _)| *n == name) {
            Some(first) => {
                self.fields[first].1 = value;
                let mut i = first + 1;
                while i < self.fields.len() {
                    if self.fields[i].0 == name {
                        self.fields.remove(i);
                    } else {
                        i += 1;
                    }
                }
            }
            None => self.fields.push((name, value)),
        }
        Ok(())
    }

    /// Removes every field of this name; returns how many there were.
    pub fn remove(&mut self, name: &HeaderName) -> usize {
        let before = self.fields.len();
        self.fields.retain(|(n, _)| n != name);
        before - self.fields.len()
    }

    /// The first value of `name`, which must be lower case.
    pub fn get(&self, name: &str) -> Option<&HeaderValue> {
        self.fields
            .iter()
            .find(|(n, _)| n.as_str() == name)
            .map(|(_, v)| v)
    }

    /// Every value of `name`, in order.
    pub fn get_all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a HeaderValue> + 'a {
        self.fields
            .iter()
            .filter(move |(n, _)| n.as_str() == name)
            .map(|(_, v)| v)
    }

    /// Every field, in order.
    pub fn iter(&self) -> impl Iterator<Item = (&HeaderName, &HeaderValue)> {
        self.fields.iter().map(|(n, v)| (n, v))
    }

    /// The number of fields.
    pub fn len(&self) -> usize {
        self.fields.len()
    }

    /// Whether the list is empty.
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// Whether the list has moved to the heap (more than eight fields).
    pub fn spilled(&self) -> bool {
        self.fields.spilled()
    }
}
