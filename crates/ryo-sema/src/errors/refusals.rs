//! Who turns callers away: which bodies let out an `Unauthorized` or a `Forbidden`
//! from the text of the program itself (§12.6(2) and §12.10(1)).
//!
//! # One question
//!
//! A body refuses by what it throws, by what the functions throw that it calls,
//! and by what a function does with the functions that it is given: one that calls
//! its parameter lets the errors of that out, and one that catches them, stores the
//! parameter or never calls it does not. All of this is one question here, since a
//! call of a parameter is taken to throw *the parameter*. Whoever calls a function
//! that lets a parameter out puts what it gives in the place of it.
//!
//! For each there is an [`Out`]: for each of the two errors, whether it may come out,
//! and whether that is sure. What cannot be followed gives no more than *may*: a call
//! through any function value that is no parameter, no lambda, no name and no
//! immutable `let` for one of these, a function among the arguments of such a call or
//! of a call of a parameter, and a stream that is read. It counts by its type, as
//! everything of that type that is a value anywhere ([`Key::Some`]). A stream may have
//! had another type when it was made, so for that there is a list of its own
//! ([`Key::Read`]). Only one that is read where it is made counts as itself. Control flow is left aside, as for the sets: a call in a branch is as
//! sure as any.
//!
//! # How it is found
//!
//! A body is read once, when something in it is first wanted, and what it says is kept
//! as [`Link`]s: what comes out of one unit comes out of another too, less what the
//! `catch`es around the place take, and if it stands for something that is given to a
//! callee, only as far as the callee lets that parameter out. That is all that this
//! module knows of a program. Which facts follow from the links is worked out in
//! [`facts`](super::facts): `open` says for each fact that is wanted by which links it
//! can hold.
//!
//! There is a fact for each unit, two more for each lambda and stream, and one for each
//! parameter that somebody gives a function for. None is for a lambda and a parameter
//! together. A link is looked at when something grows that it needs. That happens a few
//! times for each, and where it is about what is around a value once more for each
//! lambda around that. A call of a parameter, and what runs a lambda, has to be followed
//! out through the lambdas around it. In all this takes O(N + L·D) steps and O(N + L)
//! memory for N nodes and L links, where D is how many lambdas are in each other
//! around a place. The parser has a limit for that (§1.4), and mostly it is one or two.
//!
//! Three things are looked at more than once. The defaults that a call leaves out
//! count anew for each other choice of parameters that some call of the function
//! leaves out. That takes a few links for each default that the call leaves out, and
//! not many besides: see below. Each value is on the list of its type and on one or two
//! for all types; what the types of streams have in common takes steps for their parts,
//! which [`alike`](super::alike) counts. And a function that the library runs counts at
//! each such call for all those of its parameters that take functions: the signature of
//! the library says how many that are.
//!
//! What an answer rests on is complete when it is given, and does not change any more:
//! what a later question reaches for the first time rests on it, and not the other way
//! round. So nothing is worked out twice, and the order of the questions does not
//! matter. Nor does it matter who asks. A context answers for itself, so no link leads
//! out of the body of one, and that holds for the context that is asked about too: what
//! it throws would come back to where it came from.
//!
//! # The defaults of a call
//!
//! A default can use all parameters before its own, and each call gives other functions
//! for these. To follow every use for every choice would take the number of the calls
//! times that of the uses, in steps and in memory. So there is a limit. One parameter is
//! followed for each default that uses any, and 31 more for all defaults of a call
//! together, in the order in which they are declared. That makes 32 if only one of them
//! uses any, which is far more than a function has that people write.
//!
//! What a default uses beyond that is any function of its type there, as if it came out
//! of a list. This is found once for the default and holds for all calls
//! ([`Key::Rest`]). If something of that type refuses, it is not clear whether the call
//! does. It never makes a guard, and it is never passed over.
//!
//! # Where something cannot be followed
//!
//! Each link that takes the sureness away knows its node. If a body only *may*
//! refuse, that of the nearest one is named, and among several as near the first by the
//! number of its body and by its place there. No link out of a [`Key::Some`], a
//! [`Key::Read`] or a [`Key::Stream`] is sure, so the node is always in the body that was
//! asked about or where one can follow it to.
//!
//! # Considered and rejected
//!
//! - *Two steps, first the parameters of all functions and then the refusals.* A
//!   lambda that calls what the function around it was given needs both at once, and
//!   the first step would read functions that nobody asks about.
//! - *Parameters as members of what comes out of a unit, handed on from lambda to
//!   lambda.* That is simpler, and the tests have it as the rules to compare with. But
//!   n lambdas that run each other and use n parameters have n² such members.
//! - *A set of errors for each unit, as in [`flow`](super::flow).* Its errors never
//!   meet, and here one decides whether another counts.
//! - *No limit for the defaults of a call.* Say that some defaults of a function refuse
//!   and others call the parameters that have these. Then a call refuses if it leaves
//!   out two of them of which one uses the other. To tell that for all calls is to look
//!   for a triangle among the pairs of a call and what it leaves out and those of a
//!   default and what it uses. No way is known to do that in a time that grows only
//!   with the number of the pairs.
//! - *The same limit for each default.* A call that leaves out many of them would still
//!   take that many times as long as it is.

