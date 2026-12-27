//! The least fixpoint of effects, contexts and tables, and that of waiting.
//!
//! # How it is kept
//!
//! Each unit is read once. What stays of its nodes is what they do by
//! themselves, and a list of uses without repeats: which other unit, and
//! [`How`] what that one does becomes a part of this one. The nodes are never
//! looked at again.
//!
//! What a unit does is kept in three [`Record`]s, which differ in what a `sudo`
//! around the unit does to them. Each has three sets of effects and a bit for
//! `sql` ([`Marks`]), and three lists: contexts, tables read and tables
//! written.
//!
//! What is known spreads from a unit to its users until nobody learns anything
//! new ([`Spread`]). The marks go first, all at once. The items of the lists
//! follow in blocks of 64, for each of which a unit has a word in each record
//! ([`Words`]). When a block has come to rest, its bits are written to the lists
//! of the units that it reached, and to no others. So the memory is that of the
//! slots, and the work at most the uses times what the slots hold: mostly far
//! less, as 64 items travel together.
//!
//! Units that use nothing come first, and in a cycle one that is used comes
//! before its user wherever that is possible ([`ranks`]). Without cycles each
//! unit is visited once for the marks and once for each block that reaches it.
//!
//! Rejected:
//!
//! - *One set of facts for a whole group of [`Order`].* The units of a group do
//!   not agree: a `sudo` in a cycle keeps a policy from some of them.
//! - *A set of bits for each unit, all blocks at once.* That takes the units times
//!   the tables also where each unit uses two of them.
//! - *Each item by itself.* That was the first version. It has the same bound, and
//!   took several times as long for a large program in which most is reached from
//!   everywhere.
//! - *Rounds over a group until nothing changes*, as the fold in the tests of
//!   `calls` does: a long cycle in an unlucky order needs as many rounds as it
//!   has units.
//!
//! What can wait is a question of its own (D-47): one bit, and only the uses
//! that [`Calls::act_waits`] asks about.

use super::Inferred;
use super::marks::{Marks, When};
use super::units::Units;
use crate::calls::{Act, Calls, Doer, Order, Place, Unit};
use crate::hir::{BodyOwner, ContextRef, DefKind, OptionDecl, Parent, Program, Slots, Verb};
use crate::ty::{DefId, Id};
use crate::web::routes;
use rustc_hash::FxHashMap;
use ryo_sig::{Effect, Effects};
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// Finds everything, and says how many steps it took: how often a loop looked
/// at an act, a use or an item of a list.
pub(super) fn run(calls: &Calls<'_>, order: &Order) -> (Inferred, usize) {
    let units = Units::of(calls);
    let clients = of_clients(calls.program());
    let mut read = Read {
        calls,
        units: &units,
        clients: &clients,
        facts: Facts::new(calls.program()),
        marks: Vec::with_capacity(units.len()),
        items: Vec::new(),
        uses: Vec::with_capacity(units.len()),
        waits: Vec::with_capacity(units.len()),
        waits_for: Vec::new(),
        steps: 0,
    };
    for &unit in units.all() {
        read.unit(unit);
    }
    let Read {
        facts,
        marks: own,
        items,
        uses,
        waits,
        waits_for,
        steps,
        ..
    } = read;
    let mut spread = Spread::new(ranks(&units, order, &uses), &uses);
    // The two before looked at each use as well.
    spread.steps += steps + 2 * spread.users.len();
    let own: Vec<(usize, [Marks; RECORDS])> = own.into_iter().enumerate().collect();
    let mut marks = vec![<[Marks; RECORDS]>::default(); units.len()];
    spread.run(&own, &mut marks);
    let mut lists = vec![Lists::default(); units.len()];
    facts.spread(items, &mut spread, &mut lists);
    let mut steps = spread.steps;
    let waits = waiting(waits, waits_for, &mut steps);

    let mut inferred = Inferred::default();
    let all = units.all().iter().zip(marks).zip(lists).zip(waits);
    for (((&unit, marks), lists), waits) in all {
        match unit {
            Unit::Body(body) => inferred.bodies.push((body, slots(marks, lists, waits))),
            Unit::Lambda(body, lambda) => {
                inferred
                    .lambdas
                    .push((body, lambda, slots(marks, lists, waits)));
            }
            Unit::Values(_) | Unit::Decoder(_) => {}
        }
    }
    inferred.clients = clients.into_iter().collect();
    inferred.clients.sort_unstable_by_key(|&(def, _)| def);
    (inferred, steps)
}

