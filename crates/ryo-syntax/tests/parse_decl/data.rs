//! The declarations of data (§3.3): `type`, `enum`, `error` and `table`.

use crate::common::check::{assert_files, assert_rules};
use crate::support::{FILE, one_report, wrong_tree};

/// `type_decl`: a record's body, or another type after `=`.
#[test]
fn a_type_has_a_body_or_a_type() {
    assert_files(&[
        ("type A = int", "ITEM[TYPE_DECL[TYPE_KW UPPER EQ LOWER]]"),
        (
            "type A<T> = map<str, T>",
            "ITEM[TYPE_DECL[TYPE_KW UPPER TYPE_PARAMS[LT UPPER GT] EQ \
             NAMED_TYPE[LOWER TYPE_ARGS[LT LOWER COMMA UPPER GT]]]]",
        ),
        // The `>` that ends the parameters and the `=` are two tokens (§2.8(1)).
        (
            "type A<T>= T",
            "ITEM[TYPE_DECL[TYPE_KW UPPER TYPE_PARAMS[LT UPPER GT] EQ UPPER]]",
        ),
        // After `=` a `{` begins a type; without one it is the body.
        (
            "type A = { b: int }",
            "ITEM[TYPE_DECL[TYPE_KW UPPER EQ \
             RECORD_TYPE[L_BRACE FIELD[LOWER COLON LOWER] R_BRACE]]]",
        ),
        (
            "type A {}",
            "ITEM[TYPE_DECL[TYPE_KW UPPER RECORD_BODY[L_BRACE R_BRACE]]]",
        ),
        (
            "type A<T> { b: T }",
            "ITEM[TYPE_DECL[TYPE_KW UPPER TYPE_PARAMS[LT UPPER GT] \
             RECORD_BODY[L_BRACE FIELD[LOWER COLON UPPER] R_BRACE]]]",
        ),
    ]);
    assert_rules(&[
        (FILE, "type", "G-program"),
        (FILE, "type A", "G-program"),
        (FILE, "type A int", "G-program"),
        (FILE, "type A =", "G-program"),
        (FILE, "type A: int", "G-program"),
        (FILE, "type A(b: int)", "G-program"),
        (FILE, "type A.B = int", "G-program"),
        (FILE, "type A { b: int", "G-program"),
        (FILE, "type { a: int }", "G-program"),
        (FILE, "type a = int", "R-2.4-3"),
        (FILE, "type int = str", "R-2.4-3"),
        (FILE, "type _ = int", "R-2.4-1"),
        (FILE, "type match = int", "R-2.5-1"),
        (FILE, "type myType { a: int }", "R-2.4-2"),
    ]);
}

/// `record_body`, `isep`, `type_member`, `field` and `spread`: a `,` or a
/// new line between members, one of them, and one after the last.
#[test]
fn a_body_has_members_between_separators() {
    assert_files(&[
        (
            "type A { b: int, c?: str = \"d\", ...E, }",
            "ITEM[TYPE_DECL[TYPE_KW UPPER RECORD_BODY[L_BRACE FIELD[LOWER COLON LOWER] COMMA \
             FIELD[LOWER QUESTION COLON LOWER EQ STRING] COMMA SPREAD[DOT_DOT_DOT UPPER] COMMA \
             R_BRACE]]]",
        ),
        (
            "type A {\n  b: int\n\n  // a comment\n  ...c.D\n}",
            "ITEM[TYPE_DECL[TYPE_KW UPPER RECORD_BODY[L_BRACE FIELD[LOWER COLON LOWER] NEWLINE \
             SPREAD[DOT_DOT_DOT QUAL_UPPER[LOWER DOT UPPER]] NEWLINE R_BRACE]]]",
        ),
        // A `,` at the end of a line takes the new line with it (§2.9(2)).
        (
            "type A {\n  b: int,\n  c: int,\n}",
            "ITEM[TYPE_DECL[TYPE_KW UPPER RECORD_BODY[L_BRACE FIELD[LOWER COLON LOWER] COMMA \
             FIELD[LOWER COLON LOWER] COMMA R_BRACE]]]",
        ),
        (
            "type A { ...{ b: int } }",
            "ITEM[TYPE_DECL[TYPE_KW UPPER RECORD_BODY[L_BRACE SPREAD[DOT_DOT_DOT \
             RECORD_TYPE[L_BRACE FIELD[LOWER COLON LOWER] R_BRACE]] R_BRACE]]]",
        ),
    ]);
    assert_rules(&[
        (FILE, "type A { , }", "G-program"),
        (FILE, "type A { b }", "G-program"),
        (FILE, "type A { b: }", "G-program"),
        (FILE, "type A { b int }", "G-program"),
        (FILE, "type A { b:? int }", "G-program"),
        (FILE, "type A { b??: int }", "G-program"),
        (FILE, "type A { b: int,, c: int }", "G-program"),
        (FILE, "type A { b: int; c: int }", "G-program"),
        (FILE, "type A { b: int\n  , c: int }", "G-program"),
        (FILE, "type A { ... }", "G-program"),
        (FILE, "type A { b: int unique }", "G-program"),
        (FILE, "type A { fn b() {} }", "G-program"),
        (FILE, "type A { \"b\": int }", "G-program"),
        (FILE, "type A { ..b }", "G-program"),
        (FILE, "type A { ...b }", "R-2.4-3"),
        (FILE, "type A { myField: int }", "R-2.4-2"),
        (FILE, "type A { b: int, myField?: int }", "R-2.4-2"),
    ]);
}

