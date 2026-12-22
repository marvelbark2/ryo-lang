//! §2.10 Markup: its tokens. The values of text runs are in `values`.

use ryo_syntax::SyntaxKind as K;
use ryo_syntax::lex::{is_raw_text_element, is_void_element, keeps_space};
use ryo_syntax::token::{LexContext, TokenFlags};

use crate::support::{check, check_in, codes, kinds, rules, shown, tokens, tokens_by};

/// The tokens of `inner` between a start tag `<p>` and its end tag.
#[track_caller]
fn content(inner: &str, expected: &[&str]) {
    let src = format!("<p>{inner}</p> x");
    let all = shown(&tokens(&src), &src);
    let n = all.len();
    assert_eq!(
        all[..3],
        ["TAG_START <", "HTML_NAME p", "TAG_END+content >"]
    );
    assert_eq!(all[3..n - 4], *expected, "in {src:?}");
    assert_eq!(
        all[n - 4..],
        ["END_TAG_START </", "HTML_NAME p", "TAG_END >", "LOWER x"],
        "in {src:?}"
    );
}

/// The tokens of `inner` in a tag after its name.
#[track_caller]
fn tag(inner: &str, expected: &[&str]) {
    let src = format!("<p{inner}/> x");
    let all = shown(&tokens(&src), &src);
    let n = all.len();
    assert_eq!(all[..2], ["TAG_START <", "HTML_NAME p"]);
    assert_eq!(all[2..n - 2], *expected, "in {src:?}");
    assert_eq!(all[n - 2..], ["TAG_SELF_CLOSE />", "LOWER x"], "in {src:?}");
}

#[test]
fn markup_begins_only_where_an_operand_is_expected() {
    rules(&["R-2.10-P1", "R-3.9-6"]);
    for ctx in [LexContext::Code, LexContext::Type, LexContext::Path] {
        check_in(ctx, "<p", &["LT <", "LOWER p"]);
        check_in(ctx, "<Card", &["LT <", "UPPER Card"]);
    }
    check_in(LexContext::Code, "<>", &["LT <", "GT >"]);
    check_in(LexContext::Operand, "<p", &["TAG_START <", "HTML_NAME p"]);
    check_in(LexContext::Operand, "<P", &["TAG_START <", "UPPER P"]);
    check_in(LexContext::Operand, "<>", &["FRAGMENT_START <>"]);
    // Any other `<` begins nothing: the grammar finds no operand there.
    for (src, expected) in [
        ("< p", ["LT <", "LOWER p"]),
        ("<1", ["LT <", "INT 1"]),
        ("<_a", ["LT <", "LOWER _a"]),
        ("<=a", ["LT_EQ <=", "LOWER a"]),
        ("</a", ["LT <", "SLASH /"]),
        ("<<", ["LT <", "LT <"]),
    ] {
        let t = tokens_by(src, |_, _| LexContext::Operand);
        assert_eq!(shown(&t, src)[..2], expected);
        assert!(t[0].errors.is_empty());
    }
}

#[test]
fn a_fragment_holds_content() {
    rules(&["R-2.10-P1", "R-2.10-T1-1"]);
    check(
        "<>a<></>{b}</> x",
        &[
            "FRAGMENT_START <>",
            "TEXT a",
            "FRAGMENT_START <>",
            "FRAGMENT_END </>",
            "L_BRACE+hole {",
            "LOWER b",
            "R_BRACE }",
            "FRAGMENT_END </>",
            "LOWER x",
        ],
    );
}

