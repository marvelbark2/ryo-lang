//! What `check` refuses and what it lets pass, on programs written by hand.

use super::lab::{Lab, said};
use super::tree::{
    Cond, Function, Lambda, Pen, Source, Stmt, Table, To, Value, Which, World, made,
};
use crate::effects;
use crate::hir::{BodyBuilder, BodyKind, BodyOwner, Callee, ExprId, StmtKind, Subject};
use crate::ty::{LibraryPart, Ty, TypeParamDecl};
use ryo_base::{Severity, Span};
use ryo_sig::Effect;
use std::cell::Cell;

/// What a context is told that needs itself for a policy only.
const BY_POLICY: &str = "a policy asks for it: build and run the query inside `sudo`, or find the \
                         value without it";

/// The effects that are possible when a program starts (§11.2(1)).
const AT_START: [Effect; 3] = [Effect::Env, Effect::FsRead, Effect::Time];

/// A value that does this first.
fn after(d: &mut Pen<'_>, first: ExprId) -> ExprId {
    let yes = d.yes();
    d.with_value(vec![first], Some(yes))
}

fn no_place() -> Cell<Span> {
    let mut w = World::new();
    Cell::new(w.span())
}

/// Each effect has a `let` that has it by itself. Eleven are refused.
#[test]
fn a_let_can_only_look_around() {
    let mut w = World::new();
    let mut expected = Vec::new();
    for effect in Effect::ALL {
        let name = format!("l{}", expected.len());
        let at = no_place();
        w.constant(&name, Ty::BOOL, |d| {
            let act = d.does(effect);
            at.set(d.span_of(act));
            after(d, act)
        });
        expected.push((effect, name, at.get()));
    }
    let lab = Lab::new(w);
    let reports = lab.check();
    let refused = expected.into_iter();
    let refused: Vec<_> = refused
        .filter(|(effect, ..)| !AT_START.contains(effect))
        .collect();
    assert_eq!(refused.len(), 11);
    assert_eq!(reports.len(), 11);
    for (report, (effect, name, at)) in reports.iter().zip(refused) {
        let message = format!(
            "`{name}` is evaluated when the program starts, and cannot do this there: {effect}"
        );
        assert_eq!(report.message(), message);
        assert_eq!(report.code().to_string(), "EFF0001");
        assert_eq!(report.severity(), Severity::Error);
        assert_eq!(report.span(), at);
        assert_eq!(report.hints().len(), 1);
        let related = report.related();
        assert_eq!(related.len(), 1);
        assert_eq!(related[0].message, format!("`{effect}` begins here"));
        assert_eq!(related[0].span, at);
    }
}

/// What a `let` only makes or names counts, and so does what waits for a commit
/// or a response.
#[test]
fn a_let_answers_for_what_it_names() {
    let mut w = World::new();
    let writer = w.plain("writer", |d| d.does(Effect::DbWrite));
    let quiet = w.plain("quiet", |d| d.does(Effect::Time));
    let thunk = w.thunk();
    w.constant("names", thunk, |d| d.named(writer));
    w.constant("makes", thunk, |d| d.thunk(|d| d.does(Effect::Sh)));
    w.constant("calls", Ty::BOOL, |d| {
        let call = d.call_def(writer, Vec::new());
        after(d, call)
    });
    for (name, entry) in [("commits", "after_commit"), ("answers", "after_response")] {
        w.constant(name, Ty::BOOL, |d| {
            let block = d.thunk(|d| d.does(Effect::Emit));
            let given = d.give("held", entry, block);
            after(d, given)
        });
    }
    w.constant("names_quiet", thunk, |d| d.named(quiet));
    w.constant("makes_quiet", thunk, |d| d.thunk(|d| d.waits()));
    let lab = Lab::new(w);
    let start = "is evaluated when the program starts, and cannot do this there";
    assert_eq!(
        said(&lab.check()),
        [
            format!(
                "EFF0001 `names` {start}: db.write\n  through `writer`\n  `db.write` begins here"
            ),
            format!(
                "EFF0001 `makes` {start}: sh\n  through a function that is written here\n  \
                 `sh` begins here"
            ),
            format!(
                "EFF0001 `calls` {start}: db.write\n  through `writer`\n  `db.write` begins here"
            ),
            format!(
                "EFF0001 `commits` {start}: emit\n  through a function that is written here\n  \
                 `emit` begins here"
            ),
            format!(
                "EFF0001 `answers` {start}: emit\n  through a function that is written here\n  \
                 `emit` begins here"
            ),
        ]
    );
}

/// One report names all that is too much, at the first node that has any of it.
#[test]
fn a_report_names_every_effect() {
    let mut w = World::new();
    let at = no_place();
    w.constant("all", Ty::BOOL, |d| {
        let first = d.does(Effect::Env);
        let second = d.does(Effect::Sh);
        at.set(d.span_of(second));
        let third = d.does(Effect::DbRead);
        let yes = d.yes();
        d.with_value(vec![first, second, third], Some(yes))
    });
    let lab = Lab::new(w);
    let reports = lab.check();
    assert_eq!(reports.len(), 1);
    let message = "`all` is evaluated when the program starts, and cannot do this there: \
                   db.read, sh";
    assert_eq!(reports[0].message(), message);
    assert_eq!(reports[0].span(), at.get());
    // The way is that of the first in the message.
    assert_eq!(reports[0].related()[0].message, "`db.read` begins here");
}

