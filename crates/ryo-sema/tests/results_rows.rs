//! By which row of §13.1 a value of each type becomes a response, what that
//! does, and which values are refused: as the result of a route, and as what
//! `respond` and `created` are given (§13.2).

#![forbid(unsafe_code)]

#[path = "results_support.rs"]
mod support;

use ryo_base::Diagnostic;
use ryo_sema::hir::{BodyOwner, DefKind, ExprKind};
use ryo_sema::ty::{EntryRef, LibraryPart, ParamForm, ParamOwner, Ty, TypeParam, Types};
use support::{World, walked, world, world_despite};

/// The declarations that the types below name.
const HEAD: &str = "\
table Shelf { room: str, floor: int }
type Wish { title: str, copies: int }
enum Size { small, large }
enum Shape { dot, box(width: int) }
type Blob = bytes
type Short = str(1..8)
type Scan { name: str, data: bytes, note: str?, more: [bytes] }
type Entry { name: str, pin: secret }
type Book { title: str, by: Entry }
type Login { name: str, word: Password }
type Stack { shelves: [Shelf] }
type Tree { name: str, inner: [Tree] }
type Note { text: html }
type Leaf { note: Note?, inner: [Leaf] }
type Live { items: stream<int> }
type Found { items: query<{ room: str }> }
type Task { run: () -> int }
type Reply { of: Response }
type Draft { form: Form<Wish> }
type Places { at: map<decimal, int> }
type Box<T> { it: T }
";

/// A program in which a value of this type becomes a response at three places,
/// with a mark at each if it is refused there.
fn three(ty: &str, is_refused: bool) -> World {
    let mark = if is_refused { "^" } else { "" };
    world(&format!(
        "{HEAD}get \"/a\" (v: {ty}) {{ {mark}v }}\n\
         fn b(v: {ty}) -> Response {{ respond({mark}v) }}\n\
         fn c(v: {ty}) -> Response {{ created({mark}v, \"/a\") }}\n"
    ))
}

/// A type is taken at each place, by this row.
fn takes(ty: &str, row: &str) {
    let mut world = three(ty, false);
    let reports = world.convert();
    assert_eq!(world.reports(&reports), [], "{ty}: {reports:#?}");
    is_converted(&world, ty, &[row, row, row]);
}

fn is_converted(world: &World, ty: &str, rows: &[&str; 3]) {
    let own = world.conversions(world.body("route"));
    assert_eq!(own, [format!("{} `v`", rows[0])], "{ty}");
    for (name, row) in [("b", rows[1]), ("c", rows[2])] {
        let call = world.conversions(world.body(name));
        assert_eq!(call, [format!("{row} `v`")], "{ty} in {name}");
    }
}

/// A type is refused at each place by this rule, and gets its node all the
/// same.
fn refuses(ty: &str, rule: &str, row: &str) -> Vec<Diagnostic> {
    let mut world = three(ty, true);
    let reports = world.convert();
    world.expect(&reports, &[(rule, "v"), (rule, "v"), (rule, "v")]);
    is_converted(&world, ty, &[row, row, row]);
    assert!(reports.iter().all(|one| !one.hints().is_empty()), "{ty}");
    reports
}

#[test]
fn each_row_of_the_table_has_its_node() {
    takes("Response", "Response");
    takes("html", "Html waits");
    for item in ["str", "bytes", "html", "int?", "Wish", "Scan"] {
        takes(&format!("stream<{item}>"), "Stream");
    }
    for item in ["{ room: str }", "str", "bytes", "html", "int?", "Scan"] {
        takes(&format!("query<{item}>"), "Query reads waits");
    }
    takes("Page<Wish>", "Data");
}

#[test]
fn data_of_every_kind_is_taken() {
    let types = [
        "str",
        "int",
        "bool",
        "float",
        "decimal",
        "date",
        "time",
        "duration",
        "json",
        "Path",
        "Url",
        "id<Shelf>",
        "Size",
        "Shape",
        "Short",
        "Wish",
        "[int]",
        "map<str, int>",
        "map<int, str>",
        "map<Size, int>",
        "map<id<Shelf>, int>",
        "{ a: int, b?: str }",
        "Error",
    ];
    for ty in types {
        takes(ty, "Data");
    }
}

