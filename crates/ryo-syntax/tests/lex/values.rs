//! The values of literals (§2.7) and of text runs (§2.10).

use std::borrow::Cow;

use ryo_syntax::SyntaxKind as K;
use ryo_syntax::lex::{
    StringPiece, TextSpace, cron_value, keeps_space, raw_string_value, regex_value, string_value,
    template_value, text_value,
};

use crate::support::{rules, tokens};

/// The pieces of the literal with holes `src`, as `template_value` takes
/// them: its `STRING_PART`s and its holes.
fn pieces(src: &str) -> Vec<StringPiece<&str>> {
    let mut depth = 0;
    let mut pieces = Vec::new();
    for t in tokens(src) {
        match t.kind {
            K::L_BRACE | K::DOT_L_BRACE => {
                if depth == 0 {
                    pieces.push(StringPiece::Hole);
                }
                depth += 1;
            }
            K::R_BRACE => depth -= 1,
            K::STRING_PART if depth == 0 => {
                pieces.push(StringPiece::Text(&src[t.range.to_usize()]));
            }
            _ => {}
        }
    }
    pieces
}

/// The value of the literal with holes whose text between the quotes is
/// `content`, each hole shown as `◌`.
fn template(content: &str) -> String {
    let src = format!("\"{content}\"");
    template_value(&pieces(&src))
        .into_iter()
        .map(|piece| match piece {
            StringPiece::Text(text) => text.into_owned(),
            StringPiece::Hole => "◌".to_owned(),
        })
        .collect()
}

#[track_caller]
fn string(content: &str, expected: &str) {
    for open in ["\"", "sql\"", "sh\""] {
        assert_eq!(string_value(&format!("{open}{content}\"")), expected);
    }
}

#[track_caller]
fn raw(content: &str, expected: &str) {
    assert_eq!(raw_string_value(&format!("'{content}'")), expected);
}

