//! Conditions, and the operators that branch: `&&`, `||`, `??` and `?.`
//! (§7.1(1)).
//!
//! A condition does not make a `bool`. It goes to one of two blocks, through
//! `&&`, `||` and `!`. Only where the value itself is wanted, a register is set
//! on both ways.
//!
//! An `is` that gives names to parts of its subject keeps the subject as long as
//! the names. They are there where the condition holds: behind the `&&`, and in
//! the block for `yes`. What is full for them is released on the way to `no`.
//!
//! ## Alternatives rejected
//!
//! - **`a && b` as a value, and a branch on it**: a `bool` for each part, which
//!   the optimiser would have to take apart again.
//! - **Both blocks entered with what the names hold**: the block for `no` would
//!   have to know which of several `is` had matched.

use super::exits::Way;
use super::pattern::Names;
use crate::lir::id::{BlockId, Reg, TypeId};
use crate::lir::inst::Inst;
use crate::lir::operand::CheckMode;
use crate::lir::reg::RegType;
use crate::lir::rules::Env;
use crate::lir::ty::Kind;
use crate::lower::expr::Mark;
use crate::lower::expr::convert::{as_looked_for, unwrap_into, unwrapped, wrap};
use crate::lower::expr::plain::{equal, null_test, operands};
use crate::lower::expr::work::Fx;
use crate::lower::{Cx, Value};
use ryo_sema::hir::{ExprId, ExprKind, LiteralKind, LocalId, LogicOp, UnaryOp, Within};
use ryo_sema::ty::{Ty, TyKind};

/// Where an `&&` goes on whose left side holds and whose right side does not.
/// There the names of the left side end. If it is itself the left side of
/// another, that one ends only what came after it, and then goes this way.
#[derive(Debug, Clone, Copy)]
pub struct Failed {
    /// The `&&`.
    of: ExprId,
    /// Its right side, whose names are not ended here.
    right: ExprId,
    /// The first block of the way.
    first: BlockId,
    /// What is full there.
    full: Mark,
    /// How many names the scope has there.
    names: usize,
}

impl Cx<'_, '_, '_> {
    /// How many names the innermost scope has.
    fn names(&self) -> usize {
        self.state.scopes.last().map_or(0, Vec::len)
    }

    /// Ends the names of the innermost scope from one on, and releases what is
    /// full above the mark.
    fn end_names(&mut self, from: usize, mark: Mark) {
        if let Some(scope) = self.state.scopes.last_mut() {
            let gone = scope.split_off(from.min(scope.len()));
            if !gone.is_empty() {
                self.end_scope(&gone);
            }
        }
        self.settle(mark);
    }
}

