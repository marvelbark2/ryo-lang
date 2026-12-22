//! The rules that tell one construct from another (§3.9), each with what it
//! accepts and what it refuses. Rule 9 is about the bodies of tables, and
//! rules 1(g) and 6 say something of types too: those are not read here.

use crate::{GRAMMAR, as_block, as_expr, block, bodies, exprs, refused, trees};

/// The body `{ b }`, whose braces would be those of a record elsewhere.
const BODY: &str = "BLOCK[L_BRACE LOWER R_BRACE]";
const HEAD: &str = "HEAD_EXPR[LOWER]";

/// Rule 1(a): each header of §3.5 and §3.6 with a body that would be a record
/// elsewhere, and bodies that are none.
#[test]
fn rule_1a_after_a_header_a_brace_opens_the_body() {
    bodies(&[
        ("if a { b }", &format!("IF_EXPR[IF_KW {HEAD} {BODY}]")),
        (
            "if a {} else {}",
            &format!("IF_EXPR[IF_KW {HEAD} BLOCK[L_BRACE R_BRACE] ELSE_KW BLOCK[L_BRACE R_BRACE]]"),
        ),
        (
            "if a { b } else if c { b } else { b }",
            &format!("IF_EXPR[IF_KW {HEAD} {BODY} ELSE_KW IF_KW {HEAD} {BODY} ELSE_KW {BODY}]"),
        ),
        (
            "for a in b { b }",
            &format!("FOR_STMT[FOR_KW LOWER IN_KW {HEAD} {BODY}]"),
        ),
        (
            "while a { b }",
            &format!("WHILE_STMT[WHILE_KW {HEAD} {BODY}]"),
        ),
        (
            "parallel { b }",
            &format!("PARALLEL_STMT[PARALLEL_KW {BODY}]"),
        ),
        (
            "match a { b => c }",
            &format!(
                "MATCH_EXPR[MATCH_KW {HEAD} L_BRACE ARM[PATTERN[LOWER] FAT_ARROW LOWER] R_BRACE]"
            ),
        ),
    ]);
    refused(
        as_block,
        GRAMMAR,
        &[
            "{ if a { b: 1 } }",
            "{ if a { b } else { c, d } }",
            "{ while a { ...b } }",
            "{ for a in b { c, d } }",
            "{ parallel { a, b } }",
            "{ match a { b: c } }",
            "{ if a }",
            "{ while a; b }",
        ],
    );
}

/// Rule 1(b): what a declaration calls for the braces after its `with`.
#[test]
fn rule_1b_a_record_where_the_caller_asks_for_one() {
    let entry = "REC_ENTRY[LOWER COLON INT]";
    trees(
        crate::record_lit,
        &[
            ("{}", "RECORD_LIT[L_BRACE R_BRACE]"),
            ("{ a: 1 }", &format!("RECORD_LIT[L_BRACE {entry} R_BRACE]")),
            ("{ a }", "RECORD_LIT[L_BRACE LOWER R_BRACE]"),
            // A block, where an operand is expected.
            ("{ a\n}", "RECORD_LIT[L_BRACE LOWER NEWLINE R_BRACE]"),
            (
                "{\n  a\n  b: 1\n}",
                &format!("RECORD_LIT[L_BRACE LOWER NEWLINE {entry} NEWLINE R_BRACE]"),
            ),
            (
                "{ ...a, b: 1, }",
                &format!(
                    "RECORD_LIT[L_BRACE REC_ENTRY[DOT_DOT_DOT LOWER] COMMA {entry} COMMA R_BRACE]"
                ),
            ),
        ],
    );
    let record = |t: &str| crate::parse_as(t, crate::record_lit);
    refused(
        record,
        GRAMMAR,
        &[
            "{ a b }",
            "{ 1 }",
            "{ a = 1 }",
            "{ a; b }",
            "{ a.b }",
            "{ a: }",
        ],
    );
}

/// Rule 1(c): a handler in braces, with each kind of pattern first in it, and
/// what else might stand there.
#[test]
fn rule_1c_after_catch_a_brace_opens_arms() {
    let arms = |pattern: &str, body: &str| {
        format!(
            "CATCH_EXPR[LOWER CATCH_KW HANDLER[L_BRACE ARM[PATTERN[{pattern}] FAT_ARROW {body}] \
             R_BRACE]]"
        )
    };
    let short = arms("LOWER", "LOWER");
    exprs(&[
        ("a catch { b => c }", &short),
        ("a catch { _ => c }", &arms("UNDERSCORE", "LOWER")),
        ("a catch { .b => c }", &arms("ALT[DOT LOWER]", "LOWER")),
        (
            "a catch { { b } => c }",
            &arms("ALT[L_BRACE LOWER R_BRACE]", "LOWER"),
        ),
        (
            "a catch { b => { c } }",
            &arms("LOWER", "RECORD_LIT[L_BRACE LOWER R_BRACE]"),
        ),
        (
            "(a catch { b => c }).d",
            &format!("POSTFIX[PRIMARY[L_PAREN {short} R_PAREN] DOT LOWER]"),
        ),
    ]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            "a catch {}",
            "a catch { b }",
            "a catch { b: c }",
            "a catch { ...b }",
            "a catch { let b = c }",
            "a catch",
            "a catch 1 => b",
        ],
    );
}