use super::alike::{Alike, Group};
use super::facts::{About, Facts, Origin, Out, Spot, Way, number};
use super::flow::step;
use super::known::Written;
use super::scopes::{Scopes, taken};
use crate::calls::follow::{
    Follow, Follower, Function, Lets, ParamOf, Stands, function_params, is_run_by, read_by,
};
use crate::calls::library::library_def;
use crate::calls::{Act, Calls, Doer, Place, Unit};
use crate::hir::{
    Body, BodyId, BodyKind, BodyOwner, ExprId, ExprKind, Handler, LambdaId, Node, Otherwise,
    Program, StmtKind, Subject, WalkEvent,
};
use crate::ty::{DefId, TypeId};
use rustc_hash::{FxHashMap, FxHashSet};

/// What is known of a body for the question whether it is a guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// No.
    Never,
    /// Yes: one of the two errors comes out of it, on a way that the text shows.
    Can,
    /// The text does not show it, and one of the two errors may come out where this node
    /// is. Mostly what it runs is known by its type only, and something of that type lets
    /// one of them out. A stream that is read where it is made counts as itself, and of a
    /// part of markup that is put off the component is known: there it is not clear when
    /// it runs, and so to whom its errors go.
    Unclear {
        /// The body that was asked about, or that of a function, a default or a top-level
        /// `let` that runs with it.
        body: BodyId,
        /// Mostly a call. It can be the `for` over a stream, an operation on a table or
        /// of markup, or the value of a parameter's default. If the call leaves out
        /// defaults that use more parameters than are followed, it can also be where such
        /// a default uses one of the others first. Which of all this it is, the node alone
        /// does not tell, wherever it stands.
        node: Node,
    },
}

/// How many of the parameters that a default uses are followed one by one, if a call
/// leaves out no other one that uses any. The notes at the top say why there is a limit.
const FOLLOWED: usize = 32;

/// Says so of any number of bodies. What one answer took is kept for the others.
#[derive(Debug)]
pub struct Refusals<'c, 'p> {
    calls: &'c Calls<'p>,
    /// `Unauthorized` and `Forbidden`. An error of the program with one of these
    /// names is another one.
    errors: [Option<DefId>; 2],
    lets: Lets,
    alike: Alike,
    numbers: FxHashMap<Key, u32>,
    units: Vec<Reached>,
    links: Vec<Noted>,
    /// The links that a parameter starts, by the outermost unit in which they are. Each
    /// is a call of the parameter, or gives it to somebody.
    uses: FxHashMap<(u32, ParamOf), Vec<u32>>,
    /// Those own parameters of a body that have an entry in `uses`, in their order.
    used: FxHashMap<u32, Vec<u32>>,
    /// The values of the defaults that some call leaves out, where they are functions.
    values: FxHashMap<BodyId, Option<Function>>,
    /// For units that share their own parameters with others: whose they are.
    shared: FxHashMap<(u32, u32), Vec<Shared>>,
    facts: Facts,
}

/// What something can come out of.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    /// A body, a lambda or a decoder.
    Code(Unit),
    /// What the defaults of the parameters at these places do, which a call leaves out,
    /// with the function that is called, if that is one of the program. The parameters
    /// are those of the function, and the defaults name them, too.
    With(Option<BodyId>, Box<[(u32, BodyId)]>),
    /// What a default, or the lambda that is its value, lets out of the parameters that
    /// it uses, from this one of them on. They count by their types here.
    Rest(u32, usize),
    /// What happens when somebody reads the stream that this call makes.
    Stream(BodyId, ExprId),
    /// Some function of this type.
    Some(TypeId),
    /// The reading of some stream that can have a type of this group.
    Read(Group),
    /// Some function or the reading of some stream, whatever its type is, and one whose
    /// type has a type parameter in it: the default of a parameter may have one body for
    /// all type arguments. A type with a type parameter may be any other one here.
    /// Whether the two can be the same is not looked at, so this can be a doubt too many,
    /// and never one too few.
    Any,
    AnyOpen,
}

