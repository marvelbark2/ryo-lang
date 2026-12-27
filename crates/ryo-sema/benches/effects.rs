//! The effects of a program of 50,000 lines (task T-SE-07): how long it takes to
//! find what each node does, in which order to go through the functions, and
//! what all of them do. Then what is asked of each body: which of its calls do
//! nothing, and what evaluating it does.
//!
//! The program is made up, the same in every run: 5,000 functions of which some
//! hundreds call each other in rings, 500 routes, 200 tables, half of them with
//! policies, contexts, lambdas and functions as values. It is a tree and no
//! source; its lines are the heads, the statements and the closing braces that
//! it would be written with.
//!
//! Run with `cargo bench -p ryo-sema --bench effects`. That fails if the three
//! together take longer than [`MOST`], or the questions do. Without `--bench`, as
//! in `cargo test --benches`, there is one pass over a small program and no
//! limit.

#![forbid(unsafe_code)]

#[path = "../src/effects/tests/tree.rs"]
mod tree;

use ryo_sema as sema;

use ryo_sema::calls::{Calls, Gaps, Order, Unit};
use ryo_sema::effects::{IdleCalls, Within, infer};
use ryo_sema::hir::{BodyId, BodyOwner, ErrorSet, Node, Program};
use ryo_sig::Effect;
use std::hint::black_box;
use std::time::{Duration, Instant};
use tree::{Cond, Function, Lambda, Source, Stmt, Table, To, Value, Which, made};

/// For the three steps together, and for the questions about all bodies.
const MOST: Duration = Duration::from_millis(300);
/// How often each is measured. The best counts, since whatever else the machine
/// does only adds.
const PASSES: usize = 15;

/// How large a program is.
#[derive(Clone, Copy)]
struct Size {
    functions: usize,
    routes: usize,
    tables: usize,
    contexts: usize,
    /// How many functions call each other in one ring. There are five.
    ring: usize,
}

const LARGE: Size = Size {
    functions: 5_000,
    routes: 500,
    tables: 200,
    contexts: 40,
    ring: 200,
};

const SMALL: Size = Size {
    functions: 100,
    routes: 10,
    tables: 6,
    contexts: 4,
    ring: 10,
};

/// Makes up the program.
struct Maker {
    size: Size,
    /// The state of a xorshift generator.
    state: u64,
    lambdas: usize,
}

impl Maker {
    fn below(&mut self, bound: usize) -> usize {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        let number = self.state.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 33;
        usize::try_from(number).expect("31 bits") % bound
    }

    fn source(&mut self) -> Source {
        let size = self.size;
        let tables = (0..size.tables).map(|n| Table {
            read: (n % 2 == 0).then(|| {
                let context = self.below(size.contexts);
                vec![Cond::Context(context)]
            }),
            write: (n % 8 == 0).then(|| vec![Cond::Exists((n + 1) % size.tables)]),
        });
        let tables = tables.collect();
        let contexts = (0..size.contexts).map(|n| {
            // A context may read those after it.
            let mut body = vec![Stmt::Read(self.below(size.tables / 2) * 2 + 1)];
            if n + 1 < size.contexts {
                body.push(Stmt::Context(n + 1));
            }
            body
        });
        let contexts = contexts.collect();
        let mut functions: Vec<Function> = (0..size.functions)
            .map(|n| Function {
                kind: self.kind(n),
                body: self.function(n),
            })
            .collect();
        functions.extend((0..size.routes).map(|n| {
            let mut body = self.block(0, 4, false);
            body.push(Stmt::Call(
                self.plain_after(n * size.functions / size.routes),
                None,
            ));
            let kind = match n % 50 {
                0 => Which::Test,
                1 => Which::Let,
                _ => Which::Route {
                    default: vec![Stmt::Do(Effect::Time)],
                    page: None,
                },
            };
            Function { kind, body }
        }));
        Source {
            tables,
            contexts,
            functions,
        }
    }

    /// Each tenth function takes another.
    fn kind(&self, n: usize) -> Which {
        match n % 10 {
            9 => Which::Taker,
            _ => Which::Plain,
        }
    }