/// The effect of each `client` function, by its verb and by whether it says
/// that it can be repeated (§10.2).
fn of_clients(program: &Program) -> FxHashMap<DefId, Effects> {
    let types = &program.types;
    let is_idempotent = |option: &OptionDecl| {
        types.text(option.name.symbol) == "idempotent"
            && routes::flag(program, option.site) == Some(true)
    };
    let functions = program.defs().iter().filter_map(|(id, def)| {
        let DefKind::ClientFn(function) = &def.kind else {
            return None;
        };
        let around = match def.parent {
            Parent::Def(client) => program.def(client).kind.options(),
            Parent::Library(_) | Parent::Module(_) => &[],
        };
        let effect = if function.options.iter().chain(around).any(is_idempotent) {
            Effect::NetIdem
        } else {
            match function.verb {
                Verb::Get => Effect::NetRead,
                Verb::Put | Verb::Delete => Effect::NetIdem,
                Verb::Post | Verb::Patch | Verb::Ws => Effect::NetWrite,
            }
        };
        Some((id, Effects::NONE.with(effect)))
    });
    functions.collect()
}

/// Which part of a unit's answer something belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Record {
    /// What it does itself, and what it uses does.
    Own,
    /// What the policies do that a `sudo` around the unit switches off.
    First,
    /// What the policies do that nothing switches off any more.
    Second,
}

const RECORDS: usize = 3;

impl Record {
    const ALL: [Record; RECORDS] = [Record::Own, Record::First, Record::Second];
}

/// What becomes of the records of what a unit uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Parts {
    /// Each stays what it is.
    AsTheyAre,
    /// The first part is dropped.
    WithoutFirst,
    /// Both parts of policies go to the second.
    ToSecond,
    /// It is the condition of a policy: all that it does goes to this part.
    PolicyFirst,
    /// The same with the other part.
    PolicySecond,
}

/// How what one unit does becomes a part of what another does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct How {
    parts: Parts,
    /// `None` where none of its effects count, and what it reads does.
    when: Option<When>,
}

impl How {
    const RUNS: How = How {
        parts: Parts::AsTheyAre,
        when: Some(When::Now),
    };

    const NAMES: How = How {
        parts: Parts::ToSecond,
        when: Some(When::Now),
    };

    fn given(place: Place) -> How {
        let parts = if place == Place::Sudo {
            Parts::WithoutFirst
        } else if place.is_over() {
            Parts::AsTheyAre
        } else {
            Parts::ToSecond
        };
        How {
            parts,
            when: When::of(place),
        }
    }

    /// The same in a unit in which policies are off: nothing is added to its
    /// first part.
    const fn with_policies_off(self) -> How {
        let parts = match self.parts {
            Parts::AsTheyAre => Parts::WithoutFirst,
            parts => parts,
        };
        How { parts, ..self }
    }

    /// Where a record of what is used goes.
    const fn record(self, from: Record) -> Option<Record> {
        match (self.parts, from) {
            (Parts::PolicyFirst, _) => Some(Record::First),
            (Parts::PolicySecond, _) => Some(Record::Second),
            (_, Record::Own) => Some(Record::Own),
            (Parts::AsTheyAre, Record::First) => Some(Record::First),
            (Parts::WithoutFirst, Record::First) => None,
            (Parts::ToSecond, Record::First) | (_, Record::Second) => Some(Record::Second),
        }
    }
}

/// Something that a unit knows, in each record, and that its users learn.
trait Grows: Copy + Default + PartialEq {
    /// Adds what is used to its user.
    fn learn(&mut self, used: &Self, how: How);
}

impl Grows for [Marks; RECORDS] {
    fn learn(&mut self, used: &Self, how: How) {
        let Some(when) = how.when else {
            return;
        };
        for from in Record::ALL {
            if let Some(to) = how.record(from) {
                let to = &mut self[to as usize];
                *to = to.union(when.marks(used[from as usize]));
            }
        }
    }
}

/// For a block of items which of them a unit has, by record.
type Words = [u64; RECORDS];

impl Grows for Words {
    fn learn(&mut self, used: &Self, how: How) {
        for from in Record::ALL {
            if let Some(to) = how.record(from) {
                self[to as usize] |= used[from as usize];
            }
        }
    }
}

/// How many items a block has.
const BLOCK: usize = u64::BITS as usize;

/// The lists that a unit has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum List {
    Contexts,
    Read,
    Written,
}

/// How the items of the lists are numbered: by list, then by id. That is the
/// order in which the slots have them.
#[derive(Debug, Clone, Copy)]
struct Facts {
    /// One more than the definitions: 0 stands for `req`.
    span: usize,
}

