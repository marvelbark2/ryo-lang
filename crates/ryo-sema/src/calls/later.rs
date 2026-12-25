//! What the streams of rows leave for later.
//!
//! `batches` makes a stream, and each list in it has a statement of its own,
//! which is sent when somebody reads (§18.7). By then a `sudo` or a `catch`
//! around the call may be over. So it is asked here who reads, and where that is
//! not certain to happen in time, the policies of these statements are marked:
//! [`Act::Policy`] has `is_later`.
//!
//! A stream is read in time if its value goes directly to a `for` or to
//! `collect`, through steps like `map`, branches and the names of `let`s, and
//! nothing on the way may run after what is around it. Of any other use nothing
//! is known, and so it counts as one that comes later. A `catch` that yields
//! the stream is such a use: it is over before anybody reads.
//!
//! A policy belongs to the node that names its table, and that may be any part
//! of the query. [`names`] and [`parts`] find these nodes, wherever the query
//! was built. What comes later is the query itself and what is asked about a row
//! of it. A value that a statement was given was there before, and so was
//! whatever else a block did that yields the query (§18.3(3)).
//!
//! What a function of the program has built is no node that can be marked. So
//! the call has one more act, by which the policies of the function count like
//! those of one that is kept. A lambda has none: its nodes are here.

mod names;
mod parts;

use super::acts::{Shared, is_batches};
use super::{Act, Doer, Known, Place, Unit};
use crate::hir::{
    ArgValue, Body, BodyKind, Callee, ExprId, ExprKind, LambdaId, LocalId, LogicOp, Node, Over,
    PatKind, StmtKind, WalkEvent,
};
use crate::ty::{Ty, TyKind, Types};
use names::Names;
use parts::Part;
use rustc_hash::{FxHashMap, FxHashSet};

/// Marks what a stream of the body leaves for later. `places` says where the
/// lambdas are given.
pub(super) fn mark<'p>(
    nodes: &mut FxHashMap<Node, Vec<Act<'p>>>,
    shared: &mut Shared<'p>,
    body: &'p Body,
    places: &FxHashMap<LambdaId, Place>,
) {
    let types = shared.types();
    let mut streams = Streams {
        types,
        body,
        goes: FxHashMap::default(),
        stages: vec![0],
        next: 1,
        made_in: FxHashMap::default(),
        streams: Vec::new(),
        named: FxHashMap::default(),
        left: Vec::new(),
    };
    streams.walk(places);
    let streams = streams.read_later();
    if streams.is_empty() {
        return;
    }
    let names = Names::of(body, types, places, &mut |ty| shared.has_function(ty));
    let parts = parts::of(streams, body, types, &names, &mut |ty| {
        shared.may_have_query(ty)
    });
    for (node, part) in parts {
        let Some(acts) = nodes.get_mut(&node) else {
            continue;
        };
        let mut kept = Vec::new();
        for act in &mut *acts {
            let unit = match act {
                Act::Policy { is_later, .. } => {
                    *is_later |= part.is_sent;
                    continue;
                }
                Act::Runs(Doer::Unit(unit)) if has_built(shared, part, *unit, true) => *unit,
                Act::Given {
                    place,
                    what: Doer::Unit(unit),
                } if !comes_by_itself(*place) && has_built(shared, part, *unit, false) => *unit,
                _ => continue,
            };
            kept.push(Act::Given {
                place: Place::Kept,
                what: Doer::Unit(unit),
            });
        }
        acts.append(&mut kept);
    }
}

/// Whether what is given there runs after everything else, whoever reads. One
/// that is kept counts as such a one already.
const fn comes_by_itself(place: Place) -> bool {
    matches!(
        place,
        Place::AfterCommit | Place::AfterResponse | Place::Kept
    )
}

/// Whether the query, or a part of it, may be the work of this unit. The node that
/// has it is this `part`, and calls it if it `is_called`. One that is only given
/// hands a query on to a lambda if whoever calls it can give it the lambda.
fn has_built(shared: &mut Shared<'_>, part: Part, unit: Unit, is_called: bool) -> bool {
    let result = match unit {
        // The nodes of a lambda are here, and what is read from outside is data.
        Unit::Lambda(..) | Unit::Decoder(_) => return false,
        Unit::Body(id) => {
            let body = shared.program.body(id);
            // The default of a parameter needs a row if one before it does.
            let is_sent =
                part.is_sent && (body.kind != BodyKind::Default || shared.reads_earlier(id));
            let mut params = body.params.iter().map(|&own| body.local(own).ty);
            let hands_on = part.hands_on
                && body.kind != BodyKind::Default
                && (is_called || params.any(|ty| shared.has_function(ty)));
            if is_sent || hands_on {
                return true;
            }
            body.result
        }
        Unit::Values(ty) => {
            let ty = ty.as_ty();
            let types = shared.types();
            let mut params = match types.kind(types.resolve(types.without_null(ty))) {
                TyKind::Function(params, _) => params.iter(),
                _ => [].iter(),
            };
            let hands_on =
                part.hands_on && (is_called || params.any(|&ty| shared.has_function(ty)));
            if part.is_sent || hands_on {
                return true;
            }
            ty
        }
    };
    (part.yields || part.hands_on) && shared.may_have_query(result)
}

/// Whether the type is that of a query, or of one that may be `null`.
fn is_query(types: &Types, ty: Ty) -> bool {
    matches!(
        types.kind(types.resolve(types.without_null(ty))),
        TyKind::Query(_)
    )
}

