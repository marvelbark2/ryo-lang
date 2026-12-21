//! The proxy rules, from the text of the specification alone.
//!
//! §25.2 (R-25.2-T1-8): `server.trusted_proxies`, empty by default, lists
//! the address ranges from which the two families of forwarding headers
//! (`Forwarded`, `X-Forwarded-*`) are trusted when `req.ip`, `req.host` and
//! `req.scheme` are computed. §12.7(4) (R-12.7-T1-1, R-12.7-T1-2): those
//! three members are the received values once the proxy rules have run, the
//! first being the client's address. Plan T-HT-01: the rules run on the
//! transport's side of the boundary.
//!
//! What follows from that text, and nothing more:
//!
//! - With no trusted range (the default) no forwarding header is believed;
//!   neither is one from a peer outside the ranges.
//! - From a trusted peer, what that proxy reports is believed: the client's
//!   address, the host and the scheme.
//! - A proxy appends the address of whoever connected to it; entries to the
//!   left of that were written by the client, who is not trusted, so a
//!   client cannot choose `req.ip` by sending a forwarding header of its
//!   own.
//! - A value that is not an address, a host or a scheme cannot become one:
//!   the result is always the connection's own value or a well-formed value
//!   that a trusted hop reported.
//!
//! The readings where the text leaves more than one answer are in
//! `proxy_interim`.

use std::net::IpAddr;

use ryo_http::api::{
    ForwardingError, HeadError, HeadParts, HeaderField, Headers, IpRange, RequestHead, Scheme,
    TrustedProxies, Version, resolve_client,
};

use crate::support::{conn, ip, same};

/// The authority the request itself carries.
pub const AUTHORITY: &str = "app.example";

/// The client as resolved, owned for comparison.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub ip: IpAddr,
    pub host: String,
    pub scheme: Scheme,
    pub forwarded: bool,
}

/// Resolves the client of a request from `peer` over clear text, with these
/// header fields and trusted ranges, through both public entry points
/// (`resolve_client`, and the head's constructor, which must agree).
pub fn resolve(peer: &str, fields: &[(&str, &str)], trusted: &[&str]) -> Seen {
    resolve_on(peer, Scheme::Http, fields, trusted)
}

pub fn resolve_on(peer: &str, scheme: Scheme, fields: &[(&str, &str)], trusted: &[&str]) -> Seen {
    try_resolve_on(peer, scheme, fields, trusted).expect("the forwarding headers are believed")
}

/// The refusal of a request from `peer` over clear text whose forwarding
/// headers cannot be believed (see `proxy_interim`), through both entry
/// points, which must agree.
pub fn refused(peer: &str, fields: &[(&str, &str)], trusted: &[&str]) -> ForwardingError {
    try_resolve_on(peer, Scheme::Http, fields, trusted)
        .expect_err("the forwarding headers are refused")
}

/// Resolves through both entry points, which must agree on the client or on
/// the refusal.
pub fn try_resolve_on(
    peer: &str,
    scheme: Scheme,
    fields: &[(&str, &str)],
    trusted: &[&str],
) -> Result<Seen, ForwardingError> {
    let proxies = TrustedProxies::parse(trusted.iter().copied()).expect("valid ranges");
    let fields: Vec<HeaderField<'_>> = fields
        .iter()
        .map(|(n, v)| HeaderField::new(n, v.as_bytes()).expect("a valid field"))
        .collect();
    let headers = Headers::from_fields(&fields);
    let c = conn(peer, scheme);
    let resolved = resolve_client(c.peer.ip(), scheme, AUTHORITY, headers, &proxies);
    let head = RequestHead::new(
        HeadParts::new("GET", "/", None, Version::Http11, AUTHORITY, headers),
        &c,
        &proxies,
    );
    let direct = match (resolved, head) {
        (Ok(direct), Ok(head)) => {
            assert_eq!(head.client(), direct, "the head carries another client");
            direct
        }
        (Err(e), Err(h)) => {
            assert_eq!(h, HeadError::Forwarding(e), "the head is refused otherwise");
            return Err(e);
        }
        (r, h) => panic!("resolve_client gave {r:?} and the head {h:?}"),
    };
    if fields.is_empty() || proxies.is_empty() {
        // Nothing can be believed: the host is the request's own authority
        // itself, not a copy of it.
        assert!(same(direct.host.as_bytes(), AUTHORITY.as_bytes()));
    }
    Ok(Seen {
        ip: direct.ip,
        host: direct.host.to_owned(),
        scheme: direct.scheme,
        forwarded: direct.forwarded,
    })
}