#[test]
fn an_elements_name_is_an_html_name() {
    rules(&["R-2.10-P2", "G-HTML_NAME", "R-2.10-1"]);
    for name in [
        "p",
        "h1",
        "my-element",
        "a-",
        "foreignObject",
        "let",
        "if",
        "x-1-B",
    ] {
        for src in [
            format!("<{name}>"),
            format!("<{name}/>"),
            format!("<{name} a>"),
        ] {
            let t = tokens(&src);
            assert_eq!(t[1].kind, K::HTML_NAME, "{src}");
            assert_eq!(&src[t[1].range.to_usize()], name);
            assert_eq!(codes(&src), [""; 0], "{src}");
        }
        let src = format!("<b></{name}>");
        assert_eq!(kinds(&src)[4], K::HTML_NAME, "{src}");
    }
    // A name with a letter first and a character no name holds is one token.
    for (name, kind) in [
        ("my_element", "HTML_NAME"),
        ("aé", "HTML_NAME"),
        ("a名-b", "HTML_NAME"),
        ("My-Card", "UPPER"),
        ("My_Card", "UPPER"),
        ("Aé", "UPPER"),
    ] {
        check(
            &format!("<{name} b />"),
            &[
                "TAG_START <",
                &format!("{kind} {name} !LEX0043@1..{}", 1 + name.len()),
                "ATTR_NAME b",
                "TAG_SELF_CLOSE />",
            ],
        );
    }
}

#[test]
fn a_components_name_is_an_upper_after_names() {
    rules(&["R-2.10-1"]);
    check(
        "<Card/>",
        &["TAG_START <", "UPPER Card", "TAG_SELF_CLOSE />"],
    );
    check(
        "<ui.forms.Field a></ui.forms.Field> x",
        &[
            "TAG_START <",
            "LOWER ui",
            "DOT .",
            "LOWER forms",
            "DOT .",
            "UPPER Field",
            "ATTR_NAME a",
            "TAG_END+content >",
            "END_TAG_START </",
            "LOWER ui",
            "DOT .",
            "LOWER forms",
            "DOT .",
            "UPPER Field",
            "TAG_END >",
            "LOWER x",
        ],
    );
    // A dotted name is of names, so words are words in it; a hyphen is not
    // of one. That it ends in an `UPPER` is the grammar's.
    check(
        "<match.my-ui.p>",
        &[
            "TAG_START <",
            "MATCH_KW match",
            "DOT .",
            "LOWER my-ui !LEX0043@7..12",
            "DOT .",
            "LOWER p",
            "TAG_END+content >",
        ],
    );
    // The parts touch: a name after white space is an attribute.
    check(
        "<ui. Card .a>",
        &[
            "TAG_START <",
            "LOWER ui",
            "DOT .",
            "ATTR_NAME Card",
            "ERROR_TOKEN .a !LEX0046@10..12",
            "TAG_END+content >",
        ],
    );
    // A component named like a raw or a void element holds text.
    for name in ["Script", "Br", "a.Style"] {
        let src = format!("<{name}><b></b></{name}> x");
        let t = tokens(&src);
        assert_eq!(codes(&src), [""; 0], "{src}");
        assert_eq!(t[t.len() - 2].kind, K::LOWER, "{src}");
    }
}

#[test]
fn white_space_and_lines_separate_attributes() {
    rules(&["R-2.10-2"]);
    check(
        "<\u{61}\n\tb\r\n  c = 'd' \n>",
        &[
            "TAG_START <",
            "HTML_NAME a",
            "ATTR_NAME b",
            "ATTR_NAME c",
            "EQ =",
            "RAW_STRING 'd'",
            "TAG_END+content >",
        ],
    );
    // An attribute that nothing separates from a value is an error.
    tag(
        " a=\"b\"c='d'e={f}g",
        &[
            "ATTR_NAME a",
            "EQ =",
            "STRING \"b\"",
            "ATTR_NAME c !LEX0045@8..9",
            "EQ =",
            "RAW_STRING 'd'",
            "ATTR_NAME e !LEX0045@13..14",
            "EQ =",
            "L_BRACE+hole {",
            "LOWER f",
            "R_BRACE }",
            "ATTR_NAME g !LEX0045@18..19",
        ],
    );
    tag(":a", &["ATTR_NAME :a !LEX0045@2..4"]);
}

