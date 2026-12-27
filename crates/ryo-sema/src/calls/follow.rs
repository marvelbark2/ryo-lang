//! Who runs where a function value is called or given to somebody, and what a
//! stream runs when it is read, as far as the text of the program says it.
//!
//! An [`Act`](super::Act) names the callee of a call by its name, and says of a
//! function in an argument at which [`Place`](super::Place) it stands. It names
//! neither who gets the function nor for which parameter, and a call through
//! an immutable `let` counts there by the type of the function. That is right for
//! effects and for error sets, which may be too large. Who turns callers away has
//! to be known better: from a function that lets the errors of its parameter out
//! something else follows than from one that catches them (§12.6(2)).
//!
//! A [`Follower`] goes along the walk over a body, and says for a node what is to
//! be known beside its acts. Nothing of it is kept, and no act depends on it.

use super::acts::{behind, is_function, is_stream, type_of_value};
use super::{Calls, Known, Unit};
use crate::hir::{
    ArgParam, ArgValue, Body, BodyId, BodyOwner, Call, Callee, ExprId, ExprKind, LambdaId, LocalId,
    LocalOrigin, NameRef, Node, Over, PatKind, Program, StmtKind, Subject,
};
use crate::ty::{DefId, EntryRef, ParamDefault, Ty, TyKind, TypeId, Types};
use rustc_hash::FxHashMap;

/// What a function value or a stream is: what a name, a lambda or the call that
/// makes the stream says, also where an immutable `let` stands for one of these or
/// for another such `let`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stands {
    /// This function or lambda of the program.
    Unit(Unit),
    /// Whatever a parameter is given.
    Param(ParamOf),
    /// A function of the library.
    Entry(EntryRef),
    /// The stream that this call makes.
    Stream(BodyId, ExprId),
    /// Some value of this type. Nothing says which.
    Some(TypeId),
    /// Nothing that the program wrote: a function of a `client`, a stream that
    /// comes from the library, or something that was refused.
    Nothing,
}

/// A parameter, by its place among those of whoever declares it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ParamOf {
    /// One that is declared in the header of this body. In a default it is one that
    /// stands before the parameter that has the default.
    Own(u32),
    /// One of this lambda.
    Lambda(LambdaId, u32),
}

/// A function, with the type that it has where it is given or called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Function {
    /// What it is.
    pub what: Stands,
    /// The type of the value.
    pub ty: Ty,
}

impl Function {
    /// One of which nobody asks for the type.
    #[must_use]
    pub const fn untyped(what: Stands) -> Function {
        Function { what, ty: Ty::VOID }
    }

    /// The type by which its values are listed. `None` if it was refused.
    #[must_use]
    pub fn type_id(self, types: &Types) -> Option<TypeId> {
        type_of_value(types, self.ty)
    }
}

/// What is to be known of a node beside its acts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Follow {
    /// Who is called: some function value, or a declared function if another one is
    /// among its arguments, or if the call leaves out a parameter whose default is one.
    /// Calls into the library have none, by whatever name: what these run is in `runs`
    /// and `reads`.
    pub callee: Option<Function>,
    /// The functions that the callee is given, each with the place of its
    /// parameter.
    pub given: Vec<(u32, Function)>,
    /// The places of the parameters that the call leaves out, with the bodies of
    /// their defaults. Only where a function is given or left out: else the acts
    /// say all that there is.
    pub left_out: Vec<(u32, BodyId)>,
    /// The functions that the node runs before it is over: arguments of a library
    /// function or of a table operation, and the branches of a `parallel`.
    pub runs: Vec<Function>,
    /// The streams that it reads.
    pub reads: Vec<Stands>,
    /// Whether it does not run and read these itself, but makes a stream that does
    /// so when somebody reads it. The name of a library function that makes streams
    /// is such a node too, where it is a value: what it is called with is some value
    /// of the type of each parameter.
    pub makes_a_stream: bool,
}

