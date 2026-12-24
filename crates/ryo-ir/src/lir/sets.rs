//! Sets of registers: the maps of a function's sites, packed
//! ([`RegSets`]), and the sets that the builder computes with.
//!
//! # How the maps are packed
//!
//! The sets of one table follow each other in the order of the sites, and a
//! set differs from the one before it in few registers. So a record holds
//! what changed: a head, `2 × n`, and n registers in ascending order, each
//! as its distance from the one before. A register that is named leaves the
//! set if it was in it and joins it if not. A head of `2 × n + 1` begins a
//! new set of n registers instead.
//!
//! Such a full record is written when the records and registers since the
//! last one reach the size of the set (and 32 at least), and nowhere else: a
//! table from a file that has them elsewhere is refused. Two bounds follow:
//! the whole table takes no more than a constant times what changed, and
//! reading one set reads no more than a constant times its size. The changes
//! that were read are sorted and then made in one pass, so the work is that
//! of sorting a list of this length, and not a pass for each change. That
//! holds for every function, also for one with a hundred thousand registers
//! alive at a hundred thousand sites.
//!
//! ## Alternatives rejected
//!
//! - **A bitmap of all registers for each site**: a function of n lines takes
//!   n² bits. A long list literal of calls has as many sites as registers.
//! - **A bitmap over the registers of the pointer map only, by a frame**
//!   (as collectors do for stacks): the same square in the long run, and a
//!   second numbering of registers.
//! - **Finding the set by running the code from the start of the block**
//!   (nothing stored): an unwinder would need the types and the holds of
//!   every operand, and a waiting task that is dropped would decode code.
//! - **One table of distinct sets, shared by the sites**: neighbouring sites
//!   differ in one register nearly always, so few sets are equal.

use std::rc::Rc;

use super::id::Reg;
use super::wire::{Bytes, Malformed, put_uint};

/// A sequence of register sets, packed (this module's notes).
#[derive(Clone, Default)]
pub struct RegSets {
    bytes: Box<[u8]>,
    len: u32,
    /// The full records: the number of the set and the place of its record.
    full: Box<[(u32, u32)]>,
}

/// By the packed form; the places of the full records follow from it.
impl PartialEq for RegSets {
    fn eq(&self, other: &RegSets) -> bool {
        self.len == other.len && self.bytes == other.bytes
    }
}

impl Eq for RegSets {}

impl core::fmt::Debug for RegSets {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut set = Vec::new();
        f.debug_list()
            .entries((0..self.len()).map(|i| {
                self.get(i, &mut set);
                set.clone()
            }))
            .finish()
    }
}

/// What a record says.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Record<'r> {
    /// A new set, of these registers.
    Full(&'r [Reg]),
    /// The set before, changed in these registers: each leaves it if it was
    /// in it and joins it if not. There may be none.
    Changed(&'r [Reg]),
}

/// A walk over the records of a table ([`RegSets::walk`]).
pub(crate) struct Records<'a> {
    b: Bytes<'a>,
    left: usize,
    named: Vec<Reg>,
}

impl Records<'_> {
    /// The record of the next set, its registers in ascending order. It
    /// cannot fail for a table that passed [`RegSets::check`].
    pub(crate) fn next(&mut self) -> Result<Option<Record<'_>>, Malformed> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        let head = self.b.uint()?;
        let count = head >> 1;
        // A register takes a byte at least, so a count that the bytes left
        // cannot hold reserves nothing.
        if count > self.b.left() as u64 {
            return Err(Malformed::Count { count });
        }
        self.named.clear();
        let mut at = 0u64;
        for i in 0..count {
            at = at
                .checked_add(self.b.uint()?)
                .and_then(|x| x.checked_add(u64::from(i > 0)))
                .ok_or(Malformed::TooLarge)?;
            let r = u32::try_from(at).map_err(|_| Malformed::TooLarge)?;
            self.named.push(Reg(r));
        }
        Ok(Some(if head & 1 == 1 {
            Record::Full(&self.named)
        } else {
            Record::Changed(&self.named)
        }))
    }
}