/// An option may be a function, or hold one: what that does later is its own
/// affair. What finds the value is evaluated at the start.
#[test]
fn an_option_answers_for_what_it_evaluates() {
    let mut w = World::new();
    let writer = w.plain("writer", |d| d.does(Effect::DbWrite));
    let maker = w.declare("maker", &[], Ty::BOOL);
    w.draw(maker, |d, _| {
        let act = d.does(Effect::NetRead);
        after(d, act)
    });
    let thunk = w.thunk();
    let maybe = w.p.types_mut().nullable(thunk);
    // Accepted: a name, a lambda, one that is kept, and what looks around.
    w.option("on_open", thunk, |d| d.named(writer));
    w.option("on_close", thunk, |d| d.thunk(|d| d.does(Effect::Sh)));
    w.option("on_error", maybe, |d| {
        let block = d.thunk(|d| d.does(Effect::Sh));
        d.nullable(block)
    });
    w.option("keeps", Ty::BOOL, |d| {
        let block = d.thunk(|d| d.does(Effect::Sh));
        let block = d.nullable(block);
        let entry = d.w.entry("doers", "keep", &[maybe], Ty::VOID);
        let kept = d.call_entry(entry, vec![block], Ty::VOID);
        after(d, kept)
    });
    w.option("key", Ty::BOOL, |d| {
        let look = AT_START.map(|effect| d.does(effect));
        let yes = d.yes();
        d.with_value(look.to_vec(), Some(yes))
    });
    // Refused: what a call does, and what something runs that is given.
    w.option("limit", Ty::BOOL, |d| d.call_def(maker, Vec::new()));
    w.option("roles", Ty::BOOL, |d| {
        let block = d.thunk(|d| d.does(Effect::StateWrite));
        let run = d.give("doers", "run", block);
        after(d, run)
    });
    w.option("later", Ty::BOOL, |d| {
        let block = d.thunk(|d| d.does(Effect::Emit));
        let given = d.give("held", "after_response", block);
        after(d, given)
    });
    w.option("title", Ty::BOOL, |d| {
        let name = d.named(writer);
        let (bound, local) = d.bind(name);
        let value = d.local(local);
        let call = d.call_value(value, Vec::new());
        let call = d.stmt(StmtKind::Expr(call));
        let yes = d.yes();
        let pieces = [bound, call].map(super::tree::Piece::Stmt);
        d.block(pieces.into(), Some(yes))
    });
    let lab = Lab::new(w);
    let start = "is evaluated when the program starts, and cannot do this there";
    assert_eq!(
        said(&lab.check()),
        [
            format!(
                "EFF0002 the option `limit` {start}: net.read\n  through `maker`\n  \
                 `net.read` begins here"
            ),
            format!(
                "EFF0002 the option `roles` {start}: state.write\n  \
                 through a function that is written here\n  `state.write` begins here"
            ),
            format!(
                "EFF0002 the option `later` {start}: emit\n  \
                 through a function that is written here\n  `emit` begins here"
            ),
            // The summary of the type has all functions that are values.
            format!(
                "EFF0002 the option `title` {start}: db.write, emit, state.write, sh\n  \
                 through a value that may be any function of its type\n  through `writer`\n  \
                 `db.write` begins here"
            ),
        ]
    );
}

/// What an option hands to a function runs there, and one of a client is called
/// at once.
#[test]
fn an_option_answers_for_what_it_hands_on() {
    let mut w = World::new();
    let thunk = w.thunk();
    let calls_it = w.declare("calls_it", &[thunk], Ty::BOOL);
    w.draw(calls_it, |d, params| {
        let own = d.local(params[0]);
        let call = d.call_value(own, Vec::new());
        after(d, call)
    });
    let send = w.client(None, &[(crate::hir::Verb::Post, None)])[0];
    w.option("limit", Ty::BOOL, |d| {
        let block = d.thunk(|d| d.does(Effect::Sh));
        d.call_def(calls_it, vec![block])
    });
    w.option("roles", Ty::BOOL, |d| {
        let call = d.call_def(send, Vec::new());
        after(d, call)
    });
    let lab = Lab::new(w);
    let start = "is evaluated when the program starts, and cannot do this there";
    assert_eq!(
        said(&lab.check()),
        [
            format!(
                "EFF0002 the option `limit` {start}: sh\n  \
                 through a function that is written here\n  `sh` begins here"
            ),
            format!("EFF0002 the option `roles` {start}: net.write\n  `net.write` begins here"),
        ]
    );
}

/// Types that hold each other are read together. What the default of one does
/// counts for each of them, whichever is asked for first.
#[test]
fn types_that_hold_each_other_have_the_effects_of_all() {
    const ALL: usize = 4;
    for with_effect in 0..ALL {
        let mut w = World::new();
        let decode = w.maker_of_any("json", "decode");
        let all: Vec<_> = (0..ALL)
            .map(|n| w.declare_record(&format!("Part{n}")))
            .collect();
        for (n, &(def, _)) in all.iter().enumerate() {
            let next = w.p.types_mut().list(all[(n + 1) % ALL].1);
            let site = w.fill_record(def, &[next]);
            w.draw_default(site, |d| match n == with_effect {
                true => {
                    let act = d.does(Effect::Sh);
                    after(d, act)
                }
                false => d.yes(),
            });
        }
        for (n, &(_, ty)) in all.iter().enumerate() {
            w.option(&format!("reads{n}"), Ty::BOOL, |d| {
                let value = d.make_with(decode, ty);
                let yes = d.yes();
                d.with_value(vec![value], Some(yes))
            });
        }
        let lab = Lab::new(w);
        assert_eq!(lab.check().len(), ALL, "{with_effect}");
    }
}

/// The function that is given to `update` finds a value and does nothing else,
/// however it is written (§11.7(2)).
#[test]
fn an_update_runs_a_function_that_only_finds_a_value() {
    let mut w = World::new();
    let step = w.p.types_mut().function(&[Ty::INT], Ty::INT);
    let update = w.entry("turns_app", "update", &[step], Ty::INT);
    let [plain, writes] = ["plain", "writes"].map(|name| w.declare(name, &[Ty::INT], Ty::INT));
    w.draw(plain, |d, params| d.local(params[0]));
    w.draw(writes, |d, params| {
        let act = d.does(Effect::DbWrite);
        let own = d.local(params[0]);
        d.with_value(vec![act], Some(own))
    });
    let mut places = Vec::new();
    // By a lambda, by a name, through a local.
    for (n, effect) in [(0, None), (1, Some(Effect::Time))] {
        let user = w.declare(&format!("by_lambda{n}"), &[], Ty::VOID);
        w.draw(user, |d, _| {
            let given = d.lambda_of(&[Ty::INT], |d, params| {
                let acts = effect.map(|effect| d.does(effect));
                let own = d.local(params[0]);
                d.with_value(acts.into_iter().collect(), Some(own))
            });
            places.push(d.span_of(given));
            let call = d.call_entry(update, vec![given], Ty::INT);
            d.all(vec![call])
        });
    }
    for (name, target) in [("by_name0", plain), ("by_name1", writes)] {
        let user = w.declare(name, &[], Ty::VOID);
        w.draw(user, |d, _| {
            let given = d.named(target);
            places.push(d.span_of(given));
            let call = d.call_entry(update, vec![given], Ty::INT);
            d.all(vec![call])
        });
    }
    // What it leaves for later counts as well.
    let user = w.declare("by_later", &[], Ty::VOID);
    w.draw(user, |d, _| {
        let given = d.lambda_of(&[Ty::INT], |d, params| {
            let block = d.thunk(|d| d.does(Effect::Sh));
            let later = d.give("held", "after_commit", block);
            let own = d.local(params[0]);
            d.with_value(vec![later], Some(own))
        });
        places.push(d.span_of(given));
        let call = d.call_entry(update, vec![given], Ty::INT);
        d.all(vec![call])
    });
    // A parameter may be any function of its type that the program has.
    let user = w.declare("by_param", &[step], Ty::VOID);
    w.draw(user, |d, params| {
        let given = d.local(params[0]);
        places.push(d.span_of(given));
        let call = d.call_entry(update, vec![given], Ty::INT);
        d.all(vec![call])
    });
    let lab = Lab::new(w);
    let reports = lab.check();
    let says = "a function that is given to `update` cannot do anything but find the new value, \
                and this one does";
    assert_eq!(
        said(&reports),
        [
            format!(
                "EFF0003 {says}: time\n  through a function that is written here\n  \
                 `time` begins here"
            ),
            format!("EFF0003 {says}: db.write\n  through `writes`\n  `db.write` begins here"),
            format!(
                "EFF0003 {says}: sh\n  through a function that is written here\n  \
                 through a function that is written here\n  `sh` begins here"
            ),
            format!(
                "EFF0003 {says}: db.write, time, sh\n  \
                 through a value that may be any function of its type\n  through `writes`\n  \
                 `db.write` begins here"
            ),
        ]
    );
    let spans: Vec<Span> = reports.iter().map(|report| report.span()).collect();
    assert_eq!(spans, [places[1], places[3], places[4], places[5]]);
}

