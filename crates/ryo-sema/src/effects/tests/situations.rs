//! What the slots hold in programs written by hand, one for each thing that the
//! [random programs](super::random) do not have.

use super::lab::{Lab, set};
use super::tree::{
    Cond, Function, Lambda, Pen, Piece, Source, Stmt, Table, To, Value, Which, World, made,
};
use crate::calls::{Calls, Gaps, Order, Unit};
use crate::effects::{self, Paths};
use crate::hir::{
    ArgParam, BodyKind, BodyOwner, Callee, ContextRef, ExprId, ExprKind, ItRole, LocalOrigin,
    NameRef, Node, Over, Subject, Verb,
};
use crate::ty::{DefId, LibraryPart, Ty};
use ryo_sig::{Effect, Effects};

const NONE: &str = "none";

/// The effect of a `client` function by its verb, and by who says that it can
/// be repeated (§10.2).
#[test]
fn a_function_of_a_client_has_the_effect_of_its_verb() {
    use Verb::{Delete, Get, Patch, Post, Put};
    let verbs = [Get, Put, Delete, Post, Patch];
    let by_verb = ["net.read", "net.idem", "net.idem", "net.write", "net.write"];
    let said = [None, Some(false), Some(true)];
    let mut w = World::new();
    let mut expected = Vec::new();
    for of_client in said {
        for own in said {
            let all = verbs.map(|verb| (verb, own));
            let defs = w.client(of_client, &all);
            for (def, by_verb) in defs.into_iter().zip(by_verb) {
                let is_idempotent = own == Some(true) || of_client == Some(true);
                let effect = if is_idempotent { "net.idem" } else { by_verb };
                let user = w.plain(&format!("f{}", expected.len()), |d| {
                    d.call_def(def, Vec::new())
                });
                expected.push((def, user, effect));
            }
        }
    }
    let lab = Lab::new(w);
    for (def, user, effect) in expected {
        let crate::hir::DefKind::ClientFn(client) = &lab.program.def(def).kind else {
            panic!("it is a function of a client");
        };
        assert_eq!(
            client.effects.map(|all| all.to_string()).as_deref(),
            Some(effect)
        );
        assert_eq!(lab.effects(user), [effect, NONE, NONE]);
        assert!(lab.waits(user));
    }
}

/// What waits for the commit or the response has a slot of its own, also if a
/// function that is called there, or here, does it.
#[test]
fn blocks_for_later_have_their_own_slots() {
    let mut w = World::new();
    let sends = w.plain("sends", |d| d.does(Effect::NetWrite));
    let stores = w.plain("stores", |d| d.does(Effect::DbWrite));
    let mut all = Vec::new();
    for (n, entry) in ["after_commit", "after_response"].into_iter().enumerate() {
        for (def, effect) in [(sends, Effect::NetWrite), (stores, Effect::DbWrite)] {
            let effect_name = effect.to_string();
            let mut expected = [NONE.to_owned(), NONE.to_owned(), NONE.to_owned()];
            expected[n + 1] = effect_name;
            // In the block itself, in what it calls, and by name.
            let own = w.plain(&format!("f{}", all.len()), |d| {
                let block = d.thunk(|d| d.does(effect));
                d.give("held", entry, block)
            });
            all.push((own, expected.clone()));
            let called = w.plain(&format!("f{}", all.len()), |d| {
                let block = d.thunk(|d| d.call_def(def, Vec::new()));
                d.give("held", entry, block)
            });
            all.push((called, expected.clone()));
            let named = w.plain(&format!("f{}", all.len()), |d| {
                let name = d.named(def);
                d.give("held", entry, name)
            });
            all.push((named, expected.clone()));
            // And in who calls one that has such a block.
            let outside = w.plain(&format!("f{}", all.len()), |d| d.call_def(own, Vec::new()));
            all.push((outside, expected));
        }
    }
    let lab = Lab::new(w);
    for (def, expected) in all {
        assert_eq!(lab.effects(def), expected);
        let slots = lab.slots(def);
        // The one is a part of what the route does, the other is not (§12.9(3)).
        assert_eq!(effects::is_safe(slots), Some(expected[1] == NONE));
        assert_eq!(effects::is_replayable(slots), Some(true));
    }
}

