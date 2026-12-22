//! Statements (§3.5): each production, and what it refuses.

use crate::common::check::{P, parse_as};
use crate::{GRAMMAR, as_block, bodies, refused, trees};
use ryo_syntax::parse::{Parse, stmt};

const HEAD: &str = "HEAD_EXPR[LOWER]";
const EMPTY: &str = "BLOCK[L_BRACE R_BRACE]";

fn as_component(text: &str) -> Parse {
    parse_as(text, crate::component_body)
}

#[test]
fn a_block_holds_statements_between_separators() {
    bodies(&[
        ("a", "LOWER"),
        ("\n  a\n  b\n", "LOWER NEWLINE LOWER NEWLINE"),
        ("a; b; c", "LOWER SEMICOLON LOWER SEMICOLON LOWER"),
        (
            ";;a;\n;b;",
            "SEMICOLON SEMICOLON LOWER SEMICOLON NEWLINE SEMICOLON LOWER SEMICOLON",
        ),
        ("break; continue", "BREAK_KW SEMICOLON CONTINUE_KW"),
        (
            "let a = b; a = c; return a",
            "LET_STMT[LET_KW LOWER EQ LOWER] SEMICOLON ASSIGN_STMT[LOWER EQ LOWER] SEMICOLON \
             RETURN_STMT[RETURN_KW LOWER]",
        ),
    ]);
    trees(
        crate::block,
        &[
            ("{}", EMPTY),
            ("{\n\n}", EMPTY),
            ("{;}", "BLOCK[L_BRACE SEMICOLON R_BRACE]"),
        ],
    );
    refused(
        as_block,
        GRAMMAR,
        &[
            "{ a b }",
            "{ a, b }",
            "{ a",
            "{ a )",
            "{ break a }",
            "{ let }",
            "{ = 1 }",
            "a",
            "",
            "{ else }",
        ],
    );
}

#[test]
fn let_binds_a_name() {
    bodies(&[
        ("let a = b", "LET_STMT[LET_KW LOWER EQ LOWER]"),
        (
            "let a: int = b",
            "LET_STMT[LET_KW LOWER COLON LOWER EQ LOWER]",
        ),
        (
            "let a: b.C? = d",
            "LET_STMT[LET_KW LOWER COLON TYPE[QUAL_UPPER[LOWER DOT UPPER] QUESTION] EQ LOWER]",
        ),
        // A `>` directly before the `=`.
        (
            "let a: stream<int>= b",
            "LET_STMT[LET_KW LOWER COLON NAMED_TYPE[LOWER TYPE_ARGS[LT LOWER GT]] EQ LOWER]",
        ),
        (
            "let a = b => c",
            "LET_STMT[LET_KW LOWER EQ LAMBDA[LOWER FAT_ARROW LOWER]]",
        ),
        (
            "let a = { b }",
            "LET_STMT[LET_KW LOWER EQ RECORD_LIT[L_BRACE LOWER R_BRACE]]",
        ),
    ]);
    refused(
        as_block,
        GRAMMAR,
        &[
            "{ let a }",
            "{ let a = }",
            "{ let a: int }",
            "{ let a b }",
            "{ let = 1 }",
            "{ let a.b = 1 }",
            "{ let (a) = 1 }",
            "{ let 1 = a }",
            "{ let a, b = c }",
        ],
    );
    refused(as_block, "R-2.4-1", &["{ let _ = a }"]);
    refused(as_block, "R-2.4-3", &["{ let A = b }"]);
    refused(
        as_block,
        "R-2.5-1",
        &["{ let it = a }", "{ let match = a }"],
    );
}

