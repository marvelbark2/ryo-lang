//! §2.7 String literals: their tokens. Their values are in `values`.

use ryo_syntax::SyntaxKind as K;
use ryo_syntax::token::{LexContext, TokenFlags};

use crate::support::{check, check_everywhere, check_in, codes, kinds, rules, tokens, tokens_by};

/// The literals read as double-quoted strings: opening, whole kind, kind of
/// the opening when there is a hole.
const DOUBLE: [(&str, &str, &str); 3] = [
    ("\"", "STRING", "STRING_START"),
    ("sql\"", "SQL", "SQL_START"),
    ("sh\"", "SH", "SH_START"),
];

#[test]
fn a_string_without_a_hole_is_one_token() {
    rules(&["R-2.7-P1", "R-2.7-T1-7", "R-2.7-T2-1", "R-2.7-T2-2"]);
    for (open, whole, _) in DOUBLE {
        for content in [
            "",
            "a",
            "it's",
            "// é 名",
            "a\nb\r\n\tc",
            "<p>&amp;</p>",
            "$x #y",
        ] {
            let src = format!("{open}{content}\"");
            let shown = src.replace('\n', "⏎").replace('\r', "␍");
            check(
                &format!("{src} x"),
                &[&format!("{whole} {shown}"), "LOWER x"],
            );
        }
    }
}

#[test]
fn a_string_with_holes_is_its_parts() {
    rules(&["R-2.7-T1-1", "R-2.7-T2-1", "R-2.7-T2-2"]);
    for (open, _, start) in DOUBLE {
        let at = open.len() as u32;
        let src = format!("{open}{{a}}b{{ 1 + c }}{{d}}\"");
        let start = format!("{start} {open}");
        check(
            &src,
            &[
                &start,
                "L_BRACE+hole {",
                "LOWER a",
                "R_BRACE }",
                "STRING_PART b",
                "L_BRACE+hole {",
                "INT 1",
                "PLUS +",
                "LOWER c",
                "R_BRACE }",
                "L_BRACE+hole {",
                "LOWER d",
                "R_BRACE }",
                "STRING_END \"",
            ],
        );
        // The parts of the string have no gaps; the hole's code has.
        let t = tokens(&src);
        assert!(t[1].gap.is_empty() && t[4].gap.is_empty());
        assert_eq!(t[6].gap.len(), 1);
        assert_eq!(t[1].range.start(), at);
        assert_eq!(t[1].flags, TokenFlags::OPENS_HOLE);
        assert_eq!(t[3].flags, TokenFlags::NONE);
    }
}

