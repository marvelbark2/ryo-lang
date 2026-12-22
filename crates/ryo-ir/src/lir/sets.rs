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
//! last one reach the size of the set (and 32 at least). Two bounds follow:
//! the whole table takes no more than a constant times what changed, and
//! reading one set reads no more than a constant times its size. That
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

/// Applies one record to `set`, which is in ascending order.
fn apply(b: &mut Bytes<'_>, set: &mut Vec<Reg>, named: &mut Vec<Reg>) -> Result<(), Malformed> {
    let head = b.uint()?;
    let n = usize::try_from(head >> 1).map_err(|_| Malformed::TooLarge)?;
    if n > b.left() {
        return Err(Malformed::Count { count: head >> 1 });
    }
    if head & 1 == 1 {
        set.clear();
    }
    named.clear();
    let mut at = 0u64;
    for i in 0..n {
        at = at
            .checked_add(b.uint()?)
            .and_then(|x| x.checked_add(u64::from(i > 0)))
            .ok_or(Malformed::TooLarge)?;
        named.push(Reg(u32::try_from(at).map_err(|_| Malformed::TooLarge)?));
    }
    if set.is_empty() {
        set.extend_from_slice(named);
        return Ok(());
    }
    if named.len() <= 4 {
        for &r in &*named {
            match set.binary_search(&r) {
                Ok(i) => {
                    set.remove(i);
                }
                Err(i) => set.insert(i, r),
            }
        }
        return Ok(());
    }
    // Two ascending lists: what is in one of them only.
    let old = std::mem::take(set);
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
    Ok(())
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
    /// there; nothing if there is no such set. It allocates only if `out`
    /// has too little room, and for a list of the registers of one record.
    pub fn get(&self, i: usize, out: &mut Vec<Reg>) {
        out.clear();
        if i >= self.len() {
            return;
        }
        let k = self.full.partition_point(|&(n, _)| n as usize <= i);
        let Some(&(first, at)) = k.checked_sub(1).and_then(|k| self.full.get(k)) else {
            return;
        };
        let mut b = Bytes::new(self.bytes.get(at as usize..).unwrap_or(&[]));
        let mut named = Vec::new();
        for _ in first as usize..=i {
            if apply(&mut b, out, &mut named).is_err() {
                return;
            }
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

    /// Reads `len` sets, every register of which passes `allowed`.
    pub(crate) fn read(
        b: &mut Bytes<'_>,
        len: usize,
        mut allowed: impl FnMut(Reg) -> bool,
    ) -> Result<RegSets, Malformed> {
        let n = b.count()?;
        let bytes = b.take(n)?;
        let mut r = Bytes::new(bytes);
        let mut full = Vec::new();
        for i in 0..len {
            let at = r.at();
            let head = r.uint()?;
            if head & 1 == 1 {
                full.push((i as u32, at as u32));
            } else if i == 0 {
                return Err(Malformed::BadCase {
                    what: "first set of registers",
                    found: head,
                });
            }
            let mut reg = 0u64;
            let mut first = true;
            for _ in 0..head >> 1 {
                reg = reg
                    .checked_add(r.uint()?)
                    .and_then(|x| x.checked_add(u64::from(!first)))
                    .ok_or(Malformed::TooLarge)?;
                first = false;
                let reg = u32::try_from(reg).map_err(|_| Malformed::TooLarge)?;
                if !allowed(Reg(reg)) {
                    return Err(Malformed::BadCase {
                        what: "register of a map",
                        found: u64::from(reg),
                    });
                }
            }
        }
        if !r.is_end() {
            return Err(Malformed::ListLength);
        }
        Ok(RegSets {
            bytes: bytes.into(),
            len: len as u32,
            full: full.into(),
        })
    }
}

/// The least number of records and registers between two full records.
const FULL_AFTER: usize = 32;

/// Packs sets one after another.
pub(crate) struct RegSetsWriter {
    bytes: Vec<u8>,
    len: u32,
    full: Vec<(u32, u32)>,
    last: RegSet,
    last_len: usize,
    since_full: usize,
    named: Vec<Reg>,
}

impl RegSetsWriter {
    pub(crate) fn new(empty: &RegSet) -> RegSetsWriter {
        RegSetsWriter {
            bytes: Vec::new(),
            len: 0,
            full: Vec::new(),
            last: empty.clone(),
            last_len: 0,
            since_full: 0,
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
        self.since_full += 1 + self.named.len();
        let full = self.len == 0 || self.since_full >= self.last_len.max(FULL_AFTER);
        if full {
            self.full.push((self.len, self.bytes.len() as u32));
            self.since_full = 0;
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
            full: self.full.into(),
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

    fn equal(&self, other: &Part) -> bool {
        self.same(other)
            || match (self, other) {
                (Part::Node(a), Part::Node(b)) => a.iter().zip(b.iter()).all(|(a, b)| a.equal(b)),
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

    /// Calls `f` with each register that is in one of the two sets, and
    /// whether it is in `to`, in ascending order.
    pub(crate) fn difference(&self, to: &RegSet, f: &mut dyn FnMut(Reg, bool)) {
        self.root.difference(&to.root, self.height, 0, f);
    }

    /// The first register that is in one of the sets and not in the other.
    pub(crate) fn first_difference(&self, to: &RegSet) -> Option<(Reg, bool)> {
        let mut first = None;
        if !self.root.equal(&to.root) {
            self.difference(to, &mut |r, joins| {
                first.get_or_insert((r, joins));
            });
        }
        first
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
            let back = RegSets::read(&mut b, all.len(), |r| r.0 < 300).unwrap();
            prop_assert!(b.is_end());
            prop_assert_eq!(&back, &packed);
            for (i, s) in all.iter().enumerate() {
                let want: Vec<Reg> = s.iter().map(|r| Reg(*r)).collect();
                prop_assert_eq!(back.to_vec(i), want);
            }
            prop_assert!(back.to_vec(all.len()).is_empty());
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

    #[test]
    fn a_register_that_is_not_allowed_is_refused() {
        // One full set of the registers 0 and 5.
        let bytes = [3, 5, 0, 4];
        assert!(RegSets::read(&mut Bytes::new(&bytes), 1, |r| r.0 < 6).is_ok());
        assert!(RegSets::read(&mut Bytes::new(&bytes), 1, |r| r.0 < 5).is_err());
        // The first set cannot be a change.
        assert!(RegSets::read(&mut Bytes::new(&[1, 0]), 1, |_| true).is_err());
        // More bytes than sets.
        assert!(RegSets::read(&mut Bytes::new(&bytes), 0, |_| true).is_err());
    }
}
