use crate::common::check::{P, errors, parse_as, parse_file};
use crate::common::{root, shape_of};
use ryo_base::codes;
use ryo_syntax::SyntaxKind as K;
use ryo_syntax::kinds::TokenSet;
use ryo_syntax::parse::recover::{self, List, Sep};
use ryo_syntax::token::LexContext;

/// The shape and the errors of `text` as `f` parses it.
fn run(text: &str, f: impl FnOnce(&mut P<'_>)) -> (String, Vec<(&'static str, String)>) {
    let parse = parse_as(text, |p| {
        f(p);
        true
    });
    assert_eq!(parse.syntax().full_text(), text, "the text is kept");
    (shape_of(&parse.syntax()), errors(&parse))
}

fn owned<'a>(errors: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    errors
        .iter()
        .map(|(rule, at)| (*rule, at.as_str()))
        .collect()
}

#[test]
fn a_name_that_cannot_be_one_is_reported_by_its_rule_and_taken() {
    for (text, kind, rule) in [
        ("if", K::LOWER, "R-2.5-1"),
        ("it", K::UPPER, "R-2.5-1"),
        ("_", K::LOWER, "R-2.4-1"),
        ("User", K::LOWER, "R-2.4-3"),
        ("user", K::UPPER, "R-2.4-3"),
    ] {
        let (shape, found) = run(text, |p| assert!(recover::name(p, kind), "{text}"));
        assert_eq!(owned(&found), [(rule, text)]);
        assert!(shape.starts_with("PROGRAM[ERROR["), "{shape}");
    }
    let (_, found) = run("1", |p| {
        assert!(!recover::name(p, K::LOWER));
        p.bump();
    });
    assert_eq!(owned(&found), [("G-program", "1")]);
}

/// §2.5(1) allows a reserved word after `.` and `?.`, so where the grammar
/// does not, that rule is not the one it breaks.
#[test]
fn a_reserved_word_after_a_dot_breaks_the_grammar_alone() {
    for (text, rule) in [
        (".if", "G-program"),
        ("?.if", "G-program"),
        ("...if", "R-2.5-1"),
        (".User", "R-2.4-3"),
        ("._", "R-2.4-1"),
    ] {
        let (_, found) = run(text, |p| {
            p.bump();
            assert!(recover::name(p, K::LOWER), "{text}");
        });
        let at = text.trim_start_matches(['.', '?']);
        assert_eq!(owned(&found), [(rule, at)]);
    }
}

#[test]
fn a_label_is_any_word_and_no_other_name() {
    for text in ["name", "if", "it", "index"] {
        let (_, found) = run(text, |p| assert!(recover::label(p), "{text}"));
        assert_eq!(owned(&found), [], "{text}");
    }
    for (text, rule) in [("Name", "R-2.4-3"), ("_", "R-2.4-1")] {
        let (shape, found) = run(text, |p| assert!(recover::label(p), "{text}"));
        assert_eq!(owned(&found), [(rule, text)]);
        assert!(shape.starts_with("PROGRAM[ERROR["), "{shape}");
    }
    let (_, found) = run("1", |p| {
        assert!(!recover::label(p));
        p.bump();
    });
    assert_eq!(owned(&found), [("G-program", "1")]);
}

#[test]
fn a_string_that_touches_a_word_is_one_error_and_still_the_string() {
    // The lexer has reported a name before a double quote: one report.
    for (text, at) in [
        ("else\"a\"", "\"a\""),
        ("_\"a\"", "\"a\""),
        ("test\"a\"", "test"),
        ("name\"a\"", "name"),
    ] {
        let (_, found) = run(text, |p| {
            if !p.at(K::STRING) {
                p.bump();
            }
            assert!(recover::expect(p, K::STRING), "{text}");
        });
        assert_eq!(owned(&found), [("R-2.7-P4", at)], "{text}");
    }
    // Any word before a single quote, and where no string can stand.
    for text in ["else'a'", "name'a'", "Name'a'", "test'a'", "sql'a'"] {
        let (_, found) = run(text, |p| {
            p.bump();
            assert!(!recover::expect(p, K::STRING));
            p.bump();
        });
        assert_eq!(owned(&found), [("R-2.7-P4", "'a'")], "{text}");
    }
    // Not after a space, a line or a token that is no word, nor in a tag.
    for text in ["else 'a'", "else // b\n'a'", "('a'", "1'a'"] {
        let (_, found) = run(text, |p| {
            p.bump();
            recover::apart(p);
            p.bump();
        });
        assert_eq!(owned(&found), [], "{text}");
    }
    let (_, found) = run("<a b'c'/>", |p| {
        p.set_context(LexContext::Operand);
        while !p.at(K::RAW_STRING) {
            p.bump();
        }
        recover::expected(p, "`=`");
        while !p.at_eof() {
            p.bump();
        }
    });
    assert_eq!(owned(&found), [("G-program", "'c'")]);
}

