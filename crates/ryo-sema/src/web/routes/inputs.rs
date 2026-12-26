//! Which types a request can give a value of (§12.4(10)).
//!
//! The types behind a parameter make a graph, in which record types can lead
//! back to themselves. Each type is a node of it once for all routes, and its
//! answer is final when the walk that met it first is over: such a walk goes to
//! the end of everything that it reaches, and then hands each refusal back
//! along the ways that lead to it. So the work grows with the types of the
//! program and not with the routes that name them.
//!
//! Not chosen: to stop at the first refusal. The types met until then would
//! have no answer, and the next route would walk through them again.

use crate::ty::{DeclKind, DefId, Field, Scalar, Ty, TyKind, Types};
use rustc_hash::FxHashMap;

/// The answers so far, for values in one place.
#[derive(Debug)]
pub(super) struct Inputs<'p> {
    types: &'p Types,
    /// Whether the values are in a body, where a record may have an `Upload`.
    in_body: bool,
    places: FxHashMap<Ty, usize>,
    /// For each type the one in it that no request can give.
    refused: Vec<Option<Ty>>,
}

/// What the type itself says.
enum Look {
    Fine,
    Refused,
    /// It is what these are.
    Parts(Vec<Ty>),
}

impl<'p> Inputs<'p> {
    pub(super) fn new(types: &'p Types, in_body: bool) -> Inputs<'p> {
        Inputs {
            types,
            in_body,
            places: FxHashMap::default(),
            refused: Vec::new(),
        }
    }

    /// The type in this one, or this one itself, that no request can give.
    pub(super) fn refused(&mut self, root: Ty) -> Option<Ty> {
        if let Some(&known) = self.places.get(&root) {
            return self.refused[known];
        }
        let first = self.refused.len();
        let mut met = vec![root];
        self.places.insert(root, first);
        self.refused.push(None);
        // From each type that this walk meets: the ones that have it.
        let mut above: Vec<Vec<usize>> = vec![Vec::new()];
        let mut found = Vec::new();
        let mut next = 0;
        while let Some(&ty) = met.get(next) {
            let own = first + next;
            next += 1;
            let parts = match self.look(ty) {
                Look::Fine => continue,
                Look::Refused => {
                    self.refused[own] = Some(ty);
                    found.push(own);
                    continue;
                }
                Look::Parts(parts) => parts,
            };
            for part in parts {
                let place = *self.places.entry(part).or_insert_with(|| {
                    met.push(part);
                    above.push(Vec::new());
                    self.refused.push(None);
                    self.refused.len() - 1
                });
                if place >= first {
                    above[place - first].push(own);
                } else if self.refused[own].is_none() && self.refused[place].is_some() {
                    self.refused[own] = self.refused[place];
                    found.push(own);
                }
            }
        }
        let mut next = 0;
        while let Some(&place) = found.get(next) {
            next += 1;
            for &own in &above[place - first] {
                if self.refused[own].is_none() {
                    self.refused[own] = self.refused[place];
                    found.push(own);
                }
            }
        }
        self.refused[first]
    }

    fn look(&self, ty: Ty) -> Look {
        let types = self.types;
        // Nothing is read out of a declaration that grows: there is no end to
        // it, and it has its report.
        let grows = |ty| match types.kind(ty) {
            TyKind::Declared(def, _) | TyKind::Recursive(def, _) => types.grows(def),
            _ => false,
        };
        if grows(ty) {
            return Look::Fine;
        }
        let ty = types.resolve(ty);
        if grows(ty) {
            return Look::Fine;
        }
        let of = |fields: &[Field]| fields.iter().map(|field| field.ty).collect();
        match types.kind(ty) {
            TyKind::Scalar(Scalar::Html)
            | TyKind::Void
            | TyKind::Never
            | TyKind::Null
            | TyKind::Function(..)
            | TyKind::Query(_)
            | TyKind::Stream(_) => Look::Refused,
            TyKind::Scalar(_)
            | TyKind::Id(_)
            | TyKind::Param(_)
            | TyKind::Placeholder
            | TyKind::Error => Look::Fine,
            TyKind::List(part) | TyKind::Nullable(part) | TyKind::Refined(part, _) => {
                Look::Parts(vec![part])
            }
            TyKind::Map(key, value) => Look::Parts(vec![key, value]),
            TyKind::Record(fields) => Look::Parts(of(fields)),
            TyKind::Declared(def, _) | TyKind::Recursive(def, _) => match types.decl_kind(def) {
                Some(DeclKind::Record | DeclKind::Alias) => {
                    Look::Parts(types.fields(ty).map(of).unwrap_or_default())
                }
                Some(DeclKind::Enum) => {
                    let count = types.cases(ty).map_or(0, <[_]>::len);
                    let payloads = (0..count as u32).filter_map(|n| types.payload(ty, n));
                    Look::Parts(payloads.flatten().map(|field| field.ty).collect())
                }
                Some(DeclKind::Opaque) if self.is_given(def) => Look::Fine,
                Some(DeclKind::Opaque | DeclKind::Error | DeclKind::Table) | None => Look::Refused,
            },
        }
    }

    /// Whether a value of this type of the library can stand within others.
    fn is_given(&self, def: DefId) -> bool {
        match self.types.text(self.types.decl_name(def)) {
            "Path" | "Url" => true,
            "Upload" => self.in_body,
            _ => false,
        }
    }
}
