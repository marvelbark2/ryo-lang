//! §2.4 Names, §2.5 Words, §2.8 Operators and punctuation.

use ryo_syntax::SyntaxKind as K;
use ryo_syntax::kinds::{KindClass, TokenClass, WordClass};
use ryo_syntax::token::LexContext;

use crate::support::{CONTEXTS, check, check_everywhere, check_in, kinds, rules, tokens_by};

const RESERVED: [&str; 22] = [
    "let", "var", "fn", "return", "if", "else", "for", "in", "while", "break", "continue", "match",
    "is", "true", "false", "null", "throw", "catch", "require", "defer", "parallel", "it",
];
const HEADER: [&str; 21] = [
    "use", "pub", "private", "cached", "type", "enum", "error", "table", "group", "with",
    "context", "job", "on", "client", "test", "get", "post", "put", "patch", "delete", "ws",
];
const BODY: [&str; 8] = [
    "index", "unique", "key", "cascade", "via", "policy", "state", "as",
];

#[test]
fn small_letters_or_an_underscore_begin_a_lower() {
    rules(&["G-LOWER", "G-lower", "G-digit"]);
    for name in [
        "a", "z9", "user_id", "_", "__", "_1", "_a_", "a__b", "x0_", "letter", "lets",
    ] {
        let kind = if name == "_" { "UNDERSCORE" } else { "LOWER" };
        check_everywhere(name, &[&format!("{kind} {name}")]);
    }
    let letters: String = ('a'..='z').chain('0'..='9').collect();
    check_everywhere(&letters, &[&format!("LOWER {letters}")]);
}

#[test]
fn a_capital_begins_an_upper() {
    rules(&["G-UPPER", "G-upper"]);
    for name in ["A", "User", "HTTPServer2", "X1y"] {
        check_everywhere(name, &[&format!("UPPER {name}")]);
    }
    let letters: String = ('A'..='Z').collect();
    check_everywhere(&letters, &[&format!("UPPER {letters}")]);
}

#[test]
fn an_underscore_alone_is_the_wildcard() {
    rules(&["R-2.4-1"]);
    check_everywhere("_", &["UNDERSCORE _"]);
    check_everywhere("_ _a", &["UNDERSCORE _", "LOWER _a"]);
}

#[test]
fn any_other_run_is_one_error() {
    rules(&["R-2.4-2"]);
    for name in ["camelCase", "MAX_SIZE", "User_", "_X", "aB1_", "X_1"] {
        check_everywhere(
            &format!("{name} b"),
            &[
                &format!("ERROR_TOKEN {name} !LEX0004@0..{}", name.len()),
                "LOWER b",
            ],
        );
    }
}

#[test]
fn casing_decides_the_kind_wherever_the_name_stands() {
    rules(&["R-2.4-3"]);
    check(
        "a.b(C, d: E.f)",
        &[
            "LOWER a",
            "DOT .",
            "LOWER b",
            "L_PAREN (",
            "UPPER C",
            "COMMA ,",
            "LOWER d",
            "COLON :",
            "UPPER E",
            "DOT .",
            "LOWER f",
            "R_PAREN )",
        ],
    );
}

#[test]
fn a_name_with_a_character_outside_ascii_is_one_error() {
    rules(&["R-2.4-4"]);
    for name in ["café", "é", "名前", "a名1_b", "Ünit", "cafe\u{301}", "x²"] {
        check_everywhere(
            &format!("{name}+b"),
            &[
                &format!("ERROR_TOKEN {name} !LEX0005@0..{}", name.len()),
                "PLUS +",
                "LOWER b",
            ],
        );
    }
    // A character with another shape ends the name before it.
    check(
        "a—b",
        &["LOWER a", "ERROR_TOKEN — !LEX0003@1..4", "LOWER b"],
    );
    // In strings and text any script is text.
    check("\"名前\"", &["STRING \"名前\""]);
    check(
        "<p>名前</p>",
        &[
            "TAG_START <",
            "HTML_NAME p",
            "TAG_END+content >",
            "TEXT 名前",
            "END_TAG_START </",
            "HTML_NAME p",
            "TAG_END >",
        ],
    );
}

#[test]
fn the_word_lists_are_those_of_the_kinds() {
    rules(&["R-2.5-P1"]);
    for (class, words) in [
        (WordClass::Reserved, &RESERVED[..]),
        (WordClass::Header, &HEADER[..]),
        (WordClass::Body, &BODY[..]),
    ] {
        let kinds: Vec<&str> = K::all()
            .iter()
            .filter(|k| k.word_class() == Some(class))
            .filter_map(|k| k.fixed_text())
            .collect();
        assert_eq!(kinds, words, "{class:?}");
    }
}

#[test]
fn a_reserved_word_is_its_kind_everywhere() {
    rules(&["R-2.5-1"]);
    for word in RESERVED {
        let kind = K::reserved_word(word).expect("a reserved word");
        assert_eq!(kind.fixed_text(), Some(word));
        check_everywhere(word, &[&format!("{} {word}", kind.name())]);
        // Also where the grammar lets it name something.
        assert_eq!(
            kinds(&format!("a.{word} b?.{word} {word}: 1")),
            [
                K::LOWER,
                K::DOT,
                kind,
                K::LOWER,
                K::QUESTION_DOT,
                kind,
                kind,
                K::COLON,
                K::INT
            ]
        );
        // Only the whole run is the word.
        check_everywhere(&format!("{word}_"), &[&format!("LOWER {word}_")]);
        check_everywhere(&format!("x{word}"), &[&format!("LOWER x{word}")]);
    }
}

