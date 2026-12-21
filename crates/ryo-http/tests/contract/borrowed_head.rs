//! The request head borrows its bytes from the driver (plan T-HT-01: the
//! head's header fields are slices of the driver's memory; brief: no copy
//! of header bytes into owned storage on the hot path, checked by pointer
//! identity), and it is checked at step 1 of §12.5 (R-12.5-1: the head is
//! checked on arrival, and a malformed one gets a 400).

use std::ops::Range;

use ryo_http::api::{
    Body, HeadError, HeadParts, HeaderError, HeaderField, Headers, Method, PackedField, Request,
    RequestHead, Scheme, Signals, TrustedProxies, Upgrade, UpgradeProtocol, Version,
};

use crate::support::{conn, same, within};

/// A head as an HTTP/1.1 driver has it in its read buffer.
const WIRE: &[u8] = b"GET /orders/17?page=2 HTTP/1.1\r\n\
Host: shop.example\r\n\
X-Token: abc123\r\n\
Accept: text/html\r\n\
accept: application/json\r\n\
X-Forwarded-Host: front.example:8443\r\n\
\r\n";

/// The byte range of the first `needle` in `buf`.
fn find(buf: &[u8], needle: &str) -> Range<usize> {
    let n = needle.as_bytes();
    let start = buf
        .windows(n.len())
        .position(|w| w == n)
        .unwrap_or_else(|| panic!("`{needle}` is not in the buffer"));
    start..start + n.len()
}

fn text(buf: &[u8], r: Range<usize>) -> &str {
    std::str::from_utf8(&buf[r]).expect("ASCII")
}

/// The header fields of [`WIRE`] as (name range, value range).
fn field_ranges(buf: &[u8]) -> Vec<(Range<usize>, Range<usize>)> {
    let mut out = Vec::new();
    let mut pos = find(buf, "\r\n").end;
    loop {
        let rest = &buf[pos..];
        let line_end = rest
            .windows(2)
            .position(|w| w == b"\r\n")
            .expect("a terminated line");
        if line_end == 0 {
            return out;
        }
        let line = &rest[..line_end];
        let colon = line.iter().position(|&b| b == b':').expect("a colon");
        let mut v_start = colon + 1;
        while line[v_start] == b' ' {
            v_start += 1;
        }
        out.push((pos..pos + colon, pos + v_start..pos + line_end));
        pos += line_end + 2;
    }
}

fn parts<'r>(buf: &'r [u8], headers: Headers<'r>) -> HeadParts<'r> {
    HeadParts::new(
        text(buf, find(buf, "GET")),
        text(buf, find(buf, "/orders/17")),
        Some(text(buf, find(buf, "page=2"))),
        Version::Http11,
        text(buf, find(buf, "shop.example")),
        headers,
    )
}

/// Every part of the head, every header value and every header name a
/// handler can reach is the driver's own memory: pointer and length equal to
/// the slice of the read buffer. Brief (borrowed header slices); plan
/// T-HT-01.
#[test]
fn every_part_of_a_head_built_from_fields_is_the_drivers_memory() {
    let buf = WIRE.to_vec();
    let fields: Vec<HeaderField<'_>> = field_ranges(&buf)
        .into_iter()
        .map(|(n, v)| HeaderField::new(text(&buf, n), &buf[v]).expect("a valid field"))
        .collect();
    let c = conn("203.0.113.5", Scheme::Http);
    let head = RequestHead::new(
        parts(&buf, Headers::from_fields(&fields)),
        &c,
        &TrustedProxies::none(),
    )
    .expect("a well-formed head");

    assert!(same(head.method_str().as_bytes(), &buf[find(&buf, "GET")]));
    assert!(same(head.path().as_bytes(), &buf[find(&buf, "/orders/17")]));
    assert!(same(
        head.query().unwrap().as_bytes(),
        &buf[find(&buf, "page=2")]
    ));
    assert!(same(
        head.authority().as_bytes(),
        &buf[find(&buf, "shop.example")]
    ));
    // `req.host` without a trusted proxy is the authority itself (§12.7(4)).
    assert!(same(
        head.client().host.as_bytes(),
        head.authority().as_bytes()
    ));

    let token = head.headers().get("x-token").expect("present");
    assert!(same(token, &buf[find(&buf, "abc123")]));
    let accepts: Vec<&[u8]> = head.headers().get_all("accept").collect();
    assert_eq!(accepts.len(), 2);
    assert!(same(accepts[0], &buf[find(&buf, "text/html")]));
    assert!(same(accepts[1], &buf[find(&buf, "application/json")]));
    for f in head.headers().iter() {
        assert!(
            within(f.name().as_bytes(), &buf),
            "name {:?} copied",
            f.name()
        );
        assert!(within(f.value(), &buf), "value of {:?} copied", f.name());
    }
}

