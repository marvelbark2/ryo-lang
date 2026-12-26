//! Makes a checked program of a tree.

use super::super::world::{Draw, Has, Made, P, Tabled, World, col};
use super::model::{By, E, Error, H, Pat, S, Set, Source, Which};
use crate::errors::Inferred;
use crate::hir::{BodyId, ErrorSet, ExprId, LocalId, Otherwise, StmtId};
use crate::ty::{DefId, EntryRef, PolicyAction, SiteId, Ty};

/// A program with where the parts of its tree are.
pub(super) struct Built {
    pub(super) made: Made,
    names: Names,
    creates: Vec<SiteId>,
    reads: Vec<SiteId>,
    test: DefId,
}

/// What the bodies name.
struct Names {
    errors: Vec<DefId>,
    /// `Forbidden`, `Invalid`, `Overflow`, `Upstream`, and `Fault`.
    library: [DefId; 5],
    functions: Vec<DefId>,
    contexts: Vec<DefId>,
    tables: Vec<Tabled>,
    calm: DefId,
    unknown: DefId,
    takes: DefId,
    /// The functions of the program that run what they are given, and yield a
    /// number or a stream.
    runs: [DefId; 2],
    retry: EntryRef,
    open: EntryRef,
    watch: EntryRef,
    stream: Ty,
}

impl Built {
    pub(super) fn body(&self, which: Which) -> BodyId {
        match which {
            Which::Function(n) => self.made.body(self.names.functions[n]),
            Which::Context(n) => self.made.body(self.names.contexts[n]),
            Which::Read(n) => self.made.site(self.reads[n]),
            Which::Create(n) => self.made.site(self.creates[n]),
            Which::Test => self.made.body(self.test),
        }
    }

    /// A set in the words of the model.
    pub(super) fn set(&self, set: &ErrorSet) -> Set {
        let library = [
            Error::Forbidden,
            Error::Invalid,
            Error::Overflow,
            Error::Upstream,
        ];
        let known = |error: &DefId| {
            let own = self.names.errors.iter().position(|own| own == error);
            let of_library = || self.names.library.iter().position(|own| own == error);
            own.map(Error::Own)
                .or_else(|| of_library().map(|n| library[n]))
                .expect("the program throws no other error")
        };
        let any = set.any().then_some(Error::Any);
        set.errors().iter().map(known).chain(any).collect()
    }

    /// The set of a body, and those of its lambdas.
    pub(super) fn sets(&self, inferred: &Inferred, which: Which) -> (Set, Vec<Set>) {
        let body = self.body(which);
        let own = inferred.bodies.iter().find(|(id, _)| *id == body);
        let own = self.set(&own.expect("each body has a set").1);
        let lambdas = inferred.lambdas.iter().filter(|(id, ..)| *id == body);
        (own, lambdas.map(|(.., set)| self.set(set)).collect())
    }
}

/// Makes it, with the functions declared in this order.
pub(super) fn build(source: &Source, order: &[usize]) -> Built {
    let mut w = World::with_room(200);
    let library = ["Forbidden", "Invalid", "Overflow", "Upstream", "Fault"].map(|name| w.lib(name));
    let [_, invalid, overflow, upstream, _] = library;
    let n = w.field("n", Ty::INT);
    let errors = 0..source.errors;
    let errors = errors
        .map(|i| w.error_with(&format!("E{i}"), &[n]))
        .collect();
    let tables = source.tables.iter().enumerate().map(|(i, (_, create))| {
        let policies: &[PolicyAction] = match create {
            Some(_) => &[PolicyAction::Read, PolicyAction::Create],
            None => &[PolicyAction::Read],
        };
        let has = Has {
            policies,
            ..Has::default()
        };
        w.table(&format!("T{i}"), &[col("n", Ty::INT)], has)
    });
    let tables: Vec<Tabled> = tables.collect();
    let stream = w.types().stream(Ty::INT);
    let any = w.lib_ty("Error", &[]);
    let calm = w.function("calm", &[], stream, |d| d.stream(|d, _| d.int()));
    let unknown = w.function("unknown", &[], any, |d| {
        let nothing = d.wrong(vec![]);
        d.throw(nothing)
    });
    let takes = w.function("takes", &[("all", stream)], Ty::INT, |d| d.int());
    let runs = [("run", Ty::INT), ("run_stream", stream)].map(|(name, ty)| {
        let thunk = w.types().function(&[], ty);
        w.function(name, &[("f", thunk)], ty, |d| {
            let f = d.param(0);
            d.call_value(f, vec![])
        })
    });
    let retry = w.runner("app", "retry");
    let open = w.plain("std.db", "open", &[invalid, overflow], &[], Ty::INT);
    let watch = w.plain(
        "std.watch",
        "watch",
        &[invalid, overflow, upstream],
        &[],
        stream,
    );
    let contexts = (0..source.contexts.len()).map(|i| {
        let def = w.define(&format!("c{i}"));
        w.context_header(def, Ty::INT);
        def
    });
    let contexts = contexts.collect();
    let mut functions = vec![None; source.functions.len()];
    for &i in order {
        let def = w.define(&format!("f{i}"));
        w.header(def, &[], &[], of(source.functions[i].is_stream, stream));
        functions[i] = Some(def);
    }
    let functions = functions.into_iter().flatten().collect();
    let names = Names {
        errors,
        library,
        functions,
        contexts,
        tables,
        calm,
        unknown,
        takes,
        runs,
        retry,
        open,
        watch,
        stream,
    };
    let body = |d: &mut Draw<'_>, e: &E| {
        let mut maker = Maker {
            d,
            names: &names,
            source,
            vars: Vec::new(),
            takers: Vec::new(),
        };
        maker.expr(e)
    };
    for (f, &def) in source.functions.iter().zip(&names.functions) {
        w.function_at(def, &[], of(f.is_stream, stream), |d| body(d, &f.body));
    }
    for (context, &def) in source.contexts.iter().zip(&names.contexts) {
        w.context_at(def, Ty::INT, |d| body(d, context));
    }
    let mut reads = Vec::new();
    let mut creates = Vec::new();
    for ((read, create), table) in source.tables.iter().zip(&names.tables) {
        reads.push(table.policies[0]);
        creates.push(table.policies[table.policies.len() - 1]);
        for (n, policy) in std::iter::once(read).chain(create).enumerate() {
            w.policy(table, n, |d| {
                let value = body(d, policy);
                let (value, yes) = (d.stmt(value), d.yes());
                d.then(vec![value], yes)
            });
        }
    }
    let test = w.test(|d| {
        let value = body(d, &source.test);
        d.only(value)
    });
    Built {
        made: w.finish(),
        names,
        creates,
        reads,
        test,
    }
}

