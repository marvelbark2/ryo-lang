//! Situations that a rule of the language decides, with all that the rule says
//! of them: effects, contexts, tables, errors, and whether they can wait. Each
//! program is that of [`harbour`](super::harbour) and a few functions more.

use super::harbour::{Answers, Back, Give, Harbour, Path, Want, col};
use super::world::{Draw, Made, World, acts_of, nodes_where, positional};
use crate::calls::library::Known;
use crate::calls::{Act, Doer, Order, Unit};
use crate::effects;
use crate::hir::{
    Arg, ArgParam, ArgValue, BodyKind, BodyOwner, Call, CallForm, Callee, ContextDecl, ContextRef,
    Conversion, DefKind, ExprId, ExprKind, HeaderRef, ItRole, LocalOrigin, LogicOp, OptionDecl,
    Otherwise, Over, Place, PlaceRoot, RecordEntry, ResultConversion, ResultRow, SiteKind, Subject,
    Target, Template, TemplateKind, TemplatePart, Verb,
};
use crate::ty::{
    Condition, DeclKind, DefId, EntryRef, Field, ParamDefault, ParamForm, ParamOwner, PolicyAction,
    Ty, TyKind, TypeRef,
};
use ryo_sig::Effect::{
    self, DbRead, DbWrite, Emit, NetIdem, NetRead, NetWrite, StateRead, StateWrite, Time,
};

/// The answers for some functions of a program that is finished. What the slots
/// say of waiting is asked for each node too: before anything stands in them
/// every node that runs something of the program can wait, and with the answers
/// in them they say what the acts do.
pub(super) fn answers(w: World, h: &Harbour, check: impl FnOnce(&Made, &Answers<'_, '_>)) {
    let mut made = w.with_manifests();
    let calls = made.calls();
    let answers = Answers::of(&calls, h.forbidden);
    check(&made, &answers);
    let mut found = Vec::new();
    let mut slots = Vec::new();
    for (id, body) in made.program.bodies().iter() {
        let lambdas = body.lambdas().ids().map(|lambda| Unit::Lambda(id, lambda));
        for unit in std::iter::once(Unit::Body(id)).chain(lambdas) {
            slots.push((unit, answers.answer(unit).waits));
            for node in calls.unit_nodes(unit) {
                let known = |unit| match unit {
                    Unit::Values(_) => true,
                    _ => answers.answer(unit).waits,
                };
                let waits = calls.waits(id, node, &known);
                assert!(!waits || effects::can_wait(&calls, id, node), "{node:?}");
                found.push((id, node, waits));
            }
        }
    }
    drop(calls);
    for (unit, waits) in slots {
        match unit {
            Unit::Body(id) => made.program.body_mut(id).slots.can_wait = Some(waits),
            Unit::Lambda(id, lambda) => {
                made.program.body_mut(id).lambda_slots_mut(lambda).can_wait = Some(waits);
            }
            Unit::Values(_) | Unit::Decoder(_) => {}
        }
    }
    let calls = made.calls();
    for (id, node, waits) in found {
        assert_eq!(effects::can_wait(&calls, id, node), waits, "{node:?}");
    }
}

/// `<Deferred of={component} … />`, with these values for its parameters.
pub(super) fn deferred(d: &mut Draw<'_>, component: DefId, given: &[(&str, ExprId)]) -> ExprId {
    let of = d.function(component);
    let mut args = Vec::new();
    for (name, value) in std::iter::once(("of", of)).chain(given.iter().copied()) {
        let name = d.w.name(name);
        args.push(Arg {
            param: ArgParam::Label(name.symbol),
            label: Some(name),
            value: ArgValue::Expr(value),
        });
    }
    let kind = ExprKind::Operation {
        subject: Subject::Markup,
        name: d.w.name("Deferred"),
        args,
        it: None,
    };
    d.expr(Ty::HTML, kind)
}

// ── Calls, names and function values ───────────────────────────────────────

/// `[x].map(function)`, as often as a list of `of` has elements.
fn each_mapped(d: &mut Draw<'_>, list: ExprId, function: ExprId, of: Ty, made: Ty) -> ExprId {
    let map = d.w.map();
    let ty = d.w.types().list(made);
    d.std(
        map,
        &[of, made],
        &[Give::Value(list), Give::Value(function)],
        ty,
    )
}

/// A name counts for effects and errors as a call does, and does not wait
/// (§9.8(2), §10.3(2)).
#[test]
fn a_function_counts_where_it_is_named() {
    let (mut w, h) = Harbour::new();
    let text = [("city", Ty::STR)];
    let forecast = w.function("forecast", &text, Ty::INT, |d| {
        let city = d.param(0);
        d.ask(h.latest, vec![city])
    });
    let windy = w.function("windy", &text, Ty::INT, |d| {
        let city = d.param(0);
        d.call(forecast, vec![city])
    });
    let pick = w.function("pick", &[], Ty::INT, |d| {
        let name = d.function(forecast);
        let (bound, _) = d.bind("f", name);
        let one = d.int();
        d.block(vec![bound], Some(one))
    });
    let three = w.function("three", &[], Ty::INT, |d| {
        let two = d.int();
        d.call(h.bump, vec![two])
    });
    let texts = w.types().list(Ty::STR);
    let ints = w.types().list(Ty::INT);
    let all = w.function("all", &[("cities", texts)], ints, |d| {
        let (cities, latest) = (d.param(0), d.asker(h.latest));
        each_mapped(d, cities, latest, Ty::STR, Ty::INT)
    });
    let next = w.function("next", &[("xs", ints)], ints, |d| {
        let xs = d.param(0);
        let same = d.lambda(&[("n", Ty::INT)], |d, own| d.local(own[0]));
        each_mapped(d, xs, same, Ty::INT, Ty::INT)
    });
    answers(w, &h, |made, answers| {
        let asks = Want {
            effects: vec![NetRead],
            errors: vec![h.upstream, h.timeout],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(forecast), &asks);
        answers.is(made.unit(windy), &asks);
        answers.is(made.unit(all), &asks);
        let names = Want {
            waits: false,
            ..asks
        };
        answers.is(made.unit(pick), &names);
        answers.is(made.unit(three), &Want::default());
        answers.is(made.unit(next), &Want::default());
    });
}

/// What a function does with its parameter is counted by who gives it one
/// (§10.3), and calling it can wait whatever it is given.
#[test]
fn whoever_gives_a_function_has_what_it_does() {
    let (mut w, h) = Harbour::new();
    let boat = w.row(h.boat);
    let both = w.function("both", &[], Ty::BOOL, |d| {
        let (one, risky) = (d.int(), d.function(h.risky));
        let left = d.call(h.apply, vec![one, risky]);
        let (two, peek) = (d.int(), d.function(h.peek));
        let right = d.call(h.apply, vec![two, peek]);
        d.equal(left, right)
    });
    let total = w.function("total", &[("b", boat)], Ty::INT, |d| {
        let one = d.int();
        let boat = d.params[0];
        let count = d.lambda(&[("n", Ty::INT)], |d, _| {
            let boat = d.local(boat);
            d.crates_of(boat, h.crate_)
        });
        d.call(h.apply, vec![one, count])
    });
    let shelved = w.function("shelved", &[], Ty::INT, |d| {
        let unused = d.lambda(&[], |d, _| {
            let one = d.int();
            let one = d.call(h.peek, vec![one]);
            d.call(h.risky, vec![one])
        });
        let (bound, _) = d.bind("f", unused);
        let three = d.int();
        d.block(vec![bound], Some(three))
    });
    answers(w, &h, |made, answers| {
        let waits = Want {
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(h.apply), &waits);
        let given = Want {
            effects: vec![StateRead],
            errors: vec![h.full],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(both), &given);
        let counts = Want {
            effects: vec![DbRead],
            policy_contexts: h.by_me(),
            read: vec![h.crate_, h.sailor],
            errors: vec![h.unauthorized],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(total), &counts);
        answers.is(made.lambda(total, 0), &counts);
        // Nobody calls it, and it is written here.
        let written = Want {
            waits: false,
            ..given
        };
        answers.is(made.unit(shelved), &written);
        answers.is(made.lambda(shelved, 0), &written);
    });
}

/// A pair of functions in a cycle has one answer, whichever comes first, and
/// both have what a third one brings to one of them.
#[test]
fn a_pair_that_calls_itself_has_what_either_does() {
    let (mut w, h) = Harbour::new();
    let busy = w.function("busy", &[], Ty::BOOL, |d| {
        let (count, one) = (d.count(h.tally), d.int());
        d.equal(count, one)
    });
    let (even, odd) = (w.define("even"), w.define("odd"));
    let n = [("n", Ty::INT)];
    for def in [even, odd] {
        let none = ParamDefault::None;
        w.signature(def, &[], &[("n", Ty::INT, none)], Ty::BOOL);
    }
    w.function_at(even, &n, Ty::BOOL, |d| {
        let n = d.param(0);
        d.call(odd, vec![n])
    });
    w.function_at(odd, &n, Ty::BOOL, |d| {
        let (busy, n) = (d.call(busy, Vec::new()), d.param(0));
        let even = d.call(even, vec![n]);
        d.logic(LogicOp::And, busy, even)
    });
    answers(w, &h, |made, answers| {
        let reads = Want {
            effects: vec![DbRead],
            read: vec![h.tally],
            waits: true,
            ..Want::default()
        };
        for def in [busy, even, odd] {
            answers.is(made.unit(def), &reads);
        }
        let order = Order::of(answers.calls);
        let groups: Vec<Vec<Unit>> = order.groups().map(<[Unit]>::to_vec).collect();
        let at = |def| {
            let unit = made.unit(def);
            groups.iter().position(|group| group.contains(&unit))
        };
        assert_eq!(at(even), at(odd));
        assert!(at(busy) < at(even));
    });
}

/// A default runs for the call that leaves the parameter out: neither the
/// function nor another call of it has what the default does (§7.1(2)).
#[test]
fn a_default_belongs_to_the_call_that_needs_it() {
    let (mut w, h) = Harbour::new();
    let sailor = w.row(h.sailor);
    let params = [("label", Ty::STR), ("at", Ty::TIME), ("by", sailor)];
    let (stamp, sites) = w.with_defaults("stamp", &params, 2, Ty::STR, |d| d.param(0));
    w.default(sites[0], Ty::TIME, |d| d.std(h.now, &[], &[], Ty::TIME));
    w.default(sites[1], sailor, |d| d.context(h.me));
    let one = w.function("one", &[], Ty::STR, |d| {
        let label = d.text();
        d.call_without(stamp, vec![label], vec![1, 2])
    });
    let two = w.function("two", &[("at", Ty::TIME), ("k", sailor)], Ty::STR, |d| {
        let label = d.text();
        let (at, by) = (d.param(0), d.param(1));
        d.call(stamp, vec![label, at, by])
    });
    answers(w, &h, |made, answers| {
        let both = Want {
            effects: vec![Time, DbRead],
            contexts: h.by_me(),
            read: vec![h.sailor],
            errors: vec![h.unauthorized],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(one), &both);
        answers.is(made.unit(two), &Want::default());
        answers.is(made.unit(stamp), &Want::default());
    });
}

/// What an entry of the library does is what its manifest says, whatever it is
/// given.
#[test]
fn an_entry_brings_what_its_manifest_says() {
    let (mut w, h) = Harbour::new();
    let today = w.plain("time", "today", &[], Ty::DATE);
    let file = w.plain("std.fs", "read_text", &[Ty::STR], Ty::STR);
    let fetch = w.plain("std.http", "get", &[Ty::STR], Ty::INT);
    let expect = w.plain("test", "expect", &[Ty::BOOL], Ty::VOID);
    let render = w.plain("deferred", "render", &[Ty::HTML], Ty::STR);
    let day = w.function("day", &[], Ty::DATE, |d| d.std(today, &[], &[], Ty::DATE));
    let when = w.function("when", &[], Ty::TIME, |d| d.std(h.now, &[], &[], Ty::TIME));
    let raw = w.function("raw", &[], Ty::STR, |d| {
        let name = d.text();
        d.std(file, &[], &[Give::Value(name)], Ty::STR)
    });
    let ask = w.function("ask", &[], Ty::INT, |d| {
        let url = d.text();
        d.std(fetch, &[], &[Give::Value(url)], Ty::INT)
    });
    let checked = w.function("checked", &[], Ty::VOID, |d| {
        let yes = d.yes();
        let expected = d.std(expect, &[], &[Give::Value(yes)], Ty::VOID);
        d.only(expected)
    });
    let printed = w.function("printed", &[], Ty::STR, |d| {
        let page = d.markup();
        d.std(render, &[], &[Give::Value(page)], Ty::STR)
    });
    answers(w, &h, |made, answers| {
        let is = |def, effects: &[Effect], errors: &[DefId], waits| {
            let want = Want {
                effects: effects.to_vec(),
                errors: errors.to_vec(),
                waits,
                ..Want::default()
            };
            answers.is(made.unit(def), &want);
        };
        // Nobody names a zone, and yet the error stays.
        is(day, &[Time], &[h.invalid], false);
        is(when, &[Time], &[], false);
        is(raw, &[Effect::FsRead], &[h.not_found], true);
        let outside = [h.forbidden, h.timeout, h.upstream];
        is(ask, &[NetRead], &outside, true);
        is(checked, &[], &[], false);
        is(printed, &[], &[], true);
    });
}

/// Whoever calls something of type `(int) -> int` may run any function that is
/// used as a value of that type. One that is only called is not among them
/// (§10.3(4)).
#[test]
fn a_value_may_be_whatever_is_used_as_one() {
    let (mut w, h) = Harbour::new();
    let to_int = w.types().function(&[Ty::INT], Ty::INT);
    let store = w.function("store", &[], to_int, |d| d.function(h.bump));
    let call_store = w.function("call_store", &[], Ty::INT, |d| {
        let store = d.call(store, Vec::new());
        let two = d.int();
        let stored = d.call_value(store, vec![two]);
        d.call(h.peek, vec![stored])
    });
    let made = w.with_manifests();
    let calls = made.calls();
    let answers = Answers::of(&calls, h.forbidden);
    let own = Want {
        effects: vec![StateRead],
        waits: true,
        ..Want::default()
    };
    answers.is(made.unit(call_store), &own);
    let ty = made.program.types.identity(to_int);
    assert_eq!(calls.values(ty), [Doer::Unit(made.unit(h.bump))]);
    assert_eq!(
        answers.answer(Unit::Values(ty)).effects,
        ryo_sig::Effects::NONE
    );
}

/// A program with `run_first(fs)`, which calls the first of a list, and
/// `start`, which gives it a list of what `draw` writes.
fn lists(
    draw: impl FnOnce(&mut Draw<'_>, &Harbour) -> Vec<ExprId>,
) -> (World, Harbour, [DefId; 2]) {
    let (mut w, h) = Harbour::new();
    let to_int = w.types().function(&[Ty::INT], Ty::INT);
    let all = w.types().list(to_int);
    let run_first = w.function("run_first", &[("fs", all)], Ty::INT, |d| {
        let all = d.param(0);
        let first = d.first(all);
        let four = d.int();
        d.call_value(first, vec![four])
    });
    let start = w.function("start", &[], Ty::INT, |d| {
        let all = draw(d, &h);
        let all = d.list(all);
        d.call(run_first, vec![all])
    });
    (w, h, [run_first, start])
}

/// An element of a list is no parameter, so a call of one counts by its type,
/// its errors too.
#[test]
fn a_call_through_an_element_counts_by_its_type() {
    let (w, h, [run_first, start]) = lists(|d, h| {
        let named = [h.bump, h.risky].map(|def| d.function(def));
        let written = d.lambda(&[("n", Ty::INT)], |d, own| {
            let n = d.local(own[0]);
            d.call(h.peek, vec![n])
        });
        vec![named[0], named[1], written]
    });
    answers(w, &h, |made, answers| {
        let any = Want {
            effects: vec![StateRead],
            errors: vec![h.full],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(run_first), &any);
        answers.is(made.unit(start), &any);
    });
}

/// The summary of a type needs what the lambdas of that type do, and not the
/// functions around them: each has its own place in the order.
#[test]
fn a_lambda_comes_before_the_summary_and_that_before_its_users() {
    let (w, h, [run_first, start]) = lists(|d, h| {
        let tally = h.tally;
        vec![d.lambda(&[("n", Ty::INT)], |d, _| d.count(tally))]
    });
    let mut w = w;
    let root = w.function("root", &[], Ty::BOOL, |d| {
        let (one, started) = (d.int(), d.call(start, Vec::new()));
        let peeked = d.call(h.peek, vec![one]);
        d.equal(started, peeked)
    });
    answers(w, &h, |made, answers| {
        let reads = Want {
            effects: vec![DbRead],
            read: vec![h.tally],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(run_first), &reads);
        let both = Want {
            effects: vec![DbRead, StateRead],
            ..reads
        };
        answers.is(made.unit(root), &both);
        let order = Order::of(answers.calls);
        let at = |unit| order.groups().position(|group| group == [unit]);
        let summary = answers.calls.value_types();
        let summary = summary.iter().find(|&&ty| {
            let lambda = Doer::Unit(made.lambda(start, 0));
            answers.calls.values(ty).contains(&lambda)
        });
        let path = [
            made.lambda(start, 0),
            Unit::Values(*summary.expect("the lambda is a value")),
            made.unit(run_first),
            made.unit(start),
            made.unit(root),
        ];
        let path = path.map(at);
        assert!(path.iter().all(Option::is_some), "a group of one: {path:?}");
        assert!(path.is_sorted(), "{path:?}");
    });
}

/// A function that yields itself through another one is one group with its
/// type. To name it does not wait.
#[test]
fn a_summary_that_reaches_itself_has_an_answer() {
    let (mut w, h) = Harbour::new();
    let to_int = w.types().function(&[Ty::INT], Ty::INT);
    let (again, pick) = (w.define("again"), w.define("pick"));
    let none = ParamDefault::None;
    w.signature(again, &[], &[("n", Ty::INT, none)], Ty::INT);
    w.signature(pick, &[], &[], to_int);
    w.function_at(again, &[("n", Ty::INT)], Ty::INT, |d| {
        let (picked, n) = (d.call(pick, Vec::new()), d.param(0));
        d.call_value(picked, vec![n])
    });
    w.function_at(pick, &[], to_int, |d| d.function(again));
    answers(w, &h, |made, answers| {
        let waits = Want {
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(again), &waits);
        answers.is(made.unit(pick), &Want::default());
        let order = Order::of(answers.calls);
        let unit = made.unit(again);
        let group = order.groups().find(|group| group.contains(&unit));
        let group = group.expect("every unit is in one");
        assert_eq!(group.len(), 3);
        assert!(group.contains(&made.unit(pick)));
    });
}

/// A function that comes from somewhere counts by its type where the library
/// is given it, since nobody else says what it does.
#[test]
fn the_library_may_be_given_any_function_of_a_type() {
    let (mut w, h) = Harbour::new();
    let to_int = w.types().function(&[Ty::INT], Ty::INT);
    let (ints, all) = (w.types().list(Ty::INT), w.types().list(to_int));
    let params = [("xs", ints), ("fs", all)];
    let with_first = w.function("with_first", &params, ints, |d| {
        let (xs, fs) = (d.param(0), d.param(1));
        let first = d.first(fs);
        each_mapped(d, xs, first, Ty::INT, Ty::INT)
    });
    let feed = w.function("feed", &[("xs", ints)], ints, |d| {
        let (xs, peek) = (d.param(0), d.function(h.peek));
        let peek = d.list(vec![peek]);
        d.call(with_first, vec![xs, peek])
    });
    answers(w, &h, |made, answers| {
        let any = Want {
            effects: vec![StateRead],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(with_first), &any);
        answers.is(made.unit(feed), &any);
    });
}

/// Each instance of a generic function has its own answer (§5.9(4)): to log
/// markup waits, and to log a number does not.
#[test]
fn an_instance_has_the_answer_of_its_type() {
    let (mut w, h) = Harbour::new();
    let log = log(&mut w);
    let show = w.define("show");
    let own = w.type_param(ParamOwner::Def(show), 0, "T");
    w.signature(show, &["T"], &[("x", own, ParamDefault::None)], own);
    for ty in [Ty::HTML, Ty::INT] {
        w.body(BodyOwner::Def(show), BodyKind::Function, &[ty], ty, |d| {
            d.take(&[("x", ty)]);
            let (text, x) = (d.text(), d.param(0));
            let told = d.std(log, &[ty], &[Give::Value(text), Give::Value(x)], Ty::VOID);
            let (told, x) = (d.stmt(told), d.param(0));
            d.block(vec![told], Some(x))
        });
    }
    let both = w.function("both", &[], Ty::INT, |d| {
        let shown = |d: &mut Draw<'_>, ty, x| {
            let type_args = vec![ty];
            let def = show;
            let callee = Callee::Function { def, type_args };
            d.called(ty, callee, positional(vec![x], ArgParam::Param))
        };
        let page = d.markup();
        let page = shown(d, Ty::HTML, page);
        let one = d.int();
        let one = shown(d, Ty::INT, one);
        let page = d.stmt(page);
        d.block(vec![page], Some(one))
    });
    answers(w, &h, |made, answers| {
        let bodies: Vec<_> = made.program.bodies_of(BodyOwner::Def(show)).collect();
        let waits = [Ty::HTML, Ty::INT].map(|ty| {
            let is_it = |&&body: &&_| made.program.body(body).type_args == [ty];
            let body = *bodies.iter().find(is_it).expect("it has a body");
            answers.answer(Unit::Body(body))
        });
        assert_eq!(waits.clone().map(|one| one.waits), [true, false]);
        assert!(waits.iter().all(|one| one.effects.is_empty()));
        let calls = nodes_where(answers.calls, made.unit(both), |e| {
            matches!(e, ExprKind::Call(_))
        });
        let known = |unit| answers.answer(unit).waits;
        let own = calls.iter().map(|&node| {
            let (Unit::Body(body), node) = (made.unit(both), node) else {
                panic!("a function has a body");
            };
            answers.calls.waits(body, node, &known)
        });
        assert_eq!(own.collect::<Vec<_>>(), [true, false]);
        assert!(answers.answer(made.unit(both)).waits);
    });
}

