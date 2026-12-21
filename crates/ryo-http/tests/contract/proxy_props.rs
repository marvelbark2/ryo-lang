//! Properties of the proxy rules over generated forwarding headers, from the
//! text of §25.2 (R-25.2-T1-8) and §12.7(4) (R-12.7-T1-1, R-12.7-T1-2):
//!
//! 1. From a peer outside `server.trusted_proxies`, no header is believed
//!    and nothing is refused: `req.ip`, `req.host` and `req.scheme` are the
//!    connection's own.
//! 2. From any peer, the resolution never invents: `req.ip` is the peer or
//!    an address written in a forwarding header; `req.host` is the
//!    request's authority or a slice of a forwarding header (so it is
//!    borrowed, not built); `req.scheme` is the connection's, or a scheme a
//!    forwarding header names.
//! 3. A refusal happens only where the interim reading of `proxy_interim`
//!    refuses: from a trusted peer, with both families present, or with a
//!    `Forwarded` field alone.
//! 4. The head's constructor and `resolve_client` agree, refusals included.
//!
//! A quarter of the generated cases are well-formed `Forwarded` fields alone
//! (RFC 7239 §4), so that the properties exercise that family's walk and not
//! only its refusals; a deterministic sample checks that share.
//!
//! Nothing is persisted on failure (no files are written under `tests/`).

use std::net::IpAddr;

use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{Config, TestRunner};
use ryo_http::api::{
    ForwardingError, HeadError, HeadParts, HeaderField, Headers, RequestHead, Scheme,
    TrustedProxies, Version, resolve_client,
};

use crate::support::{conn, same, within};

const AUTHORITY: &str = "app.example";
const TRUSTED: [&str; 2] = ["10.0.0.0/8", "2001:db8:1::/48"];

/// Addresses a header may name, and their canonical values.
const ADDRESSES: &[(&str, &str)] = &[
    ("198.51.100.7", "198.51.100.7"),
    ("203.0.113.9", "203.0.113.9"),
    ("10.0.0.9", "10.0.0.9"),
    ("10.1.2.3", "10.1.2.3"),
    ("2001:db8::17", "2001:db8::17"),
    ("[2001:db8::17]:4711", "2001:db8::17"),
    ("\"[2001:db8::17]:4711\"", "2001:db8::17"),
    ("\"[2001:db8:1::9]\"", "2001:db8:1::9"),
    ("198.51.100.7:8080", "198.51.100.7"),
    ("\"198.51.100.7:8080\"", "198.51.100.7"),
    ("::ffff:198.51.100.7", "198.51.100.7"),
];

/// Words that are not addresses, hosts or schemes, and punctuation.
const NOISE: &[&str] = &[
    "unknown",
    "_hidden",
    "garbage",
    "999.1.1.1",
    "localhost",
    "",
    " ",
    ",",
    ", ",
    ";",
    "=",
    "\"",
    "\\",
    "[",
    "]",
    ":",
    "for=",
    "host=",
    "proto=",
    "by=",
    "for",
    "secret=1",
];

const HOSTS: &[&str] = &[
    "shop.example",
    "shop.example:8443",
    "evil.example/path",
    "user@evil",
    "a b",
    "[2001:db8::1]:443",
    "\"shop.example\"",
];

const PROTOS: &[&str] = &["http", "https", "HTTPS", "Http", "ftp", "javascript:"];

const NAMES: &[&str] = &[
    "forwarded",
    "Forwarded",
    "x-forwarded-for",
    "X-Forwarded-For",
    "x-forwarded-host",
    "x-forwarded-proto",
    "X-Forwarded-Proto",
    "x-real-ip",
];

const PEERS: &[&str] = &[
    "10.0.0.5",
    "10.9.9.9",
    "::ffff:10.0.0.5",
    "2001:db8:1::5",
    "198.51.100.200",
    "2001:db8:2::5",
    "::ffff:198.51.100.200",
    "127.0.0.1",
];

fn piece() -> impl Strategy<Value = String> {
    prop_oneof![
        prop::sample::select(ADDRESSES).prop_map(|(t, _)| t.to_owned()),
        prop::sample::select(NOISE).prop_map(str::to_owned),
        prop::sample::select(HOSTS).prop_map(str::to_owned),
        prop::sample::select(PROTOS).prop_map(str::to_owned),
        prop::sample::select(ADDRESSES).prop_map(|(t, _)| format!("for={t}")),
        prop::sample::select(HOSTS).prop_map(|h| format!("host={h}")),
        prop::sample::select(PROTOS).prop_map(|p| format!("proto={p}")),
    ]
}

/// Pieces are always separated by a list or parameter separator, so that
/// every address a header can be read to name is one of [`ADDRESSES`] (two
/// pieces run together could spell an address outside the pool, such as an
/// IPv6 address with an embedded IPv4 tail).
fn field_value() -> impl Strategy<Value = String> {
    let sep = prop::sample::select(&[",", ", ", ";", "; "][..]);
    prop::collection::vec((piece(), sep), 0..6).prop_map(|parts| {
        let mut s = String::new();
        for (p, sep) in parts {
            s.push_str(&p);
            s.push_str(sep);
        }
        s.trim_matches(|c| c == ' ' || c == '\t').to_owned()
    })
}

