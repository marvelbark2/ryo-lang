//! How many error types a program may have (§1.4), and programs that are made to
//! take long or to need much of the stack.

use super::random::Random;
use super::world::{Draw, Has, Made, P, World, col};
use crate::calls::library::library_def;
use crate::calls::{Act, Calls, Gaps, Order};
use crate::errors::flow::STEPS;
use crate::errors::{
    Inferred, MAX_ERROR_TYPES, Refusal, Refusals, can_contain, check, check_bare_requires, infer,
};
use crate::hir::{
    ArgValue, BinaryOp, BodyKind, BodyOwner, DefKind, ErrorSet, ExprId, ExprKind, Handler, Node,
    SiteKind, WalkEvent,
};
use crate::ty::{DefId, ParamForm, Ty, TypeRef};
use rustc_hash::FxHashSet;
use ryo_base::{Diagnostic, Severity};
use std::time::{Duration, Instant};

// ── Too many error types ───────────────────────────────────────────────────

/// So many errors of the program, and a function that throws the last two.
fn many(count: usize) -> (Made, Vec<DefId>, [DefId; 3]) {
    let mut w = World::with_room(count + 50);
    let errors: Vec<DefId> = (0..count).map(|n| w.error(&format!("E{n}"))).collect();
    let last_two = &errors[count - 2..];
    let throws = w.function("throws", &[], Ty::INT, |d| {
        let stmts = last_two.iter().map(|&error| {
            let (yes, error) = (d.yes(), d.made(error, vec![]));
            d.require(yes, crate::hir::Otherwise::Error(error))
        });
        let (stmts, one) = (stmts.collect(), d.int());
        d.then(stmts, one)
    });
    let [takes_last, takes_other] = [last_two[1], last_two[0]].map(|error| {
        w.function("takes", &[], Ty::INT, |d| {
            let thrown = d.call(throws, vec![]);
            d.takes(thrown, error)
        })
    });
    (w.finish(), errors, [throws, takes_last, takes_other])
}

fn sets(made: &Made, defs: [DefId; 3]) -> [ErrorSet; 3] {
    let inferred = made.inferred();
    defs.map(|def| {
        let body = made.body(def);
        let mut all = inferred.bodies.iter();
        let set = all.find(|(id, _)| *id == body);
        set.expect("each body has a set").1.clone()
    })
}

/// Those of the library do not count, of which there are ten here.
#[test]
fn as_many_error_types_as_fit() {
    let (made, errors, defs) = many(MAX_ERROR_TYPES);
    assert_eq!(check(&made.calls()), []);
    let last = errors[MAX_ERROR_TYPES - 1];
    let other = errors[MAX_ERROR_TYPES - 2];
    let expected = [vec![other, last], vec![other], vec![last]];
    let expected = expected.map(|errors| ErrorSet::of(errors, false));
    assert_eq!(sets(&made, defs), expected);
}

/// One more: a report where it is declared, and nobody knows it in a set. So an
/// arm that names it takes nothing, and *any* stands for it.
#[test]
fn one_error_type_too_many() {
    let (made, errors, defs) = many(MAX_ERROR_TYPES + 1);
    let [report] = &check(&made.calls())[..] else {
        panic!("there is one report");
    };
    let last = errors[MAX_ERROR_TYPES];
    let other = errors[MAX_ERROR_TYPES - 1];
    assert_eq!(report.code().to_string(), "ERR0002");
    assert_eq!(report.rule(), "R-1.4-P1");
    assert_eq!(report.severity(), Severity::Error);
    assert_eq!(
        report.message(),
        "a program declares at most 4096 error types"
    );
    let def = made.program.def(last);
    let name = def.name.expect("it has a name");
    assert_eq!(report.span(), name.span);
    assert_ne!(name.span, def.span, "the name is a part of it");
    let expected = [vec![other], vec![other], vec![]];
    let expected = expected.map(|errors| ErrorSet::of(errors, true));
    let found = sets(&made, defs);
    assert_eq!(found, expected);
    assert!(found.iter().all(|set| can_contain(set, last)));
}

/// Many more: still one report, at the first of them.
#[test]
fn many_error_types_too_many() {
    let (made, errors, _) = many(MAX_ERROR_TYPES + 20);
    let found = check(&made.calls());
    let place = made.program.def(errors[MAX_ERROR_TYPES]).name;
    let place = place.map(|name| name.span);
    assert_eq!(
        found.iter().map(Diagnostic::span).collect::<Vec<_>>(),
        place.into_iter().collect::<Vec<_>>()
    );
}

// ── Hostile programs ───────────────────────────────────────────────────────

/// What is asked of a program when all is over with it.
type Asks = fn(&Made, &Inferred, &[DefId]);

/// How large a program is, in the words of the bound that is promised.
#[derive(Debug, Default)]
struct Size {
    /// Definitions, columns, nodes, acts and arms.
    parts: usize,
    /// A used unit and the innermost `catch` around it, once for each unit that
    /// has it.
    uses: usize,
    catches: usize,
    /// Those of the library and *any* among them.
    errors: usize,
}

impl Size {
    /// By a look at each node, with a list of the `catch`es around it.
    fn of(calls: &Calls<'_>) -> Size {
        let program = calls.program();
        let mut size = Size {
            errors: 1,
            ..Size::default()
        };
        for (id, def) in program.defs().iter() {
            let table = program.types.table(id);
            size.parts += 1 + table.map_or(0, |table| table.columns.len());
            size.errors += usize::from(matches!(def.kind, DefKind::Error(_)));
        }
        let mut uses = FxHashSet::default();
        for (id, body) in program.bodies().iter() {
            // The operands around the walk, and `None` where a lambda begins.
            let mut around: Vec<Option<ExprId>> = vec![None];
            let mut walk = body.walk();
            while let Some(event) = walk.next() {
                let node = match event {
                    WalkEvent::Enter(node) => node,
                    WalkEvent::Leave(node) => {
                        let ends = match node {
                            Node::Lambda(_) => true,
                            Node::Expr(expr) => around.last() == Some(&Some(expr)),
                            _ => false,
                        };
                        if ends {
                            around.pop();
                        }
                        continue;
                    }
                };
                if let Node::Lambda(_) = node {
                    around.push(None);
                }
                let acts = calls.acts(id, node);
                size.parts += 1 + acts.len();
                for act in acts {
                    if let Act::Runs(doer) | Act::Names(doer) | Act::Given { what: doer, .. } = act
                    {
                        let used = (id, walk.lambda(), around.last().copied());
                        uses.insert((used, format!("{doer:?}")));
                    }
                }
                if let Node::Expr(expr) = node
                    && let ExprKind::Catch { operand, handler } = &body.expr(expr).kind
                {
                    size.catches += 1;
                    if let Handler::Arms(arms) = handler {
                        size.parts += arms.len();
                    }
                    around.push(Some(*operand));
                }
            }
        }
        size.uses = uses.len();
        size
    }