#[test]
fn escapes_do_not_end_a_string_or_open_a_hole() {
    rules(&["R-2.7-T1-2", "R-2.7-T1-3", "R-2.7-T1-4", "R-2.7-T1-5"]);
    for (open, whole, _) in DOUBLE {
        for content in [
            r"\{",
            r"\}",
            r"\{a\}",
            r#"\""#,
            r"\\",
            r#"\\\""#,
            r"\n\r\t",
            r"\u{0}",
            r"\u{41}",
            r"\u{10FFFF}",
            r"\u{00e9}",
            r"\u{d7ff}\u{e000}",
        ] {
            check(
                &format!("{open}{content}\""),
                &[&format!("{whole} {open}{content}\"")],
            );
        }
    }
    // A backslash escaped before a brace leaves the brace alone.
    assert_eq!(
        kinds(r#""\\{a}""#),
        [
            K::STRING_START,
            K::STRING_PART,
            K::L_BRACE,
            K::LOWER,
            K::R_BRACE,
            K::STRING_END
        ]
    );
}

#[test]
fn a_closing_brace_outside_a_hole_is_text() {
    rules(&["R-2.7-T1-6"]);
    check(r#""}a}""#, &[r#"STRING "}a}""#]);
    check(
        r#""{a}}}""#,
        &[
            "STRING_START \"",
            "L_BRACE+hole {",
            "LOWER a",
            "R_BRACE }",
            "STRING_PART }}",
            "STRING_END \"",
        ],
    );
}

#[test]
fn any_other_escape_is_an_error() {
    rules(&["R-2.7-1", "R-2.7-T1-5"]);
    for (open, whole, _) in DOUBLE {
        let at = open.len();
        for bad in [r"\q", r"\0", r"\'", r"\N", r"\/", r"\é", r"\ ", r"\x41"] {
            let end = at + 1 + bad[1..].chars().next().map_or(0, char::len_utf8);
            check(
                &format!("{open}{bad}\" x"),
                &[
                    &format!("{whole} {open}{bad}\" !LEX0021@{at}..{end}"),
                    "LOWER x",
                ],
            );
        }
        // At the end of a line the backslash alone is the error.
        check(
            &format!("{open}\\\na\""),
            &[&format!("{whole} {open}\\⏎a\" !LEX0021@{at}..{}", at + 1)],
        );
        // So it is before a character that is an error by itself (§2.1(2)
        // and (3)): the two mistakes are two errors.
        for (c, code) in [
            ('\u{1}', "LEX0002"),
            ('\u{7f}', "LEX0002"),
            ('\r', "LEX0001"),
        ] {
            let shown = c.to_string().replace('\r', "␍");
            check(
                &format!("{open}\\{c}a\" x"),
                &[
                    &format!(
                        "{whole} {open}\\{shown}a\" !LEX0021@{at}..{} !{code}@{}..{}",
                        at + 1,
                        at + 1,
                        at + 2
                    ),
                    "LOWER x",
                ],
            );
        }
        for (bad, len) in [
            (r"\u", 2),
            (r"\u41", 2),
            (r"\u{}", 4),
            (r"\u{1234567}", 11),
            (r"\u{0000041}", 11),
            (r"\u{d800}", 8),
            (r"\u{DFFF}", 8),
            (r"\u{110000}", 10),
            (r"\u{xyz}", 7),
            (r"\u{4_1}", 7),
            (r"\u{41", 5),
            (r"\u{4 1}", 4),
            (r"\u{+41}", 3),
        ] {
            check(
                &format!("{open}{bad}\" x"),
                &[
                    &format!("{whole} {open}{bad}\" !LEX0022@{at}..{}", at + len),
                    "LOWER x",
                ],
            );
        }
    }
}

#[test]
fn every_bad_escape_of_a_string_is_reported() {
    rules(&["R-2.7-1", "R-29.1-3"]);
    check(
        "\"\\q \\u{} \u{1}\\w{a}\\e\"",
        &[
            "STRING_START \"",
            "STRING_PART \\q \\u{} \u{1}\\w !LEX0021@1..3 !LEX0022@4..8 !LEX0002@9..10 !LEX0021@10..12",
            "L_BRACE+hole {",
            "LOWER a",
            "R_BRACE }",
            "STRING_PART \\e !LEX0021@15..17",
            "STRING_END \"",
        ],
    );
}

#[test]
fn an_empty_hole_is_an_error() {
    rules(&["R-2.7-1", "R-2.7-T1-1"]);
    for (open, _, start) in DOUBLE {
        let at = open.len();
        for (hole, len) in [("{}", 2), ("{ \t}", 4), ("{\n}", 3), ("{// }\n}", 7)] {
            check(
                &format!("{open}{hole}\""),
                &[
                    &format!("{start} {open}"),
                    "L_BRACE+hole {",
                    &format!("R_BRACE }} !LEX0023@{}..{}", at + 1, at + len),
                    "STRING_END \"",
                ],
            );
        }
    }
    // Errors in the same gap come after it, in text order.
    check(
        "\"{// \u{1}\n}\"",
        &[
            "STRING_START \"",
            "L_BRACE+hole {",
            "R_BRACE } !LEX0023@2..8 !LEX0002@5..6",
            "STRING_END \"",
        ],
    );
    // A hole that holds anything else is not empty; the braces in it are
    // the grammar's.
    assert_eq!(codes("\"{{}}\""), [""; 0]);
    assert_eq!(codes("\"{\"\"}\""), [""; 0]);
    assert_eq!(codes("\"{#}\""), ["LEX0003"]);
}

#[test]
fn a_hole_holds_code_lines_and_strings() {
    rules(&["R-2.7-2"]);
    let src = "\"a{\n  f( // \"\n  \"b{'c'}\",\r\n sql\"{\"\"}\")}\"";
    check(
        src,
        &[
            "STRING_START \"",
            "STRING_PART a",
            "L_BRACE+hole {",
            "LOWER f",
            "L_PAREN (",
            "STRING_START \"",
            "STRING_PART b",
            "L_BRACE+hole {",
            "RAW_STRING 'c'",
            "R_BRACE }",
            "STRING_END \"",
            "COMMA ,",
            "SQL_START sql\"",
            "L_BRACE+hole {",
            "STRING \"\"",
            "R_BRACE }",
            "STRING_END \"",
            "R_PAREN )",
            "R_BRACE }",
            "STRING_END \"",
        ],
    );
}

#[test]
fn a_string_that_is_not_closed_ends_with_the_file() {
    rules(&["R-2.7-P1"]);
    for (open, whole, start) in DOUBLE {
        let len = open.len();
        check(
            &format!("a {open}b\nc \\q"),
            &[
                "LOWER a",
                &format!(
                    "{whole} {open}b⏎c \\q !LEX0020@2..{} !LEX0021@{}..{}",
                    2 + len,
                    6 + len,
                    8 + len
                ),
            ],
        );
        // With a hole, what follows it is still read; the end is the error.
        let src = format!("a\n{open}{{b}} c");
        let end = src.len();
        check(
            &src,
            &[
                "LOWER a",
                &format!("{start} {open}"),
                "L_BRACE+hole {",
                "LOWER b",
                "R_BRACE }",
                "STRING_PART  c",
                &format!("EOF !LEX0020@{end}..{end}"),
            ],
        );
        let t = tokens(&src);
        let message = &t[t.len() - 1].errors[0].message;
        assert!(message.contains("line 2"), "{message}");
    }
    // Every escape closes nothing.
    check("\"\\\"", &["STRING \"\\\" !LEX0020@0..1"]);
    check("\"\\", &["STRING \"\\ !LEX0020@0..1 !LEX0021@1..2"]);
    check("\"", &["STRING \" !LEX0020@0..1"]);
    // A hole that reaches the end is the grammar's: no `}` was there.
    check("\"{a", &["STRING_START \"", "L_BRACE+hole {", "LOWER a"]);
}

#[test]
fn a_raw_string_holds_every_character_but_its_quote() {
    rules(&["R-2.7-P2"]);
    for content in [
        "",
        "a",
        "\"",
        "{a}",
        "\\",
        "\\n",
        "\\\\",
        "// x",
        "é\n\t名",
        "\r\n",
    ] {
        let shown = content.replace('\n', "⏎").replace('\r', "␍");
        check_everywhere(
            &format!("'{content}' x"),
            &[&format!("RAW_STRING '{shown}'"), "LOWER x"],
        );
    }
    check("'a\\'b", &["RAW_STRING 'a\\'", "LOWER b"]);
    check("'a''b'", &["RAW_STRING 'a'", "RAW_STRING 'b'"]);
    check_everywhere("x 'a\nb", &["LOWER x", "RAW_STRING 'a⏎b !LEX0024@2..3"]);
    check_everywhere("'", &["RAW_STRING ' !LEX0024@0..1"]);
}

#[test]
fn both_kinds_of_string_can_hold_line_ends() {
    rules(&["R-2.7-P3"]);
    let src = "\"\n  a\n  b\n\" '\r\n  c\r\n'";
    assert_eq!(kinds(src), [K::STRING, K::RAW_STRING]);
    assert_eq!(codes(src), [""; 0]);
}

#[test]
fn only_a_known_tag_can_touch_a_quote() {
    rules(&["R-2.7-P4"]);
    // With a space it is a name.
    for tag in ["sql", "sh", "re", "cron"] {
        check(
            &format!("{tag} \"a\""),
            &[&format!("LOWER {tag}"), "STRING \"a\""],
        );
        check(tag, &[&format!("LOWER {tag}")]);
    }
    // Any other name is an error, and the literal is read by itself.
    for name in ["html", "sq", "sqls", "_a", "Sql", "SQL", "f1"] {
        check_everywhere(
            &format!("{name}'x'"),
            &[
                &format!(
                    "{} {name}",
                    if name.starts_with('S') {
                        "UPPER"
                    } else {
                        "LOWER"
                    }
                ),
                "RAW_STRING 'x'",
            ],
        );
        check(
            &format!("{name}\"a{{b}}\""),
            &[
                &format!("ERROR_TOKEN {name} !LEX0027@0..{}", name.len()),
                "STRING_START \"",
                "STRING_PART a",
                "L_BRACE+hole {",
                "LOWER b",
                "R_BRACE }",
                "STRING_END \"",
            ],
        );
    }
    // A word of §2.5 stays a name, which the grammar may need: what lacks is
    // the space.
    check("get\"/a\"", &["LOWER get !LEX0027@0..3", "PATH \"/a\""]);
    check("test\"a\"", &["LOWER test !LEX0027@0..4", "STRING \"a\""]);
    check("as\"a\"", &["LOWER as !LEX0027@0..2", "STRING \"a\""]);
    // A reserved word and `_` are no names.
    check("return\"a\"", &["RETURN_KW return", "STRING \"a\""]);
    check("_\"a\"", &["UNDERSCORE _", "STRING \"a\""]);
    // A run that is no name is reported as that.
    check("aB\"a\"", &["ERROR_TOKEN aB !LEX0004@0..2", "STRING \"a\""]);
}

#[test]
fn a_regular_expression_is_raw_but_for_its_quote() {
    rules(&["R-2.7-T2-3"]);
    for content in [
        "",
        "a",
        r"\d+\s*",
        r"\\d",
        r"[{}]",
        r#"\""#,
        r#"a\"b\"c"#,
        "'",
        "// ",
    ] {
        check_everywhere(
            &format!("re\"{content}\" x"),
            &[&format!("REGEX re\"{content}\""), "LOWER x"],
        );
    }
    // `\"` stands for a quote even after another backslash.
    check(r#"re"\\"" x"#, &[r#"REGEX re"\\"""#, "LOWER x"]);
    check_everywhere(
        "x re\"a\\\"\nb",
        &["LOWER x", "REGEX re\"a\\\"⏎b !LEX0025@2..5"],
    );
}

#[test]
fn a_schedule_is_raw() {
    rules(&["R-2.7-T2-4"]);
    for content in ["", "0 3 * * *", "{a}", "\\", "\\n", "'"] {
        check_everywhere(
            &format!("cron\"{content}\" x"),
            &[&format!("CRON cron\"{content}\""), "LOWER x"],
        );
    }
    check_everywhere("cron\"0\n", &["CRON cron\"0⏎ !LEX0026@0..5"]);
}

#[test]
fn the_tag_t_is_reserved() {
    rules(&["R-2.7-P5"]);
    for ctx in [LexContext::Code, LexContext::Operand, LexContext::Type] {
        check_in(
            ctx,
            "t\"a\"",
            &["ERROR_TOKEN t !LEX0028@0..1", "STRING \"a\""],
        );
    }
    check("t", &["LOWER t"]);
    check("t \"a\"", &["LOWER t", "STRING \"a\""]);
}

/// Checks that `path`, written between quotes, is one `PATH` with `errors`.
#[track_caller]
fn path(content: &str, errors: &str) {
    let src = format!("\"{content}\" x");
    check_in(
        LexContext::Path,
        &src,
        &[&format!("PATH \"{content}\"{errors}"), "LOWER x"],
    );
}

#[test]
fn a_path_is_one_token_whose_braces_are_no_holes() {
    rules(&["R-2.7-P6", "G-PATH", "G-segment", "G-literal_seg"]);
    for content in [
        "/",
        "/a",
        "/users/{id}",
        "/{user.id}",
        "/{rest...}",
        "/a/b/c.d-e_f~1",
        "/é/名",
        "/@me",
        "/a:b",
        "/{user.type}",
        "/{user.let}",
        "/...",
        "/.",
        "/{_a}",
        "/*",
        "/a'b",
        "/{get}",
    ] {
        path(content, "");
    }
    // Only where the caller says that a path is expected.
    check_in(
        LexContext::Code,
        "\"/{a}\"",
        &[
            "STRING_START \"",
            "STRING_PART /",
            "L_BRACE+hole {",
            "LOWER a",
            "R_BRACE }",
            "STRING_END \"",
        ],
    );
    // A tag before the quote makes it that tag's literal.
    check_in(LexContext::Path, "sql\"/a\"", &["SQL sql\"/a\""]);
    check_in(LexContext::Path, "'/a'", &["RAW_STRING '/a'"]);
}

#[test]
fn a_path_begins_with_a_slash_and_ends_with_a_segment() {
    rules(&["G-PATH", "R-2.7-P7"]);
    path("", " !LEX0031@1..1");
    path("a", " !LEX0031@1..2");
    path("éa/b", " !LEX0031@1..3");
    path(" /a", " !LEX0031@1..2");
    path("{a}", " !LEX0031@1..2");
    path("//a", " !LEX0031@1..2");
    path("/a//b", " !LEX0031@3..4");
    // A slash at the end is a mistake of its own (§2.7, Path strings).
    path("/a/", " !LEX0034@3..4");
    path("/{a}/b/", " !LEX0034@7..8");
    // Slashes in a row are one mistake, wherever they are.
    path("//", " !LEX0031@1..2");
    path("/a//", " !LEX0031@3..4");
    path("/a///b", " !LEX0031@3..4");
}

#[test]
fn a_parameter_fills_its_segment() {
    rules(&["G-segment", "R-2.7-P7"]);
    for bad in [
        "{}", "{A}", "{a b}", "{a", "{1}", "{a.}", "{.a}", "{a.b.c}", "{a..}", "{a....}", "{...}",
        "{a.b...}", "{ a }", "{let}", "{_}", "{a.B}", "{aB}", "{é}", "{{a}}", "{1 + 1}", "{A}b",
    ] {
        path(
            &format!("/{bad}"),
            &format!(" !LEX0032@2..{}", 2 + bad.len()),
        );
    }
    // A parameter with anything beside it, another one included.
    for bad in [
        "{a}b", "{a}{b}", "a{b}", "a-{b}-c", "{a...}b", "{a}}", "a{B}",
    ] {
        path(
            &format!("/{bad}"),
            &format!(" !LEX0035@2..{}", 2 + bad.len()),
        );
    }
    path("/x/a-{b}/c", " !LEX0035@4..9");
}

#[test]
fn a_segment_holds_no_character_of_a_url_or_of_a_string() {
    rules(&["G-literal_seg", "R-2.7-P7"]);
    for c in ["}", "?", "#", "\\", " ", "\t"] {
        path(&format!("/a{c}b"), " !LEX0033@3..4");
        path(&format!("/{c}"), " !LEX0033@2..3");
    }
    // One error for each segment: the first.
    path("/a?b#c", " !LEX0033@3..4");
    path("/a?{b}", " !LEX0033@3..4");
    // `\"` is no escape in a path: the quote ends it.
    check_in(
        LexContext::Path,
        "\"/a\\\"",
        &["PATH \"/a\\\" !LEX0033@3..4"],
    );
}

#[test]
fn every_bad_segment_of_a_path_is_reported() {
    rules(&["R-2.7-P7", "G-PATH", "G-segment", "R-29.1-3"]);
    path(
        "/a?b/{X}//c{d}/{e}/f g/",
        " !LEX0033@3..4 !LEX0032@6..9 !LEX0031@9..10 !LEX0035@11..15 !LEX0033@21..22 \
         !LEX0034@23..24",
    );
    // The part before the first slash has the error that it is there.
    path("a?/{X}", " !LEX0031@1..2 !LEX0032@4..7");
    path("a/", " !LEX0031@1..2 !LEX0034@2..3");
}

#[test]
fn a_mistake_in_a_literal_names_the_rule_that_rejects_it() {
    // A rejected program is known by the rules its diagnostics name
    // (§1.3(1)), so these are fixed as the tokens are.
    rules(&["R-2.7-1", "R-2.7-P7", "G-PATH", "G-segment", "R-29.1-2"]);
    for (ctx, src, rule) in [
        (LexContext::Code, r#""\q""#, "R-2.7-1"),
        (LexContext::Code, r#""\u{}""#, "R-2.7-1"),
        (LexContext::Code, r#""{}""#, "R-2.7-1"),
        (LexContext::Path, r#""a""#, "G-PATH"),
        (LexContext::Path, r#""/a//b""#, "G-PATH"),
        (LexContext::Path, r#""/{A}""#, "G-segment"),
        (LexContext::Path, r#""/a?b""#, "R-2.7-P7"),
        (LexContext::Path, r#""/a/""#, "R-2.7-P7"),
        (LexContext::Path, r#""/a{b}""#, "R-2.7-P7"),
        (LexContext::Path, r#""/{a}b""#, "R-2.7-P7"),
    ] {
        let named: Vec<_> = tokens_by(src, |_, _| ctx)
            .iter()
            .flat_map(|t| t.errors.iter().map(|e| e.code.rule()))
            .collect();
        assert_eq!(named, [rule], "{src}");
    }
}

#[test]
fn a_path_ends_with_its_line() {
    rules(&["R-2.7-P6"]);
    for end in ["\n", "\r\n"] {
        check_in(
            LexContext::Path,
            &format!("\"/a?{end}b"),
            &["PATH \"/a? !LEX0030@0..1", "LOWER b"],
        );
    }
    check_in(LexContext::Path, "\"/a", &["PATH \"/a !LEX0030@0..1"]);
    check_in(LexContext::Path, "\"", &["PATH \" !LEX0030@0..1"]);
    // The characters of §2.1 are errors of their own, in text order.
    check_in(
        LexContext::Path,
        "\"/\u{1}a?\u{2}\"",
        &["PATH \"/\u{1}a?\u{2}\" !LEX0002@2..3 !LEX0033@4..5 !LEX0002@5..6"],
    );
}
