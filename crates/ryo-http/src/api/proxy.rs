//! The proxy rules of §25.2: which peers' forwarding headers are believed,
//! and how `req.ip`, `req.host` and `req.scheme` (§12.7(4)) follow from them.
//!
//! All the specification says is one row of §25.2 (R-25.2-T1-8): the key
//! `server.trusted_proxies` lists the address ranges whose two families of
//! forwarding headers are trusted. It does not say which family wins, how a
//! chain of proxies is walked, or what a malformed value does.
//! [`resolve_client`] takes the reading that believes least and never lets a
//! client choose its own `req.ip` (preamble rule 5; reported as an SF
//! candidate), stated in full on that function.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use smallvec::SmallVec;

use super::fields::is_token;
use super::head::{Client, Headers, Scheme, is_authority};

/// One address range of `server.trusted_proxies`: an address, or an address
/// and a prefix length (`10.0.0.0/8`, `fd00::/8`, `192.0.2.7`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct IpRange {
    network: IpAddr,
    prefix: u8,
}

/// Why the text of a range was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum IpRangeError {
    /// Not an address, or an address and `/` and a decimal prefix length.
    Syntax(String),
    /// The prefix length is longer than the address (32 or 128 bits).
    PrefixTooLong(String),
    /// Bits beyond the prefix are set (`10.0.0.1/8`), which usually means a
    /// mistyped range.
    HostBitsSet(String),
}

impl fmt::Display for IpRangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(t) => write!(f, "`{t}` is not an address or an address range"),
            Self::PrefixTooLong(t) => write!(f, "the prefix length of `{t}` is too long"),
            Self::HostBitsSet(t) => {
                write!(f, "`{t}` has address bits set beyond its prefix length")
            }
        }
    }
}

impl std::error::Error for IpRangeError {}

/// Why the forwarding headers from a trusted peer could not be believed. The
/// driver refuses such a request at step 1 of §12.5, as malformed (400):
/// falling back to the peer's own values instead would let a client make
/// `req.ip` the proxy's address by adding a header (see [`resolve_client`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ForwardingError {
    /// Both families arrived: a `Forwarded` field and an `X-Forwarded-*`
    /// field.
    BothFamilies,
    /// A `Forwarded` field could not be read: not UTF-8, an unbalanced
    /// quote, a pair that is not `token=value`, or a parameter given twice
    /// in one element (RFC 7239 §4), or a `for` value that is not a node
    /// (RFC 7239 §6). A quoted string that holds a backslash is refused too,
    /// though the `quoted-string` of RFC 7239 §4 allows a `quoted-pair`
    /// (`host="a\.b"`): every
    /// value stays a slice of the header, never an unescaped copy, at the
    /// cost of refusing what a proxy rarely writes.
    MalformedForwarded,
}

impl fmt::Display for ForwardingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BothFamilies => f.write_str(
                "a trusted proxy sent both `Forwarded` and `X-Forwarded-*` header fields",
            ),
            Self::MalformedForwarded => {
                f.write_str("a `Forwarded` header field from a trusted proxy is malformed")
            }
        }
    }
}

impl std::error::Error for ForwardingError {}

fn mask(ip: IpAddr, prefix: u8) -> IpAddr {
    match ip {
        IpAddr::V4(a) => {
            let m = if prefix == 0 {
                0
            } else {
                u32::MAX << (32 - u32::from(prefix))
            };
            IpAddr::V4(Ipv4Addr::from(u32::from(a) & m))
        }
        IpAddr::V6(a) => {
            let m = if prefix == 0 {
                0
            } else {
                u128::MAX << (128 - u32::from(prefix))
            };
            IpAddr::V6(Ipv6Addr::from(u128::from(a) & m))
        }
    }
}

impl IpRange {
    /// A range; `None` if the prefix is too long or host bits are set.
    /// An IPv4-mapped IPv6 range of prefix 96 or more is stored as IPv4.
    pub fn new(network: IpAddr, prefix: u8) -> Option<IpRange> {
        let (network, prefix) = match network {
            IpAddr::V6(a) if prefix >= 96 => match a.to_ipv4_mapped() {
                Some(v4) => (IpAddr::V4(v4), prefix - 96),
                None => (network, prefix),
            },
            _ => (network, prefix),
        };
        let max = if network.is_ipv4() { 32 } else { 128 };
        if prefix > max || mask(network, prefix) != network {
            return None;
        }
        Some(IpRange { network, prefix })
    }

