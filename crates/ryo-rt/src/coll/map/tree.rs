//! The order index of a large map: a B+-tree of the entries' numbers in
//! ascending key order, whose nodes lie in one array and name each other by
//! position.
//!
//! The tree knows no key. Beside each entry's number it keeps the key's
//! image ([`super::super::key::Key::image`]), a number that never orders
//! against the key, and asks its caller only to compare two keys whose
//! images are equal.
//!
//! A leaf that loses its last entry leaves the tree; nodes are not merged
//! before that. So every leaf holds an entry, and a step of an iteration
//! reads at most one more node. Sparse leaves can use up the nodes before
//! the entries: the map then packs its tree anew
//! ([`Tree::has_room`]), which no more than a constant number of steps for
//! each update pays for.

use core::cmp::Ordering;

/// Entries of a leaf, and children of an inner node: 15, so that a node has
/// 256 bytes and splits into two of eight.
const FAN: usize = 15;
/// How full [`Tree::pack`] fills a node: with room for a few entries more,
/// so that the first ones added do not each split a leaf.
const FILL: usize = 12;
/// The most levels a tree has. One packed for the largest map has nine.
const LEVELS: usize = 12;

/// A node. In a leaf, `ids` are the entries' numbers; in an inner node,
/// `kids` are its children and `ids` and `images` those of the first entry
/// below each. An unused node has the length zero.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub(super) struct Node {
    images: [u64; FAN],
    ids: [u32; FAN],
    kids: [u32; FAN],
    len: u32,
    /// The next leaf's position plus one, or zero; of an unused node, the
    /// next unused one's.
    next: u32,
    /// The leaf before, likewise.
    prev: u32,
    _pad: u32,
}

const _: () = assert!(size_of::<Node>() == 256 && align_of::<Node>() == 8);

/// Where the tree begins and which nodes are free. All zero is an empty
/// tree with every node unused.
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub(super) struct Meta {
    root: u32,
    /// The number of levels; zero for an empty tree.
    height: u32,
    /// The first leaf's position plus one, or zero.
    first: u32,
    /// The first of the nodes given back, plus one, or zero.
    free: u32,
    /// How many were given back.
    freed: u32,
    /// How many nodes were ever in use: those from here on are zero.
    used: u32,
}

const _: () = assert!(size_of::<Meta>() == 24);

/// How many nodes a map with room for `cap` entries has: more than a packed
/// tree of as many needs, by a share of `cap` and by what one insertion can
/// take.
pub(super) const fn nodes(cap: usize) -> usize {
    cap / 9 + cap / 90 + 5
}

/// The way from the root to an entry, or to the place where it would be.
#[derive(Clone, Copy, Debug)]
pub(super) struct Path {
    nodes: [u32; LEVELS],
    at: [u8; LEVELS],
    height: u8,
    /// Whether the entry is there.
    pub(super) found: bool,
}

/// The tree of a map, read.
#[derive(Clone, Copy)]
pub(super) struct TreeRef<'t> {
    pub(super) meta: &'t Meta,
    pub(super) nodes: &'t [Node],
}

/// The tree of a map held once.
pub(super) struct Tree<'t> {
    pub(super) meta: &'t mut Meta,
    pub(super) nodes: &'t mut [Node],
}

impl Node {
    fn push(&mut self, image: u64, id: u32, kid: u32) {
        let n = self.len as usize;
        (self.images[n], self.ids[n], self.kids[n]) = (image, id, kid);
        self.len += 1;
    }

    /// Puts an item at `at`, moving those from there on up. There is room.
    fn open(&mut self, at: usize, image: u64, id: u32, kid: u32) {
        let n = self.len as usize;
        self.images.copy_within(at..n, at + 1);
        self.ids.copy_within(at..n, at + 1);
        self.kids.copy_within(at..n, at + 1);
        (self.images[at], self.ids[at], self.kids[at]) = (image, id, kid);
        self.len += 1;
    }

    /// Takes the item at `at` out.
    fn close(&mut self, at: usize) {
        let n = self.len as usize;
        self.images.copy_within(at + 1..n, at);
        self.ids.copy_within(at + 1..n, at);
        self.kids.copy_within(at + 1..n, at);
        self.len -= 1;
    }

    /// The first place whose key is not below the key sought, and whether
    /// it has that key. `order` compares the key sought with an entry's.
    #[inline]
    fn seek<E>(
        &self,
        image: u64,
        order: &mut impl FnMut(u32) -> Result<Ordering, E>,
    ) -> Result<(usize, bool), E> {
        let images = &self.images[..self.len as usize];
        let mut lo = images.partition_point(|&x| x < image);
        let mut hi = lo + images[lo..].partition_point(|&x| x == image);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            match order(self.ids[mid])? {
                Ordering::Equal => return Ok((mid, true)),
                Ordering::Greater => lo = mid + 1,
                Ordering::Less => hi = mid,
            }
        }
        Ok((lo, false))
    }
}

