//! Which `catch` stands around each node of a body, and which of them may be
//! over before a stream is read.
//!
//! Both are found in one walk, beside whatever else is asked of the nodes. That a
//! `catch` leaves the errors of a stream that somebody can still read is an
//! interim reading, and it is decided for all streams of an operand at once.
//!
//! Rejected: to follow each stream to whoever reads it. The sets ignore control
//! flow (§9.8(4)), and a stream in a record or in a list cannot be followed by its
//! name. Rejected too: to ask for the type of the operand alone. A stream also
//! leaves it by a variable, by a `return`, by a `defer`, or by something that takes
//! it, and then an error would be missing from the set.

use super::flow::step;
use crate::calls::Holds;
use crate::calls::library::library_def;
use crate::hir::{
    Body, ExprId, ExprKind, Handler, LambdaId, Node, PatId, PatKind, PlaceRoot, Program, StmtKind,
};
use crate::ty::{DefId, Id, Ty, TyKind};
use rustc_hash::FxHashMap;
use std::cell::RefCell;

/// Where a node stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Stand {
    /// The innermost lambda around it: with the body its unit.
    pub(super) lambda: Option<LambdaId>,
    /// The innermost `catch` of its unit in whose operand it stands, by its
    /// number in the body, in the order written. None in a `defer`, whose
    /// expression runs when the unit ends (§9.6(1)).
    pub(super) catch: Option<u32>,
    /// How many operands of `catch`es are around its unit.
    around_unit: u32,
}

/// Follows a walk over a body. [`enter`](Scopes::enter) and
/// [`leave`](Scopes::leave) are called for each step.
#[derive(Debug)]
pub(super) struct Scopes {
    /// Where the nodes stand now.
    pub(super) stand: Stand,
    /// Where an expression will stand, when the walk comes to it, that does not
    /// stand where the node around it does.
    coming: FxHashMap<ExprId, Option<u32>>,
    /// The nodes entered at which that has changed, and what it was before.
    saved: Vec<(Node, Stand, bool)>,
    /// The `catch`es of the whole body in whose operands the walk is, also from
    /// the inside of a lambda.
    operands: Vec<u32>,
    catches: u32,
}

impl Scopes {
    pub(super) fn new() -> Scopes {
        Scopes {
            stand: Stand {
                lambda: None,
                catch: None,
                around_unit: 0,
            },
            coming: FxHashMap::default(),
            saved: Vec::new(),
            operands: Vec::new(),
            catches: 0,
        }
    }

    /// A lambda and the operand of a `catch` stand in themselves, and a `catch`
    /// with its handler where the `catch` stands. So whoever asks for the acts
    /// of a node calls this before.
    pub(super) fn enter(&mut self, body: &Body, node: Node) {
        match node {
            Node::Expr(id) => {
                if !self.coming.is_empty()
                    && let Some(catch) = self.coming.remove(&id)
                {
                    self.saved.push((node, self.stand, catch.is_some()));
                    self.stand.catch = catch;
                    self.operands.extend(catch);
                }
                if let ExprKind::Catch { operand, .. } = &body.expr(id).kind {
                    self.coming.insert(*operand, Some(self.catches));
                    self.catches += 1;
                }
            }
            Node::Stmt(id) => {
                if let StmtKind::Defer(value) = &body.stmt(id).kind {
                    self.coming.insert(*value, None);
                }
            }
            Node::Lambda(id) => {
                self.saved.push((node, self.stand, false));
                self.stand = Stand {
                    lambda: Some(id),
                    catch: None,
                    around_unit: self.depth(),
                };
            }
            Node::Pat(_) => {}
        }
    }

    /// Returns the `catch` whose operand the node is, if it is one.
    pub(super) fn leave(&mut self, node: Node) -> Option<u32> {
        let &(entered, stand, is_operand) = self.saved.last()?;
        if entered != node {
            return None;
        }
        self.saved.pop();
        self.stand = stand;
        match is_operand {
            true => self.operands.pop(),
            false => None,
        }
    }

    fn depth(&self) -> u32 {
        u32::try_from(self.operands.len()).expect("they are numbered by `u32`")
    }
}

