//! The declarations of a service (§3.3): routes, `group`, `context`, `job`,
//! `on` and `client`.

use crate::common::check::{assert_files, assert_rules};
use crate::support::{FILE, one_report, wrong_tree};

const HTTP_VERBS: [&str; 5] = ["get", "post", "put", "patch", "delete"];

/// `route_decl` with each `verb`, a block, or a function after `=>`.
#[test]
fn a_route_has_a_block_or_a_function() {
    for verb in HTTP_VERBS {
        let kind = format!("{}_KW", verb.to_uppercase());
        assert_files(&[
            (
                &format!("{verb} \"/\" {{}}"),
                &format!("ITEM[ROUTE_DECL[{kind} PATH BLOCK[L_BRACE R_BRACE]]]"),
            ),
            (
                &format!("{verb} \"/a/{{b}}\"() => c.d.e"),
                &format!(
                    "ITEM[ROUTE_DECL[{kind} PATH L_PAREN R_PAREN FAT_ARROW \
                     QUAL_LOWER[LOWER DOT LOWER DOT LOWER]]]"
                ),
            ),
        ]);
    }
    assert_files(&[
        // The function may stand on the next line (§2.9(2)).
        (
            "get \"/a\" =>\n  b",
            "ITEM[ROUTE_DECL[GET_KW PATH FAT_ARROW QUAL_LOWER[LOWER]]]",
        ),
        (
            "get \"/a\" with { b: 1 } => c",
            "ITEM[ROUTE_DECL[GET_KW PATH \
             OPTIONS[WITH_KW RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON INT] R_BRACE]] \
             FAT_ARROW QUAL_LOWER[LOWER]]]",
        ),
        (
            "get \"/a\" with {} {}",
            "ITEM[ROUTE_DECL[GET_KW PATH OPTIONS[WITH_KW RECORD_LIT[L_BRACE R_BRACE]] \
             BLOCK[L_BRACE R_BRACE]]]",
        ),
    ]);
    assert_rules(&[
        (FILE, "get", "G-program"),
        (FILE, "get \"/a\"", "G-program"),
        (FILE, "get a => b", "G-program"),
        (FILE, "get '/a' => b", "G-program"),
        (FILE, "get \"/a\" b", "G-program"),
        (FILE, "get \"/a\" =>", "G-program"),
        (FILE, "get \"/a\" => { b }", "G-program"),
        (FILE, "get \"/a\" => b()", "G-program"),
        (FILE, "get \"/a\" => b.", "G-program"),
        (FILE, "get \"/a\" => b {}", "G-program"),
        (FILE, "get \"/a\" -> int {}", "G-program"),
        (FILE, "get \"/a\" with b {}", "G-program"),
        (FILE, "get \"/a\" with => b", "G-program"),
        (FILE, "get \"/a\" {} with { b: 1 }", "G-program"),
        (FILE, "get \"/a\" with { b: 1 }", "G-program"),
        (FILE, "get, post \"/a\" => b", "G-program"),
        (FILE, "head \"/a\" => b", "G-program"),
        (FILE, "get \"/a\" => B", "R-2.4-3"),
        (FILE, "get \"/a\" => b.C", "R-2.4-3"),
        (FILE, "get \"/a\" => if", "R-2.5-1"),
        (FILE, "get \"/a\" => _", "R-2.4-1"),
        (FILE, "get \"/a\" => getUser", "R-2.4-2"),
        (FILE, "get \"/a\" => users.getAll", "R-2.4-2"),
    ]);
}

/// §2.7: after a verb a string is a path, whose braces are no holes; the
/// lexer judges its form.
#[test]
fn a_path_follows_the_verb() {
    assert_files(&[
        (
            "get \"/a/{b}/{c...}\" => d",
            "ITEM[ROUTE_DECL[GET_KW PATH FAT_ARROW QUAL_LOWER[LOWER]]]",
        ),
        (
            "group \"/a/{b}\" {}",
            "ITEM[GROUP_DECL[GROUP_KW PATH L_BRACE R_BRACE]]",
        ),
        (
            "client a { fn b(c: id) = get \"/{c}\" }",
            "ITEM[CLIENT_DECL[CLIENT_KW LOWER L_BRACE CLIENT_FN[FN_KW LOWER \
             L_PAREN PARAMS[PARAM[LOWER COLON LOWER]] R_PAREN EQ GET_KW PATH] R_BRACE]]",
        ),
    ]);
    // Anywhere else it is a string.
    assert_files(&[(
        "test \"/a\" {}",
        "ITEM[TEST_DECL[TEST_KW STRING BLOCK[L_BRACE R_BRACE]]]",
    )]);
    // The form of a path is the lexer's to judge, and so is a string that
    // touches the word before it.
    assert_rules(&[
        (FILE, "get \"a\" => b", "G-PATH"),
        (FILE, "group \"a\" {}", "G-PATH"),
        (FILE, "client a { fn b() = get \"a\" }", "G-PATH"),
        (FILE, "get\"/a\" => b", "R-2.7-P4"),
        (FILE, "group\"/{a}\" {}", "R-2.7-P4"),
        (FILE, "client a { fn b() = get\"/{c}\" }", "R-2.7-P4"),
    ]);
}

