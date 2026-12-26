//! The errors that somebody wrote down (§12.6(2)): one program for each line of
//! what is followed, and for what is left out.

use super::by_hand::shown;
use super::world::{Draw, Has, Made, P, World, col, positional};
use crate::errors::written;
use crate::hir::{ArgParam, ArgValue, Callee, ExprId, Otherwise, Parent, Segment, Verb};
use crate::ty::{DefId, ParamForm, PolicyAction, Ty, TypeRef};

/// Functions with what is written in each, and with its set, which has more.
type Cases = Vec<(DefId, &'static str, &'static str)>;

fn check(made: &Made, cases: &Cases) {
    let calls = made.calls();
    let inferred = made.inferred();
    for &(def, expected, whole) in cases {
        let body = made.body(def);
        let name = made.program.types.path(def);
        let found = written(&calls, body);
        assert_eq!(shown(&made.program, &found), expected, "`{name}`");
        let set = made.sets(&inferred, body);
        let own = set.split(" | ").next();
        assert_eq!(own, Some(whole), "the set of `{name}`");
    }
}

/// Only a `throw` and a `require` add, and an `Error` that came from somewhere
/// is not written: *any* is never among them.
#[test]
fn a_throw_and_a_require_are_written() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let any = w.lib_ty("Error", &[]);
    let invalid = w.lib("Invalid");
    let table = w.table("Shelf", &[col("n", Ty::INT)], Has::default());
    let row = table.row;
    let open = w.plain("std.db", "open", &[invalid], &[], Ty::INT);
    let mut cases = Cases::new();
    cases.push((w.thrower("throws", a), "A", "A"));
    let rethrows = w.function("rethrows", &[("e", any)], Ty::INT, |d| {
        let error = d.param(0);
        d.throw(error)
    });
    cases.push((rethrows, "-", "any"));
    for (name, expected, whole) in [
        ("bare", "Forbidden", "Forbidden"),
        ("message", "Invalid", "Invalid"),
        ("error", "A", "A"),
        ("unknown", "-", "any"),
    ] {
        let def = w.function(name, &[("e", any)], Ty::INT, |d| {
            let otherwise = match name {
                "bare" => Otherwise::Bare,
                "message" => Otherwise::Message(d.text()),
                "error" => Otherwise::Error(d.made(a, vec![])),
                _ => Otherwise::Error(d.param(0)),
            };
            let yes = d.yes();
            let (require, one) = (d.require(yes, otherwise), d.int());
            d.then(vec![require], one)
        });
        cases.push((def, expected, whole));
    }
    let one = w.function("one", &[], row, |d| {
        let query = d.query(&table);
        d.of_value(query, "one", vec![], row)
    });
    cases.push((one, "-", "NotFound"));
    let parses = w.function("parses", &[], Ty::INT, |d| {
        let text = d.text();
        let args = positional(vec![text], ArgParam::Param);
        d.called(Ty::INT, Callee::Parse(Ty::INT), args)
    });
    cases.push((parses, "-", "Invalid"));
    let opens = w.function("opens", &[], Ty::INT, |d| {
        d.library(open, &[], vec![], Ty::INT)
    });
    cases.push((opens, "-", "Invalid"));
    check(&w.finish(), &cases);
}

/// What a body calls is a part of it, as deep as that goes, also in a ring.
#[test]
fn a_call_is_followed() {
    let mut w = World::new();
    let [a, b] = w.errors(["A", "B"]);
    let [one, two] = ["one", "two"].map(|name| {
        let def = w.define(name);
        w.header(def, &[], &[], Ty::INT);
        def
    });
    w.function_at(one, &[], Ty::INT, |d| {
        let (two, thrown) = (d.call(two, vec![]), d.throws(a));
        let two = d.stmt(two);
        d.then(vec![two], thrown)
    });
    w.function_at(two, &[], Ty::INT, |d| {
        let (one, thrown) = (d.call(one, vec![]), d.throws(b));
        let one = d.stmt(one);
        d.then(vec![one], thrown)
    });
    let callee = w.with_default("callee", |d| d.throws(a));
    let default = w.function("default", &[], Ty::INT, |d| d.call(callee, vec![]));
    let calls = w.function("calls", &[], Ty::INT, |d| d.call(two, vec![]));
    let cases = vec![
        (one, "A B", "A B"),
        (two, "A B", "A B"),
        (calls, "A B", "A B"),
        (default, "A", "A"),
    ];
    check(&w.finish(), &cases);
}

