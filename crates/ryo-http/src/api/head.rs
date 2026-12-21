//! The request head: method, target, version, authority, header fields, the
//! connection it arrived on, and the client as the proxy rules resolve it.
//!
//! A [`RequestHead<'r>`] borrows every byte from the driver: header fields
//! are slices of the driver's own storage, never copies. The borrow lasts
//! while the handler's future runs (see [`Handler`](super::Handler)); work
//! that outlives it takes one compact copy with
//! [`RequestHead::to_owned_head`].

use std::fmt;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};

use super::fields::{HeaderError, check_value, is_token};
use super::proxy::{ForwardingError, TrustedProxies, resolve_client};
use super::upgrade::UpgradeProtocol;

/// A request method. The text as received is
/// [`RequestHead::method_str`]; methods are case-sensitive, so `get` is
/// [`Method::Other`], not [`Method::Get`]. More methods may be named later,
/// so a `match` keeps a wildcard arm.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Method {
    /// `GET`.
    Get,
    /// `HEAD`, which §12.13(1) processes as a `get` without sending the body.
    Head,
    /// `POST`.
    Post,
    /// `PUT`.
    Put,
    /// `PATCH`.
    Patch,
    /// `DELETE`.
    Delete,
    /// `OPTIONS`.
    Options,
    /// `CONNECT`, which reaches a handler only as an HTTP/2 or HTTP/3
    /// upgrade (extended CONNECT). A tunnel request (a `CONNECT` that offers
    /// no upgrade) is refused by the driver before the head is built
    /// ([`RefusalCause::Unsupported`](super::RefusalCause::Unsupported)), and
    /// [`RequestHead::new`] refuses one that gets that far
    /// ([`HeadError::Upgrade`]).
    Connect,
    /// `TRACE`.
    Trace,
    /// Any other token.
    Other,
}

impl Method {
    /// Classifies a method token, case-sensitively.
    pub fn parse(token: &str) -> Method {
        match token {
            "GET" => Method::Get,
            "HEAD" => Method::Head,
            "POST" => Method::Post,
            "PUT" => Method::Put,
            "PATCH" => Method::Patch,
            "DELETE" => Method::Delete,
            "OPTIONS" => Method::Options,
            "CONNECT" => Method::Connect,
            "TRACE" => Method::Trace,
            _ => Method::Other,
        }
    }
}

/// The protocol version of a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Version {
    /// HTTP/1.0.
    Http10,
    /// HTTP/1.1.
    Http11,
    /// HTTP/2.
    Http2,
    /// HTTP/3 [§1.1], served later by a driver behind these same types.
    Http3,
}

/// `http` or `https`: the closed set of request schemes (`ws` and `wss`
/// are upgrades of these), so a `match` need not keep a wildcard arm.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scheme {
    /// Clear text.
    Http,
    /// TLS. Always the scheme of a connection that carries HTTP/3
    /// ([`HeadError::Version`]); a trusted proxy may still report `http` as
    /// the client's scheme.
    Https,
}

impl Scheme {
    /// `"http"` or `"https"`, the text of `req.scheme`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Scheme::Http => "http",
            Scheme::Https => "https",
        }
    }
}

/// The connection a request arrived on, as it was when the request arrived.
/// Usually one per connection, shared by every exchange on it; a driver
/// whose connection can change its peer address (QUIC connection
/// migration) gives each request the description current when the request
/// arrived, keeping the same `id`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConnectionInfo {
    /// A number the driver gives the connection, unique in the process.
    pub id: u64,
    /// The socket's peer: a client, or a proxy in front of the application.
    pub peer: SocketAddr,
    /// The socket's local address.
    pub local: SocketAddr,
    /// `https` when the connection is TLS.
    pub scheme: Scheme,
}

impl ConnectionInfo {
    /// Describes a connection.
    pub fn new(id: u64, peer: SocketAddr, local: SocketAddr, scheme: Scheme) -> ConnectionInfo {
        ConnectionInfo {
            id,
            peer,
            local,
            scheme,
        }
    }
}

