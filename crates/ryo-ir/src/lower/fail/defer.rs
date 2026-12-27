//! `defer` (§9.6).
//!
//! What is deferred belongs to the function or lambda, and runs when that is left,
//! whatever way. A failure comes to the handlers, the inner ones first. All other
//! ways lead through the chain of blocks that ends what is full
//! ([`crate::lower::flow::exits`]). So each `defer` stands for two things: a
//! handler, and an entry of the stack of what is full.
//!
//! # A direct one
//!
//! A `defer` that is a statement of the outermost block is registered once, and
//! all that it names is there as long as the function. It is code over registers:
//!
//! ```text
//! // without a failure             // the handler
//! N: e                             H: f = the failure
//!    the chain goes on                e            // fails to J
//!                                  Z: rethrow f    // to the handler before it
//!                                  J: f = join_failures f, g
//!                                     jump Z
//! ```
//!
//! What is behind it in the function fails to `H`, and `N` is what the chain goes
//! to. Both are written where the `defer` stands. What fails in `N` goes to the
//! handler before it, which runs all that was registered earlier.
//!
//! # A deep one
//!
//! Any other `defer` may be registered a hundred times or never. So before the
//! statement of the outermost block in which it stands, a list is made, with its
//! handler, and to register is to append an entry. It has to be there that early:
//! a handler goes on to one that was made before it, so what runs behind a `catch`
//! in the statement must exist before that `catch` does. The list has one type of
//! entry for each `defer` in the statement, with the values of the names that the
//! deferred code uses and that may be gone by then ([`super::plan`]).
//!
//! What runs the entries is a loop, from the last to the first. It counts down
//! *before* it runs one. So where an entry fails without a failure before it, the
//! handler of the list takes that one and goes on with the rest. The loop asks for
//! signals and holds them back: the work that is left is as long as the list.
//!
//! # A variable
//!
//! A name that never changes gives its value to the entry. A `var` has the value
//! that it has when its scope ends (§9.6(3)), so its entries have a place in a list
//! that is made beside theirs, one list for each such `var`, with an item for each
//! run of its scope. The value goes there at the one moment when the scope ends,
//! whatever ends it: the variable is an entry of the stack of what is full
//! ([`Held::Kept`]), and has a handler that stores it and goes on. Until then
//! nobody else holds the value, so that `xs[i] = v` changes it in place. Deferred
//! code that only reads the variable borrows it from the list. Code that changes it
//! takes it out, and puts it back by the same means, so that the entries that were
//! registered earlier see the change, even if it fails after that.
//!
//! # `defer` in deferred code
//!
//! *Interim:* a deferred expression is a body of its own. What is registered in it
//! runs as soon as it has ended, however it ends, and before what was registered
//! earlier. Nobody wants a value of it, so all its ways out can be one: it has a
//! register for its failure that begins with none, each handler joins what it gets
//! to that and jumps to the one copy of its code, and where all has run, the
//! failure goes on if there is one. Two copies in each level would be 2ⁿ of them.
//!
//! # Failures (§9.6(5))
//!
//! `join_failures` does all of it, given the earlier one first. *Interim:* a signal
//! goes on before an error or a fault, whichever came first.
//!
//! *Interim:* what is written here beside the deferred code, such as lists and
//! stores, has the position of the statement that it is for.
//!
//! ## Alternatives rejected
//!
//! - **One copy for all exits of a function**: where it is left without a failure
//!   the result is full, and where it fails there is none, so a register for
//!   whether there is one would have to be asked wherever it is released.
//! - **A closure for each entry**, in one list for the function: a call for each,
//!   and what is deferred could not read the variables of the function.
//! - **A flag for a `defer` in a branch**, in place of a list: an `if` is short to
//!   write so, but in the operand of a `catch` in the branch it would need the
//!   list in any case. Two forms are enough.
//! - **A store at each change of a variable**: a second holder, which makes each
//!   change of a list a copy of it.
//! - **One list for the variables of a scope**: its items would need a type with a
//!   case for each scope, and an entry would read through that.