/// So is the reading of a value from outside, with the defaults in it.
#[test]
fn a_decoder_is_followed() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let (inner, _) = w.record_with_default("Inner", |d| d.throws(a));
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
        (def, "A", "A")
    });
    check(&w.finish(), &cases.into());
}

/// A function by its name is followed where it is over with the call, and a
/// lambda wherever what it throws comes out, but for a producer.
#[test]
fn what_is_given_is_followed_by_its_place() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let risky = w.thrower("risky", a);
    let retry = w.runner("app", "retry");
    let thunk = w.types().function(&[], Ty::INT);
    let apply = w.function("apply", &[("f", thunk)], Ty::INT, |d| {
        let f = d.param(0);
        d.call_value(f, vec![])
    });
    let field = w.field("f", thunk);
    let keeper = w.record("Keeper", &[field]);
    let holds = w.error_with("Holds", &[field]);
    let choice = w.choice("Choice", &[field]);
    type Gives<'a> = &'a dyn Fn(&mut Draw<'_>, ExprId) -> ExprId;
    // By name, by a lambda, and what is thrown.
    let places: [(&str, Gives<'_>, [&str; 3]); 7] = [
        ("library", &|d, f| d.run(retry, f), ["A", "A", "A"]),
        ("sudo", &|d, f| d.sudo_of(f), ["A", "A", "A"]),
        ("handed", &|d, f| d.call(apply, vec![f]), ["-", "A", "A"]),
        (
            "after_commit",
            &|d, f| d.hand("held", "after_commit", f),
            ["-", "-", "-"],
        ),
        (
            "constructor",
            &|d, f| {
                let args = positional(vec![f], ArgParam::Param);
                d.called(keeper, Callee::Record(keeper), args)
            },
            ["-", "-", "A"],
        ),
        ("error", &|d, f| d.made(holds, vec![f]), ["-", "-", "A"]),
        (
            "case",
            &|d, f| {
                let args = positional(vec![f], ArgParam::Param);
                d.called(choice, Callee::Case(0), args)
            },
            ["-", "-", "A"],
        ),
    ];
    let mut cases = Cases::new();
    for (name, gives, [by_name, by_lambda, whole]) in places {
        for (is_named, expected) in [(true, by_name), (false, by_lambda)] {
            let def = w.function(&format!("{name}_{is_named}"), &[], Ty::INT, |d| {
                let f = match is_named {
                    true => d.named(risky),
                    false => {
                        let thrown = d.throws(a);
                        d.thunk(thrown)
                    }
                };
                let given = gives(d, f);
                let (given, one) = (d.stmt(given), d.int());
                d.then(vec![given], one)
            });
            cases.push((def, expected, whole));
        }
    }
    let sink = w.lib_ty("Sink", &[Ty::INT]);
    let produce = w.function("produce", &[("out", sink)], Ty::INT, |d| d.throws(a));
    let all = w.types().stream(Ty::INT);
    let by_name = w.function("stream_of_a_name", &[], all, |d| {
        let produce = d.named(produce);
        d.stream_of(produce)
    });
    let by_lambda = w.function("stream", &[], all, |d| d.stream(|d, _| d.throws(a)));
    let branch = w.function("branch", &[], Ty::INT, |d| {
        let risky = d.call(risky, vec![]);
        let (parallel, one) = (d.parallel(vec![risky]), d.int());
        d.then(vec![parallel], one)
    });
    cases.extend([
        (by_name, "-", "A"),
        (by_lambda, "-", "A"),
        (branch, "A", "A"),
    ]);
    check(&w.finish(), &cases);
}

/// Neither what is only named, nor what a function value may be.
#[test]
fn a_name_and_a_function_value_are_not_followed() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let risky = w.thrower("risky", a);
    let names = w.function("names", &[], Ty::INT, |d| {
        let risky = d.named(risky);
        let (risky, one) = (d.stmt(risky), d.int());
        d.then(vec![risky], one)
    });
    let calls = w.function("calls", &[], Ty::INT, |d| {
        let risky = d.named(risky);
        let some = d.some_of(risky);
        d.call_value(some, vec![])
    });
    let lambda = w.function("lambda", &[], Ty::INT, |d| {
        let thrown = d.throws(a);
        let block = d.thunk(thrown);
        let (stmt, f) = d.let_("f", block);
        let f = d.local(f);
        let called = d.call_value(f, vec![]);
        d.then(vec![stmt], called)
    });
    let cases = vec![(names, "-", "A"), (calls, "-", "A"), (lambda, "-", "A")];
    check(&w.finish(), &cases);
}