#[test]
fn let_takes_a_record_apart() {
    let binding =
        |inside: &str| format!("LET_STMT[LET_KW BINDING[L_BRACE {inside} R_BRACE] EQ LOWER]");
    bodies(&[
        ("let { a } = b", &binding("BIND_FIELD[LOWER]")),
        (
            "let { a, b } = c",
            &binding("BIND_FIELD[LOWER] COMMA BIND_FIELD[LOWER]"),
        ),
        (
            "let { a: b, } = c",
            &binding("BIND_FIELD[LOWER COLON LOWER] COMMA"),
        ),
        (
            "let { if: a } = b",
            &binding("BIND_FIELD[IF_KW COLON LOWER]"),
        ),
        (
            "let {\n  a,\n  b,\n} = c",
            &binding("BIND_FIELD[LOWER] COMMA BIND_FIELD[LOWER] COMMA"),
        ),
        (
            "let { a }: B = c",
            "LET_STMT[LET_KW BINDING[L_BRACE BIND_FIELD[LOWER] R_BRACE] COLON UPPER EQ LOWER]",
        ),
    ]);
    refused(
        as_block,
        GRAMMAR,
        &[
            "{ let {} = a }",
            "{ let { a b } = c }",
            "{ let { a; b } = c }",
            "{ let { a: { b } } = c }",
            "{ let { ...a } = b }",
            "{ let { a: 1 } = b }",
            "{ let { a:, b } = c }",
            "{ let { a\n} = b }",
        ],
    );
    refused(
        as_block,
        "R-2.4-1",
        &["{ let { _ } = a }", "{ let { a: _ } = b }"],
    );
    refused(
        as_block,
        "R-2.4-3",
        &["{ let { A: a } = b }", "{ let { a: A } = b }"],
    );
    refused(as_block, "R-2.5-1", &["{ let { a: match } = b }"]);
}

#[test]
fn let_takes_a_list_apart() {
    let binding =
        |inside: &str| format!("LET_STMT[LET_KW BINDING[L_BRACK {inside} R_BRACK] EQ LOWER]");
    bodies(&[
        ("let [a] = b", &binding("LOWER")),
        ("let [a, b] = c", &binding("LOWER COMMA LOWER")),
        (
            "let [a, ...b] = c",
            &binding("LOWER COMMA DOT_DOT_DOT LOWER"),
        ),
        (
            "let [a, b, ...c] = d",
            &binding("LOWER COMMA LOWER COMMA DOT_DOT_DOT LOWER"),
        ),
        ("let [\n  a,\n  b\n] = c", &binding("LOWER COMMA LOWER")),
    ]);
    refused(
        as_block,
        GRAMMAR,
        &[
            "{ let [] = a }",
            "{ let [a,] = b }",
            "{ let [...a] = b }",
            "{ let [a, ...] = b }",
            "{ let [a, ...b, c] = d }",
            "{ let [a, ...b,] = c }",
            "{ let [a b] = c }",
            "{ let [a: b] = c }",
            "{ let [[a]] = b }",
        ],
    );
    refused(as_block, "R-2.4-1", &["{ let [a, _] = b }"]);
    refused(as_block, "R-2.5-1", &["{ let [a, ...it] = b }"]);
}

#[test]
fn var_takes_a_name_alone() {
    bodies(&[
        ("var a = b", "VAR_STMT[VAR_KW LOWER EQ LOWER]"),
        (
            "var a: int = 1",
            "VAR_STMT[VAR_KW LOWER COLON LOWER EQ INT]",
        ),
        (
            "var a = []\na = [b]",
            "VAR_STMT[VAR_KW LOWER EQ LIST_LIT[L_BRACK R_BRACK]] NEWLINE \
          ASSIGN_STMT[LOWER EQ LIST_LIT[L_BRACK LOWER R_BRACK]]",
        ),
    ]);
    refused(
        as_block,
        GRAMMAR,
        &[
            "{ var a }",
            "{ var { a } = b }",
            "{ var [a] = b }",
            "{ var a.b = c }",
            "{ var a: = 1 }",
        ],
    );
    refused(as_block, "R-2.4-1", &["{ var _ = a }"]);
    refused(as_block, "R-2.4-3", &["{ var A = b }"]);
    refused(as_block, "R-2.5-1", &["{ var if = a }"]);
}

