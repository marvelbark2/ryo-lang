//! Expressions (§3.6): each production, and what it refuses. How they are
//! told apart is in `rules`, how operators bind in `precedence`.

use crate::common::check::{P, parse_as};
use crate::{GRAMMAR, as_expr, exprs, refused, trees};
use ryo_syntax::parse::{Parse, expr};

fn as_coalesce(text: &str) -> Parse {
    parse_as(text, crate::coalesce)
}

#[test]
fn literals_and_names() {
    exprs(&[
        ("1", "INT"),
        ("1.5", "DECIMAL"),
        ("1.5f", "FLOAT"),
        ("5m", "DURATION"),
        ("2mb", "SIZE"),
        ("\"a\"", "STRING"),
        ("'a'", "RAW_STRING"),
        ("sql\"a\"", "SQL"),
        ("sh\"a\"", "SH"),
        ("re\"a\"", "REGEX"),
        ("cron\"a\"", "CRON"),
        ("true", "TRUE_KW"),
        ("false", "FALSE_KW"),
        ("null", "NULL_KW"),
        ("a", "LOWER"),
        ("A", "UPPER"),
        ("it", "IT_KW"),
        // Words that have their meaning elsewhere.
        ("get", "LOWER"),
        ("index", "LOWER"),
        ("state", "LOWER"),
        (".a", "PRIMARY[DOT LOWER]"),
        ("(a)", "PRIMARY[L_PAREN LOWER R_PAREN]"),
        (
            ".a(b)",
            "POSTFIX[PRIMARY[DOT LOWER] CALL_ARGS[L_PAREN LOWER R_PAREN]]",
        ),
    ]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            "", ")", "a b", "1 2", ".", ".1", "(", "(a", "a)", "()", "let", "return a", "else",
            "+ a", ",",
        ],
    );
    refused(as_expr, "R-2.4-3", &[".A"]);
    refused(as_expr, "R-2.4-1", &["_", "_ + 1", "f(_)", "._"]);
}

#[test]
fn strings_with_holes() {
    let hole = "TEMPLATE_HOLE[L_BRACE LOWER R_BRACE]";
    let table = [
        (
            "\"{a}\"",
            format!("TEMPLATE[STRING_START {hole} STRING_END]"),
        ),
        (
            "\"a{b}c{d}e\"",
            format!(
                "TEMPLATE[STRING_START STRING_PART {hole} STRING_PART {hole} STRING_PART STRING_END]"
            ),
        ),
        (
            "\"{a}{b}\"",
            format!("TEMPLATE[STRING_START {hole} {hole} STRING_END]"),
        ),
        (
            "sql\"a {b}\"",
            format!("TEMPLATE[SQL_START STRING_PART {hole} STRING_END]"),
        ),
        (
            "sh\"a {b}\"",
            format!("TEMPLATE[SH_START STRING_PART {hole} STRING_END]"),
        ),
        (
            "\"{f(\"{a}\")}\"",
            format!(
                "TEMPLATE[STRING_START TEMPLATE_HOLE[L_BRACE POSTFIX[LOWER CALL_ARGS[L_PAREN \
                 TEMPLATE[STRING_START {hole} STRING_END] R_PAREN]] R_BRACE] STRING_END]"
            ),
        ),
        (
            "\"{a => b}\"",
            "TEMPLATE[STRING_START TEMPLATE_HOLE[L_BRACE LAMBDA[LOWER FAT_ARROW LOWER] R_BRACE] \
             STRING_END]"
                .to_owned(),
        ),
        (
            "\"\n  a {\n    b\n  }\n\"",
            format!("TEMPLATE[STRING_START STRING_PART {hole} STRING_PART STRING_END]"),
        ),
    ];
    let table: Vec<(&str, &str)> = table.iter().map(|(t, s)| (*t, &**s)).collect();
    exprs(&table);
    trees(|p: &mut P<'_>| expr::template(p), &table);
    exprs(&[(
        "\"{a}\".b",
        &format!("POSTFIX[TEMPLATE[STRING_START {hole} STRING_END] DOT LOWER]"),
    )]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            "\"{a b}\"",
            "\"{a: b}\"",
            "\"{+}\"",
            "\"{for a in b { c }}\"",
        ],
    );
}

