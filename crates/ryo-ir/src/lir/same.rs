//! What follows from the entries of a type table together: which of them are
//! one type, and which types are data or have an order.
//!
//! Lowering adds types while it goes and asks between two of them, and an
//! image is read from a file that nobody has checked, so both must be cheap:
//! adding an entry costs what the entry names, and a whole table of n names
//! costs n log n, however deep its types are nested and however long their
//! cycles are. Nothing here calls itself.
//!
//! Types that wait for others can cost more than that. Where hundreds of them
//! each name hundreds of long chains whose ends are missing, and the ends are
//! defined one by one, what they wait for moves from chain to chain, and each
//! time the chains are followed again ([`super::open`]). Lowering has no such
//! shape, and the types of a file are all there before anything is asked.
//!
//! # When
//!
//! An entry is *open* as long as one that it names, itself or through others,
//! is not there yet. Of an open entry nothing is said. What follows from any
//! other one is worked out as soon as it is complete ([`super::open`]),
//! whatever else is still missing in the table.
//!
//! # How
//!
//! Two entries are one type if they have one shape ([`Shape`]) and what they
//! name are the same types, place for place. So the entries get numbers,
//! their *classes*, from the parts up: a hash table finds the class that has
//! this shape and these classes of parts, or there is a new one.
//!
//! What is on a cycle, or leads to one (a tree whose nodes have lists of
//! nodes), has no parts to begin with, and there the question is the other
//! way round: the entries are taken to be one type unless something tells
//! them apart. That is the coarsest partition of an automaton, by Hopcroft's
//! algorithm: begin with the blocks of equal shape, and as long as the
//! entries of a block have their parts in different blocks, split it.
//! Whatever is split off goes on as the smaller half, which is why the whole
//! costs n log n. All entries of a table that is read are told apart at once.
//!
//! A cycle that is added later can be an earlier one, written anew or
//! unrolled. Either all of its types are earlier ones or none is, since each
//! leads to all others. So one of them is compared: the one that the fewest
//! earlier types look like. Both are followed side by side, part by part,
//! until they differ or the whole cycle was seen. That costs the cycle, and
//! for each earlier type that looks like it the way to the first difference.
//!
//! Being data and having an order are greatest sets too: a type has the
//! property unless itself or a part has not. What is known of the parts
//! answers at once, and on a cycle the loss is passed on from each type to
//! those that name it.
//!
//! ## Alternatives rejected
//!
//! - **Everything anew when it is asked for**: a thousand functions that
//!   each add a type then cost a thousand passes over the table.
//! - **Splitting in rounds over all entries** until nothing changes: a chain
//!   of n types needs n rounds.
//! - **Splitting each new cycle together with the earlier ones**: all lists
//!   have one shape, so every recursive type with a list would cost all
//!   earlier ones.
//! - **Comparing two types when it is asked**, by walking both: it is asked
//!   for each operand, and the walk has to remember where it was, or it does
//!   not end on a cycle.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, Hasher, RandomState};

use super::id::TypeId;
use super::open::Open;
use super::ty::{FieldDecl, IdKey, Kind, OpaqueClass, Ret, TypeEntry};

/// What two entries of one type have in common apart from the types they
/// name.
#[derive(PartialEq, Eq, Hash)]
enum Shape<'a> {
    /// Only itself.
    Nominal(usize),
    /// By its id.
    BuiltIn(Option<TypeId>),
    Id(&'a str, bool),
    List(bool),
    Map(bool, bool),
    /// The table of a row, and the fields by name.
    Record(Option<&'a str>, Vec<(&'a str, bool, bool)>),
    Function(Vec<bool>, u8, bool),
    Query(bool),
    Stream(bool),
}

/// An entry's shape, and the types it names in the order of the shape.
fn shape_of(i: usize, kind: &Kind) -> (Shape<'_>, Vec<TypeId>) {
    match kind {
        Kind::Id { table, key } => match key {
            IdKey::Generated => (Shape::Id(table, true), Vec::new()),
            IdKey::Declared(k) => (Shape::Id(table, false), vec![*k]),
        },
        Kind::List { elem } => (Shape::List(elem.nullable), vec![elem.ty]),
        Kind::Map { key, value } => (
            Shape::Map(key.nullable, value.nullable),
            vec![key.ty, value.ty],
        ),
        Kind::Record { fields, row_of } => {
            let mut by_name: Vec<&FieldDecl> = fields.iter().collect();
            by_name.sort_by(|a, b| a.name.cmp(&b.name));
            (
                Shape::Record(
                    row_of.as_deref(),
                    by_name
                        .iter()
                        .map(|f| (&*f.name, f.ty.nullable, f.optional))
                        .collect(),
                ),
                by_name.iter().map(|f| f.ty.ty).collect(),
            )
        }
        Kind::Function { params, result } => {
            let mut parts: Vec<TypeId> = params.iter().map(|p| p.ty).collect();
            let (case, nullable) = match result {
                Ret::Void => (0, false),
                Ret::Never => (1, false),
                Ret::Value(t) => {
                    parts.push(t.ty);
                    (2, t.nullable)
                }
            };
            let params = params.iter().map(|p| p.nullable).collect();
            (Shape::Function(params, case, nullable), parts)
        }
        Kind::Query { row } => (Shape::Query(row.nullable), vec![row.ty]),
        Kind::Stream { item } => (Shape::Stream(item.nullable), vec![item.ty]),
        Kind::Enum { .. }
        | Kind::Case { .. }
        | Kind::Error { .. }
        | Kind::PlainEnum { .. }
        | Kind::Opaque { .. }
        | Kind::Closure { .. } => (Shape::Nominal(i), Vec::new()),
        Kind::Bool
        | Kind::Int
        | Kind::Decimal
        | Kind::Float
        | Kind::Str
        | Kind::Bytes
        | Kind::Time
        | Kind::Date
        | Kind::Duration
        | Kind::Json
        | Kind::Html
        | Kind::Secret
        | Kind::AnyError => (Shape::BuiltIn(kind.builtin()), Vec::new()),
    }
}

