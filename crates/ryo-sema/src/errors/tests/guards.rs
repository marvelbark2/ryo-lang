//! Whole contexts and functions for `use`, as somebody would write them: which of
//! them turn callers away (§12.6(2) and §12.10(1)). Each is a program of its own, with
//! the same helpers, so that a function value has no others of its type but those.

use super::refusals::kind;
use super::rules::agree;
use super::world::{Draw, Made, World, positional};
use crate::errors::{Refusal, Refusals};
use crate::hir::{ArgParam, ArgValue, Callee, ExprId, ExprKind, Node, Otherwise, StmtId, Verb};
use crate::ty::{DefId, EntryRef, ParamForm, Ty};
use std::cell::Cell;

/// What the programs have in common.
struct Shelf {
    unauthorized: DefId,
    forbidden: DefId,
    /// `() -> void`.
    check: Ty,
    /// `() -> Response`.
    next: Ty,
    request: Ty,
    response: Ty,
    retry: EntryRef,
    /// Asks for a key, and refuses without it.
    keyed: DefId,
    /// Calls what it is given.
    noted: DefId,
    /// Calls it and catches everything.
    tried: DefId,
    /// Stores it.
    stored: DefId,
    /// Calls it and stores it.
    both: DefId,
    /// Gives it to `noted`.
    passed: DefId,
    /// Does nothing with it.
    unused: DefId,
    /// Calls it in a branch.
    maybe: DefId,
    /// Calls it once the response is out.
    afterwards: DefId,
    /// Returns a lambda that calls it.
    wrapped: DefId,
    /// Calls it for each item of a list.
    each_day: DefId,
}

fn nothing(d: &mut Draw<'_>) -> ExprId {
    d.block(vec![], None)
}

/// `require true else Error()`.
fn requires(d: &mut Draw<'_>, error: DefId) -> StmtId {
    let (yes, error) = (d.yes(), d.made(error, vec![]));
    d.require(yes, Otherwise::Error(error))
}

/// Calls the first parameter.
fn calls_it(d: &mut Draw<'_>) -> ExprId {
    let check = d.param(0);
    d.call_value(check, vec![])
}

/// `{ value; 4 }`.
fn and_four(d: &mut Draw<'_>, value: ExprId) -> ExprId {
    let (value, four) = (d.stmt(value), d.int());
    d.then(vec![value], four)
}