/// It is looked at wherever the `update` stands, in a function that is written
/// inside of others too.
#[test]
fn an_update_in_a_function_inside_is_looked_at() {
    let mut w = World::new();
    let step = w.p.types_mut().function(&[Ty::INT], Ty::INT);
    let update = w.entry("turns_app", "update", &[step], Ty::INT);
    let at = no_place();
    w.plain("user", |d| {
        let block = d.thunk(|d| {
            let block = d.thunk(|d| {
                let given = d.lambda_of(&[Ty::INT], |d, params| {
                    let (act, own) = (d.does(Effect::Sh), d.local(params[0]));
                    d.with_value(vec![act], Some(own))
                });
                at.set(d.span_of(given));
                let call = d.call_entry(update, vec![given], Ty::INT);
                d.all(vec![call])
            });
            d.give("doers", "run", block)
        });
        d.give("doers", "run", block)
    });
    let reports = Lab::new(w).check();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].code().to_string(), "EFF0003");
    assert_eq!(reports[0].span(), at.get());
}

/// With nothing in the program that does more, any value will do.
#[test]
fn an_update_accepts_a_value_if_no_function_of_the_type_does_anything() {
    let mut w = World::new();
    let step = w.p.types_mut().function(&[Ty::INT], Ty::INT);
    let update = w.entry("turns_app", "update", &[step], Ty::INT);
    let other = w.entry("turns_db", "update", &[step], Ty::INT);
    let user = w.declare("by_param", &[step], Ty::VOID);
    w.draw(user, |d, params| {
        let given = d.local(params[0]);
        let call = d.call_entry(update, vec![given], Ty::INT);
        d.all(vec![call])
    });
    // Another `update` is none of the rule's business.
    let bold = w.declare("bold", &[], Ty::VOID);
    w.draw(bold, |d, _| {
        let given = d.lambda_of(&[Ty::INT], |d, params| {
            let act = d.does(Effect::Sh);
            let own = d.local(params[0]);
            d.with_value(vec![act], Some(own))
        });
        let call = d.call_entry(other, vec![given], Ty::INT);
        d.all(vec![call])
    });
    let lab = Lab::new(w);
    // Now one of the type does something, so the parameter may be that.
    assert_eq!(lab.check().len(), 1);
    let mut w = World::new();
    let step = w.p.types_mut().function(&[Ty::INT], Ty::INT);
    let update = w.entry("turns_app", "update", &[step], Ty::INT);
    let user = w.declare("by_param", &[step], Ty::VOID);
    w.draw(user, |d, params| {
        let given = d.local(params[0]);
        let call = d.call_entry(update, vec![given], Ty::INT);
        d.all(vec![call])
    });
    assert_eq!(said(&Lab::new(w).check()), [""; 0]);
}

/// An invariant has no effect, not even one that looks at a clock (§5.4(6)).
#[test]
fn an_invariant_only_looks_at_the_fields() {
    let mut w = World::new();
    w.record("Fine", true, |d| d.yes());
    let late = w.declare("late", &[], Ty::BOOL);
    w.draw(late, |d, _| {
        let act = d.does(Effect::Time);
        after(d, act)
    });
    let at = no_place();
    w.record("Bad", true, |d| {
        let call = d.call_def(late, Vec::new());
        at.set(d.span_of(call));
        call
    });
    let lab = Lab::new(w);
    let reports = lab.check();
    assert_eq!(
        said(&reports),
        [
            "EFF0004 an invariant can only look at the fields, and this one does more: time\n  \
             through `late`\n  `time` begins here"
        ]
    );
    assert_eq!(reports[0].span(), at.get());
}

/// Nor can it leave something for later, by itself or in a function that it
/// calls.
#[test]
fn an_invariant_leaves_nothing_for_later() {
    for entry in ["after_commit", "after_response"] {
        let mut w = World::new();
        let leaves = |d: &mut Pen<'_>| {
            let block = d.thunk(|d| d.does(Effect::Sh));
            let given = d.give("held", entry, block);
            after(d, given)
        };
        let late = w.declare("late", &[], Ty::BOOL);
        w.draw(late, |d, _| leaves(d));
        w.record("Itself", true, leaves);
        w.record("Called", true, |d| d.call_def(late, Vec::new()));
        let says = "EFF0004 an invariant can only look at the fields, and this one does more: sh";
        let way = "through a function that is written here\n  `sh` begins here";
        assert_eq!(
            said(&Lab::new(w).check()),
            [
                format!("{says}\n  {way}"),
                format!("{says}\n  through `late`\n  {way}"),
            ]
        );
    }
}