/// `after_commit` in a block for after the response comes after that, and the
/// other way round it does as well.
#[test]
fn the_later_of_two_blocks_counts() {
    let mut w = World::new();
    let nested = |w: &mut World, name: &str, outer: &str, inner: &str| {
        w.plain(name, |d| {
            let block = d.thunk(|d| {
                let block = d.thunk(|d| d.does(Effect::Emit));
                d.give("held", inner, block)
            });
            d.give("held", outer, block)
        })
    };
    let all = [
        nested(&mut w, "a", "after_response", "after_commit"),
        nested(&mut w, "b", "after_commit", "after_response"),
    ];
    let twice = nested(&mut w, "c", "after_commit", "after_commit");
    let lab = Lab::new(w);
    for def in all {
        assert_eq!(lab.effects(def), [NONE, NONE, "emit"]);
    }
    assert_eq!(lab.effects(twice), [NONE, "emit", NONE]);
}

/// `once` does what its block does, and a block that throws has its effects all
/// the same.
#[test]
fn a_block_that_throws_has_its_effects() {
    let mut w = World::new();
    let error = w.error("Full", Ty::INT);
    let entry = w.runner("once", "once");
    w.change(entry, |info| info.effects = set(&[Effect::DbWrite]));
    let user = w.plain("user", |d| {
        let one = d.int();
        let ty = d.w.p.types_mut().declared(error, &[]);
        let args = super::tree::numbered(vec![one], ArgParam::Param);
        let full = d.call(ty, Callee::Error(error), args);
        let sent = d.does(Effect::NetWrite);
        let thrown = d.expr(Ty::NEVER, ExprKind::Throw(full));
        let body = d.with_value(vec![sent], Some(thrown));
        let block = d.lambda_yielding(&[], Vec::new(), body, Ty::VOID);
        d.give("once", "once", block)
    });
    let lab = Lab::new(w);
    assert_eq!(lab.effects(user), ["db.write, net.write", NONE, NONE]);
}

/// To store a run of a job does nothing of what the job does (§22.1(2)).
#[test]
fn a_stored_run_only_emits() {
    let mut w = World::new();
    let table = w.define("Note");
    w.table(table, [false, false]);
    let who = w.context("who");
    w.draw_context(who, |d| d.yes());
    let job = w.job("job", |d| {
        let who = d.context(who);
        let gone = d.count(table, "delete");
        let (wait, sent) = (d.waits(), d.does(Effect::NetWrite));
        d.all(vec![who, gone, wait, sent])
    });
    let enqueue = w.entry_of_job("jobs_app", "enqueue", Ty::VOID);
    let waiting = w.entry_of_job("std.jobs", "waiting", Ty::VOID);
    w.change(waiting, |info| info.effects = set(&[Effect::DbRead]));
    let stores = w.plain("stores", |d| d.give_job(enqueue, job, Ty::VOID));
    let looks = w.plain("looks", |d| d.give_job(waiting, job, Ty::VOID));
    let runs = w.plain("runs", |d| d.call_def(job, Vec::new()));
    let lab = Lab::new(w);
    assert_eq!(lab.effects(stores), ["emit", NONE, NONE]);
    assert_eq!(lab.effects(looks), ["db.read", NONE, NONE]);
    for def in [stores, looks] {
        let slots = lab.slots(def);
        assert!(!lab.waits(def));
        assert_eq!(slots.contexts.as_deref(), Some(&[][..]));
        assert_eq!(slots.tables_read.as_deref(), Some(&[][..]));
        assert_eq!(slots.tables_written.as_deref(), Some(&[][..]));
    }
    assert_eq!(lab.effects(runs), ["db.write, net.write", NONE, NONE]);
    let slots = lab.slots(runs);
    assert_eq!(slots.contexts.as_deref(), Some(&[ContextRef::Def(who)][..]));
    assert_eq!(slots.tables_written.as_deref(), Some(&[table][..]));
    assert!(lab.waits(runs));
}