fn of(is_stream: bool, stream: Ty) -> Ty {
    match is_stream {
        true => stream,
        false => Ty::INT,
    }
}

struct Maker<'d, 'w, 'n> {
    d: &'d mut Draw<'w>,
    names: &'n Names,
    source: &'n Source,
    vars: Vec<LocalId>,
    takers: Vec<LocalId>,
}

impl Maker<'_, '_, '_> {
    /// `{ first; 1 }`.
    fn and_one(&mut self, first: ExprId) -> ExprId {
        let (first, one) = (self.d.stmt(first), self.d.int());
        self.d.then(vec![first], one)
    }

    /// A lambda without parameters.
    fn thunk(&mut self, e: &E) -> ExprId {
        let body = self.expr(e);
        self.d.thunk(body)
    }

    fn run(&mut self, by: By, is_stream: bool, function: ExprId) -> ExprId {
        match by {
            By::Library => self.d.run(self.names.retry, function),
            By::Sudo => self.d.sudo_of(function),
            By::Program => {
                let run = self.names.runs[usize::from(is_stream)];
                self.d.call(run, vec![function])
            }
        }
    }

    fn batches(&mut self, table: usize) -> ExprId {
        let query = self.d.query(&self.names.tables[table]);
        self.d.batches(query)
    }

    fn expr(&mut self, e: &E) -> ExprId {
        let names = self.names;
        match e {
            E::One => self.d.int(),
            E::Calm => self.d.call(names.calm, vec![]),
            E::Call(f) => self.d.call(names.functions[*f], vec![]),
            E::Context(n) => self.d.context(names.contexts[*n]),
            E::Count(table) => self.d.count(&names.tables[*table]),
            E::Insert(table) => {
                let one = self.d.int();
                let new = self.d.record(&[("n", one)]);
                let table = &names.tables[*table];
                self.d.of_table(table, "insert", vec![new], Ty::INT)
            }
            E::RowsNow(table) => {
                let all = self.batches(*table);
                let read = self.d.read(all);
                self.and_one(read)
            }
            E::RowsLater(table) => {
                let all = self.batches(*table);
                let (stmt, all) = self.d.let_("rows", all);
                let all = self.d.local(all);
                let read = self.d.read(all);
                let block = self.and_one(read);
                let block = self.d.thunk(block);
                let later = self.d.hand("held", "after_response", block);
                let (later, one) = (self.d.stmt(later), self.d.int());
                self.d.then(vec![stmt, later], one)
            }
            E::Open => self.d.library(names.open, &[], vec![], Ty::INT),
            E::Watch => self.d.library(names.watch, &[], vec![], names.stream),
            E::CallValue(f) => {
                let f = self.d.named(names.functions[*f]);
                let f = self.d.some_of(f);
                self.d.call_value(f, vec![])
            }
            E::Block(stmts, value) => {
                let seen = (self.vars.len(), self.takers.len());
                let stmts = stmts.iter().map(|stmt| self.stmt(stmt)).collect();
                let value = self.expr(value);
                self.vars.truncate(seen.0);
                self.takers.truncate(seen.1);
                self.d.then(stmts, value)
            }
            E::Catch(operand, handler) => {
                let operand = self.expr(operand);
                match handler {
                    H::All(body) => {
                        let body = self.expr(body);
                        self.d.catch(operand, body)
                    }
                    H::Arms(arms) => {
                        let arms = arms.iter().map(|(pat, guard, body)| {
                            let guard = guard.map(|f| {
                                let called = self.d.call(names.functions[f], vec![]);
                                let one = self.d.int();
                                self.d.equal(called, one)
                            });
                            (self.pat(*pat), guard, self.expr(body))
                        });
                        let arms = arms.collect();
                        self.d.arms(operand, arms)
                    }
                }
            }
            E::Run(by, body) => {
                let is_stream = self.source.is_stream(body);
                let block = self.thunk(body);
                self.run(*by, is_stream, block)
            }
            E::RunName(by, f) => {
                let is_stream = self.source.functions[*f].is_stream;
                let f = self.d.named(names.functions[*f]);
                self.run(*by, is_stream, f)
            }
            E::Make(body) => {
                let body = self.expr(body);
                self.d.stream(|_, _| body)
            }
            E::Collect(e) => {
                let all = self.expr(e);
                let all = self.d.collect(all);
                self.and_one(all)
            }
        }
    }

    fn stmt(&mut self, stmt: &S) -> StmtId {
        let names = self.names;
        match stmt {
            S::Do(e) => {
                let value = self.expr(e);
                self.d.stmt(value)
            }
            S::Throw(error) => {
                let error = self.error(*error);
                let thrown = self.d.throw(error);
                self.d.stmt(thrown)
            }
            S::Require(error) => {
                let yes = self.d.yes();
                let otherwise = match error {
                    Error::Forbidden => Otherwise::Bare,
                    Error::Invalid => Otherwise::Message(self.d.text()),
                    _ => Otherwise::Error(self.error(*error)),
                };
                self.d.require(yes, otherwise)
            }
            S::Defer(e) => {
                let value = self.expr(e);
                let value = self.d.only(value);
                self.d.defer(value)
            }
            S::Name(f) => {
                let f = self.d.named(names.functions[*f]);
                self.d.stmt(f)
            }
            S::Keep(e) => {
                let block = self.thunk(e);
                self.d.stmt(block)
            }
            S::After(e) => {
                let block = self.thunk(e);
                self.after(block)
            }
            S::AfterName(f) => {
                let f = self.d.named(names.functions[*f]);
                self.after(f)
            }
            S::Parallel(branches) => {
                let values = branches.iter().map(|branch| self.expr(branch)).collect();
                self.d.parallel(values)
            }
            S::Var(e) => {
                let value = self.expr(e);
                let (stmt, local) = self.d.var("s", value);
                self.vars.push(local);
                stmt
            }
            S::Set(n, e) => {
                let local = self.vars[n % self.vars.len()];
                let value = self.expr(e);
                self.d.assign(local, value)
            }
            S::Taker => {
                let takes = self.d.named(names.takes);
                let (stmt, local) = self.d.let_("to", takes);
                self.takers.push(local);
                stmt
            }
            S::Give(n, e) => {
                let to = self.d.local(self.takers[n % self.takers.len()]);
                let value = self.expr(e);
                let given = self.d.call_value(to, vec![value]);
                self.d.stmt(given)
            }
            S::Mention(n) => {
                let to = self.d.local(self.takers[n % self.takers.len()]);
                self.d.stmt(to)
            }
            S::Return(e) => {
                let value = self.expr(e);
                self.d.return_(value)
            }
        }
    }

    fn after(&mut self, function: ExprId) -> StmtId {
        let later = self.d.hand("held", "after_commit", function);
        self.d.stmt(later)
    }

    /// A value of an error, to throw.
    fn error(&mut self, error: Error) -> ExprId {
        let def = match error {
            Error::Own(n) => {
                let one = self.d.int();
                return self.d.made(self.names.errors[n], vec![one]);
            }
            Error::Any => return self.d.call(self.names.unknown, vec![]),
            Error::Forbidden => self.names.library[0],
            Error::Invalid => self.names.library[1],
            Error::Overflow => self.names.library[2],
            Error::Upstream => self.names.library[3],
        };
        self.d.made(def, vec![])
    }

    fn pat(&self, pat: Pat) -> P {
        let of = |error| match error {
            Error::Own(n) => self.names.errors[n],
            Error::Forbidden => self.names.library[0],
            Error::Invalid => self.names.library[1],
            Error::Overflow => self.names.library[2],
            Error::Upstream => self.names.library[3],
            Error::Any => panic!("no pattern says *any*"),
        };
        match pat {
            Pat::Wildcard => P::Any,
            Pat::Name => P::Name,
            Pat::Is(error) => P::Is(of(error)),
            Pat::Bound(error, true) => P::With(of(error), vec![("n", P::Name)]),
            Pat::Bound(error, false) => P::With(of(error), vec![("n", P::Any)]),
            Pat::Literal(error) => P::With(of(error), vec![("n", P::Int(1))]),
            Pat::Either(one, other) => P::Or(vec![P::Is(of(one)), P::Is(of(other))]),
            Pat::Fault => P::Is(self.names.library[4]),
            Pat::Refused => P::Wrong,
        }
    }
}
