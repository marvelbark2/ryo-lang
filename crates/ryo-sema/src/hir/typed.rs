//! What the type of a node follows from, for the verifier: from the node and
//! what is in it, by §5.11, §6.10, §7.2, §7.5 and §7.9. The documentation of
//! [`hir`](super#errors) lists what is checked and what is not.

use super::node::{
    At, BinaryOp, Child, Conversion, ExprKind, Handler, LinkTarget, LiteralKind, LogicOp, NameRef,
    Otherwise, Over, PatKind, Place, PlaceRoot, ProjectEntry, RecordEntry, ResultRow, StepKind,
    StmtKind, Subject, TemplateKind, UnaryOp, Within,
};
use super::verify::{HirError, NodeAt, Nodes};
use super::walk::{Node, WalkEvent};
use super::{
    Block, BodyKind, ContextRef, DefKind, ExprId, LocalOrigin, Parent, PatId, SiteKind, StmtId,
};
use crate::ty::{
    ColumnKind, Contents, DeclKind, DefId, Field, Id, ParamOwner, Presence, ResultType, Ty, TyKind,
    Types,
};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::Symbol;
use smallvec::SmallVec;

/// What becomes of the value of an expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Fate {
    /// Something takes it.
    Used,
    /// Nothing does.
    Unused,
    /// Nothing does, and the expression is all there is of a body or a
    /// lambda.
    Whole,
    /// It becomes a response: a result position of a route (§13.1).
    Response,
    /// It is made a response for `respond` or `created` (§13.2). Only a
    /// [`ResultConversion`](ExprKind::ResultConversion) has this one, never
    /// what is in it.
    Given,
}

/// What a pattern is matched against.
#[derive(Clone, Copy)]
enum Matched {
    Value(Ty),
    /// An optional field that a `let` takes apart, which may be absent.
    Maybe(Ty),
    /// What was thrown, in a `catch`.
    Thrown,
}

/// How a value meets another one, which says what may convert it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Meets {
    /// In `==`, `!=` or `x in c`: by rows 3 to 6 of §5.11 (§6.3(1)).
    Equal,
    /// In an order, or `x in a..b`: by rows 4 and 6 (§6.3(3)).
    Ordered,
    /// In `a ?? b`, where the `null` of `a` does not count (§5.12(1)).
    Instead,
    /// Around an arithmetic operator, which takes no refinement (§6.10).
    Operand,
}

/// A value that another one meets, as it is before it is converted.
struct Other {
    ty: Ty,
    /// Whether it is a numeric literal, or `-` before one.
    is_number: bool,
    /// Whether it stays as it is where each of the two could become the other.
    stays: bool,
}

/// The order in which conversions of one value stand, from the inside out:
/// what the value is, then what is known of it, then that it may be `null`.
const fn step(conversion: &Conversion) -> u8 {
    match conversion {
        Conversion::Unrefine => 0,
        Conversion::IntToDecimal
        | Conversion::RowToId
        | Conversion::Record { .. }
        | Conversion::ToError => 1,
        Conversion::Refine { .. } => 2,
        Conversion::Nullable => 3,
        Conversion::Discard => 4,
    }
}

/// The types of the operands and of the result of an arithmetic operator
/// (§6.10), for operands without refinements.
pub(super) fn arithmetic(types: &Types, op: BinaryOp, left: Ty, right: Ty) -> Option<(Ty, Ty, Ty)> {
    use BinaryOp::{Add, Div, Mul, Rem, Sub};
    let result = match (op, left, right) {
        (Add | Sub | Mul | Rem, Ty::INT, Ty::INT) => Ty::INT,
        (Div, Ty::INT, Ty::INT) | (Div, Ty::DURATION, Ty::DURATION) => Ty::DECIMAL,
        (Add | Sub | Mul | Div | Rem, Ty::DECIMAL | Ty::FLOAT, _) if left == right => left,
        (Add, Ty::STR | Ty::BYTES, _) if left == right => left,
        (Add | Sub, Ty::DURATION | Ty::TIME, Ty::DURATION) | (Mul | Div, Ty::DURATION, Ty::INT) => {
            left
        }
        (Mul, Ty::INT, Ty::DURATION) => right,
        (Sub, Ty::TIME, Ty::TIME) => Ty::DURATION,
        (Add, _, _)
            if matches!(types.kind(left), TyKind::List(_))
                && types.try_identity(left) == types.try_identity(right) =>
        {
            left
        }
        _ => return None,
    };
    Some((left, right, result))
}

/// Whether the value of an expression is that of what is in it, so that what is
/// expected of the one is expected of the other (§5.10(1)).
const fn hands_on(kind: &ExprKind) -> bool {
    matches!(
        kind,
        ExprKind::Block(_) | ExprKind::If { .. } | ExprKind::Match { .. } | ExprKind::Catch { .. }
    )
}

/// Adds the types of the fields with one name to `pending`. `false` if the two
/// lists differ in a name, or in whether one of a name can be absent.
fn pair_up(fields: &[Field], others: &[Field], pending: &mut Vec<(Ty, Ty)>) -> bool {
    fields.len() == others.len()
        && fields.iter().all(|field| {
            let same = |other: &&Field| {
                other.name == field.name && other.is_optional() == field.is_optional()
            };
            let other = others.iter().find(same);
            pending.extend(other.map(|other| (field.ty, other.ty)));
            other.is_some()
        })
}

impl<'p> Nodes<'p> {
    pub(super) fn check(&mut self) {
        self.owner();
        for event in self.body.walk() {
            let WalkEvent::Enter(node) = event else {
                continue;
            };
            let at = NodeAt {
                body: self.id,
                node,
            };
            match node {
                Node::Expr(expr) => self.expr(at, expr),
                Node::Stmt(stmt) => self.stmt(at, stmt),
                Node::Pat(pat) => self.pat(at, pat),
                Node::Lambda(lambda) => {
                    let lambda = &self.body.lambdas[lambda];
                    if lambda.result == Ty::VOID {
                        self.fates[lambda.body.index()] = Fate::Whole;
                    }
                    self.is(lambda.body, lambda.result);
                }
            }
        }
        // A route that has no result has the type `never`.
        if self.responds && !self.yielded {
            let result = self.body.result;
            let holds = result == Ty::NEVER || self.is_library(result, "Response");
            self.require(holds, HirError::BodyDiffers(self.id));
        }
    }

    /// Checks the parameters and the result against the owner, and says what
    /// becomes of the value of the whole.
    fn owner(&mut self) {
        let body = self.body;
        let result = body.result;
        let root = body.root;
        let (def, site) = match body.owner {
            super::BodyOwner::Def(def) => (def, None),
            super::BodyOwner::Site(site) => {
                let site = &self.program.sites[site];
                (site.owner, Some(site.kind))
            }
            super::BodyOwner::EntryDefault { entry, param } => {
                let known = self.program.entry(entry);
                let param = known.and_then(|k| k.signature.params.get(param as usize));
                if let Some(ty) = param.and_then(crate::ty::Param::ty) {
                    let ty = self.put(ty, ParamOwner::Entry(entry), &body.type_args);
                    let holds = self.known().has_param(ty) || self.fits(result, ty);
                    self.require(holds, HirError::BodyDiffers(self.id));
                }
                self.is(root, result);
                return;
            }
        };
        let args = &body.type_args;
        let kind = &self.program.defs[def].kind;
        let mut params: Vec<Option<Ty>> = Vec::new();
        match kind {
            DefKind::Route(route) => params.extend(route.params.iter().map(|p| Some(p.ty.ty))),
            DefKind::On(_) => params.push(None),
            _ => {
                let signature = kind.signature();
                params.extend(
                    signature
                        .into_iter()
                        .flat_map(|s| &s.params)
                        .map(|p| p.ty()),
                );
            }
        }
        let owner = ParamOwner::Def(def);
        let mut differs = site.is_none() && body.params.len() != params.len();
        for &local in &body.params {
            let local = &body.locals[local];
            let (LocalOrigin::Param(n) | LocalOrigin::Earlier(n)) = local.origin else {
                continue;
            };
            match params.get(n as usize) {
                Some(&Some(ty)) => {
                    let ty = self.put(ty, owner, args);
                    differs |= !self.known().has_param(ty) && !self.fits(local.ty, ty);
                }
                // A `...` of the library, or what an `on` waits for.
                Some(None) => {
                    differs |= matches!(kind, DefKind::On(on)
                        if !self.is_event(local.ty, on.event.target));
                }
                None => differs = true,
            }
        }
        let expected = match (body.kind, site) {
            (BodyKind::Policy | BodyKind::Invariant, _) => Some(Ty::BOOL),
            (BodyKind::Job | BodyKind::Test | BodyKind::Handler | BodyKind::Guard, _) => {
                Some(Ty::VOID)
            }
            (_, Some(SiteKind::ParamDefault(n))) => params.get(n as usize).copied().flatten(),
            (_, Some(SiteKind::FieldDefault { case, field })) => {
                self.own_field(def, case, field).map(|(ty, _)| ty)
            }
            (_, None) => match kind {
                DefKind::Let(decl) => decl.ty,
                DefKind::Context(context) => Some(context.ty.ty),
                DefKind::Function(function) => match function.signature.result {
                    ResultType::Written(ty) => Some(ty.ty),
                    ResultType::Inferred(ty) => ty,
                },
                DefKind::Route(route) if route.verb == super::Verb::Ws => Some(Ty::VOID),
                _ => None,
            },
            _ => None,
        };
        if let Some(expected) = expected {
            let expected = self.put(expected, owner, args);
            differs |= !self.known().has_param(expected) && !self.fits(result, expected);
        }
        if let Some(SiteKind::Scope(_)) = site {
            let is_query = matches!(
                self.types.kind(self.types.resolve(result)),
                TyKind::Query(_)
            );
            differs |= !is_query && result != Ty::ERROR;
        }
        self.responds = matches!(kind, DefKind::Route(route) if route.verb != super::Verb::Ws)
            && site.is_none();
        if self.responds {
            self.responds_with(root);
        } else {
            if result == Ty::VOID {
                self.fates[root.index()] = Fate::Whole;
            }
            self.is(root, result);
        }
        self.require(!differs, HirError::BodyDiffers(self.id));
    }

