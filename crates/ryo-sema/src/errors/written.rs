//! The errors that somebody wrote down (§12.6(2)).
//!
//! The same graph as for the sets, with other leaves and fewer uses. What is
//! followed is less than what [`super::infer`] follows, which is an interim
//! reading: a function that is only named, one that a parameter of the program is
//! given, and what a function value may be are left out.
//!
//! Rejected: to mark the errors of the sets that were written. A set does not say
//! on which of several ways an error came, and here some of them do not count.
//! Rejected too: one graph of the whole program for all questions. Few bodies are
//! asked about, and each question looks at what it can reach and at nothing else.

use super::flow::{Catch, Flow, Kinds, Moves, Spot, step};
use super::known::Written;
use super::scopes::{Scopes, taken};
use crate::calls::library::library_def;
use crate::calls::{Act, Calls, Doer, Place, Unit};
use crate::hir::{
    BodyId, BodyKind, BodyOwner, Callee, ErrorSet, ExprKind, Node, Otherwise, Program, StmtKind,
    WalkEvent,
};
use crate::ty::DefId;
use rustc_hash::FxHashMap;

/// Finds them for a body: the units that can be reached from it get numbers in
/// the order in which they are met, and so do the errors.
pub(super) fn of_body(calls: &Calls<'_>, body: BodyId) -> ErrorSet {
    let mut reader = Reader {
        calls,
        asked: body,
        flow: Flow::default(),
        units: Vec::new(),
        numbers: FxHashMap::default(),
        errors: Vec::new(),
        of_errors: FxHashMap::default(),
        of_library: [None; 2],
    };
    let own = reader.unit(Unit::Body(body));
    let mut next = 0;
    while let Some(&unit) = reader.units.get(next) {
        reader.read(unit);
        next += 1;
    }
    let mut found = Vec::new();
    let Reader { flow, errors, .. } = reader;
    let count = u32::try_from(errors.len()).expect("definitions are numbered by `u32`");
    flow.spread(count, |error, unit| {
        if unit == own {
            found.push(errors[error as usize]);
        }
    });
    ErrorSet::of(found, false)
}

struct Reader<'c, 'p> {
    calls: &'c Calls<'p>,
    /// The body that is asked about.
    asked: BodyId,
    flow: Flow,
    /// The units that were met, by their numbers, and the numbers.
    units: Vec<Unit>,
    numbers: FxHashMap<Unit, u32>,
    /// The same for errors. A set of these has no *any*, so an error that is too
    /// many (§1.4) is in it like others.
    errors: Vec<DefId>,
    of_errors: FxHashMap<DefId, u32>,
    /// `Forbidden` and `Invalid`, for a `require` that names no error, if one was
    /// met.
    of_library: [Option<Option<DefId>>; 2],
}

