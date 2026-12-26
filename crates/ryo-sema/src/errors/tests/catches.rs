//! What a `catch` takes, and what gets past it: by its arms, from its handler,
//! by a `defer`, and out of a stream that somebody reads when it is over.

use super::world::{Draw, Made, P, World};
use crate::errors::can_contain;
use crate::hir::{
    ArgParam, ArgValue, Arm, Callee, ExprId, ExprKind, NameRef, Otherwise, PatKind, ResultRow,
};
use crate::ty::{DefId, EntryRef, ParamForm, Ty};

type Arms = Vec<(P, Option<ExprId>, ExprId)>;

/// A program with a function that throws `A`, `B`, `D` and errors of which nobody
/// knows the type.
struct Mixed {
    w: World,
    a: DefId,
    b: DefId,
    c: DefId,
    d: DefId,
    mixed: DefId,
    /// Functions with what is expected of them.
    all: Vec<(DefId, &'static str)>,
}

/// All that comes out of `mixed`.
const ALL: &str = "A B D any";

impl Mixed {
    fn new() -> Mixed {
        let mut w = World::new();
        let [a, b, c] = w.errors(["A", "B", "C"]);
        let n = w.field("n", Ty::INT);
        let d = w.error_with("D", &[n]);
        let run_all = w.plain("std.jobs", "run_all", &[], &[], Ty::INT);
        let mixed = w.function("mixed", &[], Ty::INT, |w| {
            let one = w.int();
            let errors = [w.made(a, vec![]), w.made(b, vec![]), w.made(d, vec![one])];
            let stmts = errors.map(|error| {
                let yes = w.yes();
                w.require(yes, Otherwise::Error(error))
            });
            let all = w.library(run_all, &[], vec![], Ty::INT);
            w.then(stmts.into(), all)
        });
        let all = vec![(mixed, ALL)];
        Mixed {
            w,
            a,
            b,
            c,
            d,
            mixed,
            all,
        }
    }

    /// A function `() -> int`.
    fn case(
        &mut self,
        name: &str,
        expected: &'static str,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) {
        let def = self.w.function(name, &[], Ty::INT, draw);
        self.all.push((def, expected));
    }