/// Of two ways that are equally long the one is shown that the first statement
/// goes, also where the two differ only further on.
#[test]
fn the_first_of_two_equal_ways_is_shown() {
    let mut w = World::new();
    let [one, two] = ["one", "two"].map(|name| w.plain(name, |d| d.does(Effect::Sh)));
    let pair = |w: &mut World, name: &str, all: [crate::ty::DefId; 2]| {
        w.plain(name, |d| {
            let calls = all.map(|def| d.call_def(def, Vec::new()));
            d.all(calls.to_vec())
        })
    };
    let first = pair(&mut w, "first", [one, two]);
    let second = pair(&mut w, "second", [two, one]);
    // The first statement of this leaves `two` for the commit, the other calls
    // `one` at once. After the response there is no difference between them.
    let both = w.plain("both", |d| {
        let name = d.named(two);
        let calls = [
            d.give("held", "after_commit", name),
            d.call_def(one, Vec::new()),
        ];
        d.all(calls.to_vec())
    });
    let later = w.plain("later", |d| {
        let name = d.named(both);
        d.give("held", "after_response", name)
    });
    // An entry that is given by its name has the effect itself.
    let sh = w.doer(Effect::Sh);
    let entry = w.plain("entry", |d| {
        let name = d.named_entry(sh);
        d.give("held", "after_commit", name)
    });
    let lab = Lab::new(w);
    let calls = lab.calls();
    let paths = effects::Paths::of(&calls, Effect::Sh);
    let unit = |def| crate::calls::Unit::Body(lab.body(def));
    let way = |from, part| {
        let steps = paths.steps(unit(from), part);
        steps.map(|step| step.to).collect::<Vec<_>>()
    };
    let to = |def| Some(unit(def));
    let (now, commit, response) = (
        effects::Part::Effects,
        effects::Part::AfterCommit,
        effects::Part::AfterResponse,
    );
    assert_eq!(way(first, now), [to(one), None]);
    assert_eq!(way(second, now), [to(two), None]);
    assert_eq!(way(both, now), [to(one), None]);
    assert_eq!(way(both, commit), [to(two), None]);
    assert_eq!(way(later, response), [to(both), to(two), None]);
    assert_eq!(way(entry, commit), [None]);
    assert_eq!(way(entry, now), []);
}

fn plain(body: Vec<Stmt>) -> Function {
    Function {
        kind: Which::Plain,
        body,
    }
}

/// A context cannot need itself, by whatever way (§12.7(2)).
#[test]
fn contexts_in_a_cycle_are_refused() {
    let sudo = |id, stmt| {
        let body = vec![stmt];
        Stmt::Give(To::Sudo, Value::Lambda(Lambda { id, body }))
    };
    let source = Source {
        tables: vec![
            Table {
                read: Some(vec![Cond::Context(5)]),
                write: None,
            },
            Table {
                read: Some(vec![Cond::Context(6)]),
                write: None,
            },
        ],
        contexts: vec![
            // Itself.
            vec![Stmt::Context(0)],
            // A ring of three, one part of it in a function that calls itself.
            vec![Stmt::Context(2)],
            vec![Stmt::Call(0, None)],
            vec![Stmt::Context(1)],
            // It reads the ring and is in no cycle.
            vec![Stmt::Context(3)],
            // For a policy.
            vec![Stmt::Read(0)],
            // The policy is off, so nobody asks the context.
            vec![sudo(0, Stmt::Read(1))],
        ],
        functions: vec![
            plain(vec![Stmt::Call(0, None), Stmt::Context(3)]),
            // This calls itself, and reads a context that does not.
            plain(vec![Stmt::Call(1, None), Stmt::Context(6)]),
        ],
    };
    let mut made = made(&source);
    let inferred = {
        let calls = made.calls();
        effects::infer(&calls, &crate::calls::Order::of(&calls))
    };
    inferred.fill(&mut made.program);
    let reports = effects::check(&made.calls());
    assert_eq!(
        said(&reports),
        [
            "EFF0005 the context `c0` needs its own value to find its value\n  it is read here",
            "EFF0005 the context `c1` and 2 others need the values of each other\n  `c2`\n  `c3`",
            "EFF0005 the context `c5` needs its own value to find its value\n  \
             through a policy of `t0`",
        ]
    );
    let name = |n: usize| {
        let def = made.program.def(made.contexts[n]);
        def.name.expect("it has a name").span
    };
    assert_eq!(reports[0].span(), name(0));
    assert_eq!(reports[1].span(), name(1));
    assert_eq!(reports[1].related()[1].span, name(3));
}

/// A context that does not name itself says what leads back to it, and how to
/// get out of that: a policy can be switched off, and nothing else.
#[test]
fn a_context_says_how_it_comes_to_need_itself() {
    let sudo = |value| Stmt::Give(To::Sudo, value);
    let inside = |id, stmt| {
        let body = vec![stmt];
        Value::Lambda(Lambda { id, body })
    };
    let source = Source {
        tables: vec![
            Table {
                read: Some(vec![Cond::Context(1)]),
                write: None,
            },
            Table {
                read: Some(vec![Cond::Context(3)]),
                write: None,
            },
        ],
        contexts: vec![
            // By a function that names it, after one that does not and one that
            // names another which needs itself, and before another that does.
            vec![
                Stmt::Call(2, None),
                Stmt::Call(3, None),
                Stmt::Call(0, None),
                Stmt::Call(4, None),
            ],
            // By a function that counts rows. That it is given to a `sudo`
            // before does no harm.
            vec![sudo(Value::Function(1)), Stmt::Call(1, None)],
            // In a lambda, inside of a `sudo`, which helps against policies only.
            vec![sudo(inside(0, Stmt::Context(2)))],
            // Two for each other, one of them for a policy.
            vec![Stmt::Context(4)],
            vec![Stmt::Read(1)],
            // By a function that it names before it calls it, and after it has
            // read another context.
            vec![Stmt::Context(6), Stmt::CallValue(3, None)],
            vec![Stmt::Do(Effect::Time)],
        ],
        functions: vec![
            plain(vec![Stmt::Context(0)]),
            plain(vec![Stmt::Read(0)]),
            plain(vec![Stmt::Do(Effect::Time)]),
            plain(vec![Stmt::Context(5)]),
            plain(vec![Stmt::Context(0)]),
        ],
    };
    let mut made = made(&source);
    let inferred = {
        let calls = made.calls();
        effects::infer(&calls, &crate::calls::Order::of(&calls))
    };
    inferred.fill(&mut made.program);
    let reports = effects::check(&made.calls());
    let own = "needs its own value to find its value";
    let by_itself = "find the value without the context";
    assert_eq!(
        said(&reports),
        [
            format!("EFF0005 the context `c0` {own}\n  through `f0`"),
            format!("EFF0005 the context `c1` {own}\n  through `f1`"),
            format!("EFF0005 the context `c2` {own}\n  through a function that is written here"),
            "EFF0005 the contexts `c3` and `c4` need the value of each other\n  `c4`".to_owned(),
            format!("EFF0005 the context `c5` {own}\n  through `f3`"),
        ]
    );
    let hints: Vec<&str> = reports.iter().map(|report| &*report.hints()[0]).collect();
    assert_eq!(
        hints,
        [
            by_itself,
            BY_POLICY,
            by_itself,
            "one of them has to find its value without the others; no policy asks for a context \
             if the query is built and run inside `sudo`",
            by_itself,
        ]
    );
    // The places are in the bodies, at what leads back.
    let body = |n: usize| {
        let mut bodies = made.program.bodies_of(BodyOwner::Def(made.contexts[n]));
        made.program.body(bodies.next().expect("it has a body"))
    };
    let calls_of = |n: usize| {
        let all = body(n).exprs().iter().map(|(_, expr)| expr);
        let all = all.filter(|expr| matches!(expr.kind, crate::hir::ExprKind::Call(_)));
        all.map(|expr| expr.span).collect::<Vec<Span>>()
    };
    assert_eq!(reports[0].related()[0].span, calls_of(0)[2]);
    assert_eq!(reports[1].related()[0].span, calls_of(1)[1]);
    assert_eq!(reports[2].related()[0].span, calls_of(2)[0]);
}

