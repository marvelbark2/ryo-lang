//! Every place that binds names or looks them up: what it sees, and what it
//! does not.

#![forbid(unsafe_code)]

#[path = "names_support.rs"]
mod support;

use support::{World, means, refused};

/// Checks one file.
#[track_caller]
fn here(text: &str, expected: &[&str]) {
    means(&[("main.ryo", text)], expected);
}

#[track_caller]
fn wrong(rule: &str, text: &str) {
    refused(rule, &[("main.ryo", text)]);
}

// ── Functions, jobs, routes, clients ───────────────────────────────────────

#[test]
fn parameters_are_seen_in_the_body_and_in_later_defaults() {
    here(
        "let b = 1\nfn f(a: int, c: int = ^a + ^b, b: int = ^c) -> int { ^a + ^b }\n\
         job j(a: int, c: int = ^a) { ^c }\nfn C(a: int, children: html) -> html { <p>{^a}{^children}</p> }\n",
        &[
            "param a 2:6",
            "b",
            "param c 2:14",
            "param a 2:6",
            "param b 2:30",
            "param a 3:7",
            "param c 3:15",
            "param a 4:6",
            "param children 4:14",
        ],
    );
    wrong(
        "R-4.4-2",
        "fn f(a: int = ^b, b: int = 1) -> int { a + b }\njob j(a: int = ^a) { a }\n",
    );
}

#[test]
fn a_parameter_is_no_part_of_a_type() {
    wrong("R-4.4-2", "fn f(a: int, b: ^A) -> ^B { a }\n");
}

#[test]
fn parameters_of_a_route_are_seen_by_its_body_and_by_what_follows_in_the_list() {
    here(
        "table Book { title: str }\ncontext org: { books: [Book] } { { books: [] } }\n\
         get \"/{a}/{b}\" (a: ^Book in ^org.books, b: Book in ^a.books, q: int = ^b.x) { ^a + ^q }\n",
        &[
            "Book",
            "context org",
            "param a 3:17",
            "param b 3:39",
            "param a 3:17",
            "param q 3:59",
        ],
    );
    wrong(
        "R-4.4-2",
        "table Book { title: str }\nget \"/{a}\" (a: Book in ^b.x, b: int = 1) { a + b }\n",
    );
}

#[test]
fn options_and_guards_see_no_parameter() {
    here(
        "let a = 1\nget \"/{a}\" (a: int) with { x: ^a } { ^a }\njob j(a: int) with { every: ^a } { ^a }\n\
         group \"/g\" with { x: ^a } { require ^a else throw ^Gone\n get \"/\" { ^a } }\nerror Gone -> 410\n",
        &[
            "a",
            "param a 2:13",
            "a",
            "param a 3:7",
            "a",
            "a",
            "Gone",
            "a",
        ],
    );
    wrong(
        "R-4.4-2",
        "get \"/{a}\" (a: int) with { x: ^a } { a }\njob j(b: int) with { every: ^b } { b }\n\
         group \"/g\" with { x: ^c } { require ^c }\n",
    );
}

#[test]
fn a_function_of_a_client_binds_for_its_defaults_alone() {
    here(
        "let u = \"\"\ntype T { a: int }\nclient pay with { base: ^u } {\n\
         fn f(u: str, v: str = ^u) -> ^T = get \"/{u}\" with { x: ^u }\n fn g() = post \"/\"\n}\n",
        &["u", "param u 4:6", "T", "u"],
    );
    wrong(
        "R-4.4-2",
        "client pay {\n fn f(u: str) -> ^T = get \"/{u}\" with { x: ^u }\n}\n",
    );
}

#[test]
fn a_handler_is_looked_up() {
    means(
        &[
            (
                "main.ryo",
                "get \"/a\" => ^show\nget \"/b\" => ^m.^show\nfn show() -> int { 1 }\n\
                 type E { a: int }\non ^E => ^work\njob work() { 1 }\n",
            ),
            ("m/m.ryo", "pub fn show() -> int { 1 }\n"),
        ],
        &["fn show", "module `m`", "fn m.show", "E", "work"],
    );
    wrong("R-4.4-2", "get \"/a\" => ^gone\non ^E => ^m.show\n");
    // No parameter is one.
    here("job a() { 1 }\nget \"/{a}\" (a: int) => ^a\n", &["a"]);
    wrong("R-4.4-2", "get \"/{b}\" (b: int) => ^b\n");
}