impl Shelf {
    fn new(w: &mut World) -> Shelf {
        let [unauthorized, forbidden] = ["Unauthorized", "Forbidden"].map(|name| w.lib(name));
        let check = w.types().function(&[], Ty::VOID);
        let (request, response) = (w.lib_ty("Request", &[]), w.lib_ty("Response", &[]));
        let next = w.types().function(&[], response);
        let fields = [w.field("floor", Ty::INT), w.field("check", check)];
        let rule = w.record("Rule", &fields);
        let map = w.entry("lists", "map", &[], &["T", "U"], |w, own| {
            let (all, step) = (
                w.types().list(own[0]),
                w.types().function(&own[..1], own[1]),
            );
            let made = w.types().list(own[1]);
            (vec![ParamForm::Value(all), ParamForm::Value(step)], made)
        });
        let own = [("check", check)];
        let keyed = w.function("keyed", &[], Ty::VOID, |d| {
            let require = requires(d, forbidden);
            d.block(vec![require], None)
        });
        let noted = w.function("noted", &own, Ty::VOID, |d| {
            let called = calls_it(d);
            d.only(called)
        });
        let tried = w.function("tried", &own, Ty::VOID, |d| {
            let (called, nothing) = (calls_it(d), nothing(d));
            d.catch(called, nothing)
        });
        let stores = |d: &mut Draw<'_>| {
            let args = positional(vec![d.int(), d.param(0)], ArgParam::Param);
            d.called(rule, Callee::Record(rule), args)
        };
        let stored = w.function("stored", &own, rule, stores);
        let both = w.function("both", &own, rule, |d| {
            let (called, stored) = (calls_it(d), stores(d));
            let called = d.stmt(called);
            d.then(vec![called], stored)
        });
        let passed = w.function("passed", &own, Ty::VOID, |d| {
            let check = d.param(0);
            d.call(noted, vec![check])
        });
        let unused = w.function("unused", &own, Ty::INT, |d| d.int());
        let maybe = w.function("maybe", &own, Ty::VOID, |d| {
            let called = calls_it(d);
            when(d, called)
        });
        let afterwards = w.function("afterwards", &own, Ty::VOID, |d| {
            let called = calls_it(d);
            let block = d.thunk(called);
            d.hand("held", "after_response", block)
        });
        let wrapped = w.function("wrapped", &own, check, |d| {
            let called = calls_it(d);
            d.thunk(called)
        });
        let each_day = w.function("each_day", &own, Ty::INT, |d| {
            let block = d.lambda(&[("day", Ty::STR)], |d, _| {
                let called = calls_it(d);
                and_four(d, called)
            });
            let (monday, tuesday) = (d.text(), d.text());
            let days = d.list(vec![monday, tuesday]);
            let args = vec![ArgValue::Expr(days), ArgValue::Expr(block)];
            let ty = d.w.types().list(Ty::INT);
            let all = d.library(map, &[Ty::STR, Ty::INT], args, ty);
            and_four(d, all)
        });
        let retry = w.runner("app", "retry");
        Shelf {
            unauthorized,
            forbidden,
            check,
            next,
            request,
            response,
            retry,
            keyed,
            noted,
            tried,
            stored,
            both,
            passed,
            unused,
            maybe,
            afterwards,
            wrapped,
            each_day,
        }
    }

    /// `() => keyed()`.
    fn block(&self, d: &mut Draw<'_>) -> ExprId {
        let called = d.call(self.keyed, vec![]);
        d.thunk(called)
    }
}

/// `if true { then }`.
fn when(d: &mut Draw<'_>, then: ExprId) -> ExprId {
    let kind = ExprKind::If {
        cond: d.yes(),
        then,
        otherwise: None,
    };
    d.expr(Ty::VOID, kind)
}

/// The answer for a context `desk`.
#[track_caller]
fn desk(draw: impl FnOnce(&mut Draw<'_>, &Shelf) -> ExprId) -> (Refusal, Made, DefId) {
    let mut w = World::new();
    let shelf = Shelf::new(&mut w);
    let desk = w.context("desk", Ty::INT, |d| draw(d, &shelf));
    w.route(Verb::Get, &[], &[], |d| d.context(desk));
    ends(w, desk)
}

/// The answer for a middleware function: one that gets the request and `next`.
#[track_caller]
fn middleware(draw: impl FnOnce(&mut World, &Shelf) -> DefId) -> &'static str {
    let mut w = World::new();
    let shelf = Shelf::new(&mut w);
    let m = draw(&mut w, &shelf);
    // The handler, which `next` stands for, refuses.
    let forbidden = shelf.forbidden;
    w.route(Verb::Get, &[], &[], |d| {
        let (require, four) = (requires(d, forbidden), d.int());
        d.then(vec![require], four)
    });
    kind(ends(w, m).0)
}

#[track_caller]
fn ends(w: World, asked: DefId) -> (Refusal, Made, DefId) {
    let made = w.finish();
    let answer = agree(&made.calls())[&made.body(asked)];
    (answer, made, asked)
}