    /// N + (U + C) · E.
    fn bound(&self) -> usize {
        self.parts + (self.uses + self.catches) * self.errors
    }
}

/// How many steps this takes.
pub(super) fn steps<T>(of: impl FnOnce() -> T) -> (T, usize) {
    let before = STEPS.get();
    let answer = of();
    (answer, STEPS.get() - before)
}

/// The most steps for each part of the bound: the walk goes in and out, and an
/// error arrives, is handed on and is taken back.
const FOR_EACH: usize = 5;

/// All that this module does takes less than ten seconds.
const LIMIT: Duration = Duration::from_secs(10);

/// Makes a program and asks everything of it, on a thread with a stack of 1 MiB.
/// Nothing takes more steps than its size allows. Steps are only counted where the
/// code says so, and what goes through the program without a word is seen by the
/// time alone. Each of these takes a small part of a second, so that the limit says
/// nothing about the machine.
fn hostile(name: &'static str, draw: fn() -> (World, Vec<DefId>), asks: Asks) {
    let run = move || {
        let (w, defs) = draw();
        let made = w.finish();
        let calls = Calls::new(&made.program, &made.library);
        let order = Order::of(&calls);
        let gaps = Gaps::of(&calls, &order);
        let size = Size::of(&calls);
        let start = Instant::now();
        let (inferred, inferring) = steps(|| infer(&calls, &order));
        assert_eq!(check(&calls), []);
        let (reports, asking) = steps(|| check_bare_requires(&calls, &gaps));
        assert_eq!(reports, []);
        let (refused, refusing) = steps(|| everybody(&calls));
        // In these programs nothing is stored, and the library throws none of the two
        // errors. So whoever has one of them in its set turns callers away: those with
        // a bare `require`, which throws `Forbidden`, and those that call them.
        let errors = ["Unauthorized", "Forbidden"];
        let errors = errors.map(|name| library_def(&made.program, name));
        for ((id, set), &answer) in inferred.bodies.iter().zip(&refused) {
            let has_one = errors.iter().flatten().any(|&error| set.contains(error));
            let expected = if has_one {
                Refusal::Can
            } else {
                Refusal::Never
            };
            assert_eq!(answer, expected, "{name}: {id:?}");
        }
        let time = start.elapsed();
        eprintln!("{name}: {inferring}, {refusing} and {asking} steps for {size:?}");
        eprintln!("{name}: {time:.2?}");
        assert!(time < LIMIT, "{name} took too long");
        assert!(inferring >= size.parts, "{name}: steps are not counted");
        assert!(inferring <= FOR_EACH * size.bound(), "{name}: infer");
        assert!(refusing <= FOR_EACH * size.parts, "{name}: who refuses");
        assert!(asking <= FOR_EACH * size.parts, "{name}: the reports");
        asks(&made, &inferred, &defs);
    };
    let thread = std::thread::Builder::new().stack_size(1 << 20);
    let thread = thread.spawn(run).expect("a thread can be started");
    thread.join().expect("the thread ends");
}

/// Asks who turns callers away for all bodies, by one that remembers.
pub(super) fn everybody(calls: &Calls<'_>) -> Vec<Refusal> {
    let mut refusals = Refusals::new(calls);
    let ids = calls.program().bodies().ids();
    ids.map(|id| refusals.of(id)).collect()
}

/// The size of each set.
fn sizes(inferred: &Inferred) -> Vec<usize> {
    let sets = inferred.bodies.iter().map(|(_, set)| set.errors().len());
    sets.collect()
}

fn functions(w: &mut World, count: usize) -> Vec<DefId> {
    let of = |n| {
        let def = w.define(&format!("f{n}"));
        w.header(def, &[], &[], Ty::INT);
        def
    };
    (0..count).map(of).collect()
}

/// `{ require true else E(); 1 }` with one more call in it.
fn throws_and_calls(d: &mut Draw<'_>, error: DefId, next: Option<DefId>) -> ExprId {
    let (yes, error) = (d.yes(), d.made(error, vec![]));
    let require = d.require(yes, crate::hir::Otherwise::Error(error));
    let last = match next {
        Some(next) => d.call(next, vec![]),
        None => d.int(),
    };
    d.then(vec![require], last)
}

/// 20,000 functions, each of which calls the next, share ten errors.
#[test]
fn a_long_chain_of_functions() {
    const COUNT: usize = 20_000;
    let draw = || {
        let mut w = World::with_room(COUNT + 100);
        let errors: Vec<DefId> = (0..10).map(|n| w.error(&format!("E{n}"))).collect();
        let all = functions(&mut w, COUNT);
        for (n, &def) in all.iter().enumerate() {
            let next = all.get(n + 1).copied();
            w.function_at(def, &[], Ty::INT, |d| {
                throws_and_calls(d, errors[n % 10], next)
            });
        }
        (w, all)
    };
    hostile("a chain of 20,000 functions", draw, |_, inferred, _| {
        let sizes = sizes(inferred);
        assert_eq!(sizes.len(), COUNT);
        assert!(sizes[..COUNT - 10].iter().all(|&size| size == 10));
        assert_eq!(sizes[COUNT - 3..], [3, 2, 1]);
    });
}

