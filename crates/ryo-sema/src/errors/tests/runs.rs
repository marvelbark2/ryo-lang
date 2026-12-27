//! Who turns callers away, by a run: small programs by chance, which a machine
//! runs with every branch taken, and each error that leaves a body is written down.
//!
//! The machine knows nothing of `calls` or of the code under test. It works on trees
//! of its own, has functions as values with what is around them, and follows them to
//! wherever they go. It says of each error that comes out whether the way of it can
//! be followed in the text: a function that comes out of a list, a branch or a call
//! has lost its name, and so has what is given to one that somebody else brought.
//!
//! - An error on a way that can be followed: the answer has to be *can*, and it may
//!   be so in no other case.
//! - One that only comes on other ways: it has to be *unclear*.
//! - None: it is *never*, or *unclear* if there was such a way at all.
//!
//! What is not clear names a place, and that has to be one that runs something, in
//! the body or in what the body leads to by its names.
//!
//! A ring would go on for ever, so a function is entered [`DEPTH`] times at most
//! before it returns, and there are limits on the steps, on calls in calls and on the
//! values of a branch. What is found until then did happen, and what is missing is
//! not held against the answer.

use super::random::Random;
use super::refusals::kind;
use super::world::{Draw, Made, World, positional};
use crate::errors::{Refusal, Refusals};
use crate::hir::{
    ArgParam, ArgValue, BodyId, BodyKind, BodyOwner, Callee, ExprId, ExprKind, LocalId, Node,
    SiteKind,
};
use crate::ty::{DefId, EntryRef, SiteId, Ty};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::rc::Rc;

// ── The trees ──────────────────────────────────────────────────────────────

/// What a value is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum K {
    Int,
    /// `() -> int`.
    Thunk,
    /// `(() -> int) -> int`.
    Taker,
    /// `stream<int>`.
    Stream,
}

/// A local. Each has a number of its own in the whole program.
type Id = usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Error {
    Unauthorized,
    Forbidden,
    /// One of the program, which is no refusal.
    Other,
}

#[derive(Debug, Clone, PartialEq)]
enum E {
    /// `1`.
    One,
    /// `{ require true else …; 1 }`.
    Throw(Error),
    /// `f(…)`, which may leave out the last ones.
    Call(usize, Vec<E>),
    /// `e(…)`.
    CallValue(Box<E>, Vec<E>),
    /// `f`.
    Name(usize),
    Local(Id, K),
    /// A top-level `let`.
    Top(usize),
    /// `twice`, a function of the library that calls what it is given.
    Twice,
    /// `() => …` or `f => …`.
    Lambda(Option<Id>, Box<E>),
    Block(Vec<S>, Box<E>),
    /// `if true { … } else { … }`.
    If(Box<E>, Box<E>),
    /// `[e][0]`.
    Listed(Box<E>),
    /// `Holder(f: e).f`.
    Held(Box<E>),
    /// `e catch …`.
    Catch(Box<E>, Takes, Box<E>),
    /// `by(e)` for a thunk.
    Run(By, Box<E>),
    /// `feed(e)`: the library calls a taker with a function of its own.
    Feed(Box<E>),
    /// `{ let unused = parallel { e … }; 1 }`.
    Parallel(Vec<E>),
    /// `stream(int) { out => … }`.
    Make(Box<E>),
    /// `take(e, 1)` of a stream.
    Step(Named, Box<E>),
    /// `merge(e, e)`.
    Merge(Box<E>, Box<E>),
    /// `retry(() => e)`, which yields what its block does.
    Yield(Box<E>),
    /// `{ let unused = collect(e); 1 }` or a `for` over it.
    Read(Reads, Box<E>),
    Context(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Takes {
    All,
    Only(Error),
    /// An arm with a guard, which takes nothing for sure.
    Guarded(Error),
}

/// How a function of the library is called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Named {
    Itself,
    /// `{ let step = take; step(…) }`.
    Let,
    /// `[take][0](…)`.
    Listed,
}

/// How a stream is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reads {
    For,
    Collect(Named),
    /// `drain(collect, …)`, for `fn drain(g, s) { let unused = g(s); 1 }`.
    Drain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    Library,
    Sudo,
    AfterCommit,
    AfterResponse,
}

#[derive(Debug, Clone, PartialEq)]
enum S {
    Let(Id, E),
    Var(Id, E),
    /// `let unused = …`.
    Do(E),
    Defer(E),
    /// `let unused = Holder(f: …)`.
    Keep(E),
}

#[derive(Debug, Clone, PartialEq)]
struct Param {
    id: Id,
    k: K,
    /// It can name the parameters before it.
    default: Option<E>,
}

#[derive(Debug, Clone, PartialEq)]
struct Function {
    params: Vec<Param>,
    result: K,
    body: E,
}

#[derive(Debug, Clone, PartialEq)]
struct Source {
    functions: Vec<Function>,
    contexts: Vec<E>,
    /// Thunks.
    tops: Vec<E>,
}

impl Source {
    fn k(&self, e: &E) -> K {
        match e {
            E::Call(f, _) => self.functions[*f].result,
            E::Name(f) => match self.functions[*f].params.len() {
                0 => K::Thunk,
                _ => K::Taker,
            },
            E::Local(_, k) => *k,
            E::Top(_) | E::Lambda(None, _) => K::Thunk,
            E::Twice | E::Lambda(Some(_), _) => K::Taker,
            E::Block(_, e)
            | E::If(e, _)
            | E::Listed(e)
            | E::Held(e)
            | E::Yield(e)
            | E::Catch(e, ..) => self.k(e),
            E::Make(_) | E::Step(..) | E::Merge(..) => K::Stream,
            E::One
            | E::Throw(_)
            | E::CallValue(..)
            | E::Run(..)
            | E::Feed(_)
            | E::Parallel(_)
            | E::Read(..)
            | E::Context(_) => K::Int,
        }
    }
}

// ── The machine ────────────────────────────────────────────────────────────

/// How often a function is entered before it returns.
const DEPTH: usize = 3;

/// How many expressions one question runs at most.
const STEPS: usize = 4_000;

/// How many calls are in each other at most.
const NESTED: usize = 24;

/// How many values something has at most that has one for each branch. Without a
/// limit they would double with each `if`.
const ALTERNATIVES: usize = 4;

/// For `Unauthorized` and `Forbidden`: whether it came out, and then whether the way
/// of it can be followed.
type Thrown = [Option<bool>; 2];

fn join(one: &mut Thrown, other: Thrown) {
    for (own, other) in one.iter_mut().zip(other) {
        *own = (*own).max(other);
    }
}

/// What the text says of a function value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen {
    /// Which function it is.
    Known,
    /// That a parameter has it. Who called says which it is.
    Given,
    /// Nothing.
    Lost,
}