/// What the top-level `let`s stand for that were asked about.
#[derive(Debug, Default)]
pub struct Lets(FxHashMap<DefId, Stands>);

impl Lets {
    /// What a `let` stands for. One of a ring, which was refused, for nothing.
    fn of(&mut self, calls: &Calls<'_>, first: DefId) -> Stands {
        let program = calls.program();
        let mut way = Vec::new();
        let mut def = first;
        let found = loop {
            if let Some(&known) = self.0.get(&def) {
                break known;
            }
            self.0.insert(def, Stands::Nothing);
            way.push(def);
            let Some(id) = program.body_of(BodyOwner::Def(def), &[]) else {
                break Stands::Nothing;
            };
            let body = program.body(id);
            let value = behind(body, body.root);
            match body.expr(value).kind {
                ExprKind::Name(NameRef::Let(next)) => def = next,
                _ => break by_itself(calls, id, value),
            }
        };
        self.0.extend(way.into_iter().map(|def| (def, found)));
        found
    }
}

/// What a value is that is no local and no `let`, with nothing around it that
/// only converts it.
fn by_itself(calls: &Calls<'_>, id: BodyId, value: ExprId) -> Stands {
    let program = calls.program();
    let types = &program.types;
    let expr = program.body(id).expr(value);
    let is_stream = is_stream(types, expr.ty);
    match &expr.kind {
        ExprKind::Lambda(lambda) => return Stands::Unit(Unit::Lambda(id, *lambda)),
        ExprKind::Name(NameRef::Function { def, type_args }) => {
            let body = body_of(program, BodyOwner::Def(*def), type_args);
            return body.map_or(Stands::Nothing, |body| Stands::Unit(Unit::Body(body)));
        }
        ExprKind::Name(NameRef::Entry { entry, .. }) => return Stands::Entry(*entry),
        ExprKind::Name(NameRef::ClientFn(_)) | ExprKind::Error(_) => return Stands::Nothing,
        ExprKind::Call(call) if is_stream => match &call.callee {
            Callee::Library { entry, .. } => return made_by(program, *entry, id, value),
            Callee::ClientFn(_) => return Stands::Nothing,
            _ => {}
        },
        // The rows of a query (§18.7).
        ExprKind::Operation { .. } if is_stream => return Stands::Nothing,
        _ => {}
    }
    match shape(types, expr.ty) {
        Some(_) => type_of_value(types, expr.ty).map_or(Stands::Nothing, Stands::Some),
        None => Stands::Nothing,
    }
}

/// What the stream is that a call of this entry yields.
fn made_by(program: &Program, entry: EntryRef, id: BodyId, value: ExprId) -> Stands {
    let types = &program.types;
    if Known::of(types, entry).is_some_and(Known::makes_a_stream) {
        return Stands::Stream(id, value);
    }
    // One that yields what its block does has a type parameter for its result.
    let known = program.entry(entry);
    let result = known.and_then(|known| known.signature.result.ty());
    let is_its_own = result.is_none_or(|ty| shape(types, ty).is_some());
    let ty = type_of_value(types, program.body(id).expr(value).ty);
    match ty {
        Some(ty) if !is_its_own => Stands::Some(ty),
        _ => Stands::Nothing,
    }
}

/// The body of something for these type arguments, or the one that serves them
/// all.
fn body_of(program: &Program, owner: BodyOwner, type_args: &[Ty]) -> Option<BodyId> {
    let body = program.body_of(owner, type_args);
    body.or_else(|| program.body_of(owner, &[]))
}

enum Shape {
    Function,
    Stream,
}

/// Whether functions or streams have this type, where `null` is left aside.
fn shape(types: &Types, ty: Ty) -> Option<Shape> {
    match types.kind(types.resolve(types.without_null(ty))) {
        TyKind::Function(..) => Some(Shape::Function),
        TyKind::Stream(_) => Some(Shape::Stream),
        _ => None,
    }
}