#[test]
fn an_assignment_with_each_operator_and_each_place() {
    for (op, token) in [
        ("=", "EQ"),
        ("+=", "PLUS_EQ"),
        ("-=", "MINUS_EQ"),
        ("*=", "STAR_EQ"),
        ("/=", "SLASH_EQ"),
        ("%=", "PERCENT_EQ"),
    ] {
        for (place, shape) in [
            ("a", "LOWER"),
            ("a.b", "PLACE[LOWER DOT LOWER]"),
            ("a.for", "PLACE[LOWER DOT FOR_KW]"),
            ("a[1]", "PLACE[LOWER L_BRACK INT R_BRACK]"),
            (
                "a[b].c.d[\"e\"]",
                "PLACE[LOWER L_BRACK LOWER R_BRACK DOT LOWER DOT LOWER L_BRACK STRING R_BRACK]",
            ),
        ] {
            bodies(&[(
                &format!("{place} {op} b"),
                &format!("ASSIGN_STMT[{shape} {token} LOWER]"),
            )]);
        }
    }
}

/// The probe for an assignment reads an index as the parser will: what begins
/// it is an operand, so a `<` there opens markup, whose text may hold a `]`.
#[test]
fn an_index_that_begins_with_markup() {
    let element = "ELEMENT[TAG_START HTML_NAME TAG_END TEXT END_TAG_START HTML_NAME TAG_END]";
    bodies(&[
        (
            "a[<b>]</b>] = 1",
            &format!("ASSIGN_STMT[PLACE[LOWER L_BRACK {element} R_BRACK] EQ INT]"),
        ),
        (
            "a[<b>[</b>].c = 1",
            &format!("ASSIGN_STMT[PLACE[LOWER L_BRACK {element} R_BRACK DOT LOWER] EQ INT]"),
        ),
    ]);
}

#[test]
fn for_runs_over_one_or_two_names() {
    bodies(&[
        (
            "for a in b {}",
            &format!("FOR_STMT[FOR_KW LOWER IN_KW {HEAD} {EMPTY}]"),
        ),
        (
            "for a, b in c {}",
            &format!("FOR_STMT[FOR_KW LOWER COMMA LOWER IN_KW {HEAD} {EMPTY}]"),
        ),
        (
            "for a in 1..<b {}",
            &format!("FOR_STMT[FOR_KW LOWER IN_KW HEAD_EXPR[RANGE[INT DOT_DOT_LT LOWER]] {EMPTY}]"),
        ),
        (
            "for a in b { for c in d { break } }",
            &format!(
                "FOR_STMT[FOR_KW LOWER IN_KW {HEAD} BLOCK[L_BRACE FOR_STMT[FOR_KW LOWER IN_KW \
                 {HEAD} BLOCK[L_BRACE BREAK_KW R_BRACE]] R_BRACE]]"
            ),
        ),
    ]);
    trees(
        |p: &mut P<'_>| stmt::for_stmt(p),
        &[(
            "for a in b {}",
            &format!("FOR_STMT[FOR_KW LOWER IN_KW {HEAD} {EMPTY}]"),
        )],
    );
    refused(
        as_block,
        GRAMMAR,
        &[
            "{ for a {} }",
            "{ for in a {} }",
            "{ for a in {} }",
            "{ for a in b }",
            "{ for a, in b {} }",
            "{ for a, b, c in d {} }",
            "{ for (a, b) in c {} }",
            "{ for a of b {} }",
            "{ for a in b c {} }",
            "{ let a = for b in c {} }",
        ],
    );
    refused(
        as_block,
        "R-2.4-1",
        &["{ for _ in a {} }", "{ for a, _ in b {} }"],
    );
    refused(as_block, "R-2.4-3", &["{ for A in b {} }"]);
    refused(
        as_block,
        "R-2.5-1",
        &[
            "{ for it in a {} }",
            "{ for a, if in b {} }",
            // An `in` in the place of a name.
            "{ for in in a {} }",
            "{ for in, a in b {} }",
            "{ for a, in in b {} }",
        ],
    );
}