    /// `mixed() catch { … }`.
    fn arms(
        &mut self,
        name: &str,
        expected: &'static str,
        arms: impl FnOnce(&mut Draw<'_>) -> Arms,
    ) {
        let mixed = self.mixed;
        self.case(name, expected, |d| {
            let (operand, arms) = (d.call(mixed, vec![]), arms(d));
            d.arms(operand, arms)
        });
    }

    fn check(self) -> Made {
        let made = self.w.finish();
        made.have(&self.all);
        made
    }
}

// ── What an arm takes ──────────────────────────────────────────────────────

#[test]
fn an_arm_for_all_takes_all() {
    let mut m = Mixed::new();
    let mixed = m.mixed;
    m.case("handler", "-", |d| {
        let (mixed, one) = (d.call(mixed, vec![]), d.int());
        d.catch(mixed, one)
    });
    m.arms("wildcard", "-", |d| vec![(P::Any, None, d.int())]);
    m.arms("name", "-", |d| vec![(P::Name, None, d.int())]);
    m.arms("wildcard_if", ALL, |d| {
        vec![(P::Any, Some(d.yes()), d.int())]
    });
    m.arms("name_if", ALL, |d| vec![(P::Name, Some(d.yes()), d.int())]);
    m.check();
}

/// An arm takes the error that it names if it takes each of them. What may be any
/// error stays, and stands for that one too (§9.8(6)).
#[test]
fn an_arm_for_an_error_takes_that_error() {
    let mut m = Mixed::new();
    let (a, b, d) = (m.a, m.b, m.d);
    let of = move |pat| P::With(d, vec![("n", pat)]);
    m.arms("named", "B D any", |d| vec![(P::Is(a), None, d.int())]);
    let named = m.all.last().expect("there is one").0;
    m.arms("named_if", ALL, |d| {
        vec![(P::Is(a), Some(d.yes()), d.int())]
    });
    m.arms("wildcard_in", "A B any", |d| {
        vec![(of(P::Any), None, d.int())]
    });
    m.arms("name_in", "A B any", |d| vec![(of(P::Name), None, d.int())]);
    m.arms("number_in", ALL, |d| vec![(of(P::Int(1)), None, d.int())]);
    // Two arms that together take each `D`: neither of them does.
    m.arms("numbers_in", ALL, |d| {
        vec![
            (of(P::Int(0)), None, d.int()),
            (of(P::Int(1)), None, d.int()),
        ]
    });
    m.arms("two", "D any", |d| {
        vec![(P::Is(b), None, d.int()), (P::Is(a), None, d.int())]
    });
    // One of the two for an error is enough, whichever comes first.
    m.arms("again", "B D any", |d| {
        vec![
            (P::Is(a), Some(d.yes()), d.int()),
            (P::Is(a), None, d.int()),
        ]
    });
    let made = m.check();
    let inferred = made.inferred();
    let named = made.body(named);
    let set = inferred.bodies.iter().find(|(id, _)| *id == named);
    let (_, set) = set.expect("it has a set");
    assert!(!set.contains(a) && can_contain(set, a));
}

#[test]
fn any_other_arm_takes_nothing() {
    let mut m = Mixed::new();
    let (a, b) = (m.a, m.b);
    let fault = m.w.lib("Fault");
    m.arms("either", ALL, |d| {
        vec![(P::Or(vec![P::Is(a), P::Is(b)]), None, d.int())]
    });
    m.arms("fault", ALL, |d| vec![(P::Is(fault), None, d.int())]);
    m.arms("refused", ALL, |d| vec![(P::Wrong, None, d.int())]);
    m.arms("no_arm", ALL, |_| vec![]);
    m.arms("fault_or_all", "-", |d| {
        vec![(P::Is(fault), None, d.int()), (P::Any, None, d.int())]
    });
    m.check();
}

/// What a handler, an arm or a guard throws comes after, also if it is what the
/// `catch` takes.
#[test]
fn what_a_handler_throws_is_not_taken() {
    let mut m = Mixed::new();
    let (a, b, c, mixed) = (m.a, m.b, m.c, m.mixed);
    let risky = m.w.function("risky", &[], Ty::BOOL, |d| d.throws(c));
    m.case("in_handler", "A", |d| {
        let (mixed, thrown) = (d.call(mixed, vec![]), d.throws(a));
        d.catch(mixed, thrown)
    });
    m.arms("in_arm", ALL, |d| vec![(P::Is(a), None, d.throws(a))]);
    m.arms("in_arm_for_all", "A", |d| vec![(P::Any, None, d.throws(a))]);
    m.arms("in_guard", "A B C D any", |d| {
        vec![(P::Is(a), Some(d.call(risky, vec![])), d.int())]
    });
    m.case("handler_with_catch", "B", |d| {
        let (mixed, a, thrown) = (d.call(mixed, vec![]), d.throws(a), d.throws(b));
        let inner = d.catch(a, thrown);
        d.catch(mixed, inner)
    });
    m.check();
}

#[test]
fn catches_in_each_other_take_one_after_the_other() {
    let mut m = Mixed::new();
    let (a, b, c, mixed) = (m.a, m.b, m.c, m.mixed);
    m.case("two", "D any", |d| {
        let mixed = d.call(mixed, vec![]);
        let inner = d.takes(mixed, a);
        d.takes(inner, b)
    });
    // The inner one throws `C` anew, which the outer takes.
    m.case("handler_in_operand", "-", |d| {
        let (mixed, thrown) = (d.call(mixed, vec![]), d.throws(c));
        let inner = d.catch(mixed, thrown);
        d.takes(inner, c)
    });
    m.case("beside", "A B D any", |d| {
        let (taken, one) = (d.call(mixed, vec![]), d.int());
        let taken = d.catch(taken, one);
        let (taken, mixed) = (d.stmt(taken), d.call(mixed, vec![]));
        d.then(vec![taken], mixed)
    });
    m.check();
}

// ── Lambdas and rings ──────────────────────────────────────────────────────

/// A `catch` in a lambda is around what stands in it, and one around the call that
/// runs the lambda is around all of it. The lambda has a set of its own.
#[test]
fn a_catch_is_around_what_a_call_runs() {
    let mut m = Mixed::new();
    let mixed = m.mixed;
    let retry = m.w.runner("app", "retry");
    m.case("around", "- | A B D any", |d| {
        let mixed = d.call(mixed, vec![]);
        let block = d.thunk(mixed);
        let (run, one) = (d.run(retry, block), d.int());
        d.catch(run, one)
    });
    m.case("inside", "- | -", |d| {
        let (mixed, one) = (d.call(mixed, vec![]), d.int());
        let caught = d.catch(mixed, one);
        let block = d.thunk(caught);
        d.run(retry, block)
    });
    m.check();
}

/// The least set: who calls nobody but itself throws nothing.
#[test]
fn a_ring_throws_what_is_thrown_in_it() {
    let mut w = World::new();
    let [a, b] = w.errors(["A", "B"]);
    let of = ["alone", "calm_1", "calm_2", "wild_1", "wild_2", "wild_3"];
    let [alone, calm_1, calm_2, wild_1, wild_2, wild_3] = of.map(|name| {
        let def = w.define(name);
        w.header(def, &[], &[], Ty::INT);
        def
    });
    w.function_at(alone, &[], Ty::INT, |d| d.call(alone, vec![]));
    w.function_at(calm_1, &[], Ty::INT, |d| d.call(calm_2, vec![]));
    w.function_at(calm_2, &[], Ty::INT, |d| d.call(calm_1, vec![]));
    w.function_at(wild_1, &[], Ty::INT, |d| d.call(wild_2, vec![]));
    w.function_at(wild_2, &[], Ty::INT, |d| {
        let (next, thrown) = (d.call(wild_3, vec![]), d.throws(a));
        let next = d.stmt(next);
        d.then(vec![next], thrown)
    });
    w.function_at(wild_3, &[], Ty::INT, |d| {
        let (next, thrown) = (d.call(wild_1, vec![]), d.throws(b));
        let next = d.stmt(next);
        d.then(vec![next], thrown)
    });
    w.finish().have(&[
        (alone, "-"),
        (calm_1, "-"),
        (calm_2, "-"),
        (wild_1, "A B"),
        (wild_2, "A B"),
        (wild_3, "A B"),
    ]);
}

/// Of two that call each other one throws, and the other takes it.
#[test]
fn a_catch_in_a_ring_takes() {
    let mut w = World::new();
    let [a, b] = w.errors(["A", "B"]);
    let [throws, takes] = ["throws", "takes"].map(|name| {
        let def = w.define(name);
        w.header(def, &[], &[], Ty::INT);
        def
    });
    w.function_at(throws, &[], Ty::INT, |d| {
        let (other, thrown) = (d.call(takes, vec![]), d.throws(a));
        let other = d.stmt(other);
        d.then(vec![other], thrown)
    });
    w.function_at(takes, &[], Ty::INT, |d| {
        let other = d.call(throws, vec![]);
        let (taken, thrown) = (d.takes(other, a), d.throws(b));
        let taken = d.stmt(taken);
        d.then(vec![taken], thrown)
    });
    w.finish().have(&[(throws, "A B"), (takes, "B")]);
}

/// Two functions call each other through two `catch`es, so an error comes to each
/// of them again and again. What a handler makes of one error goes round by itself,
/// as another one, and is taken where that one is.
#[test]
fn a_ring_may_go_through_a_catch_more_than_once() {
    let mut w = World::new();
    let [a, b, c] = w.errors(["A", "B", "C"]);
    let [makes, turns] = ["makes", "turns"].map(|name| {
        let def = w.define(name);
        w.header(def, &[], &[], Ty::INT);
        def
    });
    // `{ turns() catch { C => 1 } catch { B => 1 }; throw A }`.
    w.function_at(makes, &[], Ty::INT, |d| {
        let turned = d.call(turns, vec![]);
        let inner = d.takes(turned, c);
        let outer = d.takes(inner, b);
        let (outer, thrown) = (d.stmt(outer), d.throws(a));
        d.then(vec![outer], thrown)
    });
    // `{ makes() catch { A => throw B }; makes() } catch { B => throw C }`.
    w.function_at(turns, &[], Ty::INT, |d| {
        let (first, second) = (d.call(makes, vec![]), d.call(makes, vec![]));
        let as_b = d.throws(b);
        let first = d.arms(first, vec![(P::Is(a), None, as_b)]);
        let first = d.stmt(first);
        let block = d.then(vec![first], second);
        let as_c = d.throws(c);
        d.arms(block, vec![(P::Is(b), None, as_c)])
    });
    w.finish().have(&[(makes, "A"), (turns, "A C")]);
}

/// A guard or an arm may ask for a context, which throws after the `catch` has
/// taken what it takes, also if that is the same error.
#[test]
fn an_arm_may_ask_for_a_context() {
    let mut m = Mixed::new();
    let (a, c) = (m.a, m.c);
    let user = m.w.context("user", Ty::BOOL, |d| d.throws(c));
    let owner = m.w.context("owner", Ty::INT, |d| d.throws(a));
    m.arms("in_guard", "A B C D any", |d| {
        vec![(P::Is(a), Some(d.context(user)), d.int())]
    });
    m.arms("in_arm", ALL, |d| vec![(P::Is(a), None, d.context(owner))]);
    m.arms("in_arm_for_all", "A", |d| {
        vec![(P::Any, None, d.context(owner))]
    });
    m.check();
}

// ── `defer` ────────────────────────────────────────────────────────────────

/// `{ defer deferred; 1 }`.
fn deferring(d: &mut Draw<'_>, deferred: ExprId) -> ExprId {
    let deferred = d.only(deferred);
    let (defer, one) = (d.defer(deferred), d.int());
    d.then(vec![defer], one)
}

/// What is deferred runs when the function ends, and then no `catch` of the
/// function is around it any more (§9.6(1)).
#[test]
fn what_is_deferred_gets_past_each_catch_of_its_function() {
    let mut m = Mixed::new();
    let (a, mixed) = (m.a, m.mixed);
    m.case("deferred", ALL, |d| {
        let mixed = d.call(mixed, vec![]);
        let block = deferring(d, mixed);
        let one = d.int();
        let inner = d.catch(block, one);
        let one = d.int();
        d.catch(inner, one)
    });
    // One inside of it works as anywhere.
    m.case("taken_inside", "B D any", |d| {
        let mixed = d.call(mixed, vec![]);
        let taken = d.takes(mixed, a);
        let (block, one) = (deferring(d, taken), d.int());
        d.catch(block, one)
    });
    // One in what is deferred waits for the end as well.
    m.case("in_a_deferred_block", ALL, |d| {
        let mixed = d.call(mixed, vec![]);
        let (inner, one) = (deferring(d, mixed), d.int());
        let caught = d.catch(inner, one);
        deferring(d, caught)
    });
    m.check();
}

/// A lambda ends before the call that runs it does.
#[test]
fn what_a_lambda_defers_is_thrown_by_the_call_that_runs_it() {
    let mut m = Mixed::new();
    let mixed = m.mixed;
    let retry = m.w.runner("app", "retry");
    let run = |d: &mut Draw<'_>| {
        let mixed = d.call(mixed, vec![]);
        let (block, one) = (deferring(d, mixed), d.int());
        let caught = d.catch(block, one);
        let block = d.thunk(caught);
        d.run(retry, block)
    };
    m.case("around", "- | A B D any", |d| {
        let (run, one) = (run(d), d.int());
        d.catch(run, one)
    });
    m.case("nothing_around", "A B D any | A B D any", run);
    m.check();
}

// ── Streams ────────────────────────────────────────────────────────────────

/// A program with `numbers`, a stream whose producer throws `A` and which throws
/// `B` before it is there, and `others`, a stream that throws nothing.
struct Streams {
    w: World,
    a: DefId,
    b: DefId,
    numbers: DefId,
    others: DefId,
    stream: Ty,
}

impl Streams {
    fn new() -> Streams {
        let mut w = World::new();
        let [a, b] = w.errors(["A", "B"]);
        let stream = w.types().stream(Ty::INT);
        let numbers = w.function("numbers", &[], stream, |d| {
            let (yes, error) = (d.yes(), d.made(b, vec![]));
            let require = d.require(yes, Otherwise::Error(error));
            let all = d.stream(|d, _| d.throws(a));
            d.then(vec![require], all)
        });
        let others = w.function("others", &[], stream, |d| d.stream(|d, _| d.int()));
        Streams {
            w,
            a,
            b,
            numbers,
            others,
            stream,
        }
    }