/// Rule 1(d): blocks after names, members, cases and calls, and the operands
/// that take none.
#[test]
fn rule_1d_after_a_name_or_a_call_a_trailing_block() {
    let block = "TRAILING_BLOCK[L_BRACE LOWER R_BRACE]";
    let call = "POSTFIX[LOWER CALL_ARGS[L_PAREN LOWER R_PAREN]]";
    exprs(&[
        ("f { a }", &format!("POSTFIX[LOWER {block}]")),
        ("f {}", "POSTFIX[LOWER TRAILING_BLOCK[L_BRACE R_BRACE]]"),
        ("f(a) { b }", &format!("POSTFIX[{call} {block}]")),
        (".a { b }", &format!("POSTFIX[PRIMARY[DOT LOWER] {block}]")),
        (
            "(a) { b }",
            &format!("POSTFIX[PRIMARY[L_PAREN LOWER R_PAREN] {block}]"),
        ),
        (
            "a.b { c }",
            &format!("POSTFIX[POSTFIX[LOWER DOT LOWER] {block}]"),
        ),
        (
            "a?.b { c }",
            &format!("POSTFIX[POSTFIX[LOWER QUESTION_DOT LOWER] {block}]"),
        ),
        (
            "f { a }.b { c }",
            &format!("POSTFIX[POSTFIX[POSTFIX[LOWER {block}] DOT LOWER] {block}]"),
        ),
        (
            "a + f { b }",
            &format!("ADDITIVE[LOWER PLUS POSTFIX[LOWER {block}]]"),
        ),
    ]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            "f { a: 1 }",
            "f { a, b }",
            "f { ...a }",
            // After anything else no block follows.
            "f { a } { b }",
            "a[b] { c }",
            "1 { a }",
            "\"a\" { b }",
            "it { a }",
            "a.{ b } { c }",
            "{ a: 1 } { b }",
            "a.if { b }",
        ],
    );
}

/// Rule 1(e): operands, members, patterns and types that end with an `UPPER`,
/// with braces after them; and what may be written instead.
#[test]
fn rule_1e_after_a_capital_a_brace_is_refused() {
    refused(
        as_expr,
        "R-3.9-1e",
        &[
            "A {}",
            "A { a: 1 }",
            "A { a }",
            "a.B { c }",
            "a?.B { c }",
            "f(A { a: 1 }, b)",
            "[A { b }]",
            "(A\n{ b })",
            "a + A { b: 1 } * c",
            "A { b }.c",
        ],
    );
    refused(
        as_block,
        "R-3.9-1e",
        &["{ let a = A { b: 1 }\nc }", "{ return A { b } }"],
    );
    // After an `UPPER` that is no operand too.
    refused(
        as_expr,
        "R-3.9-1e",
        &[
            "a is B { c }",
            "a is b.C { d: 1 }",
            "match a { B { c } => d, e => f }",
            "(a is B { c })",
            "a.{ ...B { c } }",
            "(a: B { c }) => d",
        ],
    );
    refused(
        as_block,
        "R-3.9-1e",
        &["{ let a: B { c: 1 } }", "{ var a: b.C { d } = e }"],
    );
    exprs(&[
        (
            "A({ a: 1 })",
            "POSTFIX[UPPER CALL_ARGS[L_PAREN RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON INT] \
             R_BRACE] R_PAREN]]",
        ),
        (
            "A(a) { b }",
            "POSTFIX[POSTFIX[UPPER CALL_ARGS[L_PAREN LOWER R_PAREN]] TRAILING_BLOCK[L_BRACE LOWER \
             R_BRACE]]",
        ),
        (
            "A.b { c }",
            "POSTFIX[POSTFIX[UPPER DOT LOWER] TRAILING_BLOCK[L_BRACE LOWER R_BRACE]]",
        ),
        // In a head the braces are the body.
        (
            "if A { b }",
            &format!("IF_EXPR[IF_KW HEAD_EXPR[UPPER] {BODY}]"),
        ),
        (
            "match a.B { c => d }",
            "MATCH_EXPR[MATCH_KW HEAD_EXPR[POSTFIX[LOWER DOT UPPER]] L_BRACE ARM[PATTERN[LOWER] \
             FAT_ARROW LOWER] R_BRACE]",
        ),
    ]);
    bodies(&[(
        "A\n{ a: 1 }",
        "UPPER NEWLINE RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON INT] R_BRACE]",
    )]);
}