use super::plan::Plan;
use crate::lir::func::HandlerKind;
use crate::lir::id::{BlockId, FieldId, HandlerId, Reg, TypeId};
use crate::lir::inst::Inst;
use crate::lir::operand::{CheckMode, FieldInit, Step};
use crate::lir::reg::{RegType, Use};
use crate::lir::ty::{FieldDecl, Kind, TyRef};
use crate::lir::wire::List;
use crate::lower::expr::Mark;
use crate::lower::expr::frame::{Held, Kept};
use crate::lower::expr::work::Fx;
use crate::lower::flow::exits::{RETURN, go};
use crate::lower::flow::pattern::as_type;
use crate::lower::{Cx, Value};
use ryo_base::Span;
use ryo_sema::hir::{ExprId, ExprKind, LocalId, Node, StmtId, StmtKind};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// What the deferred code of a function needs while the function is lowered.
/// It is empty until the function begins, and only this module looks into it.
#[derive(Debug, Default)]
pub struct Defers {
    /// Where they stand; `None` if there are none.
    plan: Option<Rc<Plan>>,
    /// The deferred expression that is lowered, if it is a body.
    own: Option<Own>,
    /// For each deep one, the entries that it adds to, once they are there.
    entries: HashMap<StmtId, (Rc<Entries>, usize)>,
    /// For each variable that has a list for its values, the list.
    lists: HashMap<LocalId, Reg>,
    /// For each of them, the place of its item in this run of its scope.
    places: HashMap<LocalId, Reg>,
    /// The types of the entries of an item, which are the same in both copies.
    types: HashMap<Node, Rc<EntryTypes>>,
}

/// How a deferred expression ends that is a body of its own.
#[derive(Debug, Clone, Copy)]
struct Own {
    /// Its failure, or none.
    failure: Reg,
    /// What is full when all in it has run.
    base: Mark,
    /// Where it goes on then.
    done: BlockId,
}

/// The entries of one item of a body.
#[derive(Debug)]
struct Entries {
    types: Rc<EntryTypes>,
    /// The `defer`s that add one.
    defers: Vec<StmtId>,
    list: Reg,
    /// How many are left.
    count: Reg,
    span: Span,
}

/// The types of entries.
#[derive(Debug)]
struct EntryTypes {
    list: TypeId,
    entry: TypeId,
    /// That of each `defer`, with the names that it has a field for.
    cases: Vec<(TypeId, Vec<Field>)>,
}

/// A field of an entry.
#[derive(Debug, Clone, Copy)]
enum Field {
    /// The value of a name.
    Value(LocalId),
    /// The place of the value of a variable, in its list.
    Place(LocalId),
}

/// What runs when a body is left.
#[derive(Debug, Clone)]
enum Deferred {
    /// An expression.
    Direct(ExprId),
    /// All that is in a list.
    Deep(Rc<Entries>),
}

impl Defers {
    /// Whether the function defers anything.
    pub(in crate::lower) fn has_any(&self) -> bool {
        self.plan.is_some()
    }
}

/// Prepares for the `defer`s in the function whose body is this expression, and
/// does nothing if it has none.
pub(in crate::lower) fn begin(cx: &mut Cx<'_, '_, '_>, root: ExprId) {
    if cx.state.facts.has_defer(root) {
        let plan = Plan::of(cx.body, root);
        cx.defers.plan = (!plan.is_empty()).then(|| Rc::new(plan));
    }
}

/// The value of the body of a function, or of a deferred expression that is one.
/// If it is a block, its names stay.
pub(in crate::lower) async fn body(f: Fx<'_, '_, '_, '_, '_>, root: ExprId) -> Value {
    before(f, Node::Expr(root)).await;
    f.value(root).await
}

/// Prepares for the deep `defer`s in a statement or the value of the outermost
/// block of a body, or in a body that is no block. It is called before that is
/// lowered.
pub(in crate::lower) async fn before(f: Fx<'_, '_, '_, '_, '_>, item: Node) {
    let Some(plan) = f.cx().defers.plan.clone() else {
        return;
    };
    let Some(defers) = plan.deep.get(&item) else {
        return;
    };
    let entries = {
        let mut cx = f.cx();
        let cx = &mut **cx;
        let span = cx.body.span_of(item);
        cx.at(span);
        let types = cx.types_of_entries(&plan, item, defers);
        // Each time anew: the code may be here twice.
        let mut known = HashSet::new();
        for (_, fields) in &types.cases {
            for field in fields {
                if let Field::Place(local) = *field
                    && known.insert(local)
                {
                    let ty = cx.ty(cx.body.local(local).ty);
                    let Some(ty) = ty.map(|ty| cx.kept_as(ty)) else {
                        continue;
                    };
                    let list = cx.whole.list_of(ty);
                    let list = cx.empty_list(list);
                    cx.defers.lists.insert(local, list);
                }
            }
        }
        let list = cx.empty_list(types.list);
        let count = cx.plain(TypeId::INT);
        let zero = cx.int(0);
        cx.emit(Inst::Copy {
            dst: count,
            src: zero,
        });
        let entries = Rc::new(Entries {
            types,
            defers: defers.clone(),
            list,
            count,
            span,
        });
        for (n, &defer) in defers.iter().enumerate() {
            let place = (Rc::clone(&entries), n);
            cx.defers.entries.insert(defer, place);
        }
        entries
    };
    let span = entries.span;
    arrange(f, Deferred::Deep(entries), span).await;
}

