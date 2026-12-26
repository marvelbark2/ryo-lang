//! Places, and what changes them (§7.4).
//!
//! The order is that of §7.1(4). So `xs[9] = f()` fails when `f` has run, by the
//! instruction that stores. With an operator before the `=` the place is read
//! first, and `xs[9] += f()` fails before `f` runs.
//!
//! # What is checked, and when
//!
//! The new value fits the type of the place: the checker has put a conversion
//! around it, or it is checked here, before anything is stored (`op=`). What is
//! *around* the place may stop fitting: a record whose field has changed, for its
//! invariants, and a map with a new entry, for its length. That is asked after the
//! change, the innermost first. *Interim:* that a new entry has the length
//! checked.
//!
//! *Interim:* an optional field that is given `null` is absent afterwards.
//!
//! # The old value
//!
//! If such a check fails, the variable has the new value, and as a rule nobody
//! can see it: the function is left, with all its variables. There are two ways
//! to see it: a `defer` names the variable, or a `catch` stands between the change
//! and the variable. Then the change is made on a second count, whose first write
//! copies what it changes; it is checked, and moved into the variable.
//!
//! ## Alternatives rejected
//!
//! - **Always a second count**: `xs[i] = e` in a loop would copy the list each
//!   time.
//! - **The invariants before the change**, with the new field put in place of
//!   the old one: they are functions of the whole record.
//! - **Undoing a change that does not fit**: a list that was copied on the way
//!   would be copied back.

use crate::lir::id::Reg;
use crate::lir::inst::Inst;
use crate::lir::operand::Step;
use crate::lir::reg::Use;
use crate::lir::rules::Env;
use crate::lir::ty::{Kind, TyRef};
use crate::lir::wire::List;
use crate::lower::expr::convert::{checked, checked_by, unwrapped};
use crate::lower::expr::facts::Change;
use crate::lower::expr::plain::{apply, is_null_literal, null_test};
use crate::lower::expr::work::Fx;
use crate::lower::{Cx, Value};
use ryo_base::Span;
use ryo_sema::hir::{BinaryOp, Conversion, ExprId, ExprKind, LocalId, Place, PlaceRoot, StepKind};
use ryo_sema::ty::{Condition, Ty};

/// A place whose index expressions were evaluated.
#[derive(Debug)]
pub(in crate::lower) struct Spot<'p> {
    /// The variable.
    pub var: LocalId,
    /// Its register.
    pub root: Reg,
    /// The way from there. Empty for the variable itself.
    pub path: Vec<Step>,
    /// The type of each value on the way, the variable's first.
    types: Vec<Ty>,
    /// How the registers hold them.
    held: Vec<TyRef>,
    place: &'p Place,
}

/// What a place gets.
#[derive(Debug, Clone, Copy)]
pub(in crate::lower) enum New {
    /// A value, which is there.
    Value(Reg),
    /// Nothing: the field is absent.
    Absent,
    /// A value, or `null` for nothing.
    Maybe(Reg),
}

/// The index expressions of a place, in order.
pub(in crate::lower) fn indexes(place: &Place) -> Vec<ExprId> {
    let steps = place.steps.iter().filter_map(|step| match step.kind {
        StepKind::Index(index) => Some(index),
        StepKind::Field(_) | StepKind::Error(_) => None,
    });
    steps.collect()
}