impl<'t> TreeRef<'t> {
    /// The way to the key with this image that `order` compares with an
    /// entry's.
    pub(super) fn descend<E>(
        self,
        image: u64,
        mut order: impl FnMut(u32) -> Result<Ordering, E>,
    ) -> Result<Path, E> {
        let mut path = Path {
            nodes: [0; LEVELS],
            at: [0; LEVELS],
            height: self.meta.height as u8,
            found: false,
        };
        let mut n = self.meta.root;
        for level in 0..self.meta.height as usize {
            let node = &self.nodes[n as usize];
            let (at, found) = node.seek(image, &mut order)?;
            // In an inner node: the last child that does not begin after
            // the key, or the first.
            let leaf = level + 1 == self.meta.height as usize;
            let at = if leaf || found {
                at
            } else {
                at.saturating_sub(1)
            };
            (path.nodes[level], path.at[level]) = (n, at as u8);
            if leaf {
                path.found = found;
            } else {
                n = node.kids[at];
            }
        }
        Ok(path)
    }

    /// The way to the place after the last entry.
    pub(super) fn end(self) -> Path {
        let mut path = Path {
            nodes: [0; LEVELS],
            at: [0; LEVELS],
            height: self.meta.height as u8,
            found: false,
        };
        let mut n = self.meta.root;
        for level in 0..self.meta.height as usize {
            let node = &self.nodes[n as usize];
            let leaf = level + 1 == self.meta.height as usize;
            let at = node.len - u32::from(!leaf);
            (path.nodes[level], path.at[level]) = (n, at as u8);
            if !leaf {
                n = node.kids[at as usize];
            }
        }
        path
    }

    /// The entry at a position of an iteration, moving the position to the
    /// next: `None` past the last entry, and for a position that is none.
    /// `[0, 0]` is before the first entry; otherwise the first word is a
    /// leaf's position plus one, and the second a place in it.
    #[inline]
    pub(super) fn step(self, at: &mut [u64; 2]) -> Option<u32> {
        let (leaf, place) = match *at {
            [0, 0] => (u64::from(self.meta.first), 0),
            [leaf, place] => (leaf, place),
        };
        let n = usize::try_from(leaf.checked_sub(1)?).ok()?;
        let node = self.nodes.get(n)?;
        if place >= u64::from(node.len) {
            return None;
        }
        let id = *node.ids.get(place as usize)?;
        *at = if place + 1 < u64::from(node.len) {
            [leaf, place + 1]
        } else if node.next != 0 {
            [u64::from(node.next), 0]
        } else {
            // No leaf has this position.
            [u64::MAX, 0]
        };
        Some(id)
    }

