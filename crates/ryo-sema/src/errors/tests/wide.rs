//! Programs by chance in the words of the checked program itself: values of
//! more types than those of [`random`](super::random), so that a stream or a
//! function goes through records, lists, parameters, function values, results
//! of routes, and whatever else an expression can stand in.
//!
//! What is expected is not told: [`fold`](super::fold) reads the same program and
//! has to find the same sets. The seeds are fixed, and a failure names its own.

use super::fold::fold_requires;
use super::random::Random;
use super::refusals::kind;
use super::rules::agree;
use super::world::{Draw, Has, Made, P, Tabled, World, col, positional};
use crate::calls::{Gaps, Order};
use crate::errors::check_bare_requires;
use crate::hir::{
    ArgParam, ArgValue, Arm, BodyId, BodyKind, Callee, ContextRef, ExprId, ExprKind, Handler,
    LocalId, Node, Otherwise, PatKind, ResultConversion, ResultRow, SiteKind, StmtId, StmtKind,
    Verb, WalkEvent,
};
use crate::ty::{DeclKind, DefId, EntryRef, Field, ParamForm, PolicyAction, Ty, TypeRef};
use ryo_base::{Diagnostic, Span, TextRange};
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

/// The types that a value has here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum K {
    Int,
    /// `stream<int>`.
    Stream,
    /// `() -> int`.
    Thunk,
    /// `() -> stream<int>`.
    Maker,
    /// `(stream<int>) -> int`.
    Taker,
    /// `{ s: stream<int>, f: () -> int }`, declared.
    Pair,
    /// `list<stream<int>>`.
    Many,
    /// `Response`.
    Answer,
}

const ALL: [K; 7] = [
    K::Int,
    K::Stream,
    K::Thunk,
    K::Maker,
    K::Taker,
    K::Pair,
    K::Many,
];

/// What the bodies name.
struct Names {
    errors: Vec<DefId>,
    library: Vec<DefId>,
    /// The first error by another name.
    alias: Ty,
    any: Ty,
    /// With what they take and what they yield.
    functions: Vec<(DefId, Vec<K>, K)>,
    contexts: Vec<DefId>,
    jobs: Vec<DefId>,
    clients: [DefId; 2],
    tables: Vec<Tabled>,
    open: EntryRef,
    watch: EntryRef,
    run_all: EntryRef,
    retry: EntryRef,
    map: EntryRef,
    push: EntryRef,
    types: [Ty; 8],
}

impl Names {
    fn ty(&self, k: K) -> Ty {
        self.types[k as usize]
    }
}

/// A program in which an expression is refused so often. 0: never.
fn program(random: &mut Random, wrong_once_in: usize) -> Made {
    drawn(random, wrong_once_in, true).0
}