#[derive(Debug, Clone)]
struct Value<'s> {
    what: What<'s>,
    seen: Seen,
}

#[derive(Debug, Clone)]
enum What<'s> {
    Function(usize),
    Lambda(Option<Id>, &'s E, Rc<Around<'s>>),
    Twice,
    /// A function of the library that does nothing.
    Harmless,
    /// A stream with what makes it.
    Made(&'s E, Rc<Around<'s>>),
    /// One that reads others.
    Step(Rc<[Value<'s>]>),
}

/// The locals that can be seen, the last one first. More than one value is what
/// several branches yield; a number is none.
#[derive(Debug)]
enum Around<'s> {
    Nothing,
    One(Id, Vec<Value<'s>>, Rc<Around<'s>>),
}

impl<'s> Around<'s> {
    fn with(self: &Rc<Self>, id: Id, values: Vec<Value<'s>>) -> Rc<Around<'s>> {
        Rc::new(Around::One(id, values, Rc::clone(self)))
    }

    fn get(&self, id: Id) -> Vec<Value<'s>> {
        let mut at = self;
        while let Around::One(own, values, next) = at {
            if *own == id {
                return values.clone();
            }
            at = next;
        }
        panic!("local {id} is not there");
    }
}

fn seen<'s>(values: Vec<Value<'s>>, change: impl Fn(Seen) -> Seen) -> Vec<Value<'s>> {
    let of = |Value { what, seen }| Value {
        what,
        seen: change(seen),
    };
    values.into_iter().map(of).collect()
}

fn lost(values: Vec<Value<'_>>) -> Vec<Value<'_>> {
    seen(values, |_| Seen::Lost)
}

/// What comes out of a unit: at once, and when it ends.
#[derive(Default)]
struct Out {
    own: Thrown,
    deferred: Thrown,
}

struct Machine<'s> {
    source: &'s Source,
    steps: usize,
    /// How often each function is entered now, and how many calls there are.
    entered: Vec<usize>,
    nested: usize,
    /// Something was not run.
    is_cut: bool,
    /// Something ran, or was given to somebody, of which only the type is known.
    is_lost: bool,
}

impl<'s> Machine<'s> {
    fn new(source: &'s Source) -> Machine<'s> {
        Machine {
            source,
            steps: 0,
            entered: vec![0; source.functions.len()],
            nested: 0,
            is_cut: false,
            is_lost: false,
        }
    }

    /// Runs the code of one unit.
    fn unit(&mut self, e: &'s E, around: &Rc<Around<'s>>) -> (Thrown, Vec<Value<'s>>) {
        if self.nested == NESTED {
            self.is_cut = true;
            return (Thrown::default(), Vec::new());
        }
        self.nested += 1;
        let mut out = Out::default();
        let values = self.expr(e, around, &mut out);
        self.nested -= 1;
        join(&mut out.own, out.deferred);
        (out.own, values)
    }

    /// Runs a function of the program. Those that are left out have their defaults.
    fn function(&mut self, f: usize, args: Vec<Vec<Value<'s>>>) -> (Thrown, Vec<Value<'s>>) {
        if self.entered[f] == DEPTH {
            self.is_cut = true;
            return (Thrown::default(), Vec::new());
        }
        self.entered[f] += 1;
        let source = self.source;
        let function = &source.functions[f];
        let mut thrown = Thrown::default();
        let mut around = Rc::new(Around::Nothing);
        let mut args = args.into_iter();
        for param in &function.params {
            let given = match (args.next(), &param.default) {
                (Some(given), _) => given,
                (None, Some(default)) => {
                    let (own, values) = self.unit(default, &around);
                    join(&mut thrown, own);
                    values
                }
                (None, None) => panic!("an argument is missing"),
            };
            let given = seen(given, |seen| match seen {
                Seen::Known | Seen::Given => Seen::Given,
                Seen::Lost => Seen::Lost,
            });
            around = around.with(param.id, given);
        }
        let (own, values) = self.unit(&function.body, &around);
        join(&mut thrown, own);
        self.entered[f] -= 1;
        (thrown, lost(values))
    }

    /// Calls a function value.
    fn call(&mut self, value: &Value<'s>, args: Vec<Vec<Value<'s>>>) -> Thrown {
        let mut args = args;
        if value.seen != Seen::Known {
            // Nobody who reads this knows what becomes of what it is given.
            self.is_lost |= value.seen == Seen::Lost || !args.is_empty();
            args = args.into_iter().map(lost).collect();
        }
        let mut thrown = match &value.what {
            What::Function(f) => self.function(*f, args).0,
            What::Lambda(param, body, around) => {
                let mut around = Rc::clone(around);
                if let Some(param) = param {
                    let given = args.pop().expect("it takes one");
                    let given = seen(given, |seen| match seen {
                        Seen::Known | Seen::Given => Seen::Given,
                        Seen::Lost => Seen::Lost,
                    });
                    around = around.with(*param, given);
                }
                self.unit(body, &around).0
            }
            What::Twice => {
                let mut thrown = Thrown::default();
                for given in args.pop().expect("it takes one") {
                    join(&mut thrown, self.call(&given, Vec::new()));
                }
                thrown
            }
            What::Harmless => Thrown::default(),
            What::Made(..) | What::Step(_) => panic!("a stream is not called"),
        };
        if value.seen == Seen::Lost {
            thrown = thrown.map(|error| error.map(|_| false));
        }
        thrown
    }

    /// Reads a stream to its end.
    fn read(&mut self, value: &Value<'s>) -> Thrown {
        self.is_lost = true;
        self.steps += 1;
        if self.steps > STEPS {
            self.is_cut = true;
            return Thrown::default();
        }
        let thrown = match &value.what {
            What::Made(body, around) => self.unit(body, around).0,
            What::Step(all) => {
                let mut thrown = Thrown::default();
                for one in all.iter() {
                    join(&mut thrown, self.read(one));
                }
                thrown
            }
            _ => panic!("it is no stream"),
        };
        thrown.map(|error| error.map(|_| false))
    }

    /// The values of two branches.
    fn either(&mut self, mut one: Vec<Value<'s>>, other: Vec<Value<'s>>) -> Vec<Value<'s>> {
        one.extend(other);
        self.is_cut |= one.len() > ALTERNATIVES;
        one.truncate(ALTERNATIVES);
        lost(one)
    }