/// `for` values that are valid nodes (RFC 7239 §6): tokens, or quoted
/// strings where the node holds `:` or brackets. Each address one names is
/// one of [`ADDRESSES`].
const NODES: &[&str] = &[
    "198.51.100.7",
    "203.0.113.9",
    "10.0.0.9",
    "10.1.2.3",
    "\"198.51.100.7:8080\"",
    "\"[2001:db8::17]:4711\"",
    "\"[2001:db8:1::9]\"",
    "\"[::ffff:198.51.100.7]\"",
    "unknown",
    "_hidden",
];

/// `host` values as a token or a quoted string; the last holds a `;` that
/// does not separate pairs.
const FORWARDED_HOSTS: &[&str] = &[
    "shop.example",
    "\"shop.example:8443\"",
    "\"[2001:db8::1]:443\"",
    "\"a;b\"",
];

/// `proto` values that are tokens; `ftp` is not a scheme of the request and
/// falls back.
const FORWARDED_PROTOS: &[&str] = &["http", "https", "HTTPS", "ftp"];

/// One well-formed `forwarded-element`: a `for`, then each other parameter
/// at most once.
fn forwarded_element() -> impl Strategy<Value = String> {
    (
        prop::sample::select(NODES),
        prop::option::of(prop::sample::select(FORWARDED_HOSTS)),
        prop::option::of(prop::sample::select(FORWARDED_PROTOS)),
        any::<bool>(),
    )
        .prop_map(|(node, host, proto, by)| {
            let mut pairs = vec![format!("for={node}")];
            if let Some(h) = host {
                pairs.push(format!("host={h}"));
            }
            if let Some(p) = proto {
                pairs.push(format!("proto={p}"));
            }
            if by {
                pairs.push("by=_edge".to_owned());
            }
            pairs.join(";")
        })
}

/// A `Forwarded` field of one to three well-formed elements.
fn forwarded_field() -> impl Strategy<Value = (String, String)> {
    (
        prop::sample::select(&["forwarded", "Forwarded"][..]).prop_map(str::to_owned),
        prop::collection::vec(forwarded_element(), 1..4).prop_map(|e| e.join(", ")),
    )
}

/// Well-formed `Forwarded` fields alone.
fn forwarded_fields() -> impl Strategy<Value = Vec<(String, String)>> {
    prop::collection::vec(forwarded_field(), 1..3)
}

fn fields() -> impl Strategy<Value = Vec<(String, String)>> {
    prop_oneof![
        3 => prop::collection::vec(
            (
                prop::sample::select(NAMES).prop_map(str::to_owned),
                field_value(),
            ),
            0..6,
        ),
        1 => forwarded_fields(),
    ]
}

/// 1,024 cases: three in four (about 768, the count before the
/// well-formed `Forwarded` arm was added) come from the arbitrary pieces.
fn config() -> Config {
    Config {
        cases: 1024,
        failure_persistence: None,
        ..Config::default()
    }
}

/// Every address a generated header can name: those of [`ADDRESSES`], and
/// the one a bracketed host of [`HOSTS`] spells (`[2001:db8::1]:443` is also
/// an address with a port).
fn known_addresses() -> Vec<IpAddr> {
    ADDRESSES
        .iter()
        .map(|(_, canonical)| *canonical)
        .chain(["2001:db8::1"])
        .map(|canonical| canonical.parse().expect("an address"))
        .collect()
}