/// Whether a library function runs its argument for the parameter at this place,
/// and lets out what that throws before it returns.
///
/// It runs what its own signature calls a function. Where that has a type
/// parameter, the entry does not know that it has a function and only hands it on;
/// one that may be `null` is kept for later (SFI-254).
///
/// A connection's `each` and `fold` are over with their block when they return, and
/// still count as running nothing. Each message has a turn of its own (§16.4(3)). If
/// the block fails in one, the connection is closed and the call of `each` never
/// returns (§16.5(1)), so nobody around it sees the error.
#[must_use]
pub fn is_run_by(program: &Program, entry: EntryRef, param: u32) -> bool {
    let types = &program.types;
    let is_later = match Known::of(types, entry) {
        Some(Known::AfterCommit | Known::AfterResponse | Known::Each | Known::Fold) => true,
        known => known.is_some_and(Known::makes_a_stream),
    };
    !is_later && takes_a_function(program, entry, param)
}

fn takes_a_function(program: &Program, entry: EntryRef, param: u32) -> bool {
    let known = program.entry(entry);
    let param = known.and_then(|known| known.signature.params.get(param as usize));
    let ty = param.and_then(|param| param.ty());
    ty.is_some_and(|ty| is_function(&program.types, ty))
}

/// The types of the streams that a library function has read when it returns, where
/// it is a value of this type. Nobody says there which streams it is given.
///
/// One that makes a stream of others reads them later. It is a node by its name:
/// see [`Follow::makes_a_stream`].
pub fn read_by(program: &Program, entry: EntryRef, ty: Ty) -> impl Iterator<Item = TypeId> {
    let types = &program.types;
    let params = match Known::of(types, entry) {
        Some(Known::Collect) => params_of(types, ty),
        _ => &[],
    };
    let streams = params.iter().filter(|&&ty| is_stream(types, ty));
    streams.filter_map(|&ty| type_of_value(types, ty))
}

fn params_of(types: &Types, ty: Ty) -> &[Ty] {
    match types.kind(types.resolve(types.without_null(ty))) {
        TyKind::Function(params, _) => params,
        _ => &[],
    }
}

/// Those parameters in a function type which take functions themselves, with their
/// places and types.
pub fn function_params(types: &Types, ty: Ty) -> impl Iterator<Item = (u32, Ty)> {
    let params = (0..).zip(params_of(types, ty).iter().copied());
    params.filter(|&(_, ty)| is_function(types, types.without_null(ty)))
}

/// Goes along a walk over a body. [`enter`](Follower::enter) is called for each
/// node, also for those of the lambdas, since a lambda can use what a `let` before
/// it stands for.
#[derive(Debug)]
pub struct Follower<'a, 'p> {
    calls: &'a Calls<'p>,
    lets: &'a mut Lets,
    id: BodyId,
    body: &'p Body,
    /// The parameters and the immutable `let`s that are functions or streams, as
    /// far as the walk has come. A stream that is a parameter is one of its type.
    locals: FxHashMap<LocalId, Stands>,
}

impl<'a, 'p> Follower<'a, 'p> {
    /// Starts before the root of a body.
    pub fn new(calls: &'a Calls<'p>, lets: &'a mut Lets, id: BodyId) -> Follower<'a, 'p> {
        let body = calls.program().body(id);
        let mut follower = Follower {
            calls,
            lets,
            id,
            body,
            locals: FxHashMap::default(),
        };
        for &local in &body.params {
            if let LocalOrigin::Param(n) | LocalOrigin::Earlier(n) = body.local(local).origin {
                follower.param(local, ParamOf::Own(n));
            }
        }
        follower
    }

