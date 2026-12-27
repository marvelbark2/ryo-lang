//! The least facts on what comes out of what, as far as somebody wants them.
//!
//! [`refusals`](super::refusals) knows the program and says on which [`Way`]s a fact
//! can hold. What follows from the ways is worked out here, and nothing in here
//! knows what a call, a `catch` or a stream is.
//!
//! A program has *units*: bodies, lambdas, streams, and what else something can come
//! out of. A lambda and a stream stand in another unit, the one *around* them. What
//! is known of a unit are the four kinds of [`About`], and a fact says for each of the
//! two errors whether it may come out, and whether that is sure ([`Out`]).
//!
//! # The least facts
//!
//! A way hands on the common part of all that it needs, and a fact is all that its
//! ways hand on. They start from nothing and grow, so a ring of ways that only need
//! each other hands on nothing. A fact grows at most four times, once for each of its
//! bits, and then those ways are looked at again that need it. One about what is around
//! a value can grow some more times: see there.
//!
//! # Out of a lambda
//!
//! Whoever wants to know if a parameter is let out has to know for each call of it
//! whether what is thrown there gets as far as the unit that has the parameter. There
//! can be many lambdas between the two, and any of them can use any parameter around
//! it. Facts about pairs of them would be as many as their product.
//!
//! But a name of a lambda is known only within the unit right around it. All that
//! runs the lambda stands in there, and whatever leaves the lambda and gets further out
//! leaves that unit, too. So one fact for each lambda says all: whether what leaves the
//! lambda leaves the unit right around it ([`About::Leaves`]). A way from a call to the
//! owner of the parameter needs that of each lambda between the two, whatever the
//! parameter is.
//!
//! Such a way goes outwards for each of the four bits alone, and stops at the first
//! lambda that does not have the bit yet. It goes on from there when the lambda gets
//! it. So it passes each lambda once for each bit.
//!
//! # What is around a value
//!
//! If nobody knows which lambda somebody runs, nobody knows either what the parameters
//! around it were given: each is some function of its type. That is one more fact for
//! such a lambda, [`About::Around`]. It would depend on the parameters, for what comes
//! from a parameter counts only as long as it has not reached the parameter's owner.
//! Of all parameters that let the same error out, the one whose owner is furthest out
//! counts the longest. So a fact keeps for each error how deep the owner of that one
//! stands, and none of the others matters. It also grows when an owner further out is
//! found, for each error at most once for each lambda around it.

use super::flow::step;
use crate::calls::follow::ParamOf;
use crate::hir::{BodyId, Node};
use rustc_hash::FxHashMap;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// For each of the two errors a bit that says that it may come out, and one that
/// says that this is sure. Nothing is sure that may not be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Out(u8);

impl Out {
    pub(super) const NONE: Out = Out(0);
    pub(super) const ALL: Out = Out(0b1111);
    /// Both, and nothing is sure.
    pub(super) const MAY: Out = Out(0b0011);
    const BITS: usize = 4;

    /// One of the two errors, for sure.
    pub(super) const fn of(error: usize) -> Out {
        Out(0b0101 << error)
    }

    const fn bit(bit: usize) -> Out {
        Out(1 << bit)
    }

    pub(super) const fn and(self, other: Out) -> Out {
        Out(self.0 & other.0)
    }

    pub(super) const fn or(self, other: Out) -> Out {
        Out(self.0 | other.0)
    }

    pub(super) const fn without(self, other: Out) -> Out {
        Out(self.0 & !other.0)
    }

    const fn has(self, bit: usize) -> bool {
        self.0 & (1 << bit) != 0
    }

    const fn may(self, error: usize) -> bool {
        self.has(error)
    }

    pub(super) const fn is_sure(self, error: usize) -> bool {
        self.has(2 + error)
    }
}

/// Where something is that cannot be followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Spot {
    pub(super) body: BodyId,
    /// The place of the node in the walk over the body.
    pub(super) place: u32,
    pub(super) node: Node,
}

/// The nearest one for a fact: how far it is, and where.
type Doubt = (u32, Spot);

/// What a fact is about. Units go by their numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum About {
    /// What the program itself throws comes out of the unit.
    Written(u32),
    /// What a function throws that this parameter is given comes out of the unit. The
    /// parameter is one of the unit, or of what is around it.
    Param(u32, ParamOf),
    /// What comes out of this lambda or stream comes out of the unit around it, too.
    Leaves(u32),
    /// What some functions throw comes out of this lambda or stream, if the parameters
    /// around it are given any functions of their types.
    Around(u32),
}