/// The same with the second representation, a buffer and an index of byte
/// positions (an offset-recording parser): lookups return slices of that
/// buffer. Brief (borrowed header slices); plan T-HT-01.
#[test]
fn every_header_of_a_packed_head_is_the_drivers_memory() {
    let buf = WIRE.to_vec();
    let index: Vec<PackedField> = field_ranges(&buf)
        .into_iter()
        .map(|(n, v)| {
            PackedField::new(
                (n.start as u32, n.end as u32),
                (v.start as u32, v.end as u32),
            )
        })
        .collect();
    let headers = Headers::from_packed(&buf, &index).expect("valid positions");
    let c = conn("203.0.113.5", Scheme::Http);
    let head = RequestHead::new(parts(&buf, headers), &c, &TrustedProxies::none()).unwrap();

    assert_eq!(head.headers().len(), index.len());
    assert!(same(
        head.headers().get("X-TOKEN").unwrap(),
        &buf[find(&buf, "abc123")]
    ));
    for f in head.headers().iter() {
        assert!(within(f.name().as_bytes(), &buf));
        assert!(within(f.value(), &buf));
    }
}

/// A host reported by a trusted proxy is a slice of that proxy's header,
/// not a copy: resolving `req.host` (§12.7(4), §25.2) copies nothing.
/// Brief (borrowed header slices).
#[test]
fn a_forwarded_host_is_a_slice_of_the_forwarding_header() {
    let buf = WIRE.to_vec();
    let fields: Vec<HeaderField<'_>> = field_ranges(&buf)
        .into_iter()
        .map(|(n, v)| HeaderField::new(text(&buf, n), &buf[v]).unwrap())
        .collect();
    let c = conn("10.0.0.9", Scheme::Http);
    let proxies = TrustedProxies::parse(["10.0.0.0/8"]).unwrap();
    let head = RequestHead::new(parts(&buf, Headers::from_fields(&fields)), &c, &proxies).unwrap();
    assert_eq!(head.client().host, "front.example:8443");
    assert!(same(
        head.client().host.as_bytes(),
        &buf[find(&buf, "front.example:8443")]
    ));
}

/// `req.header(name)` gives the first value, matching names in any case;
/// `req.headers(name)` gives each value, in order (R-12.7-T1-4,
/// R-12.7-T1-5). Both representations give the same view.
#[test]
fn lookups_ignore_case_and_keep_order_in_both_representations() {
    let buf = WIRE.to_vec();
    let ranges = field_ranges(&buf);
    let fields: Vec<HeaderField<'_>> = ranges
        .iter()
        .map(|(n, v)| HeaderField::new(text(&buf, n.clone()), &buf[v.clone()]).unwrap())
        .collect();
    let index: Vec<PackedField> = ranges
        .iter()
        .map(|(n, v)| {
            PackedField::new(
                (n.start as u32, n.end as u32),
                (v.start as u32, v.end as u32),
            )
        })
        .collect();
    let views = [
        Headers::from_fields(&fields),
        Headers::from_packed(&buf, &index).unwrap(),
    ];
    for h in views {
        assert_eq!(h.get("ACCEPT"), Some(&b"text/html"[..]));
        assert_eq!(h.get("Accept"), Some(&b"text/html"[..]));
        let all: Vec<&[u8]> = h.get_all("aCcEpT").collect();
        assert_eq!(all, vec![&b"text/html"[..], &b"application/json"[..]]);
        assert_eq!(h.get("host"), Some(&b"shop.example"[..]));
        assert_eq!(h.get("x-missing"), None);
        assert_eq!(h.get_all("x-missing").count(), 0);
        let names: Vec<&str> = h.iter().map(|f| f.name()).collect();
        assert_eq!(
            names,
            ["Host", "X-Token", "Accept", "accept", "X-Forwarded-Host"],
            "fields keep the order and the spelling they arrived with"
        );
    }
    assert_eq!(views[0], views[1]);
}

