//! The syntax of `re"…"` (§6.7(4)): which patterns are valid and what each
//! construct means (T-RT-05).
//!
//! The rows come from RE2's syntax reference, in its order. Where the page
//! is silent, the expected result is what RE2 itself answers.

#![forbid(unsafe_code)]
// Miri takes seconds to compile one pattern, and there are hundreds. None of
// this is `unsafe` code; the patterns of `text_values.rs`, whose matches
// become runtime values, do run there.
#![cfg(not(miri))]

use ryo_rt::text::Pattern;
use ryo_rt::text::re2::{
    self, CharSet, Look, MAX_FOLDED, MAX_NESTING, MAX_REPEAT, MAX_WEIGHT, Node, PatternError,
    PatternErrorKind as Kind, Syntax,
};

fn check(pattern: &str) -> Syntax {
    re2::check(pattern).unwrap_or_else(|e| panic!("{pattern}: {e:?}"))
}

fn error(pattern: &str) -> PatternError {
    match re2::check(pattern) {
        Ok(_) => panic!("{pattern} is valid"),
        Err(e) => {
            assert!(e.start <= e.end && e.end <= pattern.len(), "{pattern}");
            assert!(pattern.get(e.start..e.end).is_some(), "{pattern}");
            e
        }
    }
}

/// Asserts that every pattern is refused for the reason.
fn refused(kind: Kind, patterns: &[&str]) {
    for p in patterns {
        assert_eq!(error(p).kind, kind, "{p}");
        assert_eq!(Pattern::new(p).err().map(|e| e.kind), Some(kind), "{p}");
    }
}

/// Asserts that two patterns are the same one, written in two ways.
#[track_caller]
fn same(a: &str, b: &str) {
    assert_eq!(check(a).root, check(b).root, "{a} and {b}");
}

/// Asserts that a pattern matches the first texts as a whole, and none of
/// the others.
#[track_caller]
fn matches(pattern: &str, yes: &[&str], no: &[&str]) {
    let p = Pattern::new(pattern).unwrap();
    for s in yes {
        assert!(p.matches(s), "{pattern} matches {s:?}");
    }
    for s in no {
        assert!(!p.matches(s), "{pattern} does not match {s:?}");
    }
}

/// The text of the first match within `s`.
#[track_caller]
fn first<'t>(pattern: &str, s: &'t str) -> Option<&'t str> {
    Pattern::new(pattern).unwrap().find(s).map(|m| m.text)
}

/// The set of a pattern that is one class.
fn set(pattern: &str) -> CharSet {
    match check(pattern).root {
        Node::Set(set) => set,
        node => panic!("{pattern} is {node:?}"),
    }
}

/// Asserts that a class holds the ASCII characters `is` picks, and beyond
/// ASCII all or nothing.
#[track_caller]
fn ascii(pattern: &str, is: impl Fn(char) -> bool, beyond: bool) {
    let set = set(pattern);
    for c in '\0'..='\x7F' {
        assert_eq!(set.contains(c), is(c), "{pattern} and {c:?}");
    }
    for c in [
        '\u{80}',
        '\u{85}',
        'é',
        'ſ',
        '٣',
        '\u{2028}',
        '\u{212A}',
        '漢',
        '😀',
        char::MAX,
    ] {
        assert_eq!(set.contains(c), beyond, "{pattern} and {c:?}");
    }
}

// ── Single characters ───────────────────────────────────────────────────

#[test]
fn a_dot_is_any_character_but_a_line_feed_6_7_4() {
    matches(
        ".",
        &["a", "é", "😀", "\r", "\0", "\u{2028}", "\u{85}"],
        &["\n", "", "ab"],
    );
    matches("(?s).", &["\n", "a", "😀"], &["", "\n\n"]);
    matches("(?s:.).", &["\na"], &["a\n"]);
}

#[test]
fn a_character_is_itself_6_7_4() {
    matches("aé😀", &["aé😀"], &["aé", "AÉ😀"]);
    matches("", &[""], &["a"]);
    // Characters that mean something only elsewhere.
    for p in [
        "]", "}", "-", ",", ":", "<", ">", "#", " ", "=", "!", "&", "~", "/", "@", "%", "\"",
    ] {
        matches(p, &[p], &[""]);
    }
}

#[test]
fn a_class_is_one_of_its_characters_6_7_4() {
    matches("[xyz]", &["x", "y", "z"], &["a", "", "xy"]);
    matches("[^xyz]", &["a", "é", "\n", "^"], &["x", "y", "z", ""]);
    matches("[a-cx-z]", &["a", "b", "c", "x", "z"], &["d", "w", "-"]);
    matches("[α-ω]", &["α", "π", "ω"], &["a", "Α"]);
    matches("[é😀]", &["é", "😀"], &["e"]);
    // `^` is itself unless it is first.
    matches("[a^]", &["a", "^"], &["b"]);
    // One range of one character is that character.
    same("[a]", "a");
    same("[a-a]", "a");
    // The whole range of scalar values, and none of it.
    same(r"[\x00-\x{10FFFF}]", "(?s).");
    assert!(set(r"[^\x00-\x{10FFFF}]").ranges().is_empty());
    matches(r"[^\x00-\x{10FFFF}]", &[], &["", "a"]);
}

#[test]
fn brackets_and_dashes_in_a_class_6_7_4() {
    // A `]` or a `-` that comes first, or a `-` that comes last, is itself.
    matches("[]a]", &["]", "a"], &["b"]);
    matches("[^]a]", &["b"], &["]", "a"]);
    matches("[-a]", &["-", "a"], &["b"]);
    matches("[a-]", &["-", "a"], &["b"]);
    matches("[^-]", &["a"], &["-"]);
    matches("[]-a]", &["]", "^", "_", "`", "a"], &["-", "b"]);
    // Nothing nests: a `[` is itself.
    matches("[[]", &["["], &["a"]);
    matches("[a[b]", &["a", "[", "b"], &["]"]);
    matches("[[a]b]", &["[b]", "ab]"], &["a", "b", "[", "ab"]);
    matches("[a[:]", &["a", "[", ":"], &["]"]);
    // A range has a character at either end, the first before the last.
    refused(Kind::BadRange, &["[z-a]", r"[\x41-\x40]"]);
    refused(Kind::BadEscape, &[r"[a-\d]", r"[a-\pL]"]);
}