/// Rule 1(f), where an operand is expected: a record.
#[test]
fn rule_1f_a_record_by_its_first_tokens() {
    exprs(&[
        ("{}", "RECORD_LIT[L_BRACE R_BRACE]"),
        ("{ a }", "RECORD_LIT[L_BRACE LOWER R_BRACE]"),
        ("{ a, b }", "RECORD_LIT[L_BRACE LOWER COMMA LOWER R_BRACE]"),
        ("{ a, }", "RECORD_LIT[L_BRACE LOWER COMMA R_BRACE]"),
        (
            "{ a: b }",
            "RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON LOWER] R_BRACE]",
        ),
        (
            "{ if: b }",
            "RECORD_LIT[L_BRACE REC_ENTRY[IF_KW COLON LOWER] R_BRACE]",
        ),
        (
            "{ it: it }",
            "RECORD_LIT[L_BRACE REC_ENTRY[IT_KW COLON IT_KW] R_BRACE]",
        ),
        (
            "{ ...a, b }",
            "RECORD_LIT[L_BRACE REC_ENTRY[DOT_DOT_DOT LOWER] COMMA LOWER R_BRACE]",
        ),
        (
            "{\n  a: b\n  c\n}",
            "RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON LOWER] NEWLINE LOWER NEWLINE R_BRACE]",
        ),
    ]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            "{ a, 1 }",
            "{ a: b; c }",
            "{ a: b c }",
            "{ a, b.c }",
            "{ ...a = 1 }",
        ],
    );
}

/// Rule 1(f), where an operand is expected: a block.
#[test]
fn rule_1f_anything_else_is_a_block() {
    exprs(&[
        // A new line after the name is neither `,` nor `}`.
        ("{ a\n}", "BLOCK[L_BRACE LOWER NEWLINE R_BRACE]"),
        ("{ a; }", "BLOCK[L_BRACE LOWER SEMICOLON R_BRACE]"),
        ("{ ; }", "BLOCK[L_BRACE SEMICOLON R_BRACE]"),
        ("{ a.b }", "BLOCK[L_BRACE POSTFIX[LOWER DOT LOWER] R_BRACE]"),
        (
            "{ a = b }",
            "BLOCK[L_BRACE ASSIGN_STMT[LOWER EQ LOWER] R_BRACE]",
        ),
        ("{ it }", "BLOCK[L_BRACE IT_KW R_BRACE]"),
        ("{ null }", "BLOCK[L_BRACE NULL_KW R_BRACE]"),
        ("{ A }", "BLOCK[L_BRACE UPPER R_BRACE]"),
        ("{ 1 }", "BLOCK[L_BRACE INT R_BRACE]"),
        (
            "{ { a } }",
            "BLOCK[L_BRACE RECORD_LIT[L_BRACE LOWER R_BRACE] R_BRACE]",
        ),
        (
            "{ a => b }",
            "BLOCK[L_BRACE LAMBDA[LOWER FAT_ARROW LOWER] R_BRACE]",
        ),
    ]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            "{ A: 1 }",
            "{ \"a\": 1 }",
            "{ 1, 2 }",
            "{ a b }",
            "{ a\n, b }",
            "{ it, a }",
            "{ a.b: 1 }",
        ],
    );
}

/// Rule 1(g), of a value.
#[test]
fn rule_1g_a_projection() {
    let one = "PROJECTION[DOT_L_BRACE LOWER R_BRACE]";
    exprs(&[
        ("a.{ b }", &format!("POSTFIX[LOWER {one}]")),
        ("A.{ b }", &format!("POSTFIX[UPPER {one}]")),
        ("it.{ b }", &format!("POSTFIX[IT_KW {one}]")),
        (
            "[a].{ b }",
            &format!("POSTFIX[LIST_LIT[L_BRACK LOWER R_BRACK] {one}]"),
        ),
        (
            "a[b].{ c }",
            &format!("POSTFIX[POSTFIX[LOWER L_BRACK LOWER R_BRACK] {one}]"),
        ),
        (
            "a.{ b }.{ c }",
            &format!("POSTFIX[POSTFIX[LOWER {one}] {one}]"),
        ),
        (
            "{ a: 1 }.{ a }",
            &format!("POSTFIX[RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON INT] R_BRACE] {one}]"),
        ),
    ]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            ".{ a }",
            "a + .{ b }",
            "a.{}",
            "a.{ 1 }",
            "a.{ b; c }",
            "a.{ b = 1 }",
            "a?.{ b }",
        ],
    );
}