    /// `operand catch _ => other`, for an operand that is an `int`.
    fn caught(d: &mut Draw<'_>, operand: ExprId) -> ExprId {
        let one = d.int();
        d.catch(operand, one)
    }

    /// `{ stmts; numbers().collect(); 1 }`.
    fn read_up(&self) -> impl Fn(&mut Draw<'_>, Vec<crate::hir::StmtId>) -> ExprId + use<> {
        let numbers = self.numbers;
        move |d, mut stmts| {
            let all = d.call(numbers, vec![]);
            let all = d.collect(all);
            stmts.push(d.stmt(all));
            let one = d.int();
            d.then(stmts, one)
        }
    }
}

/// Who makes a stream, or calls who does, has what its producer throws, and who
/// reads one that it was given has nothing of it. A `catch` that is around all of
/// it takes it.
#[test]
fn a_function_that_reads_its_stream_throws_what_the_producer_does() {
    let s = Streams::new();
    let (a, numbers, others, stream) = (s.a, s.numbers, s.others, s.stream);
    let mut w = s.w;
    let list = w.types().list(Ty::INT);
    let own = w.function("own", &[], list, |d| {
        let all = d.stream(|d, _| d.throws(a));
        d.collect(all)
    });
    let of_a_call = w.function("of_a_call", &[], list, |d| {
        let all = d.call(numbers, vec![]);
        d.collect(all)
    });
    let given = w.function("given", &[("all", stream)], list, |d| {
        let all = d.param(0);
        d.collect(all)
    });
    let taken = w.function("taken", &[], list, |d| {
        let all = d.call(numbers, vec![]);
        let all = d.collect(all);
        let one = d.int();
        let none = d.list(vec![one]);
        d.catch(all, none)
    });
    w.finish().have(&[
        (numbers, "A B | A"),
        (others, "- | -"),
        (own, "A | A"),
        (of_a_call, "A B"),
        (given, "-"),
        (taken, "-"),
    ]);
}

/// The first point: the operand yields it, or something that has it. What was
/// thrown before is taken, whatever comes later.
#[test]
fn a_stream_that_the_operand_yields_throws_later() {
    let s = Streams::new();
    let (a, b, numbers, others, stream) = (s.a, s.b, s.numbers, s.others, s.stream);
    let mut w = s.w;
    let response = w.lib_ty("Response", &[]);
    let text = w.plain("web_response", "text", &[], &[stream], response);
    let bound = w.function("bound", &[], stream, |d| {
        let (all, other) = (d.call(numbers, vec![]), d.call(others, vec![]));
        let all = d.catch(all, other);
        let (stmt, all) = d.let_("s", all);
        let all = d.local(all);
        d.then(vec![stmt], all)
    });
    let named = w.function("named", &[], stream, |d| {
        let (all, other) = (d.call(numbers, vec![]), d.call(others, vec![]));
        let again = d.call(others, vec![]);
        d.arms(all, vec![(P::Is(a), None, other), (P::Is(b), None, again)])
    });
    let maker = w.types().function(&[], stream);
    let function = w.function("function", &[], maker, |d| {
        let (all, other) = (d.named(numbers), d.named(others));
        d.catch(all, other)
    });
    let answer = w.function("answer", &[], response, |d| {
        let [all, other] = [numbers, others].map(|stream| {
            let all = d.call(stream, vec![]);
            d.library(text, &[], vec![ArgValue::Expr(all)], response)
        });
        d.catch(all, other)
    });
    let list = w.function("list", &[], Ty::INT, |d| {
        let (all, other) = (d.call(numbers, vec![]), d.call(others, vec![]));
        let (all, other) = (d.list(vec![all]), d.list(vec![other]));
        let all = d.catch(all, other);
        let (all, one) = (d.stmt(all), d.int());
        d.then(vec![all], one)
    });
    w.finish().have(&[
        (bound, "A"),
        (named, "A"),
        (function, "A"),
        (answer, "A"),
        (list, "A"),
    ]);
}

/// The second: a `return` in the operand yields it.
#[test]
fn a_stream_that_the_operand_returns_throws_later() {
    let s = Streams::new();
    let (numbers, others, stream) = (s.numbers, s.others, s.stream);
    let read_up = s.read_up();
    let mut w = s.w;
    let retry = w.runner("app", "retry");
    let returns = w.function("returns", &[], stream, |d| {
        let all = d.call(numbers, vec![]);
        let (returned, one) = (d.return_(all), d.int());
        let block = d.then(vec![returned], one);
        let caught = Streams::caught(d, block);
        let (caught, other) = (d.stmt(caught), d.call(others, vec![]));
        d.then(vec![caught], other)
    });
    let returns_a_number = w.function("returns_a_number", &[], Ty::INT, |d| {
        let one = d.int();
        let returned = d.return_(one);
        let block = read_up(d, vec![returned]);
        Streams::caught(d, block)
    });
    // A lambda in the operand is a part of it.
    let in_a_lambda = w.function("in_a_lambda", &[], stream, |d| {
        let all = d.call(numbers, vec![]);
        let (returned, one) = (d.return_(all), d.int());
        let block = d.then(vec![returned], one);
        let block = d.thunk(block);
        let run = d.run(retry, block);
        let caught = Streams::caught(d, run);
        let (caught, other) = (d.stmt(caught), d.call(others, vec![]));
        d.then(vec![caught], other)
    });
    w.finish().have(&[
        (returns, "A"),
        (returns_a_number, "-"),
        (in_a_lambda, "A | A B"),
    ]);
}

/// The third: a variable of the outside has it.
#[test]
fn a_stream_in_a_variable_of_the_outside_throws_later() {
    let s = Streams::new();
    let (numbers, others, stream) = (s.numbers, s.others, s.stream);
    let read_up = s.read_up();
    let mut w = s.w;
    let retry = w.runner("app", "retry");
    let push: EntryRef = w.entry("coll", "push", &[], &["T"], |w, own| {
        let list = w.types().list(own[0]);
        (
            vec![ParamForm::Updated(list), ParamForm::Value(own[0])],
            Ty::VOID,
        )
    });
    let outside = w.function("outside", &[], Ty::INT, |d| {
        let other = d.call(others, vec![]);
        let (var, all) = d.var("all", other);
        let numbers = d.call(numbers, vec![]);
        let (assign, one) = (d.assign(all, numbers), d.int());
        let block = d.then(vec![assign], one);
        let caught = Streams::caught(d, block);
        d.then(vec![var], caught)
    });
    let in_a_lambda = w.function("in_a_lambda", &[], Ty::INT, |d| {
        let other = d.call(others, vec![]);
        let (var, all) = d.var("all", other);
        let numbers = d.call(numbers, vec![]);
        let (assign, one) = (d.assign(all, numbers), d.int());
        let block = d.then(vec![assign], one);
        let block = d.thunk(block);
        let run = d.run(retry, block);
        let caught = Streams::caught(d, run);
        d.then(vec![var], caught)
    });
    let updated = w.function("updated", &[], Ty::INT, |d| {
        let other = d.call(others, vec![]);
        let list = d.list(vec![other]);
        let (var, list) = d.var("list", list);
        let numbers = d.call(numbers, vec![]);
        let callee = Callee::Library {
            entry: push,
            type_args: vec![stream],
            job: None,
            choices: Vec::new(),
        };
        let mut args = super::world::positional(vec![numbers], ArgParam::Param);
        args[0].param = ArgParam::Param(1);
        let (place, call) = (d.place(list), d.a_call(callee, args, Vec::new()));
        let pushed = d.expr(Ty::VOID, ExprKind::Update { place, call });
        let (pushed, one) = (d.stmt(pushed), d.int());
        let block = d.then(vec![pushed], one);
        let caught = Streams::caught(d, block);
        d.then(vec![var], caught)
    });
    let inside = w.function("inside", &[], Ty::INT, |d| {
        let other = d.call(others, vec![]);
        let (var, all) = d.var("all", other);
        let numbers = d.call(numbers, vec![]);
        let (assign, one) = (d.assign(all, numbers), d.int());
        let block = d.then(vec![var, assign], one);
        Streams::caught(d, block)
    });
    let a_number = w.function("a_number", &[], Ty::INT, |d| {
        let one = d.int();
        let (var, n) = d.var("n", one);
        let one = d.int();
        let assign = d.assign(n, one);
        let block = read_up(d, vec![assign]);
        let caught = Streams::caught(d, block);
        d.then(vec![var], caught)
    });
    w.finish().have(&[
        (outside, "A"),
        (in_a_lambda, "A | A B"),
        (updated, "A"),
        (inside, "-"),
        (a_number, "-"),
    ]);
}

/// The fourth: a `defer` reads it when the function ends.
#[test]
fn a_stream_that_a_defer_may_read_throws_later() {
    let s = Streams::new();
    let read_up = s.read_up();
    let mut w = s.w;
    let retry = w.runner("app", "retry");
    let calm = w.function("calm", &[], Ty::INT, |d| d.int());
    let deferred = w.function("deferred", &[], Ty::INT, |d| {
        let calm = d.call(calm, vec![]);
        let calm = d.only(calm);
        let defer = d.defer(calm);
        let block = read_up(d, vec![defer]);
        Streams::caught(d, block)
    });
    // It is over with the lambda.
    let in_a_lambda = w.function("in_a_lambda", &[], Ty::INT, |d| {
        let calm = d.call(calm, vec![]);
        let calm = d.only(calm);
        let defer = d.defer(calm);
        let block = read_up(d, vec![defer]);
        let block = d.thunk(block);
        let run = d.run(retry, block);
        Streams::caught(d, run)
    });
    // And one of the lambda reaches past the `catch`es in it.
    let around = w.function("around", &[], Ty::INT, |d| {
        let calm = d.call(calm, vec![]);
        let calm = d.only(calm);
        let defer = d.defer(calm);
        let block = read_up(d, vec![defer]);
        let caught = Streams::caught(d, block);
        let block = d.thunk(caught);
        let run = d.run(retry, block);
        Streams::caught(d, run)
    });
    w.finish()
        .have(&[(deferred, "A"), (in_a_lambda, "- | A B"), (around, "- | A")]);
}

/// The fifth: something of the outside is there that it can be given to.
#[test]
fn a_stream_that_something_outside_may_be_given_throws_later() {
    let s = Streams::new();
    let (numbers, stream) = (s.numbers, s.stream);
    let read_up = s.read_up();
    let mut w = s.w;
    let retry = w.runner("app", "retry");
    let [open, closed] = [stream, Ty::INT].map(|item| w.lib_ty("Sink", &[item]));
    let [taker, counter] = [stream, Ty::INT].map(|item| w.types().function(&[item], Ty::INT));
    let nested = w.types().list(taker);
    let mut all = Vec::new();
    for (name, ty, expected) in [
        ("sink", open, "A"),
        ("sink_of_numbers", closed, "-"),
        ("function", taker, "A"),
        ("function_of_numbers", counter, "-"),
        ("functions", nested, "A"),
    ] {
        // It is enough that the operand names it.
        let def = w.function(name, &[("to", ty)], Ty::INT, |d| {
            let to = d.param(0);
            let to = d.stmt(to);
            let block = read_up(d, vec![to]);
            Streams::caught(d, block)
        });
        all.push((def, expected));
    }
    let given = w.function("given", &[("to", taker)], Ty::INT, |d| {
        let (to, all) = (d.param(0), d.call(numbers, vec![]));
        let block = d.call_value(to, vec![all]);
        Streams::caught(d, block)
    });
    let in_a_lambda = w.function("in_a_lambda", &[("to", taker)], Ty::INT, |d| {
        let (to, all) = (d.param(0), d.call(numbers, vec![]));
        let block = d.call_value(to, vec![all]);
        let block = d.thunk(block);
        let run = d.run(retry, block);
        Streams::caught(d, run)
    });
    let inside = w.function("inside", &[], Ty::INT, |d| {
        let count = d.lambda(&[("all", stream)], |d, _| d.int());
        let (stmt, count) = d.let_("count", count);
        let (count, all) = (d.local(count), d.call(numbers, vec![]));
        let called = d.call_value(count, vec![all]);
        let block = d.then(vec![stmt], called);
        Streams::caught(d, block)
    });
    let beside = w.function("beside", &[("to", taker)], Ty::INT, |d| {
        let to = d.param(0);
        let to = d.stmt(to);
        let block = read_up(d, vec![]);
        let caught = Streams::caught(d, block);
        d.then(vec![to], caught)
    });
    all.extend([
        (given, "A"),
        (in_a_lambda, "A | A B"),
        (inside, "- | -"),
        (beside, "-"),
    ]);
    w.finish().have(&all);
}

/// A way out of the inner `catch` need not lead out of the one around it.
#[test]
fn a_catch_around_another_may_be_over_later() {
    let s = Streams::new();
    let (numbers, others) = (s.numbers, s.others);
    let mut w = s.w;
    let bound = w.function("bound", &[], Ty::INT, |d| {
        let (all, other) = (d.call(numbers, vec![]), d.call(others, vec![]));
        let caught = d.catch(all, other);
        let all = d.collect(caught);
        let (all, one) = (d.stmt(all), d.int());
        let block = d.then(vec![all], one);
        Streams::caught(d, block)
    });
    let assigned = w.function("assigned", &[], Ty::INT, |d| {
        let other = d.call(others, vec![]);
        let (var, all) = d.var("all", other);
        let numbers = d.call(numbers, vec![]);
        let (assign, one) = (d.assign(all, numbers), d.int());
        let block = d.then(vec![assign], one);
        let caught = Streams::caught(d, block);
        let block = d.then(vec![var], caught);
        Streams::caught(d, block)
    });
    let past_both = w.function("past_both", &[], Ty::INT, |d| {
        let other = d.call(others, vec![]);
        let (var, all) = d.var("all", other);
        let numbers = d.call(numbers, vec![]);
        let (assign, one) = (d.assign(all, numbers), d.int());
        let block = d.then(vec![assign], one);
        let caught = Streams::caught(d, block);
        let caught = Streams::caught(d, caught);
        d.then(vec![var], caught)
    });
    w.finish()
        .have(&[(bound, "-"), (assigned, "-"), (past_both, "A")]);
}

// ── The other ways into the later errors ───────────────────────────────────

/// Each function here is an operand whose value is kept, so that what is left is
/// what comes later: of an entry and of a `client` function only what reading
/// throws.
#[test]
fn an_entry_that_makes_a_stream_throws_two_errors_later() {
    let s = Streams::new();
    let (others, stream) = (s.others, s.stream);
    let mut w = s.w;
    let errors = ["Invalid", "Upstream", "Overflow", "Timeout"].map(|name| w.lib(name));
    let watch = w.plain("std.watch", "watch", &errors, &[], stream);
    let count = w.plain("std.watch", "count", &errors, &[], Ty::INT);
    let ask = w.client(stream);
    let mut all = Vec::new();
    let all_four = "Invalid Upstream Overflow Timeout";
    for (name, kept, plain) in [
        ("watched", "Upstream Overflow", all_four),
        ("asked", "Upstream", "Upstream Timeout"),
    ] {
        let call = |d: &mut Draw<'_>| match name {
            "asked" => d.call(ask, vec![]),
            _ => d.library(watch, &[], vec![], stream),
        };
        let made = w.function(&format!("{name}_only"), &[], stream, call);
        let caught = w.function(name, &[], stream, |d| {
            let (all, other) = (call(d), d.call(others, vec![]));
            d.catch(all, other)
        });
        let read = w.function(&format!("{name}_up"), &[], Ty::INT, |d| {
            let all = call(d);
            let all = d.collect(all);
            let (all, one) = (d.stmt(all), d.int());
            let block = d.then(vec![all], one);
            Streams::caught(d, block)
        });
        all.extend([(made, plain), (caught, kept), (read, "-")]);
    }
    // Of one that makes none, all is thrown at once, also if a stream leaves.
    let beside = w.function("beside", &[], stream, |d| {
        let count = d.library(count, &[], vec![], Ty::INT);
        let (count, all) = (d.stmt(count), d.call(others, vec![]));
        let block = d.then(vec![count], all);
        let other = d.call(others, vec![]);
        d.catch(block, other)
    });
    all.push((beside, "-"));
    w.finish().have(&all);
}