#[test]
fn a_class_has_no_set_operations_6_7_4() {
    matches("[a&&b]", &["a", "&", "b"], &[""]);
    matches("[a-c&&[b]]", &["a]", "b]", "&]", "[]"], &["b"]);
    matches("[a~~b]", &["a", "~", "b"], &[""]);
    // `+--` is a range, from `+` to `-`.
    matches("[+--]", &["+", ",", "-"], &["*", "."]);
    matches("[--/]", &["-", ".", "/"], &[",", "0"]);
}

#[test]
fn ranges_that_touch_are_one_6_7_4() {
    same("[a-cd-f]", "[a-f]");
    same("[fedcba]", "[a-f]");
    same("[a-fc-dA]", "[Aa-f]");
}

// ── Perl classes ────────────────────────────────────────────────────────

#[test]
fn perl_classes_are_ascii_6_7_4() {
    let digit = |c: char| c.is_ascii_digit();
    let space = |c: char| matches!(c, '\t' | '\n' | '\x0C' | '\r' | ' ');
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    ascii(r"\d", digit, false);
    ascii(r"\D", |c| !digit(c), true);
    ascii(r"\s", space, false);
    ascii(r"\S", |c| !space(c), true);
    ascii(r"\w", word, false);
    ascii(r"\W", |c| !word(c), true);
}

#[test]
fn perl_classes_in_a_class_6_7_4() {
    same(r"[\d]", r"\d");
    same(r"[^\d]", r"\D");
    same(r"[\D]", r"\D");
    same(r"[^\D]", r"\d");
    same(r"[\w.-]", "[0-9A-Za-z_.-]");
    same(r"[^\s\w]", r"[^\t\n\f\r 0-9A-Za-z_]");
    same(r"[\d\D]", "(?s).");
    matches(r"[\d-z]", &["1", "-", "z"], &["a"]);
}

// ── ASCII classes ───────────────────────────────────────────────────────

#[test]
fn ascii_classes_6_7_4() {
    type Is = fn(&char) -> bool;
    let classes: [(&str, Is); 14] = [
        ("alnum", char::is_ascii_alphanumeric),
        ("alpha", char::is_ascii_alphabetic),
        ("ascii", char::is_ascii),
        ("blank", |c| matches!(c, '\t' | ' ')),
        ("cntrl", char::is_ascii_control),
        ("digit", char::is_ascii_digit),
        ("graph", char::is_ascii_graphic),
        ("lower", char::is_ascii_lowercase),
        ("print", |c| c.is_ascii_graphic() || *c == ' '),
        ("punct", char::is_ascii_punctuation),
        // With the vertical tab, which `\s` leaves out.
        ("space", |c| matches!(c, '\t'..='\r' | ' ')),
        ("upper", char::is_ascii_uppercase),
        ("word", |c| c.is_ascii_alphanumeric() || *c == '_'),
        ("xdigit", char::is_ascii_hexdigit),
    ];
    for (name, is) in classes {
        ascii(&format!("[[:{name}:]]"), |c| is(&c), false);
        ascii(&format!("[[:^{name}:]]"), |c| !is(&c), true);
        ascii(&format!("[^[:{name}:]]"), |c| !is(&c), true);
        ascii(&format!("[^[:^{name}:]]"), |c| is(&c), false);
        same(&format!("[a[:{name}:]é]"), &format!("[[:{name}:]aé]"));
    }
}

#[test]
fn an_unknown_ascii_class_is_refused_6_7_4() {
    refused(
        Kind::UnknownClass,
        &[
            "[[:nope:]]",
            "[[:Alpha:]]",
            "[[::]]",
            "[[:alpha :]]",
            "[a[:word]b:]]",
        ],
    );
    // Without `:]` there is no class name, and outside brackets neither.
    matches("[[:alpha]", &["[", ":", "a", "l", "h"], &["b"]);
    matches("[:alpha:]", &[":", "a", "l"], &["b", "["]);
}

// ── Unicode classes ─────────────────────────────────────────────────────

/// For each general category, characters that have had it since long before
/// any version in use here.
const CATEGORIES: [(&str, &str, &str); 30] = [
    ("Cc", "\0\t\u{85}", "a\u{AD}"),
    ("Cf", "\u{AD}\u{200D}\u{FEFF}", "\0a"),
    ("Co", "\u{E000}\u{F8FF}\u{10FFFD}", "a"),
    ("Ll", "aéßσ", "AΣª"),
    ("Lm", "ʰ々", "aª"),
    ("Lo", "ªא漢", "aʰ"),
    ("Lt", "ǅᾈ", "ǄA"),
    ("Lu", "AÉΣ", "aǅ"),
    ("Mc", "\u{903}\u{93E}", "\u{301}"),
    ("Me", "\u{20DD}\u{488}", "\u{301}"),
    ("Mn", "\u{301}\u{5B0}", "\u{903}a"),
    ("Nd", "09٣९", "Ⅷ²"),
    ("Nl", "Ⅷ〇", "8½"),
    ("No", "²½①", "2Ⅷ"),
    ("Pc", "_‿", "-"),
    ("Pd", "-—", "_"),
    ("Pe", ")]}", "("),
    ("Pf", "»’", "«"),
    ("Pi", "«‘", "»"),
    ("Po", "!.%¿", "$("),
    ("Ps", "([{", ")"),
    ("Sc", "$€¥", "+"),
    ("Sk", "^`¨", "$"),
    ("Sm", "+<∑", "-$"),
    ("So", "©☃😀", "+"),
    ("Zl", "\u{2028}", "\u{2029}\n "),
    ("Zp", "\u{2029}", "\u{2028}"),
    ("Zs", " \u{A0}\u{3000}", "\t\n\u{2028}"),
    ("Cs", "", "a\u{E000}\u{D7FF}"),
    ("Any", "a\0\n😀\u{E000}\u{378}\u{10FFFF}", ""),
];