#[cfg(test)]
thread_local! {
    /// What [`worked`] was told on this thread.
    static WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Told of the registers that are moved or compared, so that a test can
/// count what a set costs. It does nothing outside of tests.
#[inline(always)]
fn worked(_registers: usize) {
    #[cfg(test)]
    WORK.set(WORK.get() + _registers);
}

/// Changes `set`, which is in ascending order, as a record says. `old` is
/// room for the work.
fn apply(record: Record<'_>, set: &mut Vec<Reg>, old: &mut Vec<Reg>) {
    let named = match record {
        Record::Full(named) => {
            worked(named.len());
            set.clear();
            set.extend_from_slice(named);
            return;
        }
        Record::Changed(named) => named,
    };
    if named.len() <= 4 {
        for &r in named {
            match set.binary_search(&r) {
                Ok(i) => {
                    worked(set.len() - i);
                    set.remove(i);
                }
                Err(i) => {
                    worked(set.len() - i + 1);
                    set.insert(i, r);
                }
            }
        }
        return;
    }
    // Two ascending lists: what is in one of them only.
    worked(set.len() + named.len());
    std::mem::swap(set, old);
    set.clear();
    let (mut a, mut b) = (old.iter().peekable(), named.iter().peekable());
    while let (Some(&&x), Some(&&y)) = (a.peek(), b.peek()) {
        match x.cmp(&y) {
            core::cmp::Ordering::Less => {
                set.push(x);
                a.next();
            }
            core::cmp::Ordering::Greater => {
                set.push(y);
                b.next();
            }
            core::cmp::Ordering::Equal => {
                a.next();
                b.next();
            }
        }
    }
    set.extend(a);
    set.extend(b);
}

/// Leaves of a list in ascending order each register that is in it an odd
/// number of times, once: what several changes come to, since a register that
/// is changed twice is where it was.
fn keep_odd(named: &mut Vec<Reg>) {
    let mut kept = 0;
    for i in 0..named.len() {
        let r = named[i];
        if kept > 0 && named[kept - 1] == r {
            kept -= 1;
        } else {
            named[kept] = r;
            kept += 1;
        }
    }
    named.truncate(kept);
}

/// Which registers are in the set that a walk has reached. A change costs
/// what it names, a new set too.
pub(crate) struct Members {
    /// For each register, the last full set or change that put it in.
    since: Vec<u32>,
    /// The number of the full set reached. A register is in the set if its
    /// number is this one.
    now: u32,
    len: usize,
}

impl Members {
    /// For registers below `registers`.
    pub(crate) fn new(registers: usize) -> Members {
        Members {
            since: vec![0; registers],
            now: 1,
            len: 0,
        }
    }

    /// Goes to the empty set.
    pub(crate) fn clear(&mut self) {
        self.now = self.now.checked_add(1).unwrap_or_else(|| {
            self.since.fill(0);
            1
        });
        self.len = 0;
    }

    /// Goes to the set of a record, and says in how many registers it
    /// differs from the one before.
    pub(crate) fn go(&mut self, record: Record<'_>) -> usize {
        match record {
            Record::Changed(named) => {
                for r in named {
                    let since = &mut self.since[r.index()];
                    if *since == self.now {
                        *since = 0;
                        self.len -= 1;
                    } else {
                        *since = self.now;
                        self.len += 1;
                    }
                }
                named.len()
            }
            Record::Full(named) => {
                let (before, then) = (self.len, self.now);
                self.clear();
                let mut stay = 0;
                for r in named {
                    let since = &mut self.since[r.index()];
                    stay += usize::from(*since == then);
                    *since = self.now;
                }
                self.len = named.len();
                before + named.len() - 2 * stay
            }
        }
    }
}

/// Where the full records stand. The writer and the check of a table that
/// was read ask it alike, so a sequence of sets has one packed form.
#[derive(Default)]
struct FullRecords {
    /// The number of the set and the place of its record.
    at: Vec<(u32, u32)>,
    /// The records and registers since the last one.
    since: usize,
}

/// The least number of records and registers between two full records.
const FULL_AFTER: usize = 32;

impl FullRecords {
    /// Whether the record of the next set is a full one, where the set has
    /// `len` registers and differs in `changed` from the one before.
    fn next(&mut self, set: u32, place: usize, changed: usize, len: usize) -> bool {
        self.since += 1 + changed;
        let full = set == 0 || self.since >= len.max(FULL_AFTER);
        if full {
            self.since = 0;
            self.at.push((set, place as u32));
        }
        full
    }
}

impl RegSets {
    /// How many sets there are.
    #[inline]
    pub fn len(&self) -> usize {
        self.len as usize
    }

    /// Whether there are none.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Puts set `i` into `out`, in ascending order, in place of what was
    /// there; nothing if there is no such set. It allocates if `out` has too
    /// little room, and for a few lists that are at most three times as long
    /// as the set, or as 32 registers.
    pub fn get(&self, i: usize, out: &mut Vec<Reg>) {
        out.clear();
        if i >= self.len() {
            return;
        }
        let k = self.full.partition_point(|&(n, _)| n as usize <= i);
        let Some(&(first, at)) = k.checked_sub(1).and_then(|k| self.full.get(k)) else {
            return;
        };
        let mut records = Records {
            b: Bytes::new(self.bytes.get(at as usize..).unwrap_or(&[])),
            left: i + 1 - first as usize,
            named: Vec::new(),
        };
        // Each change could move the whole set, so they are collected and
        // made at once. The first record is a full one, and the others up to
        // set `i` are changes.
        let mut changes = Vec::new();
        while let Ok(Some(record)) = records.next() {
            match record {
                Record::Full(_) => {
                    changes.clear();
                    apply(record, out, &mut Vec::new());
                }
                Record::Changed(named) => changes.extend_from_slice(named),
            }
        }
        changes.sort_unstable_by(|a, b| {
            worked(1);
            a.cmp(b)
        });
        keep_odd(&mut changes);
        apply(Record::Changed(&changes), out, &mut Vec::new());
    }

    /// Walks the records from the first set to the last, in time linear in
    /// the table: for whoever needs every set in turn, where [`RegSets::get`]
    /// would read many records more than once.
    pub(crate) fn walk(&self) -> Records<'_> {
        Records {
            b: Bytes::new(&self.bytes),
            left: self.len(),
            named: Vec::new(),
        }
    }

    /// Set `i` as a list.
    pub fn to_vec(&self, i: usize) -> Vec<Reg> {
        let mut out = Vec::new();
        self.get(i, &mut out);
        out
    }

    /// The bytes it takes in an image.
    pub fn packed_len(&self) -> usize {
        self.bytes.len()
    }

    /// Appends the packed form: the length in bytes, and the records. How
    /// many there are is known from elsewhere.
    pub(crate) fn put(&self, out: &mut Vec<u8>) {
        put_uint(out, self.bytes.len() as u64);
        out.extend_from_slice(&self.bytes);
    }

    /// Reads the bytes of `len` sets. They are not looked into before
    /// [`RegSets::check`], without which the table is not to be used.
    pub(crate) fn read(b: &mut Bytes<'_>, len: usize) -> Result<RegSets, Malformed> {
        let n = b.count()?;
        Ok(RegSets {
            bytes: b.take(n)?.into(),
            len: u32::try_from(len).map_err(|_| Malformed::TooLarge)?,
            full: Box::default(),
        })
    }

    /// Checks that the table is as [`RegSetsWriter`] packs its sets and that
    /// every register passes `allowed`, and notes where the full records
    /// are. So equal sets have equal bytes, and the bound on reading one set
    /// holds for a table from a file too. Takes time linear in the table.
    /// `members` is for the registers of the function, and `allowed` says no
    /// to any other.
    pub(crate) fn check(
        &mut self,
        members: &mut Members,
        mut allowed: impl FnMut(Reg) -> bool,
    ) -> Result<(), Malformed> {
        // A place in the table has 32 bits.
        if u32::try_from(self.bytes.len()).is_err() {
            return Err(Malformed::TooLarge);
        }
        members.clear();
        let mut full = FullRecords::default();
        let mut records = self.walk();
        for set in 0..self.len {
            let place = records.b.at();
            let Some(record) = records.next()? else {
                break;
            };
            let (is_full, named) = match record {
                Record::Full(named) => (true, named),
                Record::Changed(named) => (false, named),
            };
            if let Some(r) = named.iter().find(|r| !allowed(**r)) {
                return Err(Malformed::BadCase {
                    what: "register of a map",
                    found: u64::from(r.0),
                });
            }
            let changed = members.go(record);
            if full.next(set, place, changed, members.len) != is_full {
                return Err(Malformed::BadCase {
                    what: "record of a map",
                    found: u64::from(is_full),
                });
            }
        }
        if !records.b.is_end() {
            return Err(Malformed::ListLength);
        }
        self.full = full.at.into();
        Ok(())
    }
}