/// What a `catch` with this handler takes from its operand (§9.8(3)): whether
/// that is everything, and else the errors it names. `Fault` may be among them,
/// which is none (§9.3).
pub(super) fn taken(body: &Body, handler: &Handler) -> (bool, Vec<DefId>) {
    let Handler::Arms(arms) = handler else {
        return (true, Vec::new());
    };
    let is_named = |pat: PatId| matches!(body.pat(pat).kind, PatKind::Bind(_) | PatKind::Wildcard);
    let mut named = Vec::new();
    step(arms.len());
    // Whether a guard holds is not known here.
    for arm in arms.iter().filter(|arm| arm.guard.is_none()) {
        match &body.pat(arm.pat).kind {
            PatKind::Bind(_) | PatKind::Wildcard => return (true, Vec::new()),
            PatKind::ErrorType { error, fields, .. }
                if fields.iter().all(|field| is_named(field.pat)) =>
            {
                named.push(*error);
            }
            _ => {}
        }
    }
    (false, named)
}

/// The questions about types on which it depends whether somebody can still
/// read a stream when a `catch` is over. Each part of a type is looked at once
/// for each of them.
pub(super) struct Open<'p> {
    program: &'p Program,
    /// The library's `Response`.
    response: Option<DefId>,
    streams: Question<'p>,
    open: Question<'p>,
    takers: Question<'p>,
}

type Question<'p> = Box<dyn FnMut(Ty) -> bool + 'p>;

impl<'p> Open<'p> {
    pub(super) fn new(program: &'p Program) -> Open<'p> {
        let types = &program.types;
        let response = library_def(program, "Response");
        let sink = library_def(program, "Sink");
        let is_open = move |kind: TyKind<'_>| match kind {
            TyKind::Stream(_) | TyKind::Function(..) => true,
            TyKind::Declared(def, _) => Some(def) == response,
            _ => false,
        };
        let mut streams = Holds::new(types, |kind| matches!(kind, TyKind::Stream(_)));
        let mut open = Holds::new(types, is_open);
        // The questions about parameters and items are asked by this one, which
        // is asked about each part of a type once.
        let inner = RefCell::new(Holds::new(types, is_open));
        let mut takers = Holds::new(types, move |kind| {
            let given: &[Ty] = match kind {
                TyKind::Declared(def, items) if Some(def) == sink => items,
                TyKind::Function(params, _) => params,
                _ => return false,
            };
            given.iter().any(|&ty| inner.borrow_mut().ask(ty))
        });
        Open {
            program,
            response,
            streams: Box::new(move |ty| streams.ask(ty)),
            open: Box::new(move |ty| open.ask(ty)),
            takers: Box::new(move |ty| takers.ask(ty)),
        }
    }

    /// Whether a value of the type can hold a stream.
    pub(super) fn can_hold_stream(&mut self, ty: Ty) -> bool {
        (self.streams)(ty)
    }

    /// Whether it can hold a stream, a function or a `Response`.
    fn is_open(&mut self, ty: Ty) -> bool {
        (self.open)(ty)
    }

    /// Whether a value like it can be given one of these: it can hold a `Sink`
    /// for them, or a function with a parameter for them.
    fn can_take_open(&mut self, ty: Ty) -> bool {
        (self.takers)(ty)
    }

    fn is_response(&self, ty: Ty) -> bool {
        let types = &self.program.types;
        self.response.is_some()
            && matches!(types.kind(types.base(types.without_null(ty))),
                TyKind::Declared(def, _) if Some(def) == self.response)
    }
}

/// Which `catch`es of a body may be over before a stream is read of which their
/// operand has made something.
///
/// Whoever reads needs to have the stream, so it has to leave the operand: as
/// its value, by `return`, by a variable that is declared outside, by what a
/// `defer` does when the unit ends, or because something outside is given it.
/// Each way leads out of some operands, the innermost first, so it is enough to
/// note for that one how far, and to hand this on when the walk leaves it.
///
/// A lambda in the operand counts too: one that assigns, that gives to something
/// of the outside, or that returns. The verifier wants the value of a `return`
/// to have the type of the whole body, wherever it stands, so nothing here
/// rests on a lambda that ends with one. Only a `defer` leads out of its lambda
/// and no further: it runs in the call of it, which is a part of the operand.
#[derive(Debug, Default)]
pub(super) struct Escapes {
    /// How many operands are around the declaration of each local.
    declared: Vec<u32>,
    /// For each `catch`: how many operands are left around a stream that leaves
    /// its operand.
    leaves: Vec<u32>,
    /// Whether an expression whose type is `Response`, or that makes one of a
    /// value, is open: what is converted at the result of a route is as open as
    /// it was before (§13.1).
    responses: FxHashMap<ExprId, bool>,
}

