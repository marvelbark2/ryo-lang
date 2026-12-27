//! What the bodies of a program call, name and start, and an order in which
//! callees come first.
//!
//! Error sets (§9.8), effects, contexts and tables (§10.3, §10.5), and
//! whether something can wait (§11.4(2)) are three answers to one question:
//! what does this node make happen? It is answered here, once. Nothing here
//! says what an error set or an effect set *is*: who computes them folds over
//! [`Act`]s, and so do the rules that follow a path through functions, such as
//! that of guards (§12.6(2)).
//!
//! | Module | Has |
//! |---|---|
//! | here | [`Calls`], [`Act`], [`Doer`], [`Unit`], [`Place`] |
//! | [`library`] | what the manifest says of an entry, and the entries that rules know by name |
//! | [`acts`] | the acts of each node: the only match over every kind of node |
//! | `header` | those of a route beside its body |
//! | `tables` | what a deletion reaches, and which policy governs an action |
//! | [`follow`] | who runs where a function value is called or given, and what a stream runs |
//! | [`held`] | what may be found in the values of a type |
//! | `later` | which streams of rows may be read when what is around them is over, and what is sent then |
//! | [`order`] | the strongly connected components, and what is not known |
//!
//! # How to fold
//!
//! Go through [`Order::groups`], and in each of them look for the least
//! fixpoint, by whatever method suits. For a [`Unit::Body`] or a
//! [`Unit::Lambda`], walk its nodes without those of the lambdas in it
//! ([`Calls::unit_nodes`]), and add what each act says; for a body, what
//! [`Calls::header`] says too. A [`Unit::Values`] runs each of
//! [`Calls::values`], and a [`Unit::Decoder`] has the acts of
//! [`Calls::decoder`]. What a unit has found so far is looked up for
//! [`Doer::Unit`]. Rules:
//!
//! 1. An act says what its node does by itself, *beside* the nodes in it. A
//!    lambda is in no node: it is a unit, and the node that is given it, or that makes
//!    it, has an act that says so.
//! 2. `Runs` counts in full. `Names` counts in full but for waiting. What
//!    `Given` counts for is said by its [`Place`]. At [`Place::Page`] only the
//!    contexts and the tables count, and no effect does, now or later, nor an
//!    `sql` literal.
//! 3. `catch` is no act. It takes errors from what its operand throws, so
//!    whoever computes errors goes up the tree.
//! 4. A unit keeps apart what comes from policies, in two parts: what a `sudo`
//!    around it switches off, and what nothing switches off any more
//!    (§21.5(1)). [`Act::Policy`] adds to the first part, or to the second if it
//!    is `is_later`. `Runs`, that of
//!    [`Unit::Values`] too, takes over both parts as they are, and so does
//!    `Given`, of whatever, where the place [`is_over`](Place::is_over). But
//!    for [`Place::Sudo`] only the second part is taken: the first is what it
//!    switches off. `Names` and any other `Given` add both parts to the second.
//!    Where [`Calls::policies_are_off`], nothing is added to the first part, by
//!    whatever act, and all else as anywhere. At the end the two together are
//!    what the unit's policies do. What a policy throws that `is_later` comes out
//!    of whoever reads, like what a [`Place::Producer`] throws.
//! 5. The condition of a policy has no [`Act::Policy`], since no other policy
//!    applies in it. The contexts that it reads count with all that they do.
//! 6. For an error node there is no act. Nothing is reported for it, and
//!    [`Gaps`] says where one makes an answer too small.
//!
//! # What belongs to a statement
//!
//! A relation, a projection or an operation that starts at the row of the
//! statement around it is a part of that statement (§18.3(3), §18.6(4), (5)):
//! `it` in the projection of a query, in a policy and in the changes of an
//! `update`, and the parameter of a lambda that an operation is given. Such a
//! part has [`Act::Reads`] and [`Act::Policy`] for the tables that it reaches,
//! and no [`Act::Does`]: it has no effect and does not wait. One that starts at
//! a row that the program has is sent by itself, wherever it stands.
//!
//! The statements of a stream of rows are sent when somebody reads it (§18.7).
//! If that may be after what is around the call, the [`Act::Policy`] of whatever
//! is sent then `is_later`: of the query, wherever in the body it was built, and
//! of each part that starts at a row of it. The rest is done where it stands
//! and stays as it is. Where the query may be the work of a function of the
//! program, there is a `Given` at [`Place::Kept`] beside the act by which that
//! runs. So what its policies do is in the second part as well; no other answer
//! changes.
//!
//! If the program calls or names one of its functions there, that counts as it
//! is written (§10.3(2)): to the function the row is one at hand.

