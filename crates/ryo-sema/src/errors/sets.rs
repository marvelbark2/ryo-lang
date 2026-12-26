//! The error sets of a whole program.

use super::Inferred;
use super::flow::{Catch, Flow, Groups, Kinds, Moves, Spot, step};
use super::known::{ErrorTypes, LibraryErrors};
use super::leaves::Leaves;
use super::scopes::{Escapes, Open, Scopes, taken};
use crate::calls::{Act, Calls, Doer, Known, Place, Unit};
use crate::hir::{
    Body, BodyId, BodyOwner, DefKind, ErrorSet, ExprKind, Handler, IdVec, Node, WalkEvent,
};
use crate::ty::{EntryRef, Id, TypeId};
use rustc_hash::FxHashMap;

/// Finds them: the graph in one walk over each body, and then the errors in it.
pub(super) fn infer(calls: &Calls<'_>) -> Inferred {
    let program = calls.program();
    let errors = ErrorTypes::of(program);
    let library = LibraryErrors::of(program, &errors);
    let mut reader = Reader::new(calls, &errors, &library);
    for (id, body) in program.bodies().iter() {
        reader.body(id, body);
    }
    reader.decoders();
    let Reader { flow, units, .. } = reader;
    // One list of all, and not one for each unit that would grow by itself. The
    // errors come in their order, so those of a unit are in order, too.
    let mut found: Vec<(u32, u32)> = Vec::new();
    flow.spread(errors.any() + 1, |error, unit| {
        if unit < units.of_bodies {
            found.push((unit, error));
        }
    });
    let found = Groups::of(units.of_bodies, &found);
    let mut inferred = Inferred::default();
    let mut unit = 0;
    for (id, body) in program.bodies().iter() {
        // The numbers of the units go through the bodies in the same way.
        let mut next = || {
            unit += 1;
            errors.set(found.get(unit - 1))
        };
        inferred.bodies.push((id, next()));
        for lambda in body.lambdas().ids() {
            inferred.lambdas.push((id, lambda, next()));
        }
    }
    let of_client: Vec<u32> = [library.upstream, library.timeout]
        .into_iter()
        .flatten()
        .collect();
    let of_client: ErrorSet = errors.set(&of_client);
    step(program.defs().len());
    for (id, def) in program.defs().iter() {
        if matches!(def.kind, DefKind::ClientFn(_)) {
            inferred.clients.push((id, of_client.clone()));
        }
    }
    inferred
}

/// The numbers of the units: first the bodies, each with its lambdas behind it,
/// then the decoders. The others get theirs when the first use is met. What the
/// library does is among them, as if it were units.
struct Units {
    bodies: IdVec<BodyId, u32>,
    of_bodies: u32,
    decoders: u32,
    outside: FxHashMap<Outside, u32>,
}

/// What is used and has no nodes and no acts, by whether what the node yields
/// that runs it can hold a stream.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Outside {
    Values(TypeId, bool),
    Entry(EntryRef, bool),
    /// Any `client` function: they all throw the same.
    Client(bool),
}

fn as_u32(count: usize) -> u32 {
    u32::try_from(count).expect("ids are `u32`")
}

/// Around an act.
#[derive(Clone, Copy)]
struct Around {
    at: Spot,
    /// Whether policies are off.
    is_off: bool,
    /// Whether what the node yields can hold a stream.
    yields_stream: bool,
}

struct Reader<'c, 'p> {
    calls: &'c Calls<'p>,
    errors: &'c ErrorTypes,
    library: &'c LibraryErrors,
    leaves: Leaves<'c, 'p>,
    open: Open<'p>,
    escapes: Escapes,
    units: Units,
    flow: Flow,
}