#[test]
fn an_error_that_stands_is_not_reported_again() {
    let (_, found) = run("a b", |p| {
        recover::report(p, codes::PAR0006, "first");
        recover::expected(p, "second");
        p.bump();
        recover::expected(p, "third");
        p.bump();
    });
    assert_eq!(owned(&found), [("R-2.5-P2", "a"), ("G-program", "b")]);
    // The lexer has reported the name, which is no token of the grammar.
    let (_, found) = run("let MAX_SIZE = 1", |p| {
        p.bump();
        assert!(!recover::name(p, K::LOWER));
        assert!(p.eat(K::EQ));
        p.bump();
    });
    assert_eq!(owned(&found), [("R-2.4-2", "MAX_SIZE")]);
    // The file ends inside the string, and the lexer has said so.
    let (_, found) = run("\"a{b}", |p| {
        while !p.at_eof() {
            p.bump();
        }
        assert!(!recover::expect(p, K::STRING_END));
    });
    assert_eq!(found.len(), 1, "{found:?}");
}

/// A literal or comment that is not closed has taken with it whatever was to
/// close the brackets around it.
#[test]
fn what_an_unclosed_literal_has_taken_is_not_reported_as_missing() {
    for (text, rule) in [
        ("(\"a)", "R-2.7-P1"),
        ("('a)", "R-2.7-P2"),
        ("(re\"a)", "R-2.7-T2-3"),
        ("(cron\"a)", "R-2.7-T2-4"),
        ("(<p>a<!-- b</p>)", "R-2.10-T1-3"),
    ] {
        let (_, found) = run(text, |p| {
            p.set_context(LexContext::Operand);
            while !p.at_eof() {
                p.bump();
            }
            assert!(!recover::close(p, K::R_PAREN));
        });
        assert_eq!(found.len(), 1, "{text}: {found:?}");
        assert_eq!(found[0].0, rule, "{text}");
    }
    // Another mistake in a literal takes nothing with it.
    let (_, found) = run("(\"\\q\"", |p| {
        p.bump();
        p.bump();
        assert!(!recover::close(p, K::R_PAREN));
    });
    assert_eq!(owned(&found), [("R-2.7-1", "\\q"), ("G-program", "")]);
}

#[test]
fn a_rejected_name_stands_in_and_nothing_else_does() {
    // Whether a name stands in where the text begins, and one token on.
    for (text, first, second) in [
        ("myVar(a)", true, false),
        ("MAX_SIZE", true, false),
        ("caf\u{e9} + 1", true, false),
        ("a myVar", false, true),
        ("$ a", false, false),
        // A wrong tag: the literal is what stands here.
        ("tag\"a\"", false, false),
        ("", false, false),
    ] {
        run(text, |p| {
            let m = p.start();
            assert_eq!(recover::stood_in(p), first, "{text}");
            assert_eq!(recover::stood_in(p), first, "{text}, asked again");
            p.bump();
            assert_eq!(recover::stood_in(p), second, "{text}, one token on");
            m.abandon(p);
        });
    }
}