/// What is known of a unit from the text.
#[derive(Debug)]
struct Reached {
    key: Key,
    /// The body that a lambda or a stream stands in, and else the unit itself.
    root: u32,
    /// Whether its links are there.
    is_read: bool,
    /// The links that lead into it.
    into: Vec<u32>,
    /// Those that lead out of it. Only for lambdas and streams.
    out_of: Vec<u32>,
}

/// A parameter of a unit.
type Param = (u32, ParamOf);

/// Where a link starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Start {
    /// A `throw` or a `require`.
    Written,
    /// Whatever a parameter is given: one of the unit at the end of the link, or of
    /// what is around it. With the type of the parameter, unless that was refused.
    Param(ParamOf, Option<TypeId>),
    Unit(u32),
}

/// What comes out of one unit comes out of another too, less what the `catch`es
/// around the place take. If it stands for something that is given to a callee, only
/// as far as the callee lets that parameter out: this is its gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Link {
    from: Start,
    gate: Option<Param>,
    /// What the `catch`es around it let through. Nothing is sure in it if the link
    /// stands for something that cannot be followed.
    lets: Out,
    to: u32,
}

/// A link with the node that it comes from. One into a list of values has none.
#[derive(Debug, Clone, Copy)]
struct Noted {
    link: Link,
    spot: Option<Spot>,
}

/// Somebody else's parameter. If that one is let out, so is the one that shares it.
#[derive(Debug, Clone, Copy)]
struct Shared {
    from: Param,
    gate: Option<Param>,
    here: Here,
}

/// Where the links lead that a node makes, and what may come along them.
#[derive(Debug, Clone, Copy)]
struct Here {
    to: u32,
    lets: Out,
    spot: Option<Spot>,
}

impl Here {
    const fn less(self, lets: Out) -> Here {
        Here {
            lets: self.lets.and(lets),
            ..self
        }
    }
}

/// The links that one body has made so far. One that says the same again adds
/// nothing, and the first of them has the first place.
type Same = FxHashSet<Link>;

impl<'c, 'p> Refusals<'c, 'p> {
    /// Nothing is looked at yet but the names of the errors.
    #[must_use]
    pub fn new(calls: &'c Calls<'p>) -> Self {
        let program = calls.program();
        step(2 * program.defs().len());
        Refusals {
            calls,
            errors: ["Unauthorized", "Forbidden"].map(|name| library_def(program, name)),
            lets: Lets::default(),
            alike: Alike::default(),
            numbers: FxHashMap::default(),
            units: Vec::new(),
            links: Vec::new(),
            uses: FxHashMap::default(),
            used: FxHashMap::default(),
            values: FxHashMap::default(),
            shared: FxHashMap::default(),
            facts: Facts::default(),
        }
    }

    /// Whether this body turns callers away. What its own parameters throw does not
    /// count: for a function in `use` that is the rest of the request
    /// (§12.10(1)). Neither does what the runtime does around the body of a route.
    pub fn of(&mut self, body: BodyId) -> Refusal {
        let unit = self.unit(Key::Code(Unit::Body(body)));
        let answer = self.facts.want(About::Written(unit));
        while let Some((fact, about)) = self.facts.next() {
            self.open(fact, about);
        }
        self.facts.explain();
        let out = self.facts.out(answer);
        if out == Out::NONE {
            return Refusal::Never;
        }
        if out.is_sure(0) || out.is_sure(1) {
            return Refusal::Can;
        }
        let nearest = self.facts.doubts(answer).into_iter().flatten().min();
        let (_, Spot { body, node, .. }) = nearest.expect("what is not sure has a place");
        Refusal::Unclear { body, node }
    }

    // ── What there is ──────────────────────────────────────────────────────

    fn unit(&mut self, key: Key) -> u32 {
        // Some value is asked for by its type, whether it is a function or a stream.
        let key = match key {
            Key::Code(Unit::Values(ty)) | Key::Some(ty) => {
                let group = self.alike.group(&self.calls.program().types, ty);
                group.map_or(Key::Some(ty), Key::Read)
            }
            key => key,
        };
        if let Some(&unit) = self.numbers.get(&key) {
            return unit;
        }
        let root = match key {
            Key::Code(Unit::Lambda(id, _)) | Key::Stream(id, _) => {
                Some(self.unit(Key::Code(Unit::Body(id))))
            }
            _ => None,
        };
        let unit = self.facts.add_unit();
        self.numbers.insert(key.clone(), unit);
        self.units.push(Reached {
            key,
            root: root.unwrap_or(unit),
            is_read: false,
            into: Vec::new(),
            out_of: Vec::new(),
        });
        unit
    }

    fn reached(&self, unit: u32) -> &Reached {
        &self.units[unit as usize]
    }

    /// Whether it is a lambda or a stream, which has something around it.
    fn is_inner(&self, unit: u32) -> bool {
        self.reached(unit).root != unit
    }