/// Rule 1(h), of a string: the braces are a hole, whatever is in them.
#[test]
fn rule_1h_a_hole_in_a_string() {
    let hole = |inside: &str| {
        format!("TEMPLATE[STRING_START TEMPLATE_HOLE[L_BRACE {inside} R_BRACE] STRING_END]")
    };
    exprs(&[
        ("\"{a}\"", &hole("LOWER")),
        ("\"{ a < b }\"", &hole("COMPARE[LOWER LT LOWER]")),
        (
            "\"{{ a: 1 }}\"",
            &hole("RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON INT] R_BRACE]"),
        ),
        (
            "\"{{ a; b }}\"",
            &hole("BLOCK[L_BRACE LOWER SEMICOLON LOWER R_BRACE]"),
        ),
        ("\"{\"{a}\"}\"", &hole(&hole("LOWER"))),
        // A brace after a `\\` is text.
        ("\"\\{a}\"", "STRING"),
    ]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            "\"{a: 1}\"",
            "\"{a, b}\"",
            "\"{a; b}\"",
            "\"{let a = 1}\"",
            "\"{a = 1}\"",
        ],
    );
}

/// Rule 2: the parameters of a trailing block.
#[test]
fn rule_2_the_parameters_of_a_trailing_block() {
    let block = |inside: &str| format!("POSTFIX[LOWER TRAILING_BLOCK[L_BRACE {inside} R_BRACE]]");
    exprs(&[
        (
            "f { a => b }",
            &block("BLOCK_PARAMS[LOWER] FAT_ARROW LOWER"),
        ),
        (
            "f { _ => b }",
            &block("BLOCK_PARAMS[UNDERSCORE] FAT_ARROW LOWER"),
        ),
        (
            "f { a, _, b => c }",
            &block("BLOCK_PARAMS[LOWER COMMA UNDERSCORE COMMA LOWER] FAT_ARROW LOWER"),
        ),
        (
            "f {\n  a,\n  b =>\n  c\n  d\n}",
            &block("BLOCK_PARAMS[LOWER COMMA LOWER] FAT_ARROW LOWER NEWLINE LOWER NEWLINE"),
        ),
        ("f { a => }", &block("BLOCK_PARAMS[LOWER] FAT_ARROW")),
        // The first `=>` is the block's, the next one a lambda's.
        (
            "f { a => b => c }",
            &block("BLOCK_PARAMS[LOWER] FAT_ARROW LAMBDA[LOWER FAT_ARROW LOWER]"),
        ),
        // A lambda as the value of the block.
        (
            "f { (a => b) }",
            &block("PRIMARY[L_PAREN LAMBDA[LOWER FAT_ARROW LOWER] R_PAREN]"),
        ),
        (
            "f { (a) => b }",
            &block("LAMBDA[LAMBDA_HEAD[L_PAREN LOWER R_PAREN] FAT_ARROW LOWER]"),
        ),
        (
            "f { ; a => b }",
            &block("SEMICOLON LAMBDA[LOWER FAT_ARROW LOWER]"),
        ),
        // The braces of an operand have none.
        (
            "[{ a => b }]",
            "LIST_LIT[L_BRACK BLOCK[L_BRACE LAMBDA[LOWER FAT_ARROW LOWER] R_BRACE] R_BRACK]",
        ),
    ]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            "f { => a }",
            "f { a, => b }",
            "f { a, b }",
            "f { a b => c }",
            "f { a: int => b }",
            "f { A => b }",
            "f { a\n=> b }",
            "f { 1 => b }",
        ],
    );
}

