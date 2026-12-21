//! The proxy rules of `server.trusted_proxies` (§25.2), applied on the
//! transport side: which header is believed, and how far.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use proptest::prelude::*;
use ryo_http::api::{
    Client, ConnectionInfo, ForwardingError, HeadError, HeadParts, HeaderField, Headers, IpRange,
    IpRangeError, RequestHead, Scheme, TrustedProxies, Version, resolve_client,
};

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

fn proxies() -> TrustedProxies {
    TrustedProxies::parse(["10.0.0.0/8", "2001:db8::/32"]).unwrap()
}

/// Resolves with the given peer and header fields, over a clear-text
/// connection whose own authority is `app.internal`; `Err` when the
/// forwarding headers are refused.
fn try_resolve(
    peer: &str,
    fields: &[(&str, &[u8])],
) -> Result<(String, String, Scheme, bool), ForwardingError> {
    let fields: Vec<_> = fields
        .iter()
        .map(|(n, v)| HeaderField::new(n, v).unwrap())
        .collect();
    let c = resolve_client(
        ip(peer),
        Scheme::Http,
        "app.internal",
        Headers::from_fields(&fields),
        &proxies(),
    )?;
    Ok((c.ip.to_string(), c.host.to_owned(), c.scheme, c.forwarded))
}

/// As `try_resolve`, for text fields that must be believed.
fn resolve(peer: &str, fields: &[(&str, &str)]) -> (String, String, Scheme, bool) {
    let fields: Vec<(&str, &[u8])> = fields.iter().map(|(n, v)| (*n, v.as_bytes())).collect();
    try_resolve(peer, &fields).expect("the forwarding headers are believed")
}

/// The refusal of text fields that must be refused.
fn refusal(peer: &str, fields: &[(&str, &str)]) -> ForwardingError {
    let fields: Vec<(&str, &[u8])> = fields.iter().map(|(n, v)| (*n, v.as_bytes())).collect();
    try_resolve(peer, &fields).expect_err("the forwarding headers are refused")
}

/// The four facts of a client, for comparison (`Client` cannot be built
/// outside the crate).
fn facts(c: Client<'_>) -> (IpAddr, &str, Scheme, bool) {
    (c.ip, c.host, c.scheme, c.forwarded)
}

#[test]
fn ranges_parse_and_contain() {
    let r: IpRange = "10.0.0.0/8".parse().unwrap();
    assert!(r.contains(ip("10.255.0.1")));
    assert!(!r.contains(ip("11.0.0.1")));
    assert!(
        r.contains(ip("::ffff:10.1.2.3")),
        "an IPv4-mapped address is its IPv4 address"
    );
    let single: IpRange = "192.0.2.7".parse().unwrap();
    assert_eq!(single.prefix(), 32);
    assert_eq!(single.to_string(), "192.0.2.7/32");
    let v6: IpRange = "2001:db8::/32".parse().unwrap();
    assert!(v6.contains(ip("2001:db8:1::5")));
    assert!(!v6.contains(ip("10.0.0.1")));
    let mapped: IpRange = "::ffff:10.0.0.0/104".parse().unwrap();
    assert_eq!(mapped.to_string(), "10.0.0.0/8");
    let all: IpRange = "0.0.0.0/0".parse().unwrap();
    assert!(all.contains(ip("203.0.113.1")));
    assert!(!all.contains(ip("::1")));
}

#[test]
fn bad_ranges_are_refused() {
    assert!(matches!(
        "10.0.0.1/8".parse::<IpRange>(),
        Err(IpRangeError::HostBitsSet(_))
    ));
    assert!(matches!(
        "10.0.0.0/33".parse::<IpRange>(),
        Err(IpRangeError::PrefixTooLong(_))
    ));
    assert!(matches!(
        "::/129".parse::<IpRange>(),
        Err(IpRangeError::PrefixTooLong(_))
    ));
    for bad in [
        "",
        "10.0.0",
        "10.0.0.0/",
        "10.0.0.0/x",
        "host.example",
        "10.0.0.0/08x",
    ] {
        assert!(
            matches!(bad.parse::<IpRange>(), Err(IpRangeError::Syntax(_))),
            "{bad:?}"
        );
    }
    assert!(TrustedProxies::parse(["10.0.0.0/8", "nonsense"]).is_err());
    assert!(IpRange::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)), 8).is_none());
    assert!(IpRange::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 128).is_some());
}

