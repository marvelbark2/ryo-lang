//! Small random programs: every slot, the cycles of contexts and the ways to
//! each effect against the [`Model`], which knows nothing of the tree.

use super::first::first_way;
use super::model::{Model, When, Who};
use super::tree::{Cond, Function, Lambda, Made, Source, Stmt, Table, To, Value, Which, made};
use crate::calls::{Calls, Unit};
use crate::effects::{self, Part, Paths};
use crate::hir::{BodyOwner, ContextRef, Program, Slots};
use crate::ty::DefId;
use ryo_base::codes;
use ryo_sig::{Effect, Effects};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// The first seed. A failure names the one that made its program.
const SEED: u64 = 0x5e07_2026;
/// How many programs there are, unless the time is up before.
const PROGRAMS: u64 = 2_500;
/// With at least so many the test has said something.
const ENOUGH: u64 = 300;
const TIME: Duration = Duration::from_secs(40);
const MOST_FUNCTIONS: usize = 40;
const MOST_STATEMENTS: usize = 300;

/// Numbers that look random (xorshift).
struct Dice(u64);

impl Dice {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        let number = self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 33;
        usize::try_from(number).expect("31 bits") % bound
    }

    fn one_in(&mut self, bound: usize) -> bool {
        self.below(bound) == 0
    }
}

/// Makes up a program.
struct Maker {
    dice: Dice,
    tables: usize,
    contexts: usize,
    kinds: Vec<Which>,
    /// The effects that it uses: few, so that the sets differ.
    effects: Vec<Effect>,
    /// The statements that are left to give out.
    left: usize,
    lambdas: usize,
}

impl Maker {
    fn source(seed: u64) -> Source {
        // Seeds that are neighbours would begin alike.
        let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        for _ in 0..4 {
            dice.below(2);
        }
        let is_large = dice.one_in(25);
        let functions = 1 + dice.below(if is_large { MOST_FUNCTIONS } else { 8 });
        let kinds = (0..functions).map(|_| match dice.below(14) {
            0..=6 => Which::Plain,
            7 | 8 => Which::Taker,
            9 | 10 => Which::Route {
                default: Vec::new(),
                page: None,
            },
            11 | 12 => Which::Let,
            _ => Which::Test,
        });
        let kinds: Vec<Which> = kinds.collect();
        let count = 1 + dice.below(4);
        let effects = (0..count).map(|_| Effect::ALL[dice.below(Effect::ALL.len())]);
        let mut maker = Maker {
            effects: effects.collect(),
            tables: dice.below(4),
            contexts: dice.below(5),
            left: if is_large { MOST_STATEMENTS } else { 40 },
            lambdas: 0,
            kinds,
            dice,
        };
        maker.program()
    }

    fn program(&mut self) -> Source {
        let tables = (0..self.tables)
            .map(|_| Table {
                read: self.conds(),
                write: self.conds(),
            })
            .collect();
        let contexts = (0..self.contexts).map(|_| self.block(2, false)).collect();
        let functions = self.kinds.clone().into_iter().map(|kind| {
            let kind = match kind {
                Which::Route { .. } => Which::Route {
                    default: self.block(1, false),
                    page: (!self.dice.one_in(3)).then(|| self.value(false)),
                },
                kind => kind,
            };
            let body = self.block(4, kind == Which::Taker);
            Function { kind, body }
        });
        let functions = functions.collect();
        Source {
            tables,
            contexts,
            functions,
        }
    }

    fn conds(&mut self) -> Option<Vec<Cond>> {
        if self.dice.one_in(2) {
            return None;
        }
        let conds = (0..self.dice.below(3)).map(|_| {
            if self.contexts > 0 && !self.dice.one_in(4) {
                Cond::Context(self.dice.below(self.contexts))
            } else {
                Cond::Exists(self.dice.below(self.tables))
            }
        });
        Some(conds.collect())
    }

    /// `takes`: whether there is a parameter that is a function.
    fn block(&mut self, most: usize, takes: bool) -> Vec<Stmt> {
        let count = self.dice.below(most + 1);
        (0..count).filter_map(|_| self.stmt(takes)).collect()
    }