/// Where nobody can say which function leads back, it is said that it may be any.
#[test]
fn a_context_that_calls_any_function_says_so() {
    let mut w = World::new();
    let thunk = w.thunk();
    let all = w.p.types_mut().list(thunk);
    let list = w.entry("doers", "list", &[], all);
    let who = w.context("who");
    let at = no_place();
    w.draw_context(who, |d| {
        let list = d.call_entry(list, Vec::new(), all);
        let value = d.item(list);
        let call = d.call_value(value, Vec::new());
        at.set(d.span_of(call));
        after(d, call)
    });
    w.plain("user", |d| {
        let block = d.thunk(|d| {
            let value = d.context(who);
            d.all(vec![value])
        });
        d.all(vec![block])
    });
    let reports = Lab::new(w).check();
    assert_eq!(
        said(&reports),
        [
            "EFF0005 the context `who` needs its own value to find its value\n  \
             through a value that may be any function of its type"
        ]
    );
    assert_eq!(reports[0].related()[0].span, at.get());
    assert_eq!(reports[0].hints(), ["find the value without the context"]);
}

/// Reading a value runs the defaults of all that is in it. One of them may ask
/// for the context for which it is read, however deep it stands, and also where
/// the types hold each other.
#[test]
fn a_context_says_that_it_comes_back_by_what_is_read() {
    const ALL: usize = 4;
    for asks in 0..ALL {
        let mut w = World::new();
        let decode = w.maker_of_any("json", "decode");
        let who = w.context("who");
        let all: Vec<_> = (0..ALL)
            .map(|n| w.declare_record(&format!("Part{n}")))
            .collect();
        for (n, &(def, _)) in all.iter().enumerate() {
            let next = w.p.types_mut().list(all[(n + 1) % ALL].1);
            let site = w.fill_record(def, &[next]);
            w.draw_default(site, |d| match n == asks {
                true => d.context(who),
                false => d.yes(),
            });
        }
        let harmless = w.record("Harmless", false, |d| d.yes());
        let at = no_place();
        w.draw_context(who, |d| {
            let first = d.make_with(decode, harmless);
            let second = d.make_with(decode, all[0].1);
            at.set(d.span_of(second));
            let yes = d.yes();
            d.with_value(vec![first, second], Some(yes))
        });
        let reports = Lab::new(w).check();
        assert_eq!(
            said(&reports),
            [
                "EFF0005 the context `who` needs its own value to find its value\n  \
                 through what is done to read a value"
            ],
            "{asks}"
        );
        assert_eq!(reports[0].related()[0].span, at.get(), "{asks}");
    }
}

/// The row of a key that is read is looked up, and the policy of its table asks
/// for the context for which that is done: by itself, or by a function that reads
/// another table.
#[test]
fn a_context_says_that_it_comes_back_by_a_key_that_is_read() {
    for is_direct in [true, false] {
        comes_back_by_a_key(is_direct);
    }
}

fn comes_back_by_a_key(is_direct: bool) {
    let mut w = World::new();
    let each = w.maker_of_any("sockets", "each");
    let table = w.define("Note");
    let [policy, _] = w.table(table, [true, false]);
    let row = w.p.types_mut().declared(table, &[]);
    let key = w.p.types_mut().id(row);
    let who = w.context("who");
    let other = w.define("Loan");
    let [of_other, _] = w.table(other, [true, false]);
    let counts = w.plain("counts", |d| {
        let count = d.count(other, "count");
        d.dropped(count)
    });
    for (site, is_direct) in [(policy, is_direct), (of_other, true)] {
        let owner = BodyOwner::Site(site.expect("there is one"));
        w.body(owner, BodyKind::Policy, Ty::BOOL, |d| match is_direct {
            true => d.context(who),
            false => {
                let (call, yes) = (d.call_def(counts, Vec::new()), d.yes());
                d.with_value(vec![call], Some(yes))
            }
        });
    }
    let at = no_place();
    w.draw_context(who, |d| {
        let read = d.make_with(each, key);
        at.set(d.span_of(read));
        let yes = d.yes();
        d.with_value(vec![read], Some(yes))
    });
    let reports = Lab::new(w).check();
    assert_eq!(
        said(&reports),
        [
            "EFF0005 the context `who` needs its own value to find its value\n  \
             through what is done to read a value"
        ]
    );
    assert_eq!(reports[0].related()[0].span, at.get());
    assert_eq!(reports[0].hints(), [BY_POLICY]);
}