/// A table with a policy that reads a context, which looks at a clock.
fn guarded(w: &mut World) -> (DefId, DefId) {
    let table = w.define("Loan");
    let [policy, _] = w.table(table, [true, false]);
    let who = w.context("who");
    w.draw_context(who, |d| {
        let (time, yes) = (d.does(Effect::Time), d.yes());
        d.with_value(vec![time], Some(yes))
    });
    let row = w.p.types_mut().declared(table, &[]);
    let owner = BodyOwner::Site(policy.expect("it has one"));
    w.body(owner, BodyKind::Policy, Ty::BOOL, |d| {
        d.param("it", row, LocalOrigin::It(ItRole::PolicyRow));
        d.context(who)
    });
    (table, who)
}

/// The statements of a stream of rows are sent when somebody reads it, so no
/// `sudo` around the place where it is made reaches them (§18.7).
#[test]
fn a_stream_of_rows_keeps_its_policy() {
    for read in [Reads::Inside, Reads::Outside, Reads::Elsewhere] {
        stream_of_rows(read);
    }
}

/// Who reads the stream that a `sudo` makes.
#[derive(Clone, Copy, PartialEq)]
enum Reads {
    /// A loop in the block, to its end.
    Inside,
    /// A loop around the `sudo`, which yields the stream.
    Outside,
    /// A function that gets it in the block and may keep it.
    Elsewhere,
}

fn stream_of_rows(read: Reads) {
    let mut w = World::new();
    let (table, who) = guarded(&mut w);
    let row = w.p.types_mut().declared(table, &[]);
    let rows = w.p.types_mut().list(row);
    let (query, stream) = (w.p.types_mut().query(row), w.p.types_mut().stream(rows));
    let makes = w.p.types_mut().function(&[], stream);
    let batches = |d: &mut Pen<'_>| -> ExprId {
        let cond = d.lambda_of(&[row], |d, _| d.yes());
        let all = d.of_table(table, "where", vec![cond], query);
        let size = d.int();
        let subject = Subject::Value(all);
        d.operation(subject, "batches", vec![size], stream)
    };
    let keeps = w.declare("keeps", &[stream], Ty::VOID);
    w.draw(keeps, |d, _| d.nothing());
    let user = w.plain("user", |d| {
        if read == Reads::Outside {
            let block = d.thunk(batches);
            let sudo = d.w.entry("sudo", "sudo", &[makes], stream);
            let all = d.call_entry(sudo, vec![block], stream);
            return d.each(Over::Stream(all), rows);
        }
        let block = d.thunk(|d| {
            let all = batches(d);
            match read {
                Reads::Elsewhere => d.call_def(keeps, vec![all]),
                _ => d.each(Over::Stream(all), rows),
            }
        });
        d.give("sudo", "sudo", block)
    });
    let lab = Lab::new(w);
    let who = [ContextRef::Def(who)];
    let (contexts, effects) = match read {
        Reads::Inside => (&[][..], "db.read"),
        Reads::Outside | Reads::Elsewhere => (&who[..], "db.read, time"),
    };
    let slots = lab.slots(user);
    assert_eq!(slots.contexts.as_deref(), Some(&[][..]));
    assert_eq!(slots.policy_contexts.as_deref(), Some(contexts));
    assert_eq!(slots.tables_read.as_deref(), Some(&[table][..]));
    assert_eq!(lab.effects(user), [effects, NONE, NONE]);
}

