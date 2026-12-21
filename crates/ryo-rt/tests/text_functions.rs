//! The functions of §26.4 that take no pattern, `+` (§6.7(3)) and the
//! limit on results (§1.4), row by row (T-RT-05).
//!
//! The property tests compare each function with a reference written on a
//! `Vec<char>`, where a position is an index: the reference shares no
//! offset arithmetic with the code under test. The cases of the case
//! mapping that go beyond one character for one are from Unicode's
//! `SpecialCasing.txt`.

#![forbid(unsafe_code)]

use std::borrow::Cow;

use proptest::prelude::*;
use proptest::test_runner::Config;
use ryo_rt::abi::{Fault, FaultKind};
use ryo_rt::layout::MAX_LEN;
use ryo_rt::text::{self, TextFault};

const LIMIT: i64 = MAX_LEN as i64;

/// The parts of `s.split(sep)`.
fn split(s: &str, sep: &str) -> Vec<String> {
    let parts = text::split(s, sep).unwrap();
    parts.map(str::to_owned).collect()
}

fn lines(s: &str) -> Vec<&str> {
    text::lines(s).collect()
}

/// A text of one, two, three and four byte characters.
const MIXED: &str = "aé€😀z";

// ── Length ──────────────────────────────────────────────────────────────

#[test]
fn len_counts_scalar_values_6_7_1() {
    assert_eq!(text::len(""), 0);
    assert_eq!(text::len("abc"), 3);
    assert_eq!(text::len(MIXED), 5);
    // Not grapheme clusters: a letter and a combining accent are two.
    assert_eq!(text::len("e\u{301}"), 2);
    // Not UTF-16 units: a surrogate pair there is one here.
    assert_eq!(text::len("😀"), 1);
    assert_eq!(text::len("a\0b"), 3);
}

#[test]
fn is_empty_26_4() {
    assert!(text::is_empty(""));
    assert!(!text::is_empty(" "));
    assert!(!text::is_empty("\0"));
}

// ── White space ─────────────────────────────────────────────────────────

/// The characters with the property White_Space (Unicode, PropList.txt).
const WHITE: &str = "\u{9}\u{A}\u{B}\u{C}\u{D} \u{85}\u{A0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}";

#[test]
fn trim_takes_unicode_white_space_26_4() {
    for w in WHITE.chars() {
        let s = format!("{w}a{w}b{w}");
        assert_eq!(text::trim(&s), format!("a{w}b"), "{w:?}");
        assert_eq!(text::trim_start(&s), format!("a{w}b{w}"), "{w:?}");
        assert_eq!(text::trim_end(&s), format!("{w}a{w}b"), "{w:?}");
    }
    assert_eq!(text::trim(WHITE), "");
    assert_eq!(text::trim_start(WHITE), "");
    assert_eq!(text::trim_end(WHITE), "");
    assert_eq!(text::trim(""), "");
}

#[test]
fn trim_leaves_what_only_looks_like_space_26_4() {
    // Zero width space, joiners, the byte order mark, a control character
    // and the Mongolian vowel separator are not White_Space.
    for c in [
        '\u{200B}', '\u{200C}', '\u{200D}', '\u{FEFF}', '\0', '\u{180E}',
    ] {
        let s = format!("{c}a{c}");
        assert_eq!(text::trim(&s), s, "{c:?}");
    }
}

// ── Case ────────────────────────────────────────────────────────────────

#[test]
fn lower_and_upper_map_every_script_26_4() {
    for (upper, lower) in [
        ("ABC XYZ", "abc xyz"),
        ("ÀÉÎÕÜ", "àéîõü"),
        ("ΑΒΓΔ", "αβγδ"),
        ("ДЖЗ", "джз"),
        ("ԱԲԳ", "աբգ"),
        ("\u{10400}", "\u{10428}"),
    ] {
        assert_eq!(text::lower(upper).unwrap(), lower);
        assert_eq!(text::upper(lower).unwrap(), upper);
        assert_eq!(text::lower(lower).unwrap(), lower);
        assert_eq!(text::upper(upper).unwrap(), upper);
    }
    assert_eq!(text::lower("漢字 123 !?").unwrap(), "漢字 123 !?");
}