#[test]
fn general_categories_6_7_4() {
    for (name, yes, no) in CATEGORIES {
        let (with, without) = (
            set(&format!(r"\p{{{name}}}")),
            set(&format!(r"\P{{{name}}}")),
        );
        for c in yes.chars() {
            assert!(with.contains(c) && !without.contains(c), "{name} {c:?}");
        }
        for c in no.chars() {
            assert!(!with.contains(c) && without.contains(c), "{name} {c:?}");
        }
        same(&format!(r"\p{{^{name}}}"), &format!(r"\P{{{name}}}"));
        same(&format!(r"\P{{^{name}}}"), &format!(r"\p{{{name}}}"));
        same(&format!(r"[\p{{{name}}}]"), &format!(r"\p{{{name}}}"));
        same(&format!(r"[^\p{{{name}}}]"), &format!(r"\P{{{name}}}"));
        same(&format!(r"[\P{{{name}}}]"), &format!(r"\P{{{name}}}"));
    }
}

#[test]
fn a_category_of_one_letter_is_the_union_6_7_4() {
    for (letter, parts) in [
        ("C", &["Cc", "Cf", "Co", "Cs"][..]),
        ("L", &["Ll", "Lm", "Lo", "Lt", "Lu"]),
        ("M", &["Mc", "Me", "Mn"]),
        ("N", &["Nd", "Nl", "No"]),
        ("P", &["Pc", "Pd", "Pe", "Pf", "Pi", "Po", "Ps"]),
        ("S", &["Sc", "Sk", "Sm", "So"]),
        ("Z", &["Zl", "Zp", "Zs"]),
    ] {
        let union: String = parts.iter().map(|p| format!(r"\p{{{p}}}")).collect();
        same(&format!(r"\p{letter}"), &format!("[{union}]"));
        same(&format!(r"\p{{{letter}}}"), &format!("[{union}]"));
        same(&format!(r"\P{letter}"), &format!("[^{union}]"));
        same(
            &format!(r"\p^{letter}").replace("p^", "P"),
            &format!("[^{union}]"),
        );
    }
    // An unassigned code point is in no category RE2 names, `C` included.
    matches(r"\pC", &["\0", "\u{E000}"], &["\u{378}", "a"]);
    matches(r"\pN+", &["1²Ⅷ"], &["a"]);
    // Only one letter is read without braces.
    matches(r"\pLu", &["au"], &["A"]);
}

#[test]
fn scripts_6_7_4() {
    for (name, yes, no) in [
        ("Latin", "aÉªſ", "αд1 "),
        ("Greek", "αΣΐ", "aд"),
        ("Cyrillic", "дЖ", "ad"),
        ("Han", "漢々", "かa"),
        ("Hiragana", "か", "カ漢"),
        ("Katakana", "カ", "か"),
        ("Hebrew", "א", "ا"),
        ("Arabic", "ا", "א"),
        ("Hangul", "한", "漢"),
        ("Thai", "ก", "a"),
        ("Common", "1 !😀", "a"),
        ("Inherited", "\u{301}", "a"),
        ("Old_Italic", "\u{10300}", "a"),
        ("Nag_Mundari", "\u{1E4D0}", "a"),
    ] {
        let set = set(&format!(r"\p{{{name}}}"));
        assert!(yes.chars().all(|c| set.contains(c)), "{name}");
        assert!(!no.chars().any(|c| set.contains(c)), "{name}");
        same(&format!(r"\P{{{name}}}"), &format!(r"\p{{^{name}}}"));
        same(&format!(r"[^\p{{{name}}}]"), &format!(r"\P{{{name}}}"));
    }
}

#[test]
fn an_unknown_unicode_class_is_refused_6_7_4() {
    refused(
        Kind::UnknownClass,
        &[
            // Named in RE2's reference as not supported.
            r"\p{Cn}",
            r"\p{LC}",
            r"\p{L&}",
            // Names have one spelling, and only categories and scripts.
            r"\p{greek}",
            r"\p{lu}",
            r"\p{Letter}",
            r"\p{Uppercase}",
            r"\p{Alphabetic}",
            r"\p{White_Space}",
            r"\p{Script=Greek}",
            r"\p{sc=Greek}",
            r"\p{gc=Lu}",
            r"\p{Old Italic}",
            r"\p{ Lu}",
            r"\p{any}",
            r"\p{}",
            r"\p{^}",
            r"\p{Lu",
            r"\pX",
            r"\p",
            r"\P",
            r"[\p{Nope}]",
            r"[\pX]",
        ],
    );
}

// ── Composites and repetitions ──────────────────────────────────────────

#[test]
fn one_after_another_and_one_or_another_6_7_4() {
    matches("ab", &["ab"], &["a", "b", "ba"]);
    matches("ab|cd", &["ab", "cd"], &["abd", "acd", "a"]);
    matches("a|", &["a", ""], &["b"]);
    matches("|a|", &["a", ""], &["b"]);
    matches("x(a|b|)y", &["xay", "xby", "xy"], &["x", "y"]);
    // The earlier branch is preferred, not the longer.
    assert_eq!(first("a|ab", "ab"), Some("a"));
    assert_eq!(first("ab|a", "ab"), Some("ab"));
    assert_eq!(first("|a", "a"), Some(""));
}

