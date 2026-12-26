//! Where the values stand that become responses (§13.1), and what the places
//! around them are afterwards.

#![forbid(unsafe_code)]

#[path = "results_support.rs"]
mod support;

use ryo_sema::hir::{Body, ExprKind, Node, StmtKind, WalkEvent};
use support::{World, walked, world};

const ROW: &str = "R-6.1-3";
const NULL: &str = "R-13.1-1";
const BAD: &str = "R-13.1-2";

/// What the tests call.
const HEAD: &str = "\
use std.log
error Closed(day: str) -> 409
table Shelf { room: str, floor: int }
fn page(n: int) -> html { <p>{n}</p> }
fn size() -> int { 2 }
fn say(n: int) -> void { log.info(\"n\") }
fn raw() -> bytes { from_hex(\"00\") }
fn each(f: (int) -> str) -> int { 1 }
fn open(f: (int) -> Response) -> int { 1 }
fn items(xs: stream<int>) -> stream<int> { xs }
";

/// A program with this route, after its results were converted.
fn route(body: &str) -> World {
    let mut world = world(&format!(
        "{HEAD}get \"/a\" (n: int, day: str) {{\n{body}\n}}\n"
    ));
    let reports = world.convert();
    assert_eq!(world.reports(&reports), [], "{body}");
    world
}

/// The nodes of a route are these, in the order of the source.
fn gets(body: &str, expected: &[&str]) {
    let world = route(body);
    let found = world.conversions(world.body("route"));
    assert_eq!(found, expected, "{body}");
    ends_as_response(&world, world.body("route"));
}

/// The route yields a `Response`, and so does each place that hands on another
/// one: what a node is in is of its type.
fn ends_as_response(world: &World, body: &Body) {
    let types = &world.program.types;
    let show = |ty| types.show(ty).to_string();
    assert_eq!(show(body.result), "Response");
    let mut places = vec![body.root];
    let mut walk = body.walk();
    while let Some(event) = walk.next() {
        // What a lambda gives back is no result of the route.
        if let WalkEvent::Enter(Node::Stmt(stmt)) = event
            && walk.lambda().is_none()
            && let StmtKind::Return(value) = body.stmt(stmt).kind
        {
            places.push(value.expect("one without a value got a node"));
        }
    }
    for place in places {
        let ty = show(body.expr(place).ty);
        let is_one = matches!(ty.as_str(), "Response" | "<never>" | "<error>");
        assert!(is_one, "{ty}: {}", world.text);
    }
}

/// The example of the design.
#[test]
fn each_branch_has_a_row_of_its_own() {
    let body = "if n > 9 { return \"big\" }\n\
                match n {\n\
                  0 => redirect(\"/\")\n\
                  1 => { log.info(\"one\") }\n\
                  _ => throw NotFound(\"n\")\n\
                }";
    gets(
        body,
        &[
            "Data `\"big\"`",
            "Response `redirect(\"/\")`",
            "Void `log.info(\"one\")`",
        ],
    );
    let world = route(body);
    let route = world.body("route");
    let types = &world.program.types;
    let mut places = Vec::new();
    for (_, expr) in walked(route) {
        let what = match &expr.kind {
            ExprKind::Block(_) => "block",
            ExprKind::If { .. } => "if",
            ExprKind::Match { .. } => "match",
            _ => continue,
        };
        places.push(format!("{what} {}", types.show(expr.ty)));
    }
    let expected = [
        "block Response",
        "if void",
        "block <never>",
        "match Response",
        "block Response",
    ];
    assert_eq!(places, expected);
}

#[test]
fn a_block_hands_on_to_its_value() {
    gets("n", &["Data `n`"]);
    gets("let m = n\nm", &["Data `m`"]);
    gets("{ { page(n) } }", &["Html waits `page(n)`"]);
    gets("size()\n{ n\n{ size()\n day } }", &["Data `day`"]);
    // A name in braces is a record.
    gets("{ day }", &["Data `{ day }`"]);
}

/// What is not written is an empty answer.
#[test]
fn a_block_without_a_value_ends_with_an_empty_answer() {
    gets("", &["Void at `{\n\n}`"]);
    gets("let m = n", &["Void at `{\nlet m = n\n}`"]);
    gets(
        "if n > 1 { let m = n } else { n }",
        &["Void at `{ let m = n }`", "Data `n`"],
    );
    gets(
        "match n { 1 => { let m = n }, _ => n }",
        &["Void at `{ let m = n }`", "Data `n`"],
    );
    // This one is a record without fields.
    gets("match n { 1 => {}, _ => n }", &["Data `{}`", "Data `n`"]);
}

#[test]
fn a_return_is_a_place_of_its_own() {
    gets("return n", &["Data `n`"]);
    gets("return", &["Void at `return`"]);
    gets("if n > 1 { return }\nn", &["Void at `return`", "Data `n`"]);
    gets(
        "if n > 1 { return page(n) }",
        &["Void `if n > 1 { return page(n) }`", "Html waits `page(n)`"],
    );
    gets(
        "return if n > 1 { n } else { return day }",
        &["Data `n`", "Data `day`"],
    );
    gets("{ { return \"x\" } }", &["Data `\"x\"`"]);
    gets("return { let m = n\n return m }", &["Data `m`"]);
    // In what is only looked at, in what is given, and in what is thrown away.
    gets(
        "match ({ return 1\n n }) { 1 => day, _ => throw NotFound({ return 2\n \"x\" }) }",
        &["Data `1`", "Data `day`", "Data `2`"],
    );
    gets(
        "log.info({ return 1\n \"x\" })\npage({ return 2\n 3 })",
        &[
            "Data `1`",
            "Html waits `page({ return 2\n 3 })`",
            "Data `2`",
        ],
    );
    gets(
        "let a = if n > 1 { return 1 } else { 2 }\n<p>{ { return 3\n n } }</p>",
        &[
            "Data `1`",
            "Html waits `<p>{ { return 3\n n } }</p>`",
            "Data `3`",
        ],
    );
}

/// The results of a lambda go to who calls it.
#[test]
fn a_return_in_a_lambda_is_none() {
    gets(
        "each(x => { return \"no\" })",
        &["Data `each(x => { return \"no\" })`"],
    );
    gets(
        "let a = each(x => { if x > 1 { return \"no\" }\n \"nor this\" })\nreturn a",
        &["Data `a`"],
    );
    // What is given to `respond` in there is one all the same.
    gets(
        "return open(x => { if x > 1 { return no_content() }\n respond(page(x)) })",
        &[
            "Data `open(x => { if x > 1 { return no_content() }\n respond(page(x)) })`",
            "Html waits `page(x)`",
        ],
    );
}

#[test]
fn every_branch_hands_on() {
    gets(
        "if n > 1 { n } else { page(n) }",
        &["Data `n`", "Html waits `page(n)`"],
    );
    gets(
        "if n > 1 { n } else if n > 0 { redirect(\"/\") } else { say(n) }",
        &["Data `n`", "Response `redirect(\"/\")`", "Void `say(n)`"],
    );
    gets(
        "match n { 1 => day, 2 => Shelf.{ room }, m if m > 9 => { page(m) }, _ => no_content() }",
        &[
            "Data `day`",
            "Query reads waits `Shelf.{ room }`",
            "Html waits `page(m)`",
            "Response `no_content()`",
        ],
    );
}

#[test]
fn a_catch_hands_on_to_its_operand_and_its_handler() {
    gets("size() catch e => e", &["Data `size()`", "Data `e`"]);
    gets(
        "page(n) catch _ => day",
        &["Html waits `page(n)`", "Data `day`"],
    );
    gets(
        "size() catch { Closed => day, NotFound => { no_content() }, other => throw other }",
        &["Data `size()`", "Data `day`", "Response `no_content()`"],
    );
    gets(
        "{ if n > 1 { size() } else { return day } } catch e => match n { 1 => e, _ => say(n) }",
        &["Data `size()`", "Data `day`", "Data `e`", "Void `say(n)`"],
    );
    // The node stands around the query, inside of the `catch`.
    gets(
        "Shelf.{ room } catch e => day",
        &["Query reads waits `Shelf.{ room }`", "Data `day`"],
    );
}

/// Each of the four forms in each, with a leaf of another row at every end.
#[test]
fn the_forms_are_in_each_other_in_every_way() {
    type Form = fn(&str) -> String;
    let forms: [Form; 5] = [
        |inside| format!("{{ size()\n {inside} }}"),
        |inside| format!("if n > 1 {{ {inside} }} else {{ day }}"),
        |inside| format!("if n > 1 {{ day }} else {{ {inside} }}"),
        |inside| format!("match n {{ 1 => day, 2 => {inside}, _ => throw NotFound(\"n\") }}"),
        |inside| format!("{{ {inside} }} catch {{ Closed => day, _ => {inside} }}"),
    ];
    let own = |form: usize| match form {
        0 => (0, 1, 0),
        1 => (0, 1, 1),
        2 => (1, 1, 0),
        3 => (1, 1, 0),
        // The inside stands there twice, with a leaf between.
        _ => (0, 2, 0),
    };
    for a in 0..5 {
        for b in 0..5 {
            for c in 0..5 {
                let mut expected = vec!["Html waits `page(n)`"];
                for form in [c, b, a] {
                    let (before, times, after) = own(form);
                    let mut around = vec!["Data `day`"; before];
                    around.extend(&expected);
                    if times == 2 {
                        around.push("Data `day`");
                        around.extend(&expected);
                    }
                    around.extend(vec!["Data `day`"; after]);
                    expected = around;
                }
                gets(&forms[a](&forms[b](&forms[c]("page(n)"))), &expected);
            }
        }
    }
}

/// Of a `throw` nothing comes, and of a branch in which every end is one.
#[test]
fn never_is_left_as_it_is() {
    gets("throw NotFound(\"n\")", &[]);
    gets(
        "if n > 1 { throw NotFound(\"a\") } else { throw NotFound(\"b\") }",
        &[],
    );
    gets(
        "match n { 1 => throw NotFound(\"a\"), _ => day }",
        &["Data `day`"],
    );
    gets("size() catch e => throw e", &["Data `size()`"]);
    let world = route("if n > 1 { return n } else { throw NotFound(\"b\") }");
    let route = world.body("route");
    assert_eq!(world.conversions(route), ["Data `n`"]);
    let types = &world.program.types;
    let shown = types.show(route.expr(route.root).ty).to_string();
    assert_eq!(shown, "<never>");
    assert_eq!(types.show(route.result).to_string(), "Response");
    // `respond` of it does nothing either.
    gets(
        "respond(throw NotFound(\"a\"))",
        &["Response `respond(throw NotFound(\"a\"))`"],
    );
}

#[test]
fn an_if_without_else_is_one_value() {
    gets("if n > 1 { say(n) }", &["Void `if n > 1 { say(n) }`"]);
    gets("if n > 1 { }", &["Void `if n > 1 { }`"]);
    gets(
        "if n > 1 { throw NotFound(\"n\") }",
        &["Void `if n > 1 { throw NotFound(\"n\") }`"],
    );
}

/// `respond` and `created` take one value: nothing is entered.
#[test]
fn a_given_value_is_one_value() {
    let mut own = world(&format!(
        "{HEAD}fn a(n: int) -> Response {{ respond({{ let m = n\n m }}) }}\n\
         fn b(n: int) -> Response {{ created(match n {{ 1 => 2, _ => size() }}) }}\n\
         fn c(n: int) -> Response {{ respond(if n > 1 {{ page(n) }} else {{ page(2) }}, 201) }}\n\
         fn d() -> Response {{ respond(size() catch e => 3) }}\n\
         fn e(n: int) -> Response {{ created(location: \"/a/{{n}}\", value: n) }}\n\
         fn f(n: int) -> Response {{ respond(status: 201, value: page(n)) }}\n\
         fn g(n: int) -> Response {{ respond(respond(created(n), 202)) }}\n\
         fn h<T>(value: T) -> Response {{ respond(value) }}\n\
         get \"/a/{{n}}\" (n: int) {{ h(n)\n h(page(n))\n h([page(n)]) }}\n\
         test \"it\" {{ respond(Shelf.{{ room }})\n created({{}}) }}\n",
    ));
    assert_eq!(own.convert(), []);
    let of = |name| own.conversions(own.body(name));
    assert_eq!(of("a"), ["Data `{ let m = n\n m }`"]);
    assert_eq!(of("b"), ["Data `match n { 1 => 2, _ => size() }`"]);
    assert_eq!(
        of("c"),
        ["Html waits `if n > 1 { page(n) } else { page(2) }`"]
    );
    assert_eq!(of("d"), ["Data `size() catch e => 3`"]);
    assert_eq!(of("e"), ["Data `n`"]);
    assert_eq!(of("f"), ["Html waits `page(n)`"]);
    let inner = "created(n)";
    let outer = format!("Response `respond({inner}, 202)`");
    assert_eq!(
        of("g"),
        [outer.as_str(), "Response `created(n)`", "Data `n`"]
    );
    assert_eq!(of("route"), ["Response `h([page(n)])`"]);
    // Each instance of a function has the row of its own type.
    let mut instances = Vec::new();
    for (_, body) in own.program.bodies().iter() {
        if !body.type_args.is_empty() && own.at(body.span).starts_with("fn h") {
            instances.extend(own.conversions(body));
        }
    }
    instances.sort();
    assert_eq!(
        instances,
        ["Data `value`", "Data waits `value`", "Html waits `value`"]
    );
    let test = own
        .program
        .bodies()
        .iter()
        .find(|(_, body)| own.at(body.span).starts_with("test"));
    let test = own.conversions(test.expect("it has a body").1);
    assert_eq!(test, ["Query reads waits `Shelf.{ room }`", "Data `{}`"]);
}

/// A route written with `=> f` gives what `f` gives, as a whole.
#[test]
fn a_route_behind_a_name_converts_what_the_function_gives() {
    for (ty, value, row) in [
        ("int", "n", "Data"),
        ("html", "page(n)", "Html waits"),
        ("void", "say(n)", "Void"),
        ("Response", "no_content()", "Response"),
    ] {
        let mut own = world(&format!(
            "{HEAD}fn f(n: int) -> {ty} {{ if n > 1 {{ {value} }} else {{ {value} }} }}\n\
             get \"/a/{{n}}\" => f\n"
        ));
        assert_eq!(own.convert(), []);
        assert_eq!(own.conversions(own.body("route")), [format!("{row} `f`")]);
        assert_eq!(own.conversions(own.body("f")), [""; 0]);
        ends_as_response(&own, own.body("route"));
    }
    let mut own = world(&format!(
        "{HEAD}fn f(n: int) -> bytes {{ raw() }}\nget \"/a/{{n}}\" => ^f\n"
    ));
    let reports = own.convert();
    own.expect(&reports, &[(BAD, "f")]);
}

/// A socket gives no answer, and neither does any other body.
#[test]
fn only_routes_have_results() {
    let mut own = world(&format!(
        "{HEAD}type Note {{ size: int = size() }}\n\
         context tide: int {{ size() }}\n\
         job sweep() {{ if size() > 1 {{ return }}\n size() }}\n\
         let limit: int = size()\n\
         fn f(n: int, m: int = size()) -> int? {{ if n > 1 {{ return n }}\n null }}\n\
         ws \"/live\" (conn: Socket<str, str>) {{ if size() > 1 {{ return }}\n respond(size()) }}\n\
         get \"/a\" with {{ timeout: 5s }} {{ require size() > 1\n  no_content() }}\n\
         test \"it\" {{ size() }}\n"
    ));
    let before = own.program.clone();
    assert_eq!(own.convert(), []);
    let mut found = Vec::new();
    for (id, body) in own.program.bodies().iter() {
        let rows = own.conversions(body);
        // What gets no node is not edited.
        assert_eq!(rows.is_empty(), before.body(id) == body);
        found.extend(rows);
    }
    assert_eq!(found, ["Data `size()`", "Response `no_content()`"]);
}

/// The two names as function values are left alone, an interim reading.
#[test]
fn a_name_that_is_not_called_gets_nothing() {
    let mut own = world(
        "fn use_it(f: (bytes, int) -> Response) -> int { 1 }\n\
         get \"/a\" { use_it(respond) }\n",
    );
    assert_eq!(own.convert(), []);
    assert_eq!(
        own.conversions(own.body("route")),
        ["Data `use_it(respond)`"]
    );
}

/// Each wrong value once, at itself, in the order of the source.
#[test]
fn each_leaf_is_refused_by_itself() {
    let mut own = world(&format!(
        "{HEAD}get \"/a\" (n: int, day: str, shelf: Shelf) {{\n\
           if n > 5 {{ return ^raw() }}\n\
           if n > 4 {{ return ^null }}\n\
           match n {{\n\
             1 => ^shelf\n\
             2 => {{ let a = respond(^raw(), 201)\n ^Shelf }}\n\
             3 => if n > 2 {{ day }} else {{ ^[shelf] }}\n\
             4 => size() catch e => ^if n > 1 {{ e }}\n\
             5 => respond({{ return ^raw()\n 1 }})\n\
             _ => page(n)\n\
           }}\n\
         }}\n"
    ));
    let reports = own.convert();
    own.expect(
        &reports,
        &[
            (BAD, "raw()"),
            (NULL, "null"),
            (ROW, "shelf"),
            (BAD, "raw()"),
            (ROW, "Shelf"),
            (ROW, "[shelf]"),
            (NULL, "if n > 1 { e }"),
            (BAD, "raw()"),
        ],
    );
    // Every one of them has its node.
    let nodes = own.conversions(own.body("route"));
    assert_eq!(nodes.len(), 13, "{nodes:#?}");
}

/// One wrong instance is enough, and it is said once.
#[test]
fn a_function_is_reported_once() {
    let mut own = world(
        "table Shelf { room: str }\n\
         table Book { title: str }\n\
         fn show<T>(value: T, more: [T]) -> Response {\n  let a = respond(^value)\n respond(^more) }\n\
         get \"/a\" (shelf: Shelf, book: Book, pin: secret) {\n\
           let a = show(1, [2])\n\
           let b = show(shelf, [shelf])\n\
           let c = show(pin, [pin])\n\
           let d = show(\"x\", [\"y\"])\n\
           let e = show(book, [book])\n\
           show(shelf, [shelf])\n\
         }\n",
    );
    let reports = own.convert();
    // A row and a secret are mistakes of two kinds, so of each there is one,
    // though there are two instances with a row.
    let mut codes: Vec<String> = reports.iter().map(|one| one.code().to_string()).collect();
    codes.sort();
    assert_eq!(codes, ["RSP0003", "RSP0003", "RSP0004", "RSP0004"]);
    let mut places: Vec<u32> = reports.iter().map(|one| one.span().start()).collect();
    places.dedup();
    assert_eq!(
        places,
        [own.marks[0], own.marks[1], own.marks[0], own.marks[1]]
    );
    // There is one for each type, and all have both nodes, whether or not
    // something was said about them.
    let bodies = own.program.bodies().iter();
    let instances = bodies.filter(|(_, body)| !body.type_args.is_empty());
    let mut nodes: Vec<_> = instances.map(|(_, body)| own.conversions(body)).collect();
    // The defaults of `respond` belong to a type as well and have none.
    nodes.retain(|own| !own.is_empty());
    assert_eq!(nodes, vec![["Data `value`", "Data `more`"]; 5]);
}

/// A value with an error behind it says no more, and neither do places of the
/// error type.
#[test]
fn an_error_is_left_as_it_is() {
    let mut own = world("get \"/a\" (n: int) { if n > 1 { n } else { ^n } }\n");
    let program = &mut own.program;
    let ids: Vec<_> = program.bodies().ids().collect();
    let marked = own.marks[0];
    for id in ids {
        let edited = program.edit(id, |edit, _| {
            let wrong = edit.body().exprs().iter();
            let wrong: Vec<_> = wrong
                .filter(|(_, expr)| matches!(expr.kind, ExprKind::Local(_)))
                .filter(|(_, expr)| expr.span.start() == marked)
                .map(|(id, _)| id)
                .collect();
            for value in wrong {
                edit.replace(value, ryo_sema::ty::Ty::ERROR, ExprKind::Error(Vec::new()));
                let around = edit.parent(ryo_sema::hir::Node::Expr(value));
                let Some(ryo_sema::hir::Node::Expr(block)) = around else {
                    panic!("it stands in a block");
                };
                edit.retype(block, ryo_sema::ty::Ty::ERROR);
            }
        });
        edited.expect("no node was moved");
    }
    program
        .verify()
        .expect("an error is no fault of the program");
    assert_eq!(own.convert(), []);
    let route = own.body("route");
    assert_eq!(own.conversions(route), ["Data `n`"]);
    let errors = walked(route)
        .into_iter()
        .filter(|(_, expr)| expr.ty == ryo_sema::ty::Ty::ERROR);
    assert_eq!(errors.count(), 2);
}

/// Nothing is made and nothing is said twice, and a body in which nothing
/// becomes a response is not touched.
#[test]
fn what_was_cut_off_is_not_looked_at() {
    let mut own = world("get \"/a\" (data: bytes) { respond(data)\n 1 }\n");
    let program = &mut own.program;
    let id = program.bodies().ids().next().expect("there is one body");
    let edited = program.edit(id, |edit, _| {
        let root = edit.body().root;
        let ExprKind::Block(block) = edit.body().expr(root).kind.clone() else {
            panic!("a route has a block");
        };
        let ty = edit.body().expr(root).ty;
        let kind = ExprKind::Block(ryo_sema::hir::Block {
            stmts: Vec::new(),
            value: block.value,
        });
        edit.replace(root, ty, kind);
    });
    edited.expect("a statement less is no fault");
    assert_eq!(own.convert(), []);
    assert_eq!(own.conversions(own.body("route")), ["Data `1`"]);
}