/// The client as the rules of §25.2 (`server.trusted_proxies`) resolve it:
/// the values of `req.ip`, `req.host` and `req.scheme` (§12.7(4)).
///
/// Computed once, by [`RequestHead::new`], from the socket's peer, the
/// request's authority, the connection's scheme and, when the peer is a
/// trusted proxy, the forwarding headers. See [`resolve_client`] for the
/// exact reading. Made only there; more facts may be added later.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Client<'r> {
    /// The client's address, canonical (an IPv4-mapped IPv6 address is
    /// IPv4). `req.ip` is its `Display` text: no port, no brackets.
    pub ip: IpAddr,
    /// The host as received: the authority of the request, or the one a
    /// trusted proxy reported. May carry a port.
    pub host: &'r str,
    /// The scheme the client used.
    pub scheme: Scheme,
    /// Whether any of the three came from a forwarding header.
    pub forwarded: bool,
}

/// One request header field: a token name as received (any case) and a
/// value without surrounding white space.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct HeaderField<'r> {
    name: &'r str,
    value: &'r [u8],
}

impl<'r> HeaderField<'r> {
    /// Checks a field. The value must already have its surrounding white
    /// space removed, as every parser does (RFC 9110 §5.5).
    pub fn new(name: &'r str, value: &'r [u8]) -> Result<HeaderField<'r>, HeaderError> {
        if !is_token(name.as_bytes()) {
            return Err(HeaderError::Name);
        }
        check_value(value)?;
        Ok(HeaderField { name, value })
    }

    /// The name, as received.
    pub fn name(&self) -> &'r str {
        self.name
    }

    /// The value's bytes. Not necessarily UTF-8 (`obs-text` is allowed).
    pub fn value(&self) -> &'r [u8] {
        self.value
    }

    /// The value, if it is UTF-8.
    pub fn value_str(&self) -> Option<&'r str> {
        std::str::from_utf8(self.value).ok()
    }
}

impl fmt::Debug for HeaderField<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = String::from_utf8_lossy(self.value);
        f.debug_tuple("HeaderField")
            .field(&self.name)
            .field(&value)
            .finish()
    }
}

/// The position of one header field in a driver's buffer: byte ranges of its
/// name and of its value. A parser that records offsets into its read buffer
/// hands them over as they are, with no slice built per field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackedField {
    name: (u32, u32),
    value: (u32, u32),
}

impl PackedField {
    /// A field whose name is `buf[name.0..name.1]` and whose value is
    /// `buf[value.0..value.1]`.
    pub const fn new(name: (u32, u32), value: (u32, u32)) -> PackedField {
        PackedField { name, value }
    }

    fn slice(buf: &[u8], r: (u32, u32)) -> Option<&[u8]> {
        buf.get(r.0 as usize..r.1 as usize)
    }
}

#[derive(Clone, Copy)]
enum Repr<'r> {
    Fields(&'r [HeaderField<'r>]),
    Packed {
        buf: &'r [u8],
        index: &'r [PackedField],
    },
}

/// The header fields of a request, borrowed from the driver.
///
/// Fields of one name keep their arrival order, which is
/// what `req.headers(name)` and the proxy rules depend on. The order across
/// different names is the driver's: an offset-recording parser keeps the
/// order of arrival, while a driver over another library's header map (hyper's
/// `HeaderMap` groups values by name) gives each name's fields together.
///
/// Two representations, one view: a slice of [`HeaderField`]s (what a driver
/// built over another library's header map produces), or a buffer with an
/// index of [`PackedField`]s (what an offset-recording parser produces, and
/// what [`OwnedRequestHead`] uses). Lookups are linear and compare names
/// without regard to case; a request has tens of fields, so a scan of
/// contiguous memory beats hashing them.
///
/// HTTP/2 and HTTP/3 may split `cookie` into several fields (RFC 9113
/// §8.2.3). The HTTP/2 driver joins them into one field; a reader of cookies
/// still joins every `cookie` value with `"; "`, since other sources of a
/// head may not.
#[derive(Clone, Copy)]
pub struct Headers<'r> {
    repr: Repr<'r>,
}