    fn expr(&mut self, e: &'s E, around: &Rc<Around<'s>>, out: &mut Out) -> Vec<Value<'s>> {
        self.steps += 1;
        if self.steps > STEPS {
            self.is_cut = true;
            return Vec::new();
        }
        let known = |what| {
            let seen = Seen::Known;
            vec![Value { what, seen }]
        };
        match e {
            E::One | E::Context(_) => Vec::new(),
            E::Throw(error) => {
                match error {
                    Error::Unauthorized => out.own[0] = Some(true),
                    Error::Forbidden => out.own[1] = Some(true),
                    Error::Other => {}
                }
                Vec::new()
            }
            E::Call(f, args) => {
                let args = args.iter().map(|arg| self.expr(arg, around, out));
                let args = args.collect();
                let (thrown, values) = self.function(*f, args);
                join(&mut out.own, thrown);
                values
            }
            E::CallValue(callee, args) => {
                let callees = self.expr(callee, around, out);
                let args = args.iter().map(|arg| self.expr(arg, around, out));
                let args: Vec<_> = args.collect();
                for callee in callees {
                    join(&mut out.own, self.call(&callee, args.clone()));
                }
                Vec::new()
            }
            E::Name(f) => known(What::Function(*f)),
            E::Local(id, _) => around.get(*id),
            E::Top(n) => {
                // Its value is there before anybody is served (§11.2), so what that
                // took throws to nobody here.
                let source = self.source;
                let mut before = Out::default();
                self.expr(&source.tops[*n], &Rc::new(Around::Nothing), &mut before)
            }
            E::Twice => known(What::Twice),
            E::Lambda(param, body) => known(What::Lambda(*param, body, Rc::clone(around))),
            E::Block(stmts, value) => {
                let mut around = Rc::clone(around);
                for stmt in stmts {
                    self.stmt(stmt, &mut around, out);
                }
                lost(self.expr(value, &around, out))
            }
            E::If(then, other) => {
                let then = self.expr(then, around, out);
                let other = self.expr(other, around, out);
                self.either(then, other)
            }
            E::Listed(e) | E::Held(e) => lost(self.expr(e, around, out)),
            E::Catch(operand, takes, handler) => {
                let mut inner = Out::default();
                let values = self.expr(operand, around, &mut inner);
                match takes {
                    Takes::All => inner.own = Thrown::default(),
                    Takes::Only(Error::Unauthorized) => inner.own[0] = None,
                    Takes::Only(Error::Forbidden) => inner.own[1] = None,
                    Takes::Only(Error::Other) | Takes::Guarded(_) => {}
                }
                join(&mut out.own, inner.own);
                join(&mut out.deferred, inner.deferred);
                let other = self.expr(handler, around, out);
                self.either(values, other)
            }
            E::Run(by, e) => {
                for function in self.expr(e, around, out) {
                    if matches!(by, By::Library | By::Sudo) {
                        join(&mut out.own, self.call(&function, Vec::new()));
                    }
                }
                Vec::new()
            }
            E::Feed(e) => {
                for function in self.expr(e, around, out) {
                    self.is_lost = true;
                    let given = known(What::Harmless);
                    join(&mut out.own, self.call(&function, vec![given]));
                }
                Vec::new()
            }
            E::Parallel(branches) => {
                for branch in branches {
                    join(&mut out.own, self.unit(branch, around).0);
                }
                Vec::new()
            }
            E::Make(body) => known(What::Made(body, Rc::clone(around))),
            // Whoever reads it reads the others, however it was made.
            E::Step(_, e) => {
                let all = self.expr(e, around, out);
                known(What::Step(all.into()))
            }
            E::Merge(one, other) => {
                let mut all = self.expr(one, around, out);
                all.extend(self.expr(other, around, out));
                known(What::Step(all.into()))
            }
            E::Yield(e) => {
                let (thrown, values) = self.unit(e, around);
                join(&mut out.own, thrown);
                lost(values)
            }
            // Whoever reads it, and by whatever name.
            E::Read(_, e) => {
                for stream in self.expr(e, around, out) {
                    join(&mut out.own, self.read(&stream));
                }
                Vec::new()
            }
        }
    }

    fn stmt(&mut self, stmt: &'s S, around: &mut Rc<Around<'s>>, out: &mut Out) {
        match stmt {
            S::Let(id, e) => {
                let values = self.expr(e, around, out);
                *around = around.with(*id, values);
            }
            S::Var(id, e) => {
                let values = lost(self.expr(e, around, out));
                *around = around.with(*id, values);
            }
            S::Do(e) | S::Keep(e) => _ = self.expr(e, around, out),
            S::Defer(e) => {
                let mut inner = Out::default();
                self.expr(e, around, &mut inner);
                join(&mut out.deferred, inner.own);
                join(&mut out.deferred, inner.deferred);
            }
        }
    }
}

/// What a run says of a body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Expected {
    thrown: Thrown,
    is_cut: bool,
    is_lost: bool,
}

/// Runs a function with parameters that do nothing, which is as if what they throw
/// were not counted, or a context.
fn expected(source: &Source, asked: Asked) -> Expected {
    let mut machine = Machine::new(source);
    let nothing = Rc::new(Around::Nothing);
    let thrown = match asked {
        Asked::Context(n) => machine.unit(&source.contexts[n], &nothing).0,
        Asked::Function(f) => {
            // Each is a parameter of which the text says nothing else.
            let given = |param: &Param| {
                let what = match param.k {
                    K::Int => return Vec::new(),
                    K::Thunk | K::Taker => What::Harmless,
                    // One without items.
                    K::Stream => What::Step(Rc::new([])),
                };
                let seen = Seen::Given;
                vec![Value { what, seen }]
            };
            let args = source.functions[f].params.iter().map(given).collect();
            machine.function(f, args).0
        }
    };
    Expected {
        thrown,
        is_cut: machine.is_cut,
        is_lost: machine.is_lost,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    Function(usize),
    Context(usize),
}

// ── Trees by chance ────────────────────────────────────────────────────────

struct Draws<'r> {
    random: &'r mut Random,
    /// The headers of the functions: parameters, whether each has a default, and
    /// the result.
    headers: Vec<(Vec<(K, bool)>, K)>,
    contexts: usize,
    /// How many of the top-level `let`s can be named.
    tops: usize,
    /// The locals that can be seen.
    locals: Vec<(Id, K)>,
    next: Id,
    /// How many more expressions may have others in them.
    left: usize,
}

const KINDS: [K; 8] = [
    K::Thunk,
    K::Thunk,
    K::Thunk,
    K::Thunk,
    K::Taker,
    K::Taker,
    K::Int,
    K::Stream,
];

