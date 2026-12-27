//! What a [`Source`] does, read from its statements by going round until
//! nothing changes.
//!
//! It is written from the rules and knows neither the tree nor its acts: each
//! statement says what it does, sets are sets, and a policy stays a name until
//! the end, when all that its condition does is put in its place.

use super::tree::{Cond, Lambda, Source, Stmt, To, Value, Which};
use ryo_sig::{Effect, Effects};
use std::collections::{BTreeMap, BTreeSet};

/// Something that has an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Who {
    Function(usize),
    Context(usize),
    /// Of a table: for reading, or for writing.
    Policy(usize, bool),
    /// The default of a route.
    Default(usize),
    /// The option of a route that has its page.
    Option(usize),
    Lambda(usize),
    /// Any `() -> void` that is a value somewhere.
    Thunks,
    /// Any `(f: () -> void) -> void` that is one.
    Takers,
}

/// When something happens, seen from whoever has the statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum When {
    Now,
    Commit,
    Response,
    /// In a turn of its own. No answer has it.
    Elsewhere,
}

impl When {
    /// Those of an answer.
    pub const ALL: [When; 3] = [When::Now, When::Commit, When::Response];

    /// What `then` is for a unit that has this run at this time: later wins.
    fn then(self, then: When) -> When {
        self.max(then)
    }
}

/// What becomes of the policies of something that is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Policies {
    /// A `sudo` around the user switches off what it switches off here.
    Same,
    /// This is the `sudo`.
    Off,
    /// It may be anywhere when it runs, so no `sudo` reaches it.
    Exposed,
}

/// What a statement does.
#[derive(Debug, Clone, Copy)]
enum Deed {
    Effect(Effect),
    Waits,
    Sql,
    Context(usize),
    Read(usize),
    Write(usize),
    Policy(usize, bool),
    Uses {
        who: Who,
        policies: Policies,
        when: When,
        /// Whether the user waits when this does.
        waits: bool,
    },
}

/// What a unit does as far as it is known.
#[derive(Debug, Clone, Default, PartialEq)]
struct Known {
    effects: BTreeSet<(When, Effect)>,
    contexts: BTreeSet<usize>,
    read: BTreeSet<usize>,
    written: BTreeSet<usize>,
    sql: bool,
    waits: bool,
    /// The policies that a `sudo` around it switches off.
    switched: BTreeSet<(usize, bool)>,
    exposed: BTreeSet<(When, (usize, bool))>,
}

/// What stands in its slots.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Answer {
    /// By [`When`].
    pub effects: [Effects; 3],
    pub contexts: BTreeSet<usize>,
    pub policy_contexts: BTreeSet<usize>,
    pub read: BTreeSet<usize>,
    pub written: BTreeSet<usize>,
    pub sql: bool,
    pub waits: bool,
}

/// The answers for a program.
pub struct Model {
    units: BTreeMap<Who, Vec<Deed>>,
    pub answers: BTreeMap<Who, Answer>,
}