/// `invariant`: the condition is read as far as it goes, so the `else` after
/// an `if` with a block is the invariant's (§3.9(1a)).
#[test]
fn an_invariant_has_a_condition_and_a_message() {
    assert_files(&[
        (
            "type A { require b > 0 else \"c\" }",
            "ITEM[TYPE_DECL[TYPE_KW UPPER RECORD_BODY[L_BRACE \
             INVARIANT[REQUIRE_KW COMPARE[LOWER GT INT] ELSE_KW STRING] R_BRACE]]]",
        ),
        (
            "type A { require if a { b } else \"c\" }",
            "ITEM[TYPE_DECL[TYPE_KW UPPER RECORD_BODY[L_BRACE INVARIANT[REQUIRE_KW \
             IF_EXPR[IF_KW HEAD_EXPR[LOWER] BLOCK[L_BRACE LOWER R_BRACE]] \
             ELSE_KW STRING] R_BRACE]]]",
        ),
        (
            "type A { require if a { b } else { c } else \"d\" }",
            "ITEM[TYPE_DECL[TYPE_KW UPPER RECORD_BODY[L_BRACE INVARIANT[REQUIRE_KW \
             IF_EXPR[IF_KW HEAD_EXPR[LOWER] BLOCK[L_BRACE LOWER R_BRACE] \
             ELSE_KW BLOCK[L_BRACE LOWER R_BRACE]] ELSE_KW STRING] R_BRACE]]]",
        ),
        // The `else` may stand on the next line (§2.9(3)).
        (
            "type A {\n  require b\n    else \"c\"\n  d: int\n}",
            "ITEM[TYPE_DECL[TYPE_KW UPPER RECORD_BODY[L_BRACE \
             INVARIANT[REQUIRE_KW LOWER ELSE_KW STRING] NEWLINE \
             FIELD[LOWER COLON LOWER] NEWLINE R_BRACE]]]",
        ),
        (
            "table A { b: int, require c else \"d\", e: int }",
            "ITEM[TABLE_DECL[TABLE_KW UPPER L_BRACE COLUMN[LOWER COLON LOWER] COMMA \
             INVARIANT[REQUIRE_KW LOWER ELSE_KW STRING] COMMA COLUMN[LOWER COLON LOWER] R_BRACE]]",
        ),
    ]);
    assert_rules(&[
        (FILE, "type A { require }", "G-program"),
        (FILE, "type A { require b }", "G-program"),
        (FILE, "type A { require b else }", "G-program"),
        (FILE, "type A { require b else c }", "G-program"),
        (FILE, "type A { require b else 'c' }", "G-program"),
        (FILE, "type A { require else \"c\" }", "G-program"),
        (FILE, "type A { require b, c: int }", "G-program"),
        // A type of a record has fields alone.
        (FILE, "type A = { require b else \"c\" }", "G-program"),
        (FILE, "type A = { ...B }", "G-program"),
    ]);
    // §3.3(5).
    one_report(FILE, "type A { require b else \"{c}\" }", "R-3.3-5", "\"");
    // One that touches the word before it breaks that rule alone (§2.7).
    one_report(FILE, "type A { require b else\"{c}\" }", "R-2.7-P4", "\"");
    one_report(
        FILE,
        "table A { b: int, require b else \"{c}\", d: int }",
        "R-3.3-5",
        "\"",
    );
}