/// `route_params` and `route_param`: a source after `in`, then a default.
#[test]
fn a_route_parameter_has_a_source() {
    assert_files(&[
        (
            "get \"/a\"(b: int in c, d: str = e, f: G? in h.i = null,) => j",
            "ITEM[ROUTE_DECL[GET_KW PATH L_PAREN ROUTE_PARAMS[\
             ROUTE_PARAM[LOWER COLON LOWER IN_KW LOWER] COMMA \
             ROUTE_PARAM[LOWER COLON LOWER EQ LOWER] COMMA \
             ROUTE_PARAM[LOWER COLON TYPE[UPPER QUESTION] IN_KW POSTFIX[LOWER DOT LOWER] \
             EQ NULL_KW] COMMA] R_PAREN FAT_ARROW QUAL_LOWER[LOWER]]]",
        ),
        (
            "post \"/a\"(b: { c: int } in d ?? e) => f",
            "ITEM[ROUTE_DECL[POST_KW PATH L_PAREN ROUTE_PARAMS[ROUTE_PARAM[LOWER COLON \
             RECORD_TYPE[L_BRACE FIELD[LOWER COLON LOWER] R_BRACE] \
             IN_KW COALESCE[LOWER QUESTION_QUESTION LOWER]]] R_PAREN FAT_ARROW QUAL_LOWER[LOWER]]]",
        ),
    ]);
    assert_rules(&[
        (FILE, "get \"/a\"(b) => c", "G-program"),
        (FILE, "get \"/a\"(b: int in) => c", "G-program"),
        (FILE, "get \"/a\"(b in c) => d", "G-program"),
        (FILE, "get \"/a\"(b: int => c", "G-program"),
        (FILE, "get \"/a\"(,) => c", "G-program"),
        (FILE, "get \"/a\"(B: int) => c", "R-2.4-3"),
        (FILE, "get \"/a\"(myId: id in b) => c", "R-2.4-2"),
    ]);
}

/// §3.3(4): what may follow the header of a `ws` route.
#[test]
fn a_ws_route_has_a_block() {
    assert_files(&[(
        "ws \"/a\"(b: int) with { c: 1 } {}",
        "ITEM[ROUTE_DECL[WS_KW PATH L_PAREN ROUTE_PARAMS[ROUTE_PARAM[LOWER COLON LOWER]] R_PAREN \
         OPTIONS[WITH_KW RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON INT] R_BRACE]] \
         BLOCK[L_BRACE R_BRACE]]]",
    )]);
    one_report(FILE, "ws \"/a\" => b", "R-3.3-4", "=>");
    one_report(FILE, "ws \"/a\"(b: int) => c.d", "R-3.3-4", "=>");
    one_report(FILE, "group { ws \"/a\" => b }", "R-3.3-4", "=>");
    one_report(FILE, "ws \"/a\" => {}", "R-3.3-4", "=>");
    one_report(FILE, "ws \"/a\"", "G-program", "");
    // The function is read, and stands where a route of HTTP has it.
    wrong_tree(
        "ws \"/a\" => b.c",
        "ITEM[ROUTE_DECL[WS_KW PATH FAT_ARROW QUAL_LOWER[LOWER DOT LOWER]]]",
    );
}