/// What the values of a type can do. Each is a property that a type has if
/// its own kind has it and each of certain parts has it too.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Fact {
    /// They have equality (§6.1(1)).
    Data,
    /// The same, and no part has the type `Error`.
    Comparable,
    /// They have an order (§6.3(3)).
    Ordered,
}

impl Fact {
    const ALL: [Fact; 3] = [Fact::Data, Fact::Comparable, Fact::Ordered];

    fn bit(self) -> u8 {
        1 << self as u8
    }

    /// Whether the kind has the property, apart from its parts.
    fn is_of(self, k: &Kind) -> bool {
        match self {
            Fact::Data => match k {
                Kind::Function { .. }
                | Kind::Closure { .. }
                | Kind::Query { .. }
                | Kind::Stream { .. } => false,
                Kind::Opaque { class } => matches!(class, OpaqueClass::Data { .. }),
                _ => true,
            },
            Fact::Comparable => *k != Kind::AnyError && Fact::Data.is_of(k),
            Fact::Ordered => matches!(
                k,
                Kind::Bool
                    | Kind::Int
                    | Kind::Decimal
                    | Kind::Float
                    | Kind::Str
                    | Kind::Bytes
                    | Kind::Time
                    | Kind::Date
                    | Kind::Duration
                    | Kind::PlainEnum { .. }
                    | Kind::Id { .. }
                    | Kind::List { .. }
            ),
        }
    }

    /// Calls `f` with each part that has to have the property too.
    fn for_each_part(self, k: &Kind, f: &mut dyn FnMut(TypeId)) {
        match (self, k) {
            (_, Kind::List { elem }) => f(elem.ty),
            (Fact::Ordered, _) => {}
            (_, Kind::Case { fields, .. }) => fields.iter().for_each(|x| f(x.ty.ty)),
            (
                _,
                Kind::Map { .. } | Kind::Record { .. } | Kind::Error { .. } | Kind::Enum { .. },
            ) => {
                k.for_each_type(f);
            }
            _ => {}
        }
    }
}

/// Of an entry that is open, in place of its class.
const OPEN: u32 = u32::MAX;

/// What follows from the entries of a table (this module's notes).
#[derive(Clone, Debug, Default)]
pub(super) struct Same {
    /// The class of each entry, or [`OPEN`].
    class: Vec<u32>,
    /// The facts of each entry, a bit each; none of an open one.
    facts: Vec<u8>,
    classes: Vec<Class>,
    /// The classes by a hash of shape and parts.
    known: HashMap<u64, Vec<u32>>,
    /// The classes that were found on a cycle or lead to one, by how their
    /// first entries look ([`Same::look`]).
    on_cycles: HashMap<u64, Vec<u32>>,
    open: Open,
    /// Its keys differ from table to table, so that no file is made for it.
    hash: RandomState,
}

/// One type, however many entries it has.
#[derive(Clone, Copy, Debug)]
struct Class {
    /// Its first entry, which says what it is.
    first: u32,
    /// Whether it was found on a cycle or leads to one. What was not found so
    /// is on none.
    on_cycle: bool,
}

impl Same {
    /// What follows from all entries of a table.
    pub(super) fn of(entries: &[TypeEntry], is_defined: impl Fn(TypeId) -> bool) -> Same {
        let mut same = Same {
            class: vec![OPEN; entries.len()],
            facts: vec![0; entries.len()],
            ..Same::default()
        };
        // Who names a type that is not there, itself or through others.
        let mut named_by = vec![Vec::new(); entries.len()];
        let (mut open, mut lost) = (vec![false; entries.len()], Vec::new());
        for (i, e) in entries.iter().enumerate() {
            let mut is_open = !is_defined(TypeId(i as u32));
            for t in names_of(&e.kind) {
                match named_by.get_mut(t as usize) {
                    Some(by) => by.push(i),
                    None => is_open = true,
                }
            }
            if is_open {
                open[i] = true;
                lost.push(i);
            }
        }
        while let Some(i) = lost.pop() {
            for &by in &named_by[i] {
                if !std::mem::replace(&mut open[by], true) {
                    lost.push(by);
                }
            }
        }
        let all = 0..entries.len() as u32;
        let complete: Vec<u32> = all.clone().filter(|i| !open[*i as usize]).collect();
        complete.iter().for_each(|i| same.open.complete(*i));
        same.close(entries, &complete);
        for i in all.filter(|i| open[*i as usize] && is_defined(TypeId(*i))) {
            same.add(entries, i);
        }
        same
    }

