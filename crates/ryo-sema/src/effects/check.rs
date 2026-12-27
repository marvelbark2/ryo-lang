//! The rules on effects that no other module has, over filled slots.
//!
//! What a rule refuses is found first, all instances of a place together, and
//! put into words afterwards: the ways to one effect are found once for all the
//! reports that show one.

use super::again::{self, Again};
use super::found::Found;
use super::known::{is_lost, named_functions};
use super::path::{Part, Paths, Step};
use super::sums::Adds;
use crate::calls::{Act, Calls, Doer, Known, Place, Unit};
use crate::hir::{
    ArgValue, BodyId, BodyKind, BodyOwner, ContextRef, DefKind, ExprId, ExprKind, Node, SiteKind,
    Slots,
};
use crate::ty::{DefId, EntryRef, SiteId, TyKind};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::{Code, Diagnostic, Span, codes};
use ryo_sig::{Effect, Effects};
use std::collections::BTreeMap;

/// How many steps of a way a report shows before the last one.
const SHOWN: usize = 7;

/// What can happen before anything runs: when a top-level `let` is evaluated
/// (§11.2(1)), and an option (§12.8).
const AT_START: Effects = Effects::NONE
    .with(Effect::Env)
    .with(Effect::FsRead)
    .with(Effect::Time);

pub(super) fn run(calls: &Calls<'_>) -> Vec<Diagnostic> {
    let program = calls.program();
    let updates = program.library().filter_map(|(entry, _)| {
        let info = calls.library().get(entry)?;
        (info.known == Some(Known::AtomUpdate)).then_some(entry)
    });
    let mut check = Check {
        calls,
        found: Found::new(calls, Effects::NONE),
        updates: updates.collect(),
        refused: Vec::new(),
        places: FxHashMap::default(),
    };
    for (id, body) in program.bodies().iter() {
        match body.kind {
            BodyKind::Let => check.at_start(id),
            BodyKind::Option => check.option(id),
            BodyKind::Invariant => check.invariant(id),
            BodyKind::Function
            | BodyKind::Route
            | BodyKind::Job
            | BodyKind::Handler
            | BodyKind::Context
            | BodyKind::Test
            | BodyKind::Guard
            | BodyKind::Scope
            | BodyKind::Policy
            | BodyKind::Default => {}
        }
        if !check.updates.is_empty() {
            check.updates(id);
        }
    }
    let mut reports = in_words(calls, &check.refused);
    reports.extend(contexts(calls).0);
    reports.sort_by_key(|report| (report.span(), report.code()));
    reports
}

/// Which rule, and what a report of it calls the place.
#[derive(Debug, Clone, Copy)]
enum What {
    Let(DefId),
    Option(SiteId),
    Update,
    Invariant,
}

/// What has at most one report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    /// All bodies of this owner.
    Owner(BodyOwner),
    /// The argument of a call, in whatever body.
    Argument(Span),
}

/// Something that a rule refuses.
#[derive(Debug)]
struct Refused {
    what: What,
    at: Span,
    /// What each instance does that it cannot, and where that is found.
    instances: Vec<(Effects, Start)>,
}

/// Where a way begins: at one of these acts, each with the node that has it.
#[derive(Debug, Clone, Copy)]
enum Start {
    /// At whatever the body does.
    Body(BodyId),
    /// At what runs when the body is evaluated.
    Evaluated(BodyId),
    /// At a function that is given to this call.
    Given(BodyId, ExprId),
}

struct Check<'c, 'p> {
    calls: &'c Calls<'p>,
    found: Found<'c, 'p>,
    /// The entries whose function changes an atom.
    updates: FxHashSet<EntryRef>,
    refused: Vec<Refused>,
    places: FxHashMap<Key, usize>,
}

impl Check<'_, '_> {
    fn refuse(&mut self, key: Key, what: What, at: Span, effects: Effects, start: Start) {
        let place = *self.places.entry(key).or_insert(self.refused.len());
        if place == self.refused.len() {
            let instances = Vec::new();
            self.refused.push(Refused {
                what,
                at,
                instances,
            });
        }
        self.refused[place].instances.push((effects, start));
    }

