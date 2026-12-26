//! From the parts of a body to the value of a parameter: `form::read` with the
//! files of a [`Multipart`] (§15.4, §15.5).

#![forbid(unsafe_code)]

mod form_support;
mod multipart_support;

use std::sync::Arc;

use form_support::{BODY, Decl, F, Plans, T, World, complete, decl, opt, req};
use ryo_codec::form;
use ryo_codec::multipart::{Multipart, Upload, upload_type};
use ryo_codec::text::{Findings, Program};
use ryo_rt::abi::{Item, Value};
use ryo_rt::desc::Kind;
use ryo_rt::region::{Region, RegionHost};

use multipart_support::{AtOnce, Dir, Form, done, noise, read_in};

/// A value, with the name and the bytes of each file.
fn show(item: Item<'_>) -> String {
    let v = match item {
        Item::Null => return "null".into(),
        Item::Scalar(s) => return format!("{s:?}"),
        Item::Obj(v) => v,
    };
    if let Some(s) = v.str() {
        return format!("{s:?}");
    }
    if let Some(upload) = Upload::of(v) {
        let content = upload.content();
        let bytes = done(content.read(0, content.len() as usize)).unwrap();
        return format!("<{} {}>", upload.filename(), bytes.escape_ascii());
    }
    match v.desc().kind() {
        Kind::Record { fields, .. } => {
            let shown = fields.iter().enumerate().map(|(i, f)| {
                let value = match v.field_present(i) {
                    Some(false) => "absent".into(),
                    _ => show(v.field(i).unwrap()),
                };
                format!("{}: {value}", f.name)
            });
            format!("{{{}}}", shown.collect::<Vec<_>>().join(", "))
        }
        Kind::List { .. } => {
            let items = (0..v.list_len().unwrap()).map(|i| show(v.list_get(i).unwrap()));
            format!("[{}]", items.collect::<Vec<_>>().join(", "))
        }
        kind => panic!("{kind:?}"),
    }
}

/// Decodes `form` as a run of a turn does, in a region of its own: the value,
/// or the field and the code of each problem.
fn run(world: &World, form: &Multipart) -> Result<String, Vec<(String, &'static str)>> {
    let program = world.program(world.root(0)).unwrap();
    let region = Region::new();
    let result = {
        let mut host = RegionHost::new(&region, &world.descs);
        let files = RegionHost::new(&region, &world.descs);
        let upload = upload_type(&program).unwrap();
        assert_eq!(upload, world.desc(&T::File));
        let mut files = form.files(&files, &world.descs[upload]);
        let mut cx = host.cx();
        let mut findings = Findings::new();
        let pairs = form.pairs();
        let draft = form::read(&mut cx, &program, BODY, pairs, &mut files, &mut findings);
        let draft = draft.unwrap().unwrap();
        let image = Plans(world);
        let mut finished = complete(&mut cx, &image, draft, findings.problems).unwrap();
        match &finished.value {
            Some(Value::Obj(v)) => Ok(show(Item::Obj(v.val()))),
            Some(v) => panic!("{v:?}"),
            None => {
                let problems = finished.problems.in_order();
                Err(problems
                    .iter()
                    .map(|p| (p.field(), p.code().name()))
                    .collect())
            }
        }
    };
    assert_eq!(region.stats().live(), 0, "an object was not given back");
    assert_eq!(region.open_handles(), 0);
    result
}

fn world(fields: impl Into<Vec<F>>) -> World {
    World::new(vec![decl("R", fields)], &[T::rec("R")], vec![])
}

/// Reads a body, kept in memory and in a file, into a record of these fields.
#[track_caller]
fn read(
    name: &str,
    fields: impl Into<Vec<F>>,
    form: Form,
) -> Result<String, Vec<(String, &'static str)>> {
    let (world, dir, body) = (world(fields), Dir::new(name), form.end());
    let [a, b] = [1 << 20, 32].map(|in_memory| {
        let storage = dir.storage(Arc::new(AtOnce::default()), in_memory);
        run(&world, &read_in(&body, 50, &storage).unwrap())
    });
    assert_eq!(a, b, "it is the same from both");
    a
}

/// §15.5(1).
#[test]
fn a_file_fills_a_field_of_the_type_upload() {
    let line = decl("Line", [req("sku", T::Str), opt("photo", T::File)]);
    let form = decl(
        "R",
        [req("title", T::Str), req("lines", T::rec("Line").list())],
    );
    let world = World::new(vec![line, form], &[T::rec("R")], vec![]);
    let body = Form::new()
        .text("title", "Two\r\nlines")
        .file("lines.1.photo", "1.png", "PNG\0")
        .text("lines.0.sku", "a+b")
        .text("lines.1.sku", "c");
    let dir = Dir::new("fills");
    let storage = dir.storage(Arc::new(AtOnce::default()), 64);
    let form = read_in(&body.end(), 50, &storage).unwrap();
    let expected = "{title: \"Two\\r\\nlines\", lines: \
                    [{sku: \"a+b\", photo: absent}, {sku: \"c\", photo: <1.png PNG\\x00>}]}";
    // §19.3(3): the second run finds all of it again, and nothing of the first.
    for _ in 0..2 {
        assert_eq!(run(&world, &form).as_deref(), Ok(expected));
    }
}

