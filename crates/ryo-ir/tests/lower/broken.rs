//! Programs that break a promise of the checker which `Program::verify` does not
//! look at. Each is refused as the defect it is: none panics, and none becomes a
//! function that does something else than its source.

use crate::programs;
use ryo_ir::image::ImageErrorKind;
use ryo_ir::lir::builder::BuildErrorKind;
use ryo_ir::lower::call::LowerError;
use ryo_sema::hir::fixtures::Fixture;
use ryo_sema::hir::{
    Body, BodyId, BodyKind, Call, Callee, Conversion, DefKind, ExprId, ExprKind, Program, ValueSlot,
};
use ryo_sema::ty::{ParamOwner, Ty, TypeParam, Types};

/// What a program is refused for: in the words of lowering, or by the rule of
/// the builder that a function breaks.
fn why(fixture: &Fixture) -> String {
    match programs::lower(fixture) {
        Ok((_, missing)) => panic!("it is lowered, and says that it lacks {missing:?}"),
        Err(LowerError::Part(part)) => match part.kind {
            ImageErrorKind::Structure(what) => what.to_owned(),
            other => format!("{other:?}"),
        },
        Err(LowerError::Build(build)) => match build.kind {
            BuildErrorKind::Empty(_) => "an empty register".to_owned(),
            other => format!("{other:?}"),
        },
    }
}

#[track_caller]
fn refused(text: &str, why: &str) {
    broken(text, |_| {}, why);
}

/// Breaks a promise in a program that is lowered without that.
#[track_caller]
fn broken(text: &str, by: impl FnOnce(&mut Program), why: &str) {
    let mut fixture = programs::program("broken", text);
    by(&mut fixture.program);
    if let Err(errors) = fixture.program.verify() {
        panic!("the program is refused before: {errors:?}");
    }
    let said = self::why(&fixture);
    assert!(said.contains(why), "{said:?} is not {why:?}");
}

#[track_caller]
fn spoiled(text: &str, by: impl FnOnce(&mut Program), why: &str) {
    let whole = programs::program("whole", text);
    programs::lower(&whole).expect("the program is lowered before it is broken");
    broken(text, by, why);
}

/// Changes the first expression that fits.
fn change(program: &mut Program, change: &dyn Fn(&Body, &ExprKind) -> Option<ExprKind>) {
    for id in program.bodies().ids() {
        let done = program.edit(id, |edit, _| {
            let body = edit.body();
            let found = body.exprs().iter().find_map(|(expr, node)| {
                let kind = change(body, &node.kind)?;
                Some((expr, node.ty, kind))
            });
            let is_found = found.is_some();
            if let Some((expr, ty, kind)) = found {
                edit.replace(expr, ty, kind);
            }
            is_found
        });
        if done.expect("a tree") {
            return;
        }
    }
    panic!("no expression fits");
}

fn change_call(program: &mut Program, by: &dyn Fn(&mut Call) -> bool) {
    change(program, &|_, kind| match kind {
        ExprKind::Call(call) => {
            let mut call = call.clone();
            by(&mut call).then_some(ExprKind::Call(call))
        }
        ExprKind::Update { place, call } => {
            let (place, mut call) = (place.clone(), call.clone());
            by(&mut call).then_some(ExprKind::Update { place, call })
        }
        _ => None,
    });
}

fn forget_defaults(program: &mut Program) {
    change_call(program, &|call| {
        !std::mem::take(&mut call.defaults).is_empty()
    });
}

#[test]
fn a_default_that_no_call_names() {
    let why = "a parameter without a value";
    spoiled(
        "fn f(a: int, b: int = a) -> int { b }\nfn g() { f(1) }",
        forget_defaults,
        why,
    );
    // A native has as many arguments as it wants.
    let why = "Count";
    spoiled("fn g() -> int { halved(3) }", forget_defaults, why);
    spoiled("fn g() { log.info(\"x\") }", forget_defaults, why);
    let text = "fn g() -> int { var xs = [1] xs.put(2) }";
    spoiled(text, forget_defaults, why);
}

#[test]
fn a_default_of_a_job_that_no_call_names() {
    let text = "job clean(days: int = 30, deep: bool = false) { log.info(\"{days}\") }
fn g() { enqueue(clean, deep: true) }";
    let mut fixture = programs::program("broken", text);
    programs::lower(&fixture).expect("the program is lowered before it is broken");
    change_call(&mut fixture.program, &|call| match &mut call.callee {
        Callee::Library { job: Some(job), .. } => !std::mem::take(&mut job.defaults).is_empty(),
        _ => false,
    });
    // `verify` would see it. The call yields nothing, so that without it nobody
    // would miss the value.
    let said = why(&fixture);
    assert_eq!(said, "a parameter of a job without a value");
}

