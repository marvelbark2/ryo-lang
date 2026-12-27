//! A body: the unit that is checked, cached, analysed and lowered.

use super::{Expr, Pat, Stmt};
use super::{ExprId, LambdaId, LocalId, PatId, StmtId};
use crate::ty::{DefId, EntryRef, Id, IdVec, SiteId, Ty};
use ryo_base::{Span, Symbol};
use ryo_sig::Effects;

/// Whose body it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BodyOwner {
    /// Of a declaration with a block, or of a `let`.
    Def(DefId),
    /// Of an expression in a header.
    Site(SiteId),
    /// Of the default of a parameter of a library entry.
    EntryDefault {
        /// The entry.
        entry: EntryRef,
        /// The parameter's place, from 0.
        param: u32,
    },
}

/// What a body is for. It follows from the owner; a lambda is no body of its
/// own but a part of the one it is written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BodyKind {
    /// A function or a component.
    Function,
    /// A route.
    Route,
    /// A job.
    Job,
    /// An `on` handler.
    Handler,
    /// A context.
    Context,
    /// A test.
    Test,
    /// The value of a top-level `let`.
    Let,
    /// A `require` of a group: a block with that one statement.
    Guard,
    /// The query behind `in` of a route's parameter.
    Scope,
    /// The value of an option.
    Option,
    /// The condition of a policy.
    Policy,
    /// The default of a parameter, a field or a column.
    Default,
    /// The condition of an invariant.
    Invariant,
}

/// A variable of a body: whatever a name inside it can be bound to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Local {
    /// The name; `it` for the implicit ones, and `_` for a parameter without
    /// a name.
    pub name: Symbol,
    /// The type.
    pub ty: Ty,
    /// Where it is declared. An implicit one has the span of the construct
    /// that declares it.
    pub span: Span,
    /// What declares it.
    pub origin: LocalOrigin,
    /// Where its type is written, if it is the parameter of a lambda and has
    /// one. The other types written in a body are in its statements and
    /// arguments, and those of a declaration's parameters in its header.
    pub written: Option<Span>,
}

impl Local {
    /// Whether it can be assigned.
    #[must_use]
    pub const fn is_var(&self) -> bool {
        matches!(self.origin, LocalOrigin::Var)
    }
}

/// What declares a local.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LocalOrigin {
    /// The parameter of the declaration at this place.
    Param(u32),
    /// In a default or an `in` scope: the parameter at this place, before the
    /// one that the body belongs to. It is a parameter of this body, which has
    /// those that it names and no others.
    Earlier(u32),
    /// A `let`.
    Let,
    /// A `var`.
    Var,
    /// A name of a `for`.
    For,
    /// A pattern.
    Pattern,
    /// `catch e =>`.
    Catch,
    /// The parameter at this place of a lambda, or of a trailing block.
    Lambda(u32),
    /// `it`.
    It(ItRole),
    /// The value before a `?.`, where it is not `null`. No program names it.
    Receiver,
}

/// What `it` stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ItRole {
    /// The only parameter of a trailing block.
    Param,
    /// The subject of a projection.
    Subject,
    /// The stored row, in the changes of an `update`.
    StoredRow,
    /// The row that a policy or a column's condition is about.
    PolicyRow,
}

/// A lambda, a trailing block or a branch of `parallel`.
#[derive(Debug, Clone, PartialEq)]
pub struct Lambda {
    /// The parameters.
    pub params: Vec<LocalId>,
    /// The body.
    pub body: ExprId,
    /// The type of its result.
    pub result: Ty,
    /// Where it stands.
    pub span: Span,
    /// The locals declared outside of it that it uses, in the order of their
    /// ids. [`BodyBuilder::finish`](super::BodyBuilder::finish) and
    /// [`Body::edit`] compute them.
    pub captures: Vec<LocalId>,
    /// What a later task finds out about it.
    pub slots: Slots,
}

/// A context: a declared one, or `req`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ContextRef {
    /// `req`.
    Request,
    /// A `context` declaration.
    Def(DefId),
}

/// The errors that can leave a body or a call.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ErrorSet {
    errors: Vec<DefId>,
    any: bool,
}

impl ErrorSet {
    /// The empty set: nothing is thrown.
    #[must_use]
    pub const fn new() -> ErrorSet {
        ErrorSet {
            errors: Vec::new(),
            any: false,
        }
    }

