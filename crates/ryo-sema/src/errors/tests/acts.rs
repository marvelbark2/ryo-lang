//! What each act adds, one program for each row of the table, and what each
//! [`Place`](crate::calls::Place) makes of a lambda and of a name.

use super::world::{Draw, Has, World, col, positional};
use crate::hir::{
    Arg, ArgParam, ArgValue, Conversion, ErrorSet, ExprId, ExprKind, LiteralKind, Parent, Subject,
    Verb,
};
use crate::ty::{DefId, ParamForm, Ty, TypeRef};

// ── `Runs` ─────────────────────────────────────────────────────────────────

#[test]
fn a_call_throws_what_its_callee_does() {
    let mut w = World::new();
    let [a, b] = w.errors(["A", "B"]);
    let risky = w.thrower("risky", a);
    let calm = w.function("calm", &[], Ty::INT, |d| d.int());
    let both = w.function("both", &[], Ty::INT, |d| {
        let (risky, calm, thrown) = (d.call(risky, vec![]), d.call(calm, vec![]), d.throws(b));
        let stmts = vec![d.stmt(risky), d.stmt(calm)];
        d.then(stmts, thrown)
    });
    let made = w.finish();
    made.have(&[(risky, "A"), (calm, "-"), (both, "A B")]);
}

/// The default of a parameter runs where the call leaves the argument out.
#[test]
fn a_call_throws_what_a_default_does() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let callee = w.with_default("callee", |d| d.throws(a));
    let left_out = w.function("left_out", &[], Ty::INT, |d| d.call(callee, vec![]));
    let given = w.function("given", &[], Ty::INT, |d| {
        let one = d.int();
        d.call(callee, vec![one])
    });
    w.finish()
        .have(&[(callee, "-"), (left_out, "A"), (given, "-")]);
}

/// So does the default of a field, in a constructor and in a value that is read
/// from outside, however deep.
#[test]
fn a_record_throws_what_the_defaults_of_its_fields_do() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let invalid = w.lib("Invalid");
    let (inner, _) = w.record_with_default("Inner", |d| d.throws(a));
    let field = w.field("inner", inner);
    let outer = w.record("Outer", &[field]);
    let made_here = w.function("made_here", &[], inner, |d| {
        let one = d.int();
        let args = positional(vec![one], ArgParam::Param);
        d.called_without(inner, crate::hir::Callee::Record(inner), args, vec![1])
    });
    let decode = w.entry("json", "decode", &[invalid], &["T"], |_, own| {
        (vec![ParamForm::Type(0)], own[0])
    });
    let read = w.function("read", &[], outer, |d| {
        let span = d.w.span;
        let ty = ArgValue::Type(TypeRef { ty: outer, span });
        d.library(decode, &[outer], vec![ty], outer)
    });
    w.finish().have(&[(made_here, "A"), (read, "Invalid A")]);
}

#[test]
fn a_context_throws_where_it_is_read() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let who = w.context("who", Ty::INT, |d| d.throws(a));
    let reads = w.function("reads", &[], Ty::INT, |d| d.context(who));
    let by_request = w.function("by_request", &[], Ty::INT, |d| {
        let req = d.request();
        let (req, one) = (d.stmt(req), d.int());
        d.then(vec![req], one)
    });
    w.finish()
        .have(&[(who, "A"), (reads, "A"), (by_request, "-")]);
}

/// What an entry throws is what its manifest says, and nothing for one that is
/// in no manifest. `run_all` may run every job.
#[test]
fn an_entry_throws_what_its_manifest_says() {
    let mut w = World::new();
    let [invalid, timeout] = ["Invalid", "Timeout"].map(|name| w.lib(name));
    let open = w.plain("std.db", "open", &[invalid, timeout], &[], Ty::INT);
    let odd = w.plain("std.odd", "odd", &[invalid], &[], Ty::INT);
    let run_all = w.plain("std.jobs", "run_all", &[], &[], Ty::INT);
    let [opens, unknown, all] = [open, odd, run_all].map(|entry| {
        let name = w.p.types().text(entry.name).to_owned();
        w.function(&name, &[], Ty::INT, |d| {
            d.library(entry, &[], vec![], Ty::INT)
        })
    });
    // One whose manifest has *any*, with an error by its name beside it.
    let relay = w.plain("std.relay", "relay", &[], &[], Ty::INT);
    let relays = w.function("relays", &[], Ty::INT, |d| {
        d.library(relay, &[], vec![], Ty::INT)
    });
    for (entry, info) in &mut w.library {
        if *entry == relay {
            info.errors = ErrorSet::of([timeout], true);
        }
    }
    let known = w.library.iter().position(|(entry, _)| *entry == odd);
    w.library.remove(known.expect("it was added"));
    w.finish().have(&[
        (opens, "Invalid Timeout"),
        (unknown, "-"),
        (all, "any"),
        (relays, "Timeout any"),
    ]);
}