    fn at_start(&mut self, id: BodyId) {
        let body = self.calls.program().body(id);
        let bad = without(all(&body.slots), AT_START);
        if let BodyOwner::Def(def) = body.owner {
            self.body(id, What::Let(def), bad);
        }
    }

    fn invariant(&mut self, id: BodyId) {
        let bad = all(&self.calls.program().body(id).slots);
        self.body(id, What::Invariant, bad);
    }

    /// Refuses these effects of a body, at the first node that has one.
    fn body(&mut self, id: BodyId, what: What, bad: Effects) {
        if bad.is_empty() {
            return;
        }
        let body = self.calls.program().body(id);
        let nodes = self.calls.unit_nodes(Unit::Body(id));
        let first = nodes.into_iter().find(|&node| {
            let mut acts = self.calls.acts(id, node).iter();
            acts.any(|act| !both(self.found.act(act).all(), bad).is_empty())
        });
        let at = first.map_or(body.span, |node| body.span_of(node));
        self.refuse(Key::Owner(body.owner), what, at, bad, Start::Body(id));
    }

    /// The value of an option may be a function, or hold one, that does more
    /// than can be done at the start. So the slots do not tell: only what runs
    /// now counts.
    fn option(&mut self, id: BodyId) {
        let body = self.calls.program().body(id);
        let (mut first, mut bad) = (None, Effects::NONE);
        for node in self.calls.unit_nodes(Unit::Body(id)) {
            for act in self.calls.acts(id, node).iter().filter(|act| runs_now(act)) {
                let more = without(self.found.act(act).all(), AT_START);
                if !more.is_empty() {
                    first.get_or_insert(node);
                    bad = bad.union(more);
                }
            }
        }
        if let (Some(first), BodyOwner::Site(site)) = (first, body.owner) {
            let at = body.span_of(first);
            let key = Key::Owner(body.owner);
            self.refuse(key, What::Option(site), at, bad, Start::Evaluated(id));
        }
    }

    /// The functions that the body and its lambdas give to an `update`. One
    /// that nobody knows because it was refused is no other of its type, unless
    /// a `let` at the top of a file holds it.
    fn updates(&mut self, id: BodyId) {
        let body = self.calls.program().body(id);
        let mut named = None;
        for expr in body.exprs().ids() {
            let node = Node::Expr(expr);
            let acts = self.calls.acts(id, node);
            let is_update = acts.iter().any(|act| match act {
                Act::Runs(Doer::Entry { entry, .. }) => self.updates.contains(entry),
                _ => false,
            });
            if !is_update {
                continue;
            }
            let argument = argument(self.calls, id, expr);
            if let Some(value) = argument {
                let named = named.get_or_insert_with(|| named_functions(self.calls, id));
                if is_lost(self.calls, body, named, value) {
                    continue;
                }
            }
            let given = given(self.calls, id, expr);
            let effects = given.iter().map(|doer| self.found.doer(doer).all());
            let effects = effects.fold(Effects::NONE, Effects::union);
            if !effects.is_empty() {
                let at = body.expr(argument.unwrap_or(expr)).span;
                let key = Key::Argument(at);
                self.refuse(key, What::Update, at, effects, Start::Given(id, expr));
            }
        }
    }
}

/// Whether an act is a part of evaluating what it stands in: what is only
/// named or kept there runs later, if ever.
fn runs_now(act: &Act<'_>) -> bool {
    match act {
        Act::Does { .. } | Act::Runs(_) | Act::Policy { .. } => true,
        Act::Given { place, .. } => !matches!(place, Place::Kept | Place::Page),
        Act::Names(_) | Act::Context(_) | Act::Reads(_) | Act::Writes(_) | Act::Sql => false,
    }
}

