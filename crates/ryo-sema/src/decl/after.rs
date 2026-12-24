//! What can be said only when every type has its contents and its identity.

use super::graph::{def_groups, groups, naming_groups};
use super::ordered::{Asked, Fault, Orders, of_id};
use super::read::{Brought, Check};
use super::report::{self, quote};
use crate::hir::Program;
use crate::ty::{
    Condition, Contents, DefId, Field, IdMap, ParamOwner, Presence, Ty, TyKind, TypeId, Types,
};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::{Diagnostic, SourceDb, Span, Symbol};

/// The text at a place, for a message.
fn text_at(sources: &SourceDb, span: Span) -> String {
    let text = sources.file(span.file).text();
    let range = span.start() as usize..span.end() as usize;
    quote(text.get(range).unwrap_or_default())
}

/// Looks at the type arguments and at what `...U` brought.
pub(super) fn checks(
    types: &mut Types,
    sources: &SourceDb,
    asked: &Asked,
    orders: &mut Orders,
    checks: &[Check],
    reports: &mut Vec<Diagnostic>,
) {
    let fault = |at: Span, fault: Option<Fault>, reports: &mut Vec<Diagnostic>| {
        reports.extend(fault.map(|fault| {
            let text = text_at(sources, at);
            match fault {
                Fault::NoOrder(_) => report::no_order(at, &text),
                Fault::NoTable(_) => report::no_table(at, &text),
            }
        }));
    };
    // The fields of the types that are chosen from. A type has the same ones
    // under each of its names.
    let mut subjects: FxHashMap<TypeId, Option<FxHashMap<Symbol, Field>>> = FxHashMap::default();
    for check in checks {
        match check {
            Check::Key(key) => fault(key.span, orders.of_key(types, key.ty), reports),
            Check::Id(of) => fault(of.span, of_id(types, of.ty), reports),
            Check::Args(def, args) => {
                for (n, arg) in args.iter().enumerate() {
                    let what = asked.of_arg(types, orders, *def, n, arg.ty);
                    fault(arg.span, what, reports);
                }
            }
            Check::Brought(brought) => {
                let of = brought.of;
                let own = subjects.entry(types.identity(of)).or_insert_with(|| {
                    types.expand(of);
                    let own = types.fields(of)?.iter();
                    Some(own.map(|&field| (field.name, field)).collect())
                });
                // One that stands for the error type can be like anything.
                let Some(own) = own else {
                    continue;
                };
                let names = differing(types, own, brought);
                if !names.is_empty() {
                    let of = report::shown(types, of);
                    reports.push(report::brought_differs(brought.at, &names, &of));
                }
            }
        }
    }
}

/// The names that `...U` brings and that the subject of the projection does
/// not have like that. One that is missing because of a mistake in the subject
/// is not among them.
fn differing(types: &Types, own: &FxHashMap<Symbol, Field>, brought: &Brought) -> Vec<String> {
    let differs = |field: &&Field| match own.get(&field.name) {
        None => !brought.is_incomplete,
        // What may be absent there would have to be there here.
        Some(own) => {
            !(types.has_error(own.ty) || types.has_error(field.ty) || types.same(own.ty, field.ty))
                || own.is_optional() && !field.is_optional()
        }
    };
    let names = brought.fields.iter().filter(differs);
    names
        .map(|field| types.text(field.name).to_owned())
        .collect()
}

/// The type parameters of a function that no type of a parameter holds, by
/// their places. An alias holds one only if what it stands for does.
pub(super) fn unseen(types: &Types, function: DefId, count: usize, params: &[Ty]) -> Vec<usize> {
    let mut held = vec![false; count];
    let mut seen: FxHashSet<Ty> = FxHashSet::default();
    let mut stack = params.to_vec();
    while let Some(ty) = stack.pop() {
        // An alias without the parameter among its arguments has none inside.
        if !types.has_param(ty) || !seen.insert(ty) {
            continue;
        }
        let ty = types.resolve(ty);
        if let TyKind::Param(param) = types.kind(ty)
            && param.owner == ParamOwner::Def(function)
            && let Some(held) = held.get_mut(param.index as usize)
        {
            *held = true;
        }
        types.each_part(ty, &mut |part| stack.push(part));
    }
    (0..count).filter(|&n| !held[n]).collect()
}

// ── Cycles ─────────────────────────────────────────────────────────────────

/// Where a declaration is named, and the name.
pub(super) fn named(program: &Program, def: DefId) -> (Span, String) {
    let types = &program.types;
    let own = program.def(def);
    let at = own.name.map_or(own.span, |name| name.span);
    let name = own.name.map_or("", |name| types.text(name.symbol));
    (at, name.to_owned())
}