    /// A result of a route: one of the type they share, or of any type if the
    /// route's result is a response.
    fn responds_with(&mut self, result: ExprId) {
        self.fates[result.index()] = Fate::Response;
        self.yielded |= self.of(result) != Ty::NEVER;
        if !self.is_library(self.body.result, "Response") {
            self.is(result, self.body.result);
        }
    }

    fn is_event(&self, ty: Ty, event: super::Target) -> bool {
        match (event, self.types.kind(self.types.resolve(ty))) {
            (super::Target::Error, _) | (_, TyKind::Error) => true,
            (super::Target::Def(event), TyKind::Declared(def, _)) => def == event,
            _ => false,
        }
    }

    /// The type of a field that a declaration has of its own, as written, and
    /// whether the field may be absent.
    fn own_field(&self, def: DefId, case: Option<u32>, name: Symbol) -> Option<(Ty, bool)> {
        let types = self.types;
        let fields = match types.contents(def)? {
            Contents::Record(record) => record.fields,
            Contents::Alias(ty) => *ty,
            Contents::Enum(cases) => cases.get(case? as usize)?.payload,
            Contents::Error(error) => error.fields,
            Contents::Table(table) => {
                return table.column(name).map(|column| (column.ty, false));
            }
            Contents::Opaque(_) => return None,
        };
        let field = types.field(fields, name)?;
        Some((field.ty, field.is_optional()))
    }

    // ── Types ──────────────────────────────────────────────────────────────

    /// The types, and those made here.
    fn known(&self) -> &Types {
        self.scratch.as_ref().unwrap_or(self.types)
    }

    /// A type of a header with type arguments put in.
    pub(super) fn put(&mut self, ty: Ty, owner: ParamOwner, args: &[Ty]) -> Ty {
        if args.is_empty() || !self.types.has_param(ty) {
            return ty;
        }
        let types = self.scratch.get_or_insert_with(|| self.types.clone());
        types.substitute(ty, owner, args)
    }

    /// Whether a node may have the type `ty` where `expected` follows from
    /// what it is.
    pub(super) fn fits(&self, ty: Ty, expected: Ty) -> bool {
        let types = self.known();
        ty == expected
            || types.has_error(ty)
            || types.has_error(expected)
            || types.try_identity(ty) == types.try_identity(expected)
    }

    /// Whether `to` is `from` with refinements left out at most, here or
    /// inside (§5.11, row 6). A refinement that `to` has and `from` has not
    /// needs a check, which is another conversion.
    ///
    /// At each place all conditions stay or all go. Those that stay are the
    /// same on both sides, and what is inside may be looser all the same.
    ///
    /// What "inside" is, the module says
    /// [here](super#what-row-6-reaches). A pair of types is looked at once: met
    /// again, it holds, for whatever else is wrong with it is found where it
    /// was met first. So this ends for types that reach themselves, and costs
    /// no more for types that share parts than for others. It never reads what
    /// is in a declaration that [grows](Types::grows), where every pair would
    /// be new.
    fn loosens(&self, from: Ty, to: Ty) -> bool {
        let types = self.known();
        let mut met = FxHashSet::default();
        let mut pending = vec![(from, to)];
        while let Some((a, b)) = pending.pop() {
            if self.fits(a, b) || !met.insert((types.identity(a), types.identity(b))) {
                continue;
            }
            let goes = types.conditions(b).len() == 0;
            if !(goes || self.has_conditions_of(a, b)) || !self.pair_parts(a, b, &mut pending) {
                return false;
            }
        }
        true
    }

    /// Whether two types have the same conditions, whatever these are on.
    fn has_conditions_of(&self, a: Ty, b: Ty) -> bool {
        let types = self.known();
        types.conditions(a).eq(types.conditions(b))
    }

    /// Adds what is directly inside two types to `pairs`, in the order of the
    /// first one and without a look at the conditions of the two: nothing if
    /// they are the same but for these. `false` if they differ in more than
    /// what is inside, so that neither can become the other by row 6.
    fn pair_parts(&self, a: Ty, b: Ty, pairs: &mut Vec<(Ty, Ty)>) -> bool {
        let types = self.known();
        let (a, b) = (types.base(a), types.base(b));
        match (types.kind(a), types.kind(b)) {
            _ if self.fits(a, b) => true,
            (TyKind::List(a), TyKind::List(b))
            | (TyKind::Nullable(a), TyKind::Nullable(b))
            | (TyKind::Stream(a), TyKind::Stream(b))
            | (TyKind::Query(a), TyKind::Query(b)) => {
                pairs.push((a, b));
                true
            }
            (TyKind::Map(key, value), TyKind::Map(other, to)) => {
                pairs.extend([(key, other), (value, to)]);
                true
            }
            _ if self.has_no_end(a) || self.has_no_end(b) => false,
            // A case can leave a type parameter out, so the arguments say more
            // than the payloads do.
            (TyKind::Declared(def, args), TyKind::Declared(other, others))
                if def == other && types.decl_kind(def) == Some(DeclKind::Enum) =>
            {
                pairs.extend(args.iter().copied().zip(others.iter().copied()));
                (0..)
                    .map_while(|case| types.payload(a, case).zip(types.payload(b, case)))
                    .all(|(fields, others)| pair_up(fields, others, pairs))
            }
            _ => self
                .record_fields(a)
                .zip(self.record_fields(b))
                .is_some_and(|(fields, others)| pair_up(fields, others, pairs)),
        }
    }

    /// Whether all that a value of the type `own` loses as a `to`, by row 6, is
    /// something that one of the others does not have at the same place, here
    /// or inside. What they all have nobody asks it to lose.
    ///
    /// So values that meet become one type, and not any that is loose enough.
    /// Only records that reach themselves leave a choice: if two of them are
    /// refined in different ways, every declared type that both can become is
    /// taken, for there may be several of the same form.
    ///
    /// The same holds for each part of them: a part and those beside it are
    /// looked at once, and where they are met again they have to become the
    /// same. This ends as [`loosens`](Self::loosens) does, which has said that
    /// `own` can become a `to`.
    ///
    /// For two values this looks at no more than the pairs of their parts. For
    /// the three of `x in a..b` it is three parts at a time: three types that
    /// reach themselves after `l`, `m` and `n` names, numbers without a common
    /// divisor, have `l * m * n` of these.
    fn loses_what_is_asked(&self, own: Ty, to: Ty, others: &[Ty]) -> bool {
        let types = self.known();
        let mut met = FxHashMap::default();
        let mut pending = vec![(own, to, SmallVec::<[Ty; 2]>::from_slice(others))];
        while let Some((own, to, others)) = pending.pop() {
            if self.fits(own, to) {
                continue;
            }
            let ids = others.iter().map(|&other| types.identity(other));
            let beside: SmallVec<[_; 2]> = ids.collect();
            let made = types.identity(to);
            match met.insert((types.identity(own), beside), made) {
                Some(before) if before == made => continue,
                Some(_) => return false,
                None => {}
            }
            let alike: Option<Vec<_>> = others
                .iter()
                .map(|&other| {
                    let mut parts = Vec::new();
                    self.pair_parts(own, other, &mut parts).then_some(parts)
                })
                .collect();
            // One of another kind has nothing of what is here or further inside.
            let Some(alike) = alike else { continue };
            let all_have = others.iter().all(|&it| self.has_conditions_of(own, it));
            if all_have && !self.has_conditions_of(own, to) {
                return false;
            }
            let mut parts = Vec::new();
            self.pair_parts(own, to, &mut parts);
            for (n, (own, to)) in parts.into_iter().enumerate() {
                // Where nothing is paired, the two have the same inside.
                let beside = |parts: &Vec<(Ty, Ty)>| parts.get(n).map_or(own, |pair| pair.1);
                pending.push((own, to, alike.iter().map(beside).collect()));
            }
        }
        true
    }

    /// Whether the type is known by its declaration and its type arguments
    /// because there is no end to what it leads to.
    fn has_no_end(&self, ty: Ty) -> bool {
        let types = self.known();
        matches!(types.kind(ty), TyKind::Declared(def, _) | TyKind::Recursive(def, _)
            if types.grows(def))
    }

    /// The fields of a record type. An error and a row have fields as well, but
    /// each is a type of its own, known by its declaration.
    fn record_fields(&self, ty: Ty) -> Option<&[Field]> {
        let types = self.known();
        let is_record = match types.kind(types.base(ty)) {
            TyKind::Record(_) => true,
            TyKind::Declared(def, _) | TyKind::Recursive(def, _) => matches!(
                types.decl_kind(def),
                Some(DeclKind::Record | DeclKind::Alias)
            ),
            _ => false,
        };
        is_record.then(|| types.fields(ty)).flatten()
    }