/// Packs sets one after another.
pub(crate) struct RegSetsWriter {
    bytes: Vec<u8>,
    len: u32,
    full: FullRecords,
    last: RegSet,
    last_len: usize,
    named: Vec<Reg>,
}

impl RegSetsWriter {
    pub(crate) fn new(empty: &RegSet) -> RegSetsWriter {
        RegSetsWriter {
            bytes: Vec::new(),
            len: 0,
            full: FullRecords::default(),
            last: empty.clone(),
            last_len: 0,
            named: Vec::new(),
        }
    }

    pub(crate) fn push(&mut self, set: &RegSet) {
        self.named.clear();
        let (named, len) = (&mut self.named, &mut self.last_len);
        self.last.difference(set, &mut |r, joins| {
            named.push(r);
            *len = if joins { *len + 1 } else { *len - 1 };
        });
        let (place, changed) = (self.bytes.len(), self.named.len());
        let full = self.full.next(self.len, place, changed, self.last_len);
        if full {
            self.named.clear();
            let named = &mut self.named;
            set.for_each(&mut |r| named.push(r));
        }
        put_uint(
            &mut self.bytes,
            (self.named.len() as u64) << 1 | u64::from(full),
        );
        let mut next = 0;
        for r in &self.named {
            put_uint(&mut self.bytes, u64::from(r.0 - next));
            next = r.0 + 1;
        }
        self.len += 1;
        self.last = set.clone();
    }