/// 1,000 functions in a ring, each with an error of its own: a million members.
#[test]
fn a_ring_in_which_each_throws_its_own() {
    const COUNT: usize = 1_000;
    let draw = || {
        let mut w = World::with_room(2 * COUNT + 100);
        let errors: Vec<DefId> = (0..COUNT).map(|n| w.error(&format!("E{n}"))).collect();
        let all = functions(&mut w, COUNT);
        for (n, &def) in all.iter().enumerate() {
            let next = all[(n + 1) % COUNT];
            w.function_at(def, &[], Ty::INT, |d| {
                throws_and_calls(d, errors[n], Some(next))
            });
        }
        (w, all)
    };
    hostile("a ring of 1,000 functions", draw, |_, inferred, _| {
        assert_eq!(sizes(inferred), vec![COUNT; COUNT]);
    });
}

/// The same with two `catch`es around each call. Each error goes through both of
/// them in half of the ring, until one takes it.
#[test]
fn a_ring_through_catches() {
    const COUNT: usize = 500;
    let draw = || {
        let mut w = World::with_room(2 * COUNT + 100);
        let errors: Vec<DefId> = (0..COUNT).map(|n| w.error(&format!("E{n}"))).collect();
        let all = functions(&mut w, COUNT);
        for (n, &def) in all.iter().enumerate() {
            let next = all[(n + 1) % COUNT];
            w.function_at(def, &[], Ty::INT, |d| {
                let mut called = throws_and_calls(d, errors[n], Some(next));
                for behind in [COUNT / 2, COUNT / 2 + 1] {
                    called = d.takes(called, errors[(n + behind) % COUNT]);
                }
                called
            });
        }
        (w, all)
    };
    hostile("a ring through 1,000 catches", draw, |_, inferred, _| {
        assert_eq!(sizes(inferred), vec![COUNT / 2; COUNT]);
    });
}

/// Functions that call others anywhere before them, as in the bench: for four
/// times as many there are four times as many steps, but for the first functions,
/// which reach few others. So what the time grows by beside that is the memory.
#[test]
fn four_times_the_program_takes_four_times_the_steps() {
    const ERRORS: usize = 60;
    let of = |count: usize| {
        let mut w = World::with_room(count + 200);
        let errors: Vec<DefId> = (0..ERRORS).map(|n| w.error(&format!("E{n}"))).collect();
        let all = functions(&mut w, count);
        let mut random = Random(1);
        for (n, &def) in all.iter().enumerate() {
            let ring = n - n % 5;
            let before = [(); 4].map(|()| all[random.below(ring.max(5))]);
            let next = all[ring + (n + 1) % 5];
            w.function_at(def, &[], Ty::INT, |d| {
                let last = throws_and_calls(d, errors[n % ERRORS], Some(next));
                let mut stmts = Vec::new();
                for callee in before {
                    let mut called = d.call(callee, vec![]);
                    if n % 16 == 0 {
                        called = d.takes(called, errors[n % 7]);
                    }
                    stmts.push(d.stmt(called));
                }
                d.then(stmts, last)
            });
        }
        let made = w.finish();
        let calls = made.calls();
        let order = Order::of(&calls);
        let (inferred, steps) = steps(|| infer(&calls, &order));
        let members: usize = sizes(&inferred).iter().sum();
        assert!(members > count * ERRORS * 9 / 10, "{members} errors");
        steps
    };
    let (small, large) = (of(4_000), of(16_000));
    assert!(large <= 4 * small + small / 10, "{small} and {large} steps");
}

/// The counts have a lower limit too, or they would say nothing. In a ring each
/// error goes to each function: it is handed on, arrives, is met there and is taken
/// back. Each node is entered and left.
#[test]
fn each_step_is_counted() {
    const COUNT: usize = 200;
    let mut w = World::with_room(2 * COUNT + 100);
    let errors: Vec<DefId> = (0..COUNT).map(|n| w.error(&format!("E{n}"))).collect();
    let all = functions(&mut w, COUNT);
    for (n, &def) in all.iter().enumerate() {
        let next = all[(n + 1) % COUNT];
        w.function_at(def, &[], Ty::INT, |d| {
            throws_and_calls(d, errors[n], Some(next))
        });
    }
    let made = w.finish();
    let calls = made.calls();
    let order = Order::of(&calls);
    let nodes = made.program.bodies().iter();
    let nodes: usize = nodes.map(|(_, body)| body.node_count()).sum();
    let least = 4 * COUNT * COUNT + 2 * nodes;
    let (_, inferring) = steps(|| infer(&calls, &order));
    assert!(inferring >= least, "infer: {inferring} of {least}");
    let (_, refusing) = steps(|| Refusals::new(&calls).of(made.body(all[0])));
    assert!(refusing >= 2 * nodes, "who refuses: {refusing} steps");
    let gaps = Gaps::of(&calls, &order);
    let (_, asking) = steps(|| check_bare_requires(&calls, &gaps));
    assert!(
        asking >= 2 * nodes,
        "the reports: {asking} of {}",
        2 * nodes
    );
}

// ── Who turns callers away ─────────────────────────────────────────────────

/// Does something on a thread with a stack of 1 MiB, within the limit.
fn with_little_stack(name: &'static str, run: fn()) {
    let start = Instant::now();
    let thread = std::thread::Builder::new().stack_size(1 << 20);
    let thread = thread.spawn(run).expect("a thread can be started");
    thread.join().expect("the thread ends");
    let time = start.elapsed();
    eprintln!("{name}: {time:.2?}");
}

/// The most steps for each part when somebody asks who turns callers away: a node is
/// entered and left, its act and its link are looked at, and the link hands
/// something on.
pub(super) const FOR_EACH_PART: usize = 5;

/// What a program has: definitions, nodes and acts.
pub(super) fn parts(calls: &Calls<'_>) -> usize {
    let program = calls.program();
    let mut parts = program.defs().len();
    for (id, body) in program.bodies().iter() {
        for event in body.walk() {
            if let WalkEvent::Enter(node) = event {
                parts += 1 + calls.acts(id, node).len();
            }
        }
    }
    parts
}

