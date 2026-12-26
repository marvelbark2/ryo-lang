//! Calls whose value is thrown away and that do nothing else (§7.2(4)).
//!
//! Which values nothing uses is what [the notes on them](crate::hir) say, and
//! what a call does is what its own acts say. Its arguments are calls of their
//! own, if they are any: `f(save())` as a statement is refused for `f`, however
//! useful `save` is.
//!
//! The rule looks for what is *not* there, so it says nothing where something
//! is not known. That is so for a call that lacks a body. While something in the
//! program was refused, it is so too for one that may run any function of a
//! type, itself or by what it calls: what was refused may have been one.

use super::known::{Named, lacks_body, named_functions, run_any_of_a_type};
use super::sums::{Adds, Sum, Sums};
use crate::calls::{Act, Calls, Doer, Gaps, Unit};
use crate::hir::{
    ArgValue, BodyId, Call, CallForm, Callee, Conversion, DefKind, ExprId, ExprKind, Handler, Node,
    Slots, StmtKind, Subject, WalkEvent,
};
use crate::ty::Ty;
use rustc_hash::FxHashSet;
use ryo_base::{Diagnostic, codes};

/// The expressions of a body and its lambdas whose value nothing uses, and
/// inwards those that would have yielded it.
fn unused(calls: &Calls<'_>, id: BodyId) -> Vec<ExprId> {
    let body = calls.program().body(id);
    let mut unused: FxHashSet<ExprId> = FxHashSet::default();
    let mut found = Vec::new();
    if body.result == Ty::VOID {
        unused.insert(body.root);
    }
    for event in body.walk() {
        // What is around a node is entered before it.
        match event {
            WalkEvent::Enter(Node::Lambda(lambda)) => {
                let lambda = body.lambda(lambda);
                if lambda.result == Ty::VOID {
                    // A discarded value stands in a conversion. That of the
                    // call that `on E => f` stands for is no lambda's: nobody
                    // wrote it.
                    let value = match &body.expr(lambda.body).kind {
                        ExprKind::Convert {
                            operand,
                            conversion: Conversion::Discard,
                        } => *operand,
                        _ => lambda.body,
                    };
                    unused.insert(value);
                }
            }
            WalkEvent::Enter(Node::Stmt(stmt)) => match &body.stmt(stmt).kind {
                StmtKind::Expr(expr) | StmtKind::Defer(expr) => {
                    unused.insert(*expr);
                }
                StmtKind::While { body, .. } => {
                    unused.insert(*body);
                }
                StmtKind::Let { .. }
                | StmtKind::Var { .. }
                | StmtKind::Assign { .. }
                | StmtKind::Return(_)
                | StmtKind::Break
                | StmtKind::Continue
                | StmtKind::Require { .. }
                | StmtKind::Parallel(_) => {}
            },
            WalkEvent::Enter(Node::Expr(expr)) => {
                let kind = &body.expr(expr).kind;
                if let ExprKind::For {
                    body,
                    yields: false,
                    ..
                } = kind
                {
                    unused.insert(*body);
                }
                if !unused.contains(&expr) {
                    continue;
                }
                found.push(expr);
                match kind {
                    ExprKind::Block(block) => unused.extend(block.value),
                    ExprKind::If {
                        then, otherwise, ..
                    } => {
                        unused.insert(*then);
                        unused.extend(*otherwise);
                    }
                    ExprKind::Match { arms, .. } => unused.extend(arms.iter().map(|arm| arm.body)),
                    ExprKind::Catch { operand, handler } => {
                        unused.insert(*operand);
                        match handler {
                            Handler::All { body, .. } => {
                                unused.insert(*body);
                            }
                            Handler::Arms(arms) => unused.extend(arms.iter().map(|arm| arm.body)),
                        }
                    }
                    ExprKind::Safe { access, .. } => {
                        unused.insert(*access);
                    }
                    // These yield a value of their own making.
                    ExprKind::Literal(_)
                    | ExprKind::Template(_)
                    | ExprKind::Local(_)
                    | ExprKind::Name(_)
                    | ExprKind::OwnField(_)
                    | ExprKind::Unary { .. }
                    | ExprKind::Binary { .. }
                    | ExprKind::Logic { .. }
                    | ExprKind::In { .. }
                    | ExprKind::Is { .. }
                    | ExprKind::Throw(_)
                    | ExprKind::Field { .. }
                    | ExprKind::Index { .. }
                    | ExprKind::Call(_)
                    | ExprKind::Update { .. }
                    | ExprKind::Operation { .. }
                    | ExprKind::Relation { .. }
                    | ExprKind::Project { .. }
                    | ExprKind::Record { .. }
                    | ExprKind::List(_)
                    | ExprKind::Map(_)
                    | ExprKind::For { .. }
                    | ExprKind::Lambda(_)
                    | ExprKind::Element(_)
                    | ExprKind::Fragment(_)
                    | ExprKind::Convert { .. }
                    | ExprKind::Narrow(_)
                    | ExprKind::ResultConversion(_)
                    | ExprKind::Link { .. }
                    | ExprKind::Error(_) => {}
                }
            }
            WalkEvent::Enter(Node::Pat(_)) | WalkEvent::Leave(_) => {}
        }
    }
    found
}