#[test]
fn repetitions_that_prefer_more_6_7_4() {
    matches("xa*y", &["xy", "xay", "xaaay"], &["xby"]);
    matches("xa+y", &["xay", "xaaay"], &["xy"]);
    matches("xa?y", &["xy", "xay"], &["xaay"]);
    matches("a{2,3}", &["aa", "aaa"], &["", "a", "aaaa"]);
    matches("a{2,}", &["aa", "aaaaa"], &["", "a"]);
    matches("a{2}", &["aa"], &["a", "aaa"]);
    matches("a{0}", &[""], &["a"]);
    matches("a{0,0}", &[""], &["a"]);
    matches("a{0,1}", &["", "a"], &["aa"]);
    matches("(ab){2}", &["abab"], &["abb", "ab"]);
    matches("ab{2}", &["abb"], &["abab"]);
    for (pattern, found) in [
        ("a*", "aaaa"),
        ("a+", "aaaa"),
        ("a?", "a"),
        ("a{2,3}", "aaa"),
        ("a{2,}", "aaaa"),
        ("a{2}", "aa"),
    ] {
        assert_eq!(first(pattern, "aaaa"), Some(found), "{pattern}");
    }
}

#[test]
fn repetitions_that_prefer_fewer_6_7_4() {
    for (pattern, found) in [
        ("a*?", ""),
        ("a+?", "a"),
        ("a??", ""),
        ("a{2,3}?", "aa"),
        ("a{2,}?", "aa"),
        ("a{2}?", "aa"),
    ] {
        assert_eq!(first(pattern, "aaaa"), Some(found), "{pattern}");
        // They match the same texts as those that prefer more.
        let whole = Pattern::new(pattern).unwrap();
        let more = Pattern::new(pattern.strip_suffix('?').unwrap()).unwrap();
        for n in 0..6 {
            let s = "a".repeat(n);
            assert_eq!(whole.matches(&s), more.matches(&s), "{pattern} {n}");
        }
    }
    assert_eq!(first("<.+?>", "<a><b>"), Some("<a>"));
}

#[test]
fn a_brace_that_is_no_count_is_itself_6_7_4() {
    // Among them the forms other dialects read as counts.
    for p in [
        "a{", "a{}", "a{,}", "a{,2}", "a{ 2}", "a{2 }", "a{2", "a{2,", "a{2,3", "a{-}", "a{-2}",
        "a{x}", "a{2,x}", "a{01}", "a{1,02}", "{", "{2", "{}", "a|{", "({)", "^{",
    ] {
        let text = p.replace("a|{", "{").replace("({)", "{").replace('^', "");
        matches(p, &[&text], &["aa"]);
    }
    // RE2 reads no number of ten digits.
    for p in ["a{1000000000}", "a{1000000000,}", "a{2,4294967298}"] {
        matches(p, &[p], &["aa"]);
    }
    // One of them can be repeated like any character.
    matches("a{,2}{2}", &["a{,2}}"], &["a{,2}"]);
    matches("a{+", &["a{", "a{{"], &["a"]);
}

#[test]
fn a_repetition_needs_something_to_repeat_6_7_4() {
    refused(
        Kind::NothingToRepeat,
        &[
            "*", "+", "?", "{2}", "*a", "a|*", "(*)", "(?:*)", "(?i)*", "|+", "(+a)", "??",
        ],
    );
    // The verbs of other dialects are such a `*`.
    refused(
        Kind::NothingToRepeat,
        &[
            "(*ACCEPT)",
            "(*FAIL)",
            "(*F)",
            "(*COMMIT)",
            "(*PRUNE)",
            "(*SKIP)",
            "(*ANYCRLF)",
        ],
    );
    // An assertion or a group can be repeated, if in vain.
    matches("^*a", &["a"], &[""]);
    matches("a$+", &["a"], &["aa"]);
    matches(r"(\b)?a", &["a"], &[""]);
    matches("()*a", &["a"], &["aa"]);
    matches("(|a)+", &["", "a", "aaa"], &["b"]);
    // Flags alone are nothing: what is repeated is what was before them.
    matches("a(?i)*", &["", "aa"], &["A"]);
}

#[test]
fn a_repetition_cannot_follow_another_6_7_4() {
    // Possessive forms among them.
    refused(
        Kind::StackedRepeat,
        &[
            "a**", "a*+", "a++", "a?+", "a+*", "a?*", "a???", "a*??", "a{2}+", "a{2,}+", "a{2,3}+",
            "a{2}{3}", "a*{2}", "a{2}*", "(a)**", "a{2}??",
        ],
    );
    matches("(?:a*)*", &["", "aaa"], &["b"]);
    matches("(?:a{2}){3}", &["aaaaaa"], &["aaaaa", "aaa"]);
}

#[test]
fn counts_stop_at_1000_6_7_4() {
    assert_eq!(MAX_REPEAT, 1000);
    for p in [
        "a{1000}",
        "a{0,1000}",
        "a{1000,}",
        "(a{10}){100}",
        "((a{10}){10}){10}",
        "(a{500}){2}",
    ] {
        check(p);
    }
    // One without a limit counts with its least number, and no more.
    for p in [
        "(a*){1000}",
        "(a{1000})*",
        "(a{1000,})+",
        "(a{1000}){0,1}",
        "(a{0}){1000}",
    ] {
        check(p);
    }
    refused(
        Kind::BadCount,
        &[
            "a{1001}",
            "a{0,1001}",
            "a{1001,}",
            "a{1001,1001}",
            "a{3,2}",
            "a{2,0}",
            "a{99999}",
            "a{999999999}",
            "a{2,999999999}",
            "(a{100}){11}",
            "((a{10}){10}){11}",
            "(a{501}){2}",
            "(a{0,500}){0,3}",
        ],
    );
    matches(
        "a{1000}",
        &[&"a".repeat(1000)],
        &[&"a".repeat(999), &"a".repeat(1001)],
    );
}

// ── Groups and flags ────────────────────────────────────────────────────