/// A `sudo` is no way out where the policy asks all the same: for a function that
/// is only named in it, or by one that it runs.
#[test]
fn a_context_says_what_a_sudo_does_not_switch_off() {
    let table = |n| Table {
        read: Some(vec![Cond::Context(n)]),
        write: None,
    };
    let sudo = |value| Stmt::Give(To::Sudo, value);
    let names = |id, function| {
        let body = vec![Stmt::Name(function)];
        Value::Lambda(Lambda { id, body })
    };
    let source = Source {
        tables: (0..5).map(table).collect(),
        contexts: vec![
            vec![Stmt::Do(Effect::Time), sudo(names(0, 0))],
            vec![Stmt::Do(Effect::Time), sudo(Value::Function(2))],
            // Here the first does no harm, and the second does.
            vec![sudo(Value::Function(3)), Stmt::Read(2)],
            // Here the first does.
            vec![sudo(names(1, 4)), Stmt::Read(3)],
            // This is no `sudo`.
            vec![Stmt::Give(To::Library, Value::Function(5))],
        ],
        functions: vec![
            plain(vec![Stmt::Read(0)]),
            plain(vec![Stmt::Read(1)]),
            plain(vec![Stmt::Name(1)]),
            plain(vec![Stmt::Read(2)]),
            plain(vec![Stmt::Read(3)]),
            plain(vec![Stmt::Read(4)]),
        ],
    };
    let mut made = made(&source);
    let inferred = {
        let calls = made.calls();
        effects::infer(&calls, &crate::calls::Order::of(&calls))
    };
    inferred.fill(&mut made.program);
    let own = "needs its own value to find its value";
    let reports = effects::check(&made.calls());
    assert_eq!(
        said(&reports),
        [
            format!("EFF0005 the context `c0` {own}\n  through a function that is written here"),
            format!("EFF0005 the context `c1` {own}\n  through `f2`"),
            format!("EFF0005 the context `c2` {own}\n  through a policy of `t2`"),
            format!("EFF0005 the context `c3` {own}\n  through a function that is written here"),
            format!("EFF0005 the context `c4` {own}\n  through `f5`"),
        ]
    );
    // Another `sudo` helps only where there is none.
    let hints: Vec<&str> = reports.iter().map(|report| &*report.hints()[0]).collect();
    let by_itself = "find the value without the context";
    assert_eq!(
        hints,
        [by_itself, by_itself, BY_POLICY, by_itself, BY_POLICY]
    );
}

/// The slots of a function do not say what a `sudo` switches off in it. So of
/// several that are given to one, the first that has to do with the context is
/// shown, though it may be another that does the harm. One that comes back in some
/// other way goes first.
#[test]
fn a_context_shows_the_first_function_that_a_sudo_is_given() {
    let sudo = |function| Stmt::Give(To::Sudo, Value::Function(function));
    let said_of = |context: Vec<Stmt>| {
        let source = Source {
            tables: vec![Table {
                read: Some(vec![Cond::Context(0)]),
                write: None,
            }],
            contexts: vec![context],
            functions: vec![
                plain(vec![Stmt::Read(0)]),
                plain(vec![Stmt::Name(2)]),
                plain(vec![Stmt::Read(0)]),
            ],
        };
        let mut made = made(&source);
        let inferred = {
            let calls = made.calls();
            effects::infer(&calls, &crate::calls::Order::of(&calls))
        };
        inferred.fill(&mut made.program);
        said(&effects::check(&made.calls()))
    };
    let own = "EFF0005 the context `c0` needs its own value to find its value";
    // By itself the first does no harm, and the second does.
    assert_eq!(said_of(vec![sudo(0)]), [""; 0]);
    assert_eq!(said_of(vec![sudo(1)]), [format!("{own}\n  through `f1`")]);
    let both = said_of(vec![sudo(0), sudo(1)]);
    assert_eq!(both, [format!("{own}\n  through `f0`")]);
    let beside = said_of(vec![sudo(0), sudo(1), Stmt::Call(2, None)]);
    assert_eq!(beside, [format!("{own}\n  through `f2`")]);
}

/// A `sudo` does not reach a query that is only built in it. So it is no help to
/// be told to read the table in a `sudo`: the query has to run there too.
#[test]
fn a_context_that_builds_a_query_in_a_sudo_is_told_to_run_it_there() {
    for is_run in [false, true] {
        let mut w = World::new();
        let who = w.context("who");
        let table = w.define("Note");
        let [policy, _] = w.table(table, [true, false]);
        let owner = BodyOwner::Site(policy.expect("there is one"));
        w.body(owner, BodyKind::Policy, Ty::BOOL, |d| d.context(who));
        let row = w.p.types_mut().declared(table, &[]);
        let query = w.p.types_mut().query(row);
        let yields = if is_run { Ty::INT } else { query };
        let makes = w.p.types_mut().function(&[], yields);
        let sudo = w.entry("sudo", "sudo", &[makes], yields);
        let at = no_place();
        w.draw_context(who, |d| {
            let block = d.thunk(|d| {
                let cond = d.lambda_of(&[row], |d, _| d.yes());
                let all = d.of_table(table, "where", vec![cond], query);
                match is_run {
                    true => d.operation(Subject::Value(all), "count", Vec::new(), Ty::INT),
                    false => all,
                }
            });
            let call = d.call_entry(sudo, vec![block], yields);
            at.set(d.span_of(call));
            after(d, call)
        });
        let reports = Lab::new(w).check();
        if is_run {
            assert_eq!(said(&reports), [""; 0]);
            continue;
        }
        assert_eq!(
            said(&reports),
            [
                "EFF0005 the context `who` needs its own value to find its value\n  \
                 through a function that is written here"
            ]
        );
        assert_eq!(reports[0].related()[0].span, at.get());
        assert_eq!(reports[0].hints(), [BY_POLICY]);
    }
}

/// What is said of a policy leads back to the context through whatever its
/// condition runs, also where that reads a table with a policy of its own.
#[test]
fn a_context_comes_back_by_the_policy_of_what_a_policy_reads() {
    let mut w = World::new();
    let who = w.context("who");
    let [note, loan] = ["Note", "Loan"].map(|name| {
        let table = w.define(name);
        let [policy, _] = w.table(table, [true, false]);
        (table, BodyOwner::Site(policy.expect("there is one")))
    });
    let counts = w.plain("counts", |d| {
        let count = d.count(loan.0, "count");
        d.dropped(count)
    });
    w.body(note.1, BodyKind::Policy, Ty::BOOL, |d| {
        let call = d.call_def(counts, Vec::new());
        after(d, call)
    });
    w.body(loan.1, BodyKind::Policy, Ty::BOOL, |d| d.context(who));
    let at = no_place();
    w.draw_context(who, |d| {
        let count = d.count(note.0, "count");
        at.set(d.span_of(count));
        after(d, count)
    });
    let reports = Lab::new(w).check();
    assert_eq!(
        said(&reports),
        [
            "EFF0005 the context `who` needs its own value to find its value\n  \
             through a policy of `Note`"
        ]
    );
    assert_eq!(reports[0].related()[0].span, at.get());
    assert_eq!(reports[0].hints(), [BY_POLICY]);
}