/// `log.info<T>(message, data?)`.
fn log(w: &mut World) -> EntryRef {
    w.std("std.log", "info", &["T"], |_, own| {
        (
            vec![ParamForm::Value(Ty::STR), ParamForm::Value(own[0])],
            Ty::VOID,
        )
    })
}

/// A default may read the parameters before it, and still belongs to the call.
#[test]
fn a_default_that_reads_an_earlier_parameter() {
    let (mut w, h) = Harbour::new();
    let params = [("n", Ty::INT), ("m", Ty::INT)];
    let (padded, sites) = w.with_defaults("padded", &params, 1, Ty::INT, |d| d.param(1));
    w.default(sites[0], Ty::INT, |d| {
        let name = d.w.p.name("n");
        let span = d.w.span;
        let origin = LocalOrigin::Earlier(0);
        let n = d.b.param(name, Ty::INT, span, origin);
        let n = d.local(n);
        d.call(h.peek, vec![n])
    });
    let pad = w.function("pad", &[], Ty::INT, |d| {
        let three = d.int();
        d.call_without(padded, vec![three], vec![1])
    });
    answers(w, &h, |made, answers| {
        let reads = Want {
            effects: vec![StateRead],
            ..Want::default()
        };
        answers.is(made.unit(pad), &reads);
        answers.is(made.unit(padded), &Want::default());
    });
}

/// The verbs of a client decide the effect (§10.2), and each of its functions
/// can fail and waits.
#[test]
fn the_functions_of_a_client() {
    let (mut w, h) = Harbour::new();
    let defs = [h.latest, h.store, h.report];
    let each = defs.map(|def| {
        w.function("ask", &[], Ty::VOID, |d| {
            let value = if def == h.latest { d.text() } else { d.int() };
            let asked = d.ask(def, vec![value]);
            d.only(asked)
        })
    });
    answers(w, &h, |made, answers| {
        for (def, effect) in each.into_iter().zip([NetRead, NetIdem, NetWrite]) {
            let want = Want {
                effects: vec![effect],
                errors: vec![h.upstream, h.timeout],
                waits: true,
                ..Want::default()
            };
            answers.is(made.unit(def), &want);
        }
    });
}

/// A lambda's own parameter is not one that its caller answers for, so a call
/// of it counts by its type; whoever gives it one names it.
#[test]
fn a_lambda_that_calls_what_it_is_given() {
    for is_peek in [false, true] {
        let (mut w, h) = Harbour::new();
        let to_int = w.types().function(&[Ty::INT], Ty::INT);
        let given = if is_peek { h.peek } else { h.risky };
        let compose = w.function("compose", &[], Ty::INT, |d| {
            let run = d.lambda(&[("g", to_int)], |d, own| {
                let (g, five) = (d.local(own[0]), d.int());
                d.call_value(g, vec![five])
            });
            let (bound, run) = d.bind("run", run);
            let (run, given) = (d.local(run), d.function(given));
            let ran = d.call_value(run, vec![given]);
            d.block(vec![bound], Some(ran))
        });
        answers(w, &h, |made, answers| {
            let mut want = Want {
                errors: vec![h.full],
                waits: true,
                ..Want::default()
            };
            if is_peek {
                want.errors.clear();
                want.effects = vec![StateRead];
            }
            answers.is(made.unit(compose), &want);
            answers.is(made.lambda(compose, 0), &want);
        });
    }
}

/// To read text as a type, and to convert, are nodes without an act: what
/// they throw is theirs.
#[test]
fn reading_and_converting_have_no_act() {
    let (mut w, h) = Harbour::new();
    let read = w.function("read", &[("s", Ty::STR)], Ty::DECIMAL, |d| {
        let text = d.param(0);
        let args = positional(vec![text], ArgParam::Param);
        let n = d.called(Ty::INT, Callee::Parse(Ty::INT), args);
        let args = positional(vec![n], ArgParam::Param);
        d.called(Ty::DECIMAL, Callee::Convert, args)
    });
    answers(w, &h, |made, answers| {
        let calls = answers.calls;
        assert_eq!(acts_of(calls, made.unit(read)), []);
        answers.is(made.unit(read), &Want::default());
    });
}

/// An updating call runs its entry. Its arguments are nodes of their own.
#[test]
fn an_updating_call_runs_its_entry() {
    let (mut w, h) = Harbour::new();
    let ints = w.types().list(Ty::INT);
    let push = w.std("coll", "push", &["T"], |w, own| {
        let list = w.types().list(own[0]);
        (
            vec![ParamForm::Updated(list), ParamForm::Value(own[0])],
            Ty::VOID,
        )
    });
    let grow = w.function("grow", &[("xs", ints)], ints, |d| {
        let xs = d.param(0);
        let (start, ys) = d.variable("ys", xs);
        let one = d.int();
        let one = d.call(h.peek, vec![one]);
        let span = d.w.span;
        let place = Place {
            root: PlaceRoot::Local(ys),
            root_ty: ints,
            steps: Vec::new(),
            root_span: span,
            span,
        };
        let call = Call {
            callee: Callee::Library {
                entry: push,
                type_args: vec![Ty::INT],
                job: None,
                choices: Vec::new(),
            },
            args: vec![Arg {
                param: ArgParam::Param(1),
                label: None,
                value: ArgValue::Expr(one),
            }],
            defaults: Vec::new(),
            form: CallForm::Dot,
            name: span,
        };
        let pushed = d.expr(Ty::VOID, ExprKind::Update { place, call });
        let (pushed, ys) = (d.stmt(pushed), d.local(ys));
        d.block(vec![start, pushed], Some(ys))
    });
    answers(w, &h, |made, answers| {
        let unit = made.unit(grow);
        let reads = Want {
            effects: vec![StateRead],
            ..Want::default()
        };
        answers.is(unit, &reads);
        let calls = answers.calls;
        let update = nodes_where(calls, unit, |e| matches!(e, ExprKind::Update { .. }));
        let Unit::Body(body) = unit else {
            panic!("a function has a body");
        };
        let [Act::Runs(Doer::Entry { entry, .. })] = calls.acts(body, update[0]) else {
            panic!("it runs one entry");
        };
        assert_eq!(*entry, push);
    });
}

/// A step after `?.` counts, whether the value is there or not.
#[test]
fn a_safe_access_counts_what_it_reads() {
    let (mut w, h) = Harbour::new();
    let boat = w.row(h.boat);
    let sailor = w.row(h.sailor);
    let length = w.plain("text", "len", &[Ty::STR], Ty::INT);
    let some = w.types().nullable(Ty::INT);
    let lookup = w.function("lookup", &[("b", boat)], Ty::BOOL, |d| {
        let boat = d.param(0);
        d.call(h.crowded, vec![boat])
    });
    let nick = w.function("nick", &[], some, |d| {
        let subject = d.context(h.caller);
        let name = d.w.p.name("some");
        let span = d.w.span;
        let origin = LocalOrigin::Receiver;
        let receiver = d.b.local(name, sailor, span, origin);
        let nick = d.local(receiver);
        let nick = d.field(nick, "nick", Ty::STR);
        let access = d.std(length, &[], &[Give::Value(nick)], Ty::INT);
        let kind = ExprKind::Safe {
            subject,
            receiver,
            access,
        };
        d.expr(some, kind)
    });
    answers(w, &h, |made, answers| {
        let reads = Want {
            effects: vec![DbRead],
            policy_contexts: h.by_me(),
            read: vec![h.crate_, h.sailor],
            errors: vec![h.unauthorized],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(lookup), &reads);
        let asks = Want {
            effects: vec![DbRead],
            contexts: vec![ContextRef::Def(h.caller), ContextRef::Request],
            read: vec![h.sailor],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(nick), &asks);
    });
}

// ── Entries of the library that need care ──────────────────────────────────

/// To log is no effect. What stands in the text of the line is evaluated by
/// whoever writes it, and no value is not one that takes time to encode.
#[test]
fn a_line_of_the_log() {
    let (mut w, h) = Harbour::new();
    let info = log(&mut w);
    let null = w.types().nullable(Ty::HTML);
    let any_error = w.any_error;
    let error = w.types().declared(any_error, &[]);
    let peeled = w.declare(DeclKind::Error, "Peeled", &[]);
    let part = w.p.name("part");
    w.fill(peeled, &[Field::required(part, Ty::HTML)]);
    let counted = w.function("counted", &[], Ty::VOID, |d| {
        let count = d.count(h.tally);
        let part = TemplatePart::Hole(count);
        let line = Template {
            kind: TemplateKind::Str,
            parts: vec![part],
        };
        let line = d.expr(Ty::STR, ExprKind::Template(line));
        let four = d.int();
        let given = [Give::Value(line), Give::Value(four)];
        let told = d.std(info, &[Ty::INT], &given, Ty::VOID);
        d.only(told)
    });
    let mut each = Vec::new();
    for (ty, waits) in [
        (Ty::HTML, true),
        (Ty::INT, false),
        (null, true),
        (error, true),
    ] {
        let def = w.function("told", &[("x", ty)], Ty::VOID, |d| {
            let (line, x) = (d.text(), d.param(0));
            let given = [Give::Value(line), Give::Value(x)];
            let told = d.std(info, &[ty], &given, Ty::VOID);
            d.only(told)
        });
        each.push((def, waits));
    }
    answers(w, &h, |made, answers| {
        let reads = Want {
            effects: vec![DbRead],
            read: vec![h.tally],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(counted), &reads);
        let unit = made.unit(counted);
        let Unit::Body(body) = unit else {
            panic!("a function has a body");
        };
        let nodes = answers.calls.unit_nodes(unit);
        let waiting = nodes.into_iter().filter(|&node| {
            answers
                .calls
                .waits(body, node, &|unit| answers.answer(unit).waits)
        });
        // The count, and not the line or the call around it.
        assert_eq!(waiting.count(), 1);
        for (def, waits) in each {
            let want = Want {
                waits,
                ..Want::default()
            };
            answers.is(made.unit(def), &want);
        }
    });
}

/// `name { … }` of an entry whose only argument is a block: its place among
/// the parameters of the test program is the first.
fn block_entry(w: &mut World, part: &str, name: &str) -> EntryRef {
    w.std(part, name, &["T"], |w, own| {
        let body = w.types().function(&[], own[0]);
        (vec![ParamForm::Value(body)], own[0])
    })
}

/// Entries that run a block: what they add to it, and what they take away,
/// which is nothing.
#[test]
fn entries_that_run_a_block() {
    let (mut w, h) = Harbour::new();
    let transaction = block_entry(&mut w, "tx", "transaction");
    let retry = block_entry(&mut w, "tx", "retry");
    let nothing = w.thunk(Ty::VOID);
    let once = w.plain("once", "once", &[Ty::STR, nothing], Ty::BOOL);
    let calm = w.function("calm", &[], Ty::INT, |d| {
        let block = d.lambda(&[], |d, _| {
            let one = d.int();
            d.call(h.bump, vec![one])
        });
        d.std(transaction, &[Ty::INT], &[Give::Value(block)], Ty::INT)
    });
    let stubborn = w.function("stubborn", &[], Ty::INT, |d| {
        let block = d.lambda(&[], |d, _| {
            let city = d.text();
            d.ask(h.latest, vec![city])
        });
        d.std(retry, &[Ty::INT], &[Give::Value(block)], Ty::INT)
    });
    let row = w.row(h.tally);
    let first_time = w.function("first_time", &[], Ty::BOOL, |d| {
        let key = d.text();
        let block = d.lambda(&[], |d, _| {
            let one = d.int();
            let one = d.record(&[("n", one)]);
            let made = d.of_table(h.tally, "insert", vec![one], row);
            d.only(made)
        });
        d.std(once, &[], &[Give::Value(key), Give::Value(block)], Ty::BOOL)
    });
    let empty = w.function("empty", &[], Ty::BOOL, |d| {
        let key = d.text();
        let block = d.lambda(&[], |d, _| d.nothing());
        d.std(once, &[], &[Give::Value(key), Give::Value(block)], Ty::BOOL)
    });
    answers(w, &h, |made, answers| {
        let commits = Want {
            errors: vec![h.unavailable],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(calm), &commits);
        assert!(!answers.answer(made.lambda(calm, 0)).waits);
        // The error of the last try comes out.
        let tries = Want {
            effects: vec![NetRead],
            errors: vec![h.upstream, h.timeout],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(stubborn), &tries);
        let writes = Want {
            effects: vec![DbWrite, Time],
            written: vec![h.tally],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(first_time), &writes);
        let keeps = Want {
            effects: vec![DbWrite],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(empty), &keeps);
    });
}

/// Tasks are waited for, whatever they do.
#[test]
fn to_map_in_parallel_waits() {
    let (mut w, h) = Harbour::new();
    let ints = w.types().list(Ty::INT);
    let map = w.std("coll", "parallel_map", &["T", "U"], |w, own| {
        let list = w.types().list(own[0]);
        let body = w.types().function(&[own[0]], own[1]);
        let made = w.types().list(own[1]);
        (vec![ParamForm::Value(list), ParamForm::Value(body)], made)
    });
    let doubled = w.function("doubled", &[("xs", ints)], ints, |d| {
        let xs = d.param(0);
        let twice = d.lambda(&[("x", Ty::INT)], |d, own| d.local(own[0]));
        let given = [Give::Value(xs), Give::Value(twice)];
        d.std(map, &[Ty::INT, Ty::INT], &given, ints)
    });
    answers(w, &h, |made, answers| {
        let waits = Want {
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(doubled), &waits);
        answers.is(made.lambda(doubled, 0), &Want::default());
    });
}

/// To supply a context is not to read it. A policy inside reads it still, as
/// far as a walk can say that does not know what is supplied (§12.7(5)).
#[test]
fn a_context_that_is_supplied_is_not_read() {
    let (mut w, h) = Harbour::new();
    let sailor = w.row(h.sailor);
    let boat = w.row(h.boat);
    let id = w.types().id(boat);
    let with_context = w.std("context", "with_context", &["T"], |w, own| {
        let body = w.types().function(&[], own[0]);
        (vec![ParamForm::ContextRest, ParamForm::Value(body)], own[0])
    });
    let supplied = |w: &mut World, name, inner: &dyn Fn(&mut Draw<'_>) -> ExprId| {
        w.function(name, &[("k", sailor), ("b", id)], Ty::INT, |d| {
            let block = d.lambda(&[], |d, _| inner(d));
            let k = d.param(0);
            let given = [Give::Context(h.me, k), Give::Value(block)];
            d.std(with_context, &[Ty::INT], &given, Ty::INT)
        })
    };
    let bare = supplied(&mut w, "bare", &|d| d.int());
    let seen = supplied(&mut w, "seen", &|d| {
        let id = d.param(1);
        let boat = d.of_table(h.boat, "get", vec![id], boat);
        d.crates_of(boat, h.crate_)
    });
    answers(w, &h, |made, answers| {
        answers.is(made.unit(bare), &Want::default());
        let reads = Want {
            effects: vec![DbRead],
            policy_contexts: h.by_here(),
            read: vec![h.boat, h.crate_, h.sailor],
            errors: vec![h.unauthorized],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(seen), &reads);
    });
}

