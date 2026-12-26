//! Small programs by chance, against a [`model`] that shares nothing with the
//! code: the program and the expectation are both made from one tree.
//!
//! The seeds are fixed. A test that fails makes its program smaller for as long
//! as it still fails, and prints the seed and what is left.

mod make;
mod model;

use crate::errors::written;
use make::{Built, build};
use model::{By, E, Error, Function, H, Pat, S, Source, Which};
use std::fmt::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// Numbers by chance: SplitMix64.
pub(super) struct Random(pub(super) u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// One of `0..count`.
    pub(super) fn below(&mut self, count: usize) -> usize {
        let count = u64::try_from(count).expect("it is small");
        usize::try_from(self.next() % count).expect("it is small")
    }

    /// Whether something happens that does so once in so many times.
    pub(super) fn once_in(&mut self, count: usize) -> bool {
        self.below(count) == 0
    }

    fn shuffled(&mut self, count: usize) -> Vec<usize> {
        let mut all: Vec<usize> = (0..count).collect();
        for last in (1..count).rev() {
            all.swap(last, self.below(last + 1));
        }
        all
    }
}

// ── Trees by chance ────────────────────────────────────────────────────────

/// Draws the bodies of a program of which the headers are known.
struct Draws<'r> {
    random: &'r mut Random,
    errors: usize,
    /// Which functions yield a stream.
    functions: Vec<bool>,
    contexts: usize,
    /// Which tables have a policy for who inserts.
    tables: Vec<bool>,
    /// Whether the body may `return`, and then what.
    returns: Option<bool>,
    /// How many expressions the body may still get that have others in them.
    left: usize,
}

/// How many nodes the tree of a body may have.
const NODES: usize = 40;

/// A program of at most twelve functions, with contexts and policies.
fn source(random: &mut Random) -> Source {
    let errors = 1 + random.below(4);
    let most = if random.once_in(4) { 12 } else { 4 };
    let functions = 1 + random.below(most);
    let functions: Vec<bool> = (0..functions).map(|_| random.once_in(3)).collect();
    let contexts = random.below(3);
    let tables: Vec<bool> = (0..random.below(3)).map(|_| random.once_in(2)).collect();
    let mut draws = Draws {
        random,
        errors,
        functions: functions.clone(),
        contexts,
        tables: tables.clone(),
        returns: None,
        left: 0,
    };
    let mut bodies = Vec::new();
    for is_stream in functions {
        let body = draws.body(is_stream, Some(is_stream));
        bodies.push(Function { is_stream, body });
    }
    let contexts = (0..contexts).map(|_| draws.body(false, Some(false)));
    let contexts = contexts.collect();
    let tables = tables.iter().map(|&creates| {
        let read = draws.body(false, None);
        (read, creates.then(|| draws.body(false, None)))
    });
    let tables = tables.collect();
    let source = Source {
        errors,
        functions: bodies,
        contexts,
        tables,
        test: draws.body(false, None),
    };
    source.tidy()
}

