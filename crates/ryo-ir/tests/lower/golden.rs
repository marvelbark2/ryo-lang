//! The code of each program, as it is written down.

use crate::programs::{self, Case};
use ryo_base::Span;
use ryo_ir::lir::func::FuncKind;
use ryo_ir::lir::ty::{Kind, TyRef};
use ryo_ir::text;
use ryo_sema::hir::{BodyId, BodyKind, ExprKind};
use std::path::PathBuf;

/// Holds a text against the file with this name. `RYO_GOLDEN=1` writes the file
/// anew.
pub fn holds(name: &str, code: &str) -> bool {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/lower");
    let path = dir.join(name).with_extension("lir");
    if std::env::var_os("RYO_GOLDEN").is_some() {
        std::fs::write(&path, code).expect("a file");
        return true;
    }
    std::fs::read_to_string(&path).is_ok_and(|known| known == code)
}

/// The code of a program, in which a fault stands for what is missing. The
/// verifier has passed it.
fn code_of(case: &Case) -> String {
    let (mut image, missing) = programs::lower(&case.program()).expect("an image");
    let missing: Vec<&str> = missing.iter().map(|one| one.what).collect();
    assert_eq!(missing, case.missing, "{}", case.name);
    programs::fill(&mut image);
    let image = image.finish().expect("an image");
    if let Err(refusal) = ryo_ir::verify::verify(&image) {
        panic!("{}: {refusal:?}", case.name);
    }
    let mut code = String::new();
    text::print(&mut code, &image).expect("a text");
    code
}

#[test]
fn golden_files_say_what_comes_out() {
    let all = programs::all();
    let wrong = all.iter().filter(|case| !holds(case.name, &code_of(case)));
    let wrong: Vec<&str> = wrong.map(|case| case.name).collect();
    assert!(wrong.is_empty(), "these differ: {wrong:?}");
}

/// What a table asks for has no node, so a function that asks for it is made by
/// hand. `ryo-vm` runs it.
#[test]
fn a_line_of_a_table_is_refused_like_a_statement() {
    let image = programs::rows::image().finish().expect("an image");
    ryo_ir::verify::verify(&image).expect("a sound image");
    let mut code = String::new();
    text::print(&mut code, &image).expect("a text");
    assert!(holds("rows_of_tables", &code), "it differs");
}

/// One that writes what it is given waits only where that can.
#[test]
fn natives_wait_as_the_library_says() {
    let text = r#"fn it(part: html, xs: [int]) -> int {
  pause(1ms)
  log.info("a")
  log.info("b", part)
  xs.len()
}
"#;
    let (image, missing) = programs::lower(&programs::program("natives", text)).expect("an image");
    assert_eq!(missing, []);
    let image = image.finish().expect("an image");
    let natives = image.natives().iter();
    let natives: Vec<(&str, bool)> = natives.map(|one| (&*one.symbol, one.waits)).collect();
    let own = [
        ("t_pause", true),
        ("t_info", false),
        ("t_info", true),
        ("t_len_2", false),
    ];
    assert_eq!(natives, own);
}

/// Whoever calls a default gives it the values in that order, in whatever order
/// its body has the names.
#[test]
fn parameters_stand_in_the_order_of_their_numbers() {
    let text =
        "fn f(a: int, b: str, c: str = \"{b}{a}\") -> str { c }\nfn g() -> str { f(1, \"x\") }";
    let mut fixture = programs::program("numbers", text);
    let bodies: Vec<_> = fixture.program.bodies().ids().collect();
    let default = bodies.into_iter().find(|&id| {
        let body = &fixture.program.bodies()[id];
        body.kind == BodyKind::Default && body.params.len() == 2
    });
    let default = default.expect("a default that names two parameters");
    let types_of = |image: &ryo_ir::image::Image| -> Vec<String> {
        let mut functions = image.functions().iter();
        let added = functions.find(|function| function.kind() == FuncKind::Added);
        let params = &added.expect("the default").signature().params;
        let name = |ty| image.types().get(ty).expect("a type").name.to_string();
        params.iter().map(|param| name(param.ty.ty)).collect()
    };
    for _ in 0..2 {
        let body = fixture.program.body_mut(default);
        body.params.reverse();
        fixture.program.verify().expect("a sound program");
        let (image, _) = programs::lower(&fixture).expect("an image");
        let image = image.finish().expect("an image");
        assert_eq!(types_of(&image), ["int", "str"]);
        ryo_ir::verify::verify(&image).expect("a sound image");
    }
}