#[test]
fn while_and_parallel() {
    bodies(&[
        (
            "while a {}",
            &format!("WHILE_STMT[WHILE_KW {HEAD} {EMPTY}]"),
        ),
        (
            "while true { a; break }",
            "WHILE_STMT[WHILE_KW HEAD_EXPR[TRUE_KW] BLOCK[L_BRACE LOWER SEMICOLON BREAK_KW \
             R_BRACE]]",
        ),
        (
            "while a is .b { continue }",
            "WHILE_STMT[WHILE_KW HEAD_EXPR[COMPARE[LOWER IS_KW PATTERN[ALT[DOT LOWER]]]] \
             BLOCK[L_BRACE CONTINUE_KW R_BRACE]]",
        ),
        (
            "parallel {}",
            &format!("PARALLEL_STMT[PARALLEL_KW {EMPTY}]"),
        ),
        (
            "parallel {\n  let a = b\n  c()\n}",
            "PARALLEL_STMT[PARALLEL_KW BLOCK[L_BRACE LET_STMT[LET_KW LOWER EQ LOWER] NEWLINE \
             POSTFIX[LOWER CALL_ARGS[L_PAREN R_PAREN]] NEWLINE R_BRACE]]",
        ),
    ]);
    refused(
        as_block,
        GRAMMAR,
        &[
            "{ while {} }",
            "{ while a }",
            "{ while a b {} }",
            "{ while a {} else {} }",
            "{ parallel a }",
            "{ parallel }",
            "{ parallel a {} }",
            "{ let a = while b {} }",
            "{ let a = parallel {} }",
        ],
    );
}

#[test]
fn return_with_and_without_a_value() {
    bodies(&[
        ("return", "RETURN_STMT[RETURN_KW]"),
        ("return;", "RETURN_STMT[RETURN_KW] SEMICOLON"),
        ("return\n", "RETURN_STMT[RETURN_KW] NEWLINE"),
        ("return a", "RETURN_STMT[RETURN_KW LOWER]"),
        (
            "return {}",
            "RETURN_STMT[RETURN_KW RECORD_LIT[L_BRACE R_BRACE]]",
        ),
        (
            "return a => b",
            "RETURN_STMT[RETURN_KW LAMBDA[LOWER FAT_ARROW LOWER]]",
        ),
        ("return -1", "RETURN_STMT[RETURN_KW UNARY[MINUS INT]]"),
        (
            "return\n-1",
            "RETURN_STMT[RETURN_KW] NEWLINE UNARY[MINUS INT]",
        ),
        (
            "return\n<p/>",
            "RETURN_STMT[RETURN_KW] NEWLINE ELEMENT[TAG_START HTML_NAME TAG_SELF_CLOSE]",
        ),
        (
            "return <p/>",
            "RETURN_STMT[RETURN_KW ELEMENT[TAG_START HTML_NAME TAG_SELF_CLOSE]]",
        ),
        ("return .a", "RETURN_STMT[RETURN_KW PRIMARY[DOT LOWER]]"),
    ]);
    refused(
        as_block,
        GRAMMAR,
        &[
            "{ return return }",
            "{ return a b }",
            "{ return, }",
            "{ return = 1 }",
            "{ return let a = 1 }",
        ],
    );
}

#[test]
fn require_and_defer() {
    bodies(&[
        ("require a", "REQUIRE_STMT[REQUIRE_KW LOWER]"),
        (
            "require a else b",
            "REQUIRE_STMT[REQUIRE_KW LOWER ELSE_KW LOWER]",
        ),
        (
            "require a is .b else C(d)",
            "REQUIRE_STMT[REQUIRE_KW COMPARE[LOWER IS_KW PATTERN[ALT[DOT LOWER]]] ELSE_KW \
             POSTFIX[UPPER CALL_ARGS[L_PAREN LOWER R_PAREN]]]",
        ),
        // The `else` after the block of an `if`: the `if`'s before a block,
        // the statement's before anything else.
        (
            "require if a { b } else { c } else d",
            "REQUIRE_STMT[REQUIRE_KW IF_EXPR[IF_KW HEAD_EXPR[LOWER] BLOCK[L_BRACE LOWER R_BRACE] \
             ELSE_KW BLOCK[L_BRACE LOWER R_BRACE]] ELSE_KW LOWER]",
        ),
        (
            "require if a { b } else c",
            "REQUIRE_STMT[REQUIRE_KW IF_EXPR[IF_KW HEAD_EXPR[LOWER] BLOCK[L_BRACE LOWER R_BRACE]] \
             ELSE_KW LOWER]",
        ),
        (
            "require f { a }",
            "REQUIRE_STMT[REQUIRE_KW POSTFIX[LOWER TRAILING_BLOCK[L_BRACE LOWER \
          R_BRACE]]]",
        ),
        (
            "defer a.b()",
            "DEFER_STMT[DEFER_KW POSTFIX[POSTFIX[LOWER DOT LOWER] CALL_ARGS[L_PAREN \
          R_PAREN]]]",
        ),
        (
            "defer { a; b }",
            "DEFER_STMT[DEFER_KW BLOCK[L_BRACE LOWER SEMICOLON LOWER R_BRACE]]",
        ),
    ]);
    trees(
        |p: &mut P<'_>| stmt::require_stmt(p),
        &[(
            "require a else \"b\"",
            "REQUIRE_STMT[REQUIRE_KW LOWER ELSE_KW STRING]",
        )],
    );
    refused(
        as_block,
        GRAMMAR,
        &[
            "{ require }",
            "{ require else a }",
            "{ require a else }",
            "{ require a, b }",
            "{ require a else b else c }",
            "{ defer }",
            "{ defer return a }",
            "{ defer a b }",
            "{ let a = require b }",
        ],
    );
}