    fn lambda(&mut self, takes: bool) -> Lambda {
        let id = self.lambdas;
        self.lambdas += 1;
        let body = self.block(2, takes);
        Lambda { id, body }
    }

    /// A function that can be named, if there is one.
    fn callee(&mut self) -> Option<(usize, bool)> {
        let all = self.kinds.iter().enumerate();
        let all = all.filter(|(_, kind)| matches!(kind, Which::Plain | Which::Taker));
        let all: Vec<(usize, bool)> = all.map(|(n, kind)| (n, *kind == Which::Taker)).collect();
        (!all.is_empty()).then(|| all[self.dice.below(all.len())])
    }

    /// A `() -> void`.
    fn value(&mut self, takes: bool) -> Value {
        let named = self.callee().filter(|&(_, is_taker)| !is_taker);
        match (self.dice.below(6), named) {
            (0 | 1, Some((n, _))) => Value::Function(n),
            (2, Some((n, _))) => Value::Local(n),
            (3, _) if takes => Value::Param,
            _ => Value::Lambda(self.lambda(takes)),
        }
    }

    fn stmt(&mut self, takes: bool) -> Option<Stmt> {
        self.left = self.left.checked_sub(1)?;
        Some(match self.dice.below(24) {
            0 | 1 => Stmt::Do(self.effects[self.dice.below(self.effects.len())]),
            2 => Stmt::Wait,
            3 if self.dice.one_in(3) => Stmt::Sql,
            4..=8 => {
                let (n, is_taker) = self.callee()?;
                Stmt::Call(n, is_taker.then(|| self.value(takes)))
            }
            9 => Stmt::Name(self.callee()?.0),
            10 => {
                let (n, is_taker) = self.callee()?;
                Stmt::CallValue(n, is_taker.then(|| self.value(takes)))
            }
            11 => Stmt::Keep(self.lambda(takes)),
            12 if takes => Stmt::CallParam,
            13 | 14 if self.contexts > 0 => Stmt::Context(self.dice.below(self.contexts)),
            15 | 16 if self.tables > 0 => Stmt::Read(self.dice.below(self.tables)),
            17 if self.tables > 0 => {
                let table = self.dice.below(self.tables);
                Stmt::Build(table, self.lambda(takes))
            }
            18 if self.tables > 0 => Stmt::Delete(self.dice.below(self.tables)),
            19..=22 => {
                let to = match self.dice.below(12) {
                    0..=3 => To::Sudo,
                    4 | 5 => To::AfterCommit,
                    6 => To::AfterResponse,
                    7 | 8 => To::Library,
                    9 => To::Each,
                    10 => To::Stream,
                    _ => To::Nullable,
                };
                Stmt::Give(to, self.value(takes))
            }
            23 if self.dice.one_in(3) => {
                let count = 1 + self.dice.below(2);
                Stmt::Parallel((0..count).map(|_| self.lambda(takes)).collect())
            }
            _ => return None,
        })
    }
}

/// The program without one of its pages, or without one item of a list.
fn shorter(source: &Source) -> Vec<Source> {
    let mut all = Vec::new();
    for n in 0..source.functions.len() {
        let mut less = source.clone();
        if let Which::Route { page, .. } = &mut less.functions[n].kind
            && page.take().is_some()
        {
            all.push(less);
        }
    }
    for n in 0.. {
        let (mut less, mut left) = (source.clone(), n);
        let mut is_gone = false;
        for table in &mut less.tables {
            for conds in [&mut table.read, &mut table.write].into_iter().flatten() {
                is_gone = is_gone || take(conds, &mut left, &mut |_, _| false);
            }
        }
        let mut stmts = |body: &mut Vec<Stmt>| {
            is_gone = is_gone || take(body, &mut left, &mut inside);
        };
        less.contexts.iter_mut().for_each(&mut stmts);
        for function in &mut less.functions {
            if let Which::Route { default, page } = &mut function.kind {
                stmts(default);
                if let Some(Value::Lambda(lambda)) = page {
                    stmts(&mut lambda.body);
                }
            }
            stmts(&mut function.body);
        }
        if !is_gone {
            return all;
        }
        all.push(less);
    }
    all
}

