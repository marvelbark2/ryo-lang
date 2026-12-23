//! What can be said only when every type has its contents and its identity.

use super::graph::{def_groups, groups};
use super::ordered::{Asked, Fault, of_id, of_key, parts, roots};
use super::read::Check;
use super::report::{self, quote};
use crate::hir::Program;
use crate::ty::{
    Condition, Contents, DeclKind, DefId, Encoding, Field, IdMap, Kind, ParamOwner, Presence, Ty,
    TyKind, Types,
};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::{Diagnostic, SourceDb, Span};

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
    for check in checks {
        match check {
            Check::Key(key) => fault(key.span, of_key(types, key.ty), reports),
            Check::Id(of) => fault(of.span, of_id(types, of.ty), reports),
            Check::Args(def, args) => {
                for (n, arg) in args.iter().enumerate() {
                    fault(arg.span, asked.of_arg(types, *def, n, arg.ty), reports);
                }
            }
            Check::Brought { at, of, fields } => {
                types.expand(*of);
                let own = types.fields(*of).unwrap_or_default();
                let own: FxHashMap<_, &Field> = own.iter().map(|one| (one.name, one)).collect();
                let differs = |field: &&Field| match own.get(&field.name) {
                    None => true,
                    // What may be absent there would have to be there here.
                    Some(own) => {
                        !(types.has_error(own.ty)
                            || types.has_error(field.ty)
                            || types.same(own.ty, field.ty))
                            || own.is_optional() && !field.is_optional()
                    }
                };
                let names = fields.iter().filter(differs);
                let names = names.map(|field| types.text(field.name).to_owned());
                let names: Vec<String> = names.collect();
                if !names.is_empty() {
                    let of = report::shown(types, *of);
                    reports.push(report::brought_differs(*at, &names, &of));
                }
            }
        }
    }
}

/// The fields of errors: they are sent out, so they are data that is encoded.
/// A field that holds something else keeps its type. What another error holds
/// in a field of its own has its report there.
pub(super) fn error_fields(
    types: &Types,
    fields: impl Iterator<Item = (Ty, Span)>,
    reports: &mut Vec<Diagnostic>,
) {
    let is_error = |def: DefId| types.decl_kind(def) == Some(DeclKind::Error);
    for (ty, at) in fields {
        if types.has_error(ty) {
            continue;
        }
        let kind = types.value_kind(ty);
        if matches!(kind.answer, Kind::Function | Kind::Handle) {
            if kind.within.is_some_and(is_error) {
                continue;
            }
            let part = part_name(types, kind.part);
            reports.push(report::not_data(at, &part, kind.part == ty));
            continue;
        }
        let encoding = types.encoding(ty);
        if matches!(
            encoding.answer,
            Encoding::Secret | Encoding::Row | Encoding::Opaque
        ) && !encoding.within.is_some_and(is_error)
        {
            let part = part_name(types, encoding.part);
            reports.push(report::not_encoded(at, &part, encoding.part == ty));
        }
    }
}

/// What a part of a type is called in a sentence.
fn part_name(types: &Types, part: Ty) -> String {
    match types.kind(part) {
        TyKind::Declared(def, _) => {
            let name = types.text(types.decl_name(def));
            match types.decl_kind(def) {
                Some(DeclKind::Table) => format!("a row of `{name}`"),
                _ => format!("a value of `{name}`"),
            }
        }
        TyKind::Scalar(crate::ty::Scalar::Secret) => "a `secret`".to_owned(),
        TyKind::Stream(_) => "a stream".to_owned(),
        TyKind::Query(_) => "a query".to_owned(),
        _ => "a function".to_owned(),
    }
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
    let mut edges = Vec::new();
    for def in defs.iter().copied().filter(grows) {
        for ty in parts(types, roots(types, def)) {
            if let TyKind::Declared(to, _) = types.kind(ty)
                && grows(&to)
            {
                edges.push((def, to));
            }
        }
    }
    def_groups(types.def_count(), edges)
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
pub(super) fn unbuildable(types: &mut Types, defs: &[DefId]) -> Vec<Vec<DefId>> {
    let mut nodes: Vec<Made> = Vec::new();
    let mut places: FxHashMap<Made, u32> = FxHashMap::default();
    let mut generic: IdMap<DefId, u32> = IdMap::new();
    let mut place = |nodes: &mut Vec<Made>, made: Made| {
        *places.entry(made).or_insert_with(|| {
            nodes.push(made);
            nodes.len() as u32 - 1
        })
    };
    for &def in defs {
        let count = types.decl_params(def).len() as u32;
        let params: Vec<Ty> = (0..count).map(|n| types.decl_param(def, n)).collect();
        let ty = types.declared(def, &params);
        generic.insert(def, place(&mut nodes, Made::Type(ty)));
    }
    let (mut edges, mut any) = (Vec::new(), Vec::new());
    while let Some(&node) = nodes.get(edges.len()) {
        let needs = needs(types, node);
        any.push(matches!(needs, Needs::Any(_)));
        let needs = match needs {
            Needs::Nothing => Vec::new(),
            Needs::All(needs) | Needs::Any(needs) => needs,
        };
        let to = needs.into_iter().map(|one| place(&mut nodes, one));
        edges.push(to.collect());
    }
    let graph = Making { edges, any };
    let all: Vec<u32> = (0..nodes.len() as u32).collect();
    let stuck = graph.stuck(&all);
    let is_stuck = {
        let mut set = vec![false; nodes.len()];
        stuck.iter().for_each(|&n| set[n as usize] = true);
        move |def: DefId| generic.get(def).is_some_and(|&n| set[n as usize])
    };
    // Two groups of types with a declaration in common are one group.
    let mut shared: Vec<(DefId, DefId)> = Vec::new();
    for group in graph.groups(stuck) {
        let group = group.into_iter().filter_map(|n| match nodes[n as usize] {
            Made::Type(ty) | Made::Full(ty) => match types.kind(ty) {
                TyKind::Declared(def, _) => Some(def),
                _ => None,
            },
            Made::Case(..) => None,
        });
        let group: Vec<DefId> = group.filter(|&def| is_stuck(def)).collect();
        let next = group.iter().skip(1).chain(group.first());
        let pairs = group.iter().zip(next);
        shared.extend(pairs.map(|(&a, &b)| (a, b)));
    }
    def_groups(types.def_count(), shared)
}

/// What needs what to be made.
struct Making {
    edges: Vec<Vec<u32>>,
    /// Whether one of its needs is enough for a node.
    any: Vec<bool>,
}

impl Making {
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
