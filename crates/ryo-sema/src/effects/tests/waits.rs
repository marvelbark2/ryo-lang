//! What can wait, and what cannot (§11.4(2)).

use super::lab::{Lab, set};
use super::tree::{Pen, World};
use crate::effects;
use crate::hir::{Conversion, ExprId, ExprKind, Over, ResultRow, Verb};
use crate::ty::{DefId, LibraryPart, Ty};
use ryo_sig::{Effect, Effects};

/// Whether each function can wait, by its slot.
fn waits(lab: &Lab, all: &[DefId]) -> Vec<bool> {
    all.iter().map(|&def| lab.waits(def)).collect()
}

/// `parallel` waits for its branches, whatever they do, and a loop for the next
/// row or item, but not for the next number of a list.
#[test]
fn constructs_wait_by_themselves() {
    let mut w = World::new();
    let table = w.define("Note");
    w.table(table, [false, false]);
    let row = w.p.types_mut().declared(table, &[]);
    let (query, stream) = (w.p.types_mut().query(row), w.p.types_mut().stream(Ty::INT));
    let ints = w.p.types_mut().list(Ty::INT);
    let branches = w.plain("branches", |d| {
        d.parallel([|d: &mut Pen<'_>| d.nothing(), |d: &mut Pen<'_>| d.nothing()])
    });
    let rows = w.declare("rows", &[query], Ty::VOID);
    w.draw(rows, |d, params| {
        let over = Over::Query(d.local(params[0]));
        d.each(over, row)
    });
    let items = w.declare("items", &[stream], Ty::VOID);
    w.draw(items, |d, params| {
        let over = Over::Stream(d.local(params[0]));
        d.each(over, Ty::INT)
    });
    let numbers = w.declare("numbers", &[ints], Ty::VOID);
    w.draw(numbers, |d, params| {
        let over = Over::List(d.local(params[0]));
        d.each(over, Ty::INT)
    });
    let lab = Lab::new(w);
    let all = [branches, rows, items, numbers];
    assert_eq!(waits(&lab, &all), [true, true, true, false]);
    assert_eq!(lab.effects(rows)[0], "db.read");
    assert_eq!(lab.effects(items)[0], "none");
}

/// The conversion of a result says itself what it does (§13.1).
#[test]
fn a_result_waits_if_its_conversion_says_so() {
    let mut w = World::new();
    let response = w.of_library("Response");
    let route = |w: &mut World, row, does: Effects, waits| {
        w.answering(response, |d| {
            let value = match row {
                ResultRow::Html => d.expr(Ty::HTML, ExprKind::Fragment(Vec::new())),
                _ => d.text(),
            };
            d.answer(value, row, does, waits)
        })
    };
    let quiet = route(&mut w, ResultRow::Data, Effects::NONE, false);
    let slow = route(&mut w, ResultRow::Html, Effects::NONE, true);
    let reads = route(&mut w, ResultRow::Data, set(&[Effect::DbRead]), true);
    let lab = Lab::new(w);
    assert_eq!(waits(&lab, &[quiet, slow, reads]), [false, true, true]);
    assert_eq!(lab.effects(quiet)[0], "none");
    assert_eq!(lab.effects(reads)[0], "db.read");
}

/// Native code waits if the manifest says so, and `parallel_map` for a block
/// that does nothing. Nobody knows what an unlisted entry does.
#[test]
fn entries_wait_as_the_library_says() {
    let mut w = World::new();
    let look = w.plain("look", |d| d.does(Effect::Time));
    let sleep = w.plain("sleep", |d| d.waits());
    let entry = w.runner("coll", "parallel_map");
    w.change(entry, |info| info.waits = true);
    let map = w.plain("map", |d| {
        let block = d.thunk(|d| d.nothing());
        d.give("coll", "parallel_map", block)
    });
    let unlisted = w.entry("doers", "unlisted", &[], Ty::VOID);
    let unknown = w.plain("unknown", |d| d.call_entry(unlisted, Vec::new(), Ty::VOID));
    let mut known = crate::calls::library::Library::default();
    for (entry, _) in w.p.program().library() {
        if let Some(info) = w.library.get(entry).filter(|_| entry != unlisted) {
            known.insert(entry, info.clone());
        }
    }
    w.library = known;
    let lab = Lab::new(w);
    let all = [look, sleep, map, unknown];
    assert_eq!(waits(&lab, &all), [false, true, true, true]);
    assert_eq!(lab.effects(unknown), ["none"; 3]);
}