#[test]
fn escapes_stand_for_their_characters() {
    rules(&[
        "R-2.7-T1-2",
        "R-2.7-T1-3",
        "R-2.7-T1-4",
        "R-2.7-T1-5",
        "R-2.7-T1-6",
        "R-2.7-T1-7",
    ]);
    string("", "");
    string("a é // 'b' }", "a é // 'b' }");
    string(r"\{a\}", "{a}");
    string(r#"\"\\"#, "\"\\");
    string(r"\\n", "\\n");
    string(r"\n\r\t", "\n\r\t");
    string(
        r"\u{41}\u{0}\u{1F600}\u{00e9}\u{10ffff}",
        "A\0😀é\u{10ffff}",
    );
    string("\t", "\t");
}

#[test]
fn a_malformed_literal_has_a_value_too() {
    rules(&["R-2.7-1"]);
    string(r"a\qb\u{d800}\u{\u{}", r"a\qb\u{d800}\u{\u{}");
    for (token, expected) in [
        ("\"a", "a"),
        ("\"a\\\"", "a\""),
        ("\"a\\", "a\\"),
        ("\"", ""),
    ] {
        assert_eq!(string_value(token), expected);
    }
    // Text that is no such token at all.
    assert_eq!(string_value(""), "");
    assert_eq!(string_value("abc"), "abc");
    assert_eq!(string_value("\"a{b\""), "a{b");
    assert_eq!(raw_string_value("'a"), "a");
    assert_eq!(regex_value("re\"a"), "a");
    assert_eq!(cron_value("cron\"a"), "a");
    assert_eq!(cron_value(""), "");
}

#[test]
fn a_raw_string_has_no_escape() {
    rules(&["R-2.7-P2"]);
    raw("", "");
    raw(r#"\n{a}"\u{41}\\"#, r#"\n{a}"\u{41}\\"#);
    raw("\n  \\n\n", "\\n");
}

#[test]
fn a_line_ends_as_section_2_1_says() {
    rules(&["R-2.7-3", "R-2.7-7", "R-2.1-2"]);
    for eol in ["\n", "\r\n"] {
        string(&format!("a{eol}b{eol}{eol}c"), "a\nb\n\nc");
        raw(&format!("a{eol}b{eol}{eol}c"), "a\nb\n\nc");
    }
    // A lone carriage return, which is an error, ends no line.
    raw("a\rb", "a\rb");
    raw("a\rb\nc", "a\rb\nc");
    // An escape is read after the lines are adjusted.
    string("a\\n  b", "a\n  b");
    string("  \\n\n  a", "\\n\na".replace("\\n", "\n").as_str());
}

#[test]
fn a_blank_first_and_a_blank_last_line_are_removed() {
    rules(&["R-2.7-4"]);
    for (content, expected) in [
        ("\na\n", "a"),
        (" \t\na\n \t", "a"),
        ("\na", "a"),
        ("a\n", "a"),
        ("a\n ", "a"),
        // Only one at each end.
        ("\n\na\n\n", "\na\n"),
        ("\n", ""),
        ("\n\n", ""),
        ("\n\n\n", "\n"),
        (" \n ", ""),
        // A text of one line is not adjusted.
        ("  ", "  "),
        ("  a ", "  a "),
    ] {
        raw(content, expected);
        string(content, expected);
    }
    // An escape is not blank.
    string("\\t\na\n\\t", "\t\na\n\t");
    string("\\u{20}\na", " \na");
}

#[test]
fn the_common_indentation_is_removed() {
    rules(&["R-2.7-5", "R-2.7-6"]);
    for (content, expected) in [
        ("\n    a\n    b\n", "a\nb"),
        ("\n    a\n      b\n    ", "a\n  b"),
        ("\n      a\n    b\n    ", "  a\nb"),
        // The first line counts when it is kept.
        ("a\n  b", "a\n  b"),
        ("  a\n  b", "a\nb"),
        (" a\n  b", "a\n b"),
        // Blank lines do not count, and become empty.
        ("\n  a\n\n  b\n", "a\n\nb"),
        ("\n  a\n \n  b\n", "a\n\nb"),
        ("\n  a\n      \n  b\n", "a\n\nb"),
        // Tabs and spaces are compared as written.
        ("\n\ta\n\tb\n", "a\nb"),
        ("\n\t a\n\t  b\n", "a\n b"),
        ("\n\ta\n  b\n", "\ta\n  b"),
        ("\n \ta\n  b\n", "\ta\n b"),
        // The white space at the end of a line is kept.
        ("\n  a  \n  b \n", "a  \nb "),
        // No other white space is any.
        ("\n\u{a0}a\n\u{a0}b", "\u{a0}a\n\u{a0}b"),
        // Every line is blank but the removed ones.
        ("\n  \n  \n", "\n"),
    ] {
        raw(content, expected);
        string(content, expected);
        let crlf = content.replace('\n', "\r\n");
        raw(&crlf, expected);
        string(&crlf, expected);
    }
}

#[test]
fn holes_have_their_part_in_the_indentation() {
    rules(&["R-2.7-3", "R-2.7-5", "R-2.7-4"]);
    for (content, expected) in [
        ("{a}", "◌"),
        ("a{b}c\\n{d}", "a◌c\n◌"),
        // A hole at the start of a line: nothing is common to all.
        ("\n{a}\n  b\n", "◌\n  b"),
        ("\n  {a}\n  b\n", "◌\nb"),
        ("\n    {a}\n  b\n  ", "  ◌\nb"),
        // A line of a hole and white space is not blank.
        ("  {a}\n  b", "◌\nb"),
        ("{a}\nb", "◌\nb"),
        ("{a}  \n  b", "◌  \n  b"),
        ("a\n  {b}", "a\n  ◌"),
        ("a\n{b}  ", "a\n◌  "),
        ("\n  a\n  {b}\n", "a\n◌"),
        // Lines inside a hole are not the string's.
        ("  {\n a\n}\n  b", "◌\nb"),
        ("{ \n a \n }", "◌"),
        (" {\n a\n} ", " ◌ "),
        // Two holes on a line, and white space after one is not
        // indentation.
        ("\n  {a} {b}\n    c", "◌ ◌\n  c"),
        ("\n  {a}\n\n \n  {b}\n", "◌\n\n\n◌"),
        ("\n  {a}{b}\n  c{d}\n  e", "◌◌\nc◌\ne"),
        ("{a}\n", "◌"),
        ("\n{a}", "◌"),
        ("\n  x{a}\n\t", "x◌"),
    ] {
        assert_eq!(template(content), expected, "{content:?}");
        let crlf = content.replace('\n', "\r\n");
        assert_eq!(template(&crlf), expected, "{crlf:?}");
    }
}

#[test]
fn the_pieces_keep_their_number_and_order() {
    rules(&["R-2.7-T1-1"]);
    let src = "\"\n  {a}\n  b{c}\n\"";
    let values = template_value(&pieces(src));
    assert_eq!(
        values,
        [
            StringPiece::Text(Cow::Borrowed("")),
            StringPiece::Hole,
            StringPiece::Text(Cow::Owned("\nb".to_owned())),
            StringPiece::Hole,
            StringPiece::Text(Cow::Borrowed("")),
        ]
    );
    assert_eq!(template_value(&[]), []);
    // Two texts in a row, which no literal has, are no reason to panic.
    let texts = ["\n    a\n ", " ", "", "b\r", "\n"].map(StringPiece::Text);
    assert_eq!(template_value(&texts).len(), 5);
    // Nor when the first ends inside the white space of a line, with less of
    // it than the indentation.
    assert_eq!(
        template_value(&["\n    a\n ", "\n    b"].map(StringPiece::Text)),
        ["a\n", "\nb"].map(|text| StringPiece::Text(Cow::Borrowed(text)))
    );
    // With no hole it is the value of the whole.
    for content in ["a", "\n  a\n  b\\n\n", ""] {
        assert_eq!(
            template_value(&[StringPiece::Text(content)]),
            [StringPiece::Text(string_value(&format!("\"{content}\"")))]
        );
    }
}

#[test]
fn a_pattern_keeps_its_backslashes() {
    rules(&["R-2.7-T2-3"]);
    for (token, expected) in [
        (r#"re"""#, ""),
        (r#"re"\d+\n\\{2}""#, r"\d+\n\\{2}"),
        (r#"re"a\"b""#, r#"a"b"#),
        (r#"re"\\"""#, r#"\""#),
        ("re\"\n  a\n\"", "\n  a\n"),
    ] {
        assert_eq!(regex_value(token), expected, "{token}");
    }
}

#[test]
fn a_schedule_is_its_text() {
    rules(&["R-2.7-T2-4"]);
    assert_eq!(cron_value("cron\"0 3 * * *\""), "0 3 * * *");
    assert_eq!(cron_value(r#"cron"\n""#), r"\n");
}

#[test]
fn values_borrow_when_nothing_changes() {
    rules(&["R-2.7-T1-7", "R-2.10-P5"]);
    let borrowed = |value: &Cow<'_, str>| matches!(value, Cow::Borrowed(_));
    assert!(borrowed(&string_value("\"a\"")));
    assert!(borrowed(&string_value("\"\n  a é\n\"")));
    assert!(borrowed(&string_value("\"a\nb\"")));
    assert!(borrowed(&raw_string_value("'a\\'")));
    assert!(borrowed(&regex_value("re\"\\d\"")));
    assert!(borrowed(&text_value("a b", TextSpace::Collapsed)));
    assert!(borrowed(&text_value("\n  a b\n  ", TextSpace::Collapsed)));
    assert!(borrowed(&text_value("\n  a\n  b", TextSpace::Kept)));
    assert!(!borrowed(&string_value("\"\\n\"")));
}

#[track_caller]
fn text(run: &str, expected: &str) {
    assert_eq!(text_value(run, TextSpace::Collapsed), expected, "{run:?}");
    let crlf = run.replace('\n', "\r\n");
    assert_eq!(
        text_value(&crlf, TextSpace::Collapsed),
        expected,
        "{crlf:?}"
    );
}

#[test]
fn text_is_plain_text() {
    rules(&["R-2.10-P4", "R-2.10-T1-5", "R-2.10-T1-6", "R-2.10-T1-8"]);
    text("&amp; \"a\" // b", "&amp; \"a\" // b");
    text(r"\{a\} } \n \\", r"{a} } \n \\");
    text(r"\\{", r"\{");
}

#[test]
fn a_run_of_one_line_is_kept() {
    rules(&["R-2.10-P5"]);
    text("", "");
    text("  a \t b  ", "  a \t b  ");
    text("   ", "   ");
    text(r" \{ ", " { ");
}

#[test]
fn a_run_of_lines_becomes_one_line() {
    rules(&["R-2.10-P5", "R-2.10-4", "R-2.10-5", "R-2.10-6", "R-2.10-7"]);
    for (run, expected) in [
        ("a\nb", "a b"),
        ("\n  a\n  b\n", "a b"),
        ("\n    ", ""),
        ("\n\n\n", ""),
        // The start of the first line and the end of the last are kept.
        ("  a  \n  b  ", "  a b  "),
        ("a \n b", "a b"),
        ("\n a ", "a "),
        (" a\n ", " a"),
        // The first line loses only its end, the last only its start.
        ("  \n a", "a"),
        ("a\n  ", "a"),
        // Lines that are empty go; one space joins the others.
        ("a\n\n \n\tb", "a b"),
        ("a\n b c \n\nd", "a b c d"),
        // Other white space is text.
        ("\n\u{a0}\n", "\u{a0}"),
        ("a\n\\{b\\}\nc", "a {b} c"),
    ] {
        text(run, expected);
    }
}

#[test]
fn pre_and_textarea_keep_their_space() {
    rules(&["R-2.10-P6"]);
    for run in ["\n  a\n\n  b \n", "  ", "\r\n a"] {
        assert_eq!(text_value(run, TextSpace::Kept), run);
    }
    // An escaped brace is a brace there too.
    assert_eq!(text_value("\n \\{a\\}", TextSpace::Kept), "\n {a}");
    for (name, keeps) in [
        ("pre", true),
        ("textarea", true),
        ("pRE", true),
        ("p", false),
        ("prefix", false),
        ("", false),
    ] {
        assert_eq!(keeps_space(name), keeps, "{name}");
    }
}
