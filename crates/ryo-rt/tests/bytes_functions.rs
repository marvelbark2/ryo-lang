//! `bytes`: length, `+`, indexing and ranges (§7.6(4) and (6)), and the
//! conversions of the first rows of §26.6 (T-RT-05).

#![forbid(unsafe_code)]

use std::borrow::Cow;

use proptest::prelude::*;
use proptest::test_runner::Config;
use ryo_rt::abi::{Fault, FaultKind};
use ryo_rt::bytes::{self, BytesFault, DecodeError};

const ABC: &[u8] = b"abc";

fn is_index_fault(r: Result<&[u8], BytesFault>) -> bool {
    r.is_err_and(|f| f.kind() == FaultKind::Index)
}

#[test]
fn len_and_plus_26_6() {
    assert_eq!(bytes::len(b""), 0);
    assert_eq!(bytes::len("é".as_bytes()), 2);
    assert_eq!(bytes::concat(b"ab", b"\xFF").unwrap(), &b"ab\xFF"[..]);
    assert!(matches!(bytes::concat(b"", ABC), Ok(Cow::Borrowed(ABC))));
    assert!(matches!(bytes::concat(ABC, b""), Ok(Cow::Borrowed(ABC))));
}

#[test]
fn an_index_gives_an_int_from_0_to_255_7_6_6() {
    let b = [0, 127, 128, 255];
    assert_eq!(
        [0, 1, 2, 3].map(|i| bytes::get(&b, i).unwrap()),
        [0, 127, 128, 255]
    );
}

#[test]
fn an_index_outside_is_the_fault_index_7_6_4() {
    for i in [3, 4, -1, -3, i64::MAX, i64::MIN] {
        let f = bytes::get(ABC, i).unwrap_err();
        assert_eq!(f, BytesFault::Index { index: i, len: 3 });
        assert_eq!(f.kind(), FaultKind::Index);
    }
    assert!(bytes::get(b"", 0).is_err());
}

#[test]
fn a_range_includes_its_last_index_7_6_4() {
    assert_eq!(bytes::range(ABC, 0, 2), Ok(ABC));
    assert_eq!(bytes::range(ABC, 1, 1), Ok(&b"b"[..]));
    assert_eq!(bytes::range(ABC, 1, 2), Ok(&b"bc"[..]));
    // The bounds rule with e = b + 1: a may equal e, and both the length.
    assert_eq!(bytes::range(ABC, 0, -1), Ok(&b""[..]));
    assert_eq!(bytes::range(ABC, 3, 2), Ok(&b""[..]));
    assert_eq!(bytes::range(b"", 0, -1), Ok(&b""[..]));
}

#[test]
fn a_range_before_leaves_its_last_index_out_7_6_4() {
    assert_eq!(bytes::range_before(ABC, 0, 3), Ok(ABC));
    assert_eq!(bytes::range_before(ABC, 1, 2), Ok(&b"b"[..]));
    assert_eq!(bytes::range_before(ABC, 0, 0), Ok(&b""[..]));
    assert_eq!(bytes::range_before(ABC, 3, 3), Ok(&b""[..]));
    assert_eq!(bytes::range_before(b"", 0, 0), Ok(&b""[..]));
}

#[test]
fn a_range_outside_is_the_fault_index_7_6_4() {
    // Nothing is clamped, and nothing counts from the end.
    for (from, to) in [
        (0, 3),
        (3, 3),
        (4, 3),
        (2, 0),
        (-1, 1),
        (0, -2),
        (-1, -1),
        (0, i64::MAX),
        (i64::MIN, i64::MIN),
    ] {
        assert!(is_index_fault(bytes::range(ABC, from, to)), "{from}..{to}");
    }
    for (from, to) in [
        (0, 4),
        (4, 4),
        (2, 1),
        (-1, 1),
        (0, -1),
        (0, i64::MAX),
        (i64::MIN, 0),
    ] {
        assert!(
            is_index_fault(bytes::range_before(ABC, from, to)),
            "{from}..<{to}"
        );
    }
}

