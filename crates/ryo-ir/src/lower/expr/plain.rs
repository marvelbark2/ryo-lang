//! The nodes that evaluate their operands and then do one thing: literals,
//! names, operators, text, fields, lists and maps.
//!
//! A name is no instruction: its value is the register that stands for it. What
//! that means for an operand that a later one changes is [`Cx::until`].
//!
//! The part of an object that is read (a field, an element, an entry) borrows
//! from whoever has the object. If that is a temporary, the part gets a count,
//! and the temporary goes ([`Cx::part`]).
//!
//! *Interim:* a comparison with the literal `null` asks one thing, whatever the
//! type of the other side is.
//!
//! ## Alternatives rejected
//!
//! - **A `concat` for each part of a text**: each would copy what the ones before
//!   it have built.
//! - **An instruction for `>` and `>=`**: the same as `<` and `<=` with their
//!   operands the other way round, after both were evaluated.
//! - **A comparison with `null` as any other `==`**: it would ask a list or a
//!   record for its elements, to find out what one bit says.

use super::work::Fx;
use crate::image::{ConstValue, Constant};
use crate::lir::id::{ConstId, FieldId, Reg, TypeId};
use crate::lir::inst::Inst;
use crate::lir::operand::{Pair, TextPart};
use crate::lir::reg::Use;
use crate::lir::rules::Env;
use crate::lir::ty::{Kind, TyRef};
use crate::lir::wire::List;
use crate::lower::expr::Mark;
use crate::lower::flow::pattern::of_every_error;
use crate::lower::{Cx, Value, call};
use ryo_base::Span;
use ryo_sema::calls::acts::is_library_type;
use ryo_sema::effects::can_wait;
use ryo_sema::hir::{
    At, BinaryOp, Body, ContextRef, ExprId, ExprKind, LinkTarget, Literal, LiteralKind, LocalId,
    NameRef, Node, Template, TemplateKind, TemplatePart, UnaryOp, Value as Known,
};
use ryo_sema::ty::{Condition, Ty};

impl Cx<'_, '_, '_> {
    /// Reads an empty register, in place of a value that is not there: right
    /// where nothing comes, and refused by the builder where something does.
    pub(in crate::lower) fn nothing(&mut self) -> Value {
        let empty = match self.state.empty {
            Some(empty) => empty,
            None => self.plain(TypeId::BOOL),
        };
        self.state.empty = Some(empty);
        self.emit(Inst::Not {
            dst: empty,
            a: empty,
        });
        None
    }

    /// Ends a node: what is left of its operands is released, and the new value
    /// is kept.
    pub(in crate::lower) fn finish(&mut self, mark: Mark, dst: Reg) -> Value {
        self.settle(mark);
        self.made(dst)
    }

    /// The type that a value has in the program, where the program has `Error`:
    /// a register may know more, and its fields are others.
    pub(in crate::lower) fn as_error(&mut self, reg: Reg, ty: Ty) -> Reg {
        let known = self.type_of_reg(reg);
        let Some(wanted) = self.ty(ty) else {
            return reg;
        };
        if wanted.ty != TypeId::ERROR || known.ty == TypeId::ERROR {
            return reg;
        }
        let dst = self.part_of(reg, wanted);
        self.emit(Inst::Copy { dst, src: reg });
        dst
    }
}

/// The constant that a literal is, in its type.
pub(in crate::lower) fn literal_constant(
    cx: &mut Cx<'_, '_, '_>,
    ty: TyRef,
    literal: &Literal,
) -> Option<ConstId> {
    let value = match (&literal.value, literal.kind) {
        (Some(Known::Text(text)), LiteralKind::Regex) => {
            let pattern = cx.whole.pattern(text);
            ConstValue::FromNumber(u64::from(pattern.0))
        }
        (Some(Known::Bool(b)), _) => ConstValue::Bool(*b),
        (Some(Known::Int(n)), _) => ConstValue::Int(*n),
        (Some(Known::Decimal(n)), _) => ConstValue::Decimal(*n),
        (Some(Known::Float(n)), _) => ConstValue::Float(n.get().to_bits()),
        (Some(Known::Duration(n)), _) => ConstValue::Duration(*n),
        (Some(Known::Text(text)), _) => {
            let kind = cx.whole.image.types().kind(ty.ty);
            if matches!(kind, Some(Kind::Opaque { .. })) {
                ConstValue::FromText(text.clone())
            } else {
                ConstValue::Str(text.clone())
            }
        }
        (Some(Known::Null), _) => ConstValue::Null,
        (None, _) => {
            cx.defect("a literal without its value");
            return None;
        }
    };
    Some(cx.whole.image.add_constant(Constant::new(ty, value)))
}