#[test]
fn an_option_that_stands_alone_is_a_value_too() {
    // In each declaration that has options, and out of reach of what the
    // declaration itself binds.
    here(
        "let a = 1\ncontext who: int { 1 }\ntype E { n: int }\n\
         get \"/{a}\" (a: int) with { ^a, ^who, x: { ^a } } { ^a }\n\
         group \"/g\" with { ^a, y: 1, ^who } { get \"/\" { 1 } }\n\
         job j(a: int) with { ^a, ^who } { ^a }\non E (a) with { ^a, ^who } { ^a }\n\
         client c with { ^a, ^who } { fn f(a: str) -> int = get \"/{a}\" with { ^a, ^who } }\n",
        &[
            "a",
            "context who",
            "a",
            "param a 4:13",
            "a",
            "context who",
            "a",
            "context who",
            "param a 6:7",
            "a",
            "context who",
            "event a 7:7",
            "a",
            "context who",
            "a",
            "context who",
        ],
    );
}

#[test]
fn an_option_that_stands_alone_has_to_be_known() {
    wrong(
        "R-4.4-2",
        "type E { n: int }\nget \"/{a}\" (a: int) with { ^a, ^b } { a }\n\
         group \"/g\" with { ^b } { get \"/\" { 1 } }\njob j(a: int) with { ^a } { a }\n\
         on E (a) with { ^a } { a }\n\
         client c with { ^b } { fn f(a: str) -> int = get \"/{a}\" with { ^a } }\n",
    );
}

#[test]
fn an_event_is_seen_in_the_body() {
    here(
        "type E { a: int }\non ^E (e) { ^e.a }\non E (e) with { x: 1 } { ^e }\n",
        &["E", "event e 2:7", "event e 3:7"],
    );
    wrong(
        "R-4.4-2",
        "type E { a: int }\non E (e) with { x: ^e } { e }\n",
    );
}

// ── Type parameters and types ──────────────────────────────────────────────

#[test]
fn a_type_parameter_is_nearest_of_all() {
    here(
        "type T { a: int }\nfn f<T>(x: ^T) -> [^T] { let y: ^T = x\n [y] }\nfn g(x: ^T) -> ^T { x }\n\
         type Box<T, U> { a: ^T, b: ^U, c: ^Money }\nenum E<T> { a(x: ^T) }\n",
        &[
            "type parameter 0 of f",
            "type parameter 0 of f",
            "type parameter 0 of f",
            "T",
            "T",
            "type parameter 0 of Box",
            "type parameter 1 of Box",
            "Money",
            "type parameter 0 of E",
        ],
    );
    wrong(
        "R-4.4-2",
        "fn f<T>(x: T) -> T { x }\nfn g(x: ^T) -> int { 1 }\n",
    );
}

#[test]
fn names_in_types_are_looked_up_wherever_they_stand() {
    here(
        "type A { a: int }\nlet n = 1\nfn f(a: [^A], b: ^A?, c: (^A) -> ^A, d: map<^int, ^A>, \
         e: ^A.{ a }, g: { x: ^A = ^n }, h: ^str(max: ^n), i: ^A.{ ...^A }) -> void { }\n",
        &[
            "A", "A", "A", "A", "type int", "A", "A", "A", "n", "type str", "n", "A", "A",
        ],
    );
    wrong(
        "R-4.4-2",
        "fn f(a: int, b: str(max: ^a), c: { x: int = ^a }) -> void { let d: str(max: ^d) = \"\" }\n",
    );
}

// ── Statements ─────────────────────────────────────────────────────────────

