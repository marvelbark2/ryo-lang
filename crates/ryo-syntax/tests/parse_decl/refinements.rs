//! Refinements of types (§3.4): `refinement`, `refine_arg`, `range_spec`,
//! `bound` and `number`.

use crate::common::check::{assert_files, assert_rules, assert_trees};
use crate::support::{FILE, TY, TYPE, one_report};

/// `range_spec`: two bounds, or either alone, with either sign between them.
#[test]
fn a_range_has_one_bound_at_least() {
    for (sign, kind) in [("..", "DOT_DOT"), ("..<", "DOT_DOT_LT")] {
        assert_trees(&[
            (
                TY,
                &format!("int(1{sign}2)"),
                &format!(
                    "NAMED_TYPE[LOWER REFINEMENT[L_PAREN RANGE_SPEC[INT {kind} INT] R_PAREN]]"
                ),
            ),
            (
                TY,
                &format!("int(1{sign})"),
                &format!("NAMED_TYPE[LOWER REFINEMENT[L_PAREN RANGE_SPEC[INT {kind}] R_PAREN]]"),
            ),
            (
                TY,
                &format!("int({sign}2)"),
                &format!("NAMED_TYPE[LOWER REFINEMENT[L_PAREN RANGE_SPEC[{kind} INT] R_PAREN]]"),
            ),
            (
                TY,
                &format!("int(-1{sign}-2)"),
                &format!(
                    "NAMED_TYPE[LOWER REFINEMENT[L_PAREN \
                     RANGE_SPEC[BOUND[MINUS INT] {kind} BOUND[MINUS INT]] R_PAREN]]"
                ),
            ),
        ]);
    }
    assert_rules(&[
        (TYPE, "int(..)", "G-program"),
        (TYPE, "int(..<)", "G-program"),
        (TYPE, "int(1)", "G-program"),
        (TYPE, "int(-1)", "G-program"),
        (TYPE, "int(-)", "G-program"),
        (TYPE, "int(-..1)", "G-program"),
        (TYPE, "int(1..-)", "G-program"),
        (TYPE, "int(--1..2)", "G-program"),
        (TYPE, "int(1..2..3)", "G-program"),
        (TYPE, "int(1...2)", "G-program"),
        (TYPE, "int(+1..2)", "G-program"),
        (TYPE, "int(1..a)", "G-program"),
        (TYPE, "str(\"a\"..\"b\")", "G-program"),
    ]);
}

/// `number`: each of its five tokens, on both sides.
#[test]
fn a_bound_is_a_number() {
    for (number, kind) in [
        ("1_000", "INT"),
        ("0xff", "INT"),
        ("1.5", "DECIMAL"),
        ("1.5f", "FLOAT"),
        ("30s", "DURATION"),
        ("10mb", "SIZE"),
    ] {
        assert_trees(&[(
            TY,
            &format!("A({number} .. {number}, ..<-{number})"),
            &format!(
                "NAMED_TYPE[UPPER REFINEMENT[L_PAREN RANGE_SPEC[{kind} DOT_DOT {kind}] COMMA \
                 RANGE_SPEC[DOT_DOT_LT BOUND[MINUS {kind}]] R_PAREN]]"
            ),
        )]);
    }
}

/// `refinement` and `refine_arg`: ranges, regular expressions and named
/// values, one at least and no `,` after the last.
#[test]
fn a_refinement_has_arguments() {
    assert_trees(&[
        (
            TY,
            "str(1..20, re\"[a-z]+\")",
            "NAMED_TYPE[LOWER REFINEMENT[L_PAREN RANGE_SPEC[INT DOT_DOT INT] COMMA REGEX R_PAREN]]",
        ),
        (
            TY,
            "decimal(scale: 2, a: b.c)",
            "NAMED_TYPE[LOWER REFINEMENT[L_PAREN REFINE_ARG[LOWER COLON INT] COMMA \
             REFINE_ARG[LOWER COLON POSTFIX[LOWER DOT LOWER]] R_PAREN]]",
        ),
        (
            TY,
            "str(\n  1..2,\n  a: 1\n)",
            "NAMED_TYPE[LOWER REFINEMENT[L_PAREN RANGE_SPEC[INT DOT_DOT INT] COMMA \
             REFINE_ARG[LOWER COLON INT] R_PAREN]]",
        ),
    ]);
    assert_rules(&[
        (TYPE, "int()", "G-program"),
        (TYPE, "int(1..2,)", "G-program"),
        (TYPE, "int(,1..2)", "G-program"),
        (TYPE, "int(1..2 a: 1)", "G-program"),
        (TYPE, "int(1..2", "G-program"),
        (TYPE, "str(\"a\")", "G-program"),
        (TYPE, "int(a)", "G-program"),
        (TYPE, "int(a: )", "G-program"),
        (TYPE, "int(: 1)", "G-program"),
        (TYPE, "int(1..2)(3..4)", "G-program"),
        (TYPE, "int(A: 1)", "R-2.4-3"),
        (TYPE, "int(_: 1)", "R-2.4-1"),
        (TYPE, "int(myArg: 1, a: 2)", "R-2.4-2"),
        (TYPE, "str(1..2, myArg: 1)", "R-2.4-2"),
    ]);
}

/// §3.9(6): the value of an argument is an expression, so a `>` in it is a
/// comparison, inside type arguments too.
#[test]
fn a_value_in_a_refinement_may_hold_a_comparison() {
    const REFINED: &str = "NAMED_TYPE[LOWER REFINEMENT[L_PAREN REFINE_ARG[LOWER COLON COMPARE[LOWER GT LOWER]] R_PAREN]]";
    assert_trees(&[
        (TY, "int(a: b > c)", REFINED),
        (TY, "int(a: b >= c)", &REFINED.replace(" GT ", " GT_EQ ")),
        (
            TY,
            "stream<int(a: b > c)>",
            &format!("NAMED_TYPE[LOWER TYPE_ARGS[LT {REFINED} GT]]"),
        ),
        (
            TY,
            "map<int(a: b > c), int(a: b > c)>",
            &format!("NAMED_TYPE[LOWER TYPE_ARGS[LT {REFINED} COMMA {REFINED} GT]]"),
        ),
    ]);
    assert_files(&[(
        "let a: int(b: c > d)= 1",
        &format!("ITEM[LET_DECL[LET_KW LOWER COLON {REFINED} EQ INT]]"),
    )]);
}

/// §3.9(8): the parentheses of a refinement stand on the line of its type.
#[test]
fn a_refinement_is_on_the_line_of_its_type() {
    one_report(FILE, "type A = int\n(1..2)", "G-program", "(");
    assert_trees(&[(
        TY,
        "(int\n(1..2))",
        "TYPE_ATOM[L_PAREN NAMED_TYPE[LOWER REFINEMENT[L_PAREN RANGE_SPEC[INT DOT_DOT INT] R_PAREN]] \
         R_PAREN]",
    )]);
}