/// An atom is read and written without waiting, and to update one is to write
/// it (§10.2).
#[test]
fn an_atom_never_waits() {
    let (mut w, h) = Harbour::new();
    let set = w.std("turns_app", "set", &["T"], |w, own| {
        let atom = w.types().declared(h.atom, own);
        (
            vec![ParamForm::Value(atom), ParamForm::Value(own[0])],
            Ty::VOID,
        )
    });
    let update = w.std("turns_app", "update", &["T"], |w, own| {
        let atom = w.types().declared(h.atom, own);
        let next = w.types().function(own, own[0]);
        (vec![ParamForm::Value(atom), ParamForm::Value(next)], own[0])
    });
    let tick = w.function("tick", &[], Ty::INT, |d| {
        let (seen, one) = (d.constant(h.seen), d.int());
        let given = [Give::Value(seen), Give::Value(one)];
        let set = d.std(set, &[Ty::INT], &given, Ty::VOID);
        let set = d.stmt(set);
        let seen = d.constant(h.seen);
        let next = d.lambda(&[("n", Ty::INT)], |d, own| {
            let n = d.local(own[0]);
            d.call(h.bump, vec![n])
        });
        let given = [Give::Value(seen), Give::Value(next)];
        let updated = d.std(update, &[Ty::INT], &given, Ty::INT);
        d.block(vec![set], Some(updated))
    });
    answers(w, &h, |made, answers| {
        let writes = Want {
            effects: vec![StateWrite],
            ..Want::default()
        };
        answers.is(made.unit(tick), &writes);
    });
}

/// What goes out of the program has the effect of its kind, and a handler of
/// an event is not run by whoever tells it.
#[test]
fn what_is_told_and_sent() {
    let (mut w, h) = Harbour::new();
    let emit = w.std("events", "emit", &["T"], |_, own| {
        (vec![ParamForm::Value(own[0])], Ty::VOID)
    });
    let mail = [Ty::STR, Ty::STR, Ty::HTML];
    let queue = w.plain("std.mail", "queue", &mail, Ty::VOID);
    let send = w.plain("std.mail", "send", &mail, Ty::VOID);
    let told = w.record("Told", &[("n", Ty::INT)]);
    let tell = w.function("tell", &[], Ty::VOID, |d| {
        let one = d.int();
        let told = d.record_as(told, &[("n", one)], Vec::new());
        let ty = d.ty(told);
        let emitted = d.std(emit, &[ty], &[Give::Value(told)], Ty::VOID);
        d.only(emitted)
    });
    let post = |w: &mut World, entry| {
        w.function("post", &[], Ty::VOID, |d| {
            let (to, subject, page) = (d.text(), d.text(), d.markup());
            let given = [to, subject, page].map(Give::Value);
            let sent = d.std(entry, &[], &given, Ty::VOID);
            d.only(sent)
        })
    };
    let (queued, sent) = (post(&mut w, queue), post(&mut w, send));
    answers(w, &h, |made, answers| {
        let is = |def, effect: Effect, errors: &[DefId]| {
            let want = Want {
                effects: vec![effect],
                errors: errors.to_vec(),
                waits: true,
                ..Want::default()
            };
            answers.is(made.unit(def), &want);
        };
        is(tell, Emit, &[]);
        is(queued, Emit, &[]);
        is(sent, NetWrite, &[h.upstream]);
    });
}

// ── Records, texts and what is read out of them ────────────────────────────

/// A record whose fields all have a default: `who` reads a context, `at` the
/// clock, and `n` is a literal.
fn visit(w: &mut World, h: &Harbour) -> Ty {
    let def = w.declare(DeclKind::Record, "Visit", &[]);
    let sailor = w.id_of(h.sailor);
    let all = [("who", sailor), ("at", Ty::TIME), ("n", Ty::INT)];
    let mut fields = Vec::new();
    let mut sites = Vec::new();
    for (name, ty) in all {
        let kind = SiteKind::FieldDefault {
            case: None,
            field: w.p.name(name),
        };
        let site = w.p.site(def, kind, w.span);
        fields.push(super::world::defaulted(w.types(), name, ty, site, &[]));
        sites.push(site);
    }
    w.fill(def, &fields);
    w.default(sites[0], sailor, |d| {
        let me = d.context(h.me);
        d.id_of_row(me)
    });
    w.default(sites[1], Ty::TIME, |d| d.std(h.now, &[], &[], Ty::TIME));
    w.default(sites[2], Ty::INT, |d| d.int());
    w.types().declared(def, &[])
}

/// What a value of `Visit` needs that has neither `who` nor `at`.
fn of_visit(h: &Harbour) -> Want {
    Want {
        effects: vec![Time, DbRead],
        contexts: h.by_me(),
        read: vec![h.sailor],
        errors: vec![h.unauthorized],
        waits: true,
        ..Want::default()
    }
}

/// Whoever makes a value runs the default of each field that it leaves out,
/// however it is made: by a literal, a constructor, or a value of a smaller
/// type (§5.4, §5.11).
#[test]
fn a_value_runs_the_defaults_of_its_own_type() {
    let (mut w, h) = Harbour::new();
    let visit = visit(&mut w, &h);
    let sailor = w.id_of(h.sailor);
    let fresh = w.function("fresh", &[], visit, |d| {
        let three = d.int();
        d.record_as(visit, &[("n", three)], vec![0, 1])
    });
    let params = [("k", sailor), ("t", Ty::TIME)];
    let given = w.function("given", &params, visit, |d| {
        let (who, at) = (d.param(0), d.param(1));
        d.record_as(visit, &[("who", who), ("at", at)], vec![2])
    });
    let named = w.function("named", &[("t", Ty::TIME)], visit, |d| {
        let args = vec![Arg {
            param: ArgParam::Param(1),
            label: Some(d.w.name("at")),
            value: ArgValue::Expr(d.param(0)),
        }];
        d.called_without(visit, Callee::Record(visit), args, vec![0, 2])
    });
    let n = Field::required(w.p.name("n"), Ty::INT);
    let only_n = w.types().record(&[n]);
    let widened = w.function("widened", &[("p", only_n)], visit, |d| {
        let operand = d.param(0);
        let conversion = Conversion::Record {
            dropped: Vec::new(),
            filled: ["who", "at"].map(|name| d.w.p.name(name)).to_vec(),
        };
        let kind = ExprKind::Convert {
            operand,
            conversion,
        };
        d.expr(visit, kind)
    });
    let params = [("v", visit), ("t", Ty::TIME)];
    let redated = w.function("redated", &params, visit, |d| {
        let (v, at) = (d.param(0), d.param(1));
        let at = RecordEntry::Field {
            name: d.w.name("at"),
            value: at,
        };
        let entries = vec![RecordEntry::Spread(v), at];
        let defaults = Vec::new();
        d.expr(visit, ExprKind::Record { entries, defaults })
    });
    let lost = w.types().declared(h.lost, &[]);
    let hurt = w.function("hurt", &[], lost, |d| {
        let by = d.text();
        d.error(h.lost, vec![by], vec![1])
    });
    answers(w, &h, |made, answers| {
        answers.is(made.unit(fresh), &of_visit(&h));
        answers.is(made.unit(widened), &of_visit(&h));
        let who = Want {
            effects: vec![DbRead],
            ..of_visit(&h)
        };
        answers.is(made.unit(named), &who);
        answers.is(made.unit(given), &Want::default());
        answers.is(made.unit(redated), &Want::default());
        let at = Want {
            effects: vec![Time],
            ..Want::default()
        };
        answers.is(made.unit(hurt), &at);
    });
}

/// Text that is read as a type has the defaults of its fields run by whoever
/// reads it: any of them may be missing there (§24.4(1)).
#[test]
fn to_decode_runs_the_defaults() {
    let (mut w, h) = Harbour::new();
    let visit = visit(&mut w, &h);
    let parse = w.plain("json", "parse_json", &[Ty::STR], Ty::JSON);
    let decode = w.std("json", "decode", &["T"], |_, own| {
        (vec![ParamForm::Value(Ty::JSON), ParamForm::Type(0)], own[0])
    });
    let from_text = w.function("from_text", &[("s", Ty::STR)], visit, |d| {
        let text = d.param(0);
        let json = d.std(parse, &[], &[Give::Value(text)], Ty::JSON);
        d.std(
            decode,
            &[visit],
            &[Give::Value(json), Give::Type(visit)],
            visit,
        )
    });
    answers(w, &h, |made, answers| {
        let want = Want {
            errors: vec![h.unauthorized, h.invalid],
            ..of_visit(&h)
        };
        answers.is(made.unit(from_text), &want);
    });
}

/// A form that nobody has filled in shows what its fields default to, so whoever
/// makes one runs these defaults. One that is made of a value shows that value,
/// and nothing for a field which that lacks (§15.2).
#[test]
fn an_empty_form_runs_the_defaults() {
    let (mut w, h) = Harbour::new();
    let visit = visit(&mut w, &h);
    let form = w.types().declared(h.form, &[visit]);
    let empty = w.std("forms", "Form.empty", &["T"], |w, own| {
        let form = w.types().declared(h.form, own);
        (vec![ParamForm::Type(0)], form)
    });
    let of = w.std("forms", "Form.of", &["T", "V"], |w, own| {
        let form = w.types().declared(h.form, &own[..1]);
        (vec![ParamForm::Type(0), ParamForm::Value(own[1])], form)
    });
    let blank = w.function("blank", &[], form, |d| {
        d.std(empty, &[visit], &[Give::Type(visit)], form)
    });
    let filled = w.function("filled", &[], form, |d| {
        let three = d.int();
        let value = d.record(&[("n", three)]);
        let given = [Give::Type(visit), Give::Value(value)];
        let from = d.ty(value);
        d.std(of, &[visit, from], &given, form)
    });
    answers(w, &h, |made, answers| {
        answers.is(made.unit(blank), &of_visit(&h));
        answers.is(made.unit(filled), &Want::default());
    });
}

/// A literal with holes and markup do nothing by themselves, and what is in a
/// hole is evaluated here.
#[test]
fn what_is_in_a_hole_is_evaluated_here() {
    let (mut w, h) = Harbour::new();
    let boat = w.row(h.boat);
    let words = w.function("words", &[("b", boat)], Ty::STR, |d| {
        let boat = d.param(0);
        let count = d.crates_of(boat, h.crate_);
        d.expr(Ty::STR, text_of(TemplateKind::Str, count))
    });
    let sql = w.sql;
    let sql = w.types().declared(sql, &[]);
    let build = w.function("build", &[("n", Ty::INT)], sql, |d| {
        let n = d.param(0);
        d.expr(sql, text_of(TemplateKind::Sql, n))
    });
    let row = w.function("Row", &[("b", boat)], Ty::HTML, |d| {
        let boat = d.param(0);
        let count = d.crates_of(boat, h.crate_);
        d.element(vec![count])
    });
    answers(w, &h, |made, answers| {
        let counts = Want {
            effects: vec![DbRead],
            policy_contexts: h.by_me(),
            read: vec![h.crate_, h.sailor],
            errors: vec![h.unauthorized],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(words), &counts);
        answers.is(made.unit(row), &counts);
        answers.is(made.unit(build), &Want::default());
    });
}

fn text_of(kind: TemplateKind, hole: ExprId) -> ExprKind {
    let parts = vec![TemplatePart::Hole(hole)];
    ExprKind::Template(Template { kind, parts })
}

/// The initialiser of a `let` runs once, at the start (§11.2): who reads the
/// `let` has nothing of it.
#[test]
fn to_read_a_constant_is_nothing() {
    let (mut w, h) = Harbour::new();
    let env = w.plain("config", "env", &[Ty::STR], Ty::STR);
    let city = w.constant("city", Ty::STR, |d| {
        let name = d.text();
        d.std(env, &[], &[Give::Value(name)], Ty::STR)
    });
    let read = w.function("read", &[], Ty::STR, |d| d.constant(city));
    answers(w, &h, |made, answers| {
        answers.is(made.unit(read), &Want::default());
        let asks = Want {
            effects: vec![Effect::Env],
            ..Want::default()
        };
        answers.is(made.unit(city), &asks);
    });
}

// ── Markup ─────────────────────────────────────────────────────────────────

/// A tag of a component is a call: what stands between the tags belongs to
/// whoever writes it, and an attribute that is left out runs its default.
#[test]
fn a_tag_is_a_call() {
    let (mut w, h) = Harbour::new();
    let sailor = w.row(h.sailor);
    let params = [("title", Ty::STR), ("children", Ty::HTML)];
    let shell = w.function("Shell", &params, Ty::HTML, |d| {
        let (title, children) = (d.param(0), d.param(1));
        d.element(vec![title, children])
    });
    let board = w.function("Board", &[], Ty::HTML, |d| {
        let title = d.context(h.tide);
        let count = d.count(h.tally);
        let children = d.element(vec![count]);
        d.call(shell, vec![title, children])
    });
    let params = [("by", sailor)];
    let (badge, sites) = w.with_defaults("Badge", &params, 1, Ty::HTML, |d| d.markup());
    w.default(sites[0], sailor, |d| d.context(h.me));
    let corner = w.function("Corner", &[], Ty::HTML, |d| {
        let badge = d.call_without(badge, Vec::new(), vec![0]);
        d.element(vec![badge])
    });
    answers(w, &h, |made, answers| {
        answers.is(made.unit(shell), &Want::default());
        let shows = Want {
            effects: vec![DbRead],
            contexts: h.by_tide(),
            read: vec![h.tally],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(board), &shows);
        answers.is(made.unit(badge), &Want::default());
        let asks = Want {
            effects: vec![DbRead],
            contexts: h.by_me(),
            read: vec![h.sailor],
            errors: vec![h.unauthorized],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(corner), &asks);
    });
}

/// A deferred component is named by the page, so the page has all that it
/// does but the waiting; the fallback and the arguments are evaluated here.
#[test]
fn a_page_with_a_deferred_part() {
    let (mut w, h) = Harbour::new();
    let boat = w.row(h.boat);
    let slow = w.function("Slow", &[("b", boat)], Ty::HTML, |d| {
        let boat = d.param(0);
        let count = d.crates_of(boat, h.crate_);
        d.element(vec![count])
    });
    let front = w.function("Front", &[("b", boat)], Ty::HTML, |d| {
        let boat = d.param(0);
        deferred(d, slow, &[("b", boat)])
    });
    let later = w.function("Later", &[("n", Ty::INT)], Ty::HTML, |d| d.markup());
    let edge = w.function("Edge", &[], Ty::HTML, |d| {
        let one = d.int();
        let n = d.call(h.peek, vec![one]);
        let count = d.count(h.tally);
        let fallback = d.element(vec![count]);
        deferred(d, later, &[("n", n), ("fallback", fallback)])
    });
    // The part is sent later, with policies on, so it has them here too.
    let hidden = w.function("Hidden", &[("b", boat)], Ty::HTML, |d| {
        d.sudo(|d| {
            let boat = d.param(0);
            deferred(d, slow, &[("b", boat)])
        })
    });
    answers(w, &h, |made, answers| {
        let shows = Want {
            effects: vec![DbRead],
            policy_contexts: h.by_me(),
            read: vec![h.crate_, h.sailor],
            errors: vec![h.unauthorized],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(slow), &shows);
        let names = Want {
            waits: false,
            ..shows
        };
        answers.is(made.unit(front), &names);
        answers.is(made.unit(hidden), &names);
        let own = Want {
            effects: vec![StateRead, DbRead],
            read: vec![h.tally],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(edge), &own);
    });
}

/// What a tag leaves out of a deferred component has its default there, as in
/// a call of the component (§7.1(2), §10.3(2), §14.7(1)).
#[test]
fn a_deferred_component_brings_the_defaults_that_it_is_not_given() {
    let (mut w, h) = Harbour::new();
    let sailor = w.row(h.sailor);
    let params = [("by", sailor)];
    let (badge, sites) = w.with_defaults("Badge", &params, 1, Ty::HTML, |d| d.markup());
    w.default(sites[0], sailor, |d| d.context(h.me));
    let called = w.function("Called", &[], Ty::HTML, |d| {
        d.call_without(badge, Vec::new(), vec![0])
    });
    let page = w.function("Page", &[], Ty::HTML, |d| deferred(d, badge, &[]));
    answers(w, &h, |made, all| {
        let of = |def| all.answer(made.unit(def)).contexts;
        assert_eq!(of(called), h.by_me().into_iter().collect());
        assert_eq!(of(page), of(called));
    });
}

/// `of` and `fallback` belong to the tag, and nothing keeps a component from
/// having parameters of these names (§2.5). Such a parameter gets nothing from the
/// tag, so its default runs (§14.7(1)).
#[test]
fn the_attributes_of_the_tag_itself_are_given_to_no_parameter() {
    let (mut w, h) = Harbour::new();
    let sailor = w.row(h.sailor);
    let mut pages = Vec::new();
    for name in ["by", "of", "fallback"] {
        let params = [(name, sailor)];
        let (badge, sites) = w.with_defaults("Badge", &params, 1, Ty::HTML, |d| d.markup());
        w.default(sites[0], sailor, |d| d.context(h.me));
        for has_fallback in [false, true] {
            let page = w.function("Page", &[], Ty::HTML, |d| {
                let fallback = has_fallback.then(|| ("fallback", d.markup()));
                deferred(d, badge, fallback.as_slice())
            });
            pages.push((name, has_fallback, page));
        }
    }
    answers(w, &h, |made, all| {
        let me = h.by_me().into_iter().collect();
        for (name, has_fallback, page) in pages {
            let found = all.answer(made.unit(page)).contexts;
            assert_eq!(found, me, "{name}, with a fallback: {has_fallback}");
        }
    });
}

/// Such a default may run when the part does, which is after the block around
/// the tag, so a `sudo` there does not switch off the policies that it meets
/// (§14.7(1), §21.5(1)).
#[test]
fn a_sudo_around_a_deferred_component_does_not_reach_its_defaults() {
    let (mut w, h) = Harbour::new();
    let params = [("n", Ty::INT)];
    let (badge, sites) = w.with_defaults("Badge", &params, 1, Ty::HTML, |d| d.markup());
    w.default(sites[0], Ty::INT, |d| d.count(h.boat));
    let given = w.function("Given", &[], Ty::HTML, |d| {
        d.sudo(|d| {
            let n = d.count(h.boat);
            deferred(d, badge, &[("n", n)])
        })
    });
    let left_out = w.function("LeftOut", &[], Ty::HTML, |d| {
        d.sudo(|d| deferred(d, badge, &[]))
    });
    answers(w, &h, |made, answers| {
        answers.is(made.unit(given), &counts(&h, false));
        answers.is(made.unit(left_out), &counts(&h, true));
    });
}

// ── Tables ─────────────────────────────────────────────────────────────────