fn source(random: &mut Random) -> Source {
    let count = 2 + random.below(4);
    let headers = (0..count).map(|_| {
        let params = [0, 0, 1, 1, 1, 2, 2, 2][random.below(8)];
        let first_default = match random.once_in(2) {
            true => random.below(params + 1),
            false => params,
        };
        let params = (0..params).map(|n| (KINDS[random.below(8)], n >= first_default));
        let params = params.collect();
        let result = match random.below(8) {
            0 => K::Thunk,
            1 => K::Stream,
            2 => K::Taker,
            _ => K::Int,
        };
        (params, result)
    });
    let headers: Vec<(Vec<(K, bool)>, K)> = headers.collect();
    let (contexts, tops) = (1 + random.below(2), random.below(3));
    let mut draws = Draws {
        random,
        headers: headers.clone(),
        contexts,
        tops: 0,
        locals: Vec::new(),
        next: 0,
        left: 0,
    };
    let mut all = Source {
        functions: Vec::new(),
        contexts: Vec::new(),
        tops: Vec::new(),
    };
    for _ in 0..tops {
        // One can name those before it, so that there is no ring.
        let top = draws.body(K::Thunk, 3);
        all.tops.push(top);
        draws.tops += 1;
    }
    for (params, result) in headers {
        let mut own = Vec::new();
        for (k, has_default) in params {
            let default = has_default.then(|| draws.body(k, 3));
            let id = draws.local(k);
            own.push(Param { id, k, default });
        }
        let body = draws.body(result, 10);
        draws.locals.clear();
        all.functions.push(Function {
            params: own,
            result,
            body,
        });
    }
    for _ in 0..contexts {
        let body = draws.body(K::Int, 8);
        all.contexts.push(body);
    }
    all
}

impl Draws<'_> {
    fn body(&mut self, k: K, most: usize) -> E {
        self.left = 1 + self.random.below(most);
        self.expr(k)
    }

    fn local(&mut self, k: K) -> Id {
        self.next += 1;
        self.locals.push((self.next, k));
        self.next
    }

    fn pick<T: Copy>(&mut self, all: &[T]) -> Option<T> {
        (!all.is_empty()).then(|| all[self.random.below(all.len())])
    }

    fn boxed(&mut self, k: K) -> Box<E> {
        Box::new(self.expr(k))
    }

    fn error(&mut self) -> Error {
        match self.random.below(5) {
            0 | 1 => Error::Unauthorized,
            2 | 3 => Error::Forbidden,
            _ => Error::Other,
        }
    }

    /// A function that yields this.
    fn callee(&mut self, k: K) -> Option<usize> {
        let all = self.headers.iter().enumerate();
        let all: Vec<usize> = all.filter(|(_, f)| f.1 == k).map(|(n, _)| n).collect();
        self.pick(&all)
    }

    /// A function that is one, by its name.
    fn named(&mut self, k: K) -> Option<E> {
        let all = self.headers.iter().enumerate();
        let all = all.filter(|(_, (params, result))| {
            *result == K::Int
                && match k {
                    K::Thunk => params.is_empty(),
                    K::Taker => params.len() == 1 && params[0].0 == K::Thunk,
                    K::Int | K::Stream => false,
                }
        });
        let all: Vec<usize> = all.map(|(n, _)| n).collect();
        self.pick(&all).map(E::Name)
    }

    fn seen(&mut self, k: K) -> Option<E> {
        let all = self.locals.iter().filter(|local| local.1 == k);
        let all: Vec<Id> = all.map(|local| local.0).collect();
        self.pick(&all).map(|id| E::Local(id, k))
    }

    fn lambda(&mut self, k: K) -> E {
        let before = self.locals.len();
        let param = (k == K::Taker).then(|| self.local(K::Thunk));
        let body = self.boxed(K::Int);
        self.locals.truncate(before);
        E::Lambda(param, body)
    }

    /// What ends soon.
    fn leaf(&mut self, k: K) -> E {
        if self.random.below(4) > 0
            && let Some(local) = self.seen(k)
        {
            return local;
        }
        if k == K::Int
            && self.random.once_in(3)
            && let Some(thunk) = self.seen(K::Thunk)
        {
            return E::CallValue(Box::new(thunk), Vec::new());
        }
        match k {
            K::Int => match self.random.below(6) {
                0..=2 => E::Throw(self.error()),
                3 => E::Context(self.random.below(self.contexts)),
                _ => E::One,
            },
            K::Thunk | K::Taker => match self.random.below(6) {
                0 if k == K::Taker => E::Twice,
                0 if self.tops > 0 => E::Top(self.random.below(self.tops)),
                1..=3 => self.named(k).unwrap_or_else(|| self.lambda(k)),
                _ => self.lambda(k),
            },
            K::Stream => {
                let error = self.error();
                E::Make(Box::new(E::Throw(error)))
            }
        }
    }

    fn call(&mut self, k: K) -> Option<E> {
        let f = self.callee(k)?;
        let params = self.headers[f].0.clone();
        let mut args = Vec::new();
        for (k, has_default) in params {
            if has_default && self.random.once_in(2) {
                break;
            }
            args.push(self.expr(k));
        }
        Some(E::Call(f, args))
    }

    fn expr(&mut self, k: K) -> E {
        if self.left == 0 {
            return self.leaf(k);
        }
        self.left -= 1;
        // What any value can come out of.
        match self.random.below(16) {
            0..=2 => {
                let before = self.locals.len();
                let count = 1 + self.random.below(3);
                let stmts = (0..count).map(|_| self.stmt()).collect();
                let value = self.boxed(k);
                self.locals.truncate(before);
                return E::Block(stmts, value);
            }
            3 if k != K::Int || self.random.once_in(2) => {
                return E::If(self.boxed(k), self.boxed(k));
            }
            4 | 5 => {
                let operand = self.boxed(k);
                let takes = match self.random.below(5) {
                    0 | 1 => Takes::All,
                    4 => Takes::Guarded(self.error()),
                    _ => Takes::Only(self.error()),
                };
                return E::Catch(operand, takes, self.boxed(k));
            }
            6 | 7 => {
                if let Some(call) = self.call(k) {
                    return call;
                }
            }
            _ => {}
        }
        match k {
            K::Int => match self.random.below(12) {
                0..=3 => {
                    if let Some(call) = self.call(k) {
                        return call;
                    }
                    self.leaf(k)
                }
                4 | 5 => E::CallValue(self.boxed(K::Thunk), Vec::new()),
                6 | 7 => {
                    let callee = self.boxed(K::Taker);
                    E::CallValue(callee, vec![self.expr(K::Thunk)])
                }
                8 => {
                    let by = [
                        By::Library,
                        By::Library,
                        By::Sudo,
                        By::Sudo,
                        By::AfterCommit,
                        By::AfterResponse,
                    ][self.random.below(6)];
                    E::Run(by, self.boxed(K::Thunk))
                }
                9 => match self.random.once_in(2) {
                    true => E::Feed(self.boxed(K::Taker)),
                    false => {
                        let count = 1 + self.random.below(2);
                        E::Parallel((0..count).map(|_| self.expr(K::Int)).collect())
                    }
                },
                10 => {
                    let reads = [
                        Reads::For,
                        Reads::For,
                        Reads::Collect(Named::Itself),
                        Reads::Collect(Named::Let),
                        Reads::Collect(Named::Listed),
                        Reads::Drain,
                    ][self.random.below(6)];
                    E::Read(reads, self.boxed(K::Stream))
                }
                _ => self.leaf(k),
            },
            K::Thunk | K::Taker => match self.random.below(16) {
                0 | 1 => E::Listed(self.boxed(k)),
                2 | 3 => E::Held(self.boxed(k)),
                4 => E::Yield(self.boxed(k)),
                5..=9 => self.lambda(k),
                _ => self.leaf(k),
            },
            K::Stream => match self.random.below(8) {
                0 | 1 => {
                    let named = [Named::Itself, Named::Let, Named::Listed][self.random.below(3)];
                    E::Step(named, self.boxed(k))
                }
                2 => E::Yield(self.boxed(k)),
                // One that runs a function that comes from somewhere else.
                3 => match self.seen(K::Thunk) {
                    Some(thunk) => E::Make(Box::new(E::CallValue(Box::new(thunk), Vec::new()))),
                    None => self.leaf(k),
                },
                4 | 5 => E::Make(self.boxed(K::Int)),
                6 => E::Merge(self.boxed(k), self.boxed(k)),
                _ => self.leaf(k),
            },
        }
    }

    fn stmt(&mut self) -> S {
        let k = KINDS[self.random.below(8)];
        match self.random.below(10) {
            0..=3 => {
                let value = self.expr(k);
                S::Let(self.local(k), value)
            }
            4 => {
                let value = self.expr(k);
                S::Var(self.local(k), value)
            }
            5 => S::Defer(self.expr(K::Int)),
            6 => S::Keep(self.expr(K::Thunk)),
            _ => S::Do(self.expr(K::Int)),
        }
    }
}

