//! Who turns callers away (§12.6(2)): a program for each line of what is followed,
//! and for what is not. [`guards`](super::guards) has whole contexts and functions
//! for `use`.
//!
//! Each function without parameters is asked for one error after the other, by a
//! function that calls it and catches the other one.

use super::rules::agree;
use super::world::{Draw, Has, Made, P, World, col, positional};
use crate::errors::{Refusal, Refusals};
use crate::hir::{
    Arg, ArgParam, ArgValue, BodyId, BodyKind, BodyOwner, Callee, Conversion, DefKind, ExprId,
    ExprKind, LetDecl, NameRef, Node, Otherwise, Parent, Segment, SiteKind, Subject, Verb,
};
use crate::ty::{DefId, EntryRef, ParamForm, PolicyAction, Ty, TypeRef};

/// What is expected of functions: `U` if `Unauthorized` can leave one, `F` if
/// `Forbidden` can, each with `?` where that is not clear, and `-` for neither.
pub(super) type Cases = Vec<(DefId, &'static str)>;

/// Asks about each body of a program in every order, and then about the cases.
/// Returns the program, for those who ask more.
#[track_caller]
pub(super) fn check(mut w: World, cases: &Cases) -> Made {
    let errors = [w.lib("Unauthorized"), w.lib("Forbidden")];
    let mut probes = Vec::new();
    for &(def, _) in cases {
        let kind = &w.p.program().def(def).kind;
        let can_be_called = matches!(kind, DefKind::Function(function)
            if function.signature.params.is_empty());
        if can_be_called {
            probes.push(Some([1, 0].map(|other| only(&mut w, def, errors[other]))));
        } else {
            probes.push(None);
        }
    }
    let made = w.finish();
    let answers = agree(&made.calls());
    for (&(def, expected), probes) in cases.iter().zip(probes) {
        let of = |def: DefId| kind(answers[&made.body(def)]);
        let expected_of = |error: char| {
            let mut words = expected.split(' ').filter(|word| word.starts_with(error));
            words.next().map_or("-", |word| match word.len() {
                1 => "can",
                _ => "unclear",
            })
        };
        let both = [expected_of('U'), expected_of('F')];
        let name = made.program.types.path(def);
        let whole = ["can", "unclear", "-"];
        let whole = whole.into_iter().find(|kind| both.contains(kind));
        assert_eq!(Some(of(def)), whole, "`{name}`");
        if let Some(probes) = probes {
            assert_eq!(probes.map(of), both, "`{name}`, one error at a time");
        }
    }
    made
}

/// `fn probe() { { let unused = def() } catch { error => {} } }`.
fn only(w: &mut World, def: DefId, error: DefId) -> DefId {
    w.function("probe", &[], Ty::VOID, |d| {
        let called = d.call(def, vec![]);
        let (called, nothing) = (d.only(called), d.block(vec![], None));
        d.arms(called, vec![(P::Is(error), None, nothing)])
    })
}

pub(super) fn kind(answer: Refusal) -> &'static str {
    match answer {
        Refusal::Can => "can",
        Refusal::Unclear { .. } => "unclear",
        Refusal::Never => "-",
    }
}

/// Where it is not clear for this function.
#[track_caller]
fn place(made: &Made, def: DefId) -> (BodyId, Node) {
    match agree(&made.calls())[&made.body(def)] {
        Refusal::Unclear { body, node } => (body, node),
        other => panic!("`{}` is {other:?}", made.program.types.path(def)),
    }
}

/// The two errors, and how a function that takes one is given one.
pub(super) fn world() -> (World, [DefId; 2]) {
    let w = World::new();
    let errors = [w.lib("Unauthorized"), w.lib("Forbidden")];
    (w, errors)
}

/// `{ value; 1 }`.
pub(super) fn and_one(d: &mut Draw<'_>, value: ExprId) -> ExprId {
    let (value, one) = (d.stmt(value), d.int());
    d.then(vec![value], one)
}

/// `fn name(f: () -> int) -> int { f() }`.
fn apply(w: &mut World) -> DefId {
    let thunk = w.types().function(&[], Ty::INT);
    w.function("apply", &[("f", thunk)], Ty::INT, |d| {
        let f = d.param(0);
        d.call_value(f, vec![])
    })
}

/// Only a `throw` and a `require` count, and only for these two errors of the
/// library. An `Error` that came from somewhere was not written here.
#[test]
fn a_throw_and_a_require_are_written() {
    let (mut w, [u, f]) = world();
    let any = w.lib_ty("Error", &[]);
    let [a, own] = w.errors(["A", "Forbidden"]);
    let table = w.table("Shelf", &[col("n", Ty::INT)], Has::default());
    let row = table.row;
    let open = w.plain("std.db", "open", &[u, f], &[], Ty::INT);
    let mut cases = vec![
        (w.thrower("unauthorized", u), "U"),
        (w.thrower("forbidden", f), "F"),
        (w.thrower("another", a), "-"),
        // It has the name and is none of the library's.
        (w.thrower("namesake", own), "-"),
    ];
    let rethrows = w.function("rethrows", &[("e", any)], Ty::INT, |d| {
        let error = d.param(0);
        d.throw(error)
    });
    cases.push((rethrows, "-"));
    let converted = w.function("converted", &[], Ty::INT, |d| {
        let error = d.made(u, vec![]);
        let error = d.converted(error, Conversion::ToError, any);
        d.throw(error)
    });
    cases.push((converted, "U"));
    for (name, expected) in [
        ("bare", "F"),
        ("message", "-"),
        ("error", "U"),
        ("any", "-"),
    ] {
        let params: &[(&str, Ty)] = if name == "any" { &[("e", any)] } else { &[] };
        let def = w.function(name, params, Ty::INT, |d| {
            let otherwise = match name {
                "bare" => Otherwise::Bare,
                "message" => Otherwise::Message(d.text()),
                "error" => Otherwise::Error(d.made(u, vec![])),
                _ => Otherwise::Error(d.param(0)),
            };
            let yes = d.yes();
            let (require, one) = (d.require(yes, otherwise), d.int());
            d.then(vec![require], one)
        });
        cases.push((def, expected));
    }
    let one = w.function("one", &[], row, |d| {
        let query = d.query(&table);
        d.of_value(query, "one", vec![], row)
    });
    let opens = w.function("opens", &[], Ty::INT, |d| {
        d.library(open, &[], vec![], Ty::INT)
    });
    cases.extend([(one, "-"), (opens, "-")]);
    check(w, &cases);
}

/// A program whose library does not have the errors has nobody who refuses, but
/// for a function with an error of its own by that name, which is none either.
#[test]
fn a_library_without_the_errors() {
    let mut w = World::with_errors(200, &["Invalid"]);
    let own = w.error("Forbidden");
    let throws = w.thrower("throws", own);
    let bare = w.function("bare", &[], Ty::INT, |d| {
        let yes = d.yes();
        let (require, one) = (d.require(yes, Otherwise::Bare), d.int());
        d.then(vec![require], one)
    });
    let made = w.finish();
    let answers = agree(&made.calls());
    for def in [throws, bare] {
        assert_eq!(answers[&made.body(def)], Refusal::Never);
    }
}

/// What a body calls is a part of it, as deep as that goes, also in a ring. The
/// least answer counts: a ring in which nobody throws refuses nothing.
#[test]
fn a_call_is_followed() {
    let (mut w, [u, f]) = world();
    let names = ["one", "two", "idle", "lazy"].map(|name| {
        let def = w.define(name);
        w.header(def, &[], &[], Ty::INT);
        def
    });
    let [one, two, idle, lazy] = names;
    for (def, next, error) in [
        (one, two, Some(u)),
        (two, one, Some(f)),
        (idle, lazy, None),
        (lazy, idle, None),
    ] {
        w.function_at(def, &[], Ty::INT, |d| {
            let next = d.call(next, vec![]);
            let last = match error {
                Some(error) => d.throws(error),
                None => d.int(),
            };
            let next = d.stmt(next);
            d.then(vec![next], last)
        });
    }
    let callee = w.with_default("callee", |d| d.throws(u));
    let default = w.function("default", &[], Ty::INT, |d| d.call(callee, vec![]));
    let given = w.function("given", &[], Ty::INT, |d| {
        let one = d.int();
        d.call(callee, vec![one])
    });
    let calls = w.function("calls", &[], Ty::INT, |d| d.call(two, vec![]));
    let cases = vec![
        (one, "U F"),
        (two, "U F"),
        (idle, "-"),
        (lazy, "-"),
        (calls, "U F"),
        (default, "U"),
        (given, "-"),
        (callee, "-"),
    ];
    check(w, &cases);
}

/// So is the reading of a value from outside, with the defaults in it.
#[test]
fn a_decoder_is_followed() {
    let (mut w, [u, _]) = world();
    let (inner, _) = w.record_with_default("Inner", |d| d.throws(u));
    let field = w.field("inner", inner);
    let outer = w.record("Outer", &[field]);
    let decode = w.entry("json", "decode", &[], &["T"], |_, own| {
        (vec![ParamForm::Type(0)], own[0])
    });
    let cases = [("reads_inner", inner), ("reads_outer", outer)].map(|(name, ty)| {
        let def = w.function(name, &[], ty, |d| {
            let span = d.w.span;
            let given = ArgValue::Type(TypeRef { ty, span });
            d.library(decode, &[ty], vec![given], ty)
        });
        (def, "U")
    });
    check(w, &cases.into());
}