#[test]
fn a_let_counts_from_the_next_statement_on() {
    here(
        "let a = 1\nfn f() -> int {\n let b = ^a\n let a = ^a\n { let c = ^a\n ^c }\n var d = ^b\n \
         ^d = ^a\n ^d\n}\n",
        &[
            "a",
            "a",
            "let a 4:6",
            "let c 5:8",
            "let b 3:6",
            "var d 7:6",
            "let a 4:6",
            "var d 7:6",
        ],
    );
    wrong(
        "R-4.4-2",
        "fn f() -> int {\n let b = ^b\n { let c = 1\n c }\n ^c + ^d\n let d = 1\n d\n}\n",
    );
}

#[test]
fn a_let_can_take_a_value_apart() {
    here(
        "type R { a: int, b: int }\nfn f(r: R, xs: [int]) -> int {\n let { a, b: c } = r\n \
         let [d, ...e] = xs\n ^a + ^c + ^d + ^e.len()\n}\n",
        &["let a 3:8", "let c 3:14", "let d 4:7", "let e 4:13"],
    );
    wrong(
        "R-4.4-2",
        "fn f(r: { a: int }) -> int { let { a: c } = r\n ^a + c }\n",
    );
}

#[test]
fn a_name_that_nobody_can_use_ends_with_its_scope() {
    // The pattern binds for nobody, but its name is known within the lambda,
    // so that a use there would not be a second mistake. Behind it the name
    // is unknown.
    let solved = World::new()
        .file(
            "main.ryo",
            "fn f(p: { a: int }, xs: [int]) -> int {\n \
             let c = xs.any(x => p is { a: ^q }) && true\n ^q\n}\n",
        )
        .solve();
    let [bound, used] = &solved.marked()[..] else {
        panic!("there are two marks");
    };
    assert_eq!(
        solved.reports(),
        [format!("{bound} R-7.9-5"), format!("{used} R-4.4-2")]
    );
}

#[test]
fn an_assignment_looks_its_root_up() {
    here(
        "context org: int { 1 }\nfn f(i: int) -> void { var a = 1\n ^a = 2\n ^a.^b[^i].c += ^i\n ^org.x = 1 }\n",
        &[
            "var a 2:28",
            "var a 2:28",
            "open",
            "param i 2:6",
            "param i 2:6",
            "context org",
        ],
    );
    wrong("R-4.4-2", "fn f() -> void { ^a = 1\n ^b.c[^d] = 1 }\n");
}

#[test]
fn a_for_binds_for_its_body() {
    here(
        "fn f(xs: [int]) -> html {\n for x in ^xs { ^x }\n for k, v in xs { ^k + ^v }\n \
         <ul>{for x in ^xs { <li>{^x}</li> }}</ul>\n}\n",
        &[
            "param xs 1:6",
            "for x 2:6",
            "for k 3:6",
            "for v 3:9",
            "param xs 1:6",
            "for x 4:11",
        ],
    );
    wrong(
        "R-4.4-2",
        "fn f(xs: [int]) -> int { for x in ^x { x }\n ^x }\n",
    );
}

#[test]
fn a_lambda_binds_for_its_body() {
    here(
        "let a = 1\nlet f = (b, c: int) => ^a + ^b + ^c\nlet g = b => ^b\nlet h = _ => ^a\n\
         fn k(xs: [int]) -> int {\n xs.map { x => ^x }\n xs.map { x, y => let z = ^x\n ^z + ^y }\n \
         xs.map { ^a }\n}\n",
        &[
            "a",
            "lambda b 2:10",
            "lambda c 2:13",
            "lambda b 3:9",
            "a",
            "lambda x 6:11",
            "lambda x 7:11",
            "let z 7:23",
            "lambda y 7:14",
            "a",
        ],
    );
    wrong(
        "R-4.4-2",
        "let f = (b, c: ^B) => b\nlet g = ^b\nlet h = f(b => b, ^b)\n",
    );
}

#[test]
fn a_catch_binds_for_its_value() {
    here(
        "error Bad(n: int) -> 400\nfn f() -> int {\n g() catch e => ^e.n\n g() catch _ => 1\n \
         g() catch { ^Bad(n) => ^n, _ => 1 }\n}\nfn g() -> int { 1 }\n",
        &["catch e 3:12", "Bad", "pattern n 5:18"],
    );
    wrong(
        "R-4.4-2",
        "fn f(x: int?) -> int {\n f(1) catch e => 1\n ^e\n}\n",
    );
}

