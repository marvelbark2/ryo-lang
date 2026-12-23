//! Reading all declarations, each after those that it looks into.
//!
//! What a declaration looks into shows only while it is read: which fields a
//! projection goes through depends on the types of the ones before. So a
//! declaration that needs another one waits, wherever it is, until that one
//! is done. If it is waited for itself, the two need each other, and the look
//! is denied.
//!
//! A pass on a copy of the type table finds these groups, and another one
//! what is left without the looks inside them. The members that are left out
//! are known then, and with them the places where bodies will be: only now
//! can a pass on the table itself put the contents in.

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
    /// The members of declarations that are left out.
    pub(super) left: FxHashSet<Place>,
    /// Whether a look was denied that no group foresaw.
    pub(super) had_conflict: bool,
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

/// What is being done, the innermost last.
#[derive(Default)]
struct Stack {
    frames: Vec<Frame>,
    /// The declarations that were begun.
    begun: DefSet,
    /// How many of the frames read a declaration.
    readings: usize,
    /// For each alias that is looked through, how many there were then.
    roots: IdMap<DefId, usize>,
}

/// What is being done.
enum Frame {
    /// The contents of a declaration are read.
    Contents(Box<Reading>),
    /// What an alias stands for is looked for.
    Root(DefId),
}

impl Pass<'_> {
    /// Reads every declaration with syntax.
    pub(super) fn run(&mut self, types: &mut Types) {
        for &(def, _) in &self.sources.declarations {
            if self.broken.contains(def) {
                self.looks.has_no_root(def);
            }
        }
        let mut stack = Stack::default();
        for &(def, place) in &self.sources.declarations {
            if self.sources.kind_of(def).is_some() && types.contents(def).is_none() {
                self.push(&mut stack, def, place);
                self.finish(types, &mut stack);
            }
        }
    }

    fn push(&self, stack: &mut Stack, def: DefId, place: Place) {
        if let Some(kind) = self.sources.kind_of(def) {
            let tree = &self.sources.source(place).tree;
            let reading = Reading::new(def, place, kind, tree);
            stack.begun.insert(def);
            stack.readings += 1;
            stack.frames.push(Frame::Contents(Box::new(reading)));
        }
    }

    fn finish(&mut self, types: &mut Types, stack: &mut Stack) {
        while let Some(frame) = stack.frames.last_mut() {
            let need = match frame {
                Frame::Contents(reading) => self.read(types, reading).err(),
                Frame::Root(alias) => self.looks.find_root(types, *alias).err(),
            };
            match need {
                None => {
                    let frame = stack.frames.pop();
                    let is_reading = matches!(frame, Some(Frame::Contents(_)));
                    stack.readings -= usize::from(is_reading);
                }
                Some(Need::Contents(def)) if stack.begun.contains(def) => self.deny(stack, def),
                Some(Need::Contents(def)) => match self.sources.place(def) {
                    Some(place) => self.push(stack, def, place),
                    // What has no syntax had its contents from the start.
                    None => self.looks.has_no_root(def),
                },
                // Aliases that name each other and nothing else.
                Some(Need::Root(alias)) if stack.roots.get(alias) == Some(&stack.readings) => {
                    self.looks.has_no_root(alias);
                }
                Some(Need::Root(alias)) => {
                    stack.roots.insert(alias, stack.readings);
                    stack.frames.push(Frame::Root(alias));
                }
            }
        }
    }

    /// Refuses the look of the declaration that is read now: what it needs
    /// waits for it. `to` is what could not be read.
    fn deny(&mut self, stack: &mut Stack, mut to: DefId) {
        self.found.had_conflict = true;
        while let Some(frame) = stack.frames.last() {
            match frame {
                Frame::Root(alias) => {
                    to = *alias;
                    stack.roots.remove(to);
                }
                Frame::Contents(reading) => {
                    self.looks.deny(reading.def, to);
                    return;
                }
            }
            stack.frames.pop();
        }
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
        let (mut contents, mut parts) = (header.contents, header.parts);
        let mut written = std::mem::take(&mut reading.written);
        if self.broken.contains(def) {
            contents = Contents::Alias(Ty::ERROR);
            let types = parts.iter_mut().filter_map(|part| part.ty.as_mut());
            types.for_each(|ty| ty.ty = Ty::ERROR);
            written.iter_mut().for_each(|one| one.ty = Ty::ERROR);
        }
        types.set_contents(def, contents);
        self.found.parts.push((def, parts));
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
    let ty = loop {
        match reader.run(room) {
            Ok(ty) => break ty,
            Err(need) => find(room, need),
        }
    };
    let mentions = reader.mentions;
    WrittenAt { at, ty, mentions }
}