// ── Trees made smaller ─────────────────────────────────────────────────────

fn parts(e: &mut E) -> Vec<&mut E> {
    match e {
        E::Call(_, args) | E::Parallel(args) => args.iter_mut().collect(),
        E::CallValue(callee, args) => std::iter::once(&mut **callee).chain(args).collect(),
        E::Block(stmts, value) => {
            let stmts = stmts.iter_mut().map(|stmt| match stmt {
                S::Let(_, e) | S::Var(_, e) | S::Do(e) | S::Defer(e) | S::Keep(e) => e,
            });
            stmts.chain([&mut **value]).collect()
        }
        E::If(one, other) | E::Merge(one, other) | E::Catch(one, _, other) => vec![one, other],
        E::Lambda(_, e)
        | E::Listed(e)
        | E::Held(e)
        | E::Run(_, e)
        | E::Feed(e)
        | E::Make(e)
        | E::Step(_, e)
        | E::Yield(e)
        | E::Read(_, e) => vec![e],
        E::One | E::Throw(_) | E::Name(_) | E::Local(..) | E::Top(_) | E::Twice | E::Context(_) => {
            Vec::new()
        }
    }
}

fn roots(source: &mut Source) -> Vec<&mut E> {
    let mut all: Vec<&mut E> = Vec::new();
    for function in &mut source.functions {
        all.extend(
            function
                .params
                .iter_mut()
                .filter_map(|p| p.default.as_mut()),
        );
        all.push(&mut function.body);
    }
    all.extend(&mut source.contexts);
    all.extend(&mut source.tops);
    all
}

/// Whether each local that is named can be seen there.
fn is_whole(source: &Source) -> bool {
    fn expr(e: &E, seen: &mut Vec<Id>) -> bool {
        let before = seen.len();
        let is_whole = match e {
            E::Local(id, _) => seen.contains(id),
            E::Lambda(param, body) => {
                seen.extend(param);
                expr(body, seen)
            }
            E::Block(stmts, value) => {
                stmts.iter().all(|stmt| match stmt {
                    S::Let(id, e) | S::Var(id, e) => {
                        let is_whole = expr(e, seen);
                        seen.push(*id);
                        is_whole
                    }
                    S::Do(e) | S::Defer(e) | S::Keep(e) => expr(e, seen),
                }) && expr(value, seen)
            }
            _ => {
                let mut own = e.clone();
                parts(&mut own).into_iter().all(|part| expr(part, seen))
            }
        };
        seen.truncate(before);
        is_whole
    }
    let functions = source.functions.iter().all(|function| {
        let mut seen = Vec::new();
        let mut is_whole = true;
        for param in &function.params {
            is_whole &= param.default.iter().all(|e| expr(e, &mut seen));
            seen.push(param.id);
        }
        is_whole && expr(&function.body, &mut seen)
    });
    let others = source.contexts.iter().chain(&source.tops);
    functions && others.into_iter().all(|e| expr(e, &mut Vec::new()))
}

/// Does something with the expression of this number, counted from the outside.
fn at(e: &mut E, left: &mut Option<usize>, f: &mut dyn FnMut(&mut E)) {
    match *left {
        None => return,
        Some(0) => {
            *left = None;
            return f(e);
        }
        Some(n) => *left = Some(n - 1),
    }
    for part in parts(e) {
        at(part, left, f);
    }
}

fn changed(source: &Source, n: usize, f: &mut dyn FnMut(&mut E)) -> Option<Source> {
    let (mut source, mut left) = (source.clone(), Some(n));
    for root in roots(&mut source) {
        at(root, &mut left, f);
    }
    left.is_none().then_some(source)
}

/// What is smaller than an expression, with a value of the same sort.
fn smaller(source: &Source, e: &E) -> Vec<E> {
    let k = source.k(e);
    let least = match k {
        K::Int => E::One,
        K::Thunk => E::Lambda(None, Box::new(E::One)),
        K::Taker => E::Twice,
        K::Stream => E::Make(Box::new(E::One)),
    };
    let mut all = Vec::new();
    if *e != least {
        all.push(least);
    }
    let mut own = e.clone();
    let parts = parts(&mut own).into_iter().map(|part| part.clone());
    all.extend(parts.filter(|part| source.k(part) == k));
    if let E::Block(stmts, value) = e {
        for n in 0..stmts.len() {
            let mut fewer = stmts.clone();
            fewer.remove(n);
            all.push(E::Block(fewer, value.clone()));
        }
    }
    all
}

/// The smallest program with a fault that comes of small steps.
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
                let next = next.expect("it is there");
                if next != source
                    && is_whole(&next)
                    && let Some(other) = fault(&next)
                {
                    (source, found) = (next, other);
                    continue 'again;
                }
            }
        }
    }
}

// ── The program of a tree ──────────────────────────────────────────────────