    /// The set of these errors, and of an unknown one if `any` is set.
    #[must_use]
    pub fn of(errors: impl IntoIterator<Item = DefId>, any: bool) -> ErrorSet {
        ErrorSet {
            errors: sorted(errors),
            any,
        }
    }

    /// The errors, in the order of their ids.
    #[must_use]
    pub fn errors(&self) -> &[DefId] {
        &self.errors
    }

    /// Whether an error that is not known here can be thrown, as by a
    /// function value.
    #[must_use]
    pub const fn any(&self) -> bool {
        self.any
    }

    /// Whether nothing is thrown.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.errors.is_empty() && !self.any
    }

    /// Whether `error` is in the set by name.
    #[must_use]
    pub fn contains(&self, error: DefId) -> bool {
        self.errors.binary_search(&error).is_ok()
    }

    /// Adds the members of `other` and returns whether that changed anything.
    pub fn add(&mut self, other: &ErrorSet) -> bool {
        let before = (self.errors.len(), self.any);
        self.errors = sorted(self.errors.iter().chain(&other.errors).copied());
        self.any |= other.any;
        before != (self.errors.len(), self.any)
    }
}

pub(super) fn sorted<T: Ord>(items: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut items: Vec<T> = items.into_iter().collect();
    items.sort_unstable();
    items.dedup();
    items
}

/// What later tasks find out about a body or a lambda. `None` says "not
/// computed", which is not the same as empty or `false`.
///
/// What a lambda does belongs to the body it is written in as well (§10.3(3)),
/// unless `after_commit` or `after_response` is given it, and it has slots of
/// its own beside. Only `can_wait` asks whether anything calls it (D-47).
/// Those of a route take in what binding its parameters does: rows are
/// read, scopes and defaults run, and ids are resolved. `can_wait` alone does
/// not: it says how the body is called, with its parameters at hand. What the
/// guards of its groups and the functions of its option `use` do is not in
/// them: these are bodies with slots of their own.
///
/// The functions in the other options that hold for a route count in its slots,
/// too, but for `can_wait`. Of those in `error_page` and `invalid` only the lists
/// have anything: which contexts and tables they use. Such a function has a turn
/// of its own (§13.6(3)), so its errors, its effects at whatever time and its
/// `sql` are in its own slots alone. That goes for an effect of a context as well,
/// if nothing but the page reads the context. The turn of the route evaluates such
/// a context all the same if it is a guard (§12.6(3)); whoever has to know what a
/// guard does asks the slots of the context.
///
/// A call runs what it is given for a parameter that is function-typed, and so
/// it can throw what a lambda there throws, and waits if the lambda can. A
/// parameter of any other type keeps the function or hands it on, a nullable
/// function type included, such as that of `key` in `rate`. So what a lambda
/// given for one throws does not come out of the call, and the call does not
/// wait for it; nor does the body that has the call. What the lambda does and
/// what it reads, contexts included, is in the slots either way (§10.3(3),
/// §10.5). Whoever calls such a value later has the errors of every function
/// that has its type. A type parameter is what its type argument is.
///
/// To resolve an id is to read its table (§12.4(9), §21.3(2)). It happens to
/// every `id<T>` that a request brings in its path, its query string or its
/// body, at whatever depth in the type of the parameter, if `T` has a policy
/// for `read`: the route reads the database and the table, and the policy
/// reads its contexts, whose errors leave the route. The ids in what a socket
/// receives are resolved in the turn of each message (§16.4(3)). So there the
/// same counts for the body that calls `each` or `fold`, but for the errors,
/// which end the connection. An id of any other table is not looked up, nor
/// is one that a job is given.
///
/// Policies are off in a lambda given to `sudo` and in the body of a test
/// (§21.5(1), §29.6(2)). So nothing that a policy reads, does or throws is in
/// the slots of the two, nor in those of a lambda in them that is over before
/// the call it is given to, such as one given to `with_context`, or that is a
/// branch of a `parallel`. What they only make and what runs later is not
/// exempt: any other lambda, a function as a value, the producer of a stream,
/// and what `after_commit` and `after_response` are given. What the policies
/// of the statements in those do counts, in the slots around them, too.
///
/// Lists are in the order of the ids; [`Slots::sort`] restores it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Slots {
    /// The errors that can leave it.
    pub errors: Option<ErrorSet>,
    /// Its effects, without those of the next two.
    pub effects: Option<Effects>,
    /// The effects of the blocks it gives to `after_commit` (D-57).
    pub after_commit: Option<Effects>,
    /// The effects of the blocks it gives to `after_response` (D-57).
    pub after_response: Option<Effects>,
    /// The contexts read because policies of the tables it uses read them,
    /// where policies are on. Here and in the next, one that a `with_context`
    /// around the reading sets is listed like any other (§10.5).
    pub policy_contexts: Option<Vec<ContextRef>>,
    /// The contexts read otherwise.
    pub contexts: Option<Vec<ContextRef>>,
    /// The tables read. A table counts in the body that names it to read it,
    /// follows a relation to it or gets a row of it from a path, whether or
    /// not a query runs there. A body that runs a query it was given has the
    /// effect of reading and does not list the table: whoever made the query
    /// does.
    pub tables_read: Option<Vec<DefId>>,
    /// The tables written. A table counts in the body that has the call which
    /// writes, be it a member of the table, of a row or of a query, also of
    /// one that the body was given; and so do the tables that a deletion
    /// reaches (§17.7).
    pub tables_written: Option<Vec<DefId>>,
    /// Whether it can run an `sql` literal.
    pub runs_sql: Option<bool>,
    /// Whether it can wait.
    pub can_wait: Option<bool>,
}