/// `enum_decl` and `case`: one case at least, and one parameter at least in
/// the parentheses of a case.
#[test]
fn an_enum_has_cases() {
    assert_files(&[
        (
            "enum A { b }",
            "ITEM[ENUM_DECL[ENUM_KW UPPER L_BRACE CASE[LOWER] R_BRACE]]",
        ),
        (
            "enum A<T> {\n  b,\n  c(d: T, e: int = 1,)\n  f\n}",
            "ITEM[ENUM_DECL[ENUM_KW UPPER TYPE_PARAMS[LT UPPER GT] L_BRACE CASE[LOWER] COMMA \
             CASE[LOWER L_PAREN PARAMS[PARAM[LOWER COLON UPPER] COMMA \
             PARAM[LOWER COLON LOWER EQ INT] COMMA] R_PAREN] NEWLINE CASE[LOWER] NEWLINE R_BRACE]]",
        ),
        (
            "enum A { b, }",
            "ITEM[ENUM_DECL[ENUM_KW UPPER L_BRACE CASE[LOWER] COMMA R_BRACE]]",
        ),
    ]);
    assert_rules(&[
        (FILE, "enum", "G-program"),
        (FILE, "enum A", "G-program"),
        (FILE, "enum A = b", "G-program"),
        (FILE, "enum A {\n}", "G-program"),
        (FILE, "enum A { b c }", "G-program"),
        (FILE, "enum A { b | c }", "G-program"),
        (FILE, "enum A { b; c }", "G-program"),
        (FILE, "enum A { b = 1 }", "G-program"),
        (FILE, "enum A { .b }", "G-program"),
        (FILE, "enum A { b(int) }", "G-program"),
        (FILE, "enum A { b(,) }", "G-program"),
        (FILE, "enum a { b }", "R-2.4-3"),
        (FILE, "enum A { B }", "R-2.4-3"),
        (FILE, "enum A { b, B(c: int) }", "R-2.4-3"),
        (FILE, "enum A { if }", "R-2.5-1"),
        (FILE, "enum A { _ }", "R-2.4-1"),
        (FILE, "enum A { myCase }", "R-2.4-2"),
        (FILE, "enum A { myCase(b: int), c }", "R-2.4-2"),
    ]);
}

/// `error_decl`: an `INT` for its status, whatever its range (§3.3(3) is not
/// the grammar's to check).
#[test]
fn an_error_has_a_status() {
    assert_files(&[
        (
            "error A -> 404",
            "ITEM[ERROR_DECL[ERROR_KW UPPER THIN_ARROW INT]]",
        ),
        (
            "error A -> 0x190",
            "ITEM[ERROR_DECL[ERROR_KW UPPER THIN_ARROW INT]]",
        ),
        (
            "error A(b: { c: int }) -> 7",
            "ITEM[ERROR_DECL[ERROR_KW UPPER L_PAREN PARAMS[PARAM[LOWER COLON \
             RECORD_TYPE[L_BRACE FIELD[LOWER COLON LOWER] R_BRACE]]] R_PAREN THIN_ARROW INT]]",
        ),
    ]);
    assert_rules(&[
        (FILE, "error", "G-program"),
        (FILE, "error A", "G-program"),
        (FILE, "error A ->", "G-program"),
        (FILE, "error A 404", "G-program"),
        (FILE, "error A => 404", "G-program"),
        (FILE, "error A -> not_found", "G-program"),
        (FILE, "error A -> 40.4", "G-program"),
        (FILE, "error A -> -404", "G-program"),
        (FILE, "error A<T> -> 404", "G-program"),
        (FILE, "error A { b: int } -> 404", "G-program"),
        (FILE, "error a -> 404", "R-2.4-3"),
        (FILE, "error myError -> 404", "R-2.4-2"),
    ]);
}