/// Takes the item with this number out, counting those inside of others.
fn take<T>(
    list: &mut Vec<T>,
    left: &mut usize,
    inside: &mut dyn FnMut(&mut T, &mut usize) -> bool,
) -> bool {
    for n in 0..list.len() {
        if *left == 0 {
            list.remove(n);
            return true;
        }
        *left -= 1;
        if inside(&mut list[n], left) {
            return true;
        }
    }
    false
}

fn inside(stmt: &mut Stmt, left: &mut usize) -> bool {
    let lambdas: Vec<&mut Lambda> = match stmt {
        Stmt::Call(_, Some(Value::Lambda(lambda)))
        | Stmt::CallValue(_, Some(Value::Lambda(lambda)))
        | Stmt::Give(_, Value::Lambda(lambda))
        | Stmt::Keep(lambda)
        | Stmt::Build(_, lambda) => vec![lambda],
        Stmt::Parallel(branches) => branches.iter_mut().collect(),
        _ => Vec::new(),
    };
    let mut lambdas = lambdas.into_iter();
    lambdas.any(|lambda| take(&mut lambda.body, left, &mut inside))
}

fn unit_of(made: &Made, who: Who) -> Unit {
    let owner = match who {
        Who::Function(n) => BodyOwner::Def(made.functions[n]),
        Who::Context(n) => BodyOwner::Def(made.contexts[n]),
        Who::Policy(n, writes) => {
            BodyOwner::Site(made.policies[n][usize::from(writes)].expect("it has one"))
        }
        Who::Default(n) => BodyOwner::Site(made.defaults[&n]),
        Who::Option(n) => BodyOwner::Site(made.pages[&n]),
        Who::Lambda(id) => return made.lambdas[&id],
        Who::Thunks | Who::Takers => {
            let ty = made.types[usize::from(who == Who::Takers)];
            let ty = made.program.types.try_identity(ty);
            return Unit::Values(ty.expect("it is a type"));
        }
    };
    made.unit(owner)
}

fn slots(program: &Program, unit: Unit) -> Option<&Slots> {
    match unit {
        Unit::Body(id) => Some(&program.body(id).slots),
        Unit::Lambda(id, lambda) => Some(&program.body(id).lambda(lambda).slots),
        Unit::Values(_) | Unit::Decoder(_) => None,
    }
}

/// The first thing in which the two differ.
fn difference(source: &Source) -> Option<String> {
    let model = Model::of(source);
    let mut made = made(source);
    let inferred = {
        let calls = made.calls();
        effects::infer(&calls, &crate::calls::Order::of(&calls))
    };
    inferred.fill(&mut made.program);
    let units: BTreeMap<Who, Unit> = model
        .units()
        .map(|who| (who, unit_of(&made, who)))
        .collect();
    for (&who, &unit) in &units {
        if let Some(slots) = slots(&made.program, unit) {
            let (found, expected) = (in_slots(&made, slots), &model.answers[&who]);
            if found != *expected {
                return Some(format!("{who:?} has {found:?}, not {expected:?}"));
            }
        }
    }
    let calls = made.calls();
    let cycles = cycles(&made, &calls);
    let expected = model.cycles();
    if cycles != expected {
        return Some(format!("the cycles are {cycles:?}, not {expected:?}"));
    }
    let (lets, expected) = (lets(&made, &calls), bad_lets(source, &model));
    if lets != expected {
        return Some(format!("the `let`s are {lets:?}, not {expected:?}"));
    }
    let whos: BTreeMap<Unit, Who> = units.iter().map(|(&who, &unit)| (unit, who)).collect();
    let mut used = Effects::NONE;
    for answer in model.answers.values() {
        used = answer.effects.into_iter().fold(used, Effects::union);
    }
    used.iter()
        .find_map(|effect| wrong_way(&model, &calls, &whos, effect))
}