/// `group_decl` and `group_member`: separators as between items.
#[test]
fn a_group_has_routes_groups_and_requirements() {
    assert_files(&[
        ("group {}", "ITEM[GROUP_DECL[GROUP_KW L_BRACE R_BRACE]]"),
        (
            "group \"/a\" {\n\n}",
            "ITEM[GROUP_DECL[GROUP_KW PATH L_BRACE R_BRACE]]",
        ),
        (
            "group with { a: 1 } { ; }",
            "ITEM[GROUP_DECL[GROUP_KW OPTIONS[WITH_KW RECORD_LIT[L_BRACE \
             REC_ENTRY[LOWER COLON INT] R_BRACE]] L_BRACE SEMICOLON R_BRACE]]",
        ),
        (
            "group \"/a\" {\n  ;; get \"/b\" => c; ws \"/d\" {}\n\n  require e else 403\n  \
             group { put \"/f\" => g }\n}",
            "ITEM[GROUP_DECL[GROUP_KW PATH L_BRACE SEMICOLON SEMICOLON \
             ROUTE_DECL[GET_KW PATH FAT_ARROW QUAL_LOWER[LOWER]] SEMICOLON \
             ROUTE_DECL[WS_KW PATH BLOCK[L_BRACE R_BRACE]] NEWLINE \
             REQUIRE_STMT[REQUIRE_KW LOWER ELSE_KW INT] NEWLINE \
             GROUP_DECL[GROUP_KW L_BRACE ROUTE_DECL[PUT_KW PATH FAT_ARROW QUAL_LOWER[LOWER]] R_BRACE] \
             NEWLINE R_BRACE]]",
        ),
    ]);
    assert_rules(&[
        (FILE, "group", "G-program"),
        (FILE, "group \"/a\"", "G-program"),
        (FILE, "group a {}", "G-program"),
        (FILE, "group \"/a\"(b: int) {}", "G-program"),
        (FILE, "group \"/a\" => b", "G-program"),
        (FILE, "group { get \"/a\" => b", "G-program"),
        (
            FILE,
            "group { get \"/a\" => b, get \"/c\" => d }",
            "G-program",
        ),
        (
            FILE,
            "group { get \"/a\" => b get \"/c\" => d }",
            "G-program",
        ),
        (FILE, "group { a }", "G-program"),
        (FILE, "group { fn a() {} }", "G-program"),
        (FILE, "group { let a = 1 }", "G-program"),
        (FILE, "group { use a }", "G-program"),
    ]);
}

/// §3.3(1) in a `group`: the word breaks it before a route or a `group`. A
/// declaration that takes `pub` is no member, whatever stands before it.
#[test]
fn a_member_of_a_group_takes_no_visibility() {
    for visibility in ["pub", "private"] {
        for member in ["get \"/a\" => b", "ws \"/a\" {}", "group {}"] {
            let text = format!("group {{ {visibility} {member} }}");
            one_report(FILE, &text, "R-3.3-1", visibility);
        }
        for member in ["fn a() {}", "require a", "a", "", "cached get \"/a\" => b"] {
            let text = format!("group {{ {visibility} {member} }}");
            one_report(FILE, &text, "G-program", visibility);
        }
    }
    wrong_tree(
        "group { pub get \"/a\" => b }",
        "ITEM[GROUP_DECL[GROUP_KW L_BRACE ERROR[LOWER] \
         ROUTE_DECL[GET_KW PATH FAT_ARROW QUAL_LOWER[LOWER]] R_BRACE]]",
    );
}

/// §2.5: `cached` at the first word of a member of a `group`, and nowhere
/// else in a service.
#[test]
fn cached_before_a_member_of_a_group() {
    one_report(
        FILE,
        "group {\n  cached get \"/a\" with { b: 1 } {\n    c\n  }\n  get \"/d\" => e\n}",
        "R-2.5-P2",
        "cached",
    );
    one_report(
        FILE,
        "client a { cached fn b() = get \"/\" }",
        "G-program",
        "cached",
    );
    one_report(
        FILE,
        "client a { fn b() = cached get \"/\" }",
        "G-program",
        "cached",
    );
    one_report(FILE, "get cached \"/a\" => b", "G-program", "cached");
}