/// The connection's own values: what every request gets when no forwarding
/// header is believed.
pub fn own(peer: &str, scheme: Scheme) -> Seen {
    Seen {
        ip: ip(peer).to_canonical(),
        host: AUTHORITY.to_owned(),
        scheme,
        forwarded: false,
    }
}

/// Every forwarding header a client could send, naming a different client,
/// host and scheme.
const SPOOF: &[(&str, &str)] = &[
    (
        "forwarded",
        "for=198.51.100.7;host=evil.example;proto=https",
    ),
    ("x-forwarded-for", "198.51.100.7"),
    ("x-forwarded-host", "evil.example"),
    ("x-forwarded-proto", "https"),
];

/// The default of `server.trusted_proxies` is `[]` (R-25.2-T1-8): no peer,
/// not even a private or loopback address, is believed, in either family of
/// headers.
#[test]
fn no_forwarding_header_is_believed_by_default() {
    for peer in ["203.0.113.5", "10.0.0.5", "127.0.0.1", "::1", "2001:db8::5"] {
        for family in [&SPOOF[..1], &SPOOF[1..]] {
            assert_eq!(
                resolve(peer, family, &[]),
                own(peer, Scheme::Http),
                "peer {peer}"
            );
        }
    }
    assert!(TrustedProxies::none().is_empty());
    assert_eq!(TrustedProxies::default(), TrustedProxies::none());
}

/// Headers are believed only from peers in the ranges (R-25.2-T1-8; plan
/// T-HT-02: "a forwarded header from an address outside `server.proxies` is
/// ignored"), even when the header names a trusted address.
#[test]
fn a_peer_outside_the_ranges_is_not_believed() {
    let trusted = ["10.0.0.0/8", "2001:db8:1::/48"];
    let naming_trusted: &[(&str, &str)] = &[
        ("x-forwarded-for", "10.0.0.9"),
        ("x-forwarded-proto", "https"),
    ];
    for peer in [
        "11.0.0.1",
        "9.255.255.255",
        "203.0.113.5",
        "2001:db8:2::1",
        "::1",
    ] {
        assert_eq!(
            resolve(peer, &SPOOF[..1], &trusted),
            own(peer, Scheme::Http)
        );
        assert_eq!(
            resolve(peer, &SPOOF[1..], &trusted),
            own(peer, Scheme::Http)
        );
        assert_eq!(
            resolve(peer, naming_trusted, &trusted),
            own(peer, Scheme::Http)
        );
    }
    assert_eq!(
        resolve("11.0.0.1", &SPOOF[1..], &trusted).ip,
        ip("11.0.0.1")
    );
}

/// From a trusted peer, `X-Forwarded-For`, `X-Forwarded-Host` and
/// `X-Forwarded-Proto` give the client's address, host and scheme
/// (R-25.2-T1-8, R-12.7-T1-1, R-12.7-T1-2).
#[test]
fn a_trusted_peer_is_believed_through_x_forwarded_headers() {
    let s = resolve(
        "10.0.0.5",
        &[
            ("x-forwarded-for", "198.51.100.7"),
            ("x-forwarded-host", "shop.example"),
            ("x-forwarded-proto", "https"),
        ],
        &["10.0.0.0/8"],
    );
    assert_eq!(
        s,
        Seen {
            ip: ip("198.51.100.7"),
            host: "shop.example".to_owned(),
            scheme: Scheme::Https,
            forwarded: true
        }
    );
    let s = resolve(
        "2001:db8:1::5",
        &[("x-forwarded-for", "2001:db8:cafe::17")],
        &["2001:db8:1::/48"],
    );
    assert_eq!(s.ip, ip("2001:db8:cafe::17"));
    assert_eq!(s.host, AUTHORITY);
    assert_eq!(s.scheme, Scheme::Http);
}

/// From a trusted peer, `Forwarded` (RFC 7239) is believed for all three.
/// `req.ip` is an address, so a node's port and the brackets of an IPv6
/// node are not part of it (R-12.7-T1-2: "the client's address").
#[test]
fn a_trusted_peer_is_believed_through_forwarded() {
    let s = resolve(
        "10.0.0.5",
        &[(
            "forwarded",
            "for=198.51.100.7;host=shop.example;proto=https",
        )],
        &["10.0.0.0/8"],
    );
    assert_eq!(
        s,
        Seen {
            ip: ip("198.51.100.7"),
            host: "shop.example".to_owned(),
            scheme: Scheme::Https,
            forwarded: true
        }
    );
    let s = resolve(
        "10.0.0.5",
        &[("forwarded", "for=\"[2001:db8:cafe::17]:4711\";proto=https")],
        &["10.0.0.0/8"],
    );
    assert_eq!(s.ip, ip("2001:db8:cafe::17"));
    assert_eq!(s.ip.to_string(), "2001:db8:cafe::17");
    assert_eq!(s.scheme, Scheme::Https);
    let s = resolve(
        "10.0.0.5",
        &[("forwarded", "for=\"198.51.100.7:47011\"")],
        &["10.0.0.0/8"],
    );
    assert_eq!(s.ip.to_string(), "198.51.100.7");
}