#[test]
fn case_mapping_can_change_the_length_26_4() {
    for (from, upper) in [
        ("ß", "SS"),
        ("straße", "STRASSE"),
        ("ﬁ", "FI"),
        ("ﬃ", "FFI"),
        ("ŉ", "\u{2BC}N"),
        ("ΐ", "\u{399}\u{308}\u{301}"),
        ("և", "ԵՒ"),
    ] {
        assert_eq!(text::upper(from).unwrap(), upper);
    }
    let dotted = text::lower("İ").unwrap();
    assert_eq!(dotted, "i\u{307}");
    assert_eq!(text::len(&dotted), 2);
    assert_eq!(text::lower("ẞ").unwrap(), "ß");
}

#[test]
fn lower_knows_the_final_sigma_26_4() {
    for (s, lower) in [
        ("ΟΔΥΣΣΕΥΣ", "οδυσσευς"),
        ("ΣΑΣ ΣΑΣ", "σας σας"),
        // Alone it ends no word.
        ("Σ", "σ"),
        ("ΑΣ.", "ας."),
        // An accent or an apostrophe between letters does not end a word.
        ("ΑΣ\u{301}", "ας\u{301}"),
        ("ΑΣ'Α", "ασ'α"),
        ("ΑΣ1", "ας1"),
    ] {
        assert_eq!(text::lower(s).unwrap(), lower, "{s}");
    }
    assert_eq!(text::upper("ὀδυσσεύς").unwrap(), "ὈΔΥΣΣΕΎΣ");
}

#[test]
fn case_mapping_has_no_locale_26_4() {
    // Turkish would give a dotless and a dotted letter; Lithuanian keeps
    // the dot under an accent.
    assert_eq!(text::lower("I").unwrap(), "i");
    assert_eq!(text::upper("i").unwrap(), "I");
    assert_eq!(text::upper("ı").unwrap(), "I");
    assert_eq!(text::lower("Ì").unwrap(), "ì");
}

#[test]
fn a_text_that_does_not_change_is_not_copied_26_4() {
    for s in ["", "abc 1", "é", "漢字"] {
        assert!(matches!(text::lower(s), Ok(Cow::Borrowed(t)) if t == s));
        assert!(matches!(text::replace(s, "x", "y"), Ok(Cow::Borrowed(t)) if t == s));
        assert!(matches!(text::repeat(s, 1), Ok(Cow::Borrowed(t)) if t == s));
        assert!(matches!(text::pad_end(s, 0, "x"), Ok(Cow::Borrowed(t)) if t == s));
        assert!(matches!(text::concat(s, ""), Ok(Cow::Borrowed(t)) if t == s));
        assert!(matches!(text::concat("", s), Ok(Cow::Borrowed(t)) if t == s));
    }
    assert!(matches!(text::upper("ABC É"), Ok(Cow::Borrowed(_))));
    assert!(matches!(text::slug("a-slug-9"), Cow::Borrowed(_)));
}

#[test]
#[cfg_attr(miri, ignore = "builds large tables, slowly")]
fn the_unicode_versions_are_recorded_26_4() {
    assert_eq!(text::CASE_MAPPING_UNICODE, char::UNICODE_VERSION);
    assert_eq!(text::WHITE_SPACE_UNICODE, char::UNICODE_VERSION);
    // The pattern tables' version is not exported by their crate, but the
    // `Age` property lists the versions they know: the recorded one, and
    // not the next.
    let (major, minor, _) = text::PATTERN_UNICODE;
    let knows = |major, minor| regex_syntax::parse(&format!(r"\p{{age={major}.{minor}}}")).is_ok();
    assert!(knows(major, minor));
    assert!(!knows(major, minor + 1) && !knows(major + 1, 0));
}

// ── Search ──────────────────────────────────────────────────────────────

#[test]
fn contains_starts_with_ends_with_26_4() {
    assert!(text::contains(MIXED, "é€"));
    assert!(!text::contains(MIXED, "€é"));
    assert!(text::starts_with(MIXED, "aé"));
    assert!(!text::starts_with(MIXED, "é"));
    assert!(text::ends_with(MIXED, "😀z"));
    assert!(!text::ends_with(MIXED, "😀"));
    for s in ["", "a"] {
        assert!(text::contains(s, "") && text::starts_with(s, "") && text::ends_with(s, ""));
    }
    assert!(!text::contains("", "a"));
    // By scalar value: a composed letter is not the decomposed one (§6.7(2)).
    assert!(!text::contains("\u{E9}", "e\u{301}"));
}