impl<'p> Reader<'_, 'p> {
    fn unit(&mut self, unit: Unit) -> u32 {
        *self.numbers.entry(unit).or_insert_with(|| {
            self.units.push(unit);
            self.flow.add_units(1)
        })
    }

    fn error(&mut self, error: DefId) -> u32 {
        *self.of_errors.entry(error).or_insert_with(|| {
            self.errors.push(error);
            u32::try_from(self.errors.len() - 1).expect("definitions are numbered by `u32`")
        })
    }

    fn read(&mut self, unit: Unit) {
        let calls = self.calls;
        let program = calls.program();
        let own = Spot::unit(self.unit(unit));
        let (id, start) = match unit {
            Unit::Body(id) => (id, Node::Expr(program.body(id).root)),
            Unit::Lambda(id, lambda) => (id, Node::Lambda(lambda)),
            Unit::Decoder(id) => {
                let acts = calls.decoder(id).iter();
                return acts.for_each(|act| self.act(own, act, false));
            }
            Unit::Values(_) => return,
        };
        let body = program.body(id);
        let first_catch = self.flow.catches();
        let mut scopes = Scopes::new();
        let mut walk = body.walk_from(start);
        while let Some(event) = walk.next() {
            step(1);
            let node = match event {
                WalkEvent::Enter(node @ Node::Lambda(_)) if node != start => {
                    // It counts if something here runs it.
                    walk.skip_children();
                    continue;
                }
                WalkEvent::Enter(node) => node,
                WalkEvent::Leave(node) => {
                    scopes.leave(node);
                    continue;
                }
            };
            scopes.enter(body, node);
            let at = match scopes.stand.catch {
                Some(catch) => Spot::catch(first_catch + catch),
                None => own,
            };
            let mut is_constructor = false;
            let mut written = None;
            match node {
                Node::Expr(expr) => match &body.expr(expr).kind {
                    ExprKind::Catch { handler, .. } => {
                        let (takes_all, named) = taken(body, handler);
                        let catch = self.flow.add_catch(Catch {
                            outer: at,
                            takes_all,
                            keeps_later: false,
                        });
                        for error in named {
                            let error = self.error(error);
                            self.flow.take(catch, error);
                        }
                    }
                    ExprKind::Throw(operand) => written = Some(*operand),
                    ExprKind::Call(call) | ExprKind::Update { call, .. } => {
                        is_constructor = matches!(
                            call.callee,
                            Callee::Record(_) | Callee::Error(_) | Callee::Case(_)
                        );
                    }
                    _ => {}
                },
                Node::Stmt(stmt) => {
                    if let StmtKind::Require { otherwise, .. } = &body.stmt(stmt).kind {
                        match otherwise {
                            Otherwise::Error(operand) => written = Some(*operand),
                            Otherwise::Bare => self.throw_library(at, 0),
                            Otherwise::Message(_) => self.throw_library(at, 1),
                        }
                    }
                }
                Node::Pat(_) | Node::Lambda(_) => {}
            }
            if let Some(operand) = written
                && let Written::Declared(error) = Written::of(program, body, operand)
            {
                self.throw(at, error);
            }
            let acts = calls.acts(id, node).iter();
            acts.for_each(|act| self.act(at, act, is_constructor));
        }
    }

    fn throw(&mut self, at: Spot, error: DefId) {
        let error = self.error(error);
        self.flow.throw(at, error, Kinds::OWN);
    }

    fn throw_library(&mut self, at: Spot, which: usize) {
        let program = self.calls.program();
        let error = *self.of_library[which]
            .get_or_insert_with(|| library_def(program, ["Forbidden", "Invalid"][which]));
        if let Some(error) = error {
            self.throw(at, error);
        }
    }

    fn act(&mut self, at: Spot, act: &Act<'p>, is_constructor: bool) {
        step(1);
        let unit = match act {
            Act::Runs(Doer::Unit(unit @ (Unit::Body(_) | Unit::Decoder(_)))) => *unit,
            Act::Given {
                place,
                what: Doer::Unit(unit),
            } if place.throws() => match unit {
                Unit::Body(_) if place.is_over() => *unit,
                // A constructor only stores it.
                Unit::Lambda(..) if *place != Place::Producer && !is_constructor => *unit,
                _ => return,
            },
            _ => return,
        };
        if let Unit::Body(body) = unit
            && body != self.asked
            && is_apart(self.calls.program(), body)
        {
            return;
        }
        let unit = self.unit(unit);
        self.flow.add_use(at, unit, Moves::AS_THEY_ARE);
    }
}

/// Whether a body answers for itself: that of a context, or one of the library.
fn is_apart(program: &Program, body: BodyId) -> bool {
    let body = program.body(body);
    let owner = match body.owner {
        BodyOwner::Def(def) => def,
        BodyOwner::Site(site) => program.sites()[site].owner,
        BodyOwner::EntryDefault { .. } => return true,
    };
    body.kind == BodyKind::Context || program.module_of(owner).is_none()
}