/// A context answers for itself: one that only reads another has nothing of it,
/// and neither has whoever reads one. It may call functions that read it.
#[test]
fn another_context_is_not_followed() {
    let mut w = World::new();
    let [a, b] = w.errors(["A", "B"]);
    let user = w.context("user", Ty::INT, |d| d.throws(a));
    let admin = w.context("admin", Ty::INT, |d| {
        let (user, thrown) = (d.context(user), d.throws(b));
        let user = d.stmt(user);
        d.then(vec![user], thrown)
    });
    let only_reads = w.context("only_reads", Ty::INT, |d| d.context(user));
    let reads = w.function("reads", &[], Ty::INT, |d| d.context(admin));
    let own = w.define("own");
    let helper = w.define("helper");
    w.header(helper, &[], &[], Ty::INT);
    w.context_at(own, Ty::INT, |d| {
        let (helper, thrown) = (d.call(helper, vec![]), d.throws(a));
        let helper = d.stmt(helper);
        d.then(vec![helper], thrown)
    });
    w.function_at(helper, &[], Ty::INT, |d| {
        let (own, thrown) = (d.context(own), d.throws(b));
        let own = d.stmt(own);
        d.then(vec![own], thrown)
    });
    let cases = vec![
        (user, "A", "A"),
        (admin, "B", "A B"),
        (only_reads, "-", "A"),
        (reads, "-", "A B"),
        (own, "A B", "A B"),
        // Asked about the function, the context is another one.
        (helper, "B", "A B"),
    ];
    check(&w.finish(), &cases);
}

/// What the library throws for itself was not written by the program, also where
/// it is written in the same language.
#[test]
fn the_library_is_not_followed() {
    let mut w = World::new();
    let unauthorized = w.lib("Unauthorized");
    // The definitions of the library come first.
    let entry = w.written_entry("std.odd", "odd", |d| d.throws(unauthorized));
    let [a] = w.errors(["A"]);
    let calls = w.function("calls", &[], Ty::INT, |d| {
        let (odd, thrown) = (d.library(entry, &[], vec![], Ty::INT), d.throws(a));
        let odd = d.stmt(odd);
        d.then(vec![odd], thrown)
    });
    // The default of a parameter is written there, too.
    let pick = w.entry_with_default("std.odd", "pick", |d| d.throws(unauthorized));
    let leaves_out = w.function("leaves_out", &[], Ty::INT, |d| {
        let callee = Callee::Library {
            entry: pick,
            type_args: Vec::new(),
            job: None,
            choices: Vec::new(),
        };
        d.called_without(Ty::INT, callee, Vec::new(), vec![0])
    });
    // The program may throw an error of the library.
    let throws = w.thrower("throws", unauthorized);
    let cases = vec![
        (calls, "A", "Unauthorized A"),
        (leaves_out, "-", "Unauthorized"),
        (throws, "Unauthorized", "Unauthorized"),
    ];
    check(&w.finish(), &cases);
}