    /// Adds entry `i`, which is defined now.
    pub(super) fn add(&mut self, entries: &[TypeEntry], i: u32) {
        if self.class.len() < entries.len() {
            self.class.resize(entries.len(), OPEN);
            self.facts.resize(entries.len(), 0);
        }
        let names = names_of(&entries[i as usize].kind);
        for mut group in self.open.define(i, names) {
            group.sort_unstable();
            self.close(entries, &group);
        }
    }

    /// Whether what follows for a type is known.
    fn is_closed(&self, t: TypeId) -> bool {
        self.class.get(t.index()).is_some_and(|c| *c != OPEN)
    }

    /// Whether two entries are of one type. An open one is only itself.
    pub(super) fn is_one(&self, a: TypeId, b: TypeId) -> bool {
        self.is_closed(a) && self.class.get(a.index()) == self.class.get(b.index())
    }

    /// Whether the fact holds of a type; not of an open one.
    pub(super) fn has(&self, t: TypeId, f: Fact) -> bool {
        self.facts.get(t.index()).is_some_and(|b| b & f.bit() != 0)
    }

    /// The class of the entry `i` whose parts all have theirs: that of an
    /// equal entry, or a new one.
    fn class_of(
        &mut self,
        entries: &[TypeEntry],
        i: u32,
        shape: &Shape<'_>,
        parts: &[TypeId],
    ) -> u32 {
        let hash = self.hash_of(shape, parts);
        let class = |t: &TypeId| self.class[t.index()];
        let known = self.known.get(&hash).into_iter().flatten().find(|k| {
            let first = self.classes[**k as usize].first as usize;
            let (s, p) = shape_of(first, &entries[first].kind);
            s == *shape && p.iter().map(class).eq(parts.iter().map(class))
        });
        if let Some(k) = known {
            return *k;
        }
        let new = self.new_class(i, false);
        self.known.entry(hash).or_default().push(new);
        new
    }

    fn new_class(&mut self, first: u32, on_cycle: bool) -> u32 {
        self.classes.push(Class { first, on_cycle });
        self.classes.len() as u32 - 1
    }

    fn hash_of(&self, shape: &Shape<'_>, parts: &[TypeId]) -> u64 {
        let mut h = self.hash.build_hasher();
        shape.hash(&mut h);
        parts
            .iter()
            .for_each(|t| self.class[t.index()].hash(&mut h));
        h.finish()
    }

    /// Closes entries, in order, that name none that is open but each other.
    fn close(&mut self, entries: &[TypeEntry], open: &[u32]) {
        for f in Fact::ALL {
            self.spread(entries, open, f);
        }
        // First those that only wait for others.
        let mut waiting = Waiting::new(open.len(), |n| {
            let i = open[n as usize] as usize;
            let (_, parts) = shape_of(i, &entries[i].kind);
            self.places(open, parts)
        });
        while let Some(n) = waiting.ready.pop() {
            let i = open[n as usize];
            let (shape, parts) = shape_of(i as usize, &entries[i as usize].kind);
            self.class[i as usize] = self.class_of(entries, i, &shape, &parts);
            waiting.done(n);
        }
        let open = open.iter().copied();
        let open: Vec<u32> = open.filter(|i| self.class[*i as usize] == OPEN).collect();
        if open.is_empty() {
            return;
        }
        // The others are on a cycle or lead to one.
        if self.on_cycles.is_empty() {
            self.tell_apart(entries, &open);
            return;
        }
        // Each of them by itself, since each can be an earlier one. They are
        // found by their places, so the length of the table costs nothing.
        let mut cycles = Open::default();
        for (n, &i) in open.iter().enumerate() {
            let (_, parts) = shape_of(i as usize, &entries[i as usize].kind);
            for places in cycles.define(n as u32, self.places(&open, parts)) {
                let mut cycle: Vec<u32> = places.iter().map(|n| open[*n as usize]).collect();
                cycle.sort_unstable();
                self.close_cycle(entries, &cycle);
            }
        }
    }

    /// Which of these parts are open, by their places in `open`, where all
    /// open entries are, in order.
    fn places(&self, open: &[u32], parts: Vec<TypeId>) -> Vec<u32> {
        let parts = parts.into_iter().filter(|t| !self.is_closed(*t));
        let places = parts.filter_map(|t| open.binary_search(&t.0).ok());
        places.map(|n| n as u32).collect()
    }