impl Draws<'_> {
    fn body(&mut self, is_stream: bool, returns: Option<bool>) -> E {
        self.returns = returns;
        loop {
            self.left = 1 + self.random.below(12);
            let mut body = self.expr(is_stream);
            if nodes(&mut body) <= NODES {
                return body;
            }
        }
    }

    fn boxed(&mut self, is_stream: bool) -> Box<E> {
        Box::new(self.expr(is_stream))
    }

    /// One of the functions that yield this.
    fn function(&mut self, is_stream: bool) -> Option<usize> {
        let all = 0..self.functions.len();
        let all: Vec<usize> = all.filter(|&f| self.functions[f] == is_stream).collect();
        (!all.is_empty()).then(|| all[self.random.below(all.len())])
    }

    fn any_function(&mut self) -> usize {
        self.random.below(self.functions.len())
    }

    fn by(&mut self) -> By {
        [By::Library, By::Sudo, By::Program][self.random.below(3)]
    }

    fn error(&mut self) -> Error {
        match self.random.below(8) {
            0 => Error::Forbidden,
            1 => Error::Invalid,
            2 => Error::Overflow,
            3 => Error::Upstream,
            _ => self.own(),
        }
    }

    fn own(&mut self) -> Error {
        Error::Own(self.random.below(self.errors))
    }

    fn leaf(&mut self, is_stream: bool) -> E {
        if is_stream {
            let called = self.function(true).map(E::Call);
            return match self.random.below(4) {
                0 => E::Watch,
                1 => E::Calm,
                _ => called.unwrap_or(E::Calm),
            };
        }
        let table = (!self.tables.is_empty()).then(|| self.random.below(self.tables.len()));
        let context = (self.contexts > 0).then(|| self.random.below(self.contexts));
        let function = self.function(false);
        let leaf = match self.random.below(10) {
            0 => context.map(E::Context),
            1 => table.map(E::Count),
            2 => table.map(E::Insert),
            3 => table.map(E::RowsNow),
            4 => table.map(E::RowsLater),
            5 => Some(E::Open),
            6 => function.map(E::CallValue),
            7 => None,
            _ => function.map(E::Call),
        };
        leaf.unwrap_or(E::One)
    }

    fn expr(&mut self, is_stream: bool) -> E {
        if self.left < 2 {
            return self.leaf(is_stream);
        }
        self.left -= 1;
        match self.random.below(12) {
            0..=3 => {
                let count = 1 + self.random.below(3);
                let stmts = (0..count).map(|_| self.stmt()).collect();
                E::Block(stmts, self.boxed(is_stream))
            }
            4..=6 => {
                let operand = self.boxed(is_stream);
                E::Catch(operand, self.handler(is_stream))
            }
            7 | 8 => E::Run(self.by(), self.boxed(is_stream)),
            9 => match self.function(is_stream) {
                Some(f) => E::RunName(self.by(), f),
                None => self.leaf(is_stream),
            },
            10 if is_stream => {
                let is_stream = self.random.once_in(4);
                // What the producer yields is a number.
                match is_stream {
                    true => E::Make(Box::new(E::Collect(self.boxed(true)))),
                    false => E::Make(self.boxed(false)),
                }
            }
            10 => E::Collect(self.boxed(true)),
            _ => self.leaf(is_stream),
        }
    }

    fn handler(&mut self, is_stream: bool) -> H {
        if self.random.once_in(4) {
            return H::All(self.boxed(is_stream));
        }
        let arms = 1 + self.random.below(3);
        let arms = (0..arms).map(|_| {
            let pat = match self.random.below(14) {
                0 => Pat::Wildcard,
                1 => Pat::Name,
                2 | 3 => Pat::Bound(self.own(), self.random.once_in(2)),
                4 => Pat::Literal(self.own()),
                5 => Pat::Either(self.error(), self.error()),
                6 => Pat::Fault,
                7 => Pat::Refused,
                _ => Pat::Is(self.error()),
            };
            let guard = self.random.once_in(5);
            let guard = guard.then(|| self.function(false)).flatten();
            (pat, guard, self.expr(is_stream))
        });
        H::Arms(arms.collect())
    }

    /// A statement that declares nothing.
    fn plain(&mut self) -> S {
        let is_stream = self.random.once_in(3);
        match self.random.below(14) {
            0 | 1 => match self.random.once_in(6) {
                true => S::Throw(Error::Any),
                false => S::Throw(self.error()),
            },
            2 => match self.random.once_in(6) {
                true => S::Require(Error::Any),
                false => S::Require(self.error()),
            },
            3 | 4 => S::Defer(self.expr(is_stream)),
            5 => S::Name(self.any_function()),
            6 => S::Keep(self.expr(false)),
            7 => S::After(self.expr(false)),
            8 => match self.function(false) {
                Some(f) => S::AfterName(f),
                None => S::Do(self.expr(is_stream)),
            },
            9 => {
                let count = 1 + self.random.below(2);
                S::Parallel((0..count).map(|_| self.expr(false)).collect())
            }
            10 => match self.returns {
                Some(returns) => S::Return(self.expr(returns)),
                None => S::Do(self.expr(is_stream)),
            },
            _ => S::Do(self.expr(is_stream)),
        }
    }

    /// `let unused = { …; 1 } catch …`, where a stream may leave the operand and
    /// little else is in the way.
    fn leaving(&mut self) -> S {
        self.left = self.left.saturating_sub(2);
        let way = match self.random.below(6) {
            0 | 1 => S::Set(self.random.below(4), self.expr(true)),
            2 => S::Give(self.random.below(4), self.expr(true)),
            3 => S::Defer(E::Collect(self.boxed(true))),
            4 if self.returns == Some(true) => S::Return(self.expr(true)),
            _ => S::Do(self.expr(true)),
        };
        let operand = Box::new(E::Block(vec![way], Box::new(E::One)));
        S::Do(E::Catch(operand, self.handler(false)))
    }

    fn stmt(&mut self) -> S {
        match self.random.below(11) {
            0 | 1 => S::Var(self.expr(true)),
            2 => S::Set(self.random.below(4), self.expr(true)),
            3 => S::Taker,
            4 => S::Give(self.random.below(4), self.expr(true)),
            5 => S::Mention(self.random.below(4)),
            6 => self.leaving(),
            _ => self.plain(),
        }
    }
}

// ── Trees as places ────────────────────────────────────────────────────────

