//! Building bodies by hand or from a checker.

use super::body::{Body, BodyKind, BodyOwner, Lambda, Local, LocalOrigin, Slots};
use super::node::{Expr, ExprKind, Pat, PatKind, Stmt, StmtKind};
use super::tree::{self, TreeError};
use super::{ExprId, LambdaId, LocalId, Mention, PatId, StmtId};
use crate::ty::{IdVec, Ty, Types};
use ryo_base::{Span, Symbol};

/// Builds one body, from the leaves to the root: a node is added after the
/// nodes in it, and gets the next id.
///
/// ```
/// use ryo_base::SourceDb;
/// use ryo_sema::hir::{BinaryOp, BodyBuilder, BodyKind, BodyOwner, ExprKind, LocalOrigin};
/// use ryo_sema::ty::{Ty, Types};
///
/// let mut sources = SourceDb::new();
/// let file = sources.add("double.ryo", "fn double(n: int) { n + n }").unwrap();
/// let span = sources.file(file).full_span();
/// let mut types = Types::new();
/// let double = types.add_def("double");
/// let mut b = BodyBuilder::new(BodyOwner::Def(double), BodyKind::Function, span);
/// let n = b.param(types.name("n"), Ty::INT, span, LocalOrigin::Param(0));
/// let left = b.expr(Ty::INT, span, ExprKind::Local(n));
/// let right = b.expr(Ty::INT, span, ExprKind::Local(n));
/// let sum = b.expr(Ty::INT, span, ExprKind::Binary { op: BinaryOp::Add, left, right });
/// let body = b.finish(sum, Ty::INT, &types).unwrap();
/// assert_eq!(body.exprs().len(), 3);
/// ```
#[derive(Debug)]
pub struct BodyBuilder {
    owner: BodyOwner,
    type_args: Vec<Ty>,
    kind: BodyKind,
    span: Span,
    params: Vec<LocalId>,
    exprs: IdVec<ExprId, Expr>,
    stmts: IdVec<StmtId, Stmt>,
    pats: IdVec<PatId, Pat>,
    locals: IdVec<LocalId, Local>,
    lambdas: IdVec<LambdaId, Lambda>,
    mentions: Vec<Mention>,
}

impl BodyBuilder {
    /// A body without nodes.
    #[must_use]
    pub const fn new(owner: BodyOwner, kind: BodyKind, span: Span) -> BodyBuilder {
        BodyBuilder {
            owner,
            type_args: Vec::new(),
            kind,
            span,
            params: Vec::new(),
            exprs: IdVec::new(),
            stmts: IdVec::new(),
            pats: IdVec::new(),
            locals: IdVec::new(),
            lambdas: IdVec::new(),
            mentions: Vec::new(),
        }
    }

    /// Makes it the body for these type arguments.
    #[must_use]
    pub fn with_type_args(mut self, type_args: Vec<Ty>) -> BodyBuilder {
        self.type_args = type_args;
        self
    }

    /// Adds a local. The node that declares it names it.
    pub fn local(&mut self, name: Symbol, ty: Ty, span: Span, origin: LocalOrigin) -> LocalId {
        self.locals.push(Local {
            name,
            ty,
            span,
            origin,
            written: None,
        })
    }

    /// Adds a local that is the next parameter of the body.
    pub fn param(&mut self, name: Symbol, ty: Ty, span: Span, origin: LocalOrigin) -> LocalId {
        let id = self.local(name, ty, span, origin);
        self.params.push(id);
        id
    }

    /// Adds a name in a type that is written in the body.
    pub fn mention(&mut self, name: Mention) {
        self.mentions.push(name);
    }

    /// Adds an expression.
    pub fn expr(&mut self, ty: Ty, span: Span, kind: ExprKind) -> ExprId {
        self.exprs.push(Expr { ty, span, kind })
    }

    /// Adds a statement.
    pub fn stmt(&mut self, span: Span, kind: StmtKind) -> StmtId {
        self.stmts.push(Stmt { span, kind })
    }

    /// Adds a pattern.
    pub fn pat(&mut self, ty: Ty, span: Span, kind: PatKind) -> PatId {
        self.pats.push(Pat { ty, span, kind })
    }

    /// Adds a lambda, for [`ExprKind::Lambda`] or a branch of `parallel`.
    pub fn lambda(
        &mut self,
        params: Vec<LocalId>,
        body: ExprId,
        result: Ty,
        span: Span,
    ) -> LambdaId {
        self.lambdas.push(Lambda {
            params,
            body,
            result,
            span,
            captures: Vec::new(),
            slots: Slots::default(),
        })
    }

    /// The expressions added so far.
    #[must_use]
    pub const fn exprs(&self) -> &IdVec<ExprId, Expr> {
        &self.exprs
    }

    /// The patterns added so far.
    #[must_use]
    pub const fn pats(&self) -> &IdVec<PatId, Pat> {
        &self.pats
    }

    /// The statements added so far.
    #[must_use]
    pub const fn stmts(&self) -> &IdVec<StmtId, Stmt> {
        &self.stmts
    }

    /// The locals added so far.
    #[must_use]
    pub const fn locals(&self) -> &IdVec<LocalId, Local> {
        &self.locals
    }

    /// The lambdas added so far.
    #[must_use]
    pub const fn lambdas(&self) -> &IdVec<LambdaId, Lambda> {
        &self.lambdas
    }

    /// An expression added before, to change what only its surroundings
    /// decide: the type of a literal, or the node around a branch.
    ///
    /// # Panics
    ///
    /// If the id is of another body, as for the next three.
    pub fn expr_mut(&mut self, id: ExprId) -> &mut Expr {
        &mut self.exprs[id]
    }

    /// A pattern added before; its type may follow from a value written after
    /// it.
    ///
    /// # Panics
    ///
    /// As [`expr_mut`](BodyBuilder::expr_mut).
    pub fn pat_mut(&mut self, id: PatId) -> &mut Pat {
        &mut self.pats[id]
    }

    /// A local added before.
    ///
    /// # Panics
    ///
    /// As [`expr_mut`](BodyBuilder::expr_mut).
    pub fn local_mut(&mut self, id: LocalId) -> &mut Local {
        &mut self.locals[id]
    }

    /// A lambda added before.
    ///
    /// # Panics
    ///
    /// As [`expr_mut`](BodyBuilder::expr_mut).
    pub fn lambda_mut(&mut self, id: LambdaId) -> &mut Lambda {
        &mut self.lambdas[id]
    }

    /// The body whose expression is `root` and whose result has the type
    /// `result`. Its slots are not computed; its uses and the captures of its
    /// lambdas are.
    ///
    /// # Errors
    ///
    /// If the nodes are not one tree with that root, or a local is not
    /// declared once and used within reach.
    pub fn finish(self, root: ExprId, result: Ty, types: &Types) -> Result<Body, TreeError> {
        let BodyBuilder {
            owner,
            type_args,
            kind,
            span,
            params,
            exprs,
            stmts,
            pats,
            locals,
            lambdas,
            mentions,
        } = self;
        let mut body = Body {
            owner,
            type_args,
            kind,
            result,
            span,
            params,
            root,
            slots: Slots::default(),
            exprs,
            stmts,
            pats,
            locals,
            lambdas,
            uses: Vec::new(),
            mentions,
            detached: Vec::new(),
            dropped: Vec::new(),
        };
        tree::check(&body)?;
        tree::derive(&mut body, types);
        Ok(body)
    }
}