    /// The range's first address.
    pub fn network(&self) -> IpAddr {
        self.network
    }

    /// The prefix length.
    pub fn prefix(&self) -> u8 {
        self.prefix
    }

    /// Whether `ip` lies in the range. An IPv4-mapped IPv6 address is
    /// compared as IPv4.
    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        ip.is_ipv4() == self.network.is_ipv4() && mask(ip, self.prefix) == self.network
    }
}

impl FromStr for IpRange {
    type Err = IpRangeError;
    fn from_str(text: &str) -> Result<IpRange, IpRangeError> {
        let syntax = || IpRangeError::Syntax(text.to_owned());
        let (addr, prefix) = match text.split_once('/') {
            Some((a, p)) => {
                if p.is_empty() || p.len() > 3 || !p.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(syntax());
                }
                (a, Some(p.parse::<u8>().map_err(|_| syntax())?))
            }
            None => (text, None),
        };
        let network: IpAddr = addr.parse().map_err(|_| syntax())?;
        let max = if network.is_ipv4() { 32 } else { 128 };
        let prefix = prefix.unwrap_or(max);
        if prefix > max {
            return Err(IpRangeError::PrefixTooLong(text.to_owned()));
        }
        IpRange::new(network, prefix).ok_or_else(|| IpRangeError::HostBitsSet(text.to_owned()))
    }
}

impl fmt::Display for IpRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.network, self.prefix)
    }
}

/// `server.trusted_proxies` (§25.2): the ranges whose forwarding headers are
/// believed. Empty by default, so that no header is believed unless the
/// configuration says so.
///
/// Membership is a linear scan: a configuration names a handful of ranges,
/// and the scan runs once per address examined.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrustedProxies {
    ranges: Box<[IpRange]>,
}

impl TrustedProxies {
    /// No trusted proxy (the default of §25.2).
    pub fn none() -> TrustedProxies {
        TrustedProxies::default()
    }

    /// These ranges.
    pub fn new(ranges: impl IntoIterator<Item = IpRange>) -> TrustedProxies {
        TrustedProxies {
            ranges: ranges.into_iter().collect(),
        }
    }

    /// Parses each entry of the configuration's list; the first bad entry is
    /// the error.
    pub fn parse<S: AsRef<str>>(
        texts: impl IntoIterator<Item = S>,
    ) -> Result<TrustedProxies, IpRangeError> {
        let ranges = texts
            .into_iter()
            .map(|t| t.as_ref().parse())
            .collect::<Result<_, _>>()?;
        Ok(TrustedProxies { ranges })
    }

    /// The ranges.
    pub fn ranges(&self) -> &[IpRange] {
        &self.ranges
    }

    /// Whether no range is trusted.
    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    /// Whether `ip` lies in a trusted range.
    pub fn contains(&self, ip: IpAddr) -> bool {
        self.ranges.iter().any(|r| r.contains(ip))
    }
}

/// One hop of a forwarding chain.
#[derive(Clone, Copy)]
enum Node {
    /// An address.
    Addr(IpAddr),
    /// `unknown`, an obfuscated identifier, or (in `X-Forwarded-For`) text
    /// that is not an address.
    Unknown,
}

/// One element of a chain, with what the proxy that wrote it reported.
#[derive(Clone, Copy)]
struct Hop<'r> {
    node: Node,
    host: Option<&'r str>,
    proto: Option<Scheme>,
}

const OWS: &[char] = &[' ', '\t'];