#[test]
fn groups_are_numbered_by_their_opening_6_7_4() {
    assert_eq!(check("a").groups, 0);
    assert_eq!(check("(a)").groups, 1);
    assert_eq!(check("((a)(b))(c)").groups, 4);
    assert_eq!(check("(?:a)(b)").groups, 1);
    assert_eq!(check("(?i:a)(?i)(b)").groups, 1);
    let p = Pattern::new("((a)(b))(c)").unwrap();
    let found = p.find("abc").unwrap();
    assert_eq!(
        found.groups[..],
        [Some("ab"), Some("a"), Some("b"), Some("c")]
    );
    // A group repeated no times is still one of them.
    let p = Pattern::new("(a){0}b").unwrap();
    assert_eq!(
        (p.groups(), &p.find("b").unwrap().groups[..]),
        (1, &[None][..])
    );
}

#[test]
fn a_named_group_is_a_numbered_one_6_7_4() {
    same("(?P<n>a)", "(a)");
    same("(?<n>a)", "(a)");
    same("(?P<year_1>a)(?<_>b)", "(a)(b)");
    // Letters, digits, marks and connectors, in any order.
    for name in ["1", "é", "漢字", "a\u{301}", "\u{903}", "a‿b", "Ⅷ"] {
        same(&format!("(?P<{name}>a)"), "(a)");
    }
    // The same name twice is no error: names say nothing here.
    same("(?P<n>a)(?P<n>b)", "(a)(b)");
    refused(
        Kind::BadGroupName,
        &[
            "(?P<>a)",
            "(?<>a)",
            "(?P<a b>a)",
            "(?P<a-b>a)",
            "(?<a.b>a)",
            "(?P<n",
            "(?<n",
            "(?P<n)a",
        ],
    );
}

#[test]
fn other_kinds_of_group_are_refused_6_7_4() {
    refused(
        Kind::BadGroup,
        &[
            // Look-around.
            "(?=a)",
            "(?!a)",
            "(?<=a)",
            "(?<!a)",
            "a(?=b)c",
            // Atomic groups, comments, branch reset, other names.
            "(?>a)",
            "(?#text)",
            "(?|a|b)",
            "(?'n'a)",
            "(?'n're)",
            // Back-references, recursion, conditions, code, callouts.
            "(?P=n)",
            "(?P>n)",
            "(?&n)",
            "(?R)",
            "(?0)",
            "(?1)",
            "(?+1)",
            "(?-1)",
            "(?(1)a|b)",
            "(?(1)a)",
            "(?{code})",
            "(??{code})",
            "(?C)",
            "(?C1)",
            // Flags of other dialects, and flags cut short.
            "(?x)",
            "(?x:a)",
            "(?u)",
            "(?a)",
            "(?n)",
            "(?J)",
            "(?S)",
            "(?I)",
            "(?-)",
            "(?i-)",
            "(?--i)",
            "(?i-s-m)",
            "(?-:a)",
            "(?i",
            "(?",
            "(?i-",
            "(?P",
            "(?Pn)",
            "(?i a)",
        ],
    );
}

#[test]
fn parentheses_must_pair_6_7_4() {
    refused(
        Kind::UnclosedGroup,
        &["(", "(a", "((a)", "a(b|c", "(?:a", "(?i:a", r"(\)", "([)]"],
    );
    refused(Kind::UnopenedGroup, &[")", "a)", "(a))", "|)", "(?i))"]);
    refused(
        Kind::UnclosedClass,
        &[
            "[",
            "[a",
            "[]",
            "[^]",
            "[^",
            "[]a",
            r"[\]",
            "[a-",
            "[[:alpha:]",
            "([",
        ],
    );
}

#[test]
fn the_flag_i_6_7_4() {
    matches("(?i)straße", &["STRAßE", "straẞe", "Straße"], &["STRASSE"]);
    matches("(?i)[a-c]x", &["Bx", "aX"], &["dx"]);
    matches("(?i)σ", &["σ", "Σ", "ς"], &["s"]);
    // Simple folding: the Kelvin sign and the long s are among them.
    matches("(?i)k", &["k", "K", "\u{212A}"], &["c"]);
    matches("(?i)s", &["s", "S", "\u{17F}"], &["ß"]);
    // A dotted or dotless i folds to no other.
    matches("(?i)i", &["i", "I"], &["ı", "İ"]);
    matches("(?i)[^a]", &["b", "B"], &["a", "A"]);
    matches(r"(?i)\x{E9}", &["é", "É"], &["e"]);
    matches(r"(?i)\Qab\E", &["AB", "aB"], &["a"]);
}

#[test]
fn the_flag_i_on_a_named_class_6_7_4() {
    matches(
        "(?i)[[:lower:]]",
        &["a", "A", "\u{17F}", "\u{212A}"],
        &["1", "é"],
    );
    matches(r"(?i)\p{Lu}", &["a", "A", "É", "é"], &["1", "漢"]);
    matches(r"(?i)\p{Greek}", &["σ", "\u{B5}"], &["m"]);
    // Folded first and negated then: the two that fold into ASCII are word
    // characters, and so not others.
    matches(r"(?i)\w", &["a", "\u{17F}", "\u{212A}"], &["é", "-"]);
    matches(r"(?i)\W", &["é", "-"], &["a", "\u{17F}", "\u{212A}"]);
    matches(r"(?i)[\W]", &["é", "-"], &["a", "\u{17F}", "\u{212A}"]);
    matches(r"(?i)[[:^lower:]]", &["1"], &["a", "A", "\u{212A}"]);
    // `\b` does not fold.
    assert_eq!(first(r"(?i)\bx", "\u{17F}x"), Some("x"));
}

#[test]
fn the_flag_m_6_7_4() {
    let count = |pattern, s| Pattern::new(pattern).unwrap().find_all(s).count();
    let s = "a\nb\r\nc\n";
    assert_eq!(count("(?m)^", s), 4);
    assert_eq!(count("(?m)$", s), 4);
    assert_eq!(count("^", s), 1);
    assert_eq!(count("$", s), 1);
    assert_eq!(first("(?m)^b", s), Some("b"));
    assert_eq!(first("(?m)a$", s), Some("a"));
    // Only a line feed ends a line.
    assert_eq!(first("(?m)b$", s), None);
    assert_eq!(first(r"(?m)b\r$", s), Some("b\r"));
    for other in ["a\u{85}b", "a\u{2028}b", "a\rb"] {
        assert_eq!(first("(?m)^b", other), None);
    }
    // `\A` and `\z` do not change.
    assert_eq!(first(r"(?m)\Ab", s), None);
    assert_eq!(first(r"(?m)a\z", s), None);
}