    /// What a member is read from, and whether it may be missing: a relation
    /// that is followed may lead nowhere, and what is read through it is then
    /// `null` (§18.4). Every other value has to be there.
    fn reached(&self, subject: ExprId) -> (Ty, bool) {
        let ty = self.of(subject);
        let through = matches!(self.body.exprs[subject].kind, ExprKind::Relation { .. });
        if through && self.types.is_nullable(ty) {
            (self.types.without_null(ty), true)
        } else {
            (ty, false)
        }
    }

    /// Whether it is the library's own type with this name.
    fn is_library(&self, ty: Ty, name: &str) -> bool {
        ty == Ty::ERROR || self.library_name(ty) == Some(name)
    }

    fn library_name(&self, ty: Ty) -> Option<&'p str> {
        let types = self.types;
        match types.kind(types.resolve(ty)) {
            TyKind::Declared(def, _)
                if matches!(self.program.defs[def].parent, Parent::Library(_)) =>
            {
                Some(types.text(types.decl_name(def)))
            }
            _ => None,
        }
    }

    /// Whether it is an error type or `Error`: what can be thrown (§9.2).
    fn can_be_thrown(&self, ty: Ty) -> bool {
        let is_error = matches!(self.types.kind(self.types.resolve(ty)), TyKind::Declared(def, _)
            if self.types.decl_kind(def) == Some(DeclKind::Error));
        is_error || self.is_library(ty, "Error")
    }

    pub(super) fn of(&self, expr: ExprId) -> Ty {
        self.body.exprs[expr].ty
    }

    fn at_expr(&self, expr: ExprId) -> NodeAt {
        NodeAt {
            body: self.id,
            node: Node::Expr(expr),
        }
    }

    /// Requires that an expression has the type that is needed where it
    /// stands: that type itself, for every other one needs a conversion, or
    /// `never`.
    pub(super) fn is(&mut self, expr: ExprId, expected: Ty) {
        let holds = self.of(expr) == Ty::NEVER || self.fits(self.of(expr), expected);
        self.right(expr, holds);
    }

    /// Requires `holds` for the type of an expression.
    fn right(&mut self, expr: ExprId, holds: bool) {
        let (at, ty) = (self.at_expr(expr), self.of(expr));
        self.require(holds, HirError::WrongType { at, ty });
    }

    // ── Expressions ────────────────────────────────────────────────────────

    fn expr(&mut self, at: NodeAt, id: ExprId) {
        let body = self.body;
        let types = self.types;
        let ty = self.of(id);
        let of = |expr: ExprId| body.exprs[expr].ty;
        match &body.exprs[id].kind {
            ExprKind::Literal(literal) => {
                let holds = self.fits_literal(literal.kind, ty);
                self.right(id, holds);
            }
            ExprKind::Template(template) => {
                let holds = match template.kind {
                    TemplateKind::Str => self.fits_literal(LiteralKind::Str, ty),
                    TemplateKind::Sql => self.fits_literal(LiteralKind::Sql, ty),
                    TemplateKind::Sh => self.fits_literal(LiteralKind::Sh, ty),
                };
                self.right(id, holds);
            }
            ExprKind::Local(local) => self.is_exactly(id, body.locals[*local].ty),
            ExprKind::Name(name) => self.name(at, name, ty),
            ExprKind::OwnField(name) => self.own_field_read(id, *name),
            ExprKind::Unary { op, operand } => match op {
                UnaryOp::Not => {
                    self.is_exactly(id, Ty::BOOL);
                    self.is(*operand, Ty::BOOL);
                }
                UnaryOp::Neg => {
                    let numbers = [Ty::INT, Ty::DECIMAL, Ty::FLOAT, Ty::DURATION, Ty::ERROR];
                    self.right(id, numbers.contains(&types.resolve(ty)));
                    self.is(*operand, ty);
                    // What is expected of `-1` is expected of the `1`
                    // (§5.10(1)), which then is a `decimal` itself.
                    self.right(*operand, !self.is_widened_number(*operand));
                }
            },
            ExprKind::Binary { op, left, right } => self.binary(id, *op, *left, *right),
            ExprKind::Logic { op, left, right } => match op {
                LogicOp::And | LogicOp::Or => {
                    self.is_exactly(id, Ty::BOOL);
                    self.is(*left, Ty::BOOL);
                    self.is(*right, Ty::BOOL);
                }
                LogicOp::Coalesce => {
                    let (some, whole) = (types.without_null(of(*left)), types.without_null(ty));
                    let nullable = types.is_nullable(of(*left)) || of(*left) == Ty::ERROR;
                    self.right(*left, nullable && self.fits(some, whole));
                    self.is(*right, ty);
                    self.converted_for(&[*left, *right], Meets::Instead);
                }
            },
            ExprKind::In { value, within } => {
                self.is_exactly(id, Ty::BOOL);
                match within {
                    Within::Range(range) => {
                        let looked = of(*value);
                        if looked != Ty::NEVER {
                            self.is(range.low, looked);
                            self.is(range.high, looked);
                        }
                        self.is(*value, types.without_null(looked));
                        self.converted_for(&[*value, range.low, range.high], Meets::Ordered);
                    }
                    Within::Values(values) => self.looked_for(*value, *values),
                }
            }
            ExprKind::Is { value, pat } => {
                self.is_exactly(id, Ty::BOOL);
                self.matched(*pat, Matched::Value(of(*value)), false);
            }
            ExprKind::Throw(thrown) => {
                self.is_exactly(id, Ty::NEVER);
                let holds = of(*thrown) == Ty::NEVER || self.can_be_thrown(of(*thrown));
                self.right(*thrown, holds);
            }
            ExprKind::Error(_) => self.right(id, ty == Ty::ERROR),
            ExprKind::Field { subject, name } => self.field(at, *subject, *name, ty),
            ExprKind::Safe {
                subject,
                receiver,
                access,
            } => {
                let given = of(*subject);
                self.right(*subject, types.is_nullable(given) || given == Ty::ERROR);
                let some = types.without_null(given);
                let inside = body.locals[*receiver];
                let holds = self.fits(inside.ty, some)
                    && self.fits(types.without_null(ty), types.without_null(of(*access)))
                    && (types.is_nullable(ty) || ty == Ty::ERROR);
                self.right(id, holds);
            }
            ExprKind::Index { subject, at } => self.index(id, *subject, at),
            ExprKind::Call(call) => self.call(at, call, ty, None),
            ExprKind::Update { place, call } => {
                let is_entry = self.place(at, place);
                // The entry is read first, and that yields a `V?` (§7.6(5)).
                let of = place.ty();
                self.require(!is_entry, HirError::WrongType { at, ty: of });
                self.call(at, call, ty, Some(of));
            }
            ExprKind::Operation { subject, .. } => match subject {
                Subject::Table { def, .. } => {
                    self.def_is(at, *def, |kind| matches!(kind, DefKind::Table(_)));
                }
                Subject::Value(_) => {}
                Subject::Markup => self.is_exactly(id, Ty::HTML),
            },
            ExprKind::Relation { subject, name } => {
                let (given, maybe) = self.reached(*subject);
                let known = types.row_table(given).and_then(|t| types.table(t));
                let holds = given == Ty::ERROR
                    || known.is_some_and(|table| match table.column(*name) {
                        Some(column) => match column.kind {
                            ColumnKind::ToOne { target, .. } => {
                                types.row_table(types.without_null(ty)) == Some(target)
                                    && types.is_nullable(ty)
                                        == (maybe || types.is_nullable(column.ty))
                            }
                            ColumnKind::Stored => false,
                        },
                        None => table.to_many(*name).is_some_and(|many| {
                            !maybe
                                && matches!(types.kind(ty), TyKind::Query(row)
                                    if types.row_table(row) == Some(many.target))
                        }),
                    });
                self.require(holds, HirError::UnknownMember(at));
            }
            ExprKind::Project {
                subject,
                it,
                entries,
            } => self.project(id, of(*subject), body.locals[*it].ty, entries),
            ExprKind::Record { entries, defaults } => self.record(at, ty, entries, defaults),
            ExprKind::List(items) => match types.kind(types.resolve(ty)) {
                TyKind::List(element) => {
                    for &item in items {
                        self.is(item, element);
                    }
                }
                _ => self.right(id, ty == Ty::ERROR),
            },
            ExprKind::Map(entries) => match types.kind(types.resolve(ty)) {
                TyKind::Map(key, value) => {
                    for &(own, given) in entries {
                        self.is(own, key);
                        self.is(given, value);
                    }
                }
                _ => self.right(id, ty == Ty::ERROR),
            },
            ExprKind::Block(block) => self.block(id, block),
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => {
                self.is(*cond, Ty::BOOL);
                match otherwise {
                    Some(otherwise) => self.branches(id, &[*then, *otherwise]),
                    None => self.half(id, *then),
                }
            }
            ExprKind::Match { subject, arms } => {
                for arm in arms {
                    self.matched(arm.pat, Matched::Value(of(*subject)), false);
                    if let Some(guard) = arm.guard {
                        self.is(guard, Ty::BOOL);
                    }
                }
                let bodies: Vec<ExprId> = arms.iter().map(|arm| arm.body).collect();
                self.branches(id, &bodies);
            }
            ExprKind::Catch { operand, handler } => {
                let mut bodies = vec![*operand];
                match handler {
                    Handler::All { error, body: does } => {
                        let error = error.map(|local| body.locals[local].ty);
                        let holds = error.is_none_or(|ty| self.is_library(ty, "Error"));
                        self.require(holds, HirError::WrongType { at, ty });
                        bodies.push(*does);
                    }
                    Handler::Arms(arms) => {
                        for arm in arms {
                            self.matched(arm.pat, Matched::Thrown, false);
                            if let Some(guard) = arm.guard {
                                self.is(guard, Ty::BOOL);
                            }
                            bodies.push(arm.body);
                        }
                    }
                }
                self.branches(id, &bodies);
            }
            ExprKind::For {
                over,
                names,
                body: does,
                yields,
            } => {
                let holds = self.runs_over(over, names);
                self.right(id, holds);
                if *yields {
                    match types.kind(types.resolve(ty)) {
                        TyKind::List(element) => self.is(*does, element),
                        _ => self.right(id, ty == Ty::ERROR),
                    }
                } else {
                    self.is_exactly(id, Ty::VOID);
                    self.fates[does.index()] = Fate::Unused;
                }
            }
            ExprKind::Lambda(lambda) => {
                let lambda = &body.lambdas[*lambda];
                let holds = match types.kind(types.resolve(ty)) {
                    TyKind::Function(params, result) => {
                        params.len() == lambda.params.len()
                            && self.fits(result, lambda.result)
                            && params
                                .iter()
                                .zip(&lambda.params)
                                .all(|(&ty, &local)| self.fits(body.locals[local].ty, ty))
                    }
                    _ => ty == Ty::ERROR,
                };
                self.right(id, holds);
            }
            ExprKind::Element(element) => {
                self.is_exactly(id, Ty::HTML);
                self.children(&element.children);
            }
            ExprKind::Fragment(children) => {
                self.is_exactly(id, Ty::HTML);
                self.children(children);
            }
            ExprKind::Convert {
                operand,
                conversion,
            } => {
                let before = &body.exprs[*operand].kind;
                let holds = match (conversion, before) {
                    // What is in it is converted instead.
                    _ if hands_on(before) => false,
                    (Conversion::Discard, _) => {
                        ty == Ty::VOID
                            && self.fates[id.index()] == Fate::Whole
                            && ![Ty::VOID, Ty::NEVER].contains(&of(*operand))
                    }
                    (
                        _,
                        ExprKind::Convert {
                            operand: first,
                            conversion: inner,
                        },
                    ) => {
                        let idle = matches!(inner, Conversion::Unrefine)
                            && match conversion {
                                // It takes a refined value as it is.
                                Conversion::Record { .. } => true,
                                // So does this one, unless something inside has
                                // to go. Then all conditions of the whole go as
                                // well, for each that is needed is checked. And
                                // where row 6 leads to the type itself, there
                                // is nothing to check.
                                Conversion::Refine { .. } => {
                                    let between = types.without_null(of(*operand));
                                    types.conditions(between).len() > 0
                                        || self.converts(conversion, of(*first), ty)
                                        || self.loosens(of(*first), ty)
                                }
                                _ => false,
                            };
                        self.converts(conversion, of(*operand), ty)
                            && step(inner) < step(conversion)
                            && !idle
                    }
                    _ => self.converts(conversion, of(*operand), ty),
                };
                self.right(id, holds);
            }
            ExprKind::Narrow(operand) => {
                let given = of(*operand);
                let narrows = types.is_nullable(given) && self.is_path(*operand);
                let holds = narrows || given == Ty::ERROR;
                self.right(id, holds && self.fits(ty, types.without_null(given)));
            }
            ExprKind::ResultConversion(result) => {
                let operand = result.operand.map(|value| &body.exprs[value].kind);
                let in_place = match self.fates[id.index()] {
                    // What is in a branch has a place of its own. An `if`
                    // without `else` has none for where nothing runs, so its
                    // `void` is converted as a whole.
                    Fate::Response => !operand.is_some_and(|kind| {
                        hands_on(kind)
                            && !matches!(
                                kind,
                                ExprKind::If {
                                    otherwise: None,
                                    ..
                                }
                            )
                    }),
                    // It is one value, whatever it is made of.
                    Fate::Given => operand.is_some(),
                    Fate::Used | Fate::Unused | Fate::Whole => false,
                };
                let holds = in_place
                    && self.is_library(ty, "Response")
                    && self.fits_row(result.row, result.operand.map(of));
                self.right(id, holds);
            }
            ExprKind::Link { literal, target } => {
                if let LinkTarget::Route(def) = target {
                    self.def_is(at, *def, |kind| matches!(kind, DefKind::Route(_)));
                }
                self.is_exactly(id, of(*literal));
            }
        }
    }

    /// Whether a test for `null` tells something about the expression (§5.12):
    /// whether it is what a name stands for, unless that is a `var`, or a field
    /// of such a path. An inner [`Narrow`](ExprKind::Narrow) is looked at by
    /// itself, so each step of a long path is read once.
    fn is_path(&self, mut expr: ExprId) -> bool {
        loop {
            match &self.body.exprs[expr].kind {
                ExprKind::Field { subject, .. } | ExprKind::Relation { subject, .. } => {
                    expr = *subject;
                }
                ExprKind::Local(local) => {
                    return self.body.locals[*local].origin != LocalOrigin::Var;
                }
                ExprKind::Name(NameRef::Let(_) | NameRef::Context(_))
                | ExprKind::OwnField(_)
                | ExprKind::Narrow(_)
                | ExprKind::Error(_) => return true,
                _ => return false,
            }
        }
    }

    /// Requires that an expression has this type, and not `never` instead.
    fn is_exactly(&mut self, expr: ExprId, expected: Ty) {
        let holds = self.fits(self.of(expr), expected);
        self.right(expr, holds);
    }

    fn fits_literal(&self, kind: LiteralKind, ty: Ty) -> bool {
        let one_of = |types: &[Ty]| types.contains(&self.types.resolve(ty));
        let library = |names: &[&str]| self.library_name(ty).is_some_and(|n| names.contains(&n));
        ty == Ty::ERROR
            || match kind {
                LiteralKind::Int => one_of(&[Ty::INT, Ty::DECIMAL, Ty::FLOAT]),
                LiteralKind::Decimal => one_of(&[Ty::DECIMAL, Ty::FLOAT]),
                LiteralKind::Float => one_of(&[Ty::FLOAT]),
                LiteralKind::Duration => one_of(&[Ty::DURATION]),
                LiteralKind::Size => one_of(&[Ty::INT]),
                LiteralKind::Str | LiteralKind::RawStr => {
                    one_of(&[Ty::STR]) || library(&["Path", "Url"])
                }
                LiteralKind::Sql => library(&["Sql"]),
                LiteralKind::Sh => library(&["Sh"]),
                LiteralKind::Regex => library(&["Regex"]),
                LiteralKind::Cron => library(&["Cron"]),
                LiteralKind::True | LiteralKind::False => one_of(&[Ty::BOOL]),
                LiteralKind::Null => one_of(&[Ty::NULL]),
            }
    }

    fn own_field_read(&mut self, id: ExprId, name: Symbol) {
        let super::BodyOwner::Site(site) = self.body.owner else {
            self.errors.push(HirError::UnknownMember(self.at_expr(id)));
            return;
        };
        let def = self.program.sites[site].owner;
        let types = self.types;
        let ty = self.of(id);
        let Some((own, is_optional)) = self.own_field(def, None, name) else {
            let at = self.at_expr(id);
            // The `id` of a row is no column.
            let of_row = types.table(def).is_some() && types.text(name) == "id";
            self.require(of_row, HirError::UnknownMember(at));
            let is_key = matches!(types.kind(types.resolve(ty)), TyKind::Id(row)
                if types.row_table(row) == Some(def));
            self.right(id, !of_row || is_key || ty == Ty::ERROR);
            return;
        };
        let args = &self.body.type_args;
        let own = self.put(own, ParamOwner::Def(def), args);
        let holds = self.reads_as(ty, own, is_optional);
        self.right(id, holds);
    }

    /// Whether `ty` is what reading a field of the type `own` yields: that
    /// type, or `T?` if it may be absent (§5.4(3)).
    fn reads_as(&self, ty: Ty, own: Ty, may_be_absent: bool) -> bool {
        let types = self.known();
        if !may_be_absent || types.has_error(ty) {
            return self.fits(ty, own);
        }
        types.is_nullable(ty) && self.fits(types.without_null(ty), types.without_null(own))
    }

    fn binary(&mut self, id: ExprId, op: BinaryOp, left: ExprId, right: ExprId) {
        let types = self.types;
        let (l, r) = (self.of(left), self.of(right));
        if matches!(
            op,
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem
        ) {
            if [l, r].contains(&Ty::ERROR) || self.of(id) == Ty::ERROR {
                return;
            }
            match arithmetic(types, op, types.base(l), types.base(r)) {
                Some((l, r, result)) => {
                    self.is(left, l);
                    self.is(right, r);
                    self.is_exactly(id, result);
                    self.converted_for(&[left, right], Meets::Operand);
                }
                None => self.right(id, false),
            }
            return;
        }
        self.is_exactly(id, Ty::BOOL);
        let null = |a, b| a == Ty::NULL && types.is_nullable(b);
        let (holds, meets) = match op {
            BinaryOp::Eq | BinaryOp::Ne => {
                let holds = null(l, r) || null(r, l) || self.fits(l, r);
                (holds, Meets::Equal)
            }
            _ => (!types.is_nullable(l) && self.fits(l, r), Meets::Ordered),
        };
        self.right(right, holds || [l, r].contains(&Ty::NEVER));
        self.converted_for(&[left, right], meets);
    }

    /// What a value is before it is converted, and by what it becomes which
    /// types, the last first.
    fn before(&self, mut expr: ExprId) -> (ExprId, Vec<(&'p Conversion, Ty)>) {
        let mut by = Vec::new();
        while let ExprKind::Convert {
            operand,
            conversion,
        } = &self.body.exprs[expr].kind
        {
            by.push((conversion, self.of(expr)));
            expr = *operand;
        }
        (expr, by)
    }

    /// Requires of values that meet each other, in the order written, that none
    /// is converted but where another one asks for it. So values of one type
    /// stay as they are, and nothing is checked against the refinement of
    /// another value.
    fn converted_for(&mut self, values: &[ExprId], meets: Meets) {
        for (n, &value) in values.iter().enumerate() {
            let others = values.iter().enumerate().filter(|&(other, _)| other != n);
            let others: Vec<Other> = others
                .map(|(other, &expr)| {
                    let expr = self.before(expr).0;
                    Other {
                        ty: self.of(expr),
                        is_number: self.is_number(expr),
                        stays: other < n,
                    }
                })
                .collect();
            let holds = self.asked_for(value, &others, meets);
            self.right(value, holds);
        }
    }

    /// Whether each conversion of a value is one that some value among the
    /// others asks for, and an `int` literal that is a `decimal` without one is
    /// read so because of another.
    fn asked_for(&self, value: ExprId, others: &[Other], meets: Meets) -> bool {
        let types = self.types;
        let (expr, by) = self.before(value);
        let own = self.of(expr);
        let base = |ty| types.base(types.without_null(ty));
        // A numeric literal beside a `decimal` that is none is read as one
        // (§5.10(2)), so nothing makes it one.
        let is_decimal = |other: &Other| !other.is_number && base(other.ty) == Ty::DECIMAL;
        let is_read = self.is_number(expr) && others.iter().any(is_decimal);
        let has_error = |other: &Other| types.has_error(other.ty);
        if self.number(expr) == Some(LiteralKind::Int)
            && types.resolve(own) == Ty::DECIMAL
            && !is_read
            && !others.iter().any(has_error)
        {
            return false;
        }
        by.iter().all(|&(conversion, to)| {
            if is_read && matches!(conversion, Conversion::IntToDecimal) {
                return false;
            }
            if matches!(conversion, Conversion::Unrefine) && !others.iter().any(has_error) {
                let bare = |ty| match meets {
                    Meets::Operand => base(ty),
                    _ => types.without_null(ty),
                };
                let asking = others.iter().map(|other| other.ty);
                let asking = asking.filter(|ty| ![Ty::NULL, Ty::NEVER].contains(ty));
                let asking: Vec<Ty> = asking.map(bare).collect();
                if !self.loses_what_is_asked(bare(own), bare(to), &asking) {
                    return false;
                }
            }
            others.iter().any(|other| {
                if types.has_error(own) || types.has_error(other.ty) {
                    return true;
                }
                match conversion {
                    Conversion::Nullable if meets == Meets::Instead => own == Ty::NULL,
                    _ if [Ty::NULL, Ty::NEVER].contains(&other.ty) => false,
                    Conversion::Nullable => {
                        meets == Meets::Equal && own != Ty::NULL && types.is_nullable(other.ty)
                    }
                    Conversion::IntToDecimal => base(other.ty) == Ty::DECIMAL,
                    Conversion::RowToId => {
                        [Meets::Equal, Meets::Instead].contains(&meets)
                            && matches!(types.kind(base(other.ty)), TyKind::Id(_))
                    }
                    Conversion::Unrefine => {
                        self.is_stricter(own, other)
                            || meets == Meets::Operand && !self.fits(own, types.base(own))
                    }
                    Conversion::Refine { .. }
                    | Conversion::Record { .. }
                    | Conversion::ToError
                    | Conversion::Discard => false,
                }
            })
        })
    }

    /// Whether a value of the type `own` has to become what the other one is,
    /// by row 6, for the two to have one type: the other cannot become an
    /// `own`. Where each can become the other, as with records that reach
    /// themselves and differ in their names alone, one of the two stays.
    fn is_stricter(&self, own: Ty, other: &Other) -> bool {
        let types = self.types;
        let (own, to) = (types.without_null(own), types.without_null(other.ty));
        !self.loosens(to, own) || other.stays && !self.fits(own, to) && self.loosens(own, to)
    }

    /// Whether it is a numeric literal, or `-` before one, that is converted
    /// to a `decimal`.
    fn is_widened_number(&self, expr: ExprId) -> bool {
        let (own, by) = self.before(expr);
        let widens = |(by, _): &(&Conversion, Ty)| matches!(by, Conversion::IntToDecimal);
        by.iter().any(widens) && self.is_number(own)
    }

    fn is_number(&self, expr: ExprId) -> bool {
        self.number(expr).is_some()
    }

    /// How a numeric literal is written, with a `-` before it or without.
    fn number(&self, expr: ExprId) -> Option<LiteralKind> {
        let literal = |expr: ExprId| match &self.body.exprs[expr].kind {
            ExprKind::Literal(literal) => Some(literal.kind).filter(|kind| {
                matches!(
                    kind,
                    LiteralKind::Int | LiteralKind::Decimal | LiteralKind::Float
                )
            }),
            _ => None,
        };
        match self.body.exprs[expr].kind {
            ExprKind::Unary {
                op: UnaryOp::Neg,
                operand,
            } => literal(operand),
            _ => literal(expr),
        }
    }

    /// `value in values`: the value has the type of the elements, or one that
    /// they reach by row 3, 4 or 5, for which there is no node: none can stand
    /// around an element. That they lose a refinement is a conversion of the
    /// whole list or map, which keeps its own conditions and, as a map, what its
    /// values are.
    fn looked_for(&mut self, value: ExprId, values: ExprId) {
        let types = self.types;
        let element = |ty| match types.kind(types.base(ty)) {
            TyKind::List(element) => Some(element),
            TyKind::Map(key, _) => Some(key),
            TyKind::Error => Some(Ty::ERROR),
            _ => None,
        };
        let (whole, by) = self.before(values);
        let (Some(own), Some(given)) = (element(self.of(whole)), element(self.of(values))) else {
            self.right(value, false);
            return;
        };
        let looked = self.of(value);
        let holds = looked == Ty::NEVER || self.reaches(given, looked);
        let within = Other {
            ty: own,
            is_number: false,
            stays: true,
        };
        let asked = self.asked_for(value, &[within], Meets::Equal);
        self.right(value, holds && asked);
        let looked = self.before(value).0;
        let looked = Other {
            ty: self.of(looked),
            is_number: self.is_number(looked),
            stays: false,
        };
        let before = looked.ty;
        let holds = match by[..] {
            [] => true,
            [(Conversion::Unrefine, to)] => {
                let is_value = ![Ty::NULL, Ty::NEVER].contains(&before);
                let from = self.of(whole);
                let held = |ty| match types.kind(types.base(ty)) {
                    TyKind::Map(_, value) => Some(value),
                    _ => None,
                };
                is_value
                    && self.is_stricter(own, &looked)
                    && self.has_conditions_of(from, to)
                    && held(from)
                        .zip(held(to))
                        .is_none_or(|(from, to)| self.fits(from, to))
            }
            _ => false,
        };
        self.right(
            values,
            holds || types.has_error(own) || types.has_error(before),
        );
    }

    /// Whether an element of a list is looked at as a value of the type `to`:
    /// it has that type, or gets it by row 3, 4 or 5 of §5.11.
    fn reaches(&self, element: Ty, to: Ty) -> bool {
        let types = self.types;
        if types.has_error(element) || types.has_error(to) {
            return true;
        }
        let (maybe, may_be) = (types.is_nullable(element), types.is_nullable(to));
        if to == Ty::NULL || maybe && !may_be {
            return maybe && may_be;
        }
        let (element, to) = (types.without_null(element), types.without_null(to));
        self.fits(to, element)
            || types.resolve(to) == Ty::DECIMAL && types.resolve(element) == Ty::INT
            || matches!(types.kind(types.resolve(to)), TyKind::Id(row) if self.fits(row, element))
    }

    fn index(&mut self, id: ExprId, subject: ExprId, at: &At) {
        let types = self.types;
        let base = types.base(self.of(subject));
        let mut key = Ty::INT;
        let result = match (types.kind(base), at) {
            (TyKind::List(element), At::One(_)) => element,
            (TyKind::Map(own, value), At::One(_)) => {
                key = own;
                let ty = self.of(id);
                let holds = types.is_nullable(ty)
                    && self.fits(types.without_null(ty), types.without_null(value));
                self.right(id, holds || ty == Ty::ERROR);
                self.of(id)
            }
            (TyKind::Scalar(crate::ty::Scalar::Bytes), At::One(_)) => Ty::INT,
            (TyKind::List(_) | TyKind::Scalar(crate::ty::Scalar::Bytes), At::Range(_)) => base,
            (TyKind::Error, _) => return,
            _ => {
                self.right(id, false);
                return;
            }
        };
        self.is_exactly(id, result);
        match at {
            At::One(at) => self.is(*at, key),
            At::Range(range) => {
                self.is(range.low, key);
                self.is(range.high, key);
            }
        }
    }

    /// The names of a `for` have the types of what it runs over (§7.7). Only
    /// a list and a map take two, and a map takes no other number.
    fn runs_over(&mut self, over: &Over, names: &[super::LocalId]) -> bool {
        let types = self.types;
        let inside = |expr: ExprId| types.kind(types.base(self.body.exprs[expr].ty));
        let (first, item) = match over {
            Over::Range(range) => {
                self.is(range.low, Ty::INT);
                self.is(range.high, Ty::INT);
                (None, Ty::INT)
            }
            Over::List(items) | Over::Map(items) | Over::Stream(items) | Over::Query(items) => {
                match (over, inside(*items)) {
                    (_, TyKind::Error) => return true,
                    (Over::List(_), TyKind::List(element)) => (Some(Ty::INT), element),
                    (Over::Map(_), TyKind::Map(key, value)) => (Some(key), value),
                    (Over::Stream(_), TyKind::Stream(item))
                    | (Over::Query(_), TyKind::Query(item)) => (None, item),
                    _ => return false,
                }
            }
        };
        let is = |local: super::LocalId, ty| self.fits(self.body.locals[local].ty, ty);
        match *names {
            [name] => !matches!(over, Over::Map(_)) && is(name, item),
            [name, other] => first.is_some_and(|first| is(name, first)) && is(other, item),
            _ => false,
        }
    }

    fn project(&mut self, id: ExprId, subject: Ty, it: Ty, entries: &[ProjectEntry]) {
        let types = self.types;
        let ty = self.of(id);
        if [subject, it, ty].contains(&Ty::ERROR) {
            return;
        }
        // A list, a query or a nullable stays one, of what the entries make.
        let (from, to) = (types.without_null(subject), types.without_null(ty));
        let (item, made) = match (types.kind(types.base(from)), types.kind(types.base(to))) {
            (TyKind::List(item), TyKind::List(made))
            | (TyKind::Query(item), TyKind::Query(made)) => (item, made),
            (TyKind::List(_) | TyKind::Query(_), _) => {
                self.right(id, false);
                return;
            }
            _ => (from, to),
        };
        let mut holds = types.is_nullable(subject) == types.is_nullable(ty)
            && self.fits(types.without_null(item), it);
        let fields = types.fields(made).unwrap_or_default();
        let mut rest = fields.iter();
        for entry in entries {
            let (name, value) = match entry {
                ProjectEntry::Field { name, value } => (name, value),
                ProjectEntry::Spread(spread) => {
                    // Each field of it is read from the subject.
                    for own in types.fields(spread.ty).unwrap_or_default() {
                        let has = rest.next().is_some_and(|field| {
                            field.name == own.name
                                && field.is_optional() == own.is_optional()
                                && self.fits(field.ty, own.ty)
                        });
                        let given = types.field(it, own.name);
                        holds &= has
                            && given.is_some_and(|given| {
                                self.loosens(given.ty, own.ty)
                                    && (!given.is_optional() || own.is_optional())
                            });
                    }
                    continue;
                }
            };
            let given = self.of(*value);
            let has = rest.next().filter(|field| field.name == name.symbol);
            holds &= has.is_some_and(|field| {
                // A query inside is run, and yields a list (§18.6).
                let run = match (types.kind(types.resolve(given)), types.kind(field.ty)) {
                    (TyKind::Query(row), TyKind::List(element)) => self.fits(row, element),
                    _ => false,
                };
                run || self.fits(given, field.ty)
                    || field.is_optional() && self.fits(types.without_null(given), field.ty)
            });
        }
        self.right(id, holds && rest.next().is_none());
    }

    fn record(&mut self, at: NodeAt, ty: Ty, entries: &[RecordEntry], defaults: &[u32]) {
        let types = self.types;
        if ty == Ty::ERROR {
            return;
        }
        let Some(fields) = types.constructor_fields(ty) else {
            self.errors.push(HirError::WrongType { at, ty });
            return;
        };
        let mut given = vec![false; fields.len()];
        // Where a later entry gives a field again, that one counts.
        let mut brought: Vec<Option<(ExprId, Ty)>> = vec![None; fields.len()];
        let place = |name| fields.iter().position(|field| field.name == name);
        for entry in entries {
            match entry {
                RecordEntry::Field { name, value } => match place(name.symbol) {
                    Some(n) => {
                        given[n] = true;
                        brought[n] = None;
                        self.is(*value, fields[n].ty);
                    }
                    None => self.errors.push(HirError::UnknownMember(at)),
                },
                RecordEntry::Spread(value) => {
                    let of = self.of(*value);
                    if of == Ty::ERROR {
                        return;
                    }
                    let from = types.fields(of);
                    self.right(*value, from.is_some());
                    for field in from.unwrap_or_default() {
                        match place(field.name) {
                            // One that may be absent does not stand for one
                            // that must be there.
                            Some(n) => {
                                given[n] |= !field.is_optional() || fields[n].is_optional();
                                brought[n] = Some((*value, field.ty));
                            }
                            None => self.errors.push(HirError::UnknownMember(at)),
                        }
                    }
                }
            }
        }
        for (field, brought) in fields.iter().zip(brought) {
            if let Some((value, ty)) = brought {
                let holds = self.loosens(ty, field.ty);
                self.right(value, holds);
            }
        }
        let mut last = None;
        for &param in defaults {
            let field = fields.get(param as usize);
            let holds = field.is_some_and(|f| matches!(f.presence(), Presence::Default(_)))
                && !given[param as usize]
                && last < Some(param);
            self.require(holds, HirError::WrongDefault { at, param });
            last = Some(param);
        }
        for (param, field) in (0..).zip(fields) {
            let holds = given[param as usize] || field.is_optional() || defaults.contains(&param);
            self.require(holds, HirError::ParameterMissing { at, param });
        }
    }

    fn children(&mut self, children: &[Child]) {
        for child in children {
            if let Child::Markup(markup) = child {
                self.is(*markup, Ty::HTML);
            }
        }
    }

    // ── What a value is used for ───────────────────────────────────────────

    fn block(&mut self, id: ExprId, block: &Block) {
        let body = self.body;
        if let Some(&last) = block.stmts.last()
            && block.value.is_none()
            && matches!(body.stmts[last].kind, StmtKind::Expr(_))
        {
            let at = self.at_expr(id);
            self.errors.push(HirError::ValueMissed(at));
        }
        let ends = block.value.is_none()
            && block.stmts.last().is_some_and(|&last| {
                matches!(
                    body.stmts[last].kind,
                    StmtKind::Return(_) | StmtKind::Break | StmtKind::Continue
                )
            });
        let fate = self.fates[id.index()];
        let expected = match block.value {
            Some(value) => {
                self.fates[value.index()] = match fate {
                    Fate::Whole => Fate::Unused,
                    fate => fate,
                };
                match fate {
                    Fate::Used | Fate::Response => self.of(value),
                    _ if self.of(value) == Ty::NEVER => Ty::NEVER,
                    _ => Ty::VOID,
                }
            }
            None if ends => Ty::NEVER,
            None => Ty::VOID,
        };
        self.is_exactly(id, expected);
    }

    /// An `if` without `else`.
    fn half(&mut self, id: ExprId, then: ExprId) {
        let ty = self.of(id);
        let unused = matches!(self.fates[id.index()], Fate::Unused | Fate::Whole);
        if unused || ty == Ty::VOID {
            self.fates[then.index()] = Fate::Unused;
            self.is_exactly(id, Ty::VOID);
        } else {
            self.right(id, self.types.is_nullable(ty) || ty == Ty::ERROR);
            self.is(then, ty);
        }
    }

    /// An `if` with `else`, a `match` or a `catch`.
    fn branches(&mut self, id: ExprId, branches: &[ExprId]) {
        let ty = self.of(id);
        let yields = |&&branch: &&ExprId| self.of(branch) != Ty::NEVER;
        let first = branches.iter().find(yields).copied();
        let fate = self.fates[id.index()];
        let unused = matches!(fate, Fate::Unused | Fate::Whole);
        match first {
            None => self.is_exactly(id, Ty::NEVER),
            Some(_) if unused || fate == Fate::Used && ty == Ty::VOID => {
                self.is_exactly(id, Ty::VOID);
            }
            Some(first) if fate == Fate::Response => {
                let one = branches
                    .iter()
                    .filter(yields)
                    .all(|&branch| self.fits(self.of(branch), self.of(first)));
                let holds = if one {
                    self.fits(ty, self.of(first))
                } else {
                    self.is_library(ty, "Response")
                };
                self.right(id, holds);
            }
            Some(_) => {
                for &branch in branches {
                    self.is(branch, ty);
                }
            }
        }
        let inside = match fate {
            Fate::Response => Fate::Response,
            Fate::Used if ty != Ty::VOID => Fate::Used,
            _ => Fate::Unused,
        };
        for branch in branches {
            self.fates[branch.index()] = inside;
        }
    }

    // ── Statements ─────────────────────────────────────────────────────────

    fn stmt(&mut self, at: NodeAt, id: StmtId) {
        let body = self.body;
        let types = self.types;
        match &body.stmts[id].kind {
            StmtKind::Let { pat, ty, value } => {
                let given = ty.map_or(self.of(*value), |written| written.ty);
                self.is(*value, given);
                self.matched(*pat, Matched::Value(given), true);
            }
            StmtKind::Var { local, ty, value } => {
                let own = body.locals[*local].ty;
                let holds = ty.is_none_or(|written| self.fits(written.ty, own));
                self.require(holds, HirError::WrongType { at, ty: own });
                self.is(*value, own);
            }
            StmtKind::Assign { place, op, value } => {
                let is_entry = self.place(at, place);
                let to = place.ty();
                let Some(op) = op else {
                    self.is(*value, to);
                    return;
                };
                // The place is read first (§7.1(4)), and an entry then yields
                // a `V?`, which no operator takes (§7.6(5)).
                self.require(!is_entry, HirError::WrongType { at, ty: to });
                let given = self.of(*value);
                if [to, given].contains(&Ty::ERROR) || given == Ty::NEVER {
                    return;
                }
                let base = types.base(to);
                match arithmetic(types, *op, base, types.base(given)) {
                    Some((_, right, result)) if self.fits(result, base) => {
                        self.is(*value, right);
                        let holds = !self.is_widened_number(*value);
                        self.right(*value, holds);
                    }
                    _ => self.right(*value, false),
                }
            }
            StmtKind::While { cond, body: does } => {
                self.is(*cond, Ty::BOOL);
                self.fates[does.index()] = Fate::Unused;
            }
            StmtKind::Return(Some(value)) if self.responds => self.responds_with(*value),
            StmtKind::Return(Some(value)) => self.is(*value, body.result),
            StmtKind::Return(None) => {
                let ty = body.result;
                self.yielded = true;
                let holds =
                    self.fits(ty, Ty::VOID) || self.responds && self.is_library(ty, "Response");
                self.require(holds, HirError::WrongType { at, ty });
            }
            StmtKind::Break | StmtKind::Continue => {}
            StmtKind::Require { cond, otherwise } => {
                self.is(*cond, Ty::BOOL);
                match otherwise {
                    Otherwise::Bare => {}
                    Otherwise::Error(error) => {
                        let holds = self.can_be_thrown(self.of(*error));
                        self.right(*error, holds);
                    }
                    Otherwise::Message(message) => self.is(*message, Ty::STR),
                }
            }
            StmtKind::Defer(does) | StmtKind::Expr(does) => {
                self.fates[does.index()] = Fate::Unused;
            }
            StmtKind::Parallel(branches) => {
                for branch in branches {
                    let result = body.lambdas[branch.lambda].result;
                    let given = branch.ty.map_or(result, |written| written.ty);
                    let holds = match branch.pat {
                        Some(pat) => {
                            self.matched(pat, Matched::Value(given), true);
                            self.fits(result, given)
                        }
                        None => self.fits(result, Ty::VOID),
                    };
                    self.require(holds, HirError::WrongType { at, ty: result });
                }
            }
        }
    }

    /// Checks the steps of a place, each against what it starts from, and says
    /// whether the last one goes to an entry of a map.
    fn place(&mut self, at: NodeAt, place: &Place) -> bool {
        let types = self.types;
        if let PlaceRoot::Local(local) = place.root {
            let local = &self.body.locals[local];
            self.require(
                matches!(local.origin, LocalOrigin::Var),
                HirError::NotAVariable(at),
            );
            let ty = place.root_ty;
            self.require(self.fits(ty, local.ty), HirError::WrongType { at, ty });
        }
        let mut before = place.root_ty;
        let mut is_entry = false;
        for step in &place.steps {
            let ty = step.ty;
            is_entry = false;
            let holds = match (&step.kind, types.kind(types.base(before))) {
                (StepKind::Error(_), _) | (_, TyKind::Error) => Some(true),
                (StepKind::Field(name), _) => types
                    .field(before, *name)
                    .map(|field| self.reads_as(ty, field.ty, field.is_optional())),
                (StepKind::Index(index), TyKind::List(element)) => {
                    self.is(*index, Ty::INT);
                    Some(self.fits(ty, element))
                }
                (StepKind::Index(index), TyKind::Map(key, value)) => {
                    self.is(*index, key);
                    is_entry = true;
                    Some(self.fits(ty, value))
                }
                (StepKind::Index(_), _) => None,
            };
            match holds {
                None => self.errors.push(HirError::UnknownMember(at)),
                Some(holds) => self.require(holds, HirError::WrongType { at, ty }),
            }
            before = ty;
        }
        is_entry
    }

    // ── Patterns ───────────────────────────────────────────────────────────

    /// Checks the types of a pattern and of what is in it against what it is
    /// matched with (§7.9). A `let`, and a branch of `parallel`, does not test
    /// but take apart: a field that may be absent is bound as `T?` (§7.3(3)).
    fn matched(&mut self, pat: PatId, subject: Matched, is_let: bool) {
        let body = self.body;
        let types = self.types;
        let mut pending = vec![(pat, subject)];
        while let Some((id, subject)) = pending.pop() {
            let pat = &body.pats[id];
            let takes_null = match &pat.kind {
                PatKind::Wildcard | PatKind::Bind(_) | PatKind::Or(_) | PatKind::Error(_) => true,
                PatKind::Literal(literal) => literal.literal.kind == LiteralKind::Null,
                _ => false,
            };
            let holds = match (&pat.kind, subject) {
                // Among errors it stands for something that is none.
                (PatKind::ErrorType { error, .. }, Matched::Thrown) if self.is_fault(*error) => {
                    self.is_library(pat.ty, "Fault")
                }
                (_, Matched::Thrown) => self.is_library(pat.ty, "Error"),
                (_, Matched::Maybe(ty)) if takes_null => {
                    let (own, some) = (types.without_null(pat.ty), types.without_null(ty));
                    (types.is_nullable(pat.ty) || pat.ty == Ty::ERROR) && self.fits(own, some)
                }
                (_, Matched::Value(ty)) if takes_null => self.fits(pat.ty, ty),
                (_, Matched::Value(ty) | Matched::Maybe(ty)) => {
                    self.fits(pat.ty, types.without_null(ty))
                }
            };
            let node = Node::Pat(id);
            let at = NodeAt {
                body: self.id,
                node,
            };
            self.require(holds, HirError::WrongType { at, ty: pat.ty });
            match &pat.kind {
                PatKind::Or(sides) => pending.extend(sides.iter().map(|&side| (side, subject))),
                PatKind::Case { fields: pats, .. }
                | PatKind::Record(pats)
                | PatKind::ErrorType { fields: pats, .. } => {
                    let fields = self.fields_of(id);
                    for own in pats {
                        // A test finds a field that is there, so an optional
                        // one has its own type.
                        let field = fields.iter().flat_map(|f| f.iter());
                        let mut found = field.filter(|field| field.name == own.name.symbol);
                        if let Some(field) = found.next() {
                            let value = if is_let && field.is_optional() {
                                Matched::Maybe(field.ty)
                            } else {
                                Matched::Value(field.ty)
                            };
                            pending.push((own.pat, value));
                        }
                    }
                }
                PatKind::List { items, rest } => {
                    let TyKind::List(element) = types.kind(types.base(pat.ty)) else {
                        self.require(pat.ty == Ty::ERROR, HirError::WrongType { at, ty: pat.ty });
                        continue;
                    };
                    pending.extend(items.iter().map(|&item| (item, Matched::Value(element))));
                    if let Some(local) = rest.and_then(|rest| rest.local) {
                        let ty = body.locals[local].ty;
                        let holds = self.fits(ty, types.base(pat.ty));
                        self.require(holds, HirError::WrongType { at, ty });
                    }
                }
                PatKind::Wildcard
                | PatKind::Bind(_)
                | PatKind::Literal(_)
                | PatKind::Range { .. }
                | PatKind::Error(_) => {}
            }
        }
    }

    fn is_fault(&self, def: DefId) -> bool {
        self.is_library_def(def, "Fault")
    }

    fn is_library_def(&self, def: DefId, name: &str) -> bool {
        matches!(self.program.defs[def].parent, Parent::Library(_))
            && self.types.decl_kind(def) == Some(DeclKind::Opaque)
            && self.types.text(self.types.decl_name(def)) == name
    }

    /// The fields that a pattern with fields can name.
    fn fields_of(&self, pat: PatId) -> Option<&'p [Field]> {
        let types = self.types;
        let pat = &self.body.pats[pat];
        match &pat.kind {
            PatKind::Case { case, .. } => types.payload(pat.ty, *case),
            PatKind::Record(_) => types.fields(pat.ty),
            PatKind::ErrorType { error, .. } => types.value_fields(*error),
            _ => None,
        }
    }

    fn pat(&mut self, at: NodeAt, id: PatId) {
        let types = self.types;
        let pat = &self.body.pats[id];
        let ty = pat.ty;
        match &pat.kind {
            PatKind::Bind(local) => {
                let holds = self.fits(self.body.locals[*local].ty, ty);
                self.require(holds, HirError::WrongType { at, ty });
            }
            PatKind::Literal(literal) => {
                let number = |ty| types.base(types.without_null(ty));
                let holds = match literal.literal.kind {
                    LiteralKind::Null => types.is_nullable(ty) || ty == Ty::ERROR,
                    kind => self.fits_literal(kind, number(ty)),
                };
                self.require(holds, HirError::WrongType { at, ty });
            }
            PatKind::Range { low, high, .. } => {
                let holds = [low, high]
                    .iter()
                    .all(|end| self.fits_literal(end.literal.kind, types.base(ty)));
                self.require(holds, HirError::WrongType { at, ty });
            }
            PatKind::Case { fields: pats, .. } | PatKind::Record(pats) => {
                let fields = self.fields_of(id);
                self.names_fields(at, ty, fields, pats);
            }
            PatKind::ErrorType {
                error,
                fields: pats,
                ..
            } => {
                let is_error = types.decl_kind(*error) == Some(DeclKind::Error);
                let def = *error;
                self.require(
                    is_error || self.is_fault(def),
                    HirError::WrongDef { at, def },
                );
                let fields = self.fields_of(id);
                self.names_fields(at, ty, fields, pats);
            }
            PatKind::Wildcard | PatKind::List { .. } | PatKind::Or(_) | PatKind::Error(_) => {}
        }
    }

    fn names_fields(
        &mut self,
        at: NodeAt,
        ty: Ty,
        fields: Option<&[Field]>,
        pats: &[super::FieldPat],
    ) {
        let holds = ty == Ty::ERROR
            || fields.is_some_and(|fields| {
                pats.iter()
                    .all(|pat| fields.iter().any(|field| field.name == pat.name.symbol))
            });
        self.require(holds, HirError::UnknownMember(at));
    }

    // ── Names, fields and conversions ──────────────────────────────────────

    fn name(&mut self, at: NodeAt, name: &NameRef, ty: Ty) {
        let types = self.types;
        let expected = match name {
            NameRef::Function { def, type_args } => {
                self.def_is(at, *def, |kind| matches!(kind, DefKind::Function(_)));
                let known = self.program.defs[*def].kind.signature();
                let params = known.map_or(0, |s| s.type_params.len());
                self.require(params == type_args.len(), HirError::TypeArguments(at));
                known.map(|known| (known, ParamOwner::Def(*def), &type_args[..]))
            }
            NameRef::Entry { entry, type_args } => match self.program.entry(*entry) {
                Some(known) => {
                    let holds = known.signature.type_params.len() == type_args.len();
                    self.require(holds, HirError::TypeArguments(at));
                    let owner = ParamOwner::Entry(*entry);
                    Some((&known.signature, owner, &type_args[..]))
                }
                None => {
                    self.errors.push(HirError::UnknownEntry {
                        at: Some(at),
                        entry: *entry,
                    });
                    None
                }
            },
            NameRef::ClientFn(def) => {
                self.def_is(at, *def, |kind| matches!(kind, DefKind::ClientFn(_)));
                let known = self.program.defs[*def].kind.signature();
                known.map(|known| (known, ParamOwner::Def(*def), &[][..]))
            }
            NameRef::Let(def) => {
                self.def_is(at, *def, |kind| matches!(kind, DefKind::Let(_)));
                if let DefKind::Let(decl) = &self.program.defs[*def].kind
                    && let Some(own) = decl.ty
                {
                    self.require(self.fits(ty, own), HirError::WrongType { at, ty });
                }
                None
            }
            NameRef::Context(context) => {
                self.context(at, *context);
                if let Some(own) = self.context_type(*context) {
                    self.require(self.fits(ty, own), HirError::WrongType { at, ty });
                }
                None
            }
            NameRef::Table(def) => {
                self.def_is(at, *def, |kind| matches!(kind, DefKind::Table(_)));
                let holds = matches!(types.kind(ty), TyKind::Query(row)
                    if types.row_table(row) == Some(*def));
                self.require(holds, HirError::WrongType { at, ty });
                None
            }
            NameRef::Case(case) => {
                let holds = types.payload(ty, *case).is_some_and(<[_]>::is_empty);
                self.require(holds, HirError::UnknownMember(at));
                None
            }
        };
        // A function as a value has the types of all its parameters, those
        // with defaults included.
        let Some((signature, owner, args)) = expected else {
            return;
        };
        let TyKind::Function(params, result) = types.kind(types.resolve(ty)) else {
            self.require(ty == Ty::ERROR, HirError::WrongType { at, ty });
            return;
        };
        let mut holds = params.len() == signature.params.len();
        for (&own, param) in params.iter().zip(&signature.params) {
            let ty = param.ty().map(|ty| self.put(ty, owner, args));
            holds &= ty.is_some_and(|ty| self.fits(own, ty));
        }
        if let Some(own) = self.yields(signature, owner, args) {
            holds &= self.fits(result, own);
        }
        self.require(holds, HirError::WrongType { at, ty });
    }

    /// The type that a context has as a value.
    pub(super) fn context_type(&self, context: ContextRef) -> Option<Ty> {
        match context {
            ContextRef::Request => None,
            ContextRef::Def(def) => match &self.program.defs[def].kind {
                DefKind::Context(context) => Some(context.ty.ty),
                _ => None,
            },
        }
    }

    fn field(&mut self, at: NodeAt, subject: ExprId, name: Symbol, ty: Ty) {
        let (subject, maybe) = self.reached(subject);
        if subject == Ty::ERROR {
            return;
        }
        let Some(field) = self.types.field(subject, name) else {
            self.errors.push(HirError::UnknownMember(at));
            return;
        };
        // One of a row that may be missing may be, too.
        let holds = self.reads_as(ty, field.ty, field.is_optional() || maybe);
        self.require(holds, HirError::WrongType { at, ty });
    }

    fn converts(&self, conversion: &Conversion, from: Ty, to: Ty) -> bool {
        let types = self.types;
        if from == Ty::ERROR || to == Ty::ERROR {
            return true;
        }
        if let Conversion::Nullable = conversion {
            return types.is_nullable(to)
                && (from == Ty::NULL
                    || !types.is_nullable(from) && self.fits(from, types.without_null(to)));
        }
        // Of two nullable types it is the value inside that is converted.
        if types.is_nullable(from) != types.is_nullable(to) {
            return false;
        }
        let (from, to) = (types.without_null(from), types.without_null(to));
        let base = |ty| types.try_identity(types.base(ty));
        match conversion {
            Conversion::Nullable | Conversion::Discard => false,
            Conversion::IntToDecimal => {
                types.resolve(from) == Ty::INT && types.resolve(to) == Ty::DECIMAL
            }
            Conversion::RowToId => {
                matches!(types.kind(types.resolve(to)), TyKind::Id(row) if self.fits(row, from))
            }
            Conversion::Unrefine => !self.fits(from, to) && self.loosens(from, to),
            Conversion::Refine { .. } => {
                !self.fits(from, to) && base(from) == base(to) && types.conditions(to).len() > 0
            }
            Conversion::Record { dropped, filled } => {
                // A row is a record, too (§17.4), but no record is a row.
                let have = match types.row_table(from) {
                    Some(_) => types.fields(from),
                    None => self.record_fields(from),
                };
                let (Some(have), Some(need)) = (have, self.record_fields(to)) else {
                    return false;
                };
                let lacks = |fields: &[Field], name| fields.iter().all(|field| field.name != name);
                let gone = have.iter().filter(|f| lacks(need, f.name)).map(|f| f.name);
                let new: Vec<_> = need.iter().filter(|f| lacks(have, f.name)).collect();
                let run = new
                    .iter()
                    .filter(|f| matches!(f.presence(), Presence::Default(_)))
                    .map(|f| f.name);
                // Fields of one name have one type; row 6 may be left out.
                let kept = need.iter().all(|field| {
                    let own = have.iter().find(|own| own.name == field.name);
                    own.is_none_or(|own| {
                        self.loosens(own.ty, field.ty)
                            && (!own.is_optional() || field.is_optional())
                    })
                });
                kept && types.conditions(to).len() == 0
                    && new.iter().all(|f| f.presence() != Presence::Required)
                    && gone.eq(dropped.iter().copied())
                    && run.eq(filled.iter().copied())
                    // Row 6 and a missing node cover the rest.
                    && !self.loosens(from, to)
            }
            Conversion::ToError => {
                let is_error = matches!(types.kind(types.resolve(from)), TyKind::Declared(def, _)
                    if types.decl_kind(def) == Some(DeclKind::Error));
                is_error && self.is_library(to, "Error")
            }
        }
    }

    /// Whether a value of this type becomes a response by this row (§13.1).
    fn fits_row(&self, row: ResultRow, operand: Option<Ty>) -> bool {
        let types = self.types;
        let Some(ty) = operand else {
            return row == ResultRow::Void;
        };
        if ty == Ty::ERROR {
            return true;
        }
        // Nothing comes of it that could become a response.
        if ty == Ty::NEVER {
            return false;
        }
        let own = match types.kind(types.base(types.resolve(ty))) {
            _ if self.library_name(ty) == Some("Response") => ResultRow::Response,
            TyKind::Void => ResultRow::Void,
            TyKind::Scalar(crate::ty::Scalar::Html) => ResultRow::Html,
            TyKind::Stream(_) => ResultRow::Stream,
            TyKind::Query(_) => ResultRow::Query,
            _ => ResultRow::Data,
        };
        row == own
    }
}