    /// Finds the ways on which a fact can hold. All links that they need are there
    /// when the units have been read that the fact is about.
    fn open(&mut self, fact: u32, about: About) {
        step(1);
        match about {
            About::Written(unit) => {
                self.read(unit);
                let is_list = matches!(
                    self.reached(unit).key,
                    Key::Some(_) | Key::Read(_) | Key::Any | Key::AnyOpen
                );
                for n in 0..self.reached(unit).into.len() {
                    let link = self.reached(unit).into[n];
                    let from = match self.links[link as usize].link.from {
                        Start::Written => Origin::Always,
                        // That is told by the fact about the parameter.
                        Start::Param(..) => continue,
                        Start::Unit(from) => {
                            // Nobody who has a value knows what is around it.
                            if is_list && self.is_inner(from) {
                                self.way(fact, link, Origin::Fact(About::Around(from)));
                            }
                            Origin::Fact(About::Written(from))
                        }
                    };
                    self.way(fact, link, from);
                }
            }
            About::Param(unit, param) => {
                self.read(unit);
                let used = (self.reached(unit).root, param);
                for n in 0..self.uses.get(&used).map_or(0, Vec::len) {
                    let link = self.uses[&used][n];
                    let place = self.links[link as usize].link.to;
                    self.way(fact, link, Origin::Within(place, unit));
                }
                if let ParamOf::Own(n) = param {
                    self.share(fact, unit, n);
                }
            }
            About::Leaves(unit) => {
                self.read(unit);
                let Some(around) = self.facts.around(unit) else {
                    return;
                };
                for n in 0..self.reached(unit).out_of.len() {
                    let link = self.reached(unit).out_of[n];
                    let place = self.links[link as usize].link.to;
                    // A `let` outside of all functions is known elsewhere, too. There
                    // is no parameter around its lambda.
                    if self.reached(place).root == self.reached(unit).root {
                        self.way(fact, link, Origin::Within(place, around));
                    }
                }
            }
            About::Around(unit) => {
                self.read(unit);
                for n in 0..self.reached(unit).into.len() {
                    let link = self.reached(unit).into[n];
                    let from = match self.links[link as usize].link.from {
                        Start::Param(param, ty) => match self.given(unit, param, ty) {
                            Some(given) => given,
                            None => continue,
                        },
                        Start::Unit(from)
                            if self.is_inner(from)
                                && self.reached(from).root == self.reached(unit).root =>
                        {
                            Origin::Fact(About::Around(from))
                        }
                        Start::Unit(_) | Start::Written => continue,
                    };
                    self.way(fact, link, from);
                }
            }
        }
    }

    fn way(&mut self, fact: u32, link: u32, from: Origin) {
        let Noted { link, spot } = self.links[link as usize];
        let way = Way {
            from,
            gate: link.gate.map(|(unit, param)| About::Param(unit, param)),
            lets: link.lets,
            spot,
        };
        self.facts.add(fact, way);
    }

    /// The ways for an own parameter of a unit that shares it with others.
    fn share(&mut self, fact: u32, unit: u32, n: u32) {
        let own = ParamOf::Own(n);
        if let Key::With(Some(function), _) = self.reached(unit).key {
            let from = (self.unit(Key::Code(Unit::Body(function))), own);
            let here = Here {
                to: unit,
                lets: Out::ALL,
                spot: None,
            };
            self.shared_way(
                fact,
                Shared {
                    from,
                    gate: None,
                    here,
                },
            );
        }
        for at in 0..self.shared.get(&(unit, n)).map_or(0, Vec::len) {
            self.shared_way(fact, self.shared[&(unit, n)][at]);
        }
    }

    fn shared_way(&mut self, fact: u32, shared: Shared) {
        let Shared { from, gate, here } = shared;
        let way = Way {
            from: Origin::Fact(About::Param(from.0, from.1)),
            gate: gate.map(|(unit, param)| About::Param(unit, param)),
            lets: here.lets,
            spot: here.spot,
        };
        self.facts.add(fact, way);
    }

    /// Some function of the type of a parameter, if the parameter is one of what is
    /// around this unit.
    fn given(&mut self, unit: u32, param: ParamOf, ty: Option<TypeId>) -> Option<Origin> {
        let (Key::Code(Unit::Lambda(id, _)) | Key::Stream(id, _)) = self.reached(unit).key else {
            return None;
        };
        let owner = match param {
            ParamOf::Own(_) => self.reached(unit).root,
            ParamOf::Lambda(lambda, _) => self.unit(Key::Code(Unit::Lambda(id, lambda))),
        };
        if owner == unit {
            return None;
        }
        Some(Origin::Given(self.unit(Key::Some(ty?)), owner))
    }