/// Lowers [`StmtKind::Defer`].
pub(in crate::lower) async fn defer(
    f: Fx<'_, '_, '_, '_, '_>,
    stmt: StmtId,
    expr: ExprId,
) -> Value {
    let span = f.body().stmt(stmt).span;
    let deep = f.cx().defers.entries.get(&stmt).cloned();
    match deep {
        Some((entries, case)) => f.cx().register(&entries, case, span),
        None => arrange(f, Deferred::Direct(expr), span).await,
    }
    None
}

/// Says that a variable has its first value. If deferred code that may outlive its
/// scope names it, its value is kept for that, whatever ends the scope.
pub(in crate::lower) fn keep(cx: &mut Cx<'_, '_, '_>, local: LocalId, own: Reg, span: Span) {
    let Some(&list) = cx.defers.lists.get(&local) else {
        return;
    };
    let at = cx.plain(TypeId::INT);
    let (dst, value) = (at, list);
    cx.emit(Inst::Len { dst, value });
    let ty = cx.type_of_reg(own);
    // The value itself comes there later. A count would be a second holder.
    let value = if cx.is_counted(ty) {
        let null = cx.null(ty);
        cx.take(null)
    } else {
        own
    };
    cx.emit_at(span, Inst::ListAppend { list, value });
    cx.defers.places.insert(local, at);
    cx.keep_for_entries(Kept {
        own,
        list,
        at,
        span,
    });
}

/// Writes what runs something where the body is left, and lets it be registered
/// from here on.
async fn arrange(f: Fx<'_, '_, '_, '_, '_>, what: Deferred, span: Span) {
    let (on, around, own) = {
        let mut cx = f.cx();
        let on = cx.func.block();
        cx.jump(on);
        (on, cx.handler, cx.defers.own)
    };
    let (handler, runs, base, end) = match own {
        Some(own) => {
            let (handler, runs) = once(f, &what, own, around, span).await;
            (handler, runs, own.base, own.done)
        }
        None => {
            let handler = failing(f, &what, around, span).await;
            let known = f.cx().whole.missing.len();
            let runs = f.cx().func.block();
            match &what {
                Deferred::Direct(expr) => {
                    f.cx().func.start(runs);
                    run(f, *expr, span).await;
                }
                Deferred::Deep(entries) => {
                    f.cx().guard(Some(handler));
                    run_all(f, entries, runs).await;
                }
            }
            let mut cx = f.cx();
            // The other copy has noted the same.
            cx.whole.missing.truncate(known);
            (handler, runs, Mark(None), cx.end())
        }
    };
    let mut cx = f.cx();
    let cx = &mut **cx;
    // All of it has run, and what is below ends now.
    cx.guard(around);
    go(cx, RETURN, base, end);
    cx.func.start(on);
    cx.push(Held::Deferred, around);
    if let Some(slot) = cx.state.slots.last_mut() {
        slot.exits[RETURN] = Some((runs, end));
    }
    cx.guard(Some(handler));
}

/// The copy for the exits with a failure, which its handler begins. Afterwards the
/// failure goes on.
async fn failing(
    f: Fx<'_, '_, '_, '_, '_>,
    what: &Deferred,
    around: Option<HandlerId>,
    span: Span,
) -> HandlerId {
    let (mark, handler, failure, next) = {
        let mut cx = f.cx();
        let cx = &mut **cx;
        let (entry, next) = (cx.func.block(), cx.func.block());
        let failure = cx.owned(RegType::Failure);
        let kind = HandlerKind::Cleanup;
        let handler = cx.func.handler(kind, entry, failure, around);
        let joins = cx.joins(failure, next, around);
        cx.func.start(entry);
        let mark = cx.mark();
        cx.keep(failure);
        cx.guard(Some(joins));
        (mark, handler, failure, next)
    };
    match what {
        Deferred::Direct(expr) => {
            run(f, *expr, span).await;
            let mut cx = f.cx();
            cx.jump(next);
            cx.func.start(next);
        }
        Deferred::Deep(entries) => {
            f.cx().jump(next);
            run_all(f, entries, next).await;
        }
    }
    let mut cx = f.cx();
    cx.guard(around);
    cx.emit_at(span, Inst::Rethrow { failure });
    cx.forget_down_to(mark);
    handler
}

