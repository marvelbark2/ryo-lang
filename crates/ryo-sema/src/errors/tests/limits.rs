//! How many error types a program may have (§1.4), and programs that are made to
//! take long or to need much of the stack.

use super::world::{Draw, Made, P, World};
use crate::calls::{Calls, Gaps, Order};
use crate::errors::{
    Inferred, MAX_ERROR_TYPES, can_contain, check, check_bare_requires, infer, written,
};
use crate::hir::{BinaryOp, ErrorSet, ExprId, ExprKind};
use crate::ty::{DefId, Ty};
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
    let name = made.program.def(last).name.expect("it has a name");
    assert_eq!(report.span(), name.span);
    let expected = [vec![other], vec![other], vec![]];
    let expected = expected.map(|errors| ErrorSet::of(errors, true));
    let found = sets(&made, defs);
    assert_eq!(found, expected);
    assert!(found.iter().all(|set| can_contain(set, last)));
    // What is written is not numbered, and has it.
    let found = written(&made.calls(), made.body(defs[0]));
    assert_eq!(found, ErrorSet::of([other, last], false));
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

/// Makes a program and asks everything of it, on a thread with a stack of 1 MiB.
/// All that this module does takes less than ten seconds.
fn hostile(name: &'static str, draw: fn() -> (World, Vec<DefId>), asks: Asks) {
    const LIMIT: Duration = Duration::from_secs(10);
    let run = move || {
        let (w, defs) = draw();
        let made = w.finish();
        let calls = Calls::new(&made.program, &made.library);
        let order = Order::of(&calls);
        let gaps = Gaps::of(&calls, &order);
        let start = Instant::now();
        let inferred = infer(&calls, &order);
        let inferring = start.elapsed();
        assert_eq!(check(&calls), []);
        assert_eq!(check_bare_requires(&calls, &gaps), []);
        let start = Instant::now();
        let found = written(&calls, made.body(defs[0]));
        let writing = start.elapsed();
        eprintln!("{name}: infer {inferring:.2?}, written {writing:.2?}");
        assert!(inferring + writing < LIMIT, "{name} took too long");
        let whole = &inferred.bodies[0].1;
        let first = inferred
            .bodies
            .iter()
            .find(|(id, _)| *id == made.body(defs[0]));
        let first = &first.map_or(whole, |(_, set)| set);
        assert!(found.errors().iter().all(|&error| first.contains(error)));
        asks(&made, &inferred, &defs);
    };
    let thread = std::thread::Builder::new().stack_size(1 << 20);
    let thread = thread.spawn(run).expect("a thread can be started");
    thread.join().expect("the thread ends");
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

/// 200 `catch`es around each other, each of which takes another error. The one in
/// the middle takes none.
#[test]
fn many_catches_in_each_other() {
    let draw = || {
        let mut w = World::with_room(500);
        let errors: Vec<DefId> = (0..200).map(|n| w.error(&format!("E{n}"))).collect();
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
    hostile("200 nested catches", draw, |made, _, defs| {
        made.have(&[(defs[0], "E100")]);
    });
}

/// 10,000 arms for 4,000 errors, of which one has no arm without a guard.
#[test]
fn a_catch_with_many_arms() {
    let draw = || {
        const ERRORS: usize = 4_000;
        let mut w = World::with_room(ERRORS + 100);
        let errors: Vec<DefId> = (0..ERRORS).map(|n| w.error(&format!("E{n}"))).collect();
        let risky = w.function("risky", &[], Ty::INT, |d| {
            let mut stmts = Vec::new();
            for &error in &errors {
                let (yes, error) = (d.yes(), d.made(error, vec![]));
                stmts.push(d.require(yes, crate::hir::Otherwise::Error(error)));
            }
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
    hostile("10,000 arms", draw, |made, _, defs| {
        made.have(&[(defs[0], "E7")]);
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

/// 200 lambdas in each other, each of which the library runs.
#[test]
fn many_lambdas_in_each_other() {
    let draw = || {
        let mut w = World::new();
        let a = w.error("A");
        let retry = w.runner("app", "retry");
        let nested = w.function("nested", &[], Ty::INT, |d| {
            let mut inner = d.throws(a);
            for _ in 0..200 {
                let block = d.thunk(inner);
                inner = d.run(retry, block);
            }
            inner
        });
        (w, vec![nested])
    };
    hostile("200 lambdas in each other", draw, |made, inferred, defs| {
        assert_eq!(inferred.lambdas.len(), 200);
        let expected = vec!["A"; 201].join(" | ");
        made.have(&[(defs[0], &expected)]);
    });
}