/// The expressions directly in one, in the order of the source.
fn parts(e: &mut E) -> Vec<&mut E> {
    match e {
        E::Block(stmts, value) => {
            let mut all = Vec::new();
            for stmt in stmts {
                match stmt {
                    S::Parallel(branches) => all.extend(branches),
                    _ => all.extend(stmt.expr_mut()),
                }
            }
            all.push(value);
            all
        }
        E::Catch(operand, H::All(body)) => vec![operand, body],
        E::Catch(operand, H::Arms(arms)) => {
            let bodies = arms.iter_mut().map(|(.., body)| body);
            std::iter::once(&mut **operand).chain(bodies).collect()
        }
        E::Run(_, e) | E::Make(e) | E::Collect(e) => vec![e],
        _ => Vec::new(),
    }
}

/// How many expressions, statements and arms there are.
fn nodes(e: &mut E) -> usize {
    let own = match e {
        E::Block(stmts, _) => 1 + stmts.len(),
        E::Catch(_, H::Arms(arms)) => 1 + arms.len(),
        _ => 1,
    };
    own + parts(e).into_iter().map(nodes).sum::<usize>()
}

/// Does something with the expression of this number, counted from the outside.
/// What is left of the number is `None` once it is done.
fn at(e: &mut E, left: &mut Option<usize>, f: &mut dyn FnMut(&mut E)) {
    match *left {
        None => return,
        Some(0) => {
            *left = None;
            f(e);
            return;
        }
        Some(n) => *left = Some(n - 1),
    }
    for part in parts(e) {
        at(part, left, f);
    }
}

fn roots(source: &mut Source) -> Vec<&mut E> {
    let mut all: Vec<&mut E> = Vec::new();
    all.extend(source.functions.iter_mut().map(|f| &mut f.body));
    all.extend(&mut source.contexts);
    for (read, create) in &mut source.tables {
        all.push(read);
        all.extend(create);
    }
    all.push(&mut source.test);
    all
}

/// The program with something done at the expression of this number, or `None` if
/// it has fewer.
fn changed(source: &Source, n: usize, f: &mut dyn FnMut(&mut E)) -> Option<Source> {
    let mut source = source.clone();
    let mut left = Some(n);
    for root in roots(&mut source) {
        at(root, &mut left, f);
    }
    left.is_none().then_some(source)
}

/// What may stand for an expression, smaller and with a value of the same sort.
fn smaller(source: &Source, e: &E) -> Vec<E> {
    let is_stream = source.is_stream(e);
    let least = match is_stream {
        true => E::Calm,
        false => E::One,
    };
    let mut all = Vec::new();
    if *e != least {
        all.push(least);
    }
    let mut own = e.clone();
    let parts = parts(&mut own).into_iter().map(|part| part.clone());
    all.extend(parts.filter(|part| source.is_stream(part) == is_stream));
    match e {
        E::Block(stmts, value) => {
            for n in 0..stmts.len() {
                let mut fewer = stmts.clone();
                fewer.remove(n);
                all.push(E::Block(fewer, value.clone()));
                if let S::Parallel(branches) = &stmts[n]
                    && branches.len() > 1
                {
                    let mut fewer = stmts.clone();
                    fewer[n] = S::Parallel(branches[1..].to_vec());
                    all.push(E::Block(fewer, value.clone()));
                }
            }
        }
        E::Catch(operand, H::Arms(arms)) => {
            for n in 0..arms.len() {
                let mut other = arms.clone();
                if other[n].1.take().is_some() {
                    all.push(E::Catch(operand.clone(), H::Arms(other)));
                }
                if arms.len() > 1 {
                    let mut fewer = arms.clone();
                    fewer.remove(n);
                    all.push(E::Catch(operand.clone(), H::Arms(fewer)));
                }
            }
        }
        _ => {}
    }
    all
}

/// The smallest program with the same fault that comes of small steps.
fn smallest(mut source: Source, fault: &dyn Fn(&Source) -> Option<String>) -> (Source, String) {
    let mut found = fault(&source).expect("it has a fault");
    'again: loop {
        for n in 0.. {
            let mut ways = Vec::new();
            let look = &mut |e: &mut E| ways = smaller(&source, e);
            if changed(&source, n, look).is_none() {
                return (source, found);
            }
            for way in ways {
                let next = changed(&source, n, &mut |e| *e = way.clone());
                let next = next.expect("it is there").tidy();
                if next != source
                    && let Some(other) = fault(&next)
                {
                    (source, found) = (next, other);
                    continue 'again;
                }
            }
        }
    }
}