#[test]
fn a_field_that_gets_two_values() {
    let why = "a field that is given twice";
    refused("type R { a: int }\nfn g() -> R { { a: 1, a: 2 } }", why);
}

#[test]
fn a_pattern_that_need_not_match() {
    let why = "a pattern of a `let` that may not match";
    let text = "enum E { one(n: int), two }\n";
    refused(
        &format!("{text}fn g(e: E) -> int {{ let .one(n) = e n }}"),
        why,
    );
    refused("fn g(a: int) { let 3 = a }", why);
    refused("fn g(a: [int]) { let [3, ...b] = a }", why);
    refused("fn g(a: int?) { let null = a }", why);
}

#[test]
fn a_name_that_one_side_does_not_bind() {
    let text = "enum E { one(n: int, s: str), two }\n";
    let one = "fn g(e: E) -> int { match e { .one(n) | .two => n } }";
    refused(&format!("{text}{one}"), "an empty register");
    let one = "fn g(e: E) -> str { match e { .two | .one(s) => s } }";
    refused(&format!("{text}{one}"), "an empty register");
}

#[test]
fn a_check_that_nobody_made() {
    let text = "type Small = int(0..9)\nfn g(a: int) -> Small { a }";
    let prove = |program: &mut Program| {
        change(program, &|_, kind| match kind {
            ExprKind::Convert {
                operand,
                conversion: Conversion::Refine { proved: false },
            } => Some(ExprKind::Convert {
                operand: *operand,
                conversion: Conversion::Refine { proved: true },
            }),
            _ => None,
        });
    };
    spoiled(text, prove, "a check that was left out");
}

#[test]
fn a_name_that_has_no_value() {
    let swap = |program: &mut Program| {
        change(program, &|body, kind| match kind {
            ExprKind::Local(local) => {
                let last = body.locals().ids().last()?;
                (last != *local).then_some(ExprKind::Local(last))
            }
            _ => None,
        });
    };
    let text = "fn g() -> int { let a = 1 let c = a let b = 2 c }";
    spoiled(text, swap, "Count");
    let text = "fn g(a: str) -> str { let c = a let b = \"{a}\" c }";
    spoiled(text, swap, "Count");
}

#[test]
fn a_way_out_of_no_loop() {
    refused("fn g() { break }", "a way out of no loop");
    refused("fn g() { continue }", "a way out of no loop");
    let text = "fn g() -> int { while true { let f = () => { break 1 } f() } 1 }";
    refused(text, "a way out of no loop");
}

#[test]
fn a_literal_without_its_value() {
    let forget = |program: &mut Program| {
        for id in program.bodies().ids() {
            let done = program.edit(id, |edit, types| {
                edit.each_value(types, &mut |slot| match slot {
                    ValueSlot::Literal { literal, .. } => literal.value = None,
                    ValueSlot::Template { pieces, .. } => {
                        pieces
                            .into_iter()
                            .flatten()
                            .for_each(|text| text.value = None);
                    }
                    ValueSlot::Text { text, .. } => text.value = None,
                });
            });
            done.expect("a tree");
        }
    };
    let why = "without its value";
    spoiled("fn g() -> int { 3 }", forget, why);
    spoiled("fn g(a: int) -> str { \"a{a}\" }", forget, why);
    spoiled(
        "fn g(a: int) -> bool { match a { 1 => true _ => a > a } }",
        forget,
        why,
    );
}

#[test]
fn a_let_without_its_place() {
    let forget = |program: &mut Program| {
        let is_let = |(id, _): &(_, _)| matches!(program.def(*id).kind, DefKind::Let(_));
        let (id, _) = program.defs().iter().find(is_let).expect("a `let`");
        let DefKind::Let(node) = &mut program.def_mut(id).kind else {
            unreachable!()
        };
        node.order = None;
    };
    let text = "let a: int = b + 1\nlet b: int = 2\nfn g() -> int { a }";
    spoiled(text, forget, "a `let` without its place in the order");
}