#[test]
fn an_untrusted_peer_is_never_believed() {
    let fields = [
        ("forwarded", "for=203.0.113.9;host=evil.example;proto=https"),
        ("x-forwarded-for", "203.0.113.9"),
        ("x-forwarded-host", "evil.example"),
        ("x-forwarded-proto", "https"),
    ];
    assert_eq!(
        resolve("198.51.100.4", &fields),
        (
            "198.51.100.4".into(),
            "app.internal".into(),
            Scheme::Http,
            false
        )
    );
    // No trusted proxy configured: the same, whatever the peer.
    let f: Vec<_> = fields
        .iter()
        .map(|(n, v)| HeaderField::new(n, v.as_bytes()).unwrap())
        .collect();
    let c = resolve_client(
        ip("10.0.0.1"),
        Scheme::Http,
        "a",
        Headers::from_fields(&f),
        &TrustedProxies::none(),
    )
    .unwrap();
    assert_eq!(facts(c), (ip("10.0.0.1"), "a", Scheme::Http, false));
}

#[test]
fn a_trusted_peer_without_headers_is_the_client() {
    assert_eq!(
        resolve("10.0.0.1", &[]),
        (
            "10.0.0.1".into(),
            "app.internal".into(),
            Scheme::Http,
            false
        )
    );
}

#[test]
fn x_forwarded_for_is_walked_from_the_right() {
    // The client forged the leftmost entry; the walk stops at the first
    // untrusted address from the right.
    let r = resolve(
        "10.0.0.1",
        &[("x-forwarded-for", "1.2.3.4, 203.0.113.9, 10.0.0.2")],
    );
    assert_eq!(r.0, "203.0.113.9");
    assert!(r.3);
    // Several fields are one list.
    let r = resolve(
        "10.0.0.1",
        &[
            ("x-forwarded-for", "1.2.3.4"),
            ("x-forwarded-for", "203.0.113.9, 10.0.0.2"),
        ],
    );
    assert_eq!(r.0, "203.0.113.9");
    // All trusted: the leftmost is the client.
    assert_eq!(
        resolve("10.0.0.1", &[("x-forwarded-for", "10.9.9.9, 10.0.0.2")]).0,
        "10.9.9.9"
    );
    // Ports, brackets and empty elements.
    assert_eq!(
        resolve(
            "10.0.0.1",
            &[("x-forwarded-for", "[2001:db9::1]:443, , 10.0.0.2")]
        )
        .0,
        "2001:db9::1"
    );
    assert_eq!(
        resolve("10.0.0.1", &[("x-forwarded-for", "203.0.113.9:5555")]).0,
        "203.0.113.9"
    );
    // An IPv4-mapped hop is its IPv4 address.
    assert_eq!(
        resolve("10.0.0.1", &[("x-forwarded-for", "::ffff:203.0.113.9")]).0,
        "203.0.113.9"
    );
}

#[test]
fn an_unreadable_hop_makes_its_reporter_the_client() {
    assert_eq!(
        resolve(
            "10.0.0.1",
            &[("x-forwarded-for", "1.2.3.4, garbage, 10.0.0.2")]
        )
        .0,
        "10.0.0.2"
    );
    assert_eq!(
        resolve("10.0.0.1", &[("x-forwarded-for", "unknown")]).0,
        "10.0.0.1"
    );
}

