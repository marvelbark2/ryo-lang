//! The kinds of tokens and nodes (task T-FE-01; contract).
//!
//! [`SyntaxKind`] has one kind for each token of §2 and §3.1, one for each
//! production of the grammar of §2 and §3 (the `G-*` rules of
//! `spec/rules.json`), and seven token kinds and three node kinds that the
//! grammar does not name (see `syntax.desc`). The six markup delimiters of
//! §2.10 (`TAG_START`, `TAG_END`, `TAG_SELF_CLOSE`, `END_TAG_START`,
//! `FRAGMENT_START`, `FRAGMENT_END`) are token kinds of their own
//! ([`TokenClass::Markup`]), apart from the operators of §2.8 that share
//! their text. The enumeration and its tables
//! are generated from `syntax.desc` into `generated.rs`, which is checked in;
//! `tests/generated.rs` fails when either is stale or when the productions
//! differ from `spec/rules.json`.
//!
//! Kinds are numbered in three groups, and the numbering is part of the
//! contract only in this respect:
//!
//! 1. token kinds, which fit in 8 bits;
//! 2. node kinds: the productions that can be nodes (realisation `node` or
//!    `wrap`) and the extra node kinds, which also fit in 8 bits when counted
//!    from the first node kind;
//! 3. abstract kinds: the productions that never appear in a tree (`choice`,
//!    `inline` and the `fragment` productions of §2). They exist so that every
//!    production has a kind; [`SyntaxKind::production`] maps back.
//!
//! The header and body words of §2.5 have kinds, but the lexer produces them
//! as `LOWER`: the parser gives a word its kind where the word has its
//! meaning (see [`crate::parse::Parser::bump_remap`]). Reserved words are
//! produced by the lexer as their kinds everywhere.

#[rustfmt::skip]
mod generated;

pub use generated::{PRODUCTIONS, SyntaxKind};

use std::fmt;
use std::sync::LazyLock;

/// Where a kind can appear.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KindClass {
    /// A token kind.
    Token(TokenClass),
    /// A node kind.
    Node,
    /// A kind that never appears in a tree: a production realised as a
    /// choice, inline or as part of a token's text.
    Abstract,
}

/// What sort of token a token kind is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TokenClass {
    /// An operator or punctuation token of §2.8, with fixed text.
    Punct,
    /// A markup delimiter of §2.10 and §3.7, with fixed text.
    Markup,
    /// A token class of §3.1 (`LOWER`, `INT`, `TEXT`, …), whose text varies.
    Class,
    /// A word of §2.5, with fixed text.
    Word(WordClass),
    /// A token kind the grammar does not name (`EOF`, `ERROR_TOKEN`, the
    /// pieces of a string literal with holes).
    Extra,
}

/// The three classes of words of §2.5.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WordClass {
    /// Reserved everywhere; the lexer produces it as its kind.
    Reserved,
    /// Has its meaning at the start of a declaration (positional); the lexer
    /// produces it as `LOWER`.
    Header,
    /// Has its meaning inside a declaration body (positional); the lexer
    /// produces it as `LOWER`.
    Body,
}

/// How a production appears in a tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Realisation {
    /// Always a node of the production's kind.
    Node,
    /// A node of the production's kind unless its one child element would be
    /// one of the symbols that stand for it; then that element stands in its
    /// place. Binary levels are left-nested nodes, one per operator.
    Wrap,
    /// Never a node: one of its alternatives stands in its place.
    Choice,
    /// Never a node: its elements are children of the node that holds it.
    Inline,
    /// A production of §2 that is one token kind.
    Token,
    /// A production of §2 that is part of a token's text.
    Fragment,
}

/// A production of the grammar of §2 and §3.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Production {
    /// The production's name in the grammar (`fn_decl`).
    pub name: &'static str,
    /// Its rule identifier in `spec/rules.json` (`G-fn_decl`).
    pub id: &'static str,
    /// The section of the specification that defines it (`3.3`).
    pub section: &'static str,
    /// Its kind. For a `token` production, the token kind.
    pub kind: SyntaxKind,
    /// How it appears in a tree.
    pub realisation: Realisation,
    /// The hash of its text, as `spec/rules.json` records it; it changes
    /// when the production does.
    pub text_sha256: &'static str,
}