/// What encodes a value waits only where there may be markup in it (D-71).
#[test]
fn encoding_waits_for_markup() {
    for field in [Ty::STR, Ty::HTML] {
        let mut w = World::new();
        w.error("Own", field);
        let any_error = w.of_library("Error");
        let part = LibraryPart::Module(w.p.name("std.log"));
        let log = w.taker_of_any(part, "info", true);
        let part = LibraryPart::Prelude(w.p.name("markup_json"));
        let json = w.taker_of_any(part, "Json", true);
        let pages = w.p.types_mut().list(Ty::HTML);
        let mut all = Vec::new();
        for entry in [log, json] {
            for ty in [Ty::INT, Ty::HTML, pages, any_error] {
                let def = w.declare(&format!("f{}", all.len()), &[ty], Ty::VOID);
                w.draw(def, |d, params| {
                    let value = d.local(params[0]);
                    d.call_with(entry, ty, vec![value])
                });
                all.push(def);
            }
        }
        let lab = Lab::new(w);
        let one = [false, true, true, field == Ty::HTML];
        assert_eq!(waits(&lab, &all), [one, one].concat());
    }
}

/// Nothing is encoded where no value is given, so no type is known.
#[test]
fn encoding_nothing_does_not_wait() {
    let mut w = World::new();
    let part = LibraryPart::Module(w.p.name("std.log"));
    let log = w.taker_of_any(part, "info", true);
    let maybe = w.p.types_mut().nullable(Ty::PLACEHOLDER);
    let bare = w.plain("bare", |d| {
        let null = d.literal(Ty::NULL, crate::hir::LiteralKind::Null, "null");
        let null = d.convert(null, Conversion::Nullable, maybe);
        d.call_with(log, maybe, vec![null])
    });
    let lab = Lab::new(w);
    assert!(!lab.waits(bare));
}