/// Who calls a value may run whatever is a value of the type anywhere, entries
/// of the library and functions of a client included.
#[test]
fn a_call_of_a_value_does_what_any_of_its_type_does() {
    let mut w = World::new();
    let (publish, asks) = (
        w.doer(Effect::Publish),
        w.client(None, &[(Verb::Get, None)])[0],
    );
    w.plain("names", |d| {
        let (entry, client) = (d.named_entry(publish), d.named(asks));
        let own = d.thunk(|d| d.does(Effect::Env));
        d.all(vec![entry, client, own])
    });
    let ty = w.thunk();
    let all = w.p.types_mut().list(ty);
    let user = w.declare("user", &[all], Ty::VOID);
    w.draw(user, |d, params| {
        let subject = d.local(params[0]);
        let at = crate::hir::At::One(d.int());
        let value = d.expr(ty, ExprKind::Index { subject, at });
        d.call_value(value, Vec::new())
    });
    let lab = Lab::new(w);
    assert_eq!(lab.effects(user), ["publish, net.read, env", NONE, NONE]);
}

/// To name an entry that makes a stream of others does what the entry does, as the
/// name of any other.
#[test]
fn the_name_of_what_maps_a_stream_has_its_effects() {
    let mut w = World::new();
    let numbers = w.p.types_mut().stream(Ty::INT);
    let step = w.p.types_mut().function(&[Ty::INT], Ty::INT);
    let map = w.entry("streams", "map", &[numbers, step], numbers);
    w.change(map, |info| info.effects = set(&[Effect::Time]));
    let names = w.plain("names", |d| {
        let map = d.named_entry(map);
        d.all(vec![map])
    });
    let lab = Lab::new(w);
    assert_eq!(lab.effects(names), ["time", NONE, NONE]);
}

/// What a policy reads stands apart from what the function reads.
#[test]
fn the_contexts_of_policies_stand_apart() {
    let mut w = World::new();
    let (table, who) = guarded(&mut w);
    let user = w.plain("user", |d| {
        let count = d.count(table, "count");
        d.all(vec![count])
    });
    let both = w.plain("both", |d| {
        let (count, own) = (d.count(table, "count"), d.context(who));
        d.all(vec![count, own])
    });
    let lab = Lab::new(w);
    let who = [ContextRef::Def(who)];
    let slots = lab.slots(user);
    assert_eq!(slots.contexts.as_deref(), Some(&[][..]));
    assert_eq!(slots.policy_contexts.as_deref(), Some(&who[..]));
    let slots = lab.slots(both);
    assert_eq!(slots.contexts.as_deref(), Some(&who[..]));
    assert_eq!(slots.policy_contexts.as_deref(), Some(&who[..]));
}

/// A policy that reads the request does not make a function read it, which only
/// touches the table.
#[test]
fn the_request_of_a_policy_stands_apart_too() {
    let mut w = World::new();
    let table = w.define("Loan");
    let [policy, _] = w.table(table, [true, false]);
    let row = w.p.types_mut().declared(table, &[]);
    let owner = BodyOwner::Site(policy.expect("it has one"));
    let request = |d: &mut Pen<'_>| {
        let name = NameRef::Context(ContextRef::Request);
        d.expr(Ty::BOOL, ExprKind::Name(name))
    };
    w.body(owner, BodyKind::Policy, Ty::BOOL, |d| {
        d.param("it", row, LocalOrigin::It(ItRole::PolicyRow));
        request(d)
    });
    let counts = w.plain("counts", |d| {
        let count = d.count(table, "count");
        d.all(vec![count])
    });
    let calls = w.plain("calls", |d| d.call_def(counts, Vec::new()));
    let asks = w.plain("asks", |d| {
        let own = request(d);
        d.all(vec![own])
    });
    let lab = Lab::new(w);
    let request = &[ContextRef::Request][..];
    for (def, own, of_policies) in [
        (counts, &[][..], request),
        (calls, &[][..], request),
        (asks, request, &[][..]),
    ] {
        let slots = lab.slots(def);
        assert_eq!(slots.contexts.as_deref(), Some(own));
        assert_eq!(slots.policy_contexts.as_deref(), Some(of_policies));
    }
}