#[test]
fn header_and_body_words_are_names_to_the_lexer() {
    rules(&["R-2.5-2", "R-2.5-3", "R-2.5-P2"]);
    for word in HEADER.iter().chain(&BODY) {
        assert_eq!(K::reserved_word(word), None);
        assert!(K::word(word).is_some());
        check_everywhere(word, &[&format!("LOWER {word}")]);
        assert_eq!(kinds(&format!("a.{word}")), [K::LOWER, K::DOT, K::LOWER]);
    }
}

/// The operators and punctuation of §2.8.
const PUNCTUATION: [&str; 41] = [
    "+", "-", "*", "/", "%", "==", "!=", "<", "<=", ">", ">=", "&&", "||", "!", "??", "?.", "?",
    ".", "..", "..<", "...", ".{", "=", "+=", "-=", "*=", "/=", "%=", "=>", "->", ":", ",", ";",
    "|", "(", ")", "[", "]", "{", "}", "_",
];

/// The operators and punctuation that have a kind, with it.
fn punctuation() -> Vec<(&'static str, K)> {
    K::all()
        .iter()
        .filter(|k| k.class() == KindClass::Token(TokenClass::Punct))
        .filter_map(|k| Some((k.fixed_text()?, *k)))
        .collect()
}

#[test]
fn each_operator_is_one_token() {
    rules(&["R-2.8-1", "R-2.8-2"]);
    let all = punctuation();
    let mut texts: Vec<_> = all.iter().map(|(text, _)| *text).collect();
    let mut listed = PUNCTUATION.to_vec();
    texts.sort_unstable();
    listed.sort_unstable();
    assert_eq!(texts, listed);
    for &(text, kind) in &all {
        for ctx in CONTEXTS {
            let src = format!("{text} ");
            let expected = if text == ">=" && ctx == LexContext::Type {
                vec![K::GT, K::EQ, K::EOF]
            } else {
                vec![kind, K::EOF]
            };
            let found: Vec<K> = tokens_by(&src, |_, _| ctx).iter().map(|t| t.kind).collect();
            assert_eq!(found, expected, "{text:?} in {ctx:?}");
        }
    }
}

#[test]
fn the_longest_operator_wins() {
    rules(&["R-2.8-1"]);
    // Of every two operators written together, the first token is the
    // longest operator that begins the text.
    let all = punctuation();
    for &(a, _) in &all {
        for &(b, _) in &all {
            let src = format!("{a}{b}");
            // A comment, or a name, is no operator.
            if src.contains("//") || src.starts_with("__") {
                continue;
            }
            let longest = all
                .iter()
                .filter(|(text, _)| src.starts_with(text))
                .max_by_key(|(text, _)| text.len())
                .expect("one begins the text");
            let first = &tokens_by(&src, |_, _| LexContext::Code)[0];
            assert_eq!(first.kind, longest.1, "{src:?}");
        }
    }
    check("a..<b", &["LOWER a", "DOT_DOT_LT ..<", "LOWER b"]);
    check("a===b", &["LOWER a", "EQ_EQ ==", "EQ =", "LOWER b"]);
    check(
        "a....b",
        &["LOWER a", "DOT_DOT_DOT ...", "DOT .", "LOWER b"],
    );
    check(
        "a..{b}",
        &["LOWER a", "DOT_DOT ..", "L_BRACE {", "LOWER b", "R_BRACE }"],
    );
}

#[test]
fn a_closing_angle_bracket_is_alone_in_a_type() {
    rules(&["R-2.8-1"]);
    check_in(
        LexContext::Type,
        "a<b<c>>= d",
        &[
            "LOWER a", "LT <", "LOWER b", "LT <", "LOWER c", "GT >", "GT >", "EQ =", "LOWER d",
        ],
    );
    check_in(
        LexContext::Code,
        "a>>=b",
        &["LOWER a", "GT >", "GT_EQ >=", "LOWER b"],
    );
    // No other operator is an exception (SFI-38).
    check_in(
        LexContext::Type,
        "a?.{b} c?? <=",
        &[
            "LOWER a",
            "QUESTION_DOT ?.",
            "L_BRACE {",
            "LOWER b",
            "R_BRACE }",
            "LOWER c",
            "QUESTION_QUESTION ??",
            "LT_EQ <=",
        ],
    );
    check_in(
        LexContext::Type,
        "a? .{b}",
        &[
            "LOWER a",
            "QUESTION ?",
            "DOT_L_BRACE .{",
            "LOWER b",
            "R_BRACE }",
        ],
    );
}

#[test]
fn white_space_parts_the_two_characters_of_an_operator() {
    rules(&["R-2.8-2"]);
    check(
        "a. {b}? .c",
        &[
            "LOWER a",
            "DOT .",
            "L_BRACE {",
            "LOWER b",
            "R_BRACE }",
            "QUESTION ?",
            "DOT .",
            "LOWER c",
        ],
    );
}