impl Facts {
    fn new(program: &Program) -> Facts {
        Facts {
            span: program.defs().len() + 1,
        }
    }

    /// The number of an item.
    fn item(self, list: List, def: Option<DefId>) -> u32 {
        let place = def.map_or(0, |def| def.index() + 1);
        small(list as usize * self.span + place)
    }

    /// Which list an item belongs to, and what it is there.
    fn read(self, item: u32) -> (List, Option<DefId>) {
        let item = item as usize;
        let list = match item / self.span {
            0 => List::Contexts,
            1 => List::Read,
            _ => List::Written,
        };
        (list, (item % self.span).checked_sub(1).map(DefId::new))
    }

    /// Spreads the items that units have by themselves, each with its unit, and
    /// writes the lists.
    fn spread(self, mut items: Vec<(u32, u32)>, spread: &mut Spread, lists: &mut [Lists]) {
        items.sort_unstable();
        items.dedup();
        let mut known = vec![Words::default(); lists.len()];
        let mut own = Vec::new();
        let mut block = Vec::with_capacity(BLOCK);
        let mut all = items.chunk_by(|a, b| a.0 == b.0).peekable();
        while let Some(units) = all.next() {
            for &(_, unit) in units {
                let mut words = Words::default();
                words[Record::Own as usize] = 1 << block.len();
                own.push((unit as usize, words));
            }
            block.push(self.read(units[0].0));
            if block.len() < BLOCK && all.peek().is_some() {
                continue;
            }
            for unit in spread.run(&own, &mut known) {
                let words = std::mem::take(&mut known[unit]);
                spread.steps += lists[unit].add(&block, words);
            }
            own.clear();
            block.clear();
        }
    }
}

/// The lists of a unit, as its slots have them.
#[derive(Debug, Clone, Default)]
struct Lists {
    contexts: Vec<ContextRef>,
    policy_contexts: Vec<ContextRef>,
    read: Vec<DefId>,
    written: Vec<DefId>,
}

impl Lists {
    /// Adds the items of a block, which come after those of the blocks before.
    /// How many it looked at.
    fn add(&mut self, block: &[(List, Option<DefId>)], words: Words) -> usize {
        let [own, first, second] = words;
        let mut left = own | first | second;
        let count = left.count_ones() as usize;
        while left != 0 {
            let n = left.trailing_zeros() as usize;
            let bit = 1 << n;
            left ^= bit;
            match block[n] {
                (List::Contexts, def) => {
                    let context = def.map_or(ContextRef::Request, ContextRef::Def);
                    if own & bit != 0 {
                        self.contexts.push(context);
                    }
                    if (first | second) & bit != 0 {
                        self.policy_contexts.push(context);
                    }
                }
                (List::Read, def) => self.read.extend(def),
                (List::Written, def) => self.written.extend(def),
            }
        }
        count
    }
}

/// The slots that a unit has in the end.
fn slots(marks: [Marks; RECORDS], lists: Lists, can_wait: bool) -> Slots {
    let [own, first, second] = marks;
    let marks = own.union(first).union(second);
    Slots {
        errors: None,
        effects: Some(marks.effects),
        after_commit: Some(marks.after_commit),
        after_response: Some(marks.after_response),
        runs_sql: Some(marks.runs_sql),
        can_wait: Some(can_wait),
        contexts: Some(lists.contexts),
        policy_contexts: Some(lists.policy_contexts),
        tables_read: Some(lists.read),
        tables_written: Some(lists.written),
    }
}

/// What a unit uses, by number, each way once.
type Uses = Vec<(u32, How)>;

/// The one look at each node.
struct Read<'a, 'c, 'p> {
    calls: &'c Calls<'p>,
    units: &'a Units,
    clients: &'a FxHashMap<DefId, Effects>,
    facts: Facts,
    /// What the nodes of each unit do by themselves.
    marks: Vec<[Marks; RECORDS]>,
    /// The same of contexts and tables: the item, and the unit.
    items: Vec<(u32, u32)>,
    uses: Vec<Uses>,
    /// Whether a unit can wait by itself.
    waits: Vec<bool>,
    /// What a unit can wait for, as pairs: that, and the unit.
    waits_for: Vec<(u32, u32)>,
    steps: usize,
}

