//! What is refused between declarations and between variables, each with its
//! rule and its place, and beside it what is allowed.

#![forbid(unsafe_code)]

#[path = "names_support.rs"]
mod support;

use support::{World, means, refused};

#[track_caller]
fn wrong(rule: &str, text: &str) {
    refused(rule, &[("main.ryo", text)]);
}

/// Checks that a file has no mistake.
#[track_caller]
fn right(text: &str) {
    means(&[("main.ryo", text)], &[]);
}

/// What the first report names as its other place.
fn related(files: &[(&str, &str)]) -> (String, String) {
    let solved = World::new().files(files).solve();
    let first = &solved.resolved.diagnostics[0].related()[0];
    let file = solved.sources.file(first.span.file);
    let name = file.slice(first.span.range).expect("it is in the file");
    (file.name().to_owned(), name.to_owned())
}

// ── Directories (§4.1, §4.7) ───────────────────────────────────────────────

#[test]
fn a_directory_that_no_path_can_name_is_reported_once() {
    let solved = World::new()
        .files(&[
            ("main.ryo", "let a = 1\n"),
            ("Shop/b.ryo", "let b = nope\n"),
            ("Shop/a.ryo", "let a = 1\n"),
            ("if/x/c.ryo", "let a = 1\n"),
            ("if/x/d.ryo", "let a = 2\n"),
            ("a-b/c.ryo", "let a = 1\n"),
            ("9/c.ryo", "let a = 1\n"),
            ("_/c.ryo", "let a = 1\n"),
            ("ok_9/_x/c.ryo", "let a = 1\n"),
            ("req/c.ryo", "let a = 1\n"),
            ("m/std/c.ryo", "let a = 1\n"),
            ("m/children/c.ryo", "let a = 1\n"),
        ])
        .solve();
    let mut expected = [
        "9/c.ryo:1:1 R-4.1-3",
        "Shop/a.ryo:1:1 R-4.1-3",
        // Its files are checked like any others.
        "Shop/b.ryo:1:9 R-4.4-2",
        "_/c.ryo:1:1 R-4.1-3",
        "a-b/c.ryo:1:1 R-4.1-3",
        "if/x/c.ryo:1:1 R-4.1-3",
        "if/x/d.ryo:1:5 R-4.2-3",
        "m/children/c.ryo:1:1 R-4.7-T1-1",
        "m/std/c.ryo:1:1 R-4.7-T1-3",
        "req/c.ryo:1:1 R-4.7-T1-2",
    ];
    expected.sort_unstable();
    let mut found = solved.reports();
    found.sort();
    assert_eq!(found, expected, "{:#?}", solved.all_reports());
}

#[test]
fn a_path_into_a_refused_directory_is_silent_and_std_stays_the_library() {
    let solved = World::new()
        .files(&[
            (
                "main.ryo",
                "fn f() -> int { ^children.x + ^std.^log.^info(\"\") + ^req.y }\n",
            ),
            ("children/c.ryo", "pub let x = 1\n"),
            ("std/c.ryo", "pub let x = 1\n"),
            ("req/c.ryo", "pub let x = 1\n"),
        ])
        .solve();
    assert_eq!(
        solved.reports(),
        [
            "children/c.ryo:1:1 R-4.7-T1-1",
            "req/c.ryo:1:1 R-4.7-T1-2",
            "std/c.ryo:1:1 R-4.7-T1-3",
        ]
    );
    let expected = [
        "error",
        "std",
        "library std.log",
        "fn std.log/info#0",
        "request",
    ];
    assert_eq!(solved.meanings(), expected);
}

#[test]
fn a_path_into_a_refused_directory_below_a_module_is_silent_too() {
    let solved = World::new()
        .files(&[
            (
                "main.ryo",
                "use m.std\nuse m.req.{ y }\nuse m.children\nuse req.z\n\
                 fn f(t: m.^std.^T, u: m.^req.^U, v: ^req.^V) -> int {\n \
                 m.^std.^x + m.^req.^y() + m.^children.^z + y }\n",
            ),
            (
                "m/a.ryo",
                "fn f(m: ^std.^Money) -> int { ^std.^log.^info(\"\") + ^req.y }\n",
            ),
            ("m/std/c.ryo", "pub let x = 1\n"),
            ("m/req/c.ryo", "pub let y = 1\n"),
            ("m/children/c.ryo", "pub let z = 1\n"),
            ("req/c.ryo", "pub let z = 1\n"),
        ])
        .solve();
    let mut found = solved.reports();
    found.sort();
    assert_eq!(
        found,
        [
            "m/children/c.ryo:1:1 R-4.7-T1-1",
            "m/req/c.ryo:1:1 R-4.7-T1-2",
            "m/std/c.ryo:1:1 R-4.7-T1-3",
            "req/c.ryo:1:1 R-4.7-T1-2",
        ],
        "{:#?}",
        solved.all_reports()
    );
    // In the module that they are in, the two names keep their meaning.
    let mut expected = vec!["std", "Money", "std", "library std.log"];
    expected.extend(["fn std.log/info#0", "request"]);
    expected.extend(["error"; 6]);
    // In an expression, what follows is left to the types, which know what
    // stands before it to be a mistake.
    expected.extend(["error", "open"].repeat(3));
    assert_eq!(solved.meanings(), expected);
}