struct Names {
    errors: [DefId; 3],
    functions: Vec<DefId>,
    contexts: Vec<DefId>,
    tops: Vec<DefId>,
    thunk: Ty,
    taker: Ty,
    stream: Ty,
    /// `Holder(f: () -> int)` and the same with a taker.
    holders: [Ty; 2],
    twice: EntryRef,
    feed: EntryRef,
    retry: EntryRef,
    take: EntryRef,
    /// The type of `take`.
    takes: Ty,
    merge: EntryRef,
    collect: EntryRef,
    /// The type of `collect`.
    collects: Ty,
    /// See [`Reads::Drain`].
    drain: DefId,
}

impl Names {
    fn ty(&self, k: K) -> Ty {
        match k {
            K::Int => Ty::INT,
            K::Thunk => self.thunk,
            K::Taker => self.taker,
            K::Stream => self.stream,
        }
    }

    fn error(&self, error: Error) -> DefId {
        self.errors[match error {
            Error::Unauthorized => 0,
            Error::Forbidden => 1,
            Error::Other => 2,
        }]
    }
}

type Locals = BTreeMap<Id, LocalId>;

fn build(source: &Source) -> (Made, Names) {
    let mut w = World::with_room(400);
    let errors = [w.lib("Unauthorized"), w.lib("Forbidden"), w.error("Other")];
    let thunk = w.types().function(&[], Ty::INT);
    let taker = w.types().function(&[thunk], Ty::INT);
    let stream = w.types().stream(Ty::INT);
    let holders = [("Holder", thunk), ("Keeper", taker)].map(|(name, ty)| {
        let field = w.field("f", ty);
        w.record(name, &[field])
    });
    let take = w.plain("streams", "take", &[], &[stream, Ty::INT], stream);
    let takes = w.types().function(&[stream, Ty::INT], stream);
    let merge = w.plain("streams", "merge", &[], &[stream, stream], stream);
    let numbers = w.types().list(Ty::INT);
    let collect = w.plain("streams", "collect", &[], &[stream], numbers);
    let collects = w.types().function(&[stream], numbers);
    let drain = w.function("drain", &[("g", collects), ("s", stream)], Ty::INT, |d| {
        let (g, s) = (d.param(0), d.param(1));
        let all = d.call_value(g, vec![s]);
        let (all, one) = (d.stmt(all), d.int());
        d.then(vec![all], one)
    });
    let mut names = Names {
        errors,
        functions: Vec::new(),
        contexts: Vec::new(),
        tops: Vec::new(),
        thunk,
        taker,
        stream,
        holders,
        twice: w.plain("app", "twice", &[], &[thunk], Ty::INT),
        feed: w.plain("app", "feed", &[], &[taker], Ty::INT),
        retry: w.runner("app", "retry"),
        take,
        takes,
        merge,
        collect,
        collects,
        drain,
    };
    let mut defaults: Vec<Vec<SiteId>> = Vec::new();
    for function in &source.functions {
        let def = w.define("f");
        let mut sites = Vec::new();
        for (n, param) in (0..).zip(&function.params) {
            if param.default.is_some() {
                sites.push(w.p.site(def, SiteKind::ParamDefault(n), w.span));
            }
        }
        let own: Vec<(&str, Ty)> = function
            .params
            .iter()
            .map(|param| ("p", names.ty(param.k)))
            .collect();
        w.header(def, &own, &sites, names.ty(function.result));
        names.functions.push(def);
        defaults.push(sites);
    }
    for _ in &source.contexts {
        let def = w.define("c");
        w.context_header(def, Ty::INT);
        names.contexts.push(def);
    }
    for top in &source.tops {
        let def = w.top("t", thunk, |d| draw(d, &names, &mut Locals::new(), top));
        names.tops.push(def);
    }
    for (n, function) in source.functions.iter().enumerate() {
        let def = names.functions[n];
        let own: Vec<(&str, Ty)> = function
            .params
            .iter()
            .map(|param| ("p", names.ty(param.k)))
            .collect();
        let owner = BodyOwner::Def(def);
        let result = names.ty(function.result);
        w.body(owner, BodyKind::Function, &[], result, |d| {
            d.take(&own);
            let ids = function.params.iter().map(|param| param.id);
            let mut locals: Locals = ids.zip(d.params.iter().copied()).collect();
            draw(d, &names, &mut locals, &function.body)
        });
        let mut sites = defaults[n].iter();
        for (at, param) in function.params.iter().enumerate() {
            let Some(default) = &param.default else {
                continue;
            };
            let site = *sites.next().expect("each has one");
            // It has only those that it names.
            let before = (0..).zip(&function.params[..at]);
            let before: Vec<(u32, &Param)> = before
                .filter(|(_, other)| names_local(default, other.id))
                .collect();
            let types: Vec<(u32, Ty)> = before
                .iter()
                .map(|&(n, other)| (n, names.ty(other.k)))
                .collect();
            w.default_after(site, names.ty(param.k), &types, |d| {
                let ids = before.iter().map(|(_, other)| other.id);
                let mut locals: Locals = ids.zip(d.params.iter().copied()).collect();
                draw(d, &names, &mut locals, default)
            });
        }
    }
    for (&def, body) in names.contexts.iter().zip(&source.contexts) {
        w.context_at(def, Ty::INT, |d| draw(d, &names, &mut Locals::new(), body));
    }
    (w.finish(), names)
}

fn names_local(e: &E, id: Id) -> bool {
    if matches!(e, E::Local(own, _) if *own == id) {
        return true;
    }
    let mut own = e.clone();
    parts(&mut own)
        .into_iter()
        .any(|part| names_local(part, id))
}