#[test]
fn the_flag_u_swaps_what_is_preferred_6_7_4() {
    assert_eq!(first("(?U)a+", "aaa"), Some("a"));
    assert_eq!(first("(?U)a+?", "aaa"), Some("aaa"));
    assert_eq!(first("(?U)a{1,2}", "aaa"), Some("a"));
    assert_eq!(first("(?U)a{1,2}?", "aaa"), Some("aa"));
    assert_eq!(first("(?U:a+)a*", "aaa"), Some("aaa"));
    same("(?U)a*b*?", "a*?b*");
}

#[test]
fn flags_last_as_long_as_their_group_6_7_4() {
    matches("(?i)a", &["a", "A"], &["b"]);
    matches("(?i:a)b", &["ab", "Ab"], &["AB"]);
    matches("a(?i)b", &["ab", "aB"], &["Ab"]);
    matches("(a(?i)b)c", &["abc", "aBc"], &["aBC", "Abc"]);
    // A branch passes them on to the next.
    matches("a(?i)b|c", &["ab", "aB", "c", "C"], &["Ab"]);
    matches("(?:(?i)a|b)c", &["Ac", "Bc"], &["aC"]);
    matches("(?i)a(?-i)b", &["Ab", "ab"], &["aB"]);
    matches("(?i)a(?-i:b)c", &["AbC"], &["aBc"]);
    // Several at once, repeated, and none at all.
    matches("(?is).A", &["\na"], &["a"]);
    matches("(?i-s)a.", &["Ab"], &["A\n"]);
    matches("(?s-i).a", &["\na"], &["\nA"]);
    matches("(?ii)a", &["A"], &["b"]);
    matches("(?)a(?:)", &["a"], &["A"]);
    matches("(?i)(?)a", &["A"], &["b"]);
    matches("(?ims-U:a)", &["A"], &["b"]);
}

// ── Empty strings ───────────────────────────────────────────────────────

#[test]
fn the_ends_of_the_text_6_7_4() {
    for (pattern, look) in [
        ("^", Look::TextStart),
        (r"\A", Look::TextStart),
        ("$", Look::TextEnd),
        (r"\z", Look::TextEnd),
        ("(?m)^", Look::LineStart),
        ("(?m)$", Look::LineEnd),
        (r"(?m)\A", Look::TextStart),
        (r"(?m)\z", Look::TextEnd),
        (r"\b", Look::Word),
        (r"\B", Look::NotWord),
    ] {
        assert_eq!(check(pattern).root, Node::Look(look), "{pattern}");
    }
    assert_eq!(first("^b", "ab"), None);
    assert_eq!(first("a$", "ab"), None);
    // `$` is the very end: a last line feed is not passed over.
    assert_eq!(first("a$", "a\n"), None);
    assert_eq!(first("a\n$", "a\n"), Some("a\n"));
    assert_eq!(first(r"a\z", "a\n"), None);
    matches("a$", &["a"], &["a\n"]);
    // Anywhere in a pattern they are assertions.
    matches("a^b", &[], &["ab", "a^b"]);
    matches("(^a)", &["a"], &["^a"]);
}

#[test]
fn word_boundaries_are_ascii_6_7_4() {
    let at = |pattern, s: &str| -> Vec<i64> {
        let p = Pattern::new(pattern).unwrap();
        p.find_all(s).map(|m| m.start).collect()
    };
    assert_eq!(at(r"\b", "ab c_1-"), [0, 2, 3, 6]);
    assert_eq!(at(r"\B", "ab c_1-"), [1, 4, 5, 7]);
    // `é` is no word character, so there is a boundary beside it.
    assert_eq!(at(r"\b", "éa"), [1, 2]);
    assert_eq!(at(r"\b", "é"), [0; 0]);
    assert_eq!(at(r"\B", "é"), [0, 1]);
    assert_eq!(at(r"\B", ""), [0]);
    assert_eq!(at(r"\b", ""), [0; 0]);
    // The braces after them are text: a repetition, or characters.
    matches(r"\b{start}", &[], &["", "{start}"]);
    assert_eq!(first(r"\b{start}", "a{start}"), Some("{start}"));
}

// ── Escapes ─────────────────────────────────────────────────────────────

#[test]
fn escapes_for_control_characters_6_7_4() {
    for (p, c) in [
        (r"\a", '\x07'),
        (r"\f", '\x0C'),
        (r"\t", '\t'),
        (r"\n", '\n'),
        (r"\r", '\r'),
        (r"\v", '\x0B'),
    ] {
        assert_eq!(set(p).ranges(), [(c, c)], "{p}");
        assert_eq!(set(&format!("[{p}]")).ranges(), [(c, c)], "[{p}]");
    }
}

#[test]
fn any_ascii_punctuation_can_be_escaped_6_7_4() {
    for c in (' '..='~').filter(|c| !c.is_ascii_alphanumeric()) {
        assert_eq!(set(&format!(r"\{c}")).ranges(), [(c, c)], "{c:?}");
        assert_eq!(set(&format!(r"[\{c}]")).ranges(), [(c, c)], "{c:?}");
    }
    // `\<` and `\>` are characters, and no word boundaries.
    matches(r"\<a\>", &["<a>"], &["a"]);
    // A character that is neither ASCII nor punctuation needs none.
    refused(Kind::BadEscape, &[r"\é", r"\😀", r"[\é]"]);
}