impl Model {
    pub fn of(source: &Source) -> Model {
        let mut read = Read {
            source,
            units: BTreeMap::new(),
        };
        read.units.insert(Who::Thunks, Vec::new());
        read.units.insert(Who::Takers, Vec::new());
        for (n, table) in source.tables.iter().enumerate() {
            for (conds, writes) in [(&table.read, false), (&table.write, true)] {
                if let Some(conds) = conds {
                    let deeds = conds.iter().flat_map(|cond| match *cond {
                        Cond::Context(n) => context(n).to_vec(),
                        // No policy holds in the condition of one.
                        Cond::Exists(n) => {
                            vec![Deed::Effect(Effect::DbRead), Deed::Waits, Deed::Read(n)]
                        }
                    });
                    let deeds = deeds.collect();
                    read.units.insert(Who::Policy(n, writes), deeds);
                }
            }
        }
        for (n, body) in source.contexts.iter().enumerate() {
            read.unit(Who::Context(n), body, false);
        }
        for (n, function) in source.functions.iter().enumerate() {
            let is_test = function.kind == Which::Test;
            read.unit(Who::Function(n), &function.body, is_test);
            if let Which::Route { default, page } = &function.kind {
                read.unit(Who::Default(n), default, false);
                let mut header = vec![uses(Who::Default(n), Policies::Same, When::Now, false)];
                if let Some(page) = page {
                    header.extend(read.page(n, page));
                }
                let all = read.units.get_mut(&Who::Function(n));
                all.expect("it is there").extend(header);
            }
        }
        let units = read.units;
        let mut known: BTreeMap<Who, Known> = BTreeMap::new();
        loop {
            let mut is_done = true;
            for (&who, deeds) in &units {
                let new = add_up(deeds, &known);
                if known.get(&who) != Some(&new) {
                    known.insert(who, new);
                    is_done = false;
                }
            }
            if is_done {
                break;
            }
        }
        let answers = known
            .iter()
            .map(|(&who, own)| (who, answer(own, &known)))
            .collect();
        Model { units, answers }
    }

    /// The contexts that need themselves, those that need each other together.
    pub fn cycles(&self) -> BTreeSet<BTreeSet<usize>> {
        let needs = |a: usize, b: usize| {
            let answer = &self.answers[&Who::Context(a)];
            answer.contexts.contains(&b) || answer.policy_contexts.contains(&b)
        };
        let all = self.units.keys().filter_map(|who| match who {
            Who::Context(n) if needs(*n, *n) => Some(*n),
            _ => None,
        });
        let mut cycles: Vec<BTreeSet<usize>> = all.map(|n| BTreeSet::from([n])).collect();
        // Any two that have a pair between them become one.
        'again: loop {
            for a in 0..cycles.len() {
                for b in 0..a {
                    let mut pairs = cycles[a]
                        .iter()
                        .flat_map(|&x| cycles[b].iter().map(move |&y| (x, y)));
                    if pairs.any(|(x, y)| needs(x, y) && needs(y, x)) {
                        let other = cycles.remove(a);
                        cycles[b].extend(other);
                        continue 'again;
                    }
                }
            }
            return cycles.into_iter().collect();
        }
    }

    /// How long the shortest way is from each unit to where an effect begins,
    /// for each time at which the unit has it.
    pub fn lengths(&self, effect: Effect) -> BTreeMap<(Who, When), usize> {
        let mut lengths = BTreeMap::new();
        let mut length = 1;
        loop {
            let mut new = Vec::new();
            for &who in self.units.keys() {
                for when in When::ALL {
                    if !lengths.contains_key(&(who, when))
                        && self.has(who, when, effect)
                        && self.leads(who, when, effect, &|to, then| {
                            lengths.get(&(to, then)) == Some(&(length - 1))
                        })
                    {
                        new.push((who, when));
                    }
                }
            }
            if new.is_empty() {
                return lengths;
            }
            lengths.extend(new.into_iter().map(|one| (one, length)));
            length += 1;
        }
    }

    /// Whether the slots have it. What has none may have it.
    fn has(&self, who: Who, when: When, effect: Effect) -> bool {
        matches!(who, Who::Thunks | Who::Takers)
            || self.answers[&who].effects[when as usize].contains(effect)
    }

    /// Whether a statement of `who` has the effect at this time by itself, or
    /// uses something with a time for which `is_next` holds.
    fn leads(
        &self,
        who: Who,
        when: When,
        effect: Effect,
        is_next: &dyn Fn(Who, When) -> bool,
    ) -> bool {
        self.units[&who].iter().any(|deed| match *deed {
            Deed::Effect(own) => own == effect && when == When::Now,
            _ => self
                .next(deed, when)
                .iter()
                .any(|&(to, then)| is_next(to, then)),
        })
    }

    /// What a deed leads to, where that counts at the time `when`.
    fn next(&self, deed: &Deed, when: When) -> Vec<(Who, When)> {
        let (who, at) = match *deed {
            Deed::Uses { who, when, .. } => (who, when),
            Deed::Policy(table, writes) => (Who::Policy(table, writes), When::Now),
            _ => return Vec::new(),
        };
        let all = When::ALL.into_iter().filter(|&then| at.then(then) == when);
        all.map(|then| (who, then)).collect()
    }

    /// Where a step can lead from a unit that has the effect at this time, if
    /// it leads to `to`; `None` for one that has it by itself.
    pub fn after(&self, who: Who, when: When, effect: Effect, to: Option<Who>) -> Vec<(Who, When)> {
        let deeds = self.units[&who].iter();
        match to {
            None => {
                let mut deeds = deeds.map(|deed| match *deed {
                    Deed::Effect(own) => own == effect && when == When::Now,
                    _ => false,
                });
                if deeds.any(|is_it| is_it) {
                    vec![(who, when)]
                } else {
                    Vec::new()
                }
            }
            Some(to) => {
                let all = deeds.flat_map(|deed| self.next(deed, when));
                all.filter(|&(who, then)| who == to && self.has(who, then, effect))
                    .collect()
            }
        }
    }

    pub fn units(&self) -> impl Iterator<Item = Who> {
        self.units.keys().copied()
    }
}

