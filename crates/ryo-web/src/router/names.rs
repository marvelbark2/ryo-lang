//! The names of the program, hashed: which child of a node a literal leads to,
//! and which tree belongs to a host.
//!
//! One open table holds all of them, half empty at least, so a look costs one
//! cache line as a rule, whatever the number of names. It is filled in the
//! order of the nodes and the names, so equal plans make equal tables.
//!
//! The hash has no secret. Only the program's names are stored, so no client
//! can fill a chain; what a client can choose is to look at the longest one
//! that the program made itself. A hash that is equal decides nothing: the
//! texts are compared.

/// The parent under which hosts stand. No node has this number.
pub(super) const HOSTS: u32 = u32::MAX;

const EMPTY: u32 = u32::MAX;

/// An odd number without a pattern in its bits: 2^64 divided by the golden
/// ratio.
const ODD: u64 = 0x9e37_79b9_7f4a_7c15;

#[derive(Clone, Copy)]
struct Slot {
    hash: u64,
    parent: u32,
    /// [`EMPTY`] if the slot is.
    child: u32,
    at: usize,
    len: usize,
}

pub(super) struct Names {
    /// A power of two of them.
    slots: Box<[Slot]>,
    /// All names, one after the other.
    text: Box<str>,
}

/// A name to be stored.
pub(super) struct Name<'n> {
    pub parent: u32,
    pub text: &'n str,
    /// [`hash`] of it, or [`hash_host`] if it is a host.
    pub hash: u64,
    pub child: u32,
}

impl Names {
    /// Of names that differ in the parent or in the text.
    pub fn new(names: &[Name<'_>]) -> Names {
        let empty = Slot {
            hash: 0,
            parent: 0,
            child: EMPTY,
            at: 0,
            len: 0,
        };
        let mut slots = vec![empty; (names.len() * 2).next_power_of_two().max(2)];
        let mut text = String::new();
        for name in names {
            let mut at = first(name.parent, name.hash, slots.len());
            while slots[at].child != EMPTY {
                at = (at + 1) % slots.len();
            }
            slots[at] = Slot {
                hash: name.hash,
                parent: name.parent,
                child: name.child,
                at: text.len(),
                len: name.text.len(),
            };
            text.push_str(name.text);
        }
        Names {
            slots: slots.into(),
            text: text.into(),
        }
    }

    /// The child of `parent` whose name has this hash and `is` it.
    #[inline]
    pub fn get(&self, parent: u32, hash: u64, is: impl Fn(&[u8]) -> bool) -> Option<u32> {
        let mut at = first(parent, hash, self.slots.len());
        loop {
            let slot = &self.slots[at];
            if slot.child == EMPTY {
                return None;
            }
            if slot.hash == hash
                && slot.parent == parent
                && is(&self.text.as_bytes()[slot.at..slot.at + slot.len])
            {
                return Some(slot.child);
            }
            at = (at + 1) & (self.slots.len() - 1);
        }
    }
}

/// Where the search for a name begins, in a table of `len` slots.
#[inline]
fn first(parent: u32, hash: u64, len: usize) -> usize {
    let mixed = hash.wrapping_add(u64::from(parent).wrapping_mul(ODD));
    // The high bits are those that depend on all of `mixed`.
    ((mixed ^ (mixed >> 32)).wrapping_mul(ODD) >> 32) as usize & (len - 1)
}

#[inline]
pub(super) fn mix(hash: u64, word: u64) -> u64 {
    let product = u128::from(hash ^ word ^ ODD) * u128::from(0xd6e8_feb8_6659_fd93_u64);
    product as u64 ^ (product >> 64) as u64
}

/// The hash of `text[start..end]`, which depends on nothing around it.
///
/// It takes eight bytes at a time. The last ones, at most eight, are taken as
/// the word that ends where they do, with what is before them shifted out; so
/// a short segment inside a path costs one load. `end` is at least `start` and
/// at most the length of the text.
#[inline]
pub(super) fn hash(text: &[u8], start: usize, end: usize) -> u64 {
    let mut hash = (end - start) as u64;
    let mut at = start;
    while end - at > 8 {
        let bytes = text[at..].first_chunk::<8>();
        hash = mix(hash, bytes.map_or(0, |b| u64::from_le_bytes(*b)));
        at += 8;
    }
    let left = end - at;
    let last = match text[..end].last_chunk::<8>() {
        Some(_) if left == 0 => 0,
        Some(bytes) => u64::from_le_bytes(*bytes) >> (64 - 8 * left),
        None => word(&text[at..end]),
    };
    mix(hash, last)
}

/// The hash of a host, the same whatever the case of its letters. It is not
/// [`hash`] of the same text.
pub(super) fn hash_host(host: &str) -> u64 {
    let mut hash = host.len() as u64;
    for bytes in host.as_bytes().chunks(8) {
        let lower = word(bytes).to_le_bytes().map(|b| b.to_ascii_lowercase());
        hash = mix(hash, u64::from_le_bytes(lower));
    }
    hash
}

/// At most eight bytes as a number, the first the lowest.
#[inline]
fn word(bytes: &[u8]) -> u64 {
    let last = bytes.iter().rev();
    last.fold(0, |word, b| (word << 8) | u64::from(*b))
}