/// The same, and whether the results of its routes are converted is said. Also
/// returns the types `Response` and `stream<int>`.
fn drawn(random: &mut Random, wrong_once_in: usize, is_converted: bool) -> (Made, [Ty; 2]) {
    let mut w = World::with_room(4_000);
    let library = ["Forbidden", "Invalid", "Overflow", "Upstream", "Conflict"];
    let library = library.map(|name| w.lib(name));
    let n = w.field("n", Ty::INT);
    let errors: Vec<DefId> = (0..3)
        .map(|i| w.error_with(&format!("E{i}"), &[n]))
        .collect();
    let own = w.types().declared(errors[0], &[]);
    let alias = w.alias("Alias", own);
    let any = w.lib_ty("Error", &[]);
    let stream = w.types().stream(Ty::INT);
    let thunk = w.types().function(&[], Ty::INT);
    let maker = w.types().function(&[], stream);
    let taker = w.types().function(&[stream], Ty::INT);
    let pair = [w.field("s", stream), w.field("f", thunk)];
    let pair = w.record("Pair", &pair);
    let many = w.types().list(stream);
    let answer = w.lib_ty("Response", &[]);
    let types = [Ty::INT, stream, thunk, maker, taker, pair, many, answer];
    let [_, invalid, overflow, upstream, _] = library;
    let open = w.plain("std.db", "open", &[invalid, overflow], &[], Ty::INT);
    let thrown = [invalid, overflow, upstream];
    let watch = w.plain("std.watch", "watch", &thrown, &[], stream);
    let run_all = w.plain("std.jobs", "run_all", &[], &[], Ty::INT);
    let retry = w.runner("app", "retry");
    let map = w.entry("streams", "map", &[], &["T"], |w, own| {
        let (all, step) = (w.types().stream(own[0]), w.types().function(own, own[0]));
        (vec![ParamForm::Value(all), ParamForm::Value(step)], all)
    });
    let push = w.entry("coll", "push", &[], &["T"], |w, own| {
        let list = w.types().list(own[0]);
        let forms = vec![ParamForm::Updated(list), ParamForm::Value(own[0])];
        (forms, Ty::VOID)
    });
    let mut tables: Vec<Tabled> = Vec::new();
    for i in 0..random.below(4) {
        let policies: &[PolicyAction] = [
            &[][..],
            &[PolicyAction::Read],
            &[PolicyAction::Read, PolicyAction::Create],
            &[PolicyAction::Write],
        ][random.below(4)];
        let has = Has {
            policies,
            invariants: usize::from(random.once_in(4)),
            ..Has::default()
        };
        let mut columns = vec![col("n", Ty::INT)];
        columns[0].is_unique = random.once_in(3);
        if random.once_in(3) {
            columns.push(col("text", Ty::STR));
        }
        if let Some(to) = tables.last()
            && random.once_in(2)
        {
            let mut of = col("of", to.row);
            of.cascades = random.once_in(2);
            columns.push(of);
        }
        tables.push(w.table(&format!("T{i}"), &columns, has));
    }
    let clients = [w.client(Ty::INT), w.client(stream)];
    let contexts: Vec<DefId> = (0..random.below(3))
        .map(|i| {
            let def = w.define(&format!("c{i}"));
            w.context_header(def, Ty::INT);
            def
        })
        .collect();
    let takes = [K::Thunk, K::Stream, K::Maker, K::Taker, K::Pair];
    let functions = (0..2 + random.below(5)).map(|i| {
        let def = w.define(&format!("f{i}"));
        let count = [0, 0, 0, 1, 1, 2][random.below(6)];
        let params: Vec<K> = (0..count).map(|_| takes[random.below(5)]).collect();
        let result = match random.below(3) {
            0 => K::Int,
            1 => K::Stream,
            _ => ALL[random.below(ALL.len())],
        };
        let own: Vec<_> = params.iter().map(|&k| ("p", types[k as usize])).collect();
        w.header(def, &own, &[], types[result as usize]);
        (def, params, result)
    });
    let functions = functions.collect();
    let mut names = Names {
        errors,
        library: library.to_vec(),
        alias,
        any,
        functions,
        contexts,
        jobs: Vec::new(),
        clients,
        tables,
        open,
        watch,
        run_all,
        retry,
        map,
        push,
        types,
    };
    let mut place = 1_000;
    let mut draw = |d: &mut Draw<'_>, params: &[K], result: Option<K>, returns: bool| {
        let locals = d.params.iter().zip(params).map(|(&local, &k)| Local {
            local,
            k,
            is_var: false,
        });
        let locals = locals.collect();
        let mut maker = Maker {
            names: &names,
            random,
            locals,
            left: 14,
            returns: returns.then_some(result),
            wrong_once_in,
            is_converted,
            place: &mut place,
            d,
        };
        match result {
            Some(k) => maker.expr(k),
            None => {
                let mut stmts = maker.stmts();
                // No block ends with an expression that is a statement.
                let one = maker.d.int();
                stmts.push(maker.d.stmt(one));
                maker.d.block(stmts, None)
            }
        }
    };
    let mut jobs = Vec::new();
    for i in 0..2 {
        jobs.push(w.job(&format!("j{i}"), |d| draw(d, &[], None, false)));
    }
    for i in 0..names.functions.len() {
        let (def, params, result) = names.functions[i].clone();
        let own: Vec<_> = params.iter().map(|&k| ("p", names.ty(k))).collect();
        w.function_at(def, &own, names.ty(result), |d| {
            draw(d, &params, Some(result), true)
        });
    }
    for &context in &names.contexts {
        w.context_at(context, Ty::INT, |d| draw(d, &[], Some(K::Int), true));
    }
    for table in &names.tables {
        for n in 0..table.policies.len() {
            w.policy(table, n, |d| {
                d.params.clear();
                let value = draw(d, &[], Some(K::Int), false);
                let (stmt, yes) = (d.stmt(value), d.yes());
                d.then(vec![stmt], yes)
            });
        }
    }
    w.test(|d| draw(d, &[], None, false));
    for k in [K::Answer, K::Stream] {
        w.route_of(names.ty(k), |d| {
            // Results of unlike types can only be returned once they are converted.
            let root = draw(d, &[], Some(k), is_converted || k == K::Stream);
            if d.ty(root) == names.ty(k) {
                return root;
            }
            let other = match d.ty(root) == Ty::INT {
                true => d.stream(|d, _| d.int()),
                false => d.int(),
            };
            let kind = ExprKind::If {
                cond: d.yes(),
                then: root,
                otherwise: Some(other),
            };
            d.expr(names.ty(k), kind)
        });
    }
    let row = names.tables.first().map(|table| table.row);
    for ty in [Some(Ty::INT), row].into_iter().flatten() {
        w.route(Verb::Get, &[], &[("p", ty)], |d| {
            d.params.clear();
            draw(d, &[], Some(K::Int), true)
        });
    }
    names.jobs = jobs;
    w.function("runs_job", &[], Ty::VOID, |d| d.call(names.jobs[0], vec![]));
    (w.finish(), [answer, stream])
}

#[derive(Clone, Copy)]
struct Local {
    local: LocalId,
    k: K,
    is_var: bool,
}

/// Draws one body.
struct Maker<'d, 'w, 'n, 'r> {
    names: &'n Names,
    random: &'r mut Random,
    d: &'d mut Draw<'w>,
    /// Those that can be seen.
    locals: Vec<Local>,
    /// How many more expressions may have others in them.
    left: usize,
    /// Of a body that may `return`: what.
    returns: Option<Option<K>>,
    /// How often an expression was refused. 0: never.
    wrong_once_in: usize,
    /// Whether a result of a route has become a `Response`.
    is_converted: bool,
    /// Where the last `require` stands.
    place: &'r mut u32,
}