/// Each header is believed for what it reports, and only that: a proxy that
/// reports only the scheme changes `req.scheme` and leaves `req.ip` the peer
/// and `req.host` the request's own; likewise for the host alone.
#[test]
fn each_header_changes_only_what_it_reports() {
    let s = resolve(
        "10.0.0.5",
        &[("x-forwarded-proto", "https")],
        &["10.0.0.0/8"],
    );
    assert_eq!(
        (s.ip, s.host.as_str(), s.scheme),
        (ip("10.0.0.5"), AUTHORITY, Scheme::Https)
    );
    let s = resolve(
        "10.0.0.5",
        &[("x-forwarded-host", "shop.example:8443")],
        &["10.0.0.0/8"],
    );
    assert_eq!(
        (s.ip, s.host.as_str(), s.scheme),
        (ip("10.0.0.5"), "shop.example:8443", Scheme::Http)
    );
    let s = resolve_on(
        "10.0.0.5",
        Scheme::Https,
        &[("x-forwarded-proto", "http")],
        &["10.0.0.0/8"],
    );
    assert_eq!(
        s.scheme,
        Scheme::Http,
        "a TLS-terminating hop reported plain HTTP"
    );
}

/// "Address ranges": an address with a prefix length covers exactly the
/// addresses that share the prefix; an address alone covers itself; IPv4
/// and IPv6 ranges are separate, except that an IPv4 client seen through a
/// dual-stack socket (an IPv4-mapped IPv6 peer) is the IPv4 address.
#[test]
fn ranges_cover_exactly_their_addresses() {
    let p = TrustedProxies::parse(["10.0.0.0/8", "192.0.2.7", "2001:db8::/32", "172.16.0.0/12"])
        .unwrap();
    for inside in [
        "10.0.0.0",
        "10.255.255.255",
        "192.0.2.7",
        "2001:db8::1",
        "2001:db8:ffff:ffff:ffff:ffff:ffff:ffff",
        "172.31.255.255",
        "::ffff:10.1.2.3",
    ] {
        assert!(p.contains(ip(inside)), "{inside} should be trusted");
    }
    for outside in [
        "9.255.255.255",
        "11.0.0.0",
        "192.0.2.6",
        "192.0.2.8",
        "2001:db9::1",
        "2001:db7:ffff::1",
        "172.32.0.0",
        "::ffff:11.0.0.1",
        "::a00:1",
    ] {
        assert!(!p.contains(ip(outside)), "{outside} should not be trusted");
    }
    let every_v4 = TrustedProxies::parse(["0.0.0.0/0"]).unwrap();
    assert!(every_v4.contains(ip("203.0.113.5")));
    assert!(!every_v4.contains(ip("2001:db8::1")));

    let r: IpRange = "10.0.0.0/8".parse().unwrap();
    assert!(r.contains(ip("10.20.30.40")) && !r.contains(ip("11.20.30.40")));

    // A dual-stack peer that is a trusted IPv4 proxy is believed.
    let s = resolve(
        "::ffff:10.0.0.5",
        &[("x-forwarded-for", "198.51.100.7")],
        &["10.0.0.0/8"],
    );
    assert_eq!(s.ip, ip("198.51.100.7"));
}

/// A value of `server.trusted_proxies` that is not an address range is
/// refused rather than read as something else.
#[test]
fn text_that_is_not_an_address_range_is_refused() {
    for bad in [
        "",
        "proxy.internal",
        "10.0.0.0/33",
        "fd00::/129",
        "10.0.0.0/",
        "/8",
        "10.0.0.0/8/8",
        "10.0.0.0/x",
        "10.0.0.0/-1",
        "300.0.0.0/8",
        "10.0.0.0 /8",
        "10.0.0.0/8 ",
    ] {
        assert!(TrustedProxies::parse([bad]).is_err(), "{bad:?} accepted");
        assert!(bad.parse::<IpRange>().is_err(), "{bad:?} accepted");
    }
    for good in [
        "10.0.0.0/8",
        "192.0.2.7",
        "2001:db8::/32",
        "::1",
        "0.0.0.0/0",
        "::/0",
    ] {
        assert!(TrustedProxies::parse([good]).is_ok(), "{good:?} refused");
    }
    assert!(TrustedProxies::parse(["10.0.0.0/8", "nonsense"]).is_err());
}