    /// Finds the links into a unit, once.
    fn read(&mut self, unit: u32) {
        if std::mem::replace(&mut self.units[unit as usize].is_read, true) {
            return;
        }
        let mut same = Same::default();
        let here = Here {
            to: unit,
            lets: Out::ALL,
            spot: None,
        };
        // For a list: nothing says which of those on it is meant, so none is sure. Who reads
        // it is not sure either, so no answer needs this. It makes what is known of a list
        // true by itself.
        let some = here.less(Out::MAY);
        match self.reached(unit).key.clone() {
            // A body is read as a whole: a lambda can use what is known before it.
            Key::Code(Unit::Lambda(..)) | Key::Stream(..) => self.read(self.reached(unit).root),
            Key::Code(Unit::Body(id)) => self.read_body(id),
            Key::Code(Unit::Decoder(id)) => {
                for act in self.calls.decoder(id) {
                    self.act(&mut same, here, act, false);
                }
            }
            Key::Code(Unit::Values(ty)) | Key::Some(ty) => {
                self.functions(&mut same, some, ty);
                let types = &self.calls.program().types;
                let others = self.others(&mut same, some, types.has_param(ty.as_ty()));
                for (n, _) in function_params(types, ty.as_ty()) {
                    let own = ParamOf::Own(n);
                    self.shares(some, n, (others, own), None);
                }
            }
            Key::Read(group) => {
                for ty in self.alike.made(self.calls, group) {
                    self.streams(&mut same, some, ty);
                }
                self.others(&mut same, some, group.is_open);
            }
            key @ (Key::Any | Key::AnyOpen) => {
                let types = &self.calls.program().types;
                let is_listed = |ty: &TypeId| key == Key::Any || types.has_param(ty.as_ty());
                let (functions, streams) = (self.calls.value_types(), self.calls.stream_types());
                step(functions.len() + streams.len());
                for ty in functions.into_iter().filter(is_listed) {
                    self.functions(&mut same, some, ty);
                }
                for ty in streams.into_iter().filter(is_listed) {
                    self.streams(&mut same, some, ty);
                }
            }
            Key::With(_, left_out) => self.with(&mut same, here, &left_out),
            Key::Rest(by, from) => self.rest(&mut same, here, by, from),
        }
    }

    /// Adds a link from here, if anything can come along it.
    fn link(&mut self, same: &mut Same, here: Here, from: Start, gate: Option<Param>) {
        step(1);
        let Here { to, lets, spot } = here;
        let link = Link {
            from,
            gate,
            lets,
            to,
        };
        if lets == Out::NONE || !same.insert(link) {
            return;
        }
        let new = number(self.links.len());
        self.links.push(Noted { link, spot });
        self.units[to as usize].into.push(new);
        match from {
            Start::Written => {}
            Start::Param(param, _) => {
                let root = self.reached(to).root;
                let uses = self.uses.entry((root, param)).or_default();
                if uses.is_empty()
                    && let ParamOf::Own(n) = param
                {
                    self.used.entry(root).or_default().push(n);
                }
                uses.push(new);
            }
            Start::Unit(from) if self.is_inner(from) => {
                self.units[from as usize].out_of.push(new);
            }
            Start::Unit(_) => {}
        }
    }

    /// Says that an own parameter of the unit here is let out where another one is.
    fn shares(&mut self, here: Here, n: u32, from: Param, gate: Option<Param>) {
        step(1);
        let shared = self.shared.entry((here.to, n)).or_default();
        shared.push(Shared { from, gate, here });
    }

    // ── What a body has ────────────────────────────────────────────────────