const _: () = assert!(
    generated::TOKEN_COUNT <= 256,
    "token kinds must fit in 8 bits"
);
const _: () = assert!(
    generated::NODE_COUNT <= 256,
    "node kinds must fit in 8 bits"
);
const _: () = assert!(generated::KIND_COUNT as usize == generated::ALL.len());

impl SyntaxKind {
    /// The number of kinds.
    pub const COUNT: usize = generated::KIND_COUNT as usize;

    /// Every kind, in the order of their numbers.
    #[must_use]
    pub fn all() -> &'static [SyntaxKind] {
        &generated::ALL
    }

    /// The kind's number.
    #[inline]
    #[must_use]
    pub const fn index(self) -> u16 {
        self as u16
    }

    /// The kind with this number, if there is one.
    #[inline]
    #[must_use]
    pub fn from_index(index: u16) -> Option<SyntaxKind> {
        generated::ALL.get(usize::from(index)).copied()
    }

    /// The kind's name, as written in `syntax.desc` (`FN_DECL`, `L_PAREN`).
    #[must_use]
    pub fn name(self) -> &'static str {
        generated::NAMES[usize::from(self.index())]
    }

    /// The kind with this name, if there is one.
    #[must_use]
    pub fn from_name(name: &str) -> Option<SyntaxKind> {
        generated::NAMES
            .iter()
            .position(|n| *n == name)
            .and_then(|i| SyntaxKind::from_index(i as u16))
    }

    /// Where the kind can appear.
    #[inline]
    #[must_use]
    pub fn class(self) -> KindClass {
        generated::CLASSES[usize::from(self.index())]
    }

    /// Whether this is a token kind.
    #[inline]
    #[must_use]
    pub const fn is_token(self) -> bool {
        self.index() < generated::TOKEN_COUNT
    }

    /// Whether this is a node kind.
    #[inline]
    #[must_use]
    pub const fn is_node(self) -> bool {
        let i = self.index();
        i >= generated::TOKEN_COUNT && i < generated::TOKEN_COUNT + generated::NODE_COUNT
    }

    /// Whether this kind never appears in a tree.
    #[inline]
    #[must_use]
    pub const fn is_abstract(self) -> bool {
        self.index() >= generated::TOKEN_COUNT + generated::NODE_COUNT
    }

    /// The text of a token kind whose text is fixed (operators, punctuation,
    /// markup delimiters, words).
    #[must_use]
    pub fn fixed_text(self) -> Option<&'static str> {
        generated::FIXED_TEXT
            .get(usize::from(self.index()))
            .copied()
            .flatten()
    }

    /// The class of a word kind.
    #[must_use]
    pub fn word_class(self) -> Option<WordClass> {
        match self.class() {
            KindClass::Token(TokenClass::Word(w)) => Some(w),
            _ => None,
        }
    }

    /// The reserved word whose text this is, if any (`fn` → `FN_KW`).
    /// As fast as [`SyntaxKind::word`].
    #[must_use]
    pub fn reserved_word(text: &str) -> Option<SyntaxKind> {
        SyntaxKind::word(text).filter(|k| k.word_class() == Some(WordClass::Reserved))
    }

    /// The word of any class whose text this is, if any (`table` → `TABLE_KW`).
    /// A text longer than every word, or not beginning with a lowercase
    /// ASCII letter, is rejected at once; otherwise this is a binary search
    /// over the words of §2.5, sorted by text once per process, so a lexer
    /// may call it for each name it reads.
    #[must_use]
    pub fn word(text: &str) -> Option<SyntaxKind> {
        /// The length of the longest word, and every word with its kind,
        /// sorted by text.
        type Words = (usize, Box<[(&'static str, SyntaxKind)]>);
        static WORDS: LazyLock<Words> = LazyLock::new(|| {
            let mut words: Vec<(&'static str, SyntaxKind)> = generated::ALL
                [..usize::from(generated::TOKEN_COUNT)]
                .iter()
                .filter(|k| k.word_class().is_some())
                .filter_map(|&k| Some((k.fixed_text()?, k)))
                .collect();
            words.sort_unstable_by_key(|(t, _)| *t);
            let longest = words.iter().map(|(t, _)| t.len()).max().unwrap_or(0);
            (longest, words.into_boxed_slice())
        });
        if !text.as_bytes().first().is_some_and(u8::is_ascii_lowercase) {
            return None;
        }
        let (longest, words) = &*WORDS;
        if text.len() > *longest {
            return None;
        }
        words
            .binary_search_by_key(&text, |(t, _)| *t)
            .ok()
            .map(|i| words[i].1)
    }

    /// The production this kind stands for, if any.
    #[must_use]
    pub fn production(self) -> Option<&'static Production> {
        let p = generated::PRODUCTION_OF[usize::from(self.index())];
        if p == u8::MAX {
            None
        } else {
            PRODUCTIONS.get(usize::from(p))
        }
    }

    /// The token kind with this 8-bit index (the encoding of the tree).
    #[inline]
    pub(crate) fn token_from_u8(index: u8) -> SyntaxKind {
        generated::ALL[usize::from(index)]
    }

    /// The node kind with this 8-bit index, counted from the first node kind.
    #[inline]
    pub(crate) fn node_from_u8(index: u8) -> SyntaxKind {
        generated::ALL[usize::from(generated::TOKEN_COUNT) + usize::from(index)]
    }

    /// The 8-bit index of a token kind or, counted from the first node kind,
    /// of a node kind.
    #[inline]
    pub(crate) fn tree_index(self) -> u8 {
        let i = self.index();
        if i < generated::TOKEN_COUNT {
            i as u8
        } else {
            (i - generated::TOKEN_COUNT) as u8
        }
    }
}

impl fmt::Debug for SyntaxKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl fmt::Display for SyntaxKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.fixed_text() {
            Some(text) => write!(f, "`{text}`"),
            None => f.write_str(self.name()),
        }
    }
}