/// Resolves the client of a request: `req.ip`, `req.host` and `req.scheme`.
///
/// This is the interim reading of the one row of §25.2 (R-25.2-T1-8). Where
/// the text is silent it believes least, and it never lets a client choose
/// `req.ip`: the result is the client that the trusted proxies reported, or
/// an error, never a fallback a client could provoke.
///
/// 1. If the socket's `peer` is not in `proxies`, no forwarding header is
///    read: the client is the peer, the host is the request's `authority`,
///    and the scheme is the connection's. This never fails.
/// 2. Otherwise, if a `Forwarded` field (RFC 7239) and an `X-Forwarded-*`
///    field are both present, the request is refused
///    ([`ForwardingError::BothFamilies`]). The section names both families
///    and no precedence. A proxy that writes one family passes the other
///    through from the client, so believing either could let the client
///    choose `req.ip`, and falling back to the peer would let the client make
///    `req.ip` the proxy's own (internal) address just by adding a field.
/// 3. Otherwise a `Forwarded` field gives the chain, each element's `host`
///    and `proto` the host and scheme; if it cannot be read, the request is
///    refused ([`ForwardingError::MalformedForwarded`]), for the same reason.
///    Without one, `X-Forwarded-For` gives the chain, and `X-Forwarded-Host`
///    and `X-Forwarded-Proto` the host and scheme; that family has no
///    grammar, so it is never refused: an element that is not an address
///    (not UTF-8, `unknown`, any other text) is an unknown hop.
/// 4. The chain is walked from its right end, the hop nearest the
///    application. Each address in `proxies` is a proxy and the walk goes on;
///    it stops at the first hop that is not a trusted address, or at the left
///    end. If the stopping hop is an address, it is the client. If it is not
///    (`unknown`, an obfuscated identifier, unreadable text), the client is
///    the trusted proxy that reported it: the hop to its right, or the peer.
///    Hops left of the stopping hop are never read. A proxy appends the
///    address of whoever connected to it, so what a client writes stays left
///    of the stopping hop and is never believed.
/// 5. Host and scheme are those reported for the stopping hop: in
///    `Forwarded`, its element's `host` and `proto`; in `X-Forwarded-*`, the
///    value at the same position from the right as the stopping hop, or the
///    leftmost value if the header has fewer. A host that is not
///    `host [":" port]`, a scheme other than `http` or `https` (in any case),
///    and an absent value each fall back to the request's own.
/// 6. Several fields of one name are one comma-separated list, in order.
///
/// What this costs, and what it cannot tell:
///
/// - Behind proxies that between them write both families, every request is
///   refused with 400 until the configuration trusts only the proxies of one
///   family. The failure is loud and immediate, where any fallback would be
///   a silent wrong `req.ip` for every client.
/// - A trusted proxy that reports its client as `unknown` or obfuscated makes
///   that proxy the client: its address, not the hidden one, is `req.ip`. A
///   client cannot cause this (the proxy appends the client's real address
///   to its right), but a deployment that matches `req.ip` against internal
///   ranges must not trust a proxy that hides clients.
/// - A proxy that passes on a client's `X-Forwarded-Proto` or
///   `X-Forwarded-Host` untouched makes the client's value believed; the
///   configuration must name only proxies that set those headers themselves.
/// - Rule 5 counts positions, so it is right only if every trusted proxy
///   appends to `X-Forwarded-For`, `X-Forwarded-Host` and
///   `X-Forwarded-Proto` in lockstep, one entry to each. Behind two tiers
///   where the edge appends to all three and the inner proxy appends only to
///   `X-Forwarded-For`, passing the other two on, a client that sends
///   `X-Forwarded-Host: evil.example` and `X-Forwarded-Proto: http` gets
///   `X-Forwarded-For: <client>, <edge>`, `X-Forwarded-Host: evil.example,
///   <host>` and `X-Forwarded-Proto: http, https` to the application: its
///   own entries sit at the stopping hop's position, so it chooses
///   `req.host` and downgrades `req.scheme` (never `req.ip`). The lists
///   have the lengths of a correct chain, so no reading can tell; and while
///   clients send no such fields the leftmost-value fallback hides the
///   misconfiguration. The configuration must name only proxies that append
///   to all three.
///
/// Linear in the forwarding headers' length; allocates nothing unless a
/// header has more than eight fields or a chain more than sixteen hops.
pub fn resolve_client<'r>(
    peer: IpAddr,
    scheme: Scheme,
    authority: &'r str,
    headers: Headers<'r>,
    proxies: &TrustedProxies,
) -> Result<Client<'r>, ForwardingError> {
    let peer = peer.to_canonical();
    let own = Client {
        ip: peer,
        host: authority,
        scheme,
        forwarded: false,
    };
    if !proxies.contains(peer) {
        return Ok(own);
    }
    let forwarded = headers.get("forwarded").is_some();
    let x_forwarded = headers.get("x-forwarded-for").is_some()
        || headers.get("x-forwarded-host").is_some()
        || headers.get("x-forwarded-proto").is_some();
    let resolved = match (forwarded, x_forwarded) {
        (true, true) => return Err(ForwardingError::BothFamilies),
        (true, false) => {
            walk_forwarded(peer, headers, proxies).ok_or(ForwardingError::MalformedForwarded)?
        }
        (false, true) => walk_x_forwarded(peer, headers, proxies),
        (false, false) => return Ok(own),
    };
    let client = Client {
        ip: resolved.ip,
        host: resolved
            .host
            .filter(|h| is_authority(h))
            .unwrap_or(authority),
        scheme: resolved.proto.unwrap_or(scheme),
        forwarded: false,
    };
    Ok(Client {
        forwarded: client != own,
        ..client
    })
}

