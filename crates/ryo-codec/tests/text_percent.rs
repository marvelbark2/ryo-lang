//! Percent coding, and the segments of a path (§12.2(4)).

#![forbid(unsafe_code)]

use std::borrow::Cow;

use proptest::prelude::*;
use ryo_codec::text::percent::{Malformed, Plus, decode, decode_lossy, encode, encode_to};
use ryo_codec::text::segment::{self, SegmentError};

fn query(raw: &str) -> Result<Cow<'_, str>, Malformed> {
    decode(raw, Plus::Space)
}

#[test]
fn an_escape_has_two_digits_of_either_case() {
    assert_eq!(query("%41%4a%4A%7e").unwrap(), "AJJ~");
    assert_eq!(query("caf%C3%a9").unwrap(), "café");
    assert_eq!(query("%00").unwrap(), "\0");
    assert_eq!(query("%2525").unwrap(), "%25", "decoded once only");
}

#[test]
fn an_escape_without_two_digits_is_refused() {
    for raw in [
        "%", "%4", "a%", "%zz", "%4g", "%g4", "%%41", "% 41", "%+1", "%-1", "%4%31",
    ] {
        assert!(query(raw).is_err(), "{raw}");
        assert!(decode(raw, Plus::Itself).is_err(), "{raw}");
    }
}

#[test]
fn bytes_that_are_not_utf_8_are_refused() {
    for raw in [
        "%ff",
        "%C3",
        "%C3%28",
        "%ED%A0%80",
        "%C0%80",
        "é%C3",
        "%F4%90%80%80",
    ] {
        assert!(query(raw).is_err(), "{raw}");
    }
    // One character may be written half with escapes only if the other half
    // is too: the raw text is UTF-8 by itself.
    assert_eq!(query("é%C3%A9").unwrap(), "éé");
}

#[test]
fn a_plus_is_a_space_only_where_it_is_said() {
    assert_eq!(query("a+b%2Bc").unwrap(), "a b+c");
    assert_eq!(decode("a+b%2Bc", Plus::Itself).unwrap(), "a+b+c");
    assert_eq!(decode_lossy(b"a+b", Plus::Space), "a b");
    assert_eq!(decode_lossy(b"a+b", Plus::Itself), "a+b");
}

#[test]
fn text_that_does_not_change_is_borrowed() {
    assert!(matches!(query("plain é"), Ok(Cow::Borrowed("plain é"))));
    assert!(matches!(
        decode("a+b", Plus::Itself),
        Ok(Cow::Borrowed("a+b"))
    ));
    assert!(matches!(
        decode_lossy("plain é".as_bytes(), Plus::Space),
        Cow::Borrowed("plain é")
    ));
    // A malformed escape stays, and is no change either.
    for raw in ["100%", "%zz", "%4", "%%", "5% of 9"] {
        for plus in [Plus::Space, Plus::Itself] {
            let text = decode_lossy(raw.as_bytes(), plus);
            assert!(matches!(text, Cow::Borrowed(t) if t == raw), "{raw}");
        }
    }
    assert_eq!(decode_lossy(b"%zz%41%+", Plus::Itself), "%zzA%+");
    assert_eq!(decode_lossy(b"%zz%4+%", Plus::Space), "%zz%4 %");
    assert!(matches!(encode("aZ09-._~"), Cow::Borrowed("aZ09-._~")));
    assert!(matches!(encode(""), Cow::Borrowed("")));
}

#[test]
fn a_lossy_reading_keeps_what_is_malformed() {
    let lossy = |raw: &'static str| decode_lossy(raw.as_bytes(), Plus::Space);
    assert_eq!(lossy("100%"), "100%");
    assert_eq!(lossy("%zz+%4"), "%zz %4");
    assert_eq!(lossy("%%41"), "%A");
    assert_eq!(lossy("a%ffb"), "a\u{fffd}b");
    assert_eq!(decode_lossy(b"a\xffb", Plus::Space), "a\u{fffd}b");
}

#[test]
fn everything_but_the_unreserved_is_escaped_in_upper_case() {
    assert_eq!(encode("a b"), "a%20b");
    assert_eq!(encode("é/\\?&=+%#"), "%C3%A9%2F%5C%3F%26%3D%2B%25%23");
    assert_eq!(
        encode("!*'();:@,$[]"),
        "%21%2A%27%28%29%3B%3A%40%2C%24%5B%5D"
    );
    assert_eq!(encode("\0\n\u{7f}😀"), "%00%0A%7F%F0%9F%98%80");
    for b in 0..=127u8 {
        let text = char::from(b).to_string();
        let same = b.is_ascii_alphanumeric() || b"-._~".contains(&b);
        assert_eq!(encode(&text) == text, same, "{text:?}");
    }
}

#[test]
fn a_segment_is_decoded_12_2_4() {
    assert_eq!(segment::decode("caf%C3%A9").unwrap(), "café");
    assert_eq!(segment::decode("a+b").unwrap(), "a+b", "no form");
    assert!(matches!(
        segment::decode("plain"),
        Ok(Cow::Borrowed("plain"))
    ));
}

