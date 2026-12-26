//! What small programs throw, by plain repetition over their own trees.
//!
//! Nothing here comes from the code under test, nor from `calls`: the trees, the
//! sets and the rules are written anew, by the shortest way to say each of them.
//! It is as slow as that is.

use std::collections::BTreeSet;

/// An error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Error {
    /// One of the program.
    Own(usize),
    Forbidden,
    Invalid,
    Overflow,
    Upstream,
    /// Nobody knows which.
    Any,
}

pub(super) type Set = BTreeSet<Error>;

/// An expression. Its value is a number or a stream of numbers.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum E {
    /// `1`.
    One,
    /// `calm()`: a stream that throws nothing.
    Calm,
    Call(usize),
    Context(usize),
    /// `T.count()`.
    Count(usize),
    /// `T.insert(…)`.
    Insert(usize),
    /// `{ for rows in T.batches(1) { }; 1 }`.
    RowsNow(usize),
    /// `{ let s = T.batches(1); after_response { for rows in s { }; 1 }; 1 }`.
    RowsLater(usize),
    /// Two entries of the library that throw: one yields a number, one a stream.
    Open,
    Watch,
    /// `[f][0]()`.
    CallValue(usize),
    Block(Vec<S>, Box<E>),
    Catch(Box<E>, H),
    /// `by(() => …)`.
    Run(By, Box<E>),
    /// `by(f)`.
    RunName(By, usize),
    /// `stream(int) { out => … }`.
    Make(Box<E>),
    /// `{ let unused = ….collect(); 1 }`.
    Collect(Box<E>),
}