#[test]
fn a_function_of_a_client_throws_two_errors() {
    let mut w = World::new();
    let ask = w.client(Ty::INT);
    let calls = w.function("calls", &[], Ty::INT, |d| d.call(ask, vec![]));
    let names = w.function("names", &[], Ty::INT, |d| {
        let ask = d.named(ask);
        let (ask, one) = (d.stmt(ask), d.int());
        d.then(vec![ask], one)
    });
    let made = w.finish();
    made.have(&[(calls, "Upstream Timeout"), (names, "Upstream Timeout")]);
    let inferred = made.inferred();
    let clients = inferred.clients.iter();
    let clients: Vec<_> = clients
        .map(|(id, set)| (*id, super::by_hand::shown(&made.program, set)))
        .collect();
    assert_eq!(clients, [(ask, "Upstream Timeout".to_owned())]);
}

/// A function value throws what any function does that is used as a value of its
/// type. A parameter throws nothing here: whoever gives it counts it.
#[test]
fn a_function_value_throws_what_any_of_its_type_does() {
    let mut w = World::new();
    let [a, b, c] = w.errors(["A", "B", "C"]);
    let risky = w.thrower("risky", a);
    let other = w.thrower("other", c);
    let thunk = w.types().function(&[], Ty::INT);
    let of_list = w.function("of_list", &[], Ty::INT, |d| {
        let risky = d.named(risky);
        let risky = d.some_of(risky);
        d.call_value(risky, vec![])
    });
    let elsewhere = w.function("elsewhere", &[], thunk, |d| {
        let thrown = d.throws(b);
        d.thunk(thrown)
    });
    let of_param = w.function("of_param", &[("f", thunk)], Ty::INT, |d| {
        let f = d.param(0);
        d.call_value(f, vec![])
    });
    // Nobody uses this one as a value.
    let calls = w.function("calls", &[], Ty::INT, |d| d.call(other, vec![]));
    w.finish().have(&[
        (of_list, "A B"),
        (elsewhere, "B | B"),
        (of_param, "-"),
        (calls, "C"),
    ]);
}

// ── `Names`, and jobs ──────────────────────────────────────────────────────

/// What a body names counts as if it were called (§9.8(2)).
#[test]
fn a_name_throws_like_a_call() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let risky = w.thrower("risky", a);
    let names = w.function("names", &[], Ty::INT, |d| {
        let risky = d.named(risky);
        let (risky, one) = (d.stmt(risky), d.int());
        d.then(vec![risky], one)
    });
    let has_lambda = w.function("has_lambda", &[], Ty::INT, |d| {
        let thrown = d.throws(a);
        let lambda = d.thunk(thrown);
        let (lambda, one) = (d.stmt(lambda), d.int());
        d.then(vec![lambda], one)
    });
    w.finish().have(&[(names, "A"), (has_lambda, "A | A")]);
}

/// So does the name of an entry that makes a stream of others, which runs what it is
/// given only when somebody reads that.
#[test]
fn the_name_of_what_maps_a_stream_throws_like_a_call() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let numbers = w.types().stream(Ty::INT);
    let step = w.types().function(&[Ty::INT], Ty::INT);
    let maps = w.types().function(&[numbers, step], numbers);
    let map = w.plain("streams", "map", &[a], &[numbers, step], numbers);
    let names = w.function("names", &[], maps, |d| d.named_entry(map, maps));
    let through = w.function("through", &[("all", numbers)], numbers, |d| {
        let (all, step) = (d.param(0), d.lambda(&[("n", Ty::INT)], |d, _| d.int()));
        let args = vec![ArgValue::Expr(all), ArgValue::Expr(step)];
        d.library(map, &[], args, numbers)
    });
    w.finish().have(&[(names, "A"), (through, "A | -")]);
}