/// A client cannot choose `req.ip`: entries it writes itself sit to the
/// left of the address the trusted proxy appends, and are never the client.
/// Behind several trusted proxies, the client is the address the outermost
/// trusted one reported. Several fields of one name are one list (RFC 9110
/// §5.3).
#[test]
fn a_client_cannot_choose_its_address() {
    let trusted = ["10.0.0.0/8"];
    let cases: &[&[(&str, &str)]] = &[
        &[("x-forwarded-for", "6.6.6.6, 198.51.100.7")],
        &[("x-forwarded-for", "6.6.6.6, 198.51.100.7, 10.0.0.9")],
        &[("x-forwarded-for", "6.6.6.6, 10.0.0.7, 198.51.100.7")],
        &[
            ("x-forwarded-for", "6.6.6.6"),
            ("x-forwarded-for", "198.51.100.7"),
        ],
        &[("forwarded", "for=6.6.6.6, for=198.51.100.7")],
        &[
            ("forwarded", "for=6.6.6.6"),
            ("forwarded", "for=198.51.100.7;proto=https"),
        ],
        &[("forwarded", "for=6.6.6.6, for=198.51.100.7, for=10.0.0.9")],
    ];
    for fields in cases {
        let s = resolve("10.0.0.5", fields, &trusted);
        assert_ne!(
            s.ip,
            ip("6.6.6.6"),
            "the client chose its address: {fields:?}"
        );
        assert_eq!(s.ip, ip("198.51.100.7"), "{fields:?}");
    }
}

/// Names of header fields compare without regard to case (RFC 9110 §5.1;
/// as `req.header` does, R-12.7-T1-4).
#[test]
fn forwarding_header_names_ignore_case() {
    let trusted = ["10.0.0.0/8"];
    let lower = resolve(
        "10.0.0.5",
        &[
            ("x-forwarded-for", "198.51.100.7"),
            ("x-forwarded-proto", "https"),
        ],
        &trusted,
    );
    let mixed = resolve(
        "10.0.0.5",
        &[
            ("X-FORWARDED-FOR", "198.51.100.7"),
            ("X-Forwarded-Proto", "https"),
        ],
        &trusted,
    );
    assert_eq!(lower, mixed);
    let f = resolve(
        "10.0.0.5",
        &[("FORWARDED", "For=198.51.100.7;Proto=https")],
        &trusted,
    );
    assert_eq!((f.ip, f.scheme), (ip("198.51.100.7"), Scheme::Https));
}

/// A value that is not an address, a host or a scheme never becomes
/// `req.ip`, `req.host` or `req.scheme`: each stays the connection's own,
/// which is the only value of its kind the request then carries.
#[test]
fn a_value_that_is_not_an_address_host_or_scheme_is_not_believed() {
    let trusted = ["10.0.0.0/8"];
    let peer = "10.0.0.5";
    for v in [
        "not-an-address",
        "999.1.1.1",
        "198.51.100",
        "localhost",
        "1.2.3.4.5",
    ] {
        let s = resolve(peer, &[("x-forwarded-for", v)], &trusted);
        assert_eq!(s.ip, ip(peer), "x-forwarded-for {v:?}");
    }
    for v in ["ftp", "javascript:", "HTTPS2", "wss", "h t t p s"] {
        let s = resolve(peer, &[("x-forwarded-proto", v)], &trusted);
        assert_eq!(s.scheme, Scheme::Http, "x-forwarded-proto {v:?}");
    }
    for v in [
        "evil.example/path",
        "user@evil.example",
        "evil example",
        "evil.example:port",
        "evil.example?x=1",
        "[2001:db8::1",
    ] {
        let s = resolve(peer, &[("x-forwarded-host", v)], &trusted);
        assert_eq!(s.host, AUTHORITY, "x-forwarded-host {v:?}");
    }
    // Well-formed elements whose values are unusable fall back.
    for v in ["proto=ftp", "host=\"evil example\""] {
        let s = resolve(peer, &[("forwarded", v)], &trusted);
        assert_eq!(s.ip, ip(peer), "forwarded {v:?}");
        assert_eq!(s.scheme, Scheme::Http, "forwarded {v:?}");
        assert_eq!(s.host, AUTHORITY, "forwarded {v:?}");
    }
    // A `for` that is not a node of RFC 7239 §6 makes the field malformed,
    // which is refused rather than believed (interim reading, see
    // `proxy_interim`): never `req.ip` either way.
    for v in ["for=not-an-address", "for=999.1.1.1"] {
        assert_eq!(
            refused(peer, &[("forwarded", v)], &trusted),
            ForwardingError::MalformedForwarded,
            "forwarded {v:?}"
        );
    }
}