/// `bytes` and what may be `null` have a form inside of other data.
#[test]
fn inside_of_data_bytes_and_null_are_good() {
    for ty in [
        "Scan",
        "[bytes]",
        "[int?]",
        "map<str, bytes?>",
        "{ data: Blob }",
        "Page<int?>",
    ] {
        takes(ty, "Data");
    }
}

/// A type that holds itself ends.
#[test]
fn a_type_that_holds_itself_is_data() {
    takes("Tree", "Data");
    takes("[Tree]", "Data");
    takes("Leaf", "Data waits");
}

/// Markup can wait wherever it is.
#[test]
fn data_that_holds_markup_waits() {
    let types = [
        "Note",
        "[html]",
        "[html?]",
        "map<str, html>",
        "Page<html>",
        "{ a: { b: html } }",
        "Box<html>",
        "Box<Box<Note>>",
    ];
    for ty in types {
        takes(ty, "Data waits");
    }
    takes("Box<int>", "Data");
}

/// The library's `Error` may be any error of the program (SFI-79).
#[test]
fn an_error_waits_if_some_error_holds_markup() {
    for (fields, row) in [("text: str", "Data"), ("text: [html]", "Data waits")] {
        let mut world = world(&format!(
            "error Broken({fields}) -> 409\n\
             fn f() -> int {{ 1 }}\n\
             get \"/a\" (v: Error) {{ v }}\n\
             get \"/b\" (v: [Error]) {{ respond(v) }}\n\
             test \"it\" {{ created(f() catch e => 2)\n f() catch e => {{ respond(e)\n 3 }} }}\n"
        ));
        assert_eq!(world.convert(), []);
        let mut all = Vec::new();
        for (_, body) in world.program.bodies().iter() {
            all.extend(world.conversions(body));
        }
        let expected = [
            format!("{row} `v`"),
            "Response `respond(v)`".to_owned(),
            format!("{row} `v`"),
            "Data `f() catch e => 2`".to_owned(),
            format!("{row} `e`"),
        ];
        assert_eq!(all, expected);
    }
}

#[test]
fn an_answer_that_may_be_null_is_refused() {
    let types = [
        ("int?", "Data"),
        ("str?", "Data"),
        ("Wish?", "Data"),
        ("Response?", "Data"),
        ("html?", "Data waits"),
        ("bytes?", "Data"),
        ("stream<str>?", "Data"),
        ("query<{ room: str }>?", "Data"),
        // This comes first, an interim reading.
        ("secret?", "Data"),
        ("Password?", "Data"),
        ("Shelf?", "Data"),
        ("Entry?", "Data"),
    ];
    for (ty, row) in types {
        let reports = refuses(ty, "R-13.1-1", row);
        assert!(reports[0].hints()[0].contains("`??`"), "{reports:?}");
    }
}

/// The word `null`, and an `if` that says nothing where it does not hold.
#[test]
fn null_and_an_if_without_else_are_refused() {
    let mut own = world(
        "get \"/a\" (n: int) { ^null }\n\
         get \"/b\" (n: int) { ^if n > 1 { \"one\" } }\n\
         fn c(n: int) -> Response { respond(^null) }\n\
         fn d(n: int) -> Response { created(^if n > 1 { n }) }\n\
         get \"/e\" (n: int) { if n > 1 { log.info(\"one\") } }\n\
         use std.log\n",
    );
    let reports = own.convert();
    let rule = "R-13.1-1";
    own.expect(
        &reports,
        &[
            (rule, "null"),
            (rule, "if n > 1 { \"one\" }"),
            (rule, "null"),
            (rule, "if n > 1 { n }"),
        ],
    );
    assert!(
        reports[0].hints()[0].contains("no_content()"),
        "{reports:?}"
    );
    assert!(reports[1].hints()[0].contains("`else`"), "{reports:?}");
    let last = own.conversions(own.body("route"));
    assert_eq!(last, ["Void `if n > 1 { log.info(\"one\") }`"]);
}

