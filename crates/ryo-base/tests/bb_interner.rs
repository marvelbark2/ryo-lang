//! Black-box tests of the interner (task T-G-06: "an interner").
//!
//! The contract under test is the one any interner must keep: interning a
//! string and resolving the symbol gives the string back byte for byte; two
//! symbols of one interner are equal exactly when their strings are; looking
//! a string up never interns it; and all of this survives growth and cloning.

#![forbid(unsafe_code)]

use ryo_base::{Interner, Symbol};
use std::collections::HashMap;

/// Strings that are easy to confuse if the interner stores them end to end
/// or hashes carelessly: prefixes of one another, splits of one another,
/// empty, non-ASCII, with NUL and with every UTF-8 length.
const TRICKY: [&str; 18] = [
    "",
    "a",
    "ab",
    "abc",
    "c",
    "bc",
    "a\0",
    "\0",
    "\0\0",
    "é",
    "e\u{301}",
    "€",
    "😀",
    "\u{10FFFF}",
    " ",
    "A",
    "if",
    "if ",
];

#[test]
fn interning_round_trips_and_is_idempotent() {
    let mut interner = Interner::new();
    assert!(interner.is_empty());
    let symbols: Vec<Symbol> = TRICKY.iter().map(|s| interner.intern(s)).collect();
    assert_eq!(interner.len(), TRICKY.len());
    for (s, &symbol) in TRICKY.iter().zip(&symbols) {
        assert_eq!(interner.resolve(symbol), *s);
        assert_eq!(interner.intern(s), symbol, "interning again: {s:?}");
        assert_eq!(interner.get(s), Some(symbol), "{s:?}");
    }
    assert_eq!(interner.len(), TRICKY.len(), "interning again adds nothing");
}

#[test]
fn symbols_are_equal_exactly_when_strings_are() {
    let mut interner = Interner::new();
    let symbols: Vec<Symbol> = TRICKY.iter().map(|s| interner.intern(s)).collect();
    for (i, a) in symbols.iter().enumerate() {
        for (j, b) in symbols.iter().enumerate() {
            assert_eq!(a == b, i == j, "{:?} vs {:?}", TRICKY[i], TRICKY[j]);
        }
    }
    // Splits of one string are different strings.
    let ab_c = (interner.intern("ab"), interner.intern("c"));
    let a_bc = (interner.intern("a"), interner.intern("bc"));
    assert_ne!(ab_c, a_bc);
    // Same bytes from different allocations are the same string.
    let owned = String::from("ab");
    assert_eq!(interner.intern(&owned), ab_c.0);
}

#[test]
fn get_does_not_intern() {
    let mut interner = Interner::new();
    assert_eq!(interner.get("x"), None);
    assert_eq!(interner.get(""), None);
    assert!(interner.is_empty());
    let x = interner.intern("x");
    assert_eq!(interner.get("x"), Some(x));
    assert_eq!(interner.get("y"), None);
    assert_eq!(interner.get("xx"), None);
    assert_eq!(interner.len(), 1);
}

#[test]
fn symbol_numbers_count_from_zero_in_order_of_interning() {
    let mut interner = Interner::new();
    let a = interner.intern("zeta");
    let b = interner.intern("alpha");
    let a_again = interner.intern("zeta");
    let c = interner.intern("mu");
    assert_eq!((a.index(), b.index(), c.index()), (0, 1, 2));
    assert_eq!(a_again.index(), 0);
    let listed: Vec<(usize, &str)> = interner.iter().map(|(s, t)| (s.index(), t)).collect();
    assert_eq!(listed, [(0, "zeta"), (1, "alpha"), (2, "mu")]);
    assert_eq!(interner.iter().len(), 3);
}

#[test]
fn a_hundred_thousand_strings_survive_growth() {
    let mut interner = Interner::new();
    let mut expected: HashMap<String, Symbol> = HashMap::new();
    for i in 0..100_000u32 {
        // Every string is new: a decimal number with a varying prefix, so
        // lengths and first bytes vary too.
        let s = match i % 4 {
            0 => format!("n{i}"),
            1 => format!("名前_{i}"),
            2 => format!("{i}"),
            _ => format!("x{}{i}", "_".repeat((i % 13) as usize)),
        };
        let symbol = interner.intern(&s);
        assert_eq!(symbol.index(), i as usize);
        assert!(expected.insert(s, symbol).is_none());
    }
    assert_eq!(interner.len(), 100_000);
    for (s, &symbol) in &expected {
        assert_eq!(interner.resolve(symbol), s);
        assert_eq!(interner.get(s), Some(symbol));
        assert_eq!(interner.intern(s), symbol);
    }
    assert_eq!(interner.len(), 100_000, "nothing was interned twice");
    assert_eq!(interner.get("not interned"), None);
}

#[test]
fn with_capacity_behaves_like_new() {
    let mut sized = Interner::with_capacity(4, 16);
    let mut plain = Interner::new();
    for s in TRICKY.iter().chain(TRICKY.iter()) {
        assert_eq!(sized.intern(s).index(), plain.intern(s).index());
    }
    assert_eq!(sized.len(), plain.len());
    let mut empty = Interner::with_capacity(0, 0);
    assert!(empty.is_empty());
    let k = empty.intern("k");
    assert_eq!(empty.resolve(k), "k");
}

#[test]
fn a_clone_is_independent_and_keeps_every_symbol() {
    let mut original = Interner::new();
    let kept: Vec<Symbol> = TRICKY.iter().map(|s| original.intern(s)).collect();
    let mut copy = original.clone();
    let only_in_copy = copy.intern("only in the copy");
    assert_eq!(original.get("only in the copy"), None);
    assert_eq!(original.len(), TRICKY.len());
    assert_eq!(copy.len(), TRICKY.len() + 1);
    assert_eq!(copy.resolve(only_in_copy), "only in the copy");
    for (s, &symbol) in TRICKY.iter().zip(&kept) {
        assert_eq!(copy.resolve(symbol), *s);
        assert_eq!(original.resolve(symbol), *s);
    }
    let only_in_original = original.intern("only in the original");
    assert_eq!(copy.get("only in the original"), None);
    assert_eq!(original.resolve(only_in_original), "only in the original");
}

#[test]
fn symbols_are_four_byte_copy_values() {
    fn copy_send_sync<T: Copy + Send + Sync + Eq + std::hash::Hash>() {}
    copy_send_sync::<Symbol>();
    fn send_sync<T: Send + Sync>() {}
    send_sync::<Interner>();
    assert_eq!(std::mem::size_of::<Symbol>(), 4);
    assert_eq!(std::mem::size_of::<Option<Symbol>>(), 4);
}

#[test]
fn long_strings_round_trip() {
    let mut interner = Interner::new();
    let long = "αβγ".repeat(100_000);
    let other = format!("{long}!");
    let a = interner.intern(&long);
    let b = interner.intern(&other);
    assert_ne!(a, b);
    assert_eq!(interner.resolve(a), long);
    assert_eq!(interner.resolve(b), other);
}