/// The outcome of a walk: the client's address, what was reported for it,
/// and the stopping hop's position counted from the right (0 for the hop
/// nearest the application).
struct Resolved<'r> {
    ip: IpAddr,
    host: Option<&'r str>,
    proto: Option<Scheme>,
    pos: usize,
}

/// Walks hops from the right (rule 4). `hops` yields them right to left;
/// `None` from it means a malformed element was met.
fn walk<'r>(
    peer: IpAddr,
    proxies: &TrustedProxies,
    hops: impl Iterator<Item = Option<Hop<'r>>>,
) -> Option<Resolved<'r>> {
    let mut reporter = peer;
    let mut leftmost: Option<Resolved<'r>> = None;
    for (pos, hop) in hops.enumerate() {
        let hop = hop?;
        match hop.node {
            Node::Addr(ip) if proxies.contains(ip) => {
                reporter = ip.to_canonical();
                leftmost = Some(Resolved {
                    ip: reporter,
                    host: hop.host,
                    proto: hop.proto,
                    pos,
                });
            }
            Node::Addr(ip) => {
                let ip = ip.to_canonical();
                return Some(Resolved {
                    ip,
                    host: hop.host,
                    proto: hop.proto,
                    pos,
                });
            }
            Node::Unknown => {
                return Some(Resolved {
                    ip: reporter,
                    host: hop.host,
                    proto: hop.proto,
                    pos,
                });
            }
        }
    }
    // Every hop is a trusted address, or there is none: the leftmost hop is
    // the client, or else the peer.
    Some(leftmost.unwrap_or(Resolved {
        ip: peer,
        host: None,
        proto: None,
        pos: 0,
    }))
}

fn walk_forwarded<'r>(
    peer: IpAddr,
    headers: Headers<'r>,
    proxies: &TrustedProxies,
) -> Option<Resolved<'r>> {
    let mut elements: SmallVec<[&'r str; 16]> = SmallVec::new();
    for line in headers.get_all("forwarded") {
        split_quoted(std::str::from_utf8(line).ok()?, ',', |e| {
            elements.push(e);
            Some(())
        })?;
    }
    walk(
        peer,
        proxies,
        elements.iter().rev().map(|e| parse_forwarded_element(e)),
    )
}

fn walk_x_forwarded<'r>(
    peer: IpAddr,
    headers: Headers<'r>,
    proxies: &TrustedProxies,
) -> Resolved<'r> {
    let fors = rev_list(headers, "x-forwarded-for");
    let hops = fors.iter().map(|v| {
        Some(Hop {
            node: std::str::from_utf8(v).map_or(Node::Unknown, parse_node_xff),
            host: None,
            proto: None,
        })
    });
    let mut resolved = walk(peer, proxies, hops).unwrap_or(Resolved {
        ip: peer,
        host: None,
        proto: None,
        pos: 0,
    });
    // Rule 5: the value at the same position from the right, or the leftmost.
    let pick = |name: &str| -> Option<&'r str> {
        let vals = rev_list(headers, name);
        let v = vals.get(resolved.pos).or_else(|| vals.last())?;
        std::str::from_utf8(v).ok()
    };
    resolved.host = pick("x-forwarded-host");
    resolved.proto = pick("x-forwarded-proto").and_then(parse_proto);
    resolved
}

/// The comma-separated values of every field of `name`, right to left,
/// trimmed of white space, empty values skipped. Split as bytes, so that a
/// value that is not UTF-8 is one unreadable value and leaves the values
/// beside it (the ones a proxy appended) intact.
fn rev_list<'r>(headers: Headers<'r>, name: &str) -> SmallVec<[&'r [u8]; 16]> {
    let mut out = SmallVec::new();
    for line in headers.get_all(name).rev() {
        out.extend(
            line.rsplit(|&b| b == b',')
                .map(|v| v.trim_ascii())
                .filter(|v| !v.is_empty()),
        );
    }
    out
}