/// 100,000 functions, each of which calls the next with the function that it was
/// given. The last calls it. So for each there is a call, a function that is handed
/// on and a parameter that comes out, and all of them wait for the end of the chain.
#[test]
fn a_function_is_handed_on_100_000_times() {
    const COUNT: usize = 100_000;
    with_little_stack("a chain of 100,000 functions", || {
        let mut w = World::with_room(COUNT + 100);
        let forbidden = w.lib("Forbidden");
        let thunk = w.types().function(&[], Ty::INT);
        let own = [("f", thunk)];
        let of = |n| {
            let def = w.define(&format!("f{n}"));
            w.header(def, &own, &[], Ty::INT);
            def
        };
        let all: Vec<DefId> = (0..COUNT).map(of).collect();
        for (n, &def) in all.iter().enumerate() {
            w.function_at(def, &own, Ty::INT, |d| {
                let f = d.param(0);
                match all.get(n + 1) {
                    Some(&next) => d.call(next, vec![f]),
                    None => d.call_value(f, vec![]),
                }
            });
        }
        let refuses = w.thrower("refuses", forbidden);
        let starts = w.function("starts", &[], Ty::INT, |d| {
            let refuses = d.named(refuses);
            d.call(all[0], vec![refuses])
        });
        let made = w.finish();
        let calls = made.calls();
        let start = Instant::now();
        let mut refusals = Refusals::new(&calls);
        let (answer, taken) = steps(|| refusals.of(made.body(starts)));
        assert_eq!(answer, Refusal::Can);
        assert!(start.elapsed() < LIMIT);
        let bound = FOR_EACH_PART * parts(&calls);
        eprintln!("a chain of 100,000 functions: {taken} steps of {bound}");
        assert!(taken <= bound, "{taken} steps of {bound}");
        // Each of the others is asked in no time, since it is known.
        let (_, again) = steps(|| {
            for &def in &all {
                assert_eq!(refusals.of(made.body(def)), Refusal::Never);
            }
        });
        assert!(again <= COUNT, "{again} steps for {COUNT} known answers");
    });
}

/// 10,000 functions, each of which calls and hands on others of its hundred, and
/// 1,000 contexts that call one each. All contexts together are asked in one pass.
#[test]
fn a_thousand_contexts_are_asked_in_one_pass() {
    const COUNT: usize = 10_000;
    let mut w = World::with_room(COUNT + 2_000);
    let forbidden = w.lib("Forbidden");
    let thunk = w.types().function(&[], Ty::INT);
    let apply = w.function("apply", &[("f", thunk)], Ty::INT, |d| {
        let f = d.param(0);
        d.call_value(f, vec![])
    });
    let all = functions(&mut w, COUNT);
    let mut random = Random(1);
    for (n, &def) in all.iter().enumerate() {
        // Those before it in its hundred, or a few refusals would reach everybody.
        let first = n - n % 100;
        let before = [(); 3].map(|()| all[first + random.below((n - first).max(1))]);
        let (throws, is_doubt) = (random.once_in(100), random.once_in(50));
        w.function_at(def, &[], Ty::INT, |d| {
            let called = d.call(before[0], vec![]);
            let called = match n % 3 {
                0 => {
                    let one = d.int();
                    d.catch(called, one)
                }
                _ => called,
            };
            let named = d.named(before[1]);
            let handed = d.call(apply, vec![named]);
            let third = d.call(before[2], vec![]);
            let block = d.thunk(third);
            let mut stmts = vec![d.stmt(called), d.stmt(handed)];
            let last = if is_doubt {
                let some = d.some_of(block);
                d.call_value(some, vec![])
            } else {
                stmts.push(d.stmt(block));
                match throws {
                    true => d.throws(forbidden),
                    false => d.int(),
                }
            };
            d.then(stmts, last)
        });
    }
    let contexts: Vec<DefId> = (0..1_000)
        .map(|n| w.context("desk", Ty::INT, |d| d.call(all[n * 10], vec![])))
        .collect();
    let made = w.finish();
    let calls = made.calls();
    let bound = FOR_EACH_PART * parts(&calls);
    let start = Instant::now();
    let (answers, taken) = steps(|| {
        let mut refusals = Refusals::new(&calls);
        let all = contexts.iter().map(|&def| refusals.of(made.body(def)));
        all.collect::<Vec<Refusal>>()
    });
    let time = start.elapsed();
    let mut counts = [0; 3];
    for answer in answers {
        counts[match answer {
            Refusal::Never => 0,
            Refusal::Unclear { .. } => 1,
            Refusal::Can => 2,
        }] += 1;
    }
    eprintln!("1,000 contexts: {taken} steps of {bound}, {time:.2?}, {counts:?}");
    assert!(counts.iter().all(|&count| count > 50), "{counts:?}");
    assert!(taken <= bound, "{taken} steps of {bound}");
    assert!(time < LIMIT);
}

/// A question costs what can be reached from the body, and not more because there
/// are 1,000 other functions, which call it. The names of the errors are looked for
/// once, when nothing is asked yet.
#[test]
fn a_question_costs_what_can_be_reached() {
    let of = |others: usize| {
        let mut w = World::with_room(1_100);
        let forbidden = w.lib("Forbidden");
        let all = functions(&mut w, 3);
        for (n, &def) in all.iter().enumerate() {
            let next = all.get(n + 1).copied();
            w.function_at(def, &[], Ty::INT, |d| throws_and_calls(d, forbidden, next));
        }
        for _ in 0..others {
            w.function("other", &[], Ty::INT, |d| d.call(all[0], vec![]));
        }
        let made = w.finish();
        let calls = made.calls();
        let mut refusals = Refusals::new(&calls);
        let body = made.body(all[0]);
        let (found, first) = steps(|| refusals.of(body));
        assert_eq!(found, Refusal::Can);
        assert!(first >= 10, "{first} steps");
        let (_, again) = steps(|| refusals.of(body));
        assert_eq!(again, 0, "it is known");
        first
    };
    assert_eq!(of(0), of(1_000));
}