#[test]
fn members() {
    exprs(&[
        ("a.b", "POSTFIX[LOWER DOT LOWER]"),
        ("a.B", "POSTFIX[LOWER DOT UPPER]"),
        ("a?.b", "POSTFIX[LOWER QUESTION_DOT LOWER]"),
        ("a?.B", "POSTFIX[LOWER QUESTION_DOT UPPER]"),
        ("a.if", "POSTFIX[LOWER DOT IF_KW]"),
        (
            "a?.it.for",
            "POSTFIX[POSTFIX[LOWER QUESTION_DOT IT_KW] DOT FOR_KW]",
        ),
        ("a.b.c", "POSTFIX[POSTFIX[LOWER DOT LOWER] DOT LOWER]"),
        (
            "a.if(b)",
            "POSTFIX[POSTFIX[LOWER DOT IF_KW] CALL_ARGS[L_PAREN LOWER R_PAREN]]",
        ),
        ("A.b", "POSTFIX[UPPER DOT LOWER]"),
        ("1.5.a", "POSTFIX[DECIMAL DOT LOWER]"),
        ("null.a", "POSTFIX[NULL_KW DOT LOWER]"),
    ]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            "a.", "a?.", "a.1", "a..", "a.(b)", "a.\"b\"", "a.b.", "a. + b",
        ],
    );
    refused(as_expr, "R-2.4-1", &["a._", "a?._", "a._.b(c)"]);
}

#[test]
fn split_tokens_of_a_suffix() {
    refused(
        as_expr,
        "R-2.8-2",
        &[
            "a. { b }",
            "a. { b: c }.d",
            "a? .b",
            "a? .b.c(d)",
            "a? .B",
            "f(a? .b, c)",
            "a.b. { c }",
        ],
    );
    // In a head the braces are the body.
    refused(
        as_expr,
        GRAMMAR,
        &["if a. { b }", "a?", "a? b", "a ? b : c"],
    );
}

#[test]
fn calls() {
    let call = |args: &str| format!("POSTFIX[LOWER CALL_ARGS[L_PAREN {args} R_PAREN]]");
    exprs(&[
        ("f()", "POSTFIX[LOWER CALL_ARGS[L_PAREN R_PAREN]]"),
        ("f(a)", &call("LOWER")),
        ("f(a, b,)", &call("LOWER COMMA LOWER COMMA")),
        ("f(a: b)", &call("ARG[LOWER COLON LOWER]")),
        ("f(a, b: c)", &call("LOWER COMMA ARG[LOWER COLON LOWER]")),
        ("f(if: a)", &call("ARG[IF_KW COLON LOWER]")),
        ("f(it: it)", &call("ARG[IT_KW COLON IT_KW]")),
        ("f(null: null)", &call("ARG[NULL_KW COLON NULL_KW]")),
        ("f(true)", &call("TRUE_KW")),
        (
            "f(match: match a { b => c })",
            &call(
                "ARG[MATCH_KW COLON MATCH_EXPR[MATCH_KW HEAD_EXPR[LOWER] L_BRACE ARM[PATTERN[LOWER] \
             FAT_ARROW LOWER] R_BRACE]]",
            ),
        ),
        ("f(a => b)", &call("LAMBDA[LOWER FAT_ARROW LOWER]")),
        (
            "f(a: b => c)",
            &call("ARG[LOWER COLON LAMBDA[LOWER FAT_ARROW LOWER]]"),
        ),
        (
            "f(\n  a: b,\n  c,\n)",
            &call("ARG[LOWER COLON LOWER] COMMA LOWER COMMA"),
        ),
        ("f(a\n: b)", &call("ARG[LOWER COLON LOWER]")),
        (
            "f({ a: b })",
            &call("RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON LOWER] R_BRACE]"),
        ),
        (
            "f(a)(b)",
            &format!(
                "POSTFIX[{} CALL_ARGS[L_PAREN LOWER R_PAREN]]",
                call("LOWER")
            ),
        ),
    ]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            "f(,)",
            "f(a,, b)",
            "f(a b)",
            "f(a",
            "f(a; b)",
            "f(a:)",
            "f(: a)",
            "f(a.b: c)",
            "f((a): b)",
            "f(\"a\": b)",
            "f(a: b: c)",
            "f(...a)",
            "f(a = b)",
            "f(a: b c)",
        ],
    );
    refused(as_expr, "R-2.4-3", &["f(A: a)", "f(a, B: c)"]);
    refused(as_expr, "R-2.4-1", &["f(_: a)"]);
}