/// The slots in the numbers of the source.
fn in_slots(made: &Made, slots: &Slots) -> super::model::Answer {
    let number = |all: &[DefId], def: DefId| {
        let place = all.iter().position(|&own| own == def);
        place.expect("it is one of the program's")
    };
    let contexts = |list: &Option<Vec<ContextRef>>| {
        let list = list.as_ref().expect("it is filled");
        assert!(list.is_sorted_by(|a, b| a < b), "{list:?}");
        let numbers = list.iter().map(|context| match context {
            ContextRef::Request => panic!("no program reads `req`"),
            ContextRef::Def(def) => number(&made.contexts, *def),
        });
        numbers.collect::<BTreeSet<usize>>()
    };
    let tables = |list: &Option<Vec<DefId>>| {
        let list = list.as_ref().expect("it is filled");
        assert!(list.is_sorted_by(|a, b| a < b), "{list:?}");
        let numbers = list.iter().map(|&def| number(&made.tables, def));
        numbers.collect::<BTreeSet<usize>>()
    };
    assert_eq!(slots.errors, None);
    super::model::Answer {
        effects: [slots.effects, slots.after_commit, slots.after_response]
            .map(|set| set.expect("it is filled")),
        contexts: contexts(&slots.contexts),
        policy_contexts: contexts(&slots.policy_contexts),
        read: tables(&slots.tables_read),
        written: tables(&slots.tables_written),
        sql: slots.runs_sql.expect("it is filled"),
        waits: slots.can_wait.expect("it is filled"),
    }
}

/// The cycles of contexts that are reported. One of which nothing is shown has
/// a number that is no context's.
fn cycles(made: &Made, calls: &Calls<'_>) -> BTreeSet<BTreeSet<usize>> {
    let name = |def: DefId| made.program.def(def).name.expect("it has a name").span;
    let numbers: BTreeMap<_, usize> = (0..)
        .zip(&made.contexts)
        .map(|(n, &def)| (name(def), n))
        .collect();
    let reports = effects::check(calls).into_iter();
    let reports = reports.filter(|report| report.code() == codes::EFF0005);
    let cycles = reports.map(|report| {
        // One by itself has no others, but the place where it asks again.
        let related = report.related().iter().map(|other| &other.span);
        let others = related.filter_map(|span| numbers.get(span));
        let first = std::iter::once(&numbers[&report.span()]);
        let nothing = report.related().is_empty().then_some(usize::MAX);
        first.chain(others).copied().chain(nothing).collect()
    });
    cycles.collect()
}

/// The `let`s that are refused, each with what it does.
fn lets(made: &Made, calls: &Calls<'_>) -> Vec<(usize, String)> {
    let names = made.functions.iter().map(|&def| {
        let name = made.program.def(def).name;
        name.map(|name| format!("`{}`", made.program.types.text(name.symbol)))
    });
    let names: Vec<Option<String>> = names.collect();
    let reports = effects::check(calls).into_iter();
    let reports = reports.filter(|report| report.code() == codes::EFF0001);
    let refused = reports.map(|report| {
        let (start, effects) = report.message().split_once(": ").expect("it has a colon");
        let name = start.split(' ').next().map(str::to_owned);
        let place = names.iter().position(|own| *own == name);
        (place.expect("it names a `let`"), effects.to_owned())
    });
    let mut refused: Vec<(usize, String)> = refused.collect();
    refused.sort();
    refused
}

/// Those that do, at whatever time, what is not possible at the start.
fn bad_lets(source: &Source, model: &Model) -> Vec<(usize, String)> {
    let functions = source.functions.iter().enumerate();
    let lets = functions.filter(|(_, function)| function.kind == Which::Let);
    let bad = lets.filter_map(|(n, _)| {
        let all = model.answers[&Who::Function(n)].effects;
        let all = all.into_iter().fold(Effects::NONE, Effects::union);
        let is_bad = |effect: &Effect| !["env", "fs.read", "time"].contains(&effect.name());
        let bad: Effects = all.iter().filter(is_bad).collect();
        (!bad.is_empty()).then(|| (n, bad.to_string()))
    });
    bad.collect()
}