/// Who runs what it is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum By {
    Library,
    Sudo,
    Program,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum S {
    /// `let unused = …`.
    Do(E),
    Throw(Error),
    /// `require true`, which throws this: without `else`, with a message, or with
    /// an error.
    Require(Error),
    Defer(E),
    /// `let unused = f`.
    Name(usize),
    /// `let unused = () => …`.
    Keep(E),
    /// `after_commit(() => …)`.
    After(E),
    /// `after_commit(f)`, for one that yields a number.
    AfterName(usize),
    Parallel(Vec<E>),
    /// `var s = …`, a stream.
    Var(E),
    /// `s = …` for one of those that can be seen, counted round. There is one
    /// ([`Source::tidy`]), and so for the next ones.
    Set(usize, E),
    /// `let to = takes`: a function that takes a stream.
    Taker,
    /// `let unused = to(…)`.
    Give(usize, E),
    /// `let unused = to`.
    Mention(usize),
    /// `return …`, a value like that of the body.
    Return(E),
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum H {
    All(Box<E>),
    /// A guard is `f() == 1`.
    Arms(Vec<(Pat, Option<usize>, E)>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pat {
    Wildcard,
    Name,
    Is(Error),
    /// `E(n: _)` and `E(n: name)`.
    Bound(Error, bool),
    /// `E(n: 1)`.
    Literal(Error),
    Either(Error, Error),
    Fault,
    Refused,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Function {
    pub(super) is_stream: bool,
    pub(super) body: E,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Source {
    pub(super) errors: usize,
    pub(super) functions: Vec<Function>,
    /// They are numbers.
    pub(super) contexts: Vec<E>,
    /// The conditions of the policies of each table: who reads, and who inserts,
    /// if there is one for that.
    pub(super) tables: Vec<(E, Option<E>)>,
    /// `test { let unused = … }`.
    pub(super) test: E,
}

/// One of the bodies of a program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Which {
    Function(usize),
    Context(usize),
    Read(usize),
    Create(usize),
    Test,
}

impl Source {
    pub(super) fn bodies(&self) -> Vec<(Which, &E)> {
        let functions = self.functions.iter().enumerate();
        let mut all: Vec<_> = functions
            .map(|(n, f)| (Which::Function(n), &f.body))
            .collect();
        let contexts = self.contexts.iter().enumerate();
        all.extend(contexts.map(|(n, body)| (Which::Context(n), body)));
        for (n, (read, create)) in self.tables.iter().enumerate() {
            all.push((Which::Read(n), read));
            all.extend(create.iter().map(|body| (Which::Create(n), body)));
        }
        all.push((Which::Test, &self.test));
        all
    }

    /// Leaves out each statement about a name where none can be seen.
    pub(super) fn tidy(mut self) -> Source {
        let functions = self.functions.iter_mut().map(|f| &mut f.body);
        let tables = self.tables.iter_mut();
        let policies = tables.flat_map(|(read, create)| std::iter::once(read).chain(create));
        for body in functions.chain(&mut self.contexts).chain(policies) {
            tidy(body, Seen::default());
        }
        tidy(&mut self.test, Seen::default());
        self
    }

    pub(super) fn is_stream(&self, e: &E) -> bool {
        match e {
            E::Calm | E::Watch | E::Make(_) => true,
            E::Call(f) | E::RunName(_, f) => self.functions[*f].is_stream,
            E::Block(_, value) => self.is_stream(value),
            E::Catch(operand, _) => self.is_stream(operand),
            E::Run(_, body) => self.is_stream(body),
            E::One
            | E::Context(_)
            | E::Count(_)
            | E::Insert(_)
            | E::RowsNow(_)
            | E::RowsLater(_)
            | E::Open
            | E::CallValue(_)
            | E::Collect(_) => false,
        }
    }
}

/// The names that can be seen, of the two sorts.
#[derive(Clone, Copy, Default)]
struct Seen {
    vars: usize,
    takers: usize,
}

fn tidy(e: &mut E, mut seen: Seen) {
    match e {
        E::Block(stmts, value) => {
            stmts.retain_mut(|stmt| {
                match stmt {
                    S::Set(..) if seen.vars == 0 => return false,
                    S::Give(..) | S::Mention(_) if seen.takers == 0 => return false,
                    S::Parallel(all) => all.iter_mut().for_each(|e| tidy(e, seen)),
                    _ => {
                        if let Some(e) = stmt.expr_mut() {
                            tidy(e, seen);
                        }
                    }
                }
                seen.vars += usize::from(matches!(stmt, S::Var(_)));
                seen.takers += usize::from(matches!(stmt, S::Taker));
                true
            });
            tidy(value, seen);
        }
        E::Catch(operand, handler) => {
            tidy(operand, seen);
            match handler {
                H::All(body) => tidy(body, seen),
                H::Arms(arms) => arms.iter_mut().for_each(|(.., e)| tidy(e, seen)),
            }
        }
        E::Run(_, e) | E::Make(e) | E::Collect(e) => tidy(e, seen),
        _ => {}
    }
}

impl S {
    /// The expression of a statement that has one.
    pub(super) fn expr_mut(&mut self) -> Option<&mut E> {
        match self {
            S::Do(e)
            | S::Defer(e)
            | S::Keep(e)
            | S::After(e)
            | S::Var(e)
            | S::Set(_, e)
            | S::Give(_, e)
            | S::Return(e) => Some(e),
            _ => None,
        }
    }
}

// ── The sets ───────────────────────────────────────────────────────────────

/// What a unit throws: by itself, by policies that a `sudo` around it switches
/// off, by policies that nothing switches off, and to who reads a stream.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Four {
    own: Set,
    first: Set,
    second: Set,
    later: Set,
}

fn union(sets: &[&Set]) -> Set {
    sets.iter().copied().flatten().copied().collect()
}

impl Four {
    pub(super) fn all(&self) -> Set {
        union(&[&self.own, &self.first, &self.second, &self.later])
    }

    fn add(&mut self, other: &Four) {
        self.own.extend(&other.own);
        self.first.extend(&other.first);
        self.second.extend(&other.second);
        self.later.extend(&other.later);
    }

    /// As it comes out where policies are on, or off.
    fn seen(&self, is_off: bool) -> Four {
        let mut seen = self.clone();
        if is_off {
            seen.first.clear();
        }
        seen
    }

    /// As it comes out of something that may run at any time.
    fn exposed(&self) -> Four {
        Four {
            own: self.own.clone(),
            first: Set::new(),
            second: union(&[&self.first, &self.second]),
            later: self.later.clone(),
        }
    }
}

/// The sets of a body, and of its lambdas in the order in which they end.
pub(super) type Found = Vec<(Which, Four, Vec<Four>)>;

/// Repeats until nothing changes.
pub(super) fn sets(source: &Source) -> Found {
    let mut found: Found = source
        .bodies()
        .into_iter()
        .map(|(which, _)| (which, Four::default(), Vec::new()))
        .collect();
    loop {
        let round = Round {
            source,
            before: &found,
            of_values: of_values(source, &found),
        };
        let bodies = source.bodies().into_iter();
        let next: Found = bodies
            .map(|(which, body)| round.body(which, body))
            .collect();
        if next == found {
            return found;
        }
        found = next;
    }
}

/// What a value of the type `() -> int` may throw: any function of that type
/// that is named somewhere, and any lambda.
fn of_values(source: &Source, found: &Found) -> Four {
    let mut named = BTreeSet::new();
    let mut all = Four::default();
    for ((_, body), (_, _, lambdas)) in source.bodies().iter().zip(found) {
        let mut lambdas = lambdas.iter();
        each_function_value(source, body, &mut |value| match value {
            Value::Name(f) => {
                named.insert(f);
            }
            Value::Lambda(is_value) => {
                if let Some(set) = lambdas.next()
                    && is_value
                {
                    all.add(set);
                }
            }
        });
    }
    for (which, set, _) in found {
        if let Which::Function(f) = which
            && named.contains(f)
        {
            all.add(set);
        }
    }
    all
}

enum Value {
    /// A function that yields a number.
    Name(usize),
    /// A lambda ends here, and whether it is a value of the type.
    Lambda(bool),
}

/// Goes over the functions that a tree has as values.
fn each_function_value(source: &Source, e: &E, f: &mut dyn FnMut(Value)) {
    let name = |n: usize, f: &mut dyn FnMut(Value)| {
        if !source.functions[n].is_stream {
            f(Value::Name(n));
        }
    };
    match e {
        E::CallValue(n) | E::RunName(_, n) => name(*n, f),
        E::RowsLater(_) => f(Value::Lambda(true)),
        E::Block(stmts, value) => {
            for stmt in stmts {
                match stmt {
                    S::Name(n) | S::AfterName(n) => name(*n, f),
                    S::Parallel(branches) => {
                        for branch in branches {
                            each_function_value(source, branch, f);
                        }
                        // They are no values.
                        branches.iter().for_each(|_| f(Value::Lambda(false)));
                    }
                    S::Keep(e) | S::After(e) => {
                        each_function_value(source, e, f);
                        f(Value::Lambda(true));
                    }
                    S::Do(e)
                    | S::Defer(e)
                    | S::Var(e)
                    | S::Set(_, e)
                    | S::Give(_, e)
                    | S::Return(e) => each_function_value(source, e, f),
                    S::Throw(_) | S::Require(_) | S::Taker | S::Mention(_) => {}
                }
            }
            each_function_value(source, value, f);
        }
        E::Catch(operand, handler) => {
            each_function_value(source, operand, f);
            for (_, body) in handler.parts() {
                each_function_value(source, body, f);
            }
        }
        E::Run(_, body) => {
            each_function_value(source, body, f);
            f(Value::Lambda(!source.is_stream(body)));
        }
        E::Make(body) => {
            each_function_value(source, body, f);
            f(Value::Lambda(false));
        }
        E::Collect(e) => each_function_value(source, e, f),
        E::One
        | E::Calm
        | E::Call(_)
        | E::Context(_)
        | E::Count(_)
        | E::Insert(_)
        | E::RowsNow(_)
        | E::Open
        | E::Watch => {}
    }
}

impl H {
    /// What comes after the operand: each guard with the body of its arm.
    fn parts(&self) -> Vec<(Option<usize>, &E)> {
        match self {
            H::All(body) => vec![(None, body)],
            H::Arms(arms) => arms.iter().map(|(_, guard, e)| (*guard, e)).collect(),
        }
    }

    /// Takes away what it handles.
    fn take(&self, from: &mut Set) {
        let H::Arms(arms) = self else {
            from.clear();
            return;
        };
        for (pat, guard, _) in arms {
            match pat {
                _ if guard.is_some() => {}
                Pat::Wildcard | Pat::Name => from.clear(),
                Pat::Is(error) | Pat::Bound(error, _) => {
                    from.remove(error);
                }
                Pat::Literal(_) | Pat::Either(..) | Pat::Fault | Pat::Refused => {}
            }
        }
    }
}

struct Round<'s> {
    source: &'s Source,
    before: &'s Found,
    of_values: Four,
}

/// A unit that is being read.
struct Unit {
    is_off: bool,
    /// In the condition of a policy no other one applies.
    is_policy: bool,
    deferred: Four,
}

impl<'s> Round<'s> {
    fn body(&self, which: Which, body: &E) -> (Which, Four, Vec<Four>) {
        let mut lambdas = Vec::new();
        let mut unit = Unit {
            is_off: which == Which::Test,
            is_policy: matches!(which, Which::Read(_) | Which::Create(_)),
            deferred: Four::default(),
        };
        let mut set = self.expr(body, &mut unit, Seen::default(), &mut lambdas);
        set.add(&unit.deferred);
        (which, set, lambdas)
    }

    fn known(&self, which: Which) -> Four {
        let mut all = self.before.iter();
        let found = all.find(|(it, ..)| *it == which);
        found.map(|(_, set, _)| set.clone()).unwrap_or_default()
    }

    fn lambda(
        &self,
        e: &E,
        is_off: bool,
        around: &Unit,
        seen: Seen,
        lambdas: &mut Vec<Four>,
    ) -> Four {
        let mut unit = Unit {
            is_off,
            is_policy: around.is_policy,
            deferred: Four::default(),
        };
        let mut set = self.expr(e, &mut unit, seen, lambdas);
        set.add(&unit.deferred);
        lambdas.push(set.clone());
        set
    }

    /// Who runs a function, and what of it comes out: `is_stream` says whether
    /// that yields one.
    fn run(by: By, is_stream: bool, set: &Four, is_off: bool) -> Four {
        match by {
            By::Library => set.seen(is_off),
            By::Sudo if !is_stream => set.seen(true),
            By::Sudo | By::Program => set.exposed(),
        }
    }

    fn expr(&self, e: &E, unit: &mut Unit, mut seen: Seen, lambdas: &mut Vec<Four>) -> Four {
        let mut out = Four::default();
        let meets = |which| match unit.is_policy {
            true => Set::new(),
            false => self.known(which).all(),
        };
        match e {
            E::One | E::Calm => {}
            E::Call(f) => out = self.known(Which::Function(*f)).seen(unit.is_off),
            E::Context(n) => out = self.known(Which::Context(*n)).seen(unit.is_off),
            E::Count(table) | E::RowsNow(table) => {
                if !unit.is_off {
                    out.first = meets(Which::Read(*table));
                }
            }
            E::Insert(table) => {
                // Without a policy of its own, who may read may insert (§21.1(1)).
                let policy = match self.source.tables[*table].1 {
                    Some(_) => Which::Create(*table),
                    None => Which::Read(*table),
                };
                if !unit.is_off && !unit.is_policy {
                    out.first = meets(policy);
                    out.first.insert(Error::Forbidden);
                }
            }
            E::RowsLater(table) => {
                out.later = meets(Which::Read(*table));
                lambdas.push(Four::default());
            }
            E::Open => out.own = [Error::Invalid, Error::Overflow].into(),
            E::Watch => {
                out.own = [Error::Invalid].into();
                out.later = [Error::Overflow, Error::Upstream].into();
            }
            E::CallValue(f) => {
                out = self.known(Which::Function(*f)).exposed();
                out.add(&self.of_values.seen(unit.is_off));
            }
            E::Block(stmts, value) => {
                for stmt in stmts {
                    out.add(&self.stmt(stmt, unit, &mut seen, lambdas));
                }
                out.add(&self.expr(value, unit, seen, lambdas));
            }
            E::Catch(operand, handler) => {
                out = self.expr(operand, unit, seen, lambdas);
                handler.take(&mut out.own);
                handler.take(&mut out.first);
                handler.take(&mut out.second);
                let outside = Outside {
                    source: self.source,
                    vars: vec![true; seen.vars],
                    takers: vec![true; seen.takers],
                    is_lambda: false,
                };
                if !self.source.is_stream(operand) && !outside.expr(operand) {
                    handler.take(&mut out.later);
                }
                for (guard, body) in handler.parts() {
                    if let Some(f) = guard {
                        out.add(&self.known(Which::Function(f)).seen(unit.is_off));
                    }
                    out.add(&self.expr(body, unit, seen, lambdas));
                }
            }
            E::Run(by, body) => {
                let is_stream = self.source.is_stream(body);
                let is_off = match by {
                    By::Library => unit.is_off,
                    By::Sudo => !is_stream,
                    By::Program => false,
                };
                let set = self.lambda(body, is_off, unit, seen, lambdas);
                out = Round::run(*by, is_stream, &set, unit.is_off);
            }
            E::RunName(by, f) => {
                let is_stream = self.source.functions[*f].is_stream;
                let set = self.known(Which::Function(*f));
                out = Round::run(*by, is_stream, &set, unit.is_off);
            }
            E::Make(body) => out.later = self.lambda(body, false, unit, seen, lambdas).all(),
            E::Collect(e) => out = self.expr(e, unit, seen, lambdas),
        }
        out
    }

    fn stmt(&self, stmt: &S, unit: &mut Unit, seen: &mut Seen, lambdas: &mut Vec<Four>) -> Four {
        let mut out = Four::default();
        match stmt {
            S::Do(e) | S::Return(e) | S::Set(_, e) | S::Give(_, e) => {
                out = self.expr(e, unit, *seen, lambdas);
            }
            S::Throw(error) | S::Require(error) => {
                out.own.insert(*error);
            }
            S::Defer(e) => {
                let set = self.expr(e, unit, *seen, lambdas);
                unit.deferred.add(&set);
            }
            S::Name(f) => out = self.known(Which::Function(*f)).exposed(),
            S::Keep(e) => out = self.lambda(e, false, unit, *seen, lambdas).exposed(),
            S::After(e) => {
                self.lambda(e, false, unit, *seen, lambdas);
            }
            S::Parallel(branches) => {
                let mut ends = Vec::new();
                for branch in branches {
                    let set = self.lambda(branch, unit.is_off, unit, *seen, lambdas);
                    out.add(&set.seen(unit.is_off));
                    // The branches get their numbers when all are written.
                    ends.extend(lambdas.pop());
                }
                lambdas.extend(ends);
            }
            S::Var(e) => {
                out = self.expr(e, unit, *seen, lambdas);
                seen.vars += 1;
            }
            S::Taker => seen.takers += 1,
            S::Mention(_) | S::AfterName(_) => {}
        }
        out
    }
}

/// Asks of the operand of a `catch`, beside its own type, whether a stream may
/// leave it.
#[derive(Clone)]
struct Outside<'s> {
    source: &'s Source,
    /// Whether each name that can be seen is declared outside.
    vars: Vec<bool>,
    takers: Vec<bool>,
    is_lambda: bool,
}

impl Outside<'_> {
    fn lambda(&self, e: &E) -> bool {
        let mut inside = self.clone();
        inside.is_lambda = true;
        inside.expr(e)
    }

    fn expr(&self, e: &E) -> bool {
        match e {
            E::Block(stmts, value) => {
                let mut inside = self.clone();
                stmts.iter().any(|stmt| inside.stmt(stmt)) || inside.expr(value)
            }
            E::Catch(operand, handler) => {
                let mut parts = handler.parts().into_iter();
                self.expr(operand) || parts.any(|(_, body)| self.expr(body))
            }
            E::Run(_, body) | E::Make(body) => self.lambda(body),
            E::Collect(e) => self.expr(e),
            _ => false,
        }
    }

    fn stmt(&mut self, stmt: &S) -> bool {
        let is_outside = |names: &[bool], n: usize| names[n % names.len()];
        match stmt {
            S::Do(e) => self.expr(e),
            S::Return(e) => self.source.is_stream(e) || self.expr(e),
            S::Defer(e) => !self.is_lambda || self.expr(e),
            S::Keep(e) | S::After(e) => self.lambda(e),
            S::Parallel(branches) => branches.iter().any(|branch| self.lambda(branch)),
            S::Var(e) => {
                let leaves = self.expr(e);
                self.vars.push(false);
                leaves
            }
            S::Set(n, e) => is_outside(&self.vars, *n) || self.expr(e),
            S::Taker => {
                self.takers.push(false);
                false
            }
            S::Give(n, e) => is_outside(&self.takers, *n) || self.expr(e),
            S::Mention(n) => is_outside(&self.takers, *n),
            S::Throw(_) | S::Require(_) | S::Name(_) | S::AfterName(_) => false,
        }
    }
}