/// Rule 3: heads of every form, and what none of them can hold as it stands.
#[test]
fn rule_3_a_brace_ends_a_head() {
    let tree = |head: &str| format!("IF_EXPR[IF_KW HEAD_EXPR[{head}] {BODY}]");
    exprs(&[
        ("if a { b }", &tree("LOWER")),
        (
            "if f(a) { b }",
            &tree("POSTFIX[LOWER CALL_ARGS[L_PAREN LOWER R_PAREN]]"),
        ),
        ("if a == b { c }", &tree("COMPARE[LOWER EQ_EQ LOWER]")),
        ("if !a { b }", &tree("UNARY[BANG LOWER]")),
        (
            "if a is .b { c }",
            &tree("COMPARE[LOWER IS_KW PATTERN[ALT[DOT LOWER]]]"),
        ),
        (
            "if a is b { c }",
            &tree("COMPARE[LOWER IS_KW PATTERN[LOWER]]"),
        ),
        // `.{` is another token.
        (
            "if a.{ b } { c }",
            &tree("POSTFIX[LOWER PROJECTION[DOT_L_BRACE LOWER R_BRACE]]"),
        ),
        // The restriction holds in a lambda and in a handler.
        ("if a => b { c }", &tree("LAMBDA[LOWER FAT_ARROW LOWER]")),
        (
            "if a catch b => c { d }",
            &tree("CATCH_EXPR[LOWER CATCH_KW HANDLER[LOWER FAT_ARROW LOWER]]"),
        ),
        // Of two heads the inner one ends.
        ("if if a { b } { c }", &tree(&tree("LOWER"))),
        (
            "if match a { b => c } { d }",
            &tree(&format!(
                "MATCH_EXPR[MATCH_KW {HEAD} L_BRACE ARM[PATTERN[LOWER] FAT_ARROW LOWER] R_BRACE]"
            )),
        ),
    ]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            "if { a } { b }",
            "if {} { b }",
            "if f { a } { b }",
            "if a catch { b => c } { d }",
            "if a is { b } { c }",
            "if a is b | { c } { d }",
            "if a + { b: 1 } { c }",
            "if A { a: 1 } { b }",
            "match { a: 1 } { b => c }",
            "if a => { b } { c }",
        ],
    );
    refused(
        as_block,
        GRAMMAR,
        &["{ while { a } { b } }", "{ for a in { b } { c } }"],
    );
}

/// Rule 3: a bracket opened in the head lifts the restriction.
#[test]
fn rule_3_brackets_in_a_head_hold_any_expression() {
    let tree = |head: &str| format!("IF_EXPR[IF_KW HEAD_EXPR[{head}] {BODY}]");
    let block = "POSTFIX[LOWER TRAILING_BLOCK[L_BRACE LOWER R_BRACE]]";
    let record = "RECORD_LIT[L_BRACE LOWER R_BRACE]";
    exprs(&[
        (
            "if (a { b }) { c }",
            &tree(&format!("PRIMARY[L_PAREN {block} R_PAREN]")),
        ),
        (
            "if ({ a }) { b }",
            &tree(&format!("PRIMARY[L_PAREN {record} R_PAREN]")),
        ),
        (
            "if [a { b }] { c }",
            &tree(&format!("LIST_LIT[L_BRACK {block} R_BRACK]")),
        ),
        (
            "if f(a { b }, { c }) { d }",
            &tree(&format!(
                "POSTFIX[LOWER CALL_ARGS[L_PAREN {block} COMMA {record} R_PAREN]]"
            )),
        ),
        (
            "if a[b { c }] { d }",
            &tree(&format!("POSTFIX[LOWER L_BRACK {block} R_BRACK]")),
        ),
        (
            "if (a is { b }) { c }",
            &tree(
                "PRIMARY[L_PAREN COMPARE[LOWER IS_KW PATTERN[ALT[L_BRACE LOWER R_BRACE]]] R_PAREN]",
            ),
        ),
        (
            "if a is [{ b }] { c }",
            &tree(
                "COMPARE[LOWER IS_KW PATTERN[ALT[L_BRACK LIST_PATS[PATTERN[ALT[L_BRACE LOWER \
                 R_BRACE]]] R_BRACK]]]",
            ),
        ),
        (
            "if a is .b(c: { d }) { e }",
            &tree(
                "COMPARE[LOWER IS_KW PATTERN[ALT[DOT LOWER PAT_FIELDS[L_PAREN FIELD_PAT[LOWER \
                 COLON PATTERN[ALT[L_BRACE LOWER R_BRACE]]] R_PAREN]]]]",
            ),
        ),
        (
            "if (a catch { b => c }) { d }",
            &tree(
                "PRIMARY[L_PAREN CATCH_EXPR[LOWER CATCH_KW HANDLER[L_BRACE ARM[PATTERN[LOWER] \
                 FAT_ARROW LOWER] R_BRACE]] R_PAREN]",
            ),
        ),
        (
            "if a.{ b: f { c } } { d }",
            &tree(&format!(
                "POSTFIX[LOWER PROJECTION[DOT_L_BRACE PROJ_ENTRY[LOWER COLON {block}] R_BRACE]]"
            )),
        ),
        (
            "if \"{f { a }}\" { b }",
            &tree(&format!(
                "TEMPLATE[STRING_START TEMPLATE_HOLE[L_BRACE {block} R_BRACE] STRING_END]"
            )),
        ),
        // The body of a block or of an arm in a head is not the head.
        (
            "if match a { b => f { c } } { d }",
            &tree(&format!(
                "MATCH_EXPR[MATCH_KW {HEAD} L_BRACE ARM[PATTERN[LOWER] FAT_ARROW {block}] R_BRACE]"
            )),
        ),
    ]);
}