/// Reads of a table with a policy: the contexts of the policy are the
/// reader's, and a policy that hides rows refuses nothing.
#[test]
fn to_read_a_table() {
    let (mut w, h) = Harbour::new();
    let boat = w.row(h.boat);
    let id = w.types().id(boat);
    let some_boat = w.types().nullable(boat);
    let tally = w.row(h.tally);
    let some_tally = w.types().nullable(tally);
    let tally_id = w.types().id(tally);
    let count = w.function("count", &[], Ty::INT, |d| d.count(h.boat));
    let get = w.function("get", &[("i", id)], boat, |d| {
        let id = d.param(0);
        d.of_table(h.boat, "get", vec![id], boat)
    });
    let find = w.function("find", &[("i", id)], some_boat, |d| {
        let id = d.param(0);
        d.of_table(h.boat, "find", vec![id], some_boat)
    });
    let bare = w.function("bare", &[("i", tally_id)], some_tally, |d| {
        let id = d.param(0);
        d.of_table(h.tally, "find", vec![id], some_tally)
    });
    let names = w.function("Names", &[], Ty::HTML, |d| {
        let all = d.query(h.boat);
        let local = {
            let name = d.w.p.name("b");
            let span = d.w.span;
            d.b.local(name, boat, span, LocalOrigin::For)
        };
        let label = d.local(local);
        let label = d.field(label, "label", Ty::STR);
        let body = d.element(vec![label]);
        let kind = ExprKind::For {
            over: Over::Query(all),
            names: vec![local],
            body,
            yields: true,
        };
        let all = d.w.types().list(Ty::HTML);
        let all = d.expr(all, kind);
        d.element(vec![all])
    });
    let ids = w.function("ids", &[("s", Ty::STR)], id, |d| {
        let text = d.param(0);
        d.of_table(h.boat, "id", vec![text], id)
    });
    answers(w, &h, |made, answers| {
        let reads = Want {
            effects: vec![DbRead],
            policy_contexts: h.by_here(),
            read: vec![h.boat, h.sailor],
            errors: vec![h.unauthorized],
            waits: true,
            ..Want::default()
        };
        for def in [count, get, find, names] {
            answers.is(made.unit(def), &reads);
        }
        let own = Want {
            effects: vec![DbRead],
            read: vec![h.tally],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(bare), &own);
        // It makes an id of a text, and asks nobody.
        answers.is(made.unit(ids), &Want::default());
    });
}

/// A query is built in one function and sent in another: whoever does either
/// has the contexts of its policy, and only the second reads and waits.
#[test]
fn a_query_that_is_sent_elsewhere() {
    let (mut w, h) = Harbour::new();
    let boat = w.row(h.boat);
    let boats = w.types().query(boat);
    let north = w.function("north", &[], boats, |d| d.query(h.boat));
    let size = w.function("size", &[("q", boats)], Ty::INT, |d| {
        let all = d.param(0);
        d.of_value(all, "count", Vec::new(), Ty::INT)
    });
    let norths = w.function("norths", &[], Ty::INT, |d| {
        let north = d.call(north, Vec::new());
        d.call(size, vec![north])
    });
    answers(w, &h, |made, answers| {
        let all = Want {
            effects: vec![DbRead],
            policy_contexts: h.by_here(),
            read: vec![h.boat, h.sailor],
            errors: vec![h.unauthorized],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(norths), &all);
        assert!(!answers.answer(made.unit(north)).waits);
        let north = answers.answer(made.unit(north));
        assert!(north.read.contains(&h.boat));
        assert_eq!(north.policy_contexts, h.by_here().into_iter().collect());
        let size = answers.answer(made.unit(size));
        assert!(size.waits && size.effects.contains(DbRead));
        assert_eq!(size.policy_contexts, h.by_here().into_iter().collect());
    });
}

/// What a write needs besides its effect: the columns that it leaves out have
/// their defaults run, the policy may refuse, and a row gets a key that is made
/// of the time.
#[test]
fn to_insert_a_row() {
    let (mut w, h) = Harbour::new();
    let (boat, tally, sailor) = (w.row(h.boat), w.row(h.tally), w.row(h.sailor));
    let port = w.id_of(h.port);
    let add = w.function("add", &[], boat, |d| {
        let label = d.text();
        let new = d.record(&[("label", label)]);
        d.of_table(h.boat, "insert", vec![new], boat)
    });
    let params = [("p", port), ("t", Ty::TIME)];
    let copy = w.function("copy", &params, boat, |d| {
        let (port, label, made) = (d.param(0), d.text(), d.param(1));
        let new = d.record(&[("port", port), ("label", label), ("made", made)]);
        d.of_table(h.boat, "insert", vec![new], boat)
    });
    let note = w.function("note", &[], tally, |d| {
        let n = d.int();
        let new = d.record(&[("n", n)]);
        d.of_table(h.tally, "insert", vec![new], tally)
    });
    let hire = w.function("hire", &[("p", port)], sailor, |d| {
        let (nick, port) = (d.text(), d.param(0));
        let new = d.record(&[("nick", nick), ("port", port)]);
        d.of_table(h.sailor, "insert", vec![new], sailor)
    });
    let stock = w.function("stock", &[], Ty::INT, |d| {
        let label = d.text();
        let new = d.record(&[("label", label)]);
        let all = d.list(vec![new]);
        d.of_table(h.boat, "insert_many", vec![all], Ty::INT)
    });
    let params = [("p", port), ("t", Ty::TIME)];
    let put = w.function("put", &params, boat, |d| {
        let (port, label, made) = (d.param(0), d.text(), d.param(1));
        let new = d.record(&[("port", port), ("label", label), ("made", made)]);
        let key = d.lambda(&[("b", boat)], |d, own| {
            let row = d.local(own[0]);
            d.field(row, "label", Ty::STR)
        });
        d.of_table(h.boat, "upsert", vec![new, key], boat)
    });
    let seed = w.function("seed", &[], boat, |d| {
        d.sudo(|d| {
            let label = d.text();
            let new = d.record(&[("label", label)]);
            d.of_table(h.boat, "insert", vec![new], boat)
        })
    });
    answers(w, &h, |made, answers| {
        let adds = Want {
            effects: vec![DbWrite, Time, DbRead],
            contexts: h.by_here(),
            policy_contexts: h.by_here(),
            read: vec![h.sailor],
            written: vec![h.boat],
            errors: vec![h.forbidden, h.unauthorized],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(add), &adds);
        answers.is(made.unit(stock), &adds);
        let gives = Want {
            contexts: Vec::new(),
            ..adds.clone()
        };
        answers.is(made.unit(copy), &gives);
        answers.is(made.unit(put), &gives);
        // Only what the policy reads is off, not what a default does.
        let seeds = Want {
            policy_contexts: Vec::new(),
            errors: vec![h.unauthorized],
            ..adds
        };
        answers.is(made.unit(seed), &seeds);
        let bare = |written| Want {
            effects: vec![DbWrite, Time],
            written: vec![written],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(note), &bare(h.tally));
        answers.is(made.unit(hire), &bare(h.sailor));
    });
}

/// How long a list has to be says nothing about which columns its rows give
/// (§17.5).
#[test]
fn a_list_that_is_refined_gives_the_same_columns() {
    let (mut w, h) = Harbour::new();
    let port = w.id_of(h.port);
    let fields = [("port", port), ("label", Ty::STR), ("made", Ty::TIME)];
    let fields = fields.map(|(name, ty)| Field::required(w.p.name(name), ty));
    let new = w.types().record(&fields);
    let plain = w.types().list(new);
    let some = Condition::Count {
        low: Some(1),
        high: Some(100),
        inclusive: true,
    };
    let refined = w.types().refined(plain, &[some]);
    let [plain, refined] = [plain, refined].map(|all| {
        w.function("stock", &[("all", all)], Ty::INT, |d| {
            let all = d.param(0);
            d.of_table(h.boat, "insert_many", vec![all], Ty::INT)
        })
    });
    answers(w, &h, |made, answers| {
        let answer = answers.answer(made.unit(refined));
        assert_eq!(answer.contexts, [].into());
        assert_eq!(answer, answers.answer(made.unit(plain)));
        answers.are_in_the_slots(made, &[refined, plain].map(|def| made.unit(def)));
    });
}

/// Changes to rows. The one row that is meant may be refused, and rows that
/// are chosen by a query and deleted are passed over (§21.2).
#[test]
fn to_change_and_delete_rows() {
    let (mut w, h) = Harbour::new();
    let (crate_, boat, check) = (w.row(h.crate_), w.row(h.boat), w.row(h.check));
    let crates = w.types().query(crate_);
    let sailor = w.row(h.sailor);
    let row = |w: &mut World, ty: Ty, name: &'static str| {
        w.function(name, &[("r", ty)], ty, |d| {
            let row = d.param(0);
            let done = if name == "delete" {
                d.of_value(row, name, Vec::new(), Ty::VOID)
            } else {
                let n = d.int();
                let new = d.record(&[("grams", n)]);
                d.of_value(row, name, vec![new], ty)
            };
            let row = d.param(0);
            let done = d.stmt(done);
            d.block(vec![done], Some(row))
        })
    };
    let feed = row(&mut w, crate_, "update");
    let close = row(&mut w, boat, "delete");
    let wipe = row(&mut w, check, "delete");
    let promote = w.function("promote", &[("s", sailor)], sailor, |d| {
        let (sailor_, chief) = (d.param(0), d.yes());
        let new = d.record(&[("chief", chief)]);
        d.of_value(sailor_, "update", vec![new], sailor)
    });
    let all = |w: &mut World, name: &'static str| {
        w.function(name, &[("q", crates)], Ty::INT, |d| {
            let all = d.param(0);
            let mut args = Vec::new();
            if name == "update" {
                let n = d.int();
                args.push(d.record(&[("stage", n)]));
            }
            d.of_value(all, name, args, Ty::INT)
        })
    };
    let (cap, sweep) = (all(&mut w, "update"), all(&mut w, "delete"));
    answers(w, &h, |made, answers| {
        let writes = Want {
            effects: vec![DbWrite, DbRead],
            policy_contexts: h.by_me(),
            read: vec![h.sailor],
            written: vec![h.crate_],
            errors: vec![h.forbidden, h.unauthorized],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(feed), &writes);
        // The query was named where it was built, and is read there.
        answers.is(made.unit(cap), &writes);
        let passes = Want {
            errors: vec![h.unauthorized],
            ..writes.clone()
        };
        answers.is(made.unit(sweep), &passes);
        // Its rows, and those of the tables that go with it or let go of it.
        let closes = Want {
            policy_contexts: h.by_here(),
            written: vec![h.boat, h.crate_, h.check, h.spot, h.remark],
            ..writes
        };
        answers.is(made.unit(close), &closes);
        let wipes = Want {
            effects: vec![DbWrite],
            policy_contexts: h.by_tide(),
            written: vec![h.check, h.spot],
            errors: vec![h.forbidden],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(wipe), &wipes);
        let promotes = Want {
            effects: vec![DbWrite],
            written: vec![h.sailor],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(promote), &promotes);
        let calls = answers.calls;
        // A seal needs its crate, two steps from the boat.
        let restricted = [h.boat, h.crate_, h.check, h.tally];
        let restricted = restricted.map(|table| calls.deletion(table).is_restricted);
        assert_eq!(restricted, [true, true, false, false]);
    });
}

/// A projection does nothing itself. What it takes from other tables is read
/// with it, and a relation that must lead to a row refuses where the row may
/// not be seen (§18.6).
#[test]
fn projections() {
    let (mut w, h) = Harbour::new();
    let (crate_, boat) = (w.row(h.crate_), w.row(h.boat));
    let crate_id = w.types().id(crate_);
    let some_boat = w.types().nullable(boat);
    let crates = w.types().query(crate_);
    let one = |w: &mut World, name, ty, draw: &dyn Fn(&mut Draw<'_>) -> ExprId| {
        w.function(name, &[("b", ty)], Ty::VOID, |d| {
            let value = draw(d);
            let value = d.stmt(value);
            d.block(vec![value], None)
        })
    };
    let plain = one(&mut w, "plain", boat, &|d| {
        let boat = d.param(0);
        d.projected(boat, |d, it| {
            let it = d.local(it);
            vec![("label", d.field(it, "label", Ty::STR))]
        })
    });
    let deep = one(&mut w, "deep", boat, &|d| {
        let boat = d.param(0);
        d.projected(boat, |d, it| {
            let label = d.local(it);
            let label = d.field(label, "label", Ty::STR);
            let own = d.local(it);
            let own = d.relation(own, "crates", crates);
            let own = d.projected(own, |d, it| {
                let it = d.local(it);
                vec![("grams", d.field(it, "grams", Ty::INT))]
            });
            vec![("label", label), ("crates", own)]
        })
    });
    let by_id = one(&mut w, "by_id", Ty::INT, &|d| {
        let all = d.query(h.seal);
        let all = d.projected(all, |d, it| {
            let it = d.local(it);
            vec![("crate", d.field(it, "crate", crate_id))]
        });
        all_of(d, all)
    });
    let by_row = one(&mut w, "by_row", Ty::INT, &|d| {
        let all = d.query(h.seal);
        let all = d.projected(all, |d, it| {
            let it = d.local(it);
            let own = d.relation(it, "crate", crate_);
            let own = d.projected(own, |d, it| {
                let it = d.local(it);
                vec![("stage", d.field(it, "stage", Ty::INT))]
            });
            vec![("crate", own)]
        });
        all_of(d, all)
    });
    let by_some = one(&mut w, "by_some", Ty::INT, &|d| {
        let all = d.query(h.remark);
        let all = d.projected(all, |d, it| {
            let it = d.local(it);
            let own = d.relation(it, "boat", some_boat);
            let own = d.projected(own, |d, it| {
                let it = d.local(it);
                vec![("label", d.field(it, "label", Ty::STR))]
            });
            vec![("boat", own)]
        });
        all_of(d, all)
    });
    answers(w, &h, |made, answers| {
        answers.is(made.unit(plain), &Want::default());
        let reads = |read: &[DefId], contexts: Vec<ContextRef>, errors: &[DefId]| Want {
            effects: vec![DbRead],
            policy_contexts: contexts,
            read: read.to_vec(),
            errors: errors.to_vec(),
            waits: true,
            ..Want::default()
        };
        let want = reads(&[h.crate_, h.sailor], h.by_me(), &[h.unauthorized]);
        answers.is(made.unit(deep), &want);
        answers.is(made.unit(by_id), &reads(&[h.seal], Vec::new(), &[]));
        let both = [h.forbidden, h.unauthorized];
        let want = reads(&[h.seal, h.crate_, h.sailor], h.by_me(), &both);
        answers.is(made.unit(by_row), &want);
        let read = [h.remark, h.boat, h.sailor];
        let want = reads(&read, h.by_here(), &[h.unauthorized]);
        answers.is(made.unit(by_some), &want);
    });
}

/// `query.all()`.
fn all_of(d: &mut Draw<'_>, query: ExprId) -> ExprId {
    let TyKind::Query(row) = d.w.p.types().kind(d.ty(query)) else {
        panic!("it is no query");
    };
    let rows = d.w.types().list(row);
    d.of_value(query, "all", Vec::new(), rows)
}

/// What decides about rows belongs to the statement: a relation in it, a
/// function that is named in it, and what the program computes for it first.
#[test]
fn conditions() {
    let (mut w, h) = Harbour::new();
    let (seal, crate_, tally) = (w.row(h.seal), w.row(h.crate_), w.row(h.tally));
    let boat = w.row(h.boat);
    let chosen =
        |w: &mut World, table: DefId, row: Ty, draw: &dyn Fn(&mut Draw<'_>, ExprId) -> ExprId| {
            let rows = w.types().query(row);
            w.function("chosen", &[], Ty::INT, |d| {
                let condition = d.lambda(&[("r", row)], |d, own| {
                    let row = d.local(own[0]);
                    draw(d, row)
                });
                let all = d.of_table(table, "where", vec![condition], rows);
                d.of_value(all, "count", Vec::new(), Ty::INT)
            })
        };
    let heavy = chosen(&mut w, h.seal, seal, &|d, row| {
        let own = d.relation(row, "crate", crate_);
        let (grams, n) = (d.field(own, "grams", Ty::INT), d.int());
        d.equal(grams, n)
    });
    let full = chosen(&mut w, h.boat, boat, &|d, row| {
        let crates = d.w.types().query(crate_);
        let own = d.relation(row, "crates", crates);
        d.of_value(own, "exists", Vec::new(), Ty::BOOL)
    });
    let mine = chosen(&mut w, h.tally, tally, &|d, row| {
        let (n, one) = (d.field(row, "n", Ty::INT), d.int());
        let peeked = d.call(h.peek, vec![one]);
        let left = d.equal(n, peeked);
        let me = d.context(h.me);
        let chief = d.field(me, "chief", Ty::BOOL);
        d.logic(LogicOp::Or, left, chief)
    });
    let is_heavy = w.function("is_heavy", &[("c", crate_)], Ty::BOOL, |d| {
        let row = d.param(0);
        let (grams, n) = (d.field(row, "grams", Ty::INT), d.int());
        d.equal(grams, n)
    });
    let rows = w.types().query(crate_);
    let heavies = w.function("heavies", &[], Ty::INT, |d| {
        let named = d.function(is_heavy);
        let all = d.of_table(h.crate_, "where", vec![named], rows);
        d.of_value(all, "count", Vec::new(), Ty::INT)
    });
    answers(w, &h, |made, answers| {
        let reads = |read: &[DefId], policies: Vec<ContextRef>, errors: &[DefId]| Want {
            effects: vec![DbRead],
            policy_contexts: policies,
            read: read.to_vec(),
            errors: errors.to_vec(),
            waits: true,
            ..Want::default()
        };
        let both = [h.forbidden, h.unauthorized];
        let want = reads(&[h.seal, h.crate_, h.sailor], h.by_me(), &both);
        answers.is(made.unit(heavy), &want);
        let read = [h.boat, h.crate_, h.sailor];
        let want = reads(&read, h.by_here(), &[h.unauthorized]);
        answers.is(made.unit(full), &want);
        let want = Want {
            effects: vec![DbRead, StateRead],
            contexts: h.by_me(),
            ..reads(&[h.tally, h.sailor], Vec::new(), &[h.unauthorized])
        };
        answers.is(made.unit(mine), &want);
        let want = reads(&[h.crate_, h.sailor], h.by_me(), &[h.unauthorized]);
        answers.is(made.unit(heavies), &want);
    });
}