/// A policy answers for itself, and so does what finds the values of a route.
#[test]
fn neither_policies_nor_parameters_are_followed() {
    let mut w = World::new();
    let [a, b] = w.errors(["A", "B"]);
    let has = Has {
        policies: &[PolicyAction::Read],
        ..Has::default()
    };
    let table = w.table("Shelf", &[col("n", Ty::INT)], has);
    w.policy(&table, 0, |d| {
        let (thrown, yes) = (d.throws(a), d.yes());
        let thrown = d.stmt(thrown);
        d.then(vec![thrown], yes)
    });
    let count = w.function("count", &[], Ty::INT, |d| d.count(&table));
    let name = w.name("n");
    let path = [Segment::Param { name, field: None }];
    let route = w.route(Verb::Get, &path, &[("n", Ty::INT)], |d| {
        let (yes, error) = (d.yes(), d.made(b, vec![]));
        let (require, one) = (d.require(yes, Otherwise::Error(error)), d.int());
        d.then(vec![require], one)
    });
    let cases = vec![(count, "-", "A"), (route, "B", "NotFound Invalid B")];
    check(&w.finish(), &cases);
}

/// What the runtime does around a route is in its set and is not written in its
/// body: the function that an option names, a lambda in one, and the defaults of a
/// record that a parameter reads. Who asks about a route asks about these, too.
#[test]
fn the_header_of_a_route_is_not_followed() {
    let mut w = World::new();
    let [a, b, c] = w.errors(["A", "B", "C"]);
    let risky = w.thrower("risky", a);
    let (note, _) = w.record_with_default("Note", |d| d.throws(c));
    let parent = Parent::Module(crate::ty::Id::new(0));
    let options = ["rate_limit", "cache"];
    let params = [("note", note)];
    let route = w.route_in(parent, Verb::Post, &[], &params, &options, |d| {
        let (yes, error) = (d.yes(), d.made(b, vec![]));
        let (require, one) = (d.require(yes, Otherwise::Error(error)), d.int());
        d.then(vec![require], one)
    });
    let thunk = w.types().function(&[], Ty::INT);
    let named = w.option(route, 0, thunk, |d| d.named(risky));
    let block = w.option(route, 1, thunk, |d| {
        let thrown = d.throws(a);
        d.thunk(thrown)
    });
    let made = w.finish();
    let whole = "BadRequest NotFound UnsupportedMediaType Invalid A B C";
    check(&made, &vec![(route, "B", whole)]);
    // An option is a body like others. In it a function is only named, and nobody
    // runs the lambda.
    let calls = made.calls();
    for site in [named, block] {
        let found = written(&calls, made.site(site));
        assert_eq!(shown(&made.program, &found), "-");
    }
}

/// `catch` and `defer` work as they do in a set.
#[test]
fn a_catch_takes_what_is_written() {
    let mut w = World::new();
    let [a, b] = w.errors(["A", "B"]);
    let any = w.lib_ty("Error", &[]);
    let risky = w.function("risky", &[], Ty::INT, |d| {
        let (yes, error) = (d.yes(), d.made(b, vec![]));
        let (require, thrown) = (d.require(yes, Otherwise::Error(error)), d.throws(a));
        d.then(vec![require], thrown)
    });
    let mut cases = vec![(risky, "A B", "A B")];
    let all = w.function("all", &[], Ty::INT, |d| {
        let (risky, one) = (d.call(risky, vec![]), d.int());
        d.catch(risky, one)
    });
    let named = w.function("named", &[], Ty::INT, |d| {
        let risky = d.call(risky, vec![]);
        d.takes(risky, a)
    });
    let guarded = w.function("guarded", &[], Ty::INT, |d| {
        let (risky, yes, one) = (d.call(risky, vec![]), d.yes(), d.int());
        d.arms(risky, vec![(P::Is(a), Some(yes), one)])
    });
    let handler = w.function("handler", &[], Ty::INT, |d| {
        let (risky, thrown) = (d.call(risky, vec![]), d.throws(b));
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
        d.takes(named, b)
    });
    let beside = w.function("beside", &[], Ty::INT, |d| {
        let (named, other) = (d.call(named, vec![]), d.throws(a));
        let named = d.takes(named, a);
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
        d.takes(run, b)
    });
    cases.extend([
        (all, "-", "-"),
        (named, "B", "B"),
        (guarded, "A B", "A B"),
        (handler, "B", "B"),
        (rethrows, "-", "any"),
        (deferred, "A B", "A B"),
        (of_a_lambda, "A", "A"),
        (through, "-", "-"),
        (beside, "A B", "A B"),
    ]);
    check(&w.finish(), &cases);
}