    pub(crate) fn finish(self) -> RegSets {
        RegSets {
            bytes: self.bytes.into(),
            len: self.len,
            full: self.full.at.into(),
        }
    }
}

/// The set that the builder computes with: a tree whose parts are shared
/// between sets, so that a set for each block costs what differs between
/// blocks and not its size. An empty part is always [`Part::Empty`], so equal
/// sets have equal trees.
#[derive(Clone)]
pub(crate) struct RegSet {
    root: Part,
    /// The levels of [`Part::Node`] above the bits.
    height: u32,
}

#[derive(Clone)]
enum Part {
    Empty,
    Bits(u64),
    Node(Rc<[Part; FAN]>),
}

const FAN: usize = 16;

const NONE: [Part; FAN] = [const { Part::Empty }; FAN];

impl Part {
    fn same(&self, other: &Part) -> bool {
        match (self, other) {
            (Part::Empty, Part::Empty) => true,
            (Part::Bits(a), Part::Bits(b)) => a == b,
            (Part::Node(a), Part::Node(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    fn set(&mut self, height: u32, r: u32, on: bool) {
        if height == 0 {
            let bits = match self {
                Part::Bits(b) => *b,
                _ => 0,
            };
            let bit = 1 << (r % 64);
            let bits = if on { bits | bit } else { bits & !bit };
            *self = if bits == 0 {
                Part::Empty
            } else {
                Part::Bits(bits)
            };
            return;
        }
        if let Part::Empty = self {
            if !on {
                return;
            }
            *self = Part::Node(Rc::new(NONE));
        }
        if let Part::Node(parts) = self {
            let parts = Rc::make_mut(parts);
            parts[child(height, r)].set(height - 1, r, on);
            if !on && parts.iter().all(|p| matches!(p, Part::Empty)) {
                *self = Part::Empty;
            }
        }
    }

    fn union(&self, other: &Part) -> Part {
        if self.same(other) {
            return self.clone();
        }
        match (self, other) {
            (Part::Empty, _) => other.clone(),
            (_, Part::Empty) => self.clone(),
            (Part::Bits(a), Part::Bits(b)) => Part::Bits(a | b),
            (Part::Node(a), Part::Node(b)) => {
                let both: [Part; FAN] = std::array::from_fn(|i| a[i].union(&b[i]));
                if both.iter().zip(a.iter()).all(|(x, y)| x.same(y)) {
                    self.clone()
                } else if both.iter().zip(b.iter()).all(|(x, y)| x.same(y)) {
                    other.clone()
                } else {
                    Part::Node(Rc::new(both))
                }
            }
            // The trees of one function have one height.
            _ => self.clone(),
        }
    }

    /// The first register of this part that `other` does not have.
    fn first_missing(&self, other: &Part, height: u32, base: u32) -> Option<Reg> {
        if self.same(other) {
            return None;
        }
        match self {
            Part::Empty => None,
            Part::Bits(b) => {
                let missing = match other {
                    Part::Bits(o) => b & !o,
                    _ => *b,
                };
                (missing != 0).then(|| Reg(base + missing.trailing_zeros()))
            }
            Part::Node(parts) => parts.iter().enumerate().find_map(|(i, p)| {
                let o = match other {
                    Part::Node(o) => &o[i],
                    _ => &Part::Empty,
                };
                p.first_missing(o, height - 1, base + ((i as u32) << shift(height)))
            }),
        }
    }

    /// The first register that both parts have.
    fn first_common(&self, other: &Part, height: u32, base: u32) -> Option<Reg> {
        match (self, other) {
            (Part::Bits(a), Part::Bits(b)) => {
                let both = a & b;
                (both != 0).then(|| Reg(base + both.trailing_zeros()))
            }
            (Part::Node(a), Part::Node(b)) => {
                a.iter().zip(b.iter()).enumerate().find_map(|(i, (a, b))| {
                    a.first_common(b, height - 1, base + ((i as u32) << shift(height)))
                })
            }
            _ => None,
        }
    }

    fn for_each(&self, height: u32, base: u32, f: &mut dyn FnMut(Reg)) {
        match self {
            Part::Empty => {}
            Part::Bits(b) => each_bit(*b, base, f),
            Part::Node(parts) => {
                for (i, p) in parts.iter().enumerate() {
                    p.for_each(height - 1, base + ((i as u32) << shift(height)), f);
                }
            }
        }
    }

    fn difference(&self, to: &Part, height: u32, base: u32, f: &mut dyn FnMut(Reg, bool)) {
        if self.same(to) {
            return;
        }
        if height == 0 {
            let bits = |p: &Part| match p {
                Part::Bits(b) => *b,
                _ => 0,
            };
            let new = bits(to);
            each_bit(bits(self) ^ new, base, &mut |r| {
                f(r, new >> (r.0 % 64) & 1 == 1);
            });
            return;
        }
        for i in 0..FAN {
            let part = |p: &Part| match p {
                Part::Node(parts) => parts[i].clone(),
                _ => Part::Empty,
            };
            part(self).difference(
                &part(to),
                height - 1,
                base + ((i as u32) << shift(height)),
                f,
            );
        }
    }
}

fn each_bit(mut bits: u64, base: u32, f: &mut dyn FnMut(Reg)) {
    while bits != 0 {
        f(Reg(base + bits.trailing_zeros()));
        bits &= bits - 1;
    }
}

#[inline]
const fn shift(height: u32) -> u32 {
    6 + 4 * (height - 1)
}

#[inline]
const fn child(height: u32, r: u32) -> usize {
    (r >> shift(height)) as usize % FAN
}

impl RegSet {
    /// The empty set, for registers below `registers`.
    pub(crate) fn new(registers: usize) -> RegSet {
        let mut height = 0;
        while (64usize << (4 * height)) < registers {
            height += 1;
        }
        RegSet {
            root: Part::Empty,
            height,
        }
    }

    pub(crate) fn has(&self, r: Reg) -> bool {
        let (mut p, mut height) = (&self.root, self.height);
        loop {
            match p {
                Part::Empty => return false,
                Part::Bits(b) => return b >> (r.0 % 64) & 1 == 1,
                Part::Node(parts) => {
                    p = &parts[child(height, r.0)];
                    height -= 1;
                }
            }
        }
    }

    pub(crate) fn insert(&mut self, r: Reg) {
        if !self.has(r) {
            self.root.set(self.height, r.0, true);
        }
    }

    pub(crate) fn remove(&mut self, r: Reg) {
        if self.has(r) {
            self.root.set(self.height, r.0, false);
        }
    }

    pub(crate) fn add_all(&mut self, other: &RegSet) {
        self.root = self.root.union(&other.root);
    }

    pub(crate) fn for_each(&self, f: &mut dyn FnMut(Reg)) {
        self.root.for_each(self.height, 0, f);
    }

    /// The first register that `other` does not have.
    pub(crate) fn first_missing(&self, other: &RegSet) -> Option<Reg> {
        self.root.first_missing(&other.root, self.height, 0)
    }

    /// The first register that both sets have.
    pub(crate) fn first_common(&self, other: &RegSet) -> Option<Reg> {
        self.root.first_common(&other.root, self.height, 0)
    }

    /// Calls `f` with each register that is in one of the two sets, and
    /// whether it is in `to`, in ascending order.
    pub(crate) fn difference(&self, to: &RegSet, f: &mut dyn FnMut(Reg, bool)) {
        self.root.difference(&to.root, self.height, 0, f);
    }

    /// The first register that is in one of the sets and not in the other,
    /// and whether it is in `to`. It looks at no part after that register.
    pub(crate) fn first_difference(&self, to: &RegSet) -> Option<(Reg, bool)> {
        let leaves = self.first_missing(to).map(|r| (r, false));
        let joins = to.first_missing(self).map(|r| (r, true));
        [leaves, joins].into_iter().flatten().min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::collections::BTreeSet;

    fn set(registers: usize, of: &BTreeSet<u32>) -> RegSet {
        let mut s = RegSet::new(registers);
        of.iter().for_each(|&r| s.insert(Reg(r)));
        s
    }

    fn list(s: &RegSet) -> Vec<u32> {
        let mut v = Vec::new();
        s.for_each(&mut |r| v.push(r.0));
        v
    }

    proptest! {
        #[test]
        fn a_tree_is_a_set(
            registers in prop_oneof![Just(64usize), Just(65), Just(1024), Just(1025), Just(40_000)],
            a in prop::collection::btree_set(0u32..40_000, 0..60),
            b in prop::collection::btree_set(0u32..40_000, 0..60),
        ) {
            let fit = |s: &BTreeSet<u32>| -> BTreeSet<u32> {
                s.iter().map(|r| r % registers as u32).collect()
            };
            let (a, b) = (fit(&a), fit(&b));
            let (mut x, y) = (set(registers, &a), set(registers, &b));
            prop_assert_eq!(list(&x), a.iter().copied().collect::<Vec<_>>());
            let mut changes = Vec::new();
            x.difference(&y, &mut |r, joins| changes.push((r.0, joins)));
            let want: Vec<(u32, bool)> =
                a.symmetric_difference(&b).map(|r| (*r, b.contains(r))).collect();
            prop_assert_eq!(x.first_difference(&y).map(|(r, j)| (r.0, j)), want.first().copied());
            prop_assert_eq!(changes, want);
            prop_assert_eq!(x.first_missing(&y).map(|r| r.0), a.difference(&b).next().copied());
            prop_assert_eq!(x.first_common(&y).map(|r| r.0), a.intersection(&b).next().copied());
            for r in &a {
                prop_assert!(x.has(Reg(*r)));
                prop_assert_eq!(y.has(Reg(*r)), b.contains(r));
            }
            let before = x.clone();
            x.add_all(&y);
            prop_assert_eq!(list(&x), a.union(&b).copied().collect::<Vec<_>>());
            prop_assert_eq!(list(&before), a.iter().copied().collect::<Vec<_>>());
            for r in a.union(&b) {
                x.remove(Reg(*r));
            }
            prop_assert!(list(&x).is_empty());
        }

        #[test]
        fn packed_sets_come_back(
            sets in prop::collection::vec(prop::collection::btree_set(0u32..300, 0..50), 0..40),
            grow in 0u32..300,
        ) {
            // Beside random sets, one that grows by a register at a time.
            let mut all = sets;
            all.extend((0..grow).map(|n| (0..n).collect()));
            let mut w = RegSetsWriter::new(&RegSet::new(300));
            for s in &all {
                w.push(&set(300, s));
            }
            let packed = w.finish();
            prop_assert_eq!(packed.len(), all.len());
            let mut bytes = Vec::new();
            packed.put(&mut bytes);
            let mut b = Bytes::new(&bytes);
            let mut back = RegSets::read(&mut b, all.len()).unwrap();
            prop_assert!(b.is_end());
            let mut members = Members::new(300);
            prop_assert_eq!(back.check(&mut members, |r| r.0 < 300), Ok(()));
            prop_assert_eq!(&back.full, &packed.full);
            prop_assert_eq!(&back, &packed);
            for (i, s) in all.iter().enumerate() {
                let want: Vec<Reg> = s.iter().map(|r| Reg(*r)).collect();
                prop_assert_eq!(back.to_vec(i), want);
            }
            prop_assert!(back.to_vec(all.len()).is_empty());
            // The walk gives the same sets, one after another.
            let (mut records, mut now, mut old) = (back.walk(), Vec::new(), Vec::new());
            let mut before = BTreeSet::new();
            members.clear();
            for (i, s) in all.iter().enumerate() {
                let record = records.next().unwrap().unwrap();
                apply(record, &mut now, &mut old);
                let changed = members.go(record);
                prop_assert_eq!(&now, &back.to_vec(i));
                prop_assert_eq!(members.len, s.len());
                prop_assert_eq!(changed, s.symmetric_difference(&before).count());
                let there = |r: &u32| members.since[*r as usize] == members.now;
                prop_assert!(s.iter().all(there));
                before.clone_from(s);
            }
            prop_assert_eq!(records.next(), Ok(None));
            // To read one set is to read a constant times its size.
            for (i, s) in all.iter().enumerate().step_by(5) {
                let k = back.full.partition_point(|&(n, _)| n as usize <= i) - 1;
                let (first, at) = back.full[k];
                let mut records = Records {
                    b: Bytes::new(&back.bytes[at as usize..]),
                    left: i + 1 - first as usize,
                    named: Vec::new(),
                };
                let mut read = 0;
                while let Some(Record::Full(n) | Record::Changed(n)) = records.next().unwrap() {
                    read += 1 + n.len();
                }
                prop_assert!(read <= 1 + 3 * s.len().max(FULL_AFTER), "{read} for {}", s.len());
            }
        }

        /// What passes the check is what the writer makes of the same sets.
        #[test]
        fn a_sequence_of_sets_has_one_form(
            records in prop::collection::vec(
                (any::<bool>(), prop::collection::btree_set(0u32..80, 0..12)),
                1..40,
            ),
            as_writer in any::<bool>(),
        ) {
            let (mut bytes, mut now) = (Vec::new(), BTreeSet::new());
            let (mut sets, mut full) = (Vec::new(), FullRecords::default());
            for (i, (mut whole, named)) in records.into_iter().enumerate() {
                let next: BTreeSet<u32> = now.symmetric_difference(&named).copied().collect();
                let place = full.next(i as u32, 0, named.len(), next.len());
                if as_writer {
                    whole = place;
                }
                let record = if whole { &next } else { &named };
                put_uint(&mut bytes, (record.len() as u64) << 1 | u64::from(whole));
                let mut after = 0;
                for r in record {
                    put_uint(&mut bytes, u64::from(r - after));
                    after = r + 1;
                }
                sets.push(next.clone());
                now = next;
            }
            let mut w = RegSetsWriter::new(&RegSet::new(80));
            sets.iter().for_each(|s| w.push(&set(80, s)));
            let packed = w.finish();
            let mut table = RegSets { bytes: bytes.into(), len: sets.len() as u32, full: Box::default() };
            let taken = table.check(&mut Members::new(80), |_| true).is_ok();
            prop_assert_eq!(taken, table == packed);
            prop_assert!(taken || !as_writer);
        }
    }

    #[test]
    fn many_sites_with_many_registers_stay_small() {
        // A list of calls: site n holds the n results before it.
        let n = 20_000u32;
        let mut s = RegSet::new(n as usize);
        let mut w = RegSetsWriter::new(&s);
        for r in 0..n {
            w.push(&s);
            s.insert(Reg(r));
        }
        let packed = w.finish();
        assert!(packed.packed_len() < 12 * n as usize);
        assert_eq!(packed.to_vec(n as usize - 1).len(), n as usize - 1);
    }

    /// Many registers stay in the set while others join and leave it, one or
    /// some at a time. The work for each set is counted, up to the next full
    /// record: it is the size of the set, but for what sorting takes.
    #[test]
    fn reading_a_set_does_not_go_through_it_for_each_change() {
        for n in [200, 600] {
            for each in [1, 3, 7] {
                // Those that change are the first ones, so that a change in
                // the set itself moves all that follow. They are few enough
                // to change several times between two full records.
                let mut now: BTreeSet<u32> = (n..2 * n).collect();
                let mut w = RegSetsWriter::new(&RegSet::new(2 * n as usize));
                let mut sets = Vec::new();
                while sets.len() < 2 || w.full.at.len() < 3 {
                    w.push(&set(2 * n as usize, &now));
                    sets.push(now.iter().map(|r| Reg(*r)).collect::<Vec<_>>());
                    let at = sets.len() as u32 * each;
                    for r in (at..at + each).map(|r| r * 7 % (n / 5)) {
                        if !now.remove(&r) {
                            now.insert(r);
                        }
                    }
                }
                let packed = w.finish();
                let mut out = Vec::new();
                for (i, want) in sets.iter().enumerate() {
                    WORK.set(0);
                    packed.get(i, &mut out);
                    let work = WORK.get();
                    assert_eq!(&out, want, "set {i} of {n}, changed by {each}");
                    let bound = 2 * want.len() * (2 + want.len().ilog2() as usize);
                    assert!(work <= bound, "{work} for {} registers", want.len());
                }
            }
        }
    }

    fn check(bytes: &[u8], len: u32, registers: u32) -> Result<(), Malformed> {
        let mut table = RegSets {
            bytes: bytes.into(),
            len,
            full: Box::default(),
        };
        let mut members = Members::new(registers as usize);
        table.check(&mut members, |r| r.0 < registers)
    }

    #[test]
    fn a_register_that_is_not_allowed_is_refused() {
        // One full set of the registers 0 and 5.
        let bytes = [2 << 1 | 1, 0, 4];
        assert_eq!(check(&bytes, 1, 6), Ok(()));
        let refused = Malformed::BadCase {
            what: "register of a map",
            found: 5,
        };
        assert_eq!(check(&bytes, 1, 5), Err(refused));
        // More bytes than sets.
        assert_eq!(check(&bytes, 0, 6), Err(Malformed::ListLength));
        // More registers than bytes.
        let much = Malformed::Count { count: 3 };
        assert_eq!(check(&[3 << 1 | 1, 0, 4], 1, 6), Err(much));
    }

    #[test]
    fn a_full_record_stands_where_the_writer_puts_one() {
        let refused = |found| {
            Err(Malformed::BadCase {
                what: "record of a map",
                found,
            })
        };
        // The first set cannot be a change.
        assert_eq!(check(&[0], 1, 1), refused(0));
        assert_eq!(check(&[1], 1, 1), Ok(()));
        // Changes without registers: the record after 31 of them is full.
        let mut bytes = vec![1];
        bytes.extend([0; 31]);
        assert_eq!(check(&bytes, 32, 1), Ok(()));
        bytes.push(1);
        assert_eq!(check(&bytes, 33, 1), Ok(()));
        bytes[32] = 0;
        assert_eq!(check(&bytes, 33, 1), refused(0));
        // And none stands before.
        assert_eq!(check(&[1, 1], 2, 1), refused(1));
    }

    #[test]
    fn a_new_count_of_sets_begins_when_the_numbers_run_out() {
        let mut m = Members::new(2);
        m.now = u32::MAX - 1;
        assert_eq!(m.go(Record::Full(&[Reg(0)])), 1);
        assert_eq!(m.now, u32::MAX);
        m.clear();
        assert_eq!((m.now, m.len), (1, 0));
        assert_eq!(m.go(Record::Changed(&[Reg(0), Reg(1)])), 2);
        assert_eq!(m.go(Record::Full(&[Reg(1)])), 1);
    }
}