/// A body is read once, however many of its lambdas run: four times as many take
/// four times the steps.
#[test]
fn a_body_is_read_once_for_all_its_lambdas() {
    let of = |lambdas: usize| {
        let mut w = World::new();
        let forbidden = w.lib("Forbidden");
        let runs = w.runner("app", "retry");
        let many = w.function("many", &[], Ty::INT, |d| {
            let mut stmts = Vec::new();
            for _ in 0..lambdas {
                let one = d.int();
                let block = d.thunk(one);
                let run = d.run(runs, block);
                stmts.push(d.stmt(run));
            }
            let last = d.throws(forbidden);
            d.then(stmts, last)
        });
        let made = w.finish();
        let calls = made.calls();
        let mut refusals = Refusals::new(&calls);
        let (answer, taken) = steps(|| refusals.of(made.body(many)));
        assert_eq!(answer, Refusal::Can);
        taken
    };
    let (few, many) = (of(50), of(200));
    assert!(many <= 4 * few, "{few} steps, and then {many}");
}

/// Asks about one body of a program, and takes no more than this many steps for each
/// of its parts.
#[track_caller]
fn asked(name: &str, for_each: usize, w: World, def: DefId) -> Refusal {
    let made = w.finish();
    let calls = made.calls();
    let bound = for_each * parts(&calls);
    let start = Instant::now();
    let mut refusals = Refusals::new(&calls);
    let (answer, taken) = steps(|| refusals.of(made.body(def)));
    let time = start.elapsed();
    eprintln!("{name}: {taken} steps of {bound}, {time:.2?}");
    assert!(taken <= bound, "{name}: {taken} steps of {bound}");
    assert!(time < LIMIT);
    answer
}

/// `let g1 = () => f1(); let g2 = () => { g1(); f2() }; …`, and the last one is
/// called. Each lambda lets out what all those before it call, so what is known of
/// each lambda and each parameter together would grow with the square.
#[test]
fn lets_that_run_each_other_use_all_parameters() {
    const COUNT: usize = 500;
    let mut w = World::with_room(300);
    let forbidden = w.lib("Forbidden");
    let thunk = w.types().function(&[], Ty::INT);
    let own = vec![("f", thunk); COUNT];
    let chain = w.function("chain", &own, Ty::INT, |d| {
        let mut stmts = Vec::new();
        let mut last = None;
        for n in 0..COUNT {
            let f = d.param(n);
            let mut body = d.call_value(f, vec![]);
            if let Some(before) = last {
                let before = d.local(before);
                let before = d.call_value(before, vec![]);
                let before = d.stmt(before);
                body = d.then(vec![before], body);
            }
            let block = d.thunk(body);
            let (stmt, local) = d.let_("g", block);
            stmts.push(stmt);
            last = Some(local);
        }
        let last = d.local(last.expect("there is one"));
        let last = d.call_value(last, vec![]);
        d.then(stmts, last)
    });
    let quiet = w.function("quiet", &[], Ty::INT, |d| d.int());
    let refuses = w.thrower("refuses", forbidden);
    // Only the first of them gets one that refuses.
    let starts = w.function("starts", &[], Ty::INT, |d| {
        let mut given = vec![d.named(refuses)];
        given.extend((1..COUNT).map(|_| d.named(quiet)));
        d.call(chain, given)
    });
    let answer = asked("lets that run each other", FOR_EACH_PART, w, starts);
    assert_eq!(answer, Refusal::Can);
}

/// The same lambdas out of a list, and each parameter has a type of its own. Of one
/// of these types there is a function that refuses.
#[test]
fn values_with_a_type_for_each_parameter() {
    const COUNT: usize = 300;
    let mut w = World::with_room(3 * COUNT + 300);
    let forbidden = w.lib("Forbidden");
    let other = w.error("Other");
    // Records with the same fields would be one type.
    let results: Vec<Ty> = (0..COUNT)
        .map(|n| {
            let field = w.field(&format!("f{n}"), Ty::INT);
            w.record(&format!("R{n}"), &[field])
        })
        .collect();
    let types = results
        .iter()
        .map(|&result| w.types().function(&[], result));
    let own: Vec<(&str, Ty)> = types
        .collect::<Vec<Ty>>()
        .into_iter()
        .map(|ty| ("f", ty))
        .collect();
    let given: Vec<DefId> = (0..COUNT)
        .map(|n| {
            let error = if n == 7 { forbidden } else { other };
            w.function("given", &[], results[n], |d| d.throws(error))
        })
        .collect();
    let lists = w.function("lists", &own, Ty::INT, |d| {
        let (mut stmts, mut items) = (Vec::new(), Vec::new());
        let mut last = None;
        for n in 0..COUNT {
            let mut body = Vec::new();
            if let Some(before) = last {
                let before = d.local(before);
                let before = d.call_value(before, vec![]);
                body.push(d.stmt(before));
            }
            let f = d.param(n);
            let called = d.call_value(f, vec![]);
            let (called, one) = (d.stmt(called), d.int());
            body.push(called);
            let body = d.then(body, one);
            let block = d.thunk(body);
            let (stmt, local) = d.let_("g", block);
            stmts.push(stmt);
            items.push(d.local(local));
            last = Some(local);
        }
        let all = d.list(items);
        stmts.push(d.stmt(all));
        let last = d.local(last.expect("there is one"));
        let some = d.some_of(last);
        let called = d.call_value(some, vec![]);
        d.then(stmts, called)
    });
    let starts = w.function("starts", &[], Ty::INT, |d| {
        let given = given.iter().map(|&def| d.named(def)).collect();
        d.call(lists, given)
    });
    let answer = asked("values with a type for each", FOR_EACH_PART, w, starts);
    assert!(matches!(answer, Refusal::Unclear { .. }), "{answer:?}");
}