/// A name and a lambda say the same wherever they are given, and so does a `let`
/// for either of them, and one for that.
#[test]
fn a_name_a_lambda_and_a_let_are_followed_alike() {
    let (mut w, [u, _]) = world();
    let risky = w.thrower("risky", u);
    let retry = w.runner("app", "retry");
    let apply = apply(&mut w);
    let thunk = w.types().function(&[], Ty::INT);
    let field = w.field("f", thunk);
    let keeper = w.record("Keeper", &[field]);
    let holds = w.error_with("Holds", &[field]);
    let choice = w.choice("Choice", &[field]);
    let put = w.entry("coll", "put", &[], &["T"], |_, own| {
        (vec![ParamForm::Value(own[0])], Ty::VOID)
    });
    let maybe = w.types().nullable(thunk);
    let keep = w.plain("app", "keep", &[], &[maybe], Ty::VOID);
    type Gives<'a> = &'a dyn Fn(&mut Draw<'_>, ExprId) -> ExprId;
    let places: [(&str, Gives<'_>, &str); 12] = [
        ("library", &|d, f| d.run(retry, f), "U"),
        ("sudo", &|d, f| d.sudo_of(f), "U"),
        ("handed", &|d, f| d.call(apply, vec![f]), "U"),
        ("called", &|d, f| d.call_value(f, vec![]), "U"),
        (
            "after_commit",
            &|d, f| d.hand("held", "after_commit", f),
            "-",
        ),
        (
            "after_response",
            &|d, f| d.hand("held", "after_response", f),
            "-",
        ),
        (
            "constructor",
            &|d, f| {
                let args = positional(vec![f], ArgParam::Param);
                d.called(keeper, Callee::Record(keeper), args)
            },
            "-",
        ),
        ("error", &|d, f| d.made(holds, vec![f]), "-"),
        (
            "case",
            &|d, f| {
                let args = positional(vec![f], ArgParam::Param);
                d.called(choice, Callee::Case(0), args)
            },
            "-",
        ),
        // The library does not know that it has a function.
        (
            "put",
            &|d, f| {
                let ty = d.ty(f);
                d.library(put, &[ty], vec![ArgValue::Expr(f)], Ty::VOID)
            },
            "-",
        ),
        (
            "kept",
            &|d, f| {
                let f = d.converted(f, crate::hir::Conversion::Nullable, maybe);
                d.library(keep, &[], vec![ArgValue::Expr(f)], Ty::VOID)
            },
            "-",
        ),
        ("dropped", &|_, f| f, "-"),
    ];
    let mut cases = Cases::new();
    for (name, gives, expected) in places {
        for form in ["name", "lambda", "let", "second"] {
            let def = w.function(&format!("{name}_{form}"), &[], Ty::INT, |d| {
                let mut stmts = Vec::new();
                let mut f = match form {
                    "name" => d.named(risky),
                    _ => {
                        let thrown = d.throws(u);
                        d.thunk(thrown)
                    }
                };
                let lets = match form {
                    "name" | "lambda" => 0,
                    "let" => 1,
                    _ => 2,
                };
                for _ in 0..lets {
                    let (stmt, local) = d.let_("f", f);
                    stmts.push(stmt);
                    f = d.local(local);
                }
                let given = gives(d, f);
                stmts.push(d.stmt(given));
                let one = d.int();
                d.then(stmts, one)
            });
            cases.push((def, expected));
        }
    }
    check(w, &cases);
}

/// Table operations and the branches of a `parallel` are over with what they run.
#[test]
fn an_operation_and_a_branch_run_what_they_have() {
    let (mut w, [u, f]) = world();
    let risky = w.thrower("risky", f);
    let table = w.table("Shelf", &[col("n", Ty::INT)], Has::default());
    let row = table.row;
    let test = w.types().function(&[row], Ty::BOOL);
    let picks = w.function("picks", &[("row", row)], Ty::BOOL, |d| {
        let (thrown, yes) = (d.throws(u), d.yes());
        let thrown = d.stmt(thrown);
        d.then(vec![thrown], yes)
    });
    let by_name = w.function("by_name", &[], Ty::INT, |d| {
        let picks = d.named(picks);
        let query = d.where_(&table, picks);
        and_one(d, query)
    });
    let by_lambda = w.function("by_lambda", &[], Ty::INT, |d| {
        let picks = d.lambda(&[("row", row)], |d, _| {
            let (thrown, yes) = (d.throws(u), d.yes());
            let thrown = d.stmt(thrown);
            d.then(vec![thrown], yes)
        });
        let query = d.where_(&table, picks);
        and_one(d, query)
    });
    let through = w.function("through", &[("test", test)], Ty::INT, |d| {
        let test = d.param(0);
        let query = d.where_(&table, test);
        and_one(d, query)
    });
    let passed = w.function("passed", &[], Ty::INT, |d| {
        let picks = d.named(picks);
        d.call(through, vec![picks])
    });
    // An operation on a query, and one that has two functions.
    let of_query = w.function("of_query", &[], Ty::INT, |d| {
        let (query, picks) = (d.query(&table), d.named(picks));
        let ty = d.ty(query);
        let query = d.of_value(query, "where", vec![picks], ty);
        and_one(d, query)
    });
    let second = w.function("second", &[], Ty::INT, |d| {
        let calm = d.lambda(&[("row", row)], |d, _| d.yes());
        let picks = d.named(picks);
        let query = d.of_table(&table, "each", vec![calm, picks], Ty::INT);
        and_one(d, query)
    });
    let branch = w.function("branch", &[], Ty::INT, |d| {
        let risky = d.call(risky, vec![]);
        let (parallel, one) = (d.parallel(vec![risky]), d.int());
        d.then(vec![parallel], one)
    });
    let cases = vec![
        (by_name, "U"),
        (by_lambda, "U"),
        (through, "-"),
        (passed, "U"),
        (of_query, "U"),
        (second, "U"),
        (branch, "F"),
    ];
    check(w, &cases);
}

/// To name a function runs nothing. If it was an element, a field, the value of a
/// `var`, of a branch or of a call, it is some function of its type.
#[test]
fn a_function_value_counts_by_its_type() {
    let (mut w, [u, _]) = world();
    let any = w.lib_ty("Error", &[]);
    let risky = w.thrower("risky", u);
    let thunk = w.types().function(&[], Ty::INT);
    let field = w.field("f", thunk);
    let keeper = w.record("Keeper", &[field]);
    let gives = w.function("gives", &[], thunk, |d| d.named(risky));
    let names = w.function("names", &[], Ty::INT, |d| {
        let risky = d.named(risky);
        and_one(d, risky)
    });
    let mut cases = vec![(names, "-")];
    let ways = [
        "list", "field", "var", "branch", "result", "block", "catch", "matched",
    ];
    for way in ways {
        let def = w.function(way, &[], Ty::INT, |d| {
            let mut stmts = Vec::new();
            if way == "result" {
                let got = d.call(gives, vec![]);
                return d.call_value(got, vec![]);
            }
            let f = d.named(risky);
            let some = match way {
                "list" => d.some_of(f),
                "field" => {
                    let args = positional(vec![f], ArgParam::Param);
                    let keeper = d.called(keeper, Callee::Record(keeper), args);
                    d.field(keeper, "f", thunk)
                }
                "var" => {
                    let (stmt, local) = d.var("g", f);
                    stmts.push(stmt);
                    d.local(local)
                }
                "branch" => {
                    let one = d.int();
                    let other = d.thunk(one);
                    d.either(f, other)
                }
                "block" => d.then(vec![], f),
                "catch" => {
                    let other = d.named(risky);
                    d.catch(f, other)
                }
                _ => {
                    let some = d.some_of(f);
                    let (stmt, local) = d.let_("g", some);
                    stmts.push(stmt);
                    d.local(local)
                }
            };
            let called = d.call_value(some, vec![]);
            d.then(stmts, called)
        });
        cases.push((def, "U?"));
    }
    // Of a type that nobody refuses with, there is no doubt.
    let harmless = w.function("harmless", &[("e", any)], Ty::INT, |d| d.int());
    let calls = w.function("calls_harmless", &[("e", any)], Ty::INT, |d| {
        let harmless = d.named(harmless);
        let some = d.some_of(harmless);
        let error = d.param(0);
        d.call_value(some, vec![error])
    });
    cases.push((calls, "-"));
    let made = check(w, &cases);
    for &(def, expected) in &cases {
        if expected == "U?" {
            // The call stands at the end of each.
            let body = made.body(def);
            let (found, node) = place(&made, def);
            assert_eq!(found, body);
            let Node::Expr(expr) = node else {
                panic!("a call is an expression");
            };
            let kind = &made.program.body(body).expr(expr).kind;
            assert!(
                matches!(kind, ExprKind::Call(call) if matches!(call.callee, Callee::Value(_))),
                "{kind:?}"
            );
        }
    }
}

/// Who gives something to a parameter that is a function itself does not say what
/// becomes of it. Who gives it to a lambda that is known does.
#[test]
fn what_a_parameter_is_given_is_not_clear() {
    let (mut w, [u, f]) = world();
    let risky = w.thrower("risky", u);
    let apply = apply(&mut w);
    let thunk = w.types().function(&[], Ty::INT);
    let taker = w.types().function(&[thunk], Ty::INT);
    let through = w.function("through", &[("q", taker)], Ty::INT, |d| {
        let (q, risky) = (d.param(0), d.named(risky));
        d.call_value(q, vec![risky])
    });
    let by_name = w.function("by_name", &[], Ty::INT, |d| {
        let apply = d.named(apply);
        d.call(through, vec![apply])
    });
    let lambda = w.function("lambda", &[], Ty::INT, |d| {
        let run = d.lambda(&[("g", thunk)], |d, own| {
            let g = d.local(own[0]);
            d.call_value(g, vec![])
        });
        let (stmt, run) = d.let_("run", run);
        let (run, risky) = (d.local(run), d.named(risky));
        let called = d.call_value(run, vec![risky]);
        d.then(vec![stmt], called)
    });
    // What the callee itself throws is no doubt.
    let refuses = w.function("refuses", &[], Ty::INT, |d| {
        let refuses = d.lambda(&[("g", thunk)], |d, _| d.throws(f));
        d.call(through, vec![refuses])
    });
    let cases = vec![
        (through, "U?"),
        (by_name, "U?"),
        (lambda, "U"),
        (refuses, "U? F"),
    ];
    let made = check(w, &cases);
    // Both name the call in the function that has the parameter.
    let body = made.body(through);
    assert_eq!(place(&made, by_name), place(&made, through));
    assert_eq!(place(&made, by_name).0, body);
}

/// What a lambda uses of what is around it is followed where the lambda runs, and
/// taken by its type where nobody knows which lambda it is.
#[test]
fn what_a_lambda_has_around_it() {
    let (mut w, [u, _]) = world();
    let risky = w.thrower("risky", u);
    let apply = apply(&mut w);
    let thunk = w.types().function(&[], Ty::INT);
    let calls_it = |d: &mut Draw<'_>| {
        let check = d.param(0);
        let called = d.call_value(check, vec![]);
        d.thunk(called)
    };
    let wraps = w.function("wraps", &[("check", thunk)], Ty::INT, |d| {
        let block = calls_it(d);
        d.call(apply, vec![block])
    });
    let nested = w.function("nested", &[("check", thunk)], Ty::INT, |d| {
        let inner = calls_it(d);
        let inner = d.call(apply, vec![inner]);
        let outer = d.thunk(inner);
        d.call(apply, vec![outer])
    });
    let returns = w.function("returns", &[("check", thunk)], thunk, calls_it);
    let mut cases = Cases::new();
    for (name, callee, expected) in [("wrapped", wraps, "U"), ("deep", nested, "U")] {
        let def = w.function(name, &[], Ty::INT, |d| {
            let risky = d.named(risky);
            d.call(callee, vec![risky])
        });
        cases.push((def, expected));
    }
    let gets = w.function("gets", &[], Ty::INT, |d| {
        let risky = d.named(risky);
        let got = d.call(returns, vec![risky]);
        and_one(d, got)
    });
    let calls = w.function("calls", &[], Ty::INT, |d| {
        let risky = d.named(risky);
        let got = d.call(returns, vec![risky]);
        d.call_value(got, vec![])
    });
    cases.extend([(gets, "-"), (calls, "U?")]);
    // `[(f) => check()][0](() => 1)`: nobody who calls it knows `check`, and the
    // parameter of the value itself has the same place and is another one.
    let taker = w.types().function(&[thunk], Ty::INT);
    let listed = w.function("listed", &[("check", thunk)], Ty::INT, |d| {
        let block = d.lambda(&[("f", thunk)], |d, _| {
            let check = d.param(0);
            d.call_value(check, vec![])
        });
        assert_eq!(d.ty(block), taker);
        let (some, one) = (d.some_of(block), d.int());
        let harmless = d.thunk(one);
        d.call_value(some, vec![harmless])
    });
    let hands_on = w.function("hands_on", &[], Ty::INT, |d| {
        let risky = d.named(risky);
        d.call(listed, vec![risky])
    });
    cases.push((hands_on, "U?"));
    check(w, &cases);
}

/// A parameter that may be `null` is followed like any other, and one of a lambda out
/// of a list counts like any other.
#[test]
fn a_parameter_can_be_null() {
    let (mut w, [u, _]) = world();
    let risky = w.thrower("risky", u);
    let thunk = w.types().function(&[], Ty::INT);
    let maybe = w.types().nullable(thunk);
    let runs = w.function("runs", &[("f", maybe)], Ty::INT, |d| {
        let f = d.param(0);
        let f = d.expr(thunk, ExprKind::Narrow(f));
        let (called, one) = (d.call_value(f, vec![]), d.int());
        d.either(called, one)
    });
    let keeps = w.function("keeps", &[("f", maybe)], Ty::INT, |d| d.int());
    let mut cases = Cases::new();
    for (name, callee, expected) in [("ran", runs, "U"), ("kept", keeps, "-")] {
        let def = w.function(name, &[], Ty::INT, |d| {
            let risky = d.named(risky);
            let risky = d.converted(risky, Conversion::Nullable, maybe);
            d.call(callee, vec![risky])
        });
        cases.push((def, expected));
    }
    let listed = w.function("listed", &[], Ty::INT, |d| {
        let block = d.lambda(&[("f", maybe)], |d, params| {
            let f = d.local(params[0]);
            let f = d.expr(thunk, ExprKind::Narrow(f));
            d.call_value(f, vec![])
        });
        let (some, risky) = (d.some_of(block), d.named(risky));
        let risky = d.converted(risky, Conversion::Nullable, maybe);
        d.call_value(some, vec![risky])
    });
    cases.push((listed, "U?"));
    check(w, &cases);
}

/// A listed lambda calls what the function around it was given, and catches one of the
/// errors there. It takes that one from any function that can be given.
#[test]
fn a_value_takes_an_error_of_what_is_around_it() {
    for (is_taken, expected) in [(true, "-"), (false, "F?")] {
        let (mut w, [u, f]) = world();
        // The only function of its type that can be a value.
        let risky = w.thrower("risky", if is_taken { u } else { f });
        let thunk = w.types().function(&[], Ty::INT);
        let quiet = w.function("quiet", &[("check", thunk)], Ty::INT, |d| {
            let block = d.lambda(&[("n", Ty::INT)], |d, _| {
                let check = d.param(0);
                let called = d.call_value(check, vec![]);
                d.takes(called, u)
            });
            let (some, one) = (d.some_of(block), d.int());
            d.call_value(some, vec![one])
        });
        let gives = w.function("gives", &[], Ty::INT, |d| {
            let risky = d.named(risky);
            d.call(quiet, vec![risky])
        });
        check(w, &vec![(gives, expected)]);
    }
}

/// Parameters of different types around a lambda out of a list: only those count
/// that some refusing function can be given for, and each type by itself.
#[test]
fn each_parameter_around_a_value_has_its_own_type() {
    for (uses, expected) in [("quiet", "-"), ("loud", "U?"), ("both", "U?")] {
        let (mut w, [u, _]) = world();
        let of_number = w.types().function(&[Ty::INT], Ty::INT);
        let of_text = w.types().function(&[Ty::STR], Ty::INT);
        let quiet = w.function("quiet", &[("n", Ty::INT)], Ty::INT, |d| d.int());
        let loud = w.function("loud", &[("t", Ty::STR)], Ty::INT, |d| d.throws(u));
        let own = [("f", of_number), ("g", of_text)];
        let lists = w.function("lists", &own, Ty::INT, |d| {
            let mut stmts = Vec::new();
            if uses != "loud" {
                let (f, n) = (d.param(0), d.int());
                let called = d.call_value(f, vec![n]);
                stmts.push(d.stmt(called));
            }
            if uses != "quiet" {
                let (g, t) = (d.param(1), d.text());
                let called = d.call_value(g, vec![t]);
                stmts.push(d.stmt(called));
            }
            let one = d.int();
            let block = d.then(stmts, one);
            let block = d.thunk(block);
            let some = d.some_of(block);
            d.call_value(some, vec![])
        });
        let gives = w.function("gives", &[], Ty::INT, |d| {
            let args = vec![d.named(quiet), d.named(loud)];
            d.call(lists, args)
        });
        check(w, &vec![(gives, expected)]);
    }
}

/// A parameter belongs to one lambda. If that one is given it, no doubt is left for
/// a value in which it is used, and if a lambda further out has it, there is one.
#[test]
fn a_value_knows_the_lambda_that_owns_a_parameter() {
    for (is_own, expected) in [(true, "-"), (false, "U?")] {
        let (mut w, [u, _]) = world();
        let risky = w.thrower("risky", u);
        let thunk = w.types().function(&[], Ty::INT);
        // `(n) => { let run = (f) => { let g = () => f(); g() }; run(() => 1) }`, or
        // with a `g` that calls the parameter of the function.
        let lists = w.function("lists", &[("check", thunk)], Ty::INT, |d| {
            let block = d.lambda(&[("n", Ty::INT)], |d, _| {
                let run = d.lambda(&[("f", thunk)], |d, own| {
                    let f = if is_own { d.local(own[0]) } else { d.param(0) };
                    let called = d.call_value(f, vec![]);
                    let block = d.thunk(called);
                    let (stmt, g) = d.let_("g", block);
                    let g = d.local(g);
                    let called = d.call_value(g, vec![]);
                    d.then(vec![stmt], called)
                });
                let (stmt, run) = d.let_("run", run);
                let (run, one) = (d.local(run), d.int());
                let harmless = d.thunk(one);
                let called = d.call_value(run, vec![harmless]);
                d.then(vec![stmt], called)
            });
            let (some, one) = (d.some_of(block), d.int());
            d.call_value(some, vec![one])
        });
        let gives = w.function("gives", &[], Ty::INT, |d| {
            let risky = d.named(risky);
            d.call(lists, vec![risky])
        });
        check(w, &vec![(gives, expected)]);
    }
}

/// What a function of a `client` throws comes from another service, by whatever way
/// it runs, and no doubt about other functions of its type is left.
#[test]
fn a_function_of_a_client_refuses_nobody() {
    let (mut w, [u, _]) = world();
    let risky = w.thrower("risky", u);
    let apply = apply(&mut w);
    let ask = w.client(Ty::INT);
    let given = w.function("given", &[], Ty::INT, |d| {
        let (risky, ask) = (d.named(risky), d.named(ask));
        let (risky, given) = (d.stmt(risky), d.call(apply, vec![ask]));
        d.then(vec![risky], given)
    });
    let by_let = w.function("by_let", &[], Ty::INT, |d| {
        let ask = d.named(ask);
        let (stmt, ask) = d.let_("ask", ask);
        let ask = d.local(ask);
        let called = d.call_value(ask, vec![]);
        d.then(vec![stmt], called)
    });
    check(w, &vec![(given, "-"), (by_let, "-")]);
}

/// A `let` outside of all functions is as good as one inside, also through
/// another one. One that was refused because it needs itself is nothing.
#[test]
fn a_let_of_a_module_is_followed() {
    let (mut w, [u, _]) = world();
    let risky = w.thrower("risky", u);
    let apply = apply(&mut w);
    let thunk = w.types().function(&[], Ty::INT);
    let lambda = w.top("lambda", thunk, |d| {
        let thrown = d.throws(u);
        d.thunk(thrown)
    });
    let name = w.top("name", thunk, |d| d.named(risky));
    let second = w.top("second", thunk, |d| d.of_top(lambda));
    let listed = w.top("listed", thunk, |d| {
        let risky = d.named(risky);
        d.some_of(risky)
    });
    // `let one = other; let other = one` and `let alone = alone`.
    let [one, other, alone] = ["one", "other", "alone"].map(|name| w.define(name));
    for def in [one, other, alone] {
        let decl = LetDecl {
            written: None,
            ty: Some(thunk),
            order: None,
        };
        w.p.set_kind(def, DefKind::Let(decl));
    }
    for (def, needs) in [(one, other), (other, one), (alone, alone)] {
        let owner = BodyOwner::Def(def);
        w.body(owner, BodyKind::Let, &[], thunk, |d| d.of_top(needs));
    }
    let mut cases = Cases::new();
    for (def, expected) in [
        (lambda, "U"),
        (name, "U"),
        (second, "U"),
        (listed, "U?"),
        (one, "-"),
        (other, "-"),
        (alone, "-"),
    ] {
        let calls = w.function("calls", &[], Ty::INT, |d| {
            let f = d.of_top(def);
            d.call_value(f, vec![])
        });
        let gives = w.function("gives", &[], Ty::INT, |d| {
            let f = d.of_top(def);
            d.call(apply, vec![f])
        });
        cases.extend([(calls, expected), (gives, expected)]);
    }
    check(w, &cases);
}

/// Such a `let` can also stand for a function of the library, which runs what it is
/// given, puts it off, or reads it.
#[test]
fn a_let_of_a_module_can_be_a_function_of_the_library() {
    let (mut w, [u, _]) = world();
    let risky = w.thrower("risky", u);
    let thunk = w.types().function(&[], Ty::INT);
    let taker = w.types().function(&[thunk], Ty::INT);
    let twice = w.plain("app", "twice", &[], &[thunk], Ty::INT);
    let later = w.plain("held", "after_commit", &[], &[thunk], Ty::INT);
    let runs = w.top("runs", taker, |d| d.named_entry(twice, taker));
    let second = w.top("second", taker, |d| d.of_top(runs));
    let puts_off = w.top("puts_off", taker, |d| d.named_entry(later, taker));
    let mut cases = Cases::new();
    for (def, expected) in [(runs, "U"), (second, "U"), (puts_off, "-")] {
        let calls = w.function("calls", &[], Ty::INT, |d| {
            let (f, risky) = (d.of_top(def), d.named(risky));
            d.call_value(f, vec![risky])
        });
        cases.push((calls, expected));
    }
    let numbers = w.types().stream(Ty::INT);
    let reads = w.types().function(&[numbers], Ty::INT);
    let collect = w.plain("streams", "collect", &[], &[numbers], Ty::INT);
    let all = w.top("all", reads, |d| d.named_entry(collect, reads));
    let collects = w.function("collects", &[], Ty::INT, |d| {
        let made = d.stream(|d, _| d.call(risky, vec![]));
        let all = d.of_top(all);
        d.call_value(all, vec![made])
    });
    cases.push((collects, "U?"));
    check(w, &cases);
}

/// Where an argument is missing, the default runs. It can name the parameters
/// before it, and one that is a function runs where the callee calls it.
#[test]
fn defaults_run_with_the_call() {
    let (mut w, [u, f]) = world();
    let risky = w.thrower("risky", u);
    let harmless = w.function("harmless", &[], Ty::INT, |d| d.int());
    let thunk = w.types().function(&[], Ty::INT);
    // `fn both(g: () -> int, h: () -> int = …) -> int { h() }`, whose default says
    // what it does with `g`.
    let mut both = |name: &str, runs: bool, draw: &dyn Fn(&mut Draw<'_>) -> ExprId| {
        let def = w.define(name);
        let site = w.p.site(def, SiteKind::ParamDefault(1), w.span);
        let params = [("g", thunk), ("h", thunk)];
        w.header(def, &params, &[site], Ty::INT);
        w.body(BodyOwner::Def(def), BodyKind::Function, &[], Ty::INT, |d| {
            d.take(&params);
            let h = d.param(1);
            match runs {
                true => d.call_value(h, vec![]),
                false => and_one(d, h),
            }
        });
        w.default_after(site, thunk, &[(0, thunk)], draw);
        def
    };
    let same = both("same", true, &|d| d.param(0));
    let wraps = both("wraps", true, &|d| {
        let g = d.param(0);
        let called = d.call_value(g, vec![]);
        d.thunk(called)
    });
    let kept = both("kept", false, &|d| d.param(0));
    let own = both("own", true, &|d| {
        let g = d.param(0);
        let (g, thrown) = (d.stmt(g), d.throws(f));
        let block = d.thunk(thrown);
        d.then(vec![g], block)
    });
    let runs = both("runs", false, &|d| {
        let g = d.param(0);
        let called = d.call_value(g, vec![]);
        let (called, one) = (d.stmt(called), d.int());
        let block = d.thunk(one);
        d.then(vec![called], block)
    });
    let mut cases = Cases::new();
    for (callee, left_out, given) in [
        (same, "U", "-"),
        (wraps, "U", "-"),
        (kept, "-", "-"),
        // It is some function of the type, and `risky` is one, too.
        (own, "U? F?", "-"),
        (runs, "U", "-"),
    ] {
        let short = w.function("short", &[], Ty::INT, |d| {
            let risky = d.named(risky);
            d.call(callee, vec![risky])
        });
        let whole = w.function("whole", &[], Ty::INT, |d| {
            let (risky, harmless) = (d.named(risky), d.named(harmless));
            d.call(callee, vec![risky, harmless])
        });
        cases.extend([(short, left_out), (whole, given)]);
    }
    check(w, &cases);
}

/// `fn name(…, last: (int) -> int = …) -> int { last(1) }`, whose default can use all
/// parameters before it.
fn calls_its_last(
    w: &mut World,
    name: &str,
    before: &[Ty],
    draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
) -> DefId {
    let last = w.types().function(&[Ty::INT], Ty::INT);
    let place = u32::try_from(before.len()).expect("a small number");
    let def = w.define(name);
    let site = w.p.site(def, SiteKind::ParamDefault(place), w.span);
    let mut own: Vec<(&str, Ty)> = before.iter().map(|&ty| ("p", ty)).collect();
    own.push(("last", last));
    w.header(def, &own, &[site], Ty::INT);
    w.body(BodyOwner::Def(def), BodyKind::Function, &[], Ty::INT, |d| {
        d.take(&own);
        let (last, one) = (d.param(before.len()), d.int());
        d.call_value(last, vec![one])
    });
    let before: Vec<(u32, Ty)> = (0..).zip(before.iter().copied()).collect();
    w.default_after(site, last, &before, draw);
    def
}

/// A default can use several of the parameters before it, when it runs or in the
/// function that is its value. All of them count.
#[test]
fn a_default_uses_each_parameter_before_it() {
    for is_later in [false, true] {
        let (mut w, [u, f]) = world();
        let calm = w.function("calm", &[], Ty::INT, |d| d.int());
        let (one, other) = (w.thrower("one", u), w.thrower("other", f));
        let thunk = w.types().function(&[], Ty::INT);
        let both = |d: &mut Draw<'_>, last: ExprId| {
            let calls = [0, 1].map(|n| {
                let p = d.param(n);
                let called = d.call_value(p, vec![]);
                d.stmt(called)
            });
            d.then(calls.to_vec(), last)
        };
        let callee = calls_its_last(&mut w, "callee", &[thunk, thunk], |d| {
            if is_later {
                return d.lambda(&[("n", Ty::INT)], |d, _| {
                    let one = d.int();
                    both(d, one)
                });
            }
            let value = d.lambda(&[("n", Ty::INT)], |d, _| d.int());
            both(d, value)
        });
        let mut cases = Cases::new();
        for (first, second, expected) in [
            (one, calm, "U"),
            (calm, other, "F"),
            (one, other, "U F"),
            (calm, calm, "-"),
        ] {
            let gives = w.function("gives", &[], Ty::INT, |d| {
                let given = vec![d.named(first), d.named(second)];
                d.call(callee, given)
            });
            cases.push((gives, expected));
        }
        check(w, &cases);
    }
}