pub(in crate::lower) fn literal(cx: &mut Cx<'_, '_, '_>, ty: Ty, literal: &Literal) -> Value {
    let ty = cx.ty(ty)?;
    let value = literal_constant(cx, ty, literal)?;
    Some(cx.constant(value, ty))
}

pub(in crate::lower) fn local(cx: &mut Cx<'_, '_, '_>, local: LocalId) -> Value {
    match cx.locals.get(&local) {
        Some(&reg) => Some(reg),
        None => cx.nothing(),
    }
}

pub(in crate::lower) fn own_field(cx: &mut Cx<'_, '_, '_>, name: ryo_base::Symbol) -> Value {
    let Some(own) = cx.state.own else {
        return cx.defect("a field of its own outside of an invariant");
    };
    let text = cx.whole.calls.program().types.text(name);
    match cx.field_named(own, text) {
        Some(field) => Some(cx.field_of(own, field)),
        None => cx.defect("a field that its type does not have"),
    }
}

impl Cx<'_, '_, '_> {
    /// The place of a field in the static type of a register.
    pub(in crate::lower) fn field_named(&mut self, object: Reg, name: &str) -> Option<FieldId> {
        let ty = self.type_of_reg(object).ty;
        self.whole.field_named(ty, name)
    }

    /// Reads a field, `null` for one that is absent. What comes of it borrows
    /// from whoever has the object.
    pub(in crate::lower) fn field_of(&mut self, object: Reg, field: FieldId) -> Reg {
        let ty = self.type_of_reg(object).ty;
        let decl = self.whole.image.types().fields(ty).get(field.index());
        // A field of that number was found in the type.
        let ty = decl.map_or(TyRef::of(TypeId::BOOL), |decl| decl.read());
        let dst = self.part_of(object, ty);
        self.emit(Inst::FieldGet { dst, object, field });
        dst
    }
}

pub(in crate::lower) async fn field(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    subject: ExprId,
    name: ryo_base::Symbol,
) -> Value {
    let mark = f.cx().mark();
    let object = f.value(subject).await?;
    let mut cx = f.cx();
    let cx = &mut **cx;
    let (static_ty, span) = (cx.body.expr(subject).ty, cx.body.expr(expr).span);
    let object = cx.as_error(object, static_ty);
    let program = cx.whole.calls.program();
    let text = program.types.text(name);
    if let Some(field) = cx.field_named(object, text) {
        let dst = cx.field_of(object, field);
        return cx.part(mark, dst);
    }
    if is_library_type(program, static_ty, "Fault") {
        // Nothing makes such a value, so nobody can call this function.
        cx.never(span, "a field of a fault that is a value");
        return None;
    }
    let value = of_every_error(cx, object, text)?;
    cx.leave_with(mark, Some(value))
}

pub(in crate::lower) async fn name(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    name: &NameRef,
) -> Value {
    let mut cx = f.cx();
    let cx = &mut **cx;
    let node = cx.body.expr(expr);
    match name {
        NameRef::Function { def, type_args } => {
            call::value::function(cx, node.ty, node.span, *def, type_args)
        }
        NameRef::Entry { entry, type_args } => {
            call::value::entry(cx, node.ty, node.span, *entry, type_args)
        }
        NameRef::ClientFn(_) | NameRef::Table(_) => cx.lacks("data", node.span),
        NameRef::Let(def) => {
            let Some((id, ty)) = cx.whole.made.lets.get(def).copied() else {
                return cx.defect("a `let` that was not declared");
            };
            let dst = cx.lasting(ty);
            cx.emit(Inst::LetGet { dst, id });
            Some(dst)
        }
        NameRef::Context(context) => context_get(cx, Some(expr), *context, node.span),
        NameRef::Case(case) => {
            let ty = cx.ty(node.ty)?;
            let value = case_constant(cx, ty.ty, *case)?;
            Some(cx.constant(value, ty))
        }
    }
}