/// `type T1 { f1: str, below: T0 }`, `type T2 { f2: str, below: T1 }` and so on, each
/// with a stream of its own and with one of lists of it, which somebody reads. The types
/// are in each other, so whoever looked at each as a whole would need steps that grow
/// with the square. The lowest is wide, and stands in few of them as far as one looks.
#[test]
fn streams_of_types_that_are_in_each_other() {
    for count in [50, 200] {
        let mut w = World::with_room(6 * count + 300);
        let forbidden = w.lib("Forbidden");
        let other = w.error("Other");
        let fields: Vec<_> = (0..count)
            .map(|n| w.field(&format!("w{n}"), Ty::INT))
            .collect();
        let mut below = w.record("T0", &fields);
        let mut reads = Vec::new();
        for n in 1..=count {
            let fields = [w.field(&format!("f{n}"), Ty::STR), w.field("below", below)];
            below = w.record(&format!("T{n}"), &fields);
            let list = w.types().list(below);
            for (place, item) in [below, list].into_iter().enumerate() {
                let error = if (n, place) == (3, 1) {
                    forbidden
                } else {
                    other
                };
                let all = w.types().stream(item);
                let sink = w.lib_ty("Sink", &[item]);
                let gives = w.function("gives", &[], all, |d| {
                    let block = d.lambda(&[("out", sink)], |d, _| d.throws(error));
                    d.stream_with(item, block)
                });
                reads.push(w.function("reads", &[], Ty::VOID, |d| {
                    let all = d.call(gives, vec![]);
                    d.read(all)
                }));
            }
        }
        let made = w.finish();
        let calls = made.calls();
        let start = Instant::now();
        let mut refusals = Refusals::new(&calls);
        let bodies: Vec<_> = reads.iter().map(|&def| made.body(def)).collect();
        let (answers, taken) = steps(|| {
            let answers = bodies.iter().map(|&body| refusals.of(body));
            answers.collect::<Vec<_>>()
        });
        let time = start.elapsed();
        eprintln!("streams of {count} types in each other: {taken} steps, {time:.2?}");
        assert!(time < LIMIT);
        // Of the type that is third from below, the lists refuse.
        for (n, answer) in answers.iter().enumerate() {
            let is_clear = *answer == Refusal::Never;
            assert_eq!(is_clear, n != 5, "{n}: {answer:?}");
        }
        assert!(taken <= 150 * count, "{taken} steps for {count} types");
    }
}

/// The default of each parameter calls the one before it, and a call leaves all but
/// the first of them out. Two things are asked of a default: what it does with the
/// parameters before it when it runs, and what its value does with them later.
#[test]
fn defaults_that_use_each_other() {
    const COUNT: usize = 500;
    let mut w = World::with_room(300);
    let forbidden = w.lib("Forbidden");
    let thunk = w.types().function(&[], Ty::INT);
    let own = vec![("f", thunk); COUNT];
    let last = w.define("last");
    let places = 1..u32::try_from(COUNT).expect("a small number");
    let sites: Vec<_> = places
        .clone()
        .map(|n| w.p.site(last, SiteKind::ParamDefault(n), w.span))
        .collect();
    w.header(last, &own, &sites, Ty::INT);
    w.body(
        BodyOwner::Def(last),
        BodyKind::Function,
        &[],
        Ty::INT,
        |d| {
            d.take(&own);
            let f = d.param(COUNT - 1);
            d.call_value(f, vec![])
        },
    );
    for (n, &site) in places.zip(&sites) {
        w.default_after(site, thunk, &[(n - 1, thunk)], |d| {
            let before = d.param(0);
            let called = d.call_value(before, vec![]);
            d.thunk(called)
        });
    }
    let refuses = w.thrower("refuses", forbidden);
    let starts = w.function("starts", &[], Ty::INT, |d| {
        let refuses = d.named(refuses);
        d.call(last, vec![refuses])
    });
    let answer = asked("defaults that use each other", 2 * FOR_EACH_PART, w, starts);
    assert_eq!(answer, Refusal::Can);
}

/// Lambdas in each other, each of which calls every parameter of the function around
/// all of them. A call goes out through each lambda around it, so this takes the calls
/// times the depth, for which the parser has a limit, and no more for more parameters.
#[test]
fn lambdas_in_each_other_use_all_parameters() {
    const DEPTH: usize = 200;
    let of = |params: usize| {
        let mut w = World::new();
        let forbidden = w.lib("Forbidden");
        let thunk = w.types().function(&[], Ty::INT);
        let own = vec![("f", thunk); params];
        let runs = w.runner("app", "retry");
        let deep = w.function("deep", &own, Ty::INT, |d| {
            let mut last = d.int();
            for _ in 0..DEPTH {
                let mut stmts = Vec::new();
                for n in 0..params {
                    let f = d.param(n);
                    let called = d.call_value(f, vec![]);
                    stmts.push(d.stmt(called));
                }
                let block = d.then(stmts, last);
                let block = d.thunk(block);
                last = d.run(runs, block);
            }
            last
        });
        let refuses = w.thrower("refuses", forbidden);
        let starts = w.function("starts", &[], Ty::INT, |d| {
            let given = (0..params).map(|_| d.named(refuses)).collect();
            d.call(deep, given)
        });
        let made = w.finish();
        let calls = made.calls();
        let mut refusals = Refusals::new(&calls);
        let (answer, taken) = steps(|| refusals.of(made.body(starts)));
        assert_eq!(answer, Refusal::Can);
        let bound = FOR_EACH_PART * parts(&calls) + 2 * DEPTH * DEPTH * params;
        eprintln!("{params} parameters, {DEPTH} deep: {taken} steps of {bound}");
        assert!(taken <= bound, "{taken} steps of {bound}");
        taken
    };
    let (few, many) = (of(3), of(12));
    assert!(many <= 5 * few, "{few} and {many} steps");
}

