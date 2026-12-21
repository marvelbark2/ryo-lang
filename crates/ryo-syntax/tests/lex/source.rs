//! §2.1 Source text, §2.2 Lexical modes, §2.3 Comments.

use ryo_syntax::SyntaxKind as K;
use ryo_syntax::lex::Lexer;
use ryo_syntax::token::{LexContext, TokenSource};
use ryo_syntax::tree::is_trivia;

use crate::support::{check, check_everywhere, check_in, codes, kinds, rules, tokens, tokens_by};

/// The control characters of §2.1(3).
fn controls() -> impl Iterator<Item = char> {
    ('\0'..='\u{1f}')
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .chain(['\u{7f}'])
}

#[test]
fn a_mark_left_in_the_text_is_rejected() {
    rules(&["R-2.1-1"]);
    // The loader drops one mark at the start; any other is the lexer's.
    check_everywhere(
        "\u{feff}let x",
        &[
            "ERROR_TOKEN \u{feff} !LEX0003@0..3",
            "LET_KW let",
            "LOWER x",
        ],
    );
    check(
        "a\u{feff}b",
        &["LOWER a", "ERROR_TOKEN \u{feff} !LEX0003@1..4", "LOWER b"],
    );
    // In a string it is a character like any other.
    check("\"\u{feff}\"", &["STRING \"\u{feff}\""]);
}

#[test]
fn a_loaded_file_reads_without_its_mark() {
    rules(&["R-2.1-1"]);
    let mut db = ryo_base::SourceDb::new();
    let once = db.add("a.ryo", "let").expect("a file");
    assert_eq!(tokens(db.file(once).text())[0].kind, K::LET_KW);
}

#[test]
fn a_message_repeats_a_long_run_in_part() {
    // Each malformed run is as long as the file; its error covers it all.
    let n = 100_000;
    let (ascii, wide) = ("aB".repeat(n), "é".repeat(n));
    for (ctx, before, run, after, code) in [
        (LexContext::Code, "", ascii.clone(), "", "LEX0004"),
        (LexContext::Code, "", format!("A_{ascii}"), "", "LEX0004"),
        (LexContext::Code, "", wide.clone(), "", "LEX0005"),
        (LexContext::Code, "", format!("a{wide}"), "", "LEX0005"),
        (LexContext::Code, "", "1_".repeat(n), "", "LEX0010"),
        (LexContext::Code, "", "a".repeat(n), "\"\"", "LEX0027"),
        (
            LexContext::Code,
            "\"",
            format!("\\u{{{ascii}}}"),
            "\"",
            "LEX0022",
        ),
        (
            LexContext::Path,
            "\"/",
            format!("{{{ascii}}}"),
            "\"",
            "LEX0032",
        ),
        (
            LexContext::Operand,
            "<",
            format!("a_{ascii}"),
            ">",
            "LEX0043",
        ),
        (
            LexContext::Operand,
            "<a ",
            format!("a{wide}"),
            ">",
            "LEX0044",
        ),
        (
            LexContext::Operand,
            "<a b='c'",
            ascii.clone(),
            ">",
            "LEX0045",
        ),
        (LexContext::Operand, "<a ", wide.clone(), ">", "LEX0005"),
    ] {
        let src = format!("{before}{run}{after}");
        let errors: Vec<_> = tokens_by(&src, |_, _| ctx)
            .into_iter()
            .flat_map(|t| t.errors)
            .collect();
        assert_eq!(errors.len(), 1, "{code}");
        assert_eq!(errors[0].code.id(), code);
        assert_eq!(&src[errors[0].range.to_usize()], run, "{code}");
        let length = errors[0].message.chars().count();
        assert!(length < 250, "{code}: a message of {length} characters");
        assert!(errors[0].message.contains('…'), "{code}");
    }
}

#[test]
fn lines_end_at_a_line_feed_alone_or_after_a_return() {
    rules(&["R-2.1-2"]);
    for src in ["a\nb", "a\r\nb", "a \t\r\n\n\r\n b"] {
        let t = tokens(src);
        assert_eq!(kinds(src), [K::LOWER, K::LOWER], "{src:?}");
        assert!(t[1].line_end_in_gap(src));
        assert!(codes(src).is_empty(), "{src:?}");
    }
}