fn context(n: usize) -> [Deed; 2] {
    let who = Who::Context(n);
    [Deed::Context(n), uses(who, Policies::Same, When::Now, true)]
}

const fn uses(who: Who, policies: Policies, when: When, waits: bool) -> Deed {
    Deed::Uses {
        who,
        policies,
        when,
        waits,
    }
}

/// Reads the statements.
struct Read<'s> {
    source: &'s Source,
    units: BTreeMap<Who, Vec<Deed>>,
}

impl Read<'_> {
    /// `is_off`: whether no policy holds in it.
    fn unit(&mut self, who: Who, body: &[Stmt], is_off: bool) {
        let mut deeds = Vec::new();
        for stmt in body {
            self.stmt(&mut deeds, stmt, is_off);
        }
        if is_off {
            deeds.retain(|deed| !matches!(deed, Deed::Policy(..)));
            for deed in &mut deeds {
                if let Deed::Uses {
                    policies: policies @ Policies::Same,
                    ..
                } = deed
                {
                    *policies = Policies::Off;
                }
            }
        }
        self.units.insert(who, deeds);
    }

    fn lambda(&mut self, lambda: &Lambda, is_off: bool) -> Who {
        let who = Who::Lambda(lambda.id);
        self.unit(who, &lambda.body, is_off);
        who
    }

    /// Says that a function is a value somewhere.
    fn is_value(&mut self, who: Who) {
        let all = match who {
            Who::Function(n) if self.source.functions[n].kind == Which::Taker => Who::Takers,
            _ => Who::Thunks,
        };
        let member = uses(who, Policies::Same, When::Now, true);
        self.units.get_mut(&all).expect("it is there").push(member);
    }

    /// A function that is made or named here.
    fn named(&mut self, deeds: &mut Vec<Deed>, n: usize) {
        self.is_value(Who::Function(n));
        deeds.push(uses(Who::Function(n), Policies::Exposed, When::Now, false));
    }

    /// The option with the page of a route, and what a request to the route does
    /// with the page: it can read what the page reads, and does nothing of what the
    /// page does. If the option does not say which function it is, it is any.
    fn page(&mut self, n: usize, page: &Value) -> Vec<Deed> {
        let mut deeds = Vec::new();
        let pages = match page {
            Value::Function(n) => {
                self.named(&mut deeds, *n);
                vec![Who::Function(*n)]
            }
            Value::Local(n) => {
                self.named(&mut deeds, *n);
                vec![Who::Function(*n), Who::Thunks]
            }
            Value::Lambda(lambda) => {
                let who = self.lambda(lambda, false);
                self.is_value(who);
                deeds.push(uses(who, Policies::Exposed, When::Now, false));
                vec![who]
            }
            Value::Param => panic!("an option has no parameter"),
        };
        self.units.insert(Who::Option(n), deeds);
        let pages = pages.into_iter();
        pages
            .map(|who| uses(who, Policies::Exposed, When::Elsewhere, false))
            .collect()
    }

    /// A function that is given to something. `inherits`: whether a lambda
    /// there is over before what is around it.
    fn given(
        &mut self,
        deeds: &mut Vec<Deed>,
        value: &Value,
        (policies, when, waits): (Policies, When, bool),
        is_off: bool,
    ) {
        let how = |who| uses(who, policies, when, waits);
        match value {
            Value::Function(n) if waits => {
                self.is_value(Who::Function(*n));
                deeds.push(how(Who::Function(*n)));
            }
            // It is kept, and nobody runs it here.
            Value::Function(n) => self.named(deeds, *n),
            Value::Local(n) => {
                self.named(deeds, *n);
                deeds.push(how(Who::Function(*n)));
                if waits {
                    deeds.push(Deed::Waits);
                }
            }
            Value::Lambda(lambda) => {
                let is_off = match policies {
                    Policies::Off => true,
                    Policies::Same => is_off,
                    Policies::Exposed => false,
                };
                let who = self.lambda(lambda, is_off);
                self.is_value(who);
                deeds.push(how(who));
            }
            Value::Param if waits => deeds.push(Deed::Waits),
            Value::Param => {}
        }
    }

    fn stmt(&mut self, deeds: &mut Vec<Deed>, stmt: &Stmt, is_off: bool) {
        let handed = (Policies::Exposed, When::Now, true);
        match stmt {
            Stmt::Do(effect) => {
                deeds.push(Deed::Effect(*effect));
                if *effect != Effect::Time {
                    deeds.push(Deed::Waits);
                }
            }
            Stmt::Wait => deeds.push(Deed::Waits),
            Stmt::Sql => deeds.extend([Deed::Sql, Deed::Waits, Deed::Effect(Effect::DbWrite)]),
            Stmt::Call(n, value) => {
                deeds.push(uses(Who::Function(*n), Policies::Same, When::Now, true));
                if let Some(value) = value {
                    self.given(deeds, value, handed, is_off);
                }
            }
            Stmt::Name(n) => self.named(deeds, *n),
            Stmt::CallValue(n, value) => {
                self.named(deeds, *n);
                let is_taker = self.source.functions[*n].kind == Which::Taker;
                let all = if is_taker { Who::Takers } else { Who::Thunks };
                deeds.push(uses(all, Policies::Same, When::Now, true));
                deeds.push(Deed::Waits);
                if let Some(value) = value {
                    self.given(deeds, value, handed, is_off);
                }
            }
            Stmt::Keep(lambda) => {
                let who = self.lambda(lambda, false);
                self.is_value(who);
                deeds.push(uses(who, Policies::Exposed, When::Now, false));
            }
            Stmt::CallParam => deeds.push(Deed::Waits),
            Stmt::Context(n) => deeds.extend(context(*n)),
            Stmt::Read(n) => {
                deeds.extend([Deed::Effect(Effect::DbRead), Deed::Waits]);
                self.reads(deeds, *n);
            }
            Stmt::Build(n, lambda) => {
                self.reads(deeds, *n);
                let who = self.lambda(lambda, is_off);
                deeds.push(uses(who, Policies::Same, When::Now, true));
            }
            Stmt::Delete(n) => {
                deeds.extend([Deed::Effect(Effect::DbWrite), Deed::Waits]);
                self.reads(deeds, *n);
                deeds.push(Deed::Write(*n));
                let table = &self.source.tables[*n];
                if table.write.is_some() {
                    deeds.push(Deed::Policy(*n, true));
                }
            }
            Stmt::Give(to, value) => {
                let how = match to {
                    To::Library | To::Each => (Policies::Same, When::Now, true),
                    To::Sudo => (Policies::Off, When::Now, true),
                    To::AfterCommit => (Policies::Exposed, When::Commit, true),
                    To::AfterResponse => (Policies::Exposed, When::Response, true),
                    To::Stream => handed,
                    To::Nullable => (Policies::Exposed, When::Now, false),
                };
                self.given(deeds, value, how, is_off);
            }
            Stmt::Parallel(branches) => {
                deeds.push(Deed::Waits);
                for branch in branches {
                    let who = self.lambda(branch, is_off);
                    deeds.push(uses(who, Policies::Same, When::Now, true));
                }
            }
        }
    }

    fn reads(&self, deeds: &mut Vec<Deed>, table: usize) {
        deeds.push(Deed::Read(table));
        if self.source.tables[table].read.is_some() {
            deeds.push(Deed::Policy(table, false));
        }
    }
}