pub(in crate::lower) async fn condition(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    yes: BlockId,
    no: BlockId,
) -> Value {
    let body = f.body();
    let mark = f.cx().mark();
    match &body.expr(expr).kind {
        ExprKind::Unary {
            op: UnaryOp::Not,
            operand,
        } => {
            if f.cx().state.facts.has_names(*operand) {
                let from = f.cx().names();
                let met = f.cx().func.block();
                f.condition(*operand, met, yes).await;
                let mut cx = f.cx();
                cx.func.start(met);
                cx.end_names(from, mark);
                cx.jump(no);
            } else {
                f.condition(*operand, no, yes).await;
            }
        }
        ExprKind::Logic {
            op: LogicOp::And,
            left,
            right,
        } => {
            let from = f.cx().names();
            let on = f.cx().func.block();
            f.condition(*left, on, no).await;
            let failed = {
                let mut cx = f.cx();
                let cx = &mut **cx;
                // What is new since the last of a chain, and where that goes on.
                let last = cx.state.failed.take().filter(|last| last.of == *left);
                let (new, names, base, next) = match last {
                    Some(last) => (last.right, last.names, last.full, last.first),
                    None => (*left, from, mark, no),
                };
                let way = Way::failed(cx, base, next);
                way.write(cx);
                let mut failed = Failed {
                    of: expr,
                    right: *right,
                    first: way.first(),
                    full: cx.mark(),
                    names: cx.names(),
                };
                if cx.state.facts.has_kept_names(new) {
                    let scope = cx.state.scopes.last();
                    let ended = scope.map(|scope| scope[names..].to_vec());
                    failed.first = cx.func.block();
                    cx.func.start(failed.first);
                    cx.end_scope(&ended.unwrap_or_default());
                    cx.jump(way.first());
                }
                cx.func.start(on);
                failed
            };
            f.condition(*right, yes, failed.first).await;
            f.cx().state.failed = Some(failed);
        }
        ExprKind::Logic {
            op: LogicOp::Or,
            left,
            right,
        } => {
            let next = f.cx().func.block();
            side(f, *left, yes, next, mark).await;
            f.cx().func.start(next);
            side(f, *right, yes, no, mark).await;
        }
        ExprKind::Is { value, pat } => {
            let static_ty = body.expr(*value).ty;
            let value = f.value(*value).await?;
            let mut cx = f.cx();
            let cx = &mut **cx;
            let value = cx.as_error(value, static_ty);
            let binds = cx.state.facts.binds(*pat);
            let value = if binds { cx.secured(value) } else { value };
            if binds {
                cx.hold(value);
            }
            let (full, held) = (cx.mark(), cx.regs_above(mark));
            let mut names = Names::of(cx, &[*pat], value, false);
            if full == mark {
                names.fail_to(no);
            }
            let out = names.try_one(cx, *pat, value, full, false);
            names.finish(cx);
            if !binds {
                cx.settle(mark);
            }
            cx.jump(yes);
            if let Some(out) = out.filter(|&out| out != no) {
                cx.func.start(out);
                for value in held {
                    cx.emit(Inst::Release { value });
                }
                cx.jump(no);
            }
        }
        ExprKind::Literal(literal) if literal.kind == LiteralKind::True => f.cx().jump(yes),
        ExprKind::Literal(literal) if literal.kind == LiteralKind::False => f.cx().jump(no),
        ExprKind::Literal(_)
        | ExprKind::Template(_)
        | ExprKind::Local(_)
        | ExprKind::Name(_)
        | ExprKind::OwnField(_)
        | ExprKind::Unary { .. }
        | ExprKind::Binary { .. }
        | ExprKind::Logic { .. }
        | ExprKind::In { .. }
        | ExprKind::Throw(_)
        | ExprKind::Field { .. }
        | ExprKind::Safe { .. }
        | ExprKind::Index { .. }
        | ExprKind::Call(_)
        | ExprKind::Update { .. }
        | ExprKind::Operation { .. }
        | ExprKind::Relation { .. }
        | ExprKind::Project { .. }
        | ExprKind::Record { .. }
        | ExprKind::List(_)
        | ExprKind::Map(_)
        | ExprKind::Block(_)
        | ExprKind::If { .. }
        | ExprKind::Match { .. }
        | ExprKind::Catch { .. }
        | ExprKind::For { .. }
        | ExprKind::Lambda(_)
        | ExprKind::Element(_)
        | ExprKind::Fragment(_)
        | ExprKind::Convert { .. }
        | ExprKind::Narrow(_)
        | ExprKind::ResultConversion(_)
        | ExprKind::Link { .. }
        | ExprKind::Error(_) => {
            let cond = f.value(expr).await?;
            let mut cx = f.cx();
            cx.settle(mark);
            cx.branch(cond, yes, no);
        }
    }
    None
}

/// One side of a `||`, whose names nobody sees.
async fn side(f: Fx<'_, '_, '_, '_, '_>, expr: ExprId, yes: BlockId, no: BlockId, mark: Mark) {
    if !f.cx().state.facts.has_names(expr) {
        f.condition(expr, yes, no).await;
        return;
    }
    let from = f.cx().names();
    let met = f.cx().func.block();
    f.condition(expr, met, no).await;
    let mut cx = f.cx();
    cx.func.start(met);
    cx.end_names(from, mark);
    cx.jump(yes);
}

/// A condition whose value is wanted.
pub(in crate::lower) async fn as_bool(f: Fx<'_, '_, '_, '_, '_>, expr: ExprId) -> Value {
    let mark = f.cx().mark();
    let (dst, yes, no, join) = {
        let mut cx = f.cx();
        (
            cx.plain(TypeId::BOOL),
            cx.func.block(),
            cx.func.block(),
            cx.func.block(),
        )
    };
    f.cx().open_scope();
    f.condition(expr, yes, no).await;
    let mut cx = f.cx();
    cx.func.start(yes);
    cx.close_scope();
    cx.settle(mark);
    for (block, value) in [(yes, true), (no, false)] {
        if block == no {
            cx.func.start(no);
        }
        let value = cx.bool(value);
        cx.put(dst, value);
        cx.jump(join);
    }
    cx.func.start(join);
    Some(dst)
}