#[test]
fn trailing_blocks_hold_statements() {
    let block = |inside: &str| format!("POSTFIX[LOWER TRAILING_BLOCK[L_BRACE {inside} R_BRACE]]");
    exprs(&[
        (
            "f { let a = b; a }",
            &block("LET_STMT[LET_KW LOWER EQ LOWER] SEMICOLON LOWER"),
        ),
        (
            "f {\n  a = b\n  return a\n}",
            &block("ASSIGN_STMT[LOWER EQ LOWER] NEWLINE RETURN_STMT[RETURN_KW LOWER] NEWLINE"),
        ),
        (
            "f { a =>\n\n  b\n}",
            &block("BLOCK_PARAMS[LOWER] FAT_ARROW LOWER NEWLINE"),
        ),
        (
            "f { a => ; b }",
            &block("BLOCK_PARAMS[LOWER] FAT_ARROW SEMICOLON LOWER"),
        ),
        ("f { it.a }", &block("POSTFIX[IT_KW DOT LOWER]")),
        (
            "f { g { a } }",
            &block("POSTFIX[LOWER TRAILING_BLOCK[L_BRACE LOWER R_BRACE]]"),
        ),
        (
            "f { a, b =>\n  a = b\n}",
            &block("BLOCK_PARAMS[LOWER COMMA LOWER] FAT_ARROW ASSIGN_STMT[LOWER EQ LOWER] NEWLINE"),
        ),
    ]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            "f { a b }",
            "f { a",
            "f { a => b, c }",
            "f { a => b c }",
            "f { ) }",
        ],
    );
}

#[test]
fn projections() {
    let tree = |inside: &str| format!("POSTFIX[LOWER PROJECTION[DOT_L_BRACE {inside} R_BRACE]]");
    exprs(&[
        ("a.{ b, c }", &tree("LOWER COMMA LOWER")),
        ("a.{ b, }", &tree("LOWER COMMA")),
        ("a.{\n  b\n  c\n}", &tree("LOWER NEWLINE LOWER NEWLINE")),
        ("a.{ if }", &tree("IF_KW")),
        ("a.{ b: c }", &tree("PROJ_ENTRY[LOWER COLON LOWER]")),
        (
            "a.{ for: c.d }",
            &tree("PROJ_ENTRY[FOR_KW COLON POSTFIX[LOWER DOT LOWER]]"),
        ),
        (
            "a.{ b: c => d }",
            &tree("PROJ_ENTRY[LOWER COLON LAMBDA[LOWER FAT_ARROW LOWER]]"),
        ),
        ("a.{ b.c }", &tree("PROJ_ENTRY[LOWER DOT LOWER]")),
        (
            "a.{ b?.c.D }",
            &tree("PROJ_ENTRY[LOWER QUESTION_DOT LOWER DOT UPPER]"),
        ),
        (
            "a.{ b.{ c } }",
            &tree("PROJ_ENTRY[LOWER PROJECTION[DOT_L_BRACE LOWER R_BRACE]]"),
        ),
        (
            "a.{ if.{ c } }",
            &tree("PROJ_ENTRY[IF_KW PROJECTION[DOT_L_BRACE LOWER R_BRACE]]"),
        ),
        (
            "a.{ b(c)[d] }",
            &tree("PROJ_ENTRY[LOWER CALL_ARGS[L_PAREN LOWER R_PAREN] L_BRACK LOWER R_BRACK]"),
        ),
        (
            "a.{ b { c } }",
            &tree("PROJ_ENTRY[LOWER TRAILING_BLOCK[L_BRACE LOWER R_BRACE]]"),
        ),
        (
            "a.{ b(c) { d }, e }",
            &tree(
                "PROJ_ENTRY[LOWER CALL_ARGS[L_PAREN LOWER R_PAREN] TRAILING_BLOCK[L_BRACE LOWER \
             R_BRACE]] COMMA LOWER",
            ),
        ),
        (
            "a.{ ...B, c }",
            &tree("PROJ_ENTRY[DOT_DOT_DOT UPPER] COMMA LOWER"),
        ),
        (
            "a.{ ...b.C }",
            &tree("PROJ_ENTRY[DOT_DOT_DOT QUAL_UPPER[LOWER DOT UPPER]]"),
        ),
    ]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            "a.{ b c }",
            "a.{ b + c }",
            "a.{ (b) }",
            "a.{ , b }",
            "a.{ b:, c }",
            "a.{ b",
            "a.{ ... }",
            "a.{ b. }",
            "a.{ b => c }",
        ],
    );
    refused(
        as_expr,
        "R-2.4-3",
        &["a.{ B }", "a.{ B: c }", "a.{ b, C.d }"],
    );
    refused(as_expr, "R-2.4-1", &["a.{ _ }", "a.{ _: b }"]);
    refused(as_expr, "R-2.8-2", &["a.{ b. { c } }", "a.{ b? .c }"]);
    refused(as_expr, "R-3.9-1e", &["a.{ b.C { d } }"]);
}