impl Escapes {
    /// Makes it ready for another body.
    pub(super) fn begin(&mut self, body: &Body) {
        self.declared.clear();
        self.declared.resize(body.locals().len(), 0);
        self.leaves.clear();
        self.responses.clear();
    }

    /// Called for each node after [`Scopes::enter`].
    pub(super) fn enter(&mut self, body: &Body, node: Node, scopes: &Scopes, open: &mut Open<'_>) {
        self.leaves.resize(scopes.catches as usize, u32::MAX);
        let depth = scopes.depth();
        if depth == 0 {
            return;
        }
        body.each_declared(node, &mut |local| self.declared[local.index()] = depth);
        body.each_read(node, &mut |local| {
            let declared = self.declared[local.index()];
            if declared < depth && open.can_take_open(body.local(local).ty) {
                self.leave_to(declared, scopes);
            }
        });
        let place = match node {
            Node::Expr(id) => match &body.expr(id).kind {
                ExprKind::Update { place, .. } => Some(place),
                _ => None,
            },
            Node::Stmt(id) => match &body.stmt(id).kind {
                StmtKind::Assign { place, .. } => Some(place),
                StmtKind::Defer(_) => {
                    self.leave_to(scopes.stand.around_unit, scopes);
                    None
                }
                _ => None,
            },
            Node::Pat(_) | Node::Lambda(_) => None,
        };
        if let Some(PlaceRoot::Local(local)) = place.map(|place| &place.root) {
            let declared = self.declared[local.index()];
            if declared < depth && open.is_open(body.local(*local).ty) {
                self.leave_to(declared, scopes);
            }
        }
    }

    /// Called for each node before [`Scopes::leave`].
    pub(super) fn leave(&mut self, body: &Body, node: Node, scopes: &Scopes, open: &mut Open<'_>) {
        if scopes.depth() == 0 {
            return;
        }
        match node {
            Node::Stmt(id) => {
                if let StmtKind::Return(Some(value)) = body.stmt(id).kind
                    && self.is_open(body, value, open)
                {
                    self.leave_to(0, scopes);
                }
            }
            Node::Expr(id) => self.note_response(body, id, open),
            Node::Pat(_) | Node::Lambda(_) => {}
        }
    }

    /// Whether the operand of a `catch`, which the walk has just left, may leave
    /// a stream to somebody who reads it when the `catch` is over.
    pub(super) fn left(
        &mut self,
        body: &Body,
        catch: u32,
        operand: Node,
        scopes: &Scopes,
        open: &mut Open<'_>,
    ) -> bool {
        // The way that leads furthest is one of the `catch` around it, too.
        let leaves = self.leaves[catch as usize];
        self.leave_to(leaves, scopes);
        let Node::Expr(operand) = operand else {
            return false;
        };
        leaves <= scopes.depth() || self.is_open(body, operand, open)
    }

    /// Something leaves the operands around the walk until this many are left.
    fn leave_to(&mut self, left: u32, scopes: &Scopes) {
        if let Some(&innermost) = scopes.operands.last()
            && left < scopes.depth()
        {
            let leaves = &mut self.leaves[innermost as usize];
            *leaves = left.min(*leaves);
        }
    }

    fn is_open(&self, body: &Body, value: ExprId, open: &mut Open<'_>) -> bool {
        let known = self.responses.get(&value).copied();
        known.unwrap_or_else(|| open.is_open(body.expr(value).ty))
    }

    fn note_response(&mut self, body: &Body, id: ExprId, open: &mut Open<'_>) {
        let expr = body.expr(id);
        let is_open = match &expr.kind {
            ExprKind::ResultConversion(conversion) => conversion
                .operand
                .is_some_and(|operand| self.is_open(body, operand, open)),
            _ if !open.is_response(expr.ty) => return,
            ExprKind::Block(block) => block
                .value
                .is_some_and(|value| self.is_open(body, value, open)),
            ExprKind::If {
                then, otherwise, ..
            } => {
                let mut branches = std::iter::once(then).chain(otherwise);
                branches.any(|&branch| self.is_open(body, branch, open))
            }
            ExprKind::Match { arms, .. } => {
                arms.iter().any(|arm| self.is_open(body, arm.body, open))
            }
            ExprKind::Catch { operand, handler } => {
                self.is_open(body, *operand, open)
                    || match handler {
                        Handler::All { body: value, .. } => self.is_open(body, *value, open),
                        Handler::Arms(arms) => {
                            arms.iter().any(|arm| self.is_open(body, arm.body, open))
                        }
                    }
            }
            _ => return,
        };
        self.responses.insert(id, is_open);
    }
}