impl Maker<'_, '_, '_, '_> {
    fn local(&mut self, k: K, is_var: bool) -> Option<LocalId> {
        let own = self.locals.iter();
        let own: Vec<LocalId> = own
            .filter(|local| local.k == k && (local.is_var || !is_var))
            .map(|local| local.local)
            .collect();
        (!own.is_empty()).then(|| own[self.random.below(own.len())])
    }

    /// A function that yields this and takes no parameter, if one is wanted.
    fn function(&mut self, k: K, is_bare: bool) -> Option<(DefId, Vec<K>)> {
        let own = self.names.functions.iter();
        let own: Vec<_> = own
            .filter(|(_, params, result)| *result == k && (params.is_empty() || !is_bare))
            .collect();
        (!own.is_empty()).then(|| {
            let (def, params, _) = own[self.random.below(own.len())];
            (*def, params.clone())
        })
    }

    fn table(&mut self) -> Option<usize> {
        let count = self.names.tables.len();
        (count > 0).then(|| self.random.below(count))
    }

    /// What ends in one step.
    fn leaf(&mut self, k: K) -> ExprId {
        if let Some(local) = self.local(k, false)
            && self.random.once_in(2)
        {
            return self.d.local(local);
        }
        if let Some((def, _)) = self.function(k, true)
            && self.random.once_in(2)
        {
            return self.d.call(def, vec![]);
        }
        let names = self.names;
        match k {
            K::Int => {
                let context = names.contexts.first().copied();
                match (self.random.below(8), context, self.table()) {
                    (0 | 1, Some(context), _) => self.d.context(context),
                    (2 | 3, _, Some(table)) => self.d.count(&names.tables[table]),
                    (4, ..) => self.d.library(names.open, &[], vec![], Ty::INT),
                    (5, ..) => self.d.call(names.clients[0], vec![]),
                    (6, ..) if self.random.once_in(4) => {
                        self.d.library(names.run_all, &[], vec![], Ty::INT)
                    }
                    _ => self.d.int(),
                }
            }
            K::Stream => match self.random.below(4) {
                0 => self.d.call(names.clients[1], vec![]),
                1 => self.d.library(names.watch, &[], vec![], names.ty(k)),
                _ => self.d.stream(|d, _| d.int()),
            },
            K::Thunk => {
                let named = self.function(K::Int, true);
                match named {
                    Some((def, _)) => self.d.named(def),
                    None if self.random.once_in(2) => self.d.named(names.clients[0]),
                    None => {
                        let one = self.d.int();
                        self.d.thunk(one)
                    }
                }
            }
            K::Maker => match self.function(K::Stream, true) {
                Some((def, _)) => self.d.named(def),
                None => self.d.named(names.clients[1]),
            },
            K::Taker => self.d.lambda(&[("s", names.ty(K::Stream))], |d, _| d.int()),
            K::Pair => {
                let (s, f) = (self.leaf(K::Stream), self.leaf(K::Thunk));
                self.pair(s, f)
            }
            K::Many => {
                let one = self.leaf(K::Stream);
                self.d.list(vec![one])
            }
            K::Answer => {
                let one = self.d.int();
                self.answered(one)
            }
        }
    }

    fn pair(&mut self, s: ExprId, f: ExprId) -> ExprId {
        let ty = self.names.ty(K::Pair);
        let args = positional(vec![s, f], ArgParam::Param);
        self.d.called(ty, Callee::Record(ty), args)
    }

    fn expr(&mut self, k: K) -> ExprId {
        if self.left < 2 {
            return self.leaf(k);
        }
        self.left -= 1;
        if self.wrong_once_in > 0 && self.random.once_in(self.wrong_once_in) {
            let part = self.random.once_in(2);
            let parts = part.then(|| self.any()).into_iter().collect();
            return self.d.wrong(parts);
        }
        match self.random.below(14) {
            0..=2 => self.block(k),
            3..=5 => self.catch(k),
            6 => self.if_(k),
            7 => self.match_(k),
            8 => self.leaf(k),
            9 => match self.function(k, false) {
                Some((def, params)) => {
                    let args = params.into_iter().map(|k| self.expr(k)).collect();
                    self.d.call(def, args)
                }
                None => self.leaf(k),
            },
            _ => self.own(k),
        }
    }

    /// Of any type.
    fn any(&mut self) -> ExprId {
        let k = ALL[self.random.below(ALL.len())];
        self.expr(k)
    }

    /// One that was not refused as a whole.
    fn sound(&mut self, k: K) -> ExprId {
        let found = self.expr(k);
        if self.d.ty(found) != Ty::ERROR {
            return found;
        }
        let (stmt, value) = (self.d.stmt(found), self.leaf(k));
        self.d.then(vec![stmt], value)
    }

    /// `() => …`.
    fn thunk(&mut self, k: K) -> ExprId {
        let returns = self.returns.take();
        let body = self.expr(k);
        self.returns = returns;
        self.d.thunk(body)
    }