    fn types(&self) -> &'p Types {
        &self.calls.program().types
    }

    fn param(&mut self, local: LocalId, param: ParamOf) {
        if let Some(Shape::Function) = shape(self.types(), self.body.local(local).ty) {
            self.locals.insert(local, Stands::Param(param));
        }
    }

    /// The function that the value of the whole body is, if it is one.
    pub fn value(&mut self) -> Option<Function> {
        self.function(self.body.root)
    }

    /// What is to be known of a node beside its acts, if there is anything.
    pub fn enter(&mut self, node: Node) -> Option<Follow> {
        let found = match node {
            Node::Lambda(lambda) => {
                for (n, &local) in (0..).zip(&self.body.lambda(lambda).params) {
                    self.param(local, ParamOf::Lambda(lambda, n));
                }
                return None;
            }
            Node::Pat(_) => return None,
            Node::Stmt(id) => match &self.body.stmt(id).kind {
                StmtKind::Let { pat, value, .. } => {
                    if let PatKind::Bind(local) = self.body.pat(*pat).kind
                        && shape(self.types(), self.body.local(local).ty).is_some()
                    {
                        let value = self.stands_for(*value);
                        self.locals.insert(local, value);
                    }
                    return None;
                }
                StmtKind::Parallel(branches) => {
                    let branches = branches.iter().map(|branch| Function {
                        what: Stands::Unit(Unit::Lambda(self.id, branch.lambda)),
                        // A branch has no parameters, so nothing is asked of it.
                        ty: Ty::VOID,
                    });
                    Follow {
                        runs: branches.collect(),
                        ..Follow::default()
                    }
                }
                _ => return None,
            },
            Node::Expr(id) => match &self.body.expr(id).kind {
                ExprKind::Name(NameRef::Entry { entry, .. }) => {
                    self.stream_maker(*entry, self.body.expr(id).ty)?
                }
                ExprKind::Call(call) | ExprKind::Update { call, .. } => self.call(call),
                ExprKind::Operation {
                    subject: Subject::Table { .. } | Subject::Value(_),
                    args,
                    ..
                } => {
                    let values = args.iter().filter_map(|arg| match arg.value {
                        ArgValue::Expr(value) => Some(value),
                        ArgValue::Type(_) | ArgValue::Job { .. } => None,
                    });
                    Follow {
                        runs: values.filter_map(|value| self.function(value)).collect(),
                        ..Follow::default()
                    }
                }
                ExprKind::For {
                    over: Over::Stream(all),
                    ..
                } => Follow {
                    reads: vec![self.stands_for(*all)],
                    ..Follow::default()
                },
                _ => return None,
            },
        };
        (found != Follow::default()).then_some(found)
    }

    fn stands_for(&mut self, value: ExprId) -> Stands {
        let value = behind(self.body, value);
        let expr = self.body.expr(value);
        match &expr.kind {
            ExprKind::Name(NameRef::Let(def)) => return self.lets.of(self.calls, *def),
            ExprKind::Local(local) if self.locals.contains_key(local) => {
                return self.locals[local];
            }
            // The callee is no stream, so this goes one step down at most.
            ExprKind::Call(call) if is_stream(self.types(), expr.ty) => {
                if let Callee::Value(callee) = call.callee
                    && let Stands::Entry(entry) = self.stands_for(callee)
                {
                    return made_by(self.calls.program(), entry, self.id, value);
                }
            }
            _ => {}
        }
        by_itself(self.calls, self.id, value)
    }

    fn function(&mut self, value: ExprId) -> Option<Function> {
        let ty = self.body.expr(value).ty;
        let is_function = matches!(shape(self.types(), ty), Some(Shape::Function));
        is_function.then(|| Function {
            what: self.stands_for(value),
            ty,
        })
    }

    fn call(&mut self, call: &'p Call) -> Follow {
        let program = self.calls.program();
        // The value of a context is kept, and a job is given data.
        let args = call
            .args
            .iter()
            .filter_map(|arg| match (arg.param, arg.value) {
                (ArgParam::Param(n) | ArgParam::Position(n), ArgValue::Expr(value)) => {
                    Some((n, value))
                }
                _ => None,
            });
        let (def, type_args) = match &call.callee {
            Callee::Function { def, type_args } => (*def, &type_args[..]),
            Callee::Job(def) | Callee::ClientFn(def) => (*def, &[][..]),
            Callee::Library { entry, .. } => return self.library(*entry, args),
            Callee::Value(callee) => {
                let ty = self.body.expr(*callee).ty;
                let what = self.stands_for(*callee);
                if let Stands::Entry(entry) = what {
                    return self.library(entry, args);
                }
                return Follow {
                    callee: Some(Function { what, ty }),
                    given: self.given(args),
                    ..Follow::default()
                };
            }
            // They keep what they are given, and run nothing.
            Callee::Record(_)
            | Callee::Error(_)
            | Callee::Case(_)
            | Callee::Convert
            | Callee::Parse(_)
            | Callee::Cases(_) => return Follow::default(),
        };
        let given = self.given(args);
        let signature = program.def(def).kind.signature();
        let left_out = call.defaults.iter().filter_map(|&n| {
            let ParamDefault::Site(site) = signature?.params.get(n as usize)?.default else {
                return None;
            };
            Some((n, body_of(program, BodyOwner::Site(site), type_args)?))
        });
        let left_out: Vec<(u32, BodyId)> = left_out.collect();
        let types = self.types();
        let is_function =
            |id: BodyId| matches!(shape(types, program.body(id).result), Some(Shape::Function));
        if given.is_empty() && !left_out.iter().any(|&(_, id)| is_function(id)) {
            return Follow::default();
        }
        // A function of a `client` has none: another service runs it.
        let body = body_of(program, BodyOwner::Def(def), type_args);
        Follow {
            callee: Some(Function {
                what: body.map_or(Stands::Nothing, |body| Stands::Unit(Unit::Body(body))),
                // Its parameters are asked for by its name.
                ty: Ty::VOID,
            }),
            given,
            left_out,
            ..Follow::default()
        }
    }

    fn given(&mut self, args: impl Iterator<Item = (u32, ExprId)>) -> Vec<(u32, Function)> {
        args.filter_map(|(n, value)| Some((n, self.function(value)?)))
            .collect()
    }

    /// What a library function does with its arguments.
    fn library(&mut self, entry: EntryRef, args: impl Iterator<Item = (u32, ExprId)>) -> Follow {
        let args = args.filter_map(|(n, value)| {
            let ty = self.body.expr(value).ty;
            let what = shape(self.types(), ty).map(|_| self.stands_for(value))?;
            Some((n, Function { what, ty }))
        });
        let args: Vec<(u32, Function)> = args.collect();
        self.done_with(entry, args)
    }

    /// What a function of the library that makes streams does wherever it is
    /// called as a value of this type: with some values of the types that it takes.
    fn stream_maker(&self, entry: EntryRef, ty: Ty) -> Option<Follow> {
        let types = self.types();
        if !Known::of(types, entry).is_some_and(Known::makes_a_stream) {
            return None;
        }
        let some = |(n, &ty)| {
            shape(types, ty)?;
            let what = type_of_value(types, ty).map_or(Stands::Nothing, Stands::Some);
            Some((n, Function { what, ty }))
        };
        let args = (0..).zip(params_of(types, ty)).filter_map(some).collect();
        Some(self.done_with(entry, args))
    }

    /// What a library function does with these functions and streams.
    fn done_with(&self, entry: EntryRef, args: Vec<(u32, Function)>) -> Follow {
        let program = self.calls.program();
        let types = self.types();
        let known = Known::of(types, entry);
        let makes_a_stream = known.is_some_and(Known::makes_a_stream);
        let mut follow = Follow::default();
        for (n, value) in args {
            if is_stream(types, value.ty) {
                if makes_a_stream || known == Some(Known::Collect) {
                    follow.reads.push(value.what);
                }
                continue;
            }
            let runs = match makes_a_stream {
                true => takes_a_function(program, entry, n),
                false => is_run_by(program, entry, n),
            };
            if runs {
                follow.runs.push(value);
            }
        }
        follow.makes_a_stream =
            makes_a_stream && !(follow.runs.is_empty() && follow.reads.is_empty());
        follow
    }
}