/// The functions that a call of the library is given. A parameter may be any
/// function of its type. Where nothing is given, nothing is known.
fn given<'p>(calls: &Calls<'p>, id: BodyId, expr: ExprId) -> Vec<Doer<'p>> {
    let acts = calls.acts(id, Node::Expr(expr)).iter();
    let given = acts.filter_map(|act| match act {
        Act::Given { what, .. } => Some(what),
        _ => None,
    });
    let (mut known, mut is_param) = (Vec::new(), false);
    for doer in given {
        match doer {
            Doer::Param(_) => is_param = true,
            Doer::Value => {}
            Doer::Unit(_) | Doer::Entry { .. } | Doer::Client(_) => known.push(doer.clone()),
        }
    }
    if is_param && known.is_empty() {
        let (types, body) = (&calls.program().types, calls.program().body(id));
        let ty = argument(calls, id, expr).map(|value| types.without_null(body.expr(value).ty));
        let summary = ty.and_then(|ty| types.try_identity(ty));
        known.extend(summary.map(|ty| Doer::Unit(Unit::Values(ty))));
    }
    known
}

/// The function that a call is given.
fn argument(calls: &Calls<'_>, id: BodyId, expr: ExprId) -> Option<ExprId> {
    let program = calls.program();
    let (types, body) = (&program.types, program.body(id));
    let ExprKind::Call(call) = &body.expr(expr).kind else {
        return None;
    };
    call.args.iter().find_map(|arg| {
        let ArgValue::Expr(value) = arg.value else {
            return None;
        };
        let ty = types.resolve(types.without_null(body.expr(value).ty));
        matches!(types.kind(ty), TyKind::Function(..)).then_some(value)
    })
}

fn all(slots: &Slots) -> Effects {
    let sets = Part::ALL.into_iter().filter_map(|part| part.of(slots));
    sets.fold(Effects::NONE, Effects::union)
}

fn without(effects: Effects, others: Effects) -> Effects {
    effects
        .iter()
        .filter(|&one| !others.contains(one))
        .collect()
}

fn both(effects: Effects, others: Effects) -> Effects {
    effects.iter().filter(|&one| others.contains(one)).collect()
}

/// The reports. Each shows the way to the first of the effects, in the first
/// instance that has it.
fn in_words(calls: &Calls<'_>, refused: &[Refused]) -> Vec<Diagnostic> {
    let mut by_effect: BTreeMap<Effect, Vec<(&Refused, Effects, Start)>> = BTreeMap::new();
    for one in refused {
        let sets = one.instances.iter().map(|(effects, _)| *effects);
        let effects = sets.fold(Effects::NONE, Effects::union);
        let instance = effects.iter().next().and_then(|first| {
            let mut instances = one.instances.iter();
            let has_it = instances.find(|(effects, _)| effects.contains(first))?;
            Some((first, has_it.1))
        });
        if let Some((first, start)) = instance {
            by_effect
                .entry(first)
                .or_default()
                .push((one, effects, start));
        }
    }
    let mut reports = Vec::new();
    for (effect, refused) in by_effect {
        let paths = Paths::of(calls, effect);
        for (one, effects, start) in refused {
            let report = report(calls, one, effects);
            reports.push(with_way(report, calls, &paths, effect, one.at, start));
        }
    }
    reports
}

fn report(calls: &Calls<'_>, refused: &Refused, effects: Effects) -> Diagnostic {
    let program = calls.program();
    let types = &program.types;
    let (code, message, hint): (Code, String, &str) = match refused.what {
        What::Let(def) => {
            let name = program.def(def).name;
            let name = name.map_or("this `let`".to_owned(), |name| {
                format!("`{}`", types.text(name.symbol))
            });
            (
                codes::EFF0001,
                format!(
                    "{name} is evaluated when the program starts, and cannot do this there: {effects}"
                ),
                "only `env`, `fs.read` and `time` are possible there; do the rest in a function, \
                 and call it where the value is needed",
            )
        }
        What::Option(site) => {
            let name = match program.sites()[site].kind {
                SiteKind::Option(name) => format!("the option `{}`", types.text(name)),
                _ => "this option".to_owned(),
            };
            (
                codes::EFF0002,
                format!(
                    "{name} is evaluated when the program starts, and cannot do this there: {effects}"
                ),
                "only `env`, `fs.read` and `time` are possible there; a function that is given \
                 as a value and runs later may do more",
            )
        }
        What::Update => (
            codes::EFF0003,
            format!(
                "a function that is given to `update` cannot do anything but find the new value, and this one does: {effects}"
            ),
            "do it before the call, and use what it yields in the function",
        ),
        What::Invariant => (
            codes::EFF0004,
            format!("an invariant can only look at the fields, and this one does more: {effects}"),
            "check it where the value is made",
        ),
    };
    Diagnostic::new(code, refused.at, message).with_hint(hint)
}

