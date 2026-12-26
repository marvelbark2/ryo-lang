//! Programs that are meant to take long, or much, or to recurse deeply. The
//! steps are counted and not timed.

use super::lab::Lab;
use super::tree::{Function, Lambda, Made, Piece, Source, Stmt, To, Value, Which, World, made};
use crate::calls::{Calls, Gaps, Order, Unit};
use crate::effects::check::contexts;
use crate::effects::path::{Part, Paths};
use crate::effects::{IdleCalls, Within, check, infer};
use crate::hir::{BodyOwner, Node};
use crate::ty::{DefId, Ty};
use ryo_sig::{Effect, Effects};

/// How many functions the long programs have.
const MANY: usize = 50_000;

/// How often a loop may look at each act and each use. What a unit does is
/// looked at when it is read, and once more for each of three times at which it
/// can happen in each of three records.
const PER_ACT: usize = 12;

fn plain(body: Vec<Stmt>) -> Function {
    let kind = Which::Plain;
    Function { kind, body }
}

/// Infers, fills the slots, and checks that this took no more steps than the
/// acts allow.
fn filled(mut made: Made) -> Made {
    let inferred = {
        let calls = made.calls();
        let order = Order::of(&calls);
        let (inferred, steps) = infer::run(&calls, &order);
        let most = PER_ACT * acts(&calls);
        assert!(steps <= most, "{steps} steps for {most}");
        inferred
    };
    inferred.fill(&mut made.program);
    made
}

/// All acts, those of summaries as well, and the nodes that have none.
fn acts(calls: &Calls<'_>) -> usize {
    let mut count = 0;
    for (id, body) in calls.program().bodies().iter() {
        let nodes = body.exprs().len() + body.stmts().len();
        let of_exprs = body.exprs().ids().map(crate::hir::Node::Expr);
        let of_stmts = body.stmts().ids().map(crate::hir::Node::Stmt);
        let acts = of_exprs
            .chain(of_stmts)
            .map(|node| calls.acts(id, node).len());
        count += nodes + acts.sum::<usize>();
    }
    let types = calls.value_types().into_iter();
    count + types.map(|ty| calls.values(ty).len()).sum::<usize>()
}

/// The way to an effect, with the steps that it took to find all ways.
fn ways<'c>(calls: &'c Calls<'c>, effect: Effect) -> Paths {
    let (paths, steps) = Paths::counted(calls, effect);
    let most = PER_ACT * acts(calls);
    assert!(steps <= most, "{steps} steps for {most}");
    paths
}

fn body(made: &Made, def: DefId) -> Unit {
    made.unit(BodyOwner::Def(def))
}

/// Each function calls the next, the last does something.
fn chain(is_ring: bool) -> Source {
    let functions = (0..MANY).map(|n| {
        plain(match n + 1 == MANY {
            true if is_ring => vec![Stmt::Do(Effect::Sh), Stmt::Call(0, None)],
            true => vec![Stmt::Do(Effect::Sh)],
            false => vec![Stmt::Call(n + 1, None)],
        })
    });
    Source {
        functions: functions.collect(),
        ..Source::default()
    }
}

#[test]
fn a_long_chain_and_a_long_ring() {
    for is_ring in [false, true] {
        let made = filled(made(&chain(is_ring)));
        let calls = made.calls();
        assert_eq!(check(&calls).len(), 0);
        for def in [made.functions[0], made.functions[MANY - 1]] {
            let Unit::Body(id) = body(&made, def) else {
                unreachable!()
            };
            let slots = &made.program.body(id).slots;
            assert_eq!(
                slots.effects.map(|all| all.to_string()).as_deref(),
                Some("sh")
            );
            assert_eq!(slots.can_wait, Some(true));
        }
        let paths = ways(&calls, Effect::Sh);
        let first = body(&made, made.functions[0]);
        assert_eq!(paths.steps(first, Part::Effects).count(), MANY);
        let end = paths.end(first, Part::Effects).expect("there is a way");
        assert_eq!(end.0, MANY);
        assert_eq!(end.1.unit, body(&made, made.functions[MANY - 1]));
    }
}

/// Thousands of `let`s that all lead into the long chain are refused, each with
/// a way that is cut short.
#[test]
fn many_bad_lets_into_a_long_chain() {
    const LETS: usize = 10_000;
    let mut source = chain(false);
    source.functions.extend((0..LETS).map(|_| Function {
        kind: Which::Let,
        body: vec![Stmt::Call(0, None)],
    }));
    let made = filled(made(&source));
    let calls = made.calls();
    let reports = check(&calls);
    assert_eq!(reports.len(), LETS);
    for report in [&reports[0], &reports[LETS - 1]] {
        assert_eq!(report.related().len(), 8);
        let last = &report.related()[7].message;
        assert_eq!(&**last, "`sh` begins here, after 49993 more steps");
    }
}

