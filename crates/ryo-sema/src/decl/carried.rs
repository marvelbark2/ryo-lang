//! What errors carry.
//!
//! An error is sent out, so each of its fields is data that can be encoded.
//! What a field holds may lie deep in it, and many errors hold the same types.
//! So the types that all errors lead to are one graph, which is gone through
//! twice: forward to find it, and back from what cannot be sent out. That
//! takes time linear in the declarations, whatever leads to what.
//!
//! A declaration is there once, as it is written, and not once for each list
//! of type arguments. What it is given for a type parameter counts where the
//! parameter is the type of something that its values hold.
//!
//! Two things are passed over. Another error has the report about its fields
//! at its own declaration. And the key of a map is no value that is carried:
//! one without an order has its report, and whether it has a name in JSON is
//! asked where something is encoded.

use super::report;
use crate::ty::{Contents, DeclKind, DefId, Kind, ParamOwner, Scalar, Ty, TyKind, Types};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::{Diagnostic, Span};

/// Judges the fields of all errors. A field that holds what cannot be sent
/// out keeps its type.
pub(super) fn error_fields(types: &Types, fields: &[(Ty, Span)], reports: &mut Vec<Diagnostic>) {
    let graph = Graph::from(types, fields.iter().map(|field| field.0));
    let no_data = graph.nearest(|ty| is_no_data(types, ty));
    let not_sent = graph.nearest(|ty| is_never_sent(types, ty));
    for &(ty, at) in fields {
        if types.has_error(ty) {
            continue;
        }
        let place = graph.places[&Held::Type(ty)] as usize;
        if let Some(part) = no_data[place] {
            reports.push(report::not_data(at, &part_name(types, part), part == ty));
        } else if let Some(part) = not_sent[place] {
            reports.push(report::not_encoded(at, &part_name(types, part), part == ty));
        }
    }
}

/// Whether the values of a type are no data, whatever is in it.
fn is_no_data(types: &Types, ty: Ty) -> bool {
    match types.kind(ty) {
        TyKind::Function(..) | TyKind::Query(_) | TyKind::Stream(_) => true,
        TyKind::Declared(def, _) => match types.contents(def) {
            Some(Contents::Opaque(opaque)) => opaque.kind != Kind::Data,
            _ => false,
        },
        _ => false,
    }
}