/// The report about a group: at its first declaration, with the others.
pub(super) fn about(
    program: &Program,
    group: &[DefId],
    report: fn(Span, &str, &[(Span, String)]) -> Diagnostic,
) -> Diagnostic {
    let mut all = group.iter().map(|&def| named(program, def));
    let (at, name) = all.next().expect("a group has a member");
    let others: Vec<_> = all.collect();
    report(at, &name, &others)
}

/// The groups of declarations whose types lead to others without end.
pub(super) fn growing(types: &Types, defs: &[DefId]) -> Vec<Vec<DefId>> {
    let grows = |&def: &DefId| types.grows(def);
    let defs: Vec<DefId> = defs.iter().copied().filter(grows).collect();
    naming_groups(types, &defs)
}

/// A type that a value is made of, or one case of an enum. A value of a type
/// needs one of each type that it leads to; one of an enum needs any case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Made {
    Type(Ty),
    /// A list or a map with something in it; a type that is neither is needed
    /// as it is.
    Full(Ty),
    Case(Ty, u32),
}

/// What has to be made first.
enum Needs {
    /// Nothing, or nothing that can be told.
    Nothing,
    All(Vec<Made>),
    Any(Vec<Made>),
}

/// The groups of declarations of which no value can be made, since each needs
/// one of another.
///
/// What is asked for are types, and not declarations: `type Pair<T> { a: T }`
/// is no part of the mistake in `type Node { next: Pair<Node> }`. A declaration
/// is in a group only if no value can be made of it with any type arguments.
///
/// Types that need each other are made of declarations that name each other,
/// in their contents or in the type arguments there. So only the types that
/// such declarations lead to are looked at.
pub(super) fn unbuildable(types: &mut Types, defs: &[DefId]) -> Vec<Vec<DefId>> {
    let mut graph = Making::default();
    for def in naming_groups(types, defs).into_iter().flatten() {
        graph.add(types, def);
    }
    graph.complete(types);
    let stuck = graph.stuck(&graph.all());
    let mut groups: Vec<Vec<DefId>> = Vec::new();
    for group in graph.groups(stuck) {
        let group = group
            .into_iter()
            .filter_map(|n| match graph.nodes[n as usize] {
                Made::Type(ty) | Made::Full(ty) => match types.kind(ty) {
                    TyKind::Declared(def, _) => Some(def),
                    _ => None,
                },
                Made::Case(..) => None,
            });
        groups.push(group.collect());
    }
    // A type can be in a group by its arguments, and its declaration name none
    // of the others.
    for &def in groups.iter().flatten() {
        graph.add(types, def);
    }
    graph.complete(types);
    let mut is_stuck = vec![false; graph.nodes.len()];
    for n in graph.stuck(&graph.all()) {
        is_stuck[n as usize] = true;
    }
    // Two groups of types with a declaration in common are one group.
    let mut shared: Vec<(DefId, DefId)> = Vec::new();
    for mut group in groups {
        group.retain(|&def| graph.plain.get(def).is_some_and(|&n| is_stuck[n as usize]));
        let next = group.iter().skip(1).chain(group.first());
        let pairs = group.iter().zip(next);
        shared.extend(pairs.map(|(&a, &b)| (a, b)));
    }
    def_groups(types.def_count(), shared)
}

/// What needs what to be made.
#[derive(Default)]
struct Making {
    nodes: Vec<Made>,
    places: FxHashMap<Made, u32>,
    edges: Vec<Vec<u32>>,
    /// Whether one of its needs is enough for a node.
    any: Vec<bool>,
    /// The nodes of declarations with their own type parameters.
    plain: IdMap<DefId, u32>,
}

impl Making {
    fn all(&self) -> Vec<u32> {
        (0..self.nodes.len() as u32).collect()
    }

    fn place(&mut self, made: Made) -> u32 {
        *self.places.entry(made).or_insert_with(|| {
            self.nodes.push(made);
            self.nodes.len() as u32 - 1
        })
    }

    /// Asks for a value of a declaration, whatever its type parameters stand
    /// for.
    fn add(&mut self, types: &mut Types, def: DefId) {
        if !self.plain.contains(def) {
            let count = types.decl_params(def).len() as u32;
            let params: Vec<Ty> = (0..count).map(|n| types.decl_param(def, n)).collect();
            let ty = types.declared(def, &params);
            let place = self.place(Made::Type(ty));
            self.plain.insert(def, place);
        }
    }

    /// Finds all that is needed for what was asked.
    fn complete(&mut self, types: &mut Types) {
        while let Some(&node) = self.nodes.get(self.edges.len()) {
            let needs = needs(types, node);
            self.any.push(matches!(needs, Needs::Any(_)));
            let needs = match needs {
                Needs::Nothing => Vec::new(),
                Needs::All(needs) | Needs::Any(needs) => needs,
            };
            let to = needs.into_iter().map(|one| self.place(one)).collect();
            self.edges.push(to);
        }
    }