    fn read_body(&mut self, id: BodyId) {
        let calls = self.calls;
        let program = calls.program();
        if is_of_library(program, id) {
            return;
        }
        let body = program.body(id);
        let mut same = Same::default();
        let mut lets = std::mem::take(&mut self.lets);
        let mut follower = Follower::new(calls, &mut lets, id);
        let mut scopes = Scopes::new();
        // What comes out of the operand of each `catch` as far as the unit.
        let mut catches: Vec<Out> = Vec::new();
        let mut place = 0;
        for event in body.walk() {
            step(1);
            let node = match event {
                WalkEvent::Enter(node) => node,
                WalkEvent::Leave(node) => {
                    scopes.leave(node);
                    continue;
                }
            };
            if let Node::Lambda(lambda) = node {
                let around = self.unit(Key::Code(own(id, scopes.stand.lambda)));
                let lambda = self.unit(Key::Code(Unit::Lambda(id, lambda)));
                self.facts.put_into(lambda, around);
            }
            scopes.enter(body, node);
            place += 1;
            let around = scopes.stand.catch;
            let around = around.map_or(Out::ALL, |catch| catches[catch as usize]);
            let mut is_markup = false;
            if let Node::Expr(expr) = node {
                match &body.expr(expr).kind {
                    ExprKind::Catch { handler, .. } => {
                        catches.push(around.without(self.takes(body, handler)));
                    }
                    ExprKind::Operation { subject, .. } => {
                        is_markup = matches!(subject, Subject::Markup);
                    }
                    _ => {}
                }
            }
            let written = self.written(body, node);
            let acts = calls.acts(id, node);
            let follow = follower.enter(node);
            if written.is_none() && acts.is_empty() && follow.is_none() {
                continue;
            }
            let here = Here {
                to: self.unit(Key::Code(own(id, scopes.stand.lambda))),
                lets: around,
                spot: Some(Spot {
                    body: id,
                    place,
                    node,
                }),
            };
            if let Some(error) = written {
                let here = here.less(Out::of(error));
                self.link(&mut same, here, Start::Written, None);
            }
            for act in acts {
                self.act(&mut same, here, act, is_markup);
            }
            if let Some(follow) = follow {
                self.follow(&mut same, here, &follow);
            }
        }
        self.lets = lets;
        let root = self.unit(Key::Code(Unit::Body(id)));
        if let Some(used) = self.used.get_mut(&root) {
            used.sort_unstable();
        }
    }

    /// Which of the two errors a node throws by itself.
    fn written(&self, body: &Body, node: Node) -> Option<usize> {
        let program = self.calls.program();
        let operand = match node {
            Node::Expr(expr) => match body.expr(expr).kind {
                ExprKind::Throw(operand) => operand,
                _ => return None,
            },
            Node::Stmt(stmt) => match body.stmt(stmt).kind {
                StmtKind::Require { otherwise, .. } => match otherwise {
                    Otherwise::Error(operand) => operand,
                    // It throws `Forbidden` (§9.5).
                    Otherwise::Bare => return self.errors[1].map(|_| 1),
                    Otherwise::Message(_) => return None,
                },
                _ => return None,
            },
            Node::Pat(_) | Node::Lambda(_) => return None,
        };
        match Written::of(program, body, operand) {
            Written::Declared(error) => self.errors.iter().position(|&own| own == Some(error)),
            Written::Any | Written::Nothing => None,
        }
    }

    /// What a `catch` with this handler takes.
    fn takes(&self, body: &Body, handler: &Handler) -> Out {
        let (takes_all, named) = taken(body, handler);
        if takes_all {
            return Out::ALL;
        }
        let mut takes = Out::NONE;
        for (n, error) in self.errors.iter().enumerate() {
            if error.is_some_and(|error| named.contains(&error)) {
                takes = takes.or(Out::of(n));
            }
        }
        takes
    }

    /// What runs by its name, or by no name at all: functions, the defaults of
    /// fields and columns, and those of what is read from outside.
    fn act(&mut self, same: &mut Same, here: Here, act: &Act<'_>, is_markup: bool) {
        step(1);
        let (unit, here) = match act {
            Act::Runs(Doer::Unit(unit @ (Unit::Body(_) | Unit::Decoder(_)))) => (*unit, here),
            // A `Deferred` that leaves an argument out runs its default here or with the
            // component, which is later (§14.7).
            Act::Given {
                place: Place::Handed,
                what: Doer::Unit(unit @ Unit::Body(_)),
            } if is_markup => (*unit, here.less(Out::MAY)),
            _ => return,
        };
        self.give(same, here, Function::untyped(Stands::Unit(unit)), None);
    }

    /// What the calls of function values run, what is given to somebody, and
    /// what is read.
    fn follow(&mut self, same: &mut Same, mut here: Here, follow: &Follow) {
        if follow.makes_a_stream
            && let Some(Spot {
                body,
                node: Node::Expr(made),
                ..
            }) = here.spot
        {
            let stream = self.unit(Key::Stream(body, made));
            self.facts.put_into(stream, here.to);
            // A `catch` around it is over when somebody reads.
            here.to = stream;
            here.lets = Out::ALL;
        }
        for &function in &follow.runs {
            self.run(same, here, function);
        }
        for &stream in &follow.reads {
            self.give(same, here, Function::untyped(stream), None);
        }
        let Some(callee) = follow.callee else { return };
        if follow.left_out.is_empty() {
            self.give(same, here, callee, None);
            for &(n, given) in &follow.given {
                if let Some((gate, lets)) = self.gate(callee, n) {
                    self.give(same, here.less(lets), given, gate);
                }
            }
            return;
        }
        let function = match callee.what {
            Stands::Unit(Unit::Body(id)) if !is_apart(self.calls.program(), id) => Some(id),
            _ => None,
        };
        let with = self.unit(Key::With(function, follow.left_out.as_slice().into()));
        self.link(same, here, Start::Unit(with), None);
        for &(n, given) in &follow.given {
            let gate = (with, ParamOf::Own(n));
            self.give(same, here, given, Some(gate));
        }
    }