    /// Works out one fact for the open entries.
    fn spread(&mut self, entries: &[TypeEntry], open: &[u32], f: Fact) {
        // All have it, and who lacks it takes it from those that name it.
        let mut named_by = vec![Vec::new(); open.len()];
        let mut lost = Vec::new();
        for (n, &i) in open.iter().enumerate() {
            let kind = &entries[i as usize].kind;
            let mut has = f.is_of(kind);
            f.for_each_part(kind, &mut |t| match open.binary_search(&t.0) {
                Ok(part) => named_by[part].push(n),
                Err(_) => has &= self.has(t, f),
            });
            if has {
                self.facts[i as usize] |= f.bit();
            } else {
                lost.push(n);
            }
        }
        while let Some(n) = lost.pop() {
            for &m in &named_by[n] {
                let facts = &mut self.facts[open[m] as usize];
                if *facts & f.bit() != 0 {
                    *facts &= !f.bit();
                    lost.push(m);
                }
            }
        }
    }

    /// Closes one cycle, or one entry that names only closed ones.
    fn close_cycle(&mut self, entries: &[TypeEntry], cycle: &[u32]) {
        if let &[i] = cycle {
            let (shape, parts) = shape_of(i as usize, &entries[i as usize].kind);
            if parts.iter().all(|t| self.is_closed(*t)) {
                self.class[i as usize] = self.class_of(entries, i, &shape, &parts);
                return;
            }
        }
        match self.earlier(entries, cycle) {
            Some(earlier) => {
                for i in cycle {
                    self.class[*i as usize] = earlier[i];
                }
            }
            None => self.tell_apart(entries, cycle),
        }
    }

    /// How an entry looks: its shape, and its parts that are on no cycle. Two
    /// entries of one type look alike. Of a part on a cycle it says only that,
    /// since of two such entries one can name it where the other names an
    /// equal one that is still open.
    fn look(&self, entries: &[TypeEntry], i: u32) -> u64 {
        let (shape, parts) = shape_of(i as usize, &entries[i as usize].kind);
        let mut h = self.hash.build_hasher();
        shape.hash(&mut h);
        for t in parts {
            let class = self.class[t.index()];
            let class = self.classes.get(class as usize).map(|c| (class, c));
            let class = class.filter(|(_, c)| !c.on_cycle).map(|(class, _)| class);
            class.hash(&mut h);
        }
        h.finish()
    }

    /// The classes of the entries of a cycle, if they are earlier ones.
    fn earlier(&self, entries: &[TypeEntry], cycle: &[u32]) -> Option<HashMap<u32, u32>> {
        let mut fewest: Option<(u32, &[u32])> = None;
        for &i in cycle {
            // One that looks like no earlier one is new, and all others too.
            let alike = self.on_cycles.get(&self.look(entries, i))?;
            if fewest.is_none_or(|(_, f)| alike.len() < f.len()) {
                fewest = Some((i, alike));
            }
        }
        let (i, alike) = fewest?;
        alike.iter().find_map(|k| self.follow(entries, i, *k))
    }

    /// Follows an open entry and a class side by side. If they are one type,
    /// it gives the classes of all open ones that the entry leads to.
    fn follow(&self, entries: &[TypeEntry], i: u32, class: u32) -> Option<HashMap<u32, u32>> {
        let mut classes = HashMap::from([(i, class)]);
        let mut work = vec![(i, class)];
        while let Some((i, class)) = work.pop() {
            let first = self.classes[class as usize].first;
            let (shape, parts) = shape_of(i as usize, &entries[i as usize].kind);
            let (its_shape, its_parts) = shape_of(first as usize, &entries[first as usize].kind);
            if shape != its_shape {
                return None;
            }
            for (part, its) in parts.iter().zip(its_parts) {
                let its = self.class[its.index()];
                let known = if self.is_closed(*part) {
                    self.class[part.index()]
                } else {
                    *classes.entry(part.0).or_insert_with(|| {
                        work.push((part.0, its));
                        its
                    })
                };
                if known != its {
                    return None;
                }
            }
        }
        Some(classes)
    }