/// A job that is called runs at once. One that is given to `enqueue` runs later
/// and throws to nobody here (§22.1(2)).
#[test]
fn a_job_throws_where_it_is_called_and_not_where_it_is_given() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let job = w.job("tidy", |d| {
        let thrown = d.throws(a);
        d.only(thrown)
    });
    let enqueue = w.entry("jobs_app", "enqueue", &[], &[], |_, _| {
        (vec![ParamForm::Job], Ty::VOID)
    });
    let calls = w.function("calls", &[], Ty::VOID, |d| d.call(job, vec![]));
    let gives = w.function("gives", &[], Ty::VOID, |d| {
        let span = d.w.span;
        d.library(
            enqueue,
            &[],
            vec![ArgValue::Job { def: job, span }],
            Ty::VOID,
        )
    });
    w.finish().have(&[(job, "A"), (calls, "A"), (gives, "-")]);
}

// ── `Given` ────────────────────────────────────────────────────────────────

/// Two functions that give `() -> int` to something: one a lambda that throws
/// `A`, the other the name of a function that does.
fn given_twice(
    w: &mut World,
    risky: DefId,
    a: DefId,
    result: Ty,
    give: impl Fn(&mut Draw<'_>, ExprId) -> ExprId,
) -> [DefId; 2] {
    let by_lambda = w.function("by_lambda", &[], result, |d| {
        let thrown = d.throws(a);
        let lambda = d.thunk(thrown);
        give(d, lambda)
    });
    let by_name = w.function("by_name", &[], result, |d| {
        let name = d.named(risky);
        give(d, name)
    });
    [by_lambda, by_name]
}

/// A table with a column that is a number, and nothing that may go wrong.
fn plain_table(w: &mut World) -> super::world::Tabled {
    w.table("Shelf", &[col("n", Ty::INT)], Has::default())
}

/// The library is over with it when it returns, and so is a `sudo`.
#[test]
fn what_the_library_runs_throws() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let risky = w.thrower("risky", a);
    let library = given_twice(&mut w, risky, a, Ty::VOID, |d, f| d.hand("app", "retry", f));
    let sudo = given_twice(&mut w, risky, a, Ty::INT, |d, f| d.sudo_of(f));
    // These keep it to themselves, which nothing here says yet.
    let expected = given_twice(&mut w, risky, a, Ty::VOID, |d, f| {
        d.hand("test", "expect_throws", f)
    });
    let made = w.finish();
    for [by_lambda, by_name] in [library, sudo, expected] {
        made.have(&[(by_lambda, "A | A"), (by_name, "A")]);
    }
}

/// A function of the program may run what it is given, and so may whoever has the
/// value of a `sudo` that may be sent later.
#[test]
fn what_is_handed_on_throws() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let risky = w.thrower("risky", a);
    let table = plain_table(&mut w);
    let thunk = w.types().function(&[], Ty::INT);
    let apply = w.function("apply", &[("f", thunk)], Ty::INT, |d| {
        let f = d.param(0);
        d.call_value(f, vec![])
    });
    let [by_lambda, by_name] =
        given_twice(&mut w, risky, a, Ty::INT, |d, f| d.call(apply, vec![f]));
    let query = w.types().query(table.row);
    let find = w.function("find", &[], query, |d| d.throws(a));
    let sudo_by_lambda = w.function("sudo_by_lambda", &[], query, |d| {
        let find = d.call(find, vec![]);
        d.sudo(find)
    });
    let sudo_by_name = w.function("sudo_by_name", &[], query, |d| {
        let find = d.named(find);
        d.sudo_of(find)
    });
    w.finish().have(&[
        (apply, "-"),
        (by_lambda, "A | A"),
        (by_name, "A"),
        (sudo_by_lambda, "A | A"),
        (sudo_by_name, "A"),
    ]);
}

/// A lambda that is only kept throws nothing where it is given. A name there
/// counts by itself, as anywhere (§9.8(2)).
#[test]
fn what_is_kept_does_not_throw() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let risky = w.thrower("risky", a);
    let [by_lambda, by_name] = given_twice(&mut w, risky, a, Ty::VOID, |d, f| {
        let ty = d.ty(f);
        let ty = d.w.types().nullable(ty);
        let f = d.converted(f, Conversion::Nullable, ty);
        d.hand("web_limits", "rate", f)
    });
    w.finish().have(&[(by_lambda, "- | A"), (by_name, "A")]);
}