/// The one copy in a deferred expression that is a body, whose handler goes there
/// as well.
async fn once(
    f: Fx<'_, '_, '_, '_, '_>,
    what: &Deferred,
    own: Own,
    around: Option<HandlerId>,
    span: Span,
) -> (HandlerId, BlockId) {
    let runs = f.cx().func.block();
    let handler = f.cx().joins(own.failure, runs, around);
    match what {
        Deferred::Direct(expr) => {
            f.cx().func.start(runs);
            run(f, *expr, span).await;
        }
        Deferred::Deep(entries) => {
            f.cx().guard(Some(handler));
            run_all(f, entries, runs).await;
        }
    }
    (handler, runs)
}

/// Runs a deferred expression.
async fn run(f: Fx<'_, '_, '_, '_, '_>, expr: ExprId, span: Span) {
    let is_body = |plan: &Rc<Plan>| plan.bodies.contains(&expr);
    if !f.cx().defers.plan.as_ref().is_some_and(is_body) {
        f.unused(expr).await;
        return;
    }
    let (mark, around, own, outer, whole) = {
        let mut cx = f.cx();
        let cx = &mut **cx;
        let (mark, around) = (cx.mark(), cx.handler);
        let failure = cx.owned(RegType::Failure);
        cx.emit(Inst::NoFailure { dst: failure });
        cx.keep(failure);
        let (on, done) = (cx.func.block(), cx.func.block());
        cx.jump(on);
        let handler = cx.joins(failure, done, around);
        cx.func.start(on);
        cx.guard(Some(handler));
        let own = Own {
            failure,
            base: cx.mark(),
            done,
        };
        let is_block = matches!(cx.body.expr(expr).kind, ExprKind::Block(_));
        let whole = std::mem::replace(&mut cx.state.whole, is_block.then_some(expr));
        let outer = cx.defers.own.replace(own);
        (mark, around, own, outer, whole)
    };
    f.whole(expr).await;
    let mut cx = f.cx();
    let cx = &mut **cx;
    // What the value is goes with the names.
    go(cx, RETURN, own.base, own.done);
    cx.forget_down_to(own.base);
    (cx.defers.own, cx.state.whole) = (outer, whole);
    cx.guard(around);
    cx.func.start(own.done);
    let failure = own.failure;
    let class = cx.plain(TypeId::INT);
    let dst = class;
    cx.emit(Inst::FailureKind { dst, failure });
    let (none, some) = (cx.func.block(), cx.func.block());
    cx.if_zero(class, none, some);
    cx.func.start(some);
    cx.emit_at(span, Inst::Rethrow { failure });
    cx.func.start(none);
    cx.settle(mark);
}