#[test]
fn attribute_names() {
    rules(&["G-ATTR_NAME", "R-2.10-2"]);
    for name in [
        "a",
        "A",
        "_a",
        ":a",
        "@click",
        "x-on:click.prevent",
        "data-id",
        "a1",
        "viewBox",
        "@",
        "a-",
        "aria-label",
        "let",
        "a.",
        "_",
    ] {
        tag(&format!(" {name}"), &[&format!("ATTR_NAME {name}")]);
        tag(
            &format!(" {name}=\"\" b"),
            &[
                &format!("ATTR_NAME {name}"),
                "EQ =",
                "STRING \"\"",
                "ATTR_NAME b",
            ],
        );
    }
    // With a character outside ASCII it is one malformed name.
    for name in ["aé", "data-名-x", "@é"] {
        tag(
            &format!(" {name} b"),
            &[
                &format!("ATTR_NAME {name} !LEX0044@3..{}", 3 + name.len()),
                "ATTR_NAME b",
            ],
        );
    }
}

#[test]
fn an_attributes_value_is_a_string_or_a_hole() {
    rules(&["R-2.10-3"]);
    tag(
        " a=\"b{c}\\n\\q\" d='{e}\\' f={ g } {h}",
        &[
            "ATTR_NAME a",
            "EQ =",
            "STRING_START \"",
            "STRING_PART b",
            "L_BRACE+hole {",
            "LOWER c",
            "R_BRACE }",
            "STRING_PART \\n\\q !LEX0021@12..14",
            "STRING_END \"",
            "ATTR_NAME d",
            "EQ =",
            "RAW_STRING '{e}\\'",
            "ATTR_NAME f",
            "EQ =",
            "L_BRACE+hole {",
            "LOWER g",
            "R_BRACE }",
            "L_BRACE+hole {",
            "LOWER h",
            "R_BRACE }",
        ],
    );
    // A string's empty hole is the lexer's to report, a value's is not.
    assert_eq!(codes("<p a=\"{}\"/>"), ["LEX0023"]);
    assert_eq!(codes("<p a={}/>"), [""; 0]);
    // A tag of a literal is an attribute's name here.
    tag(" sql\"a\"", &["ATTR_NAME sql", "STRING \"a\""]);
}

#[test]
fn a_tag_ends_with_an_angle_bracket() {
    rules(&["R-2.10-P2", "R-2.10-T1-2"]);
    // A slash alone is an error, and the end of the file ends the tag too.
    check(
        "<p / >",
        &[
            "TAG_START <",
            "HTML_NAME p",
            "ERROR_TOKEN / !LEX0046@3..4",
            "TAG_END+content >",
        ],
    );
    check("<p a", &["TAG_START <", "HTML_NAME p", "ATTR_NAME a"]);
    check("<p", &["TAG_START <", "HTML_NAME p"]);
    // The end tag's name may stand apart; what is no name is kept for the
    // grammar.
    check(
        "<p></ p > x",
        &[
            "TAG_START <",
            "HTML_NAME p",
            "TAG_END+content >",
            "END_TAG_START </",
            "HTML_NAME p",
            "TAG_END >",
            "LOWER x",
        ],
    );
    let src = "<p>a</1 b=\"c\"> x";
    check(
        src,
        &[
            "TAG_START <",
            "HTML_NAME p",
            "TAG_END+content >",
            "TEXT a",
            "END_TAG_START </",
            "ERROR_TOKEN 1 !LEX0046@6..7",
            "ATTR_NAME b",
            "EQ =",
            "STRING \"c\"",
            "TAG_END >",
            "LOWER x",
        ],
    );
}