#[test]
fn a_lone_return_is_an_error_in_every_mode() {
    rules(&["R-2.1-2"]);
    check_everywhere(
        "a\rb",
        &["LOWER a", "ERROR_TOKEN ␍ !LEX0001@1..2", "LOWER b"],
    );
    // The first of two returns is alone, the second is not.
    check_everywhere(
        "a\r\r\nb",
        &["LOWER a", "ERROR_TOKEN ␍ !LEX0001@1..2", "LOWER b"],
    );
    check_everywhere("a\r", &["LOWER a", "ERROR_TOKEN ␍ !LEX0001@1..2"]);
    // Inside a token it keeps the token's kind.
    check("\"a\rb\r\nc\"", &["STRING \"a␍b␍⏎c\" !LEX0001@2..3"]);
    check("'a\rb'", &["RAW_STRING 'a␍b' !LEX0001@2..3"]);
    check("re\"a\r\"", &["REGEX re\"a␍\" !LEX0001@4..5"]);
    check("cron\"\r\"", &["CRON cron\"␍\" !LEX0001@5..6"]);
    check(
        "\"{a}\r{\r}\"",
        &[
            "STRING_START \"",
            "L_BRACE+hole {",
            "LOWER a",
            "R_BRACE }",
            "STRING_PART ␍ !LEX0001@4..5",
            "L_BRACE+hole {",
            "ERROR_TOKEN ␍ !LEX0001@6..7",
            "R_BRACE }",
            "STRING_END \"",
        ],
    );
    check(
        "<p\r>\r<!--\r--></p>",
        &[
            "TAG_START <",
            "HTML_NAME p",
            "ERROR_TOKEN ␍ !LEX0001@2..3",
            "TAG_END+content >",
            "TEXT ␍ !LEX0001@4..5",
            "COMMENT <!--␍--> !LEX0001@9..10",
            "END_TAG_START </",
            "HTML_NAME p",
            "TAG_END >",
        ],
    );
    check(
        "<style>\r</style>",
        &[
            "TAG_START <",
            "HTML_NAME style",
            "TAG_END+content >",
            "RAW_TEXT ␍ !LEX0001@7..8",
            "END_TAG_START </",
            "HTML_NAME style",
            "TAG_END >",
        ],
    );
    check_in(
        LexContext::Path,
        "\"/a\rb\"",
        &["PATH \"/a␍b\" !LEX0001@3..4"],
    );
}

#[test]
fn a_lone_return_cuts_a_comment() {
    rules(&["R-2.1-2", "R-2.3-1"]);
    // One error covers the rest of the line, which is not read as code.
    let src = "a // b\rc \"d\r e\u{1}\r\nf";
    check_everywhere(
        src,
        &[
            "LOWER a",
            "ERROR_TOKEN ␍c \"d␍ e\u{1} !LEX0001@6..15",
            "LOWER f",
        ],
    );
    let t = tokens(src);
    assert_eq!(&src[t[1].gap.to_usize()], " // b");
    assert_eq!(&src[t[2].gap.to_usize()], "\r\n");
    check_everywhere("/// a\rb", &["ERROR_TOKEN ␍b !LEX0001@5..7"]);
}