/// Splits `s` at each `sep` outside quoted strings (`,` between elements,
/// RFC 9110 §5.6.1; `;` between the pairs of one element, RFC 7239 §4),
/// trimming white space around each part, skipping empty parts, and handing
/// each part to `part`. `None` if a quote is unbalanced or `part` refused a
/// part.
fn split_quoted<'r>(
    s: &'r str,
    sep: char,
    mut part: impl FnMut(&'r str) -> Option<()>,
) -> Option<()> {
    let mut start = 0;
    let mut quoted = false;
    let mut emit = |p: &'r str| {
        let p = p.trim_matches(OWS);
        if p.is_empty() { Some(()) } else { part(p) }
    };
    for (i, c) in s.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if c == sep && !quoted {
            emit(&s[start..i])?;
            start = i + c.len_utf8();
        }
    }
    if quoted {
        return None;
    }
    emit(&s[start..])
}

/// One `forwarded-element` of RFC 7239 §4: pairs separated by `;` outside
/// quoted strings (so `host="a;b"` is one pair), each
/// `token "=" (token / quoted-string)`, none of `for`, `host`, `proto`, `by`
/// twice. A quoted string with a backslash is refused rather than unescaped,
/// so every value stays a slice of the header.
fn parse_forwarded_element(element: &str) -> Option<Hop<'_>> {
    let mut node = None;
    let mut host = None;
    let mut proto = None;
    let mut by = false;
    split_quoted(element, ';', |pair| {
        let (name, value) = pair.split_once('=')?;
        if !is_token(name.as_bytes()) {
            return None;
        }
        let value = match value.strip_prefix('"') {
            Some(inner) => {
                let inner = inner.strip_suffix('"')?;
                if inner.contains(['"', '\\']) {
                    return None;
                }
                inner
            }
            None if is_token(value.as_bytes()) => value,
            None => return None,
        };
        let repeated = if name.eq_ignore_ascii_case("for") {
            node.replace(parse_node_forwarded(value)?).is_some()
        } else if name.eq_ignore_ascii_case("host") {
            host.replace(value).is_some()
        } else if name.eq_ignore_ascii_case("proto") {
            // An unusable scheme falls back (rule 5); it does not make the
            // element malformed.
            proto.replace(parse_proto(value)).is_some()
        } else if name.eq_ignore_ascii_case("by") {
            std::mem::replace(&mut by, true)
        } else {
            false
        };
        if repeated { None } else { Some(()) }
    })?;
    Some(Hop {
        node: node.unwrap_or(Node::Unknown),
        host,
        proto: proto.flatten(),
    })
}

/// A `node` of RFC 7239 §6: `unknown`, an obfuscated name, an IPv4 address,
/// or a bracketed IPv6 address, each with an optional port.
fn parse_node_forwarded(v: &str) -> Option<Node> {
    if v.eq_ignore_ascii_case("unknown") || v.starts_with('_') {
        return Some(Node::Unknown);
    }
    let (ip, port) = match v.strip_prefix('[') {
        Some(rest) => {
            let (inner, after) = rest.split_once(']')?;
            let port = if after.is_empty() {
                None
            } else {
                Some(after.strip_prefix(':')?)
            };
            (IpAddr::V6(inner.parse().ok()?), port)
        }
        None => match v.split_once(':') {
            Some((a, p)) => (IpAddr::V4(a.parse().ok()?), Some(p)),
            None => (IpAddr::V4(v.parse().ok()?), None),
        },
    };
    if port.is_some_and(|p| !is_node_port(p)) {
        return None;
    }
    Some(Node::Addr(ip))
}

/// `node-port` of RFC 7239 §6.1: up to five digits, or an obfuscated port.
fn is_node_port(p: &str) -> bool {
    let digits = !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit());
    let obfuscated = p.len() > 1
        && p.starts_with('_')
        && p.bytes()
            .skip(1)
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    digits || obfuscated
}

/// A hop of `X-Forwarded-For`, which has no grammar of its own: an address,
/// optionally bracketed and with a port; anything else is not an address.
fn parse_node_xff(v: &str) -> Node {
    if let Ok(ip) = v.parse::<IpAddr>() {
        return Node::Addr(ip);
    }
    match parse_node_forwarded(v) {
        Some(Node::Addr(ip)) => Node::Addr(ip),
        _ => Node::Unknown,
    }
}

fn parse_proto(v: &str) -> Option<Scheme> {
    if v.eq_ignore_ascii_case("https") {
        Some(Scheme::Https)
    } else if v.eq_ignore_ascii_case("http") {
        Some(Scheme::Http)
    } else {
        None
    }
}