impl<'p> Read<'_, '_, 'p> {
    fn unit(&mut self, unit: Unit) {
        let calls = self.calls;
        let user = small(self.marks.len());
        self.marks.push([Marks::default(); RECORDS]);
        let mut uses = Vec::new();
        let noted = RefCell::new(Vec::new());
        let note = |unit| {
            noted.borrow_mut().push(unit);
            false
        };
        let mut waits = false;
        match unit {
            Unit::Values(ty) => {
                for doer in calls.values(ty) {
                    self.doer(&mut uses, doer, How::RUNS);
                }
                // Nobody asks: a call through a value can always wait.
                waits = true;
            }
            Unit::Decoder(id) => {
                for act in calls.decoder(id) {
                    self.act(&mut uses, act, false);
                    waits = waits || calls.act_waits(act, &note);
                }
            }
            Unit::Body(body) | Unit::Lambda(body, _) => {
                let lambda = match unit {
                    Unit::Lambda(_, lambda) => Some(lambda),
                    _ => None,
                };
                let is_off = calls.policies_are_off(body, lambda);
                if lambda.is_none() {
                    // It is over before the body is called.
                    for act in calls.header(body) {
                        self.act(&mut uses, act, is_off);
                    }
                }
                for node in calls.unit_nodes(unit) {
                    self.steps += 1;
                    for act in calls.acts(body, node) {
                        self.act(&mut uses, act, is_off);
                        waits = waits || calls.act_waits(act, &note);
                    }
                }
            }
        }
        if !waits {
            let noted = noted.into_inner().into_iter();
            let numbers = noted.filter_map(|unit| self.units.number(unit));
            self.waits_for
                .extend(numbers.map(|used| (small(used), user)));
        }
        self.waits.push(waits);
        uses.sort_unstable();
        uses.dedup();
        self.uses.push(uses);
    }

    /// Adds what an act of the last unit does.
    fn act(&mut self, uses: &mut Uses, act: &Act<'p>, is_off: bool) {
        self.steps += 1;
        let how = |how: How| if is_off { how.with_policies_off() } else { how };
        match act {
            Act::Does { effects, .. } => self.adds(Marks::of(*effects), How::RUNS),
            Act::Sql => {
                let runs_sql = true;
                let marks = Marks::default();
                self.adds(Marks { runs_sql, ..marks }, How::RUNS);
            }
            Act::Runs(doer) => self.doer(uses, doer, how(How::RUNS)),
            Act::Names(doer) => self.doer(uses, doer, how(How::NAMES)),
            Act::Given { place, what } => self.doer(uses, what, how(How::given(*place))),
            Act::Context(ContextRef::Request) => self.has(List::Contexts, None),
            Act::Context(ContextRef::Def(def)) => self.has(List::Contexts, Some(*def)),
            Act::Reads(table) => self.has(List::Read, Some(*table)),
            Act::Writes(table) => self.has(List::Written, Some(*table)),
            Act::Policy { site, is_later, .. } => {
                let parts = match is_later {
                    true => Parts::PolicySecond,
                    false if is_off => return,
                    false => Parts::PolicyFirst,
                };
                let when = Some(When::Now);
                for body in self.calls.program().bodies_of(BodyOwner::Site(*site)) {
                    self.doer(uses, &Doer::Unit(Unit::Body(body)), How { parts, when });
                }
            }
        }
    }

    fn doer(&mut self, uses: &mut Uses, doer: &Doer<'p>, how: How) {
        self.steps += 1;
        let effects = match doer {
            Doer::Unit(unit) => {
                let number = self.units.number(*unit);
                uses.extend(number.map(|used| (small(used), how)));
                return;
            }
            Doer::Entry { entry, .. } => {
                let info = self.calls.library().get(*entry);
                info.map_or(Effects::NONE, |info| info.effects)
            }
            Doer::Client(def) => self.clients.get(def).copied().unwrap_or_default(),
            // Whoever gives the function has the act for it (§10.3).
            Doer::Param(_) | Doer::Value => return,
        };
        self.adds(Marks::of(effects), how);
    }

    /// Adds marks to the last unit.
    fn adds(&mut self, marks: Marks, how: How) {
        let mut used = [Marks::default(); RECORDS];
        used[Record::Own as usize] = marks;
        if let Some(own) = self.marks.last_mut() {
            own.learn(&used, how);
        }
    }

    /// Adds an item to the lists of the last unit.
    fn has(&mut self, list: List, def: Option<DefId>) {
        let unit = small(self.marks.len() - 1);
        self.items.push((self.facts.item(list, def), unit));
    }
}

fn small(number: usize) -> u32 {
    u32::try_from(number).expect("a program has fewer units than that")
}