/// Adds the way: its first steps and its last.
fn with_way(
    mut report: Diagnostic,
    calls: &Calls<'_>,
    paths: &Paths,
    effect: Effect,
    at: Span,
    start: Start,
) -> Diagnostic {
    let way = match start {
        Start::Body(id) => {
            let unit = Unit::Body(id);
            let parts = Part::ALL.into_iter();
            let mut parts = parts.filter(|&part| paths.end(unit, part).is_some());
            parts.next().map(|part| (None, Some((unit, part))))
        }
        Start::Evaluated(id) => {
            let mut acts = Vec::new();
            for node in calls.unit_nodes(Unit::Body(id)) {
                let here = calls.acts(id, node).iter().filter(|act| runs_now(act));
                acts.extend(here.map(|act| (node, act.clone())));
            }
            shortest(calls, paths, effect, id, &acts)
        }
        Start::Given(id, expr) => {
            let (given, node) = (given(calls, id, expr).into_iter(), Node::Expr(expr));
            let acts: Vec<(Node, Act<'_>)> = given.map(|doer| (node, Act::Runs(doer))).collect();
            shortest(calls, paths, effect, id, &acts)
        }
    };
    let Some((first, rest)) = way else {
        return report;
    };
    let rest_length = rest.and_then(|(unit, part)| paths.end(unit, part));
    let length = usize::from(first.is_some()) + rest_length.map_or(0, |(length, _)| length);
    let steps = rest
        .into_iter()
        .flat_map(|(unit, part)| paths.steps(unit, part));
    let shown: Vec<Step> = first.into_iter().chain(steps).take(SHOWN + 1).collect();
    let last = rest_length.map(|(_, last)| last).or(first);
    let mut before = at;
    for (n, step) in shown.iter().enumerate() {
        let is_last = n + 1 == length;
        let is_cut = n == SHOWN && !is_last;
        let step = if is_cut {
            last.as_ref().unwrap_or(step)
        } else {
            step
        };
        // The types that a type holds are read with it, and at no place of
        // their own, so one line stands for all of them.
        if let (Unit::Decoder(_), Some(Unit::Decoder(_))) = (step.unit, step.to) {
            continue;
        }
        before = place(calls, *step).unwrap_or(before);
        let message = match step.to {
            Some(to) => format!("through {}", name(calls, to)),
            None if is_cut => {
                let left = length - SHOWN - 1;
                let steps = if left == 1 { "step" } else { "steps" };
                format!("`{effect}` begins here, after {left} more {steps}")
            }
            None => format!("`{effect}` begins here"),
        };
        report = report.with_related(before, message);
    }
    report
}

/// A first step, and the part of a unit where the way goes on.
type Way = (Option<Step>, Option<(Unit, Part)>);

/// The shortest way that begins at one of these acts of a body.
fn shortest(
    calls: &Calls<'_>,
    paths: &Paths,
    effect: Effect,
    id: BodyId,
    acts: &[(Node, Act<'_>)],
) -> Option<Way> {
    let mut best: Option<(usize, Way)> = None;
    let mut offer = |length: usize, node: Node, on: Option<(Unit, Part)>| {
        if best.as_ref().is_none_or(|(other, _)| length < *other) {
            let step = Step {
                unit: Unit::Body(id),
                node: Some(node),
                to: on.map(|(unit, _)| unit),
            };
            best = Some((length, (Some(step), on)));
        }
    };
    let mut found = Found::new(calls, Effects::NONE);
    let program = calls.program();
    for (node, act) in acts {
        let units: Vec<Unit> = match act {
            Act::Runs(Doer::Unit(unit))
            | Act::Names(Doer::Unit(unit))
            | Act::Given {
                what: Doer::Unit(unit),
                ..
            } => vec![*unit],
            Act::Policy { site, .. } => {
                let bodies = program.bodies_of(BodyOwner::Site(*site));
                bodies.map(Unit::Body).collect()
            }
            act => {
                if found.act(act).all().contains(effect) {
                    offer(1, *node, None);
                }
                continue;
            }
        };
        for unit in units {
            for part in Part::ALL {
                if let Some((length, _)) = paths.end(unit, part) {
                    offer(length + 1, *node, Some((unit, part)));
                }
            }
        }
    }
    best.map(|(_, way)| way)
}

/// Where a step is taken: at its node, or for a unit without one at what it
/// leads to.
fn place(calls: &Calls<'_>, step: Step) -> Option<Span> {
    let program = calls.program();
    let of_body = |id: BodyId| match program.body(id).owner {
        BodyOwner::Def(def) => {
            let def = program.def(def);
            def.name.map_or(def.span, |name| name.span)
        }
        BodyOwner::Site(site) => program.sites()[site].span,
        BodyOwner::EntryDefault { .. } => program.body(id).span,
    };
    match (step.unit, step.node) {
        (Unit::Body(id) | Unit::Lambda(id, _), Some(node)) => Some(program.body(id).span_of(node)),
        (Unit::Body(id), None) => Some(of_body(id)),
        _ => match step.to? {
            Unit::Body(id) => Some(of_body(id)),
            Unit::Lambda(id, lambda) => Some(program.body(id).lambda(lambda).span),
            Unit::Values(_) | Unit::Decoder(_) => None,
        },
    }
}

/// What a report calls a unit that something is reached through.
fn name(calls: &Calls<'_>, unit: Unit) -> String {
    let program = calls.program();
    let types = &program.types;
    let id = match unit {
        Unit::Body(id) => id,
        Unit::Lambda(..) => return "a function that is written here".to_owned(),
        Unit::Values(_) => return "a value that may be any function of its type".to_owned(),
        Unit::Decoder(_) => return "what is done to read a value".to_owned(),
    };
    match program.body(id).owner {
        BodyOwner::Def(id) => {
            let def = program.def(id);
            let name = def.name.map_or("", |name| types.text(name.symbol));
            match def.kind {
                DefKind::Context(_) => format!("the context `{name}`"),
                DefKind::Job(_) => format!("the job `{name}`"),
                _ => format!("`{name}`"),
            }
        }
        BodyOwner::Site(site) => {
            let site = &program.sites()[site];
            match site.kind {
                SiteKind::ParamDefault(_) | SiteKind::FieldDefault { .. } => {
                    "a default value".to_owned()
                }
                SiteKind::Policy(_) => {
                    let table = program.def(site.owner).name;
                    let table = table.map_or("", |name| types.text(name.symbol));
                    format!("a policy of `{table}`")
                }
                SiteKind::Option(name) => format!("the option `{}`", types.text(name)),
                SiteKind::Scope(_) => "the rows behind `in`".to_owned(),
                SiteKind::Invariant => "an invariant".to_owned(),
                SiteKind::Guard => "a guard".to_owned(),
            }
        }
        BodyOwner::EntryDefault { .. } => "a default value".to_owned(),
    }
}

/// The contexts that read themselves, whether for a policy or not (§12.7(2)).
///
/// Two that read each other are in one cycle, and so is a third that one of
/// them and it read each other. One that a `with_context` sets is read like any
/// other (interim), as the slots say.
///
/// With how often a loop looked at something to find the places.
pub(super) fn contexts(calls: &Calls<'_>) -> (Vec<Diagnostic>, usize) {
    let program = calls.program();
    let mut read: BTreeMap<DefId, FxHashSet<DefId>> = BTreeMap::new();
    let mut without_policies: FxHashMap<DefId, FxHashSet<DefId>> = FxHashMap::default();
    let defs = |list: Option<&[ContextRef]>| {
        let list = list.unwrap_or_default().iter();
        let defs = list.filter_map(|context| match context {
            ContextRef::Request => None,
            ContextRef::Def(def) => Some(*def),
        });
        defs.collect::<Vec<DefId>>()
    };
    for (id, def) in program.defs().iter() {
        if !matches!(def.kind, DefKind::Context(_)) {
            continue;
        }
        let (mut own, mut all) = (FxHashSet::default(), FxHashSet::default());
        for body in program.bodies_of(BodyOwner::Def(id)) {
            let slots = &program.body(body).slots;
            own.extend(defs(slots.contexts.as_deref()));
            all.extend(defs(slots.policy_contexts.as_deref()));
        }
        all.extend(&own);
        if all.contains(&id) {
            read.insert(id, all);
            without_policies.insert(id, own);
        }
    }
    let mut seen: FxHashSet<DefId> = FxHashSet::default();
    let mut cycles = Vec::new();
    for &first in read.keys() {
        if !seen.insert(first) {
            continue;
        }
        let mut cycle = vec![first];
        let mut at = 0;
        while at < cycle.len() {
            let one = cycle[at];
            at += 1;
            let others = read[&one].iter().copied();
            let mutual =
                others.filter(|other| read.get(other).is_some_and(|all| all.contains(&one)));
            cycle.extend(mutual.filter(|&other| seen.insert(other)));
        }
        cycle.sort_unstable();
        let by_policy = cycle.iter().any(|one| {
            let own = &without_policies[one];
            !cycle.iter().any(|other| own.contains(other))
        });
        cycles.push((cycle, by_policy));
    }
    // Of those that need each other, no place is shown.
    let alone = cycles.iter().filter(|(cycle, _)| cycle.len() == 1);
    let alone: Vec<DefId> = alone.map(|(cycle, _)| cycle[0]).collect();
    let (places, steps) = again::places(calls, &alone);
    let reports = cycles.iter().map(|(cycle, by_policy)| {
        let again = places.get(&cycle[0]);
        cycle_report(calls, cycle, *by_policy, again)
    });
    (reports.collect(), steps)
}

/// `by_policy`: whether one of them needs the others for a policy only. `again`
/// is where the only one needs itself.
fn cycle_report(
    calls: &Calls<'_>,
    cycle: &[DefId],
    by_policy: bool,
    again: Option<&Again>,
) -> Diagnostic {
    let program = calls.program();
    let named = |id: DefId| {
        let def = program.def(id);
        let name = def.name.map_or("", |name| program.types.text(name.symbol));
        (name, def.name.map_or(def.span, |name| name.span))
    };
    let (name, at) = named(cycle[0]);
    let others = &cycle[1..];
    let message = match others {
        [] => format!("the context `{name}` needs its own value to find its value"),
        [other] => format!(
            "the contexts `{name}` and `{}` need the value of each other",
            named(*other).0
        ),
        _ => format!(
            "the context `{name}` and {} others need the values of each other",
            others.len()
        ),
    };
    let mut report = Diagnostic::new(codes::EFF0005, at, message);
    for (n, &other) in others.iter().enumerate().take(SHOWN + 1) {
        let (name, span) = named(other);
        let left = others.len() - n - 1;
        let message = match n == SHOWN && left > 0 {
            true => format!("`{name}` and {left} more"),
            false => format!("`{name}`"),
        };
        report = report.with_related(span, message);
    }
    if let Some(again) = again {
        let message = match again.through {
            Some(unit) => format!("through {}", self::name(calls, unit)),
            None => "it is read here".to_owned(),
        };
        report = report.with_related(again.at, message);
    }
    // A policy that asks in spite of a `sudo` is not switched off by another.
    let by_policy = by_policy && !again.is_some_and(|again| again.in_sudo);
    report.with_hint(match (others, by_policy) {
        ([], false) => "find the value without the context",
        ([], true) => {
            "a policy asks for it: build and run the query inside `sudo`, or find the value \
             without it"
        }
        (_, false) => "one of them has to find its value without the others",
        (_, true) => {
            "one of them has to find its value without the others; no policy asks for a context \
             if the query is built and run inside `sudo`"
        }
    })
}