/// What is wrong with a way to this effect: one that is missing, too long, not
/// the first of its length, or that no statements go.
fn wrong_way(
    model: &Model,
    calls: &Calls<'_>,
    whos: &BTreeMap<Unit, Who>,
    effect: Effect,
) -> Option<String> {
    let paths = Paths::of(calls, effect);
    let lengths = model.lengths(effect);
    for (&unit, &who) in whos {
        for (when, part) in When::ALL.into_iter().zip(Part::ALL) {
            let steps: Vec<_> = paths.steps(unit, part).collect();
            let end = paths.end(unit, part);
            let expected = lengths.get(&(who, when)).copied();
            if end.map(|(length, _)| length) != expected || steps.len() != expected.unwrap_or(0) {
                return Some(format!(
                    "from {who:?}, {when:?} to {effect}: {end:?} for {steps:?}, not {expected:?}"
                ));
            }
            if end.map(|(_, step)| step) != steps.last().copied() {
                return Some(format!("{end:?} does not end {steps:?}"));
            }
            let first = first_way(calls, &paths, effect, unit, part);
            if steps != first {
                return Some(format!("{steps:?} is not the first way, {first:?}"));
            }
            let mut at = BTreeSet::from([(who, when)]);
            for (n, step) in steps.iter().enumerate() {
                let is_last = n + 1 == steps.len();
                let is_there = at
                    .iter()
                    .all(|&(who, _)| whos.get(&step.unit) == Some(&who));
                let to = step.to.map(|to| whos[&to]);
                let next = at
                    .iter()
                    .flat_map(|&(who, when)| model.after(who, when, effect, to));
                let next: BTreeSet<_> = next.collect();
                if !is_there || next.is_empty() || is_last != step.to.is_none() {
                    return Some(format!("no statement goes step {n} of {steps:?}"));
                }
                at = next;
            }
        }
    }
    None
}

/// What is said of a program, or how it failed.
fn verdict(source: &Source) -> Option<String> {
    std::panic::catch_unwind(|| difference(source)).unwrap_or_else(|panic| {
        let text = panic.downcast_ref::<String>().cloned();
        let text = text.or_else(|| panic.downcast_ref::<&str>().map(|&text| text.to_owned()));
        Some(format!("a panic: {}", text.unwrap_or_default()))
    })
}

#[test]
fn every_answer_is_what_the_statements_say() {
    let start = Instant::now();
    let (mut count, mut with_cycle, mut with_later, mut with_policy) = (0, 0, 0, 0);
    let mut with_page = 0;
    for seed in SEED..SEED + PROGRAMS {
        if start.elapsed() > TIME {
            break;
        }
        let source = Maker::source(seed);
        let Some(mut found) = verdict(&source) else {
            count += 1;
            let model = Model::of(&source);
            with_cycle += usize::from(!model.cycles().is_empty());
            let any = |test: &dyn Fn(&super::model::Answer) -> bool| {
                usize::from(model.answers.values().any(test))
            };
            with_later +=
                any(&|answer| !answer.effects[1].is_empty() && !answer.effects[2].is_empty());
            with_policy += any(&|answer| !answer.policy_contexts.is_empty());
            // The page has an effect that its route lacks.
            let effects = |who| model.answers.get(&who).map(|answer| answer.effects[0]);
            with_page += usize::from((0..source.functions.len()).any(|n| {
                let route = effects(Who::Function(n)).unwrap_or_default();
                let page = effects(Who::Option(n)).unwrap_or_default();
                page.iter().any(|effect| !route.contains(effect))
            }));
            continue;
        };
        // The smallest program that still fails, by whatever.
        let mut smallest = source;
        while let Some((less, why)) = shorter(&smallest)
            .into_iter()
            .find_map(|less| verdict(&less).map(|why| (less, why)))
        {
            (smallest, found) = (less, why);
        }
        panic!("seed {seed:#x}: {found}\n{smallest:#?}");
    }
    assert!(count >= ENOUGH, "only {count} programs in {TIME:?}");
    // The programs have what the test is about.
    for (what, many) in [
        ("a cycle", with_cycle),
        ("both blocks for later", with_later),
        ("a policy that reads a context", with_policy),
        ("a page that does more than its route", with_page),
    ] {
        assert!(many >= 20, "{what}: {many} of {count}");
    }
    println!(
        "{count} programs, {with_cycle} with a cycle, {with_later} later, {with_policy} policy, \
         {with_page} page"
    );
}
