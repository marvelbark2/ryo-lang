//! Invariants of the request head: checking, borrowed fields, lookups, the
//! packed representation and the owned copy.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use ryo_http::api::{
    ConnectionInfo, HeadError, HeadParts, HeaderError, HeaderField, Headers, Method, PackedField,
    RequestHead, Scheme, TrustedProxies, UpgradeProtocol, Version,
};

fn conn() -> ConnectionInfo {
    ConnectionInfo::new(
        7,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 5000),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8080),
        Scheme::Https,
    )
}

fn parts<'r>(method: &'r str, path: &'r str, headers: Headers<'r>) -> HeadParts<'r> {
    HeadParts::new(method, path, None, Version::Http11, "example.com", headers)
}

#[test]
fn fields_are_checked() {
    assert!(HeaderField::new("Accept", b"text/html").is_ok());
    assert_eq!(HeaderField::new("", b"x"), Err(HeaderError::Name));
    assert_eq!(HeaderField::new(":path", b"/"), Err(HeaderError::Name));
    assert_eq!(
        HeaderField::new("a", b"x\r\nb: y"),
        Err(HeaderError::ValueOctet(b'\r'))
    );
    assert_eq!(
        HeaderField::new("a", b"x\0"),
        Err(HeaderError::ValueOctet(0))
    );
    assert_eq!(
        HeaderField::new("a", b" x"),
        Err(HeaderError::ValueWhitespace)
    );
}

#[test]
fn the_head_borrows_and_does_not_copy() {
    let raw = b"text/html,application/json";
    let fields = [HeaderField::new("Accept", raw).unwrap()];
    let c = conn();
    let path = String::from("/posts/1");
    let head = RequestHead::new(
        parts("GET", &path, Headers::from_fields(&fields)),
        &c,
        &TrustedProxies::none(),
    )
    .unwrap();
    assert_eq!(head.path().as_ptr(), path.as_ptr());
    assert_eq!(head.headers().get("accept").unwrap().as_ptr(), raw.as_ptr());
    assert_eq!(head.method(), Method::Get);
    assert_eq!(head.method_str(), "GET");
    assert_eq!(head.connection().id, 7);
}

#[test]
fn lookups_ignore_case_and_keep_order() {
    let fields = [
        HeaderField::new("Cookie", b"a=1").unwrap(),
        HeaderField::new("x-y", b"z").unwrap(),
        HeaderField::new("COOKIE", b"b=2").unwrap(),
    ];
    let h = Headers::from_fields(&fields);
    assert_eq!(h.get("cookie"), Some(&b"a=1"[..]));
    assert_eq!(
        h.get_all("CoOkIe").collect::<Vec<_>>(),
        [&b"a=1"[..], &b"b=2"[..]]
    );
    assert_eq!(
        h.get_all("cookie").rev().collect::<Vec<_>>(),
        [&b"b=2"[..], &b"a=1"[..]]
    );
    assert_eq!(h.get("missing"), None);
    assert_eq!(h.len(), 3);
    assert_eq!(
        h.iter().rev().map(|f| f.name()).collect::<Vec<_>>(),
        ["COOKIE", "x-y", "Cookie"]
    );
}

#[test]
fn methods_are_case_sensitive() {
    assert_eq!(Method::parse("GET"), Method::Get);
    assert_eq!(Method::parse("get"), Method::Other);
    assert_eq!(Method::parse("PURGE"), Method::Other);
    let c = conn();
    let head = RequestHead::new(
        parts("get", "/", Headers::EMPTY),
        &c,
        &TrustedProxies::none(),
    )
    .unwrap();
    assert_eq!(head.method(), Method::Other);
    assert_eq!(head.method_str(), "get");
    let bad = RequestHead::new(
        parts("G T", "/", Headers::EMPTY),
        &c,
        &TrustedProxies::none(),
    );
    assert_eq!(bad.unwrap_err(), HeadError::Method);
}