// ── Names of a module (§4.2, §4.6) ─────────────────────────────────────────

#[test]
fn a_name_is_declared_once_in_a_module() {
    refused(
        "R-4.2-3",
        &[
            (
                "a.ryo",
                "let x = 1\nfn f(a: int) -> int { 1 }\ntype T { a: int }\ncontext c: int { 1 }\n",
            ),
            (
                "b.ryo",
                "private let ^x = 1\nlet ^f = 1\nenum ^T { a }\njob ^c() { 1 }\n\
                 table ^T { n: int }\nfn ^x(a: int) -> int { 1 }\n",
            ),
            ("m/a.ryo", "let x = 1\nlet f = 1\ntype T { a: int }\n"),
        ],
    );
    assert_eq!(
        related(&[
            ("a.ryo", "let x = 1\n"),
            ("b.ryo", "let x = 2\nlet x = 3\n")
        ]),
        ("a.ryo".to_owned(), "x".to_owned())
    );
}

#[test]
fn where_names_collide_the_first_that_is_seen_counts() {
    let solved = World::new()
        .files(&[
            (
                "a.ryo",
                "private let x = 1\nlet y = ^x\nfn f(a: int) -> int { 1 }\n",
            ),
            ("b.ryo", "let x = 2\nlet x = 3\nlet z = ^x\nlet f = 1\n"),
            (
                "c.ryo",
                "fn f(a: int) -> int { 2 }\nfn g() -> int { ^f(1) }\n",
            ),
        ])
        .solve();
    assert_eq!(
        solved.reports(),
        [
            "b.ryo:1:5 R-4.2-3",
            "b.ryo:2:5 R-4.2-3",
            "b.ryo:4:5 R-4.2-3",
            "c.ryo:1:4 R-4.6-4",
        ]
    );
    assert_eq!(solved.meanings(), ["x", "x~2", "call fn f f~3"]);
    // Of what a file declares for itself, too.
    for (first, second, expected) in [
        ("let x = 1", "fn x() -> int { 2 }", "x"),
        ("fn x() -> int { 2 }", "let x = 1", "fn x"),
    ] {
        let text = format!("private {first}\nprivate {second}\nfn g() -> int {{ ^x }}\n");
        let solved = World::new().file("main.ryo", &text).solve();
        assert_eq!(solved.reports().len(), 1, "{text}");
        assert!(solved.reports()[0].starts_with("main.ryo:2:"), "{text}");
        assert_eq!(solved.meanings(), [expected], "{text}");
    }
}

#[test]
fn what_has_no_name_collides_with_nothing() {
    right(
        "get \"/\" { 1 }\nget \"/\" { 1 }\ntest \"a\" { 1 }\ntest \"a\" { 1 }\ntype E { a: int }\n\
         on E (e) { 1 }\non E (e) { 1 }\n",
    );
}

#[test]
fn type_parameters_have_different_names() {
    wrong(
        "R-4.2-3",
        "fn f<T, ^T>(a: T) -> T { a }\ntype B<A, C, ^A> { a: A, c: C }\nenum E<A, ^A> { a(x: A) }\n",
    );
}

#[test]
fn of_two_type_parameters_with_one_name_the_first_counts() {
    let solved = World::new()
        .file("main.ryo", "fn f<T, U, T>(a: ^T, b: ^U) -> ^T { a }\n")
        .solve();
    assert_eq!(solved.reports(), ["main.ryo:1:12 R-4.2-3"]);
    let [first, second] = ["type parameter 0 of f", "type parameter 1 of f"];
    assert_eq!(solved.meanings(), [first, second, first]);
}