#[test]
fn control_characters_are_errors_in_every_mode() {
    rules(&["R-2.1-3"]);
    assert_eq!(controls().count(), 30);
    for c in controls() {
        let error = format!("ERROR_TOKEN {c}");
        check_everywhere(
            &format!("a{c}b"),
            &["LOWER a", &format!("{error} !LEX0002@1..2"), "LOWER b"],
        );
        check(
            &format!("\"a{c}\""),
            &[&format!("STRING \"a{c}\" !LEX0002@2..3")],
        );
        check(
            &format!("'a{c}'"),
            &[&format!("RAW_STRING 'a{c}' !LEX0002@2..3")],
        );
        check(
            &format!("re\"{c}\""),
            &[&format!("REGEX re\"{c}\" !LEX0002@3..4")],
        );
        check(
            &format!("cron\"{c}\""),
            &[&format!("CRON cron\"{c}\" !LEX0002@5..6")],
        );
        check(
            &format!("<p {c}>{c}<!--{c}-->{{{c}}}</p>"),
            &[
                "TAG_START <",
                "HTML_NAME p",
                &format!("{error} !LEX0002@3..4"),
                "TAG_END+content >",
                &format!("TEXT {c} !LEX0002@5..6"),
                &format!("COMMENT <!--{c}--> !LEX0002@10..11"),
                "L_BRACE+hole {",
                &format!("{error} !LEX0002@15..16"),
                "R_BRACE }",
                "END_TAG_START </",
                "HTML_NAME p",
                "TAG_END >",
            ],
        );
        check(
            &format!("<script>{c}</script>"),
            &[
                "TAG_START <",
                "HTML_NAME script",
                "TAG_END+content >",
                &format!("RAW_TEXT {c} !LEX0002@8..9"),
                "END_TAG_START </",
                "HTML_NAME script",
                "TAG_END >",
            ],
        );
        check_in(
            LexContext::Path,
            &format!("\"/{c}\""),
            &[&format!("PATH \"/{c}\" !LEX0002@2..3")],
        );
    }
}

#[test]
fn a_control_character_in_a_comment_goes_to_the_next_token() {
    rules(&["R-2.1-3", "R-2.3-1"]);
    let src = "a // \u{1}\n/// \u{7f}\n \"\\q\" // \u{2}";
    check(
        src,
        &[
            "LOWER a",
            "STRING \"\\q\" !LEX0002@5..6 !LEX0002@11..12 !LEX0021@15..17",
            "EOF !LEX0002@22..23",
        ],
    );
    for t in tokens(src) {
        assert!(is_trivia(&src[t.gap.to_usize()]), "{t:?}");
    }
}

#[test]
fn only_two_characters_are_white_space() {
    rules(&["R-2.1-4"]);
    let src = " \t a\t \tb  ";
    let t = tokens(src);
    assert_eq!(kinds(src), [K::LOWER, K::LOWER]);
    assert_eq!(&src[t[0].gap.to_usize()], " \t ");
    assert_eq!(&src[t[1].gap.to_usize()], "\t \t");
    assert_eq!(&src[t[2].gap.to_usize()], "  ");
    // It has no other meaning.
    assert_eq!(kinds("a+b"), kinds("a \t + \t b"));
    // No other character is white space.
    for c in ['\u{a0}', '\u{2003}', '\u{3000}', '\u{85}', '\u{2028}'] {
        let end = 1 + c.len_utf8();
        check_everywhere(
            &format!("a{c}b"),
            &[
                "LOWER a",
                &format!("ERROR_TOKEN {c} !LEX0003@1..{end}"),
                "LOWER b",
            ],
        );
    }
    // In strings and markup text it is text.
    check("\" \t\"", &["STRING \" \t\""]);
    check(
        "<p> \t</p>",
        &[
            "TAG_START <",
            "HTML_NAME p",
            "TAG_END+content >",
            "TEXT  \t",
            "END_TAG_START </",
            "HTML_NAME p",
            "TAG_END >",
        ],
    );
}

#[test]
fn the_caller_chooses_the_mode_and_no_name_does() {
    rules(&["R-2.2-P1"]);
    // The same characters in three contexts.
    check_in(LexContext::Code, "<b>", &["LT <", "LOWER b", "GT >"]);
    check_in(
        LexContext::Operand,
        "<b>",
        &["TAG_START <", "HTML_NAME b", "TAG_END+content >"],
    );
    check_in(LexContext::Path, "\"/{a}\"", &["PATH \"/{a}\""]);
    // A name written before changes nothing.
    for name in ["html", "get", "group", "type", "script"] {
        let src = format!("{name} <b");
        check_in(
            LexContext::Type,
            &src,
            &[&format!("LOWER {name}"), "LT <", "LOWER b"],
        );
    }
}