fn draw(d: &mut Draw<'_>, names: &Names, locals: &mut Locals, e: &E) -> ExprId {
    /// `{ let unused = value; 1 }`.
    fn and_one(d: &mut Draw<'_>, value: ExprId) -> ExprId {
        let (value, one) = (d.stmt(value), d.int());
        d.then(vec![value], one)
    }
    match e {
        E::One => d.int(),
        E::Throw(error) => {
            let (yes, error) = (d.yes(), d.made(names.error(*error), vec![]));
            let require = d.require(yes, crate::hir::Otherwise::Error(error));
            let one = d.int();
            d.then(vec![require], one)
        }
        E::Call(f, args) => {
            let args = args.iter().map(|arg| draw(d, names, locals, arg)).collect();
            d.call(names.functions[*f], args)
        }
        E::CallValue(callee, args) => {
            let callee = draw(d, names, locals, callee);
            let args = args.iter().map(|arg| draw(d, names, locals, arg)).collect();
            d.call_value(callee, args)
        }
        E::Name(f) => d.named(names.functions[*f]),
        E::Local(id, _) => d.local(locals[id]),
        E::Top(n) => d.of_top(names.tops[*n]),
        E::Twice => d.named_entry(names.twice, names.taker),
        E::Lambda(None, body) => {
            let body = draw(d, names, locals, body);
            d.thunk(body)
        }
        E::Lambda(Some(id), body) => d.lambda(&[("g", names.thunk)], |d, own| {
            locals.insert(*id, own[0]);
            draw(d, names, locals, body)
        }),
        E::Block(stmts, value) => {
            let stmts = stmts.iter().map(|stmt| match stmt {
                S::Let(id, e) => {
                    let value = draw(d, names, locals, e);
                    let (stmt, local) = d.let_("x", value);
                    locals.insert(*id, local);
                    stmt
                }
                S::Var(id, e) => {
                    let value = draw(d, names, locals, e);
                    let (stmt, local) = d.var("x", value);
                    locals.insert(*id, local);
                    stmt
                }
                S::Do(e) => {
                    let value = draw(d, names, locals, e);
                    d.stmt(value)
                }
                S::Defer(e) => {
                    let value = draw(d, names, locals, e);
                    let value = d.only(value);
                    d.defer(value)
                }
                S::Keep(e) => {
                    let value = draw(d, names, locals, e);
                    let held = hold(d, names, value);
                    d.stmt(held)
                }
            });
            let stmts = stmts.collect();
            let value = draw(d, names, locals, value);
            d.then(stmts, value)
        }
        E::If(then, other) => {
            let then = draw(d, names, locals, then);
            let other = draw(d, names, locals, other);
            d.either(then, other)
        }
        E::Listed(e) => {
            let value = draw(d, names, locals, e);
            d.some_of(value)
        }
        E::Held(e) => {
            let value = draw(d, names, locals, e);
            let ty = d.ty(value);
            let held = hold(d, names, value);
            d.field(held, "f", ty)
        }
        E::Catch(operand, takes, handler) => {
            let operand = draw(d, names, locals, operand);
            let handler = draw(d, names, locals, handler);
            match takes {
                Takes::All => d.catch(operand, handler),
                Takes::Only(error) => {
                    let pat = super::world::P::Is(names.error(*error));
                    d.arms(operand, vec![(pat, None, handler)])
                }
                Takes::Guarded(error) => {
                    let pat = super::world::P::Is(names.error(*error));
                    let yes = d.yes();
                    d.arms(operand, vec![(pat, Some(yes), handler)])
                }
            }
        }
        E::Run(by, e) => {
            let f = draw(d, names, locals, e);
            let nothing = match by {
                By::Library => return d.run(names.retry, f),
                By::Sudo => return d.sudo_of(f),
                By::AfterCommit => d.hand("held", "after_commit", f),
                By::AfterResponse => d.hand("held", "after_response", f),
            };
            and_one(d, nothing)
        }
        E::Feed(e) => {
            let f = draw(d, names, locals, e);
            d.library(names.feed, &[], vec![ArgValue::Expr(f)], Ty::INT)
        }
        E::Parallel(branches) => {
            let branches = branches.iter().map(|e| draw(d, names, locals, e)).collect();
            let (parallel, one) = (d.parallel(branches), d.int());
            d.then(vec![parallel], one)
        }
        E::Make(body) => d.stream(|d, _| draw(d, names, locals, body)),
        E::Step(named, e) => {
            let (all, one) = (draw(d, names, locals, e), d.int());
            if *named == Named::Itself {
                let args = vec![ArgValue::Expr(all), ArgValue::Expr(one)];
                return d.library(names.take, &[], args, names.stream);
            }
            let take = d.named_entry(names.take, names.takes);
            if *named == Named::Listed {
                let take = d.some_of(take);
                return d.call_value(take, vec![all, one]);
            }
            let (stmt, take) = d.let_("step", take);
            let take = d.local(take);
            let called = d.call_value(take, vec![all, one]);
            d.then(vec![stmt], called)
        }
        E::Merge(one, other) => {
            let parts = [one, other].map(|e| ArgValue::Expr(draw(d, names, locals, e)));
            let stream = d.w.types().stream(Ty::INT);
            d.library(names.merge, &[], parts.to_vec(), stream)
        }
        E::Yield(e) => {
            let value = draw(d, names, locals, e);
            let block = d.thunk(value);
            d.run(names.retry, block)
        }
        E::Read(reads, e) => {
            let all = draw(d, names, locals, e);
            let named = match reads {
                Reads::For => {
                    let read = d.read(all);
                    return and_one(d, read);
                }
                Reads::Collect(Named::Itself) => {
                    let args = vec![ArgValue::Expr(all)];
                    let ty = d.w.types().list(Ty::INT);
                    let read = d.library(names.collect, &[], args, ty);
                    return and_one(d, read);
                }
                Reads::Collect(named) => *named,
                Reads::Drain => {
                    let collect = d.named_entry(names.collect, names.collects);
                    return d.call(names.drain, vec![collect, all]);
                }
            };
            let collect = d.named_entry(names.collect, names.collects);
            if named == Named::Listed {
                let collect = d.some_of(collect);
                let read = d.call_value(collect, vec![all]);
                return and_one(d, read);
            }
            let (stmt, collect) = d.let_("reads", collect);
            let collect = d.local(collect);
            let read = d.call_value(collect, vec![all]);
            let read = and_one(d, read);
            d.then(vec![stmt], read)
        }
        E::Context(n) => d.context(names.contexts[*n]),
    }
}

/// A record that keeps a function.
fn hold(d: &mut Draw<'_>, names: &Names, value: ExprId) -> ExprId {
    let holder = names.holders[usize::from(d.ty(value) != names.thunk)];
    let args = positional(vec![value], ArgParam::Param);
    d.called(holder, Callee::Record(holder), args)
}

// ── What holds of each ─────────────────────────────────────────────────────

/// How often each outcome was met.
#[derive(Debug, Default)]
struct Count {
    /// It refuses, and a run shows it.
    can: usize,
    /// A run refuses on a way that cannot be followed.
    unclear: usize,
    /// It is not clear, and this run does not refuse.
    maybe: usize,
    never: usize,
    /// There was a way that is lost in the text, and nothing refuses there.
    harmless: usize,
    /// Said to refuse, where the run was cut off before that.
    discarded: usize,
}

/// Whether an expression is of some sort.
type Sort = fn(&E) -> bool;

/// The ways of a stream that are easily missed.
const WAYS: [(&str, Sort); 5] = [
    ("read by a function that is handed on", |e| {
        matches!(e, E::Read(Reads::Drain, _))
    }),
    ("read by an element of a list", |e| {
        matches!(e, E::Read(Reads::Collect(Named::Listed), _))
    }),
    ("made of two", |e| matches!(e, E::Merge(..))),
    (
        "yielded by a block",
        |e| matches!(e, E::Read(_, all) if matches!(**all, E::Yield(_))),
    ),
    (
        "made of a parameter or a local",
        |e| matches!(e, E::Make(body) if matches!(&**body, E::CallValue(f, _) if matches!(**f, E::Local(..)))),
    ),
];