    /// Tells apart entries, in order, that are on cycles or lead to one, and
    /// of which none is of an earlier class. They name none that is open but
    /// each other.
    fn tell_apart(&mut self, entries: &[TypeEntry], open: &[u32]) {
        // They are apart from the start if the shapes differ, or a part that
        // is none of them.
        let mut blocks: HashMap<(Shape<'_>, Vec<Option<u32>>), u32> = HashMap::new();
        let (mut first, mut edges) = (Vec::new(), Vec::new());
        for &i in open {
            let (shape, parts) = shape_of(i as usize, &entries[i as usize].kind);
            let (mut to, mut outside) = (Vec::new(), Vec::new());
            for t in parts {
                let state = open.binary_search(&t.0).ok().map(|n| n as u32);
                to.push(state);
                outside.push(state.is_none().then(|| self.class[t.index()]));
            }
            let next = blocks.len() as u32;
            first.push(*blocks.entry((shape, outside)).or_insert(next));
            edges.push(to);
        }
        let (block, count) = split(&first, blocks.len(), &edges);
        // The hash of one asks for the classes of its parts, so all of them
        // are given first.
        let mut classes = vec![OPEN; count];
        let mut new = Vec::with_capacity(count);
        for (&i, b) in open.iter().zip(block) {
            let class = &mut classes[b as usize];
            if *class == OPEN {
                *class = self.new_class(i, true);
                new.push((i, *class));
            }
            self.class[i as usize] = *class;
        }
        for (i, class) in new {
            let (shape, parts) = shape_of(i as usize, &entries[i as usize].kind);
            let hash = self.hash_of(&shape, &parts);
            self.known.entry(hash).or_default().push(class);
            let look = self.look(entries, i);
            self.on_cycles.entry(look).or_default().push(class);
        }
    }
}

/// What has to be there before anything is known of an entry of this kind:
/// the types on which its class or a fact of it depends.
fn names_of(kind: &Kind) -> Vec<u32> {
    // The parts of the other facts are among those of this one.
    let mut names = Vec::new();
    Fact::Data.for_each_part(kind, &mut |t| names.push(t.0));
    names.extend(shape_of(0, kind).1.iter().map(|t| t.0));
    names.sort_unstable();
    names.dedup();
    names
}

/// Things that wait for each other, by number.
struct Waiting {
    /// For how many others each waits.
    left: Vec<u32>,
    /// Who waits for each.
    for_it: Vec<Vec<u32>>,
    /// Those that wait for no other any more, each once.
    ready: Vec<u32>,
}

impl Waiting {
    /// `on` says for which others one waits.
    fn new(count: usize, on: impl Fn(u32) -> Vec<u32>) -> Waiting {
        let mut w = Waiting {
            left: Vec::with_capacity(count),
            for_it: vec![Vec::new(); count],
            ready: Vec::new(),
        };
        for n in 0..count as u32 {
            let on = on(n);
            on.iter().for_each(|m| w.for_it[*m as usize].push(n));
            w.left.push(on.len() as u32);
            if on.is_empty() {
                w.ready.push(n);
            }
        }
        // They are taken from the end: the first one first.
        w.ready.reverse();
        w
    }

    /// One that was ready is done.
    fn done(&mut self, n: u32) {
        for m in std::mem::take(&mut self.for_it[n as usize]) {
            self.left[m as usize] -= 1;
            if self.left[m as usize] == 0 {
                self.ready.push(m);
            }
        }
    }
}

/// The coarsest partition of some states that is no coarser than `first`,
/// which has `blocks` blocks, and in which the edges of the states of a
/// block lead to the same blocks, edge for edge. It gives the block of each
/// state and how many there are. States of a block of `first` have equally
/// many edges, and those that lead nowhere at the same places.
fn split(first: &[u32], blocks: usize, edges: &[Vec<Option<u32>>]) -> (Vec<u32>, usize) {
    /// A run of `order`, of which the first ones are marked.
    struct Block {
        start: usize,
        end: usize,
        marked: usize,
    }
    // Which states lead to each state, and by which of their edges.
    let mut into: Vec<Vec<(u32, u32)>> = vec![Vec::new(); first.len()];
    for (s, edges) in edges.iter().enumerate() {
        for (e, to) in edges.iter().enumerate() {
            if let Some(to) = to {
                into[*to as usize].push((e as u32, s as u32));
            }
        }
    }
    // The states, block by block, and the place of each.
    let mut order: Vec<u32> = (0..first.len() as u32).collect();
    order.sort_by_key(|s| first[*s as usize]);
    let mut place = vec![0; order.len()];
    for (i, s) in order.iter().enumerate() {
        place[*s as usize] = i;
    }
    let mut block = first.to_vec();
    let mut all: Vec<Block> = Vec::with_capacity(blocks);
    for run in order.chunk_by(|a, b| first[*a as usize] == first[*b as usize]) {
        let start = all.last().map_or(0, |b| b.end);
        all.push(Block {
            start,
            end: start + run.len(),
            marked: 0,
        });
    }

    // The blocks for which the states that lead to them have still to be
    // told apart from those that do not.
    let mut work: Vec<u32> = (0..all.len() as u32).collect();
    let mut touched = Vec::new();
    while let Some(b) = work.pop() {
        let b = &all[b as usize];
        let states = order[b.start..b.end].iter();
        let mut come: Vec<(u32, u32)> = states.flat_map(|s| &into[*s as usize]).copied().collect();
        come.sort_unstable();
        for by_edge in come.chunk_by(|a, b| a.0 == b.0) {
            for &(_, s) in by_edge {
                let of = block[s as usize];
                let b = &mut all[of as usize];
                if b.marked == 0 {
                    touched.push(of);
                }
                let (from, to) = (place[s as usize], b.start + b.marked);
                order.swap(from, to);
                place[order[from] as usize] = from;
                place[s as usize] = to;
                b.marked += 1;
            }
            for t in touched.drain(..) {
                let new = all.len() as u32;
                let b = &mut all[t as usize];
                let (marked, size) = (std::mem::take(&mut b.marked), b.end - b.start);
                if marked == size {
                    continue;
                }
                // The smaller part is the new block, and is looked at. The
                // old one is still on the list, or all that leads to it was
                // looked at: then what leads to the one part says what leads
                // to the other.
                let middle = b.start + marked;
                let part = if marked <= size / 2 {
                    std::mem::replace(&mut b.start, middle)..middle
                } else {
                    middle..std::mem::replace(&mut b.end, middle)
                };
                for s in &order[part.clone()] {
                    block[*s as usize] = new;
                }
                all.push(Block {
                    start: part.start,
                    end: part.end,
                    marked: 0,
                });
                work.push(new);
            }
        }
    }
    (block, all.len())
}

#[cfg(test)]
mod tests {
    use super::super::ty::{Codecs, TyRef, TypeTable};
    use super::*;
    use proptest::prelude::*;