#[test]
fn x_forwarded_host_and_proto_are_aligned_with_the_stopping_hop() {
    let r = resolve(
        "10.0.0.1",
        &[
            ("x-forwarded-for", "203.0.113.9, 10.0.0.2"),
            ("x-forwarded-host", "shop.example, inner.example"),
            ("x-forwarded-proto", "https, http"),
        ],
    );
    assert_eq!(
        r,
        (
            "203.0.113.9".into(),
            "shop.example".into(),
            Scheme::Https,
            true
        )
    );
    // Fewer values than hops: the leftmost value.
    let r = resolve(
        "10.0.0.1",
        &[
            ("x-forwarded-for", "203.0.113.9, 10.0.0.2"),
            ("x-forwarded-host", "shop.example"),
            ("x-forwarded-proto", "HTTPS"),
        ],
    );
    assert_eq!(
        r,
        (
            "203.0.113.9".into(),
            "shop.example".into(),
            Scheme::Https,
            true
        )
    );
    // Only proto, no chain: the peer is the client, the scheme is believed.
    let r = resolve("10.0.0.1", &[("x-forwarded-proto", "https")]);
    assert_eq!(
        r,
        (
            "10.0.0.1".into(),
            "app.internal".into(),
            Scheme::Https,
            true
        )
    );
}

/// Pins the cost that `resolve_client` documents: rule 5 counts positions,
/// so it is right only when every trusted proxy appends to the three
/// `X-Forwarded-*` fields in lockstep. Behind two trusted tiers where the
/// edge appends to all three and the inner proxy (the peer) only to
/// `X-Forwarded-For`, the client's own `X-Forwarded-Host` and
/// `X-Forwarded-Proto` entries land at the stopping hop's position: it
/// chooses `req.host` and downgrades `req.scheme`, though never `req.ip`.
/// A change to rule 5 makes this test fail, on purpose.
#[test]
fn a_proxy_that_does_not_append_in_lockstep_lets_the_client_choose_host_and_scheme() {
    fn headers(pairs: &[(&'static str, &'static str)]) -> Vec<HeaderField<'static>> {
        pairs
            .iter()
            .map(|(n, v)| HeaderField::new(n, v.as_bytes()).unwrap())
            .collect()
    }
    let trusted = TrustedProxies::parse(["10.0.0.0/24"]).unwrap();
    // The connection is TLS, so `Http` can only be the client's entry.
    let run = |fields: &[HeaderField<'static>]| {
        let c = resolve_client(
            ip("10.0.0.2"),
            Scheme::Https,
            "good.example",
            Headers::from_fields(fields),
            &trusted,
        )
        .unwrap();
        (c.ip, c.host.to_owned(), c.scheme, c.forwarded)
    };
    let not_in_lockstep = headers(&[
        ("x-forwarded-for", "203.0.113.9, 10.0.0.1"),
        ("x-forwarded-host", "evil.example, good.example"),
        ("x-forwarded-proto", "http, https"),
    ]);
    assert_eq!(
        run(&not_in_lockstep),
        (ip("203.0.113.9"), "evil.example".into(), Scheme::Http, true)
    );
    // The same client behind proxies that both append to all three: its
    // entries stay left of the stopping hop's and are not believed.
    let in_lockstep = headers(&[
        ("x-forwarded-for", "203.0.113.9, 10.0.0.1"),
        (
            "x-forwarded-host",
            "evil.example, good.example, good.example",
        ),
        ("x-forwarded-proto", "http, https, https"),
    ]);
    assert_eq!(
        run(&in_lockstep),
        (
            ip("203.0.113.9"),
            "good.example".into(),
            Scheme::Https,
            true
        )
    );
    // Without the client's entries the misconfiguration does not show: the
    // edge's single entry is the leftmost, and is believed.
    let quiet = headers(&[
        ("x-forwarded-for", "203.0.113.9, 10.0.0.1"),
        ("x-forwarded-host", "good.example"),
        ("x-forwarded-proto", "https"),
    ]);
    assert_eq!(
        run(&quiet),
        (
            ip("203.0.113.9"),
            "good.example".into(),
            Scheme::Https,
            true
        )
    );
}