// ── What is written ────────────────────────────────────────────────────────

/// The errors that a function or a context has written down, by repetition for
/// this one alone.
pub(super) fn written(source: &Source, asked: Which) -> Set {
    let followed: Vec<(Which, &E)> = source
        .bodies()
        .into_iter()
        .filter(|(which, _)| matches!(which, Which::Function(_)) || *which == asked)
        .collect();
    let mut found: Vec<(Which, Set)> = Vec::new();
    loop {
        let own = Written {
            source,
            found: &found,
        };
        let next: Vec<(Which, Set)> = followed
            .iter()
            .map(|&(which, body)| (which, own.unit(body)))
            .collect();
        if next == found {
            let own = found.into_iter().find(|(which, _)| *which == asked);
            return own.expect("it is followed").1;
        }
        found = next;
    }
}

struct Written<'s> {
    source: &'s Source,
    found: &'s [(Which, Set)],
}

impl Written<'_> {
    fn known(&self, which: Which) -> Set {
        let found = self.found.iter().find(|(it, _)| *it == which);
        found.map(|(_, set)| set.clone()).unwrap_or_default()
    }

    fn unit(&self, e: &E) -> Set {
        let mut deferred = Set::new();
        let mut set = self.expr(e, &mut deferred);
        set.append(&mut deferred);
        set
    }

    fn expr(&self, e: &E, deferred: &mut Set) -> Set {
        match e {
            E::Call(f) => self.known(Which::Function(*f)),
            E::Context(n) => self.known(Which::Context(*n)),
            E::Block(stmts, value) => {
                let mut set = Set::new();
                for stmt in stmts {
                    set.append(&mut self.stmt(stmt, deferred));
                }
                set.append(&mut self.expr(value, deferred));
                set
            }
            E::Catch(operand, handler) => {
                let mut set = self.expr(operand, deferred);
                handler.take(&mut set);
                for (guard, body) in handler.parts() {
                    set.extend(guard.iter().flat_map(|f| self.known(Which::Function(*f))));
                    set.append(&mut self.expr(body, deferred));
                }
                set
            }
            E::Run(_, body) => self.unit(body),
            E::RunName(by, f) => {
                let is_stream = self.source.functions[*f].is_stream;
                match by {
                    By::Library => self.known(Which::Function(*f)),
                    By::Sudo if !is_stream => self.known(Which::Function(*f)),
                    By::Sudo | By::Program => Set::new(),
                }
            }
            E::Collect(e) => self.expr(e, deferred),
            _ => Set::new(),
        }
    }

    fn stmt(&self, stmt: &S, deferred: &mut Set) -> Set {
        match stmt {
            S::Throw(Error::Any) | S::Require(Error::Any) => Set::new(),
            S::Throw(error) | S::Require(error) => [*error].into(),
            S::Do(e) | S::Return(e) | S::Var(e) | S::Set(_, e) | S::Give(_, e) => {
                self.expr(e, deferred)
            }
            S::Defer(e) => {
                let mut set = self.expr(e, deferred);
                deferred.append(&mut set);
                Set::new()
            }
            S::Parallel(branches) => branches.iter().flat_map(|e| self.unit(e)).collect(),
            S::Taker | S::Mention(_) | S::Name(_) | S::Keep(_) | S::After(_) | S::AfterName(_) => {
                Set::new()
            }
        }
    }
}