fn m(w: &mut World, shelf: &Shelf, draw: impl FnOnce(&mut Draw<'_>) -> ExprId) -> DefId {
    let own = [("r", shelf.request), ("next", shelf.next)];
    w.function("m", &own, shelf.response, draw)
}

// ── Contexts ───────────────────────────────────────────────────────────────

/// 1 to 8 and 24 to 26: what the callee does with the function decides, and not
/// whether it got a name or a lambda.
#[test]
fn a_context_that_hands_a_function_on() {
    type Callees = fn(&Shelf) -> DefId;
    let table: [(&str, Callees, &str); 11] = [
        ("1 and 2, noted", |s| s.noted, "can"),
        ("3, tried", |s| s.tried, "-"),
        ("4, stored", |s| s.stored, "-"),
        ("5, both", |s| s.both, "can"),
        ("6, passed", |s| s.passed, "can"),
        ("7, unused", |s| s.unused, "-"),
        ("8, maybe", |s| s.maybe, "can"),
        ("24, afterwards", |s| s.afterwards, "-"),
        ("25, wrapped", |s| s.wrapped, "-"),
        ("26, each_day", |s| s.each_day, "can"),
        ("no call at all", |s| s.keyed, "-"),
    ];
    for (name, callee, expected) in table {
        for by_name in [true, false] {
            let (answer, ..) = desk(|d, s| {
                let check = match by_name {
                    true => d.named(s.keyed),
                    false => s.block(d),
                };
                if callee(s) == s.keyed {
                    return and_four(d, check);
                }
                let called = d.call(callee(s), vec![check]);
                and_four(d, called)
            });
            assert_eq!(kind(answer), expected, "{name}, by its name: {by_name}");
        }
    }
}

/// 9: a lambda that a `let` holds, called in a branch.
#[test]
fn a_context_that_calls_what_a_let_holds() {
    let (answer, ..) = desk(|d, s| {
        let block = s.block(d);
        let (stmt, check) = d.let_("check", block);
        let check = d.local(check);
        let called = d.call_value(check, vec![]);
        let (called, four) = (when(d, called), d.int());
        let called = d.stmt(called);
        d.then(vec![stmt, called], four)
    });
    assert_eq!(kind(answer), "can");
}

/// 10: a call of what is in a list. The call is named.
#[test]
fn a_context_that_calls_what_a_list_holds() {
    let place = Cell::new(None);
    let (answer, made, desk) = desk(|d, s| {
        let block = s.block(d);
        let list = d.list(vec![block]);
        let (stmt, checks) = d.let_("checks", list);
        let subject = d.local(checks);
        let at = crate::hir::At::One(d.int());
        let first = d.expr(s.check, ExprKind::Index { subject, at });
        let called = d.call_value(first, vec![]);
        place.set(Some(Node::Expr(called)));
        let (called, four) = (d.stmt(called), d.int());
        d.then(vec![stmt, called], four)
    });
    let body = made.body(desk);
    let node = place.get().expect("it was drawn");
    assert_eq!(answer, Refusal::Unclear { body, node });
}

/// 11: the caller takes the error.
#[test]
fn a_context_that_catches() {
    let (answer, ..) = desk(|d, s| {
        let keyed = d.named(s.keyed);
        let (called, nothing) = (d.call(s.noted, vec![keyed]), nothing(d));
        let caught = d.catch(called, nothing);
        and_four(d, caught)
    });
    assert_eq!(kind(answer), "-");
}

/// 12: a function of the library that runs its block.
#[test]
fn a_context_that_tries_again() {
    let (answer, ..) = desk(|d, s| {
        let block = s.block(d);
        let run = d.run(s.retry, block);
        and_four(d, run)
    });
    assert_eq!(kind(answer), "can");
}

/// 13 and 14: a stream that nobody reads, and one that the context reads itself.
/// There the reading is named.
#[test]
fn a_context_with_a_stream() {
    let makes = |d: &mut Draw<'_>, s: &Shelf| {
        let keyed = s.keyed;
        d.stream(|d, _| {
            let called = d.call(keyed, vec![]);
            and_four(d, called)
        })
    };
    let (answer, ..) = desk(|d, s| {
        let stream = makes(d, s);
        and_four(d, stream)
    });
    assert_eq!(kind(answer), "-");
    let place = Cell::new(None);
    let (answer, made, desk) = desk(|d, s| {
        let stream = makes(d, s);
        let (stmt, stream) = d.let_("s", stream);
        let stream = d.local(stream);
        let read = d.collect(stream);
        place.set(Some(Node::Expr(read)));
        let read = and_four(d, read);
        d.then(vec![stmt], read)
    });
    let body = made.body(desk);
    let node = place.get().expect("it was drawn");
    assert_eq!(answer, Refusal::Unclear { body, node });
}