#[test]
fn bad_host_and_proto_values_fall_back() {
    let r = resolve(
        "10.0.0.1",
        &[
            ("x-forwarded-for", "203.0.113.9"),
            ("x-forwarded-host", "bad host/x"),
            ("x-forwarded-proto", "ftp"),
        ],
    );
    assert_eq!(
        r,
        (
            "203.0.113.9".into(),
            "app.internal".into(),
            Scheme::Http,
            true
        )
    );
    // A bracketed host must be an IPv6 address or an IPvFuture (RFC 3986
    // §3.2.2): anything else between brackets falls back too.
    let host = |v: &str| resolve("10.0.0.1", &[("x-forwarded-host", v)]).1;
    assert_eq!(host("[not-an-ip]:443"), "app.internal");
    assert_eq!(host("[2001:db8::1]:443"), "[2001:db8::1]:443");
}

#[test]
fn both_families_together_are_refused() {
    // A proxy that writes only X-Forwarded-For passes a client's Forwarded
    // through. Believing either family could let the client pick `req.ip`;
    // falling back to the peer would let it become the proxy's own address
    // (the downgrade the review found, with `for=unknown`). So the request
    // is refused.
    for fields in [
        &[
            ("forwarded", "for=6.6.6.6;host=evil.example;proto=https"),
            ("x-forwarded-for", "203.0.113.9"),
        ][..],
        &[
            ("x-forwarded-for", "203.0.113.9"),
            ("forwarded", "for=unknown"),
        ],
        &[
            ("x-forwarded-proto", "https"),
            ("forwarded", "for=203.0.113.9"),
        ],
        &[("forwarded", "for=203.0.113.9"), ("x-forwarded-host", "a")],
    ] {
        assert_eq!(
            refusal("10.0.0.1", fields),
            ForwardingError::BothFamilies,
            "{fields:?}"
        );
    }
    // From an untrusted peer nothing is read, so nothing is refused.
    assert_eq!(
        resolve(
            "198.51.100.4",
            &[("forwarded", "for=1.2.3.4"), ("x-forwarded-for", "5.6.7.8")]
        ),
        (
            "198.51.100.4".into(),
            "app.internal".into(),
            Scheme::Http,
            false
        )
    );
    // Forwarded alone is read.
    let r = resolve(
        "10.0.0.1",
        &[(
            "forwarded",
            "for=203.0.113.9;host=shop.example;proto=https, for=10.0.0.2",
        )],
    );
    assert_eq!(
        r,
        (
            "203.0.113.9".into(),
            "shop.example".into(),
            Scheme::Https,
            true
        )
    );
}