impl<'r> Headers<'r> {
    /// No fields.
    pub const EMPTY: Headers<'static> = Headers {
        repr: Repr::Fields(&[]),
    };

    /// Fields already checked by [`HeaderField::new`].
    pub fn from_fields(fields: &'r [HeaderField<'r>]) -> Headers<'r> {
        Headers {
            repr: Repr::Fields(fields),
        }
    }

    /// Fields at the positions of `index` in `buf`. Checks every position
    /// and every field, in one pass over the head's bytes.
    pub fn from_packed(
        buf: &'r [u8],
        index: &'r [PackedField],
    ) -> Result<Headers<'r>, HeaderError> {
        if u32::try_from(buf.len()).is_err() {
            return Err(HeaderError::Bounds);
        }
        for f in index {
            let name = PackedField::slice(buf, f.name).ok_or(HeaderError::Bounds)?;
            let value = PackedField::slice(buf, f.value).ok_or(HeaderError::Bounds)?;
            if !is_token(name) {
                return Err(HeaderError::Name);
            }
            check_value(value)?;
        }
        Ok(Headers {
            repr: Repr::Packed { buf, index },
        })
    }

    /// The number of fields.
    pub fn len(&self) -> usize {
        match self.repr {
            Repr::Fields(f) => f.len(),
            Repr::Packed { index, .. } => index.len(),
        }
    }

    /// Whether there are no fields.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The field at position `i`.
    pub fn field(&self, i: usize) -> Option<HeaderField<'r>> {
        match self.repr {
            Repr::Fields(f) => f.get(i).copied(),
            Repr::Packed { buf, index } => {
                let p = index.get(i)?;
                // Positions and contents were checked when the view was made.
                let name = PackedField::slice(buf, p.name)?;
                let value = PackedField::slice(buf, p.value)?;
                Some(HeaderField {
                    name: std::str::from_utf8(name).ok()?,
                    value,
                })
            }
        }
    }

    /// Every field, in the driver's order (see [`Headers`]).
    pub fn iter(&self) -> HeaderIter<'r> {
        HeaderIter {
            headers: *self,
            next: 0,
        }
    }

    /// The first value of `name`, compared without regard to case (the
    /// lookup of `req.header`, §12.7(4)).
    pub fn get(&self, name: &str) -> Option<&'r [u8]> {
        self.get_all(name).next()
    }

    /// Every value of `name`, in the order received (the lookup of
    /// `req.headers`).
    pub fn get_all<'n>(&self, name: &'n str) -> GetAll<'r, 'n> {
        GetAll {
            inner: self.iter(),
            name,
        }
    }

    /// Bytes of every name and value together.
    pub fn byte_len(&self) -> usize {
        self.iter().map(|f| f.name.len() + f.value.len()).sum()
    }
}

impl fmt::Debug for Headers<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl PartialEq for Headers<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().zip(other.iter()).all(|(a, b)| a == b)
    }
}

impl<'r> IntoIterator for Headers<'r> {
    type Item = HeaderField<'r>;
    type IntoIter = HeaderIter<'r>;
    fn into_iter(self) -> HeaderIter<'r> {
        self.iter()
    }
}

/// Iterator over [`Headers`].
#[derive(Clone, Debug)]
pub struct HeaderIter<'r> {
    headers: Headers<'r>,
    next: usize,
}

impl<'r> Iterator for HeaderIter<'r> {
    type Item = HeaderField<'r>;
    fn next(&mut self) -> Option<HeaderField<'r>> {
        let f = self.headers.field(self.next)?;
        self.next += 1;
        Some(f)
    }
}

impl DoubleEndedIterator for HeaderIter<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        let len = self.headers.len();
        if self.next >= len {
            return None;
        }
        let f = self.headers.field(len - 1)?;
        self.headers = match self.headers.repr {
            Repr::Fields(fs) => Headers {
                repr: Repr::Fields(&fs[..len - 1]),
            },
            Repr::Packed { buf, index } => Headers {
                repr: Repr::Packed {
                    buf,
                    index: &index[..len - 1],
                },
            },
        };
        Some(f)
    }
}

/// Iterator over the values of one name; see [`Headers::get_all`].
#[derive(Clone, Debug)]
pub struct GetAll<'r, 'n> {
    inner: HeaderIter<'r>,
    name: &'n str,
}

impl<'r> Iterator for GetAll<'r, '_> {
    type Item = &'r [u8];
    fn next(&mut self) -> Option<&'r [u8]> {
        let name = self.name;
        self.inner
            .find(|f| f.name.eq_ignore_ascii_case(name))
            .map(|f| f.value)
    }
}

impl DoubleEndedIterator for GetAll<'_, '_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        let name = self.name;
        self.inner
            .rfind(|f| f.name.eq_ignore_ascii_case(name))
            .map(|f| f.value)
    }
}