/// The same, but only the innermost lambda calls the parameters, each many times. What
/// is known of the lambdas comes from inside outwards, and no call begins again when
/// there is more of it.
#[test]
fn the_innermost_of_many_lambdas_calls_a_parameter() {
    const DEPTH: usize = 200;
    const CALLS: usize = 300;
    let mut w = World::new();
    let forbidden = w.lib("Forbidden");
    let thunk = w.types().function(&[], Ty::INT);
    let runs = w.runner("app", "retry");
    let deep = w.function("deep", &[("f", thunk)], Ty::INT, |d| {
        let mut stmts = Vec::new();
        for _ in 0..CALLS {
            let f = d.param(0);
            let called = d.call_value(f, vec![]);
            // Each lets something else through, or they would be the same.
            let called = d.thunk(called);
            let called = d.run(runs, called);
            stmts.push(d.stmt(called));
        }
        let one = d.int();
        let mut last = d.then(stmts, one);
        for _ in 0..DEPTH {
            let block = d.thunk(last);
            last = d.run(runs, block);
        }
        last
    });
    let refuses = w.thrower("refuses", forbidden);
    let starts = w.function("starts", &[], Ty::INT, |d| {
        let refuses = d.named(refuses);
        d.call(deep, vec![refuses])
    });
    let made = w.finish();
    let calls = made.calls();
    let mut refusals = Refusals::new(&calls);
    let (answer, taken) = steps(|| refusals.of(made.body(starts)));
    assert_eq!(answer, Refusal::Can);
    let bound = FOR_EACH_PART * parts(&calls) + 4 * DEPTH * CALLS;
    eprintln!("{CALLS} calls, {DEPTH} deep: {taken} steps of {bound}");
    assert!(taken <= bound, "{taken} steps of {bound}");
}

/// `f() + 1 + 1 …`, 100,000 times.
#[test]
fn a_long_chain_of_operators() {
    let draw = || {
        let mut w = World::new();
        let a = w.error("A");
        let risky = w.thrower("risky", a);
        let sums = w.function("sums", &[], Ty::INT, |d| {
            let mut left = d.call(risky, vec![]);
            for _ in 0..100_000 {
                let (op, right) = (BinaryOp::Add, d.int());
                left = d.expr(Ty::INT, ExprKind::Binary { op, left, right });
            }
            left
        });
        (w, vec![sums])
    };
    hostile("100,000 operators", draw, |made, _, defs| {
        made.have(&[(defs[0], "A")]);
    });
}

/// 1,000 `catch`es around each other, each of which takes another error. One of
/// them has a guard, and takes none.
#[test]
fn many_catches_in_each_other() {
    let draw = || {
        let mut w = World::with_room(1_100);
        let errors: Vec<DefId> = (0..1_000).map(|n| w.error(&format!("E{n}"))).collect();
        let nested = w.function("nested", &[], Ty::INT, |d| {
            let mut stmts = Vec::new();
            for &error in &errors {
                let (yes, error) = (d.yes(), d.made(error, vec![]));
                stmts.push(d.require(yes, crate::hir::Otherwise::Error(error)));
            }
            let one = d.int();
            let mut operand = d.then(stmts, one);
            for (n, &error) in errors.iter().enumerate() {
                let guard = (n == 100).then(|| d.yes());
                let one = d.int();
                operand = d.arms(operand, vec![(P::Is(error), guard, one)]);
            }
            operand
        });
        (w, vec![nested])
    };
    hostile("1,000 nested catches", draw, |made, _, defs| {
        made.have(&[(defs[0], "E100")]);
    });
}

/// 1,000 functions that throw the same error, called in 1,000 `catch`es around each
/// other that do not take it. Whether it gets out of one is decided once, and not
/// for each function that throws it.
#[test]
fn many_functions_in_many_catches() {
    const COUNT: usize = 1_000;
    let draw = || {
        let mut w = World::with_room(COUNT + 100);
        let [a, other] = w.errors(["A", "Other"]);
        let risky: Vec<DefId> = (0..COUNT).map(|_| w.thrower("risky", a)).collect();
        let nested = w.function("nested", &[], Ty::INT, |d| {
            let stmts = risky.iter().map(|&def| {
                let called = d.call(def, vec![]);
                d.stmt(called)
            });
            let (stmts, one) = (stmts.collect(), d.int());
            let mut operand = d.then(stmts, one);
            for _ in 0..COUNT {
                operand = d.takes(operand, other);
            }
            operand
        });
        (w, vec![nested])
    };
    hostile("1,000 functions in 1,000 catches", draw, |made, _, defs| {
        made.have(&[(defs[0], "A")]);
    });
}

/// 10,000 arms for as many errors as a program may have, of which one has no arm
/// without a guard.
#[test]
fn a_catch_with_many_arms() {
    let draw = || {
        const ERRORS: usize = MAX_ERROR_TYPES;
        let mut w = World::with_room(ERRORS + 100);
        let errors: Vec<DefId> = (0..ERRORS).map(|n| w.error(&format!("E{n}"))).collect();
        let risky = w.function("risky", &[], Ty::INT, |d| {
            let mut stmts = Vec::new();
            for &error in &errors {
                let (yes, error) = (d.yes(), d.made(error, vec![]));
                stmts.push(d.require(yes, crate::hir::Otherwise::Error(error)));
            }
            // One of the library does not count among them.
            let (yes, text) = (d.yes(), d.text());
            stmts.push(d.require(yes, crate::hir::Otherwise::Message(text)));
            let one = d.int();
            d.then(stmts, one)
        });
        let takes = w.function("takes", &[], Ty::INT, |d| {
            let operand = d.call(risky, vec![]);
            let arms = (0..10_000).map(|n| {
                let guard = (n % ERRORS == 7).then(|| d.yes());
                (P::Is(errors[n % ERRORS]), guard, d.int())
            });
            let arms = arms.collect();
            d.arms(operand, arms)
        });
        (w, vec![takes])
    };
    hostile("10,000 arms", draw, |made, inferred, defs| {
        made.have(&[(defs[0], "Invalid E7")]);
        assert_eq!(sizes(inferred), [MAX_ERROR_TYPES + 1, 2]);
    });
}

/// One function calls another 100,000 times.
#[test]
fn many_calls_of_one_function() {
    let draw = || {
        let mut w = World::new();
        let a = w.error("A");
        let risky = w.thrower("risky", a);
        let calls = w.function("calls", &[], Ty::INT, |d| {
            let stmts = (0..100_000).map(|_| {
                let called = d.call(risky, vec![]);
                d.stmt(called)
            });
            let (stmts, one) = (stmts.collect(), d.int());
            d.then(stmts, one)
        });
        (w, vec![calls])
    };
    hostile("100,000 calls", draw, |made, _, defs| {
        made.have(&[(defs[0], "A")]);
    });
}