#[test]
fn an_end_tag_closes_the_innermost_element_whatever_its_name() {
    rules(&["R-2.10-T1-2", "R-3.7-2"]);
    let src = "<a><b></c></></d>";
    let t = tokens(src);
    let opens: Vec<bool> = t
        .iter()
        .filter(|t| t.kind == K::TAG_END)
        .map(|t| t.flags.contains(TokenFlags::OPENS_CONTENT))
        .collect();
    assert_eq!(opens, [true, true, false]);
    // `</>` closed `a`, so `</d>` is code.
    assert_eq!(
        t.iter().map(|t| t.kind).collect::<Vec<_>>()[9..],
        [K::FRAGMENT_END, K::LT, K::SLASH, K::LOWER, K::GT, K::EOF]
    );
}

#[test]
fn text_runs_to_a_tag_or_a_hole() {
    rules(&["R-2.10-P3", "R-2.10-T1-8", "R-2.10-P4"]);
    for text in [
        "a",
        " ",
        "\n  ",
        "&amp; & \"b\" 'c'",
        "// d /// e",
        "é 名 😀",
        "> /> -->",
        "\\",
        "\\n \\\\",
        "\\",
        "let x = 1",
    ] {
        let shown = text.replace('\n', "⏎");
        content(text, &[&format!("TEXT {shown}")]);
    }
}

#[test]
fn a_tag_in_text_opens_an_element() {
    rules(&["R-2.10-T1-1"]);
    content(
        "a<b>c</b><D/><>d</>",
        &[
            "TEXT a",
            "TAG_START <",
            "HTML_NAME b",
            "TAG_END+content >",
            "TEXT c",
            "END_TAG_START </",
            "HTML_NAME b",
            "TAG_END >",
            "TAG_START <",
            "UPPER D",
            "TAG_SELF_CLOSE />",
            "FRAGMENT_START <>",
            "TEXT d",
            "FRAGMENT_END </>",
        ],
    );
}

#[test]
fn a_comment_in_text_is_one_token() {
    rules(&["R-2.10-T1-3"]);
    for comment in [
        "<!---->",
        "<!-- a -->",
        "<!--<b>{c}\\{ -- - -> --->",
        "<!--\n-->",
        "<!--->-->",
        "<!--é-->",
    ] {
        let shown = comment.replace('\n', "⏎");
        content(
            &format!("a{comment}b"),
            &["TEXT a", &format!("COMMENT {shown}"), "TEXT b"],
        );
    }
    check(
        "<p><!-- a </p> --",
        &[
            "TAG_START <",
            "HTML_NAME p",
            "TAG_END+content >",
            "COMMENT <!-- a </p> -- !LEX0042@3..7",
        ],
    );
}

#[test]
fn a_hole_in_text_holds_code() {
    rules(&["R-2.10-T1-4"]);
    content(
        "a{ if b { <i/> } }c{}",
        &[
            "TEXT a",
            "L_BRACE+hole {",
            "IF_KW if",
            "LOWER b",
            "L_BRACE {",
            "TAG_START <",
            "HTML_NAME i",
            "TAG_SELF_CLOSE />",
            "R_BRACE }",
            "R_BRACE }",
            "TEXT c",
            "L_BRACE+hole {",
            "R_BRACE }",
        ],
    );
}

#[test]
fn escaped_braces_are_text() {
    rules(&["R-2.10-T1-5", "R-2.10-T1-6"]);
    content("\\{a\\}", &["TEXT \\{a\\}"]);
    content("a}b}}", &["TEXT a}b}}"]);
    // A backslash before one does not take its meaning away.
    content("\\\\{a", &["TEXT \\\\{a"]);
    // No other escape is one: a backslash is text.
    content(
        "\\n\\q\\u{a}",
        &["TEXT \\n\\q\\u", "L_BRACE+hole {", "LOWER a", "R_BRACE }"],
    );
}