/// Why a request head could not be built. A driver answers each through
/// [`Handler::refuse`](super::Handler::refuse) with
/// [`RefusalCause::Malformed`](super::RefusalCause::Malformed), passing the
/// error on ([`Refusal::with_error`](super::Refusal::with_error)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum HeadError {
    /// The method is not a token.
    Method,
    /// The path is neither `*` (with `OPTIONS`) nor `/` followed by visible
    /// ASCII other than `?` and `#`.
    Path,
    /// The query holds something other than visible ASCII without `#`.
    Query,
    /// The authority is not `host [":" port]` with a port of at most 65535,
    /// where the host is a registered name, an IPv4 address, or an IP literal
    /// in brackets that is an IPv6 address or an `IPvFuture` (RFC 3986
    /// §3.2.2). An IPv6 zone identifier (RFC 6874) is refused: it names an
    /// interface of the client's host and means nothing to this server.
    Authority,
    /// The `Host` field is given more than once or is not an authority (RFC
    /// 9112 §3.2), or, in HTTP/2 and HTTP/3, differs from `:authority`
    /// ignoring case (RFC 9113 §8.3.1, RFC 9114 §4.3.1).
    Host,
    /// A header field is invalid, or the head is longer than `u32::MAX`.
    Header(HeaderError),
    /// The head offers an upgrade on a request that cannot carry one (other
    /// than a `GET` in HTTP/1.1 or a `CONNECT` in HTTP/2 and HTTP/3), or it
    /// is a `CONNECT` that offers none (a tunnel), or the request carries no
    /// [`Upgrade`](super::Upgrade) for the offer, or the reverse. A driver
    /// never builds such a head (obligation 1 of the crate's documentation):
    /// this is the safety net behind it.
    Upgrade,
    /// A trusted proxy's forwarding headers cannot be believed (see
    /// [`resolve_client`]).
    Forwarding(ForwardingError),
    /// The version cannot arrive on this connection: HTTP/3 on a
    /// [`ConnectionInfo`] whose scheme is `http` (QUIC is always TLS).
    /// Checked before every other part of the head.
    Version,
}

impl fmt::Display for HeadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Method => f.write_str("the method is not a token"),
            Self::Path => f.write_str("the request path is malformed"),
            Self::Query => f.write_str("the query is malformed"),
            Self::Authority => f.write_str("the authority is malformed"),
            Self::Host => f.write_str("the `Host` header field is repeated, malformed or wrong"),
            Self::Header(e) => write!(f, "{e}"),
            Self::Upgrade => f.write_str(
                "the upgrade offer does not fit the request, or it is a `CONNECT` tunnel",
            ),
            Self::Forwarding(e) => write!(f, "{e}"),
            Self::Version => f.write_str("HTTP/3 on a connection that is not TLS"),
        }
    }
}

impl std::error::Error for HeadError {}

impl From<HeaderError> for HeadError {
    fn from(e: HeaderError) -> HeadError {
        HeadError::Header(e)
    }
}

/// What a driver has parsed, before the proxy rules run. All text is as
/// received; nothing is decoded.
///
/// Made with [`HeadParts::new`], so that a part added later (with a default)
/// changes no driver.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct HeadParts<'r> {
    /// The method token.
    pub method: &'r str,
    /// The path of the target, percent-encoded as received: `/` and what
    /// follows up to `?`, or `*`. An absolute-form target (RFC 9112 §3.2.2)
    /// has been split by the driver into authority and path.
    pub path: &'r str,
    /// What follows `?`, if the target has a `?`.
    pub query: Option<&'r str>,
    /// The version.
    pub version: Version,
    /// The target's authority: `Host`, `:authority`, or an absolute-form
    /// target's authority. A request without one never reaches a handler.
    pub authority: &'r str,
    /// The header fields. HTTP/2 and HTTP/3 pseudo-header fields are not
    /// among them; they are the parts above.
    pub headers: Headers<'r>,
    /// The upgrade the request offers, if it is a well-formed upgrade request
    /// for a protocol the driver can complete. Whether to offer one is the
    /// driver's decision, not [`RequestHead::new`]'s: a driver never offers
    /// an upgrade on an HTTP/1.0 request (whose `Upgrade` field a server
    /// ignores, RFC 9110 §7.8) or on an HTTP/1.1 request other than a `GET`
    /// (it ignores the field, or refuses the handshake with 400 as RFC 6455
    /// §4.2.1 allows). [`HeadError::Upgrade`] is only the safety net behind
    /// that rule.
    pub upgrade: Option<UpgradeProtocol>,
}