#[test]
fn index_of_is_a_position_in_scalar_values_26_4() {
    assert_eq!(text::index_of(MIXED, "a"), Some(0));
    assert_eq!(text::index_of(MIXED, "€"), Some(2));
    assert_eq!(text::index_of(MIXED, "z"), Some(4));
    assert_eq!(text::index_of(MIXED, "x"), None);
    assert_eq!(text::index_of("abcabc", "ca"), Some(2));
    assert_eq!(text::index_of("aaa", "aa"), Some(0));
    assert_eq!(text::index_of("abc", ""), Some(0));
    assert_eq!(text::index_of("", ""), Some(0));
    assert_eq!(text::index_of("", "a"), None);
}

// ── Parts ───────────────────────────────────────────────────────────────

#[test]
fn take_skip_and_slice_count_scalar_values_26_4() {
    assert_eq!(text::take(MIXED, 3), Ok("aé€"));
    assert_eq!(text::skip(MIXED, 3), Ok("😀z"));
    assert_eq!(text::slice(MIXED, 1, 4), Ok("é€😀"));
    assert_eq!(text::slice(MIXED, 2, 2), Ok(""));
    assert_eq!(text::take(MIXED, 0), Ok(""));
    assert_eq!(text::skip(MIXED, 0), Ok(MIXED));
}

#[test]
fn positions_past_the_end_are_the_end_26_4() {
    for n in [5, 6, 13, 1000, i64::MAX] {
        assert_eq!(text::take(MIXED, n), Ok(MIXED), "{n}");
        assert_eq!(text::skip(MIXED, n), Ok(""), "{n}");
        assert_eq!(text::slice(MIXED, 3, n), Ok("😀z"), "{n}");
        assert_eq!(text::slice(MIXED, n, i64::MAX), Ok(""), "{n}");
        assert_eq!(text::take("", n), Ok(""), "{n}");
    }
}

#[test]
fn a_negative_position_faults_26_4() {
    let fault = Err(TextFault::NegativePosition);
    for n in [-1, i64::MIN] {
        assert_eq!(text::take(MIXED, n), fault);
        assert_eq!(text::skip(MIXED, n), fault);
        assert_eq!(text::slice(MIXED, n, 2), fault);
        assert_eq!(text::slice(MIXED, 0, n), fault);
        assert_eq!(text::take("", n), fault);
    }
}

#[test]
fn a_slice_that_ends_before_it_starts_faults_26_4() {
    assert_eq!(text::slice(MIXED, 3, 2), Err(TextFault::Backwards));
    // By the arguments alone, wherever the text ends.
    assert_eq!(text::slice("", 3, 2), Err(TextFault::Backwards));
}

#[test]
fn split_26_4() {
    assert_eq!(split("a,b,c", ","), ["a", "b", "c"]);
    assert_eq!(split("a,b", ", "), ["a,b"]);
    assert_eq!(split(",a,,b,", ","), ["", "a", "", "b", ""]);
    assert_eq!(split("", ","), [""]);
    assert_eq!(split(",", ","), ["", ""]);
    assert_eq!(split("aaa", "aa"), ["", "a"]);
    assert_eq!(split("é€é", "€"), ["é", "é"]);
    assert!(text::split("abc", "").is_err_and(|f| f == TextFault::EmptySearch));
}

#[test]
fn lines_26_4() {
    assert_eq!(lines("a\nb"), ["a", "b"]);
    assert_eq!(lines("a\r\nb\r\n"), ["a", "b"]);
    assert_eq!(lines("a\n\nb"), ["a", "", "b"]);
    assert_eq!(lines("a\n"), ["a"]);
    assert_eq!(lines("a\n\n"), ["a", ""]);
    assert_eq!(lines("\n"), [""]);
    assert_eq!(lines(""), [""; 0]);
    // Nothing else ends a line.
    for other in [
        "a\rb",
        "a\r",
        "a\u{85}b",
        "a\u{2028}b",
        "a\u{2029}b",
        "a\u{B}b",
    ] {
        assert_eq!(lines(other), [other]);
    }
    assert_eq!(lines("a\r\r\nb"), ["a\r", "b"]);
}