/// What runs after the commit or the response throws to nobody, also what the
/// name of a function says.
#[test]
fn what_runs_afterwards_does_not_throw() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let risky = w.thrower("risky", a);
    let of = |name: &'static str| move |d: &mut Draw<'_>, f| d.hand("held", name, f);
    let commit = given_twice(&mut w, risky, a, Ty::VOID, of("after_commit"));
    let response = given_twice(&mut w, risky, a, Ty::VOID, of("after_response"));
    let made = w.finish();
    for [by_lambda, by_name] in [commit, response] {
        made.have(&[(by_lambda, "- | A"), (by_name, "-")]);
    }
}

/// What goes wrong with a message ends the connection and is no error of the
/// route (§16.5): neither the block nor the reading of the message.
#[test]
fn what_a_message_does_is_no_error_of_the_route() {
    let mut w = World::new();
    let [a, b] = w.errors(["A", "B"]);
    let (message, _) = w.record_with_default("Message", |d| d.throws(b));
    let on_message = w.function("on_message", &[("m", message)], Ty::INT, |d| d.throws(a));
    let conn = w.lib_ty("Socket", &[message, Ty::INT]);
    let each = w.entry("sockets", "each", &[], &["In", "Out"], |w, own| {
        let conn = w.lib_ty("Socket", own);
        let block = w.types().function(&own[..1], Ty::INT);
        (
            vec![ParamForm::Value(conn), ParamForm::Value(block)],
            Ty::VOID,
        )
    });
    let mut route = |by_name: bool| {
        w.route(Verb::Ws, &[], &[("conn", conn)], |d| {
            let conn = d.param(0);
            let block = match by_name {
                true => d.named(on_message),
                false => d.lambda(&[("m", message)], |d, _| d.throws(a)),
            };
            let args = vec![ArgValue::Expr(conn), ArgValue::Expr(block)];
            d.library(each, &[message, Ty::INT], args, Ty::VOID)
        })
    };
    let (by_lambda, by_name) = (route(false), route(true));
    w.finish().have(&[(by_lambda, "- | A"), (by_name, "-")]);
}

/// A producer throws to whoever reads, and that counts where the stream is made.
#[test]
fn what_a_producer_does_is_thrown_where_the_stream_is_made() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let sink = w.lib_ty("Sink", &[Ty::INT]);
    let produce = w.function("produce", &[("out", sink)], Ty::INT, |d| d.throws(a));
    let all = w.types().stream(Ty::INT);
    let by_lambda = w.function("by_lambda", &[], all, |d| d.stream(|d, _| d.throws(a)));
    let by_name = w.function("by_name", &[], all, |d| {
        let produce = d.named(produce);
        d.stream_of(produce)
    });
    w.finish().have(&[(by_lambda, "A | A"), (by_name, "A")]);
}

/// What is given to an operation on a table runs where that stands (§18.3(3)).
#[test]
fn a_part_of_a_statement_throws() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let table = plain_table(&mut w);
    let own = [("row", table.row)];
    let is_good = w.function("is_good", &own, Ty::BOOL, |d| d.throws(a));
    let query = w.types().query(table.row);
    let by_lambda = w.function("by_lambda", &[], query, |d| {
        let block = d.lambda(&own, |d, _| {
            let (thrown, yes) = (d.throws(a), d.yes());
            let stmts = vec![d.stmt(thrown)];
            d.then(stmts, yes)
        });
        d.where_(&table, block)
    });
    let by_name = w.function("by_name", &[], query, |d| {
        let is_good = d.named(is_good);
        d.where_(&table, is_good)
    });
    w.finish().have(&[(by_lambda, "A | A"), (by_name, "A")]);
}

/// The branches of a `parallel` throw to the statement.
#[test]
fn a_branch_throws() {
    let mut w = World::new();
    let [a, b] = w.errors(["A", "B"]);
    let risky = w.thrower("risky", b);
    let parallel = w.function("parallel", &[], Ty::INT, |d| {
        let (thrown, called) = (d.throws(a), d.call(risky, vec![]));
        let one = d.int();
        let first = {
            let stmts = vec![d.stmt(thrown)];
            d.then(stmts, one)
        };
        let (stmt, last) = (d.parallel(vec![first, called]), d.int());
        d.then(vec![stmt], last)
    });
    w.finish().have(&[(parallel, "A B | A | B")]);
}