#[test]
fn a_code_point_in_hexadecimal_6_7_4() {
    for (p, c) in [
        (r"\x41", 'A'),
        (r"\x7f", '\x7F'),
        (r"\xE9", 'é'),
        (r"\xff", 'ÿ'),
        (r"\x{41}", 'A'),
        (r"\x{e9}", 'é'),
        (r"\x{1F600}", '😀'),
        (r"\x{00000000041}", 'A'),
        (r"\x{10FFFF}", char::MAX),
        (r"\x{0}", '\0'),
    ] {
        assert_eq!(set(p).ranges(), [(c, c)], "{p}");
    }
    matches(r"\x411", &["A1"], &["A"]);
    matches(r"[\x41-\x{43}]", &["A", "B", "C"], &["D"]);
    refused(
        Kind::BadEscape,
        &[
            r"\x",
            r"\x4",
            r"\x4g",
            r"\xg",
            r"\x{}",
            r"\x{",
            r"\x{41",
            r"\x{g}",
            r"\x{110000}",
            r"\x{ 41}",
        ],
    );
    // RE2 takes a surrogate as a code point; no text has one.
    matches(r"\x{D800}", &[], &["", "a", "\u{FFFD}"]);
    matches(r"a|\x{D800}", &["a"], &[""]);
    matches(r"[\x{D7FF}-\x{E000}]", &["\u{D7FF}", "\u{E000}"], &["a"]);
    matches(r"[\x{D800}-\x{DFFF}a]", &["a"], &["\u{E000}"]);
    // A range that begins or ends with one keeps all its other characters.
    matches(
        r"[\x{D7FE}-\x{DABC}]",
        &["\u{D7FE}", "\u{D7FF}"],
        &["\u{E000}"],
    );
    matches(
        r"[\x{DABC}-\x{E001}]",
        &["\u{E000}", "\u{E001}"],
        &["\u{D7FF}"],
    );
}

#[test]
fn a_code_point_in_octal_6_7_4() {
    for (p, c) in [
        (r"\0", '\0'),
        (r"\012", '\n'),
        (r"\101", 'A'),
        (r"\12", '\n'),
        (r"\377", 'ÿ'),
        (r"\777", '\u{1FF}'),
    ] {
        assert_eq!(set(p).ranges(), [(c, c)], "{p}");
        assert_eq!(set(&format!("[{p}]")).ranges(), [(c, c)], "[{p}]");
    }
    matches(r"\1011", &["A1"], &["A"]);
    matches(r"\018", &["\u{1}8"], &["\n"]);
    matches(r"\08", &["\x008"], &["8"]);
}