/// To build a query runs nothing (§18.1(1)), whatever is in it: a relation, the
/// projection of one, or a count of the rows that belong to each row (§18.3(3),
/// §18.6). So the start of a program may build one (§11.2(1)).
#[test]
fn to_build_a_query_does_nothing() {
    let (mut w, h) = Harbour::new();
    let (port, sailor) = (w.row(h.port), w.row(h.sailor));
    let (ports, sailors) = (w.types().query(port), w.types().query(sailor));
    let some_sailor = w.types().nullable(sailor);
    let title = |d: &mut Draw<'_>, it| {
        let it = d.local(it);
        let port = d.relation(it, "port", port);
        d.field(port, "title", Ty::STR)
    };
    let build = |w: &mut World, name, draw: &dyn Fn(&mut Draw<'_>) -> ExprId| {
        let def = w.function("build", &[], Ty::VOID, |d| {
            let query = draw(d);
            let query = d.stmt(query);
            d.block(vec![query], None)
        });
        (name, def)
    };
    let all = [
        build(&mut w, "a relation in a condition", &|d| {
            let is_it = d.lambda(&[("s", sailor)], |d, own| {
                let (title, text) = (title(d, own[0]), d.text());
                d.equal(title, text)
            });
            d.of_table(h.sailor, "where", vec![is_it], sailors)
        }),
        build(&mut w, "a relation in a projection", &|d| {
            let all = d.query(h.sailor);
            d.projected(all, |d, it| vec![("title", title(d, it))])
        }),
        build(&mut w, "a projection of rows", &|d| {
            let all = d.query(h.port);
            d.projected(all, |d, it| {
                let it = d.local(it);
                let own = d.relation(it, "sailors", sailors);
                let own = d.projected(own, |d, it| {
                    let it = d.local(it);
                    vec![("nick", d.field(it, "nick", Ty::STR))]
                });
                vec![("sailors", own)]
            })
        }),
        build(&mut w, "a projection of a row", &|d| {
            let all = d.query(h.sailor);
            d.projected(all, |d, it| {
                let it = d.local(it);
                let own = d.relation(it, "port", port);
                let own = d.projected(own, |d, it| {
                    let it = d.local(it);
                    vec![("title", d.field(it, "title", Ty::STR))]
                });
                vec![("port", own)]
            })
        }),
        build(&mut w, "a count in a projection", &|d| {
            let all = d.query(h.port);
            d.projected(all, |d, it| {
                let it = d.local(it);
                let own = d.relation(it, "sailors", sailors);
                vec![("n", d.of_value(own, "count", Vec::new(), Ty::INT))]
            })
        }),
        build(&mut w, "a projection behind a `?.`", &|d| {
            let all = d.query(h.sailor);
            d.projected(all, |d, it| {
                let it = d.local(it);
                let mentor = d.relation(it, "mentor", some_sailor);
                let own = d.guarded(mentor, |d, mentor| {
                    let own = d.relation(mentor, "port", port);
                    d.projected(own, |d, it| {
                        let it = d.local(it);
                        vec![("title", d.field(it, "title", Ty::STR))]
                    })
                });
                vec![("port", own)]
            })
        }),
        build(&mut w, "a count behind a `?.`", &|d| {
            let is_it = d.lambda(&[("s", sailor)], |d, own| {
                let it = d.local(own[0]);
                let mentor = d.relation(it, "mentor", some_sailor);
                let count = d.guarded(mentor, |d, mentor| {
                    let own = d.relation(mentor, "port", port);
                    let own = d.relation(own, "sailors", sailors);
                    d.of_value(own, "count", Vec::new(), Ty::INT)
                });
                let one = d.int();
                let one = d.nullable(one);
                d.equal(count, one)
            });
            d.of_table(h.sailor, "where", vec![is_it], sailors)
        }),
        build(&mut w, "a count of the rows of a row of many", &|d| {
            let all = d.query(h.port);
            d.projected(all, |d, it| {
                let it = d.local(it);
                let own = d.relation(it, "sailors", sailors);
                let own = d.projected(own, |d, it| {
                    let it = d.local(it);
                    let port = d.relation(it, "port", port);
                    let port = d.projected(port, |d, it| {
                        let it = d.local(it);
                        let own = d.relation(it, "sailors", sailors);
                        vec![("n", d.of_value(own, "count", Vec::new(), Ty::INT))]
                    });
                    vec![("port", port)]
                });
                vec![("sailors", own)]
            })
        }),
        build(&mut w, "a count in a condition", &|d| {
            let is_it = d.lambda(&[("p", port)], |d, own| {
                let it = d.local(own[0]);
                let own = d.relation(it, "sailors", sailors);
                d.of_value(own, "exists", Vec::new(), Ty::BOOL)
            });
            d.of_table(h.port, "where", vec![is_it], ports)
        }),
    ];
    answers(w, &h, |made, answers| {
        let wrong: Vec<_> = all
            .iter()
            .map(|&(name, def)| (name, answers.answer(made.unit(def))))
            .filter(|(_, answer)| answer.waits || !answer.effects.is_empty())
            .map(|(name, answer)| (name, answer.effects, answer.waits))
            .collect();
        assert_eq!(wrong, []);
        answers.are_in_the_slots(made, &all.map(|(_, def)| made.unit(def)));
    });
}

/// The way from the row to a part of its statement may be long: it goes on
/// behind a test for `null`, an operation and a projection.
#[test]
fn a_part_is_known_however_far_it_is_from_its_row() {
    let (mut w, h) = Harbour::new();
    let (port, sailor) = (w.row(h.port), w.row(h.sailor));
    let sailors = w.types().query(sailor);
    let some_sailor = w.types().nullable(sailor);
    let build = |w: &mut World, name, draw: &dyn Fn(&mut Draw<'_>) -> ExprId| {
        let def = w.function("build", &[], Ty::VOID, |d| {
            let query = draw(d);
            let query = d.stmt(query);
            d.block(vec![query], None)
        });
        (name, def)
    };
    let count = |d: &mut Draw<'_>, own| d.of_value(own, "count", Vec::new(), Ty::INT);
    let all = [
        build(&mut w, "a test for `null`", &|d| {
            let is_it = d.lambda(&[("s", sailor)], |d, own| {
                let it = d.local(own[0]);
                let mentor = d.relation(it, "mentor", some_sailor);
                let mentor = d.narrowed(mentor);
                let own = d.relation(mentor, "port", port);
                let own = d.relation(own, "sailors", sailors);
                let (n, one) = (count(d, own), d.int());
                d.equal(n, one)
            });
            d.of_table(h.sailor, "where", vec![is_it], sailors)
        }),
        build(&mut w, "an operation", &|d| {
            let all = d.query(h.port);
            d.projected(all, |d, it| {
                let it = d.local(it);
                let own = d.relation(it, "sailors", sailors);
                let is_it = d.lambda(&[("s", sailor)], |d, _| d.yes());
                let own = d.of_value(own, "where", vec![is_it], sailors);
                vec![("n", count(d, own))]
            })
        }),
        build(&mut w, "a projection", &|d| {
            let all = d.query(h.port);
            d.projected(all, |d, it| {
                let it = d.local(it);
                let own = d.relation(it, "sailors", sailors);
                let own = d.projected(own, |d, it| {
                    let it = d.local(it);
                    vec![("nick", d.field(it, "nick", Ty::STR))]
                });
                vec![("n", count(d, own))]
            })
        }),
    ];
    answers(w, &h, |made, answers| {
        for (name, def) in all {
            let answer = answers.answer(made.unit(def));
            assert!(answer.effects.is_empty() && !answer.waits, "{name}");
        }
    });
}

/// What starts at a row that the program has is no part of the statement around
/// it: it is sent by itself, from a condition (§18.3(3)) and from a projection
/// of that row (§18.6(6)).
#[test]
fn what_starts_at_a_row_at_hand_is_sent_by_itself() {
    let (mut w, h) = Harbour::new();
    let (port, sailor) = (w.row(h.port), w.row(h.sailor));
    let (ports, sailors) = (w.types().query(port), w.types().query(sailor));
    let count = |d: &mut Draw<'_>, port| {
        let own = d.relation(port, "sailors", sailors);
        d.of_value(own, "count", Vec::new(), Ty::INT)
    };
    let one = |w: &mut World, of, draw: &dyn Fn(&mut Draw<'_>, ExprId) -> ExprId| {
        w.function("one", &[("x", of)], Ty::VOID, |d| {
            let row = d.param(0);
            let value = draw(d, row);
            let value = d.stmt(value);
            d.block(vec![value], None)
        })
    };
    let two = w.types().list(port);
    let all = [
        // A function that somebody else runs has rows at hand as well.
        one(&mut w, two, &|d, ports| {
            let of_each = d.lambda(&[("p", port)], |d, own| {
                let port = d.local(own[0]);
                count(d, port)
            });
            let map = d.w.map();
            let ints = d.w.types().list(Ty::INT);
            d.library(map, vec![port, Ty::INT], vec![ports, of_each], ints)
        }),
        one(&mut w, port, &|d, port_at_hand| {
            let is_it = d.lambda(&[("p", port)], |d, _| {
                let (n, one) = (count(d, port_at_hand), d.int());
                d.equal(n, one)
            });
            d.of_table(h.port, "where", vec![is_it], ports)
        }),
        one(&mut w, port, &|d, port| {
            d.projected(port, |d, it| {
                let it = d.local(it);
                vec![("n", count(d, it))]
            })
        }),
        one(&mut w, sailor, &|d, sailor| {
            d.projected(sailor, |d, it| {
                let it = d.local(it);
                let own = d.relation(it, "port", port);
                let own = d.projected(own, |d, it| {
                    let it = d.local(it);
                    vec![("title", d.field(it, "title", Ty::STR))]
                });
                vec![("port", own)]
            })
        }),
    ];
    answers(w, &h, |made, answers| {
        for def in all {
            let answer = answers.answer(made.unit(def));
            assert_eq!(answer.effects, ryo_sig::Effects::NONE.with(DbRead));
            assert!(answer.waits);
        }
        // The slots do not say that a condition can wait (§18.3(3)).
        let projections = [all[0], all[2], all[3]].map(|def| made.unit(def));
        answers.are_in_the_slots(made, &projections);
    });
}

/// The changes of an `update` are a part of it as well, with whatever they ask
/// about the stored row (§18.9(2)).
#[test]
fn what_an_update_asks_of_the_row_is_a_part_of_it() {
    let (mut w, h) = Harbour::new();
    let (tally, port, sailor) = (w.row(h.tally), w.row(h.port), w.row(h.sailor));
    let _ = tally;
    let sailors = w.types().query(sailor);
    let renamed = w.function("renamed", &[("p", port)], port, |d| {
        let row = d.param(0);
        let name = d.w.p.name("it");
        let origin = LocalOrigin::It(ItRole::StoredRow);
        let it = d.b.local(name, port, d.w.span, origin);
        let (own, old) = (d.local(it), d.local(it));
        let own = d.relation(own, "sailors", sailors);
        let has_any = d.of_value(own, "exists", Vec::new(), Ty::BOOL);
        let (new, old) = (d.text(), d.field(old, "title", Ty::STR));
        let title = d.choose(has_any, new, old);
        let changes = d.record(&[("title", title)]);
        let kind = ExprKind::Operation {
            subject: Subject::Value(row),
            name: d.w.name("update"),
            args: positional(vec![changes], ArgParam::Position),
            it: Some(it),
        };
        d.expr(port, kind)
    });
    answers(w, &h, |made, answers| {
        let want = Want {
            effects: vec![DbWrite],
            read: vec![h.sailor],
            written: vec![h.port],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(renamed), &want);
        answers.are_in_the_slots(made, &[made.unit(renamed)]);
    });
}

/// The name of a function brings what the function does (§10.3(2)), in a
/// condition too: there it counts the rows of a row at hand, whatever the
/// statement makes of that.
#[test]
fn a_function_that_is_named_in_a_condition_counts_as_it_is() {
    let (mut w, h) = Harbour::new();
    let (port, sailor) = (w.row(h.port), w.row(h.sailor));
    let (ports, sailors) = (w.types().query(port), w.types().query(sailor));
    let is_busy = w.function("is_busy", &[("p", port)], Ty::BOOL, |d| {
        let port = d.param(0);
        let own = d.relation(port, "sailors", sailors);
        d.of_value(own, "exists", Vec::new(), Ty::BOOL)
    });
    let named = w.function("named", &[], ports, |d| {
        let is_busy = d.function(is_busy);
        d.of_table(h.port, "where", vec![is_busy], ports)
    });
    let called = w.function("called", &[], ports, |d| {
        let is_it = d.lambda(&[("p", port)], |d, own| {
            let row = d.local(own[0]);
            d.call(is_busy, vec![row])
        });
        d.of_table(h.port, "where", vec![is_it], ports)
    });
    answers(w, &h, |made, answers| {
        let want = Want {
            effects: vec![DbRead],
            read: vec![h.port, h.sailor],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(named), &want);
        answers.is(made.unit(called), &want);
    });
}

/// Every operation that sends a query reads (§18.7), and a loop over a query
/// sends it.
#[test]
fn the_other_ways_to_send_a_query() {
    let (mut w, h) = Harbour::new();
    let tally = w.row(h.tally);
    let some = w.types().nullable(tally);
    let rows = w.types().list(tally);
    let batches = w.p.types_mut().stream(rows);
    let all = w.types().query(tally);
    let each = [
        ("first", some),
        ("one", tally),
        ("page", rows),
        ("batches", batches),
    ];
    let each = each
        .map(|(name, ty)| w.function(name, &[], ty, |d| d.of_table(h.tally, name, Vec::new(), ty)));
    let set = w.std("turns_app", "set", &["T"], |w, own| {
        let atom = w.types().declared(h.atom, own);
        (
            vec![ParamForm::Value(atom), ParamForm::Value(own[0])],
            Ty::VOID,
        )
    });
    let ints = w.types().list(Ty::INT);
    let params = [("xs", ints), ("q", all)];
    let loops = w.function("loops", &params, Ty::VOID, |d| {
        let (xs, all) = (d.param(0), d.param(1));
        let first = d.each_of(Over::List(xs), Ty::INT);
        let second = d.each_with(Over::Query(all), tally, |d, row| {
            let (seen, row) = (d.constant(h.seen), d.local(row));
            let n = d.field(row, "n", Ty::INT);
            let given = [Give::Value(seen), Give::Value(n)];
            let set = d.std(set, &[Ty::INT], &given, Ty::VOID);
            d.only(set)
        });
        d.all(vec![first, second])
    });
    answers(w, &h, |made, answers| {
        for def in each {
            let answer = answers.answer(made.unit(def));
            assert_eq!(answer.effects, ryo_sig::Effects::NONE.with(DbRead));
            assert_eq!(answer.read, [h.tally].into());
        }
        for def in &each[..3] {
            assert!(answers.answer(made.unit(*def)).waits);
        }
        let reads = Want {
            effects: vec![DbRead, StateWrite],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(loops), &reads);
    });
}

/// The policy of a table that is reached inside a policy has no act of its
/// own, since the condition alone decides. Its table is read.
#[test]
fn a_policy_that_reaches_another_table() {
    let (mut w, h) = Harbour::new();
    let count = w.function("count", &[], Ty::INT, |d| d.count(h.spot));
    answers(w, &h, |made, answers| {
        let reads = Want {
            effects: vec![DbRead],
            read: vec![h.spot, h.check],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(count), &reads);
    });
}

/// The same row by row: what a policy asks about the rows that belong to its
/// row is a part of whatever statement the policy goes with, so the policy does
/// nothing itself (§21.1(1)).
#[test]
fn a_policy_that_asks_about_other_rows_does_nothing() {
    let (mut w, h) = Harbour::new();
    let [club, member] = w.tables(["Club", "Member"]);
    let club_row = w.row(club);
    let many = [("members", member, Back::By("club"))];
    let sites = w.has(club, &[col("title", Ty::STR)], &many, &[PolicyAction::Read]);
    w.has(member, &[col("club", club_row)], &[], &[]);
    let members = w.row(member);
    let members = w.types().query(members);
    w.policy(club, sites.policies[0], |d, it| {
        let own = d.relation(it, "members", members);
        d.of_value(own, "exists", Vec::new(), Ty::BOOL)
    });
    answers(w, &h, |made, answers| {
        let asks = Want {
            read: vec![member],
            ..Want::default()
        };
        let policy = Unit::Body(made.site(sites.policies[0]));
        answers.is(policy, &asks);
        answers.are_in_the_slots(made, &[policy]);
    });
}

// ── Streams ────────────────────────────────────────────────────────────────

/// The entries for streams, and the handle that a producer sends to.
#[derive(Clone, Copy)]
struct Streams {
    sink: DefId,
    make: EntryRef,
    send: EntryRef,
    map: EntryRef,
    collect: EntryRef,
}

fn streams(w: &mut World, sink: DefId) -> Streams {
    let make = w.std("stream", "stream", &["T"], |w, own| {
        let sink = w.types().declared(sink, own);
        let block = w.types().function(&[sink], Ty::VOID);
        let made = w.types().stream(own[0]);
        (vec![ParamForm::Type(0), ParamForm::Value(block)], made)
    });
    let send = w.std("streams", "send", &["T"], |w, own| {
        let sink = w.types().declared(sink, own);
        (
            vec![ParamForm::Value(sink), ParamForm::Value(own[0])],
            Ty::VOID,
        )
    });
    let map = w.std("streams", "map", &["T", "U"], |w, own| {
        let (from, to) = (w.types().stream(own[0]), w.types().stream(own[1]));
        let function = w.types().function(&[own[0]], own[1]);
        (vec![ParamForm::Value(from), ParamForm::Value(function)], to)
    });
    let collect = w.std("streams", "collect", &["T"], |w, own| {
        let (from, to) = (w.types().stream(own[0]), w.types().list(own[0]));
        (vec![ParamForm::Value(from)], to)
    });
    Streams {
        sink,
        make,
        send,
        map,
        collect,
    }
}

impl Streams {
    /// `stream(int) { out => out.send(…) }`.
    fn of(self, d: &mut Draw<'_>, draw: impl FnOnce(&mut Draw<'_>) -> ExprId) -> ExprId {
        let sink = d.w.types().declared(self.sink, &[Ty::INT]);
        let block = d.lambda(&[("out", sink)], |d, own| {
            let (out, value) = (d.local(own[0]), draw(d));
            let given = [Give::Value(out), Give::Value(value)];
            let sent = d.std(self.send, &[Ty::INT], &given, Ty::VOID);
            d.only(sent)
        });
        let ty = d.w.types().stream(Ty::INT);
        let given = [Give::Type(Ty::INT), Give::Value(block)];
        d.std(self.make, &[Ty::INT], &given, ty)
    }

    /// `subject.map(x => …)`.
    fn mapped(
        self,
        d: &mut Draw<'_>,
        subject: ExprId,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> ExprId {
        let function = d.lambda(&[("x", Ty::INT)], |d, _| draw(d));
        let ty = d.w.types().stream(Ty::INT);
        let given = [Give::Value(subject), Give::Value(function)];
        d.std(self.map, &[Ty::INT, Ty::INT], &given, ty)
    }
}

/// Whoever makes a stream has what its producer does, errors included, and
/// whoever reads one only waits (§16.2).
#[test]
fn a_stream_belongs_to_its_maker() {
    let (mut w, h) = Harbour::new();
    let streams = streams(&mut w, h.sink);
    let ints = w.types().stream(Ty::INT);
    let list = w.types().list(Ty::INT);
    let counts = w.function("counts", &[], ints, |d| streams.of(d, |d| d.count(h.boat)));
    let cold = w.function("cold", &[], ints, |d| {
        streams.of(d, |d| {
            let one = d.int();
            d.call(h.risky, vec![one])
        })
    });
    let drain = w.function("drain", &[("s", ints)], Ty::VOID, |d| {
        let all = d.param(0);
        let read = d.each_of(Over::Stream(all), Ty::INT);
        d.only(read)
    });
    let all_counts = w.function("all_counts", &[], Ty::VOID, |d| {
        let counts = d.call(counts, Vec::new());
        let read = d.call(drain, vec![counts]);
        d.only(read)
    });
    let doubled = w.function("doubled", &[("s", ints)], list, |d| {
        let all = d.param(0);
        let doubled = streams.mapped(d, all, |d| d.count(h.tally));
        d.std(streams.collect, &[Ty::INT], &[Give::Value(doubled)], list)
    });
    answers(w, &h, |made, answers| {
        let reads = Want {
            effects: vec![DbRead],
            policy_contexts: h.by_here(),
            read: vec![h.boat, h.sailor],
            errors: vec![h.unauthorized],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(counts), &reads);
        answers.is(made.unit(all_counts), &reads);
        let throws = Want {
            errors: vec![h.full],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(cold), &throws);
        let waits = Want {
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(drain), &waits);
        let counted = Want {
            effects: vec![DbRead],
            read: vec![h.tally],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(doubled), &counted);
    });
}