impl<'r> HeadParts<'r> {
    /// The parts of a request that offers no upgrade.
    pub fn new(
        method: &'r str,
        path: &'r str,
        query: Option<&'r str>,
        version: Version,
        authority: &'r str,
        headers: Headers<'r>,
    ) -> HeadParts<'r> {
        HeadParts {
            method,
            path,
            query,
            version,
            authority,
            headers,
            upgrade: None,
        }
    }

    /// The same parts, offering an upgrade to `protocol`.
    pub fn with_upgrade(self, protocol: UpgradeProtocol) -> HeadParts<'r> {
        HeadParts {
            upgrade: Some(protocol),
            ..self
        }
    }
}

/// A request head, borrowed from the driver for one exchange.
#[derive(Clone, Copy, Debug)]
pub struct RequestHead<'r> {
    method: Method,
    method_text: &'r str,
    path: &'r str,
    query: Option<&'r str>,
    version: Version,
    authority: &'r str,
    headers: Headers<'r>,
    upgrade: Option<UpgradeProtocol>,
    client: Client<'r>,
    conn: &'r ConnectionInfo,
}

impl<'r> RequestHead<'r> {
    /// Checks the parts and applies the proxy rules of §25.2 to them, so that
    /// no head exists whose client was not resolved, whose `Host` is
    /// repeated or contradicts the authority, whose upgrade offer the
    /// request form cannot carry, that is a `CONNECT` tunnel (a `CONNECT`
    /// with no upgrade offer, [`HeadError::Upgrade`]), or that is HTTP/3 on
    /// a clear-text connection ([`HeadError::Version`]). Linear in the
    /// head's length; allocates nothing.
    pub fn new(
        parts: HeadParts<'r>,
        conn: &'r ConnectionInfo,
        proxies: &TrustedProxies,
    ) -> Result<RequestHead<'r>, HeadError> {
        // QUIC, and so HTTP/3, is always TLS: a clear-text connection that
        // claims it is a driver's mistake, and would make `req.scheme` http.
        if parts.version == Version::Http3 && conn.scheme == Scheme::Http {
            return Err(HeadError::Version);
        }
        let method = Method::parse(parts.method);
        if !is_token(parts.method.as_bytes()) {
            return Err(HeadError::Method);
        }
        let path_ok = if parts.path == "*" {
            method == Method::Options && parts.query.is_none()
        } else {
            parts.path.starts_with('/')
                && parts.path.bytes().all(|b| is_target_octet(b) && b != b'?')
        };
        if !path_ok {
            return Err(HeadError::Path);
        }
        if let Some(q) = parts.query
            && !q.bytes().all(is_target_octet)
        {
            return Err(HeadError::Query);
        }
        if !is_authority(parts.authority) {
            return Err(HeadError::Authority);
        }
        check_host(parts.headers, parts.version, parts.authority)?;
        if parts.upgrade.is_some() {
            let carries = match parts.version {
                Version::Http11 => method == Method::Get,
                Version::Http2 | Version::Http3 => method == Method::Connect,
                // A server ignores the `Upgrade` field of an HTTP/1.0 request
                // (RFC 9110 §7.8). Ignoring it is the driver's part, which
                // then offers nothing (obligation 1); an offer that reaches
                // here anyway is refused, never served.
                Version::Http10 => false,
            };
            if !carries {
                return Err(HeadError::Upgrade);
            }
        } else if method == Method::Connect {
            // A tunnel. The driver refuses it first, as unsupported
            // (obligation 1); this is the safety net, so that `CONNECT`
            // reaches a handler only as an extended `CONNECT` upgrade.
            return Err(HeadError::Upgrade);
        }
        let total = parts.method.len()
            + parts.path.len()
            + parts.query.map_or(0, str::len)
            + parts.authority.len()
            + parts.headers.byte_len();
        let client = resolve_client(
            conn.peer.ip(),
            conn.scheme,
            parts.authority,
            parts.headers,
            proxies,
        )
        .map_err(HeadError::Forwarding)?;
        // The copy of `to_owned_head` holds the head and, at most, the
        // client's host once more; its offsets are `u32`.
        if total
            .checked_add(client.host.len())
            .is_none_or(|n| u32::try_from(n).is_err())
        {
            return Err(HeadError::Header(HeaderError::Bounds));
        }
        Ok(RequestHead {
            method,
            method_text: parts.method,
            path: parts.path,
            query: parts.query,
            version: parts.version,
            authority: parts.authority,
            headers: parts.headers,
            upgrade: parts.upgrade,
            client,
            conn,
        })
    }

    /// The method.
    pub fn method(&self) -> Method {
        self.method
    }

    /// The method as received, the text of `req.method`.
    pub fn method_str(&self) -> &'r str {
        self.method_text
    }

    /// The path, percent-encoded as received (§12.2(4) decodes it).
    pub fn path(&self) -> &'r str {
        self.path
    }

    /// The query, as received, without the `?`.
    pub fn query(&self) -> Option<&'r str> {
        self.query
    }

    /// The version.
    pub fn version(&self) -> Version {
        self.version
    }

    /// The authority as received, before the proxy rules.
    pub fn authority(&self) -> &'r str {
        self.authority
    }

    /// The header fields.
    pub fn headers(&self) -> Headers<'r> {
        self.headers
    }

    /// The upgrade the request offers.
    pub fn upgrade(&self) -> Option<UpgradeProtocol> {
        self.upgrade
    }

    /// The client after the proxy rules: `req.ip`, `req.host`, `req.scheme`.
    pub fn client(&self) -> Client<'r> {
        self.client
    }

    /// The connection, whose `peer` is the socket's address before the proxy
    /// rules.
    pub fn connection(&self) -> &'r ConnectionInfo {
        self.conn
    }

    /// Copies the head into one buffer and one index, for work that outlives
    /// the exchange's borrow (a continuation turn that reads `req`, §11.3).
    /// Two allocations; the bytes are copied once.
    pub fn to_owned_head(&self) -> OwnedRequestHead {
        // The client's host is usually the authority itself; it is copied a
        // second time only when a forwarding header supplied it.
        let host_is_authority = std::ptr::eq(self.client.host, self.authority);
        let mut buf = Vec::with_capacity(
            self.method_text.len()
                + self.path.len()
                + self.query.map_or(0, str::len)
                + self.authority.len()
                + if host_is_authority {
                    0
                } else {
                    self.client.host.len()
                }
                + self.headers.byte_len(),
        );
        let mut put = |s: &[u8]| {
            // `new` refused a head whose bytes, with the client's host once
            // more, pass u32::MAX, and this copies no more than that, so the
            // offsets fit.
            let start = buf.len() as u32;
            buf.extend_from_slice(s);
            (start, buf.len() as u32)
        };
        let method_text = put(self.method_text.as_bytes());
        let path = put(self.path.as_bytes());
        let query = self.query.map(|q| put(q.as_bytes()));
        let authority = put(self.authority.as_bytes());
        let host = if host_is_authority {
            authority
        } else {
            put(self.client.host.as_bytes())
        };
        let index: Vec<PackedField> = self
            .headers
            .iter()
            .map(|f| PackedField::new(put(f.name.as_bytes()), put(f.value)))
            .collect();
        OwnedRequestHead {
            buf: buf.into_boxed_slice(),
            index: index.into_boxed_slice(),
            method: self.method,
            method_text,
            path,
            query,
            version: self.version,
            authority,
            upgrade: self.upgrade,
            client_ip: self.client.ip,
            client_host: host,
            client_scheme: self.client.scheme,
            client_forwarded: self.client.forwarded,
            conn: self.conn.clone(),
        }
    }
}