/// The same with 1,000 errors, called and named 1,000 times each, by itself and in
/// a `catch`. The function counts as one use at each of the two places, however
/// often it stands there, or each error would be handed on for each call.
#[test]
fn many_calls_that_throw_many_errors() {
    const COUNT: usize = 1_000;
    let draw = || {
        let mut w = World::with_room(COUNT + 100);
        let errors: Vec<DefId> = (0..COUNT).map(|n| w.error(&format!("E{n}"))).collect();
        let risky = w.function("risky", &[], Ty::INT, |d| {
            let stmts = errors.iter().map(|&error| {
                let (yes, error) = (d.yes(), d.made(error, vec![]));
                d.require(yes, crate::hir::Otherwise::Error(error))
            });
            let (stmts, one) = (stmts.collect(), d.int());
            d.then(stmts, one)
        });
        let block = |d: &mut Draw<'_>| {
            let mut stmts = Vec::new();
            for _ in 0..COUNT {
                let (called, named) = (d.call(risky, vec![]), d.named(risky));
                stmts.extend([d.stmt(called), d.stmt(named)]);
            }
            let one = d.int();
            d.then(stmts, one)
        };
        let calls = w.function("calls", &[], Ty::INT, block);
        let caught = w.function("caught", &[], Ty::INT, |d| {
            let block = block(d);
            d.takes(block, errors[0])
        });
        (w, vec![calls, caught])
    };
    hostile("1,000 calls and errors", draw, |_, inferred, _| {
        assert_eq!(sizes(inferred), [COUNT, COUNT, COUNT - 1]);
    });
}

/// 1,000 functions that are used as values of one type, and 1,000 calls through
/// that type, each in the condition of a `require`. What a value may be is looked
/// at once, and not for each call.
#[test]
fn many_calls_of_many_function_values() {
    const COUNT: usize = 1_000;
    let draw = || {
        let mut w = World::with_room(2 * COUNT + 100);
        let a = w.error("A");
        let mut last = w.function("risky", &[], Ty::BOOL, |d| d.throws(a));
        let mut all = Vec::new();
        for _ in 0..COUNT {
            all.push(w.function("asks", &[], Ty::INT, |d| {
                let named = d.named(last);
                let some = d.some_of(named);
                let condition = d.call_value(some, vec![]);
                let require = d.require(condition, crate::hir::Otherwise::Bare);
                let one = d.int();
                d.then(vec![require], one)
            }));
            last = w.function("calm", &[], Ty::BOOL, |d| d.yes());
        }
        (w, all)
    };
    hostile("1,000 function values", draw, |made, _, defs| {
        made.have(&[(defs[COUNT - 1], "Forbidden A")]);
    });
}

/// 1,000 records, of which each holds the one before it and has a default, and as
/// many functions with a `require` that reads one of them from outside. What that
/// may do is found out once for all.
#[test]
fn many_decoders_in_conditions() {
    const COUNT: usize = 1_000;
    let draw = || {
        let mut w = World::with_room(3 * COUNT + 100);
        let a = w.error("A");
        let decode = w.entry("json", "decode", &[], &["T"], |_, own| {
            (vec![ParamForm::Type(0)], own[0])
        });
        let (mut last, _) = w.record_with_default("First", |d| d.throws(a));
        let mut all = Vec::new();
        for n in 0..COUNT {
            all.push(w.function("reads", &[], Ty::INT, |d| {
                let (ty, span) = (last, d.w.span);
                let given = ArgValue::Type(TypeRef { ty, span });
                let read = d.library(decode, &[ty], vec![given], ty);
                let (read, yes) = (d.stmt(read), d.yes());
                let condition = d.then(vec![read], yes);
                let require = d.require(condition, crate::hir::Otherwise::Bare);
                let one = d.int();
                d.then(vec![require], one)
            }));
            let (calm, _) = w.record_with_default(&format!("Calm{n}"), |d| d.int());
            let fields = [("before", last), ("calm", calm)];
            let fields = fields.map(|(name, ty)| w.field(name, ty));
            last = w.record(&format!("Next{n}"), &fields);
        }
        (w, all)
    };
    hostile("1,000 decoders", draw, |made, _, defs| {
        made.have(&[(defs[COUNT - 1], "Forbidden A")]);
    });
}

/// 10,000 lambdas in each other, each of which the library runs.
#[test]
fn many_lambdas_in_each_other() {
    let draw = || {
        let mut w = World::new();
        let a = w.error("A");
        let retry = w.runner("app", "retry");
        let nested = w.function("nested", &[], Ty::INT, |d| {
            let mut inner = d.throws(a);
            for _ in 0..10_000 {
                let block = d.thunk(inner);
                inner = d.run(retry, block);
            }
            inner
        });
        (w, vec![nested])
    };
    hostile(
        "10,000 lambdas in each other",
        draw,
        |made, inferred, defs| {
            assert_eq!(inferred.lambdas.len(), 10_000);
            let expected = vec!["A"; 10_001].join(" | ");
            made.have(&[(defs[0], &expected)]);
        },
    );
}

/// A table with 20,000 columns, and as many functions that each write another one.
/// To look at all of the columns for each of them would take minutes.
#[test]
fn many_writes_to_a_wide_table() {
    const COUNT: usize = 20_000;
    let draw = || {
        let mut w = World::with_room(COUNT + 100);
        let names: Vec<&'static str> = (0..COUNT)
            .map(|n| &*Box::leak(format!("c{n}").into_boxed_str()))
            .collect();
        let columns: Vec<_> = names.iter().map(|name| col(name, Ty::INT)).collect();
        let table = w.table("Wide", &columns, Has::default());
        let all = names.iter().map(|name| {
            w.function("writes", &[], Ty::INT, |d| {
                let one = d.int();
                let new = d.record(&[(name, one)]);
                d.of_table(&table, "insert", vec![new], Ty::INT)
            })
        });
        let all = all.collect();
        (w, all)
    };
    hostile("a wide table", draw, |_, inferred, _| {
        assert_eq!(sizes(inferred), vec![0; COUNT]);
    });
}