fn names_scheme(fields: &[(String, String)], scheme: &str) -> bool {
    fields
        .iter()
        .any(|(_, v)| v.to_ascii_lowercase().contains(scheme))
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn generated_forwarding_headers_follow_the_rules(
        raw in fields(),
        peer in prop::sample::select(PEERS),
        tls in any::<bool>(),
    ) {
        let scheme = if tls { Scheme::Https } else { Scheme::Http };
        let proxies = TrustedProxies::parse(TRUSTED).unwrap();
        // Only fields a parser could hand over: invalid ones are refused at
        // step 1 and never reach the rules.
        let kept: Vec<(String, String)> = raw
            .into_iter()
            .filter(|(n, v)| HeaderField::new(n, v.as_bytes()).is_ok())
            .collect();
        let fields: Vec<HeaderField<'_>> = kept
            .iter()
            .map(|(n, v)| HeaderField::new(n, v.as_bytes()).unwrap())
            .collect();
        let headers = Headers::from_fields(&fields);
        let c = conn(peer, scheme);
        let peer_ip = c.peer.ip().to_canonical();
        let resolved = resolve_client(c.peer.ip(), scheme, AUTHORITY, headers, &proxies);

        // 4. The head carries the same client, or is refused alike.
        let head = RequestHead::new(
            HeadParts::new("GET", "/", None, Version::Http11, AUTHORITY, headers),
            &c,
            &proxies,
        );
        match (&head, &resolved) {
            (Ok(h), Ok(r)) => prop_assert_eq!(h.client(), *r),
            (Err(h), Err(r)) => prop_assert_eq!(*h, HeadError::Forwarding(*r)),
            _ => prop_assert!(false, "the head and resolve_client disagree"),
        }

        // 3. Refused only from a trusted peer, and only where the reading
        // refuses.
        let has = |name: &str| fields.iter().any(|f| f.name().eq_ignore_ascii_case(name));
        let forwarded = has("forwarded");
        let x_forwarded =
            has("x-forwarded-for") || has("x-forwarded-host") || has("x-forwarded-proto");
        let client = match resolved {
            Ok(client) => client,
            Err(e) => {
                prop_assert!(proxies.contains(c.peer.ip()), "an untrusted peer was refused");
                match e {
                    ForwardingError::BothFamilies => prop_assert!(forwarded && x_forwarded),
                    ForwardingError::MalformedForwarded => prop_assert!(forwarded && !x_forwarded),
                    other => prop_assert!(false, "unexpected refusal {:?}", other),
                }
                return Ok(());
            }
        };

        // 1. An untrusted peer is never believed.
        if !proxies.contains(c.peer.ip()) {
            prop_assert_eq!(client.ip, peer_ip);
            prop_assert!(same(client.host.as_bytes(), AUTHORITY.as_bytes()));
            prop_assert_eq!(client.scheme, scheme);
            prop_assert!(!client.forwarded);
        }

        // 2. Nothing is invented.
        prop_assert!(
            client.ip == peer_ip || known_addresses().contains(&client.ip),
            "req.ip {} was neither the peer nor a reported address", client.ip
        );
        let host_is_own = same(client.host.as_bytes(), AUTHORITY.as_bytes());
        let host_is_reported = fields.iter().any(|f| within(client.host.as_bytes(), f.value()));
        prop_assert!(
            host_is_own || host_is_reported,
            "req.host {:?} was neither the authority nor a slice of a header", client.host
        );
        // `uri-host [":" port]` (RFC 9110 §7.2, RFC 3986 §3.2.2): sub-delims
        // such as `;` are allowed in a reg-name; these are not.
        prop_assert!(
            !client.host.is_empty()
                && !client.host.contains([' ', '/', '@', '"', '?', '#', '\\', '<', '>']),
            "req.host {:?} is not a host", client.host
        );
        match client.scheme {
            s if s == scheme => {}
            Scheme::Https => prop_assert!(names_scheme(&kept, "https")),
            Scheme::Http => prop_assert!(names_scheme(&kept, "http")),
        }
        if !client.forwarded {
            prop_assert_eq!(client.ip, peer_ip);
            prop_assert_eq!(client.host, AUTHORITY);
            prop_assert_eq!(client.scheme, scheme);
        }
    }
}

/// The generator reaches the `Forwarded` walk: in a fixed sample of the
/// cases the property sees, at least one in eight is a `Forwarded` field
/// alone that a trusted peer's resolution believes and that names a client
/// other than the peer. And a well-formed `Forwarded` field alone, from a
/// trusted peer, is never refused.
#[test]
fn well_formed_forwarded_fields_are_generated_and_believed() {
    let proxies = TrustedProxies::parse(TRUSTED).unwrap();
    let c = conn("10.0.0.5", Scheme::Http);
    let peer = c.peer.ip();
    let resolve = |raw: &[(String, String)]| {
        let fields: Vec<HeaderField<'_>> = raw
            .iter()
            .map(|(n, v)| HeaderField::new(n, v.as_bytes()).expect("a well-formed field"))
            .collect();
        let headers = Headers::from_fields(&fields);
        let only_forwarded = fields
            .iter()
            .all(|f| f.name().eq_ignore_ascii_case("forwarded"));
        let named = resolve_client(peer, Scheme::Http, AUTHORITY, headers, &proxies)
            .is_ok_and(|client| client.ip != peer);
        (only_forwarded, named)
    };

    let mut runner = TestRunner::deterministic();
    let samples = config().cases;
    let strategy = fields();
    let mut walked = 0;
    for _ in 0..samples {
        let raw: Vec<(String, String)> = strategy
            .new_tree(&mut runner)
            .unwrap()
            .current()
            .into_iter()
            .filter(|(n, v)| HeaderField::new(n, v.as_bytes()).is_ok())
            .collect();
        if !raw.is_empty() && resolve(&raw) == (true, true) {
            walked += 1;
        }
    }
    assert!(
        walked * 8 >= samples,
        "only {walked} of {samples} cases walked a Forwarded chain"
    );

    let strategy = forwarded_fields();
    for _ in 0..256 {
        let raw = strategy.new_tree(&mut runner).unwrap().current();
        let fields: Vec<HeaderField<'_>> = raw
            .iter()
            .map(|(n, v)| HeaderField::new(n, v.as_bytes()).expect("a well-formed field"))
            .collect();
        let resolved = resolve_client(
            peer,
            Scheme::Http,
            AUTHORITY,
            Headers::from_fields(&fields),
            &proxies,
        );
        assert!(resolved.is_ok(), "{raw:?} was refused: {resolved:?}");
    }
}
