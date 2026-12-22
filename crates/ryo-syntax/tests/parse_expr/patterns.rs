//! Patterns (§3.8): each form, after `is` and in arms, and what it refuses.

use crate::{GRAMMAR, as_expr, exprs, refused};

/// Asserts the pattern of each text, after `is` and in an arm.
fn patterns(table: &[(&str, &str)]) {
    let table: Vec<(String, String)> = table
        .iter()
        .flat_map(|(t, s)| {
            [
                (
                    format!("a is {t}"),
                    format!("COMPARE[LOWER IS_KW PATTERN[{s}]]"),
                ),
                (
                    format!("match a {{ {t} => b }}"),
                    format!(
                        "MATCH_EXPR[MATCH_KW HEAD_EXPR[LOWER] L_BRACE ARM[PATTERN[{s}] FAT_ARROW \
                         LOWER] R_BRACE]"
                    ),
                ),
            ]
        })
        .collect();
    let table: Vec<(&str, &str)> = table.iter().map(|(t, s)| (&**t, &**s)).collect();
    exprs(&table);
}

/// Asserts that each pattern is refused by `rule` alone, in both places.
fn wrong(rule: &str, texts: &[&str]) {
    for text in texts {
        refused(
            as_expr,
            rule,
            &[
                &format!("a is {text}"),
                &format!("match a {{ {text} => b }}"),
            ],
        );
    }
}

#[test]
fn names_literals_and_alternatives() {
    patterns(&[
        ("_", "UNDERSCORE"),
        ("b", "LOWER"),
        ("1", "INT"),
        ("1.5", "DECIMAL"),
        ("1.5f", "FLOAT"),
        ("5m", "DURATION"),
        ("2mb", "SIZE"),
        ("-1", "PAT_LITERAL[MINUS INT]"),
        ("\"b\"", "STRING"),
        ("'b'", "RAW_STRING"),
        ("true", "TRUE_KW"),
        ("false", "FALSE_KW"),
        ("null", "NULL_KW"),
        ("b | c", "LOWER PIPE LOWER"),
        ("1 | 2 | _", "INT PIPE INT PIPE UNDERSCORE"),
        (
            ".b | .c(d)",
            "ALT[DOT LOWER] PIPE ALT[DOT LOWER PAT_FIELDS[L_PAREN LOWER R_PAREN]]",
        ),
        ("b |\nc", "LOWER PIPE LOWER"),
    ]);
    wrong(
        GRAMMAR,
        &[
            "| b", "b |", "(b)", "-b", "- \"b\"", "sql\"b\"", "re\"b\"", "b c", "!b", "it", "if",
            "", "<b/>",
        ],
    );
    wrong(
        "R-3.8-P1",
        &["\"b{c}\"", "b | \"{c}\"", ".b(c: \"d{e}f\")", "[\"{b}\"]"],
    );
}

#[test]
fn ranges() {
    patterns(&[
        ("1..2", "PAT_RANGE[INT DOT_DOT INT]"),
        ("1..<2", "PAT_RANGE[INT DOT_DOT_LT INT]"),
        ("-2..-1", "PAT_RANGE[MINUS INT DOT_DOT MINUS INT]"),
        ("1.5..2.5", "PAT_RANGE[DECIMAL DOT_DOT DECIMAL]"),
        (
            "1..2 | 3..<4",
            "PAT_RANGE[INT DOT_DOT INT] PIPE PAT_RANGE[INT DOT_DOT_LT INT]",
        ),
        (
            "[1..2]",
            "ALT[L_BRACK LIST_PATS[PATTERN[PAT_RANGE[INT DOT_DOT INT]]] R_BRACK]",
        ),
    ]);
    wrong(
        GRAMMAR,
        &["1..", "..2", "1..b", "b..2", "1..-", "\"b\"..\"c\"", "1..<"],
    );
}

#[test]
fn cases_and_constructors() {
    let fields = |inside: &str| format!("PAT_FIELDS[L_PAREN {inside} R_PAREN]");
    patterns(&[
        (".b", "ALT[DOT LOWER]"),
        (".b()", "ALT[DOT LOWER PAT_FIELDS[L_PAREN R_PAREN]]"),
        (
            ".b(c, d,)",
            &format!("ALT[DOT LOWER {}]", fields("LOWER COMMA LOWER COMMA")),
        ),
        (
            ".b(c: .d(e), if: _)",
            &format!(
                "ALT[DOT LOWER {}]",
                fields(
                    "FIELD_PAT[LOWER COLON PATTERN[ALT[DOT LOWER PAT_FIELDS[L_PAREN LOWER \
                     R_PAREN]]]] COMMA FIELD_PAT[IF_KW COLON PATTERN[UNDERSCORE]]"
                )
            ),
        ),
        ("B", "ALT[UPPER]"),
        ("B(c)", &format!("ALT[UPPER {}]", fields("LOWER"))),
        ("b.C", "ALT[QUAL_UPPER[LOWER DOT UPPER]]"),
        (
            "b.c.D(e: 1)",
            &format!(
                "ALT[QUAL_UPPER[LOWER DOT LOWER DOT UPPER] {}]",
                fields("FIELD_PAT[LOWER COLON PATTERN[INT]]")
            ),
        ),
        (
            "B | C(d) | _",
            &format!(
                "ALT[UPPER] PIPE ALT[UPPER {}] PIPE UNDERSCORE",
                fields("LOWER")
            ),
        ),
    ]);
    wrong(
        GRAMMAR,
        &[
            ".", ".1", ".b(c d)", ".b(1)", ".b(.c)", ".b(,)", ".b(c:)", ".b.c", "B.c", "B[c]",
            "b.", "b(c)", "B(c)(d)",
        ],
    );
    wrong("R-2.4-3", &[".B", ".b(C)", "B(C: d)", "b.c", "b.c()"]);
    wrong("R-2.4-1", &["._", ".b(_)", "B(_: c)"]);
}