#[test]
fn records() {
    let tree = |inside: &str| format!("RECORD_LIT[L_BRACE {inside} R_BRACE]");
    exprs(&[
        (
            "{ a: 1, b: 2 }",
            &tree("REC_ENTRY[LOWER COLON INT] COMMA REC_ENTRY[LOWER COLON INT]"),
        ),
        ("{ a: 1\n}", &tree("REC_ENTRY[LOWER COLON INT] NEWLINE")),
        (
            "{ a: b => c, d }",
            &tree("REC_ENTRY[LOWER COLON LAMBDA[LOWER FAT_ARROW LOWER]] COMMA LOWER"),
        ),
        ("{ ...a }", &tree("REC_ENTRY[DOT_DOT_DOT LOWER]")),
        (
            "{ a, ...b.c }",
            &tree("LOWER COMMA REC_ENTRY[DOT_DOT_DOT POSTFIX[LOWER DOT LOWER]]"),
        ),
        (
            "{ a: 1, null: 2 }",
            &tree("REC_ENTRY[LOWER COLON INT] COMMA REC_ENTRY[NULL_KW COLON INT]"),
        ),
        (
            "{ a: { b: 1 } }",
            &tree(
                "REC_ENTRY[LOWER COLON RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON \
          INT] R_BRACE]]",
            ),
        ),
        (
            "{ a: 1 }.a",
            &format!("POSTFIX[{} DOT LOWER]", tree("REC_ENTRY[LOWER COLON INT]")),
        ),
    ]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            "{ a: }",
            "{ a: 1,, b }",
            "{ a: 1",
            "{ ... }",
            "{ a: 1, 2 }",
            "{ a: 1, b.c }",
            "{ a: 1, \"b\": 2 }",
        ],
    );
    refused(
        as_expr,
        "R-2.4-3",
        &["{ a, B }", "{ a, B: 1 }", "{ ...a, B }"],
    );
    refused(as_expr, "R-2.4-1", &["{ a, _ }", "{ a, _: 1 }"]);
    refused(as_expr, "R-2.5-1", &["{ a, it }", "{ ...a, null }"]);
}

#[test]
fn conditions() {
    let block = "BLOCK[L_BRACE LOWER R_BRACE]";
    let head = "HEAD_EXPR[LOWER]";
    exprs(&[
        ("if a { b }", &format!("IF_EXPR[IF_KW {head} {block}]")),
        (
            "if a { b } else { c }",
            &format!("IF_EXPR[IF_KW {head} {block} ELSE_KW {block}]"),
        ),
        (
            "if a { b } else if c { d } else if e { f }",
            &format!(
                "IF_EXPR[IF_KW {head} {block} ELSE_KW IF_KW {head} {block} ELSE_KW IF_KW {head} \
                 {block}]"
            ),
        ),
        (
            "if a {\n  b\n}\nelse {\n  c\n}",
            &format!(
                "IF_EXPR[IF_KW {head} BLOCK[L_BRACE LOWER NEWLINE R_BRACE] ELSE_KW BLOCK[L_BRACE \
                 LOWER NEWLINE R_BRACE]]"
            ),
        ),
        (
            "if a { b } else { c } + d",
            &format!("ADDITIVE[IF_EXPR[IF_KW {head} {block} ELSE_KW {block}] PLUS LOWER]"),
        ),
        (
            "if a { b }.c",
            &format!("POSTFIX[IF_EXPR[IF_KW {head} {block}] DOT LOWER]"),
        ),
        (
            "f(if a { b } else { c }, d)",
            &format!(
                "POSTFIX[LOWER CALL_ARGS[L_PAREN IF_EXPR[IF_KW {head} {block} ELSE_KW {block}] \
                 COMMA LOWER R_PAREN]]"
            ),
        ),
    ]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            "if",
            "if a",
            "if a b",
            "if a { b } else",
            "if a { b } else c",
            "if a { b } else if",
            "if a { b } else if c",
            "if a { b } else if { c }",
            "if a else { b }",
            "if a { b } else { c } else { d }",
            "if (a) b else c",
        ],
    );
}