impl<'c, 'p> Reader<'c, 'p> {
    fn new(
        calls: &'c Calls<'p>,
        errors: &'c ErrorTypes,
        library: &'c LibraryErrors,
    ) -> Reader<'c, 'p> {
        let program = calls.program();
        let mut flow = Flow::default();
        let bodies = program.bodies().iter();
        let bodies: Vec<u32> = bodies
            .map(|(_, body)| flow.add_units(1 + body.lambdas().len()))
            .collect();
        let of_bodies = flow.add_units(0);
        let decoders = flow.add_units(calls.decoders().count());
        Reader {
            calls,
            errors,
            library,
            leaves: Leaves::new(calls, errors, library),
            open: Open::new(program),
            escapes: Escapes::default(),
            units: Units {
                bodies: bodies.into(),
                of_bodies,
                decoders,
                outside: FxHashMap::default(),
            },
            flow,
        }
    }

    /// Reads a body with its lambdas.
    fn body(&mut self, id: BodyId, body: &'p Body) {
        let calls = self.calls;
        let first_catch = self.flow.catches();
        let own = self.units.bodies[id];
        let mut scopes = Scopes::new();
        self.escapes.begin(body);
        for event in body.walk() {
            step(1);
            match event {
                WalkEvent::Enter(node) => {
                    scopes.enter(body, node);
                    self.escapes.enter(body, node, &scopes, &mut self.open);
                    let stand = scopes.stand;
                    let unit = stand
                        .lambda
                        .map_or(own, |lambda| own + 1 + as_u32(lambda.index()));
                    let at = match stand.catch {
                        Some(catch) => Spot::catch(first_catch + catch),
                        None => Spot::unit(unit),
                    };
                    if let Node::Expr(expr) = node
                        && let ExprKind::Catch { handler, .. } = &body.expr(expr).kind
                    {
                        self.catch(body, handler, at);
                    }
                    let flow = &mut self.flow;
                    self.leaves
                        .of_node(body, node, &mut |error| flow.throw(at, error, Kinds::OWN));
                    let acts = calls.acts(id, node);
                    if !acts.is_empty() {
                        let is_off = calls.policies_are_off(id, stand.lambda);
                        let yields_stream = matches!(node, Node::Expr(expr)
                            if self.open.can_hold_stream(body.expr(expr).ty));
                        let around = Around {
                            at,
                            is_off,
                            yields_stream,
                        };
                        acts.iter().for_each(|act| self.act(around, act));
                    }
                }
                WalkEvent::Leave(node) => {
                    self.escapes.leave(body, node, &scopes, &mut self.open);
                    if let Some(catch) = scopes.leave(node) {
                        let left = &mut self.escapes;
                        if left.left(body, catch, node, &scopes, &mut self.open) {
                            self.flow.keep_later(first_catch + catch);
                        }
                    }
                }
            }
        }
        // What the runtime does for a route belongs to its body, and no `catch`
        // is around it.
        let around = Around {
            at: Spot::unit(own),
            is_off: calls.policies_are_off(id, None),
            yields_stream: false,
        };
        calls
            .header(id)
            .iter()
            .for_each(|act| self.act(around, act));
        let flow = &mut self.flow;
        self.leaves
            .of_params(id, &mut |error| flow.throw(around.at, error, Kinds::OWN));
        flow.close_body();
    }

    /// Reads what the decoders do, which have no nodes.
    fn decoders(&mut self) {
        for id in self.calls.decoders() {
            let around = Around {
                at: Spot::unit(self.units.decoders + as_u32(id.index())),
                is_off: false,
                yields_stream: false,
            };
            let acts = self.calls.decoder(id).iter();
            acts.for_each(|act| self.act(around, act));
        }
    }

    fn catch(&mut self, body: &Body, handler: &Handler, outer: Spot) {
        let (takes_all, named) = taken(body, handler);
        let catch = self.flow.add_catch(Catch {
            outer,
            takes_all,
            // It is known when the walk leaves the operand.
            keeps_later: false,
        });
        for error in named {
            // An error that does not fit is *any*, which no name takes.
            let error = self.errors.number(error);
            if error != self.errors.any() {
                self.flow.take(catch, error);
            }
        }
    }