impl<'p> Spot<'p> {
    /// The place, with the values of its index expressions.
    pub(in crate::lower) fn of(
        cx: &mut Cx<'_, '_, 'p>,
        place: &'p Place,
        indexes: &[Reg],
    ) -> Option<Spot<'p>> {
        let PlaceRoot::Local(var) = place.root else {
            cx.defect("a place that an error was reported for");
            return None;
        };
        let captured = cx.lambda.map(|lambda| &cx.body.lambda(lambda).captures);
        if captured.is_some_and(|captured| captured.binary_search(&var).is_ok()) {
            // It would change what the lambda has, and not the variable.
            cx.defect("a lambda that changes what it captured");
            return None;
        }
        let Some(&root) = cx.locals.get(&var) else {
            cx.nothing();
            return None;
        };
        let mut ty = cx.type_of_reg(root);
        let (mut path, mut held) = (Vec::with_capacity(place.steps.len()), vec![ty]);
        let mut types = vec![place.root_ty];
        let mut indexes = indexes.iter().copied();
        for step in &place.steps {
            if let Some(Step::Key(_)) = path.last() {
                cx.defect("a step behind an entry of a map");
                return None;
            }
            let field = match &step.kind {
                StepKind::Field(name) => {
                    let name = cx.whole.calls.program().types.text(*name);
                    cx.whole.field_named(ty.ty, name)
                }
                _ => None,
            };
            let kinds = cx.whole.image.types();
            let found = match (&step.kind, kinds.kind(ty.ty)) {
                (StepKind::Field(_), _) => field.map(|field| {
                    let read = kinds.fields(ty.ty)[field.index()].read();
                    (Step::Field(field), read)
                }),
                (StepKind::Index(_), Some(&Kind::List { elem })) => {
                    let proved = false;
                    let step = indexes.next().map(|at| Step::Index { at, proved });
                    step.map(|step| (step, elem))
                }
                (StepKind::Index(_), Some(&Kind::Map { value, .. })) => {
                    let step = indexes.next().map(Step::Key);
                    step.map(|step| (step, value.or_null()))
                }
                _ => None,
            };
            let Some((to, found)) = found else {
                cx.defect("a step that its type does not have");
                return None;
            };
            path.push(to);
            held.push(found);
            types.push(step.ty);
            ty = found;
        }
        Some(Spot {
            var,
            root,
            path,
            types,
            held,
            place,
        })
    }

    /// How a register holds what is there.
    pub(in crate::lower) fn ty(&self) -> TyRef {
        // The variable's own is always there.
        self.held.last().copied().unwrap_or(self.held[0])
    }

    /// Reads what is at each step, from a register with the variable's value on.
    /// All of it borrows from that. `count` says how many steps are gone.
    fn along(&self, cx: &mut Cx<'_, '_, '_>, root: Reg, count: usize) -> Vec<Reg> {
        let mut regs = vec![root];
        let mut at = root;
        for (n, step) in self.path[..count].iter().enumerate() {
            let object = at;
            at = cx.part_of(object, self.held[n + 1]);
            let dst = at;
            match *step {
                Step::Field(field) => cx.emit(Inst::FieldGet { dst, object, field }),
                Step::Index { at: index, proved } => cx.emit_at(
                    self.place.span,
                    Inst::ListGet {
                        dst,
                        list: object,
                        index,
                        proved,
                    },
                ),
                Step::Key(key) => cx.emit(Inst::MapGet {
                    dst,
                    map: object,
                    key,
                }),
                // No path is made with one here.
                Step::Case(_) => {}
            }
            regs.push(at);
        }
        regs
    }

    /// Reads the place.
    pub(in crate::lower) fn read(&self, cx: &mut Cx<'_, '_, '_>) -> Reg {
        let regs = self.along(cx, self.root, self.path.len());
        regs.last().copied().unwrap_or(self.root)
    }

    /// The conditions that a change here can break, of the values around it, each
    /// with how many steps lead to that value: the innermost first.
    fn around<'t>(&self, cx: &Cx<'_, '_, 't>) -> Vec<(usize, &'t Condition)> {
        let types = &cx.whole.calls.program().types;
        let mut found = Vec::new();
        for (n, step) in self.path.iter().enumerate().rev() {
            let conditions = types.conditions(self.types[n]);
            found.extend(
                conditions
                    .filter(|condition| match step {
                        Step::Field(_) => matches!(condition, Condition::Invariant(_)),
                        // The entry may be new.
                        Step::Key(_) => matches!(condition, Condition::Count { .. }),
                        Step::Index { .. } | Step::Case(_) => false,
                    })
                    .map(|condition| (n, condition)),
            );
        }
        found
    }

    /// Whether the place is an optional field.
    fn is_optional(&self, cx: &Cx<'_, '_, '_>) -> bool {
        let Some(Step::Field(field)) = self.path.last() else {
            return false;
        };
        let object = self.held[self.path.len() - 1].ty;
        let fields = cx.whole.image.types().fields(object);
        fields.get(field.index()).is_some_and(|f| f.optional)
    }

    /// Changes the place, and checks what is around it. The value fits the type of
    /// the place.
    pub(in crate::lower) fn change(
        &self,
        cx: &mut Cx<'_, '_, '_>,
        new: New,
        change: Change,
        span: Span,
    ) {
        if self.path.is_empty() {
            match new {
                New::Value(value) | New::Maybe(value) => replace(cx, self.root, value),
                New::Absent => {
                    cx.defect("a variable that gets nothing");
                }
            }
            return;
        }
        let around = self.around(cx);
        let is_apart = !around.is_empty() && cx.state.facts.outlives(self.var, change);
        let root = if is_apart {
            cx.retained(self.root)
        } else {
            self.root
        };
        let path = List::of(&self.path);
        match new {
            New::Value(value) => {
                let value = cx.take(value);
                cx.emit_at(span, Inst::Store { root, path, value });
            }
            New::Absent => cx.emit_at(span, Inst::SetAbsent { root, path }),
            New::Maybe(value) => {
                let (some, none, join) = (cx.func.block(), cx.func.block(), cx.func.block());
                let is_temporary = cx.is_temporary(value);
                let is = null_test(cx, value);
                cx.branch(is, none, some);
                cx.func.start(some);
                let part = if is_temporary {
                    let ty = cx.type_of_reg(value).not_null();
                    let (src, dst) = cx.follow(value, ty);
                    cx.emit_at(span, Inst::FromNullable { dst, src });
                    dst
                } else {
                    let part = unwrapped(cx, value, span);
                    cx.take(part)
                };
                cx.emit_at(
                    span,
                    Inst::Store {
                        root,
                        path,
                        value: part,
                    },
                );
                cx.jump(join);
                cx.func.start(none);
                if is_temporary {
                    cx.emit(Inst::Release { value });
                }
                cx.emit_at(span, Inst::SetAbsent { root, path });
                cx.jump(join);
                cx.func.start(join);
            }
        }
        if let Some(&(deepest, _)) = around.first() {
            let regs = self.along(cx, root, deepest);
            for (n, condition) in around {
                checked_by(cx, regs[n], self.types[n], condition, span);
            }
        }
        if is_apart {
            cx.emit(Inst::Release { value: self.root });
            cx.emit(Inst::Move {
                dst: self.root,
                src: root,
            });
        }
    }
}