/// A default that makes a function with a parameter before its own runs that
/// parameter only where this function runs. The value of a block counts by its type, so
/// what that one hands on is not clear.
#[test]
fn a_function_that_a_default_only_makes_runs_nothing() {
    for (way, expected) in [("runs", "U"), ("makes", "-"), ("hands_on", "U?")] {
        let (mut w, [u, _]) = world();
        let risky = w.thrower("risky", u);
        let thunk = w.types().function(&[], Ty::INT);
        let callee = calls_its_last(&mut w, "callee", &[thunk], |d| {
            let before = d.param(0);
            let called = d.call_value(before, vec![]);
            let first = match way {
                "runs" => d.stmt(called),
                _ => {
                    let made = d.thunk(called);
                    let (stmt, made) = d.let_("made", made);
                    d.params.push(made);
                    stmt
                }
            };
            let value = d.lambda(&[("n", Ty::INT)], |d, _| match way {
                "hands_on" => {
                    let made = d.param(1);
                    d.call_value(made, vec![])
                }
                _ => d.int(),
            });
            d.then(vec![first], value)
        });
        let calls = w.function("calls", &[], Ty::INT, |d| {
            let risky = d.named(risky);
            d.call(callee, vec![risky])
        });
        check(w, &vec![(calls, expected)]);
    }
}

/// The value of a default is an element of a list there, and calls a parameter before
/// its own. Nobody knows what that one was given, so it is any function of its type.
#[test]
fn a_value_in_a_default_has_parameters_around_it() {
    for (refuses, expected) in [(true, "U?"), (false, "-")] {
        let (mut w, [u, _]) = world();
        let other = w.error("Other");
        let answer = w.record("Answer", &[]);
        let gives = w.types().function(&[], answer);
        let error = if refuses { u } else { other };
        let given = w.function("given", &[], answer, |d| d.throws(error));
        let callee = calls_its_last(&mut w, "callee", &[gives], |d| {
            let block = d.lambda(&[("n", Ty::INT)], |d, _| {
                let before = d.param(0);
                let called = d.call_value(before, vec![]);
                and_one(d, called)
            });
            d.some_of(block)
        });
        let calls = w.function("calls", &[], Ty::INT, |d| {
            let given = d.named(given);
            d.call(callee, vec![given])
        });
        check(w, &vec![(calls, expected)]);
    }
}

/// Each instance of a generic function answers for itself.
#[test]
fn an_instance_answers_for_itself() {
    let (mut w, [u, _]) = world();
    let risky = w.thrower("risky", u);
    let thunk = w.types().function(&[], Ty::INT);
    // Called for one type, kept for the other.
    let generic = w.generic("generic", &[thunk, Ty::INT], |d, n| match n {
        0 => {
            let x = d.param(0);
            d.call_value(x, vec![])
        }
        _ => d.param(0),
    });
    let call = |ty: Ty| Callee::Function {
        def: generic,
        type_args: vec![ty],
    };
    let with_function = w.function("with_function", &[], Ty::INT, |d| {
        let args = positional(vec![d.named(risky)], ArgParam::Param);
        d.called(Ty::INT, call(thunk), args)
    });
    let with_number = w.function("with_number", &[], Ty::INT, |d| {
        let args = positional(vec![d.int()], ArgParam::Param);
        d.called(Ty::INT, call(Ty::INT), args)
    });
    let mut cases = vec![(with_function, "U"), (with_number, "-")];
    // Its name is that of one instance, too.
    let picky = w.generic("picky", &[Ty::INT, Ty::STR], |d, n| match n {
        0 => d.throws(u),
        _ => d.int(),
    });
    for (arg, expected) in [(Ty::INT, "U"), (Ty::STR, "-")] {
        let taker = w.types().function(&[arg], Ty::INT);
        let value = |d: &mut Draw<'_>| match arg {
            Ty::INT => d.int(),
            _ => d.text(),
        };
        let picks = |d: &mut Draw<'_>| {
            let type_args = vec![arg];
            let name = NameRef::Function {
                def: picky,
                type_args,
            };
            d.expr(taker, ExprKind::Name(name))
        };
        let runs = w.function("runs", &[("f", taker)], Ty::INT, |d| {
            let (f, x) = (d.param(0), value(d));
            d.call_value(f, vec![x])
        });
        let given = w.function("given", &[], Ty::INT, |d| {
            let picky = picks(d);
            d.call(runs, vec![picky])
        });
        let by_let = w.function("by_let", &[], Ty::INT, |d| {
            let picky = picks(d);
            let (stmt, picky) = d.let_("f", picky);
            let (picky, x) = (d.local(picky), value(d));
            let called = d.call_value(picky, vec![x]);
            d.then(vec![stmt], called)
        });
        cases.extend([(given, expected), (by_let, expected)]);
    }
    check(w, &cases);
}