/// Rule 4: what a lambda begins with.
#[test]
fn rule_4_a_lambda_by_the_arrow_after_its_head() {
    let head =
        |params: &str| format!("LAMBDA[LAMBDA_HEAD[L_PAREN {params} R_PAREN] FAT_ARROW LOWER]");
    exprs(&[
        ("a => b", "LAMBDA[LOWER FAT_ARROW LOWER]"),
        ("_ => b", "LAMBDA[UNDERSCORE FAT_ARROW LOWER]"),
        (
            "() => b",
            "LAMBDA[LAMBDA_HEAD[L_PAREN R_PAREN] FAT_ARROW LOWER]",
        ),
        ("(a) => b", &head("LOWER")),
        ("(a, b) => c", &head("LOWER COMMA LOWER")),
        ("(a, b,) => c", &head("LOWER COMMA LOWER COMMA")),
        (
            "(a: int, b: [str]?) => c",
            &head(
                "LAMBDA_PARAM[LOWER COLON LOWER] COMMA LAMBDA_PARAM[LOWER COLON TYPE[LIST_TYPE[\
                 L_BRACK LOWER R_BRACK] QUESTION]]",
            ),
        ),
        ("(\n  a,\n  b\n) =>\n  c", &head("LOWER COMMA LOWER")),
        (
            "a => b => c",
            "LAMBDA[LOWER FAT_ARROW LAMBDA[LOWER FAT_ARROW LOWER]]",
        ),
        (
            "a => { b; c }",
            "LAMBDA[LOWER FAT_ARROW BLOCK[L_BRACE LOWER SEMICOLON LOWER R_BRACE]]",
        ),
        (
            "a => { b }",
            "LAMBDA[LOWER FAT_ARROW RECORD_LIT[L_BRACE LOWER R_BRACE]]",
        ),
        // No arrow, no lambda.
        ("(a)", "PRIMARY[L_PAREN LOWER R_PAREN]"),
        (
            "((a))",
            "PRIMARY[L_PAREN PRIMARY[L_PAREN LOWER R_PAREN] R_PAREN]",
        ),
        (
            "(a => b)",
            "PRIMARY[L_PAREN LAMBDA[LOWER FAT_ARROW LOWER] R_PAREN]",
        ),
    ]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            "()",
            "(a, b)",
            "(a: int)",
            "(a + b) => c",
            "((a)) => b",
            "(,) => a",
            "(1) => a",
            "a.b => c",
            "it => a",
            "1 => a",
            "a + b => c",
            "a =>",
        ],
    );
}

/// Rule 4: the arrow of an arm is the arm's.
#[test]
fn rule_4_the_arrow_of_an_arm() {
    let arm = |arm: &str| format!("MATCH_EXPR[MATCH_KW {HEAD} L_BRACE ARM[{arm}] R_BRACE]");
    exprs(&[
        ("match a { b => c }", &arm("PATTERN[LOWER] FAT_ARROW LOWER")),
        (
            "match a { _ => c }",
            &arm("PATTERN[UNDERSCORE] FAT_ARROW LOWER"),
        ),
        (
            "match a { b => c => d }",
            &arm("PATTERN[LOWER] FAT_ARROW LAMBDA[LOWER FAT_ARROW LOWER]"),
        ),
        // A guard is no lambda.
        (
            "match a { b if c => d }",
            &arm("PATTERN[LOWER] IF_KW LOWER FAT_ARROW LOWER"),
        ),
        (
            "match a { b if (c) => d }",
            &arm("PATTERN[LOWER] IF_KW PRIMARY[L_PAREN LOWER R_PAREN] FAT_ARROW LOWER"),
        ),
        (
            "match a { b if f { c } => d }",
            &arm(
                "PATTERN[LOWER] IF_KW POSTFIX[LOWER TRAILING_BLOCK[L_BRACE LOWER R_BRACE]] \
                 FAT_ARROW LOWER",
            ),
        ),
    ]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            "match a { (b) => c }",
            "match a { b if (c: int) => d }",
            "match a { b if () => d }",
            "match a { b if c catch d => e }",
            "match a { b\n=> c }",
        ],
    );
}