/// The default of a field runs where a value is read from outside, and where
/// one is made without it (§24.4(1)).
#[test]
fn reading_a_value_runs_its_defaults() {
    let mut w = World::new();
    let ty = w.record("Note", false, |d| {
        let (time, yes) = (d.does(Effect::Time), d.yes());
        d.with_value(vec![time], Some(yes))
    });
    let part = LibraryPart::Prelude(w.p.name("json"));
    let decode = w.taker_of_any(part, "decode", false);
    let list = w.p.types_mut().list(ty);
    let mut readers = Vec::new();
    for ty in [ty, list] {
        let def = w.declare(&format!("reads{}", readers.len()), &[ty], Ty::VOID);
        w.draw(def, |d, params| {
            let value = d.local(params[0]);
            d.call_with(decode, ty, vec![value])
        });
        readers.push(def);
    }
    let int = w.declare("reads_int", &[Ty::INT], Ty::VOID);
    w.draw(int, |d, params| {
        let value = d.local(params[0]);
        d.call_with(decode, Ty::INT, vec![value])
    });
    let lab = Lab::new(w);
    for def in readers {
        assert_eq!(lab.effects(def), ["time", NONE, NONE]);
    }
    assert_eq!(lab.effects(int), [NONE; 3]);
    // The way leads through what reads the value.
    let calls = lab.calls();
    let paths = Paths::of(&calls, Effect::Time);
    let reader = lab.program.bodies_of(BodyOwner::Def(int)).next();
    let reader = Unit::Body(reader.expect("it has a body"));
    assert_eq!(paths.end(reader, effects::Part::Effects), None);
}

/// What an entry does that no manifest lists is not known. It adds nothing, and
/// may wait.
#[test]
fn an_unknown_entry_adds_nothing() {
    let mut w = World::new();
    let entry = w.entry("doers", "unlisted", &[], Ty::VOID);
    let user = w.plain("user", |d| {
        let (call, time) = (
            d.call_entry(entry, Vec::new(), Ty::VOID),
            d.does(Effect::Time),
        );
        d.all(vec![call, time])
    });
    let time = w.doer(Effect::Time);
    let info = w.library.get(time).expect("it is there").clone();
    w.library = crate::calls::library::Library::default();
    w.library.insert(time, info);
    let lab = Lab::new(w);
    assert_eq!(lab.effects(user), ["time", NONE, NONE]);
    assert!(lab.waits(user));
}