#[test]
fn text_between_q_and_e_is_literal_6_7_4() {
    matches(r"\Qa.b*[(\E", &["a.b*[("], &["axb"]);
    matches(r"x\Q+\Ey", &["x+y"], &["xy"]);
    matches(r"\Q\\E", &[r"\"], &[""]);
    matches(r"\Q\d\E", &[r"\d"], &["1"]);
    matches(r"a\Q\Eb", &["ab"], &["a"]);
    // Without an `\E` it goes to the end.
    matches(r"\Qa+", &["a+"], &["aa"]);
    matches(r"\Q", &[""], &["a"]);
    // A repetition after it is of its last character.
    matches(r"\Qab\E+", &["ab", "abbb"], &["abab"]);
    // An `\E` alone, or either in a class, is no escape.
    refused(Kind::BadEscape, &[r"\E", r"a\E", r"[\Qa\E]"]);
}

#[test]
fn escapes_that_are_not_supported_6_7_4() {
    refused(
        Kind::BadEscape,
        &[
            // Back-references and calls.
            r"\1",
            r"(a)\1",
            r"\9",
            r"\8",
            r"\g1",
            r"\g{1}",
            r"\g{+1}",
            r"\g{-1}",
            r"\g{n}",
            r"\g<n>",
            r"\g'n'",
            r"\k<n>",
            r"\k'n'",
            // Positions of other dialects.
            r"\G",
            r"\Z",
            r"\K",
            // Characters and classes of other dialects.
            r"\cK",
            r"\e",
            r"\lX",
            r"\ux",
            r"\u0041",
            r"\u{41}",
            r"\U00000041",
            r"\L",
            r"\N{DIGIT ONE}",
            r"\R",
            r"\X",
            r"\h",
            r"\H",
            r"\V",
            r"\i",
            r"\I",
            r"\k",
            r"\F",
            r"\o",
            r"\O",
            r"\l",
            r"\m",
            r"\M",
            r"\c",
            r"\y",
            r"\q",
            r"\j",
            r"\T",
            // In a class `\b` would be a backspace, and the others mean nothing.
            r"[\b]",
            r"[\B]",
            r"[\A]",
            r"[\z]",
            r"[\1]",
            r"[\8]",
            r"[\e]",
            r"[\Z]",
        ],
    );
    refused(Kind::TrailingBackslash, &[r"\", r"a\", r"(\", r"a|\"]);
}

#[test]
fn one_byte_is_refused_6_7_1() {
    // The one construct RE2 has and this check has not: see the module.
    assert_eq!(error(r"a\C").kind, Kind::SingleByte);
    assert_eq!((error(r"a\Cb").start, error(r"a\Cb").end), (1, 3));
    // In a class RE2 refuses it as well.
    refused(Kind::BadEscape, &[r"[\C]"]);
}

// ── Limits ──────────────────────────────────────────────────────────────

/// `inside` between `n` pairs.
fn nested(open: &str, close: &str, n: u32, inside: &str) -> String {
    let n = n as usize;
    [&*open.repeat(n), inside, &*close.repeat(n)].concat()
}

#[test]
fn nesting_stops_at_256_1_4() {
    assert_eq!(MAX_NESTING, 256);
    for (open, close) in [("(", ")"), ("(?:", ")"), ("(?i:", ")"), ("(x|", ")")] {
        // On the 2 MiB stack a test has: it holds the check, the engine's
        // compiler and the release of both.
        let deepest = Pattern::new(&nested(open, close, MAX_NESTING, "a")).unwrap();
        assert!(deepest.find("a").is_some());
        let e = error(&nested(open, close, MAX_NESTING + 1, "a"));
        assert_eq!(e.kind, Kind::TooDeep);
    }
    // A repetition is a level as well.
    let half = Pattern::new(&nested("(?:", ")*", MAX_NESTING / 2, "a")).unwrap();
    assert!(half.matches("aaa"));
    assert_eq!(
        error(&nested("(?:", ")*", MAX_NESTING / 2 + 1, "a")).kind,
        Kind::TooDeep
    );
    // Far beyond the limit nothing recurses.
    let n = 200_000;
    assert_eq!(error(&nested("(", ")", n, "a")).kind, Kind::TooDeep);
    assert_eq!(error(&nested("(", "", n, "")).kind, Kind::UnclosedGroup);
}

#[test]
fn the_size_of_a_pattern_is_limited_1_4() {
    // Each character counts one, and so does the branch they make.
    let max = MAX_WEIGHT as usize;
    assert_eq!(check(&"a".repeat(max - 1)).weight, MAX_WEIGHT);
    refused(
        Kind::TooLarge,
        &[&"a".repeat(max), &"|".repeat(max), &"[^x]".repeat(max / 2)],
    );
    // A repetition counts as if written out, which is how it is compiled.
    let repeated = |n| format!("(?:{}){{1000}}", "a".repeat(n));
    assert_eq!(check(&repeated(95)).weight, MAX_WEIGHT);
    refused(Kind::TooLarge, &[&repeated(96)]);
    refused(Kind::TooLarge, &[r"\pL{1000}", r"(?:\pL{10}){20}"]);
    // The classes named within one count as well, though it may end small.
    let named = |n| format!("[{}]", r"\pL".repeat(n));
    assert!(check(&named(100)).weight < 1000);
    refused(Kind::TooLarge, &[&named(1000)]);
}

#[test]
fn the_folded_characters_of_a_pattern_are_limited_1_4() {
    // No character of these ranges has another case, so each is counted
    // and passed over, whether the ranges are few and long or many.
    let long = r"[\x{3400}-\x{9FFF}]";
    let fits = MAX_FOLDED / (0xA000 - 0x3400);
    assert!(re2::check(&format!("(?i){}", long.repeat(fits))).is_ok());
    assert!(re2::check(&long.repeat(fits + 1)).is_ok());
    refused(Kind::TooLarge, &[&format!("(?i){}", long.repeat(fits + 1))]);
    // The ranges of one class count as those of many.
    let short = r"\x{3400}-\x{35FF}";
    let fits = MAX_FOLDED / 0x200;
    assert!(re2::check(&format!("(?i)[{}]", short.repeat(fits))).is_ok());
    refused(
        Kind::TooLarge,
        &[&format!("(?i)[{}]", short.repeat(fits + 1))],
    );
}

#[test]
fn a_pattern_within_the_limits_compiles_1_4() {
    let max = MAX_WEIGHT as usize;
    for p in [
        // Characters, classes of one, two and many ranges, branches.
        "é".repeat(max - 1),
        "[^x]".repeat(max / 2 - 1),
        "[a-zα-ω]".repeat(max / 2 - 1),
        r"\pL{1,140}".to_owned(),
        r"(?i)\w{1000}".to_owned(),
        format!("x{}", "|x".repeat(max / 2 - 1)),
        format!("(?:{}){{1000}}", "[^a]".repeat(47)),
        "(a?){900}".to_owned(),
        "()".repeat(max / 4),
    ] {
        assert!(
            Pattern::new(&p).is_ok(),
            "{p:.20} {:?}",
            re2::check(&p).err()
        );
    }
}

// ── Errors ──────────────────────────────────────────────────────────────

#[test]
fn an_error_says_where_it_is_6_7_4() {
    for (pattern, kind, about) in [
        ("ab(c", Kind::UnclosedGroup, "(c"),
        ("ab)c", Kind::UnopenedGroup, ")"),
        ("é[a", Kind::UnclosedClass, "[a"),
        ("[xz-a]", Kind::BadRange, "z-a"),
        (r"é\ybc", Kind::BadEscape, r"\y"),
        (r"ab\", Kind::TrailingBackslash, r"\"),
        ("a|*b", Kind::NothingToRepeat, "*"),
        ("ab+*c", Kind::StackedRepeat, "+*"),
        ("ab{3,2}c", Kind::BadCount, "{3,2}"),
        ("a(?=b)", Kind::BadGroup, "(?="),
        ("a(?<b c>d)", Kind::BadGroupName, "(?<b c>"),
        (r"a\p{Nope}b", Kind::UnknownClass, r"\p{Nope}"),
        ("a[[:nope:]]b", Kind::UnknownClass, "[:nope:]"),
    ] {
        let e = error(pattern);
        assert_eq!(
            (e.kind, &pattern[e.start..e.end]),
            (kind, about),
            "{pattern}"
        );
        assert_eq!(e.to_string(), kind.message());
    }
    let e = PatternError::about(Kind::TooLarge, "abc");
    assert_eq!((e.start, e.end), (0, 3));
}

#[test]
fn a_pattern_keeps_its_text_6_7_4() {
    let p = Pattern::new(r"(?i)\Qa\E{2}").unwrap();
    assert_eq!(p.as_str(), r"(?i)\Qa\E{2}");
    assert_eq!(format!("{p:?}"), r#"Pattern("(?i)\\Qa\\E{2}")"#);
}

#[test]
fn checking_is_linear_in_the_pattern_6_7_4() {
    // Each would take minutes if a character were looked at again for every
    // one before it.
    let n = 50_000;
    for p in [
        "[[:", "[^", "(?i)", "(", "a{", "{1,", "[a]", r"\Q", "((?:", "[[:a]", "a|",
    ] {
        let _ = re2::check(&p.repeat(n));
    }
    let _ = re2::check(&format!("[{}]", "a-z".repeat(n)));
    let _ = re2::check(&format!("(?i)[{}]", r"\x00-\x{10FFFF}".repeat(n)));
}