#[test]
fn bytes_are_refused() {
    for ty in ["bytes", "Blob", "bytes(..10)", "Blob(1..)"] {
        let reports = refuses(ty, "R-13.1-2", "Data");
        assert!(reports[0].hints()[0].contains("`binary("), "{reports:?}");
        assert_eq!(reports[0].code().to_string(), "RSP0002");
    }
}

#[test]
fn a_secret_is_refused_wherever_it_is() {
    let types = [
        ("secret", "Data"),
        ("Password", "Data"),
        ("Entry", "Data"),
        ("[Entry]", "Data"),
        ("Book", "Data"),
        ("Login", "Data"),
        ("map<str, secret>", "Data"),
        ("Page<Entry>", "Data"),
        ("{ note: html, pin: secret }", "Data waits"),
        ("stream<secret>", "Stream"),
        ("stream<Entry?>", "Stream"),
        ("query<{ pin: secret }>", "Query reads waits"),
        ("query<Password>", "Query reads waits"),
    ];
    for (ty, row) in types {
        let reports = refuses(ty, "R-6.1-3", row);
        assert_eq!(reports[0].code().to_string(), "RSP0003", "{ty}");
    }
    let reports = refuses("Book", "R-6.1-3", "Data");
    let message = reports[0].message();
    assert!(message.contains("`pin` of `app.Entry`"), "{message}");
}

/// Another name of a type is that type, and nothing is said to be in itself.
/// What is in a type is said with its place, and only that.
#[test]
fn the_part_that_is_refused_is_named_with_its_place() {
    let names = "\
        table Row { room: str }\n\
        type Pin = secret\n\
        type Boat = Row\n\
        type Run = () -> int\n\
        type Wishes = Form<Good>\n\
        type Good { n: int }\n\
        type Same<T> = T\n\
        type Odd = map<bool, int>\n\
        type Never { of: Response, at: [Run] }\n";
    let says = |ty: &str, message: &str| {
        let mut world = world(&format!(
            "{names}fn a(v: {ty}) -> Response {{ respond(^v) }}\n"
        ));
        let reports = world.convert();
        assert_eq!(reports.len(), 1, "{ty}: {reports:#?}");
        assert_eq!(reports[0].message(), message, "{ty}");
    };
    says("Pin", "this is a `secret`, which never leaves the program");
    says(
        "Same<Same<Pin>>",
        "this is a `secret`, which never leaves the program",
    );
    says(
        "[Pin]",
        "this `[app.Pin]` holds a `secret` in `app.Pin`, which never leaves the program",
    );
    let columns = "and nothing says which of its columns are sent";
    says("Boat", &format!("this is a row of `app.Row`, {columns}"));
    says(
        "stream<Boat>",
        &format!("each item of this stream is a row of `app.Row`, {columns}"),
    );
    says(
        "query<Same<Boat>>",
        &format!("each entry that this query finds is a row of `app.Row`, {columns}"),
    );
    says(
        "Run",
        "this is a function, `() -> int`; JSON has nothing for that",
    );
    says(
        "Wishes",
        "this is a `Form<app.Good>`, which has no form in JSON",
    );
    // A map is what is refused where its keys are.
    let entry = "an entry in JSON has a name, and no such value is one";
    says(
        "map<Same<bool>, int>",
        &format!("this is a map whose keys are `app.Same<bool>`; {entry}"),
    );
    says(
        "Odd",
        &format!("this is a map whose keys are `bool`; {entry}"),
    );
    says(
        "[Odd]",
        &format!("this `[app.Odd]` holds a map whose keys are `bool` in `app.Odd`; {entry}"),
    );
    // Such a key was refused before, and the record is not the map.
    let mut own = world_despite(
        "type Own { at: map<Own, int> }\nfn a(v: Own) -> Response { respond(v) }\n",
        &["R-5.3-2"],
    );
    assert_eq!(
        own.convert()[0].message(),
        format!(
            "this `app.Own` holds a map whose keys are `app.Own` in the field `at` of `app.Own`; \
             {entry}"
        )
    );
    // The place stands beside the part, and not behind what is said of it.
    let handle = "which exists only while the program runs; JSON has nothing for that";
    says(
        "Never",
        &format!(
            "this `app.Never` holds something of the type `Response` in the field `of` of \
             `app.Never`, {handle}"
        ),
    );
    says(
        "stream<Same<Response>>",
        &format!("each item of this stream is something of the type `Response`, {handle}"),
    );
    says(
        "stream<[Response]>",
        &format!(
            "each item of this stream, of the type `[Response]`, holds something of the type \
             `Response`, {handle}"
        ),
    );
    says(
        "query<{ all: Never }>",
        &format!(
            "each entry that this query finds, of the type `{{ all: app.Never }}`, holds \
             something of the type `Response` in the field `of` of `app.Never`, {handle}"
        ),
    );
}