impl Slots {
    /// Every slot computed, and nothing in any of them.
    #[must_use]
    pub fn empty() -> Slots {
        Slots {
            errors: Some(ErrorSet::new()),
            effects: Some(Effects::NONE),
            after_commit: Some(Effects::NONE),
            after_response: Some(Effects::NONE),
            policy_contexts: Some(Vec::new()),
            contexts: Some(Vec::new()),
            tables_read: Some(Vec::new()),
            tables_written: Some(Vec::new()),
            runs_sql: Some(false),
            can_wait: Some(false),
        }
    }

    /// Whether every slot is computed.
    #[must_use]
    pub const fn is_complete(&self) -> bool {
        self.errors.is_some()
            && self.effects.is_some()
            && self.after_commit.is_some()
            && self.after_response.is_some()
            && self.policy_contexts.is_some()
            && self.contexts.is_some()
            && self.tables_read.is_some()
            && self.tables_written.is_some()
            && self.runs_sql.is_some()
            && self.can_wait.is_some()
    }

    /// Sorts the lists and drops what is in them twice.
    pub fn sort(&mut self) {
        for list in [&mut self.policy_contexts, &mut self.contexts]
            .into_iter()
            .flatten()
        {
            *list = sorted(list.drain(..));
        }
        for list in [&mut self.tables_read, &mut self.tables_written]
            .into_iter()
            .flatten()
        {
            *list = sorted(list.drain(..));
        }
    }
}

/// A definition or a library entry that a body names, and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Use {
    /// What is named.
    pub target: UseTarget,
    /// How.
    pub how: UseKind,
    /// The expression that names it.
    pub expr: ExprId,
    /// The innermost lambda around that expression.
    pub lambda: Option<LambdaId>,
}

/// What a body names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UseTarget {
    /// A definition of the program or a type of the library.
    Def(DefId),
    /// A function of the library.
    Entry(EntryRef),
}

/// How a body names something.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UseKind {
    /// It is called: an edge of the call graph.
    Called,
    /// It is passed as a value, and may be called wherever that goes.
    Passed,
    /// It is read: a context, a `let`, a table, or a type in an argument.
    Read,
    /// It is the job given to a library entry of form 3. That starts it
    /// later, which counts as no call here.
    JobArgument,
}