/// Whether what reading throws comes later is seen at the node that runs the
/// entry or the `client` function. So it does by the call of a function value,
/// of which this may be one, and in a lambda that calls it. Where it is only
/// named or given, its errors are the unit's own, and a `catch` takes them all.
/// That is lenient where the library hands the stream on (`by_library`), beside
/// the same by a lambda.
#[test]
fn who_only_names_an_entry_has_its_errors_at_once() {
    let s = Streams::new();
    let (others, stream) = (s.others, s.stream);
    let mut w = s.w;
    let errors = ["Invalid", "Upstream", "Overflow"].map(|name| w.lib(name));
    let watch = w.plain("std.watch", "watch", &errors, &[], stream);
    let ask = w.client(stream);
    let retry = w.runner("app", "retry");
    let maker = w.types().function(&[], stream);
    let idle = w.function("idle", &[], maker, |d| {
        let others = d.named(others);
        d.some_of(others)
    });
    type Way<'a> = &'a dyn Fn(&mut Draw<'_>, bool) -> ExprId;
    let named: Way<'_> = &|d, is_entry| match is_entry {
        true => {
            let type_args = Vec::new();
            let name = NameRef::Entry {
                entry: watch,
                type_args,
            };
            d.expr(maker, ExprKind::Name(name))
        }
        false => d.named(ask),
    };
    let called: Way<'_> = &|d, is_entry| match is_entry {
        true => d.library(watch, &[], vec![], stream),
        false => d.call(ask, vec![]),
    };
    let mut all = Vec::new();
    for (is_entry, whole, of_lambda) in [
        (
            true,
            "Invalid Upstream Overflow",
            "Upstream Overflow | Invalid Upstream Overflow",
        ),
        (false, "Upstream Timeout", "Upstream | Upstream Timeout"),
    ] {
        let only_named = w.function("only_named", &[], maker, |d| named(d, is_entry));
        let caught = w.function("caught", &[], maker, |d| {
            let (f, other) = (named(d, is_entry), d.call(idle, vec![]));
            d.catch(f, other)
        });
        all.extend([(only_named, whole), (caught, "-")]);
        let by_library: Way<'_> = &|d, is_entry| {
            let f = named(d, is_entry);
            d.run(retry, f)
        };
        let by_sudo: Way<'_> = &|d, is_entry| {
            let f = named(d, is_entry);
            d.sudo_of(f)
        };
        let by_lambda: Way<'_> = &|d, is_entry| {
            let call = called(d, is_entry);
            let block = d.thunk(call);
            d.run(retry, block)
        };
        let by_value: Way<'_> = &|d, is_entry| {
            let f = named(d, is_entry);
            let some = d.some_of(f);
            d.call_value(some, vec![])
        };
        for (way, expected) in [
            (by_library, "-"),
            (by_sudo, "-"),
            (by_lambda, of_lambda),
            (by_value, "Upstream Overflow"),
        ] {
            let def = w.function("kept", &[], stream, |d| {
                let (all, other) = (way(d, is_entry), d.call(others, vec![]));
                d.catch(all, other)
            });
            all.push((def, expected));
        }
    }
    w.finish().have(&all);
}