/// §2.9: a rejected name ends its line as the name it stands for would, so
/// that the next line is judged for itself. A character that begins no token
/// ends none.
#[test]
fn a_rejected_name_ends_its_line() {
    let read = |text: &str| {
        run(text, |p| {
            while !p.at_eof() {
                p.bump();
            }
        })
        .0
    };
    for name in ["myVar", "MAX_SIZE", "caf\u{e9}"] {
        for (text, shape) in [
            ("a = NAME\nb", "LOWER EQ ERROR_TOKEN NEWLINE LOWER"),
            ("NAME\nb", "ERROR_TOKEN NEWLINE LOWER"),
            ("a + NAME // c\nb", "LOWER PLUS ERROR_TOKEN NEWLINE LOWER"),
            // Not where a name ends none: before a `.`, in parentheses.
            ("a = NAME\n  .b", "LOWER EQ ERROR_TOKEN DOT LOWER"),
            ("(NAME\nb)", "L_PAREN ERROR_TOKEN LOWER R_PAREN"),
        ] {
            let text = text.replace("NAME", name);
            assert_eq!(read(&text), format!("PROGRAM[{shape} EOF]"), "{text}");
        }
    }
    assert_eq!(read("a = $\nb"), "PROGRAM[LOWER EQ ERROR_TOKEN LOWER EOF]");
}

#[test]
fn after_skipped_text_the_next_token_consumed_ends_the_silence() {
    let (shape, found) = run("(1 2) 3 4", |p| {
        p.bump();
        recover::expected(p, "a name");
        assert!(recover::skip(p, TokenSet::default()));
        recover::expected(p, "nothing, for the mistake is known");
        p.bump();
        recover::expected(p, "a second mistake");
        recover::bump_error(p);
        recover::expected(p, "nothing");
        p.bump();
    });
    assert_eq!(
        shape,
        "PROGRAM[L_PAREN ERROR[INT INT] R_PAREN ERROR[INT] INT EOF]"
    );
    assert_eq!(owned(&found), [("G-program", "1"), ("G-program", "3")]);
}

#[test]
fn skipping_keeps_to_the_brackets_and_reads_markup_as_markup() {
    let commas = TokenSet::new(&[K::COMMA]);
    for (text, rest) in [
        ("a (b, c) d, e", ", e"),
        ("a + <p>it's, {b, c}</p>, d", ", d"),
        ("\"a, {b, c}\" d\ne", "\ne"),
        ("a { b; c\n d } e; f", "; f"),
        ("a", ""),
        // The end tag of a void element closes nothing, so nothing ends.
        ("a + <p>b<br></br>it's, c</p>, d", ", d"),
    ] {
        run(text, |p| {
            p.set_context(LexContext::Operand);
            assert!(recover::skip(p, commas));
            assert_eq!(p.context(), LexContext::Operand);
            p.set_context(LexContext::Code);
            assert_eq!(&text[p.current_gap().start() as usize..], rest, "{text}");
            while !p.at_eof() {
                p.bump();
            }
        });
    }
    // A closing token of the caller is not skipped, and nothing is reported.
    let (shape, found) = run("(a b)", |p| {
        p.bump();
        assert!(recover::skip(p, TokenSet::default()));
        assert!(!recover::skip(p, TokenSet::default()));
        p.bump();
    });
    assert_eq!(shape, "PROGRAM[L_PAREN ERROR[LOWER LOWER] R_PAREN EOF]");
    assert_eq!(owned(&found), []);
}

/// Directly in the content of an element every end tag stops it. That of a
/// void element closes nothing: after it the content goes on.
#[test]
fn skipping_in_content_stops_at_each_end_tag() {
    let text = "<p>a</br>it's<b>c</b></p>";
    let (_, found) = run(text, |p| {
        p.set_context(LexContext::Operand);
        while !p.eat(K::TAG_END) {
            p.bump();
        }
        for rest in ["</br>it's<b>c</b></p>", "</p>"] {
            assert!(recover::skip(p, TokenSet::default()));
            assert_eq!(&text[p.current_gap().start() as usize..], rest);
            assert!(!recover::skip(p, TokenSet::default()));
            while !p.eat(K::TAG_END) {
                p.bump();
            }
        }
    });
    assert_eq!(owned(&found), []);
}