#[test]
fn an_arm_sees_what_its_pattern_binds() {
    here(
        "type P { a: int, b: int }\nenum E { one(x: int), two }\nfn f(e: E, p: P, xs: [int]) -> int {\n \
         match ^e { .one(x) if ^x > 1 => ^x, _ => 2 }\n \
         match p { { a, b: c } => ^a + ^c }\n match xs { [x, ...rest] => ^x + ^rest.len(), y => ^y }\n}\n",
        &[
            "param e 3:6",
            "pattern x 4:17",
            "pattern x 4:17",
            "pattern a 5:14",
            "pattern c 5:20",
            "pattern x 6:14",
            "pattern rest 6:20",
            "pattern y 6:45",
        ],
    );
    wrong(
        "R-4.4-2",
        "type P { a: int }\nfn f(p: P) -> int { match p { { a: c } => ^a + c, ^Q(x) => x }\n ^c }\n",
    );
}

#[test]
fn a_name_in_two_alternatives_is_one_variable() {
    here(
        "enum E { one(x: int), two(x: int) }\nfn f(e: E) -> int { match e { .one(^x) | .two(^x) => ^x } }\n",
        &["pattern x 2:36", "pattern x 2:36", "pattern x 2:36"],
    );
}

#[test]
fn a_test_binds_for_what_follows_it() {
    let text = "enum E { one(x: int), two(y: int) }\nlet x = 1\nfn f(e: E, g: E) -> int {\n \
         if e is .one(x) { ^x } else { ^x }\n \
         if e is .one(x) && ^x > 1 && g is .two(y) && ^y > ^x { ^x + ^y } else if ^x > 1 { ^x }\n \
         if (e is .one(x) && (^x > 1)) { ^x }\n while e is .one(x) { ^x }\n \
         let b = e is .one(x) && ^x > 1\n ^x\n}\n";
    here(
        text,
        &[
            "pattern x 4:15",
            "x",
            "pattern x 5:15",
            "pattern y 5:40",
            "pattern x 5:15",
            "pattern x 5:15",
            "pattern y 5:40",
            "x",
            "x",
            "pattern x 6:16",
            "pattern x 6:16",
            "pattern x 7:18",
            "pattern x 8:20",
            "x",
        ],
    );
}

#[test]
fn a_require_binds_for_the_statements_after_it() {
    here(
        "enum E { one(x: int) }\nlet x = 1\nfn f(e: E) -> int {\n \
         require e is .one(x) else ^x\n ^x\n}\nfn g(e: E) -> int {\n \
         { require (e is .one(x)) else 1\n ^x }\n ^x\n}\n",
        &["x", "pattern x 4:20", "pattern x 8:23", "x"],
    );
}

#[test]
fn a_test_that_binds_for_nobody_is_refused() {
    wrong(
        "R-7.9-5",
        "enum E { one(x: int, y: int) }\nfn f(e: E) -> int {\n let a = e is .one(^x, y)\n \
         let b = e is .one(^x) || true\n let c = !(e is .one(^x))\n \
         require e is .one(^x)\n require a && e is .one(^x) else 1\n \
         if e is .one(^x) || b { 1 }\n if c && !(e is .one(^x)) { 1 }\n \
         if a == (e is .one(^x)) { 1 }\n 1\n}\n\
         group \"/\" { require req.path is { a: ^x } else throw E\n get \"/\" { 1 } }\n",
    );
}

#[test]
fn a_refused_binding_is_still_there() {
    // `x` is used after the test that could not bind it: one mistake.
    wrong(
        "R-7.9-5",
        "enum E { one(x: int) }\nfn f(e: E) -> int {\n if e is .one(^x) || true { x }\n \
         require e is .one(^y)\n y\n}\n",
    );
}