/// A way on which a fact can hold.
#[derive(Debug, Clone, Copy)]
pub(super) struct Way {
    pub(super) from: Origin,
    /// A fact that it needs, too.
    pub(super) gate: Option<About>,
    /// What it lets through at most. Nothing is sure in it if the way stands for
    /// something that cannot be followed.
    pub(super) lets: Out,
    /// Where it is in the program. One that belongs to no node has none, and then it
    /// does not take the sureness away, or nobody asks why something is not sure.
    pub(super) spot: Option<Spot>,
}

/// What a way starts from.
#[derive(Debug, Clone, Copy)]
pub(super) enum Origin {
    /// Nothing that would have to be known.
    Always,
    Fact(About),
    /// Something that happens in the first unit. It counts if it gets as far as the
    /// second, which is the same one or around it.
    Within(u32, u32),
    /// What the program throws in the first unit, which stands for the functions of a
    /// type, given for a parameter of the second. Only for [`About::Around`].
    Given(u32, u32),
}

/// All that is known so far.
#[derive(Debug, Default)]
pub(super) struct Facts {
    /// For each unit the one around it, and how many there are around it in all.
    units: Vec<(Option<u32>, u32)>,
    facts: Vec<Fact>,
    numbers: FxHashMap<About, u32>,
    terms: Vec<Term>,
    climbs: Vec<Climb>,
    /// The facts whose ways nobody has asked for yet.
    wanted: Vec<u32>,
    /// The facts that have grown since the ways that need them were looked at.
    grown: Vec<u32>,
    /// How many terms there were when the last question was answered.
    explained: usize,
}

#[derive(Debug)]
struct Fact {
    about: About,
    out: Out,
    /// Whether it waits in [`Facts::grown`].
    waits: bool,
    /// Only for [`About::Around`], and there for each error: how deep the owner of the
    /// parameter stands that is owned furthest out.
    owners: [u32; 2],
    /// For each error that may come out and is not sure. A list of values has none,
    /// for no search leads there.
    doubts: [Option<Doubt>; 2],
    users: Vec<User>,
}

/// Who is to be looked at when a fact grows.
#[derive(Debug, Clone, Copy)]
enum User {
    Term(u32),
    /// A climb that stands at this lambda for one of its bits.
    Climb(u32, u8),
}

/// A [`Way`] by the numbers of the facts.
#[derive(Debug, Clone, Copy)]
struct Term {
    to: u32,
    lets: Out,
    gate: Option<u32>,
    source: Source,
    spot: Option<Spot>,
}

#[derive(Debug, Clone, Copy)]
enum Source {
    Always,
    Fact(u32),
    Climb(u32),
    /// A fact, and how deep the owner of the parameter stands.
    Given(u32, u32),
}

/// How far outwards a term has come from `inner` on its way to `outer`.
#[derive(Debug, Clone, Copy)]
struct Climb {
    term: u32,
    inner: u32,
    outer: u32,
    /// For each bit the unit that it has reached. `None` until the bit is needed.
    at: [Option<u32>; Out::BITS],
    /// The bits that have arrived.
    out: Out,
}

/// The places that were found and not looked at yet, each for a fact and an error.
type Heap = BinaryHeap<Reverse<(Doubt, u32, usize)>>;

pub(super) fn number(count: usize) -> u32 {
    u32::try_from(count).expect("it is numbered by `u32`")
}

impl Facts {
    /// Adds a unit with nothing around it, and returns its number.
    pub(super) fn add_unit(&mut self) -> u32 {
        self.units.push((None, 0));
        number(self.units.len() - 1)
    }

    /// Puts a unit into another one, whose own place is known.
    pub(super) fn put_into(&mut self, unit: u32, around: u32) {
        let (_, depth) = self.units[around as usize];
        self.units[unit as usize] = (Some(around), depth + 1);
    }

    pub(super) fn around(&self, unit: u32) -> Option<u32> {
        self.units[unit as usize].0
    }

    /// The number of a fact. Whoever asks for one wants it.
    pub(super) fn want(&mut self, about: About) -> u32 {
        let new = number(self.facts.len());
        let number = *self.numbers.entry(about).or_insert(new);
        if number == new {
            self.facts.push(Fact {
                about,
                out: Out::NONE,
                waits: false,
                owners: [u32::MAX; 2],
                doubts: [None; 2],
                users: Vec::new(),
            });
            self.wanted.push(new);
        }
        number
    }

    /// A fact whose ways are to be added now, all of them. `None` if there is no such
    /// fact any more. Then all that is wanted is as large as it gets, and stays so.
    pub(super) fn next(&mut self) -> Option<(u32, About)> {
        loop {
            if let Some(fact) = self.wanted.pop() {
                return Some((fact, self.facts[fact as usize].about));
            }
            let fact = self.grown.pop()?;
            self.hand_on(fact);
        }
    }

