//! Interned strings.

use std::fmt;
use std::hash::Hasher as _;
use std::num::NonZeroU32;

/// An interned string: a 4-byte handle that an [`Interner`] resolves.
///
/// **Why.** The checker compares, hashes and stores names constantly; a
/// `Symbol` does each in one machine word, and two symbols from one interner
/// are equal exactly when their strings are. `Option<Symbol>` is 4 bytes.
///
/// A symbol means something only to the interner that made it. Symbols are
/// deliberately not ordered: their order would be the order of interning,
/// not of the strings, and sorting by it would make output depend on the
/// order in which names were first met. Sort by the resolved string.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Symbol(NonZeroU32);

impl Symbol {
    /// The symbol's number: 0 for the first string interned, 1 for the next,
    /// and so on, for indexing side tables.
    #[inline]
    #[must_use]
    pub const fn index(self) -> usize {
        (self.0.get() - 1) as usize
    }
}

impl fmt::Debug for Symbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Symbol({})", self.index())
    }
}

/// Maps strings to [`Symbol`]s and back.
///
/// **Representation.** Every distinct string is stored once, end to end, in
/// one buffer; `ends[i]` is where string `i` ends. Lookup is an
/// open-addressing table of symbol numbers with linear probing, kept at most
/// half full, with each string's hash stored beside it so that probing
/// compares hashes before bytes and growing never rehashes a string.
/// Interning a new string appends to the buffer and costs amortised O(len);
/// interning a known string or [`Interner::get`] costs one hash of the bytes
/// and, almost always, one comparison; [`Interner::resolve`] is two array
/// reads. Memory is the bytes plus 16 bytes per string, with no allocation
/// per string.
///
/// The hash is `FxHasher` (`rustc-hash`), which is fast and adequate for
/// identifiers; the interner is not meant to face strings chosen to collide.
///
/// The interner is `Send` and `Sync`: resolving needs `&self`, interning
/// `&mut self`. A caller that interns from several threads wraps it in a lock.
#[derive(Clone, Default)]
pub struct Interner {
    buf: String,
    ends: Vec<u32>,
    hashes: Vec<u32>,
    /// Symbol numbers (`index + 1`), 0 for an empty slot; length is 0 or a
    /// power of two.
    table: Vec<u32>,
}

impl Interner {
    /// An empty interner.
    #[must_use]
    pub fn new() -> Interner {
        Interner::default()
    }

    /// An empty interner with room for `strings` strings of `bytes` bytes in
    /// all before it reallocates.
    #[must_use]
    pub fn with_capacity(strings: usize, bytes: usize) -> Interner {
        let mut interner = Interner {
            buf: String::with_capacity(bytes),
            ends: Vec::with_capacity(strings),
            hashes: Vec::with_capacity(strings),
            table: Vec::new(),
        };
        if strings > 0 {
            interner.rebuild(slots_for(strings));
        }
        interner
    }

    /// The symbol of `s`, interning it if it is new.
    ///
    /// # Panics
    ///
    /// If the interner would hold more than `u32::MAX - 1` strings or more
    /// than `u32::MAX` bytes of them.
    pub fn intern(&mut self, s: &str) -> Symbol {
        let hash = hash(s);
        if let Some(symbol) = self.find(s, hash) {
            return symbol;
        }
        if (self.ends.len() + 1) * 2 > self.table.len() {
            self.rebuild(slots_for(self.ends.len() + 1));
        }
        let end = self.buf.len() + s.len();
        let end = u32::try_from(end).expect("Interner: more than u32::MAX bytes interned");
        let number = u32::try_from(self.ends.len() + 1)
            .ok()
            .filter(|&n| n < u32::MAX)
            .expect("Interner: too many strings");
        self.buf.push_str(s);
        self.ends.push(end);
        self.hashes.push(hash);
        let mask = self.table.len() - 1;
        let mut slot = hash as usize & mask;
        while self.table[slot] != 0 {
            slot = (slot + 1) & mask;
        }
        self.table[slot] = number;
        Symbol(NonZeroU32::new(number).expect("symbol numbers start at 1"))
    }

    /// The symbol of `s`, if it has been interned.
    #[must_use]
    pub fn get(&self, s: &str) -> Option<Symbol> {
        self.find(s, hash(s))
    }

    /// The string of `symbol`.
    ///
    /// # Panics
    ///
    /// If `symbol` was not made by this interner and is beyond its strings.
    #[inline]
    #[must_use]
    pub fn resolve(&self, symbol: Symbol) -> &str {
        let index = symbol.index();
        let start = if index == 0 {
            0
        } else {
            self.ends[index - 1] as usize
        };
        &self.buf[start..self.ends[index] as usize]
    }