#[test]
fn what_the_guard_of_a_group_could_not_bind_is_known_in_the_group() {
    // In its routes, their options and the groups in it, wherever among them
    // the guard stands. It is in nobody's way there.
    wrong(
        "R-7.9-5",
        "error Gone -> 410\ngroup \"/a\" {\n get \"/0\" { y }\n \
         require req.path is { a: ^x, b: y } else throw Gone\n get \"/1\" with { every: x } { x + y }\n \
         group \"/b\" { require x > 1 else throw Gone\n get \"/{x}\" (x: int) { x + y } }\n}\n",
    );
    // And nowhere else.
    let solved = World::new()
        .file(
            "main.ryo",
            "group \"/a\" {\n require req.path is { a: x }\n get \"/\" { 1 }\n}\nget \"/\" { x }\n",
        )
        .solve();
    assert_eq!(
        solved.reports(),
        ["main.ryo:2:27 R-7.9-5", "main.ryo:5:11 R-4.4-2"]
    );
}

#[test]
fn a_name_that_a_chain_could_not_bind_goes_on_behind_it() {
    wrong(
        "R-7.9-5",
        "enum E { one(x: int) }\nfn f(e: E, b: bool) -> int {\n let c = b && e is .one(^x)\n x\n}\n",
    );
}

#[test]
fn a_refused_binding_has_no_second_report() {
    // It has the name of a parameter as well.
    wrong(
        "R-7.9-5",
        "enum E { one(x: int) }\nfn f(e: E, x: int) -> bool { !(e is .one(^x)) }\n",
    );
    // After a dot, a call may still mean the refused name.
    let solved = World::new()
        .file(
            "main.ryo",
            "enum E { one(x: int) }\nfn f(e: E) -> int {\n if e is .one(x) || true { e.^x() }\n 1\n}\n",
        )
        .solve();
    assert_eq!(solved.reports(), ["main.ryo:3:15 R-7.9-5"]);
    assert_eq!(solved.meanings(), ["call pattern x 3:15"]);
}

#[test]
fn a_defer_sees_what_stands_before_it() {
    here(
        "fn f() -> int { let a = 1\n defer ^a\n 1 }\n",
        &["let a 1:21"],
    );
    wrong("R-4.4-2", "fn f() -> int { defer ^a\n let a = 1\n a }\n");
}

#[test]
fn the_names_of_a_parallel_are_there_after_it() {
    here(
        "let a = 1\nfn f(n: int) -> int {\n parallel { let b = ^n\n let c = ^a\n f(^n) }\n ^b + ^c\n}\n",
        &["param n 2:6", "a", "param n 2:6", "let b 3:17", "let c 4:6"],
    );
}

#[test]
fn a_branch_cannot_use_what_another_binds() {
    wrong(
        "R-11.6-2",
        "let a = 1\nfn f(n: int) -> int {\n parallel { let a = ^b\n let b = ^a\n { ^a + ^b() } }\n a + b\n}\n",
    );
    // In its own value a name still means what is outside.
    here(
        "let a = 1\nfn f() -> int {\n parallel { let a = ^a\n let b = 1 }\n ^a + b\n}\n",
        &["a", "let a 3:17"],
    );
}

#[test]
fn a_fixed_name_is_never_that_of_another_branch() {
    // It is refused where it is bound. In the other branches it means what it
    // always means, or nothing.
    let head = "fn NAME(p: { a: int }, xs: [int]CHILDREN) -> html {\n parallel {\n";
    for (component, bound, used, expected) in [
        (false, "req", "^req.path", vec!["request"]),
        (false, "req", "^req", vec!["request"]),
        (false, "req", "^req(1)", vec!["error"]),
        (false, "req", "p.^req()", vec!["open"]),
        (
            false,
            "std",
            "^std.^log.^info(\"\")",
            vec!["std", "library std.log", "fn std.log/info#0"],
        ),
        (false, "std", "^std", vec!["error"]),
        (false, "std", "^std(1)", vec!["error"]),
        (false, "std", "p.^std()", vec!["open"]),
        (false, "children", "^children.a", vec!["error"]),
        (false, "children", "^children", vec!["error"]),
        (false, "children", "^children(1)", vec!["error"]),
        (false, "children", "p.^children()", vec!["open"]),
        (true, "req", "^req.path", vec!["request"]),
        (true, "children", "^children", vec!["param children 1:32"]),
    ] {
        let head = match component {
            true => head
                .replace("NAME", "C")
                .replace("CHILDREN", ", children: html"),
            false => head.replace("NAME", "f").replace("CHILDREN", ""),
        };
        let rule = match bound {
            "children" => "R-4.7-T1-1",
            "req" => "R-4.7-T1-2",
            _ => "R-4.7-T1-3",
        };
        let wrong = format!(" let {bound} = 1\n");
        let good = format!(" let b = {used}\n xs.map(x => {used})\n");
        // Before and behind the branch that binds it.
        for (text, line) in [
            (format!("{head}{wrong}{good} }}\n b }}\n"), 3),
            (format!("{head}{good}{wrong} }}\n b }}\n"), 5),
        ] {
            let solved = World::new().file("main.ryo", &text).solve();
            let report = format!("main.ryo:{line}:6 {rule}");
            assert_eq!(solved.reports(), [report], "{text}");
            let twice = [expected.clone(), expected.clone()].concat();
            assert_eq!(solved.meanings(), twice, "{text}");
        }
    }
}