/// Reads a context. Without a node it is for a call that gives it on.
pub(in crate::lower) fn context_get(
    cx: &mut Cx<'_, '_, '_>,
    expr: Option<ExprId>,
    context: ContextRef,
    span: Span,
) -> Value {
    let Some((context, ty)) = cx.whole.context(context) else {
        return cx.defect("a context that was not declared");
    };
    let waits = expr.is_none_or(|expr| can_wait(cx.whole.calls, cx.id, Node::Expr(expr)));
    let dst = cx.fresh(ty);
    let inst = if waits {
        Inst::ContextGetWait { dst, context }
    } else {
        Inst::ContextGet { dst, context }
    };
    cx.emit_at(span, inst);
    cx.made(dst)
}

/// A case of an enum that has nothing in it.
pub(in crate::lower) fn case_constant(
    cx: &mut Cx<'_, '_, '_>,
    ty: TypeId,
    case: u32,
) -> Option<ConstId> {
    let types = cx.whole.image.types();
    match types.kind(ty) {
        Some(Kind::PlainEnum { .. }) => Some(cx.constant_of(ty, ConstValue::Case(case))),
        Some(Kind::Enum { cases }) => {
            let ty = *cases.get(case as usize)?;
            Some(cx.constant_of(ty, ConstValue::Object(Box::default())))
        }
        _ => {
            cx.defect("a case of what is no enum");
            None
        }
    }
}

pub(in crate::lower) async fn link(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    literal: ExprId,
    target: &LinkTarget,
) -> Value {
    match target {
        LinkTarget::Route(_) => f.value(literal).await,
        LinkTarget::Asset(_) => {
            let mut cx = f.cx();
            let span = cx.body.expr(expr).span;
            cx.lacks("markup", span)
        }
    }
}

pub(in crate::lower) async fn template(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    template: &Template,
) -> Value {
    let span = f.body().expr(expr).span;
    match template.kind {
        TemplateKind::Str => {}
        TemplateKind::Sql | TemplateKind::Sh => return f.cx().lacks("data", span),
    }
    let mark = f.cx().mark();
    let holes: Vec<ExprId> = template
        .parts
        .iter()
        .filter_map(|part| match part {
            TemplatePart::Text(_) => None,
            TemplatePart::Hole(hole) => Some(*hole),
        })
        .collect();
    let values = operands(f, &holes).await;
    let mut cx = f.cx();
    let cx = &mut **cx;
    let ty = cx.ty(f.body().expr(expr).ty)?;
    if ty.ty != TypeId::STR {
        // Its values are escaped where it is made (§13.5).
        return cx.lacks("a path with holes", span);
    }
    let mut values = values?.into_iter().zip(&holes);
    let mut parts = Vec::with_capacity(template.parts.len());
    for part in &template.parts {
        match part {
            TemplatePart::Text(text) => match &text.value {
                Some(value) if value.is_empty() => {}
                Some(value) => parts.push(TextPart::Const(cx.whole.str_const(value))),
                None => return cx.defect("a text without its value"),
            },
            TemplatePart::Hole(_) => {
                let (reg, hole) = values.next()?;
                parts.push(text_of(cx, reg, cx.body.expr(*hole).ty));
            }
        }
    }
    let dst = cx.owned(TypeId::STR);
    cx.emit_at(
        span,
        Inst::TextBuild {
            dst,
            parts: List::of(&parts),
        },
    );
    cx.finish(mark, dst)
}

/// The text form of a value. A `decimal` has the places that its type states.
pub(in crate::lower) fn text_of(cx: &Cx<'_, '_, '_>, reg: Reg, ty: Ty) -> TextPart {
    let types = &cx.whole.calls.program().types;
    let places = types
        .conditions(ty)
        .filter_map(|condition| match condition {
            Condition::Scale(places) => Some(*places),
            _ => None,
        });
    // All of them hold, so the least one leaves nothing out.
    TextPart::Value {
        reg,
        places: places.min(),
    }
}

/// The values of operands, in order. `None` if one has none; the others are
/// evaluated all the same.
pub(in crate::lower) async fn operands(
    f: Fx<'_, '_, '_, '_, '_>,
    exprs: &[ExprId],
) -> Option<Vec<Reg>> {
    match exprs.last() {
        Some(&last) => f.until(exprs, last).await,
        None => Some(Vec::new()),
    }
}

impl Fx<'_, '_, '_, '_, '_> {
    /// The values of operands, which are used when `last` was evaluated, too.
    pub(in crate::lower) async fn until(self, exprs: &[ExprId], last: ExprId) -> Option<Vec<Reg>> {
        let mut regs = Vec::with_capacity(exprs.len());
        for &expr in exprs {
            if let Some(reg) = self.value(expr).await {
                regs.push(self.cx().until(reg, expr, last));
            }
        }
        (regs.len() == exprs.len()).then_some(regs)
    }
}