/// §15.4(5).
#[test]
fn the_last_of_two_files_counts() {
    let form = Form::new()
        .file("a", "1", "one")
        .text("b", "x")
        .file("a", "2", "two");
    let read = read("last", [req("a", T::File)], form);
    assert_eq!(read.unwrap(), "{a: <2 two>}");
}

/// §15.4(1).
#[test]
fn a_list_takes_all_files_in_their_order() {
    let form = Form::new()
        .file("a", "1", "one")
        .file("a", "2", "")
        .file("a", "3", "three");
    let read = read("list", [req("a", T::File.list())], form);
    assert_eq!(read.unwrap(), "{a: [<1 one>, <2 >, <3 three>]}");
}

/// §15.4(6).
#[test]
fn a_file_that_nobody_asks_for_does_nothing() {
    let form = Form::new()
        .file("x", "1", "one")
        .file("a", "2", "two")
        .file("a.b", "3", "three");
    let read = read("unknown", [req("a", T::File)], form);
    assert_eq!(read.unwrap(), "{a: <2 two>}");
}

/// Interim: a problem of the field, of the code `type`.
#[test]
fn a_file_is_no_text_and_a_text_no_file() {
    let form = Form::new()
        .file("a", "1", "one")
        .text("b", "two")
        .text("c", "three");
    let fields = [
        req("a", T::Str),
        req("b", T::File),
        opt("c", T::File.list()),
    ];
    let problems = [("a", "type"), ("b", "type"), ("c", "type")];
    let expected = problems.map(|(field, code)| (field.to_owned(), code));
    assert_eq!(read("mixed", fields, form), Err(expected.into()));
}

/// §15.4(3): the input of a browser in which nothing was chosen.
#[test]
fn a_field_without_a_chosen_file_is_empty() {
    let form = || Form::new().file("a", "", "").file("b", "", "");
    let read_as = |a, b| read("empty", [a, b], form());
    let given = read_as(opt("a", T::File), req("b", T::File.null()));
    assert_eq!(given.unwrap(), "{a: absent, b: null}");
    let refused = read_as(req("a", T::File), req("b", T::File));
    let problems = [("a", "required"), ("b", "required")];
    assert_eq!(
        refused,
        Err(problems.map(|(f, c)| (f.to_owned(), c)).into())
    );
}

/// §12.4(5), §15.5(1): whoever answers 415 for another media type asks this.
#[test]
fn the_type_of_a_file_is_found_wherever_it_stands() {
    let found = |decls: Vec<Decl>| {
        let world = World::new(decls, &[T::rec("R")], vec![]);
        let program: Program = world.program(world.root(0)).unwrap();
        let expected = upload_type(&program).inspect(|id| assert_eq!(*id, world.desc(&T::File)));
        expected.is_some()
    };
    let r = |ty: T| decl("R", [opt("x", T::Str), opt("a", ty)]);
    assert!(found(vec![r(T::File)]));
    assert!(found(vec![r(T::File.null().list().null())]));
    assert!(found(vec![r(T::Map(Box::new(T::File)))]));
    let inner = |f: F| decl("Inner", [f, opt("again", T::rec("Inner"))]);
    assert!(found(vec![
        inner(opt("f", T::File)),
        r(T::rec("Inner").list())
    ]));
    let sum = decl("Sum", [req("none", T::Int), req("one", T::File)]).sum();
    assert!(found(vec![sum, r(T::Sum("Sum".into()))]));
    // Also where a type goes round, the search ends.
    assert!(!found(vec![
        inner(opt("f", T::Str)),
        r(T::rec("Inner").list())
    ]));
    assert!(!found(vec![r(T::Bytes)]));
}

/// The objects are made when they are asked for, and each has its own file.
#[test]
fn a_form_gives_objects_in_the_region_of_the_run() {
    let world = world([opt("a", T::File), opt("n", T::Int)]);
    let dir = Dir::new("objects");
    let storage = dir.storage(Arc::new(AtOnce::default()), 100);
    let file = noise(500, 1);
    let body = Form::new()
        .file("a", "1", &file)
        .file("a", "2", "two")
        .end();
    let form = read_in(&body, 50, &storage).unwrap();
    let region = Region::new();
    let host = RegionHost::new(&region, &world.descs);
    let mut files = form.files(&host, &world.descs[world.desc(&T::File)]);
    assert_eq!(region.open_handles(), 0);
    let objects = [1, 0, 0].map(|n| files(n).unwrap());
    let sizes = objects
        .each_ref()
        .map(|v| Upload::of(v.val()).unwrap().content().len());
    assert_eq!((sizes, region.open_handles()), ([3, 500, 500], 3));
    assert!(files(2).is_none(), "there are two");
    // Not in a table that has another type there, nor of a type that is no
    // handle: `form::read` makes the fault `internal` of it.
    assert!(form.files(&host, &world.descs[world.desc(&T::Str)])(0).is_none());
    let (other, id) = multipart_support::upload_table();
    assert!(form.files(&host, &other[id])(0).is_none());
}