/// `context_decl`: the `{` after its type is its body (§3.9(1a)).
#[test]
fn a_context_has_a_type_and_a_block() {
    assert_files(&[
        (
            "context a: B {}",
            "ITEM[CONTEXT_DECL[CONTEXT_KW LOWER COLON UPPER BLOCK[L_BRACE R_BRACE]]]",
        ),
        (
            "pub context a: { b: int } { c }",
            "ITEM[PUB_KW CONTEXT_DECL[CONTEXT_KW LOWER COLON \
             RECORD_TYPE[L_BRACE FIELD[LOWER COLON LOWER] R_BRACE] BLOCK[L_BRACE LOWER R_BRACE]]]",
        ),
    ]);
    assert_rules(&[
        (FILE, "context", "G-program"),
        (FILE, "context a {}", "G-program"),
        (FILE, "context a: B", "G-program"),
        (FILE, "context a: B = c", "G-program"),
        (FILE, "context a() {}", "G-program"),
        (FILE, "context A: B {}", "R-2.4-3"),
        (FILE, "context a: b {}", "R-2.4-3"),
        (FILE, "context myUser: B {}", "R-2.4-2"),
    ]);
}

/// `job_decl`.
#[test]
fn a_job_has_parameters_options_and_a_block() {
    assert_files(&[
        (
            "job a() {}",
            "ITEM[JOB_DECL[JOB_KW LOWER L_PAREN R_PAREN BLOCK[L_BRACE R_BRACE]]]",
        ),
        (
            "job a(b: int) with { c: 1 } { d }",
            "ITEM[JOB_DECL[JOB_KW LOWER L_PAREN PARAMS[PARAM[LOWER COLON LOWER]] R_PAREN \
             OPTIONS[WITH_KW RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON INT] R_BRACE]] \
             BLOCK[L_BRACE LOWER R_BRACE]]]",
        ),
    ]);
    assert_rules(&[
        (FILE, "job", "G-program"),
        (FILE, "job a {}", "G-program"),
        (FILE, "job a()", "G-program"),
        (FILE, "job a() -> int {}", "G-program"),
        (FILE, "job a() => b", "G-program"),
        (FILE, "job a() {} with { b: 1 }", "G-program"),
        (FILE, "job a(b: int in c) {}", "G-program"),
        (FILE, "job A() {}", "R-2.4-3"),
        (FILE, "job myJob(a: int) {}", "R-2.4-2"),
    ]);
}

/// `on_decl`: a name for the event and a block, or a function and neither.
#[test]
fn a_handler_of_events_has_a_block_or_a_function() {
    assert_files(&[
        (
            "on A(b) {}",
            "ITEM[ON_DECL[ON_KW UPPER L_PAREN LOWER R_PAREN BLOCK[L_BRACE R_BRACE]]]",
        ),
        (
            "on a.b.C(d) with { e: 1 } { f }",
            "ITEM[ON_DECL[ON_KW QUAL_UPPER[LOWER DOT LOWER DOT UPPER] L_PAREN LOWER R_PAREN \
             OPTIONS[WITH_KW RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON INT] R_BRACE]] \
             BLOCK[L_BRACE LOWER R_BRACE]]]",
        ),
        (
            "on A => b",
            "ITEM[ON_DECL[ON_KW UPPER FAT_ARROW QUAL_LOWER[LOWER]]]",
        ),
        (
            "on a.B with { c: 1 } => d.e",
            "ITEM[ON_DECL[ON_KW QUAL_UPPER[LOWER DOT UPPER] \
             OPTIONS[WITH_KW RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON INT] R_BRACE]] \
             FAT_ARROW QUAL_LOWER[LOWER DOT LOWER]]]",
        ),
        // A module may have the name of a built-in type.
        (
            "on time.Passed => a",
            "ITEM[ON_DECL[ON_KW QUAL_UPPER[LOWER DOT UPPER] FAT_ARROW QUAL_LOWER[LOWER]]]",
        ),
    ]);
    assert_rules(&[
        (FILE, "on", "G-program"),
        (FILE, "on A", "G-program"),
        (FILE, "on A {}", "G-program"),
        (FILE, "on A() {}", "G-program"),
        (FILE, "on A(b)", "G-program"),
        (FILE, "on A(b) => c", "G-program"),
        (FILE, "on A(b: B) {}", "G-program"),
        (FILE, "on A(b, c) {}", "G-program"),
        (FILE, "on A.b => c", "G-program"),
        (FILE, "on A<B> => c", "G-program"),
        (FILE, "on \"a\" => c", "G-program"),
        (FILE, "on a => b", "R-2.4-3"),
        (FILE, "on int => b", "R-2.4-3"),
        (FILE, "on a.b => c", "R-2.4-3"),
        (FILE, "on A(B) {}", "R-2.4-3"),
        (FILE, "on A(_) {}", "R-2.4-1"),
        (FILE, "on myEvent(a) {}", "R-2.4-2"),
        (FILE, "on A(myEvent) {}", "R-2.4-2"),
        (FILE, "on myShop.Paid => a", "R-2.4-2"),
    ]);
}