    /// `(name) => int` with one parameter.
    fn lambda(&mut self, name: &str, ty: Ty, k: Option<K>) -> ExprId {
        let returns = self.returns.take();
        let body = |d: &mut Draw<'_>, params: &[LocalId]| {
            // The maker cannot be lent twice, so the parts are taken out.
            let mut locals = self.locals.clone();
            locals.extend(k.map(|k| Local {
                local: params[0],
                k,
                is_var: false,
            }));
            let mut maker = Maker {
                names: self.names,
                random: self.random,
                d,
                locals,
                left: self.left,
                returns: None,
                wrong_once_in: self.wrong_once_in,
                is_converted: self.is_converted,
                place: self.place,
            };
            let mut stmts = Vec::new();
            if k.is_none() {
                let sink = maker.d.local(params[0]);
                stmts.push(maker.d.stmt(sink));
            }
            let value = maker.expr(K::Int);
            self.left = maker.left;
            d.then(stmts, value)
        };
        let lambda = self.d.lambda(&[(name, ty)], body);
        self.returns = returns;
        lambda
    }

    /// What there is of one type only.
    fn own(&mut self, k: K) -> ExprId {
        let names = self.names;
        let (int, stream) = (Ty::INT, names.ty(K::Stream));
        match k {
            K::Int => match self.random.below(9) {
                0 => {
                    let all = self.sound(K::Stream);
                    let all = self.d.collect(all);
                    let (stmt, one) = (self.d.stmt(all), self.d.int());
                    self.d.then(vec![stmt], one)
                }
                1 => {
                    let all = self.sound(K::Stream);
                    let read = self.d.read(all);
                    let (stmt, one) = (self.d.stmt(read), self.d.int());
                    self.d.then(vec![stmt], one)
                }
                2 => {
                    let (f, s) = (self.expr(K::Taker), self.expr(K::Stream));
                    self.value_call(f, vec![s], int)
                }
                3 => {
                    let f = self.expr(K::Thunk);
                    self.value_call(f, vec![], int)
                }
                4 | 5 => self.run(K::Thunk, K::Int),
                6 => {
                    let pair = self.expr(K::Pair);
                    let f = self.d.field(pair, "f", names.ty(K::Thunk));
                    self.value_call(f, vec![], int)
                }
                _ => self.operation(),
            },
            K::Stream => match self.random.below(8) {
                0 | 1 => {
                    let sink = self.d.w.lib_ty("Sink", &[Ty::INT]);
                    let block = self.lambda("out", sink, None);
                    self.d.stream_of(block)
                }
                2 => {
                    let f = self.expr(K::Maker);
                    self.value_call(f, vec![], stream)
                }
                3 => {
                    let pair = self.expr(K::Pair);
                    self.d.field(pair, "s", stream)
                }
                4 => {
                    let many = self.expr(K::Many);
                    let at = crate::hir::At::One(self.d.int());
                    let kind = ExprKind::Index { subject: many, at };
                    self.d.expr(stream, kind)
                }
                5 => {
                    let all = self.expr(K::Stream);
                    let step = self.lambda("n", Ty::INT, Some(K::Int));
                    let args = vec![ArgValue::Expr(all), ArgValue::Expr(step)];
                    self.d.library(names.map, &[Ty::INT], args, stream)
                }
                _ => self.run(K::Maker, K::Stream),
            },
            K::Thunk => match self.random.below(3) {
                0 => {
                    let f = self.expr(K::Thunk);
                    self.d.some_of(f)
                }
                1 => {
                    let pair = self.expr(K::Pair);
                    self.d.field(pair, "f", names.ty(K::Thunk))
                }
                _ => self.thunk(K::Int),
            },
            K::Maker => self.thunk(K::Stream),
            K::Taker => self.lambda("s", stream, Some(K::Stream)),
            K::Pair => {
                let (s, f) = (self.expr(K::Stream), self.expr(K::Thunk));
                self.pair(s, f)
            }
            K::Many => {
                let all = (0..=self.random.below(2)).map(|_| self.expr(K::Stream));
                let all = all.collect();
                self.d.list(all)
            }
            // A branching has a conversion in each of its branches, and none
            // around it (§13.1(5)).
            K::Answer => {
                let of = [K::Stream, K::Int, K::Pair][self.random.below(3)];
                let value = self.leaf(of);
                self.answered(value)
            }
        }
    }

    /// A result of a route.
    fn answered(&mut self, value: ExprId) -> ExprId {
        if !self.is_converted {
            return value;
        }
        let row = row_of(self.d.ty(value), self.names.ty(K::Stream));
        self.d.answered(value, row)
    }

    /// The type of a branching. For results that are not converted it is that of
    /// the branches, if they have one (§13.1).
    fn joined(&self, k: K, branches: &[ExprId]) -> Ty {
        let first = self.d.ty(branches[0]);
        let is_one = branches.iter().all(|&branch| self.d.ty(branch) == first);
        match k {
            K::Answer if is_one => first,
            _ => self.names.ty(k),
        }
    }

    /// Calls a function value, unless that is one that was refused.
    fn value_call(&mut self, f: ExprId, args: Vec<ExprId>, ty: Ty) -> ExprId {
        if self.d.ty(f) == Ty::ERROR {
            let parts = std::iter::once(f).chain(args).collect();
            return self.d.wrong(parts);
        }
        let args = positional(args, ArgParam::Position);
        self.d.called(ty, Callee::Value(f), args)
    }

    /// `retry(f)` or `sudo(f)`.
    fn run(&mut self, function: K, k: K) -> ExprId {
        let f = match self.random.once_in(3) {
            true => self.expr(function),
            false => self.thunk(k),
        };
        if self.d.ty(f) == Ty::ERROR {
            return self.d.wrong(vec![f]);
        }
        match self.random.once_in(2) {
            true => self.d.sudo_of(f),
            false => self.d.run(self.names.retry, f),
        }
    }

    /// Something with a table, or `1`.
    fn operation(&mut self) -> ExprId {
        let Some(table) = self.table() else {
            return self.d.int();
        };
        let table = &self.names.tables[table];
        let new = |maker: &mut Self| {
            let n = maker.sound(K::Int);
            maker.d.record(&[("n", n)])
        };
        match self.random.below(8) {
            0 => {
                let new = new(self);
                self.d.of_table(table, "insert", vec![new], Ty::INT)
            }
            1 | 2 => {
                let query = self.d.query(table);
                let rows = self.d.batches(query);
                let used = match self.random.once_in(2) {
                    true => self.d.read(rows),
                    false => rows,
                };
                let (stmt, one) = (self.d.stmt(used), self.d.int());
                self.d.then(vec![stmt], one)
            }
            3 => {
                let query = self.d.query(table);
                self.d.of_value(query, "delete", vec![], Ty::INT)
            }
            4 => {
                let (query, new) = (self.d.query(table), new(self));
                self.d.of_value(query, "update", vec![new], Ty::INT)
            }
            5 => {
                let query = self.d.query(table);
                let row = self.d.of_value(query, "one", vec![], table.row);
                match self.random.below(3) {
                    0 => self.d.of_value(row, "delete", vec![], Ty::INT),
                    1 => {
                        let new = new(self);
                        self.d.of_value(row, "update", vec![new], Ty::INT)
                    }
                    _ => {
                        let (stmt, one) = (self.d.stmt(row), self.d.int());
                        self.d.then(vec![stmt], one)
                    }
                }
            }
            6 => {
                let query = self.d.query(table);
                let after = self.d.int();
                self.d.of_value(query, "page", vec![after], Ty::INT)
            }
            _ => {
                let returns = self.returns.take();
                let value = self.expr(K::Int);
                self.returns = returns;
                let (stmt, yes) = (self.d.stmt(value), self.d.yes());
                let body = self.d.then(vec![stmt], yes);
                let block = self.d.lambda(&[("row", table.row)], |_, _| body);
                let query = self.d.where_(table, block);
                self.d.of_value(query, "count", vec![], Ty::INT)
            }
        }
    }

    fn error(&mut self) -> DefId {
        let names = self.names;
        match self.random.below(3) {
            0 => names.library[self.random.below(names.library.len())],
            _ => names.errors[self.random.below(names.errors.len())],
        }
    }

    /// A value to throw.
    fn thrown(&mut self) -> ExprId {
        let names = self.names;
        let one = |d: &mut Draw<'_>| vec![d.int()];
        match self.random.below(8) {
            0 => {
                let args = positional(one(self.d), ArgParam::Param);
                self.d
                    .called(names.alias, Callee::Error(names.errors[0]), args)
            }
            1 => {
                let args = one(self.d);
                let error = self.d.made(names.errors[1], args);
                let conversion = crate::hir::Conversion::ToError;
                self.d.converted(error, conversion, names.any)
            }
            2 => match self.random.once_in(4) {
                true => self.d.wrong(vec![]),
                false => {
                    let args = one(self.d);
                    self.d.made(names.errors[2], args)
                }
            },
            _ => {
                let error = self.error();
                let is_own = names.errors.contains(&error);
                let args = match is_own {
                    true => one(self.d),
                    false => vec![],
                };
                self.d.made(error, args)
            }
        }
    }

    fn if_(&mut self, k: K) -> ExprId {
        let (one, other) = (self.expr(K::Int), self.d.int());
        let cond = self.d.equal(one, other);
        let (then, other) = (self.expr(k), self.expr(k));
        let kind = ExprKind::If {
            cond,
            then,
            otherwise: Some(other),
        };
        self.d.expr(self.joined(k, &[then, other]), kind)
    }

    fn match_(&mut self, k: K) -> ExprId {
        let subject = self.expr(K::Int);
        let span = self.d.w.span;
        let guard = self.random.once_in(3).then(|| self.condition());
        let mut arms = Vec::new();
        for guard in [guard, None] {
            let pat = self.d.b.pat(Ty::INT, span, PatKind::Wildcard);
            arms.push(Arm {
                pat,
                guard,
                body: self.expr(k),
                span,
            });
        }
        let ty = self.joined(k, &[arms[0].body, arms[1].body]);
        self.d.expr(ty, ExprKind::Match { subject, arms })
    }

    fn condition(&mut self) -> ExprId {
        let (one, other) = (self.expr(K::Int), self.d.int());
        self.d.equal(one, other)
    }

    fn catch(&mut self, k: K) -> ExprId {
        let operand = self.expr(k);
        // A handler may throw what it caught, which nobody knows.
        if self.random.once_in(4) {
            let (any, span) = (self.names.any, self.d.w.span);
            let name = self.d.w.p.name("e");
            let error = self
                .d
                .b
                .local(name, any, span, crate::hir::LocalOrigin::Pattern);
            let body = match self.random.below(3) {
                0 => {
                    let error = self.d.local(error);
                    let thrown = self.d.throw(error);
                    let (stmt, value) = (self.d.stmt(thrown), self.leaf(k));
                    self.d.then(vec![stmt], value)
                }
                _ => self.expr(k),
            };
            let handler = crate::hir::Handler::All {
                error: Some(error),
                body,
            };
            let ty = self.joined(k, &[operand, body]);
            return self.d.expr(ty, ExprKind::Catch { operand, handler });
        }
        let mut arms = Vec::new();
        for _ in 0..=self.random.below(3) {
            let own = self.names.errors[self.random.below(3)];
            let pat = match self.random.below(14) {
                0 => P::Any,
                1 => P::Name,
                2 => P::With(own, vec![("n", P::Any)]),
                3 => P::With(own, vec![("n", P::Name)]),
                4 => P::With(own, vec![("n", P::Int(1))]),
                5 => P::Or(vec![P::Is(own), P::Is(self.error())]),
                6 => P::Is(self.d.w.lib("Fault")),
                7 => P::Wrong,
                _ => P::Is(self.error()),
            };
            let guard = self.random.once_in(5).then(|| self.condition());
            let body = self.expr(k);
            arms.push((pat, guard, body));
        }
        let branches = arms.iter().map(|&(.., body)| body).chain([operand]);
        let ty = self.joined(k, &branches.collect::<Vec<_>>());
        self.d.arms_of(ty, operand, arms)
    }

    fn block(&mut self, k: K) -> ExprId {
        let seen = self.locals.len();
        let stmts = self.stmts();
        let value = self.expr(k);
        self.locals.truncate(seen);
        self.d.then(stmts, value)
    }

    fn stmts(&mut self) -> Vec<StmtId> {
        (0..=self.random.below(3)).map(|_| self.stmt()).collect()
    }

    fn stmt(&mut self) -> StmtId {
        let names = self.names;
        match self.random.below(18) {
            0..=3 => {
                let k = ALL[self.random.below(ALL.len())];
                let value = self.expr(k);
                let is_var = self.random.once_in(2);
                let is_known = self.d.ty(value) != Ty::ERROR;
                let (stmt, local) = match is_var {
                    true => self.d.var("v", value),
                    false => self.d.let_("v", value),
                };
                if is_known {
                    self.locals.push(Local { local, k, is_var });
                }
                stmt
            }
            4 | 5 => {
                let k = ALL[self.random.below(ALL.len())];
                let value = self.expr(k);
                match self.local(k, true) {
                    Some(local) => self.d.assign(local, value),
                    None => self.d.stmt(value),
                }
            }
            6 => match self.local(K::Many, true) {
                Some(local) => {
                    let one = self.expr(K::Stream);
                    let callee = Callee::Library {
                        entry: names.push,
                        type_args: vec![names.ty(K::Stream)],
                        job: None,
                        choices: Vec::new(),
                    };
                    let mut args = positional(vec![one], ArgParam::Param);
                    args[0].param = ArgParam::Param(1);
                    let place = self.d.place(local);
                    let call = self.d.a_call(callee, args, Vec::new());
                    let kind = ExprKind::Update { place, call };
                    let pushed = self.d.expr(Ty::VOID, kind);
                    self.d.stmt(pushed)
                }
                None => self.plain(),
            },
            7 | 8 => {
                let thrown = self.thrown();
                let thrown = self.d.throw(thrown);
                self.d.stmt(thrown)
            }
            9 | 10 => {
                let cond = self.condition();
                let otherwise = match self.random.below(4) {
                    0 => Otherwise::Bare,
                    1 => Otherwise::Message(self.d.text()),
                    _ => Otherwise::Error(self.thrown()),
                };
                // Some places have two of them, as in two instances of a body.
                if !self.random.once_in(4) {
                    *self.place += 1;
                }
                let before = self.d.w.span;
                let range = TextRange::new(*self.place, *self.place + 1);
                self.d.w.span = Span::new(before.file, range);
                let require = self.d.require(cond, otherwise);
                self.d.w.span = before;
                require
            }
            11 | 12 => {
                let value = self.any();
                let value = self.d.only(value);
                self.d.defer(value)
            }
            13 => match self.returns {
                Some(Some(k)) => {
                    let value = self.expr(k);
                    self.d.return_(value)
                }
                _ => self.plain(),
            },
            14 => {
                let branches = 1 + self.random.below(2);
                let returns = self.returns.take();
                let branches = (0..branches).map(|_| self.expr(K::Int)).collect();
                self.returns = returns;
                self.d.parallel(branches)
            }
            15 => {
                let block = match self.random.once_in(3) {
                    true => self.expr(K::Thunk),
                    false => self.thunk(K::Int),
                };
                if self.d.ty(block) == Ty::ERROR {
                    return self.d.stmt(block);
                }
                let name = ["after_commit", "after_response"][self.random.below(2)];
                let given = self.d.hand("held", name, block);
                self.d.stmt(given)
            }
            _ => self.plain(),
        }
    }

    fn plain(&mut self) -> StmtId {
        let value = self.any();
        self.d.stmt(value)
    }
}

