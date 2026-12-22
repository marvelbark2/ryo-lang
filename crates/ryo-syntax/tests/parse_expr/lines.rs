//! Where a statement ends (§2.9), as the grammar meets it: each clause in
//! turn, with what it joins and what it does not. The decision is the parser
//! core's; these texts show that the grammar gives it the brackets and the
//! contexts it needs, and reads its `NEWLINE`.

use crate::{GRAMMAR, as_block, bodies, exprs, refused};

/// Clause 1: in parentheses, square brackets, a hole and a tag.
#[test]
fn clause_1_in_brackets_a_line_end_is_white_space() {
    bodies(&[
        (
            "f(a\n, b\n)",
            "POSTFIX[LOWER CALL_ARGS[L_PAREN LOWER COMMA LOWER R_PAREN]]",
        ),
        (
            "(a\n- b)",
            "PRIMARY[L_PAREN ADDITIVE[LOWER MINUS LOWER] R_PAREN]",
        ),
        (
            "(a\n<b)",
            "PRIMARY[L_PAREN COMPARE[LOWER LT LOWER] R_PAREN]",
        ),
        ("[a\n, b\n]", "LIST_LIT[L_BRACK LOWER COMMA LOWER R_BRACK]"),
        ("a[\nb\n]", "POSTFIX[LOWER L_BRACK LOWER R_BRACK]"),
        ("[\n:\n]", "MAP_LIT[L_BRACK COLON R_BRACK]"),
        // A suffix on the next line, and a trailing block.
        (
            "(f\n(a)\n[b])",
            "PRIMARY[L_PAREN POSTFIX[POSTFIX[LOWER CALL_ARGS[L_PAREN LOWER R_PAREN]] \
             L_BRACK LOWER R_BRACK] R_PAREN]",
        ),
        (
            "g(f\n{ a; b })",
            "POSTFIX[LOWER CALL_ARGS[L_PAREN POSTFIX[LOWER TRAILING_BLOCK[L_BRACE LOWER SEMICOLON \
             LOWER R_BRACE]] R_PAREN]]",
        ),
        // The hole of a string, and a tag.
        (
            "\"{a\n- b\n}\"",
            "TEMPLATE[STRING_START TEMPLATE_HOLE[L_BRACE ADDITIVE[LOWER MINUS LOWER] R_BRACE] \
             STRING_END]",
        ),
        (
            "<p\n  a\n/>",
            "ELEMENT[TAG_START HTML_NAME ATTR_NAME TAG_SELF_CLOSE]",
        ),
    ]);
    refused(
        as_block,
        GRAMMAR,
        &[
            "{ (a\nb) }",
            "{ f(a\nb) }",
            "{ [a\nb] }",
            "{ a[b\nc] }",
            "{ \"{a\nb}\" }",
        ],
    );
}

/// Clause 1 asks for the innermost bracket: braces in parentheses hold
/// statements again.
#[test]
fn clause_1_looks_at_the_innermost_bracket_alone() {
    bodies(&[
        (
            "f(a => {\n  b\n  - c\n})",
            "POSTFIX[LOWER CALL_ARGS[L_PAREN LAMBDA[LOWER FAT_ARROW BLOCK[L_BRACE LOWER NEWLINE \
             UNARY[MINUS LOWER] NEWLINE R_BRACE]] R_PAREN]]",
        ),
        (
            "([{\n  a: 1\n  b: 2\n}])",
            "PRIMARY[L_PAREN LIST_LIT[L_BRACK RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON INT] NEWLINE \
             REC_ENTRY[LOWER COLON INT] NEWLINE R_BRACE] R_BRACK] R_PAREN]",
        ),
        (
            "f(a.{\n  b\n  c\n})",
            "POSTFIX[LOWER CALL_ARGS[L_PAREN POSTFIX[LOWER PROJECTION[DOT_L_BRACE LOWER NEWLINE \
             LOWER NEWLINE R_BRACE]] R_PAREN]]",
        ),
        (
            "\"{f {\n  a\n  b\n}}\"",
            "TEMPLATE[STRING_START TEMPLATE_HOLE[L_BRACE POSTFIX[LOWER TRAILING_BLOCK[L_BRACE LOWER \
             NEWLINE LOWER NEWLINE R_BRACE]] R_BRACE] STRING_END]",
        ),
        (
            "f {\n  a(b\n  , c)\n  d\n}",
            "POSTFIX[LOWER TRAILING_BLOCK[L_BRACE POSTFIX[LOWER CALL_ARGS[L_PAREN LOWER COMMA LOWER \
             R_PAREN]] NEWLINE LOWER NEWLINE R_BRACE]]",
        ),
    ]);
}