/// `table_decl` and `column`, with the name it is stored under.
#[test]
fn a_table_has_columns() {
    assert_files(&[
        (
            "table A {}",
            "ITEM[TABLE_DECL[TABLE_KW UPPER L_BRACE R_BRACE]]",
        ),
        (
            "table A as \"b\" {\n}",
            "ITEM[TABLE_DECL[TABLE_KW UPPER AS_KW STRING L_BRACE R_BRACE]]",
        ),
        (
            "table A { b: int, c: str? = \"d\"\n e: f.G }",
            "ITEM[TABLE_DECL[TABLE_KW UPPER L_BRACE COLUMN[LOWER COLON LOWER] COMMA \
             COLUMN[LOWER COLON TYPE[LOWER QUESTION] EQ STRING] NEWLINE \
             COLUMN[LOWER COLON QUAL_UPPER[LOWER DOT UPPER]] R_BRACE]]",
        ),
    ]);
    assert_rules(&[
        (FILE, "table A", "G-program"),
        (FILE, "table A = B", "G-program"),
        (FILE, "table A<T> {}", "G-program"),
        (FILE, "table A as {}", "G-program"),
        (FILE, "table A as b {}", "G-program"),
        (FILE, "table A \"b\" {}", "G-program"),
        (FILE, "table A as 'b' {}", "G-program"),
        (FILE, "table A as \"b\" as \"c\" {}", "G-program"),
        (FILE, "table A { b }", "G-program"),
        (FILE, "table A { b?: int }", "G-program"),
        (FILE, "table A { ...B }", "G-program"),
        (FILE, "table A { b: int; c: int }", "G-program"),
        (FILE, "table a {}", "R-2.4-3"),
        (FILE, "table A { _: int }", "R-2.4-1"),
        (FILE, "table A { myColumn: int unique }", "R-2.4-2"),
        (FILE, "table A as \"{b}\" {}", "R-3.3-5"),
    ]);
}

/// `column_mod` (§3.9(9)): after the type or the default, any of them in any
/// order.
#[test]
fn modifiers_follow_a_columns_type_or_default() {
    assert_files(&[
        (
            "table A { b: id key unique cascade }",
            "ITEM[TABLE_DECL[TABLE_KW UPPER L_BRACE \
             COLUMN[LOWER COLON LOWER KEY_KW UNIQUE_KW CASCADE_KW] R_BRACE]]",
        ),
        (
            "table A { b: id via C as \"d\" cascade, e: id via f }",
            "ITEM[TABLE_DECL[TABLE_KW UPPER L_BRACE COLUMN[LOWER COLON LOWER \
             COLUMN_MOD[VIA_KW UPPER] COLUMN_MOD[AS_KW STRING] CASCADE_KW] COMMA \
             COLUMN[LOWER COLON LOWER COLUMN_MOD[VIA_KW LOWER]] R_BRACE]]",
        ),
        (
            "table A { b: int = 1 key, c: str = d unique as \"e\"\n f: G = h via I cascade }",
            "ITEM[TABLE_DECL[TABLE_KW UPPER L_BRACE \
             COLUMN[LOWER COLON LOWER EQ INT KEY_KW] COMMA \
             COLUMN[LOWER COLON LOWER EQ LOWER UNIQUE_KW COLUMN_MOD[AS_KW STRING]] NEWLINE \
             COLUMN[LOWER COLON UPPER EQ LOWER COLUMN_MOD[VIA_KW UPPER] CASCADE_KW] R_BRACE]]",
        ),
        (
            "table A { b: int = c + 1 unique }",
            "ITEM[TABLE_DECL[TABLE_KW UPPER L_BRACE \
             COLUMN[LOWER COLON LOWER EQ ADDITIVE[LOWER PLUS INT] UNIQUE_KW] R_BRACE]]",
        ),
        // A modifier after every form of a type.
        (
            "table A { b: str? key, c: [int] key, d: str(1..) key, e: map<str, int> key }",
            "ITEM[TABLE_DECL[TABLE_KW UPPER L_BRACE \
             COLUMN[LOWER COLON TYPE[LOWER QUESTION] KEY_KW] COMMA \
             COLUMN[LOWER COLON LIST_TYPE[L_BRACK LOWER R_BRACK] KEY_KW] COMMA \
             COLUMN[LOWER COLON NAMED_TYPE[LOWER REFINEMENT[L_PAREN RANGE_SPEC[INT DOT_DOT] R_PAREN]] \
             KEY_KW] COMMA \
             COLUMN[LOWER COLON NAMED_TYPE[LOWER TYPE_ARGS[LT LOWER COMMA LOWER GT]] KEY_KW] R_BRACE]]",
        ),
    ]);
    assert_rules(&[
        (FILE, "table A { b: int key = 1 }", "G-program"),
        (FILE, "table A { b: int index }", "G-program"),
        (FILE, "table A { b: int unique(b) }", "G-program"),
        (FILE, "table A { b: int via }", "G-program"),
        (FILE, "table A { b: int via \"c\" }", "G-program"),
        (FILE, "table A { b: int via c.D }", "G-program"),
        (FILE, "table A { b: int as }", "G-program"),
        (FILE, "table A { b: int as c }", "G-program"),
        (FILE, "table A { b: int as 'c' }", "G-program"),
        (FILE, "table A { b: int via if }", "R-2.5-1"),
        (FILE, "table A { b: int via _ }", "R-2.4-1"),
        (FILE, "table A { b: int via myTable cascade }", "R-2.4-2"),
        (FILE, "table A { b: int as \"{c}\" key }", "R-3.3-5"),
        (FILE, "table A { b: int = c as\"d\" }", "R-2.7-P4"),
    ]);
}