/// Reads `text` up to its first end tag as a grammar of markup would, and
/// calls [`recover::outer_end_tag`] after the name there. An element is open
/// from its marker on; a hole and a fragment are only consumed.
fn at_first_end_tag(text: &str) -> (bool, String, Vec<(&'static str, String)>) {
    let mut outer = false;
    let (shape, found) = run(text, |p| {
        p.set_context(LexContext::Operand);
        let mut open = Vec::new();
        while !p.at(K::END_TAG_START) {
            if p.at(K::TAG_START) {
                open.push(p.start());
            }
            let k = p.current();
            p.bump();
            if k == K::TAG_SELF_CLOSE {
                open.pop().expect("an element").complete(p, K::ELEMENT);
            }
        }
        p.bump();
        while !p.at(K::TAG_END) {
            p.bump();
        }
        recover::report(p, codes::PMK0002, "another name");
        outer = recover::outer_end_tag(p);
        assert_eq!(p.at_eof(), outer, "{text}");
        recover::expected(p, "nothing, at the end of the file");
        while let Some(m) = open.pop() {
            m.complete(p, K::ELEMENT);
            if outer {
                recover::expected(p, "nothing, for the mistake is known");
            }
        }
        while !p.at_eof() {
            p.bump();
        }
    });
    (outer, shape, found)
}

#[test]
fn an_end_tag_of_an_outer_element_ends_the_judgement_of_the_file() {
    for (text, outer) in [
        ("<ul><li>a</ul>", true),
        ("<ul><li>a</ ul> b", true),
        ("<ul><li>a</\n  ul> b", true),
        ("<ul><li>a</ul> 1 < 2 {'}", true),
        ("<ul>{a <li>x</ul> it's", true),
        ("<a.B><li>a</a.B>", true),
        ("<ul><li>a</ol>", false),
        ("<ul><li>a</ ol>", false),
        ("<uL><li>a</ul>", false),
        ("<ul>a <li/> <b>c</li></ul>", false),
        ("<ul c>a <a.B>c</B></a.B></ul>", false),
    ] {
        let (is_outer, _, found) = at_first_end_tag(text);
        assert_eq!(is_outer, outer, "{text}");
        assert_eq!(found[0].0, "R-3.7-2", "{text}");
        assert_eq!(found.len(), 1, "{text}: {found:?}");
    }
    // What the lexer rejects after a name is no part of it.
    let (is_outer, _, found) = at_first_end_tag("<ul \u{e9}><li>a</ul>");
    assert!(is_outer);
    assert_eq!(owned(&found), [("R-2.4-4", "\u{e9}"), ("R-3.7-2", ">")]);
    let (_, shape, _) = at_first_end_tag("<ul><li>a</ul> b");
    assert_eq!(
        shape,
        "PROGRAM[ELEMENT[TAG_START HTML_NAME TAG_END ELEMENT[TAG_START HTML_NAME TAG_END TEXT \
         END_TAG_START HTML_NAME ERROR[TAG_END TEXT]]] EOF]"
    );
}

/// The end tag before this place is an earlier one, which fitted.
#[test]
fn an_end_tag_without_a_name_is_that_of_no_outer_element() {
    for text in ["<b><p><b>x</b>a</></b>", "<b><p><b>x</b>a</b></b>"] {
        let (_, found) = run(text, |p| {
            p.set_context(LexContext::Operand);
            let mut open = Vec::new();
            for _ in 0..2 {
                open.push(p.start());
                while !p.eat(K::TAG_END) {
                    p.bump();
                }
            }
            let inner = p.start();
            while !p.eat(K::END_TAG_START) {
                p.bump();
            }
            p.bump();
            assert!(p.eat(K::TAG_END), "{text}");
            inner.complete(p, K::ELEMENT);
            assert!(!recover::outer_end_tag(p), "{text}");
            p.bump();
            assert!(!recover::outer_end_tag(p), "{text}, in the text");
            let named = p.at(K::END_TAG_START);
            p.bump();
            if named {
                p.bump();
                assert!(p.eat(K::TAG_END));
            }
            assert!(!recover::outer_end_tag(p), "{text}, past the tag");
            while let Some(m) = open.pop() {
                m.complete(p, K::ELEMENT);
            }
            while !p.at_eof() {
                p.bump();
            }
        });
        assert_eq!(owned(&found), []);
    }
}

/// The cost of the question does not grow with the page before it.
#[test]
fn many_end_tags_without_a_name_take_linear_time() {
    let n = 30_000;
    let text = format!("<div>{}", "<p>a</>".repeat(n));
    let begun = std::time::Instant::now();
    run(&text, |p| {
        p.set_context(LexContext::Operand);
        let mut tags = 0;
        while !p.at_eof() {
            let nameless = p.at(K::FRAGMENT_END);
            p.bump();
            if nameless {
                tags += 1;
                assert!(!recover::outer_end_tag(p));
            }
        }
        assert_eq!(tags, n);
    });
    let took = begun.elapsed();
    assert!(took < std::time::Duration::from_secs(20), "{took:?}");
}

/// The reader behind `assert_trees` finds the tokens of these texts, which
/// look like the end of the token or like a hole.
#[test]
fn the_reader_of_expected_trees_knows_every_token() {
    for (text, shape) in [
        ("1e-1f", "FLOAT"),
        ("1.5E+10f", "FLOAT"),
        ("2e5f", "FLOAT"),
        ("'C:\\'", "RAW_STRING"),
        (
            "\"\\u{1F600}{a}\\{b\"",
            "TEMPLATE[STRING_START STRING_PART TEMPLATE_HOLE[L_BRACE LOWER R_BRACE] \
             STRING_PART STRING_END]",
        ),
        (
            "<p>a \\{b}</p>",
            "ELEMENT[TAG_START HTML_NAME TAG_END TEXT END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<script>a('</b>')</SCRIPT>",
            "ELEMENT[TAG_START HTML_NAME TAG_END RAW_TEXT END_TAG_START UPPER TAG_END]",
        ),
    ] {
        let tree = root(text, &format!("PROGRAM[{shape} EOF]"));
        assert_eq!(tree.print(), text);
        // And so does the lexer.
        let mut tokens = tree.tokens();
        run(text, |p| {
            p.set_context(LexContext::Operand);
            while !p.at_eof() {
                let token = tokens.next().expect("a token");
                assert_eq!(
                    (p.current(), p.current_text()),
                    (token.kind(), token.text())
                );
                p.bump();
            }
        });
    }
}

#[test]
fn a_bracket_is_closed_past_what_is_left_in_it() {
    let (shape, found) = run("(a b [c)] d) e", |p| {
        p.bump();
        p.bump();
        assert!(recover::close(p, K::R_PAREN));
        while !p.at_eof() {
            p.bump();
        }
    });
    assert_eq!(owned(&found)[0], ("G-program", "b"));
    assert!(shape.starts_with("PROGRAM[L_PAREN LOWER ERROR["), "{shape}");
    // It is not closed before an outer bracket is.
    let (_, found) = run("[(a b] c", |p| {
        p.bump();
        p.bump();
        p.bump();
        assert!(!recover::close(p, K::R_PAREN));
        assert!(p.at(K::R_BRACK));
        while !p.at_eof() {
            p.bump();
        }
    });
    assert_eq!(owned(&found), [("G-program", "b")]);
}

/// A list of names in brackets of `text`.
fn names(text: &str, list: List) -> (String, Vec<(&'static str, String)>) {
    run(text, |p| {
        p.bump();
        recover::list(p, list, |p| recover::name(p, K::LOWER));
        recover::close(p, list.close);
    })
}

#[test]
fn a_list_reports_each_mistake_once_and_goes_on() {
    let comma = List {
        sep: Sep::Comma,
        close: K::R_PAREN,
        empty: true,
        trailing: true,
    };
    let strict = List {
        empty: false,
        trailing: false,
        ..comma
    };
    let braces = List {
        close: K::R_BRACE,
        ..comma
    };
    let lines = List {
        sep: Sep::Isep,
        close: K::R_BRACE,
        ..comma
    };
    for (text, list, expected) in [
        ("()", comma, &[][..]),
        ("(a, b,)", comma, &[]),
        ("(a, b)", strict, &[]),
        ("()", strict, &[")"]),
        ("(a, b,)", strict, &[")"]),
        ("(a b, c)", comma, &["b"]),
        ("(1, 2, c)", comma, &["1", "2"]),
        ("(a, , b)", comma, &[","]),
        ("(a; b)", comma, &[";"]),
        // §2.9: in braces a line ends after `b`, and no `,` says otherwise.
        ("{a,\n b,\n}", braces, &[]),
        ("{a,\n b\n}", braces, &["\n"]),
        ("{a\n b, c\n}", lines, &[]),
        ("{a b\n c}", lines, &["b"]),
        ("{a; b}", lines, &[";"]),
        ("(a", comma, &[""]),
    ] {
        let (_, found) = names(text, list);
        let at: Vec<&str> = found.iter().map(|(_, at)| at.as_str()).collect();
        assert_eq!(at, expected, "{text}");
    }
    // Statements are separated by `NEWLINE` or `;`, any number of them.
    let seps = List {
        sep: Sep::Seps,
        close: K::R_BRACE,
        ..comma
    };
    for (text, expected) in [("{\n a;; b\n\n c }", &[][..]), ("{a b; c}", &["b"])] {
        let (_, found) = names(text, seps);
        let at: Vec<&str> = found.iter().map(|(_, at)| at.as_str()).collect();
        assert_eq!(at, expected, "{text}");
    }
}

#[test]
fn a_list_ends_whatever_its_element_does() {
    let list = List {
        sep: Sep::Seps,
        close: K::EOF,
        empty: true,
        trailing: true,
    };
    for text in ["", ") } ]", "a , ) b", "( } x", "</p> \"{", "{a\n]\n b"] {
        for eager in [false, true] {
            run(text, |p| {
                recover::list(p, list, |p| eager && p.eat(K::LOWER))
            });
        }
    }
}

#[test]
fn nesting_beyond_the_limit_is_one_error_of_its_own_rule() {
    fn parens(p: &mut P<'_>) -> bool {
        recover::nested(p, |p| {
            if !p.eat(K::L_PAREN) {
                return recover::expect(p, K::INT);
            }
            parens(p);
            recover::close(p, K::R_PAREN);
            true
        })
    }
    for (levels, expected) in [(511, &[][..]), (512, &["R-1.4-P1"]), (5000, &["R-1.4-P1"])] {
        let text = format!("{}1{}", "(".repeat(levels), ")".repeat(levels));
        let (_, found) = run(&text, |p| assert!(parens(p)));
        let rules: Vec<_> = found.iter().map(|(rule, _)| *rule).collect();
        assert_eq!(rules, expected, "{levels} levels");
    }
}

/// The `<` of a list of types is no bracket of the core, so what is skipped
/// at the limit ends at each `,` and the list goes on: still one mistake.
#[test]
fn one_construct_beyond_the_limit_is_reported_once() {
    fn types(p: &mut P<'_>) -> bool {
        recover::nested(p, |p| {
            recover::name(p, K::LOWER);
            if p.eat(K::LT) {
                while types(p) && p.eat(K::COMMA) {}
                recover::expect(p, K::GT);
            }
            true
        })
    }
    let deep = |n: usize| format!("{}a{}", "a<b, ".repeat(n), ">".repeat(n));
    let in_types = |text: &str| {
        let (_, found) = run(text, |p| {
            p.set_context(LexContext::Type);
            while types(p) && p.eat(K::SEMICOLON) {}
        });
        Vec::from_iter(found.into_iter().map(|(rule, _)| rule))
    };
    assert_eq!(in_types(&deep(511)), [""; 0]);
    assert_eq!(in_types(&deep(3000)), ["R-1.4-P1"]);
    // Another construct is another mistake.
    let two = format!("{};{}", deep(600), deep(600));
    assert_eq!(in_types(&two), ["R-1.4-P1"; 2]);
}

#[test]
fn what_is_skipped_at_the_limit_is_read_as_an_operand() {
    fn deeper(p: &mut P<'_>, levels: u32) -> bool {
        recover::nested(p, |p| levels == 0 || deeper(p, levels - 1))
    }
    let (_, found) = run("<p>it's</p>, 1", |p| {
        assert!(deeper(p, 512));
        assert_eq!(p.context(), LexContext::Code);
        assert!(p.eat(K::COMMA));
        p.bump();
    });
    assert_eq!(owned(&found), [("R-1.4-P1", "<")]);
}

#[test]
fn a_file_keeps_its_whole_text() {
    for text in [
        "",
        "\n\n",
        "use a.b\n",
        "}",
        "fn f() {}; let a = \"{",
        "/// a",
    ] {
        let parse = parse_file(text);
        assert_eq!(parse.syntax().full_text(), text);
        assert_eq!(parse.syntax().kind(), K::PROGRAM, "{text:?}");
    }
}