#[test]
fn a_fault_says_what_was_asked_9_3() {
    let f = Fault::from(bytes::get(ABC, 7).unwrap_err());
    assert_eq!(f.kind.name(), "index");
    assert_eq!(f.message, "index 7 is out of range for 3 bytes");
    let f = bytes::range(ABC, 1, 9).unwrap_err();
    assert_eq!(
        f.to_string(),
        "index: the range from 1 to 9 is out of range for 3 bytes"
    );
    assert_eq!(BytesFault::TooLong.kind(), FaultKind::Overflow);
}

#[test]
#[cfg_attr(miri, ignore = "takes gigabytes there")]
fn a_result_past_the_limit_is_refused_1_4() {
    // Each result would be one byte too long. Memory that is zero from the
    // start costs little until it is read, and a refusal reads none.
    let half = vec![0; 1 << 30];
    let fault = Some(BytesFault::TooLong);
    assert_eq!(bytes::concat(&half, &half).err(), fault);
    assert_eq!(bytes::hex(&half).err(), fault);
    let most = vec![0; (1 << 29) * 3 - 2];
    assert_eq!(bytes::base64(&most, false).err(), fault);
    assert_eq!(bytes::base64(&most, true).err(), fault);
}

#[test]
fn text_reads_utf8_only_26_6() {
    assert_eq!(bytes::text("aé€😀".as_bytes()), Ok("aé€😀"));
    assert_eq!(bytes::text(b""), Ok(""));
    // A zero byte and a byte order mark are characters like others.
    assert_eq!(bytes::text(b"\xEF\xBB\xBFa\0"), Ok("\u{FEFF}a\0"));
    for (b, at) in [
        (&b"\xFF"[..], 0),
        (b"ab\x80", 2),
        // An overlong form, a surrogate, a value past the last one.
        (b"\xC0\x80", 0),
        (b"a\xED\xA0\x80", 1),
        (b"\xF4\x90\x80\x80", 0),
        // A character cut short.
        (b"a\xE2\x82", 1),
    ] {
        assert_eq!(bytes::text(b), Err(DecodeError::Utf8 { at }), "{b:?}");
    }
}

#[test]
fn hex_26_6() {
    assert_eq!(bytes::hex(&[0, 0x0F, 0xA5, 0xFF]).unwrap(), "000fa5ff");
    assert_eq!(bytes::hex(b"").unwrap(), "");
    assert_eq!(bytes::from_hex("000fa5ff").unwrap(), [0, 0x0F, 0xA5, 0xFF]);
    assert_eq!(bytes::from_hex("A5fF").unwrap(), [0xA5, 0xFF]);
    assert_eq!(bytes::from_hex("").unwrap(), [0; 0]);
}

#[test]
fn from_hex_refuses_anything_else_26_6() {
    let digit = |at| Err(DecodeError::HexDigit { at });
    assert_eq!(bytes::from_hex("abc"), Err(DecodeError::HexLength));
    assert_eq!(bytes::from_hex("0"), Err(DecodeError::HexLength));
    assert_eq!(bytes::from_hex("0g"), digit(1));
    assert_eq!(bytes::from_hex("0x00"), digit(1));
    assert_eq!(bytes::from_hex(" 00"), digit(0));
    assert_eq!(bytes::from_hex("00 "), digit(2));
    assert_eq!(bytes::from_hex("00é"), digit(2));
    assert_eq!(bytes::from_hex("００"), digit(0));
}

/// The test vectors of RFC 4648 §10.
const VECTORS: [(&str, &str); 7] = [
    ("", ""),
    ("f", "Zg=="),
    ("fo", "Zm8="),
    ("foo", "Zm9v"),
    ("foob", "Zm9vYg=="),
    ("fooba", "Zm9vYmE="),
    ("foobar", "Zm9vYmFy"),
];

#[test]
fn base64_26_6() {
    for (b, s) in VECTORS {
        assert_eq!(bytes::base64(b.as_bytes(), false).unwrap(), s);
        assert_eq!(bytes::base64(b.as_bytes(), true).unwrap(), s);
        assert_eq!(bytes::from_base64(s).unwrap(), b.as_bytes());
    }
    // Only the last two letters of the alphabet differ.
    assert_eq!(
        bytes::base64(b"\xFB\xEF\xFE\xFF", false).unwrap(),
        "++/+/w=="
    );
    assert_eq!(
        bytes::base64(b"\xFB\xEF\xFE\xFF", true).unwrap(),
        "--_-_w=="
    );
    assert_eq!(bytes::from_base64("++/+/w==").unwrap(), b"\xFB\xEF\xFE\xFF");
}