/// Contexts that need themselves, each behind a call that may run any function of
/// one type, and one of a function that needs many contexts: whether that is what
/// leads back is asked once for 128 of them, and not by each.
#[test]
fn many_contexts_that_call_any_function_need_themselves() {
    const ALL: usize = 2_000;
    let mut w = World::new();
    let thunk = w.p.types_mut().function(&[], Ty::BOOL);
    let all = w.p.types_mut().list(thunk);
    let list = w.entry("doers", "list", &[], all);
    let others = (0..ALL).map(|n| {
        let other = w.context(&format!("other{n}"));
        w.draw_context(other, |d| d.yes());
        other
    });
    let others: Vec<DefId> = others.collect();
    let needs_many = w.plain("needs_many", |d| {
        let values = others.into_iter().map(|other| {
            let value = d.context(other);
            d.dropped(value)
        });
        let values = values.collect();
        d.all(values)
    });
    for n in 0..ALL {
        w.plain(&format!("f{n}"), |d| {
            let lambda = d.thunk(|d| d.yes());
            d.dropped(lambda)
        });
        let own = w.context(&format!("c{n}"));
        w.draw_context(own, |d| {
            let list = d.call_entry(list, Vec::new(), all);
            let value = d.item(list);
            let any = d.call_value(value, Vec::new());
            let many = d.call_def(needs_many, Vec::new());
            let own = d.context(own);
            d.with_value(vec![any, many], Some(own))
        });
    }
    let lab = Lab::new(w);
    let calls = lab.calls();
    let (reports, steps) = contexts(&calls);
    assert_eq!(reports.len(), ALL);
    for report in &reports {
        assert_eq!(&*report.related()[0].message, "it is read here");
    }
    let most = PER_ACT * acts(&calls);
    assert!(steps <= most, "{steps} steps for {most}");
}

/// Lambdas of one type, and calls through values of it: each call may run each
/// lambda, and nobody goes through all pairs.
#[test]
fn many_lambdas_of_one_type() {
    const ALL: usize = 20_000;
    let effects = [Effect::Time, Effect::DbRead, Effect::Emit];
    let functions = (0..ALL).map(|n| {
        let body = vec![Stmt::Do(effects[n % effects.len()])];
        let lambda = Lambda { id: n, body };
        let next = (n + 1) % ALL;
        plain(vec![Stmt::Keep(lambda), Stmt::CallValue(next, None)])
    });
    let source = Source {
        functions: functions.collect(),
        ..Source::default()
    };
    let made = filled(made(&source));
    let calls = made.calls();
    assert_eq!(check(&calls).len(), 0);
    for &def in [&made.functions[0], &made.functions[ALL - 1]] {
        let Unit::Body(id) = body(&made, def) else {
            unreachable!()
        };
        let all = made.program.body(id).slots.effects;
        assert_eq!(
            all.map(|all| all.to_string()).as_deref(),
            Some("db.read, emit, time")
        );
        let paths = ways(&calls, Effect::Emit);
        let (length, _) = paths
            .end(Unit::Body(id), Part::Effects)
            .expect("it has one");
        assert!(length <= 3, "{length} steps");
    }
}

/// Asks each body for its idle calls and each root for its effects. Neither may
/// add up anew for each body what the acts say once.
fn ask_all(lab: &Lab) -> (usize, Effects) {
    let calls = lab.calls();
    let gaps = Gaps::of(&calls, &Order::of(&calls));
    let mut idle = IdleCalls::new(&calls, &gaps);
    let mut within = Within::new(&calls);
    let (mut reports, mut effects) = (0, Effects::NONE);
    for (id, body) in lab.program.bodies().iter() {
        reports += idle.check(id).len();
        effects = effects.union(within.effects(id, Node::Expr(body.root)));
    }
    let of_decoders = calls.decoders().map(|id| calls.decoder(id).len());
    let most = PER_ACT * (acts(&calls) + of_decoders.sum::<usize>());
    for steps in [idle.sums.steps, within.0.sums.steps] {
        assert!(steps <= most, "{steps} steps for {most}");
        assert!(steps > 0);
    }
    (reports, effects)
}