#[test]
fn functions_differ_in_their_first_parameter() {
    right(
        "type A { a: int }\ntype B { a: int }\nfn f(x: A) -> int { 1 }\nfn f(x: B, y: int) -> int { 1 }\n\
         fn f(x: [A]) -> int { 1 }\nfn f(x: A?) -> int { 1 }\nfn f<T>(x: T) -> int { 1 }\n\
         fn f<T>(x: [T]) -> int { 1 }\nfn f(x: (A) -> B) -> int { 1 }\nfn f(x: A.{ a }) -> int { 1 }\n",
    );
    wrong(
        "R-4.6-4",
        "type A { a: int }\nfn f(x: A) -> int { 1 }\nfn ^f(y: A, z: int) -> str { \"\" }\n\
         fn f(x: [ A ]) -> int { 1 }\nfn ^f(x: [A]) -> int { 1 }\n\
         fn f<T>(x: map<str, T>) -> int { 1 }\nfn ^f<U>(x: map<str,U>) -> int { 1 }\n",
    );
}

#[test]
fn a_function_without_parameters_has_no_other_beside_it() {
    wrong("R-4.6-4", "fn f() -> int { 1 }\nfn ^f() -> int { 1 }\n");
    wrong(
        "R-4.6-4",
        "fn f() -> int { 1 }\nfn ^f(a: int) -> int { 1 }\nfn ^f(a: str) -> int { 1 }\n",
    );
    wrong(
        "R-4.6-4",
        "fn f(a: int) -> int { 1 }\nfn ^f() -> int { 1 }\nfn ^f(a: str) -> int { 1 }\n",
    );
}

#[test]
fn a_parameter_of_an_unknown_type_is_a_parameter() {
    let solved = World::new()
        .file(
            "main.ryo",
            "fn f() -> int { 1 }\nfn f(x: Nope) -> int { 1 }\n",
        )
        .solve();
    assert_eq!(
        solved.reports(),
        ["main.ryo:2:4 R-4.6-4", "main.ryo:2:9 R-4.4-2"]
    );
}

#[test]
fn a_type_is_compared_by_what_its_name_stands_for() {
    // One type under two names, and two types under one.
    refused(
        "R-4.6-4",
        &[
            ("main.ryo", "use a.{ T }\nfn f(x: T) -> int { 1 }\n"),
            (
                "other.ryo",
                "fn ^f(x: a.T) -> int { 1 }\nfn f(x: b.T) -> int { 1 }\n",
            ),
            (
                "third.ryo",
                "use b\nfn ^f(x: b.T) -> int { 1 }\nfn ^f(x: std.Money) -> int { 1 }\n",
            ),
            ("fourth.ryo", "fn f(x: Money, y: int) -> int { 1 }\n"),
            ("a/a.ryo", "pub type T { a: int }\n"),
            ("b/b.ryo", "pub type T { a: int }\n"),
        ],
    );
}

#[test]
fn private_functions_of_two_files_collide_too() {
    refused(
        "R-4.6-4",
        &[
            ("a.ryo", "private fn f(a: int) -> int { 1 }\n"),
            (
                "b.ryo",
                "private fn ^f(a: int) -> int { 1 }\nprivate fn f(a: str) -> int { 1 }\n",
            ),
        ],
    );
}

#[test]
fn a_type_that_is_not_there_is_like_no_other() {
    wrong(
        "R-4.4-2",
        "fn f(a: ^Nope) -> int { 1 }\nfn f(a: ^Nope) -> int { 1 }\n",
    );
    refused(
        "R-4.5-1",
        &[
            (
                "main.ryo",
                "fn f(a: m.^Nope) -> int { 1 }\nfn f(a: m.^Nope) -> int { 1 }\n",
            ),
            ("m/a.ryo", "pub let a = 1\n"),
        ],
    );
}

#[test]
fn functions_of_a_client_have_different_names() {
    wrong(
        "R-4.6-4",
        "client a {\n fn f(a: int) -> int = get \"/\"\n fn ^f(a: str) -> int = get \"/\"\n}\n\
         client b {\n fn f(a: int) -> int = get \"/\"\n}\nfn f() -> int { 1 }\n",
    );
}

#[test]
fn a_pub_function_says_what_it_returns() {
    wrong(
        "R-4.3-4",
        "pub fn ^f(a: int) { a }\npub fn g() -> void { }\nfn h() { 1 }\nprivate fn k() { 1 }\n\
         pub fn ^C() { <p /> }\n",
    );
    // Nothing else has a result to write down.
    means(&[("main.ryo", "pub job send(id: int) { id }\n")], &[]);
}