impl Cx<'_, '_, '_> {
    /// The value of an operand as it is now, for use after `last` was evaluated:
    /// if something before then changes the variable that it is read from, it is
    /// copied or gets a count.
    pub(in crate::lower) fn until(&mut self, reg: Reg, expr: ExprId, last: ExprId) -> Reg {
        let Some(var) = self.var_of(reg) else {
            return reg;
        };
        let facts = &self.state.facts;
        if facts.is_changed(var, facts.between(expr, last)) {
            self.apart(reg)
        } else {
            reg
        }
    }
}

pub(in crate::lower) async fn unary(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    op: UnaryOp,
    operand: ExprId,
) -> Value {
    let mark = f.cx().mark();
    let a = f.value(operand).await?;
    let mut cx = f.cx();
    let ty = cx.type_of_reg(a).ty;
    let dst = cx.plain(ty);
    let inst = match (op, ty) {
        (UnaryOp::Not, TypeId::BOOL) => Inst::Not { dst, a },
        (UnaryOp::Neg, TypeId::INT) => Inst::IntNeg { dst, a },
        (UnaryOp::Neg, TypeId::DECIMAL) => Inst::DecNeg { dst, a },
        (UnaryOp::Neg, TypeId::FLOAT) => Inst::FloatNeg { dst, a },
        (UnaryOp::Neg, TypeId::DURATION) => Inst::DurationNeg { dst, a },
        _ => return cx.defect("an operator that its operand does not have"),
    };
    let span = cx.body.expr(expr).span;
    cx.emit_at(span, inst);
    cx.finish(mark, dst)
}

/// Whether an expression is the literal `null`.
pub(in crate::lower) fn is_null_literal(body: &Body, expr: ExprId) -> bool {
    matches!(&body.expr(expr).kind,
        ExprKind::Literal(literal) if literal.kind == LiteralKind::Null)
}

pub(in crate::lower) async fn binary(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    op: BinaryOp,
    left: ExprId,
    right: ExprId,
) -> Value {
    let mark = f.cx().mark();
    if matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
        let body = f.body();
        let (l, r) = (is_null_literal(body, left), is_null_literal(body, right));
        if l || r {
            let value = f.value(if r { left } else { right }).await?;
            let mut cx = f.cx();
            let is = null_test(&mut cx, value);
            let is = cx.negated(is, op == BinaryOp::Ne);
            return cx.finish(mark, is);
        }
    }
    let a = f.value(left).await;
    let a = a.map(|a| f.cx().until(a, left, right));
    let b = f.value(right).await?;
    let a = a?;
    let mut cx = f.cx();
    if matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
        // What can be nothing but `null` need not have the type of the other.
        let (l, r) = (cx.is_null(left), cx.is_null(right));
        if l || r {
            let is = null_test(&mut cx, if r { a } else { b });
            let is = cx.negated(is, op == BinaryOp::Ne);
            return cx.finish(mark, is);
        }
    }
    let node = cx.body.expr(expr);
    apply(&mut cx, mark, op, (a, b), node.ty, node.span)
}

/// Whether a value is `null`. One that cannot be is not.
pub(in crate::lower) fn null_test(cx: &mut Cx<'_, '_, '_>, value: Reg) -> Reg {
    if cx.type_of_reg(value).nullable {
        let dst = cx.plain(TypeId::BOOL);
        cx.emit(Inst::IsNull { dst, value });
        dst
    } else {
        cx.bool(false)
    }
}

impl Cx<'_, '_, '_> {
    /// Whether an expression is of the type that has only `null`.
    pub(in crate::lower) fn is_null(&self, expr: ExprId) -> bool {
        let types = &self.whole.calls.program().types;
        types.resolve(self.body.expr(expr).ty) == Ty::NULL
    }

    /// `true` or `false`.
    pub(in crate::lower) fn bool(&mut self, value: bool) -> Reg {
        let value = self.constant_of(TypeId::BOOL, ConstValue::Bool(value));
        self.constant(value, TypeId::BOOL)
    }

    /// The opposite of a `bool`, if that is wanted.
    pub(in crate::lower) fn negated(&mut self, a: Reg, is_wanted: bool) -> Reg {
        if !is_wanted {
            return a;
        }
        let dst = self.plain(TypeId::BOOL);
        self.emit(Inst::Not { dst, a });
        dst
    }
}