#[test]
fn what_is_not_text_is_a_bad_request_12_2_4() {
    for raw in ["%ff", "%C3", "%", "%4", "%zz"] {
        assert_eq!(segment::decode(raw), Err(SegmentError::BadRequest), "{raw}");
    }
}

#[test]
fn control_characters_are_a_bad_request_12_2_4() {
    for b in 0..=0x1fu8 {
        let raw = format!("a%{b:02X}b");
        let expected = match b {
            b'\t' => Ok(Cow::Borrowed("a\tb")),
            b'\n' => Ok(Cow::Borrowed("a\nb")),
            _ => Err(SegmentError::BadRequest),
        };
        assert_eq!(segment::decode(&raw), expected, "{raw}");
        // Raw, as a server may let it through.
        let raw = format!("a{}b", char::from(b));
        assert_eq!(segment::decode(&raw), expected, "{raw:?}");
    }
    assert_eq!(segment::decode("%7F"), Err(SegmentError::BadRequest));
    assert_eq!(segment::decode("a%0D%0Ab").unwrap(), "a\r\nb");
    assert_eq!(segment::decode("a%0D"), Err(SegmentError::BadRequest));
    assert_eq!(segment::decode("a%0D%0D%0A"), Err(SegmentError::BadRequest));
    // Those from U+0080 on are not among them.
    assert_eq!(segment::decode("%C2%80").unwrap(), "\u{80}");
}

#[test]
fn a_separator_is_not_found_however_it_is_written_12_2_4() {
    for raw in ["a%2Fb", "a%2fb", "%5C", "%5c", "a/b", "a\\b", "%2F"] {
        assert_eq!(segment::decode(raw), Err(SegmentError::NotFound), "{raw}");
    }
    assert_eq!(
        segment::decode("%252F").unwrap(),
        "%2F",
        "decoded once only"
    );
}

#[test]
fn what_is_not_well_formed_comes_first_12_2_4() {
    for raw in ["%2F%ff", "%2F%", "%2F%00", "%7F%5C"] {
        assert_eq!(segment::decode(raw), Err(SegmentError::BadRequest), "{raw}");
    }
}

#[test]
fn segments_with_a_meaning_are_given_as_they_are_12_2_5() {
    for (raw, text) in [
        ("", ""),
        (".", "."),
        ("..", ".."),
        ("%2e", "."),
        ("%2E.", ".."),
    ] {
        assert_eq!(segment::decode(raw).unwrap(), text, "{raw}");
    }
}

/// Decodes byte by byte, as the rule reads.
fn naive(raw: &[u8], plus: bool) -> (Vec<u8>, bool) {
    let digit = |b: Option<&u8>| match b {
        Some(b @ b'0'..=b'9') => Some(b - b'0'),
        Some(b @ b'a'..=b'f') => Some(b - b'a' + 10),
        Some(b @ b'A'..=b'F') => Some(b - b'A' + 10),
        _ => None,
    };
    let (mut out, mut whole, mut i) = (Vec::new(), true, 0);
    while i < raw.len() {
        if raw[i] == b'%' {
            if let (Some(a), Some(b)) = (digit(raw.get(i + 1)), digit(raw.get(i + 2))) {
                out.push(a * 16 + b);
                i += 3;
                continue;
            }
            whole = false;
        }
        out.push(if plus && raw[i] == b'+' { b' ' } else { raw[i] });
        i += 1;
    }
    (out, whole)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 2048,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn what_is_encoded_comes_back(text in any::<String>()) {
        let raw = encode(&text);
        prop_assert!(raw.bytes().all(|b| b.is_ascii_graphic()));
        for plus in [Plus::Space, Plus::Itself] {
            prop_assert_eq!(&decode(&raw, plus).unwrap(), &text);
            prop_assert_eq!(&decode_lossy(raw.as_bytes(), plus), &text);
        }
        let mut out = String::from("x");
        encode_to(&text, &mut out);
        prop_assert_eq!(&out[1..], &raw);
    }

    #[test]
    fn decoding_is_what_the_rule_says(
        raw in proptest::collection::vec(
            prop_oneof![Just(b'%'), Just(b'+'), Just(b'4'), Just(b'c'), Just(b'C'), any::<u8>()],
            0..40,
        ),
        plus in any::<bool>(),
    ) {
        let (bytes, whole) = naive(&raw, plus);
        let plus = if plus { Plus::Space } else { Plus::Itself };
        prop_assert_eq!(decode_lossy(&raw, plus), String::from_utf8_lossy(&bytes));
        if let Ok(raw) = std::str::from_utf8(&raw) {
            let expected = String::from_utf8(bytes).ok().filter(|_| whole);
            prop_assert_eq!(decode(raw, plus).ok().map(Cow::into_owned), expected);
        }
    }

    #[test]
    fn a_decoded_segment_has_no_separator(raw in "(%[0-9a-f]{2}|[a-z/\\\\.%]){0,12}") {
        if let Ok(text) = segment::decode(&raw) {
            let separated = text.contains(['/', '\\', '\0', '\u{7f}']);
            prop_assert!(!separated);
        }
    }
}