/// Neither a name nor a pattern in a type makes a report long, whatever its
/// characters are. `convert` measures them all.
#[test]
fn long_types_are_cut() {
    let name = "n".repeat(3_000);
    for one in ["x", "é", "名", "🐚"] {
        let text = format!("str(re\"{}\")", one.repeat(200));
        for ty in [
            format!("({text}) -> int"),
            format!("{{ {name}: {text}, run: ({text}) -> {text} }}"),
            format!("[{{ {name}: ({text}) -> int }}]"),
            format!("stream<{{ {name}: ({text}) -> int }}>"),
            format!("query<Long{name}>"),
            format!("({text})?"),
        ] {
            let mut world = world(&format!(
                "type Long{name} {{ {name}: ({text}) -> int }}\n\
                 fn a(v: {ty}) -> Response {{ respond(^v) }}\n"
            ));
            let reports = world.convert();
            assert_eq!(reports.len(), 1, "{reports:#?}");
            assert!(reports[0].message().contains('…'), "{reports:#?}");
        }
    }
}

/// Also alone, and as what a query finds: an interim reading.
#[test]
fn a_row_is_refused_wherever_it_is() {
    let types = [
        ("Shelf", "Data"),
        ("[Shelf]", "Data"),
        ("Stack", "Data"),
        ("Box<Shelf>", "Data"),
        ("{ note: html, of: Shelf? }", "Data waits"),
        ("query<Shelf>", "Query reads waits"),
        ("query<{ of: Shelf }>", "Query reads waits"),
        ("stream<Shelf>", "Stream"),
    ];
    for (ty, row) in types {
        let reports = refuses(ty, "R-6.1-3", row);
        assert_eq!(reports[0].code().to_string(), "RSP0004", "{ty}");
        assert!(reports[0].hints()[0].contains("projection"), "{reports:?}");
    }
}

#[test]
fn what_is_no_data_is_refused() {
    let types = [
        ("() -> int", "Data"),
        ("Task", "Data"),
        ("Fault", "Data"),
        ("Socket<str, str>", "Data"),
        ("Live", "Data"),
        ("[stream<int>]", "Data"),
        ("Found", "Data"),
        ("Reply", "Data"),
        ("[Response]", "Data"),
        ("stream<Response>", "Stream"),
        ("stream<stream<int>>", "Stream"),
        ("stream<() -> int>", "Stream"),
        ("query<Reply>", "Query reads waits"),
    ];
    for (ty, row) in types {
        let reports = refuses(ty, "R-13.1-2", row);
        assert_eq!(reports[0].code().to_string(), "RSP0005", "{ty}");
    }
}

#[test]
fn a_map_whose_keys_are_no_names_is_refused() {
    let types = [
        ("map<decimal, int>", "Data"),
        ("map<float, int>", "Data"),
        ("map<duration, int>", "Data"),
        ("Places", "Data"),
        ("[map<decimal, html>]", "Data waits"),
        ("stream<Places>", "Stream"),
    ];
    for (ty, row) in types {
        let reports = refuses(ty, "R-13.1-2", row);
        assert_eq!(reports[0].code().to_string(), "RSP0006", "{ty}");
    }
}