#[test]
fn matches_and_arms() {
    let head = "MATCH_KW HEAD_EXPR[LOWER]";
    let arm = "ARM[PATTERN[LOWER] FAT_ARROW LOWER]";
    exprs(&[
        (
            "match a { b => c }",
            &format!("MATCH_EXPR[{head} L_BRACE {arm} R_BRACE]"),
        ),
        (
            "match a { b => c, b => c, }",
            &format!("MATCH_EXPR[{head} L_BRACE {arm} COMMA {arm} COMMA R_BRACE]"),
        ),
        (
            "match a {\n  b => c\n  b => c\n}",
            &format!("MATCH_EXPR[{head} L_BRACE {arm} NEWLINE {arm} NEWLINE R_BRACE]"),
        ),
        (
            "match a { b | c if d => { e } }",
            &format!(
                "MATCH_EXPR[{head} L_BRACE ARM[PATTERN[LOWER PIPE LOWER] IF_KW LOWER FAT_ARROW \
                 RECORD_LIT[L_BRACE LOWER R_BRACE]] R_BRACE]"
            ),
        ),
        (
            "match a { b if c ?? d => e }",
            &format!(
                "MATCH_EXPR[{head} L_BRACE ARM[PATTERN[LOWER] IF_KW COALESCE[LOWER \
                 QUESTION_QUESTION LOWER] FAT_ARROW LOWER] R_BRACE]"
            ),
        ),
        (
            "match a { b => match a { b => c }, b => c }",
            &format!(
                "MATCH_EXPR[{head} L_BRACE ARM[PATTERN[LOWER] FAT_ARROW MATCH_EXPR[{head} L_BRACE \
                 {arm} R_BRACE]] COMMA {arm} R_BRACE]"
            ),
        ),
    ]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            "match",
            "match a",
            "match {}",
            "match a {}",
            "match a { b }",
            "match a { b => }",
            "match a { => b }",
            "match a { b => c d => e }",
            "match a { b => c; d => e }",
            "match a { b => c,, d => e }",
            "match a { b if => c }",
            "match a { b || c => d }",
            "match a { b => c",
            "match a b => c",
            "match a { b => return c }",
        ],
    );
}

#[test]
fn handlers() {
    let handler = "HANDLER[LOWER FAT_ARROW LOWER]";
    exprs(&[
        (
            "a catch b => c",
            &format!("CATCH_EXPR[LOWER CATCH_KW {handler}]"),
        ),
        (
            "a catch _ => c",
            "CATCH_EXPR[LOWER CATCH_KW HANDLER[UNDERSCORE FAT_ARROW LOWER]]",
        ),
        (
            "f(a catch b => c, d)",
            &format!(
                "POSTFIX[LOWER CALL_ARGS[L_PAREN CATCH_EXPR[LOWER CATCH_KW {handler}] COMMA LOWER \
                 R_PAREN]]"
            ),
        ),
        (
            "a catch b => { c; d }",
            "CATCH_EXPR[LOWER CATCH_KW HANDLER[LOWER FAT_ARROW BLOCK[L_BRACE LOWER SEMICOLON LOWER \
             R_BRACE]]]",
        ),
        (
            "throw a catch b => c",
            &format!("CATCH_EXPR[UNARY[THROW_KW LOWER] CATCH_KW {handler}]"),
        ),
    ]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            "a catch b",
            "a catch b =>",
            "a catch => b",
            "a catch (b) => c",
            "a catch b, c => d",
            "catch a => b",
        ],
    );
    refused(as_expr, "R-2.4-3", &["a catch B => c"]);
    refused(as_expr, "R-2.5-1", &["a catch it => b"]);
}

/// `coalesce` as the guard of an arm and after `in` in a route.
#[test]
fn coalesce_is_no_lambda_and_has_no_handler() {
    trees(
        |p: &mut P<'_>| expr::coalesce(p),
        &[
            ("a", "LOWER"),
            (
                "a ?? b || c",
                "COALESCE[LOWER QUESTION_QUESTION OR_EXPR[LOWER PIPE_PIPE LOWER]]",
            ),
            (
                "f { a }",
                "POSTFIX[LOWER TRAILING_BLOCK[L_BRACE LOWER R_BRACE]]",
            ),
            (
                "(a => b)",
                "PRIMARY[L_PAREN LAMBDA[LOWER FAT_ARROW LOWER] R_PAREN]",
            ),
            (
                "[a catch b => c]",
                "LIST_LIT[L_BRACK CATCH_EXPR[LOWER CATCH_KW HANDLER[LOWER FAT_ARROW LOWER]] \
                 R_BRACK]",
            ),
        ],
    );
    refused(
        as_coalesce,
        GRAMMAR,
        &["a => b", "(a) => b", "a catch b => c", "a = b", ""],
    );
}