/// The effects of a part of a body are those of the nodes in it, without what
/// it leaves for later and without what a lambda does that it only makes there.
#[test]
fn a_part_of_a_body_has_its_own_effects() {
    let mut w = World::new();
    let (table, _) = guarded(&mut w);
    let writes = w.plain("writes", |d| d.does(Effect::DbWrite));
    let user = w.plain("user", |d| {
        let first = d.does(Effect::Env);
        let call = d.call_def(writes, Vec::new());
        let later = d.thunk(|d| d.does(Effect::Sh));
        let later = d.give("held", "after_commit", later);
        let answered = d.thunk(|d| d.does(Effect::Publish));
        let answered = d.give("held", "after_response", answered);
        let run = d.thunk(|d| d.does(Effect::Emit));
        let run = d.give("doers", "run", run);
        let exempt = d.thunk(|d| {
            let count = d.count(table, "count");
            d.all(vec![count])
        });
        let exempt = d.give("sudo", "sudo", exempt);
        let made = d.thunk(|d| d.does(Effect::FsWrite));
        d.all(vec![first, call, later, answered, run, exempt, made])
    });
    let mut lab = Lab::new(w);
    let body = lab.body(user);
    let calls = lab.calls();
    let ask = |node| effects::within(&calls, body, node).to_string();
    let nodes = lab.nodes(user, |kind| {
        matches!(kind, ExprKind::Call(call)
        if !matches!(call.callee, Callee::Library { .. }))
    });
    assert_eq!(nodes.len(), 1);
    assert_eq!(ask(nodes[0]), "db.write");
    let of = |entry: &str| {
        let nodes = lab.nodes(user, |kind| match kind {
            ExprKind::Call(call) => match &call.callee {
                Callee::Library { entry: own, .. } => lab.program.types.text(own.name) == entry,
                _ => false,
            },
            _ => false,
        });
        nodes[0]
    };
    assert_eq!(ask(of("env")), "env");
    assert_eq!(ask(of("after_commit")), NONE);
    assert_eq!(ask(of("after_response")), NONE);
    assert_eq!(ask(of("run")), "emit");
    // The policy that the `sudo` switches off is not looked at in the call, whose
    // block has none. Its own statement still names it.
    assert_eq!(ask(of("sudo")), "db.read");
    let count = lab.nodes(user, |kind| matches!(kind, ExprKind::Operation { .. }));
    assert_eq!(ask(count[0]), "db.read, time");
    // All of it. The lambda that is only made counts where it is made.
    let root = lab.program.body(body).root;
    assert_eq!(
        ask(Node::Expr(root)),
        "db.read, db.write, emit, fs.write, env"
    );
    // A lambda by itself is what is in it.
    let lambdas: Vec<Node> = lab
        .program
        .body(body)
        .lambdas()
        .ids()
        .map(Node::Lambda)
        .collect();
    assert_eq!(ask(lambdas[0]), "sh");
    // Whoever asks must not miss an effect that is not known.
    let every: Effects = Effect::ALL.into_iter().collect();
    let writes = lab.body(writes);
    lab.program.body_mut(writes).slots.effects = None;
    let calls = lab.calls();
    assert_eq!(effects::within(&calls, body, nodes[0]), every);
}

/// What a node calls that has no body here: a function of a client has the effect
/// of its verb, and a parameter none, since whoever gives it has that.
#[test]
fn a_node_has_the_effect_of_what_it_calls_outside() {
    let mut w = World::new();
    let [send, look] = w.client(None, &[(Verb::Post, None), (Verb::Get, None)])[..] else {
        panic!("there are two");
    };
    let thunk = w.thunk();
    let user = w.declare("user", &[thunk], Ty::VOID);
    w.draw(user, |d, params| {
        let own = d.local(params[0]);
        let own = d.call_value(own, Vec::new());
        let calls = [send, look].map(|def| d.call_def(def, Vec::new()));
        d.all(vec![calls[0], own, calls[1]])
    });
    // One that does something is there, but the parameter is not known to be it.
    w.plain("other", |d| {
        let block = d.thunk(|d| d.does(Effect::Sh));
        d.all(vec![block])
    });
    let lab = Lab::new(w);
    let calls = lab.calls();
    let nodes = lab.nodes(user, |kind| matches!(kind, ExprKind::Call(_)));
    let all = nodes.into_iter().map(|node| {
        let effects = effects::within(&calls, lab.body(user), node);
        effects.to_string()
    });
    let mut all: Vec<String> = all.collect();
    all.sort_unstable();
    assert_eq!(all, ["net.read", "net.write", NONE]);
    let root = Node::Expr(lab.program.body(lab.body(user)).root);
    let whole = effects::within(&calls, lab.body(user), root);
    assert_eq!(whole, set(&[Effect::NetRead, Effect::NetWrite]));
}