#[test]
fn chars_26_4() {
    let chars = |s| text::chars(s).collect::<Vec<_>>();
    assert_eq!(chars(MIXED), ["a", "é", "€", "😀", "z"]);
    assert_eq!(chars("e\u{301}"), ["e", "\u{301}"]);
    assert_eq!(chars(""), [""; 0]);
}

// ── New texts ───────────────────────────────────────────────────────────

#[test]
fn replace_26_4() {
    let replace = |s, from, to| text::replace(s, from, to).unwrap().into_owned();
    assert_eq!(replace("a-b-c", "-", "+"), "a+b+c");
    assert_eq!(replace("a-b-c", "-", ""), "abc");
    assert_eq!(replace("aaa", "aa", "b"), "ba");
    // What was put in is not looked at again.
    assert_eq!(replace("ab", "a", "aa"), "aab");
    assert_eq!(replace("é€", "€", "é€"), "éé€");
    assert_eq!(replace("abc", "abc", ""), "");
    // A `$` is a character here.
    assert_eq!(replace("a", "a", "$1"), "$1");
    assert_eq!(text::replace("a", "", "b"), Err(TextFault::EmptySearch));
    assert_eq!(text::replace("", "", ""), Err(TextFault::EmptySearch));
}

#[test]
fn repeat_26_4() {
    let repeat = |s, n| text::repeat(s, n).unwrap().into_owned();
    assert_eq!(repeat("é-", 3), "é-é-é-");
    assert_eq!(repeat("ab", 1), "ab");
    assert_eq!(repeat("ab", 0), "");
    assert_eq!(repeat("", i64::MAX), "");
    assert_eq!(text::repeat("ab", -1), Err(TextFault::NegativeCount));
    assert_eq!(text::repeat("", -1), Err(TextFault::NegativeCount));
}

#[test]
fn pad_start_and_pad_end_26_4() {
    let start = |s, n, fill| text::pad_start(s, n, fill).unwrap().into_owned();
    let end = |s, n, fill| text::pad_end(s, n, fill).unwrap().into_owned();
    assert_eq!(start("7", 3, "0"), "007");
    assert_eq!(end("7", 3, " "), "7  ");
    // Lengths are in characters, and so is what is added.
    assert_eq!(start("é€", 4, "😀"), "😀😀é€");
    assert_eq!(end("é€", 3, "é"), "é€é");
    assert_eq!(start("", 2, "x"), "xx");
    // A text that is long enough is never cut.
    for n in [0, 1, 3] {
        assert_eq!(start("abc", n, "x"), "abc");
        assert_eq!(end("abc", n, "x"), "abc");
    }
}

#[test]
fn a_fill_is_one_character_26_4() {
    for fill in ["", "ab", "é€", "e\u{301}"] {
        // Whether or not anything is missing.
        for n in [0, 9] {
            assert_eq!(text::pad_start("abc", n, fill), Err(TextFault::BadFill));
            assert_eq!(text::pad_end("abc", n, fill), Err(TextFault::BadFill));
        }
    }
    assert_eq!(
        text::pad_start("abc", -1, " "),
        Err(TextFault::NegativeCount)
    );
    assert_eq!(text::pad_end("abc", -1, " "), Err(TextFault::NegativeCount));
}

#[test]
fn slug_26_4() {
    for (s, slug) in [
        ("Hello, World!", "hello-world"),
        ("  --a__b--  ", "a-b"),
        ("Ryo 1.0", "ryo-1-0"),
        ("already-a-slug", "already-a-slug"),
        ("-a", "a"),
        ("a-", "a"),
        ("a--b", "a-b"),
        ("", ""),
        ("!?", ""),
        ("-", ""),
        // Letters that are not ASCII are other characters.
        ("Crème brûlée", "cr-me-br-l-e"),
        ("漢字", ""),
        // So is the Kelvin sign, whose lower case is an ASCII letter.
        ("1\u{212A}2", "1-2"),
    ] {
        assert_eq!(text::slug(s), slug, "{s:?}");
    }
}

