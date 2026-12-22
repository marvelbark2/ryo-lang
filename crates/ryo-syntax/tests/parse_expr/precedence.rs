//! The levels of precedence (§3.10), from tables: every pair of adjacent
//! levels, every pair of binary operators, and how each level associates.

use crate::{GRAMMAR, as_expr, exprs, refused};

/// A binary operator: its text, its token and its node.
type Op = (&'static str, &'static str, &'static str);

/// The levels 2 to 8, from the loosest. `is` has a pattern on its right, so
/// it is tested apart.
const LEVELS: [&[Op]; 7] = [
    &[("??", "QUESTION_QUESTION", "COALESCE")],
    &[("||", "PIPE_PIPE", "OR_EXPR")],
    &[("&&", "AMP_AMP", "AND_EXPR")],
    &[
        ("==", "EQ_EQ", "COMPARE"),
        ("!=", "BANG_EQ", "COMPARE"),
        ("<", "LT", "COMPARE"),
        ("<=", "LT_EQ", "COMPARE"),
        (">", "GT", "COMPARE"),
        (">=", "GT_EQ", "COMPARE"),
        ("in", "IN_KW", "COMPARE"),
    ],
    &[("..", "DOT_DOT", "RANGE"), ("..<", "DOT_DOT_LT", "RANGE")],
    &[("+", "PLUS", "ADDITIVE"), ("-", "MINUS", "ADDITIVE")],
    &[
        ("*", "STAR", "TERM"),
        ("/", "SLASH", "TERM"),
        ("%", "PERCENT", "TERM"),
    ],
];

const PREFIX: [(&str, &str); 3] = [("-", "MINUS"), ("!", "BANG"), ("throw ", "THROW_KW")];

/// Each suffix: its text, and what it adds to its operand.
const SUFFIXES: [(&str, &str); 7] = [
    ("(b)", "CALL_ARGS[L_PAREN LOWER R_PAREN]"),
    (" { b }", "TRAILING_BLOCK[L_BRACE LOWER R_BRACE]"),
    ("[b]", "L_BRACK LOWER R_BRACK"),
    (".b", "DOT LOWER"),
    (".B", "DOT UPPER"),
    ("?.b", "QUESTION_DOT LOWER"),
    (".{ b }", "PROJECTION[DOT_L_BRACE LOWER R_BRACE]"),
];

const LEVEL_OF_COMPARE: usize = 3;
const LEVEL_OF_RANGE: usize = 4;

fn node((_, token, kind): Op, left: &str, right: &str) -> String {
    format!("{kind}[{left} {token} {right}]")
}

fn check(cases: &[(String, String)]) {
    let cases: Vec<(&str, &str)> = cases.iter().map(|(t, s)| (&**t, &**s)).collect();
    exprs(&cases);
}

/// Every pair of operators of two levels, the adjacent ones among them: the
/// tighter one takes its operands first, on either side.
#[test]
fn each_binary_level_is_looser_than_the_next() {
    let mut cases = Vec::new();
    for (i, loose) in LEVELS.iter().enumerate() {
        for tight in &LEVELS[i + 1..] {
            for &l in *loose {
                for &t in *tight {
                    let (lo, ti) = (l.0, t.0);
                    let inner = node(t, "LOWER", "LOWER");
                    cases.push((format!("a {ti} b {lo} c"), node(l, &inner, "LOWER")));
                    cases.push((format!("a {lo} b {ti} c"), node(l, "LOWER", &inner)));
                    cases.push((format!("a {ti} b {lo} c {ti} d"), node(l, &inner, &inner)));
                }
            }
        }
    }
    check(&cases);
}

/// `is` stands on the level of the comparisons.
#[test]
fn is_has_the_level_of_the_comparisons() {
    let mut cases = Vec::new();
    for level in &LEVELS[..LEVEL_OF_COMPARE] {
        for &(op, token, kind) in *level {
            cases.push((
                format!("a is b {op} c is d"),
                format!(
                    "{kind}[COMPARE[LOWER IS_KW PATTERN[LOWER]] {token} \
                     COMPARE[LOWER IS_KW PATTERN[LOWER]]]"
                ),
            ));
        }
    }
    for level in &LEVELS[LEVEL_OF_COMPARE + 1..] {
        for &op in *level {
            cases.push((
                format!("a {} b is c", op.0),
                format!(
                    "COMPARE[{} IS_KW PATTERN[LOWER]]",
                    node(op, "LOWER", "LOWER")
                ),
            ));
        }
    }
    check(&cases);
    // Its right side is a pattern, so no tighter operator follows it.
    refused(as_expr, GRAMMAR, &["a is b + c", "a is b * c", "a is b[c]"]);
}

/// Levels 0 and 1, whose bodies extend to the right, and level 2.
#[test]
fn lambda_and_catch_are_the_loosest() {
    let handler = |body: &str| format!("HANDLER[LOWER FAT_ARROW {body}]");
    let mut cases = vec![
        // 0 and 1.
        (
            "a => b catch c => d".to_owned(),
            format!(
                "LAMBDA[LOWER FAT_ARROW CATCH_EXPR[LOWER CATCH_KW {}]]",
                handler("LOWER")
            ),
        ),
        (
            "a catch b => c => d".to_owned(),
            format!(
                "CATCH_EXPR[LOWER CATCH_KW {}]",
                handler("LAMBDA[LOWER FAT_ARROW LOWER]")
            ),
        ),
        // A `catch` after a handler's body is the body's.
        (
            "a catch b => c catch d => e".to_owned(),
            format!(
                "CATCH_EXPR[LOWER CATCH_KW {}]",
                handler(&format!("CATCH_EXPR[LOWER CATCH_KW {}]", handler("LOWER")))
            ),
        ),
    ];
    // 1 and 2, and every level below.
    for &op in LEVELS.iter().copied().flatten() {
        let both = node(op, "LOWER", "LOWER");
        cases.push((
            format!("a {} b catch c => d", op.0),
            format!("CATCH_EXPR[{both} CATCH_KW {}]", handler("LOWER")),
        ));
        cases.push((
            format!("a catch b => c {} d", op.0),
            format!("CATCH_EXPR[LOWER CATCH_KW {}]", handler(&both)),
        ));
        cases.push((
            format!("a => b {} c", op.0),
            format!("LAMBDA[LOWER FAT_ARROW {both}]"),
        ));
    }
    check(&cases);
    // A lambda is no operand, and only one `catch` belongs to an operand.
    refused(
        as_expr,
        GRAMMAR,
        &[
            "a + b => c",
            "a ?? b => c",
            "a catch { _ => b } catch { _ => c }",
            "a catch { _ => b } + c",
        ],
    );
}

/// Level 8 and the prefix operators, and these and the suffixes.
#[test]
fn prefix_operators_and_suffixes_are_the_tightest() {
    let mut cases = Vec::new();
    for (text, token) in PREFIX {
        let unary = format!("UNARY[{token} LOWER]");
        for &op in LEVELS.iter().copied().flatten() {
            cases.push((format!("{text}a {} b", op.0), node(op, &unary, "LOWER")));
            cases.push((format!("a {} {text}b", op.0), node(op, "LOWER", &unary)));
        }
        for (suffix, adds) in SUFFIXES {
            cases.push((
                format!("{text}a{suffix}"),
                format!("UNARY[{token} POSTFIX[LOWER {adds}]]"),
            ));
        }
        for (other, second) in PREFIX {
            cases.push((
                format!("{text}{other}a"),
                format!("UNARY[{token} UNARY[{second} LOWER]]"),
            ));
        }
    }
    for (first, adds) in SUFFIXES {
        for (second, more) in SUFFIXES {
            // Braces follow a name or a `)` alone.
            let braces = second == " { b }";
            if !braces || matches!(first, "(b)" | ".b" | "?.b") {
                cases.push((
                    format!("a{first}{second}"),
                    format!("POSTFIX[POSTFIX[LOWER {adds}] {more}]"),
                ));
            }
        }
    }
    check(&cases);
}

/// How the operators of one level associate, each with each.
#[test]
fn operators_of_one_level_associate() {
    let mut cases = Vec::new();
    for (i, level) in LEVELS.iter().enumerate() {
        if matches!(i, LEVEL_OF_COMPARE | LEVEL_OF_RANGE) {
            continue;
        }
        for &one in *level {
            for &two in *level {
                let shape = if i == 0 {
                    node(one, "LOWER", &node(two, "LOWER", "LOWER"))
                } else {
                    node(two, &node(one, "LOWER", "LOWER"), "LOWER")
                };
                cases.push((format!("a {} b {} c", one.0, two.0), shape));
            }
        }
    }
    check(&cases);
}

/// The two levels that do not chain, whatever the operators.
#[test]
fn comparisons_and_ranges_do_not_chain() {
    for (level, rule) in [
        (LEVEL_OF_COMPARE, "R-3.10-T1-6"),
        (LEVEL_OF_RANGE, "R-3.10-T1-7"),
    ] {
        for one in LEVELS[level] {
            for two in LEVELS[level] {
                refused(as_expr, rule, &[&format!("a {} b {} c", one.0, two.0)]);
            }
        }
    }
    refused(
        as_expr,
        "R-3.10-T1-6",
        &[
            "a is b is c",
            "a is b == c",
            "a < b is c",
            "a == b == -c",
            "a < b + c < d * e",
            "a < b < c < d",
            "f(a < b < c, d)",
            "a ?? b < c < d",
            "a < b in [c]",
        ],
    );
    refused(
        as_expr,
        "R-3.10-T1-7",
        &["1..2..3..4", "a + 1..b..<c - 1", "a == 1..2..3"],
    );
    // One on each side of a looser operator is no chain.
    let range = "RANGE[INT DOT_DOT INT]";
    exprs(&[
        (
            "a < b && c < d",
            "AND_EXPR[COMPARE[LOWER LT LOWER] AMP_AMP COMPARE[LOWER LT LOWER]]",
        ),
        ("1..2 == 3..4", &format!("COMPARE[{range} EQ_EQ {range}]")),
        (
            "(a < b) == c",
            "COMPARE[PRIMARY[L_PAREN COMPARE[LOWER LT LOWER] R_PAREN] EQ_EQ LOWER]",
        ),
        (
            "a < (b < c)",
            "COMPARE[LOWER LT PRIMARY[L_PAREN COMPARE[LOWER LT LOWER] R_PAREN]]",
        ),
    ]);
}

/// A chain is reported once, at its second operator.
#[test]
fn a_chain_is_one_mistake() {
    for (text, rule) in [
        ("a < b < c < d == e", "R-3.10-T1-6"),
        ("1..2..3..4", "R-3.10-T1-7"),
        ("a is b is c is d", "R-3.10-T1-6"),
    ] {
        let found = crate::common::check::errors(&as_expr(text));
        assert_eq!(found.len(), 1, "{text}: {found:?}");
        assert_eq!(found[0].0, rule, "{text}");
    }
    // Two chains are two.
    let found = crate::common::check::errors(&as_expr("a < b < c && d < e < f"));
    assert_eq!(found.len(), 2, "{found:?}");
}