/// Writes the instruction of an operator, of which both operands were evaluated
/// since the mark.
pub(in crate::lower) fn apply(
    cx: &mut Cx<'_, '_, '_>,
    mark: Mark,
    op: BinaryOp,
    (a, b): (Reg, Reg),
    ty: Ty,
    span: Span,
) -> Value {
    let dst = match op {
        BinaryOp::Eq | BinaryOp::Ne => {
            let is = equal(cx, a, b, span);
            cx.negated(is, op == BinaryOp::Ne)
        }
        BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
            let dst = cx.plain(TypeId::BOOL);
            cx.emit(match op {
                BinaryOp::Lt => Inst::Lt { dst, a, b },
                BinaryOp::Le => Inst::Le { dst, a, b },
                BinaryOp::Gt => Inst::Lt { dst, a: b, b: a },
                _ => Inst::Le { dst, a: b, b: a },
            });
            dst
        }
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => {
            let ty = cx.ty(ty)?;
            let (left, right) = (cx.type_of_reg(a).ty, cx.type_of_reg(b).ty);
            if op == BinaryOp::Add && cx.is_counted(cx.type_of_reg(a)) {
                let given = if cx.is_temporary(a) {
                    Use::take(cx.take(a))
                } else {
                    Use::read(a)
                };
                let dst = cx.owned(ty);
                cx.emit_at(
                    span,
                    Inst::Concat {
                        dst,
                        left: given,
                        right: b,
                    },
                );
                return cx.finish(mark, dst);
            }
            let dst = cx.plain(ty);
            let Some(inst) = arithmetic(op, dst, (a, left), (b, right)) else {
                return cx.defect("an operator that its operands do not have");
            };
            cx.emit_at(span, inst);
            dst
        }
    };
    cx.finish(mark, dst)
}

/// Whether two values are equal (§6.3). One of a type with an `Error` in it is
/// compared by what it is when the program runs.
pub(in crate::lower) fn equal(cx: &mut Cx<'_, '_, '_>, a: Reg, b: Reg, span: Span) -> Reg {
    let dst = cx.plain(TypeId::BOOL);
    let ty = cx.type_of_reg(a).ty;
    if cx.whole.image.types().is_comparable(ty) {
        cx.emit(Inst::Eq { dst, a, b });
    } else {
        cx.emit_at(span, Inst::EqAny { dst, a, b });
    }
    dst
}

/// The instruction for each row of §6.10.
fn arithmetic(
    op: BinaryOp,
    dst: Reg,
    (a, left): (Reg, TypeId),
    (b, right): (Reg, TypeId),
) -> Option<Inst<'static>> {
    use BinaryOp::{Add, Div, Mul, Rem, Sub};
    const INT: TypeId = TypeId::INT;
    const DECIMAL: TypeId = TypeId::DECIMAL;
    const FLOAT: TypeId = TypeId::FLOAT;
    const DURATION: TypeId = TypeId::DURATION;
    const TIME: TypeId = TypeId::TIME;
    Some(match (op, left, right) {
        (Add, INT, INT) => Inst::IntAdd { dst, a, b },
        (Sub, INT, INT) => Inst::IntSub { dst, a, b },
        (Mul, INT, INT) => Inst::IntMul { dst, a, b },
        (Div, INT, INT) => Inst::IntDiv { dst, a, b },
        (Rem, INT, INT) => Inst::IntRem { dst, a, b },
        (Add, DECIMAL, DECIMAL) => Inst::DecAdd { dst, a, b },
        (Sub, DECIMAL, DECIMAL) => Inst::DecSub { dst, a, b },
        (Mul, DECIMAL, DECIMAL) => Inst::DecMul { dst, a, b },
        (Div, DECIMAL, DECIMAL) => Inst::DecDiv { dst, a, b },
        (Rem, DECIMAL, DECIMAL) => Inst::DecRem { dst, a, b },
        (Add, FLOAT, FLOAT) => Inst::FloatAdd { dst, a, b },
        (Sub, FLOAT, FLOAT) => Inst::FloatSub { dst, a, b },
        (Mul, FLOAT, FLOAT) => Inst::FloatMul { dst, a, b },
        (Div, FLOAT, FLOAT) => Inst::FloatDiv { dst, a, b },
        (Rem, FLOAT, FLOAT) => Inst::FloatRem { dst, a, b },
        (Add, DURATION, DURATION) => Inst::DurationAdd { dst, a, b },
        (Sub, DURATION, DURATION) => Inst::DurationSub { dst, a, b },
        (Mul, DURATION, INT) => Inst::DurationMul { dst, a, n: b },
        (Mul, INT, DURATION) => Inst::DurationMul { dst, a: b, n: a },
        (Div, DURATION, INT) => Inst::DurationDiv { dst, a, n: b },
        (Div, DURATION, DURATION) => Inst::DurationRatio { dst, a, b },
        (Add, TIME, DURATION) => Inst::TimeAdd { dst, t: a, d: b },
        (Sub, TIME, DURATION) => Inst::TimeSub { dst, t: a, d: b },
        (Sub, TIME, TIME) => Inst::TimeDiff { dst, a, b },
        _ => return None,
    })
}