#[test]
fn bytes_is_the_utf8_encoding_26_4() {
    assert_eq!(text::to_bytes("aé€"), [0x61, 0xC3, 0xA9, 0xE2, 0x82, 0xAC]);
    assert_eq!(text::to_bytes("😀"), [0xF0, 0x9F, 0x98, 0x80]);
    assert_eq!(text::to_bytes(""), [0; 0]);
}

#[test]
fn plus_concatenates_6_7_3() {
    assert_eq!(text::concat("aé", "€z").unwrap(), "aé€z");
    assert_eq!(text::concat("", "").unwrap(), "");
    // Nothing is normalised across the seam.
    assert_eq!(text::len(&text::concat("e", "\u{301}").unwrap()), 2);
}

// ── The limit and the faults ────────────────────────────────────────────

#[test]
fn a_result_past_the_limit_is_refused_1_4() {
    // Sizes no machine could allocate: a refusal that came after would not
    // return at all.
    let fault = Some(TextFault::TooLong);
    for n in [LIMIT + 1, 1 << 62, i64::MAX] {
        assert_eq!(text::repeat("a", n).err(), fault, "{n}");
        assert_eq!(text::pad_start("", n, "a").err(), fault, "{n}");
        assert_eq!(text::pad_end("abc", n, "a").err(), fault, "{n}");
    }
    // Bytes count, not characters.
    assert_eq!(text::repeat("€", LIMIT / 3 + 1).err(), fault);
    assert_eq!(text::pad_start("", LIMIT / 2 + 1, "é").err(), fault);
    if !cfg!(miri) {
        let part = "x".repeat(1 << 16);
        assert_eq!(text::replace(&part, "x", &part).err(), fault);
    }
}

#[test]
fn each_fault_has_its_name_9_3() {
    for (fault, name) in [
        (TextFault::NegativePosition, "index"),
        (TextFault::Backwards, "index"),
        (TextFault::NoSuchGroup, "index"),
        (TextFault::NegativeCount, "refinement"),
        (TextFault::EmptySearch, "refinement"),
        (TextFault::BadFill, "refinement"),
        (TextFault::TooLong, "overflow"),
    ] {
        assert_eq!(fault.kind().name(), name);
        let f = Fault::from(fault);
        assert_eq!((f.kind, &*f.message), (fault.kind(), fault.message()));
        assert_eq!(fault.to_string(), format!("{name}: {}", fault.message()));
    }
    assert_eq!(TextFault::TooLong.kind(), FaultKind::Overflow);
}

// ── References on `Vec<char>` ───────────────────────────────────────────

/// Texts with characters of every length in UTF-8, some longer than the 32
/// bytes that are counted at a time, often with runs of ASCII.
fn text_of(max: usize) -> impl Strategy<Value = String> {
    let c = prop_oneof![
        6 => prop::sample::select(vec!['a', 'b', 'A', '-', ' ', '\n', '\r', ',']),
        3 => prop::sample::select(vec!['é', '€', '😀', 'Σ', 'ß', '\u{2003}', '\u{301}']),
        1 => any::<char>(),
    ];
    prop::collection::vec(c, 0..max).prop_map(|v| v.into_iter().collect())
}

fn vec(s: &str) -> Vec<char> {
    s.chars().collect()
}

fn text(v: &[char]) -> String {
    v.iter().collect()
}

/// Where `t` first is in `s`, by comparing at every index.
fn find(s: &[char], t: &[char]) -> Option<usize> {
    (0..=s.len()).find(|&i| s[i..].starts_with(t))
}

/// The parts of `s` between one `sep` and the next.
fn split_by(mut s: &[char], sep: &[char]) -> Vec<String> {
    let mut parts = Vec::new();
    while let Some(i) = find(s, sep) {
        parts.push(text(&s[..i]));
        s = &s[i + sep.len()..];
    }
    parts.push(text(s));
    parts
}