    /// Every entry in order, with its key's image.
    pub(super) fn walk(self) -> impl Iterator<Item = (u64, u32)> + 't {
        let nodes = self.nodes;
        let first = self.meta.first;
        let leaves =
            core::iter::successors((first != 0).then(|| &nodes[first as usize - 1]), move |n| {
                (n.next != 0).then(|| &nodes[n.next as usize - 1])
            });
        leaves.flat_map(|n| {
            let len = n.len as usize;
            n.images[..len]
                .iter()
                .copied()
                .zip(n.ids[..len].iter().copied())
        })
    }

    /// The number of nodes in use.
    pub(super) fn in_use(self) -> usize {
        (self.meta.used - self.meta.freed) as usize
    }

    /// Whether one more entry can be added wherever it falls: a node for
    /// each level and one for a new root.
    pub(super) fn has_room(self) -> bool {
        let height = self.meta.height as usize;
        height < LEVELS && self.nodes.len() - self.in_use() > height
    }

    /// Checks the tree's own rules, for tests: `len` entries, each of the
    /// numbers below `len` once; every node's items below its parent's next;
    /// the first entry of each child named beside it; every leaf linked in
    /// order; and every node either in the tree or free.
    pub(super) fn check(self, len: usize) -> Result<(), String> {
        let fail = |what: String| Err(what);
        let height = self.meta.height as usize;
        if height == 0 {
            return if len == 0 {
                Ok(())
            } else {
                fail(format!("an empty tree for {len} entries"))
            };
        }
        // Level by level, each node with what its parent says of it.
        let mut level = vec![(self.meta.root, None::<(u64, u32)>)];
        let mut seen = 0;
        for h in 1..=height {
            let mut below = Vec::new();
            for &(n, said) in &level {
                let Some(node) = self.nodes.get(n as usize) else {
                    return fail(format!("no node {n}"));
                };
                let k = node.len as usize;
                if k == 0 || k > FAN {
                    return fail(format!("node {n} has {k} items"));
                }
                if said.is_some_and(|s| s != (node.images[0], node.ids[0])) {
                    return fail(format!("the parent of node {n} names another first entry"));
                }
                if !node.images[..k].is_sorted() {
                    return fail(format!("the images of node {n} do not ascend"));
                }
                seen += 1;
                if h < height {
                    below.extend(
                        (0..k).map(|i| (node.kids[i], Some((node.images[i], node.ids[i])))),
                    );
                }
            }
            if h == height {
                let mut before = 0;
                for (i, &(n, _)) in level.iter().enumerate() {
                    let node = &self.nodes[n as usize];
                    let after = level.get(i + 1).map_or(0, |l| l.0 + 1);
                    if (node.prev, node.next) != (before, after) {
                        return fail(format!("leaf {n} is not linked to its neighbours"));
                    }
                    before = n + 1;
                }
                if self.meta.first != level[0].0 + 1 {
                    return fail("the first leaf is another".to_owned());
                }
            } else {
                level = below;
            }
        }
        if seen != self.in_use() {
            return fail(format!(
                "{seen} nodes in the tree, {} in use",
                self.in_use()
            ));
        }
        let mut free = 0;
        let mut n = self.meta.free;
        while n != 0 && free <= self.nodes.len() {
            let node = &self.nodes[n as usize - 1];
            if node.len != 0 {
                return fail(format!("the free node {} has items", n - 1));
            }
            free += 1;
            n = node.next;
        }
        if free != self.meta.freed as usize {
            return fail(format!("{free} free nodes of {}", self.meta.freed));
        }
        let mut ids: Vec<u32> = self.walk().map(|(_, id)| id).collect();
        ids.sort_unstable();
        if !ids.iter().copied().eq(0..len as u32) {
            return fail(format!("the tree does not hold {len} entries once each"));
        }
        Ok(())
    }
}