/// `index_decl` and `unique_decl`: one column at least, and no `,` after the
/// last.
#[test]
fn an_index_names_columns() {
    assert_files(&[(
        "table A { index(b), unique(b, c)\n unique(\n  b\n  ,\n  c\n ) }",
        "ITEM[TABLE_DECL[TABLE_KW UPPER L_BRACE \
         INDEX_DECL[INDEX_KW L_PAREN LOWER R_PAREN] COMMA \
         UNIQUE_DECL[UNIQUE_KW L_PAREN LOWER COMMA LOWER R_PAREN] NEWLINE \
         UNIQUE_DECL[UNIQUE_KW L_PAREN LOWER COMMA LOWER R_PAREN] R_BRACE]]",
    )]);
    for word in ["index", "unique"] {
        for (columns, rule) in [
            ("", "G-program"),
            ("()", "G-program"),
            ("(b,)", "G-program"),
            ("(,b)", "G-program"),
            ("(b c)", "G-program"),
            ("(b.c)", "G-program"),
            ("(b: int)", "G-program"),
            ("(b", "G-program"),
            (" b", "G-program"),
            ("(B)", "R-2.4-3"),
            ("(_)", "R-2.4-1"),
            ("(b, if)", "R-2.5-1"),
            ("(myColumn, b)", "R-2.4-2"),
        ] {
            let text = format!("table A {{ {word}{columns} }}");
            assert_rules(&[(FILE, &text, rule)]);
        }
    }
}

/// `policy_decl`: for one of three actions, which are no words of §2.5.
#[test]
fn a_policy_is_for_an_action() {
    for action in ["read", "write", "create"] {
        assert_files(&[(
            &format!("table A {{ {action}: int, policy {action} = b == 1, {action}s: int }}"),
            "ITEM[TABLE_DECL[TABLE_KW UPPER L_BRACE COLUMN[LOWER COLON LOWER] COMMA \
             POLICY_DECL[POLICY_KW LOWER EQ COMPARE[LOWER EQ_EQ INT]] COMMA \
             COLUMN[LOWER COLON LOWER] R_BRACE]]",
        )]);
    }
    assert_rules(&[
        (FILE, "table A { policy }", "G-program"),
        (FILE, "table A { policy read }", "G-program"),
        (FILE, "table A { policy = b }", "G-program"),
        (FILE, "table A { policy read = }", "G-program"),
        (FILE, "table A { policy read write = b }", "G-program"),
        (FILE, "table A { policy read, write = b }", "G-program"),
        (FILE, "table A { policy Read = b }", "G-program"),
        (FILE, "table A { policy if = b }", "G-program"),
        (FILE, "table A { policy \"read\" = b }", "G-program"),
        (FILE, "table A { policy myRead = b }", "R-2.4-2"),
    ]);
    one_report(FILE, "table A { policy update = 1 }", "G-program", "update");
}

/// A `(` or a name that a member lacks does not hide the members after it.
#[test]
fn a_member_that_is_wrong_leaves_the_others() {
    wrong_tree(
        "table A {\n  B: int unique\n  index(b, C)\n  c: int\n}",
        "ITEM[TABLE_DECL[TABLE_KW UPPER L_BRACE \
         COLUMN[ERROR[UPPER] COLON LOWER UNIQUE_KW] NEWLINE \
         INDEX_DECL[INDEX_KW L_PAREN LOWER COMMA ERROR[UPPER] R_PAREN] NEWLINE \
         COLUMN[LOWER COLON LOWER] NEWLINE R_BRACE]]",
    );
    wrong_tree(
        "enum A { b, c d, e }",
        "ITEM[ENUM_DECL[ENUM_KW UPPER L_BRACE CASE[LOWER] COMMA CASE[LOWER] ERROR[LOWER] COMMA \
         CASE[LOWER] R_BRACE]]",
    );
}