fn has(e: &mut E, way: Sort) -> bool {
    way(e) || parts(e).into_iter().any(|part| has(part, way))
}

/// The functions and the top-level `let`s that a tree names, and those that these
/// name, too.
#[derive(Debug, Default)]
struct Reached {
    functions: BTreeSet<usize>,
    tops: BTreeSet<usize>,
    /// Whether `drain` is called.
    drains: bool,
}

impl Reached {
    fn from(source: &Source, asked: Asked) -> Reached {
        let mut reached = Reached::default();
        match asked {
            Asked::Function(f) => reached.function(source, f),
            Asked::Context(n) => reached.tree(source, &source.contexts[n]),
        }
        reached
    }

    fn function(&mut self, source: &Source, f: usize) {
        if self.functions.insert(f) {
            let function = &source.functions[f];
            for default in function.params.iter().filter_map(|p| p.default.as_ref()) {
                self.tree(source, default);
            }
            self.tree(source, &function.body);
        }
    }

    fn tree(&mut self, source: &Source, e: &E) {
        match e {
            E::Call(f, _) | E::Name(f) => self.function(source, *f),
            E::Top(n) if self.tops.insert(*n) => self.tree(source, &source.tops[*n]),
            E::Read(Reads::Drain, _) => self.drains = true,
            _ => {}
        }
        let mut own = e.clone();
        for part in parts(&mut own) {
            self.tree(source, part);
        }
    }
}

/// What is wrong with the place that is named: it has to be a call, a `for` or the
/// value of a default. It stands in the body that was asked about or in something
/// that this one names, by itself or through others. So it is never in another
/// context.
fn misplaced(
    source: &Source,
    (made, names): (&Made, &Names),
    asked: Asked,
    (body, node): (BodyId, Node),
) -> Option<String> {
    let program = &made.program;
    let owner = match program.body(body).owner {
        BodyOwner::Def(def) => def,
        BodyOwner::Site(site) => program.sites()[site].owner,
        BodyOwner::EntryDefault { .. } => return Some("it is in the library".to_owned()),
    };
    let reached = Reached::from(source, asked);
    let of = |all: &[DefId]| all.iter().position(|&def| def == owner);
    let is_near = match (of(&names.functions), of(&names.tops), of(&names.contexts)) {
        (Some(f), ..) => reached.functions.contains(&f),
        (_, Some(n), _) => reached.tops.contains(&n),
        (.., Some(n)) => Asked::Context(n) == asked,
        _ => owner == names.drain && reached.drains,
    };
    if !is_near {
        return Some(format!("{owner:?} is not reached"));
    }
    let Node::Expr(expr) = node else {
        return Some(format!("{node:?} is no expression"));
    };
    let body = program.body(body);
    let is_default = body.kind == BodyKind::Default && expr == body.root;
    let kind = &body.expr(expr).kind;
    let runs = matches!(kind, ExprKind::Call(_) | ExprKind::For { .. });
    (!runs && !is_default).then(|| format!("{kind:?} runs nothing"))
}

/// What is wrong with the answers for a program.
fn fault(source: &Source, count: &mut Count) -> Option<String> {
    let (made, names) = build(source);
    let calls = made.calls();
    let mut refusals = Refusals::new(&calls);
    let functions = (0..source.functions.len()).map(Asked::Function);
    let contexts = (0..source.contexts.len()).map(Asked::Context);
    for asked in functions.chain(contexts) {
        let def = match asked {
            Asked::Function(f) => names.functions[f],
            Asked::Context(n) => names.contexts[n],
        };
        let answer = refusals.of(made.body(def));
        if let Refusal::Unclear { body, node } = answer
            && let Some(found) = misplaced(source, (&made, &names), asked, (body, node))
        {
            return Some(format!("{asked:?} is not clear in a wrong place: {found}"));
        }
        let answer = kind(answer);
        let run = expected(source, asked);
        let best = run.thrown.into_iter().max().flatten();
        let own = match (answer, best) {
            ("can", Some(true)) => &mut count.can,
            ("unclear", Some(false)) => &mut count.unclear,
            ("unclear", None) if run.is_lost || run.is_cut => &mut count.maybe,
            ("-", None) if run.is_lost => &mut count.harmless,
            ("-", None) => &mut count.never,
            ("can", _) if run.is_cut => &mut count.discarded,
            _ => return Some(format!("{asked:?} is {answer:?}, and a run says {run:?}")),
        };
        *own += 1;
    }
    None
}

/// How many programs are run.
const PROGRAMS: u64 = 4_000;

/// What a run lets out is what is said of it, for functions and for contexts.
#[test]
fn a_run_shows_who_refuses() {
    let mut count = Count::default();
    let mut ways = [0; WAYS.len()];
    for seed in 0..PROGRAMS {
        let mut first = source(&mut Random(seed));
        for ((_, way), count) in WAYS.iter().zip(&mut ways) {
            *count += u64::from(roots(&mut first).into_iter().any(|e| has(e, *way)));
        }
        assert!(is_whole(&first), "seed {seed}: {first:?}");
        if fault(&first, &mut count).is_some() {
            let again = |source: &Source| fault(source, &mut Count::default());
            let (source, found) = smallest(first, &again);
            let mut text = String::new();
            for (n, function) in source.functions.iter().enumerate() {
                writeln!(text, "f{n}: {function:?}").expect("text can be written");
            }
            for (n, body) in source.contexts.iter().enumerate() {
                writeln!(text, "context {n}: {body:?}").expect("text can be written");
            }
            for (n, body) in source.tops.iter().enumerate() {
                writeln!(text, "top {n}: {body:?}").expect("text can be written");
            }
            panic!("seed {seed}:\n{text}{found}");
        }
    }
    eprintln!("{count:?}, {ways:?}");
    for ((name, _), count) in WAYS.iter().zip(ways) {
        assert!(count > PROGRAMS / 50, "{name}: {count} of {PROGRAMS}");
    }
    let Count {
        can,
        unclear,
        maybe,
        never,
        harmless,
        discarded,
    } = count;
    let all = can + unclear + maybe + never + harmless + discarded;
    for (name, one) in [
        ("can", can),
        ("unclear", unclear),
        ("maybe", maybe),
        ("never", never),
        ("harmless", harmless),
    ] {
        assert!(one > all / 50, "{name}: {one} of {all}");
    }
    assert!(
        discarded < all / 100,
        "{discarded} of {all} were not judged"
    );
}