/// `client_decl` and `client_fn`: separators as between items, and an HTTP
/// verb after the `=`.
#[test]
fn a_client_has_functions() {
    assert_files(&[
        (
            "client a {}",
            "ITEM[CLIENT_DECL[CLIENT_KW LOWER L_BRACE R_BRACE]]",
        ),
        (
            "pub client a with { b: 1 } {\n  ; fn c() = get \"/\";\n\n  \
             fn d(e: int, f: str = \"g\") -> [H]? = delete \"/i/{e}\" with { j: 1 }\n}",
            "ITEM[PUB_KW CLIENT_DECL[CLIENT_KW LOWER OPTIONS[WITH_KW RECORD_LIT[L_BRACE \
             REC_ENTRY[LOWER COLON INT] R_BRACE]] L_BRACE SEMICOLON \
             CLIENT_FN[FN_KW LOWER L_PAREN R_PAREN EQ GET_KW PATH] SEMICOLON NEWLINE \
             CLIENT_FN[FN_KW LOWER L_PAREN PARAMS[PARAM[LOWER COLON LOWER] COMMA \
             PARAM[LOWER COLON LOWER EQ STRING]] R_PAREN \
             THIN_ARROW TYPE[LIST_TYPE[L_BRACK UPPER R_BRACK] QUESTION] EQ DELETE_KW PATH \
             OPTIONS[WITH_KW RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON INT] R_BRACE]]] \
             NEWLINE R_BRACE]]",
        ),
        // The `>` that ends the type and the `=` are two tokens (§2.8(1)).
        (
            "client a { fn b() -> map<str, int>= post \"/\" }",
            "ITEM[CLIENT_DECL[CLIENT_KW LOWER L_BRACE CLIENT_FN[FN_KW LOWER L_PAREN R_PAREN \
             THIN_ARROW NAMED_TYPE[LOWER TYPE_ARGS[LT LOWER COMMA LOWER GT]] EQ POST_KW PATH] R_BRACE]]",
        ),
    ]);
    assert_rules(&[
        (FILE, "client", "G-program"),
        (FILE, "client a", "G-program"),
        (FILE, "client a() {}", "G-program"),
        (FILE, "client a \"/b\" {}", "G-program"),
        (FILE, "client a { b() = get \"/\" }", "G-program"),
        (FILE, "client a { get \"/\" => b }", "G-program"),
        (FILE, "client a { fn b = get \"/\" }", "G-program"),
        (FILE, "client a { fn b() get \"/\" }", "G-program"),
        (FILE, "client a { fn b() {} }", "G-program"),
        (FILE, "client a { fn b() = get }", "G-program"),
        (FILE, "client a { fn b() = get c }", "G-program"),
        (FILE, "client a { fn b() = ws \"/\" }", "G-program"),
        (FILE, "client a { fn b() = fetch \"/{c}\" }", "G-program"),
        (FILE, "client a { fn b() = get \"/\" {} }", "G-program"),
        (FILE, "client a { fn b<T>() = get \"/\" }", "G-program"),
        (
            FILE,
            "client a { fn b() = get \"/\", fn c() = get \"/\" }",
            "G-program",
        ),
        (FILE, "client a { pub fn b() = get \"/\" }", "G-program"),
        (
            FILE,
            "client a { fn b(c: int in d) = get \"/\" }",
            "G-program",
        ),
        (FILE, "client A {}", "R-2.4-3"),
        (FILE, "client a { fn B() = get \"/\" }", "R-2.4-3"),
        (FILE, "client a { fn myCall() = get \"/\" }", "R-2.4-2"),
    ]);
    wrong_tree(
        "client a { fn b() = ws \"/{c}\"\n fn d() = \"/{c}\" }",
        "ITEM[CLIENT_DECL[CLIENT_KW LOWER L_BRACE \
         CLIENT_FN[FN_KW LOWER L_PAREN R_PAREN EQ ERROR[LOWER] PATH] NEWLINE \
         CLIENT_FN[FN_KW LOWER L_PAREN R_PAREN EQ PATH] R_BRACE]]",
    );
}