/// `&&`, `||` and `??` as values.
pub(in crate::lower) async fn logic(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    op: LogicOp,
    left: ExprId,
    right: ExprId,
) -> Value {
    let mark = f.cx().mark();
    if op == LogicOp::Coalesce {
        return coalesce(f, expr, left, right).await;
    }
    let (dst, yes, no, join) = {
        let mut cx = f.cx();
        (
            cx.plain(TypeId::BOOL),
            cx.func.block(),
            cx.func.block(),
            cx.func.block(),
        )
    };
    f.cx().open_scope();
    f.condition(left, yes, no).await;
    if op == LogicOp::And {
        f.cx().func.start(yes);
        let value = f.value(right).await;
        let mut cx = f.cx();
        if let Some(value) = value {
            cx.put(dst, value);
        }
        cx.close_scope();
        cx.settle(mark);
        cx.jump(join);
        cx.func.start(no);
        let value = cx.bool(false);
        cx.put(dst, value);
        cx.jump(join);
    } else {
        let mut cx = f.cx();
        cx.func.start(yes);
        cx.close_scope();
        cx.settle(mark);
        let value = cx.bool(true);
        cx.put(dst, value);
        cx.jump(join);
        cx.func.start(no);
    }
    if op == LogicOp::Or {
        let value = f.value(right).await;
        let mut cx = f.cx();
        if let Some(value) = value {
            cx.put(dst, value);
        }
        cx.settle(mark);
        cx.jump(join);
    }
    f.cx().func.start(join);
    Some(dst)
}

async fn coalesce(f: Fx<'_, '_, '_, '_, '_>, expr: ExprId, left: ExprId, right: ExprId) -> Value {
    let mark = f.cx().mark();
    let value = f.value(left).await;
    let types = &f.cx().whole.calls.program().types;
    if types.resolve(f.body().expr(left).ty) == Ty::NULL {
        f.cx().settle(mark);
        return f.value(right).await;
    }
    let value = value?;
    let (dst, join) = {
        let mut cx = f.cx();
        let cx = &mut **cx;
        let ty = cx.joined(expr)?;
        let dst = cx.fresh(ty);
        let (some, none, join) = (cx.func.block(), cx.func.block(), cx.func.block());
        let is_temporary = cx.is_temporary(value);
        let is = null_test(cx, value);
        cx.branch(is, none, some);
        cx.func.start(some);
        if ty.nullable {
            cx.put(dst, value);
        } else {
            let span = cx.body.expr(expr).span;
            unwrap_into(cx, dst, value, span);
        }
        cx.settle(mark);
        cx.jump(join);
        cx.func.start(none);
        if is_temporary {
            // It holds the `null`.
            cx.emit(Inst::Release { value });
        }
        (dst, join)
    };
    let value = f.value(right).await;
    let mut cx = f.cx();
    if let Some(value) = value {
        cx.put(dst, value);
    }
    cx.settle(mark);
    cx.jump(join);
    cx.func.start(join);
    cx.made(dst)
}

/// `subject?.access`, where the access names the subject as `receiver`.
pub(in crate::lower) async fn safe(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    subject: ExprId,
    receiver: LocalId,
    access: ExprId,
) -> Value {
    let mark = f.cx().mark();
    let value = f.value(subject).await?;
    let span = f.body().expr(expr).span;
    let (dst, none, join, full) = {
        let mut cx = f.cx();
        let cx = &mut **cx;
        let is_changed = cx.var_of(value).is_some_and(|var| {
            let facts = &cx.state.facts;
            facts.is_changed(var, facts.between(subject, access))
        });
        let value = if is_changed { cx.apart(value) } else { value };
        cx.hold(value);
        let ty = cx.joined(expr);
        let dst = ty.map(|ty| cx.fresh(ty));
        let (some, none, join) = (cx.func.block(), cx.func.block(), cx.func.block());
        let is = null_test(cx, value);
        cx.branch(is, none, some);
        cx.func.start(some);
        cx.open_scope();
        let part = unwrapped(cx, value, span);
        cx.name(receiver, part);
        (dst, none, join, cx.mark())
    };
    let found = f.value(access).await;
    let mut cx = f.cx();
    let cx = &mut **cx;
    if let (Some(dst), Some(found)) = (dst, found) {
        if cx.type_of_reg(found).nullable {
            cx.put(dst, found);
        } else {
            wrap(cx, dst, found);
        }
    }
    cx.close_scope();
    cx.settle(full);
    cx.release_down_to(mark);
    cx.jump(join);
    cx.func.start(none);
    if let Some(dst) = dst {
        let ty = cx.type_of_reg(dst);
        let null = cx.null(ty);
        cx.put(dst, null);
    }
    cx.settle(mark);
    cx.jump(join);
    cx.func.start(join);
    dst.and_then(|dst| cx.made(dst))
}