/// What the parameter of a declaration does counts for whoever gives it (§10.3).
/// So no node tells it here: neither one that calls the parameter or gives it on,
/// nor one that runs a lambda in which that is done. Such a lambda may even have
/// left its function, and be any of its type to who calls it. What does tell is
/// that such a call can wait.
#[test]
fn what_a_parameter_does_counts_for_who_gives_it() {
    let mut w = World::new();
    let thunk = w.thunk();
    let run = w.entry("doers", "run", &[thunk], Ty::VOID);
    let types = w.p.types_mut();
    let ints = types.function(&[], Ty::INT);
    let all = types.list(ints);
    let calls_it = w.declare("calls_it", &[thunk], Ty::VOID);
    w.draw(calls_it, |d, params| {
        let own = d.local(params[0]);
        d.call_value(own, Vec::new())
    });
    let gives_it = w.declare("gives_it", &[thunk], Ty::VOID);
    w.draw(gives_it, |d, params| {
        let own = d.local(params[0]);
        d.call_entry(run, vec![own], Ty::VOID)
    });
    let in_a_lambda = w.declare("in_a_lambda", &[thunk], Ty::VOID);
    w.draw(in_a_lambda, |d, params| {
        let block = d.thunk(|d| {
            let own = d.local(params[0]);
            d.call_value(own, Vec::new())
        });
        d.call_entry(run, vec![block], Ty::VOID)
    });
    let wraps = w.declare("wraps", &[thunk], ints);
    w.draw(wraps, |d, params| {
        d.thunk(|d| {
            let own = d.local(params[0]);
            let (call, one) = (d.call_value(own, Vec::new()), d.int());
            d.with_value(vec![call], Some(one))
        })
    });
    let elsewhere = w.declare("elsewhere", &[all], Ty::INT);
    w.draw(elsewhere, |d, params| {
        let list = d.local(params[0]);
        let value = d.item(list);
        d.call_value(value, Vec::new())
    });
    let takers = [calls_it, gives_it, in_a_lambda, wraps];
    let givers = takers.map(|taker| {
        w.plain("gives", |d| {
            let block = d.thunk(|d| d.does(Effect::DbWrite));
            let call = d.call_def(taker, vec![block]);
            d.all(vec![call])
        })
    });
    let lab = Lab::new(w);
    let calls = lab.calls();
    let gaps = Gaps::of(&calls, &Order::of(&calls));
    let within = |def| {
        let id = lab.body(def);
        assert!(!gaps.contains(Unit::Body(id)));
        let root = Node::Expr(lab.program.body(id).root);
        effects::within(&calls, id, root).to_string()
    };
    let silent = [calls_it, gives_it, in_a_lambda, wraps, elsewhere];
    assert_eq!(silent.map(within), [NONE; 5]);
    assert_eq!(givers.map(within), ["db.write"; 4]);
    let can_wait = |def| {
        let id = lab.body(def);
        let nodes = calls.unit_nodes(Unit::Body(id));
        let mut nodes = nodes.into_iter();
        nodes.any(|node| effects::can_wait(&calls, id, node))
    };
    // To make the lambda is nothing yet.
    assert_eq!(silent.map(can_wait), [true, true, true, false, true]);
}