/// Draws a value, given some functions that it can name.
type Draws = fn(&mut Pen<'_>, [DefId; 3]) -> ExprId;

/// A function that is given for a parameter of a function type counts as if it
/// were called there. One that nobody names may be any.
#[test]
fn a_given_function_is_as_good_as_called() {
    let mut w = World::new();
    let slow = w.plain("slow", |d| d.waits());
    let fast = w.plain("fast", |d| d.nothing());
    let (sleep, look) = (w.waiter(), w.doer(Effect::Time));
    let client = w.client(None, &[(Verb::Get, None)])[0];
    let thunk = w.thunk();
    let given: [(&str, Draws, bool); 5] = [
        ("slow_block", |d, _| d.thunk(|d| d.waits()), true),
        ("fast_block", |d, _| d.thunk(|d| d.nothing()), false),
        ("slow_name", |d, defs| d.named(defs[0]), true),
        ("fast_name", |d, defs| d.named(defs[1]), false),
        ("client", |d, defs| d.named(defs[2]), true),
    ];
    let mut expected = Vec::new();
    let mut all = Vec::new();
    for (name, value, waits) in given {
        all.push(w.plain(name, |d| {
            let value = value(d, [slow, fast, client]);
            d.give("doers", "run", value)
        }));
        expected.push(waits);
        // One whose parameter may be `null` keeps it.
        all.push(w.plain(&format!("{name}_kept"), |d| {
            let value = value(d, [slow, fast, client]);
            let value = d.nullable(value);
            let ty = d.ty(value);
            let entry = d.w.entry("doers", "keep", &[ty], Ty::VOID);
            d.call_entry(entry, vec![value], Ty::VOID)
        }));
        expected.push(false);
    }
    for (name, entry, waits) in [("sleeps", sleep, true), ("looks", look, false)] {
        all.push(w.plain(name, |d| {
            let value = d.named_entry(entry);
            d.give("doers", "run", value)
        }));
        expected.push(waits);
    }
    let by_param = w.declare("by_param", &[thunk], Ty::VOID);
    w.draw(by_param, |d, params| {
        let value = d.local(params[0]);
        d.give("doers", "run", value)
    });
    all.push(by_param);
    expected.push(true);
    let lab = Lab::new(w);
    assert_eq!(waits(&lab, &all), expected);
}

/// An entry that is written in Ryo does what its body does, if the program has
/// that, whatever the library says of it. Without a body the library is right.
#[test]
fn an_entry_written_in_ryo_waits_with_its_body() {
    let mut w = World::new();
    let slow = w.plain("slow", |d| d.waits());
    let fast = w.plain("fast", |d| d.does(Effect::Time));
    let entries = [
        ("slow_body", Some(slow), false),
        ("fast_body", Some(fast), true),
        ("no_body_slow", None, true),
        ("no_body_fast", None, false),
    ];
    let mut all = Vec::new();
    for (name, function, says) in entries {
        let entry = w.written_in_ryo(name, function, &[Effect::Emit], says);
        all.push(w.plain(&format!("calls_{name}"), |d| {
            d.call_entry(entry, Vec::new(), Ty::VOID)
        }));
        all.push(w.plain(&format!("gives_{name}"), |d| {
            let value = d.named_entry(entry);
            d.give("doers", "run", value)
        }));
    }
    let lab = Lab::new(w);
    assert_eq!(
        waits(&lab, &all),
        [true, true, false, false, true, true, false, false]
    );
    let effects = all.iter().map(|&def| lab.effects(def)[0].clone());
    assert_eq!(
        effects.collect::<Vec<_>>(),
        [
            "none", "none", "time", "time", "emit", "emit", "emit", "emit"
        ]
    );
}

/// What is called waits by its body, a function of a client always, and a value
/// that is called always.
#[test]
fn a_call_waits_with_what_it_calls() {
    let mut w = World::new();
    let slow = w.plain("slow", |d| d.waits());
    let fast = w.plain("fast", |d| d.nothing());
    let slow_job = w.job("slow_job", |d| d.waits());
    let fast_job = w.job("fast_job", |d| d.does(Effect::Time));
    let client = w.client(None, &[(Verb::Get, None)])[0];
    let mut all = Vec::new();
    for (n, def) in [slow, fast, slow_job, fast_job, client]
        .into_iter()
        .enumerate()
    {
        all.push(w.plain(&format!("calls{n}"), |d| d.call_def(def, Vec::new())));
    }
    let [slow_context, fast_context] = ["slow_context", "fast_context"].map(|name| w.context(name));
    w.draw_context(slow_context, |d| {
        let (wait, yes) = (d.waits(), d.yes());
        d.with_value(vec![wait], Some(yes))
    });
    w.draw_context(fast_context, |d| d.yes());
    for (name, context) in [("reads_slow", slow_context), ("reads_fast", fast_context)] {
        all.push(w.plain(name, |d| {
            let value = d.context(context);
            d.all(vec![value])
        }));
    }
    let thunk = w.thunk();
    let by_param = w.declare("by_param", &[thunk], Ty::VOID);
    w.draw(by_param, |d, params| {
        let value = d.local(params[0]);
        d.call_value(value, Vec::new())
    });
    all.push(by_param);
    let by_value = w.plain("by_value", |d| {
        let block = d.thunk(|d| d.nothing());
        let (bound, local) = d.bind(block);
        let value = d.local(local);
        let call = d.call_value(value, Vec::new());
        let pieces = vec![
            super::tree::Piece::Stmt(bound),
            super::tree::Piece::Void(call),
        ];
        d.block(pieces, None)
    });
    all.push(by_value);
    let lab = Lab::new(w);
    assert_eq!(
        waits(&lab, &all),
        [true, false, true, false, true, true, false, true, true]
    );
}

/// What is only named, made or stored does not run, a policy is a part of its
/// statement, and the header of a route is read before its body.
#[test]
fn what_does_not_run_here_does_not_wait() {
    let mut w = World::new();
    let slow = w.plain("slow", |d| d.waits());
    let slow_job = w.job("slow_job", |d| d.waits());
    let names = w.plain("names", |d| {
        let value = d.named(slow);
        d.all(vec![value])
    });
    let makes = w.plain("makes", |d| {
        let value = d.thunk(|d| d.waits());
        d.all(vec![value])
    });
    let entry = w.entry_of_job("jobs_app", "enqueue", Ty::VOID);
    let stores = w.plain("stores", |d| d.give_job(entry, slow_job, Ty::VOID));
    let lab = Lab::new(w);
    assert_eq!(waits(&lab, &[names, makes, stores]), [false; 3]);
    // The statement that has such a lambda waits for nothing else.
    let calls = lab.calls();
    let body = lab.body(makes);
    for node in lab.nodes(makes, |kind| matches!(kind, ExprKind::Lambda(_))) {
        assert!(!effects::can_wait(&calls, body, node));
    }
}

/// A query is built without waiting, but what its lambda does apart from the
/// row runs where the statement is (§18.3(3)).
#[test]
fn a_query_waits_for_what_its_condition_runs() {
    let mut w = World::new();
    let table = w.define("Note");
    let [policy, _] = w.table(table, [true, false]);
    let row = w.p.types_mut().declared(table, &[]);
    let owner = crate::hir::BodyOwner::Site(policy.expect("it has one"));
    w.body(owner, crate::hir::BodyKind::Policy, Ty::BOOL, |d| {
        let origin = crate::hir::LocalOrigin::It(crate::hir::ItRole::PolicyRow);
        d.param("it", row, origin);
        let (wait, yes) = (d.waits(), d.yes());
        d.with_value(vec![wait], Some(yes))
    });
    let query = w.p.types_mut().query(row);
    let mut all = Vec::new();
    for is_slow in [false, true] {
        all.push(w.plain(&format!("builds{is_slow}"), |d| {
            let cond = d.lambda_of(&[row], |d, _| {
                let wait = is_slow.then(|| d.waits());
                let yes = d.yes();
                d.with_value(wait.into_iter().collect(), Some(yes))
            });
            let built = d.of_table(table, "where", vec![cond], query);
            d.all(vec![built])
        }));
    }
    let lab = Lab::new(w);
    assert_eq!(waits(&lab, &all), [false, true]);
}

/// What reads a value from outside waits if a default in it does, however deep it
/// is, and so does an empty form. The entries themselves do not wait.
#[test]
fn what_reads_a_value_waits_for_its_defaults() {
    let mut w = World::new();
    let slow = w.context("slow");
    w.draw_context(slow, |d| {
        let (wait, yes) = (d.waits(), d.yes());
        d.with_value(vec![wait], Some(yes))
    });
    let entries = [("json", "decode"), ("forms", "Form.empty")]
        .map(|(part, name)| w.maker_of_any(part, name));
    let (mut all, mut expected) = (Vec::new(), Vec::new());
    for is_slow in [false, true] {
        let (def, inner) = w.declare_record("Inner");
        let site = w.fill_record(def, &[]);
        w.draw_default(site, |d| if is_slow { d.context(slow) } else { d.yes() });
        let (def, outer) = w.declare_record("Outer");
        let list = w.p.types_mut().list(inner);
        let site = w.fill_record(def, &[list]);
        w.draw_default(site, |d| d.yes());
        for ty in [inner, outer] {
            for entry in entries {
                all.push(w.plain(&format!("reads{}", all.len()), |d| {
                    let value = d.make_with(entry, ty);
                    d.all(vec![value])
                }));
                expected.push(is_slow);
            }
        }
    }
    let lab = Lab::new(w);
    assert_eq!(waits(&lab, &all), expected);
    // The nodes say the same.
    let calls = lab.calls();
    for (&def, is_slow) in all.iter().zip(expected) {
        let nodes = lab.nodes(def, |kind| matches!(kind, ExprKind::Call(_)));
        let body = lab.body(def);
        assert_eq!(effects::can_wait(&calls, body, nodes[0]), is_slow);
    }
}

/// The nodes of a function wait one by one, so that only those that can are
/// called in the form that waits.
#[test]
fn each_node_answers_for_itself() {
    let mut w = World::new();
    let slow = w.plain("slow", |d| d.waits());
    let fast = w.plain("fast", |d| d.nothing());
    let both = w.plain("both", |d| {
        let calls = [slow, fast].map(|def| d.call_def(def, Vec::new()));
        d.all(calls.to_vec())
    });
    let mut lab = Lab::new(w);
    let nodes = lab.nodes(both, |kind| matches!(kind, ExprKind::Call(_)));
    let ask = |lab: &Lab| {
        let calls = lab.calls();
        let nodes = nodes.iter();
        let nodes = nodes.map(|&node| effects::can_wait(&calls, lab.body(both), node));
        nodes.collect::<Vec<bool>>()
    };
    assert_eq!(ask(&lab), [true, false]);
    // What is not computed can wait.
    let fast = lab.body(fast);
    lab.program.body_mut(fast).slots.can_wait = None;
    assert_eq!(ask(&lab), [true, true]);
}