/// A place for each unit in a row, by unit: what one uses is before it, but for
/// some of the uses in a cycle.
fn ranks(units: &Units, order: &Order, uses: &[Uses]) -> Vec<u32> {
    let mut ranks = vec![None; units.len()];
    let mut next = 0;
    // The units that are entered and not left, each with the uses looked at.
    let mut path: Vec<(usize, usize)> = Vec::new();
    let mut is_entered = vec![false; units.len()];
    let groups = order.groups().flatten();
    // A start in this order meets nothing that comes after its group. It may miss
    // some of the group, which is kept together by policies that are off as
    // well: those are starts of their own.
    for start in groups.filter_map(|&unit| units.number(unit)) {
        if !std::mem::replace(&mut is_entered[start], true) {
            path.push((start, 0));
        }
        while let Some((unit, at)) = path.last_mut() {
            if let Some(&(used, _)) = uses[*unit].get(*at) {
                *at += 1;
                let used = used as usize;
                if !std::mem::replace(&mut is_entered[used], true) {
                    path.push((used, 0));
                }
            } else {
                ranks[*unit] = Some(next);
                next += 1;
                path.pop();
            }
        }
    }
    // The order has every unit.
    ranks.into_iter().map(|rank| rank.unwrap_or(next)).collect()
}

/// Lets units learn what those know that they use.
struct Spread {
    /// The users of all units, one unit after the other, by number.
    users: Vec<(u32, How)>,
    /// Where those of each unit end.
    ends: Vec<usize>,
    ranks: Vec<u32>,
    /// The units that know something their users may not know, by rank.
    pending: BinaryHeap<Reverse<(u32, u32)>>,
    is_pending: Vec<bool>,
    steps: usize,
}

impl Spread {
    fn new(ranks: Vec<u32>, uses: &[Uses]) -> Spread {
        let mut counts = vec![0; uses.len()];
        for &(used, _) in uses.iter().flatten() {
            counts[used as usize] += 1;
        }
        // Where the users of each unit begin. Each that is put in moves it on, so
        // that in the end it is where they end.
        let mut ends = Vec::with_capacity(uses.len());
        let mut total = 0;
        for count in counts {
            ends.push(total);
            total += count;
        }
        let mut users = vec![(0, How::RUNS); total];
        for (user, uses) in uses.iter().enumerate() {
            for &(used, how) in uses {
                let place = &mut ends[used as usize];
                users[*place] = (small(user), how);
                *place += 1;
            }
        }
        Spread {
            users,
            ends,
            pending: BinaryHeap::new(),
            is_pending: vec![false; ranks.len()],
            ranks,
            steps: 0,
        }
    }

    /// Lets spread what units have by themselves. `known` has nothing at first,
    /// and in the end all that a unit and those that it uses have. Which units
    /// know something then, each once.
    fn run<K: Grows>(&mut self, own: &[(usize, K)], known: &mut [K]) -> Vec<usize> {
        let nothing = K::default();
        let mut reached = Vec::new();
        for (unit, more) in own.iter().filter(|(_, more)| *more != nothing) {
            if known[*unit] == nothing {
                reached.push(*unit);
            }
            known[*unit].learn(more, How::RUNS);
            self.put(*unit);
        }
        while let Some(Reverse((_, unit))) = self.pending.pop() {
            let unit = unit as usize;
            self.is_pending[unit] = false;
            let mine = known[unit];
            let start = unit.checked_sub(1).map_or(0, |before| self.ends[before]);
            for at in start..self.ends[unit] {
                self.steps += 1;
                let (user, how) = self.users[at];
                let user = user as usize;
                let before = known[user];
                known[user].learn(&mine, how);
                if known[user] != before {
                    if before == nothing {
                        reached.push(user);
                    }
                    self.put(user);
                }
            }
        }
        reached
    }

    fn put(&mut self, unit: usize) {
        if !std::mem::replace(&mut self.is_pending[unit], true) {
            self.pending.push(Reverse((self.ranks[unit], small(unit))));
        }
    }
}

/// What can wait, from what can by itself and from who waits for whom.
fn waiting(mut waits: Vec<bool>, mut waits_for: Vec<(u32, u32)>, steps: &mut usize) -> Vec<bool> {
    waits_for.sort_unstable();
    let mut pending: Vec<usize> = (0..waits.len()).filter(|&n| waits[n]).collect();
    while let Some(n) = pending.pop() {
        let start = waits_for.partition_point(|&(used, _)| (used as usize) < n);
        let users = waits_for[start..].iter();
        for &(_, user) in users.take_while(|&&(used, _)| used as usize == n) {
            *steps += 1;
            if !std::mem::replace(&mut waits[user as usize], true) {
                pending.push(user as usize);
            }
        }
    }
    waits
}