pub(in crate::lower) async fn list(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    items: &[ExprId],
) -> Value {
    let mark = f.cx().mark();
    let mut items = operands(f, items).await?;
    let mut cx = f.cx();
    let ty = cx.body.expr(expr).ty;
    let ty = cx.ty(ty)?;
    for item in &mut items {
        *item = cx.take(*item);
    }
    let dst = cx.owned(ty);
    let items = List::of(&items);
    cx.emit(Inst::NewList { dst, items });
    cx.finish(mark, dst)
}

pub(in crate::lower) async fn map(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    entries: &[(ExprId, ExprId)],
) -> Value {
    let mark = f.cx().mark();
    let parts: Vec<ExprId> = entries.iter().flat_map(|&(k, v)| [k, v]).collect();
    let mut parts = operands(f, &parts).await?;
    let mut cx = f.cx();
    let ty = cx.body.expr(expr).ty;
    let ty = cx.ty(ty)?;
    for part in &mut parts {
        *part = cx.take(*part);
    }
    let pairs: Vec<Pair> = parts
        .as_chunks()
        .0
        .iter()
        .map(|&[key, value]| Pair { key, value })
        .collect();
    let dst = cx.owned(ty);
    let entries = List::of(&pairs);
    cx.emit(Inst::NewMap { dst, entries });
    cx.finish(mark, dst)
}

pub(in crate::lower) async fn index(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    subject: ExprId,
    at: At,
) -> Value {
    let mark = f.cx().mark();
    match at {
        At::One(at) => {
            let parts = operands(f, &[subject, at]).await?;
            let mut cx = f.cx();
            let span = cx.body.expr(expr).span;
            let dst = element(&mut cx, parts[0], parts[1], span)?;
            cx.part(mark, dst)
        }
        At::Range(range) => {
            let parts = operands(f, &[subject, range.low, range.high]).await?;
            let mut cx = f.cx();
            let (whole, from, to) = (parts[0], parts[1], parts[2]);
            let inclusive = range.inclusive;
            let ty = cx.type_of_reg(whole);
            let dst = cx.owned(ty);
            let inst = match cx.whole.image.types().kind(ty.ty) {
                Some(Kind::Bytes) => Inst::BytesSlice {
                    dst,
                    bytes: whole,
                    from,
                    to,
                    inclusive,
                },
                _ => Inst::ListSlice {
                    dst,
                    list: whole,
                    from,
                    to,
                    inclusive,
                },
            };
            let span = cx.body.expr(expr).span;
            cx.emit_at(span, inst);
            cx.finish(mark, dst)
        }
    }
}

/// What a list, a map or bytes have at a place. For a map it is `null` if there
/// is no such key.
pub(in crate::lower) fn element(cx: &mut Cx<'_, '_, '_>, whole: Reg, at: Reg, span: Span) -> Value {
    let ty = cx.type_of_reg(whole);
    match cx.whole.image.types().kind(ty.ty) {
        Some(Kind::List { elem }) => {
            let elem = *elem;
            let dst = cx.part_of(whole, elem);
            cx.emit_at(
                span,
                Inst::ListGet {
                    dst,
                    list: whole,
                    index: at,
                    proved: false,
                },
            );
            Some(dst)
        }
        Some(Kind::Map { value, .. }) => {
            let value = value.or_null();
            let dst = cx.part_of(whole, value);
            cx.emit(Inst::MapGet {
                dst,
                map: whole,
                key: at,
            });
            Some(dst)
        }
        Some(Kind::Bytes) => {
            let dst = cx.plain(TypeId::INT);
            cx.emit_at(
                span,
                Inst::BytesGet {
                    dst,
                    bytes: whole,
                    index: at,
                    proved: false,
                },
            );
            Some(dst)
        }
        _ => cx.defect("a place in what is no list, map or bytes"),
    }
}