/// 25 once more, with a call of what comes back.
#[test]
fn a_context_that_calls_what_it_gets() {
    let (answer, ..) = desk(|d, s| {
        let block = s.block(d);
        let later = d.call(s.wrapped, vec![block]);
        let (stmt, later) = d.let_("later", later);
        let later = d.local(later);
        let called = d.call_value(later, vec![]);
        let (called, four) = (d.stmt(called), d.int());
        d.then(vec![stmt, called], four)
    });
    assert_eq!(kind(answer), "unclear");
}

/// 21 and 22: who is signed in, and who of these belongs to the staff. Both turn
/// callers away, each for itself, and it does not matter how the check is handed on.
#[test]
fn a_context_on_top_of_another() {
    for by_name in [true, false] {
        let mut w = World::new();
        let shelf = Shelf::new(&mut w);
        let user = w.context("user", Ty::INT, |d| {
            let require = requires(d, shelf.unauthorized);
            let four = d.int();
            d.then(vec![require], four)
        });
        let admins_only = w.function("admins_only", &[], Ty::VOID, |d| {
            let user = d.context(user);
            let one = d.int();
            let (cond, error) = (d.equal(user, one), d.made(shelf.forbidden, vec![]));
            let require = d.require(cond, Otherwise::Error(error));
            d.block(vec![require], None)
        });
        let own = [("what", Ty::STR), ("check", shelf.check)];
        let noted = w.function("noted", &own, Ty::VOID, |d| {
            let check = d.param(1);
            let called = d.call_value(check, vec![]);
            d.only(called)
        });
        let staff = w.context("staff", Ty::INT, |d| {
            let what = d.text();
            let check = match by_name {
                true => d.named(admins_only),
                false => {
                    let called = d.call(admins_only, vec![]);
                    d.thunk(called)
                }
            };
            let (noted, user) = (d.call(noted, vec![what, check]), d.context(user));
            let noted = d.stmt(noted);
            d.then(vec![noted], user)
        });
        // It reads `user`, and is no guard for that.
        let name = w.context("name", Ty::INT, |d| d.context(user));
        w.route(Verb::Get, &[], &[], |d| {
            let (staff, name) = (d.context(staff), d.context(name));
            let staff = d.stmt(staff);
            d.then(vec![staff], name)
        });
        let made = w.finish();
        let calls = made.calls();
        let mut refusals = Refusals::new(&calls);
        let mut of = |def: DefId| refusals.of(made.body(def));
        assert_eq!(of(user), Refusal::Can);
        assert_eq!(of(staff), Refusal::Can, "by its name: {by_name}");
        assert_eq!(of(name), Refusal::Never);
        agree(&calls);
    }
}

// ── Functions for `use` ────────────────────────────────────────────────────

/// 15: what `next` throws is the handler's, also through a helper.
#[test]
fn the_rest_of_the_request_is_not_its_own() {
    let timed = middleware(|w, s| {
        let timed = w.function("timed", &[("go", s.next)], s.response, |d| {
            let called = calls_it(d);
            let (stmt, out) = d.let_("out", called);
            let out = d.local(out);
            d.then(vec![stmt], out)
        });
        m(w, s, |d| {
            let next = d.param(1);
            d.call(timed, vec![next])
        })
    });
    assert_eq!(timed, "-");
}

/// 16: a helper that has a refusal of its own.
#[test]
fn a_helper_that_refuses_by_itself() {
    let sealed = middleware(|w, s| {
        let forbidden = s.forbidden;
        let sealed = w.function("sealed", &[("go", s.next)], s.response, |d| {
            let (called, thrown) = (calls_it(d), d.throws(forbidden));
            d.catch(called, thrown)
        });
        m(w, s, |d| {
            let next = d.param(1);
            d.call(sealed, vec![next])
        })
    });
    assert_eq!(sealed, "can");
}