/// A function value may be such an entry, and the node that calls it yields the
/// stream. Nothing else in the program is a value of that type, so what is left
/// comes from the entry itself.
#[test]
fn a_function_value_may_be_an_entry_that_makes_a_stream() {
    for is_entry in [true, false] {
        let s = Streams::new();
        let (others, stream) = (s.others, s.stream);
        let mut w = s.w;
        let errors = ["Invalid", "Upstream", "Overflow"].map(|name| w.lib(name));
        let watch = w.plain("std.watch", "watch", &errors, &[], stream);
        let ask = w.client(stream);
        let maker = w.types().function(&[], stream);
        let name = match is_entry {
            true => NameRef::Entry {
                entry: watch,
                type_args: Vec::new(),
            },
            false => NameRef::ClientFn(ask),
        };
        let by_value = |d: &mut Draw<'_>| {
            let f = d.expr(maker, ExprKind::Name(name.clone()));
            let some = d.some_of(f);
            d.call_value(some, vec![])
        };
        let kept = w.function("kept", &[], stream, |d| {
            let (all, other) = (by_value(d), d.call(others, vec![]));
            d.catch(all, other)
        });
        let read = w.function("read", &[], Ty::INT, |d| {
            let all = by_value(d);
            let all = d.collect(all);
            let (all, one) = (d.stmt(all), d.int());
            let block = d.then(vec![all], one);
            Streams::caught(d, block)
        });
        let later = if is_entry {
            "Upstream Overflow"
        } else {
            "Upstream"
        };
        w.finish().have(&[(kept, later), (read, "-")]);
    }
}