/// Clause 2, the binary operators: each at the end of a line.
#[test]
fn clause_2_an_operator_at_the_end_of_a_line_joins_the_next() {
    for (op, token, node) in [
        ("+", "PLUS", "ADDITIVE"),
        ("-", "MINUS", "ADDITIVE"),
        ("*", "STAR", "TERM"),
        ("/", "SLASH", "TERM"),
        ("%", "PERCENT", "TERM"),
        ("==", "EQ_EQ", "COMPARE"),
        ("!=", "BANG_EQ", "COMPARE"),
        ("<", "LT", "COMPARE"),
        ("<=", "LT_EQ", "COMPARE"),
        (">", "GT", "COMPARE"),
        (">=", "GT_EQ", "COMPARE"),
        ("in", "IN_KW", "COMPARE"),
        ("&&", "AMP_AMP", "AND_EXPR"),
        ("||", "PIPE_PIPE", "OR_EXPR"),
        ("??", "QUESTION_QUESTION", "COALESCE"),
        ("..", "DOT_DOT", "RANGE"),
        ("..<", "DOT_DOT_LT", "RANGE"),
    ] {
        bodies(&[(
            &format!("a {op}\n\n  // a comment\n  b\nc"),
            &format!("{node}[LOWER {token} LOWER] NEWLINE LOWER"),
        )]);
    }
    bodies(&[(
        "a is\n.b\nc",
        "COMPARE[LOWER IS_KW PATTERN[ALT[DOT LOWER]]] NEWLINE LOWER",
    )]);
}

/// Clause 2, the other groups of its table.
#[test]
fn clause_2_a_token_that_needs_more_joins_the_next_line() {
    for (op, token) in [
        ("=", "EQ"),
        ("+=", "PLUS_EQ"),
        ("-=", "MINUS_EQ"),
        ("*=", "STAR_EQ"),
        ("/=", "SLASH_EQ"),
        ("%=", "PERCENT_EQ"),
    ] {
        bodies(&[(
            &format!("a {op}\nb"),
            &format!("ASSIGN_STMT[LOWER {token} LOWER]"),
        )]);
    }
    bodies(&[
        ("a =>\nb", "LAMBDA[LOWER FAT_ARROW LOWER]"),
        (
            "let a:\nint =\n1",
            "LET_STMT[LET_KW LOWER COLON LOWER EQ INT]",
        ),
        (
            "for a,\nb in\nc { d }",
            "FOR_STMT[FOR_KW LOWER COMMA LOWER IN_KW HEAD_EXPR[LOWER] BLOCK[L_BRACE LOWER R_BRACE]]",
        ),
        ("a.\nb", "POSTFIX[LOWER DOT LOWER]"),
        ("a?.\nb", "POSTFIX[LOWER QUESTION_DOT LOWER]"),
        (
            "a is b |\nc",
            "COMPARE[LOWER IS_KW PATTERN[LOWER PIPE LOWER]]",
        ),
        // Opening brackets.
        ("(\na)", "PRIMARY[L_PAREN LOWER R_PAREN]"),
        ("[\na]", "LIST_LIT[L_BRACK LOWER R_BRACK]"),
        ("{\n}", "RECORD_LIT[L_BRACE R_BRACE]"),
        (
            "a.{\nb }",
            "POSTFIX[LOWER PROJECTION[DOT_L_BRACE LOWER R_BRACE]]",
        ),
        // Words.
        (
            "if a { b } else\n{ c }",
            "IF_EXPR[IF_KW HEAD_EXPR[LOWER] BLOCK[L_BRACE LOWER R_BRACE] ELSE_KW \
             BLOCK[L_BRACE LOWER R_BRACE]]",
        ),
        (
            "a catch\nb => c",
            "CATCH_EXPR[LOWER CATCH_KW HANDLER[LOWER FAT_ARROW LOWER]]",
        ),
        ("throw\na", "UNARY[THROW_KW LOWER]"),
    ]);
}