#[test]
fn code_mode_reads_the_tokens_of_code() {
    rules(&["R-2.2-T1-1"]);
    check(
        "let x = f(1) // c\n",
        &[
            "LET_KW let",
            "LOWER x",
            "EQ =",
            "LOWER f",
            "L_PAREN (",
            "INT 1",
            "R_PAREN )",
        ],
    );
    // One character that begins none of them is one error.
    for c in ['#', '@', '$', '^', '~', '`', '\\', '&', '€', '→', '😀'] {
        check_everywhere(
            &format!("a {c} b"),
            &[
                "LOWER a",
                &format!("ERROR_TOKEN {c} !LEX0003@2..{}", 2 + c.len_utf8()),
                "LOWER b",
            ],
        );
    }
    check_everywhere(
        "##",
        &["ERROR_TOKEN # !LEX0003@0..1", "ERROR_TOKEN # !LEX0003@1..2"],
    );
}

#[test]
fn string_mode_reads_holes_escapes_and_the_quote() {
    rules(&["R-2.2-T1-2"]);
    for (open, start) in [
        ("\"", "STRING_START \""),
        ("sql\"", "SQL_START sql\""),
        ("sh\"", "SH_START sh\""),
    ] {
        check(
            &format!("{open}a\\\"{{b}} // c\""),
            &[
                start,
                "STRING_PART a\\\"",
                "L_BRACE+hole {",
                "LOWER b",
                "R_BRACE }",
                "STRING_PART  // c",
                "STRING_END \"",
            ],
        );
    }
}

#[test]
fn tag_mode_reads_names_and_values() {
    rules(&["R-2.2-T1-3"]);
    check(
        "<a href=\"/\" let='x' data-n={1} />",
        &[
            "TAG_START <",
            "HTML_NAME a",
            "ATTR_NAME href",
            "EQ =",
            "STRING \"/\"",
            "ATTR_NAME let",
            "EQ =",
            "RAW_STRING 'x'",
            "ATTR_NAME data-n",
            "EQ =",
            "L_BRACE+hole {",
            "INT 1",
            "R_BRACE }",
            "TAG_SELF_CLOSE />",
        ],
    );
    // What begins none of them is an error: a run of name characters whole,
    // any other character alone.
    check(
        "<a 1px=(é -x /x>",
        &[
            "TAG_START <",
            "HTML_NAME a",
            "ERROR_TOKEN 1px !LEX0046@3..6",
            "EQ =",
            "ERROR_TOKEN ( !LEX0046@7..8",
            "ERROR_TOKEN é !LEX0005@8..10",
            "ERROR_TOKEN -x !LEX0046@11..13",
            "ERROR_TOKEN / !LEX0046@14..15",
            "ATTR_NAME x",
            "TAG_END+content >",
        ],
    );
}

#[test]
fn text_mode_stops_at_tags_and_holes_only() {
    rules(&["R-2.2-T1-4"]);
    check(
        "<p>a \"b\" 'c' // d = > {x}</p> // e",
        &[
            "TAG_START <",
            "HTML_NAME p",
            "TAG_END+content >",
            "TEXT a \"b\" 'c' // d = > ",
            "L_BRACE+hole {",
            "LOWER x",
            "R_BRACE }",
            "END_TAG_START </",
            "HTML_NAME p",
            "TAG_END >",
        ],
    );
}

#[test]
fn raw_text_ends_at_its_terminator_only() {
    rules(&["R-2.2-T1-5"]);
    check("'{\\\"// <b>'", &["RAW_STRING '{\\\"// <b>'"]);
    check("re\"{'\\d// <b>\"", &["REGEX re\"{'\\d// <b>\""]);
    check("cron\"{'\\ // <b>\"", &["CRON cron\"{'\\ // <b>\""]);
    for name in ["script", "style"] {
        check(
            &format!("<{name}>{{\"'\\ // <b> }}</{name}>"),
            &[
                "TAG_START <",
                &format!("HTML_NAME {name}"),
                "TAG_END+content >",
                "RAW_TEXT {\"'\\ // <b> }",
                "END_TAG_START </",
                &format!("HTML_NAME {name}"),
                "TAG_END >",
            ],
        );
    }
}