fn row_of(ty: Ty, stream: Ty) -> ResultRow {
    match ty == stream {
        true => ResultRow::Stream,
        false => ResultRow::Data,
    }
}

/// Makes a `Response` of each result of the routes, where a later pass does.
fn convert(made: &mut Made, [response, stream]: [Ty; 2]) {
    let program = &mut made.program;
    let routes = program.bodies().iter();
    let routes: Vec<BodyId> = routes
        .filter(|(_, body)| body.kind == BodyKind::Route)
        .map(|(id, _)| id)
        .collect();
    for id in routes {
        let body = program.body(id);
        let mut results = vec![body.root];
        for event in body.walk() {
            if let WalkEvent::Enter(Node::Stmt(stmt)) = event
                && let StmtKind::Return(Some(value)) = body.stmt(stmt).kind
            {
                results.push(value);
            }
        }
        let edited = program.edit(id, |edit, _| {
            while let Some(result) = results.pop() {
                let expr = edit.body().expr(result);
                let branches = match &expr.kind {
                    ExprKind::Block(block) => block.value.into_iter().collect(),
                    ExprKind::If {
                        then, otherwise, ..
                    } => [*then].into_iter().chain(*otherwise).collect(),
                    ExprKind::Match { arms, .. } => arms.iter().map(|arm| arm.body).collect(),
                    ExprKind::Catch { operand, handler } => match handler {
                        Handler::All { body, .. } => vec![*operand, *body],
                        Handler::Arms(arms) => {
                            let arms = arms.iter().map(|arm| arm.body);
                            arms.chain([*operand]).collect()
                        }
                    },
                    _ => Vec::new(),
                };
                if branches.is_empty() {
                    let row = row_of(expr.ty, stream);
                    edit.wrap(result, response, |operand| {
                        ExprKind::ResultConversion(ResultConversion {
                            operand: Some(operand),
                            row,
                            effects: None,
                            can_wait: None,
                        })
                    });
                } else {
                    edit.retype(result, response);
                    results.extend(branches);
                }
            }
            edit.retype_result(None, response);
        });
        edited.expect("it is a body again");
    }
    assert_eq!(program.verify(), Ok(()));
}