pub mod acts;
pub mod follow;
mod header;
pub mod held;
mod later;
pub mod library;
pub mod order;
mod tables;
#[cfg(test)]
mod tests;

use crate::hir::{BodyId, ContextRef, ExprId, IdVec, LambdaId, LocalId, Node, Program, WalkEvent};
use crate::ty::{DefId, EntryRef, Id, SiteId, Ty, TypeId};
use acts::{Acts, Shared};
use library::Library;
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_sig::Effects;
use std::sync::OnceLock;
use tables::Tables;

pub use held::{DecoderId, Holds, can_hold};
pub use library::{EntryInfo, Known};
pub use order::{Gaps, Order};
pub use tables::Deletion;

/// Something of the program that does something, and that is answered for by
/// itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Unit {
    /// A body, without the lambdas in it.
    Body(BodyId),
    /// A lambda, without those in it.
    Lambda(BodyId, LambdaId),
    /// Whatever a function value of this type can be (§10.3(4)):
    /// [`Calls::values`] lists it. It has no slots.
    Values(TypeId),
    /// The reading of a value from outside (§24.4): the defaults of the fields
    /// that may be absent, and the keys that are looked up. [`Calls::decoder`]
    /// has its acts, among them the decoders of what is in the type. It has no
    /// slots.
    Decoder(DecoderId),
}

/// Who does it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Doer<'p> {
    /// A unit of the program. An entry written in Ryo is one, if the program
    /// has its body.
    Unit(Unit),
    /// An entry of the library, of which [`Library`] knows what it does.
    Entry {
        /// The entry.
        entry: EntryRef,
        /// The type arguments.
        type_args: &'p [Ty],
    },
    /// A `client` function: its header has slots of its own.
    Client(DefId),
    /// A parameter that the body's own declaration has. That of a lambda counts
    /// by its type. It can wait; all else is counted by whoever gives it
    /// (§10.3).
    Param(LocalId),
    /// Some function value of which nothing more is said here. It can wait.
    Value,
}

/// Where a function is given, which decides what of it counts for the node
/// that is given it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Place {
    /// To an entry that has finished with it when the call returns.
    Library,
    /// The same, for a `sudo` of which nothing is left when it is over:
    /// policies are off (§21.5(1)).
    Sudo,
    /// To something of the program, which may run it and may keep it. Also to a
    /// `sudo` whose value may hold a query, a stream or a `Response`: then
    /// something of the block may be sent after it, when policies are on again.
    /// And the default of a parameter that a `Deferred` leaves out.
    Handed,
    /// For a parameter of another type than a function's: it is kept there and
    /// may run later, so neither its errors nor its waiting count. Also a
    /// function that may have built a query whose rows are read later: it has run,
    /// which another act beside this one says, and its policies are still to come.
    Kept,
    /// To `error_page` or `invalid`, for each route that the option holds for. It
    /// has a turn of its own when that of the route has failed (§13.6(3)). So
    /// nothing that it does is done by the route: no effect at any time, no error
    /// and no waiting. What it reads the route can read, since a context that
    /// refuses callers guards the route wherever that is (§12.6(2)). Only a
    /// [header](Calls::header) has it.
    Page,
    /// To `after_commit`: no errors, and its effects go to the slot for them.
    AfterCommit,
    /// To `after_response`: the same with the other slot.
    AfterResponse,
    /// To `each` or `fold` of a connection: no errors (§16.5).
    Message,
    /// To `stream`: it runs when somebody reads (§16.1).
    Producer,
    /// To a table operation, as a part of its statement. Whatever in it has no
    /// need of the row runs in the program, where the operation stands, so it
    /// can throw and wait there (§18.3(3)). Nothing here says which part that
    /// is, so all of it counts.
    Statement,
    /// A branch of a `parallel`.
    Branch,
}