    fn entry(kind: Kind) -> TypeEntry {
        TypeEntry {
            name: "".into(),
            kind,
            codecs: Codecs::default(),
        }
    }

    /// The classes found by splitting in rounds: the definition, step by
    /// step.
    fn in_rounds(entries: &[TypeEntry]) -> Vec<usize> {
        let of: Vec<_> = entries
            .iter()
            .enumerate()
            .map(|(i, e)| shape_of(i, &e.kind))
            .collect();
        let first = |i: usize, same: &dyn Fn(usize) -> bool| (0..i).find(|j| same(*j)).unwrap_or(i);
        let mut class: Vec<usize> = (0..of.len())
            .map(|i| first(i, &|j| of[i].0 == of[j].0))
            .collect();
        loop {
            let parts = |i: usize| of[i].1.iter().map(|t| class[t.index()]).collect::<Vec<_>>();
            let next: Vec<usize> = (0..of.len())
                .map(|i| first(i, &|j| class[i] == class[j] && parts(i) == parts(j)))
                .collect();
            if next == class {
                return class;
            }
            class = next;
        }
    }

    /// A fact by its definition: a type has it if no way over its parts
    /// comes to one that has not.
    fn by_ways(entries: &[TypeEntry], f: Fact, i: usize) -> bool {
        let (mut seen, mut open) = (vec![false; entries.len()], vec![i]);
        while let Some(i) = open.pop() {
            if std::mem::replace(&mut seen[i], true) {
                continue;
            }
            if !f.is_of(&entries[i].kind) {
                return false;
            }
            f.for_each_part(&entries[i].kind, &mut |t| open.push(t.index()));
        }
        true
    }

    /// A type that names others by numbers, which are taken modulo the
    /// number of types.
    fn kind() -> impl Strategy<Value = (u8, u8, u8, bool)> {
        (0u8..12, any::<u8>(), any::<u8>(), any::<bool>())
    }

    fn make(n: usize, base: usize, (case, a, b, nullable): (u8, u8, u8, bool)) -> Kind {
        let t = |x: u8| {
            // A few built-in types, and all the others.
            let x = usize::from(x) % (n + 3);
            TypeId(if x < 3 { [1, 4, 12][x] } else { base + x - 3 } as u32)
        };
        let part = |x| TyRef { ty: t(x), nullable };
        match case {
            0..=3 => Kind::List { elem: part(a) },
            4 => Kind::Map {
                key: TyRef::of(TypeId::STR),
                value: part(a),
            },
            5..=7 => {
                let mut fields = [
                    FieldDecl::new("a", part(a)),
                    FieldDecl::new("b", TyRef::of(t(b))),
                ];
                // The order in which they are written does not count.
                if case == 7 {
                    fields.reverse();
                }
                Kind::Record {
                    fields: fields.into(),
                    row_of: None,
                }
            }
            8 => Kind::Function {
                params: [part(a)].into(),
                result: Ret::Value(TyRef::of(t(b))),
            },
            9 => Kind::Enum {
                cases: [t(a), t(b)].into(),
            },
            10 => Kind::Case {
                parent: t(b),
                index: 0,
                fields: [FieldDecl::new("a", part(a))].into(),
            },
            _ => Kind::Id {
                table: "t".into(),
                key: IdKey::Declared(TypeId::INT),
            },
        }
    }