proptest! {
    #![proptest_config(Config {
        cases: if cfg!(miri) { 4 } else { Config::default().cases * 4 },
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn units_agree_with_the_reference_6_7_1(s in text_of(120), a in 0usize..130, b in 0usize..130) {
        let v = vec(&s);
        let (a, b) = (a.min(b), a.max(b));
        let (from, to) = (a.min(v.len()), b.min(v.len()));
        prop_assert_eq!(text::len(&s), v.len() as i64);
        prop_assert_eq!(text::take(&s, a as i64).unwrap(), text(&v[..from]));
        prop_assert_eq!(text::skip(&s, a as i64).unwrap(), text(&v[from..]));
        prop_assert_eq!(text::slice(&s, a as i64, b as i64).unwrap(), text(&v[from..to]));
        let chars: Vec<String> = v.iter().map(char::to_string).collect();
        prop_assert_eq!(text::chars(&s).collect::<Vec<_>>(), chars);
    }

    #[test]
    fn search_agrees_with_the_reference_26_4(s in text_of(40), t in text_of(3), r in text_of(4)) {
        let (v, w) = (vec(&s), vec(&t));
        let at = find(&v, &w);
        prop_assert_eq!(text::index_of(&s, &t), at.map(|i| i as i64));
        prop_assert_eq!(text::contains(&s, &t), at.is_some());
        prop_assert_eq!(text::starts_with(&s, &t), v.starts_with(&w));
        prop_assert_eq!(text::ends_with(&s, &t), v.ends_with(&w));
        if !t.is_empty() {
            let parts = split_by(&v, &w);
            prop_assert_eq!(split(&s, &t), parts.clone());
            prop_assert_eq!(text::replace(&s, &t, &r).unwrap(), parts.join(&r));
        }
    }

    #[test]
    fn trimming_agrees_with_the_reference_26_4(s in text_of(12)) {
        let v = vec(&s);
        let solid = |c: &char| !WHITE.contains(*c);
        let from = v.iter().position(solid).unwrap_or(v.len());
        let to = v.iter().rposition(solid).map_or(0, |i| i + 1);
        prop_assert_eq!(text::trim_start(&s), text(&v[from..]));
        prop_assert_eq!(text::trim_end(&s), text(&v[..to]));
        prop_assert_eq!(text::trim(&s), text(v.get(from..to).unwrap_or_default()));
    }

    #[test]
    fn lines_agree_with_the_reference_26_4(s in text_of(30)) {
        let mut parts = split_by(&vec(&s), &['\n']);
        let last = parts.pop().unwrap();
        let mut lines: Vec<String> = parts
            .into_iter()
            .map(|l| l.strip_suffix('\r').map(str::to_owned).unwrap_or(l))
            .collect();
        if !last.is_empty() {
            lines.push(last);
        }
        prop_assert_eq!(text::lines(&s).collect::<Vec<_>>(), lines);
    }

    #[test]
    fn padding_and_repeating_agree_with_the_reference_26_4(
        s in text_of(20), n in 0usize..40, fill in any::<char>(),
    ) {
        let v = vec(&s);
        let more = vec![fill; n.saturating_sub(v.len())];
        let fill = fill.to_string();
        let start = text::pad_start(&s, n as i64, &fill).unwrap();
        prop_assert_eq!(start, text(&[more.clone(), v.clone()].concat()));
        let end = text::pad_end(&s, n as i64, &fill).unwrap();
        prop_assert_eq!(end, text(&[v.clone(), more].concat()));
        prop_assert_eq!(text::repeat(&s, n as i64).unwrap(), text(&vec![v; n].concat()));
    }

    #[test]
    fn slug_agrees_with_the_reference_26_4(s in text_of(30)) {
        let words: Vec<String> = vec(&s)
            .split(|c| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(|w| text(w).to_ascii_lowercase())
            .collect();
        prop_assert_eq!(text::slug(&s), words.join("-"));
    }

    #[test]
    fn case_mapping_goes_by_characters_but_for_sigma_26_4(s in text_of(30)) {
        let upper: String = s.chars().flat_map(char::to_uppercase).collect();
        prop_assert_eq!(text::upper(&s).unwrap(), upper);
        let lower: String = s.chars().flat_map(char::to_lowercase).collect();
        prop_assert_eq!(text::lower(&s).unwrap().replace('ς', "σ"), lower.replace('ς', "σ"));
    }
}