#[test]
fn forwarded_syntax() {
    let r = resolve(
        "10.0.0.1",
        &[(
            "forwarded",
            "For=\"[2001:db9::1]:4711\";Proto=HTTPS;by=_hidden",
        )],
    );
    assert_eq!((r.0.as_str(), r.2), ("2001:db9::1", Scheme::Https));
    let r = resolve(
        "10.0.0.1",
        &[(
            "forwarded",
            "for=\"192.0.2.60:_port\";host=\"shop.example:8443\"",
        )],
    );
    assert_eq!(
        (r.0.as_str(), r.1.as_str()),
        ("192.0.2.60", "shop.example:8443")
    );
    // An obfuscated or unknown node: the reporting proxy is the client.
    assert_eq!(
        resolve("10.0.0.1", &[("forwarded", "for=_abc, for=10.0.0.2")]).0,
        "10.0.0.2"
    );
    assert_eq!(
        resolve("10.0.0.1", &[("forwarded", "for=unknown")]).0,
        "10.0.0.1"
    );
    // An element without `for` is an unknown node.
    assert_eq!(
        resolve("10.0.0.1", &[("forwarded", "proto=https")]).2,
        Scheme::Https
    );
    // A comma inside a quoted string does not split elements.
    let r = resolve("10.0.0.1", &[("forwarded", "for=203.0.113.9;host=\"a,b\"")]);
    assert_eq!((r.0.as_str(), r.1.as_str()), ("203.0.113.9", "a,b"));
    // Nor does a semicolon split pairs (RFC 7239 §4: a value may be a
    // quoted-string), whatever pairs follow it.
    let r = resolve(
        "10.0.0.1",
        &[("forwarded", "for=7.7.7.7;host=\"a;b\";proto=https")],
    );
    assert_eq!(
        (r.0.as_str(), r.1.as_str(), r.2),
        ("7.7.7.7", "a;b", Scheme::Https)
    );
    let r = resolve(
        "10.0.0.1",
        &[("forwarded", "for=\"[2001:db9::1]:4711\";host=\"x;y=z\"")],
    );
    assert_eq!((r.0.as_str(), r.1.as_str()), ("2001:db9::1", "x;y=z"));
    // A host that is not `host [":" port]` falls back.
    let r = resolve("10.0.0.1", &[("forwarded", "for=203.0.113.9;host=\"a b\"")]);
    assert_eq!(
        (r.0.as_str(), r.1.as_str()),
        ("203.0.113.9", "app.internal")
    );
}

#[test]
fn malformed_forwarded_is_refused() {
    for bad in [
        "for=203.0.113.9;for=1.2.3.4",
        "for=\"203.0.113.9",
        "for=203.0.113.9:99999",
        "for=[2001:db9::1",
        "for=2001:db9::1",
        "for=\"a\\\"b\"",
        "for",
        "for=203.0.113.9;proto=https;proto=http",
        "f r=1",
        "for=192.0.2.60:80",
        // A semicolon inside a quoted `for` keeps it one value, which is
        // not a node; one outside quotes still separates pairs.
        "for=\"203.0.113.9;x\"",
        "for=203.0.113.9;host=\"a;b\";host=c",
        "for=203.0.113.9;host=\"a;b",
        // A quoted-pair is refused, not unescaped (the documented reading).
        "for=203.0.113.9;host=\"a\\.b\"",
    ] {
        assert_eq!(
            refusal("10.0.0.1", &[("forwarded", bad)]),
            ForwardingError::MalformedForwarded,
            "{bad:?}"
        );
    }
    // A client's malformed line before the proxy's own: refused, never the
    // peer's address (the second downgrade the review found).
    assert_eq!(
        refusal(
            "10.0.0.1",
            &[("forwarded", "for=\""), ("forwarded", "for=203.0.113.9")]
        ),
        ForwardingError::MalformedForwarded
    );
    // A line that is not UTF-8 cannot be read either.
    assert_eq!(
        try_resolve("10.0.0.1", &[("forwarded", b"for=\xff, for=203.0.113.9")]),
        Err(ForwardingError::MalformedForwarded)
    );
}

#[test]
fn an_unreadable_x_forwarded_for_value_hides_nothing_appended_to_it() {
    // The client sent a value that is not UTF-8; the proxy appended the
    // client's address to the same line. The appended address is still the
    // client, not the proxy.
    let r = try_resolve("10.0.0.1", &[("x-forwarded-for", b"\xff\xfe, 203.0.113.9")]).unwrap();
    assert_eq!((r.0.as_str(), r.3), ("203.0.113.9", true));
    // An unreadable value at the stopping position is an unknown hop.
    let r = try_resolve(
        "10.0.0.1",
        &[("x-forwarded-for", b"203.0.113.9, \xff, 10.0.0.2")],
    )
    .unwrap();
    assert_eq!(r.0, "10.0.0.2");
    // An unreadable host is not believed.
    let r = try_resolve(
        "10.0.0.1",
        &[
            ("x-forwarded-for", b"203.0.113.9"),
            ("x-forwarded-host", b"caf\xe9.example"),
        ],
    )
    .unwrap();
    assert_eq!(
        (r.0.as_str(), r.1.as_str()),
        ("203.0.113.9", "app.internal")
    );
}