#[test]
fn a_function_that_waits_and_says_that_it_does_not() {
    let deny = |program: &mut Program| {
        let is_function = |(_, body): &(BodyId, &Body)| body.kind == BodyKind::Function;
        let (id, _) = program.bodies().iter().find(is_function).expect("one");
        program.body_mut(id).slots.can_wait = Some(false);
    };
    spoiled("fn g() { pause(1s) }", deny, "WaitInDirect");
}

#[test]
fn a_step_behind_an_entry_of_a_map() {
    let text = "type R { a: int }
fn g(m: map<str, R>, r: R) { var n = m n[\"a\"].a = 2 }";
    refused(text, "a step behind an entry of a map");
}

#[test]
fn a_text_or_an_equality_that_a_type_does_not_have() {
    refused("type R { a: int }\nfn g(r: R) -> str { \"{r}\" }", "Type");
    refused("type R { a: int }\nfn g(r: R) -> str { str(r) }", "Type");
    refused("fn g(f: () -> int) -> bool { f == f }", "Type");
    refused(
        "fn g(f: () -> int, fs: [() -> int]) -> bool { f in fs }",
        "Type",
    );
    refused("fn g(a: [bool]) -> str { \"{a}\" }", "Type");
}

#[test]
fn a_captured_variable_that_a_lambda_changes() {
    let why = "a lambda that changes what it captured";
    refused("fn g() { var n = 1 let f = () => { n = 2 } f() }", why);
    refused(
        "fn g() { var n = [1] let f = () => { n.push(2) } f() }",
        why,
    );
}

#[test]
fn a_captured_name_without_a_value() {
    let text = "fn rest() { }\nfn g() { let x = rest() let f = () => { x } f() }";
    refused(text, "a lambda without a function");
}

/// Nothing calls it, so nobody else would miss it.
#[test]
fn a_body_that_gets_no_function() {
    let mut fixture = programs::program("broken", "fn g() -> bool { true }");
    let id = fixture.program.bodies().ids().next().expect("a body");
    // A condition of no declaration. `verify` would see it.
    fixture.program.body_mut(id).kind = BodyKind::Invariant;
    let said = why(&fixture);
    assert_eq!(said, "a body whose function was not declared");
}

#[test]
fn a_node_that_an_error_was_reported_for() {
    let spoil = |program: &mut Program| {
        let id = program.bodies().ids().next().expect("a body");
        let done = program.edit(id, |edit, _| {
            let (expr, _) = edit.body().exprs().iter().next().expect("a node");
            edit.replace(expr, Ty::ERROR, ExprKind::Error(Vec::new()));
        });
        done.expect("a tree");
    };
    spoiled("fn g() -> int { 3 }", spoil, "an error was reported for");
}

#[test]
fn a_key_that_leads_back_to_its_table() {
    let why = "a key that is neither a number nor a text";
    refused("table A { key a: id<A>, n: int }\nfn g(a: [A]) { }", why);
    let two = "table A { key b: id<B> }\ntable B { key a: id<A> }";
    refused(&format!("{two}\nfn g(a: A) {{ }}"), why);
    refused("table A { key a: str?, require 1 < 2 else \"\" }", why);
}

#[test]
fn a_type_that_no_checked_program_has() {
    /// Gives the first list another type.
    fn retype(program: &mut Program, ty: impl Fn(&mut Types) -> Ty) {
        for id in program.bodies().ids() {
            let done = program.edit(id, |edit, types| {
                let is_list =
                    |body: &Body, id: &ExprId| matches!(body.expr(*id).kind, ExprKind::List(_));
                let list = edit
                    .body()
                    .exprs()
                    .ids()
                    .find(|id| is_list(edit.body(), id));
                if let Some(list) = list {
                    let ty = ty(types);
                    edit.retype(list, ty);
                }
            });
            done.expect("a tree");
        }
    }
    let text = "fn id<T>(x: T) -> T { x }\nfn g() { [] id(1) }";
    let to_param = |program: &mut Program| {
        let (def, _) = program.defs().iter().last().expect("a function");
        let owner = ParamOwner::Def(def);
        retype(program, |types| {
            let name = types.name("T");
            let param = types.param(TypeParam {
                owner,
                index: 0,
                name,
            });
            types.list(param)
        });
    };
    spoiled(text, to_param, "a type parameter that nothing stands for");
    let to_error = |program: &mut Program| {
        retype(program, |types| types.list(Ty::ERROR));
    };
    spoiled(text, to_error, "a type that an error was reported for");
}