/// Rule 5: an index, a list, a map and the empty map.
#[test]
fn rule_5_square_brackets() {
    let entry = "MAP_ENTRY[LOWER COLON LOWER]";
    exprs(&[
        ("a[b]", "POSTFIX[LOWER L_BRACK LOWER R_BRACK]"),
        (
            "a[b][c]",
            "POSTFIX[POSTFIX[LOWER L_BRACK LOWER R_BRACK] L_BRACK LOWER R_BRACK]",
        ),
        (
            "[a][b]",
            "POSTFIX[LIST_LIT[L_BRACK LOWER R_BRACK] L_BRACK LOWER R_BRACK]",
        ),
        ("[]", "LIST_LIT[L_BRACK R_BRACK]"),
        ("[a]", "LIST_LIT[L_BRACK LOWER R_BRACK]"),
        (
            "[a, b,]",
            "LIST_LIT[L_BRACK LOWER COMMA LOWER COMMA R_BRACK]",
        ),
        ("[:]", "MAP_LIT[L_BRACK COLON R_BRACK]"),
        ("[a: b]", &format!("MAP_LIT[L_BRACK {entry} R_BRACK]")),
        (
            "[a: b, a: b,]",
            &format!("MAP_LIT[L_BRACK {entry} COMMA {entry} COMMA R_BRACK]"),
        ),
        (
            "[(a): b, 1 + 2: c]",
            "MAP_LIT[L_BRACK MAP_ENTRY[PRIMARY[L_PAREN LOWER R_PAREN] COLON LOWER] COMMA \
             MAP_ENTRY[ADDITIVE[INT PLUS INT] COLON LOWER] R_BRACK]",
        ),
        (
            "[[a]: { b: c }]",
            "MAP_LIT[L_BRACK MAP_ENTRY[LIST_LIT[L_BRACK LOWER R_BRACK] COLON RECORD_LIT[L_BRACE \
             REC_ENTRY[LOWER COLON LOWER] R_BRACE]] R_BRACK]",
        ),
        ("- [a]", "UNARY[MINUS LIST_LIT[L_BRACK LOWER R_BRACK]]"),
    ]);
    refused(
        as_expr,
        GRAMMAR,
        &[
            "a[]",
            "a[:]",
            "a[b: c]",
            "a[b, c]",
            "[, a]",
            "[a,, b]",
            "[: a]",
            "[:, a: b]",
            "[a: b, c]",
            "[a, b: c]",
            "[a:]",
            "[a; b]",
        ],
    );
}

/// Rule 6, of values: the two readings of a `<`.
#[test]
fn rule_6_angle_brackets() {
    let tag = "ELEMENT[TAG_START HTML_NAME TAG_SELF_CLOSE]";
    exprs(&[
        ("a < b", "COMPARE[LOWER LT LOWER]"),
        (
            "f() <b",
            "COMPARE[POSTFIX[LOWER CALL_ARGS[L_PAREN R_PAREN]] LT LOWER]",
        ),
        (
            "a[b]<c",
            "COMPARE[POSTFIX[LOWER L_BRACK LOWER R_BRACK] LT LOWER]",
        ),
        ("1 <b", "COMPARE[INT LT LOWER]"),
        ("<b/>", tag),
        ("a < <b/>", &format!("COMPARE[LOWER LT {tag}]")),
        ("<b/> < a", &format!("COMPARE[{tag} LT LOWER]")),
        ("!<b/>", &format!("UNARY[BANG {tag}]")),
        ("a => <b/>", &format!("LAMBDA[LOWER FAT_ARROW {tag}]")),
        (
            "[<b/>, <b/>]",
            &format!("LIST_LIT[L_BRACK {tag} COMMA {tag} R_BRACK]"),
        ),
        (
            "(<></>)",
            "PRIMARY[L_PAREN FRAGMENT[FRAGMENT_START FRAGMENT_END] R_PAREN]",
        ),
        (
            "{ a: <b/> }",
            &format!("RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON {tag}] R_BRACE]"),
        ),
    ]);
    bodies(&[
        ("return <b/>", &format!("RETURN_STMT[RETURN_KW {tag}]")),
        ("let a = <b/>", &format!("LET_STMT[LET_KW LOWER EQ {tag}]")),
        (
            "a\n<b/>\n<b/>",
            &format!("LOWER NEWLINE {tag} NEWLINE {tag}"),
        ),
    ]);
    // Neither markup nor a comparison.
    refused(
        as_expr,
        "R-2.10-P1",
        &[
            "< a",
            "a + < b",
            "f(< a)",
            "[<1]",
            "a == < b",
            "-< a",
            "a => < b",
            "{ a: < b }",
        ],
    );
}