/// The word `state` (§2.5) in the bodies of a component and of any other
/// function.
#[test]
fn state_first_in_a_statement_of_a_component() {
    let names = [
        ("let state = a", "LET_STMT[LET_KW LOWER EQ LOWER]"),
        ("a.state", "POSTFIX[LOWER DOT LOWER]"),
        (
            "a.state = b",
            "ASSIGN_STMT[PLACE[LOWER DOT LOWER] EQ LOWER]",
        ),
        ("return state", "RETURN_STMT[RETURN_KW LOWER]"),
        (
            "f(state: state)",
            "POSTFIX[LOWER CALL_ARGS[L_PAREN ARG[LOWER COLON LOWER] R_PAREN]]",
        ),
        ("(state)", "PRIMARY[L_PAREN LOWER R_PAREN]"),
        // Not directly in the braces of the component.
        (
            "if a { state = b }",
            "IF_EXPR[IF_KW HEAD_EXPR[LOWER] BLOCK[L_BRACE ASSIGN_STMT[LOWER EQ LOWER] R_BRACE]]",
        ),
        (
            "f { state }",
            "POSTFIX[LOWER TRAILING_BLOCK[L_BRACE LOWER R_BRACE]]",
        ),
    ];
    bodies(&names);
    let whole: Vec<(String, String)> = names
        .iter()
        .map(|(t, s)| (format!("{{ {t} }}"), format!("BLOCK[L_BRACE {s} R_BRACE]")))
        .collect();
    let whole: Vec<(&str, &str)> = whole.iter().map(|(t, s)| (&**t, &**s)).collect();
    trees(crate::component_body, &whole);
    // First in a statement, it is a name in any other body alone.
    bodies(&[
        ("state", "LOWER"),
        ("state = a", "ASSIGN_STMT[LOWER EQ LOWER]"),
        (
            "state.a += 1",
            "ASSIGN_STMT[PLACE[LOWER DOT LOWER] PLUS_EQ INT]",
        ),
        ("state => a", "LAMBDA[LOWER FAT_ARROW LOWER]"),
    ]);
    refused(
        as_component,
        "R-2.5-P2",
        &[
            "{ state a = 1 }",
            "{ state = a }",
            "{ state }",
            "{ a; state b: int = 1; c }",
            "{\n  let a = b\n  state c = d\n  <p>{a}</p>\n}",
        ],
    );
    refused(as_block, GRAMMAR, &["{ state a = 1 }"]);
}

#[test]
fn a_component_body_is_a_block() {
    trees(
        crate::component_body,
        &[
            ("{}", EMPTY),
            (
                "{\n  let a = b\n  <p/>\n}",
                "BLOCK[L_BRACE LET_STMT[LET_KW LOWER EQ LOWER] NEWLINE ELEMENT[TAG_START \
                 HTML_NAME TAG_SELF_CLOSE] NEWLINE R_BRACE]",
            ),
        ],
    );
    refused(as_component, GRAMMAR, &["{ a b }", "a", "{ a: 1 }"]);
}