// ── Fixed names (§4.7) ─────────────────────────────────────────────────────

#[test]
fn nobody_can_declare_a_fixed_name() {
    wrong(
        "R-4.7-T1-1",
        "let ^children = 1\nfn ^children(a: int) -> int { 1 }\n",
    );
    wrong(
        "R-4.7-T1-2",
        "context ^req: int { 1 }\nfn f(^req: int) -> int { let ^req = 1\n req }\n",
    );
    wrong(
        "R-4.7-T1-3",
        "job ^std() { 1 }\nfn f(xs: [int]) -> int { for ^std in xs { std }\n xs.map(^std => 1)\n \
         let { std: a } = { std: 1 }\n f(1) catch ^std => a }\n",
    );
}

#[test]
fn fields_and_labels_can_have_fixed_names() {
    right(
        "type T { std: int, req: int, children: int }\nfn f(t: T) -> int { t.std + t.req }\n\
         let t = { std: 1, req: 2, children: 3 }\nerror Bad(req: int) -> 400\nenum E { req, std(children: int) }\n",
    );
}

#[test]
fn a_dependency_has_no_fixed_name() {
    let solved = World::new()
        .needs("std", Some(1))
        .needs("children", Some(1))
        .needs("req", None)
        .file(
            "main.ryo",
            "use children.x\nuse req.{ z }\nfn f(t: children.T, u: req.U) -> int { std.now()\n \
             children.x + req.y + z }\n",
        )
        .package("lib")
        .solve();
    assert_eq!(
        solved.reports(),
        [
            "0/ryo.toml:1:1 R-4.7-T1-3",
            "0/ryo.toml:2:1 R-4.7-T1-1",
            "0/ryo.toml:3:1 R-4.7-T1-2",
        ]
    );
}

// ── Variables (§4.4(4)) ────────────────────────────────────────────────────

#[test]
fn a_variable_hides_no_other() {
    wrong(
        "R-4.4-4",
        "fn f(a: int, ^a: int) -> int {\n let ^a = 1\n if true { let ^a = 1\n a }\n \
         for ^a in [1] { a }\n [1].map { ^a => a }\n let g = (b, ^b) => 1\n f(1) catch ^a => 1\n \
         match a { ^a => 1 }\n let [c, ^c] = [1, 2]\n let { x: d, y: ^d } = { x: 1, y: 2 }\n var ^c = 1\n 1\n}\n\
         job j(a: int, ^a: int) { 1 }\nclient p { fn f(a: int, ^a: int) -> int = get \"/\" }\n",
    );
}

#[test]
fn a_refused_variable_is_the_one_that_counts() {
    let solved = World::new()
        .file(
            "main.ryo",
            "context org: int { 1 }\nfn f(a: int, org: int) -> int { let a = 1\n ^a + ^org }\n",
        )
        .solve();
    let expected = ["main.ryo:2:14 R-4.4-4", "main.ryo:2:37 R-4.4-4"];
    assert_eq!(solved.reports(), expected);
    assert_eq!(solved.meanings(), ["let a 2:37", "param org 2:14"]);
}

#[test]
fn a_variable_hides_no_context() {
    refused(
        "R-4.4-4",
        &[
            (
                "main.ryo",
                "pub context org: int { 1 }\nfn f(^org: int) -> int { 1 }\n",
            ),
            (
                "a/a.ryo",
                "fn f(^org: int) -> int { 1 }\nfn g() -> int { let ^org = 1\n org }\n",
            ),
            // Here another declaration is nearer.
            ("b/b.ryo", "let org = 1\nfn f(org: int) -> int { org }\n"),
            (
                "c/c.ryo",
                "private context me: int { 1 }\nfn f(^me: int) -> int { me }\n",
            ),
            ("c/d.ryo", "fn f(me: str) -> int { 1 }\n"),
        ],
    );
}

#[test]
fn a_variable_may_hide_anything_else() {
    means(
        &[
            (
                "main.ryo",
                "let x = 1\nfn g() -> int { 1 }\ntable Book { title: str }\njob j() { 1 }\n\
                 fn f(x: int, g: int, m: int, now: int, len: int, log: int, date: int) -> int { let j = ^x\n ^m }\n",
            ),
            ("m/m.ryo", "let y = 1\n"),
        ],
        &["param x 5:6", "param m 5:22"],
    );
}