/// Fills the slots that a `require` asks, by chance, as a later pass would.
fn with_slots(made: &mut Made, random: &mut Random) {
    let mut slot = || match random.below(12) {
        0 => None,
        1 | 2 => Some(vec![ContextRef::Request]),
        _ => Some(Vec::new()),
    };
    let ids: Vec<_> = made.program.bodies().ids().collect();
    for id in ids {
        let body = made.program.body_mut(id);
        body.slots.contexts = slot();
        body.slots.policy_contexts = slot();
        for lambda in body.lambdas().ids().collect::<Vec<_>>() {
            let slots = body.lambda_slots_mut(lambda);
            slots.contexts = slot();
            slots.policy_contexts = slot();
        }
    }
}

/// Runs this for each of so many seeds, and says which one failed.
pub(super) fn each_seed(name: &str, count: u64, of: impl Fn(&mut Random)) {
    for seed in 0..count {
        let run = AssertUnwindSafe(|| of(&mut Random(seed)));
        if let Err(panic) = catch_unwind(run) {
            eprintln!("{name}: the program of seed {seed} fails");
            resume_unwind(panic);
        }
    }
}

/// The sets of programs like these are those that the rules give.
#[test]
fn the_sets_are_those_of_the_rules() {
    each_seed("rules", 400, |random| {
        program(random, 0).inferred();
    });
}