    /// Something runs here, as far as the gate lets it out.
    fn give(&mut self, same: &mut Same, here: Here, what: Function, gate: Option<Param>) {
        let (from, lets) = match what.what {
            Stands::Unit(Unit::Body(id)) if is_apart(self.calls.program(), id) => return,
            Stands::Unit(unit) => (Start::Unit(self.unit(Key::Code(unit))), Out::ALL),
            Stands::Param(param) => {
                let ty = what.type_id(&self.calls.program().types);
                (Start::Param(param, ty), Out::ALL)
            }
            Stands::Stream(body, made) => {
                (Start::Unit(self.unit(Key::Stream(body, made))), Out::MAY)
            }
            Stands::Some(ty) => (Start::Unit(self.unit(Key::Some(ty))), Out::MAY),
            // What the library throws by itself was not written by the program. But
            // the streams that it reads may have been.
            Stands::Entry(entry) => {
                for ty in read_by(self.calls.program(), entry, what.ty) {
                    let stream = Function::untyped(Stands::Some(ty));
                    self.give(same, here, stream, gate);
                }
                return;
            }
            Stands::Nothing => return,
        };
        self.link(same, here.less(lets), from, gate);
    }

    /// Something that the program does not write runs a function here. Nobody says
    /// what it gives to it, so a function that it gives is any of its type.
    fn run(&mut self, same: &mut Same, here: Here, function: Function) {
        self.give(same, here, function, None);
        let types = &self.calls.program().types;
        for (n, ty) in function_params(types, function.ty) {
            let given = Function {
                what: Stands::Nothing,
                ty,
            };
            if let Some(ty) = given.type_id(types)
                && let Some((gate, _)) = self.gate(function, n)
            {
                self.give(same, here, Function::untyped(Stands::Some(ty)), gate);
            }
        }
    }

    /// The parameter of a function at this place, and how sure it is that this is the
    /// function: what is given for it counts as far as the parameter is let out. There
    /// is no parameter to ask for if it is let out in any case. `None` if nothing is.
    fn gate(&mut self, function: Function, n: u32) -> Option<(Option<Param>, Out)> {
        let program = self.calls.program();
        let (key, param, lets) = match function.what {
            Stands::Unit(Unit::Body(id)) if is_apart(program, id) => return None,
            Stands::Unit(unit) => (Key::Code(unit), param_of(unit, n), Out::ALL),
            Stands::Param(_) | Stands::Some(_) => {
                let ty = function.type_id(&program.types)?;
                (Key::Some(ty), ParamOf::Own(n), Out::MAY)
            }
            Stands::Entry(entry) => {
                return is_run_by(program, entry, n).then_some((None, Out::ALL));
            }
            Stands::Stream(..) | Stands::Nothing => return None,
        };
        Some((Some((self.unit(key), param)), lets))
    }

    /// A function that is called without the arguments for some parameters. The
    /// defaults run before it, and each can name the parameters before its own
    /// (§9.8(2)). What one throws by itself is an act of the call, and so is what the
    /// function throws. Here is what a default does with those parameters, and that its
    /// value, if that is a function, runs where the function lets the parameter out that
    /// the value is for.
    ///
    /// Of the parameters that a default uses, the first is followed in any case, and
    /// `FOLLOWED - 1` more for all defaults of the call together.
    fn with(&mut self, same: &mut Same, here: Here, left_out: &[(u32, BodyId)]) {
        let mut more = FOLLOWED - 1;
        for &(n, id) in left_out {
            step(1);
            let default = self.unit(Key::Code(Unit::Body(id)));
            self.read(default);
            let used = self.used.get(&default).map_or(0, Vec::len);
            let count = used.min(1 + more);
            more -= count.saturating_sub(1);
            let value = self.value(id);
            let runs = Some((here.to, ParamOf::Own(n)));
            let (by, gate) = match value.map(|value| value.what) {
                // Then the default is nothing else, and all that it uses stands in there.
                Some(Stands::Unit(unit @ Unit::Lambda(place, _))) if place == id => {
                    (self.unit(Key::Code(unit)), runs)
                }
                _ => (default, None),
            };
            for at in 0..count {
                let before = self.used[&default][at];
                self.shares(here, before, (by, ParamOf::Own(before)), gate);
            }
            if count < used {
                let rest = self.unit(Key::Rest(by, count));
                self.link(same, here, Start::Unit(rest), gate);
            }
            let Some(value) = value else { continue };
            let here = Here {
                spot: Some(Spot {
                    body: id,
                    // Before all that is in it.
                    place: 0,
                    node: Node::Expr(self.calls.program().body(id).root),
                }),
                ..here
            };
            self.give(same, here, value, runs);
        }
    }

