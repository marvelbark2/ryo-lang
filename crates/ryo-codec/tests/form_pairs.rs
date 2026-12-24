//! The pairs of a query string and a form.

#![forbid(unsafe_code)]

mod form_support;

use form_support::*;
use proptest::prelude::*;
use ryo_codec::form::{BadRequest, Given, MAX_PAIRS, Pairs};

fn texts<'p>(pairs: &'p Pairs<'_>) -> Vec<(&'p str, &'p str)> {
    pairs.iter().map(|(n, v)| (n, v.text().unwrap())).collect()
}

#[track_caller]
fn strict(raw: &str, expected: &[(&str, &str)]) {
    let pairs = Pairs::strict(raw.as_bytes()).unwrap();
    assert_eq!(texts(&pairs), expected, "{raw}");
    let lossy = Pairs::lossy(raw.as_bytes());
    assert_eq!(texts(&lossy), expected, "{raw}");
    assert_eq!(pairs.len(), expected.len());
    assert_eq!(pairs.is_empty(), expected.is_empty());
}

#[test]
fn pieces_are_parted_at_the_first_equals_sign() {
    strict("a=1&b=2", &[("a", "1"), ("b", "2")]);
    strict("a=1=2", &[("a", "1=2")]);
    strict("a==", &[("a", "=")]);
    strict("=1", &[("", "1")]);
    strict("=", &[("", "")]);
    strict("a%3Db=c%26d", &[("a=b", "c&d")]);
}

#[test]
fn a_piece_without_one_has_an_empty_value() {
    strict("a", &[("a", "")]);
    strict("a&b=", &[("a", ""), ("b", "")]);
}

#[test]
fn empty_pieces_are_skipped() {
    strict("", &[]);
    strict("&", &[]);
    strict("&&&a=1&&b=2&", &[("a", "1"), ("b", "2")]);
}

#[test]
fn a_plus_is_a_space_and_an_escape_is_decoded_in_both() {
    strict("a+b=c+d", &[("a b", "c d")]);
    strict("%61%2B=%2b+", &[("a+", "+ ")]);
    strict("caf%C3%A9=é", &[("café", "é")]);
}

#[test]
fn a_value_keeps_every_character() {
    strict(
        "a=%00&b=x%0D%0Ay&c=%09",
        &[("a", "\0"), ("b", "x\r\ny"), ("c", "\t")],
    );
}

#[test]
fn what_is_submitted_keeps_its_order() {
    strict("b=1&a=2&b=3", &[("b", "1"), ("a", "2"), ("b", "3")]);
}

#[test]
fn a_strict_reading_refuses_the_whole_text() {
    let malformed = [
        &b"a=%"[..],
        b"a=%4",
        b"%zz=1",
        b"a=1&nobody=%ff",
        b"%C3=%A9",
        b"a=\xff",
        b"\xff",
        b"a=1&\xC3",
        b"a=%C3\xA9",
    ];
    for raw in malformed {
        assert_eq!(
            Pairs::strict(raw).err(),
            Some(BadRequest::Malformed),
            "{raw:?}"
        );
    }
}

#[test]
fn a_lossy_reading_refuses_nothing() {
    let pairs = Pairs::lossy(b"a=100%&%zz=\xff&b=%ff+c");
    assert_eq!(
        texts(&pairs),
        [("a", "100%"), ("%zz", "\u{fffd}"), ("b", "\u{fffd} c")]
    );
}

#[test]
fn a_name_is_looked_up_from_both_ends() {
    let mut pairs = Pairs::strict(b"a=1&b=2&a=3&%61=4").unwrap();
    let text = |g: Option<&Given<'_>>| g.and_then(|g| g.text().map(str::to_owned));
    assert_eq!(text(pairs.first("a")).as_deref(), Some("1"));
    assert_eq!(text(pairs.last("a")).as_deref(), Some("4"));
    assert_eq!(
        pairs.all("a").filter_map(Given::text).collect::<Vec<_>>(),
        ["1", "3", "4"]
    );
    assert_eq!(text(pairs.last("c")), None);
    assert_eq!(pairs.all("c").count(), 0);
    pairs.push("a", Given::File(7)).unwrap();
    assert_eq!(pairs.last("a"), Some(&Given::File(7)));
    assert_eq!(pairs.last("a").unwrap().text(), None);
}