/// It is data, and has no form in JSON: an interim reading.
#[test]
fn a_form_is_refused_wherever_it_is() {
    let types = [
        ("Form<Wish>", "Data"),
        ("Draft", "Data"),
        ("[Draft]", "Data"),
        ("Box<Form<Wish>>", "Data"),
        ("Box<Box<Draft>>", "Data"),
        ("{ a: Tree, b: Form<Note> }", "Data waits"),
        ("stream<Form<Wish>>", "Stream"),
        ("query<Draft>", "Query reads waits"),
    ];
    for (ty, row) in types {
        let reports = refuses(ty, "R-13.1-2", row);
        assert_eq!(reports[0].code().to_string(), "RSP0007", "{ty}");
    }
    // Those of an enum are in what a case has, and those of an error in its own.
    for declaration in [
        "error Held(form: Form<Wish>) -> 409",
        "enum Held { none, one(form: Form<Wish>) }",
    ] {
        let mut own = world(&format!(
            "type Wish {{ title: str }}\n{declaration}\n\
             get \"/a\" {{ 1 }}\nfn f(v: Held) -> Response {{ respond(^v) }}\n"
        ));
        let reports = own.convert();
        own.expect(&reports, &[("R-13.1-2", "v")]);
        assert_eq!(reports[0].code().to_string(), "RSP0007", "{declaration}");
    }
    // What stands before it in a type is said instead.
    let reports = refuses("{ a: Form<Wish>, b: secret }", "R-6.1-3", "Data");
    assert_eq!(reports[0].code().to_string(), "RSP0003");
}

/// A type parameter that no field uses holds nothing.
#[test]
fn what_a_type_only_names_is_not_in_it() {
    let mut own = world(
        "type Wish { title: str }\n\
         table Shelf { room: str }\n\
         type Mark<T> { name: str }\n\
         get \"/a\" (v: Mark<Form<Wish>>) { v }\n\
         get \"/b\" (v: [Mark<secret>]) { respond(v) }\n\
         get \"/c\" (v: Mark<Mark<Shelf>>) { created(v) }\n",
    );
    assert_eq!(own.convert(), []);
}

/// `void`, written and not.
#[test]
fn a_statement_is_an_empty_answer() {
    let mut own = world(
        "use std.log\n\
         get \"/a\" (n: int) { log.info(\"a\") }\n\
         test \"b\" { respond(log.info(\"b\")) }\n\
         test \"c\" { created(log.info(\"c\")) }\n",
    );
    assert_eq!(own.convert(), []);
    let mut all = Vec::new();
    for (_, body) in own.program.bodies().iter() {
        all.extend(own.conversions(body));
    }
    assert_eq!(
        all,
        ["a", "b", "c"].map(|text| format!("Void `log.info(\"{text}\")`"))
    );
}

/// Of the error type nothing is known, so nothing is said of what has it in it.
#[test]
fn nothing_is_said_of_what_was_refused_before() {
    let forms: [fn(&mut Types) -> Ty; 5] = [
        |_| Ty::ERROR,
        |types| types.nullable(Ty::ERROR),
        |types| types.list(Ty::ERROR),
        |types| types.stream(Ty::ERROR),
        |types| types.query(Ty::ERROR),
    ];
    for (n, form) in forms.iter().enumerate() {
        let mut own = three("secret", false);
        let ty = form(&mut own.program.types);
        retype(&mut own, ty);
        let reports = own.convert();
        assert_eq!(reports, [], "{n}");
        let count = own.conversions(own.body("route")).len() + own.conversions(own.body("b")).len();
        // The error type itself gets no node.
        assert_eq!(count, if n == 0 { 0 } else { 2 }, "{n}");
        assert_eq!(own.conversions(own.body("c")).len(), usize::from(n > 0));
        let root = own.body("route");
        assert_eq!(own.program.types.show(root.result).to_string(), "Response");
    }
}

