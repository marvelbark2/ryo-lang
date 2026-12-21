//! The proxy rules where the text of §25.2 leaves more than one answer.
//!
//! Interim behaviour, pending a specification issue (candidate raised for
//! T-HT-01: §25.2 `server.trusted_proxies` does not say which family wins,
//! how a chain is walked, or what a malformed value does). Until it is
//! decided, the reading is the one that believes least (common brief, rule
//! 5) and never lets a client choose `req.ip`: where the headers of a
//! trusted peer cannot be believed, the request is refused at step 1 (400),
//! because any fallback (the peer's own values) is a value the client could
//! provoke, the proxy's internal address. A test here asserts an exact value
//! only where that reading has one answer; otherwise it asserts that the
//! answer is one of the values the headers make possible. When the issue is
//! decided, revisit this module.

use std::net::{IpAddr, Ipv4Addr};

use ryo_http::api::{ForwardingError, IpRange, Scheme, TrustedProxies};

use crate::proxy_spec::{AUTHORITY, refused, resolve};
use crate::support::ip;

const TRUSTED: [&str; 1] = ["10.0.0.0/8"];
const PEER: &str = "10.0.0.5";

/// Both families arrive from a trusted peer. The section names both and no
/// precedence, and the transport cannot tell which one the proxy wrote and
/// which it passed through from the client: any value from either could be
/// the client's choice. Believing neither and keeping the peer's values is
/// no better: a client behind a proxy that writes one family would add the
/// other (even `for=unknown`) and become the proxy's internal address. So
/// the request is refused, either way round.
#[test]
fn both_families_together_are_refused() {
    let proxy_wrote_x = [
        ("forwarded", "for=6.6.6.6;proto=https;host=evil.example"),
        ("x-forwarded-for", "198.51.100.7"),
    ];
    let proxy_wrote_forwarded = [
        ("forwarded", "for=198.51.100.7"),
        ("x-forwarded-for", "6.6.6.6"),
        ("x-forwarded-proto", "https"),
    ];
    let downgrade = [
        ("x-forwarded-for", "198.51.100.7"),
        ("forwarded", "for=unknown"),
    ];
    for fields in [
        &proxy_wrote_x[..],
        &proxy_wrote_forwarded[..],
        &downgrade[..],
    ] {
        assert_eq!(
            refused(PEER, fields, &TRUSTED),
            ForwardingError::BothFamilies,
            "{fields:?}"
        );
    }
}

/// A hop that is not an address (`unknown`, an obfuscated identifier of RFC
/// 7239 §6.3, or unreadable text in `X-Forwarded-For`) stops the walk: what
/// lies to its left was reported by an unknown party and is not believed.
/// The only address left is the trusted peer's.
#[test]
fn a_hop_that_is_not_an_address_stops_belief() {
    let cases: &[&[(&str, &str)]] = &[
        &[("forwarded", "for=unknown")],
        &[("forwarded", "for=_hidden")],
        &[("forwarded", "for=198.51.100.7, for=unknown")],
        &[("forwarded", "for=198.51.100.7, for=_mask")],
        &[("x-forwarded-for", "198.51.100.7, garbage")],
        &[("x-forwarded-for", "198.51.100.7, unknown")],
    ];
    for fields in cases {
        let s = resolve(PEER, fields, &TRUSTED);
        assert_eq!(s.ip, ip(PEER), "{fields:?}");
    }
}

/// A `Forwarded` field that cannot be parsed (an unbalanced quote, a
/// parameter given twice, a port outside quotes, an IPv6 node without
/// brackets) is not believed at all: no part of a malformed header is
/// trusted to mean what it seems to say. Nor is the peer's own address
/// kept, which a client could provoke by sending a malformed line ahead of
/// the proxy's: the request is refused.
#[test]
fn a_malformed_forwarded_field_is_refused() {
    for v in [
        "for=198.51.100.7;proto=https;host=\"shop.example",
        "for=198.51.100.7;for=198.51.100.8",
        "for=198.51.100.7:8080;proto=https",
        "for=2001:db8::17;proto=https",
        "for=\"198.51.100.7\\\";proto=https",
        "for=198.51.100.7;proto",
    ] {
        assert_eq!(
            refused(PEER, &[("forwarded", v)], &TRUSTED),
            ForwardingError::MalformedForwarded,
            "forwarded: {v:?}"
        );
    }
    let client_line_first = [("forwarded", "for=\""), ("forwarded", "for=198.51.100.7")];
    assert_eq!(
        refused(PEER, &client_line_first, &TRUSTED),
        ForwardingError::MalformedForwarded
    );
}

/// With a chain of proxies, which `X-Forwarded-Host` value goes with the
/// client is not stated; whatever the alignment, `req.host` is one of the
/// hosts the trusted hops reported, or the request's own.
#[test]
fn a_forwarded_host_behind_a_chain_is_one_that_was_reported() {
    let s = resolve(
        PEER,
        &[
            ("x-forwarded-for", "198.51.100.7, 10.0.0.9"),
            ("x-forwarded-host", "shop.example, inner.example"),
            ("x-forwarded-proto", "https, http"),
        ],
        &TRUSTED,
    );
    assert_eq!(s.ip, ip("198.51.100.7"));
    assert!(
        ["shop.example", "inner.example", AUTHORITY].contains(&s.host.as_str()),
        "{}",
        s.host
    );
    assert!(matches!(s.scheme, Scheme::Http | Scheme::Https));
}

/// A range whose address has bits set beyond its prefix (`10.0.0.1/8`) is
/// most likely a typing mistake; refusing it accepts fewer configurations
/// than reading it as `10.0.0.0/8`.
#[test]
fn a_range_with_bits_beyond_its_prefix_is_refused() {
    assert!(TrustedProxies::parse(["10.0.0.1/8"]).is_err());
    assert!("2001:db8::1/32".parse::<IpRange>().is_err());
    assert!(TrustedProxies::parse(["10.0.0.0/8"]).is_ok());
}

/// `req.ip` of an IPv4 client reached through a dual-stack socket is the
/// IPv4 address, not its IPv4-mapped IPv6 form ("the client's address",
/// R-12.7-T1-2; the text form of either is not fixed).
#[test]
fn an_ipv4_client_on_a_dual_stack_socket_is_ipv4() {
    let s = resolve("::ffff:198.51.100.7", &[], &[]);
    assert_eq!(s.ip, IpAddr::V4(Ipv4Addr::new(198, 51, 100, 7)));
    assert_eq!(s.ip.to_string(), "198.51.100.7");
}