/// A set of token kinds, as a 256-bit set; it is `Copy` and can be built in
/// constant context. Node and abstract kinds are never members.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TokenSet([u64; 4]);

impl TokenSet {
    /// The empty set.
    pub const EMPTY: TokenSet = TokenSet([0; 4]);

    /// The set of these kinds. Kinds that are not token kinds are left out.
    #[must_use]
    pub const fn new(kinds: &[SyntaxKind]) -> TokenSet {
        let mut bits = [0u64; 4];
        let mut i = 0;
        while i < kinds.len() {
            let k = kinds[i].index();
            if k < generated::TOKEN_COUNT {
                bits[(k / 64) as usize] |= 1u64 << (k % 64);
            }
            i += 1;
        }
        TokenSet(bits)
    }

    /// The set of the kinds of either set.
    #[must_use]
    pub const fn union(self, other: TokenSet) -> TokenSet {
        TokenSet([
            self.0[0] | other.0[0],
            self.0[1] | other.0[1],
            self.0[2] | other.0[2],
            self.0[3] | other.0[3],
        ])
    }

    /// This set with `kind` added.
    #[must_use]
    pub const fn with(self, kind: SyntaxKind) -> TokenSet {
        self.union(TokenSet::new(&[kind]))
    }

    /// Whether `kind` is in the set.
    #[inline]
    #[must_use]
    pub const fn contains(self, kind: SyntaxKind) -> bool {
        let k = kind.index();
        k < generated::TOKEN_COUNT && self.0[(k / 64) as usize] & (1u64 << (k % 64)) != 0
    }

    /// Whether the set is empty.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0[0] == 0 && self.0[1] == 0 && self.0[2] == 0 && self.0[3] == 0
    }

    /// The kinds in the set, in the order of their numbers.
    pub fn iter(self) -> impl Iterator<Item = SyntaxKind> {
        generated::ALL[..usize::from(generated::TOKEN_COUNT)]
            .iter()
            .copied()
            .filter(move |k| self.contains(*k))
    }
}

impl fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}