/// Runs all that is in a list, the last first, from this block on. It is the one
/// that the handler of the list goes back to if there is a failure to join. The
/// code goes on where none is left.
///
/// Whether one is left is asked once more behind an entry. If the end of the loop
/// went back to `head`, what it reads would be known only once all in the loop is,
/// and the builder would look at a list in a list once more for each one around it.
async fn run_all(f: Fx<'_, '_, '_, '_, '_>, entries: &Entries, head: BlockId) {
    let Entries {
        types,
        defers,
        list,
        count,
        span,
    } = entries;
    let (list, count, span) = (*list, *count, *span);
    let (entry, ways, again, done) = {
        let mut cx = f.cx();
        let cx = &mut **cx;
        cx.func.start(head);
        let (again, done, next) = (cx.func.block(), cx.func.block(), cx.func.block());
        cx.if_zero(count, done, next);
        cx.func.start(again);
        cx.if_zero(count, done, next);
        cx.func.start(next);
        let mode = CheckMode::Hold;
        cx.emit_at(span, Inst::SignalCheck { mode });
        let (one, left) = (cx.int(1), cx.plain(TypeId::INT));
        let (dst, a, b) = (left, count, one);
        cx.emit_at(span, Inst::IntSub { dst, a, b });
        let (dst, src) = (count, left);
        cx.emit(Inst::Copy { dst, src });
        let entry = cx.part_of(list, types.entry);
        let get = Inst::ListGet {
            dst: entry,
            list,
            index: count,
            proved: false,
        };
        cx.emit_at(span, get);
        let mut ways = Vec::with_capacity(defers.len());
        if defers.len() > 1 {
            ways.extend(defers.iter().map(|_| cx.func.block()));
            let value = cx.plain(TypeId::INT);
            cx.emit(Inst::CaseIndex {
                dst: value,
                value: entry,
            });
            let last = ways.len() - 1;
            cx.emit(Inst::Switch {
                value,
                targets: List::of(&ways[..last]),
                otherwise: ways[last],
            });
        }
        (entry, ways, again, done)
    };
    for (n, (&defer, (ty, fields))) in defers.iter().zip(&types.cases).enumerate() {
        let StmtKind::Defer(expr) = f.body().stmt(defer).kind else {
            continue;
        };
        let mark = f.cx().mark();
        {
            let mut cx = f.cx();
            let cx = &mut **cx;
            let object = match ways.get(n) {
                Some(&way) => {
                    cx.func.start(way);
                    if fields.is_empty() {
                        entry
                    } else {
                        as_type(cx, entry, *ty, span)
                    }
                }
                None => entry,
            };
            let span = cx.body.stmt(defer).span;
            for (&field, place) in fields.iter().zip((0..).map(FieldId)) {
                let value = cx.field_of(object, place);
                match field {
                    Field::Value(local) => {
                        cx.hold(value);
                        cx.locals.insert(local, value);
                    }
                    Field::Place(local) => cx.name_kept(local, value, expr, span),
                }
            }
        }
        run(f, expr, f.body().stmt(defer).span).await;
        let mut cx = f.cx();
        cx.settle(mark);
        cx.jump(again);
    }
    f.cx().func.start(done);
}