    /// The number of distinct strings interned.
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.ends.len()
    }

    /// Whether nothing has been interned.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    /// Every symbol with its string, in the order they were interned.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (Symbol, &str)> {
        (0..self.ends.len()).map(move |i| {
            let symbol = Symbol(NonZeroU32::new(i as u32 + 1).expect("nonzero"));
            (symbol, self.resolve(symbol))
        })
    }

    fn find(&self, s: &str, hash: u32) -> Option<Symbol> {
        if self.table.is_empty() {
            return None;
        }
        let mask = self.table.len() - 1;
        let mut slot = hash as usize & mask;
        loop {
            let number = NonZeroU32::new(self.table[slot])?;
            let symbol = Symbol(number);
            if self.hashes[symbol.index()] == hash && self.resolve(symbol) == s {
                return Some(symbol);
            }
            slot = (slot + 1) & mask;
        }
    }

    fn rebuild(&mut self, slots: usize) {
        let mut table = vec![0u32; slots];
        let mask = slots - 1;
        for (i, &hash) in self.hashes.iter().enumerate() {
            let mut slot = hash as usize & mask;
            while table[slot] != 0 {
                slot = (slot + 1) & mask;
            }
            table[slot] = i as u32 + 1;
        }
        self.table = table;
    }
}

/// The table size for `strings` strings: a power of two, at least twice as
/// many slots as strings, at least 16.
fn slots_for(strings: usize) -> usize {
    (strings * 2).next_power_of_two().max(16)
}

fn hash(s: &str) -> u32 {
    let mut hasher = rustc_hash::FxHasher::default();
    hasher.write(s.as_bytes());
    let h = hasher.finish();
    // Fold the high half in, so that the low bits used for the slot depend
    // on every byte.
    (h ^ (h >> 32)) as u32
}

impl fmt::Debug for Interner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Interner")
            .field("strings", &self.ends.len())
            .field("bytes", &self.buf.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interning_is_idempotent_and_resolves() {
        let mut i = Interner::new();
        assert!(i.is_empty());
        assert_eq!(i.get("x"), None);
        let x = i.intern("x");
        let y = i.intern("y");
        let empty = i.intern("");
        assert_ne!(x, y);
        assert_eq!(i.intern("x"), x);
        assert_eq!(i.get("y"), Some(y));
        assert_eq!(i.resolve(x), "x");
        assert_eq!(i.resolve(y), "y");
        assert_eq!(i.resolve(empty), "");
        assert_eq!(i.intern(""), empty);
        assert_eq!(i.len(), 3);
        assert_eq!((x.index(), y.index(), empty.index()), (0, 1, 2));
        assert_eq!(i.iter().map(|(_, s)| s).collect::<Vec<_>>(), ["x", "y", ""]);
        assert_eq!(format!("{x:?}"), "Symbol(0)");
    }

    #[test]
    fn many_strings_survive_growth() {
        let mut i = Interner::with_capacity(4, 16);
        let words: Vec<String> = (0..20_000).map(|n| format!("name_{n}é")).collect();
        let symbols: Vec<Symbol> = words.iter().map(|w| i.intern(w)).collect();
        assert_eq!(i.len(), words.len());
        for (w, &s) in words.iter().zip(&symbols) {
            assert_eq!(i.resolve(s), w);
            assert_eq!(i.get(w), Some(s));
            assert_eq!(i.intern(w), s);
        }
        assert_eq!(i.len(), words.len());
        assert_eq!(i.get("name_20000é"), None);
        // The table never fills beyond half.
        assert!(i.table.len() >= 2 * i.len());
    }

    #[test]
    fn symbols_are_small_and_shareable() {
        fn send_sync<T: Send + Sync>() {}
        send_sync::<Interner>();
        send_sync::<Symbol>();
        assert_eq!(std::mem::size_of::<Option<Symbol>>(), 4);
    }

    #[test]
    fn prefixes_and_concatenations_are_distinct() {
        let mut i = Interner::new();
        let ab = i.intern("ab");
        let a = i.intern("a");
        let b = i.intern("b");
        assert_ne!(ab, a);
        assert_eq!(i.resolve(ab), "ab");
        assert_eq!(i.resolve(a), "a");
        assert_eq!(i.resolve(b), "b");
        assert_eq!(i.get("abb"), None);
    }
}