/// A condition asks for the type of a row by its table, a body by the type that
/// the program has for it.
#[test]
fn a_row_has_its_fields_whoever_asks_first() {
    let table = "type Spot = int(0..9)\n\
                 table Seat { row: Spot, by: str?, more: [str], require row in 1..4 else \"\" }";
    let body = "fn f(seat: Seat) -> int { seat.row }";
    let rows = |text: &str| -> Vec<String> {
        let mut fixture = programs::program("rows", text);
        let mut defs = fixture.program.defs().ids();
        let types = &mut fixture.program.types;
        let table = defs.find(|&def| types.path(def).ends_with("Seat"));
        let row = types.declared(table.expect("a table"), &[]);
        let fields = types.fields(row).expect("a row");
        let wanted: Vec<_> = fields.iter().map(|field| types.text(field.name)).collect();
        assert_eq!(wanted, ["id", "row", "by", "more"]);
        let (image, _) = programs::lower(&fixture).expect("an image");
        let image = image.finish().expect("an image");
        let mut all = image.types().iter();
        let ids = image.types().iter();
        let ids = ids.filter(|(_, ty)| matches!(ty.kind, Kind::Id { .. }));
        assert_eq!(ids.count(), 1, "{text}");
        let row = all.find_map(|(_, ty)| match &ty.kind {
            Kind::Record {
                fields,
                row_of: Some(_),
            } => Some(fields),
            _ => None,
        });
        let name = |ty: TyRef| {
            let null = if ty.nullable { "?" } else { "" };
            format!("{}{null}", image.types().get(ty.ty).expect("a type").name)
        };
        let fields = row.expect("the type of a row").iter();
        fields
            .map(|field| format!("{}: {} {}", field.name, name(field.ty), field.optional))
            .collect()
    };
    let own = [
        "id: id<Seat> false",
        "row: int false",
        "by: str? false",
        "more: [str] false",
    ];
    assert_eq!(rows(table), own);
    assert_eq!(rows(&format!("{body}\n{table}")), own);
    assert_eq!(rows(&format!("{table}\n{body}")), own);
    // The type of the `id` has that of the key in it.
    let table = table.replace("row: Spot", "key row: Spot");
    let body = "fn f(id: id<Seat>, seat: Seat) -> int { seat.row }";
    assert_eq!(rows(&table), own);
    assert_eq!(rows(&format!("{body}\n{table}")), own);
    assert_eq!(rows(&format!("{table}\n{body}")), own);
}

/// Deferred code is there twice, and what is missing in it is noted once.
#[test]
fn what_is_missing_in_deferred_code_is_noted_once() {
    let text = r#"fn opened(to: str) { log.info("a") }

fn of_a_path(path: Path) { log.info("a") }

fn at_the_top(n: int) -> int { defer opened("/a/{n}") n }

fn in_a_branch(n: int) -> int { if n > 0 { defer opened("/b/{n}") } n }

fn inside(n: int) -> int { defer { defer opened("/c/{n}") log.info("b") } n }

fn in_a_row(n: int) -> int {
  defer opened("/d/{n}")
  for i in 1..n { defer opened("/e/{i}") defer opened("/f/{i}") }
  defer { let f = () => opened("/g/{n}") f() }
  n
}

fn by_the_library(n: int) -> int { defer sent("a", "b") defer sent("c", "d") n }

fn beside(n: int) -> int { defer log.info("{n}") n }
"#;
    let of = |span: Span| &text[span.start() as usize..span.end() as usize];
    let mut fixture = programs::program("lacking", text);
    let program = &mut fixture.program;
    let bodies: Vec<BodyId> = program.bodies().ids().collect();
    let path = bodies.iter().find_map(|&id| {
        let local = program.body(id).locals().iter().next()?.1;
        (program.types.text(local.name) == "path").then_some(local.ty)
    });
    let path = path.expect("the parameter");
    // The reader has no templates for paths.
    for id in bodies {
        let done = program.edit(id, |edit, _| {
            let exprs = edit.body().exprs().iter();
            let paths = exprs.filter_map(|(expr, node)| match &node.kind {
                kind @ ExprKind::Template(_) if of(node.span).contains('/') => {
                    Some((expr, kind.clone()))
                }
                _ => None,
            });
            for (expr, kind) in paths.collect::<Vec<_>>() {
                edit.replace(expr, path, kind);
            }
        });
        done.expect("a tree");
    }
    let (_, missing) = programs::lower(&fixture).expect("an image");
    let lacks = |what: &str| {
        let own = missing.iter().filter(|one| one.what == what);
        let places = own.map(|one| of(one.span));
        let mut places: Vec<&str> = places.collect();
        places.sort_unstable();
        places
    };
    let paths = [
        "a/{n}", "b/{n}", "c/{n}", "d/{n}", "e/{i}", "f/{i}", "g/{n}",
    ];
    let paths = paths.map(|path| format!("\"/{path}\""));
    assert_eq!(lacks("a path with holes"), paths);
    assert_eq!(
        lacks("a function of the library in Ryo"),
        ["sent(\"a\", \"b\")"]
    );
    assert_eq!(missing.len(), paths.len() + 1, "{missing:?}");
}