/// The default of a parameter can have one body for all type arguments. It runs with
/// each instance. A function in it whose type names a type parameter may be of any
/// type, so it is a doubt wherever a value is known by its type only.
#[test]
fn one_default_serves_all_instances() {
    let (mut w, [u, f]) = world();
    let any = w.lib_ty("Error", &[]);
    let left_out = |w: &mut World, name: &str, def: DefId| {
        w.function(name, &[], Ty::INT, |d| {
            let callee = Callee::Function {
                def,
                type_args: vec![Ty::INT],
            };
            let args = positional(vec![d.int()], ArgParam::Param);
            d.called_without(Ty::INT, callee, args, vec![1])
        })
    };
    // `fn runs<T>(x: T, g: () -> int = () => throw …) -> int { g() }`.
    let runs = w.generic_with_default(
        "runs",
        &[Ty::INT],
        |w, _| w.types().function(&[], Ty::INT),
        |d, _| {
            let thrown = d.throws(u);
            d.thunk(thrown)
        },
        |d| {
            let g = d.param(1);
            d.call_value(g, vec![])
        },
    );
    // `fn lists<T>(x: T, g: (T) -> int = y => throw …) -> int { [g][0](x) }`.
    let lists = w.generic_with_default(
        "lists",
        &[Ty::INT],
        |w, own| w.types().function(&[own], Ty::INT),
        |d, own| d.lambda(&[("y", own)], |d, _| d.throws(f)),
        |d| {
            let (x, g) = (d.param(0), d.param(1));
            let some = d.some_of(g);
            d.call_value(some, vec![x])
        },
    );
    let short = left_out(&mut w, "short", runs);
    let listed = left_out(&mut w, "listed", lists);
    // This is so even for a type that it can never have.
    let harmless = w.function("harmless", &[("e", any)], Ty::VOID, |d| {
        d.block(vec![], None)
    });
    let other = w.function("other", &[("e", any)], Ty::VOID, |d| {
        let harmless = d.named(harmless);
        let (some, error) = (d.some_of(harmless), d.param(0));
        d.call_value(some, vec![error])
    });
    check(w, &vec![(short, "U"), (listed, "F?"), (other, "F?")]);
}

/// A lambda in such a default yields a `[T]` and calls what it is given. Where some
/// function that yields an `[int]` is called, it can be this one.
#[test]
fn a_lambda_for_all_types_calls_what_it_is_given() {
    for (is_called, expected) in [(true, "U?"), (false, "-")] {
        let (mut w, [u, _]) = world();
        let risky = w.thrower("risky", u);
        let thunk = w.types().function(&[], Ty::INT);
        // `fn holds<T>(x: T, g: int = { let unused = f => { f(); [] }; 1 }) -> int`.
        w.generic_with_default(
            "holds",
            &[Ty::INT],
            |_, _| Ty::INT,
            |d, own| {
                let all = d.w.types().list(own);
                let block = d.lambda(&[("f", thunk)], |d, own| {
                    let none = d.expr(all, ExprKind::List(Vec::new()));
                    if !is_called {
                        return none;
                    }
                    let f = d.local(own[0]);
                    let called = d.call_value(f, vec![]);
                    let called = d.stmt(called);
                    d.then(vec![called], none)
                });
                and_one(d, block)
            },
            |d| d.int(),
        );
        let handed = w.function("handed", &[], Ty::INT, |d| {
            let block = d.lambda(&[("f", thunk)], |d, _| {
                let one = d.int();
                d.list(vec![one])
            });
            let (some, risky) = (d.some_of(block), d.named(risky));
            let called = d.call_value(some, vec![risky]);
            and_one(d, called)
        });
        check(w, &vec![(handed, expected)]);
    }
}

/// A stream runs what it was made of when somebody reads it, and who reads it does
/// not say which it is, even if it was made there.
#[test]
fn a_stream_counts_where_it_is_read() {
    let (mut w, [u, _]) = world();
    let risky = w.thrower("risky", u);
    let stream = w.types().stream(Ty::INT);
    let sink = w.lib_ty("Sink", &[Ty::INT]);
    let produce = w.function("produce", &[("out", sink)], Ty::INT, |d| d.throws(u));
    let map = w.entry("streams", "map", &[], &["T"], |w, own| {
        let (all, step) = (w.types().stream(own[0]), w.types().function(own, own[0]));
        (vec![ParamForm::Value(all), ParamForm::Value(step)], all)
    });
    let watch = w.plain("std.watch", "watch", &[u], &[], stream);
    let made = w.function("made", &[], stream, |d| d.stream(|d, _| d.throws(u)));
    let named = w.function("named", &[], stream, |d| {
        let produce = d.named(produce);
        d.stream_of(produce)
    });
    let mut cases = vec![(made, "-"), (named, "-")];
    for (name, expected) in [
        ("collected", "U?"),
        ("read", "U?"),
        ("read_by_let", "U?"),
        ("read_elsewhere", "U?"),
        ("mapped", "U?"),
        ("mapped_and_dropped", "-"),
        ("caught_too_early", "U?"),
        ("caught", "-"),
        // The library makes it by itself, and nobody wrote what it throws.
        ("of_the_library", "-"),
    ] {
        let def = w.function(name, &[], Ty::INT, |d| {
            let own = |d: &mut Draw<'_>| d.stream(|d, _| d.call(risky, vec![]));
            let mut stmts = Vec::new();
            let read = match name {
                "collected" => {
                    let all = own(d);
                    d.collect(all)
                }
                "read" => {
                    let all = own(d);
                    d.read(all)
                }
                "read_by_let" => {
                    let all = own(d);
                    let (stmt, all) = d.let_("s", all);
                    stmts.push(stmt);
                    let all = d.local(all);
                    d.read(all)
                }
                "read_elsewhere" => {
                    let all = d.call(made, vec![]);
                    d.read(all)
                }
                "mapped" | "mapped_and_dropped" => {
                    let all = d.library(watch, &[], vec![], stream);
                    let step = d.lambda(&[("n", Ty::INT)], |d, _| d.throws(u));
                    let args = vec![ArgValue::Expr(all), ArgValue::Expr(step)];
                    let all = d.library(map, &[Ty::INT], args, stream);
                    match name {
                        "mapped" => d.read(all),
                        _ => all,
                    }
                }
                "caught_too_early" => {
                    let (all, other) = (own(d), d.library(watch, &[], vec![], stream));
                    let all = d.catch(all, other);
                    d.read(all)
                }
                "caught" => {
                    let all = own(d);
                    let read = d.collect(all);
                    let read = and_one(d, read);
                    let other = d.int();
                    d.catch(read, other)
                }
                _ => {
                    let all = d.library(watch, &[], vec![], stream);
                    let read = d.read(all);
                    // Its own type has streams that refuse, and this is none.
                    stmts.push(d.stmt(read));
                    d.int()
                }
            };
            let read = and_one(d, read);
            d.then(stmts, read)
        });
        cases.push((def, expected));
    }
    check(w, &cases);
}

/// A `catch` around the call that makes a stream is over when somebody reads it, and
/// one in the producer is not.
#[test]
fn a_catch_around_a_stream_is_over_when_it_is_read() {
    for (is_inside, expected) in [(false, "U?"), (true, "-")] {
        let (mut w, [u, _]) = world();
        let risky = w.thrower("risky", u);
        let stream = w.types().stream(Ty::INT);
        let quiet = w.plain("std.watch", "quiet", &[], &[], stream);
        let reads = w.function("reads", &[], Ty::INT, |d| {
            let made = d.stream(|d, _| {
                let called = d.call(risky, vec![]);
                match is_inside {
                    true => {
                        let one = d.int();
                        d.catch(called, one)
                    }
                    false => called,
                }
            });
            let made = match is_inside {
                true => made,
                false => {
                    let other = d.library(quiet, &[], vec![], stream);
                    d.catch(made, other)
                }
            };
            let read = d.read(made);
            and_one(d, read)
        });
        check(w, &vec![(reads, expected)]);
    }
}

/// A function of the library that makes streams or reads them is a value like any
/// other. What it is given counts where somebody reads the stream.
#[test]
fn what_makes_a_stream_can_be_a_value() {
    let (mut w, [u, _]) = world();
    let text = w.types().stream(Ty::STR);
    let numbers = w.types().stream(Ty::INT);
    let step = w.types().function(&[Ty::STR], Ty::INT);
    let maps = w.types().function(&[text, step], numbers);
    let collects = w.types().function(&[text], Ty::INT);
    let produce = w.thrower("produce", u);
    let block = w.types().function(&[], Ty::INT);
    let stream = w.plain("stream", "stream", &[], &[block], text);
    let map = w.plain("streams", "map", &[], &[text, step], numbers);
    let collect = w.plain("streams", "collect", &[], &[text], Ty::INT);
    let watch = w.plain("std.watch", "watch", &[u], &[], numbers);
    let watches = w.types().function(&[], numbers);
    let all = |d: &mut Draw<'_>| {
        let produce = d.named(produce);
        d.library(stream, &[], vec![ArgValue::Expr(produce)], text)
    };
    let mapped = |d: &mut Draw<'_>, map: ExprId| {
        let all = all(d);
        let step = d.lambda(&[("t", Ty::STR)], |d, _| d.int());
        d.call_value(map, vec![all, step])
    };
    let through = w.function("through", &[("map", maps)], Ty::INT, |d| {
        let map = d.param(0);
        let mapped = mapped(d, map);
        let read = d.read(mapped);
        and_one(d, read)
    });
    let mut cases = Cases::new();
    for (name, expected) in [
        ("by_let", "U?"),
        ("by_list", "U?"),
        ("handed", "U?"),
        ("not_read", "-"),
        ("collected", "U?"),
        // The library makes it by itself.
        ("of_the_library", "-"),
    ] {
        let def = w.function(name, &[], Ty::INT, |d| {
            let named = match name {
                "collected" => d.named_entry(collect, collects),
                "of_the_library" => d.named_entry(watch, watches),
                _ => d.named_entry(map, maps),
            };
            if name == "handed" {
                return d.call(through, vec![named]);
            }
            if name == "by_list" {
                let map = d.some_of(named);
                let mapped = mapped(d, map);
                let read = d.read(mapped);
                return and_one(d, read);
            }
            let (stmt, local) = d.let_("m", named);
            let local = d.local(local);
            let last = match name {
                "collected" => {
                    let all = all(d);
                    d.call_value(local, vec![all])
                }
                "of_the_library" => {
                    let all = d.call_value(local, vec![]);
                    d.read(all)
                }
                _ => mapped(d, local),
            };
            let last = match name {
                "by_let" => d.read(last),
                _ => last,
            };
            let one = and_one(d, last);
            d.then(vec![stmt], one)
        });
        cases.push((def, expected));
    }
    check(w, &cases);
}

/// `map(texts, step)`, where nothing refuses but the step. It runs when somebody reads
/// the stream, by whatever way `map` is called and whoever reads it.
#[test]
fn what_maps_a_stream_runs_its_step() {
    for way in ["called", "by_let", "by_list", "handed", "given"] {
        let (mut w, [u, _]) = world();
        let texts = w.types().stream(Ty::STR);
        let numbers = w.types().stream(Ty::INT);
        let step = w.types().function(&[Ty::STR], Ty::INT);
        let maps = w.types().function(&[texts, step], numbers);
        let quiet = w.plain("std.watch", "quiet", &[], &[], texts);
        let map = w.plain("streams", "map", &[], &[texts, step], numbers);
        let given = |d: &mut Draw<'_>| {
            let all = d.library(quiet, &[], vec![], texts);
            vec![all, d.lambda(&[("t", Ty::STR)], |d, _| d.throws(u))]
        };
        let called = |d: &mut Draw<'_>| {
            let args = given(d).into_iter().map(ArgValue::Expr).collect();
            d.library(map, &[], args, numbers)
        };
        // Somebody who only gets the stream, and somebody who only gives it out.
        let through = w.function("through", &[("all", numbers)], Ty::INT, |d| {
            let all = d.param(0);
            let read = d.read(all);
            and_one(d, read)
        });
        let gives = w.function("gives", &[], numbers, called);
        let reads = w.function("reads", &[], Ty::INT, |d| {
            let mut stmts = Vec::new();
            let mapped = match way {
                "called" => called(d),
                "handed" => {
                    let mapped = called(d);
                    return d.call(through, vec![mapped]);
                }
                "given" => d.call(gives, vec![]),
                "by_let" => {
                    let args = given(d);
                    let map = d.named_entry(map, maps);
                    let (stmt, map) = d.let_("m", map);
                    stmts.push(stmt);
                    let map = d.local(map);
                    d.call_value(map, args)
                }
                _ => {
                    let args = given(d);
                    let map = d.named_entry(map, maps);
                    let map = d.some_of(map);
                    d.call_value(map, args)
                }
            };
            let read = d.read(mapped);
            let read = and_one(d, read);
            d.then(stmts, read)
        });
        check(w, &vec![(reads, "U?")]);
    }
}

/// What reading the stream of a `client` function throws was not written here, and
/// that another stream of the same type refuses who reads it makes no doubt. Nor does it
/// if the function may yield `null` in place of a stream.
#[test]
fn a_stream_of_a_client_refuses_nobody() {
    let (mut w, [u, _]) = world();
    let numbers = w.types().stream(Ty::INT);
    let or_null = w.types().nullable(numbers);
    let (ask, ask_or_null) = (w.client(numbers), w.client(or_null));
    let mut cases = Cases::new();
    for (name, expected) in [("asked", "-"), ("asked_or_null", "-"), ("made", "U?")] {
        let reads = w.function(name, &[], Ty::INT, |d| {
            let all = match name {
                "asked" => d.call(ask, vec![]),
                "asked_or_null" => d.call(ask_or_null, vec![]),
                _ => d.stream(|d, _| d.throws(u)),
            };
            let (stmt, all) = d.let_("all", all);
            let mut all = d.local(all);
            if name == "asked_or_null" {
                all = d.expr(numbers, ExprKind::Narrow(all));
            }
            let read = d.read(all);
            let read = and_one(d, read);
            d.then(vec![stmt], read)
        });
        cases.push((reads, expected));
    }
    check(w, &cases);
}

