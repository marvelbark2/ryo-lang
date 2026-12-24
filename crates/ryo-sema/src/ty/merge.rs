//! Moving types from one table to another.

use super::id::{DefId, Id, IdMap, SiteId};
use super::kind::{MapIds, Ty};
use super::table::Types;
use rustc_hash::FxHashMap;
use ryo_base::Symbol;

/// Moves types, and with them bodies, from one table to another: the ids of
/// `from` are mapped to ids of `into`, which gains what it lacks.
///
/// - [`Merge::fork`] takes in what a copy made by [`Types::fork`] has
///   gained. Definitions and sites are the same on both sides.
/// - [`Merge::across`] takes types from the table of another program, such as
///   the one a cached body was checked in, with maps for definitions and
///   sites.
///
/// Types are added in the order they are asked for. So the table that results
/// depends on the order of the bodies merged, and not on which thread checked
/// which body.
#[derive(Debug)]
pub struct Merge<'a> {
    from: &'a Types,
    into: &'a mut Types,
    /// Types and names below these numbers are the same on both sides.
    shared_types: usize,
    shared_names: usize,
    defs: Option<IdMap<DefId, DefId>>,
    sites: Option<IdMap<SiteId, SiteId>>,
    types: IdMap<Ty, Ty>,
    names: FxHashMap<Symbol, Symbol>,
}

/// A copy of a table for one thread, with the point at which it was made.
#[derive(Debug, Clone)]
pub struct Fork {
    /// The copy: the thread interns into it.
    pub types: Types,
    shared_types: usize,
    shared_names: usize,
}

impl Types {
    /// A copy for one thread to intern into. What it gains is taken back with
    /// [`Merge::fork`]. Until every fork is merged, the table itself may
    /// gain types, but no definitions and no sites.
    ///
    /// It copies the whole table, so it is made once for each thread, not for
    /// each body.
    #[must_use]
    pub fn fork(&self) -> Fork {
        Fork {
            types: self.clone(),
            shared_types: self.len(),
            shared_names: self.names().len(),
        }
    }
}

impl<'a> Merge<'a> {
    /// Takes types of `fork` back into the table it was made from. If the
    /// fork went beyond [`INSTANCE_LIMIT`](super::INSTANCE_LIMIT), so has the
    /// table from now on.
    pub fn fork(fork: &'a Fork, into: &'a mut Types) -> Merge<'a> {
        into.share_limit(&fork.types);
        Merge {
            from: &fork.types,
            into,
            shared_types: fork.shared_types,
            shared_names: fork.shared_names,
            defs: None,
            sites: None,
            types: IdMap::new(),
            names: FxHashMap::default(),
        }
    }

    /// Takes types of another program's table, whose definitions and sites
    /// are those that the maps say.
    pub fn across(
        from: &'a Types,
        into: &'a mut Types,
        defs: IdMap<DefId, DefId>,
        sites: IdMap<SiteId, SiteId>,
    ) -> Merge<'a> {
        Merge {
            from,
            into,
            shared_types: Ty::PLACEHOLDER.index() + 1,
            shared_names: 0,
            defs: Some(defs),
            sites: Some(sites),
            types: IdMap::new(),
            names: FxHashMap::default(),
        }
    }
}

impl MapIds for Merge<'_> {
    /// The type of `into` for `ty`.
    ///
    /// # Panics
    ///
    /// If it holds a definition or a site that the maps lack.
    fn ty(&mut self, root: Ty) -> Ty {
        if root.index() < self.shared_types {
            return root;
        }
        if let Some(&done) = self.types.get(root) {
            self.into.expand(done);
            return done;
        }
        let mut stack = vec![(root, false)];
        while let Some((ty, parts_done)) = stack.pop() {
            if ty.index() < self.shared_types || self.types.contains(ty) {
                continue;
            }
            if parts_done {
                let owned = self.from.owned(ty);
                owned.each_name(&mut |name| {
                    self.name(name);
                });
                let mut parts = Parts {
                    types: &self.types,
                    names: &self.names,
                    defs: self.defs.as_ref(),
                    sites: self.sites.as_ref(),
                };
                let new = self.into.rebuild(owned, &mut parts);
                self.into.identify(new);
                self.types.insert(ty, new);
            } else {
                stack.push((ty, true));
                self.from
                    .each_part(ty, &mut |part| stack.push((part, false)));
            }
        }
        let new = self.types.get(root).copied().unwrap_or(root);
        self.into.expand(new);
        new
    }

    fn def(&mut self, def: DefId) -> DefId {
        counterpart(self.defs.as_ref(), def)
    }

    fn site(&mut self, site: SiteId) -> SiteId {
        counterpart(self.sites.as_ref(), site)
    }

    fn name(&mut self, name: Symbol) -> Symbol {
        if name.index() < self.shared_names {
            return name;
        }
        let Merge {
            from, into, names, ..
        } = self;
        *names
            .entry(name)
            .or_insert_with(|| into.name(from.text(name)))
    }
}

fn counterpart<I: Id>(map: Option<&IdMap<I, I>>, id: I) -> I {
    match map {
        None => id,
        Some(map) => *map
            .get(id)
            .unwrap_or_else(|| panic!("{id:?} has no counterpart")),
    }
}

/// The maps of the parts of one type, all of which are done.
struct Parts<'a> {
    types: &'a IdMap<Ty, Ty>,
    names: &'a FxHashMap<Symbol, Symbol>,
    defs: Option<&'a IdMap<DefId, DefId>>,
    sites: Option<&'a IdMap<SiteId, SiteId>>,
}

impl MapIds for Parts<'_> {
    fn ty(&mut self, ty: Ty) -> Ty {
        self.types.get(ty).copied().unwrap_or(ty)
    }

    fn def(&mut self, def: DefId) -> DefId {
        counterpart(self.defs, def)
    }

    fn site(&mut self, site: SiteId) -> SiteId {
        counterpart(self.sites, site)
    }

    fn name(&mut self, name: Symbol) -> Symbol {
        self.names.get(&name).copied().unwrap_or(name)
    }
}