/// A request head that owns its bytes; see [`RequestHead::to_owned_head`].
#[derive(Clone, Debug)]
pub struct OwnedRequestHead {
    buf: Box<[u8]>,
    index: Box<[PackedField]>,
    method: Method,
    method_text: (u32, u32),
    path: (u32, u32),
    query: Option<(u32, u32)>,
    version: Version,
    authority: (u32, u32),
    upgrade: Option<UpgradeProtocol>,
    client_ip: IpAddr,
    client_host: (u32, u32),
    client_scheme: Scheme,
    client_forwarded: bool,
    conn: ConnectionInfo,
}

impl OwnedRequestHead {
    fn text(&self, r: (u32, u32)) -> &str {
        // Every range was copied from a `str` of a checked head.
        std::str::from_utf8(&self.buf[r.0 as usize..r.1 as usize]).unwrap_or_default()
    }

    /// A view of the copy, equal to the head it was made from. Allocates
    /// nothing.
    pub fn head(&self) -> RequestHead<'_> {
        RequestHead {
            method: self.method,
            method_text: self.text(self.method_text),
            path: self.text(self.path),
            query: self.query.map(|q| self.text(q)),
            version: self.version,
            authority: self.text(self.authority),
            headers: Headers {
                repr: Repr::Packed {
                    buf: &self.buf,
                    index: &self.index,
                },
            },
            upgrade: self.upgrade,
            client: Client {
                ip: self.client_ip,
                host: self.text(self.client_host),
                scheme: self.client_scheme,
                forwarded: self.client_forwarded,
            },
            conn: &self.conn,
        }
    }
}