/// Nor do the rows of a query, whose type a stream with a producer can have too.
#[test]
fn a_stream_of_rows_refuses_nobody() {
    let (mut w, [u, _]) = world();
    let table = w.table("Shelf", &[col("n", Ty::INT)], Has::default());
    let rows = w.types().list(table.row);
    let batches = w.types().stream(rows);
    let risky = w.thrower("risky", u);
    let thunk = w.types().function(&[], Ty::INT);
    let make = w.plain("stream", "stream", &[], &[thunk], batches);
    let mut cases = Cases::new();
    for (is_query, expected) in [(true, "-"), (false, "U?")] {
        let reads = w.function("reads", &[], Ty::INT, |d| {
            let all = if is_query {
                let query = d.query(&table);
                d.batches(query)
            } else {
                let risky = d.named(risky);
                d.library(make, &[], vec![ArgValue::Expr(risky)], batches)
            };
            let read = d.read(all);
            and_one(d, read)
        });
        cases.push((reads, expected));
    }
    check(w, &cases);
}

/// A stream that is made of others reads each of them. One can also come out of a
/// block that is run by the library, or out of a function that is given what it runs.
#[test]
fn whatever_a_stream_is_made_of_is_read() {
    for way in [
        "first", "second", "neither", "yielded", "fed", "passed", "drained",
    ] {
        made_and_read(way);
    }
}

/// A program of its own, for who reads a stream has any of its type before him.
fn made_and_read(way: &str) {
    let (mut w, [u, _]) = world();
    let risky = w.thrower("risky", u);
    let stream = w.types().stream(Ty::INT);
    let thunk = w.types().function(&[], Ty::INT);
    let retry = w.runner("app", "retry");
    let merge = w.entry("streams", "merge", &[], &["T"], |w, own| {
        let all = w.types().stream(own[0]);
        (vec![ParamForm::Value(all), ParamForm::Value(all)], all)
    });
    let quiet = w.plain("std.watch", "quiet", &[], &[], stream);
    let feed = w.function("feed", &[("f", thunk)], stream, |d| {
        d.stream(|d, _| {
            let f = d.param(0);
            d.call_value(f, vec![])
        })
    });
    let drains = w.function("drains", &[("f", thunk)], Ty::INT, |d| {
        let all = d.stream(|d, _| {
            let f = d.param(0);
            d.call_value(f, vec![])
        });
        let read = d.read(all);
        and_one(d, read)
    });
    // `fn passes(f: (Sink<int>) -> int) { stream(int, f) }`.
    let sink = w.lib_ty("Sink", &[Ty::INT]);
    let fills = w.types().function(&[sink], Ty::INT);
    let passes = w.function("passes", &[("f", fills)], stream, |d| {
        let f = d.param(0);
        d.stream_of(f)
    });
    let risky_fill = w.function("risky_fill", &[("out", sink)], Ty::INT, |d| d.throws(u));
    let mut cases = Cases::new();
    for is_read in [true, false] {
        let def = w.function(way, &[], Ty::INT, |d| {
            let own = |d: &mut Draw<'_>| d.stream(|d, _| d.call(risky, vec![]));
            let other = |d: &mut Draw<'_>| d.library(quiet, &[], vec![], stream);
            let all = match way {
                "first" | "second" | "neither" => {
                    let parts = match way {
                        "first" => vec![own(d), other(d)],
                        "second" => vec![other(d), own(d)],
                        _ => vec![other(d), other(d)],
                    };
                    let parts = parts.into_iter().map(ArgValue::Expr).collect();
                    d.library(merge, &[Ty::INT], parts, stream)
                }
                "yielded" => {
                    let own = own(d);
                    let block = d.thunk(own);
                    d.run(retry, block)
                }
                "fed" => {
                    let risky = d.named(risky);
                    d.call(feed, vec![risky])
                }
                "passed" => {
                    let risky = d.named(risky_fill);
                    d.call(passes, vec![risky])
                }
                _ => {
                    let risky = d.named(risky);
                    let named = if is_read { drains } else { feed };
                    let drained = d.call(named, vec![risky]);
                    return and_one(d, drained);
                }
            };
            let last = if is_read { d.read(all) } else { all };
            and_one(d, last)
        });
        let refuses = is_read && way != "neither";
        cases.push((def, if refuses { "U?" } else { "-" }));
    }
    check(w, &cases);
}

/// A function of the library that has read a stream when it returns can be a value,
/// too. Who calls such a value reads some stream of the type that it takes.
#[test]
fn what_reads_a_stream_can_be_a_value() {
    let (mut w, [u, _]) = world();
    let risky = w.thrower("risky", u);
    let (numbers, all) = (w.types().stream(Ty::INT), w.types().list(Ty::INT));
    let reads = w.types().function(&[numbers], all);
    let collect = w.entry("streams", "collect", &[], &["T"], |w, own| {
        let given = w.types().stream(own[0]);
        (vec![ParamForm::Value(given)], w.types().list(own[0]))
    });
    let named = |d: &mut Draw<'_>, item: Ty, ty: Ty| {
        let type_args = vec![item];
        let entry = collect;
        d.expr(ty, ExprKind::Name(NameRef::Entry { entry, type_args }))
    };
    let own = |d: &mut Draw<'_>| d.stream(|d, _| d.call(risky, vec![]));
    let params = [("g", reads), ("s", numbers)];
    let drain = w.function("drain", &params, all, |d| {
        let (g, s) = (d.param(0), d.param(1));
        d.call_value(g, vec![s])
    });
    let passes = w.function("passes", &params, all, |d| {
        let args = vec![d.param(0), d.param(1)];
        d.call(drain, args)
    });
    let keeps = w.function("keeps", &params, all, |d| {
        let one = d.int();
        d.list(vec![one])
    });
    let maybe = w.types().nullable(reads);
    let or_null = [("g", maybe), ("s", numbers)];
    let drains_if = w.function("drains_if", &or_null, all, |d| {
        let (g, s) = (d.param(0), d.param(1));
        let g = d.expr(reads, ExprKind::Narrow(g));
        d.call_value(g, vec![s])
    });
    // `fn short(s: stream<int>, g: (stream<int>) -> [int] = collect) { g(s) }`.
    let short = w.define("short");
    let site = w.p.site(short, SiteKind::ParamDefault(1), w.span);
    let params = [("s", numbers), ("g", reads)];
    w.header(short, &params, &[site], all);
    w.body(BodyOwner::Def(short), BodyKind::Function, &[], all, |d| {
        d.take(&params);
        let (s, g) = (d.param(0), d.param(1));
        d.call_value(g, vec![s])
    });
    w.default(site, reads, |d| named(d, Ty::INT, reads));
    let feed = w.plain("app", "feed", &[], &[reads], Ty::INT);
    // Of this type nobody but the library has a stream.
    let texts = w.types().stream(Ty::STR);
    let lines = w.types().list(Ty::STR);
    let reads_texts = w.types().function(&[texts], lines);
    let watch = w.plain("std.watch", "texts", &[u], &[], texts);
    let mut cases = Cases::new();
    for (way, expected) in [
        ("called", "U?"),
        ("by_let", "U?"),
        ("by_list", "U?"),
        ("handed", "U?"),
        ("handed_by_let", "U?"),
        ("handed_twice", "U?"),
        ("handed_or_null", "U?"),
        ("left_out", "U?"),
        ("run_by_the_library", "U?"),
        ("caught", "-"),
        ("kept", "-"),
        ("only_named", "-"),
        ("of_another_type", "-"),
    ] {
        let def = w.function(way, &[], Ty::INT, |d| {
            let mut stmts = Vec::new();
            if way == "of_another_type" {
                let collect = named(d, Ty::STR, reads_texts);
                let some = d.some_of(collect);
                let all = d.library(watch, &[], vec![], texts);
                let read = d.call_value(some, vec![all]);
                return and_one(d, read);
            }
            let (all, mut collect) = (own(d), named(d, Ty::INT, reads));
            if ["by_let", "handed_by_let"].contains(&way) {
                let (stmt, local) = d.let_("g", collect);
                stmts.push(stmt);
                collect = d.local(local);
            }
            let read = match way {
                "called" | "by_let" => d.call_value(collect, vec![all]),
                "by_list" => {
                    let some = d.some_of(collect);
                    d.call_value(some, vec![all])
                }
                "handed" | "handed_by_let" => d.call(drain, vec![collect, all]),
                "handed_twice" => d.call(passes, vec![collect, all]),
                "handed_or_null" => {
                    let collect = d.converted(collect, Conversion::Nullable, maybe);
                    d.call(drains_if, vec![collect, all])
                }
                "kept" => d.call(keeps, vec![collect, all]),
                "left_out" => {
                    stmts.push(d.stmt(collect));
                    d.call(short, vec![all])
                }
                "run_by_the_library" => {
                    stmts.push(d.stmt(all));
                    d.library(feed, &[], vec![ArgValue::Expr(collect)], Ty::INT)
                }
                "caught" => {
                    let read = d.call(drain, vec![collect, all]);
                    let one = d.int();
                    let none = d.list(vec![one]);
                    d.catch(read, none)
                }
                _ => {
                    stmts.push(d.stmt(all));
                    collect
                }
            };
            let read = and_one(d, read);
            d.then(stmts, read)
        });
        cases.push((def, expected));
    }
    check(w, &cases);
}

/// A context answers for itself: one that only reads another has nothing of it,
/// and neither has whoever reads one. It may call functions that read it.
#[test]
fn another_context_is_not_followed() {
    let (mut w, [u, f]) = world();
    let user = w.context("user", Ty::INT, |d| d.throws(u));
    let admin = w.context("admin", Ty::INT, |d| {
        let (user, thrown) = (d.context(user), d.throws(f));
        let user = d.stmt(user);
        d.then(vec![user], thrown)
    });
    let only_reads = w.context("only_reads", Ty::INT, |d| d.context(user));
    let reads = w.function("reads", &[], Ty::INT, |d| d.context(admin));
    // A ring of a context and a function: only what is written in the function
    // counts for the function, and both for the context.
    let own = w.define("own");
    let helper = w.define("helper");
    w.header(helper, &[], &[], Ty::INT);
    w.context_at(own, Ty::INT, |d| {
        let (helper, thrown) = (d.call(helper, vec![]), d.throws(u));
        let helper = d.stmt(helper);
        d.then(vec![helper], thrown)
    });
    w.function_at(helper, &[], Ty::INT, |d| {
        let (own, thrown) = (d.context(own), d.throws(f));
        let own = d.stmt(own);
        d.then(vec![own], thrown)
    });
    let cases = vec![
        (user, "U"),
        (admin, "F"),
        (only_reads, "-"),
        (reads, "-"),
        (own, "U F"),
        (helper, "F"),
    ];
    check(w, &cases);
}

/// What the library throws for itself was not written by the program, also where
/// it is written in the same language. What it runs for the program comes out of it.
#[test]
fn the_library_is_not_followed() {
    let (mut w, [u, f]) = world();
    // The definitions of the library come first.
    let entry = w.written_entry("std.odd", "odd", &[], |d| d.throws(u));
    let calls = w.function("calls", &[], Ty::INT, |d| {
        let (odd, thrown) = (d.library(entry, &[], vec![], Ty::INT), d.throws(f));
        let odd = d.stmt(odd);
        d.then(vec![odd], thrown)
    });
    // The default of a parameter is written there, too.
    let pick = w.entry_with_default("std.odd", "pick", |d| d.throws(u));
    let leaves_out = w.function("leaves_out", &[], Ty::INT, |d| {
        let callee = Callee::Library {
            entry: pick,
            type_args: Vec::new(),
            job: None,
            choices: Vec::new(),
        };
        d.called_without(Ty::INT, callee, Vec::new(), vec![0])
    });
    // A function of the library by its name runs what it is given, too.
    let risky = w.thrower("risky", u);
    let thunk = w.types().function(&[], Ty::INT);
    let taker = w.types().function(&[thunk], Ty::INT);
    let twice = w.plain("app", "twice", &[], &[thunk], Ty::INT);
    let later = w.plain("held", "after_commit", &[], &[thunk], Ty::INT);
    let mut cases = vec![(calls, "F"), (leaves_out, "-")];
    for (name, entry, expected) in [("runs", twice, "U"), ("keeps", later, "-")] {
        let def = w.function(name, &[], Ty::INT, |d| {
            let run = d.named_entry(entry, taker);
            let (stmt, run) = d.let_("run", run);
            let (run, risky) = (d.local(run), d.named(risky));
            let called = d.call_value(run, vec![risky]);
            d.then(vec![stmt], called)
        });
        cases.push((def, expected));
    }
    let some = w.function("some", &[], Ty::INT, |d| {
        let run = d.named_entry(twice, taker);
        let (run, risky) = (d.some_of(run), d.named(risky));
        d.call_value(run, vec![risky])
    });
    cases.push((some, "U?"));
    check(w, &cases);
}