#[test]
fn a_name_is_free_again_after_its_scope() {
    right(
        "fn f(b: bool) -> int {\n if b { let a = 1\n a }\n { let a = 1\n a }\n for a in [1] { a }\n \
         let g = a => a\n let h = a => a\n f(b) catch a => 1\n match 1 { a => a }\n match 1 { a => a }\n \
         let a = 1\n a\n}\n",
    );
}

#[test]
fn a_parameter_of_a_case_or_an_error_is_no_variable() {
    right(
        "context org: int { 1 }\nerror Bad(org: int) -> 400\nenum E { a(org: int) }\ntype T { org: int = org }\n",
    );
}

#[test]
fn two_branches_cannot_bind_one_name() {
    wrong(
        "R-4.4-4",
        "fn f() -> int {\n parallel { let a = 1\n let ^a = 2 }\n a\n}\n\
         fn g(a: int) -> int {\n parallel { let ^a = 1\n let b = 2 }\n a + b\n}\n",
    );
}

#[test]
fn a_reserved_word_is_no_variable() {
    wrong(
        "R-2.5-1",
        "fn f(r: { if: int }) -> int {\n let { ^if } = r\n let { if: a } = r\n \
         match r { { ^if } => a, { if: b } => b }\n}\n",
    );
}

#[test]
fn alternatives_bind_the_same_names() {
    wrong(
        "R-7.9-T1-11",
        "enum E { one(x: int, y: int), two(x: int), three }\nfn f(e: E) -> int {\n match e {\n \
         .one(x, ^y) | .two(x) => x\n .two(x) | .one(x, ^y) => x\n .two(^x) | .three => 1\n \
         .three | .two(^x) => 1\n .one(x, y) | .one(y, x) => x + y\n .one(x: 1, y: _) | .three => 1\n }\n}\n",
    );
}

#[test]
fn a_binding_in_nested_alternatives_is_one_variable() {
    wrong(
        "R-7.9-T1-11",
        "fn f(r: { a: int, b: int }) -> int {\n match r {\n { a: 1 | 2, b: x } => x\n \
         { a: x, b: 1 | ^y } => x\n { a: x } | { b: x } => x\n _ => 1\n }\n}\n",
    );
}

#[test]
fn a_fixed_name_in_a_pattern_has_one_report() {
    // Neither does it matter whether something could use the name or whether
    // every alternative binds it, nor that the name is bound twice.
    for (name, rule) in [
        ("children", "R-4.7-T1-1"),
        ("req", "R-4.7-T1-2"),
        ("std", "R-4.7-T1-3"),
    ] {
        let text = "error E -> 400\n\
            fn a(p: { a: int }) -> bool { p is { a: ^NAME } }\n\
            fn b(p: { a: int }) -> int { require p is { a: ^NAME }\n NAME }\n\
            fn c(p: { a: int }) -> int { require p is { a: ^NAME } else throw E\n NAME }\n\
            fn d(p: { a: int }) -> bool { p is { a: ^NAME } && NAME == 1 }\n\
            group \"/\" { require req.path is { b: ^NAME } else throw E\n get \"/\" { NAME } }\n\
            fn e(p: { a: int, b: int }) -> int { match p {\n \
            { a: ^NAME } | { b: 1 } => 1\n { b: 1 } | { a: ^NAME } => 1\n \
            { a: ^NAME } | { b: NAME } => NAME\n _ => 1 } }\n\
            fn g(p: { a: { b: int }?, c: int }) -> bool {\n \
            p is { a: { b: ^NAME } | { b: 1 } } | { a: null } | { c: 1 } }\n\
            fn P(children: html, p: { a: int }) -> html { let a = p is { a: ^NAME }\n <p>{a}</p> }\n\
            fn h(p: { a: int, b: int }) -> bool { p is { a: ^NAME, b: ^NAME } }\n\
            fn i(p: { a: int, b: int }) -> int { match p { { a: ^NAME, b: ^NAME } => NAME } }\n\
            fn j() -> int { let ^NAME = 1\n let ^NAME = 2\n NAME }\n";
        wrong(rule, &text.replace("NAME", name));
    }
}