#[test]
fn targets_are_checked() {
    let c = conn();
    let p = TrustedProxies::none();
    let try_path = |m, path| RequestHead::new(parts(m, path, Headers::EMPTY), &c, &p).map(|_| ());
    assert_eq!(try_path("GET", "/a/b%2Fc;x=1"), Ok(()));
    assert_eq!(try_path("OPTIONS", "*"), Ok(()));
    for bad in ["", "a", "*", "/a b", "/a#f", "/a?b", "/é", "/\u{7f}"] {
        assert_eq!(try_path("GET", bad), Err(HeadError::Path), "{bad:?}");
    }
    let mut q = parts("GET", "/", Headers::EMPTY);
    q.query = Some("a=1&b=%20");
    assert!(RequestHead::new(q, &c, &p).is_ok());
    q.query = Some("a=1#frag");
    assert_eq!(RequestHead::new(q, &c, &p).unwrap_err(), HeadError::Query);
}

#[test]
fn authorities_are_checked() {
    let c = conn();
    let p = TrustedProxies::none();
    for good in [
        "example.com",
        "example.com:8080",
        "EXAMPLE.com",
        "192.0.2.1:80",
        "[2001:db8::1]",
        "[::1]:443",
        // An IP literal is an IPv6 address or an IPvFuture (RFC 3986
        // §3.2.2), each with or without a port.
        "[2001:db8::1]:8443",
        "[::ffff:192.0.2.1]",
        "[v1.fe80::a+en1]",
        "[V7.a:b]:80",
        "a%20b",
        "x:",
        "host:0",
        "host:65535",
    ] {
        let mut h = parts("GET", "/", Headers::EMPTY);
        h.authority = good;
        assert!(RequestHead::new(h, &c, &p).is_ok(), "{good:?}");
    }
    for bad in [
        "",
        ":80",
        "user@host",
        "a b",
        "[::1",
        "[]",
        // Brackets hold an IPv6 address or an IPvFuture, nothing else.
        "[not-an-ip]",
        "[1.2.3.4]",
        "[2001:db8::1::2]",
        "[fe80::1%25en1]",
        "[v1.]",
        "[v.a]",
        "[vg.a]",
        "[v1a]",
        "[v1.a/b]",
        "[::1]x",
        "[::1]]",
        "host:123456",
        "host:65536",
        "host:99999",
        "host:8a",
        "a%2",
        "a/b",
    ] {
        let mut h = parts("GET", "/", Headers::EMPTY);
        h.authority = bad;
        assert_eq!(
            RequestHead::new(h, &c, &p).unwrap_err(),
            HeadError::Authority,
            "{bad:?}"
        );
    }
}

#[test]
fn packed_fields_are_checked_against_their_buffer() {
    let buf = b"Hostexample.comAccept*/*";
    let index = [
        PackedField::new((0, 4), (4, 15)),
        PackedField::new((15, 21), (21, 24)),
    ];
    let h = Headers::from_packed(buf, &index).unwrap();
    assert_eq!(h.get("host"), Some(&b"example.com"[..]));
    assert_eq!(h.get("accept").unwrap().as_ptr(), buf[21..].as_ptr());
    let beyond = [PackedField::new((0, 4), (4, 99))];
    assert_eq!(
        Headers::from_packed(buf, &beyond).unwrap_err(),
        HeaderError::Bounds
    );
    let not_token = [PackedField::new((3, 5), (5, 6))];
    assert_eq!(
        Headers::from_packed(b"ab c:d", &not_token).unwrap_err(),
        HeaderError::Name
    );
    let bad_value = [PackedField::new((0, 1), (1, 3))];
    assert_eq!(
        Headers::from_packed(b"a\r\n", &bad_value).unwrap_err(),
        HeaderError::ValueOctet(b'\r')
    );
}

#[test]
fn both_representations_are_one_view() {
    let fields = [
        HeaderField::new("Host", b"example.com").unwrap(),
        HeaderField::new("Accept", b"*/*").unwrap(),
    ];
    let buf = b"Hostexample.comAccept*/*";
    let index = [
        PackedField::new((0, 4), (4, 15)),
        PackedField::new((15, 21), (21, 24)),
    ];
    assert_eq!(
        Headers::from_fields(&fields),
        Headers::from_packed(buf, &index).unwrap()
    );
}

