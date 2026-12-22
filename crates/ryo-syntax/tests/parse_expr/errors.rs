//! One mistake, one report, and what comes after it is read (§1.3): the
//! tables all parts of the grammar share, and where each report stands.

use crate::common::check::{Read, assert_rules, assert_trees, errors};
use crate::common::shape_of;
use crate::common::texts::{EXPR_MISTAKES, LESS_OR_MARKUP, assert_markup_beside_operators};
use crate::{as_block, as_expr};

#[test]
fn the_shared_mistakes_break_the_rules_they_name() {
    assert_rules(EXPR_MISTAKES);
}

#[test]
fn less_than_and_markup() {
    assert_trees(LESS_OR_MARKUP);
    assert_markup_beside_operators();
}

/// Asserts that each text has one error, at the text given, and that its
/// tree holds what was read after the error.
fn once(read: Read, table: &[(&str, &str, &str, &str)]) {
    let mut wrong = String::new();
    for &(text, rule, at, after) in table {
        let parse = read(text);
        let found = errors(&parse);
        let shape = shape_of(&parse.syntax());
        if found != [(rule, at.to_owned())] || !shape.contains(after) {
            wrong.push_str(&format!("{text:?}\n    {found:?}\n    {shape}\n"));
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
}

#[test]
fn a_mistake_in_a_statement_ends_with_it() {
    let rest = "NEWLINE LET_STMT[LET_KW LOWER EQ INT] R_BRACE]";
    once(
        as_block,
        &[
            ("{ a b\nlet c = 1 }", "G-program", "b", rest),
            ("{ let = 1\nlet c = 1 }", "G-program", "=", rest),
            ("{ let a 1\nlet c = 1 }", "G-program", "1", rest),
            (
                "{ let a =\n}",
                "G-program",
                "}",
                "LET_STMT[LET_KW LOWER EQ] R_BRACE]",
            ),
            ("{ f(a b, c)\nlet c = 1 }", "G-program", "b", rest),
            ("{ f(a +, c)\nlet c = 1 }", "G-program", ",", rest),
            ("{ [a, b: c]\nlet c = 1 }", "G-program", ":", rest),
            ("{ a.b[c d] = 1\nlet c = 1 }", "G-program", "d", rest),
            ("{ A { a: 1 }\nlet c = 1 }", "R-3.9-1e", "{", rest),
            ("{ for a in b c\nlet c = 1 }", "G-program", "c", rest),
            ("{ let myVar = 1\nlet c = 1 }", "R-2.4-2", "myVar", rest),
            ("{ let [a, _] = b\nlet c = 1 }", "R-2.4-1", "_", rest),
            ("{ let [a, ...b,] = d\nlet c = 1 }", "G-program", ",", rest),
            (
                "{ let [a, ...b, d] = e\nlet c = 1 }",
                "G-program",
                ",",
                rest,
            ),
            (
                "{ let [a, ...b; d, e f] = g\nlet c = 1 }",
                "G-program",
                ";",
                rest,
            ),
            ("{ a < b < c\nlet c = 1 }", "R-3.10-T1-6", "<", rest),
            ("{ var { a } = b\nlet c = 1 }", "G-program", "{", rest),
        ],
    );
}

#[test]
fn a_mistake_in_a_list_ends_with_its_element() {
    once(
        as_expr,
        &[
            (
                "f(a b, c.d)",
                "G-program",
                "b",
                "COMMA POSTFIX[LOWER DOT LOWER] R_PAREN]",
            ),
            (
                "[a + * b, c.d]",
                "G-program",
                "*",
                "COMMA POSTFIX[LOWER DOT LOWER] R_BRACK]",
            ),
            (
                "{ a: , b: c }",
                "G-program",
                ",",
                "COMMA REC_ENTRY[LOWER COLON LOWER] R_BRACE]",
            ),
            (
                "a.{ b + c, d: e }",
                "G-program",
                "+",
                "COMMA PROJ_ENTRY[LOWER COLON LOWER] R_BRACE]",
            ),
            (
                "match a { b c => d, e => f }",
                "G-program",
                "c",
                "COMMA ARM[PATTERN[LOWER] FAT_ARROW LOWER] R_BRACE]",
            ),
            (
                "a catch { b =>, c => d }",
                "G-program",
                ",",
                "COMMA ARM[PATTERN[LOWER] FAT_ARROW LOWER] R_BRACE]",
            ),
            (
                "a is { b c, d: e }",
                "G-program",
                "c",
                "COMMA FIELD_PAT[LOWER COLON PATTERN[LOWER]] R_BRACE]",
            ),
            // Nothing goes on after an operator without its operand.
            (
                "[- * b < c < d, e.f]",
                "G-program",
                "*",
                "UNARY[MINUS] ERROR[STAR LOWER LT LOWER LT LOWER] COMMA POSTFIX[",
            ),
            (
                "(a, 1, b) => c.d",
                "G-program",
                "1",
                "COMMA LOWER R_PAREN] FAT_ARROW POSTFIX[LOWER DOT LOWER]]",
            ),
        ],
    );
}

/// Where the body of a head is still found after a mistake in the head.
#[test]
fn a_mistake_in_a_head_leaves_the_body() {
    let body = "BLOCK[L_BRACE POSTFIX[LOWER DOT LOWER] R_BRACE]";
    once(
        as_expr,
        &[
            ("if { a.b }", "G-program", "{", body),
            ("if a + { a.b }", "G-program", "{", body),
            ("if a catch { a.b }", "G-program", "{", body),
            ("if a is { a.b }", "G-program", "{", body),
            ("if a. { a.b }", "G-program", "{", body),
            ("if a < b < c { a.b }", "R-3.10-T1-6", "<", body),
            ("if a == b == { a.b }", "G-program", "{", body),
            ("if a..b.. { a.b }", "G-program", "{", body),
            ("if myVar.a { a.b }", "R-2.4-2", "myVar", body),
            ("if f(a b) { a.b }", "G-program", "b", body),
            ("if a else { a.b }", "G-program", "else", body),
        ],
    );
}

/// A list of patterns or of names ends with its `...`: what follows is the
/// mistake from its first token on, and stands in one node.
#[test]
fn a_mistake_after_the_rest_of_a_list() {
    once(
        as_expr,
        &[
            (
                "a is [...b,]",
                "G-program",
                ",",
                "REST[DOT_DOT_DOT LOWER] ERROR[COMMA]] R_BRACK]",
            ),
            (
                "a is [b, ...,]",
                "G-program",
                ",",
                "REST[DOT_DOT_DOT] ERROR[COMMA]] R_BRACK]",
            ),
            (
                "a is [...b, c, ...d]",
                "G-program",
                ",",
                "ERROR[COMMA LOWER COMMA DOT_DOT_DOT LOWER]] R_BRACK]",
            ),
            ("a is [...b c]", "G-program", "c", "ERROR[LOWER]] R_BRACK]"),
            (
                "a is [...b, [c, d]] && e",
                "G-program",
                ",",
                "R_BRACK]]] AMP_AMP LOWER]",
            ),
            (
                "a is [...b; c, d e] && f",
                "G-program",
                ";",
                "R_BRACK]]] AMP_AMP LOWER]",
            ),
            (
                "a is [...b; , c] && d",
                "G-program",
                ";",
                "R_BRACK]]] AMP_AMP LOWER]",
            ),
            (
                "match a { [...b, c] => d.e, f => g }",
                "G-program",
                ",",
                "FAT_ARROW POSTFIX[LOWER DOT LOWER]] COMMA ARM[",
            ),
        ],
    );
    once(
        as_block,
        &[
            (
                "{ let [a, ...b,] = c }",
                "G-program",
                ",",
                "DOT_DOT_DOT LOWER ERROR[COMMA] R_BRACK] EQ LOWER]",
            ),
            (
                "{ let [a, ...b, c] = d }",
                "G-program",
                ",",
                "DOT_DOT_DOT LOWER ERROR[COMMA LOWER] R_BRACK] EQ LOWER]",
            ),
        ],
    );
}

/// Where the tokens that a report is about stand in the tree.
#[test]
fn a_wrong_part_stands_in_a_node_of_its_own() {
    once(
        as_expr,
        &[
            (
                "a is \"b{c}\"",
                "R-3.8-P1",
                "\"",
                "PATTERN[ERROR[TEMPLATE[STRING_START STRING_PART TEMPLATE_HOLE[",
            ),
            (
                "a? .b",
                "R-2.8-2",
                "?",
                "POSTFIX[LOWER ERROR[QUESTION] DOT LOWER]",
            ),
        ],
    );
}

/// What a report says is true of the token it stands at.
#[test]
fn what_a_report_says() {
    let table: [(Read, &str, &str); 4] = [
        (
            as_expr,
            "a is [...b,]",
            "expected `]`, for nothing follows the rest of a list, found `,`",
        ),
        (
            as_block,
            "{ let [a, ...b,] = c }",
            "expected `]`, for nothing follows the rest of a list, found `,`",
        ),
        (
            as_expr,
            "a is \"b{c}\"",
            "a pattern matches fixed text: write `\\{` for a brace, or compare with `==` instead",
        ),
        // A `return` without a value ends here, and asks for none.
        (
            as_block,
            "{ return ) }",
            "expected a new line, `;` or `}`, found `)`",
        ),
    ];
    for (read, text, message) in table {
        let parse = read(text);
        let first = parse.diagnostics.first().expect("a report");
        assert_eq!(first.message(), message, "{text}");
    }
}

/// Rejected names stand for names, and nothing is said of them twice.
#[test]
fn a_rejected_name_stands_for_a_name() {
    const RULE: &str = "R-2.4-2";
    once(
        as_expr,
        &[
            ("myVar", RULE, "myVar", "ERROR_TOKEN"),
            ("myVar { a }", RULE, "myVar", "TRAILING_BLOCK["),
            ("myVar[a]", RULE, "myVar", "L_BRACK LOWER R_BRACK"),
            ("a.myVar(b)", RULE, "myVar", "CALL_ARGS["),
            ("a.myVar", RULE, "myVar", "POSTFIX["),
            (
                "f(myVar: a, b: c)",
                RULE,
                "myVar",
                "ARG[LOWER COLON LOWER] R_PAREN]",
            ),
            ("f(myVar)", RULE, "myVar", "R_PAREN]]"),
            (
                "{ myVar: a, b: c }",
                RULE,
                "myVar",
                "REC_ENTRY[LOWER COLON LOWER] R_BRACE]",
            ),
            ("{ a, myVar }", RULE, "myVar", "RECORD_LIT["),
            ("{ myVar }", RULE, "myVar", "R_BRACE]"),
            (
                "a.{ myVar, b: c }",
                RULE,
                "myVar",
                "PROJ_ENTRY[LOWER COLON LOWER] R_BRACE]",
            ),
            ("f { myVar => a.b }", RULE, "myVar", "FAT_ARROW POSTFIX["),
            (
                "f { a, myVar => b }",
                RULE,
                "myVar",
                "FAT_ARROW LOWER R_BRACE]",
            ),
            ("(a, myVar) => b", RULE, "myVar", "FAT_ARROW LOWER]"),
            ("a catch myVar => b", RULE, "myVar", "FAT_ARROW LOWER]"),
            (".myVar", RULE, "myVar", "PRIMARY["),
            ("a is .myVar(b)", RULE, "myVar", "PAT_FIELDS["),
            ("a is { myVar: 1 }", RULE, "myVar", "PATTERN[INT]"),
            ("a is myVar && b", RULE, "myVar", "AND_EXPR["),
            ("a is [...myVar]", RULE, "myVar", "REST["),
            ("- myVar * a", RULE, "myVar", "TERM["),
            ("a == myVar && b", RULE, "myVar", "AND_EXPR["),
            ("[myVar]", RULE, "myVar", "R_BRACK]"),
            ("[myVar, a]", RULE, "myVar", "R_BRACK]"),
            ("(myVar)", RULE, "myVar", "PRIMARY["),
        ],
    );
    once(
        as_block,
        &[
            ("{ myVar = a }", RULE, "myVar", "ASSIGN_STMT["),
            ("{ let { myVar } = a }", RULE, "myVar", "EQ LOWER]"),
            ("{ let { a: myVar } = b }", RULE, "myVar", "EQ LOWER]"),
            ("{ let [myVar, a] = b }", RULE, "myVar", "EQ LOWER]"),
            ("{ var myVar = a }", RULE, "myVar", "VAR_STMT["),
            (
                "{ for myVar in a { b } }",
                RULE,
                "myVar",
                "IN_KW HEAD_EXPR[",
            ),
            (
                "{ for a, myVar in b { c } }",
                RULE,
                "myVar",
                "IN_KW HEAD_EXPR[",
            ),
            ("{ return myVar }", RULE, "myVar", "RETURN_STMT["),
            ("{ myVar\na.b }", RULE, "myVar", "NEWLINE POSTFIX["),
            (
                "{ require myVar else a.b }",
                RULE,
                "myVar",
                "ELSE_KW POSTFIX[",
            ),
        ],
    );
}

/// A text that ends too early is one mistake, at its end.
#[test]
fn a_text_that_ends_early() {
    for text in [
        "f(",
        "f(a",
        "f(a,",
        "[",
        "[a",
        "[a:",
        "{ a: 1,",
        "f {",
        "f { a",
        "if a",
        "if a {",
        "match a {",
        "match a { b",
        "match a { b =>",
        "a catch {",
        "a.{",
        "a.{ b",
        "a is",
        "a is {",
        "a is [b,",
        "a is .b(",
        "a ??",
        "a +",
        "-",
        "a =>",
        "(a",
        "a.",
        "a?.",
    ] {
        let found = errors(&as_expr(text));
        assert_eq!(found, [("G-program", String::new())], "{text}");
    }
    for text in [
        "{",
        "{ let",
        "{ let a",
        "{ let a =",
        "{ a =",
        "{ a[b",
        "{ for a",
        "{ for a in b",
        "{ while",
        "{ require",
        "{ defer",
        "{ parallel",
        "{ return a",
    ] {
        let found = errors(&as_block(text));
        assert_eq!(found, [("G-program", String::new())], "{text}");
    }
}

/// Each prefix of a text, and the text without one of its tokens, is read to
/// its end and kept.
#[test]
fn any_part_of_a_text_is_kept() {
    let text = "{\n  let { a, b: c } = f(d, e: g => h.i[0]) ?? throw J(k)\n  l.m[n] += -o * 2\n  \
                for p, q in r.{ s, t: u } { if v is .w(x) | [y, ...z] { break } else { return } }\n  \
                match a { .b if c < d => \"e{f}\", _ => { g: 1, ...h } }\n  i catch { _ => j }\n}";
    let whole = as_block(text);
    assert_eq!(errors(&whole), []);
    for (at, _) in text.char_indices() {
        let part = &text[..at];
        assert_eq!(as_block(part).syntax().full_text(), part);
    }
    let tokens: Vec<_> = whole.syntax().tokens().map(|t| t.text_range()).collect();
    for range in tokens {
        let part = format!(
            "{}{}",
            &text[..range.start() as usize],
            &text[range.end() as usize..]
        );
        assert_eq!(as_block(&part).syntax().full_text(), part);
    }
}
