use crate::common::check::{Rule, parse_as, rules};
use ryo_syntax::parse::{expr, markup, stmt, types};
use ryo_syntax::token::LexContext::{self, Code, Operand, Path, Type};

struct Seam {
    name: &'static str,
    function: Rule,
    /// Whole texts of the production.
    whole: &'static [&'static str],
    /// Texts whose first token cannot begin it.
    absent: &'static [&'static str],
    /// A text of the production, and what the caller goes on with.
    stops: &'static [(&'static str, &'static str)],
}

const SEAMS: &[Seam] = &[
    Seam {
        name: "types::ty",
        function: |p| types::ty(p),
        whole: &[
            "int",
            "str?",
            "map<str, stream<int>>",
            "shop.Item?",
            "{ a: int }",
            "[User]",
            "(int, str) -> bool",
            "User.{ id, name }",
            "str(max: 80)",
            "id.User",
        ],
        absent: &["", ")", "= 1", "\nint"],
        stops: &[
            ("int?", " = 1"),
            ("map<str, int>", "= x"),
            ("[int]", " in a"),
            ("stream<int>", "\nx"),
            ("int", " {}"),
            ("int", " => a"),
            ("str", " unique"),
        ],
    },
    Seam {
        name: "types::type_name",
        function: |p| types::type_name(p),
        whole: &["int", "User", "shop.User", "id.User", "a.b.User"],
        absent: &["", ")", "\nUser"],
        stops: &[("User", "?"), ("User", "<int>"), ("shop.User", ".{ id }")],
    },
    Seam {
        name: "types::qual_upper",
        function: |p| types::qual_upper(p),
        whole: &["User", "shop.User", "id.User"],
        absent: &["", "(", "\nUser"],
        stops: &[("User", "(a)"), ("shop.User", " | b"), ("User", ".b")],
    },
    Seam {
        name: "expr::expr",
        function: |p| expr::expr(p),
        whole: &[
            "1",
            "a + b",
            "a catch e => b",
            "x => x + 1",
            "f(x) { y => y }",
            "[1, 2]",
            "\"a{b}c\"",
            "<p>it's {a}</p>",
            "if a { 1 } else { 2 }",
            "if a { 1 } else if b { 2 } else { 3 }",
            "a.catch",
            "a?.else.catch(b) + a.if",
        ],
        absent: &["", ")", "= 1", "\na"],
        stops: &[
            ("a > 0", " else \"m\""),
            ("if a { b }", " else \"m\""),
            ("if a { b } else if c { d }", " else f(e)"),
            ("now()", " unique"),
            ("a", " = b"),
            ("a", ": b"),
            ("a", " key unique"),
        ],
    },
    Seam {
        name: "expr::coalesce",
        function: |p| expr::coalesce(p),
        whole: &["1", "a ?? b", "a || b ?? c", "a.catch ?? b"],
        absent: &["", ")", "\na"],
        stops: &[
            ("a ?? b", " catch e => c"),
            ("a", " => b"),
            ("[1, 2]", " = 1"),
        ],
    },
    Seam {
        name: "expr::record_lit",
        function: |p| expr::record_lit(p),
        whole: &["{}", "{ a: 1, b }", "{\n  a: <p>it's</p>\n}"],
        absent: &["", "a", "\n{}"],
        stops: &[("{ a: 1 }", " { b }"), ("{ a: 1 }", " => b"), ("{}", ".a")],
    },
    Seam {
        name: "expr::template",
        function: |p| expr::template(p),
        whole: &["\"a{b}c\"", "sql\"{a}\"", "sh\"{a}\"", "\"{\"{a}\"}\""],
        absent: &["", "a", "\n\"{a}\""],
        stops: &[("\"{a}\"", " as"), ("\"{a}\"", ".b")],
    },
    Seam {
        name: "stmt::block",
        function: |p| stmt::block(p),
        whole: &["{}", "{ a\n b }", "{ <p>it's</p> }", "{ return; }"],
        absent: &["", "a", "\n{}"],
        stops: &[("{ a }", " else { b }"), ("{ a }", ".b")],
    },
    Seam {
        name: "stmt::component_body",
        function: |p| stmt::component_body(p),
        whole: &["{}", "{ <p>it's</p> }", "{ let a = state }"],
        absent: &["", "a", "\n{}"],
        stops: &[("{ a }", ".b")],
    },
    Seam {
        name: "stmt::for_stmt",
        function: |p| stmt::for_stmt(p),
        whole: &["for a in b {}", "for a, b in c.d(e) { <p>it's</p> }"],
        absent: &["", "a", "\nfor a in b {}"],
        stops: &[("for a in b {}", ".c"), ("for a in b {}", " else")],
    },
    Seam {
        name: "stmt::require_stmt",
        function: |p| stmt::require_stmt(p),
        whole: &[
            "require a",
            "require a.b(c) else d(e)",
            "require a\n  else b",
            "require if a { b } else c(d)",
        ],
        absent: &["", "a", "\nrequire a"],
        stops: &[("require a", " = b")],
    },
    Seam {
        name: "markup::markup",
        function: |p| markup::markup(p),
        whole: &[
            "<p/>",
            "<br>",
            "<p>it's {a}<b/></p>",
            "<><a.B/></>",
            "<p a=\"x{b}\" c={d}></p>",
            "<script>if (a < b) {}</script>",
            // An error inside: this end tag closes nothing.
            "<p>a<br></br>it's</p>",
        ],
        absent: &["", "a", "\n<p/>"],
        stops: &[("<p/>", ".a"), ("<p></p>", " + a"), ("<br>", " < a")],
    },
];