/// Looks at so many programs.
fn each_program(name: &str, count: u64, fault: impl Fn(&Source, &mut Random) -> Option<String>) {
    for seed in 0..count {
        let mut random = Random(seed);
        let first = source(&mut random);
        // What else is drawn is the same for each smaller program.
        let state = random.0;
        let of = |source: &Source| {
            // One that cannot be made, or cannot be asked, is a fault too.
            let ask = AssertUnwindSafe(|| fault(source, &mut Random(state)));
            catch_unwind(ask).unwrap_or_else(|_| Some("it panics, as said above".to_owned()))
        };
        if of(&first).is_some() {
            let (source, found) = smallest(first, &of);
            let mut text = String::new();
            for (which, body) in source.bodies() {
                writeln!(text, "{which:?}: {body:?}").expect("text can be written");
            }
            panic!("{name}, seed {seed}:\n{text}{found}");
        }
    }
}

fn in_order(source: &Source) -> Vec<usize> {
    (0..source.functions.len()).collect()
}

/// What differs between two answers for the same bodies.
fn differ<T: PartialEq + std::fmt::Debug>(
    bodies: &[(Which, T)],
    others: &[(Which, T)],
) -> Option<String> {
    let mut pairs = bodies.iter().zip(others);
    let (one, other) = pairs.find(|(one, other)| one != other)?;
    Some(format!("{:?} has {:?}, not {:?}", one.0, one.1, other.1))
}

type Sets = (model::Set, Vec<model::Set>);

fn found(source: &Source, built: &Built) -> Vec<(Which, Sets)> {
    let inferred = built.made.inferred();
    let bodies = source.bodies().into_iter();
    let sets = bodies.map(|(which, _)| (which, built.sets(&inferred, which)));
    sets.collect()
}

// ── What holds of each ─────────────────────────────────────────────────────

/// Each set is that of the model, and a second run says the same.
#[test]
fn the_sets_are_those_of_the_model() {
    each_program("sets", 4_000, |source, _| {
        let built = build(source, &in_order(source));
        let first = found(source, &built);
        let expected: Vec<(Which, Sets)> = model::sets(source)
            .into_iter()
            .map(|(which, set, lambdas)| {
                let lambdas = lambdas.iter().map(model::Four::all).collect();
                (which, (set.all(), lambdas))
            })
            .collect();
        differ(&first, &expected).or_else(|| {
            let second = found(source, &build(source, &in_order(source)));
            differ(&second, &first)
        })
    });
}

/// What is written is what the model says, and is a part of the set.
#[test]
fn what_is_written_is_that_of_the_model() {
    each_program("written", 2_000, |source, _| {
        let built = build(source, &in_order(source));
        let calls = built.made.calls();
        let sets = found(source, &built);
        sets.into_iter().find_map(|(which, (whole, _))| {
            let own = built.set(&written(&calls, built.body(which)));
            let expected = model::written(source, which);
            if own != expected {
                return Some(format!("{which:?} has {own:?}, not {expected:?}"));
            }
            let is_part = own.is_subset(&whole);
            (!is_part).then(|| format!("{which:?} has {own:?} written, and throws {whole:?}"))
        })
    });
}

/// A statement more never makes a set smaller, wherever it stands.
#[test]
fn a_statement_more_takes_nothing_away() {
    each_program("one more", 2_000, |source, random| {
        let mut draws = Draws {
            errors: source.errors,
            functions: source.functions.iter().map(|f| f.is_stream).collect(),
            contexts: source.contexts.len(),
            tables: source.tables.iter().map(|(_, c)| c.is_some()).collect(),
            returns: None,
            left: 3,
            random,
        };
        let more = draws.plain();
        let place = draws.random.below(20);
        let add = &mut |e: &mut E| {
            let old = std::mem::replace(e, E::One);
            *e = E::Block(vec![more.clone()], Box::new(old));
        };
        let with = changed(source, place, add)?.tidy();
        let before = found(source, &build(source, &in_order(source)));
        let after = found(&with, &build(&with, &in_order(&with)));
        let mut pairs = before.iter().zip(&after);
        pairs.find_map(|((which, before), (_, after))| {
            let has_all = |one: &model::Set, other: &model::Set| one.is_subset(other);
            let lambdas = before.1.iter().zip(&after.1);
            // The numbers of the lambdas are the same if none came.
            let is_same = before.1.len() == after.1.len();
            let is_less = !has_all(&before.0, &after.0)
                || is_same && lambdas.into_iter().any(|(one, other)| !has_all(one, other));
            is_less.then(|| format!("{which:?} loses by {more:?}: {before:?}, {after:?}"))
        })
    });
}

/// The order in which the functions are declared does not matter.
#[test]
fn the_numbers_of_the_functions_do_not_matter() {
    each_program("numbers", 2_000, |source, random| {
        let before = found(source, &build(source, &in_order(source)));
        let order = random.shuffled(source.functions.len());
        let after = found(source, &build(source, &order));
        differ(&after, &before)
    });
}