#[test]
fn any_other_angle_bracket_in_text_is_an_error() {
    rules(&["R-2.10-T1-7"]);
    for after in [" b", "1", "=", "<b/>", "_a", "!", "!-", "é", "?"] {
        let src = format!("<p>a<{after}");
        let t = shown(&tokens(&src), &src);
        assert_eq!(t[3..5], ["TEXT a", "ERROR_TOKEN < !LEX0040@4..5"], "{src}");
    }
    content(
        "a < b",
        &["TEXT a ", "ERROR_TOKEN < !LEX0040@5..6", "TEXT  b"],
    );
    check(
        "<p><",
        &[
            "TAG_START <",
            "HTML_NAME p",
            "TAG_END+content >",
            "ERROR_TOKEN < !LEX0040@3..4",
        ],
    );
}

#[test]
fn a_document_type_is_an_error() {
    rules(&["R-2.10-P9"]);
    for doctype in ["<!doctype html>", "<!DOCTYPE html>"] {
        let rest = format!("TEXT {}", &doctype[1..]);
        content(doctype, &["ERROR_TOKEN < !LEX0041@3..4", &rest]);
    }
}

#[test]
fn the_text_of_a_script_or_style_is_raw() {
    rules(&["R-2.10-P7", "R-3.7-3"]);
    for name in ["script", "style"] {
        for raw in [
            "a",
            "{b}\\{ \"c\" // d",
            "if (a < b) { c() }",
            "<b></b><!-- x --></scrip></",
            "\n a { b: c }\n",
        ] {
            let src = format!("<{name} t=\"x\">{raw}</{name}>");
            let t = tokens(&src);
            let k: Vec<K> = t.iter().map(|t| t.kind).collect();
            assert_eq!(
                k,
                [
                    K::TAG_START,
                    K::HTML_NAME,
                    K::ATTR_NAME,
                    K::EQ,
                    K::STRING,
                    K::TAG_END,
                    K::RAW_TEXT,
                    K::END_TAG_START,
                    K::HTML_NAME,
                    K::TAG_END,
                    K::EOF
                ],
                "{src}"
            );
            assert_eq!(&src[t[6].range.to_usize()], raw);
            assert_eq!(codes(&src), [""; 0]);
        }
        // An empty body is no token, and `/>` has none.
        assert_eq!(kinds(&format!("<{name}></{name}>"))[3], K::END_TAG_START);
        check(
            &format!("<{name}/> x"),
            &[
                "TAG_START <",
                &format!("HTML_NAME {name}"),
                "TAG_SELF_CLOSE />",
                "LOWER x",
            ],
        );
        // One that is not closed runs to the end, for the grammar to report.
        check(
            &format!("<{name}>a </b>"),
            &[
                "TAG_START <",
                &format!("HTML_NAME {name}"),
                "TAG_END+content >",
                "RAW_TEXT a </b>",
            ],
        );
    }
}

#[test]
fn raw_text_ends_at_either_name_in_any_case() {
    rules(&["R-2.10-P7"]);
    for name in ["script", "style"] {
        for end in ["</script", "</style", "</SCRIPT", "</Style", "</scripts"] {
            let src = format!("<{name}>a{end}> x");
            check(
                &src,
                &[
                    "TAG_START <",
                    &format!("HTML_NAME {name}"),
                    "TAG_END+content >",
                    "RAW_TEXT a",
                    "END_TAG_START </",
                    &format!(
                        "{} {}",
                        if end.starts_with("</S") {
                            "UPPER"
                        } else {
                            "HTML_NAME"
                        },
                        &end[2..]
                    ),
                    "TAG_END >",
                    "LOWER x",
                ],
            );
        }
    }
    // The element is a script by its name, in any case after a small first
    // letter, never by an attribute.
    let src = "<sCRIPT type=\"text/template\"><b>{c}</script>";
    assert_eq!(kinds(src)[6], K::RAW_TEXT);
}