#[test]
fn a_refused_head_is_never_built() {
    let fields = [
        HeaderField::new("x-forwarded-for", b"203.0.113.9").unwrap(),
        HeaderField::new("forwarded", b"for=unknown").unwrap(),
    ];
    let conn = ConnectionInfo::new(
        1,
        SocketAddr::new(ip("10.0.0.1"), 4000),
        SocketAddr::new(ip("10.0.0.100"), 8080),
        Scheme::Http,
    );
    let parts = HeadParts::new(
        "GET",
        "/",
        None,
        Version::Http11,
        "app.internal",
        Headers::from_fields(&fields),
    );
    assert_eq!(
        RequestHead::new(parts, &conn, &proxies()).unwrap_err(),
        HeadError::Forwarding(ForwardingError::BothFamilies)
    );
    // The same head from an untrusted peer is built, with nothing believed.
    let direct = ConnectionInfo::new(
        2,
        SocketAddr::new(ip("198.51.100.4"), 4000),
        SocketAddr::new(ip("10.0.0.100"), 8080),
        Scheme::Http,
    );
    let head = RequestHead::new(parts, &direct, &proxies()).unwrap();
    assert_eq!(
        facts(head.client()),
        (ip("198.51.100.4"), "app.internal", Scheme::Http, false)
    );
}