#[test]
fn there_are_at_most_ten_thousand() {
    let raw = |n: usize| "a=1&".repeat(n);
    assert_eq!(MAX_PAIRS, 10_000);
    assert_eq!(Pairs::strict(raw(10_000).as_bytes()).unwrap().len(), 10_000);
    let refused = Pairs::strict(raw(10_001).as_bytes()).err();
    assert_eq!(refused, Some(BadRequest::TooManyPairs));
    // To look into, all of them are kept.
    let many = raw(10_001);
    let lossy = Pairs::lossy(many.as_bytes());
    assert_eq!(lossy.len(), 10_001);
    // By hand too.
    let mut pairs = Pairs::new();
    for _ in 0..10_000 {
        pairs.push("a", "1").unwrap();
    }
    assert_eq!(pairs.push("a", "1"), Err(BadRequest::TooManyPairs));
    assert_eq!(pairs.len(), 10_000);
    // Nothing that fills a parameter takes more.
    let world = World::new(vec![decl("R", [req("a", T::Str)])], &[T::rec("R")], vec![]);
    let got = read_pairs(&world, world.root(0), BODY, &lossy);
    assert_eq!(got.refused.as_deref(), Some("TooManyPairs"));
    assert_eq!(
        read_pairs(&world, world.root(0), BODY, &pairs).good(),
        r#"{a: "1"}"#
    );
}

#[test]
fn what_was_submitted_does_not_reach_a_log() {
    let mut pairs = Pairs::strict(b"password=hunter2").unwrap();
    pairs.push("photo", Given::File(1)).unwrap();
    let shown = format!("{pairs:?}");
    assert!(shown.contains("password") && shown.contains("photo"));
    assert!(!shown.contains("hunter2"));
    // A text that was sent without a name stands where a name does, and so
    // does the end of one whose `&` was not escaped.
    for raw in ["hunter2", "hunter2=", "hunter2==", "password=me&hunter2"] {
        let pairs = Pairs::strict(raw.as_bytes()).unwrap();
        let shown = format!("{pairs:?}");
        assert!(shown.contains("7 bytes"), "{shown}");
        assert!(!shown.contains("hunter2"), "{shown}");
    }
}

#[test]
fn pairs_join_into_a_query_string() {
    let mut pairs = Pairs::new();
    assert_eq!(pairs.to_query(), "");
    pairs.push("a b", "c&d=é").unwrap();
    pairs.push("file", Given::File(0)).unwrap();
    pairs.push("", "").unwrap();
    pairs.push("tags", "x+y").unwrap();
    assert_eq!(pairs.to_query(), "a%20b=c%26d%3D%C3%A9&=&tags=x%2By");
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 2048,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn a_query_string_gives_its_pairs_again(
        list in proptest::collection::vec((any::<String>(), any::<String>()), 0..12)
    ) {
        let mut pairs = Pairs::new();
        for (name, value) in &list {
            pairs.push(&**name, &**value).unwrap();
        }
        let raw = pairs.to_query();
        prop_assert_eq!(&Pairs::strict(raw.as_bytes()).unwrap(), &pairs);
        prop_assert_eq!(&Pairs::lossy(raw.as_bytes()), &pairs);
    }

    #[test]
    fn arbitrary_bytes_are_cut_as_the_rule_says(
        raw in proptest::collection::vec(
            prop_oneof![Just(b'&'), Just(b'='), Just(b'a'), Just(b'%'), Just(b'2'), any::<u8>()],
            0..60,
        )
    ) {
        // Cut with the library's own functions.
        let decode = |b: &[u8]| {
            use ryo_codec::text::percent::{Plus, decode_lossy};
            decode_lossy(b, Plus::Space).into_owned()
        };
        let expected: Vec<(String, String)> = raw
            .split(|b| *b == b'&')
            .filter(|piece| !piece.is_empty())
            .map(|piece| {
                let mut parts = piece.splitn(2, |b| *b == b'=');
                let name = parts.next().unwrap_or_default();
                (decode(name), decode(parts.next().unwrap_or_default()))
            })
            .collect();
        let lossy = Pairs::lossy(&raw);
        let given: Vec<(String, String)> = lossy
            .iter()
            .map(|(n, v)| (n.to_owned(), v.text().unwrap().to_owned()))
            .collect();
        prop_assert_eq!(&given, &expected);
        if let Ok(strict) = Pairs::strict(&raw) {
            prop_assert_eq!(strict, lossy);
        }
    }
}