#[test]
fn a_function_with_the_name_makes_another_branch_no_nearer() {
    wrong(
        "R-11.6-2",
        "fn total(a: int) -> int { a }\nfn f(a: int) -> int {\n \
         parallel { let total = 1\n let b = ^total(a) }\n total + b\n}\n",
    );
}

#[test]
fn a_call_after_a_dot_says_that_another_branch_binds_the_name() {
    // Whether the function is meant is known once the types are.
    here(
        "fn show(a: int) -> int { a }\nfn f(a: int) -> int {\n \
         parallel { let show = a.^show()\n let b = a.^show()\n let c = a.{ x: 1, y.^show() } }\n \
         b + a.^show()\n}\n",
        &[
            "open",
            "call another branch's show 3:17, fn show, fn base/show#0",
            "call another branch's show 3:17, fn show, fn base/show#0",
            "call let show 3:17, fn show, fn base/show#0",
        ],
    );
}

#[test]
fn a_refinement_sees_nothing_that_is_bound_around_it() {
    // Neither another branch, whose names are refused elsewhere, nor a field.
    here(
        "let x = 1\nfn f() -> int {\n parallel { let x = 2\n let a: int(max: ^x) = 1 }\n a + ^x\n}\n\
         type T { x: int, b: [int]\n require b.all((c: int(max: ^x)) => c > ^x) else \"no\" }\n",
        &["x", "let x 3:17", "x", "field x"],
    );
}

#[test]
fn of_two_branches_that_bind_one_name_the_first_counts() {
    let solved = World::new()
        .file(
            "main.ryo",
            "let a = 1\nfn f() -> int {\n parallel { let a = 1\n let a = a }\n a\n}\n",
        )
        .solve();
    assert_eq!(
        solved.reports(),
        ["main.ryo:4:6 R-4.4-4", "main.ryo:4:10 R-11.6-2"]
    );
}

#[test]
fn a_branch_that_cannot_bind_a_name_takes_it_from_no_other() {
    // The other branch means the parameter: one mistake.
    wrong(
        "R-4.4-4",
        "fn f(a: int) -> int {\n parallel { let ^a = 1\n let b = a }\n b\n}\n",
    );
}

#[test]
fn a_parallel_inside_of_a_branch_sees_no_other_branch_either() {
    wrong(
        "R-11.6-2",
        "fn f() -> int {\n parallel {\n let a = 1\n { parallel { let c = ^a\n let d = ^c }\n c + d }\n }\n a\n}\n",
    );
}

// ── Contexts, defaults, invariants, policies ───────────────────────────────

#[test]
fn a_context_a_test_and_a_let_have_no_parameters() {
    here(
        "let a = 1\ncontext org: int { ^a + ^req.x }\ntest \"t\" { ^a + ^org }\nlet b = ^a\n",
        &["a", "request", "a", "context org", "a"],
    );
}

#[test]
fn the_label_of_a_context_is_open() {
    here(
        "context org: int { 1 }\ntest \"t\" { with_context(^org: ^org) { ^org } }\n\
         fn with_context(a: int) -> int { 1 }\n",
        &["open", "context org", "context org"],
    );
}