    /// The function that is the value of a default, if it is one. It is looked for once,
    /// since that goes through all parameters which the default names.
    fn value(&mut self, id: BodyId) -> Option<Function> {
        if let Some(&value) = self.values.get(&id) {
            return value;
        }
        step(self.calls.program().body(id).params.len());
        let value = Follower::new(self.calls, &mut self.lets, id).value();
        self.values.insert(id, value);
        value
    }

    /// One of the parameters that a default uses, as if it had some function of the type
    /// from a list, and then those after it. Their place is where the default uses them first.
    fn rest(&mut self, same: &mut Same, here: Here, by: u32, from: usize) {
        let default = self.reached(by).root;
        let used = &self.used[&default];
        let (own, is_last) = (ParamOf::Own(used[from]), from + 1 == used.len());
        if !is_last {
            let others = self.unit(Key::Rest(by, from + 1));
            self.link(same, here, Start::Unit(others), None);
        }
        let first = self.uses[&(default, own)][0];
        let Noted { link, spot } = self.links[first as usize];
        if let Start::Param(_, Some(ty)) = link.from {
            let here = Here { spot, ..here };
            let what = Function::untyped(Stands::Some(ty));
            self.give(same, here, what, Some((by, own)));
        }
    }

    /// What some value of a type can be though it is not on the list of that type: all
    /// that has a type parameter in its own, and everything if the type has one. Returns
    /// the unit for them.
    fn others(&mut self, same: &mut Same, here: Here, is_open: bool) -> u32 {
        let others = self.unit(if is_open { Key::Any } else { Key::AnyOpen });
        self.link(same, here, Start::Unit(others), None);
        others
    }

    /// Every function of this type that is a value somewhere.
    fn functions(&mut self, same: &mut Same, here: Here, ty: TypeId) {
        let calls = self.calls;
        let program = calls.program();
        for doer in calls.values(ty) {
            if let Doer::Entry { entry, .. } = doer {
                let (what, ty) = (Stands::Entry(*entry), ty.as_ty());
                self.give(same, here, Function { what, ty }, None);
            }
            let runs: &dyn Fn(u32) -> bool = match doer {
                Doer::Unit(Unit::Body(id)) if is_apart(program, *id) => &|_| true,
                Doer::Entry { entry, .. } => &|n| is_run_by(program, *entry, n),
                Doer::Unit(unit) => {
                    let from = self.unit(Key::Code(*unit));
                    self.link(same, here, Start::Unit(from), None);
                    for (n, _) in function_params(&program.types, ty.as_ty()) {
                        self.shares(here, n, (from, param_of(*unit, n)), None);
                    }
                    continue;
                }
                Doer::Client(_) | Doer::Param(_) | Doer::Value => continue,
            };
            // One of the library lets out what it runs.
            for (n, ty) in function_params(&program.types, ty.as_ty()) {
                if runs(n) {
                    let what = Stands::Param(ParamOf::Own(n));
                    self.run(same, here, Function { what, ty });
                }
            }
        }
    }

    /// Every stream that is made with this type somewhere.
    fn streams(&mut self, same: &mut Same, here: Here, ty: TypeId) {
        for &(body, made) in self.calls.streams(ty) {
            let from = self.unit(Key::Stream(body, made));
            self.link(same, here, Start::Unit(from), None);
        }
    }
}

/// The unit that a node stands in, by the lambda around it.
fn own(id: BodyId, lambda: Option<LambdaId>) -> Unit {
    match lambda {
        Some(lambda) => Unit::Lambda(id, lambda),
        None => Unit::Body(id),
    }
}

/// The parameter at this place of a function.
fn param_of(unit: Unit, n: u32) -> ParamOf {
    match unit {
        Unit::Lambda(_, lambda) => ParamOf::Lambda(lambda, n),
        Unit::Body(_) | Unit::Values(_) | Unit::Decoder(_) => ParamOf::Own(n),
    }
}

/// Whether a body answers for itself: that of a context, or one of the library.
fn is_apart(program: &Program, id: BodyId) -> bool {
    program.body(id).kind == BodyKind::Context || is_of_library(program, id)
}

fn is_of_library(program: &Program, id: BodyId) -> bool {
    let owner = match program.body(id).owner {
        BodyOwner::Def(def) => def,
        BodyOwner::Site(site) => program.sites()[site].owner,
        BodyOwner::EntryDefault { .. } => return true,
    };
    program.module_of(owner).is_none()
}