/// Finds what aliases stand for, those first that are behind others.
fn find(room: &mut Room<'_>, need: Need) {
    let (Need::Root(first) | Need::Contents(first)) = need;
    let mut stack = vec![first];
    let mut open = DefSet::default();
    while let Some(&alias) = stack.last() {
        open.insert(alias);
        match room.looks.find_root(room.types, alias) {
            Ok(()) => {
                stack.pop();
            }
            Err(Need::Root(next)) if !open.contains(next) => stack.push(next),
            // It has no contents, or leads back to itself.
            Err(_) => room.looks.has_no_root(alias),
        }
    }
}

/// The declarations that need each other.
pub(super) struct Groups {
    /// Each in the order of the definitions, and the first one first.
    pub(super) all: Vec<Vec<DefId>>,
    pub(super) of: IdMap<DefId, u32>,
}

/// Finds the groups in what the passes so far have looked at. An alias that
/// only names what leads back to it is a part of the group; without a look
/// there is none.
fn grouped(
    count: usize,
    needs: &FxHashSet<(DefId, DefId)>,
    names: &FxHashSet<(DefId, DefId)>,
) -> Groups {
    let all = def_groups(count, needs.iter().chain(names).copied());
    let mut of = IdMap::new();
    for (n, group) in (0..).zip(&all) {
        for &def in group {
            of.insert(def, n);
        }
    }
    let group = |def| of.get(def).copied();
    let looks = needs.iter().filter(|&&(from, to)| group(from) == group(to));
    let real: FxHashSet<u32> = looks.filter_map(|&(from, _)| group(from)).collect();
    let mut kept = Vec::new();
    let mut of = IdMap::new();
    for (n, group) in (0..).zip(all) {
        if real.contains(&n) {
            let n = kept.len() as u32;
            group.iter().for_each(|&def| {
                of.insert(def, n);
            });
            kept.push(group);
        }
    }
    Groups { all: kept, of }
}

/// What the passes on copies find.
pub(super) struct Foreseen {
    pub(super) groups: Groups,
    /// The groups of aliases that reach themselves in another way.
    pub(super) cycles: Vec<Vec<DefId>>,
    /// The aliases in them, which stand for the error type.
    pub(super) broken: DefSet,
    pub(super) heads: Heads,
    pub(super) tables: Tables,
    /// The members of declarations that are left out.
    pub(super) left: FxHashSet<Place>,
}

/// Reads the declarations until it is known which need each other, and what
/// is left of them. A program without a mistake takes one pass.
pub(super) fn foresee(types: &mut Types, sources: &Sources<'_>, incomplete: &DefSet) -> Foreseen {
    let (mut needs, mut names) = (FxHashSet::default(), FxHashSet::default());
    let mut groups = Groups {
        all: Vec::new(),
        of: IdMap::new(),
    };
    let mut cycles: Vec<Vec<DefId>> = Vec::new();
    let mut broken = DefSet::default();
    let mut heads = Heads::read(types, sources, &broken);
    let mut tables = columns::read(types, sources, &mut heads, &broken);
    loop {
        let mut copy = types.clone();
        copy.add_site("");
        let mut pass = Pass {
            sources,
            tables: &tables,
            sites: None,
            broken: &broken,
            looks: Looks::new(heads.clone(), groups.of.clone(), incomplete.clone()),
            found: Found::default(),
        };
        pass.run(&mut copy);
        needs.extend(pass.looks.needs);
        names.extend(pass.looks.names);
        let Found {
            had_conflict, left, ..
        } = pass.found;
        if had_conflict {
            groups = grouped(types.def_count(), &needs, &names);
            continue;
        }
        let found = copy.settle();
        if found.is_empty() {
            return Foreseen {
                groups,
                cycles,
                broken,
                heads,
                tables,
                left,
            };
        }
        // What is behind these aliases is gone, and with it what tables and
        // others found there.
        for alias in found.iter().flat_map(|cycle| &cycle.aliases) {
            broken.insert(*alias);
        }
        cycles.extend(found.into_iter().map(|cycle| cycle.aliases));
        heads = Heads::read(types, sources, &broken);
        tables = columns::read(types, sources, &mut heads, &broken);
    }
}