/// Clause 2: the `>` of a tag and of a type, and words that its table leaves
/// out.
#[test]
fn clause_2_names_no_other_token() {
    bodies(&[
        (
            "<p></p>\n- a",
            "ELEMENT[TAG_START HTML_NAME TAG_END END_TAG_START HTML_NAME TAG_END] NEWLINE \
             UNARY[MINUS LOWER]",
        ),
        (
            "<br>\n- a",
            "ELEMENT[TAG_START HTML_NAME TAG_END] NEWLINE UNARY[MINUS LOWER]",
        ),
        ("return\na", "RETURN_STMT[RETURN_KW] NEWLINE LOWER"),
    ]);
    refused(
        as_block,
        GRAMMAR,
        &[
            "{ let a: stream<int>\n= b }",
            "{ let\na = b }",
            "{ !\na }",
            "{ if\na { b } }",
            "{ match\na { b => c } }",
            "{ require\na }",
        ],
    );
}

/// Clause 3: the tokens that go on with the line before.
#[test]
fn clause_3_a_line_that_begins_with_one_of_its_tokens_goes_on() {
    bodies(&[
        ("a\n.b", "POSTFIX[LOWER DOT LOWER]"),
        ("a\n?.b", "POSTFIX[LOWER QUESTION_DOT LOWER]"),
        (
            "a\n.{ b }",
            "POSTFIX[LOWER PROJECTION[DOT_L_BRACE LOWER R_BRACE]]",
        ),
        ("a\n?? b", "COALESCE[LOWER QUESTION_QUESTION LOWER]"),
        ("a\n&& b", "AND_EXPR[LOWER AMP_AMP LOWER]"),
        ("a\n|| b", "OR_EXPR[LOWER PIPE_PIPE LOWER]"),
        (
            "if a { b }\nelse { c }",
            "IF_EXPR[IF_KW HEAD_EXPR[LOWER] BLOCK[L_BRACE LOWER R_BRACE] ELSE_KW \
             BLOCK[L_BRACE LOWER R_BRACE]]",
        ),
        (
            "require a\nelse b",
            "REQUIRE_STMT[REQUIRE_KW LOWER ELSE_KW LOWER]",
        ),
        (
            "a\n\n  // a comment\n\ncatch b => c",
            "CATCH_EXPR[LOWER CATCH_KW HANDLER[LOWER FAT_ARROW LOWER]]",
        ),
        // Even where the author meant a value of an enum.
        (
            "a(b)\n.c",
            "POSTFIX[POSTFIX[LOWER CALL_ARGS[L_PAREN LOWER R_PAREN]] DOT LOWER]",
        ),
        (
            "let a = b\n  .c(d)\n  .e",
            "LET_STMT[LET_KW LOWER EQ POSTFIX[POSTFIX[POSTFIX[LOWER DOT LOWER] CALL_ARGS[L_PAREN \
             LOWER R_PAREN]] DOT LOWER]]",
        ),
    ]);
    refused(as_block, GRAMMAR, &["{ return\n.a.b.\n}", "{ a\n&&\n}"]);
}