/// Whether the values of a type are data that is never encoded.
fn is_never_sent(types: &Types, ty: Ty) -> bool {
    match types.kind(ty) {
        TyKind::Scalar(Scalar::Secret) => true,
        TyKind::Declared(def, _) => match types.contents(def) {
            Some(Contents::Table(_)) => true,
            Some(Contents::Opaque(opaque)) => opaque.kind == Kind::Data && !opaque.encodable,
            _ => false,
        },
        _ => false,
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
        TyKind::Scalar(Scalar::Secret) => "a `secret`".to_owned(),
        TyKind::Stream(_) => "a stream".to_owned(),
        TyKind::Query(_) => "a query".to_owned(),
        _ => "a function".to_owned(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Held {
    Type(Ty),
    /// What a declaration is written with.
    Contents(DefId),
}

/// What holds what.
#[derive(Default)]
struct Graph {
    nodes: Vec<Held>,
    places: FxHashMap<Held, u32>,
    /// What a value of each may hold, in the order in which it is written.
    edges: Vec<Vec<u32>>,
}

/// Type arguments that count once the type parameter turns out to be held.
#[derive(Default)]
struct Waiting {
    held: FxHashSet<(DefId, u32)>,
    args: FxHashMap<(DefId, u32), Vec<(usize, Ty)>>,
}

impl Graph {
    fn from(types: &Types, starts: impl Iterator<Item = Ty>) -> Graph {
        let mut graph = Graph::default();
        for ty in starts {
            graph.place(Held::Type(ty));
        }
        let mut waiting = Waiting::default();
        while let Some(&node) = graph.nodes.get(graph.edges.len()) {
            let parts = match node {
                Held::Contents(def) => contents(types, def),
                Held::Type(ty) => graph.parts(types, ty, &mut waiting),
            };
            let parts = parts.into_iter().map(|part| graph.place(part));
            let parts = parts.collect();
            graph.edges.push(parts);
        }
        graph
    }

    fn place(&mut self, node: Held) -> u32 {
        *self.places.entry(node).or_insert_with(|| {
            self.nodes.push(node);
            self.nodes.len() as u32 - 1
        })
    }

    /// What a value of a type may hold. The type is the next one without
    /// edges.
    fn parts(&mut self, types: &Types, ty: Ty, waiting: &mut Waiting) -> Vec<Held> {
        match types.kind(ty) {
            TyKind::List(part) | TyKind::Nullable(part) | TyKind::Refined(part, _) => {
                vec![Held::Type(part)]
            }
            TyKind::Map(_, value) => vec![Held::Type(value)],
            TyKind::Record(fields) => fields.iter().map(|field| Held::Type(field.ty)).collect(),
            TyKind::Declared(def, args) => {
                let mut parts = vec![Held::Contents(def)];
                for (n, &arg) in (0..).zip(args) {
                    if waiting.held.contains(&(def, n)) {
                        parts.push(Held::Type(arg));
                    } else {
                        let args = waiting.args.entry((def, n)).or_default();
                        args.push((self.edges.len(), arg));
                    }
                }
                parts
            }
            TyKind::Param(param) => {
                if let ParamOwner::Def(def) = param.owner
                    && waiting.held.insert((def, param.index))
                {
                    let args = waiting.args.remove(&(def, param.index));
                    for (holder, arg) in args.unwrap_or_default() {
                        let arg = self.place(Held::Type(arg));
                        self.edges[holder].push(arg);
                    }
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// For each node, the type among those asked for that is the fewest steps
    /// away, and the first of several.
    fn nearest(&self, is_wanted: impl Fn(Ty) -> bool) -> Vec<Option<Ty>> {
        let mut found: Vec<Option<Ty>> = self
            .nodes
            .iter()
            .map(|&node| match node {
                Held::Type(ty) if is_wanted(ty) => Some(ty),
                _ => None,
            })
            .collect();
        let mut holders: Vec<Vec<u32>> = vec![Vec::new(); self.nodes.len()];
        for (holder, parts) in (0..).zip(&self.edges) {
            for &part in parts {
                holders[part as usize].push(holder);
            }
        }
        // One step farther away each time.
        let all = 0..self.nodes.len() as u32;
        let mut last: Vec<u32> = all.filter(|&n| found[n as usize].is_some()).collect();
        while !last.is_empty() {
            let mut next: Vec<u32> = last
                .iter()
                .flat_map(|&n| &holders[n as usize])
                .copied()
                .filter(|&n| found[n as usize].is_none())
                .collect();
            next.sort_unstable();
            next.dedup();
            let of = |&n: &u32| {
                let mut parts = self.edges[n as usize].iter();
                parts.find_map(|&part| found[part as usize])
            };
            let types: Vec<Option<Ty>> = next.iter().map(of).collect();
            for (&n, ty) in next.iter().zip(types) {
                found[n as usize] = ty;
            }
            last = next;
        }
        found
    }
}

/// The types that the values of a declared type are written with.
fn contents(types: &Types, def: DefId) -> Vec<Held> {
    match types.contents(def) {
        Some(Contents::Record(record)) => vec![Held::Type(record.fields)],
        Some(&Contents::Alias(target)) => vec![Held::Type(target)],
        Some(Contents::Enum(cases)) => {
            let cases = cases.iter();
            cases.map(|case| Held::Type(case.payload)).collect()
        }
        Some(Contents::Error(_) | Contents::Table(_) | Contents::Opaque(_)) | None => Vec::new(),
    }
}