    pub(super) fn out(&self, fact: u32) -> Out {
        self.facts[fact as usize].out
    }

    // ── The least facts ────────────────────────────────────────────────────

    pub(super) fn add(&mut self, to: u32, way: Way) {
        let Way {
            from,
            gate,
            lets,
            spot,
        } = way;
        let term = number(self.terms.len());
        let gate = gate.map(|gate| self.want(gate));
        let source = match from {
            Origin::Always => Source::Always,
            Origin::Fact(about) => Source::Fact(self.want(about)),
            Origin::Within(inner, outer) if inner == outer => Source::Always,
            Origin::Within(inner, outer) => {
                self.climbs.push(Climb {
                    term,
                    inner,
                    outer,
                    at: [None; Out::BITS],
                    out: Out::NONE,
                });
                Source::Climb(number(self.climbs.len() - 1))
            }
            Origin::Given(some, owner) => {
                let (_, depth) = self.units[owner as usize];
                Source::Given(self.want(About::Written(some)), depth)
            }
        };
        self.terms.push(Term {
            to,
            lets,
            gate,
            source,
            spot,
        });
        for fact in gate.into_iter().chain(source.fact()) {
            self.facts[fact as usize].users.push(User::Term(term));
        }
        self.look(term);
    }

    /// What a term lets through, whatever it starts from.
    fn through(&self, term: &Term) -> Out {
        let gate = term.gate.map_or(Out::ALL, |gate| self.out(gate));
        term.lets.and(gate)
    }

    fn look(&mut self, term: u32) {
        step(1);
        let term = self.terms[term as usize];
        let through = self.through(&term);
        let (from, owners) = match term.source {
            Source::Always => (Out::ALL, [0; 2]),
            Source::Fact(fact) => {
                let fact = &self.facts[fact as usize];
                (fact.out, fact.owners)
            }
            Source::Given(fact, depth) => (self.out(fact), [depth; 2]),
            Source::Climb(climb) => {
                for bit in 0..Out::BITS {
                    let Climb { inner, at, .. } = &mut self.climbs[climb as usize];
                    if through.has(bit) && at[bit].is_none() {
                        at[bit] = Some(*inner);
                        self.climb(climb, bit);
                    }
                }
                (self.climbs[climb as usize].out, [0; 2])
            }
        };
        self.grow(term.to, through.and(from), owners);
    }

    /// Goes outwards for one bit, as far as that is known to go. Then it has arrived,
    /// or it waits at the lambda where it stands.
    fn climb(&mut self, climb: u32, bit: usize) {
        let Climb { outer, at, .. } = self.climbs[climb as usize];
        let mut at = at[bit].expect("it has started");
        while at != outer {
            step(1);
            let Some(around) = self.around(at) else {
                // The other one is not around it, so nothing gets there. No program is
                // like that: a parameter is known only inside of what has it, and so is
                // whatever runs a lambda by its name.
                return;
            };
            let leaves = self.want(About::Leaves(at));
            let leaves = &mut self.facts[leaves as usize];
            if !leaves.out.has(bit) {
                let bit = u8::try_from(bit).expect("there are four");
                leaves.users.push(User::Climb(climb, bit));
                break;
            }
            at = around;
        }
        let climb = &mut self.climbs[climb as usize];
        climb.at[bit] = Some(at);
        if at == outer {
            climb.out = climb.out.or(Out::bit(bit));
        }
    }

    /// Looks again at all that needs a fact that has grown.
    fn hand_on(&mut self, number: u32) {
        let fact = &mut self.facts[number as usize];
        fact.waits = false;
        let out = fact.out;
        let mut users = std::mem::take(&mut fact.users);
        users.retain(|&user| match user {
            User::Term(term) => {
                self.look(term);
                true
            }
            User::Climb(_, bit) if !out.has(usize::from(bit)) => true,
            User::Climb(climb, bit) => {
                self.climb(climb, usize::from(bit));
                let Climb { term, out, .. } = self.climbs[climb as usize];
                if out.has(usize::from(bit)) {
                    self.look(term);
                }
                false
            }
        });
        // A term that was looked at can have started to climb for another bit, and
        // wait here.
        let fact = &mut self.facts[number as usize];
        users.append(&mut fact.users);
        fact.users = users;
    }