    /// A function that takes nothing, after this one if there is any.
    fn plain_after(&mut self, n: usize) -> usize {
        let next = match self.below(20) {
            // Few calls lead far away.
            0 => n + 1 + self.below(self.size.functions),
            _ => n + 1 + self.below(40),
        };
        let next = next.min(self.size.functions - 2);
        if next % 10 == 9 { next - 1 } else { next }
    }

    fn function(&mut self, n: usize) -> Vec<Stmt> {
        let mut body = self.block(n, 4, n % 10 == 9);
        let fifth = self.size.functions / 5;
        let place = n % fifth;
        if place < self.size.ring {
            let start = n - place;
            let next = start + (place + 1) % self.size.ring;
            body.push(match next % 10 {
                9 => Stmt::Call(next, Some(Value::Function(start))),
                _ => Stmt::Call(next, None),
            });
        }
        body
    }

    fn lambda(&mut self, n: usize, takes: bool) -> Lambda {
        let id = self.lambdas;
        self.lambdas += 1;
        let body = self.block(n, 1, takes);
        Lambda { id, body }
    }

    fn value(&mut self, n: usize, takes: bool) -> Value {
        match self.below(8) {
            0 => Value::Function(self.plain_after(n)),
            1 => Value::Local(self.plain_after(n)),
            2 if takes => Value::Param,
            _ => Value::Lambda(self.lambda(n, takes)),
        }
    }

    fn block(&mut self, n: usize, count: usize, takes: bool) -> Vec<Stmt> {
        (0..count).map(|_| self.stmt(n, takes)).collect()
    }

    fn stmt(&mut self, n: usize, takes: bool) -> Stmt {
        let table = self.below(self.size.tables);
        match self.below(40) {
            0..=9 => Stmt::Call(self.plain_after(n), None),
            10..=12 => {
                let taker = self.plain_after(n) / 10 * 10 + 9;
                Stmt::Call(taker, Some(self.value(n, takes)))
            }
            13..=17 => Stmt::Read(table),
            18..=20 => Stmt::Build(table, self.lambda(n, takes)),
            21 | 22 => Stmt::Delete(table),
            23..=25 => Stmt::Context(self.below(self.size.contexts)),
            26 => {
                let plain = self.plain_after(n);
                Stmt::Name(plain / 10 * 10 + self.below(10))
            }
            27 => Stmt::CallValue(self.plain_after(n), None),
            28 => Stmt::Keep(self.lambda(n, takes)),
            29 if takes => Stmt::CallParam,
            30 => Stmt::Sql,
            31 => Stmt::Parallel(vec![self.lambda(n, takes), self.lambda(n, takes)]),
            32..=35 => {
                let all = [
                    To::Library,
                    To::Library,
                    To::Sudo,
                    To::AfterCommit,
                    To::AfterResponse,
                    To::Each,
                    To::Stream,
                    To::Nullable,
                ];
                let to = all[self.below(all.len())];
                Stmt::Give(to, self.value(n, takes))
            }
            36 => Stmt::Wait,
            _ => Stmt::Do(Effect::ALL[self.below(Effect::ALL.len())]),
        }
    }
}

/// The lines of the program if somebody wrote it down.
fn lines(source: &Source) -> usize {
    fn of(stmts: &[Stmt]) -> usize {
        let of_lambda = |lambda: &Lambda| 1 + of(&lambda.body);
        let of_stmt = |stmt: &Stmt| match stmt {
            Stmt::Call(_, Some(Value::Lambda(lambda)))
            | Stmt::CallValue(_, Some(Value::Lambda(lambda)))
            | Stmt::Give(_, Value::Lambda(lambda))
            | Stmt::Keep(lambda)
            | Stmt::Build(_, lambda) => 1 + of_lambda(lambda),
            Stmt::Parallel(branches) => 1 + branches.iter().map(of_lambda).sum::<usize>(),
            _ => 1,
        };
        stmts.iter().map(of_stmt).sum()
    }
    let policies = |table: &Table| {
        let all = [&table.read, &table.write];
        all.into_iter().flatten().count()
    };
    let tables = source.tables.iter().map(|table| 2 + policies(table));
    let contexts = source.contexts.iter().map(|body| 2 + of(body));
    let functions = source.functions.iter().map(|one| 2 + of(&one.body));
    tables.chain(contexts).chain(functions).sum()
}