/// Work that outlives the exchange takes one copy of the head
/// (`to_owned_head`); the copy reads the same as the head, is not the
/// driver's memory, and stays valid after the driver's buffer is gone. Plan
/// T-HT-01 (who owns each buffer).
#[test]
fn the_owned_copy_reads_the_same_and_outlives_the_drivers_buffer() {
    let c = conn("10.0.0.9", Scheme::Https);
    let proxies = TrustedProxies::parse(["10.0.0.0/8"]).unwrap();
    let owned = {
        let buf = WIRE.to_vec();
        let fields: Vec<HeaderField<'_>> = field_ranges(&buf)
            .into_iter()
            .map(|(n, v)| HeaderField::new(text(&buf, n), &buf[v]).unwrap())
            .collect();
        let head =
            RequestHead::new(parts(&buf, Headers::from_fields(&fields)), &c, &proxies).unwrap();
        let owned = head.to_owned_head();
        let copy = owned.head();
        assert_eq!(copy.headers(), head.headers());
        assert_eq!(copy.client(), head.client());
        assert!(!within(copy.headers().get("x-token").unwrap(), &buf));
        assert!(!within(copy.path().as_bytes(), &buf));
        owned
        // `buf` and `fields` are dropped here.
    };
    let copy = owned.head();
    assert_eq!(copy.method(), Method::Get);
    assert_eq!(copy.method_str(), "GET");
    assert_eq!(copy.path(), "/orders/17");
    assert_eq!(copy.query(), Some("page=2"));
    assert_eq!(copy.authority(), "shop.example");
    assert_eq!(copy.version(), Version::Http11);
    assert_eq!(copy.headers().get("x-token"), Some(&b"abc123"[..]));
    assert_eq!(copy.headers().get_all("accept").count(), 2);
    assert_eq!(copy.client().host, "front.example:8443");
    assert_eq!(copy.client().scheme, Scheme::Https);
    assert_eq!(copy.connection(), &c);
}

fn try_head<'r>(
    method: &'r str,
    path: &'r str,
    query: Option<&'r str>,
    authority: &'r str,
    c: &'r ryo_http::api::ConnectionInfo,
) -> Result<RequestHead<'r>, HeadError> {
    RequestHead::new(
        HeadParts::new(
            method,
            path,
            query,
            Version::Http11,
            authority,
            Headers::EMPTY,
        ),
        c,
        &TrustedProxies::none(),
    )
}

/// Step 1 of §12.5 (R-12.5-1): a malformed request line is refused ahead of
/// routing. Method: a token (RFC 9110 §9.1).
/// Target: origin form `/…` of visible ASCII, or `*` with `OPTIONS` only
/// (RFC 9112 §3.2.1, §3.2.4); a fragment is never sent. Authority:
/// `uri-host [":" port]` without user information (RFC 9110 §7.2,
/// §4.2.4).
#[test]
fn a_malformed_request_line_is_refused_at_step_one() {
    let c = conn("203.0.113.5", Scheme::Http);
    let bad: &[(&str, &str, Option<&str>, &str)] = &[
        ("", "/", None, "a.example"),
        ("G T", "/", None, "a.example"),
        ("GET\r\n", "/", None, "a.example"),
        ("GET", "", None, "a.example"),
        ("GET", "orders", None, "a.example"),
        ("GET", "/a b", None, "a.example"),
        ("GET", "/a\u{0}", None, "a.example"),
        ("GET", "/a\r\nX-Injected: 1", None, "a.example"),
        ("GET", "/caf\u{e9}", None, "a.example"),
        ("GET", "/a#frag", None, "a.example"),
        ("GET", "*", None, "a.example"),
        ("GET", "/", Some("a=1 2"), "a.example"),
        ("GET", "/", Some("a=1#frag"), "a.example"),
        ("GET", "/", None, ""),
        ("GET", "/", None, "a example"),
        ("GET", "/", None, "user@a.example"),
        ("GET", "/", None, "a.example:http"),
        ("GET", "/", None, "[::1"),
        ("GET", "/", None, "a.example/evil"),
    ];
    for &(method, path, query, authority) in bad {
        assert!(
            try_head(method, path, query, authority, &c).is_err(),
            "accepted a malformed head: {method:?} {path:?} {query:?} {authority:?}"
        );
    }
    let good: &[(&str, &str, Option<&str>, &str)] = &[
        ("GET", "/", None, "a.example"),
        ("OPTIONS", "*", None, "a.example"),
        ("GET", "/a%20b/c", Some("q=%2F&x=1"), "a.example:8080"),
        ("POST", "/", Some(""), "[2001:db8::1]:8443"),
        ("GET", "/", None, "192.0.2.1"),
        ("PROPFIND", "/dav", None, "a.example"),
    ];
    for &(method, path, query, authority) in good {
        assert!(
            try_head(method, path, query, authority, &c).is_ok(),
            "refused a well-formed head: {method:?} {path:?} {query:?} {authority:?}"
        );
    }
}