/// The same where parts of a program were refused.
#[test]
fn the_sets_are_those_of_the_rules_where_parts_were_refused() {
    each_seed("refused", 300, |random| {
        program(random, 12).inferred();
    });
}

/// Each `require` that says nothing is reported by the rules, in their order.
#[test]
fn the_reports_are_those_of_the_rules() {
    let reported = Cell::new([0, 0]);
    each_seed("reports", 500, |random| {
        let wrong_once_in = [0, 25][random.below(2)];
        let mut made = program(random, wrong_once_in);
        with_slots(&mut made, random);
        let calls = made.calls();
        let gaps = Gaps::of(&calls, &Order::of(&calls));
        let found = check_bare_requires(&calls, &gaps);
        let found: Vec<Span> = found.iter().map(Diagnostic::span).collect();
        assert_eq!(found, fold_requires(&calls, &gaps));
        let [none, some] = reported.get();
        reported.set(match found.is_empty() {
            true => [none + 1, some],
            false => [none, some + 1],
        });
    });
    let [none, some] = reported.get();
    assert!(
        none > 50 && some > 50,
        "{none} without a report, {some} with one"
    );
}

/// Records that hold each other in rings, with keys of tables that have policies
/// and defaults that throw, and conditions that decode them.
fn decoding(random: &mut Random) -> Made {
    let mut w = World::with_room(4_000);
    let a = w.error("A");
    let tables: Vec<Tabled> = (0..1 + random.below(3))
        .map(|n| {
            let policies: &[PolicyAction] = match random.once_in(3) {
                true => &[],
                false => &[PolicyAction::Read],
            };
            let has = Has {
                policies,
                ..Has::default()
            };
            let table = w.table(&format!("T{n}"), &[col("n", Ty::INT)], has);
            if !policies.is_empty() {
                w.policy(&table, 0, |d| d.yes());
            }
            table
        })
        .collect();
    let risky = w.function("risky", &[], Ty::INT, |d| d.throws(a));
    let count = 2 + random.below(7);
    let records: Vec<(DefId, Ty)> = (0..count)
        .map(|n| {
            let name = format!("R{n}");
            let def = w.define(&name);
            w.types().declare(def, DeclKind::Record, &name, &[]);
            (def, w.types().declared(def, &[]))
        })
        .collect();
    for &(def, _) in &records {
        let mut fields = vec![w.field("n", Ty::INT)];
        for n in 0..random.below(4) {
            let (_, held) = records[random.below(count)];
            let held = match random.once_in(2) {
                true => w.types().list(held),
                false => w.types().nullable(held),
            };
            fields.push(w.field(&format!("held{n}"), held));
        }
        if random.once_in(3) {
            let row = tables[random.below(tables.len())].row;
            let key = w.types().id(row);
            fields.push(w.field("key", key));
        }
        let mut default = None;
        if random.once_in(3) {
            let field = w.p.name("d");
            let site =
                w.p.site(def, SiteKind::FieldDefault { case: None, field }, w.span);
            let used = w.types().site_use(site, &[]);
            fields.push(Field::defaulted(field, Ty::INT, used));
            default = Some(site);
        }
        w.fill_record(def, &fields);
        if let Some(site) = default {
            let how = random.below(3);
            w.default(site, Ty::INT, |d| match how {
                0 => d.int(),
                1 => d.call(risky, vec![]),
                _ => {
                    let named = d.named(risky);
                    let (named, one) = (d.stmt(named), d.int());
                    d.then(vec![named], one)
                }
            });
        }
    }
    let decode = w.entry("json", "decode", &[], &["T"], |_, own| {
        (vec![ParamForm::Type(0)], own[0])
    });
    let each = w.entry("sockets", "each", &[], &["In", "Out"], |w, own| {
        let conn = w.lib_ty("Socket", own);
        let block = w.types().function(&own[..1], Ty::INT);
        let forms = vec![ParamForm::Value(conn), ParamForm::Value(block)];
        (forms, Ty::VOID)
    });
    let retry = w.runner("app", "retry");
    for _ in 0..6 {
        let (_, ty) = records[random.below(count)];
        let conn = w.lib_ty("Socket", &[ty, Ty::INT]);
        let is_message = random.once_in(2);
        let [of_condition, of_require] = [random.below(5), random.below(3)];
        // Each has a place of its own, and so a report of its own.
        w.span = w.next_place();
        w.function("asks", &[("conn", conn)], Ty::INT, |d| {
            let read = if is_message {
                let conn = d.param(0);
                let block = d.lambda(&[("m", ty)], |d, _| d.int());
                let args = vec![ArgValue::Expr(conn), ArgValue::Expr(block)];
                d.library(each, &[ty, Ty::INT], args, Ty::VOID)
            } else {
                let span = d.w.span;
                let given = ArgValue::Type(TypeRef { ty, span });
                d.library(decode, &[ty], vec![given], ty)
            };
            let (read, yes) = (d.stmt(read), d.yes());
            let condition = d.then(vec![read], yes);
            let condition = match of_condition {
                0 => d.sudo(condition),
                1 => {
                    let block = d.thunk(condition);
                    d.run(retry, block)
                }
                _ => condition,
            };
            let (require, one) = (d.require(condition, Otherwise::Bare), d.int());
            let block = d.then(vec![require], one);
            match of_require {
                0 => block,
                1 => d.sudo(block),
                _ => {
                    let block = d.thunk(block);
                    let run = d.run(retry, block);
                    d.sudo(run)
                }
            }
        });
    }
    for _ in 0..2 {
        let (_, ty) = records[random.below(count)];
        w.route(Verb::Post, &[], &[("p", ty)], |d| d.int());
    }
    w.finish()
}