/// The checked form of one body.
///
/// Its nodes lie in vectors and name each other by id. The ids are dense, and
/// they mean nothing outside of this body. Nothing in a body names a node or
/// a local of another one: a default and an `in` scope have the parameters
/// they can see as parameters of their own, and a lambda shares the vectors
/// of the body it is written in.
///
/// A body is made by [`BodyBuilder`](super::BodyBuilder) and changed through
/// [`Body::edit`].
#[derive(Debug, Clone, PartialEq)]
pub struct Body {
    /// Whose body it is.
    pub owner: BodyOwner,
    /// For a function with type parameters, the type arguments of this body,
    /// as written (§5.9(4)); for a default or an invariant of a generic type,
    /// those of the type.
    pub type_args: Vec<Ty>,
    /// What it is for.
    pub kind: BodyKind,
    /// The type of its result. For a route that is no `ws`, it is the type
    /// that its results share, or the library's `Response` if they share
    /// none, or `never` if there is none; when they are converted (§13.1) it
    /// is `Response`.
    pub result: Ty,
    /// Where it stands: its block or expression.
    pub span: Span,
    /// The parameters. A policy has `it`; an invariant has none, for it reads
    /// fields by their names.
    pub params: Vec<LocalId>,
    /// The expression that is the body.
    pub root: ExprId,
    /// What later tasks find out about it.
    pub slots: Slots,
    pub(super) exprs: IdVec<ExprId, Expr>,
    pub(super) stmts: IdVec<StmtId, Stmt>,
    pub(super) pats: IdVec<PatId, Pat>,
    pub(super) locals: IdVec<LocalId, Local>,
    pub(super) lambdas: IdVec<LambdaId, Lambda>,
    pub(super) uses: Vec<Use>,
    pub(super) mentions: Vec<super::Mention>,
    /// The uppermost nodes of what edits have cut off, in order. They keep
    /// their ids.
    pub(super) detached: Vec<super::Node>,
    /// The locals that a node declared before an edit made something else of
    /// it, and that nothing declares now, in order. They keep their ids, too.
    pub(super) dropped: Vec<LocalId>,
}

macro_rules! tables {
    ($($(#[$meta:meta])* $all:ident $one:ident: $id:ident => $item:ident;)*) => {
        impl Body {$(
            #[doc = concat!("Every ", stringify!($one), ", by id.")]
            #[must_use]
            pub const fn $all(&self) -> &IdVec<$id, $item> {
                &self.$all
            }

            #[doc = concat!("The ", stringify!($one), " with this id.")]
            ///
            /// # Panics
            ///
            /// If the id is of another body.
            #[must_use]
            pub fn $one(&self, id: $id) -> &$item {
                &self.$all[id]
            }
        )*}
    };
}

tables! {
    exprs expr: ExprId => Expr;
    stmts stmt: StmtId => Stmt;
    pats pat: PatId => Pat;
    locals local: LocalId => Local;
    lambdas lambda: LambdaId => Lambda;
}

impl Body {
    /// The definitions and library entries the body names, in the order
    /// written. A default that a call evaluates is not in the list, for it has
    /// a body of its own; nor is a type that only a pattern or an annotation
    /// names, for nothing is called, passed or read there.
    #[must_use]
    pub fn uses(&self) -> &[Use] {
        &self.uses
    }

    /// The names in the types written in the body, in the order written.
    #[must_use]
    pub fn mentions(&self) -> &[super::Mention] {
        &self.mentions
    }

    /// The slots of a lambda, for the task that computes them.
    ///
    /// # Panics
    ///
    /// If the id is of another body.
    pub fn lambda_slots_mut(&mut self, id: LambdaId) -> &mut Slots {
        &mut self.lambdas[id].slots
    }

    /// The span of a node.
    ///
    /// # Panics
    ///
    /// If the id is of another body.
    #[must_use]
    pub fn span_of(&self, node: super::Node) -> Span {
        match node {
            super::Node::Expr(id) => self.exprs[id].span,
            super::Node::Stmt(id) => self.stmts[id].span,
            super::Node::Pat(id) => self.pats[id].span,
            super::Node::Lambda(id) => self.lambdas[id].span,
        }
    }

    /// The number of nodes of all kinds, those cut off included.
    #[must_use]
    pub fn node_count(&self) -> usize {
        self.exprs.len() + self.stmts.len() + self.pats.len() + self.lambdas.len()
    }

    /// Whether an id is one of this body's.
    pub(super) fn has(&self, node: super::Node) -> bool {
        match node {
            super::Node::Expr(id) => id.index() < self.exprs.len(),
            super::Node::Stmt(id) => id.index() < self.stmts.len(),
            super::Node::Pat(id) => id.index() < self.pats.len(),
            super::Node::Lambda(id) => id.index() < self.lambdas.len(),
        }
    }
}