/// Rule 7: an assignment by its place and its operator.
#[test]
fn rule_7_assignments_and_expressions() {
    bodies(&[
        ("a = b", "ASSIGN_STMT[LOWER EQ LOWER]"),
        ("a.b = c", "ASSIGN_STMT[PLACE[LOWER DOT LOWER] EQ LOWER]"),
        (
            "a[b] = c",
            "ASSIGN_STMT[PLACE[LOWER L_BRACK LOWER R_BRACK] EQ LOWER]",
        ),
        (
            "a.b[c].if += d",
            "ASSIGN_STMT[PLACE[LOWER DOT LOWER L_BRACK LOWER R_BRACK DOT IF_KW] PLUS_EQ LOWER]",
        ),
        (
            "a[b[c]][(d)] = e",
            "ASSIGN_STMT[PLACE[LOWER L_BRACK POSTFIX[LOWER L_BRACK LOWER R_BRACK] R_BRACK \
             L_BRACK PRIMARY[L_PAREN LOWER R_PAREN] R_BRACK] EQ LOWER]",
        ),
        ("a\n.b = c", "ASSIGN_STMT[PLACE[LOWER DOT LOWER] EQ LOWER]"),
        (
            "a = b => c",
            "ASSIGN_STMT[LOWER EQ LAMBDA[LOWER FAT_ARROW LOWER]]",
        ),
        // Expressions.
        ("a == b", "COMPARE[LOWER EQ_EQ LOWER]"),
        ("a.b", "POSTFIX[LOWER DOT LOWER]"),
        ("a[b]", "POSTFIX[LOWER L_BRACK LOWER R_BRACK]"),
        (
            "a.b(c)",
            "POSTFIX[POSTFIX[LOWER DOT LOWER] CALL_ARGS[L_PAREN LOWER R_PAREN]]",
        ),
        ("a.b >= c", "COMPARE[POSTFIX[LOWER DOT LOWER] GT_EQ LOWER]"),
    ]);
    refused(
        as_block,
        GRAMMAR,
        &[
            "{ f() = 1 }",
            "{ (a) = 1 }",
            "{ a?.b = 1 }",
            "{ A = 1 }",
            "{ a.B = 1 }",
            "{ it = 1 }",
            "{ 1 = a }",
            "{ a.b().c = 1 }",
            "{ a.{ b } = 1 }",
            "{ a = b = c }",
            "{ a + b = c }",
            "{ [a] = b }",
            "{ { a } = b }",
            "{ a = }",
            "{ a += }",
            "{ let a += 1 }",
        ],
    );
}

/// Rule 8: each suffix that opens a bracket, on one line and on two.
#[test]
fn rule_8_suffixes_and_lines() {
    let call = "POSTFIX[LOWER CALL_ARGS[L_PAREN LOWER R_PAREN]]";
    bodies(&[
        ("f(a)", call),
        ("f\n(a)", "LOWER NEWLINE PRIMARY[L_PAREN LOWER R_PAREN]"),
        ("a\n[b]", "LOWER NEWLINE LIST_LIT[L_BRACK LOWER R_BRACK]"),
        (
            "f\n{ a }",
            "LOWER NEWLINE RECORD_LIT[L_BRACE LOWER R_BRACE]",
        ),
        (
            "f(a)\n{ b; c }",
            &format!("{call} NEWLINE BLOCK[L_BRACE LOWER SEMICOLON LOWER R_BRACE]"),
        ),
        ("(f\n(a))", &format!("PRIMARY[L_PAREN {call} R_PAREN]")),
        ("[f\n(a)]", &format!("LIST_LIT[L_BRACK {call} R_BRACK]")),
        (
            "[a\n[b]]",
            "LIST_LIT[L_BRACK POSTFIX[LOWER L_BRACK LOWER R_BRACK] R_BRACK]",
        ),
        (
            "(f\n\n{ a })",
            "PRIMARY[L_PAREN POSTFIX[LOWER TRAILING_BLOCK[L_BRACE LOWER R_BRACE]] R_PAREN]",
        ),
        // The braces are the innermost bracket again.
        (
            "({ f\n(a) })",
            "PRIMARY[L_PAREN BLOCK[L_BRACE LOWER NEWLINE PRIMARY[L_PAREN LOWER R_PAREN] R_BRACE] \
             R_PAREN]",
        ),
    ]);
    refused(
        as_block,
        GRAMMAR,
        &[
            "{ f\n() }",
            "{ f\n(a, b) }",
            "{ f\n(a: 1) }",
            "{ f\n(a,) }",
            "{ f\n{ a, b.c } }",
        ],
    );
}

/// `block` alone is what a header calls: it never reads a record.
#[test]
fn rule_1a_a_block_is_never_a_record() {
    trees(
        block,
        &[
            ("{}", "BLOCK[L_BRACE R_BRACE]"),
            ("{ a }", "BLOCK[L_BRACE LOWER R_BRACE]"),
            (
                "{ { a } }",
                "BLOCK[L_BRACE RECORD_LIT[L_BRACE LOWER R_BRACE] R_BRACE]",
            ),
        ],
    );
    refused(as_block, GRAMMAR, &["{ a: 1 }", "{ a, b }", "{ ...a }"]);
}