#[test]
fn a_hole_is_code_up_to_the_brace_that_matches() {
    rules(&["R-2.2-P2"]);
    // Every brace of code counts: `{`, `.{` and those of nested holes.
    check(
        "\"{ {a} b.{c} \"}{d}\" }}\"",
        &[
            "STRING_START \"",
            "L_BRACE+hole {",
            "L_BRACE {",
            "LOWER a",
            "R_BRACE }",
            "LOWER b",
            "DOT_L_BRACE .{",
            "LOWER c",
            "R_BRACE }",
            "STRING_START \"",
            "STRING_PART }",
            "L_BRACE+hole {",
            "LOWER d",
            "R_BRACE }",
            "STRING_END \"",
            "R_BRACE }",
            "STRING_PART }",
            "STRING_END \"",
        ],
    );
    // The same in markup, in a value and in text; a brace in a comment or a
    // raw string is none.
    check(
        "<a b={{}}>{'}' // }\n}</a>",
        &[
            "TAG_START <",
            "HTML_NAME a",
            "ATTR_NAME b",
            "EQ =",
            "L_BRACE+hole {",
            "L_BRACE {",
            "R_BRACE }",
            "R_BRACE }",
            "TAG_END+content >",
            "L_BRACE+hole {",
            "RAW_STRING '}'",
            "R_BRACE }",
            "END_TAG_START </",
            "HTML_NAME a",
            "TAG_END >",
        ],
    );
    // Outside every hole a `}` closes nothing of the lexer's.
    check("}} a", &["R_BRACE }", "R_BRACE }", "LOWER a"]);
}

#[test]
fn comments_are_trivia_of_code_alone() {
    rules(&["R-2.3-1"]);
    let src = "a// b \" { <c>\n// d\r\n b //";
    let t = tokens(src);
    assert_eq!(kinds(src), [K::LOWER, K::LOWER]);
    assert_eq!(&src[t[1].gap.to_usize()], "// b \" { <c>\n// d\r\n ");
    assert_eq!(&src[t[2].gap.to_usize()], " //");
    // In a string, in text and in a tag it is none.
    check("\"// a\"", &["STRING \"// a\""]);
    check(
        "<a // b>// c</a>",
        &[
            "TAG_START <",
            "HTML_NAME a",
            "ERROR_TOKEN / !LEX0046@3..4",
            "ERROR_TOKEN / !LEX0046@4..5",
            "ATTR_NAME b",
            "TAG_END+content >",
            "TEXT // c",
            "END_TAG_START </",
            "HTML_NAME a",
            "TAG_END >",
        ],
    );
    // In a hole of any of them it is one again.
    check(
        "\"{// }\na}\"",
        &[
            "STRING_START \"",
            "L_BRACE+hole {",
            "LOWER a",
            "R_BRACE }",
            "STRING_END \"",
        ],
    );
    // A division after a slash is not `//`; two slashes always are.
    check("a / / b", &["LOWER a", "SLASH /", "SLASH /", "LOWER b"]);
}

#[test]
fn documentation_comments_stay_in_the_gap() {
    rules(&["R-2.3-2"]);
    // The parser core makes `DOC` tokens of them (see `parser`).
    let src = "/// a\n/// b\nfn /// c\nf";
    let t = tokens(src);
    assert_eq!(kinds(src), [K::FN_KW, K::LOWER]);
    assert_eq!(&src[t[0].gap.to_usize()], "/// a\n/// b\n");
    assert_eq!(&src[t[1].gap.to_usize()], " /// c\n");
}

#[test]
fn a_slash_and_a_star_open_no_comment() {
    rules(&["R-2.3-3"]);
    check(
        "/* a */",
        &["SLASH /", "STAR *", "LOWER a", "STAR *", "SLASH /"],
    );
}

#[test]
fn a_file_of_more_than_four_mebibytes_is_read() {
    rules(&["R-1.4-T1-1"]);
    let line = "let total = price * 2 + \"{name}: {count}\" // x\n";
    let src = line.repeat(5 * 1024 * 1024 / line.len());
    assert!(src.len() > 4 * 1024 * 1024);
    let mut lexer = Lexer::new(&src);
    let mut count = 0;
    loop {
        let t = lexer.next_token(LexContext::Code);
        assert!(t.errors.is_empty());
        if t.kind == K::EOF {
            break;
        }
        count += 1;
    }
    assert_eq!(count, 16 * src.lines().count());
}