/// The library says of nobody what it gives to a function that it runs.
#[test]
fn what_the_library_gives_is_not_clear() {
    let (mut w, [u, _]) = world();
    let risky = w.thrower("risky", u);
    let apply = apply(&mut w);
    let thunk = w.types().function(&[], Ty::INT);
    let taker = w.types().function(&[thunk], Ty::INT);
    let feed = w.plain("app", "feed", &[], &[taker], Ty::INT);
    let idle = w.function("idle", &[("f", thunk)], Ty::INT, |d| d.int());
    let names = w.function("names", &[], Ty::INT, |d| {
        let risky = d.named(risky);
        and_one(d, risky)
    });
    let mut cases = vec![(names, "-")];
    for (def, expected) in [(apply, "U?"), (idle, "-")] {
        let feeds = w.function("feeds", &[], Ty::INT, |d| {
            let given = d.named(def);
            d.library(feed, &[], vec![ArgValue::Expr(given)], Ty::INT)
        });
        cases.push((feeds, expected));
    }
    // One of the library that runs what it is given lets that out here, too, and one
    // that puts it off does not.
    let twice = w.plain("app", "twice", &[], &[thunk], Ty::INT);
    let later = w.plain("held", "after_commit", &[], &[thunk], Ty::INT);
    for (name, entry, expected) in [("twice", twice, "U?"), ("later", later, "-")] {
        let feeds = w.function(name, &[], Ty::INT, |d| {
            let given = d.named_entry(entry, taker);
            d.library(feed, &[], vec![ArgValue::Expr(given)], Ty::INT)
        });
        cases.push((feeds, expected));
    }
    check(w, &cases);
}

/// It can give several functions, and any of them can be the one that refuses.
#[test]
fn the_library_gives_a_function_for_each_parameter() {
    let (mut w, [u, _]) = world();
    let risky = w.thrower("risky", u);
    let thunk = w.types().function(&[], Ty::INT);
    let own = [("a", thunk), ("b", thunk)];
    let taker = w.types().function(&[thunk, thunk], Ty::INT);
    let feed = w.plain("app", "feed", &[], &[taker], Ty::INT);
    let mut cases = Cases::new();
    for (called, expected) in [(Some(0), "U?"), (Some(1), "U?"), (None, "-")] {
        let feeds = w.function("feeds", &[], Ty::INT, |d| {
            let block = d.lambda(&own, |d, own| match called {
                Some(n) => {
                    let given = d.local(own[n]);
                    d.call_value(given, vec![])
                }
                None => d.int(),
            });
            let (named, fed) = (
                d.named(risky),
                d.library(feed, &[], vec![ArgValue::Expr(block)], Ty::INT),
            );
            let named = d.stmt(named);
            d.then(vec![named], fed)
        });
        cases.push((feeds, expected));
    }
    check(w, &cases);
}

/// A function of the library that is written in Ryo runs what it is given like any
/// other, also where nobody knows that it is this one.
#[test]
fn the_library_in_ryo_runs_what_it_is_given() {
    let (mut w, [u, _]) = world();
    let thunk = w.types().function(&[], Ty::INT);
    let taker = w.types().function(&[thunk], Ty::INT);
    let odd = w.written_entry("std.odd", "odd", &[("f", thunk)], |d| {
        let f = d.param(0);
        d.call_value(f, vec![])
    });
    let risky = w.thrower("risky", u);
    let mut cases = Cases::new();
    for (way, expected) in [("called", "U"), ("by_let", "U"), ("by_list", "U?")] {
        let def = w.function(way, &[], Ty::INT, |d| {
            let risky = d.named(risky);
            if way == "called" {
                return d.library(odd, &[], vec![ArgValue::Expr(risky)], Ty::INT);
            }
            let odd = d.named_entry(odd, taker);
            if way == "by_list" {
                let odd = d.some_of(odd);
                return d.call_value(odd, vec![risky]);
            }
            let (stmt, odd) = d.let_("odd", odd);
            let odd = d.local(odd);
            let called = d.call_value(odd, vec![risky]);
            d.then(vec![stmt], called)
        });
        cases.push((def, expected));
    }
    check(w, &cases);
}

/// `xs.sort_by(f)` changes a variable, and runs its function like any other call.
#[test]
fn a_call_that_changes_a_variable_is_followed() {
    let (mut w, [u, _]) = world();
    let key = w.function("key", &[("n", Ty::INT)], Ty::INT, |d| d.throws(u));
    let numbers = w.types().list(Ty::INT);
    let sort_by = w.entry("coll", "sort_by", &[], &["T", "K"], |w, own| {
        let all = w.types().list(own[0]);
        let key = w.types().function(&own[..1], own[1]);
        (
            vec![ParamForm::Updated(all), ParamForm::Value(key)],
            Ty::VOID,
        )
    });
    let mut cases = Cases::new();
    for (name, expected) in [("by_name", "U"), ("by_lambda", "U"), ("harmless", "-")] {
        let def = w.function(name, &[], Ty::INT, |d| {
            let one = d.int();
            let all = d.list(vec![one]);
            assert_eq!(d.ty(all), numbers);
            let (stmt, all) = d.var("all", all);
            let place = d.place(all);
            let given = match name {
                "by_name" => d.named(key),
                "by_lambda" => d.lambda(&[("n", Ty::INT)], |d, _| d.throws(u)),
                _ => d.lambda(&[("n", Ty::INT)], |d, _| d.int()),
            };
            let arg = Arg {
                param: ArgParam::Param(1),
                label: None,
                value: ArgValue::Expr(given),
            };
            let callee = Callee::Library {
                entry: sort_by,
                type_args: vec![Ty::INT, Ty::INT],
                job: None,
                choices: Vec::new(),
            };
            let call = d.a_call(callee, vec![arg], Vec::new());
            let sorts = d.expr(Ty::VOID, ExprKind::Update { place, call });
            let sorts = and_one(d, sorts);
            d.then(vec![stmt], sorts)
        });
        cases.push((def, expected));
    }
    check(w, &cases);
}

/// Each message of a connection has a turn of its own. A block that fails there
/// closes the connection (§16.5), so nothing of it comes out of `each` or `fold`:
/// not for who gives a block, nor for who gives one to a function that hands it on.
#[test]
fn a_connection_ends_with_what_its_block_throws() {
    let (mut w, [u, _]) = world();
    let risky = w.thrower("risky", u);
    let thunk = w.types().function(&[], Ty::INT);
    let taker = w.types().function(&[thunk], Ty::VOID);
    let entry = |w: &mut World, name: &str| -> EntryRef {
        w.plain("sockets", name, &[], &[thunk], Ty::VOID)
    };
    let mut cases = Cases::new();
    for name in ["each", "fold"] {
        let entry = entry(&mut w, name);
        let listens = w.function("listens", &[("f", thunk)], Ty::INT, |d| {
            let f = d.param(0);
            let given = d.hand("sockets", name, f);
            and_one(d, given)
        });
        for way in ["handed", "on_the_spot", "by_name", "by_list"] {
            let def = w.function(way, &[], Ty::INT, |d| {
                let given = match way {
                    "on_the_spot" => {
                        let thrown = d.throws(u);
                        d.thunk(thrown)
                    }
                    _ => d.named(risky),
                };
                let last = match way {
                    "handed" => d.call(listens, vec![given]),
                    "by_list" => {
                        let each = d.named_entry(entry, taker);
                        let some = d.some_of(each);
                        d.call_value(some, vec![given])
                    }
                    _ => d.hand("sockets", name, given),
                };
                and_one(d, last)
            });
            cases.push((def, "-"));
        }
    }
    check(w, &cases);
}

/// A policy with a `throw` in it makes nobody a guard who uses the table, be it a
/// function or a context: the statement refuses there, and that is the library.
/// What finds the values of a route is not a part of its body either.
#[test]
fn neither_policies_nor_parameters_are_followed() {
    let (mut w, [u, f]) = world();
    let has = Has {
        policies: &[PolicyAction::Read],
        ..Has::default()
    };
    let table = w.table("Shelf", &[col("n", Ty::INT)], has);
    w.policy(&table, 0, |d| {
        let (thrown, yes) = (d.throws(u), d.yes());
        let thrown = d.stmt(thrown);
        d.then(vec![thrown], yes)
    });
    let count = w.function("count", &[], Ty::INT, |d| d.count(&table));
    let name = w.name("n");
    let path = [Segment::Param { name, field: None }];
    let route = w.route(Verb::Get, &path, &[("n", Ty::INT)], |d| {
        let (yes, error) = (d.yes(), d.made(f, vec![]));
        let (require, one) = (d.require(yes, Otherwise::Error(error)), d.int());
        d.then(vec![require], one)
    });
    let reads = w.context("reads", Ty::INT, |d| d.count(&table));
    check(w, &vec![(count, "-"), (reads, "-"), (route, "F")]);
}

/// What the runtime does around a route is not written in its body: the function
/// that an option names, a lambda in one, and the defaults of a record that a
/// parameter reads. A guard line of a group is a body like others.
#[test]
fn the_header_of_a_route_is_not_followed() {
    let (mut w, [u, f]) = world();
    let risky = w.thrower("risky", u);
    let (note, _) = w.record_with_default("Note", |d| d.throws(u));
    let parent = Parent::Module(crate::ty::Id::new(0));
    let options = ["rate_limit", "cache"];
    let params = [("note", note)];
    let route = w.route_in(parent, Verb::Post, &[], &params, &options, |d| d.int());
    let thunk = w.types().function(&[], Ty::INT);
    let named = w.option(route, 0, thunk, |d| d.named(risky));
    let block = w.option(route, 1, thunk, |d| {
        let thrown = d.throws(u);
        d.thunk(thrown)
    });
    let (_, guard, inside) = w.group(&[], |d| {
        let (yes, error) = (d.yes(), d.made(f, vec![]));
        d.require(yes, Otherwise::Error(error))
    });
    let (_, open, _) = w.group(&[], |d| {
        let (yes, text) = (d.yes(), d.text());
        d.require(yes, Otherwise::Message(text))
    });
    let made = check(w, &vec![(route, "-"), (inside, "-")]);
    let answers = agree(&made.calls());
    // An option is a body, too. In it a function is only named, and nobody runs
    // the lambda.
    for (site, expected) in [(named, "-"), (block, "-"), (guard, "can"), (open, "-")] {
        assert_eq!(kind(answers[&made.site(site)]), expected);
    }
}

/// `catch` and `defer` work as they do in a set.
#[test]
fn a_catch_takes_what_is_written() {
    let (mut w, [u, f]) = world();
    let any = w.lib_ty("Error", &[]);
    let risky = w.function("risky", &[], Ty::INT, |d| {
        let (yes, error) = (d.yes(), d.made(f, vec![]));
        let (require, thrown) = (d.require(yes, Otherwise::Error(error)), d.throws(u));
        d.then(vec![require], thrown)
    });
    let mut cases = vec![(risky, "U F")];
    let all = w.function("all", &[], Ty::INT, |d| {
        let (risky, one) = (d.call(risky, vec![]), d.int());
        d.catch(risky, one)
    });
    let named = w.function("named", &[], Ty::INT, |d| {
        let risky = d.call(risky, vec![]);
        d.takes(risky, u)
    });
    let guarded = w.function("guarded", &[], Ty::INT, |d| {
        let (risky, yes, one) = (d.call(risky, vec![]), d.yes(), d.int());
        d.arms(risky, vec![(P::Is(u), Some(yes), one)])
    });
    let handler = w.function("handler", &[], Ty::INT, |d| {
        let (risky, thrown) = (d.call(risky, vec![]), d.throws(f));
        d.catch(risky, thrown)
    });
    let rethrows = w.function("rethrows", &[("e", any)], Ty::INT, |d| {
        let (risky, error) = (d.call(risky, vec![]), d.param(0));
        let thrown = d.throw(error);
        d.catch(risky, thrown)
    });
    let deferred = w.function("deferred", &[], Ty::INT, |d| {
        let risky = d.call(risky, vec![]);
        let risky = d.only(risky);
        let (defer, one, other) = (d.defer(risky), d.int(), d.int());
        let block = d.then(vec![defer], one);
        d.catch(block, other)
    });
    // Two bodies with a `catch` each, one around the call of the other.
    let through = w.function("through", &[], Ty::INT, |d| {
        let named = d.call(named, vec![]);
        d.takes(named, f)
    });
    let beside = w.function("beside", &[], Ty::INT, |d| {
        let (named, other) = (d.call(named, vec![]), d.throws(u));
        let named = d.takes(named, u);
        let named = d.stmt(named);
        d.then(vec![named], other)
    });
    let retry = w.runner("app", "retry");
    let of_a_lambda = w.function("of_a_lambda", &[], Ty::INT, |d| {
        let risky = d.call(risky, vec![]);
        let risky = d.only(risky);
        let (defer, one) = (d.defer(risky), d.int());
        let block = d.then(vec![defer], one);
        let block = d.thunk(block);
        let run = d.run(retry, block);
        d.takes(run, f)
    });
    // Two around one call, and the inner one goes on.
    let nested = w.function("nested", &[], Ty::INT, |d| {
        let risky = d.call(risky, vec![]);
        let inner = d.takes(risky, u);
        d.takes(inner, f)
    });
    cases.extend([
        (all, "-"),
        (named, "F"),
        (guarded, "U F"),
        (handler, "F"),
        (rethrows, "-"),
        (deferred, "U F"),
        (of_a_lambda, "U"),
        (through, "-"),
        (beside, "U F"),
        (nested, "-"),
    ]);
    check(w, &cases);
}