#[test]
fn the_owned_copy_equals_its_head() {
    let fields = [
        HeaderField::new("Host", b"example.com").unwrap(),
        HeaderField::new("X-Forwarded-For", b"203.0.113.9").unwrap(),
        HeaderField::new("Accept", b"\x80obs-text").unwrap(),
    ];
    let c = ConnectionInfo::new(
        1,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2)), 1234),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8080),
        Scheme::Http,
    );
    let proxies = TrustedProxies::parse(["10.0.0.0/8"]).unwrap();
    // An extended CONNECT (RFC 8441): the one HTTP/2 request that carries
    // an upgrade.
    let mut p = parts("CONNECT", "/a/b", Headers::from_fields(&fields));
    p.query = Some("x=1");
    p.version = Version::Http2;
    p.upgrade = Some(UpgradeProtocol::WebSocket);
    let head = RequestHead::new(p, &c, &proxies).unwrap();
    let owned = head.to_owned_head();
    let view = owned.head();
    assert_eq!(view.method(), head.method());
    assert_eq!(view.method_str(), head.method_str());
    assert_eq!(view.path(), head.path());
    assert_eq!(view.query(), head.query());
    assert_eq!(view.version(), head.version());
    assert_eq!(view.authority(), head.authority());
    assert_eq!(view.headers(), head.headers());
    assert_eq!(view.upgrade(), head.upgrade());
    assert_eq!(view.client(), head.client());
    assert_eq!(view.connection(), head.connection());
    assert_eq!(view.client().ip.to_string(), "203.0.113.9");
    // The copy owns its bytes: none points into the original.
    assert_ne!(view.path().as_ptr(), head.path().as_ptr());
    let again = owned.clone();
    assert_eq!(
        again.head().headers().get("accept"),
        Some(&b"\x80obs-text"[..])
    );
}

#[test]
fn host_fields_are_checked() {
    let c = conn();
    let p = TrustedProxies::none();
    let head = |version, authority, hosts: &[&str]| {
        let fields: Vec<_> = hosts
            .iter()
            .map(|h| HeaderField::new("Host", h.as_bytes()).unwrap())
            .collect();
        let mut h = parts("GET", "/", Headers::from_fields(&fields));
        h.version = version;
        h.authority = authority;
        RequestHead::new(h, &c, &p).map(|h| h.authority().to_owned())
    };
    // HTTP/1.1: at most one Host (RFC 9112 §3.2), and it must be an
    // authority. An absolute-form target's authority overrides it, so the two
    // may differ (RFC 9112 §3.2.2).
    assert_eq!(
        head(Version::Http11, "example.com", &["example.com"]),
        Ok("example.com".into())
    );
    assert_eq!(
        head(
            Version::Http11,
            "example.com",
            &["example.com", "example.com"]
        ),
        Err(HeadError::Host)
    );
    assert_eq!(
        head(Version::Http11, "a.example", &["a.example", "b.example"]),
        Err(HeadError::Host)
    );
    assert_eq!(
        head(Version::Http11, "a.example", &["a b"]),
        Err(HeadError::Host)
    );
    // A bracketed host that is not an IP literal is not an authority.
    assert_eq!(
        head(Version::Http11, "a.example", &["[not-an-ip]"]),
        Err(HeadError::Host)
    );
    assert_eq!(
        head(
            Version::Http11,
            "[2001:db8::1]:8443",
            &["[2001:db8::1]:8443"]
        ),
        Ok("[2001:db8::1]:8443".into())
    );
    assert_eq!(
        head(Version::Http11, "a.example", &["b.example"]),
        Ok("a.example".into())
    );
    // HTTP/2 and HTTP/3: a Host beside `:authority` must name the same
    // authority (RFC 9113 §8.3.1, RFC 9114 §4.3.1); case is not significant.
    for v in [Version::Http2, Version::Http3] {
        assert_eq!(head(v, "a.example", &[]), Ok("a.example".into()));
        assert_eq!(head(v, "a.example", &["A.Example"]), Ok("a.example".into()));
        assert_eq!(head(v, "a.example", &["b.example"]), Err(HeadError::Host));
        assert_eq!(
            head(v, "a.example:443", &["a.example"]),
            Err(HeadError::Host)
        );
        assert_eq!(
            head(v, "a.example", &["a.example", "a.example"]),
            Err(HeadError::Host)
        );
    }
}