#[test]
fn from_base64_reads_the_standard_form_only_26_6() {
    let at = |at| Err(DecodeError::Base64 { at });
    // Without padding, or with some of it.
    for s in ["Zg", "Zg=", "Zm8", "Zm9vYg"] {
        assert_eq!(bytes::from_base64(s), Err(DecodeError::Base64Length), "{s}");
    }
    // The other alphabet, white space, a line break, another character.
    assert_eq!(bytes::from_base64("--_-_w=="), at(0));
    assert_eq!(bytes::from_base64("Zm9v YmFy"), at(4));
    assert_eq!(bytes::from_base64("Zm9v\nYmFy"), at(4));
    assert_eq!(bytes::from_base64("Zmé="), at(2));
    // The first of them, also where the last is wrong, and counted in
    // characters.
    assert_eq!(bytes::from_base64("-m9v*"), at(0));
    assert_eq!(bytes::from_base64("Zm9é"), at(3));
    assert_eq!(bytes::from_base64("éééé*"), at(0));
    assert_eq!(bytes::from_base64("Zm9vZ é"), at(5));
    // Bits that belong to no byte: `Zg==` is the one text of `f`.
    assert_eq!(bytes::from_base64("Zh=="), at(1));
    for s in ["Z", "=", "====", "Zg==Zg==", "Zg===", "Z===", "Zm9v="] {
        assert!(bytes::from_base64(s).is_err(), "{s}");
    }
}

#[test]
fn an_error_can_be_shown_26_6() {
    for e in [
        DecodeError::Utf8 { at: 3 },
        DecodeError::HexDigit { at: 3 },
        DecodeError::Base64 { at: 3 },
    ] {
        assert!(e.to_string().ends_with(" 3"), "{e}");
    }
    assert!(!DecodeError::HexLength.to_string().is_empty());
    assert!(!DecodeError::Base64Length.to_string().is_empty());
}

proptest! {
    #![proptest_config(Config {
        cases: if cfg!(miri) { 4 } else { Config::default().cases * 4 },
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn ranges_follow_the_bounds_rule_7_6_4(
        b in prop::collection::vec(any::<u8>(), 0..8), from in -3i64..12, to in -3i64..12,
    ) {
        let len = b.len() as i64;
        for (end, got) in [
            (to + 1, bytes::range(&b, from, to)),
            (to, bytes::range_before(&b, from, to)),
        ] {
            if 0 <= from && from <= end && end <= len {
                let expected: Vec<u8> = (from..end).map(|i| b[i as usize]).collect();
                prop_assert_eq!(got.unwrap(), expected);
            } else {
                prop_assert!(is_index_fault(got));
            }
        }
        prop_assert_eq!(bytes::get(&b, from).is_ok(), 0 <= from && from < len);
    }

    #[test]
    fn encodings_read_back_26_6(b in prop::collection::vec(any::<u8>(), 0..70)) {
        let hex: String = b.iter().map(|b| format!("{b:02x}")).collect();
        prop_assert_eq!(bytes::hex(&b).unwrap(), &*hex);
        prop_assert_eq!(bytes::from_hex(&hex).unwrap(), &*b);
        prop_assert_eq!(bytes::from_hex(&hex.to_uppercase()).unwrap(), &*b);
        let s = bytes::base64(&b, false).unwrap();
        prop_assert_eq!(s.len(), b.len().div_ceil(3) * 4);
        let url = s.replace('+', "-").replace('/', "_");
        prop_assert_eq!(bytes::base64(&b, true).unwrap(), url);
        prop_assert_eq!(bytes::from_base64(&s).unwrap(), b);
    }

    #[test]
    fn from_base64_accepts_one_text_for_each_value_26_6(s in "[ABg/=]{0,9}") {
        if let Ok(b) = bytes::from_base64(&s) {
            prop_assert_eq!(bytes::base64(&b, false).unwrap(), s);
        }
    }
}