    fn check(table: &TypeTable) -> Result<(), TestCaseError> {
        let entries: Vec<TypeEntry> = table.iter().map(|(_, e)| e.clone()).collect();
        let class = in_rounds(&entries);
        let id = |i: usize| TypeId(i as u32);
        for i in 0..entries.len() {
            for j in 0..entries.len() {
                prop_assert_eq!(
                    table.same_type(id(i), id(j)),
                    class[i] == class[j],
                    "{} {}",
                    i,
                    j
                );
            }
            prop_assert_eq!(
                table.is_data(id(i)),
                by_ways(&entries, Fact::Data, i),
                "{}",
                i
            );
            prop_assert_eq!(
                table.is_comparable(id(i)),
                by_ways(&entries, Fact::Comparable, i),
                "{}",
                i
            );
            prop_assert_eq!(
                table.is_ordered(id(i)),
                by_ways(&entries, Fact::Ordered, i),
                "{}",
                i
            );
        }
        Ok(())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2000))]
        /// Types that name each other in any way, in groups that name only
        /// themselves and the groups before, are told apart as the
        /// definition says, whether they come at once or one by one.
        #[test]
        fn equal_types_are_found(
            groups in prop::collection::vec(prop::collection::vec(kind(), 1..8), 1..5),
            back in any::<bool>(),
        ) {
            let mut table = TypeTable::new();
            // From now on every addition is worked out at once.
            prop_assert!(table.same_type(TypeId::INT, TypeId::INT));
            prop_assert!(!table.same_type(TypeId::INT, TypeId::STR));
            let base = table.len();
            let mut n = 0;
            for group in &groups {
                n += group.len();
                let ids: Vec<TypeId> = group.iter().map(|_| table.reserve()).collect();
                let mut define: Vec<_> = ids.iter().zip(group).collect();
                if back {
                    define.reverse();
                }
                for (id, kind) in define {
                    prop_assert!(table.kind(*id).is_none());
                    prop_assert!(!table.same_type(*id, *id));
                    prop_assert!(table.define(*id, "", make(n, base, *kind)));
                }
                check(&table)?;
            }
            let entries: Vec<TypeEntry> = table.iter().map(|(_, e)| e.clone()).collect();
            check(&TypeTable::from_entries(entries))?;
        }
    }

    /// The kinds, those of `defined` only, and what the table says of them.
    /// Of a type that leads to one that is not there it says nothing but that
    /// it is itself.
    fn check_open(
        table: &TypeTable,
        kinds: &[TypeEntry],
        defined: &[bool],
    ) -> Result<(), TestCaseError> {
        let class = in_rounds(kinds);
        let leads_to_missing = |i: usize| {
            let (mut seen, mut work) = (vec![false; kinds.len()], vec![i]);
            while let Some(i) = work.pop() {
                if std::mem::replace(&mut seen[i], true) {
                    continue;
                }
                if !defined[i] {
                    return true;
                }
                work.extend(names_of(&kinds[i].kind).iter().map(|t| *t as usize));
            }
            false
        };
        let open: Vec<bool> = (0..kinds.len()).map(leads_to_missing).collect();
        let id = |i: usize| TypeId(i as u32);
        for i in 0..kinds.len() {
            for j in 0..kinds.len() {
                let same = if open[i] || open[j] {
                    i == j && defined[i]
                } else {
                    class[i] == class[j]
                };
                prop_assert_eq!(table.same_type(id(i), id(j)), same, "{} {}", i, j);
            }
            for (f, has) in [
                (Fact::Data, table.is_data(id(i))),
                (Fact::Comparable, table.is_comparable(id(i))),
                (Fact::Ordered, table.is_ordered(id(i))),
            ] {
                prop_assert_eq!(has, !open[i] && by_ways(kinds, f, i), "{:?} {}", f, i);
            }
        }
        Ok(())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1500))]
        /// Types are defined in any order, and after each it is known what
        /// follows for all that lead to defined ones only: the same as if the
        /// table were read as it stands. It does not matter how many are
        /// defined when the first question comes.
        #[test]
        fn what_is_complete_is_known_at_once(
            types in prop::collection::vec((any::<u16>(), kind()), 1..12),
            asked in 0usize..12,
        ) {
            let mut table = TypeTable::new();
            let base = table.len();
            let mut kinds: Vec<TypeEntry> = table.iter().map(|(_, e)| e.clone()).collect();
            kinds.extend(types.iter().map(|(_, k)| entry(make(types.len(), base, *k))));
            let mut defined = vec![true; base];
            defined.resize(kinds.len(), false);
            types.iter().for_each(|_| { table.reserve(); });
            let mut order: Vec<usize> = (base..kinds.len()).collect();
            order.sort_by_key(|i| types[i - base].0);
            for (n, i) in order.into_iter().enumerate() {
                if n == asked {
                    check_open(&table, &kinds, &defined)?;
                }
                prop_assert!(table.define(TypeId(i as u32), "", kinds[i].kind.clone()));
                defined[i] = true;
                if n >= asked {
                    check_open(&table, &kinds, &defined)?;
                }
                // Nobody has asked this one before.
                let mut anew = TypeTable::from_entries(kinds[..base].to_vec());
                kinds[base..].iter().for_each(|_| { anew.reserve(); });
                for i in (base..kinds.len()).filter(|i| defined[*i]) {
                    anew.define(TypeId(i as u32), "", kinds[i].kind.clone());
                }
                check_open(&anew, &kinds, &defined)?;
            }
        }
    }

    /// A recursive type is what it is, whatever else is reserved. What
    /// leads to the reserved one waits for it.
    #[test]
    fn a_reserved_type_keeps_nobody_waiting_who_does_not_name_it() {
        let mut table = TypeTable::new();
        assert!(table.is_data(TypeId::INT));
        let other = table.reserve();
        let trees = [(); 2].map(|()| {
            let tree = table.reserve();
            let below = table.push(entry(list(tree.0)));
            assert!(!table.is_data(tree) && !table.is_data(below));
            let kind = |more: Option<TypeId>| {
                let fields = [
                    FieldDecl::new("name", TypeId::STR),
                    FieldDecl::new("below", below),
                ];
                let more = more.map(|t| FieldDecl::new("more", t));
                Kind::Record {
                    fields: fields.into_iter().chain(more).collect(),
                    row_of: None,
                }
            };
            assert!(table.define(tree, "", kind(None)));
            // The same, with a field of the type that is not there.
            let waits = table.push(entry(kind(Some(other))));
            (tree, below, waits)
        });
        let [(one, below_one, waits), (two, below_two, waits_too)] = trees;
        for t in [one, below_one, two, below_two] {
            assert!(table.is_data(t) && table.is_comparable(t) && !table.is_ordered(t));
        }
        assert!(table.same_type(one, two) && table.same_type(below_one, below_two));
        assert!(table.accepts(one, two) && !table.same_type(one, below_one));
        let ints = table.push(entry(list(TypeId::INT.0)));
        assert!(table.is_ordered(ints));
        assert!(!table.is_data(waits) && !table.same_type(waits, waits_too));
        assert!(table.same_type(waits, waits));
        assert!(table.define(other, "", list(waits.0)));
        assert!(table.is_data(waits) && table.same_type(waits, waits_too));
    }

    fn list(t: u32) -> Kind {
        Kind::List {
            elem: TyRef::of(TypeId(t)),
        }
    }

    #[test]
    fn a_cycle_that_is_unrolled_is_the_same_type() {
        let mut table = TypeTable::new();
        assert!(table.is_data(TypeId::INT));
        // One list of itself; then a cycle of three, and a way into it.
        let one = table.reserve();
        assert!(table.define(one, "", list(one.0)));
        let [a, b, c] = [(); 3].map(|()| table.reserve());
        for (t, of) in [(a, b), (b, c), (c, a)] {
            assert!(table.define(t, "", list(of.0)));
        }
        let into = table.push(entry(list(b.0)));
        for t in [a, b, c, into] {
            assert!(table.same_type(one, t) && table.is_data(t) && !table.is_ordered(TypeId(99)));
        }
        let other = table.push(entry(Kind::List {
            elem: TyRef::nullable(a),
        }));
        assert!(!table.same_type(one, other));
    }

    /// Two types can look alike, since of a part on a cycle only that much is
    /// seen. An equal one is found behind another.
    #[test]
    fn an_earlier_type_is_found_among_those_that_look_alike() {
        let mut table = TypeTable::new();
        assert!(table.is_data(TypeId::INT));
        // A record of a list of itself, of a list of such lists, and so on.
        let mut nested = |depth: u32| {
            let record = table.reserve();
            let of = (0..depth).fold(record, |of, _| table.push(entry(list(of.0))));
            let kind = Kind::Record {
                fields: [FieldDecl::new("a", of)].into(),
                row_of: None,
            };
            assert!(table.define(record, "", kind));
            record
        };
        let types = [1, 2, 3, 2, 3, 1].map(|depth| (depth, nested(depth)));
        for (depth, a) in types {
            for (other, b) in types {
                assert_eq!(table.same_type(a, b), depth == other, "{depth} {other}");
            }
        }
    }

    #[test]
    fn a_record_is_its_fields_by_name() {
        let mut table = TypeTable::new();
        let mut record = |fields: [FieldDecl; 2]| {
            table.push(entry(Kind::Record {
                fields: fields.into(),
                row_of: None,
            }))
        };
        let (int, str) = (TypeId::INT, TypeId::STR);
        let a = |ty| FieldDecl::new("a", ty);
        let b = |ty| FieldDecl::new("b", ty);
        let one = record([a(int), b(str)]);
        let turned = record([b(str), a(int)]);
        let swapped = record([a(str), b(int)]);
        let optional = record([a(int), FieldDecl::optional("b", str)]);
        assert!(table.same_type(one, turned));
        assert!(!table.same_type(one, swapped) && !table.same_type(one, optional));
        assert!(table.accepts(one, turned) && !table.accepts(one, optional));
    }

    /// A type that names one that is never there waits, and asking of it is
    /// no fault.
    #[test]
    fn a_type_that_names_no_type_is_only_itself() {
        let entries = |kinds: Vec<Kind>| {
            let table = TypeTable::new();
            let entries = table.iter().map(|(_, e)| e.clone());
            let entries = entries.chain(kinds.into_iter().map(entry));
            TypeTable::from_entries(entries.collect())
        };
        let table = entries(vec![list(99), list(99), list(1)]);
        let [a, b, c] = [13, 14, 15].map(TypeId);
        assert!(table.same_type(a, a) && !table.same_type(a, b) && !table.is_data(a));
        assert!(table.is_data(c));
    }
}