/// 17: a helper with two parameters, of which one is `next`.
#[test]
fn a_helper_that_calls_both() {
    for (first, expected) in [(true, "can"), (false, "-")] {
        let in_turn = middleware(|w, s| {
            let own = [("first", s.check), ("then", s.next)];
            let in_turn = w.function("in_turn", &own, s.response, |d| {
                let then = d.param(1);
                let then = d.call_value(then, vec![]);
                if !first {
                    return then;
                }
                let called = calls_it(d);
                let called = d.stmt(called);
                d.then(vec![called], then)
            });
            m(w, s, |d| {
                let (keyed, next) = (d.named(s.keyed), d.param(1));
                d.call(in_turn, vec![keyed, next])
            })
        });
        assert_eq!(in_turn, expected, "the first is called: {first}");
    }
}

/// 18 and 19: `sudo` is over with its block, and `after_commit` comes later.
#[test]
fn a_block_that_runs_now_or_later() {
    let sudo = middleware(|w, s| {
        m(w, s, |d| {
            let (keyed, next) = (d.call(s.keyed, vec![]), d.param(1));
            let (keyed, next) = (d.stmt(keyed), d.call_value(next, vec![]));
            let both = d.then(vec![keyed], next);
            d.sudo(both)
        })
    });
    assert_eq!(sudo, "can");
    let later = middleware(|w, s| {
        m(w, s, |d| {
            let block = s.block(d);
            let hand = d.hand("held", "after_commit", block);
            let (hand, next) = (d.stmt(hand), d.param(1));
            let next = d.call_value(next, vec![]);
            d.then(vec![hand], next)
        })
    });
    assert_eq!(later, "-");
}

/// 20: a stamp on the response that may fail and then is left out.
#[test]
fn a_stamp_that_may_fail() {
    let stamp = middleware(|w, s| {
        let (unauthorized, forbidden) = (s.unauthorized, s.forbidden);
        let visitor = w.context("visitor", Ty::INT, |d| d.throws(unauthorized));
        let own = [("out", s.response), ("who", Ty::INT)];
        let stamped = w.function("stamped", &own, s.response, |d| {
            let (require, out) = (requires(d, forbidden), d.param(0));
            d.then(vec![require], out)
        });
        m(w, s, |d| {
            let next = d.param(1);
            let next = d.call_value(next, vec![]);
            let (stmt, out) = d.let_("out", next);
            let (given, visitor) = (d.local(out), d.context(visitor));
            let stamped = d.call(stamped, vec![given, visitor]);
            let out = d.local(out);
            let caught = d.catch(stamped, out);
            d.then(vec![stmt], caught)
        })
    });
    assert_eq!(stamp, "-");
}

/// 23: a public route asks the same contexts, so what makes one a guard does not
/// depend on who reads it.
#[test]
fn a_public_route_changes_nothing() {
    for by_name in [true, false] {
        let mut w = World::new();
        let shelf = Shelf::new(&mut w);
        let desk = w.context("desk", Ty::INT, |d| {
            let check = match by_name {
                true => d.named(shelf.keyed),
                false => shelf.block(d),
            };
            let noted = d.call(shelf.noted, vec![check]);
            and_four(d, noted)
        });
        let parent = crate::hir::Parent::Module(crate::ty::Id::new(0));
        let route = w.route_in(parent, Verb::Get, &[], &[], &["public"], |d| {
            d.context(desk)
        });
        w.option(route, 0, Ty::BOOL, |d| d.yes());
        let made = w.finish();
        let answers = agree(&made.calls());
        assert_eq!(answers[&made.body(desk)], Refusal::Can);
        assert_eq!(answers[&made.body(route)], Refusal::Never);
    }
}