/// Step 1 of §12.5 (R-12.5-1): a header field whose name is not a token, or
/// whose value carries CR, LF or NUL, is malformed (RFC 9110 §5.1, §5.5;
/// RFC 9113 §8.2.1). Such a field cannot even be represented, so it can
/// never reach a handler or be echoed into a response.
#[test]
fn a_malformed_header_field_cannot_be_represented() {
    for name in ["", "X Token", "X-Token:", "X-T\u{f6}ken", "X\r\nY"] {
        assert_eq!(
            HeaderField::new(name, b"v").err(),
            Some(HeaderError::Name),
            "name {name:?}"
        );
    }
    for v in [&b"a\rb"[..], b"a\nb", b"a\0b", b"a\r\nX-Injected: 1"] {
        assert!(HeaderField::new("x", v).is_err(), "value {v:?}");
    }
    assert!(HeaderField::new("X-Token", b"abc123").is_ok());
    assert!(HeaderField::new("x-empty", b"").is_ok());
}

/// A packed index that points outside its buffer, or backwards, is refused
/// rather than read. Brief (borrowed slices are sound); R-12.5-1.
#[test]
fn a_packed_index_outside_its_buffer_is_refused() {
    let buf = b"hostshop.example".to_vec();
    let cases = [
        PackedField::new((0, 4), (4, 17)),
        PackedField::new((0, 40), (4, 16)),
        PackedField::new((4, 0), (4, 16)),
        PackedField::new((0, 4), (16, 4)),
    ];
    for p in cases {
        let index = [p];
        assert!(
            Headers::from_packed(&buf, &index).is_err(),
            "index {p:?} accepted"
        );
    }
    let index = [PackedField::new((0, 4), (4, 16))];
    let h = Headers::from_packed(&buf, &index).unwrap();
    assert_eq!(h.get("host"), Some(&b"shop.example"[..]));
}

/// HTTP/3 fits behind the same types (§1.1 names HTTP/3 among the protocols
/// of the modern web; level-4 brief and plan ch. 4.8: "a second connection
/// driver behind the same request and response types"): a head with
/// version HTTP/3 on a TLS connection is built like any other, and its
/// scheme is `https`.
#[test]
fn an_http3_head_is_built_from_the_same_types() {
    let c = conn("2001:db8::7", Scheme::Https);
    let fields = [HeaderField::new("accept", b"*/*").unwrap()];
    let head = RequestHead::new(
        HeadParts::new(
            "GET",
            "/",
            None,
            Version::Http3,
            "shop.example",
            Headers::from_fields(&fields),
        ),
        &c,
        &TrustedProxies::none(),
    )
    .unwrap();
    assert_eq!(head.version(), Version::Http3);
    assert_eq!(head.client().scheme, Scheme::Https);
    assert_eq!(head.client().ip.to_string(), "2001:db8::7");
    assert_eq!(head.client().host, "shop.example");
}

/// An upgrade reaches a handler exactly when the head offers one (plan ch.
/// 4.8: a response body may hand over the connection; §16.4(1): a plain
/// request to a socket route's path gets 426, so the two must not be
/// confused).
#[test]
fn a_request_carries_an_upgrade_exactly_when_its_head_offers_one() {
    let c = conn("203.0.113.5", Scheme::Http);
    let head_with = |upgrade| {
        RequestHead::new(
            {
                let parts = HeadParts::new(
                    "GET",
                    "/chat",
                    None,
                    Version::Http11,
                    "a.example",
                    Headers::EMPTY,
                );
                match upgrade {
                    Some(p) => parts.with_upgrade(p),
                    None => parts,
                }
            },
            &c,
            &TrustedProxies::none(),
        )
        .unwrap()
    };
    let events = || Signals::new().1;
    let offered = head_with(Some(UpgradeProtocol::WebSocket));
    let plain = head_with(None);

    assert!(Request::new(offered, Body::empty(), events(), None).is_err());
    assert!(
        Request::new(
            plain,
            Body::empty(),
            events(),
            Some(Upgrade::offer(UpgradeProtocol::WebSocket).0)
        )
        .is_err()
    );
    let r = Request::new(
        offered,
        Body::empty(),
        events(),
        Some(Upgrade::offer(UpgradeProtocol::WebSocket).0),
    )
    .unwrap();
    assert_eq!(r.head.upgrade(), Some(UpgradeProtocol::WebSocket));
    assert!(Request::new(plain, Body::empty(), events(), None).is_ok());
}