/// HTTP/3 runs over QUIC, which is always TLS: a clear-text connection that
/// claims it is refused, whatever else the head holds. HTTP/2 over clear
/// text (h2c) is still built, and a trusted proxy may still report `http`
/// as the client's scheme under HTTP/3.
#[test]
fn http3_needs_a_tls_connection() {
    let on = |scheme| {
        ConnectionInfo::new(
            3,
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2)), 4433),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 443),
            scheme,
        )
    };
    let (clear, tls) = (on(Scheme::Http), on(Scheme::Https));
    let none = TrustedProxies::none();
    let build = |version, c| {
        let mut h = parts("GET", "/", Headers::EMPTY);
        h.version = version;
        RequestHead::new(h, c, &none).map(|h| h.client().scheme)
    };
    assert_eq!(build(Version::Http3, &clear), Err(HeadError::Version));
    assert_eq!(build(Version::Http3, &tls), Ok(Scheme::Https));
    assert_eq!(build(Version::Http2, &clear), Ok(Scheme::Http));
    assert_eq!(build(Version::Http11, &clear), Ok(Scheme::Http));
    // Checked before anything else in the head.
    let mut bad = parts("GET", "no-slash", Headers::EMPTY);
    bad.version = Version::Http3;
    assert_eq!(
        RequestHead::new(bad, &clear, &none).unwrap_err(),
        HeadError::Version
    );
    // The connection's scheme is checked, not the client's: a trusted
    // proxy's `proto=http` on a TLS connection is believed.
    let fields = [HeaderField::new("Forwarded", b"for=203.0.113.9;proto=http").unwrap()];
    let mut h = parts("GET", "/", Headers::from_fields(&fields));
    h.version = Version::Http3;
    let proxies = TrustedProxies::parse(["10.0.0.0/8"]).unwrap();
    let head = RequestHead::new(h, &tls, &proxies).unwrap();
    assert_eq!(head.client().scheme, Scheme::Http);
    assert_eq!(head.connection().scheme, Scheme::Https);
}

#[test]
fn the_owned_copy_keeps_a_forwarded_host() {
    let c = ConnectionInfo::new(
        1,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2)), 1234),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8080),
        Scheme::Http,
    );
    let proxies = TrustedProxies::parse(["10.0.0.0/8"]).unwrap();
    // The driver's buffer, dropped before the copy is read.
    let buffer: Vec<u8> = b"shop.example:8443".to_vec();
    let owned = {
        let fields = [
            HeaderField::new("Host", b"app.internal").unwrap(),
            HeaderField::new("X-Forwarded-For", b"203.0.113.9").unwrap(),
            HeaderField::new("X-Forwarded-Host", &buffer).unwrap(),
            HeaderField::new("X-Forwarded-Proto", b"https").unwrap(),
        ];
        let mut p = parts("GET", "/", Headers::from_fields(&fields));
        p.authority = "app.internal";
        let head = RequestHead::new(p, &c, &proxies).unwrap();
        assert!(std::ptr::eq(head.client().host.as_ptr(), buffer.as_ptr()));
        head.to_owned_head()
    };
    drop(buffer);
    let view = owned.head();
    assert_eq!(view.authority(), "app.internal");
    let client = view.client();
    assert_eq!(client.host, "shop.example:8443");
    assert_eq!(client.scheme, Scheme::Https);
    assert_eq!(client.ip, IpAddr::V4(Ipv4Addr::new(203, 0, 113, 9)));
    assert!(client.forwarded);
    assert_eq!(
        view.headers().get("x-forwarded-host"),
        Some(&b"shop.example:8443"[..])
    );
}