impl Place {
    /// Whether what it throws comes out of the node.
    #[must_use]
    pub const fn throws(self) -> bool {
        match self {
            Place::Library
            | Place::Sudo
            | Place::Handed
            | Place::Producer
            | Place::Statement
            | Place::Branch => true,
            Place::Kept
            | Place::Page
            | Place::AfterCommit
            | Place::AfterResponse
            | Place::Message => false,
        }
    }

    /// Whether the node can wait if it can.
    #[must_use]
    pub const fn waits(self) -> bool {
        match self {
            Place::Library
            | Place::Sudo
            | Place::Handed
            | Place::AfterCommit
            | Place::AfterResponse
            | Place::Message
            | Place::Producer
            | Place::Statement
            | Place::Branch => true,
            Place::Kept | Place::Page => false,
        }
    }

    /// Whether it is over before the node is, so that a `sudo` around the node
    /// holds for it.
    #[must_use]
    pub const fn is_over(self) -> bool {
        match self {
            Place::Library | Place::Sudo | Place::Message | Place::Statement | Place::Branch => {
                true
            }
            Place::Handed
            | Place::Kept
            | Place::Page
            | Place::AfterCommit
            | Place::AfterResponse
            | Place::Producer => false,
        }
    }
}

/// One thing that a node does by itself, apart from the nodes in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act<'p> {
    /// It does this by itself, as a construct of the language: no doer and no
    /// table is needed to say it.
    Does {
        /// The effects.
        effects: Effects,
        /// Whether it can wait.
        waits: bool,
    },
    /// It runs this.
    Runs(Doer<'p>),
    /// It makes a value of this, which something may run later.
    Names(Doer<'p>),
    /// It is given this, and [`Place`] says what counts.
    Given {
        /// Where.
        place: Place,
        /// What.
        what: Doer<'p>,
    },
    /// It reads a context. The body of the context is a `Runs` beside it.
    Context(ContextRef),
    /// It reads a table.
    Reads(DefId),
    /// It writes a table.
    Writes(DefId),
    /// A policy is a part of its statement: what the condition reads and
    /// throws counts, not its waiting.
    Policy {
        /// The condition.
        site: SiteId,
        /// Whether a row that it refuses makes the statement throw
        /// `Forbidden` (§9.8(5)).
        refuses: bool,
        /// Whether its statement may be sent when what is around the node is
        /// over: it belongs to a stream of rows, and nothing says that somebody
        /// reads it before (§18.7). No `sudo` around the node reaches it, nor does
        /// a `catch` that is over before the reader is.
        is_later: bool,
    },
    /// It runs an `sql` literal.
    Sql,
}

/// The acts of all bodies of a program.
#[derive(Debug)]
pub struct Calls<'p> {
    program: &'p Program,
    library: &'p Library,
    bodies: IdVec<BodyId, Acts<'p>>,
    values: FxHashMap<TypeId, Vec<Doer<'p>>>,
    streams: FxHashMap<TypeId, Vec<(BodyId, ExprId)>>,
    decoders: IdVec<DecoderId, Vec<Act<'p>>>,
    /// Which of them can wait, by the slots. Found when somebody asks.
    decoders_wait: OnceLock<IdVec<DecoderId, bool>>,
    tables: Tables,
    /// The units in which something is not known.
    unknown: FxHashSet<Unit>,
    /// The types whose values hold no markup, among those that are encoded.
    plain: FxHashSet<Ty>,
}