/// A function that is written in the body of the context, and does nothing with
/// it, is not what leads back.
#[test]
fn a_context_does_not_come_back_by_a_harmless_function() {
    let mut w = World::new();
    let who = w.context("who");
    let at = no_place();
    w.draw_context(who, |d| {
        let block = d.thunk(|d| d.nothing());
        let call = d.give("doers", "run", block);
        let own = d.context(who);
        at.set(d.span_of(own));
        d.with_value(vec![call], Some(own))
    });
    let reports = Lab::new(w).check();
    assert_eq!(
        said(&reports),
        ["EFF0005 the context `who` needs its own value to find its value\n  it is read here"]
    );
    assert_eq!(reports[0].related()[0].span, at.get());
}

/// However many contexts need themselves, none is taken for another: here some
/// name one that is far from them, 64 places or 128, before they name themselves.
#[test]
fn many_contexts_are_told_apart() {
    const ALL: usize = 300;
    for far in [64, 128] {
        let mut w = World::new();
        let own: Vec<_> = (0..ALL).map(|n| w.context(&format!("c{n}"))).collect();
        let names: Vec<_> = own
            .iter()
            .map(|&one| {
                let name = w.declare("names", &[], Ty::BOOL);
                w.draw(name, |d, _| d.context(one));
                name
            })
            .collect();
        for (n, &one) in own.iter().enumerate() {
            w.draw_context(one, |d| {
                let other = names.get(n + far).map(|&name| d.call_def(name, Vec::new()));
                let own = d.context(one);
                d.with_value(other.into_iter().collect(), Some(own))
            });
        }
        let reports = Lab::new(w).check();
        assert_eq!(reports.len(), ALL);
        for report in &reports {
            let related = report.related().iter().map(|one| &*one.message);
            let related: Vec<&str> = related.collect();
            assert_eq!(related, ["it is read here"], "{far}: {}", report.message());
        }
    }
}

/// Two get a message of their own, and of many only the first are listed.
#[test]
fn a_long_cycle_is_cut_short() {
    let ring = |count: usize| {
        let contexts = (0..count).map(|n| vec![Stmt::Context((n + 1) % count)]);
        let source = Source {
            contexts: contexts.collect(),
            ..Source::default()
        };
        let mut made = made(&source);
        let inferred = {
            let calls = made.calls();
            effects::infer(&calls, &crate::calls::Order::of(&calls))
        };
        inferred.fill(&mut made.program);
        said(&effects::check(&made.calls()))
    };
    assert_eq!(
        ring(2),
        ["EFF0005 the contexts `c0` and `c1` need the value of each other\n  `c1`"]
    );
    let listed: String = (1..8).map(|n| format!("\n  `c{n}`")).collect();
    let nine = ring(9);
    assert_eq!(
        nine,
        [format!(
            "EFF0005 the context `c0` and 8 others need the values of each other{listed}\n  `c8`"
        )]
    );
    assert_eq!(
        ring(12),
        [format!(
            "EFF0005 the context `c0` and 11 others need the values of each other{listed}\n  \
             `c8` and 3 more"
        )]
    );
}

/// The instances of a function have one report for a place, which has what any
/// of them does.
#[test]
fn instances_share_a_report() {
    let mut w = World::new();
    let step = w.p.types_mut().function(&[Ty::INT], Ty::INT);
    let update = w.entry("turns_app", "update", &[step], Ty::INT);
    let generic = w.define("generic");
    let name = w.name("T");
    let mut signature = w.signature(&[], Ty::VOID);
    signature
        .type_params
        .push(TypeParamDecl { name, bound: None });
    let decl = crate::hir::FunctionDecl {
        signature,
        component: false,
    };
    w.p.set_kind(generic, crate::hir::DefKind::Function(decl));
    let instances = [
        (Ty::INT, None),
        (Ty::STR, Some(Effect::StateRead)),
        (Ty::BOOL, Some(Effect::Env)),
    ];
    let place = w.next;
    let mut end = place;
    for (arg, effect) in instances {
        // Their nodes stand at the same places.
        w.next = place;
        let span = w.span();
        let b = BodyBuilder::new(BodyOwner::Def(generic), BodyKind::Function, span);
        let b = b.with_type_args(vec![arg]);
        let mut d = Pen { w: &mut w, b };
        let given = d.lambda_of(&[Ty::INT], |d, params| {
            let own = d.local(params[0]);
            let acts = effect.map(|effect| d.does(effect));
            d.with_value(acts.into_iter().collect(), Some(own))
        });
        let call = d.call_entry(update, vec![given], Ty::INT);
        let root = d.all(vec![call]);
        d.finish(root, Ty::VOID);
        end = end.max(w.next);
    }
    w.next = end;
    // Somebody has to ask for them.
    w.plain("asks", |d| {
        let calls = instances.map(|(arg, _)| {
            let type_args = vec![arg];
            let def = generic;
            d.call(Ty::VOID, Callee::Function { def, type_args }, Vec::new())
        });
        d.all(calls.to_vec())
    });
    let lab = Lab::new(w);
    assert_eq!(
        said(&lab.check()),
        [
            "EFF0003 a function that is given to `update` cannot do anything but find the new \
             value, and this one does: state.read, env\n  through a function that is written \
             here\n  `state.read` begins here"
        ]
    );
}

/// The way is shown up to its seventh step, and then its end.
#[test]
fn a_long_way_is_cut_short() {
    let chain = |length: usize| {
        let mut w = World::new();
        let mut last = w.plain("f0", |d| d.does(Effect::Sh));
        for n in 1..length {
            last = w.plain(&format!("f{n}"), |d| d.call_def(last, Vec::new()));
        }
        w.constant("top", Ty::BOOL, |d| {
            let call = d.call_def(last, Vec::new());
            after(d, call)
        });
        let lab = Lab::new(w);
        let reports = lab.check();
        assert_eq!(reports.len(), 1);
        let related = reports[0].related().iter();
        related
            .map(|one| one.message.to_string())
            .collect::<Vec<String>>()
    };
    let through = |from: usize, count: usize| -> Vec<String> {
        let names = (0..count).map(|n| format!("through `f{}`", from - n));
        names.collect()
    };
    for length in 1..=7 {
        let mut expected = through(length - 1, length);
        expected.push("`sh` begins here".to_owned());
        assert_eq!(chain(length), expected);
    }
    let mut expected = through(7, 7);
    expected.push("`sh` begins here, after 1 more step".to_owned());
    assert_eq!(chain(8), expected);
    let mut expected = through(29, 7);
    expected.push("`sh` begins here, after 23 more steps".to_owned());
    assert_eq!(chain(30), expected);
}