/// What the reading of a stream makes happen counts where the stream is made: the
/// statements of one of rows (§18.7), and what a producer does (§16.1). So the loop
/// that reads one which was made before does not tell it. That it can wait it does
/// tell. The body with both has it all.
#[test]
fn what_a_stream_does_counts_where_it_is_made() {
    type Makes<'a> = dyn Fn(&mut Pen<'_>) -> ExprId + 'a;
    let mut w = World::new();
    let table = w.define("Note");
    w.table(table, [false, false]);
    let types = w.p.types_mut();
    let row = types.declared(table, &[]);
    let (rows, query) = (types.list(row), types.query(row));
    let (of_rows, ints) = (types.stream(rows), types.stream(Ty::INT));
    let thunk = w.thunk();
    let stream = w.entry("stream", "stream", &[thunk], ints);
    let of_table = |d: &mut Pen<'_>| {
        let cond = d.lambda_of(&[row], |d, _| d.yes());
        let all = d.of_table(table, "where", vec![cond], query);
        let size = d.int();
        d.operation(Subject::Value(all), "batches", vec![size], of_rows)
    };
    let of_producer = |d: &mut Pen<'_>| {
        let block = d.thunk(|d| d.does(Effect::DbWrite));
        d.call_entry(stream, vec![block], ints)
    };
    let ways: [(&Makes<'_>, Ty, &str); 2] = [
        (&of_table, rows, "db.read"),
        (&of_producer, Ty::INT, "db.write"),
    ];
    let users = ways.map(|(makes, item, does)| {
        let mut found = Vec::new();
        let user = w.plain("user", |d| {
            // Made before the loop, and in it.
            let before = makes(d);
            let (stmt, local) = d.bind(before);
            let own = d.local(local);
            let first = d.each(Over::Stream(own), item);
            let there = makes(d);
            let second = d.each(Over::Stream(there), item);
            found.extend([(first, NONE), (second, does), (before, does)]);
            let pieces = vec![Piece::Stmt(stmt), Piece::Void(first), Piece::Void(second)];
            d.block(pieces, None)
        });
        (user, found, does)
    });
    let lab = Lab::new(w);
    let calls = lab.calls();
    let gaps = Gaps::of(&calls, &Order::of(&calls));
    for (user, found, does) in users {
        let id = lab.body(user);
        assert!(!gaps.contains(Unit::Body(id)));
        let within = |expr| effects::within(&calls, id, Node::Expr(expr)).to_string();
        for &(expr, expected) in &found {
            assert_eq!(within(expr), expected, "{does}");
        }
        assert_eq!(within(lab.program.body(id).root), does);
        assert!(
            effects::can_wait(&calls, id, Node::Expr(found[0].0)),
            "{does}"
        );
    }
}

/// The errors are for another pass to find, so an answer has none, and says so.
#[test]
fn what_is_inferred_leaves_the_errors_open() {
    let source = Source {
        functions: vec![Function {
            kind: Which::Plain,
            body: vec![Stmt::Keep(Lambda {
                id: 0,
                body: vec![Stmt::Do(Effect::Sh)],
            })],
        }],
        ..Source::default()
    };
    let made = made(&source);
    let calls = made.calls();
    let inferred = effects::infer(&calls, &Order::of(&calls));
    let lambdas = inferred.lambdas.iter().map(|(_, _, slots)| slots);
    let bodies = inferred.bodies.iter().map(|(_, slots)| slots);
    let all: Vec<_> = bodies.chain(lambdas).collect();
    assert_eq!(all.len(), 2);
    for slots in all {
        assert_eq!(slots.errors, None);
        assert_eq!(slots.effects.is_some(), slots.can_wait.is_some());
    }
}

/// To infer twice, or over slots that say something else, changes nothing.
#[test]
fn slots_that_are_filled_change_nothing() {
    let lambda = |id, stmt| Lambda {
        id,
        body: vec![stmt],
    };
    let source = Source {
        tables: vec![Table {
            read: Some(vec![Cond::Context(0)]),
            write: None,
        }],
        contexts: vec![vec![Stmt::Do(Effect::Time)]],
        functions: vec![
            Function {
                kind: Which::Plain,
                body: vec![
                    Stmt::Read(0),
                    Stmt::Give(To::AfterCommit, Value::Lambda(lambda(0, Stmt::Wait))),
                    Stmt::Call(1, None),
                ],
            },
            Function {
                kind: Which::Plain,
                body: vec![Stmt::Call(0, None), Stmt::Do(Effect::Sh)],
            },
        ],
    };
    let mut made = made(&source);
    let infer = |made: &super::tree::Made| {
        let calls = Calls::new(&made.program, &made.library);
        effects::infer(&calls, &Order::of(&calls))
    };
    let first = infer(&made);
    let text = format!("{first:?}");
    first.fill(&mut made.program);
    assert_eq!(format!("{:?}", infer(&made)), text);
}