#[test]
fn a_default_of_a_field_sees_no_other_field() {
    here(
        "let n = 1\ncontext org: int { 1 }\ntype T { n: int, m: int = ^n }\n\
         table B { n: int, org: int = ^org, m: int = ^n }\nerror Bad(n: int, m: int = ^n) -> 400\n\
         enum E { a(n: int, m: int = ^n) }\n",
        &["n", "context org", "n", "n", "n"],
    );
    wrong(
        "R-4.4-2",
        "type T { a: int, b: int = ^a }\ntable B { a: int, b: int = ^a }\n\
         error Bad(a: int, b: int = ^a) -> 400\nenum E { a(a: int, b: int = ^a) }\n",
    );
}

#[test]
fn an_invariant_sees_the_fields_of_its_type() {
    here(
        "let limit = 1\nlet a = 1\ntype T { a: int, b: [int]\n require ^a > ^limit else \"no\"\n \
         require ^b.all { a => ^a > 0 } else \"no\" }\n\
         table B { n: int\n require ^n > 0 && ^n < ^limit else \"no\" }\n",
        &[
            "field a",
            "limit",
            "field b",
            "lambda a 5:18",
            "field n",
            "field n",
            "limit",
        ],
    );
    wrong(
        "R-4.4-2",
        "type T { a: int\n require a > ^b else \"no\" }\n",
    );
}

#[test]
fn a_row_has_an_id_that_no_column_writes() {
    // With a key of another name and without one, whatever else is called
    // `id`.
    here(
        "table Shelf { label: str key\n require \"{^id}\" != ^label else \"no\" }\n\
         table Crate { above: Crate?\n require ^above != ^id else \"no\" }\n",
        &["field id", "field label", "field above", "field id"],
    );
    here(
        "let id = 4\ntable Shelf { size: int = ^id\n require size != ^id && ^id > 1 else \"no\"\n \
         policy read = it.size == ^id }\n",
        &["id", "field id", "field id", "id"],
    );
    here(
        "fn id(a: int) -> bool { true }\n\
         table Shelf { size: int\n require ^id == ^id && ^id(1) else \"no\" }\n",
        &["field id", "field id", "call field id, fn id"],
    );
}

#[test]
fn a_value_of_a_record_type_has_no_id() {
    here(
        "type T { size: int\n require ^id(size) else \"no\" }\nfn id(a: int) -> bool { true }\n",
        &["call fn id"],
    );
    here(
        "type T { size: int\n require size == ^id else \"no\" }\n",
        &["type id"],
    );
}

#[test]
fn a_called_field_keeps_the_functions() {
    here(
        "fn a(n: int) -> bool { true }\ntype T { a: (int) -> bool\n require ^a(1) else \"no\" }\n",
        &["call field a, fn a"],
    );
}

#[test]
fn an_invariant_beside_a_spread_leaves_unknown_fields_open() {
    here(
        "let limit = 1\ntype S { a: int }\ntype T { ...S, b: int\n \
         require ^a > ^b && ^limit > 0 && [1].all { x => ^x > ^c } && ^d(1) else \"no\" }\n",
        &["open", "field b", "open", "lambda x 4:42", "open", "open"],
    );
    // Only the names of values can be fields.
    wrong(
        "R-4.4-2",
        "type S { a: int }\ntype T { ...S\n require a is ^Nope else \"no\" }\n",
    );
}

#[test]
fn a_policy_sees_no_column() {
    here(
        "context org: int { 1 }\ntable B { n: int\n policy ^read = it.n == ^org }\n",
        &["open", "context org"],
    );
    wrong("R-4.4-2", "table B { n: int\n policy read = ^n == 1 }\n");
}

#[test]
fn a_table_after_via_is_looked_up() {
    here(
        "table A { bs: [^B] via ^C, cs: [B] via ^a }\ntable B { a: A }\n\
         table C { a: A, b: B\n index (^a)\n unique (^b) }\n",
        &["B", "C", "open", "open", "open"],
    );
    wrong("R-4.4-2", "table A { bs: [A] via ^C }\n");
}