// ── What policies see: `sudo` ──────────────────────────────────────────────

/// `after_commit` and `after_response`.
fn later(w: &mut World) -> [EntryRef; 2] {
    let nothing = w.thunk(Ty::VOID);
    ["after_commit", "after_response"].map(|name| w.plain("held", name, &[nothing], Ty::VOID))
}

/// `count` of the boats, whose policy is met; and what a body has that only
/// does that, with the policy on or off.
fn counts(h: &Harbour, is_on: bool) -> Want {
    let mut want = Want {
        effects: vec![DbRead],
        read: vec![h.boat],
        waits: true,
        ..Want::default()
    };
    if is_on {
        want.policy_contexts = h.by_here();
        want.read.push(h.sailor);
        want.errors = vec![h.unauthorized];
    }
    want
}

/// Policies are off for what the block itself sends: the operations written in
/// it, in a lambda that ends before it does, and in a function
/// that it names or calls (§21.5(1)).
#[test]
fn what_runs_inside_sudo_has_no_policy() {
    let (mut w, h) = Harbour::new();
    let sailor = w.row(h.sailor);
    let boats = w.id_of(h.boat);
    let boat = w.row(h.boat);
    let (ids, texts) = (w.types().list(boats), w.types().list(Ty::STR));
    let map = w.map();
    let sudo = w.runner("sudo", "sudo");
    let load = w.function("load", &[], Ty::INT, |d| d.count(h.boat));
    let label_of = w.function("label_of", &[("i", boats)], Ty::STR, |d| {
        let id = d.param(0);
        let boat = d.of_table(h.boat, "get", vec![id], boat);
        d.field(boat, "label", Ty::STR)
    });
    let every = w.function("every", &[("i", boats)], Ty::INT, |d| {
        d.sudo(|d| {
            let id = d.param(0);
            let boat = d.of_table(h.boat, "get", vec![id], boat);
            d.crates_of(boat, h.crate_)
        })
    });
    let passed = w.function("passed", &[], Ty::INT, |d| {
        let load = d.function(load);
        d.std(sudo, &[Ty::INT], &[Give::Value(load)], Ty::INT)
    });
    let called = w.function("called", &[], Ty::INT, |d| {
        d.sudo(|d| d.call(load, Vec::new()))
    });
    let named = w.function("named", &[("ids", ids)], texts, |d| {
        d.sudo(|d| {
            let (ids, label_of) = (d.param(0), d.function(label_of));
            let given = [Give::Value(ids), Give::Value(label_of)];
            d.std(map, &[boats, Ty::STR], &given, texts)
        })
    });
    let written = w.function("written", &[("ids", ids)], texts, |d| {
        d.sudo(|d| {
            let ids = d.param(0);
            let label = d.lambda(&[("i", boats)], |d, own| {
                let id = d.local(own[0]);
                let boat = d.of_table(h.boat, "get", vec![id], boat);
                d.field(boat, "label", Ty::STR)
            });
            let given = [Give::Value(ids), Give::Value(label)];
            d.std(map, &[boats, Ty::STR], &given, texts)
        })
    });
    let split = w.function("split", &[], Ty::INT, |d| {
        d.sudo(|d| {
            let count = d.count(h.boat);
            let (both, parts) = d.parallel(&[count]);
            let count = d.local(parts[0]);
            d.block(vec![both], Some(count))
        })
    });
    let tide = w.function("tided", &[("s", sailor)], Ty::INT, |d| {
        d.sudo(|d| {
            let tide = d.context(h.tide);
            let tide = d.stmt(tide);
            let count = d.call(load, Vec::new());
            d.block(vec![tide], Some(count))
        })
    });
    answers(w, &h, |made, answers| {
        let own = counts(&h, false);
        for def in [passed, named, written, split] {
            let answer = answers.answer(made.unit(def));
            assert_eq!(answer.policy_contexts, [].into());
            assert_eq!(answer.contexts, [].into());
            assert!(answer.waits && answer.read.contains(&h.boat));
        }
        answers.is(made.unit(written), &own);
        answers.is(made.unit(split), &own);
        let two = Want {
            read: vec![h.boat, h.crate_],
            ..own
        };
        answers.is(made.unit(every), &two);
        assert_eq!(answers.answer(made.unit(called)).policy_contexts, [].into());
        // What the function reads by itself stays.
        let tided = answers.answer(made.unit(tide));
        assert_eq!(tided.contexts, h.by_tide().into_iter().collect());
        assert_eq!(tided.policy_contexts, [].into());
        answers.is(made.unit(load), &counts(&h, true));
    });
}

/// What outlives the block has its policies: work for later, a stream of a
/// producer or of rows, a function that leaves, a lambda that nobody can say
/// when it is called, and a query that is sent outside.
#[test]
fn what_outlives_sudo_has_its_policies() {
    let (mut w, h) = Harbour::new();
    let streams = streams(&mut w, h.sink);
    let [after_commit, after_response] = later(&mut w);
    let ints = w.types().stream(Ty::INT);
    let boat = w.row(h.boat);
    let boats = w.types().query(boat);
    let counter = w.types().function(&[], Ty::INT);
    let nothing = w.thunk(Ty::VOID);
    let postpone = w.function("postpone", &[("f", nothing)], Ty::VOID, |d| {
        let given = d.param(0);
        let later = d.std(after_commit, &[], &[Give::Value(given)], Ty::VOID);
        d.only(later)
    });
    let count_only = |d: &mut Draw<'_>| {
        d.lambda(&[], |d, _| {
            let count = d.count(h.boat);
            d.only(count)
        })
    };
    let made_later = [after_commit, after_response].map(|entry| {
        w.function("later", &[], Ty::VOID, |d| {
            let block = d.sudo(|d| {
                let block = count_only(d);
                d.std(entry, &[], &[Give::Value(block)], Ty::VOID)
            });
            d.only(block)
        })
    });
    let stream = w.function("stream", &[], ints, |d| {
        d.sudo(|d| streams.of(d, |d| d.count(h.boat)))
    });
    let kept = w.function("kept", &[("s", ints)], ints, |d| {
        d.sudo(|d| {
            let all = d.param(0);
            streams.mapped(d, all, |d| d.count(h.boat))
        })
    });
    let hidden = w.function("hidden", &[], counter, |d| {
        d.sudo(|d| d.lambda(&[], |d, _| d.count(h.boat)))
    });
    let handed = w.function("handed", &[], Ty::INT, |d| {
        d.sudo(|d| {
            let one = d.int();
            let count = d.lambda(&[("n", Ty::INT)], |d, _| d.count(h.boat));
            d.call(h.apply, vec![one, count])
        })
    });
    let sly = w.function("sly", &[], Ty::VOID, |d| {
        let block = d.sudo(|d| {
            let block = count_only(d);
            d.call(postpone, vec![block])
        });
        d.only(block)
    });
    let leak = w.function("leak", &[], Ty::INT, |d| {
        let query = d.sudo(|d| d.query(h.boat));
        let (bound, query) = d.bind("q", query);
        let query = d.local(query);
        let count = d.of_value(query, "count", Vec::new(), Ty::INT);
        d.block(vec![bound], Some(count))
    });
    let rows = w.types().list(boat);
    let batches = w.types().stream(rows);
    let read_later = w.function("read_later", &[], batches, |d| {
        d.sudo(|d| {
            let ten = d.int();
            d.of_table(h.boat, "batches", vec![ten], batches)
        })
    });
    let inward = w.function("inward", &[("q", boats)], Ty::INT, |d| {
        d.sudo(|d| {
            let query = d.param(0);
            d.of_value(query, "count", Vec::new(), Ty::INT)
        })
    });
    answers(w, &h, |made, answers| {
        let on = counts(&h, true);
        for (n, def) in made_later.into_iter().enumerate() {
            let mut want = on.clone();
            want.errors.clear();
            let slot = if n == 0 {
                &mut want.after_commit
            } else {
                &mut want.after_response
            };
            slot.append(&mut want.effects);
            answers.is(made.unit(def), &want);
        }
        for def in [stream, kept, handed, sly, leak, read_later] {
            answers.is(made.unit(def), &on);
        }
        let sent_later = [stream, leak, read_later].map(|def| made.unit(def));
        answers.are_in_the_slots(made, &sent_later);
        assert_eq!(
            answers.answer(made.unit(hidden)).policy_contexts,
            h.by_here().into_iter().collect()
        );
        let bare = Want {
            read: Vec::new(),
            ..counts(&h, false)
        };
        answers.is(made.unit(inward), &bare);
    });
}

// ── Work for later, branches, handlers ─────────────────────────────────────

/// Work for later has effects of its own and no errors, whoever calls the
/// function that asked for it. Its contexts and tables are everybody's.
#[test]
fn work_for_later() {
    let (mut w, h) = Harbour::new();
    let [after_commit, after_response] = later(&mut w);
    let booked = w.function("booked", &[], Ty::VOID, |d| {
        let block = d.lambda(&[], |d, _| {
            let me = d.context(h.me);
            let me = d.stmt(me);
            let one = d.int();
            let sent = d.ask(h.report, vec![one]);
            d.block(vec![me], Some(sent))
        });
        let later = d.std(after_commit, &[], &[Give::Value(block)], Ty::VOID);
        d.only(later)
    });
    let outer = w.function("outer", &[], Ty::VOID, |d| {
        let booked = d.call(booked, Vec::new());
        d.only(booked)
    });
    let ping = w.function("ping", &[], Ty::VOID, |d| {
        let one = d.int();
        let sent = d.ask(h.report, vec![one]);
        d.only(sent)
    });
    let hook = w.function("hook", &[], Ty::VOID, |d| {
        let calls = [after_commit, after_response].map(|entry| {
            let ping = d.function(ping);
            d.std(entry, &[], &[Give::Value(ping)], Ty::VOID)
        });
        d.all(calls.to_vec())
    });
    let nested = w.function("nested", &[], Ty::VOID, |d| {
        let block = d.lambda(&[], |d, _| {
            let inner = d.lambda(&[], |d, _| {
                let count = d.count(h.boat);
                let sent = d.ask(h.report, vec![count]);
                d.only(sent)
            });
            let inner = d.std(after_commit, &[], &[Give::Value(inner)], Ty::VOID);
            d.only(inner)
        });
        let later = d.std(after_response, &[], &[Give::Value(block)], Ty::VOID);
        d.only(later)
    });
    // To catch what the block throws takes nothing of the work away.
    let shielded = w.function("shielded", &[], Ty::INT, |d| {
        let booked = d.call(booked, Vec::new());
        let booked = d.stmt(booked);
        let one = d.int();
        let operand = d.call(h.bump, vec![one]);
        let operand = d.block(vec![booked], Some(operand));
        let zero = d.int();
        d.rescued(operand, zero)
    });
    answers(w, &h, |made, answers| {
        let books = Want {
            after_commit: vec![DbRead, NetWrite],
            contexts: h.by_me(),
            read: vec![h.sailor],
            waits: true,
            ..Want::default()
        };
        for def in [booked, outer] {
            answers.is(made.unit(def), &books);
        }
        assert_eq!(
            answers.answer(made.unit(shielded)),
            answers.answer(made.unit(outer))
        );
        let hooks = Want {
            after_commit: vec![NetWrite],
            after_response: vec![NetWrite],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(hook), &hooks);
        let all = Want {
            after_response: vec![DbRead, NetWrite],
            policy_contexts: h.by_here(),
            read: vec![h.boat, h.sailor],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(nested), &all);
    });
}

/// `parallel` waits for its branches, whatever they do, and throws what one of
/// them throws first (§11.6).
#[test]
fn branches() {
    let (mut w, h) = Harbour::new();
    let two = |w: &mut World, name, draw: &dyn Fn(&mut Draw<'_>) -> [ExprId; 2]| {
        w.function(name, &[], Ty::INT, |d| {
            let values = draw(d);
            let (both, parts) = d.parallel(&values);
            let one = d.local(parts[0]);
            d.block(vec![both], Some(one))
        })
    };
    let quiet = two(&mut w, "quiet", &|d| {
        let (one, two) = (d.int(), d.int());
        [d.call(h.bump, vec![one]), d.call(h.risky, vec![two])]
    });
    let reads = two(&mut w, "reads", &|d| {
        let count = d.count(h.boat);
        let me = d.context(h.me);
        let nick = d.field(me, "nick", Ty::STR);
        let one = d.int();
        let nick = d.stmt(nick);
        [count, d.block(vec![nick], Some(one))]
    });
    answers(w, &h, |made, answers| {
        let quiets = Want {
            errors: vec![h.full],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(quiet), &quiets);
        assert!(!answers.answer(made.lambda(quiet, 0)).waits);
        let want = Want {
            contexts: h.by_me(),
            ..counts(&h, true)
        };
        answers.is(made.unit(reads), &want);
    });
}

/// Nothing that stands in a `catch`, a `throw`, a `require` or a `defer` is
/// lost: these take from errors alone, and this module says none of it.
#[test]
fn statements_that_only_steer() {
    let (mut w, h) = Harbour::new();
    let guarded = w.function("guarded", &[("n", Ty::INT)], Ty::INT, |d| {
        let chief = d.context(h.me);
        let chief = d.field(chief, "chief", Ty::BOOL);
        let bare = d.demand(chief, Otherwise::Bare);
        let n = d.param(0);
        let ok = d.yes();
        let full = d.error(h.full, vec![n], Vec::new());
        let own = d.demand(ok, Otherwise::Error(full));
        let one = d.int();
        let later = d.call(h.risky, vec![one]);
        let later = d.defer(later);
        let one = d.int();
        d.block(vec![bare, own, later], Some(one))
    });
    let renamed = w.function("renamed", &[("n", Ty::INT)], Ty::INT, |d| {
        let n = d.param(0);
        let operand = d.call(h.risky, vec![n]);
        let by = d.text();
        let error = d.error(h.lost, vec![by], vec![1]);
        let other = d.throw(error);
        d.rescued(operand, other)
    });
    answers(w, &h, |made, answers| {
        let want = Want {
            effects: vec![DbRead],
            contexts: h.by_me(),
            read: vec![h.sailor],
            errors: vec![h.unauthorized, h.full],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(guarded), &want);
        // The default of the new error runs in the handler.
        let answer = answers.answer(made.unit(renamed));
        assert_eq!(answer.effects, ryo_sig::Effects::NONE.with(Time));
    });
}

// ── Routes ─────────────────────────────────────────────────────────────────

/// The result of a route, made of this value: what it takes to make it is
/// what `row` says, or not known.
fn answered(d: &mut Draw<'_>, operand: ExprId, row: ResultRow, waits: Option<bool>) -> ExprId {
    let response = d.w.response;
    let response = d.w.types().declared(response, &[]);
    let effects = match row {
        ResultRow::Query => ryo_sig::Effects::NONE.with(DbRead),
        _ => ryo_sig::Effects::NONE,
    };
    let result = ResultConversion {
        operand: Some(operand),
        row,
        effects: Some(effects),
        can_wait: waits,
    };
    d.expr(response, ExprKind::ResultConversion(result))
}

/// The smallest route: every answer is there, and is empty.
#[test]
fn the_smallest_route() {
    let (mut w, h) = Harbour::new();
    let response = w.response;
    let response = w.types().declared(response, &[]);
    let ping = Path {
        verb: Verb::Get,
        path: &[],
        rest: &[],
    };
    let route = |w: &mut World, waits| {
        w.route(&ping, response, |d| {
            let text = d.text();
            answered(d, text, ResultRow::Data, waits)
        })
    };
    let (known, unknown) = (route(&mut w, Some(false)), route(&mut w, None));
    let made = w.with_manifests();
    let calls = made.calls();
    let answers = Answers::of(&calls, h.forbidden);
    answers.is(made.unit(known), &Want::default());
    assert_eq!(calls.header(made.body(known)), []);
    // Before somebody has said it, the answer is the safe one.
    assert!(answers.answer(made.unit(unknown)).waits);
}

/// What the parameters of a route need is in its slots, but for the waiting:
/// a row and the id of one are looked up under the policy (§12.4), and a
/// default runs.
#[test]
fn the_header_of_a_route() {
    let (mut w, h) = Harbour::new();
    let (boat, crate_) = (w.row(h.boat), w.row(h.crate_));
    let (boat_id, tally_id) = (w.id_of(h.boat), w.id_of(h.tally));
    let sailor = w.id_of(h.sailor);
    let sighting = w.record("Sighting", &[("boat", boat_id), ("count", Ty::INT)]);
    let link = w.types().declared(h.link, &[]);
    let crates = w.types().query(crate_);
    let get = |w: &mut World, path: &[(&str, Ty)]| {
        let rest = &[];
        let verb = Verb::Get;
        w.route(&Path { verb, path, rest }, Ty::STR, |d| d.text())
    };
    let by_row = get(&mut w, &[("boat", boat)]);
    let by_id = get(&mut w, &[("b", boat_id)]);
    let bare_id = get(&mut w, &[("t", tally_id)]);
    let text = get(&mut w, &[("n", Ty::STR)]);
    let posted = Path {
        verb: Verb::Post,
        path: &[],
        rest: &[("s", sighting, None)],
    };
    let posted = w.route(&posted, Ty::STR, |d| d.text());
    let linked = Path {
        verb: Verb::Get,
        path: &[],
        rest: &[("t", link, None), ("n", Ty::INT, None)],
    };
    let tally = w.row(h.tally);
    let linked = w.route(&linked, Ty::STR, |d| {
        let n = d.param(1);
        let new = d.record(&[("n", n)]);
        let made = d.of_table(h.tally, "insert", vec![new], tally);
        let (made, text) = (d.stmt(made), d.text());
        d.block(vec![made], Some(text))
    });
    // Two defaults that the header runs when a key is missing.
    let listed = w.define_without_name_here();
    let sites = [0, 1].map(|n| w.default_of(listed, n));
    let path = Path {
        verb: Verb::Get,
        path: &[],
        rest: &[
            ("from", Ty::TIME, Some(sites[0])),
            ("by", sailor, Some(sites[1])),
        ],
    };
    w.path(listed, &path, Vec::new());
    w.route_body(listed, &[("from", Ty::TIME), ("by", sailor)]);
    w.default(sites[0], Ty::TIME, |d| d.std(h.now, &[], &[], Ty::TIME));
    w.default(sites[1], sailor, |d| {
        let me = d.context(h.me);
        d.id_of_row(me)
    });
    // A row that has to be among those of another one.
    let scoped = w.define_without_name_here();
    let site = w.p.site(scoped, SiteKind::Scope(1), w.span);
    let path = Path {
        verb: Verb::Get,
        path: &[("boat", boat), ("crate", crate_)],
        rest: &[],
    };
    w.path(scoped, &path, Vec::new());
    w.change_route(scoped, |route| route.params[1].scope = Some(site));
    w.route_body(scoped, &[("boat", boat), ("crate", crate_)]);
    w.body(BodyOwner::Site(site), BodyKind::Scope, &[], crates, |d| {
        let name = d.w.p.name("boat");
        let span = d.w.span;
        let origin = LocalOrigin::Earlier(0);
        let boat = d.b.param(name, boat, span, origin);
        let boat = d.local(boat);
        d.relation(boat, "crates", crates)
    });
    answers(w, &h, |made, answers| {
        let looks = Want {
            waits: false,
            ..counts(&h, true)
        };
        for def in [by_row, by_id, posted] {
            answers.is(made.unit(def), &looks);
        }
        for def in [bare_id, text] {
            answers.is(made.unit(def), &Want::default());
        }
        let writes = Want {
            effects: vec![DbWrite, Time],
            written: vec![h.tally],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(linked), &writes);
        let lists = Want {
            effects: vec![Time, DbRead],
            contexts: h.by_me(),
            read: vec![h.sailor],
            errors: vec![h.unauthorized],
            ..Want::default()
        };
        answers.is(made.unit(listed), &lists);
        let both = Want {
            read: vec![h.boat, h.crate_, h.sailor],
            ..looks
        };
        answers.is(made.unit(scoped), &both);
    });
}

