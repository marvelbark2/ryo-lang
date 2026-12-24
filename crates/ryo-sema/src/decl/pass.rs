//! Reading all declarations, each after those that it looks into.
//!
//! What a declaration looks into shows only while it is read: which fields a
//! projection goes through depends on the types of the ones before. So a
//! declaration that needs another one waits, wherever it is, until that one
//! is done. If the two need each other, neither can look at the other
//! ([`path`](super::path)).
//!
//! The members that are left out are known only then, and with them the places
//! where bodies will be. So passes on a copy of the type table come first, two
//! at most, and only then one on the table itself. It begins with what the
//! last one on a copy began with, and so does the same.

use super::columns::{self, Tables};
use super::contents::{Reading, WrittenAt};
use super::graph::def_groups;
use super::heads::Heads;
use super::look::{DefSet, From, Looks, Need};
use super::read::{Check, Room, Sites};
use super::source::{Place, Sources};
use super::tree::At;
use crate::hir::HeaderPart;
use crate::ty::{Contents, DefId, IdMap, SiteId, Ty, Types};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::Diagnostic;

/// What a pass leaves.
#[derive(Debug, Default)]
pub(super) struct Found {
    pub(super) reports: Vec<Diagnostic>,
    pub(super) checks: Vec<Check>,
    /// The types that the defaults of fields must have.
    pub(super) defaults: Vec<(SiteId, Ty)>,
    /// The types of each declaration, with their places in its tree.
    pub(super) written: Vec<(DefId, Vec<WrittenAt>)>,
    /// The headers, in the order in which they were read.
    pub(super) parts: Vec<(DefId, Vec<HeaderPart>)>,
    /// How many fields each spread has brought, for the declarations with any.
    pub(super) brought: Vec<(DefId, Vec<usize>)>,
    /// The members of declarations that are left out.
    pub(super) left: FxHashSet<Place>,
}

pub(super) struct Pass<'p> {
    pub(super) sources: &'p Sources<'p>,
    pub(super) tables: &'p Tables,
    pub(super) sites: Option<&'p FxHashMap<(DefId, u32), SiteId>>,
    /// The aliases that reach themselves, and stand for the error type.
    pub(super) broken: &'p DefSet,
    pub(super) looks: Looks,
    pub(super) found: Found,
}

/// The declarations that were begun, and wait for others.
type Open = IdMap<DefId, Box<Reading>>;

impl Pass<'_> {
    /// Reads every declaration with syntax.
    pub(super) fn run(&mut self, types: &mut Types) {
        let mut open = Open::default();
        for &(def, _) in &self.sources.declarations {
            if self.sources.kind_of(def).is_some() && types.contents(def).is_none() {
                self.looks.begin(Need::Contents(def));
                while let Some(next) = self.looks.next() {
                    let need = self.go_on(types, &mut open, next);
                    self.looks.went_on(need);
                }
            }
        }
    }

    /// Goes on with something, and says what it needs, if it is not done.
    fn go_on(&mut self, types: &mut Types, open: &mut Open, next: Need) -> Option<Need> {
        let def = match next {
            Need::Lead(alias, way) => return self.looks.find_lead(types, alias, way).err(),
            Need::Contents(def) => def,
        };
        let mut reading = open.remove(def).unwrap_or_else(|| {
            // Whatever has no syntax had its contents from the start.
            let place = self.sources.place(def).expect("it has syntax");
            let kind = self.sources.kind_of(def).expect("it declares a type");
            let tree = &self.sources.source(place).tree;
            Box::new(Reading::new(def, place, kind, tree))
        });
        let need = self.read(types, &mut reading).err()?;
        open.insert(def, reading);
        Some(need)
    }

    fn read(&mut self, types: &mut Types, reading: &mut Reading) -> Result<(), Need> {
        let (def, place) = (reading.def, reading.place);
        let source = self.sources.source(place);
        let params: Vec<Ty> = (0..types.decl_params(def).len() as u32)
            .map(|n| types.decl_param(def, n))
            .collect();
        let mut room = Room {
            tree: &source.tree,
            names: &source.names,
            types,
            looks: &mut self.looks,
            from: From::Declaration(def),
            sites: self.sites.map_or(Sites::Any, |sites| Sites::Of(def, sites)),
            params: &params,
            reports: &mut self.found.reports,
            checks: &mut self.found.checks,
            defaults: &mut self.found.defaults,
        };
        reading.run(&mut room)?;
        let header = reading.finish(&mut room, self.tables.get(def));
        let left = header.left.into_iter().map(|at| Place { at, ..place });
        self.found.left.extend(left);
        if header.is_incomplete {
            self.looks.incomplete.insert(def);
        }
        let contents = if self.broken.contains(def) {
            Contents::Alias(Ty::ERROR)
        } else {
            header.contents
        };
        types.set_contents(def, contents);
        self.found.parts.push((def, header.parts));
        if !header.brought.is_empty() {
            self.found.brought.push((def, header.brought));
        }
        let written = std::mem::take(&mut reading.written);
        self.found.written.push((def, written));
        Ok(())
    }

    /// Reads a type that stands in no declared one. Every declaration is read
    /// by now, so that nothing has to wait.
    pub(super) fn written(
        &mut self,
        types: &mut Types,
        owner: DefId,
        place: Place,
        params: &[Ty],
        void: bool,
    ) -> WrittenAt {
        let source = self.sources.source(place);
        let mut room = Room {
            tree: &source.tree,
            names: &source.names,
            types,
            looks: &mut self.looks,
            from: From::Elsewhere,
            sites: self
                .sites
                .map_or(Sites::None, |sites| Sites::Of(owner, sites)),
            params,
            reports: &mut self.found.reports,
            checks: &mut self.found.checks,
            defaults: &mut self.found.defaults,
        };
        read_now(&mut room, place.at, void)
    }
}