/// Every function makes a lambda of one type and drops what any function of
/// the type yields. Only the last lambda does something, which is why nobody can
/// stop early. Where something was refused, nobody knows what they do.
#[test]
fn many_dropped_calls_of_any_function() {
    const ALL: usize = 5_000;
    for (effect, is_whole) in [(None, true), (Some(Effect::Time), true), (None, false)] {
        let mut w = World::new();
        if !is_whole {
            w.plain("wrong", |d| {
                let refused = d.refused();
                d.dropped(refused)
            });
        }
        for n in 0..ALL {
            w.plain(&format!("f{n}"), |d| {
                let own = effect.filter(|_| n + 1 == ALL);
                let lambda = d.thunk(|d| {
                    let act = own.map(|effect| d.does(effect));
                    let one = d.int();
                    d.with_value(act.into_iter().collect(), Some(one))
                });
                let (stmt, local) = d.bind(lambda);
                let value = d.local(local);
                let call = d.call_value(value, Vec::new());
                d.dropped_after(vec![Piece::Stmt(stmt)], call)
            });
        }
        let (reports, effects) = ask_all(&Lab::new(w));
        let is_idle = effect.is_none() && is_whole;
        assert_eq!(reports, if is_idle { ALL } else { 0 });
        assert_eq!(effects, effect.into_iter().collect());
    }
}

/// Types that each hold the one before, all of them read in functions of their
/// own. The first is asked for last in one program and first in the other.
#[test]
fn many_types_that_hold_each_other_are_read() {
    const ALL: usize = 2_000;
    for is_first_last in [false, true] {
        let mut w = World::new();
        let decode = w.maker_of_any("json", "decode");
        let mut types: Vec<Ty> = Vec::new();
        for n in 0..ALL {
            let (def, ty) = w.declare_record(&format!("Part{n}"));
            let held: Vec<Ty> = types.last().copied().into_iter().collect();
            let site = w.fill_record(def, &held);
            w.draw_default(site, |d| d.yes());
            types.push(ty);
        }
        if is_first_last {
            types.reverse();
        }
        for (n, ty) in types.into_iter().enumerate() {
            w.plain(&format!("f{n}"), |d| {
                let value = d.make_with(decode, ty);
                d.dropped(value)
            });
        }
        assert_eq!(ask_all(&Lab::new(w)), (ALL, Effects::NONE));
    }
}

/// Lambdas in lambdas, each given to something else.
#[test]
fn lambdas_nested_deeply() {
    const DEEP: usize = 200;
    let mut inner = vec![Stmt::Do(Effect::Sh)];
    for id in 0..DEEP {
        let to = [To::Library, To::AfterCommit, To::Sudo][id % 3];
        inner = vec![Stmt::Give(to, Value::Lambda(Lambda { id, body: inner }))];
    }
    let source = Source {
        functions: vec![plain(inner)],
        ..Source::default()
    };
    let made = filled(made(&source));
    let calls = made.calls();
    assert_eq!(check(&calls).len(), 0);
    let unit = body(&made, made.functions[0]);
    let paths = ways(&calls, Effect::Sh);
    assert_eq!(paths.end(unit, Part::Effects), None);
    let end = paths.end(unit, Part::AfterCommit).expect("there is a way");
    assert_eq!(end.0, DEEP + 1);
    assert_eq!(end.1.unit, made.lambdas[&0]);
}

/// A chain in which each function reads a table of its own has lists that grow,
/// which are written out for each. The units are visited in an order in which one
/// look at a use is enough for all 64 tables of a block.
#[test]
fn a_chain_with_a_table_each() {
    const ALL: usize = 1_000;
    let functions = (0..ALL).map(|n| {
        let mut body = vec![Stmt::Read(n)];
        if n + 1 < ALL {
            body.push(Stmt::Call(n + 1, None));
        }
        plain(body)
    });
    let source = Source {
        tables: vec![super::tree::Table::default(); ALL],
        functions: functions.collect(),
        ..Source::default()
    };
    let made = made(&source);
    let calls = made.calls();
    let (inferred, steps) = infer::run(&calls, &Order::of(&calls));
    let held: usize = inferred
        .bodies
        .iter()
        .map(|(_, slots)| slots.tables_read.as_ref().map_or(0, Vec::len))
        .sum();
    assert_eq!(held, ALL * (ALL + 1) / 2);
    let blocks = ALL / 64 + 2;
    let most = PER_ACT * acts(&calls) + ALL * blocks + held;
    assert!(steps <= most, "{steps} steps for {most}");
}