#[test]
fn a_fixed_name_excuses_no_other_name_of_its_pattern() {
    let solved = World::new()
        .file(
            "main.ryo",
            "fn f(p: { a: int, b: int }) -> int {\n let a = p is { a: std, b: q }\n \
             let b = p is { a: q, b: req }\n match p {\n { a: std, b: q } | { b: 1 } => 1\n \
             { b: 1 } | { a: std, b: q } => 1\n { a: std } | { a: q } => 1\n \
             { a: std, b: q } | { a: std } => 1\n _ => 1 }\n}\n",
        )
        .solve();
    assert_eq!(
        solved.reports(),
        [
            "main.ryo:2:20 R-4.7-T1-3",
            "main.ryo:2:28 R-7.9-5",
            "main.ryo:3:20 R-7.9-5",
            "main.ryo:3:26 R-4.7-T1-2",
            "main.ryo:5:7 R-4.7-T1-3",
            "main.ryo:5:15 R-7.9-T1-11",
            "main.ryo:6:18 R-4.7-T1-3",
            "main.ryo:6:26 R-7.9-T1-11",
            "main.ryo:7:7 R-4.7-T1-3",
            "main.ryo:7:20 R-7.9-T1-11",
            "main.ryo:8:7 R-4.7-T1-3",
            "main.ryo:8:15 R-7.9-T1-11",
        ]
    );
}

#[test]
fn alternatives_in_alternatives_miss_a_name_once() {
    // The inner pattern reports `q`; the outer one has a report for what the
    // inner one did not miss.
    wrong(
        "R-7.9-T1-11",
        "fn f(p: { a: { b: int }?, c: int }) -> int {\n match p {\n \
         { a: { b: ^q } | { b: 1 } } | { a: null } => 1\n \
         { a: null } | { a: { b: 1 } | { b: ^q } } => 1\n \
         { a: { b: ^q } | { b: 1 } } | { c: q } => q\n \
         { a: { b: ^q } | { b: 1 }, c: ^r } | { a: null } => 1\n \
         { a: { b: 1 } | { b: ^q }, c: r } | { a: null, c: r } | { a: null, c: ^s } => 1\n \
         _ => 1 }\n}\n",
    );
}

#[test]
fn alternatives_that_differ_have_one_report_at_the_first_name() {
    let matched = |arm: &str| {
        format!(
            "fn f(p: {{ a: int, b: int, c: int }}) -> int {{\n match p {{\n {arm} => 1\n _ => 1 }}\n}}\n"
        )
    };
    for (text, expected) in [
        // Nobody can use the name either, which is a mistake of its own.
        (
            "fn f(p: { a: int, b: int }) -> bool { p is { a: ^q } | { b: 1 } }\n".to_owned(),
            &["R-7.9-5", "R-7.9-T1-11"][..],
        ),
        // The inner pattern has reported `q`, and only `q`.
        (
            "fn f(p: { a: { b: int }, c: int }) -> int {\n match p {\n \
             { a: { b: ^q } | { b: 1 }, c: ^r } | { a: q } => 1\n _ => 1 }\n}\n"
                .to_owned(),
            &["R-7.9-T1-11", "R-7.9-T1-11"],
        ),
        (matched("{ a: x } | { a: ^y } | { a: z }"), &["R-7.9-T1-11"]),
        (matched("{ a: 1 } | { a: ^x, b: y }"), &["R-7.9-T1-11"]),
        (matched("{ a: ^x, b: y } | { a: 1 }"), &["R-7.9-T1-11"]),
    ] {
        let solved = World::new().file("main.ryo", &text).solve();
        let marked = solved.marked();
        let expected: Vec<String> = expected
            .iter()
            .enumerate()
            .map(|(n, rule)| format!("{} {rule}", marked[n.min(marked.len() - 1)]))
            .collect();
        assert_eq!(solved.reports(), expected, "{text}");
    }
}

#[test]
fn a_component_takes_its_content_once() {
    wrong(
        "R-4.4-4",
        "fn C(children: html, ^children: html) -> html { <p>{children}</p> }\n",
    );
}

#[test]
fn every_mistake_has_a_text() {
    // Each report says something that can be done.
    let solved = World::new()
        .files(&[
            (
                "main.ryo",
                "let std = 1\npub fn f() { 1 }\nfn g(a: int) -> int { let a = m\n nope }\nlet f = 1\n",
            ),
            ("m/M/a.ryo", ""),
            ("m/a.ryo", ""),
        ])
        .solve();
    let reports = &solved.resolved.diagnostics;
    assert_eq!(reports.len(), 7, "{:#?}", solved.all_reports());
    for one in reports {
        assert!(!one.message().is_empty());
        assert!(!one.hints().is_empty() || !one.related().is_empty() || one.rule() == "R-4.4-2");
    }
}
