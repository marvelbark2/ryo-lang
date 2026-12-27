//! Runs each program.

use ryo_ir::image::{ConstValue, Constant, Image};
use ryo_ir::lir::id::{FuncId, TypeId};
use ryo_ir::lir::ty::TyRef;

use crate::chain;
use crate::natives::NATIVES;
use crate::on_task::{Out, RECORDS, World};
use crate::programs::{self, Case};

/// The function with this name.
pub fn function(image: &Image, name: &str) -> FuncId {
    let named = |f: &ryo_ir::lir::func::Function| f.name() == name;
    let place = image.functions().iter().position(named);
    FuncId(place.unwrap_or_else(|| panic!("no function is called {name}")) as u32)
}

/// Calls a function without parameters, and looks at what it leaves behind:
/// nothing but the error that comes out, and `kept` values of contexts.
pub fn call(image: &Image, name: &str, kept: u64) -> Out {
    let func = function(image, name);
    let world = World::with_natives(image.clone(), func, &[], &[&RECORDS, &NATIVES]);
    let out = world.undisturbed();
    let (depth, objects) = world.left.get();
    let is_error = out.end.starts_with("error ");
    assert!(
        depth == 0 && (objects == kept || is_error),
        "{name} leaves {depth} frames and {objects} objects"
    );
    out
}

/// The end of a run as a program writes the value.
fn shown(end: &str) -> String {
    let inner = |name: &str| end.strip_prefix(name)?.strip_suffix(')');
    if let Some(units) = inner("Decimal(Decimal(") {
        let units: i128 = units.trim_end_matches(')').parse().expect("units");
        let (whole, rest) = (units.abs() / 10_i128.pow(18), units.abs() % 10_i128.pow(18));
        let sign = if units < 0 { "-" } else { "" };
        let rest = format!("{rest:018}");
        let text = format!("{sign}{whole}.{}", rest.trim_end_matches('0'));
        return text.trim_end_matches('.').to_owned();
    }
    let scalar = inner("Float(").or_else(|| inner("Bool("));
    scalar.unwrap_or(end).to_owned()
}

fn wrong_runs(case: &Case) -> Vec<String> {
    let (mut image, _) = programs::lower(&case.with_runs()).expect("an image");
    programs::fill(&mut image);
    let image = image.finish().expect("an image");
    let mut wrong = Vec::new();
    for (n, run) in case.runs.iter().enumerate() {
        if case.is_alone {
            let end = shown(&chain::call(&image, &format!("run{n}")));
            if end != run.end {
                wrong.push(format!("{}: {} is {end}", case.name, run.code));
            }
            continue;
        }
        let out = call(&image, &format!("run{n}"), run.kept);
        let end = shown(&out.end);
        let trace = format!("{} at {}, run{n}:", run.end, run.trace.join(", "));
        let is_there = |own: &String| own.starts_with(&trace);
        let holds = end == run.end
            && match run.trace {
                [] => true,
                _ => out.traces.iter().any(is_there),
            };
        let said = run.said.is_none_or(|said| out.said == said);
        if !said {
            wrong.push(format!("{}: {} says {:?}", case.name, run.code, out.said));
        }
        let logged = run.logged.is_none_or(|logged| out.logged == logged);
        if !logged {
            wrong.push(format!("{}: {} logs {:?}", case.name, run.code, out.logged));
        }
        if !holds {
            wrong.push(format!(
                "{}: {} is {} and not {}, by {:?}",
                case.name, run.code, end, run.end, out.traces
            ));
        }
    }
    wrong
}

#[test]
fn programs_do_what_they_say() {
    let all = programs::all();
    // Miri has time for one of twenty.
    let share = if cfg!(miri) { 20 } else { 1 };
    let of_each = |case: &Case| {
        let wrong = std::panic::catch_unwind(|| wrong_runs(case));
        wrong.unwrap_or_else(|_| vec![format!("{} panics", case.name)])
    };
    let wrong: Vec<String> = all.iter().step_by(share).flat_map(of_each).collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The lines of a table that say `require`: the first that does not hold is the one
/// mistake.
#[test]
fn a_row_is_refused_with_the_text_of_its_line() {
    let mut image = programs::rows::image();
    let answers = [false, true].map(|holds| {
        let value = ConstValue::Bool(holds);
        image.add_constant(Constant::new(TyRef::of(TypeId::BOOL), value))
    });
    let image = image.finish().expect("an image");
    ryo_ir::verify::verify(&image).expect("a sound image");
    for (holds, end) in [
        ([true, true], "both hold"),
        ([true, false], "422|1||custom|the second"),
        ([false, true], "422|1||custom|the first"),
        ([false, false], "422|1||custom|the first"),
    ] {
        let func = function(&image, "told");
        let given = holds.map(|holds| answers[usize::from(holds)]);
        let world = World::with_natives(image.clone(), func, &given, &[&RECORDS, &NATIVES]);
        assert_eq!(world.undisturbed().end, end, "{holds:?}");
        assert_eq!(world.left.get(), (0, 0));
    }
}