const CONTEXTS: [LexContext; 4] = [Code, Operand, Type, Path];

/// Calls the function on `text` after `before`, and checks laws 2 to 4: it
/// consumes `consumed` bytes of the text and leaves the parser's state alone.
fn check(seam: &Seam, before: &str, text: &str, ctx: LexContext, consumed: usize) {
    let source = format!("{before}{text}");
    let at = format!("{}: {source:?} in {ctx:?}", seam.name);
    let end = match consumed {
        0 => before.trim_end().len(),
        n => before.len() + n,
    };
    parse_as(&source, |p| {
        p.bump();
        p.set_context(ctx);
        let (depth, bracket) = (p.depth(), p.innermost_bracket());
        let parsed = (seam.function)(p);
        assert_eq!(parsed, consumed > 0, "{at}: the result");
        assert_eq!(p.context(), ctx, "{at}: the context");
        assert_eq!(p.innermost_bracket(), bracket, "{at}: the brackets");
        assert_eq!(p.depth(), depth, "{at}: the depth");
        p.set_context(Code);
        assert_eq!(p.current_gap().start() as usize, end, "{at}: the end");
        true
    });
}

#[test]
fn a_production_is_consumed_whole_and_nothing_after_it() {
    for seam in SEAMS {
        for text in seam.whole {
            for after in ["", "\nx", ", x", ";", ")"] {
                for ctx in CONTEXTS {
                    for before in ["x ", "("] {
                        check(seam, before, &format!("{text}{after}"), ctx, text.len());
                    }
                }
            }
        }
    }
}

#[test]
fn a_production_ends_where_its_caller_goes_on() {
    for seam in SEAMS {
        for (text, after) in seam.stops {
            for before in ["x ", "("] {
                check(seam, before, &format!("{text}{after}"), Code, text.len());
            }
        }
    }
}

/// A name that the lexer rejected stands for the first token: the function
/// goes on after it, reports nothing, and has consumed something.
#[test]
fn a_rejected_name_stands_for_the_first_token() {
    let stood: &[(&str, &[(&str, &str)])] = &[
        (
            "types::ty",
            &[
                ("myType", " = 1"),
                ("myType<int>", " = 1"),
                ("myType(1..5)?", ", a"),
                ("myShop.User", ")"),
            ],
        ),
        (
            "types::type_name",
            &[("myType", "<int>"), ("myShop.User", "?")],
        ),
        (
            "types::qual_upper",
            &[("myType", "(a)"), ("myShop.User", "(a)")],
        ),
        (
            "expr::expr",
            &[
                ("myVar", ")"),
                ("myVar", "\na"),
                ("getUser()", ", a"),
                ("myVar.a - 1", " = b"),
                ("myVar <b", "}"),
                ("a + myVar * 2", ";"),
                ("myVar => a", ")"),
            ],
        ),
        (
            "expr::coalesce",
            &[("getUser(a) ?? b", " catch c => d"), ("myVar", " => a")],
        ),
    ];
    for (name, texts) in stood {
        let seam = SEAMS.iter().find(|s| s.name == *name).expect("a seam");
        for (text, after) in *texts {
            let whole = format!("{text}{after}");
            for ctx in CONTEXTS {
                check(seam, "x ", &whole, ctx, text.len());
            }
            let parse = parse_as(&format!("x {text}"), |p| {
                p.bump();
                (seam.function)(p)
            });
            assert_eq!(Vec::from_iter(rules(&parse)), ["R-2.4-2"], "{name}: {text}");
        }
    }
}

/// A string that touches the word before it (§2.7) is where a function can
/// begin: the caller has consumed the word, and the function reports it.
#[test]
fn a_string_that_touches_the_word_before_it_is_reported_where_it_is_read() {
    let functions: [Rule; 2] = [|p| expr::expr(p), |p| expr::coalesce(p)];
    for f in functions {
        for (text, expected) in [
            ("return\"a\"", &["R-2.7-P4"][..]),
            ("in\"a{b}\"", &["R-2.7-P4"]),
            ("else'a'", &["R-2.7-P4"]),
            ("a'b'", &["R-2.7-P4"]),
            ("return \"a\"", &[]),
            ("else\n'a'", &[]),
            ("(\"a\"", &[]),
        ] {
            let parse = parse_as(text, |p| {
                p.bump();
                f(p)
            });
            assert_eq!(Vec::from_iter(rules(&parse)), expected, "{text}");
        }
    }
}

/// Law 2: one report, at the token that stands there, and nothing consumed.
#[test]
fn a_production_that_is_absent_is_reported_and_nothing_is_consumed() {
    for seam in SEAMS {
        for text in seam.absent {
            for ctx in CONTEXTS {
                check(seam, "x ", text, ctx, 0);
                let source = format!("x {text}");
                let mut at = None;
                let parse = parse_as(&source, |p| {
                    p.bump();
                    p.set_context(ctx);
                    (seam.function)(p);
                    p.set_context(Code);
                    at = Some(p.current_range().start());
                    while !p.at_eof() {
                        p.bump();
                    }
                    true
                });
                let starts: Vec<u32> = parse.diagnostics.iter().map(|d| d.span().start()).collect();
                assert_eq!(starts, Vec::from_iter(at), "{}: {source:?}", seam.name);
            }
        }
    }
}