/// What decoding does, in sets and for a `require`, is what the rules say.
#[test]
fn what_is_decoded_counts_by_the_rules() {
    let reported = Cell::new(0);
    const COUNT: u64 = 500;
    each_seed("decoding", COUNT, |random| {
        let mut made = decoding(random);
        made.inferred();
        with_slots(&mut made, random);
        let calls = made.calls();
        agree(&calls);
        let gaps = Gaps::of(&calls, &Order::of(&calls));
        let found = check_bare_requires(&calls, &gaps);
        let found: Vec<Span> = found.iter().map(Diagnostic::span).collect();
        assert_eq!(found, fold_requires(&calls, &gaps));
        reported.set(reported.get() + found.len() as u64);
    });
    let (some, all) = (reported.get(), 6 * COUNT);
    assert!(some > all / 5 && some < all * 4 / 5, "{some} of {all}");
}

/// Who turns callers away in programs like these is what the rules say, also if
/// some expressions were refused. Each answer is given often.
#[test]
fn who_refuses_is_what_the_rules_say() {
    let counts = [const { Cell::new(0) }; 3];
    each_seed("refusals", 400, |random| {
        let wrong_once_in = if random.once_in(4) { 12 } else { 0 };
        let made = program(random, wrong_once_in);
        for answer in agree(&made.calls()).into_values() {
            let n = ["can", "unclear", "-"]
                .iter()
                .position(|&own| own == kind(answer));
            let count = &counts[n.expect("one of three")];
            count.set(count.get() + 1);
        }
    });
    let counts = counts.map(|count| count.get());
    let all: usize = counts.iter().sum();
    eprintln!("can, unclear, never: {counts:?}");
    assert!(counts.iter().all(|&count| count > all / 20), "{counts:?}");
}

/// It is all the same whether the results of routes are converted yet: a later
/// pass does it, and a `catch` that is one takes neither more nor less then.
#[test]
fn a_result_throws_the_same_once_it_is_a_response() {
    each_seed("results", 300, |random| {
        let (mut made, types) = drawn(random, 0, false);
        let before = made.inferred();
        convert(&mut made, types);
        let after = made.inferred();
        assert_eq!(before.bodies, after.bodies);
        assert_eq!(before.lambdas, after.lambdas);
    });
}