impl Cx<'_, '_, '_> {
    /// Makes a handler that joins what it gets to a failure, and goes on in a
    /// block. The caller starts another one.
    fn joins(&mut self, failure: Reg, next: BlockId, around: Option<HandlerId>) -> HandlerId {
        let entry = self.func.block();
        let later = self.owned(RegType::Failure);
        let kind = HandlerKind::Cleanup;
        let handler = self.func.handler(kind, entry, later, around);
        self.func.start(entry);
        self.emit(Inst::JoinFailures {
            dst: failure,
            earlier: failure,
            later,
        });
        self.jump(next);
        handler
    }

    fn if_zero(&mut self, value: Reg, then: BlockId, otherwise: BlockId) {
        let zero = self.int(0);
        let dst = self.plain(TypeId::BOOL);
        let (a, b) = (value, zero);
        self.emit(Inst::Eq { dst, a, b });
        self.branch(dst, then, otherwise);
    }

    fn empty_list(&mut self, ty: TypeId) -> Reg {
        let dst = self.owned(ty);
        let items = List::EMPTY;
        self.emit(Inst::NewList { dst, items });
        self.keep(dst);
        dst
    }

    /// The type of the item for a variable: `null` is there until its scope ends,
    /// if its value has a count.
    fn kept_as(&self, ty: TyRef) -> TyRef {
        if self.is_counted(ty) {
            ty.or_null()
        } else {
            ty
        }
    }

    /// Puts the variable on the stack of what is full, so that its value goes into
    /// its item, and lets a failure come by there.
    fn keep_for_entries(&mut self, kept: Kept) {
        let around = self.handler;
        let (entry, on) = (self.func.block(), self.func.block());
        let failure = self.owned(RegType::Failure);
        let kind = HandlerKind::Cleanup;
        let handler = self.func.handler(kind, entry, failure, around);
        self.jump(on);
        self.func.start(entry);
        self.store_kept(kept);
        self.emit_at(kept.span, Inst::Rethrow { failure });
        self.func.start(on);
        self.push_kept(kept, around);
        self.guard(Some(handler));
    }

    /// Lets a name stand for the item of a variable, in the expression that was
    /// deferred. One that changes the variable has it in a register, and puts it
    /// back.
    fn name_kept(&mut self, local: LocalId, at: Reg, expr: ExprId, span: Span) {
        let ty = self.ty(self.body.local(local).ty);
        let (Some(ty), Some(&list)) = (ty, self.defers.lists.get(&local)) else {
            self.defect("a variable that has no list");
            return;
        };
        let item = self.kept_as(ty);
        let facts = &self.state.facts;
        let is_changed = facts.is_changed(local, facts.during(expr));
        let is_counted = self.is_counted(ty);
        let get = |dst| Inst::ListGet {
            dst,
            list,
            index: at,
            proved: false,
        };
        if !is_changed {
            let found = self.part_of(list, item);
            self.emit_at(span, get(found));
            let value = if item == ty {
                found
            } else {
                let dst = self.part_of(list, ty);
                let src = Use::read(found);
                self.emit(Inst::FromNullable { dst, src });
                dst
            };
            self.hold(value);
            self.locals.insert(local, value);
            return;
        }
        let own = self.fresh(ty);
        if is_counted {
            let null = self.null(ty);
            let null = self.take(null);
            let found = if item == ty { own } else { self.owned(item) };
            let step = [Step::Index { at, proved: false }];
            let exchange = Inst::Exchange {
                dst: found,
                root: list,
                path: List::of(&step),
                value: null,
            };
            self.emit_at(span, exchange);
            if found != own {
                let (dst, src) = (own, Use::take(found));
                self.emit(Inst::FromNullable { dst, src });
            }
        } else {
            self.emit_at(span, get(own));
        }
        self.keep(own);
        self.name(local, own);
        self.vary(own, local);
        self.keep_for_entries(Kept {
            own,
            list,
            at,
            span,
        });
    }

    /// Adds an entry.
    fn register(&mut self, entries: &Entries, case: usize, span: Span) {
        let mark = self.mark();
        let (ty, fields) = &entries.types.cases[case];
        let mut inits = Vec::with_capacity(fields.len());
        for field in fields {
            let value = match field {
                Field::Value(local) => self.locals.get(local),
                Field::Place(local) => self.defers.places.get(local),
            };
            let Some(&value) = value else {
                // Nothing comes here, or something is not lowered yet.
                self.nothing();
                return;
            };
            inits.push(FieldInit::Value(self.take(value)));
        }
        let value = self.owned(*ty);
        self.emit(Inst::NewObject {
            dst: value,
            ty: *ty,
            fields: List::of(&inits),
        });
        let list = entries.list;
        self.emit_at(span, Inst::ListAppend { list, value });
        self.settle(mark);
        let (dst, value) = (entries.count, list);
        self.emit(Inst::Len { dst, value });
    }

    /// The types of the entries of an item.
    fn types_of_entries(&mut self, plan: &Plan, item: Node, defers: &[StmtId]) -> Rc<EntryTypes> {
        if let Some(known) = self.defers.types.get(&item) {
            return Rc::clone(known);
        }
        let name = self.whole.name_of_unit(self.body, self.lambda);
        let name = format!("{name}.deferred{}", self.defers.types.len());
        let parent = self.whole.image.reserve_type();
        let mut cases = Vec::with_capacity(defers.len());
        for (index, defer) in (0..).zip(defers) {
            let mut fields = Vec::new();
            let mut decls = Vec::new();
            for &local in plan.uses.get(defer).into_iter().flatten() {
                let node = self.body.local(local);
                let Some(ty) = self.ty(node.ty) else {
                    continue;
                };
                let (field, ty) = if self.state.facts.is_ever_changed(local) {
                    (Field::Place(local), TypeId::INT.into())
                } else {
                    (Field::Value(local), ty)
                };
                let types = &self.whole.calls.program().types;
                decls.push(FieldDecl::new(types.text(node.name), ty));
                fields.push(field);
            }
            let kind = Kind::Case {
                parent,
                index,
                fields: decls.into(),
            };
            let case = self.whole.image.add_type(format!("{name}.{index}"), kind);
            cases.push((case, fields));
        }
        let all = cases.iter().map(|&(case, _)| case).collect();
        self.whole
            .image
            .define_type(parent, name, Kind::Enum { cases: all });
        let entry = match cases[..] {
            [(case, _)] => case,
            _ => parent,
        };
        let types = Rc::new(EntryTypes {
            list: self.whole.list_of(entry.into()),
            entry,
            cases,
        });
        self.defers.types.insert(item, Rc::clone(&types));
        types
    }
}