/// The same values may be called in one place and given in another, and only where
/// they are called something comes later. Neither decides for the other, whichever
/// stands first.
#[test]
fn a_function_value_is_called_here_and_given_there() {
    for calls_first in [true, false] {
        let mut s = Streams::new();
        let (others, stream) = (s.others, s.stream);
        let ask = s.w.client(stream);
        let retry = s.w.runner("app", "retry");
        let mut all = Vec::new();
        for is_called in [calls_first, !calls_first] {
            let kept = s.w.function("kept", &[], stream, |d| {
                let ask = d.named(ask);
                let some = d.some_of(ask);
                let made = match is_called {
                    true => d.call_value(some, vec![]),
                    false => d.run(retry, some),
                };
                let other = d.call(others, vec![]);
                d.catch(made, other)
            });
            all.push((kept, if is_called { "Upstream" } else { "-" }));
        }
        s.w.finish().have(&all);
    }
}

/// They stay what they are on their way: by a call, by a name, and by whatever
/// runs who makes the stream, a `sudo` too.
#[test]
fn later_errors_stay_later_errors() {
    let s = Streams::new();
    let (numbers, others, stream) = (s.numbers, s.others, s.stream);
    let mut w = s.w;
    let retry = w.runner("app", "retry");
    let maker = w.types().function(&[], stream);
    let apply = w.function("apply", &[("f", maker)], stream, |d| {
        let f = d.param(0);
        d.call_value(f, vec![])
    });
    let again = w.function("again", &[], stream, |d| d.call(numbers, vec![]));
    type Way<'a> = &'a dyn Fn(&mut Draw<'_>) -> ExprId;
    let ways: [(&str, Way<'_>); 6] = [
        ("called", &|d| d.call(again, vec![])),
        ("by_library", &|d| {
            let numbers = d.named(numbers);
            d.run(retry, numbers)
        }),
        ("by_program", &|d| {
            let numbers = d.named(numbers);
            d.call(apply, vec![numbers])
        }),
        ("by_sudo", &|d| {
            let numbers = d.named(numbers);
            d.sudo_of(numbers)
        }),
        ("by_value", &|d| {
            let numbers = d.named(numbers);
            let some = d.some_of(numbers);
            d.call_value(some, vec![])
        }),
        ("by_let", &|d| {
            let numbers = d.named(numbers);
            let (stmt, f) = d.let_("f", numbers);
            let f = d.local(f);
            let all = d.call_value(f, vec![]);
            d.then(vec![stmt], all)
        }),
    ];
    let mut all = Vec::new();
    for (name, way) in ways {
        let kept = w.function(name, &[], stream, |d| {
            let (all, other) = (way(d), d.call(others, vec![]));
            d.catch(all, other)
        });
        let read = w.function(&format!("{name}_up"), &[], Ty::INT, |d| {
            let all = way(d);
            let all = d.collect(all);
            let (all, one) = (d.stmt(all), d.int());
            let block = d.then(vec![all], one);
            Streams::caught(d, block)
        });
        all.extend([(kept, "A"), (read, "-")]);
    }
    // At `Place::Sudo`: its block has read nothing and yields a number, and the
    // stream is with somebody else.
    let to = w.types().function(&[stream], Ty::INT);
    let in_sudo = w.function("in_sudo", &[("to", to)], Ty::INT, |d| {
        let (to, all) = (d.param(0), d.call(numbers, vec![]));
        let given = d.call_value(to, vec![all]);
        let sudo = d.sudo(given);
        Streams::caught(d, sudo)
    });
    all.push((in_sudo, "A | A B"));
    // In a producer: what is thrown there, at once or later, meets who reads the
    // stream that the producer is for.
    let of_another = |d: &mut Draw<'_>| {
        d.stream(|d, _| {
            let inner = d.call(numbers, vec![]);
            let inner = d.collect(inner);
            let (inner, one) = (d.stmt(inner), d.int());
            d.then(vec![inner], one)
        })
    };
    let kept = w.function("by_producer", &[], stream, |d| {
        let (all, other) = (of_another(d), d.call(others, vec![]));
        d.catch(all, other)
    });
    let read = w.function("by_producer_up", &[], Ty::INT, |d| {
        let all = of_another(d);
        let all = d.collect(all);
        let (all, one) = (d.stmt(all), d.int());
        let block = d.then(vec![all], one);
        Streams::caught(d, block)
    });
    all.extend([(kept, "A B | A B"), (read, "- | A B")]);
    w.finish().have(&all);
}

/// An error may be thrown at once and by the stream too. Who takes the one still
/// has the other, whichever is met first.
#[test]
fn an_error_can_come_at_once_and_later() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let stream = w.types().stream(Ty::INT);
    let others = w.function("others", &[], stream, |d| d.stream(|d, _| d.int()));
    let numbers = w.function("numbers", &[], stream, |d| d.stream(|d, _| d.throws(a)));
    let risky = w.thrower("risky", a);
    let by_itself = w.function("by_itself", &[], stream, |d| {
        let (yes, error) = (d.yes(), d.made(a, vec![]));
        let require = d.require(yes, Otherwise::Error(error));
        let all = d.stream(|d, _| d.throws(a));
        d.then(vec![require], all)
    });
    let by_calls = w.function("by_calls", &[], stream, |d| {
        let (risky, all) = (d.call(risky, vec![]), d.call(numbers, vec![]));
        let risky = d.stmt(risky);
        d.then(vec![risky], all)
    });
    let the_other_way = w.function("the_other_way", &[], stream, |d| {
        let (all, risky) = (d.call(numbers, vec![]), d.call(risky, vec![]));
        let (stmt, all) = d.let_("all", all);
        let (risky, all) = (d.stmt(risky), d.local(all));
        d.then(vec![stmt, risky], all)
    });
    let mut all = Vec::new();
    for def in [by_itself, by_calls, the_other_way] {
        let kept = w.function("kept", &[], stream, |d| {
            let (all, other) = (d.call(def, vec![]), d.call(others, vec![]));
            d.catch(all, other)
        });
        let read = w.function("read", &[], Ty::INT, |d| {
            let all = d.call(def, vec![]);
            let all = d.collect(all);
            let (all, one) = (d.stmt(all), d.int());
            let block = d.then(vec![all], one);
            Streams::caught(d, block)
        });
        all.extend([(kept, "A"), (read, "-")]);
    }
    w.finish().have(&all);
}