/// Reads a type when all declarations have contents.
pub(super) fn read_now(room: &mut Room<'_>, at: At, void: bool) -> WrittenAt {
    let mut reader = super::read::Reader::default();
    reader.begin(at, void);
    let read = reader.run(room);
    let ty = read.expect("nothing has to wait when all declarations have contents");
    let mentions = reader.mentions;
    WrittenAt { at, ty, mentions }
}

/// Finds the declarations that need each other in what a pass has looked at,
/// each group in the order of the definitions, and the first one first. An
/// alias that only names what leads back to it is a part of the group too.
/// Without a look that was denied there is no group: a declaration that asks
/// of another one only what kind of type it is, say, does not need it.
fn grouped(count: usize, looks: &Looks) -> Vec<Vec<DefId>> {
    let in_ring = |def| looks.in_ring.contains(def);
    let needs = looks.needs.iter().filter(|one| in_ring(one.0));
    let mut all = def_groups(count, needs.chain(&looks.names).copied());
    all.retain(|group| group.iter().any(|&def| in_ring(def)));
    all
}

/// What the passes on copies find.
pub(super) struct Foreseen {
    /// The groups of declarations that need each other.
    pub(super) groups: Vec<Vec<DefId>>,
    /// The group of each of them, as the last pass on a copy knew it.
    pub(super) apart: IdMap<DefId, u32>,
    /// The groups of aliases that reach themselves in another way.
    pub(super) cycles: Vec<Vec<DefId>>,
    /// The aliases in them, which stand for the error type.
    pub(super) broken: DefSet,
    pub(super) heads: Heads,
    pub(super) tables: Tables,
    /// The members of declarations that are left out.
    pub(super) left: FxHashSet<Place>,
}

/// Reads the declarations to find out which need each other, and what is left
/// of them then.
///
/// One pass finds the groups of those that need each other, and the aliases
/// that reach themselves in another way. If there are any, another pass finds
/// what is left when no member of a group can look at another one and such
/// aliases stand for the error type. All members count from the start then,
/// also those that a denied look did not touch: what is wrong with them may
/// be gone with the mistake that is reported.
///
/// For the same reason nothing is said of a group or a cycle that shows only
/// in the second pass, because an alias stands for the error type there. The
/// type table takes the aliases of such a cycle for the error type by itself.
pub(super) fn foresee(types: &mut Types, sources: &Sources<'_>, incomplete: &DefSet) -> Foreseen {
    let mut apart = IdMap::new();
    let mut broken = DefSet::default();
    let mut heads = Heads::read(types, sources, &broken);
    let mut tables = columns::read(types, sources, &mut heads, &broken);
    let first = try_out(
        types,
        sources,
        &tables,
        &broken,
        looks(&heads, &apart, incomplete),
    );
    let groups = grouped(types.def_count(), &first.looks);
    let mut left = first.left;
    let cycles = first.types.alias_cycles().into_iter();
    let cycles: Vec<Vec<DefId>> = cycles.map(|cycle| cycle.aliases).collect();
    drop((first.types, first.looks));
    if !groups.is_empty() || !cycles.is_empty() {
        for (n, group) in (0..).zip(&groups) {
            for &def in group {
                apart.insert(def, n);
            }
        }
        for &alias in cycles.iter().flatten() {
            broken.insert(alias);
        }
        heads = Heads::read(types, sources, &broken);
        tables = columns::read(types, sources, &mut heads, &broken);
        let looks = looks(&heads, &apart, incomplete);
        left = try_out(types, sources, &tables, &broken, looks).left;
    }
    Foreseen {
        groups,
        apart,
        cycles,
        broken,
        heads,
        tables,
        left,
    }
}

fn looks(heads: &Heads, apart: &IdMap<DefId, u32>, incomplete: &DefSet) -> Looks {
    Looks::new(heads.clone(), apart.clone(), incomplete.clone())
}

/// What a pass on a copy leaves.
struct Tried {
    types: Types,
    looks: Looks,
    left: FxHashSet<Place>,
}

fn try_out(
    types: &Types,
    sources: &Sources<'_>,
    tables: &Tables,
    broken: &DefSet,
    looks: Looks,
) -> Tried {
    let mut types = types.clone();
    types.add_site("");
    let mut pass = Pass {
        sources,
        tables,
        sites: None,
        broken,
        looks,
        found: Found::default(),
    };
    pass.run(&mut types);
    let Pass { looks, found, .. } = pass;
    let left = found.left;
    Tried { types, looks, left }
}