/// What a unit does, by what is known of others.
fn add_up(deeds: &[Deed], known: &BTreeMap<Who, Known>) -> Known {
    let mut own = Known::default();
    for deed in deeds {
        match *deed {
            Deed::Effect(effect) => _ = own.effects.insert((When::Now, effect)),
            Deed::Waits => own.waits = true,
            Deed::Sql => own.sql = true,
            Deed::Context(n) => _ = own.contexts.insert(n),
            Deed::Read(n) => _ = own.read.insert(n),
            Deed::Write(n) => _ = own.written.insert(n),
            Deed::Policy(n, writes) => _ = own.switched.insert((n, writes)),
            Deed::Uses {
                who,
                policies,
                when,
                waits,
            } => {
                let Some(other) = known.get(&who) else {
                    continue;
                };
                let effects = other.effects.iter();
                own.effects
                    .extend(effects.map(|&(then, effect)| (when.then(then), effect)));
                own.contexts.extend(&other.contexts);
                own.read.extend(&other.read);
                own.written.extend(&other.written);
                own.sql |= other.sql && when != When::Elsewhere;
                own.waits |= waits && other.waits;
                let exposed = other.exposed.iter();
                own.exposed
                    .extend(exposed.map(|&(then, policy)| (when.then(then), policy)));
                let switched = other.switched.iter();
                match policies {
                    Policies::Same => own.switched.extend(switched),
                    Policies::Off => {}
                    Policies::Exposed => own.exposed.extend(switched.map(|&policy| (when, policy))),
                }
            }
        }
    }
    own
}