impl<'p> Calls<'p> {
    /// Finds them, in one walk over each body, and one more over a body that
    /// makes a stream of rows. No slot is read.
    #[must_use]
    pub fn new(program: &'p Program, library: &'p Library) -> Calls<'p> {
        let mut shared = Shared::new(program, library);
        let bodies = program.bodies().ids();
        let bodies: Vec<Acts<'p>> = bodies.map(|id| acts::of_body(&mut shared, id)).collect();
        let mut bodies: IdVec<BodyId, Acts<'p>> = bodies.into();
        header::of_routes(&mut shared, &mut bodies);
        let decoders = shared.decoders();
        let acts = bodies.iter().flat_map(|(_, acts)| acts.all());
        let plain = library::plain(program, library, acts);
        Calls {
            program,
            library,
            bodies,
            values: shared.values,
            streams: shared.streams,
            decoders,
            decoders_wait: OnceLock::new(),
            tables: shared.tables,
            unknown: shared.unknown,
            plain,
        }
    }

    /// The program.
    #[must_use]
    pub const fn program(&self) -> &'p Program {
        self.program
    }

    /// What the entries of the library do.
    #[must_use]
    pub const fn library(&self) -> &'p Library {
        self.library
    }

    /// What a node does by itself, apart from the nodes in it.
    #[must_use]
    pub fn acts(&self, body: BodyId, node: Node) -> &[Act<'p>] {
        self.bodies[body].of(node)
    }

    /// What the runtime does before it calls the body of a route, or beside it:
    /// it finds the values of the parameters (§12.4), and calls the functions
    /// that the options in force name or have written in them (§12.8). Nothing
    /// for any other body. It is a part of the unit of the body for all slots
    /// but `can_wait`, as far as the [`Place`] of a function lets it count.
    #[must_use]
    pub fn header(&self, body: BodyId) -> &[Act<'p>] {
        &self.bodies[body].header
    }

    /// Whether policies are off in the unit that this lambda is, or, without
    /// one, in the body outside its lambdas (§21.5(1), §29.6(2)).
    #[must_use]
    pub fn policies_are_off(&self, body: BodyId, lambda: Option<LambdaId>) -> bool {
        self.bodies[body].policies_are_off(lambda)
    }

    /// The functions and lambdas that are used as values of a type, each once.
    #[must_use]
    pub fn values(&self, ty: TypeId) -> &[Doer<'p>] {
        self.values.get(&ty).map_or(&[], Vec::as_slice)
    }

    /// The calls of the library that make a stream of this type out of what they
    /// are given: of a producer, or of other streams. Where such a function is
    /// used as a value, its name is here and stands for all calls of the value. A
    /// stream that comes from the library as it is has none.
    ///
    /// The type is the one that they are made with. Whoever has a stream may know it by
    /// another one, which lacks refinements of the items (§5.11, row 6), and has to ask
    /// for all types that can have become that.
    #[must_use]
    pub fn streams(&self, ty: TypeId) -> &[(BodyId, ExprId)] {
        self.streams.get(&ty).map_or(&[], Vec::as_slice)
    }

    /// The types of those streams, in the order of their numbers.
    #[must_use]
    pub fn stream_types(&self) -> Vec<TypeId> {
        let mut types: Vec<TypeId> = self.streams.keys().copied().collect();
        types.sort_unstable();
        types
    }

    /// The types of all functions that are used as values, or are called
    /// through one, in the order of their numbers.
    #[must_use]
    pub fn value_types(&self) -> Vec<TypeId> {
        let mut types: Vec<TypeId> = self.values.keys().copied().collect();
        types.sort_unstable();
        types
    }

    /// What a decoder does, as if it were one node.
    #[must_use]
    pub fn decoder(&self, id: DecoderId) -> &[Act<'p>] {
        &self.decoders[id]
    }

    /// The decoders of the program.
    pub fn decoders(&self) -> impl Iterator<Item = DecoderId> + use<'p> {
        self.decoders.ids()
    }

    /// What the deletion of a row of this table does to others.
    #[must_use]
    pub fn deletion(&self, table: DefId) -> &Deletion {
        self.tables.deletion(table)
    }

    /// The nodes of a unit, each after what is in it, without those of the
    /// lambdas in it. Nothing for [`Unit::Values`] and [`Unit::Decoder`].
    #[must_use]
    pub fn unit_nodes(&self, unit: Unit) -> Vec<Node> {
        unit_nodes(self.program, unit)
    }

    /// Whether something in the unit itself is not known. [`Gaps`] says it with
    /// all that the unit uses.
    fn has_gap(&self, unit: Unit) -> bool {
        self.unknown.contains(&unit)
    }

    /// Whether an entry with these type arguments can wait by itself, whatever
    /// function it is given. One that encodes its argument can only if there may
    /// be markup in that (D-71). Where that is not known it can: for an entry
    /// that is in no manifest, and for type arguments with which the program
    /// does not use it.
    #[must_use]
    pub fn entry_waits(&self, entry: EntryRef, type_args: &[Ty]) -> bool {
        self.library.get(entry).is_none_or(|info| {
            let encodes = info.known == Some(Known::Encodes);
            info.waits && (!encodes || type_args.iter().any(|ty| !self.plain.contains(ty)))
        })
    }

    /// Whether a node can wait by itself (§11.4(2)): whether one of its acts
    /// [can](Self::act_waits).
    ///
    /// The fixpoint asks this with what it has found so far, and lowering with
    /// what stands in the slots, so the two cannot differ.
    #[must_use]
    pub fn waits(&self, body: BodyId, node: Node, known: &dyn Fn(Unit) -> bool) -> bool {
        let mut acts = self.acts(body, node).iter();
        acts.any(|act| self.act_waits(act, known))
    }

    /// Whether whoever has the act can wait for it. `known` says it of a body, a
    /// lambda or a decoder, of which one can if one of its acts can. It is not
    /// asked about anything else.
    #[must_use]
    pub fn act_waits(&self, act: &Act<'p>, known: &dyn Fn(Unit) -> bool) -> bool {
        let doer = |doer: &Doer<'p>| match doer {
            Doer::Unit(Unit::Values(_)) | Doer::Client(_) | Doer::Param(_) | Doer::Value => true,
            Doer::Unit(unit) => known(*unit),
            Doer::Entry { entry, type_args } => self.entry_waits(*entry, type_args),
        };
        match act {
            Act::Does { waits, .. } => *waits,
            Act::Runs(who) => doer(who),
            Act::Given { place, what } => place.waits() && doer(what),
            Act::Names(_)
            | Act::Context(_)
            | Act::Reads(_)
            | Act::Writes(_)
            | Act::Policy { .. }
            | Act::Sql => false,
        }
    }

    /// Whether a unit can wait, by the slots. One whose slot is not computed can.
    pub(crate) fn unit_can_wait(&self, unit: Unit) -> bool {
        let slots = match unit {
            Unit::Body(id) => &self.program.body(id).slots,
            Unit::Lambda(id, lambda) => &self.program.body(id).lambda(lambda).slots,
            Unit::Values(_) => return true,
            Unit::Decoder(id) => return self.decoders_wait.get_or_init(|| self.waiting())[id],
        };
        slots.can_wait.unwrap_or(true)
    }

    /// Which decoders can wait, by the slots of the defaults that they run. It
    /// is found for all of them at once, and holds as long as the program is
    /// borrowed: until then nobody fills a slot.
    fn waiting(&self) -> IdVec<DecoderId, bool> {
        let mut holders = vec![Vec::new(); self.decoders.len()];
        let mut found = Vec::new();
        for (id, acts) in self.decoders.iter() {
            for act in acts {
                if let Act::Runs(Doer::Unit(Unit::Decoder(held))) = act {
                    holders[held.index()].push(id);
                } else if self.act_waits(act, &|unit| self.unit_can_wait(unit)) {
                    found.push(id);
                }
            }
        }
        let mut answers = vec![false; self.decoders.len()];
        while let Some(id) = found.pop() {
            if !std::mem::replace(&mut answers[id.index()], true) {
                found.append(&mut holders[id.index()]);
            }
        }
        answers.into()
    }
}

fn unit_nodes(program: &Program, unit: Unit) -> Vec<Node> {
    let (id, own, start) = match unit {
        Unit::Body(id) => (id, None, Node::Expr(program.body(id).root)),
        Unit::Lambda(id, lambda) => (id, Some(lambda), Node::Lambda(lambda)),
        Unit::Values(_) | Unit::Decoder(_) => return Vec::new(),
    };
    let mut nodes = Vec::new();
    let mut walk = program.body(id).walk_from(start);
    while let Some(event) = walk.next() {
        match event {
            WalkEvent::Enter(Node::Lambda(lambda)) if Some(lambda) != own => {
                walk.skip_children();
            }
            WalkEvent::Leave(Node::Lambda(lambda)) if Some(lambda) != own => {}
            WalkEvent::Leave(node) => nodes.push(node),
            WalkEvent::Enter(_) => {}
        }
    }
    nodes
}