/// Whatever runs under a `catch`, and whoever runs it: the `catch` takes what comes out of
/// that, all of it or the one error that it names.
#[test]
fn a_catch_takes_what_is_run_in_any_way() {
    let (mut w, [u, f]) = world();
    let risky = w.thrower("risky", u);
    let apply = apply(&mut w);
    let thunk = w.types().function(&[], Ty::INT);
    // `fn more(g: () -> int, n: int = 1) -> int { g() }`.
    let site_of = |w: &mut World, def: DefId| w.p.site(def, SiteKind::ParamDefault(1), w.span);
    let more = w.define("more");
    let site = site_of(&mut w, more);
    let own = [("g", thunk), ("n", Ty::INT)];
    w.header(more, &own, &[site], Ty::INT);
    w.body(
        BodyOwner::Def(more),
        BodyKind::Function,
        &[],
        Ty::INT,
        |d| {
            d.take(&own);
            let g = d.param(0);
            d.call_value(g, vec![])
        },
    );
    w.default(site, Ty::INT, |d| d.int());
    // `fn uses(g: () -> int, n: int = g()) -> int { n }`.
    let uses = w.define("uses");
    let site = site_of(&mut w, uses);
    w.header(uses, &own, &[site], Ty::INT);
    w.body(
        BodyOwner::Def(uses),
        BodyKind::Function,
        &[],
        Ty::INT,
        |d| {
            d.take(&own);
            d.param(1)
        },
    );
    w.default_after(site, Ty::INT, &[(0, thunk)], |d| {
        let g = d.param(0);
        d.call_value(g, vec![])
    });
    // `fn last(g: () -> int = () => throw …) -> int { g() }`.
    let last = w.define("last");
    let site = w.p.site(last, SiteKind::ParamDefault(0), w.span);
    let own = [("g", thunk)];
    w.header(last, &own, &[site], Ty::INT);
    w.body(
        BodyOwner::Def(last),
        BodyKind::Function,
        &[],
        Ty::INT,
        |d| {
            d.take(&own);
            let g = d.param(0);
            d.call_value(g, vec![])
        },
    );
    w.default(site, thunk, |d| {
        let thrown = d.throws(u);
        d.thunk(thrown)
    });
    let throws = w.with_default("throws", |d| d.throws(u));
    let badge = w.with_default("Badge", |d| d.throws(u));
    let retry = w.runner("app", "retry");
    let takes_thunk = w.types().function(&[thunk], Ty::INT);
    let feed = w.plain("app", "feed", &[], &[takes_thunk], Ty::INT);
    let table = w.table("Shelf", &[col("n", Ty::INT)], Has::default());
    let row = table.row;
    let (decoded, _) = w.record_with_default("Decoded", |d| d.throws(u));
    let decode = w.entry("json", "decode", &[], &["T"], |_, own| {
        (vec![ParamForm::Type(0)], own[0])
    });
    let all_of = |w: &mut World, own: &[Ty]| {
        let given = w.types().stream(own[0]);
        (vec![ParamForm::Value(given)], w.types().list(own[0]))
    };
    let collect = w.entry("streams", "collect", &[], &["T"], all_of);
    let (numbers, list) = (w.types().stream(Ty::INT), w.types().list(Ty::INT));
    let collects = w.types().function(&[numbers], list);
    let ways = [
        ("called", "U"),
        ("in_a_lambda", "U"),
        ("given", "U"),
        ("given_with_a_default", "U"),
        ("lambda_with_a_default", "U"),
        ("default", "U"),
        ("used_by_a_default", "U"),
        ("value_of_a_default", "U"),
        ("some", "U?"),
        ("given_to_some", "U?"),
        ("library", "U"),
        ("given_by_the_library", "U?"),
        ("operation", "U"),
        ("parallel", "U"),
        ("decoder", "U"),
        ("markup", "U?"),
        ("read", "U?"),
        ("collected", "U?"),
        ("collected_by_some", "U?"),
    ];
    let mut cases = Cases::new();
    for (way, expected) in ways {
        for (takes, expected) in [
            ("nothing", expected),
            ("all", "-"),
            ("one", "-"),
            ("other", expected),
        ] {
            let def = w.function(&format!("{way}_{takes}"), &[], Ty::INT, |d| {
                let named = |d: &mut Draw<'_>| d.named(risky);
                let thrown = |d: &mut Draw<'_>| {
                    let thrown = d.throws(u);
                    d.thunk(thrown)
                };
                let run = match way {
                    "called" => d.call(risky, vec![]),
                    "in_a_lambda" => {
                        let block = thrown(d);
                        d.call_value(block, vec![])
                    }
                    "given" => {
                        let given = named(d);
                        d.call(apply, vec![given])
                    }
                    "given_with_a_default" => {
                        let given = named(d);
                        d.call(more, vec![given])
                    }
                    "lambda_with_a_default" => {
                        let given = thrown(d);
                        d.call(more, vec![given])
                    }
                    "default" => d.call(throws, vec![]),
                    "value_of_a_default" => d.call(last, vec![]),
                    "used_by_a_default" => {
                        let given = named(d);
                        d.call(uses, vec![given])
                    }
                    "some" => {
                        let given = named(d);
                        let some = d.some_of(given);
                        d.call_value(some, vec![])
                    }
                    "given_to_some" => {
                        let (apply, given) = (d.named(apply), named(d));
                        let some = d.some_of(apply);
                        d.call_value(some, vec![given])
                    }
                    "library" => {
                        let given = named(d);
                        d.run(retry, given)
                    }
                    "given_by_the_library" => {
                        let given = ArgValue::Expr(d.named(apply));
                        d.library(feed, &[], vec![given], Ty::INT)
                    }
                    "operation" => {
                        let test = d.lambda(&[("row", row)], |d, _| {
                            let (thrown, yes) = (d.throws(u), d.yes());
                            let thrown = d.stmt(thrown);
                            d.then(vec![thrown], yes)
                        });
                        d.where_(&table, test)
                    }
                    "parallel" => {
                        let risky = d.call(risky, vec![]);
                        let (parallel, one) = (d.parallel(vec![risky]), d.int());
                        d.then(vec![parallel], one)
                    }
                    "decoder" => {
                        let span = d.w.span;
                        let ty = TypeRef { ty: decoded, span };
                        d.library(decode, &[decoded], vec![ArgValue::Type(ty)], decoded)
                    }
                    "markup" => {
                        let (name, of) = (d.w.name("of"), d.named(badge));
                        let of = Arg {
                            param: ArgParam::Label(name.symbol),
                            label: Some(name),
                            value: ArgValue::Expr(of),
                        };
                        d.operation(Subject::Markup, "Deferred", vec![of], Ty::HTML)
                    }
                    _ => {
                        let all = d.stream(|d, _| d.throws(u));
                        match way {
                            "read" => d.read(all),
                            "collected" => d.collect(all),
                            _ => {
                                let (entry, type_args) = (collect, vec![Ty::INT]);
                                let kind = NameRef::Entry { entry, type_args };
                                let named = d.expr(collects, ExprKind::Name(kind));
                                let some = d.some_of(named);
                                d.call_value(some, vec![all])
                            }
                        }
                    }
                };
                let run = and_one(d, run);
                match takes {
                    "nothing" => run,
                    "all" => {
                        let one = d.int();
                        d.catch(run, one)
                    }
                    "one" => d.takes(run, u),
                    _ => d.takes(run, f),
                }
            });
            cases.push((def, expected));
        }
    }
    check(w, &cases);
}

/// The callee's `catch` counts for each error alone, and where it stands.
#[test]
fn a_callee_takes_one_error_of_its_parameter() {
    let (mut w, [u, f]) = world();
    let thunk = w.types().function(&[], Ty::INT);
    let risky = w.function("risky", &[], Ty::INT, |d| {
        let (yes, error) = (d.yes(), d.made(f, vec![]));
        let (require, thrown) = (d.require(yes, Otherwise::Error(error)), d.throws(u));
        d.then(vec![require], thrown)
    });
    let mut cases = Cases::new();
    for (name, expected) in [
        ("takes_one", "F"),
        ("takes_all", "-"),
        ("beside_it", "U F"),
        ("in_a_defer", "U F"),
        ("in_the_handler", "U F"),
        ("in_a_lambda_that_runs", "F"),
    ] {
        let callee = w.function(name, &[("g", thunk)], Ty::INT, |d| {
            let g = d.param(0);
            let called = d.call_value(g, vec![]);
            match name {
                "takes_one" => d.takes(called, u),
                "takes_all" => {
                    let one = d.int();
                    d.catch(called, one)
                }
                "beside_it" => {
                    let (one, other) = (d.int(), d.int());
                    let caught = d.catch(one, other);
                    let caught = d.stmt(caught);
                    d.then(vec![caught], called)
                }
                "in_a_defer" => {
                    let called = d.only(called);
                    let (defer, one, other) = (d.defer(called), d.int(), d.int());
                    let block = d.then(vec![defer], one);
                    d.catch(block, other)
                }
                "in_the_handler" => {
                    let one = d.int();
                    d.catch(one, called)
                }
                _ => {
                    let block = d.thunk(called);
                    let run = d.sudo_of(block);
                    d.takes(run, u)
                }
            }
        });
        let calls = w.function("calls", &[], Ty::INT, |d| {
            let risky = d.named(risky);
            d.call(callee, vec![risky])
        });
        cases.push((calls, expected));
    }
    check(w, &cases);
}

/// Functions that give their parameter to each other let it out if one of them
/// calls it, and not if none does.
#[test]
fn a_ring_that_hands_a_function_on() {
    let (mut w, [u, _]) = world();
    let risky = w.thrower("risky", u);
    let thunk = w.types().function(&[], Ty::INT);
    let mut cases = Cases::new();
    for (calls, expected) in [(true, "U"), (false, "-")] {
        let ring = ["one", "two", "three"].map(|name| {
            let def = w.define(name);
            w.header(def, &[("g", thunk)], &[], Ty::INT);
            def
        });
        for (n, &def) in ring.iter().enumerate() {
            w.function_at(def, &[("g", thunk)], Ty::INT, |d| {
                let g = d.param(0);
                let next = d.call(ring[(n + 1) % 3], vec![g]);
                if calls && n == 2 {
                    let next = d.stmt(next);
                    let g = d.param(0);
                    let called = d.call_value(g, vec![]);
                    return d.then(vec![next], called);
                }
                next
            });
        }
        let starts = w.function("starts", &[], Ty::INT, |d| {
            let risky = d.named(risky);
            d.call(ring[0], vec![risky])
        });
        cases.push((starts, expected));
    }
    check(w, &cases);
}

/// A listed lambda is given its own parameter, and runs one more that calls it. Another
/// parameter that this one calls belongs to the function around both, and is in doubt.
/// Which of the two is found first makes no difference, nor how far away it is that a
/// function of its type refuses.
#[test]
fn the_parameter_from_furthest_out_decides() {
    for (own, outer) in [(0, 0), (0, 3), (3, 0), (3, 3)] {
        for calls in ["own", "outer", "own, outer", "outer, own"] {
            let (mut w, [u, _]) = world();
            let mut refuses = |name: &str, holds: Ty, by: usize| {
                let mut last = w.thrower("last", u);
                for _ in 0..by {
                    last = w.function("between", &[], Ty::INT, |d| d.call(last, vec![]));
                }
                w.function(name, &[("x", holds)], Ty::INT, |d| d.call(last, vec![]))
            };
            let risky_own = refuses("risky_own", Ty::INT, own);
            let risky_outer = refuses("risky_outer", Ty::STR, outer);
            let harmless = w.function("harmless", &[("n", Ty::INT)], Ty::INT, |d| d.int());
            let of_number = w.types().function(&[Ty::INT], Ty::INT);
            let of_text = w.types().function(&[Ty::STR], Ty::INT);
            let lists = w.function("lists", &[("g", of_text)], Ty::INT, |d| {
                let block = d.lambda(&[("f", of_number)], |d, own| {
                    let mut stmts = Vec::new();
                    for call in calls.split(", ") {
                        let (f, x) = match call {
                            "own" => (d.local(own[0]), d.int()),
                            _ => (d.param(0), d.text()),
                        };
                        let called = d.call_value(f, vec![x]);
                        stmts.push(d.stmt(called));
                    }
                    let one = d.int();
                    let inner = d.then(stmts, one);
                    let inner = d.thunk(inner);
                    let (stmt, inner) = d.let_("inner", inner);
                    let inner = d.local(inner);
                    let called = d.call_value(inner, vec![]);
                    d.then(vec![stmt], called)
                });
                let (some, harmless) = (d.some_of(block), d.named(harmless));
                d.call_value(some, vec![harmless])
            });
            let gives = w.function("gives", &[], Ty::INT, |d| {
                let named = d.named(risky_own);
                let (named, risky) = (d.stmt(named), d.named(risky_outer));
                let called = d.call(lists, vec![risky]);
                d.then(vec![named], called)
            });
            let expected = if calls == "own" { "-" } else { "U?" };
            check(w, &vec![(gives, expected)]);
        }
    }
}

/// `let run = (f) => [n => f()][0](1)`, called with a function that does nothing. Who
/// calls some value does not know what is around it, so `f` can be any function there.
/// It is nothing if it is only given to somebody who never calls it.
#[test]
fn a_value_inside_a_lambda_uses_its_parameter() {
    for (is_called, expected) in [(true, "U?"), (false, "-")] {
        let (mut w, [u, _]) = world();
        let risky = w.thrower("risky", u);
        let thunk = w.types().function(&[], Ty::INT);
        let keeps = w.function("keeps", &[("f", thunk)], Ty::INT, |d| d.int());
        let runs = w.function("runs", &[], Ty::INT, |d| {
            let run = d.lambda(&[("f", thunk)], |d, own| {
                let block = d.lambda(&[("n", Ty::INT)], |d, _| {
                    let f = d.local(own[0]);
                    match is_called {
                        true => d.call_value(f, vec![]),
                        false => d.call(keeps, vec![f]),
                    }
                });
                let (some, one) = (d.some_of(block), d.int());
                d.call_value(some, vec![one])
            });
            let (stmt, run) = d.let_("run", run);
            let named = d.named(risky);
            let named = d.stmt(named);
            let (run, one) = (d.local(run), d.int());
            let harmless = d.thunk(one);
            let called = d.call_value(run, vec![harmless]);
            d.then(vec![stmt, named], called)
        });
        check(w, &vec![(runs, expected)]);
    }
}