    /// The nodes among these that cannot be made even if all others can.
    fn stuck(&self, among: &[u32]) -> Vec<u32> {
        let place: FxHashMap<u32, usize> = among.iter().copied().zip(0..).collect();
        let mut waiting: Vec<Vec<usize>> = vec![Vec::new(); among.len()];
        let mut open: Vec<usize> = Vec::with_capacity(among.len());
        for (n, &node) in among.iter().enumerate() {
            let edges = &self.edges[node as usize];
            let within: Vec<usize> = edges
                .iter()
                .filter_map(|to| place.get(to).copied())
                .collect();
            open.push(match (self.any[node as usize], within.len()) {
                // One that is not among them will do.
                (true, count) if count < edges.len() => 0,
                (true, _) => 1,
                (false, count) => count,
            });
            within.iter().for_each(|&to| waiting[to].push(n));
        }
        let mut ready: Vec<usize> = (0..among.len()).filter(|&n| open[n] == 0).collect();
        let mut can = vec![false; among.len()];
        while let Some(n) = ready.pop() {
            if std::mem::replace(&mut can[n], true) {
                continue;
            }
            for &other in &waiting[n] {
                open[other] = open[other].saturating_sub(1);
                if open[other] == 0 {
                    ready.push(other);
                }
            }
        }
        let stuck = among.iter().zip(can).filter(|one| !one.1);
        stuck.map(|one| *one.0).collect()
    }

    /// The groups of nodes that need each other, among those that cannot be
    /// made, and could not be made if all others were.
    fn groups(&self, stuck: Vec<u32>) -> Vec<Vec<u32>> {
        let mut found = Vec::new();
        let mut work = vec![stuck];
        while let Some(among) = work.pop() {
            let place: FxHashMap<u32, u32> = among.iter().copied().zip(0..).collect();
            let edges = among.iter().map(|&node| {
                let edges = self.edges[node as usize].iter();
                edges.filter_map(|to| place.get(to).copied()).collect()
            });
            let edges: Vec<Vec<u32>> = edges.collect();
            for group in groups(&edges) {
                let group: Vec<u32> = group.into_iter().map(|n| among[n as usize]).collect();
                let left = self.stuck(&group);
                if left.len() == group.len() {
                    found.push(group);
                } else if !left.is_empty() {
                    work.push(left);
                }
            }
        }
        found
    }
}

fn needs(types: &mut Types, node: Made) -> Needs {
    let of_fields = |fields: &[Field]| {
        let needed = fields.iter().filter(|field| {
            // What a default gives is a value, too.
            matches!(field.presence(), Presence::Required | Presence::Default(_))
        });
        Needs::All(needed.map(|field| Made::Type(field.ty)).collect())
    };
    let (ty, is_full) = match node {
        Made::Case(ty, case) => {
            return types.payload(ty, case).map_or(Needs::Nothing, of_fields);
        }
        Made::Type(ty) => (ty, false),
        Made::Full(ty) => (ty, true),
    };
    let same = |ty| {
        Needs::All(vec![if is_full {
            Made::Full(ty)
        } else {
            Made::Type(ty)
        }])
    };
    if types.has_error(ty) {
        return Needs::Nothing;
    }
    if let TyKind::Declared(def, _) = types.kind(ty) {
        if types.grows(def) {
            return Needs::Nothing;
        }
        types.expand(ty);
    }
    match types.kind(ty) {
        TyKind::Record(fields) => of_fields(fields),
        TyKind::List(part) if is_full => Needs::All(vec![Made::Type(part)]),
        TyKind::Map(key, value) if is_full => Needs::All(vec![Made::Type(key), Made::Type(value)]),
        TyKind::Refined(base, conditions) => {
            let has_elements = conditions.iter().any(|&one| {
                matches!(types.condition(one), Condition::Count { low: Some(low), .. } if *low > 0)
            });
            if has_elements {
                Needs::All(vec![Made::Full(base)])
            } else {
                same(base)
            }
        }
        TyKind::Declared(def, args) => match types.contents(def) {
            // One step at a time, so that a chain of aliases is gone through
            // once.
            Some(&Contents::Alias(to)) => {
                let args = args.to_vec();
                same(types.substitute(to, ParamOwner::Def(def), &args))
            }
            Some(Contents::Enum(cases)) if !cases.is_empty() => {
                let cases = 0..cases.len() as u32;
                Needs::Any(cases.map(|n| Made::Case(ty, n)).collect())
            }
            Some(Contents::Record(_) | Contents::Table(_) | Contents::Error(_)) => {
                types.fields(ty).map_or(Needs::Nothing, of_fields)
            }
            _ => Needs::Nothing,
        },
        _ => Needs::Nothing,
    }
}
