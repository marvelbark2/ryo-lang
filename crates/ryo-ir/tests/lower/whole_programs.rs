//! The two large programs of the checked form, and what the small ones cover.

use crate::programs;
use ryo_base::Span;
use ryo_ir::image::ImageBuilder;
use ryo_ir::lir::id::FuncId;
use ryo_ir::lir::rules::Env;
use ryo_ir::lower::Missing;
use ryo_ir::lower::call::{close, functions};
use ryo_ir::text::print_function;
use ryo_ir::verify::verify_function;
use ryo_sema::calls::{Calls, Unit};
use ryo_sema::hir::Program;
use ryo_sema::hir::fixtures::{self, Fixture, complete};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Debug;

/// What came of a program: each function that is there, as text; and the others,
/// each by what it lacks.
#[derive(Debug, PartialEq)]
struct Came {
    code: Vec<String>,
    dropped: BTreeMap<String, usize>,
}

/// What a function lacks: that of its own nodes, without the lambdas in it. A
/// `require` or a `defer` does not cost it its end.
fn reason(program: &Program, unit: Unit, missing: &[Missing]) -> String {
    let within = |outer: Span, inner: Span| {
        let (outer_at, inner_at) = (outer.range, inner.range);
        outer.file == inner.file
            && outer_at.start() <= inner_at.start()
            && inner_at.end() <= outer_at.end()
    };
    let (own, inner): (Span, Vec<Span>) = match unit {
        Unit::Body(id) => {
            let body = program.body(id);
            let lambdas = body.lambdas().iter().map(|(_, node)| node.span);
            (body.span, lambdas.collect())
        }
        Unit::Lambda(id, lambda) => {
            let lambdas = program.body(id).lambdas();
            let own = lambdas[lambda].span;
            let others = lambdas.iter().map(|(_, node)| node.span);
            (
                own,
                others
                    .filter(|&other| other != own && within(own, other))
                    .collect(),
            )
        }
        other => panic!("{other:?} has no function"),
    };
    let of_unit = missing
        .iter()
        .filter(|one| within(own, one.span) && !inner.iter().any(|&inner| within(inner, one.span)));
    let words = of_unit.map(|one| one.what);
    let words: BTreeSet<&str> = words
        .filter(|what| !["require", "defer"].contains(what))
        .collect();
    Vec::from_iter(words).join(", ")
}

fn code_of(fixture: &Fixture) -> Came {
    let library = programs::library(fixture);
    let calls = Calls::new(&fixture.program, &library);
    let mut image = ImageBuilder::new([0; 32]);
    let mut whole = programs::lowering(fixture, &calls, &mut image);
    functions(&mut whole).expect("functions");
    close(&mut whole).expect("plans");
    let mut dropped = BTreeMap::new();
    let units: HashMap<FuncId, Unit> = whole.funcs.iter().map(|(&unit, &id)| (id, unit)).collect();
    for id in whole.made.dropped() {
        let reason = reason(&fixture.program, units[id], &whole.missing);
        *dropped.entry(reason).or_default() += 1;
    }
    let known = (0..)
        .map(FuncId)
        .take_while(|&id| image.signature(id).is_some());
    let there: Vec<FuncId> = known.filter(|&id| image.function(id).is_some()).collect();
    for &id in &there {
        let function = image.function(id).expect("a function");
        if let Err(refusal) = verify_function(&image, id, function) {
            panic!("{}: {refusal:?}", function.name());
        }
    }
    programs::fill(&mut image);
    let image = image.finish().expect("an image");
    let text_of = |id: FuncId| {
        let mut text = String::new();
        let function = &image.functions()[id.index()];
        print_function(&mut text, &image, id, function).expect("a text");
        text
    };
    let code = there.into_iter().map(text_of).collect();
    Came { code, dropped }
}

fn holds(fixture: Fixture, functions: usize, dropped: &[(&str, usize)]) {
    let fixture = complete(fixture);
    let first = code_of(&fixture);
    assert_eq!(first, code_of(&fixture), "the second time it differs");
    let why: Vec<(&str, usize)> = first
        .dropped
        .iter()
        .map(|(why, &n)| (&why[..], n))
        .collect();
    assert_eq!((first.code.len(), &why[..]), (functions, dropped));
}

#[test]
fn reading_room() {
    let dropped = [
        ("a codec", 2),
        ("a path with holes, data", 2),
        ("data", 21),
        ("data, markup", 2),
        ("data, throw", 2),
        ("markup", 7),
        ("throw", 1),
    ];
    holds(fixtures::reading_room(), 132, &dropped);
}

#[test]
fn harbour() {
    let dropped = [
        ("a codec", 2),
        ("a codec, data", 1),
        ("a path with holes, data", 1),
        ("catch", 4),
        ("catch, data, throw", 1),
        ("data", 10),
        ("data, throw", 2),
    ];
    holds(fixtures::harbour(), 107, &dropped);
}

/// The word that a kind of node begins with.
fn word(kind: &impl Debug) -> String {
    let text = format!("{kind:?}");
    let end = text.find(|c: char| !c.is_ascii_alphanumeric());
    text[..end.unwrap_or(text.len())].to_owned()
}

/// Every kind of node stands in one of the small programs, but for those that
/// belong to data and to markup.
#[test]
fn every_kind_of_node_has_a_program() {
    let mut found = BTreeSet::new();
    let mut note = |fixture: &Fixture| {
        for (_, body) in fixture.program.bodies().iter() {
            found.extend(body.exprs().iter().map(|(_, node)| word(&node.kind)));
            found.extend(body.stmts().iter().map(|(_, node)| word(&node.kind)));
            found.extend(body.pats().iter().map(|(_, node)| word(&node.kind)));
        }
    };
    programs::all()
        .iter()
        .for_each(|case| note(&case.program()));
    let all = [
        // Expressions.
        "Literal",
        "Template",
        "Local",
        "Name",
        "OwnField",
        "Unary",
        "Binary",
        "Logic",
        "In",
        "Is",
        "Throw",
        "Field",
        "Safe",
        "Index",
        "Call",
        "Update",
        "Record",
        "List",
        "Map",
        "Block",
        "If",
        "Match",
        "Catch",
        "For",
        "Lambda",
        "Convert",
        "Narrow",
        "ResultConversion",
        "Link",
        // Statements.
        "Let",
        "Var",
        "Assign",
        "While",
        "Return",
        "Break",
        "Continue",
        "Require",
        "Defer",
        "Parallel",
        "Expr",
        // Patterns.
        "Wildcard",
        "Bind",
        "Range",
        "Case",
        "ErrorType",
        "Or",
    ];
    let left: Vec<&str> = all
        .into_iter()
        .filter(|&kind| !found.contains(kind))
        .collect();
    assert!(left.is_empty(), "no program has {left:?}");
}