/// Each route here stands once as it is written, and once as it is when a later
/// pass has made its result a response (§13.1), in each branch. A response that
/// was made of a number has no stream, so the two throw the same.
#[test]
fn a_result_is_as_open_as_before_it_was_converted() {
    let s = Streams::new();
    let (b, numbers, others, stream) = (s.b, s.numbers, s.others, s.stream);
    let read_up = s.read_up();
    let mut w = s.w;
    let response = w.lib_ty("Response", &[]);
    let mut all = Vec::new();
    for is_converted in [false, true] {
        let end = |d: &mut Draw<'_>, value: ExprId| match (is_converted, d.ty(value)) {
            (false, _) => value,
            (true, Ty::INT) => d.answered(value, ResultRow::Data),
            (true, _) => d.answered(value, ResultRow::Stream),
        };
        let one = |d: &mut Draw<'_>| {
            let one = d.int();
            end(d, one)
        };
        let of = |ty: Ty| if is_converted { response } else { ty };
        // `{ let all = numbers().collect(); 1 } catch _ => 1`.
        let reads = w.route_of(of(Ty::INT), |d| {
            let (all, other) = (d.call(numbers, vec![]), one(d));
            let all = d.collect(all);
            let (all, value) = (d.stmt(all), one(d));
            let block = d.then(vec![all], value);
            d.catch(block, other)
        });
        // The same with `return 1` in it.
        let returns = w.route_of(of(Ty::INT), |d| {
            let value = one(d);
            let returned = d.return_(value);
            let block = read_up(d, vec![returned]);
            let (block, value, other) = (d.stmt(block), one(d), one(d));
            let block = d.then(vec![block], value);
            d.catch(block, other)
        });
        // The same block in an `if`, in a `match`, in a `catch` for `B`.
        let in_branches = w.route_of(of(Ty::INT), |d| {
            let (all, other) = (d.call(numbers, vec![]), one(d));
            let all = d.collect(all);
            let (all, value) = (d.stmt(all), one(d));
            let block = d.then(vec![all], value);
            let (cond, then) = (d.yes(), one(d));
            let ty = d.ty(then);
            let kind = ExprKind::If {
                cond,
                then,
                otherwise: Some(block),
            };
            let chosen = d.expr(ty, kind);
            let (subject, span) = (d.int(), d.w.span);
            let arm = Arm {
                pat: d.b.pat(Ty::INT, span, PatKind::Wildcard),
                guard: None,
                body: chosen,
                span,
            };
            let arms = vec![arm];
            let matched = d.expr(ty, ExprKind::Match { subject, arms });
            let inner = one(d);
            let caught = d.arms(matched, vec![(P::Is(b), None, inner)]);
            d.catch(caught, other)
        });
        // `numbers() catch _ => others()`.
        let yields = w.route_of(of(stream), |d| {
            let [all, other] = [numbers, others].map(|def| {
                let all = d.call(def, vec![]);
                end(d, all)
            });
            d.catch(all, other)
        });
        all.extend([
            (reads, "-"),
            (returns, "-"),
            (in_branches, "-"),
            (yields, "A"),
        ]);
    }
    w.finish().have(&all);
}