/// The `key` of a limit is the route's, wherever the limit stands, and the
/// value of the option does nothing itself (§12.8). A guard has a body of its
/// own.
#[test]
fn a_route_in_a_group() {
    let (mut w, h) = Harbour::new();
    let key = w.thunk(Ty::STR);
    let some_key = w.types().nullable(key);
    let limit = w.plain("web_limits", "rate", &[Ty::INT, some_key], Ty::INT);
    let made_ = w.group(Verb::Get, &[], &["rate_limit"]);
    w.value(made_.outer[0], Ty::INT, |d| {
        let key = d.lambda(&[], |d, _| {
            let me = d.context(h.me);
            d.field(me, "nick", Ty::STR)
        });
        let (n, key) = (d.int(), d.nullable(key));
        d.std(limit, &[], &[Give::Value(n), Give::Value(key)], Ty::INT)
    });
    let (route, option) = (made_.route, made_.outer[0]);
    answers(w, &h, |made, answers| {
        let limited = Want {
            effects: vec![DbRead],
            contexts: h.by_me(),
            read: vec![h.sailor],
            errors: vec![h.unauthorized],
            ..Want::default()
        };
        answers.is(made.unit(route), &limited);
        // The key is written in the option, so it is counted there as well.
        assert!(!answers.answer(Unit::Body(made.site(option))).waits);
    });
}

/// What a route yields: a query is run there, markup may wait, and a stream
/// or nothing does neither (§13.1).
#[test]
fn what_a_route_yields() {
    let (mut w, h) = Harbour::new();
    let response = w.response;
    let response = w.types().declared(response, &[]);
    let streams = streams(&mut w, h.sink);
    let tally = w.row(h.tally);
    let created = w.std("web_response", "created", &["T"], |w, own| {
        let response = w.response;
        let response = w.types().declared(response, &[]);
        (vec![ParamForm::Value(own[0])], response)
    });
    let empty = Path {
        verb: Verb::Get,
        path: &[],
        rest: &[],
    };
    let labels = |d: &mut Draw<'_>| {
        let all = d.query(h.boat);
        d.projected(all, |d, it| {
            let it = d.local(it);
            vec![("label", d.field(it, "label", Ty::STR))]
        })
    };
    let list = w.route(&empty, response, |d| {
        let all = labels(d);
        answered(d, all, ResultRow::Query, Some(true))
    });
    let made_new = w.route(&empty, response, |d| {
        let all = labels(d);
        let given = d.ty(all);
        let inner = answered(d, all, ResultRow::Query, Some(true));
        let made = d.std(created, &[given], &[Give::Value(inner)], response);
        answered(d, made, ResultRow::Response, Some(false))
    });
    let page = w.route(&empty, response, |d| {
        let page = d.markup();
        answered(d, page, ResultRow::Html, Some(true))
    });
    let live = w.route(&empty, response, |d| {
        let all = streams.of(d, |d| d.count(h.tally));
        answered(d, all, ResultRow::Stream, Some(false))
    });
    let one = Path {
        verb: Verb::Delete,
        path: &[("t", tally)],
        rest: &[],
    };
    let gone = w.route(&one, response, |d| {
        let row = d.param(0);
        let gone = d.of_value(row, "delete", Vec::new(), Ty::VOID);
        answered(d, gone, ResultRow::Void, Some(false))
    });
    answers(w, &h, |made, answers| {
        for def in [list, made_new] {
            answers.is(made.unit(def), &counts(&h, true));
        }
        let waits = Want {
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(page), &waits);
        let sends = Want {
            effects: vec![DbRead],
            read: vec![h.tally],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(live), &sends);
        let deletes = Want {
            effects: vec![DbRead, DbWrite],
            read: vec![h.tally],
            written: vec![h.tally],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(gone), &deletes);
    });
}

/// `=> f`: the call passes every parameter, and the header runs the defaults
/// of `f` once.
#[test]
fn a_route_that_is_a_function() {
    let (mut w, h) = Harbour::new();
    let boat = w.row(h.boat);
    let params = [("boat", boat), ("at", Ty::TIME)];
    let (show, sites) = w.with_defaults("show", &params, 1, Ty::STR, |d| {
        let boat = d.param(0);
        d.field(boat, "label", Ty::STR)
    });
    w.default(sites[0], Ty::TIME, |d| d.std(h.now, &[], &[], Ty::TIME));
    let path = Path {
        verb: Verb::Get,
        path: &[("boat", boat)],
        rest: &[("at", Ty::TIME, None)],
    };
    let route = w.route(&path, Ty::STR, |d| {
        let (boat, at) = (d.param(0), d.param(1));
        d.call(show, vec![boat, at])
    });
    let handler = HeaderRef {
        name: w.name("show"),
        target: Target::Def(show),
    };
    w.change_route(route, |route| route.handler = Some(handler));
    answers(w, &h, |made, answers| {
        let mut want = counts(&h, true);
        want.effects.push(Time);
        want.waits = false;
        answers.is(made.unit(route), &want);
        answers.is(made.unit(show), &Want::default());
        let runs = Act::Runs(Doer::Unit(Unit::Body(made.site(sites[0]))));
        let header = answers.calls.header(made.body(route));
        assert_eq!(header.iter().filter(|&act| *act == runs).count(), 1);
    });
}

/// Each message has its own turn: what fails in it closes the connection and
/// is no error of the route, and all else is the route's (§16.4, §16.5). It
/// is so for a function that is named as for a block.
#[test]
fn a_route_that_talks() {
    let (mut w, h) = Harbour::new();
    let boat = w.row(h.boat);
    let crate_ = w.row(h.crate_);
    let boat_id = w.id_of(h.boat);
    let sighting = w.record("Sighting", &[("boat", boat_id), ("count", Ty::INT)]);
    let socket = w.types().declared(h.socket, &[sighting, Ty::INT]);
    let part = "sockets";
    let each = w.std(part, "each", &["In", "Out"], |w, own| {
        let socket = w.types().declared(h.socket, own);
        let block = w.types().function(&[own[0]], Ty::VOID);
        (
            vec![ParamForm::Value(socket), ParamForm::Value(block)],
            Ty::VOID,
        )
    });
    let forward = w.std(part, "forward", &["In", "Out"], |w, own| {
        let socket = w.types().declared(h.socket, own);
        let all = w.types().stream(own[1]);
        (
            vec![ParamForm::Value(socket), ParamForm::Value(all)],
            Ty::VOID,
        )
    });
    let send = w.std(part, "send", &["In", "Out"], |w, own| {
        let socket = w.types().declared(h.socket, own);
        (
            vec![ParamForm::Value(socket), ParamForm::Value(own[1])],
            Ty::VOID,
        )
    });
    let subscribe = w.std("topics", "subscribe", &["T", "K"], |w, own| {
        let topic = w.types().declared(h.topic, own);
        let all = w.types().stream(own[0]);
        (vec![ParamForm::Value(topic), ParamForm::Value(own[1])], all)
    });
    let publish = w.std("topics", "publish", &["T", "K"], |w, own| {
        let topic = w.types().declared(h.topic, own);
        let params = [topic, own[1], own[0]].map(ParamForm::Value);
        (params.to_vec(), Ty::VOID)
    });
    let topic = w.types().declared(h.topic, &[Ty::INT, boat_id]);
    let ints = w.types().stream(Ty::INT);
    let types = [sighting, Ty::INT];
    let path = Path {
        verb: Verb::Ws,
        path: &[("boat", boat)],
        rest: &[("conn", socket, None)],
    };
    let live = w.route(&path, Ty::VOID, |d| {
        let block = d.lambda(&[("s", sighting)], |d, own| {
            let s = d.local(own[0]);
            let count = d.field(s, "count", Ty::INT);
            let tried = d.call(h.risky, vec![count]);
            let s = d.local(own[0]);
            let boat = d.field(s, "boat", boat_id);
            let new = d.record(&[("boat", boat)]);
            let made = d.of_table(h.crate_, "insert", vec![new], crate_);
            d.all(vec![tried, made])
        });
        let conn = d.param(1);
        let given = [Give::Value(conn), Give::Value(block)];
        let each = d.std(each, &types, &given, Ty::VOID);
        let (conn, one) = (d.param(1), d.int());
        let given = [Give::Value(conn), Give::Value(one)];
        let sent = d.std(send, &types, &given, Ty::VOID);
        d.all(vec![each, sent])
    });
    let take = w.function("take", &[("s", sighting)], Ty::VOID, |d| {
        let s = d.param(0);
        let count = d.field(s, "count", Ty::INT);
        let tried = d.call(h.risky, vec![count]);
        d.only(tried)
    });
    let path = Path {
        verb: Verb::Ws,
        path: &[],
        rest: &[("conn", socket, None)],
    };
    let named = w.route(&path, Ty::VOID, |d| {
        let (conn, take) = (d.param(0), d.function(take));
        let given = [Give::Value(conn), Give::Value(take)];
        let each = d.std(each, &types, &given, Ty::VOID);
        d.only(each)
    });
    let params = [("t", topic), ("b", boat_id), ("c", socket)];
    let listen = w.function("listen", &params, Ty::VOID, |d| {
        let (topic, key) = (d.param(0), d.param(1));
        let given = [Give::Value(topic), Give::Value(key)];
        let all = d.std(subscribe, &[Ty::INT, boat_id], &given, ints);
        let conn = d.param(2);
        let given = [Give::Value(conn), Give::Value(all)];
        let sent = d.std(forward, &types, &given, Ty::VOID);
        d.only(sent)
    });
    let tell = w.function("tell", &params, Ty::VOID, |d| {
        let (topic, key, one) = (d.param(0), d.param(1), d.int());
        let given = [topic, key, one].map(Give::Value);
        let sent = d.std(publish, &[Ty::INT, boat_id], &given, Ty::VOID);
        d.only(sent)
    });
    answers(w, &h, |made, answers| {
        let talks = Want {
            effects: vec![DbRead, DbWrite, Time],
            contexts: h.by_me(),
            policy_contexts: h.by_here(),
            read: vec![h.boat, h.sailor],
            written: vec![h.crate_],
            errors: vec![h.unauthorized],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(live), &talks);
        // The ids in a message are looked up, and nothing comes out.
        let named = answers.answer(made.unit(named));
        assert_eq!(named.policy_contexts, h.by_here().into_iter().collect());
        let waits = Want {
            errors: vec![h.overflow],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(listen), &waits);
        let tells = Want {
            effects: vec![Effect::Publish],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(tell), &tells);
    });
}

// ── Contexts, policies, and what the start evaluates ───────────────────────

/// Who reads a context reads all that it reaches (§10.5(1)); a context that
/// reads itself through another one has an answer, for the report.
#[test]
fn contexts_that_read_contexts() {
    let (mut w, h) = Harbour::new();
    let where_ = w.id_of(h.port);
    let mine = w.function("mine", &[], where_, |d| d.context(h.here));
    let season = w.function("season", &[], Ty::STR, |d| d.context(h.tide));
    let [left, right] = ["left", "right"].map(|name| w.define(name));
    for def in [left, right] {
        let ty = Ty::INT;
        let span = w.span;
        let ty = TypeRef { ty, span };
        let decl = ContextDecl { ty };
        w.p.set_kind(def, DefKind::Context(decl));
    }
    for (def, other) in [(left, right), (right, left)] {
        w.body(BodyOwner::Def(def), BodyKind::Context, &[], Ty::INT, |d| {
            if def == left {
                return d.context(other);
            }
            let count = d.count(h.tally);
            let count = d.stmt(count);
            let other = d.context(other);
            d.block(vec![count], Some(other))
        });
    }
    answers(w, &h, |made, answers| {
        let mut want = counts(&h, false);
        want.read = vec![h.sailor];
        want.contexts = h.by_here();
        want.errors = vec![h.unauthorized];
        answers.is(made.unit(mine), &want);
        // It does not read itself.
        assert_eq!(
            answers.answer(made.unit(h.here)).contexts,
            h.by_me().into_iter().collect()
        );
        let tided = Want {
            contexts: h.by_tide(),
            ..Want::default()
        };
        answers.is(made.unit(season), &tided);
        let both = Want {
            effects: vec![DbRead],
            contexts: vec![ContextRef::Def(left), ContextRef::Def(right)],
            read: vec![h.tally],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(left), &both);
        answers.is(made.unit(right), &both);
    });
}

/// What the start evaluates is a body like any other.
#[test]
fn what_the_start_evaluates() {
    let (mut w, h) = Harbour::new();
    let file = w.plain("std.fs", "read_text", &[Ty::STR], Ty::STR);
    let motto = w.constant("motto", Ty::STR, |d| {
        let name = d.text();
        let read = d.std(file, &[], &[Give::Value(name)], Ty::STR);
        let other = d.text();
        d.rescued(read, other)
    });
    let bad = w.constant("bad", Ty::INT, |d| d.count(h.tally));
    answers(w, &h, |made, answers| {
        let motto = answers.answer(made.unit(motto));
        assert_eq!(motto.effects, ryo_sig::Effects::NONE.with(Effect::FsRead));
        assert!(motto.waits);
        let reads = Want {
            effects: vec![DbRead],
            read: vec![h.tally],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(bad), &reads);
    });
}

// ── Jobs and tests ─────────────────────────────────────────────────────────

/// To store a run names no job: only the defaults of what is left out run
/// there (§22.1(2)). To call the job runs it.
#[test]
fn a_stored_run_does_nothing_of_the_job() {
    let (mut w, h) = Harbour::new();
    let tally = w.row(h.tally);
    let params = [("n", Ty::INT), ("at", Ty::TIME)];
    let (weigh, sites) = w.job("weigh", &params, 1, |d| {
        let n = d.param(0);
        let new = d.record(&[("n", n)]);
        let made = d.of_table(h.tally, "insert", vec![new], tally);
        d.only(made)
    });
    w.default(sites[0], Ty::TIME, |d| d.std(h.now, &[], &[], Ty::TIME));
    let forms = vec![ParamForm::Job, ParamForm::JobRest];
    let enqueue = w.std("jobs_app", "enqueue", &[], |_, _| (forms, Ty::VOID));
    let later = vec![
        ParamForm::Job,
        ParamForm::Value(Ty::DURATION),
        ParamForm::JobRest,
    ];
    let enqueue_in = w.std("jobs_app", "enqueue_in", &[], |_, _| (later, Ty::VOID));
    let plan = w.function("plan", &[], Ty::VOID, |d| {
        let four = d.int();
        let given = [Give::Job(weigh), Give::ToJob(0, four)];
        let stored = d.std(enqueue, &[], &given, Ty::VOID);
        d.only(stored)
    });
    let params = [("t", Ty::TIME), ("in", Ty::DURATION)];
    let plan_in = w.function("plan_in", &params, Ty::VOID, |d| {
        let (delay, four, at) = (d.param(1), d.int(), d.param(0));
        let given = [
            Give::Job(weigh),
            Give::Value(delay),
            Give::ToJob(0, four),
            Give::ToJob(1, at),
        ];
        let stored = d.std(enqueue_in, &[], &given, Ty::VOID);
        d.only(stored)
    });
    let do_it = w.function("do_it", &[], Ty::VOID, |d| {
        let four = d.int();
        let args = positional(vec![four], ArgParam::Param);
        let done = d.called_without(Ty::VOID, Callee::Job(weigh), args, vec![1]);
        d.only(done)
    });
    answers(w, &h, |made, answers| {
        let stores = Want {
            effects: vec![Emit, Time],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(plan), &stores);
        let stores = Want {
            effects: vec![Emit],
            ..stores
        };
        answers.is(made.unit(plan_in), &stores);
        let runs = Want {
            effects: vec![DbWrite, Time],
            written: vec![h.tally],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(do_it), &runs);
    });
}

/// A test runs with policies off, and what it leaves for later with policies
/// on (§29.6(2)). What stands in for a client brings what the client has, since
/// it is named.
#[test]
fn a_test_and_what_it_leaves_for_later() {
    let (mut w, h) = Harbour::new();
    let [after_commit, _] = later(&mut w);
    let crate_boat = w.row(h.boat);
    let asks = w.types().function(&[Ty::STR], Ty::INT);
    let stub = w.std("test_doubles", "stub", &["F"], |_, own| {
        (
            vec![ParamForm::Value(own[0]), ParamForm::Value(own[0])],
            Ty::VOID,
        )
    });
    let counted = w.test(|d| {
        let count = d.count(h.boat);
        let count = d.stmt(count);
        let block = d.lambda(&[], |d, _| {
            let count = d.count(h.boat);
            d.only(count)
        });
        let later = d.std(after_commit, &[], &[Give::Value(block)], Ty::VOID);
        let later = d.stmt(later);
        let some = d.w.types().nullable(crate_boat);
        let first = d.of_table(h.boat, "first", Vec::new(), some);
        let what = d.text();
        let error = d.error(h.lost, vec![what], vec![1]);
        let throw = d.throw(error);
        let first = d.or(first, throw);
        let crowded = d.call(h.crowded, vec![first]);
        let crowded = d.stmt(crowded);
        d.block(vec![count, later, crowded], None)
    });
    let doubles = w.test(|d| {
        let latest = d.asker(h.latest);
        let block = d.lambda(&[("city", Ty::STR)], |d, _| {
            let by = d.text();
            let error = d.error(h.lost, vec![by], vec![1]);
            let thrown = d.throw(error);
            let (is_down, one) = (d.yes(), d.int());
            d.choose(is_down, thrown, one)
        });
        let given = [Give::Value(latest), Give::Value(block)];
        let stubbed = d.std(stub, &[asks], &given, Ty::VOID);
        d.only(stubbed)
    });
    answers(w, &h, |made, answers| {
        let answer = answers.answer(made.unit(counted));
        assert_eq!(answer.policy_contexts, h.by_here().into_iter().collect());
        assert_eq!(answer.contexts, [].into());
        assert_eq!(answer.after_commit, ryo_sig::Effects::NONE.with(DbRead));
        assert!(answer.read.contains(&h.crate_));
        let on = answers.answer(made.lambda(counted, 0));
        assert_eq!(on.policy_contexts, h.by_here().into_iter().collect());
        let stubs = answers.answer(made.unit(doubles));
        assert!(stubs.effects.contains(NetRead));
    });
}