/// Whether it is a call that yields a value, and nothing is wrong in what it is
/// given. A member that is read without parentheses is no call.
fn is_call(calls: &Calls<'_>, id: BodyId, expr: ExprId) -> bool {
    let body = calls.program().body(id);
    let types = &calls.program().types;
    let expr = body.expr(expr);
    let args = match &expr.kind {
        ExprKind::Operation { subject, args, .. } if *subject != Subject::Markup => args,
        ExprKind::Call(call) | ExprKind::Update { call, .. } if call.form != CallForm::Bare => {
            &call.args
        }
        _ => return false,
    };
    let has_error = args.iter().any(|arg| match arg.value {
        ArgValue::Expr(value) => types.has_error(body.expr(value).ty),
        ArgValue::Type(_) | ArgValue::Job { .. } => false,
    });
    expr.ty != Ty::VOID && expr.ty != Ty::NEVER && !types.has_error(expr.ty) && !has_error
}

/// What may happen in a call besides that it finds its value. What is not
/// known may.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct May {
    /// Something has an effect, now or later.
    act: bool,
    /// Something is thrown.
    throw: bool,
}

impl May {
    const ANYTHING: May = May {
        act: true,
        throw: true,
    };

    /// What the slots say. One that is not computed says nothing.
    fn of_slots(slots: &Slots) -> May {
        let sets = [slots.effects, slots.after_commit, slots.after_response];
        let mut sets = sets.into_iter();
        May {
            act: sets.any(|set| set.is_none_or(|effects| !effects.is_empty())),
            throw: slots.errors.as_ref().is_none_or(|all| !all.is_empty()),
        }
    }
}

impl Sum for May {
    fn union(self, other: May) -> May {
        May {
            act: self.act || other.act,
            throw: self.throw || other.throw,
        }
    }
}

/// Says of any number of bodies which calls in them do nothing.
///
/// What it has to add up on the way it keeps: what the function values of a
/// type do, and what is done to read a value of some type. So all bodies
/// together take the time of their nodes, and of each type and decoder once. If
/// something in the program was refused, one more walk over all of it is added.
#[derive(Debug, Clone)]
pub struct IdleCalls<'c, 'p> {
    calls: &'c Calls<'p>,
    gaps: &'c Gaps,
    /// Of a program in which something was refused, the units that may run any
    /// function of some type. Found once somebody asks.
    open: Option<FxHashSet<Unit>>,
    pub(super) sums: Sums<May>,
}

impl<'c, 'p> IdleCalls<'c, 'p> {
    /// Nothing is looked at yet. The slots are filled, those of the errors
    /// too, and `gaps` are those of the same program.
    #[must_use]
    pub fn new(calls: &'c Calls<'p>, gaps: &'c Gaps) -> IdleCalls<'c, 'p> {
        IdleCalls {
            calls,
            gaps,
            open: None,
            sums: Sums::default(),
        }
    }

    /// The calls of one body, as [`check_idle_calls`](super::check_idle_calls)
    /// says.
    pub fn check(&mut self, body: BodyId) -> Vec<Diagnostic> {
        let tree = self.calls.program().body(body);
        let (mut reports, mut named) = (Vec::new(), None);
        for expr in unused(self.calls, body) {
            if is_call(self.calls, body, expr) && self.does_nothing(body, expr, &mut named) {
                let message = "this call does nothing but find a value, which is not used";
                let report = Diagnostic::new(codes::EFF0006, tree.expr(expr).span, message);
                reports.push(report.with_hint("use the value, or leave the call out"));
            }
        }
        reports.sort_by_key(Diagnostic::span);
        reports
    }