/// Puts the policies in, and those that hold for what they do.
fn answer(own: &Known, known: &BTreeMap<Who, Known>) -> Answer {
    let mut answer = Answer {
        contexts: own.contexts.clone(),
        read: own.read.clone(),
        written: own.written.clone(),
        sql: own.sql,
        waits: own.waits,
        ..Answer::default()
    };
    let mut add = |when: When, effect: Effect| {
        if let Some(set) = answer.effects.get_mut(when as usize) {
            *set = set.with(effect);
        }
    };
    own.effects
        .iter()
        .for_each(|&(when, effect)| add(when, effect));
    let switched = own.switched.iter().map(|&policy| (When::Now, policy));
    let mut pending: Vec<_> = switched.chain(own.exposed.iter().copied()).collect();
    let mut seen = BTreeSet::new();
    while let Some((when, (table, writes))) = pending.pop() {
        if !seen.insert((when, table, writes)) {
            continue;
        }
        let policy = &known[&Who::Policy(table, writes)];
        for &(then, effect) in &policy.effects {
            add(when.then(then), effect);
        }
        let of_policy = policy.switched.iter().map(|&other| (when, other));
        let exposed = policy.exposed.iter();
        pending.extend(of_policy.chain(exposed.map(|&(then, other)| (when.then(then), other))));
    }
    for (when, table, writes) in seen {
        let policy = &known[&Who::Policy(table, writes)];
        answer.policy_contexts.extend(&policy.contexts);
        answer.read.extend(&policy.read);
        answer.written.extend(&policy.written);
        answer.sql |= policy.sql && when != When::Elsewhere;
    }
    answer
}