/// An octet of a request target other than the `?` that ends the path:
/// visible ASCII, without `#` (a fragment is never sent).
fn is_target_octet(b: u8) -> bool {
    (0x21..=0x7e).contains(&b) && b != b'#'
}

/// `uri-host [":" port]` of RFC 9110 §7.2, with a non-empty host: an
/// `IP-literal` of RFC 3986 §3.2.2 (an IPv6 address or an `IPvFuture` in
/// brackets; no zone identifier), or a registered name or IPv4 address. No
/// user information.
pub(crate) fn is_authority(s: &str) -> bool {
    let b = s.as_bytes();
    let (host_ok, rest) = if b.first() == Some(&b'[') {
        let Some(end) = b.iter().position(|&c| c == b']') else {
            return false;
        };
        // `[` and `]` are ASCII, so both ends are character boundaries.
        let inner = &s[1..end];
        let ok = inner.parse::<Ipv6Addr>().is_ok() || is_ip_future(inner.as_bytes());
        (ok, &b[end + 1..])
    } else {
        let end = b.iter().position(|&c| c == b':').unwrap_or(b.len());
        let host = &b[..end];
        (!host.is_empty() && is_reg_name(host), &b[end..])
    };
    let port_ok = match rest.split_first() {
        None => true,
        // `port = *DIGIT` (RFC 3986 §3.2.3), at most 65535.
        Some((b':', digits)) => {
            digits.len() <= 5
                && digits.iter().all(u8::is_ascii_digit)
                && digits
                    .iter()
                    .fold(0u32, |n, d| n * 10 + u32::from(d - b'0'))
                    <= 65_535
        }
        Some(_) => false,
    };
    host_ok && port_ok
}

/// The `Host` field: at most one, an authority, and in HTTP/2 and HTTP/3
/// the same as `:authority` ignoring case. In HTTP/1.1 the authority is the
/// `Host` value, or an absolute-form target's authority that overrides it
/// (RFC 9112 §3.2.2), so only the driver can compare those.
fn check_host(headers: Headers<'_>, version: Version, authority: &str) -> Result<(), HeadError> {
    let mut hosts = headers.get_all("host");
    let Some(host) = hosts.next() else {
        return Ok(());
    };
    if hosts.next().is_some() {
        return Err(HeadError::Host);
    }
    let host = std::str::from_utf8(host)
        .ok()
        .filter(|h| is_authority(h))
        .ok_or(HeadError::Host)?;
    if matches!(version, Version::Http2 | Version::Http3) && !host.eq_ignore_ascii_case(authority) {
        return Err(HeadError::Host);
    }
    Ok(())
}

/// `unreserved` or `sub-delims` of RFC 3986.
fn is_uri_char(c: u8) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            b'-' | b'.'
                | b'_'
                | b'~'
                | b'!'
                | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
        )
}

/// `IPvFuture` of RFC 3986 §3.2.2: `v` (in either case), one or more hex
/// digits, `.`, then one or more unreserved, sub-delims or `:`.
fn is_ip_future(b: &[u8]) -> bool {
    let Some((first, rest)) = b.split_first() else {
        return false;
    };
    if !first.eq_ignore_ascii_case(&b'v') {
        return false;
    }
    let Some(dot) = rest.iter().position(|&c| c == b'.') else {
        return false;
    };
    let (version, tail) = (&rest[..dot], &rest[dot + 1..]);
    !version.is_empty()
        && version.iter().all(u8::is_ascii_hexdigit)
        && !tail.is_empty()
        && tail.iter().all(|&c| is_uri_char(c) || c == b':')
}

/// `reg-name` of RFC 3986: unreserved, sub-delims and percent-encoded
/// octets.
fn is_reg_name(b: &[u8]) -> bool {
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if i + 2 >= b.len() || !b[i + 1].is_ascii_hexdigit() || !b[i + 2].is_ascii_hexdigit() {
                return false;
            }
            i += 3;
        } else if is_uri_char(b[i]) {
            i += 1;
        } else {
            return false;
        }
    }
    true
}