/// The ways name each kind of thing that they lead through.
#[test]
fn a_way_names_what_it_leads_through() {
    let mut w = World::new();
    let table = w.define("Loan");
    let [policy, _] = w.table(table, [true, false]);
    let policy = policy.expect("it has one");
    let who = w.context("who");
    w.draw_context(who, |d| {
        let act = d.does(Effect::NetWrite);
        after(d, act)
    });
    let row = w.p.types_mut().declared(table, &[]);
    w.body(BodyOwner::Site(policy), BodyKind::Policy, Ty::BOOL, |d| {
        let origin = crate::hir::LocalOrigin::It(crate::hir::ItRole::PolicyRow);
        d.param("it", row, origin);
        d.context(who)
    });
    let nightly = w.job("nightly", |d| {
        let count = d.count(table, "count");
        d.all(vec![count])
    });
    w.record("Made", true, |d| {
        let run = d.call_def(nightly, Vec::new());
        after(d, run)
    });
    let lab = Lab::new(w);
    assert_eq!(
        said(&lab.check()),
        [
            "EFF0004 an invariant can only look at the fields, and this one does more: db.read, \
             net.write\n  through the job `nightly`\n  `db.read` begins here"
        ]
    );
    // The way to the other effect.
    let calls = lab.calls();
    let paths = effects::Paths::of(&calls, Effect::NetWrite);
    let unit = crate::calls::Unit::Body(lab.body(nightly));
    let steps: Vec<_> = paths.steps(unit, effects::Part::Effects).collect();
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[1].to, Some(crate::calls::Unit::Body(lab.body(who))));
    assert_eq!(steps[2].to, None);
    assert_eq!(paths.end(unit, effects::Part::Effects), Some((3, steps[2])));
    assert_eq!(paths.end(unit, effects::Part::AfterCommit), None);
}

/// Which rule each code is about.
#[test]
fn each_code_names_its_rule() {
    use ryo_base::codes::{EFF0001, EFF0002, EFF0003, EFF0004, EFF0005, EFF0006};
    let all = [EFF0001, EFF0002, EFF0003, EFF0004, EFF0005, EFF0006];
    let expected = [
        "R-10.4-T1-4",
        "R-12.8-P1",
        "R-10.4-T1-5",
        "R-5.4-6",
        "R-12.7-2",
        "R-7.2-4",
    ];
    assert_eq!(all.map(|code| code.rule()), expected);
}

/// To read a list of values runs the defaults of what is in the values. However
/// many types are read with it, the way has one line for them, and what is
/// left out at its end is counted all the same.
#[test]
fn a_way_leads_through_what_reads_a_value() {
    let mut w = World::new();
    let ty = w.record("Note", false, |d| {
        let act = d.does(Effect::Sh);
        after(d, act)
    });
    let list = w.p.types_mut().list(ty);
    let part = LibraryPart::Prelude(w.p.name("json"));
    let decode = w.taker_of_any(part, "decode", false);
    let none = w.entry("doers", "none", &[], list);
    let at = no_place();
    w.constant("notes", Ty::VOID, |d| {
        let value = d.call_entry(none, Vec::new(), list);
        let read = d.call_with(decode, list, vec![value]);
        at.set(d.span_of(read));
        read
    });
    let mut held = ty;
    for n in 0..8 {
        let (def, outer) = w.declare_record(&format!("Outer{n}"));
        let site = w.fill_record(def, &[held]);
        w.draw_default(site, |d| d.yes());
        held = outer;
    }
    let empty = w.maker_of_any("forms", "Form.empty");
    w.constant("deep", held, |d| d.make_with(empty, held));
    let lab = Lab::new(w);
    let reports = lab.check();
    assert_eq!(reports[0].span(), at.get());
    let start = "is evaluated when the program starts, and cannot do this there: sh\n  \
                 through what is done to read a value";
    assert_eq!(
        said(&reports),
        [
            format!("EFF0001 `notes` {start}\n  through a default value\n  `sh` begins here"),
            format!("EFF0001 `deep` {start}\n  `sh` begins here, after 3 more steps"),
        ]
    );
}

/// What is no rule here: branches of a `parallel` and of `parallel_map` that
/// write, a function that does everything, and a job.
#[test]
fn what_other_rules_are_about_is_accepted() {
    let mut w = World::new();
    w.plain("branches", |d| {
        let effects = [Effect::DbWrite, Effect::StateWrite];
        d.parallel(effects.map(|effect| move |d: &mut Pen<'_>| d.does(effect)))
    });
    w.plain("mapped", |d| {
        let block = d.thunk(|d| d.does(Effect::DbWrite));
        d.give("coll", "parallel_map", block)
    });
    let all = w.plain("all", |d| {
        let acts = Effect::ALL.map(|effect| d.does(effect));
        d.all(acts.to_vec())
    });
    w.job("job", |d| d.call_def(all, Vec::new()));
    let lab = Lab::new(w);
    assert_eq!(said(&lab.check()), [""; 0]);
}

/// Reports stand in the order of their places, whatever they are about.
#[test]
fn reports_are_in_order() {
    let mut w = World::new();
    let act = |d: &mut Pen<'_>| {
        let act = d.does(Effect::Sh);
        after(d, act)
    };
    w.record("A", true, act);
    w.option("b", Ty::BOOL, act);
    let own = w.context("c");
    w.draw_context(own, |d| d.context(own));
    w.constant("d", Ty::BOOL, act);
    w.record("E", true, act);
    let lab = Lab::new(w);
    let reports = lab.check();
    let codes: Vec<String> = reports.iter().map(|one| one.code().to_string()).collect();
    assert_eq!(
        codes,
        ["EFF0004", "EFF0002", "EFF0005", "EFF0001", "EFF0004"]
    );
    assert!(reports.is_sorted_by_key(|report| report.span()));
}

/// A function of a client that is only named counts as well.
#[test]
fn a_constant_that_names_a_client_function_has_its_effect() {
    let mut w = World::new();
    let calls = w.client(None, &[(crate::hir::Verb::Post, None)]);
    let thunk = w.thunk();
    w.constant("send", thunk, |d| d.named(calls[0]));
    let lab = Lab::new(w);
    assert_eq!(
        said(&lab.check()),
        [
            "EFF0001 `send` is evaluated when the program starts, and cannot do this there: \
          net.write\n  `net.write` begins here"
        ]
    );
}