/// The exception of clause 3: arms by lines whose patterns are cases, and the
/// brackets inside an arm for which it does not hold.
#[test]
fn clause_3_a_dot_begins_an_arm() {
    let arms = "ARM[PATTERN[ALT[DOT LOWER]] FAT_ARROW LOWER] NEWLINE \
                ARM[PATTERN[ALT[DOT LOWER]] FAT_ARROW LOWER] NEWLINE";
    exprs(&[
        (
            "match a {\n  .b => c\n  .d => e\n}",
            &format!("MATCH_EXPR[MATCH_KW HEAD_EXPR[LOWER] L_BRACE {arms} R_BRACE]"),
        ),
        (
            "a catch {\n  .b => c\n  .d => e\n}",
            &format!("CATCH_EXPR[LOWER CATCH_KW HANDLER[L_BRACE {arms} R_BRACE]]"),
        ),
        // Any other token of the clause still goes on, and a `,` ends an arm.
        (
            "match a {\n  .b => c\n  ?.d\n  ?? e,\n  .f => g\n}",
            "MATCH_EXPR[MATCH_KW HEAD_EXPR[LOWER] L_BRACE \
             ARM[PATTERN[ALT[DOT LOWER]] FAT_ARROW COALESCE[POSTFIX[LOWER QUESTION_DOT LOWER] \
             QUESTION_QUESTION LOWER]] COMMA \
             ARM[PATTERN[ALT[DOT LOWER]] FAT_ARROW LOWER] NEWLINE R_BRACE]",
        ),
        // In braces of another kind the `.` goes on, in an arm too.
        (
            "match a {\n  .b => {\n    c\n    .d\n  }\n  .e => f\n}",
            "MATCH_EXPR[MATCH_KW HEAD_EXPR[LOWER] L_BRACE \
             ARM[PATTERN[ALT[DOT LOWER]] FAT_ARROW BLOCK[L_BRACE POSTFIX[LOWER DOT LOWER] NEWLINE \
             R_BRACE]] NEWLINE \
             ARM[PATTERN[ALT[DOT LOWER]] FAT_ARROW LOWER] NEWLINE R_BRACE]",
        ),
        // In parentheses no line ends, so clause 1 decides before.
        (
            "match a {\n  .b => (c\n    .d)\n}",
            "MATCH_EXPR[MATCH_KW HEAD_EXPR[LOWER] L_BRACE \
             ARM[PATTERN[ALT[DOT LOWER]] FAT_ARROW PRIMARY[L_PAREN POSTFIX[LOWER DOT LOWER] \
             R_PAREN]] NEWLINE R_BRACE]",
        ),
        // After the braces the innermost bracket is the outer one again.
        (
            "f {\n  match a { b => c }\n  .d\n}",
            "POSTFIX[LOWER TRAILING_BLOCK[L_BRACE POSTFIX[MATCH_EXPR[MATCH_KW HEAD_EXPR[LOWER] \
             L_BRACE ARM[PATTERN[LOWER] FAT_ARROW LOWER] R_BRACE] DOT LOWER] NEWLINE R_BRACE]]",
        ),
    ]);
}

/// Clause 4: every other line end ends the statement.
#[test]
fn clause_4_any_other_line_end_ends_the_statement() {
    bodies(&[
        ("a\nb", "LOWER NEWLINE LOWER"),
        ("a\n(b)", "LOWER NEWLINE PRIMARY[L_PAREN LOWER R_PAREN]"),
        ("a\n[b]", "LOWER NEWLINE LIST_LIT[L_BRACK LOWER R_BRACK]"),
        ("a\n- b", "LOWER NEWLINE UNARY[MINUS LOWER]"),
        ("a\n!b", "LOWER NEWLINE UNARY[BANG LOWER]"),
        (
            "a\n<b/>",
            "LOWER NEWLINE ELEMENT[TAG_START HTML_NAME TAG_SELF_CLOSE]",
        ),
        (
            "f\n{ a: b }",
            "LOWER NEWLINE RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON LOWER] R_BRACE]",
        ),
        // Several are one, and a comment changes nothing.
        ("a\n\n\n  // b\n\nc", "LOWER NEWLINE LOWER"),
        ("a // b\nc\n", "LOWER NEWLINE LOWER NEWLINE"),
        // `;` does the same, and as often as one likes.
        ("a; b;", "LOWER SEMICOLON LOWER SEMICOLON"),
        (
            "; a;;\n; b",
            "SEMICOLON LOWER SEMICOLON SEMICOLON NEWLINE SEMICOLON LOWER",
        ),
    ]);
    refused(
        as_block,
        GRAMMAR,
        &[
            "{ a b }",
            "{ a\n* b }",
            "{ a\n== b }",
            "{ a\nin b }",
            "{ a\nis b }",
            "{ a\n= b }",
            "{ let a\n= b }",
            "{ if a\n{ b } }",
            "{ while a\n{ b } }",
            "{ a\n=> b }",
        ],
    );
}
