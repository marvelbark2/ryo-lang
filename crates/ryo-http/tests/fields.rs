//! Invariants of header names, header values, statuses and header lists.

use bytes::Bytes;
use ryo_http::api::{HeaderError, HeaderList, HeaderName, HeaderValue, Status};

#[test]
fn names_are_lower_case_tokens() {
    assert_eq!(
        HeaderName::new("X-Custom-Thing").unwrap().as_str(),
        "x-custom-thing"
    );
    assert_eq!(
        HeaderName::from_static("cache-control").as_str(),
        "cache-control"
    );
    for bad in ["", "a b", "a:b", "é", "a\r", "(x)", "a/b", "{"] {
        assert_eq!(HeaderName::new(bad), Err(HeaderError::Name), "{bad:?}");
    }
    // Every tchar of RFC 9110 is accepted.
    assert!(HeaderName::new("!#$%&'*+-.^_`|~09azAZ").is_ok());
}

#[test]
#[should_panic(expected = "lower-case token")]
fn a_static_name_must_be_lower_case() {
    let _ = HeaderName::from_static("Content-Type");
}

#[test]
fn values_carry_no_control_octet() {
    for b in (0u8..0x20).filter(|&b| b != b'\t').chain([0x7f]) {
        let v = [b'a', b, b'b'];
        assert_eq!(
            HeaderValue::new(Bytes::copy_from_slice(&v)),
            Err(HeaderError::ValueOctet(b))
        );
    }
    // Tab inside, visible ASCII and obs-text are wire-safe.
    assert!(HeaderValue::new(&b"a\tb c~"[..]).is_ok());
    assert!(HeaderValue::new(Bytes::from_static(&[b'a', 0x80, 0xff])).is_ok());
    assert!(HeaderValue::new("").is_ok());
}

#[test]
fn values_have_no_surrounding_white_space() {
    for bad in [" a", "a ", "\ta", "a\t", " "] {
        assert_eq!(
            HeaderValue::new(bad),
            Err(HeaderError::ValueWhitespace),
            "{bad:?}"
        );
    }
}

#[test]
fn a_value_keeps_its_allocation() {
    let b = Bytes::from(String::from("01jf3m9k2e"));
    let p = b.as_ptr();
    let v = HeaderValue::new(b).unwrap();
    assert_eq!(v.as_bytes().as_ptr(), p);
    assert_eq!(v.to_bytes().as_ptr(), p);
}

#[test]
fn statuses_lie_between_100_and_599() {
    assert_eq!(Status::new(99), None);
    assert_eq!(Status::new(600), None);
    assert_eq!(Status::new(100).map(Status::code), Some(100));
    assert_eq!(Status::new(599).map(Status::code), Some(599));
    assert!(Status::NO_CONTENT.forbids_body());
    assert!(Status::NOT_MODIFIED.forbids_body());
    assert!(Status::SWITCHING_PROTOCOLS.forbids_body());
    assert!(!Status::OK.forbids_body());
    assert_eq!(Status::OK.to_string(), "200");
}

#[test]
fn the_transport_owns_the_framing_headers() {
    let mut list = HeaderList::new();
    for name in [
        "content-length",
        "Transfer-Encoding",
        "connection",
        "keep-alive",
        "proxy-connection",
        "upgrade",
        "te",
        "trailer",
    ] {
        let n = HeaderName::new(name).unwrap();
        assert!(n.is_transport_owned());
        assert_eq!(
            list.append(n.clone(), HeaderValue::from_static("x")),
            Err(HeaderError::TransportOwned)
        );
        assert_eq!(
            list.set(n, HeaderValue::from_static("x")),
            Err(HeaderError::TransportOwned)
        );
    }
    assert!(list.is_empty());
    // set-cookie is the web runtime's to write.
    assert!(
        list.append(
            HeaderName::from_static("set-cookie"),
            HeaderValue::from_static("a=1")
        )
        .is_ok()
    );
}

#[test]
fn set_replaces_every_field_of_the_name_in_place() {
    let mut list = HeaderList::new();
    let a = HeaderName::from_static("a");
    let b = HeaderName::from_static("b");
    list.append(a.clone(), HeaderValue::from_static("1"))
        .unwrap();
    list.append(b.clone(), HeaderValue::from_static("2"))
        .unwrap();
    list.append(a.clone(), HeaderValue::from_static("3"))
        .unwrap();
    list.set(a.clone(), HeaderValue::from_static("4")).unwrap();
    let fields: Vec<_> = list
        .iter()
        .map(|(n, v)| (n.as_str(), v.as_bytes()))
        .collect();
    assert_eq!(fields, [("a", &b"4"[..]), ("b", &b"2"[..])]);
    list.set(HeaderName::from_static("c"), HeaderValue::from_static("5"))
        .unwrap();
    assert_eq!(list.get("c").map(HeaderValue::as_bytes), Some(&b"5"[..]));
    assert_eq!(list.remove(&b), 1);
    assert_eq!(list.get_all("a").count(), 1);
}

#[test]
fn eight_fields_stay_inline() {
    let mut list = HeaderList::new();
    for i in 0..8 {
        list.append(
            HeaderName::new(&format!("h{i}")).unwrap(),
            HeaderValue::from_static("v"),
        )
        .unwrap();
    }
    assert!(!list.spilled());
    list.append(HeaderName::from_static("h8"), HeaderValue::from_static("v"))
        .unwrap();
    assert!(list.spilled());
    assert_eq!(list.len(), 9);
}