/// Where the value of an expression goes, if it is known. Nothing is known of
/// one that a function is given, that is kept or that leaves.
#[derive(Debug, Clone, Copy)]
enum Goes {
    /// To somebody who has done with it when the node around it is over.
    ToReader,
    /// To the name of a `let`.
    To(LocalId),
}

struct Streams<'b> {
    types: &'b Types,
    body: &'b Body,
    goes: FxHashMap<ExprId, Goes>,
    /// The stages around the node. A stage is what runs from its first node to
    /// its last before anything else goes on: a new one begins with a function
    /// that somebody may keep, and with a `defer`.
    stages: Vec<usize>,
    next: usize,
    /// The stage of each name.
    made_in: FxHashMap<LocalId, usize>,
    /// The calls of `batches`, each with where its stream goes.
    streams: Vec<(ExprId, Option<Goes>)>,
    /// For each name of a `let`, the other names that its value has.
    named: FxHashMap<LocalId, Vec<LocalId>>,
    /// The names of which a use is not known to be over in time.
    left: Vec<LocalId>,
}

impl Streams<'_> {
    fn walk(&mut self, places: &FxHashMap<LambdaId, Place>) {
        let body = self.body;
        for event in body.walk() {
            match event {
                WalkEvent::Enter(Node::Expr(expr)) => self.expr(expr),
                WalkEvent::Enter(Node::Stmt(stmt)) => self.stmt(&body.stmt(stmt).kind),
                WalkEvent::Enter(Node::Lambda(lambda)) => {
                    let is_over = places.get(&lambda).is_some_and(|place| place.is_over());
                    self.enter(!is_over);
                }
                WalkEvent::Leave(Node::Lambda(_)) => _ = self.stages.pop(),
                WalkEvent::Leave(Node::Stmt(stmt)) => {
                    if matches!(body.stmt(stmt).kind, StmtKind::Defer(_)) {
                        self.stages.pop();
                    }
                }
                WalkEvent::Enter(Node::Pat(_)) | WalkEvent::Leave(_) => {}
            }
        }
    }

    fn stage(&self) -> usize {
        self.stages.last().copied().unwrap_or_default()
    }

    fn enter(&mut self, is_new: bool) {
        let stage = if is_new { self.next } else { self.stage() };
        self.next += usize::from(is_new);
        self.stages.push(stage);
    }

    fn stmt(&mut self, kind: &StmtKind) {
        match kind {
            StmtKind::Let { pat, value, .. } => {
                if let PatKind::Bind(local) = self.body.pat(*pat).kind {
                    self.made_in.insert(local, self.stage());
                    self.goes.insert(*value, Goes::To(local));
                }
            }
            StmtKind::Defer(_) => self.enter(true),
            _ => {}
        }
    }

    fn expr(&mut self, id: ExprId) {
        let goes = self.goes.get(&id).copied();
        let on = |all: &mut Self, value: ExprId| {
            all.goes.extend(goes.map(|goes| (value, goes)));
        };
        match &self.body.expr(id).kind {
            ExprKind::Operation { name, .. } if is_batches(self.types, name.symbol) => {
                self.streams.push((id, goes));
            }
            ExprKind::Local(local) => {
                let is_here = self.made_in.get(local) == Some(&self.stage());
                match goes {
                    Some(Goes::ToReader) if is_here => {}
                    Some(Goes::To(name)) if is_here => {
                        self.named.entry(name).or_default().push(*local);
                    }
                    _ => self.left.push(*local),
                }
            }
            ExprKind::Convert { operand, .. } | ExprKind::Narrow(operand) => on(self, *operand),
            ExprKind::Block(block) => {
                if let Some(value) = block.value {
                    on(self, value);
                }
            }
            ExprKind::If {
                then, otherwise, ..
            } => {
                on(self, *then);
                if let Some(otherwise) = otherwise {
                    on(self, *otherwise);
                }
            }
            ExprKind::Match { arms, .. } => arms.iter().for_each(|arm| on(self, arm.body)),
            ExprKind::Safe { access, .. } => on(self, *access),
            ExprKind::Call(call) => {
                let Callee::Library { entry, .. } = call.callee else {
                    return;
                };
                let known = Known::of(self.types, entry);
                for arg in &call.args {
                    match (known, arg.value) {
                        (Some(Known::StreamStep), ArgValue::Expr(value)) => on(self, value),
                        (Some(Known::Collect), ArgValue::Expr(value)) => {
                            self.goes.insert(value, Goes::ToReader);
                        }
                        _ => {}
                    }
                }
            }
            ExprKind::For {
                over: Over::Stream(value),
                ..
            } => _ = self.goes.insert(*value, Goes::ToReader),
            ExprKind::Logic {
                op: LogicOp::Coalesce,
                left,
                right,
            } => {
                on(self, *left);
                on(self, *right);
            }
            // All that can be asked of a stream so is whether it is `null`.
            ExprKind::Binary { left, right, .. } => {
                self.goes.insert(*left, Goes::ToReader);
                self.goes.insert(*right, Goes::ToReader);
            }
            _ => {}
        }
    }

    /// The calls of `batches` whose stream may be read later.
    fn read_later(&mut self) -> Vec<ExprId> {
        let mut left = FxHashSet::default();
        while let Some(local) = self.left.pop() {
            if left.insert(local) {
                self.left
                    .extend(self.named.remove(&local).into_iter().flatten());
            }
        }
        let is_later = |goes: &Option<Goes>| match goes {
            Some(Goes::ToReader) => false,
            Some(Goes::To(local)) => left.contains(local),
            None => true,
        };
        let streams = self.streams.iter().filter(|(_, goes)| is_later(goes));
        streams.map(|&(id, _)| id).collect()
    }
}