#[test]
fn void_elements_have_no_content() {
    rules(&["R-2.10-P8"]);
    for name in [
        "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source",
        "track", "wbr", "bR",
    ] {
        for end in [">", " >", "/>", " />", " a=\"b\">"] {
            let src = format!("<p>a<{name}{end}b</p> x");
            let t = tokens(&src);
            assert!(
                t.iter()
                    .filter(|t| t.kind == K::TAG_END)
                    .map(|t| t.flags.contains(TokenFlags::OPENS_CONTENT))
                    .eq(if end.contains('/') {
                        vec![true, false]
                    } else {
                        vec![true, false, false]
                    }),
                "{src}"
            );
            // What follows it is the text of `p`, and `x` is code again.
            let k = kinds(&src);
            assert_eq!(
                k[k.len() - 5..],
                [
                    K::TEXT,
                    K::END_TAG_START,
                    K::HTML_NAME,
                    K::TAG_END,
                    K::LOWER
                ]
            );
        }
    }
    // Any other element has content.
    for name in ["p", "brx", "colgroup", "textarea", "param", "images"] {
        let src = format!("<{name}>");
        assert_eq!(tokens(&src)[2].flags, TokenFlags::OPENS_CONTENT, "{src}");
    }
}

#[test]
fn the_end_tag_of_a_void_element_closes_nothing() {
    rules(&["R-2.10-P8"]);
    for name in ["br", "input", "bR"] {
        // The element around it is open still, and its text goes on.
        content(
            &format!("a</{name}>it's"),
            &[
                "TEXT a",
                "END_TAG_START </",
                &format!("HTML_NAME {name}"),
                "TAG_END+content >",
                "TEXT it's",
            ],
        );
        // So is a fragment, which its own end closes afterwards.
        let k = kinds(&format!("<></{name} ></> x"));
        assert_eq!(k[k.len() - 2..], [K::FRAGMENT_END, K::LOWER], "{name}");
    }
    // The end tag of any other name closes the innermost element.
    for name in ["b", "BR", "a.br", "brx"] {
        let src = format!("<p>a</{name}>b");
        let t = tokens(&src);
        assert_eq!(t[t.len() - 3].flags, TokenFlags::NONE, "{src}");
        assert_eq!(t[t.len() - 2].kind, K::LOWER, "{src}");
    }
}

#[test]
fn the_elements_that_differ_are_those_the_lexer_reads_so() {
    rules(&["R-2.10-P6", "R-2.10-P7", "R-2.10-P8"]);
    let void = [
        "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source",
        "track", "wbr", "bR",
    ];
    let raw = ["script", "style", "sCRIPT"];
    let kept = ["pre", "textarea", "pRE"];
    let others = ["p", "brx", "title", "x-script", "Br", "Script", "Pre", ""];
    for name in void.iter().chain(&raw).chain(&kept).chain(&others) {
        assert_eq!(is_void_element(name), void.contains(name), "{name}");
        assert_eq!(is_raw_text_element(name), raw.contains(name), "{name}");
        assert_eq!(keeps_space(name), kept.contains(name), "{name}");
        if name.is_empty() {
            continue;
        }
        // As the lexer reads what follows the start tag.
        let src = format!("<{name}><b>");
        let t = tokens(&src);
        let opens = t[2].flags.contains(TokenFlags::OPENS_CONTENT);
        assert_eq!(!opens, void.contains(name), "{src}");
        assert_eq!(t[3].kind == K::RAW_TEXT, raw.contains(name), "{src}");
    }
}

#[test]
fn code_goes_on_after_markup() {
    rules(&["R-2.10-P1"]);
    check(
        "let a = <p>b</p> // c\nf(<br>, <D/>) < e",
        &[
            "LET_KW let",
            "LOWER a",
            "EQ =",
            "TAG_START <",
            "HTML_NAME p",
            "TAG_END+content >",
            "TEXT b",
            "END_TAG_START </",
            "HTML_NAME p",
            "TAG_END >",
            "LOWER f",
            "L_PAREN (",
            "TAG_START <",
            "HTML_NAME br",
            "TAG_END >",
            "COMMA ,",
            "TAG_START <",
            "UPPER D",
            "TAG_SELF_CLOSE />",
            "R_PAREN )",
            "LT <",
            "LOWER e",
        ],
    );
}