/// A response is open if one of its branches is, whichever that is: here one of
/// them makes a stream, and the others are numbers. Where that one reads its
/// stream and is a number too, the `catch` around takes what comes of it.
#[test]
fn a_response_is_as_open_as_the_most_open_of_its_branches() {
    let s = Streams::new();
    let (a, b, numbers) = (s.a, s.b, s.numbers);
    let mut w = s.w;
    let response = w.lib_ty("Response", &[]);
    let one = |d: &mut Draw<'_>| {
        let one = d.int();
        d.answered(one, ResultRow::Data)
    };
    let chosen = |d: &mut Draw<'_>, then: ExprId, otherwise: ExprId| {
        let kind = ExprKind::If {
            cond: d.yes(),
            then,
            otherwise: Some(otherwise),
        };
        d.expr(response, kind)
    };
    let matched = |d: &mut Draw<'_>, bodies: [ExprId; 2]| {
        let (subject, span) = (d.int(), d.w.span);
        let arms = bodies.map(|body| Arm {
            pat: d.b.pat(Ty::INT, span, PatKind::Wildcard),
            guard: None,
            body,
            span,
        });
        let arms = arms.into();
        d.expr(response, ExprKind::Match { subject, arms })
    };
    // Where the branch that is asked about stands.
    type Form<'a> = &'a dyn Fn(&mut Draw<'_>, ExprId) -> ExprId;
    let forms: [Form<'_>; 8] = [
        &|d, value| d.then(vec![], value),
        &|d, value| {
            let other = one(d);
            chosen(d, value, other)
        },
        &|d, value| {
            let other = one(d);
            chosen(d, other, value)
        },
        &|d, value| {
            let other = one(d);
            matched(d, [value, other])
        },
        &|d, value| {
            let other = one(d);
            matched(d, [other, value])
        },
        &|d, value| {
            let other = one(d);
            d.arms(value, vec![(P::Is(b), None, other)])
        },
        &|d, value| {
            let other = one(d);
            d.catch(other, value)
        },
        &|d, value| {
            let other = one(d);
            d.arms(other, vec![(P::Is(a), None, value)])
        },
    ];
    let mut all = Vec::new();
    for form in forms {
        for (is_stream, expected) in [(true, "A"), (false, "-")] {
            let route = w.route_of(response, |d| {
                let stream = d.call(numbers, vec![]);
                let value = if is_stream {
                    d.answered(stream, ResultRow::Stream)
                } else {
                    let read = d.collect(stream);
                    let (read, one) = (d.stmt(read), one(d));
                    d.then(vec![read], one)
                };
                let (whole, other) = (form(d, value), one(d));
                d.catch(whole, other)
            });
            all.push((route, expected));
        }
    }
    w.finish().have(&all);
}