// ── Expressions ────────────────────────────────────────────────────────────

#[test]
fn a_field_that_stands_alone_in_a_record_is_a_value_too() {
    here(
        "let b = 1\nfn f(a: int) -> int {\n let r = { ^a, ^b, ^c: ^a, ...^b }\n f(^a: ^a)\n}\n",
        &[
            "param a 2:6",
            "b",
            "open",
            "param a 2:6",
            "b",
            "open",
            "param a 2:6",
        ],
    );
    wrong(
        "R-4.4-2",
        "fn f() -> int { let r = { ^a, b: ^c, ...^d }\n 1 }\n",
    );
}

#[test]
fn a_projection_names_fields_and_its_arguments_do_not() {
    here(
        "type S { a: int }\nfn f(x: S, n: int) -> int {\n \
         x.{ ^a, ^b: ^n, ...^S, ^c.^d(^n), ^e[^n], ^g.^n(1) }\n 1\n}\n",
        &[
            "open",
            "open",
            "param n 2:12",
            "S",
            "open",
            "open",
            "param n 2:12",
            "open",
            "param n 2:12",
            "open",
            "call param n 2:12",
        ],
    );
    wrong(
        "R-4.4-2",
        "fn f(x: int) -> int { x.{ a: ^b, ...^S, c.d(^e) }\n 1 }\n",
    );
}

#[test]
fn a_case_without_its_type_is_open() {
    here(
        "enum E { one, two(n: int) }\nfn f(e: E) -> bool { let x: E = .^one\n e == .^two(1) && ^E.^one == e }\n",
        &["open", "open", "E", "open"],
    );
}

#[test]
fn an_element_names_a_component() {
    means(
        &[
            (
                "main.ryo",
                "fn A(x: int, children: html) -> html { <p>{children}</p> }\nfn f(n: int) -> html {\n \
                 <div class={^n}><^A ^x={^n}>{^n}</^A><^m.^B /><Deferred of={^A} /></div>\n}\n",
            ),
            ("m/m.ryo", "pub fn B() -> html { <p /> }\n"),
        ],
        &[
            "param n 2:6",
            "fn A",
            "open",
            "param n 2:6",
            "param n 2:6",
            "fn A",
            "module `m`",
            "fn m.B",
            "fn A",
        ],
    );
    // The end tag is not reported again.
    wrong(
        "R-4.4-2",
        "fn f() -> html { <><^Nope a={^b}>x</Nope><^m.X>y</m.X></> }\n",
    );
}

#[test]
fn holes_in_text_are_expressions() {
    here(
        "fn f(a: int) -> str { let s = \"{^a} and {^f(^a)}\"\n let q = sql\"select {^a}\"\n \
         let h = sh\"ls {^a}\"\n s }\n",
        &[
            "param a 1:6",
            "call fn f",
            "param a 1:6",
            "param a 1:6",
            "param a 1:6",
        ],
    );
    wrong("R-4.4-2", "fn f() -> str { \"{^a}\" }\n");
}

#[test]
fn a_block_is_a_scope_of_its_own() {
    wrong(
        "R-4.4-2",
        "fn f(b: bool) -> int {\n if b { let a = 1\n a } else { ^a }\n while b { let c = 1\n c }\n \
         ^c\n let l = () => { let d = 1\n d }\n ^d\n}\n",
    );
}

#[test]
fn children_are_a_parameter_of_a_component_alone() {
    let world = World::new().file(
        "main.ryo",
        "fn C(children: html) -> html { let f = () => ^children\n children }\n",
    );
    let solved = world.solve();
    assert_eq!(solved.all_reports(), [""; 0]);
    assert_eq!(solved.meanings(), ["param children 1:6"]);
    // The name of the function says what it is, and not that of its result.
    wrong(
        "R-4.7-T1-1",
        "type T { a: int }\nfn c(^children: html) -> html { children }\n\
         fn f(^children: int) -> T { T(a: children) }\nfn g<A>(^children: A) -> A { children }\n\
         job j(^children: int) { children }\n",
    );
}