/// `fn gate(p) { p() catch { Forbidden }; one(p) catch { Unauthorized } }` lets out one
/// error at once and the other one through some functions. So does the way out of the
/// lambda in which it is called. The body that asks calls these functions on its own as
/// well, so that they are known at different times. No error is lost, whatever is known
/// first.
#[test]
fn it_does_not_matter_what_is_known_first() {
    let orders = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    for order in orders {
        for swapped in [false, true] {
            let (mut w, errors) = world();
            let [soon, late] = if swapped { [1, 0] } else { [0, 1] }.map(|n: usize| errors[n]);
            let thunk = w.types().function(&[], Ty::INT);
            let own = [("p", thunk)];
            let [one, two] = ["one", "two"].map(|name| {
                let calls = calls_its_own(&mut w);
                w.function(name, &own, Ty::INT, |d| {
                    let p = d.param(0);
                    d.call(calls, vec![p])
                })
            });
            let gate = w.function("gate", &own, Ty::INT, |d| {
                let p = d.param(0);
                let first = d.call_value(p, vec![]);
                let first = d.takes(first, late);
                let p = d.param(0);
                let second = d.call(one, vec![p]);
                let (first, second) = (d.stmt(first), d.takes(second, soon));
                d.then(vec![first], second)
            });
            let outer = w.function("outer", &own, Ty::INT, |d| {
                let p = d.param(0);
                let called = d.call(gate, vec![p]);
                let block = d.thunk(called);
                let (stmt, block) = d.let_("block", block);
                let given = d.local(block);
                let first = d.call(one, vec![given]);
                let first = d.takes(first, late);
                let given = d.local(block);
                let second = d.call(two, vec![given]);
                let (first, second) = (d.stmt(first), d.takes(second, soon));
                d.then(vec![stmt, first], second)
            });
            let quiet = w.function("quiet", &[], Ty::INT, |d| d.int());
            let mut cases = Cases::new();
            for (error, expected) in errors.into_iter().zip(["U", "F"]) {
                let risky = w.thrower("risky", error);
                let gives = w.function("gives", &[], Ty::INT, |d| {
                    let calls = order.map(|n| {
                        let (callee, given) = [(outer, risky), (one, quiet), (two, quiet)][n];
                        let given = d.named(given);
                        let called = d.call(callee, vec![given]);
                        d.stmt(called)
                    });
                    let one = d.int();
                    d.then(calls.to_vec(), one)
                });
                cases.push((gives, expected));
            }
            check(w, &cases);
        }
    }
}

/// Among several places the nearest is named, and among those as near the first.
/// A doubt behind a function is named where it is.
#[test]
fn the_nearest_place_is_named() {
    let (mut w, [u, _]) = world();
    let risky = w.thrower("risky", u);
    let mut places: Vec<ExprId> = Vec::new();
    let mut doubt = |d: &mut Draw<'_>| {
        let risky = d.named(risky);
        let some = d.some_of(risky);
        let called = d.call_value(some, vec![]);
        places.push(called);
        called
    };
    let far = w.function("far", &[], Ty::INT, &mut doubt);
    let calls_far = w.function("calls_far", &[], Ty::INT, |d| d.call(far, vec![]));
    let two = w.function("two", &[], Ty::INT, |d| {
        let far = d.call(calls_far, vec![]);
        let (far, one, other) = (d.stmt(far), doubt(d), doubt(d));
        let one = d.stmt(one);
        d.then(vec![far, one], other)
    });
    let made = check(w, &vec![(far, "U?"), (calls_far, "U?"), (two, "U?")]);
    let [far_place, first, _] = places[..] else {
        panic!("there are three");
    };
    let far = made.body(far);
    assert_eq!(place(&made, calls_far), (far, Node::Expr(far_place)));
    assert_eq!(place(&made, two), (made.body(two), Node::Expr(first)));
}

/// A default can use a parameter before its own in a way that is not clear, however few
/// it uses. Then the place is what is not clear there, as in any other body.
#[test]
fn a_place_in_a_default_can_use_a_parameter() {
    for way in ["given_to_a_parameter", "out_of_a_list", "read"] {
        let (mut w, [u, _]) = world();
        let risky = w.thrower("risky", u);
        let thunk = w.types().function(&[], Ty::INT);
        let taker = w.types().function(&[thunk], Ty::INT);
        let runs = apply(&mut w);
        // `fn callee(k: (() -> int) -> int, f: () -> int, n: int = …) -> int { n }`.
        let callee = w.define("callee");
        let site = w.p.site(callee, SiteKind::ParamDefault(2), w.span);
        let own = [("k", taker), ("f", thunk), ("n", Ty::INT)];
        w.header(callee, &own, &[site], Ty::INT);
        let owner = BodyOwner::Def(callee);
        w.body(owner, BodyKind::Function, &[], Ty::INT, |d| {
            d.take(&own);
            d.param(2)
        });
        let mut unclear = None;
        w.default_after(site, Ty::INT, &[(0, taker), (1, thunk)], |d| {
            let run = match way {
                "given_to_a_parameter" => {
                    let (k, f) = (d.param(0), d.param(1));
                    d.call_value(k, vec![f])
                }
                "out_of_a_list" => {
                    let f = d.param(1);
                    let some = d.some_of(f);
                    d.call_value(some, vec![])
                }
                _ => {
                    let all = d.stream(|d, _| {
                        let f = d.param(1);
                        d.call_value(f, vec![])
                    });
                    d.read(all)
                }
            };
            unclear = Some(Node::Expr(run));
            and_one(d, run)
        });
        let calls = w.function("calls", &[], Ty::INT, |d| {
            let given = vec![d.named(runs), d.named(risky)];
            d.call(callee, given)
        });
        let made = check(w, &vec![(calls, "U?")]);
        let expected = (made.site(site), unclear.expect("the default was written"));
        assert_eq!(place(&made, calls), expected, "{way}");
    }
}

/// What a parameter throws has to leave the lambdas around its call. If two of them are
/// given to somebody unknown, the place where the outer one is given is nearer. It is
/// nearer, too, than a place in the lambda where the parameter itself is given away.
#[test]
fn the_outermost_of_the_lambdas_is_nearest() {
    for is_called in [true, false] {
        let (mut w, [u, _]) = world();
        let risky = w.thrower("risky", u);
        let calls = calls_its_own(&mut w);
        let mut places = Vec::new();
        let outer = outer(&mut w, |d| {
            let p = d.param(0);
            let mut given = p;
            if is_called {
                let called = d.call_value(p, vec![]);
                given = d.thunk(called);
            }
            for n in 0..2 {
                let calls = d.named(calls);
                let some = d.some_of(calls);
                let called = d.call_value(some, vec![given]);
                places.push(called);
                if n == 0 {
                    given = d.thunk(called);
                }
            }
            places[1]
        });
        let gives = w.function("gives", &[], Ty::INT, |d| {
            let risky = d.named(risky);
            d.call(outer, vec![risky])
        });
        let made = check(w, &vec![(gives, "U?")]);
        let expected = (made.body(outer), Node::Expr(places[1]));
        assert_eq!(place(&made, gives), expected);
    }
}

/// A lambda that something leaves for sure makes a doubt inside it one step further
/// away. Here that is as far as another one, which comes first.
#[test]
fn a_lambda_to_leave_is_a_step() {
    let (mut w, [u, _]) = world();
    let risky = w.thrower("risky", u);
    let calls = calls_its_own(&mut w);
    let mut first = None;
    let second = w.function("second", &[], Ty::INT, |d| {
        let risky = d.named(risky);
        let some = d.some_of(risky);
        let called = d.call_value(some, vec![]);
        first = Some(called);
        called
    });
    let calls_second = w.function("calls_second", &[], Ty::INT, |d| d.call(second, vec![]));
    let outer = outer(&mut w, |d| {
        let p = d.param(0);
        let called = d.call_value(p, vec![]);
        let (block, calls) = (d.thunk(called), d.named(calls));
        let some = d.some_of(calls);
        let called = d.call_value(some, vec![block]);
        let block = d.thunk(called);
        let (stmt, block) = d.let_("block", block);
        let block = d.local(block);
        let called = d.call_value(block, vec![]);
        d.then(vec![stmt], called)
    });
    let both = w.function("both", &[], Ty::INT, |d| {
        let risky = d.named(risky);
        let one = d.call(outer, vec![risky]);
        let (one, other) = (d.stmt(one), d.call(calls_second, vec![]));
        d.then(vec![one], other)
    });
    let made = check(w, &vec![(both, "U?")]);
    let first = first.expect("it was drawn");
    assert_eq!(place(&made, both), (made.body(second), Node::Expr(first)));
}

/// Lambdas inside of one that somebody unknown is given make it no further away: how far
/// they are in there is nothing to the place where that one is given. The rules count
/// them, so they are not asked here.
#[test]
fn lambdas_inside_of_one_that_is_given_away_are_no_steps() {
    let (mut w, [u, _]) = world();
    let risky = w.thrower("risky", u);
    let calls = calls_its_own(&mut w);
    let mut first = None;
    let outer = outer(&mut w, |d| {
        let p = d.param(0);
        let called = d.call_value(p, vec![]);
        let inner = d.thunk(called);
        let (stmt, inner) = d.let_("inner", inner);
        let inner = d.local(inner);
        let called = d.call_value(inner, vec![]);
        let block = d.then(vec![stmt], called);
        let block = d.thunk(block);
        let given = [block, d.param(0)].map(|given| {
            let calls = d.named(calls);
            let some = d.some_of(calls);
            d.call_value(some, vec![given])
        });
        first = Some(given[0]);
        let stmt = d.stmt(given[0]);
        d.then(vec![stmt], given[1])
    });
    let gives = w.function("gives", &[], Ty::INT, |d| {
        let risky = d.named(risky);
        d.call(outer, vec![risky])
    });
    let made = w.finish();
    let calls = made.calls();
    let answer = Refusals::new(&calls).of(made.body(gives));
    let expected = Refusal::Unclear {
        body: made.body(outer),
        node: Node::Expr(first.expect("it was drawn")),
    };
    assert_eq!(answer, expected);
}

/// `fn calls(f: () -> int) -> int { f() }`.
fn calls_its_own(w: &mut World) -> DefId {
    let thunk = w.types().function(&[], Ty::INT);
    w.function("calls", &[("f", thunk)], Ty::INT, |d| {
        let f = d.param(0);
        d.call_value(f, vec![])
    })
}

/// `fn outer(p: () -> int) -> int`.
fn outer(w: &mut World, draw: impl FnOnce(&mut Draw<'_>) -> ExprId) -> DefId {
    let thunk = w.types().function(&[], Ty::INT);
    w.function("outer", &[("p", thunk)], Ty::INT, draw)
}

/// If one error is not clear at one place and the other one at another, the nearer of
/// both is named, whichever error it is.
#[test]
fn the_nearest_place_of_both_errors_is_named() {
    for near in [0, 1] {
        let (mut w, errors) = world();
        let mut places: Vec<ExprId> = Vec::new();
        let mut doubt = |w: &mut World, name: &str, error: usize, first: Option<DefId>| {
            // Each has a type of its own, so that it is a doubt for one error only.
            let holds = [Ty::INT, Ty::BOOL][error];
            let thrown = errors[error];
            let risky = w.function("risky", &[("x", holds)], Ty::INT, |d| d.throws(thrown));
            w.function(name, &[], Ty::INT, |d| {
                let stmts = first.map(|first| {
                    let first = d.call(first, vec![]);
                    d.stmt(first)
                });
                let risky = d.named(risky);
                let some = d.some_of(risky);
                let x = match error {
                    0 => d.int(),
                    _ => d.yes(),
                };
                let called = d.call_value(some, vec![x]);
                places.push(called);
                d.then(stmts.into_iter().collect(), called)
            })
        };
        let far = doubt(&mut w, "far", 1 - near, None);
        let both = doubt(&mut w, "both", near, Some(far));
        let made = check(w, &vec![(both, "U? F?")]);
        assert_eq!(place(&made, both), (made.body(both), Node::Expr(places[1])));
    }
}

/// What was refused counts for nothing: a call of it, what it was given, and what
/// a `let` has for it. What is beside it counts.
#[test]
fn what_was_refused_counts_for_nothing() {
    let (mut w, [u, f]) = world();
    let risky = w.thrower("risky", u);
    let apply = apply(&mut w);
    let mut cases = Cases::new();
    for (name, expected) in [
        ("around", "-"),
        ("beside", "F"),
        ("called", "-"),
        ("by_let", "-"),
        ("given", "-"),
    ] {
        let def = w.function(name, &[], Ty::INT, |d| {
            let thunk = d.named(risky);
            match name {
                "around" => {
                    let wrong = d.wrong(vec![thunk]);
                    and_one(d, wrong)
                }
                "beside" => {
                    let wrong = d.wrong(vec![thunk]);
                    let (wrong, thrown) = (d.stmt(wrong), d.throws(f));
                    d.then(vec![wrong], thrown)
                }
                "called" => {
                    let wrong = d.wrong(vec![thunk]);
                    let called = d.called(Ty::ERROR, Callee::Value(wrong), vec![]);
                    and_one(d, called)
                }
                "by_let" => {
                    let wrong = d.wrong(vec![thunk]);
                    let (stmt, local) = d.let_("f", wrong);
                    let local = d.local(local);
                    let called = d.called(Ty::ERROR, Callee::Value(local), vec![]);
                    let (called, one) = (d.stmt(called), d.int());
                    d.then(vec![stmt, called], one)
                }
                _ => {
                    let wrong = d.wrong(vec![thunk]);
                    d.call(apply, vec![wrong])
                }
            }
        });
        cases.push((def, expected));
    }
    check(w, &cases);
}

/// Whether what a tag leaves out runs with the page or with the component, which is
/// put off, is not clear (§14.7). What the component itself does is later.
#[test]
fn a_default_of_a_part_that_is_put_off_is_not_clear() {
    let (mut w, [u, _]) = world();
    let badge = w.with_default("Badge", |d| d.throws(u));
    let refuses = w.function("Refuses", &[("n", Ty::INT)], Ty::INT, |d| d.throws(u));
    let page = |d: &mut Draw<'_>, of: DefId, given: Option<ExprId>| {
        let of = d.named(of);
        let mut args = Vec::new();
        for (name, value) in [("of", Some(of)), ("n", given)] {
            let name = d.w.name(name);
            args.extend(value.map(|value| Arg {
                param: ArgParam::Label(name.symbol),
                label: Some(name),
                value: ArgValue::Expr(value),
            }));
        }
        d.operation(Subject::Markup, "Deferred", args, Ty::HTML)
    };
    let left_out = w.function("left_out", &[], Ty::HTML, |d| page(d, badge, None));
    let given = w.function("given", &[], Ty::HTML, |d| {
        let one = d.int();
        page(d, badge, Some(one))
    });
    let later = w.function("later", &[], Ty::HTML, |d| {
        let one = d.int();
        page(d, refuses, Some(one))
    });
    check(w, &vec![(left_out, "U?"), (given, "-"), (later, "-")]);
}