/// Gives a variable another value.
fn replace(cx: &mut Cx<'_, '_, '_>, root: Reg, value: Reg) {
    if value == root {
        return;
    }
    let ty = cx.type_of_reg(root);
    let src = cx.take(value);
    if cx.is_counted(ty) {
        cx.emit(Inst::Release { value: root });
        cx.emit(Inst::Move { dst: root, src });
    } else {
        cx.emit(Inst::Copy { dst: root, src });
    }
}

pub(in crate::lower) async fn assign<'p>(
    f: Fx<'_, '_, '_, '_, 'p>,
    span: Span,
    place: &'p Place,
    op: Option<BinaryOp>,
    value: ExprId,
) -> Value {
    let mark = f.cx().mark();
    match op {
        None => plain(f, span, place, value).await,
        Some(op) => with(f, span, place, op, value).await,
    }?;
    f.cx().settle(mark);
    None
}

async fn plain<'p>(
    f: Fx<'_, '_, '_, '_, 'p>,
    span: Span,
    place: &'p Place,
    value: ExprId,
) -> Option<()> {
    let exprs = indexes(place);
    let first = exprs.first().copied().unwrap_or(value);
    let given = f.until(&exprs, value).await;
    let is_optional = {
        let mut cx = f.cx();
        let cx = &mut **cx;
        // The numbers do not matter for the question.
        let zeros = vec![Reg(0); exprs.len()];
        Spot::of(cx, place, &zeros)?.is_optional(cx)
    };
    // A value that is known to be there needs no test for `null`.
    let inner = match &f.body().expr(value).kind {
        ExprKind::Convert {
            operand,
            conversion: Conversion::Nullable,
        } if is_optional => *operand,
        _ => value,
    };
    let new = if is_optional && is_null_literal(f.body(), inner) {
        New::Absent
    } else {
        let value = f.value(inner).await?;
        let cx = f.cx();
        if is_optional && cx.is_null(inner) {
            // A name for `null`, or something that ends with it.
            New::Absent
        } else if is_optional && cx.type_of_reg(value).nullable {
            New::Maybe(value)
        } else {
            New::Value(value)
        }
    };
    let given = given?;
    let mut cx = f.cx();
    let cx = &mut **cx;
    let spot = Spot::of(cx, place, &given)?;
    let change = cx.state.facts.assignment(first);
    spot.change(cx, new, change, span);
    Some(())
}

/// `p op= e`.
async fn with<'p>(
    f: Fx<'_, '_, '_, '_, 'p>,
    span: Span,
    place: &'p Place,
    op: BinaryOp,
    value: ExprId,
) -> Option<()> {
    let exprs = indexes(place);
    let first = exprs.first().copied().unwrap_or(value);
    let given = f.until(&exprs, value).await;
    let (spot, old) = {
        let mut cx = f.cx();
        let cx = &mut **cx;
        let spot = Spot::of(cx, place, &given?)?;
        let old = spot.read(cx);
        let facts = &cx.state.facts;
        let is_changed = facts.is_changed(spot.var, facts.during(value));
        let old = if is_changed { cx.apart(old) } else { old };
        (spot, old)
    };
    let by = f.value(value).await?;
    let mut cx = f.cx();
    let cx = &mut **cx;
    let change = cx.state.facts.assignment(first);
    let ty = place.ty();
    // The text or list of a variable grows where it is, if nobody else can want
    // the old one.
    let is_moved = old == spot.root
        && cx.is_counted(cx.type_of_reg(old))
        && cx.var_of(by) != Some(spot.var)
        && !cx.state.facts.outlives(spot.var, change);
    if is_moved {
        let dst = cx.owned(cx.type_of_reg(old));
        cx.emit_at(
            span,
            Inst::Concat {
                dst,
                left: Use::take(old),
                right: by,
            },
        );
        checked(cx, dst, ty, span);
        cx.emit(Inst::Move { dst: old, src: dst });
        return Some(());
    }
    let new = apply(cx, cx.mark(), op, (old, by), ty, span)?;
    checked(cx, new, ty, span);
    spot.change(cx, New::Value(new), change, span);
    Some(())
}