/// A component whose rendering is put off is named by the page, and what the tag
/// leaves out has its default (§14.7(1)).
#[test]
fn a_part_that_is_put_off_throws_with_its_defaults() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let badge = w.with_default("Badge", |d| d.throws(a));
    let page = |d: &mut Draw<'_>, given: Option<ExprId>| {
        let of = d.named(badge);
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
    let left_out = w.function("left_out", &[], Ty::HTML, |d| page(d, None));
    let given = w.function("given", &[], Ty::HTML, |d| {
        let one = d.int();
        page(d, Some(one))
    });
    w.finish().have(&[(left_out, "A"), (given, "-")]);
}

// ── The header of a route ──────────────────────────────────────────────────

/// What the options in force have runs for the route. What makes a page of an
/// error does not throw to it, and the functions of `use` answer for themselves.
#[test]
fn a_route_throws_what_its_options_do() {
    let mut w = World::new();
    let [a, b, c] = w.errors(["A", "B", "C"]);
    let risky = w.thrower("risky", b);
    let own = |w: &mut World, options: &[&str]| {
        let parent = Parent::Module(crate::ty::Id::new(0));
        w.route_in(parent, Verb::Get, &[], &[], options, |d| d.int())
    };
    let limited = own(&mut w, &["rate_limit", "cache"]);
    let thunk = w.types().function(&[], Ty::INT);
    let block = w.option(limited, 0, thunk, |d| {
        let thrown = d.throws(a);
        d.thunk(thrown)
    });
    w.option(limited, 1, thunk, |d| d.named(risky));
    let paged = own(&mut w, &["error_page", "use"]);
    w.option(paged, 0, thunk, |d| d.named(risky));
    w.option(paged, 1, thunk, |d| d.named(risky));
    let (group, guard, inside) = w.group(&["cache"], |d| {
        let (yes, error) = (d.yes(), d.made(c, vec![]));
        d.require(yes, crate::hir::Otherwise::Error(error))
    });
    w.option(group, 0, thunk, |d| d.named(risky));
    let made = w.finish();
    // The guard of its group is no part of what a route throws.
    made.have(&[(limited, "A B"), (paged, "-"), (inside, "B")]);
    let inferred = made.inferred();
    assert_eq!(made.sets(&inferred, made.site(guard)), "C");
    assert_eq!(made.sets(&inferred, made.site(block)), "A | A");
}

// ── All units ──────────────────────────────────────────────────────────────

/// Each body and each lambda has an answer, also where something was refused: an
/// error node adds nothing, and what is in it counts.
#[test]
fn each_unit_has_an_answer() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let risky = w.thrower("risky", a);
    let wrong = w.function("wrong", &[], Ty::INT, |d| {
        let (called, thrown) = (d.call(risky, vec![]), d.wrong(vec![]));
        let thrown = d.throw(thrown);
        let block = d.only(thrown);
        let block = d.thunk(block);
        d.wrong(vec![called, block])
    });
    let test = w.test(|d| {
        let called = d.call(risky, vec![]);
        d.only(called)
    });
    let table = w.table(
        "Shelf",
        &[col("n", Ty::INT)],
        Has {
            invariants: 1,
            ..Has::default()
        },
    );
    let made = w.finish();
    made.have(&[(wrong, "A | -"), (test, "A")]);
    let inferred = made.inferred();
    assert_eq!(made.sets(&inferred, made.site(table.invariants[0])), "-");
    assert_eq!(inferred.bodies.len(), made.program.bodies().len());
    let ids: Vec<_> = inferred.bodies.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, made.program.bodies().ids().collect::<Vec<_>>());
}

/// What is no value of an error is not thrown, and a fault has no set (§9.3(1)).
#[test]
fn a_fault_is_in_no_set() {
    let mut w = World::new();
    let faults = w.function("faults", &[], Ty::INT, |d| {
        let one = d.int();
        d.some_of(one)
    });
    let refined = w.function("refined", &[], Ty::DECIMAL, |d| {
        let one = d.int();
        d.converted(one, Conversion::IntToDecimal, Ty::DECIMAL)
    });
    let text = w.function("text", &[], Ty::STR, |d| {
        let kind = LiteralKind::Str;
        d.literal(Ty::STR, kind, "\"x\"")
    });
    let block = w.function("block", &[], Ty::VOID, |d| {
        d.expr(
            Ty::VOID,
            ExprKind::Block(crate::hir::Block {
                stmts: vec![],
                value: None,
            }),
        )
    });
    w.finish()
        .have(&[(faults, "-"), (refined, "-"), (text, "-"), (block, "-")]);
}