/// `x in c`, and `x in a..b`.
pub(in crate::lower) async fn within(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    value: ExprId,
    within: Within,
) -> Value {
    let mark = f.cx().mark();
    let span = f.body().expr(expr).span;
    match within {
        Within::Values(values) => {
            let parts = operands(f, &[value, values]).await?;
            let mut cx = f.cx();
            let cx = &mut **cx;
            let (value, whole) = (parts[0], parts[1]);
            let types = &cx.whole.calls.program().types;
            let element = match types.kind(types.base(cx.body.expr(values).ty)) {
                TyKind::List(element) | TyKind::Map(element, _) => element,
                _ => return cx.defect("a search in what is no list or map"),
            };
            let types = cx.whole.image.types();
            let (wanted, held) = match types.kind(cx.type_of_reg(whole).ty) {
                Some(Kind::List { elem }) => (*elem, true),
                Some(Kind::Map { key, .. }) => (*key, false),
                _ => return cx.defect("a search in what is no list or map"),
            };
            let given = cx.type_of_reg(value);
            let is_same = types.accepts_use(wanted, given) || types.accepts_use(given, wanted);
            if !is_same {
                let dst = search(cx, value, whole, element, held, span)?;
                return cx.finish(mark, dst);
            }
            let is_comparable = types.is_comparable(wanted.ty);
            let dst = cx.plain(TypeId::BOOL);
            match (held, is_comparable) {
                (false, _) => cx.emit(Inst::MapHas {
                    dst,
                    map: whole,
                    key: value,
                }),
                (true, true) => cx.emit(Inst::ListContains {
                    dst,
                    list: whole,
                    value,
                }),
                (true, false) => cx.emit_at(
                    span,
                    Inst::ListContainsAny {
                        dst,
                        list: whole,
                        value,
                    },
                ),
            }
            cx.finish(mark, dst)
        }
        Within::Range(range) => {
            let parts = operands(f, &[value, range.low, range.high]).await?;
            let mut cx = f.cx();
            let (value, low, high) = (parts[0], parts[1], parts[2]);
            let dst = cx.plain(TypeId::BOOL);
            let (on, join) = (cx.func.block(), cx.func.block());
            cx.emit(Inst::Le {
                dst,
                a: low,
                b: value,
            });
            cx.branch(dst, on, join);
            cx.func.start(on);
            let (a, b) = (value, high);
            cx.emit(if range.inclusive {
                Inst::Le { dst, a, b }
            } else {
                Inst::Lt { dst, a, b }
            });
            cx.jump(join);
            cx.func.start(join);
            cx.finish(mark, dst)
        }
    }
}

/// Looks for a value among elements, or keys, that have to be converted first.
fn search(
    cx: &mut Cx<'_, '_, '_>,
    value: Reg,
    whole: Reg,
    element: Ty,
    is_list: bool,
    span: ryo_base::Span,
) -> Option<Reg> {
    let dst = cx.plain(TypeId::BOOL);
    let no = cx.bool(false);
    cx.put(dst, no);
    let (next, look, met, done) = (
        cx.func.block(),
        cx.func.block(),
        cx.func.block(),
        cx.func.block(),
    );
    let ty = cx.type_of_reg(whole).ty;
    let kind = cx.whole.image.types().kind(ty).cloned();
    let item = if is_list {
        let Some(Kind::List { elem }) = kind else {
            return None;
        };
        let at = cx.plain(TypeId::INT);
        let before = cx.int(-1);
        cx.put(at, before);
        let item = cx.part_of(whole, elem);
        cx.jump(next);
        cx.func.start(next);
        cx.emit(Inst::ListNext {
            item,
            list: whole,
            at,
            body: look,
            done,
        });
        item
    } else {
        let Some(Kind::Map { key, value }) = kind else {
            return None;
        };
        let cursor = cx.plain(RegType::Cursor);
        cx.emit(Inst::MapStart {
            dst: cursor,
            map: whole,
        });
        let (key, value) = (cx.part_of(whole, key), cx.part_of(whole, value));
        cx.jump(next);
        cx.func.start(next);
        cx.emit(Inst::MapNext {
            key,
            value,
            map: whole,
            cursor,
            body: look,
            done,
        });
        key
    };
    cx.func.start(look);
    cx.emit_at(
        span,
        Inst::SignalCheck {
            mode: CheckMode::Hold,
        },
    );
    let mark = cx.mark();
    let wanted = cx.type_of_reg(value);
    let types = &cx.whole.calls.program().types;
    let is = if types.resolve(element) == Ty::NULL || is_of_null(cx, value) {
        // One of both can only be `null`.
        let other = if is_of_null(cx, value) { item } else { value };
        null_test(cx, other)
    } else {
        let item = as_looked_for(cx, item, element, wanted, span)?;
        equal(cx, value, item, span)
    };
    cx.settle(mark);
    cx.branch(is, met, next);
    cx.func.start(met);
    let yes = cx.bool(true);
    cx.put(dst, yes);
    cx.jump(done);
    cx.func.start(done);
    Some(dst)
}

/// Whether a value was given the type of `null`.
fn is_of_null(cx: &Cx<'_, '_, '_>, value: Reg) -> bool {
    let ty = cx.type_of_reg(value);
    ty.nullable && cx.whole.is_nameless(ty.ty)
}