/// The shortest time of several.
fn best<T>(passes: usize, run: impl Fn() -> T) -> Duration {
    let times = (0..passes).map(|_| {
        let start = Instant::now();
        // What it made is dropped after the clock stops.
        let made = black_box(run());
        let time = start.elapsed();
        drop(made);
        time
    });
    times.min().expect("at least one pass")
}

/// The program with what was found out. No function throws anything, so that
/// nobody passes over a call for that.
fn filled(program: &Program, inferred: sema::effects::Inferred) -> Program {
    let mut program = program.clone();
    inferred.fill(&mut program);
    let bodies: Vec<BodyId> = program.bodies().ids().collect();
    for id in bodies {
        let body = program.body_mut(id);
        body.slots.errors = Some(ErrorSet::new());
        let lambdas: Vec<_> = body.lambdas().ids().collect();
        for lambda in lambdas {
            body.lambda_slots_mut(lambda).errors = Some(ErrorSet::new());
        }
    }
    program
}

fn main() {
    let is_bench = std::env::args().any(|arg| arg == "--bench");
    let (size, passes) = if is_bench {
        (LARGE, PASSES)
    } else {
        (SMALL, 1)
    };
    let mut maker = Maker {
        size,
        state: 0x5e07_2026,
        lambdas: 0,
    };
    let source = maker.source();
    let lines = lines(&source);
    let made = made(&source);
    // All of it is there, and no route has a page.
    assert_eq!(made.tables.len(), size.tables);
    assert_eq!(made.contexts.len(), size.contexts);
    assert_eq!(made.functions.len(), size.functions + size.routes);
    assert_eq!(made.lambdas.len(), maker.lambdas);
    assert!(made.pages.is_empty());
    let policies = made.policies.iter().flatten().flatten().count();
    let nodes = made.program.bodies().iter();
    let nodes: usize = nodes
        .map(|(_, body)| body.exprs().len() + body.stmts().len())
        .sum();
    println!(
        "{lines} lines: {} functions, {} routes, {} tables with {policies} policies, {} contexts, \
         {} lambdas, {nodes} nodes",
        size.functions,
        made.defaults.len(),
        size.tables,
        size.contexts,
        maker.lambdas,
    );

    let calls_time = best(passes, || Calls::new(&made.program, &made.library));
    let calls = made.calls();
    let order_time = best(passes, || Order::of(&calls));
    let order = Order::of(&calls);
    let infer_time = best(passes, || infer(&calls, &order));
    let sum = calls_time + order_time + infer_time;
    println!(
        "best of {passes}: calls {calls_time:.1?}, order {order_time:.1?}, infer {infer_time:.1?}, together {sum:.1?}"
    );

    // What the figures are of is not empty.
    let inferred = infer(&calls, &order);
    let first = made.unit(BodyOwner::Def(made.functions[0]));
    let of_first = inferred
        .bodies
        .iter()
        .find(|(id, _)| Unit::Body(*id) == first);
    let effects = of_first.and_then(|(_, slots)| slots.effects);
    assert!(effects.is_some_and(|effects| !effects.is_empty()));
    let values = made.types.map(|ty| made.program.types.try_identity(ty));
    let values = values.map(|ty| calls.values(ty.expect("it is a type")).len());
    println!("{values:?} functions of the two types are values somewhere");

    let program = filled(&made.program, inferred);
    let calls = Calls::new(&program, &made.library);
    let gaps = Gaps::of(&calls, &order);
    let idle = || {
        let mut idle = IdleCalls::new(&calls, &gaps);
        let bodies = program.bodies().ids();
        bodies.map(|id| idle.check(id).len()).sum::<usize>()
    };
    let within = || {
        let mut within = Within::new(&calls);
        let bodies = program.bodies().iter();
        let effects = bodies.map(|(id, body)| within.effects(id, Node::Expr(body.root)));
        effects.filter(|effects| !effects.is_empty()).count()
    };
    let (idle_time, within_time) = (best(passes, idle), best(passes, within));
    println!(
        "best of {passes}: {} idle calls in {idle_time:.1?}, {} bodies with effects in {within_time:.1?}",
        idle(),
        within()
    );
    assert!(within() > 0);

    assert!(!is_bench || sum <= MOST, "{sum:?} is more than {MOST:?}");
    let asked = idle_time + within_time;
    assert!(
        !is_bench || asked <= MOST,
        "{asked:?} is more than {MOST:?}"
    );
}