impl Tree<'_> {
    /// A node out of use, empty.
    fn take(&mut self) -> u32 {
        let n = match self.meta.free {
            0 => {
                self.meta.used += 1;
                self.meta.used - 1
            }
            n => {
                self.meta.free = self.nodes[n as usize - 1].next;
                self.meta.freed -= 1;
                n - 1
            }
        };
        let node = &mut self.nodes[n as usize];
        (node.len, node.next, node.prev) = (0, 0, 0);
        n
    }

    /// Puts an empty node out of use.
    fn give(&mut self, n: u32) {
        self.nodes[n as usize].next = self.meta.free;
        self.meta.free = n + 1;
        self.meta.freed += 1;
    }

    /// Adds an entry where `path` leads. The tree has room
    /// ([`TreeRef::has_room`]).
    pub(super) fn insert(&mut self, path: &Path, image: u64, id: u32) {
        let Some(bottom) = (path.height as usize).checked_sub(1) else {
            let n = self.take();
            self.nodes[n as usize].push(image, id, 0);
            (self.meta.root, self.meta.first, self.meta.height) = (n, n + 1, 1);
            return;
        };
        if path.at[bottom] == 0 {
            self.rename_first(path, bottom, image, id);
        }
        // A last leaf that is full and gets one more at its end stays full:
        // keys that come in ascending order fill every node.
        let at_end =
            path.at[bottom] as usize == FAN && self.nodes[path.nodes[bottom] as usize].next == 0;
        let (mut image, mut id, mut kid) = (image, id, 0);
        for level in (0..=bottom).rev() {
            let n = path.nodes[level];
            let at = path.at[level] as usize + usize::from(level != bottom);
            if (self.nodes[n as usize].len as usize) < FAN {
                self.nodes[n as usize].open(at, image, id, kid);
                return;
            }
            let cut = if at_end && at == FAN {
                FAN
            } else if at < FAN.div_ceil(2) {
                FAN / 2
            } else {
                FAN.div_ceil(2)
            };
            let right = self.split(n, cut, level == bottom);
            if at < cut || (at == cut && cut == FAN / 2) {
                self.nodes[n as usize].open(at, image, id, kid);
            } else {
                self.nodes[right as usize].open(at - cut, image, id, kid);
            }
            let first = &self.nodes[right as usize];
            (image, id, kid) = (first.images[0], first.ids[0], right);
        }
        let old = self.meta.root;
        let root = self.take();
        let first = self.nodes[old as usize];
        let node = &mut self.nodes[root as usize];
        node.push(first.images[0], first.ids[0], old);
        node.push(image, id, kid);
        self.meta.root = root;
        self.meta.height += 1;
    }

    /// Moves the items of node `n` from `cut` on to a new node, the next
    /// leaf after `n` if they are leaves.
    fn split(&mut self, n: u32, cut: usize, leaf: bool) -> u32 {
        let right = self.take();
        let from = self.nodes[n as usize];
        let to = &mut self.nodes[right as usize];
        let moved = FAN - cut;
        to.images[..moved].copy_from_slice(&from.images[cut..]);
        to.ids[..moved].copy_from_slice(&from.ids[cut..]);
        to.kids[..moved].copy_from_slice(&from.kids[cut..]);
        to.len = moved as u32;
        self.nodes[n as usize].len = cut as u32;
        if leaf {
            let to = &mut self.nodes[right as usize];
            (to.prev, to.next) = (n + 1, from.next);
            if from.next != 0 {
                self.nodes[from.next as usize - 1].prev = right + 1;
            }
            self.nodes[n as usize].next = right + 1;
        }
        right
    }

    /// The first entry below the node of `path` at `level` is another now:
    /// says so in the nodes above that name it.
    fn rename_first(&mut self, path: &Path, level: usize, image: u64, id: u32) {
        for above in (0..level).rev() {
            let at = path.at[above] as usize;
            let node = &mut self.nodes[path.nodes[above] as usize];
            (node.images[at], node.ids[at]) = (image, id);
            if at != 0 {
                break;
            }
        }
    }

    /// Gives the entry that `path` found the number `id`. Every path stays
    /// good.
    pub(super) fn renumber(&mut self, path: &Path, id: u32) {
        let bottom = path.height as usize - 1;
        let at = path.at[bottom] as usize;
        let leaf = &mut self.nodes[path.nodes[bottom] as usize];
        leaf.ids[at] = id;
        let image = leaf.images[at];
        if at == 0 {
            self.rename_first(path, bottom, image, id);
        }
    }

    /// Takes out the entry that `path` found.
    pub(super) fn remove(&mut self, path: &Path) {
        let bottom = path.height as usize - 1;
        for level in (0..=bottom).rev() {
            let n = path.nodes[level];
            let at = path.at[level] as usize;
            let node = &mut self.nodes[n as usize];
            node.close(at);
            if node.len > 0 {
                if at == 0 {
                    let (image, id) = (node.images[0], node.ids[0]);
                    self.rename_first(path, level, image, id);
                }
                break;
            }
            // An empty node leaves the tree, and its parent loses a child.
            if level == bottom {
                let (prev, next) = (node.prev, node.next);
                match prev {
                    0 => self.meta.first = next,
                    p => self.nodes[p as usize - 1].next = next,
                }
                if next != 0 {
                    self.nodes[next as usize - 1].prev = prev;
                }
            }
            self.give(n);
            if level == 0 {
                (self.meta.root, self.meta.height) = (0, 0);
                return;
            }
        }
        // A root with one child is not needed.
        while self.meta.height > 1 && self.nodes[self.meta.root as usize].len == 1 {
            let root = self.meta.root;
            let node = &mut self.nodes[root as usize];
            self.meta.root = node.kids[0];
            node.len = 0;
            self.give(root);
            self.meta.height -= 1;
        }
    }

    /// Builds the tree of these entries, given in ascending key order with
    /// their images. The tree is empty and its nodes unused.
    pub(super) fn pack(&mut self, entries: impl Iterator<Item = (u64, u32)>) {
        debug_assert_eq!(self.meta.used, 0);
        // The nodes of one level are taken one after another.
        let mut start = 0;
        let mut last = None;
        for (image, id) in entries {
            let n = match last {
                Some(n) if (self.nodes[n as usize].len as usize) < FILL => n,
                _ => {
                    let n = self.take();
                    if let Some(before) = last {
                        self.nodes[before as usize].next = n + 1;
                        self.nodes[n as usize].prev = before + 1;
                    }
                    last = Some(n);
                    n
                }
            };
            self.nodes[n as usize].push(image, id, 0);
        }
        if last.is_none() {
            return;
        }
        (self.meta.first, self.meta.height) = (1, 1);
        while self.meta.used - start > 1 {
            let kids = start..self.meta.used;
            start = self.meta.used;
            for kid in kids {
                let child = self.nodes[kid as usize];
                let n = if (self.meta.used > start)
                    && (self.nodes[self.meta.used as usize - 1].len as usize) < FILL
                {
                    self.meta.used - 1
                } else {
                    self.take()
                };
                self.nodes[n as usize].push(child.images[0], child.ids[0], kid);
            }
            self.meta.height += 1;
        }
        self.meta.root = start;
    }
}