    /// Whether it is known that the call does nothing. `named` has the
    /// [functions with a name](named_functions) of the body, once somebody asked.
    fn does_nothing(&mut self, body: BodyId, expr: ExprId, named: &mut Option<Named>) -> bool {
        let calls = self.calls;
        let kind = &calls.program().body(body).expr(expr).kind;
        let is_parse = matches!(
            kind,
            ExprKind::Call(Call {
                callee: Callee::Parse(_),
                ..
            })
        );
        let acts = calls.acts(body, Node::Expr(expr));
        !is_parse
            && acts.iter().all(|act| self.act(act) == May::default())
            && !lacks_body(
                calls,
                body,
                expr,
                named.get_or_insert_with(|| named_functions(calls, body)),
            )
    }

    /// Whether the unit may do more than its slots or its members say.
    fn is_open(&mut self, unit: Unit) -> bool {
        if self.gaps.contains(unit) {
            return true;
        }
        let (calls, gaps) = (self.calls, self.gaps);
        let steps = &mut self.sums.steps;
        let open = self.open.get_or_insert_with(|| {
            // A body has the gaps of its lambdas.
            let mut bodies = calls.program().bodies().ids();
            *steps += bodies.len();
            match bodies.any(|id| gaps.contains(Unit::Body(id))) {
                true => run_any_of_a_type(calls, steps),
                false => FxHashSet::default(),
            }
        });
        open.contains(&unit)
    }
}

impl<'c, 'p> Adds<'c, 'p> for IdleCalls<'c, 'p> {
    type Sum = May;

    fn calls(&self) -> &'c Calls<'p> {
        self.calls
    }

    fn sums(&mut self) -> &mut Sums<May> {
        &mut self.sums
    }

    /// That a table or a context is read is no reason to keep a call: a query
    /// that nobody runs is not sent.
    fn act(&mut self, act: &Act<'_>) -> May {
        match act {
            Act::Does { effects, .. } => May {
                act: !effects.is_empty(),
                throw: false,
            },
            Act::Runs(doer) => self.doer(doer),
            Act::Names(doer) => May {
                throw: false,
                ..self.doer(doer)
            },
            // It is only put somewhere, or another act says which it is. If nothing
            // is known of it, the call is passed over for that.
            Act::Given {
                what: Doer::Value, ..
            } => May::default(),
            Act::Given { place, what } => {
                let may = self.doer(what);
                May {
                    throw: may.throw && place.throws(),
                    ..may
                }
            }
            Act::Context(_) | Act::Reads(_) | Act::Writes(_) | Act::Policy { .. } | Act::Sql => {
                May::default()
            }
        }
    }

    fn doer(&mut self, doer: &Doer<'_>) -> May {
        let program = self.calls.program();
        match doer {
            Doer::Unit(unit) if self.is_open(*unit) => May::ANYTHING,
            Doer::Unit(Unit::Body(body)) => May::of_slots(&program.body(*body).slots),
            Doer::Unit(Unit::Lambda(body, lambda)) => {
                May::of_slots(&program.body(*body).lambda(*lambda).slots)
            }
            Doer::Unit(Unit::Values(ty)) => self.values(*ty),
            Doer::Unit(Unit::Decoder(id)) => self.decoder(*id),
            Doer::Entry { entry, .. } => {
                let info = self.calls.library().get(*entry);
                info.map_or(May::ANYTHING, |info| May {
                    act: !info.effects.is_empty() || info.is_test,
                    throw: !info.errors.is_empty(),
                })
            }
            Doer::Client(def) => match &program.def(*def).kind {
                DefKind::ClientFn(client) => May {
                    act: client.effects.is_none_or(|effects| !effects.is_empty()),
                    throw: client.errors.as_ref().is_none_or(|all| !all.is_empty()),
                },
                _ => May::ANYTHING,
            },
            Doer::Param(_) | Doer::Value => May::ANYTHING,
        }
    }
}