    fn grow(&mut self, number: u32, out: Out, owners: [u32; 2]) {
        let fact = &mut self.facts[number as usize];
        let mut more = fact.out.or(out);
        let mut is_new = false;
        if let About::Around(unit) = fact.about {
            let (_, depth) = self.units[unit as usize];
            more = fact.out;
            for (error, owner) in owners.into_iter().enumerate() {
                // Who runs the unit knows what its own parameters are given.
                if out.may(error) && owner < depth && owner < fact.owners[error] {
                    fact.owners[error] = owner;
                    more = more.or(Out::bit(error));
                    is_new = true;
                }
            }
        }
        if more != fact.out || is_new {
            fact.out = more;
            if !std::mem::replace(&mut fact.waits, true) {
                self.grown.push(number);
            }
        }
    }

    // ── Where it is not clear ──────────────────────────────────────────────

    /// The nearest place that takes the sureness away from a fact, for each error
    /// that is not sure. How far it is says the number of ways that lead there, and
    /// each lambda that something has to leave counts like one. Among several as near
    /// it is the first by the number of its body, and then by its place there.
    pub(super) fn doubts(&self, fact: u32) -> [Option<Doubt>; 2] {
        self.facts[fact as usize].doubts
    }

    /// Finds these places for all facts that have got their ways since the last time,
    /// the nearest of all first. Those before them rest on none of the new ones.
    pub(super) fn explain(&mut self) {
        let mut heap = Heap::new();
        let first = std::mem::replace(&mut self.explained, self.terms.len());
        for term in first..self.terms.len() {
            for error in 0..2 {
                if let Source::Climb(climb) = self.terms[term].source
                    && self.is_doubt(&self.terms[term], error)
                    && let (_, Some(leaves)) = self.way_out(climb, error)
                {
                    let users = &mut self.facts[leaves as usize].users;
                    users.push(User::Term(number(term)));
                }
                self.doubt(number(term), error, &mut heap);
            }
        }
        while let Some(Reverse((doubt, number, error))) = heap.pop() {
            step(1);
            let fact = &mut self.facts[number as usize];
            if fact.doubts[error].is_some() {
                continue;
            }
            fact.doubts[error] = Some(doubt);
            for &user in &self.facts[number as usize].users {
                if let User::Term(term) = user {
                    self.doubt(term, error, &mut heap);
                }
            }
        }
    }

    /// Whether an error may come along a term to a fact that is not sure of it.
    fn is_doubt(&self, term: &Term, error: usize) -> bool {
        let from = match term.source {
            Source::Always => Out::ALL,
            Source::Fact(fact) | Source::Given(fact, _) => self.out(fact),
            Source::Climb(climb) => self.climbs[climb as usize].out,
        };
        self.through(term).and(from).may(error) && !self.out(term.to).is_sure(error)
    }

    /// Says why what a term hands on is not sure, if that is known by now: because of
    /// a lambda that it has to leave, because of the term itself, or else because of
    /// what it needs.
    fn doubt(&self, term: u32, error: usize, heap: &mut Heap) {
        step(1);
        let term = &self.terms[term as usize];
        let known = &self.facts[term.to as usize];
        if known.doubts[error].is_some() || !self.is_doubt(term, error) {
            return;
        }
        let mut found = |(far, spot): Doubt| heap.push(Reverse(((far, spot), term.to, error)));
        let mut lambdas = 0;
        if let Source::Climb(climb) = term.source {
            let leaves;
            (lambdas, leaves) = self.way_out(climb, error);
            if let Some(leaves) = leaves {
                if let Some((far, spot)) = self.doubts(leaves)[error] {
                    found((lambdas + far, spot));
                }
                return;
            }
        }
        if !term.lets.is_sure(error) {
            if let Some(spot) = term.spot {
                found((lambdas, spot));
            }
            return;
        }
        for fact in term.gate.into_iter().chain(term.source.fact()) {
            if let Some((far, spot)) = self.doubts(fact)[error] {
                found((lambdas + far + 1, spot));
            }
        }
    }

    /// The outermost lambda on the way of a climb of which it is not sure that the
    /// error leaves it, and how many there are outside of that one: all of them if
    /// there is none. The error may leave each of them.
    fn way_out(&self, climb: u32, error: usize) -> (u32, Option<u32>) {
        let Climb { inner, outer, .. } = self.climbs[climb as usize];
        let (mut lambdas, mut doubtful) = (0, None);
        let mut at = inner;
        while at != outer
            && let Some(around) = self.around(at)
        {
            step(1);
            let leaves = self.numbers[&About::Leaves(at)];
            if self.out(leaves).is_sure(error) {
                lambdas += 1;
            } else {
                (lambdas, doubtful) = (0, Some(leaves));
            }
            at = around;
        }
        (lambdas, doubtful)
    }
}

impl Source {
    fn fact(self) -> Option<u32> {
        match self {
            Source::Fact(fact) | Source::Given(fact, _) => Some(fact),
            Source::Always | Source::Climb(_) => None,
        }
    }
}