/// A slot that nobody has filled says that a call can wait: that form of a call
/// is right for every callee.
#[test]
fn what_is_not_known_can_wait() {
    let (mut w, h) = Harbour::new();
    let one = w.function("one", &[], Ty::INT, |d| {
        let one = d.int();
        d.call(h.bump, vec![one])
    });
    let made = w.with_manifests();
    let calls = made.calls();
    let unit = made.unit(one);
    let call = nodes_where(&calls, unit, |e| matches!(e, ExprKind::Call(_)));
    assert!(effects::can_wait(&calls, made.body(one), call[0]));
    let number = nodes_where(&calls, unit, |e| matches!(e, ExprKind::Literal(_)));
    assert!(!effects::can_wait(&calls, made.body(one), number[0]));
}

// ── The database by hand, and what stands on a declaration ─────────────────

/// A literal of `sql` names no table and no policy. What is sent to the
/// program's own database is an effect on it, and to another one an effect on
/// the net (§20.6).
#[test]
fn a_statement_by_hand() {
    let (mut w, h) = Harbour::new();
    let sql = w.sql;
    let sql = w.types().declared(sql, &[]);
    let line = w.record("Line", &[("n", Ty::INT)]);
    let lines = w.types().list(line);
    let some = w.types().nullable(line);
    let send = |d: &mut Draw<'_>, name: &str, types: &[Ty], on: Option<ExprId>, ty: Ty| {
        let one = d.int();
        let subject = d.expr(sql, text_of(TemplateKind::Sql, one));
        let mut args = Vec::new();
        for &ty in types {
            let span = d.w.span;
            args.push(Arg {
                param: ArgParam::Position(0),
                label: None,
                value: ArgValue::Type(TypeRef { ty, span }),
            });
        }
        if let Some(value) = on {
            let name = d.w.name("on");
            args.push(Arg {
                param: ArgParam::Label(name.symbol),
                label: Some(name),
                value: ArgValue::Expr(value),
            });
        }
        let kind = ExprKind::Operation {
            subject: Subject::Value(subject),
            name: d.w.name(name),
            args,
            it: None,
        };
        d.expr(ty, kind)
    };
    let reads = [("all", lines), ("first", some), ("one", line)];
    let reads =
        reads.map(|(name, ty)| w.function(name, &[], ty, |d| send(d, name, &[line], None, ty)));
    let scalar = w.function("scalar", &[], Ty::INT, |d| {
        send(d, "scalar", &[Ty::INT], None, Ty::INT)
    });
    let wipe = w.function("wipe", &[], Ty::INT, |d| send(d, "run", &[], None, Ty::INT));
    let hidden = w.function("hidden", &[], lines, |d| {
        d.sudo(|d| send(d, "all", &[line], None, lines))
    });
    let there = [("run", Ty::INT), ("all", lines)].map(|(name, ty)| {
        w.function("there", &[], ty, |d| {
            let archive = d.text();
            let types = if name == "run" { &[][..] } else { &[line] };
            send(d, name, types, Some(archive), ty)
        })
    });
    answers(w, &h, |made, answers| {
        let read = Want {
            effects: vec![DbRead],
            sql: true,
            waits: true,
            ..Want::default()
        };
        for def in reads.into_iter().chain([scalar, hidden]) {
            answers.is(made.unit(def), &read);
        }
        let write = Want {
            effects: vec![DbWrite],
            ..read
        };
        answers.is(made.unit(wipe), &write);
        for (def, effect) in there.into_iter().zip([NetWrite, NetRead]) {
            let answer = answers.answer(made.unit(def));
            assert_eq!(answer.effects, ryo_sig::Effects::NONE.with(effect));
            assert!(answer.waits);
        }
    });
}

/// A guard, and an option of a declaration, are bodies of their own, which
/// neither the route nor the job has.
#[test]
fn what_stands_on_a_declaration() {
    let (mut w, h) = Harbour::new();
    let made_ = w.group(Verb::Get, &[], &["use"]);
    let nothing = w.thunk(Ty::VOID);
    let stamped = w.function("stamped", &[("next", nothing)], Ty::VOID, |d| {
        let me = d.context(h.me);
        let me = d.stmt(me);
        let next = d.param(0);
        let next = d.call_value(next, Vec::new());
        d.block(vec![me], Some(next))
    });
    let middleware = w.types().function(&[nothing], Ty::VOID);
    let all = w.types().list(middleware);
    w.value(made_.outer[0], all, |d| {
        let stamped = d.function(stamped);
        d.list(vec![stamped])
    });
    let (tidy, _) = w.job("tidy", &[], 0, |d| d.nothing());
    let name = w.name("retries");
    let kind = SiteKind::Option(name.symbol);
    let site = w.p.site(tidy, kind, w.span);
    let DefKind::Job(job) = &w.p.program().def(tidy).kind else {
        panic!("it is a job");
    };
    let mut job = job.clone();
    job.options.push(OptionDecl { name, site });
    w.p.set_kind(tidy, DefKind::Job(job));
    w.value(site, Ty::INT, |d| d.count(h.tally));
    let start = w.function("start", &[], Ty::VOID, |d| {
        let args = Vec::new();
        let done = d.called(Ty::VOID, Callee::Job(tidy), args);
        d.only(done)
    });
    let route = made_.route;
    answers(w, &h, |made, answers| {
        answers.is(made.unit(route), &Want::default());
        let asks = Want {
            effects: vec![DbRead],
            contexts: h.by_me(),
            read: vec![h.sailor],
            errors: vec![h.unauthorized],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(stamped), &asks);
        answers.is(made.unit(tidy), &Want::default());
        answers.is(made.unit(start), &Want::default());
        let counts = Want {
            effects: vec![DbRead],
            read: vec![h.tally],
            waits: true,
            ..Want::default()
        };
        answers.is(Unit::Body(made.site(site)), &counts);
    });
}

/// Before a body comes all that it needs: the contexts, the policies of the
/// tables, and for a caller the defaults that it leaves out. A program has one
/// order.
#[test]
fn what_a_body_needs_comes_before_it() {
    let program = || {
        let (mut w, h) = Harbour::new();
        let boat = w.row(h.boat);
        let boats = w.types().query(boat);
        let params = [("since", Ty::TIME)];
        let (latest, sites) = w.with_defaults("latest", &params, 1, Ty::INT, |d| {
            let since = d.params[0];
            let is_new = d.lambda(&[("b", boat)], |d, own| {
                let made = d.local(own[0]);
                let (made, since) = (d.field(made, "made", Ty::TIME), d.local(since));
                d.equal(made, since)
            });
            let all = d.of_table(h.boat, "where", vec![is_new], boats);
            d.of_value(all, "count", Vec::new(), Ty::INT)
        });
        w.default(sites[0], Ty::TIME, |d| d.std(h.now, &[], &[], Ty::TIME));
        let asks = w.function("asks", &[], Ty::INT, |d| {
            d.call_without(latest, Vec::new(), vec![0])
        });
        (w.with_manifests(), h, latest, asks, sites[0])
    };
    let (made, h, latest, asks, site) = program();
    let calls = made.calls();
    let order = Order::of(&calls);
    let at = |unit: Unit| order.groups().position(|group| group.contains(&unit));
    let policy = made.program.types.table(h.boat).expect("a table").policies[0].site;
    let first = [
        made.unit(h.caller),
        made.unit(h.me),
        made.unit(h.here),
        Unit::Body(made.site(policy)),
        made.unit(latest),
        made.unit(asks),
    ];
    let first = first.map(at);
    assert!(
        first.iter().all(Option::is_some) && first.is_sorted(),
        "{first:?}"
    );
    assert!(at(Unit::Body(made.site(site))) < at(made.unit(asks)));
    let answers = Answers::of(&calls, h.forbidden);
    let mut want = counts(&h, true);
    answers.is(made.unit(latest), &want);
    want.effects.push(Time);
    answers.is(made.unit(asks), &want);
    let again = program().0;
    let again = again.calls();
    let again = Order::of(&again);
    assert!(order.groups().eq(again.groups()));
}

// ── What is left of the library and of the declarations ────────────────────

/// An entry of which something is left out does what its manifest says: every
/// default in the library is a literal or a case.
#[test]
fn what_is_left_out_of_a_call_of_the_library() {
    let (mut w, h) = Harbour::new();
    let sailor = w.row(h.sailor);
    let sailors = w.types().list(sailor);
    let sort = w.std("coll", "sorted_by", &["T", "K"], |w, own| {
        let list = w.types().list(own[0]);
        let key = w.types().function(&own[..1], own[1]);
        (vec![ParamForm::Value(list), ParamForm::Value(key)], list)
    });
    let sorts = w.function("sorts", &[("ks", sailors)], sailors, |d| {
        let by = d.lambda(&[("k", sailor)], |d, own| {
            let k = d.local(own[0]);
            d.field(k, "nick", Ty::STR)
        });
        let given = [Give::Value(d.param(0)), Give::Value(by)];
        d.std(sort, &[sailor, Ty::STR], &given, sailors)
    });
    answers(w, &h, |made, answers| {
        answers.is(made.unit(sorts), &Want::default());
    });
}

/// Who is signed in is read and changed by entries that send statements of
/// their own. Which table they look at no manifest says.
#[test]
fn sessions_and_commands() {
    let (mut w, h) = Harbour::new();
    let sailor = w.row(h.sailor);
    let some = w.types().nullable(sailor);
    let sessions = w.types().declared(h.sessions, &[sailor]);
    let make = w.std("std.auth", "sessions", &["U"], |w, own| {
        let sessions = w.types().declared(h.sessions, own);
        (vec![ParamForm::Type(0)], sessions)
    });
    let of = |w: &mut World, name: &str, is_some: bool| {
        w.std("identity", name, &["U"], |w, own| {
            let sessions = w.types().declared(h.sessions, own);
            let result = if is_some {
                w.types().nullable(own[0])
            } else {
                Ty::VOID
            };
            (vec![ParamForm::Value(sessions)], result)
        })
    };
    let (current, logout) = (of(&mut w, "current", true), of(&mut w, "logout", false));
    let logins = w.constant("logins", sessions, |d| {
        d.std(make, &[sailor], &[Give::Type(sailor)], sessions)
    });
    let asks = w.function("asks", &[], some, |d| {
        let logins = d.constant(logins);
        d.std(current, &[sailor], &[Give::Value(logins)], some)
    });
    let leaves = w.function("leaves", &[], Ty::VOID, |d| {
        let logins = d.constant(logins);
        let left = d.std(logout, &[sailor], &[Give::Value(logins)], Ty::VOID);
        d.only(left)
    });
    let shell = w.types().declared(h.shell, &[]);
    let run = w.plain("sh", "run", &[shell], Ty::INT);
    let version = w.function("version", &[], Ty::INT, |d| {
        let one = d.int();
        let command = d.expr(shell, text_of(TemplateKind::Sh, one));
        d.std(run, &[], &[Give::Value(command)], Ty::INT)
    });
    answers(w, &h, |made, answers| {
        let is = |def, effect: Option<Effect>, errors: &[DefId], waits| {
            let want = Want {
                effects: effect.into_iter().collect(),
                errors: errors.to_vec(),
                waits,
                ..Want::default()
            };
            answers.is(made.unit(def), &want);
        };
        is(logins, None, &[], false);
        is(asks, Some(DbRead), &[], true);
        is(leaves, Some(DbWrite), &[], true);
        is(version, Some(Effect::Sh), &[h.not_found, h.timeout], true);
    });
}

/// A component that a function yields is named there: whoever calls a value of
/// its type may run it, or the lambda beside it.
#[test]
fn a_component_is_a_value() {
    let (mut w, h) = Harbour::new();
    let page = w.types().function(&[Ty::INT], Ty::HTML);
    let plain = w.function("Plain", &[("f", Ty::INT)], Ty::HTML, |d| {
        let now = d.std(h.now, &[], &[], Ty::TIME);
        let f = d.param(0);
        d.element(vec![now, f])
    });
    let pick = w.function("pick_page", &[("b", Ty::BOOL)], page, |d| {
        let plain = d.function(plain);
        let other = d.lambda(&[("f", Ty::INT)], |d, own| {
            let f = d.local(own[0]);
            d.element(vec![f])
        });
        let b = d.param(0);
        d.choose(b, plain, other)
    });
    let shows = w.function("shows", &[("p", page)], Ty::HTML, |d| {
        let (p, one) = (d.param(0), d.int());
        let (kept, p) = d.bind("kept", p);
        let p = d.local(p);
        let made = d.call_value(p, vec![one]);
        d.block(vec![kept], Some(made))
    });
    answers(w, &h, |made, answers| {
        let takes_time = Want {
            effects: vec![Time],
            ..Want::default()
        };
        answers.is(made.unit(plain), &takes_time);
        answers.is(made.unit(pick), &takes_time);
        let page = made.program.types.identity(page);
        let mut all = answers.calls.values(page).to_vec();
        let mut want = vec![
            Doer::Unit(made.unit(plain)),
            Doer::Unit(made.lambda(pick, 0)),
        ];
        let place = |doer: &Doer<'_>| match doer {
            Doer::Unit(unit) => *unit,
            _ => panic!("both are of the program"),
        };
        all.sort_by_key(place);
        want.sort_by_key(place);
        assert_eq!(all, want);
        // Which of them it is nobody knows, so the call can wait.
        let runs_one = Want {
            waits: true,
            ..takes_time
        };
        answers.is(made.unit(shows), &runs_one);
    });
}

/// What the conditions of a table say about its rows stands in bodies of their
/// own. Of the two only a policy counts for who uses the table, by way of its
/// contexts: that a row can break an invariant is said by the operation.
#[test]
fn conditions_of_a_table() {
    let (mut w, h) = Harbour::new();
    let small = w.function("small", &[("n", Ty::INT)], Ty::BOOL, |d| {
        let (n, most) = (d.param(0), d.int());
        d.equal(n, most)
    });
    let [batch] = w.tables(["Batch"]);
    let sailor = w.row(h.sailor);
    let sailor_id = w.id_of(h.sailor);
    let columns = [col("n", Ty::INT), col("by", sailor)];
    let sites = w.has_lines(batch, &columns, &[], &[PolicyAction::Read], 1);
    let policy = sites.policies[0];
    w.policy(batch, policy, |d, it| {
        let by = d.field(it, "by", sailor_id);
        let me = d.context(h.me);
        let me = d.id_of_row(me);
        let is_own = d.equal(by, me);
        let it = d.again(it);
        let n = d.field(it, "n", Ty::INT);
        let is_small = d.call(small, vec![n]);
        d.logic(LogicOp::And, is_own, is_small)
    });
    let line = sites.invariants[0];
    w.invariant(line, |d| {
        let n = d.w.p.name("n");
        let n = d.expr(Ty::INT, ExprKind::OwnField(n));
        d.call(small, vec![n])
    });
    let row = w.row(batch);
    let adds = w.function("adds", &[("k", sailor_id)], row, |d| {
        let (n, by) = (d.int(), d.param(0));
        let new = d.record(&[("n", n), ("by", by)]);
        d.of_table(batch, "insert", vec![new], row)
    });
    answers(w, &h, |made, answers| {
        let decides = Want {
            effects: vec![DbRead],
            contexts: h.by_me(),
            read: vec![h.sailor],
            errors: vec![h.unauthorized],
            waits: true,
            ..Want::default()
        };
        answers.is(Unit::Body(made.site(policy)), &decides);
        answers.is(Unit::Body(made.site(line)), &Want::default());
        // The key is new and so is its time.
        let adds_one = Want {
            effects: vec![DbWrite, Time, DbRead],
            policy_contexts: h.by_me(),
            read: vec![h.sailor],
            written: vec![batch],
            errors: vec![h.forbidden, h.unauthorized],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(adds), &adds_one);
    });
}

/// To count the stored runs of a job is neither to run it nor to name it, and
/// to catch up runs whatever is stored, of which the call says nothing.
#[test]
fn stored_runs_in_a_test() {
    let (mut w, h) = Harbour::new();
    let tally = w.row(h.tally);
    let (weigh, _) = w.job("weigh", &[("n", Ty::INT)], 0, |d| {
        let n = d.param(0);
        let new = d.record(&[("n", n)]);
        let made = d.of_table(h.tally, "insert", vec![new], tally);
        d.only(made)
    });
    let forms = vec![ParamForm::Job];
    let waiting = w.std("std.jobs", "waiting", &[], |_, _| (forms, Ty::INT));
    let run_all = w.plain("std.jobs", "run_all", &[], Ty::VOID);
    let test = w.test(|d| {
        let count = d.std(waiting, &[], &[Give::Job(weigh)], Ty::INT);
        let count = d.stmt(count);
        let ran = d.std(run_all, &[], &[], Ty::VOID);
        d.block(vec![count], Some(ran))
    });
    answers(w, &h, |made, answers| {
        let only_waits = Want {
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(test), &only_waits);
        let known = [waiting, run_all].map(|entry| Known::of(&made.program.types, entry));
        // Whoever adds up errors goes by the name of the second.
        assert_eq!(known, [None, Some(Known::RunAll)]);
    });
}

/// A handler that is written out is a body, and one that is a function by name
/// is a call of it.
#[test]
fn handlers_of_an_event() {
    let (mut w, h) = Harbour::new();
    let event = w.record("Hummed", &[("count", Ty::INT)]);
    let tally = w.row(h.tally);
    let on_seen = w.function("on_seen", &[("e", event)], Ty::VOID, |d| {
        let e = d.param(0);
        let count = d.field(e, "count", Ty::INT);
        let seen = d.call(h.peek, vec![count]);
        d.only(seen)
    });
    let by_name = w.handler(event, Some(on_seen), |d| {
        let e = d.param(0);
        d.call(on_seen, vec![e])
    });
    let written_out = w.handler(event, None, |d| {
        let e = d.param(0);
        let n = d.field(e, "count", Ty::INT);
        let new = d.record(&[("n", n)]);
        let made = d.of_table(h.tally, "insert", vec![new], tally);
        d.only(made)
    });
    answers(w, &h, |made, answers| {
        let reads = Want {
            effects: vec![StateRead],
            ..Want::default()
        };
        answers.is(made.unit(by_name), &reads);
        let writes = Want {
            effects: vec![DbWrite, Time],
            written: vec![h.tally],
            waits: true,
            ..Want::default()
        };
        answers.is(made.unit(written_out), &writes);
    });
}