/// Nobody can write such a type, and a checker might still find one. As a
/// whole `void` is an empty answer, and in something else it is no data.
#[test]
fn void_inside_of_a_type_is_no_data() {
    type Form = fn(&mut Types) -> Ty;
    let forms: [(Form, &str, &str); 3] = [
        (|types| types.list(Ty::VOID), "Data", "this `[void]` holds"),
        (
            |types| types.stream(Ty::VOID),
            "Stream",
            "each item of this stream is",
        ),
        (
            |types| types.query(Ty::VOID),
            "Query reads waits",
            "each entry that this query finds is",
        ),
    ];
    for (form, row, start) in forms {
        let mut own = three("int", true);
        let ty = form(&mut own.program.types);
        retype(&mut own, ty);
        let reports = own.convert();
        own.expect(&reports, &[("R-13.1-2", "v"); 3]);
        assert_eq!(
            reports[0].message(),
            format!("{start} something of the type `void`; JSON has nothing for that")
        );
        is_converted(&own, "void", &[row; 3]);
    }
}

/// What stands for any type may hold markup, and is not refused.
#[test]
fn a_type_parameter_is_open() {
    for is_list in [false, true] {
        let mut own = three("int", false);
        let types = &mut own.program.types;
        let name = types.name("T");
        let entry = EntryRef {
            part: LibraryPart::Prelude(types.name("web_response")),
            name: types.name("respond"),
            overload: 0,
        };
        let mut ty = types.param(TypeParam {
            owner: ParamOwner::Entry(entry),
            index: 0,
            name,
        });
        if is_list {
            ty = own.program.types.list(ty);
        }
        retype(&mut own, ty);
        assert_eq!(own.convert(), []);
        is_converted(&own, "T", &["Data waits"; 3]);
    }
}

/// Gives the parameter `v` of each body another type.
fn retype(world: &mut World, ty: Ty) {
    let program = &mut world.program;
    let ids: Vec<_> = program.bodies().ids().collect();
    for id in ids {
        let body = program.body(id);
        let BodyOwner::Def(def) = body.owner else {
            continue;
        };
        let locals: Vec<_> = body.params.clone();
        let reads: Vec<_> = walked(body)
            .into_iter()
            .filter(|(_, expr)| matches!(expr.kind, ExprKind::Local(_)))
            .map(|(id, _)| id)
            .collect();
        let calls: Vec<_> = walked(body)
            .into_iter()
            .filter_map(|(id, expr)| match &expr.kind {
                ExprKind::Call(call) => Some((id, expr.ty, call.clone())),
                _ => None,
            })
            .collect();
        let (root, before) = (body.root, body.expr(body.root).ty);
        let result = body.result;
        match &mut program.def_mut(def).kind {
            DefKind::Route(route) => route.params[0].ty.ty = ty,
            DefKind::Function(own) => own.signature.params[0].form = ParamForm::Value(ty),
            _ => {}
        }
        let edited = program.edit(id, |edit, _| {
            for local in locals {
                edit.retype_local(local, ty);
            }
            for read in reads {
                edit.retype(read, ty);
            }
            for (id, own, mut call) in calls {
                if let ryo_sema::hir::Callee::Library { type_args, .. } = &mut call.callee {
                    *type_args = vec![ty];
                }
                edit.replace(id, own, ExprKind::Call(call));
            }
            if before == result && matches!(before, Ty::SECRET | Ty::INT) {
                edit.retype(root, ty);
                edit.retype_result(None, ty);
            }
        });
        edited.expect("no node was moved");
    }
    // The defaults of `respond` and `created` belong to a type argument.
    let mut builder = program.clone().reopen();
    let defaults: Vec<_> = program
        .bodies()
        .iter()
        .filter(|(_, body)| matches!(body.owner, BodyOwner::EntryDefault { .. }))
        .map(|(_, body)| body.clone())
        .collect();
    for mut body in defaults {
        body.type_args = vec![ty];
        builder.body(body);
    }
    *program = builder.finish_unchecked();
    program.verify().expect("it fits as well as before");
}