#[test]
fn the_head_carries_the_resolved_client() {
    let fields = [
        HeaderField::new("host", b"app.internal").unwrap(),
        HeaderField::new("x-forwarded-for", b"203.0.113.9").unwrap(),
        HeaderField::new("x-forwarded-proto", b"https").unwrap(),
    ];
    let conn = ConnectionInfo::new(
        1,
        SocketAddr::new(ip("10.0.0.1"), 4000),
        SocketAddr::new(ip("10.0.0.100"), 8080),
        Scheme::Http,
    );
    let parts = HeadParts::new(
        "GET",
        "/",
        None,
        Version::Http11,
        "app.internal",
        Headers::from_fields(&fields),
    );
    let head = RequestHead::new(parts, &conn, &proxies()).unwrap();
    assert_eq!(
        facts(head.client()),
        (ip("203.0.113.9"), "app.internal", Scheme::Https, true)
    );
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 512,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Whatever the headers say, an untrusted peer is the client, and the
    /// resolver never panics.
    #[test]
    fn arbitrary_headers(
        values in proptest::collection::vec("[ -~]{0,40}", 0..4),
        trusted in any::<bool>(),
    ) {
        let names = ["forwarded", "x-forwarded-for", "x-forwarded-host", "x-forwarded-proto"];
        let fields: Vec<_> = values
            .iter()
            .zip(names)
            .filter_map(|(v, n)| HeaderField::new(n, v.as_bytes()).ok())
            .collect();
        let peer = if trusted { ip("10.0.0.1") } else { ip("198.51.100.4") };
        let r = resolve_client(peer, Scheme::Http, "app.internal", Headers::from_fields(&fields), &proxies());
        if !trusted {
            let c = r.expect("an untrusted peer is never refused");
            prop_assert_eq!(facts(c), (peer, "app.internal", Scheme::Http, false));
        } else if let Ok(c) = r {
            prop_assert!(c.host == "app.internal" || values.iter().any(|v| v.contains(c.host)));
        }
    }

    /// The property the reading exists for: behind a trusted proxy that
    /// appends its client's real address to the family it writes, whatever
    /// the client adds (values of either family, lines that do not parse,
    /// bytes that are not UTF-8, on the proxy's line or on lines of their
    /// own), the result is that address or a refusal. Never the proxy's
    /// address, never one the client wrote.
    #[test]
    fn a_client_behind_a_trusted_proxy_cannot_choose_its_address(
        client_v4 in any::<bool>(),
        tail in any::<u16>(),
        proxy_writes_forwarded in any::<bool>(),
        same_line in any::<bool>(),
        sent in proptest::collection::vec((0usize..6, proptest::collection::vec(0usize..PIECES.len(), 1..6)), 0..4),
    ) {
        let client: IpAddr = if client_v4 {
            IpAddr::V4(Ipv4Addr::new(203, 0, 113, tail as u8))
        } else {
            IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb9, 0, 0, 0, 0, 0, tail))
        };
        let names = ["forwarded", "x-forwarded-for", "x-forwarded-host", "x-forwarded-proto", "Forwarded", "X-Forwarded-For"];
        // What the client sent: lines of pieces, valid field values only.
        let mut lines: Vec<(String, Vec<u8>)> = sent
            .iter()
            .map(|(n, ps)| (names[*n].to_owned(), ps.iter().flat_map(|p| PIECES[*p].iter().copied()).collect::<Vec<u8>>()))
            .filter(|(n, v)| HeaderField::new(n, v).is_ok())
            .collect();
        // What the proxy adds.
        let (family, element) = if proxy_writes_forwarded {
            let node = match client {
                IpAddr::V4(a) => a.to_string(),
                IpAddr::V6(a) => format!("\"[{a}]\""),
            };
            ("forwarded", format!("for={node}"))
        } else {
            ("x-forwarded-for", client.to_string())
        };
        match lines.iter_mut().rev().find(|(n, _)| n.eq_ignore_ascii_case(family)) {
            Some((_, v)) if same_line => v.extend_from_slice(format!(", {element}").as_bytes()),
            _ => lines.push((family.to_owned(), element.into_bytes())),
        }
        let fields: Vec<HeaderField<'_>> = lines
            .iter()
            .filter_map(|(n, v)| HeaderField::new(n, v).ok())
            .collect();
        // The proxy's own line is always a valid field.
        prop_assert!(fields.iter().any(|f| f.name().eq_ignore_ascii_case(family)));
        let r = resolve_client(ip("10.0.0.1"), Scheme::Http, "app.internal", Headers::from_fields(&fields), &proxies());
        let has = |name: &str| fields.iter().any(|f| f.name().eq_ignore_ascii_case(name));
        let forwarded = has("forwarded");
        let x_forwarded = has("x-forwarded-for") || has("x-forwarded-host") || has("x-forwarded-proto");
        match r {
            // Refused exactly when the reading refuses: both families, or a
            // `Forwarded` field alone that cannot be read.
            Err(e) if forwarded && x_forwarded => prop_assert_eq!(e, ForwardingError::BothFamilies),
            _ if forwarded && x_forwarded => prop_assert!(false, "both families were believed: {:?}", lines),
            Err(e) => {
                prop_assert!(forwarded, "X-Forwarded-For alone was refused: {:?}", lines);
                prop_assert_eq!(e, ForwardingError::MalformedForwarded);
            }
            // Otherwise the client is the address the proxy appended.
            Ok(c) => prop_assert_eq!(c.ip, client, "{:?}", lines),
        }
    }
}

/// Fragments a client may send in forwarding headers: addresses (trusted,
/// untrusted, the proxy's own), `unknown`, obfuscated nodes, Forwarded
/// syntax, quotes, separators and bytes that are not UTF-8.
const PIECES: &[&[u8]] = &[
    b"6.6.6.6",
    b"10.0.0.1",
    b"10.0.0.9",
    b"[2001:db8::5]",
    b"2001:db8::5",
    b"unknown",
    b"_hidden",
    b"for=",
    b"host=",
    b"proto=https",
    b"\"",
    b",",
    b";",
    b" ",
    b"=",
    b"[",
    b"]:80",
    b":443",
    b"\xff",
    b"\xc3\xa9",
    b"evil.example",
];