    fn act(&mut self, around: Around, act: &Act<'p>) {
        step(1);
        let switched = match around.is_off {
            true => Moves::WITHOUT_FIRST,
            false => Moves::AS_THEY_ARE,
        };
        match act {
            Act::Runs(doer) => self.doer(around, doer, switched, true),
            Act::Names(doer) => self.doer(around, doer, Moves::EXPOSED, false),
            Act::Given { place, what } if place.throws() => {
                let moves = match place {
                    Place::Producer => Moves::LATER,
                    Place::Sudo => Moves::WITHOUT_FIRST,
                    _ if place.is_over() => switched,
                    _ => Moves::EXPOSED,
                };
                self.doer(around, what, moves, false);
            }
            Act::Policy {
                site,
                refuses,
                is_later,
            } => {
                let (kinds, moves) = match is_later {
                    true => (Kinds::LATER, Moves::LATER),
                    false if around.is_off => return,
                    false => (Kinds::FIRST, Moves::POLICY),
                };
                for body in self.calls.program().bodies_of(BodyOwner::Site(*site)) {
                    self.flow.add_use(around.at, self.units.bodies[body], moves);
                }
                if let Some(forbidden) = self.library.forbidden.filter(|_| *refuses) {
                    self.flow.throw(around.at, forbidden, kinds);
                }
            }
            Act::Given { .. }
            | Act::Does { .. }
            | Act::Context(_)
            | Act::Reads(_)
            | Act::Writes(_)
            | Act::Sql => {}
        }
    }

    fn doer(&mut self, around: Around, doer: &Doer<'p>, moves: Moves, runs: bool) {
        if let Some(unit) = self.unit(doer, runs && around.yields_stream) {
            self.flow.add_use(around.at, unit, moves);
        }
    }

    /// The number of what a doer does. `None` where nothing is said here, since
    /// whoever gives the function counts it, or nobody knows more.
    fn unit(&mut self, doer: &Doer<'p>, yields_stream: bool) -> Option<u32> {
        let outside = match doer {
            Doer::Unit(Unit::Body(id)) => return Some(self.units.bodies[*id]),
            Doer::Unit(Unit::Lambda(id, lambda)) => {
                return Some(self.units.bodies[*id] + 1 + as_u32(lambda.index()));
            }
            Doer::Unit(Unit::Decoder(id)) => {
                return Some(self.units.decoders + as_u32(id.index()));
            }
            Doer::Unit(Unit::Values(ty)) => Outside::Values(*ty, yields_stream),
            Doer::Entry { entry, .. } => Outside::Entry(*entry, yields_stream),
            Doer::Client(_) => Outside::Client(yields_stream),
            Doer::Param(_) | Doer::Value => return None,
        };
        if let Some(&unit) = self.units.outside.get(&outside) {
            return Some(unit);
        }
        let unit = self.flow.add_units(1);
        self.units.outside.insert(outside, unit);
        let at = Spot::unit(unit);
        match outside {
            Outside::Values(ty, _) => {
                // Bodies, lambdas, entries and `client` functions: none of them
                // leads to another type of functions.
                for doer in self.calls.values(ty) {
                    step(1);
                    if let Some(member) = self.unit(doer, yields_stream) {
                        self.flow.add_use(at, member, Moves::AS_THEY_ARE);
                    }
                }
            }
            Outside::Entry(entry, _) => {
                let info = self.calls.library().get(entry);
                for &error in info.iter().flat_map(|info| info.errors.errors()) {
                    let error = self.errors.number(error);
                    self.throw_outside(at, error, yields_stream);
                }
                // Every job of the program may run there.
                if info.is_some_and(|info| info.errors.any() || info.known == Some(Known::RunAll)) {
                    self.flow.throw(at, self.errors.any(), Kinds::OWN);
                }
            }
            Outside::Client(_) => {
                let errors = [self.library.upstream, self.library.timeout];
                for error in errors.into_iter().flatten() {
                    self.throw_outside(at, error, yields_stream);
                }
            }
        }
        Some(unit)
    }

    /// An error of the library or of a `client` function. Where it comes with a
    /// stream, two of them are thrown to whoever reads that.
    fn throw_outside(&mut self, at: Spot, error: u32, yields_stream: bool) {
        let of_reading = [self.library.overflow, self.library.upstream].contains(&Some(error));
        let kinds = match yields_stream && of_reading {
            true => Kinds::LATER,
            false => Kinds::OWN,
        };
        self.flow.throw(at, error, kinds);
    }
}