#[test]
fn records() {
    let tree = |inside: &str| format!("ALT[L_BRACE {inside} R_BRACE]");
    patterns(&[
        ("{ b }", &tree("LOWER")),
        ("{ b, c, }", &tree("LOWER COMMA LOWER COMMA")),
        ("{ b: 1 }", &tree("FIELD_PAT[LOWER COLON PATTERN[INT]]")),
        ("{ if: b }", &tree("FIELD_PAT[IF_KW COLON PATTERN[LOWER]]")),
        (
            "{ b: { c: d | e } }",
            &tree(
                "FIELD_PAT[LOWER COLON PATTERN[ALT[L_BRACE FIELD_PAT[LOWER COLON PATTERN[LOWER \
                 PIPE LOWER]] R_BRACE]]]",
            ),
        ),
        (
            "{\n  b,\n  c: _,\n}",
            &tree("LOWER COMMA FIELD_PAT[LOWER COLON PATTERN[UNDERSCORE]] COMMA"),
        ),
    ]);
    wrong(
        GRAMMAR,
        &[
            "{}", "{ b c }", "{ 1 }", "{ ...b }", "{ b: }", "{ , b }", "{ b; c }", "{ b\n}",
            "{ b.c }",
        ],
    );
    wrong("R-2.4-3", &["{ B }", "{ B: c }"]);
    wrong("R-2.4-1", &["{ _ }"]);
}

#[test]
fn lists() {
    let tree = |inside: &str| format!("ALT[L_BRACK LIST_PATS[{inside}] R_BRACK]");
    patterns(&[
        ("[]", "ALT[L_BRACK R_BRACK]"),
        ("[b]", &tree("PATTERN[LOWER]")),
        ("[1, _]", &tree("PATTERN[INT] COMMA PATTERN[UNDERSCORE]")),
        ("[b | c]", &tree("PATTERN[LOWER PIPE LOWER]")),
        ("[...]", &tree("REST[DOT_DOT_DOT]")),
        ("[...b]", &tree("REST[DOT_DOT_DOT LOWER]")),
        ("[b, ...]", &tree("PATTERN[LOWER] COMMA REST[DOT_DOT_DOT]")),
        (
            "[b, c, ...d]",
            &tree("PATTERN[LOWER] COMMA PATTERN[LOWER] COMMA REST[DOT_DOT_DOT LOWER]"),
        ),
        (
            "[[b]]",
            &tree("PATTERN[ALT[L_BRACK LIST_PATS[PATTERN[LOWER]] R_BRACK]]"),
        ),
        (
            "[\n  b,\n  c\n]",
            &tree("PATTERN[LOWER] COMMA PATTERN[LOWER]"),
        ),
    ]);
    wrong(
        GRAMMAR,
        &[
            "[b,]",
            "[,]",
            "[b c]",
            "[...b, c]",
            "[..., ...]",
            "[...b,]",
            "[b: c]",
            "[b",
            "[...1]",
            "[:]",
        ],
    );
    wrong("R-2.4-3", &["[...B]"]);
    wrong("R-2.4-1", &["[..._]"]);
}

/// The value of `is` goes on after its pattern, on the levels that are
/// looser.
#[test]
fn what_follows_a_pattern() {
    exprs(&[
        (
            "a is .b && c",
            "AND_EXPR[COMPARE[LOWER IS_KW PATTERN[ALT[DOT LOWER]]] AMP_AMP LOWER]",
        ),
        (
            "a is b | c || d",
            "OR_EXPR[COMPARE[LOWER IS_KW PATTERN[LOWER PIPE LOWER]] PIPE_PIPE LOWER]",
        ),
        (
            "a is b catch c => d",
            "CATCH_EXPR[COMPARE[LOWER IS_KW PATTERN[LOWER]] CATCH_KW HANDLER[LOWER FAT_ARROW \
             LOWER]]",
        ),
        (
            "a is b\n  && c",
            "AND_EXPR[COMPARE[LOWER IS_KW PATTERN[LOWER]] AMP_AMP LOWER]",
        ),
        (
            "!(a is b)",
            "UNARY[BANG PRIMARY[L_PAREN COMPARE[LOWER IS_KW PATTERN[LOWER]] R_PAREN]]",
        ),
        (
            "f(a is .b, c)",
            "POSTFIX[LOWER CALL_ARGS[L_PAREN COMPARE[LOWER IS_KW PATTERN[ALT[DOT LOWER]]] COMMA \
             LOWER R_PAREN]]",
        ),
    ]);
}
