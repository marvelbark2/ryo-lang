//! The syntax check of `re"…"` patterns (§6.7(4)), and their translation
//! for the `regex` crate.
//!
//! [`check`] reads a pattern by RE2's rules and returns its tree
//! ([`Syntax`]) or the reason it is not valid ([`PatternError`]).
//! [`Syntax::to_engine`] writes the tree again as a pattern whose meaning in
//! the `regex` crate is the one RE2 gives the original.
//!
//! **This file stands alone.** It uses the standard library and
//! `regex-syntax` (for the Unicode tables and simple case folding), and
//! nothing else of this crate, so that the compiler can take it: a pattern
//! this check accepts always compiles when the image loads, because the
//! limits on its size are checked here too.
//!
//! # RE2 is the rule
//!
//! The reference is RE2's syntax page and, where the page is silent, its
//! parser with the default options. A pattern RE2 refuses is an error here;
//! one it accepts keeps RE2's meaning. The crate never sees the text the
//! program wrote: it gets the output of [`Syntax::to_engine`], or of
//! [`Syntax::to_engine_without_groups`], which use only characters,
//! bracketed ranges of scalar values, groups without names, repetitions and
//! six assertions, so none of the crate's own notation can leak through. The
//! differences handled that way:
//!
//! | Written | RE2, and here | The crate alone |
//! |---|---|---|
//! | `\d` `\w` `\s`, `\b` `\B` | ASCII | Unicode |
//! | `\s` | Without U+000B, which `[[:space:]]` has | With it |
//! | `\pN`, `\p{Name}` | The exact names of general categories and scripts, and `Any` | Any spelling, and every other property |
//! | `\p{C}` | Without unassigned code points | With them |
//! | `\p{Cs}` | Valid; matches nothing in text | Refused |
//! | `[a&&b]`, `[+--]`, `[a~~b]` | The characters themselves; `+--` is the range from `+` to `-` | Set operations |
//! | `[a[b]`, `[[]` | A `[` in a class is itself | Nested classes |
//! | `[[:nope:]]` | Refused | A nested class |
//! | `\Q…\E` | Literal text | Refused |
//! | `(?x)`, `(?u)`, `(?R)` | Refused | Flags |
//! | `(?)`, `(?ii)` | Valid | Refused |
//! | `a**`, `a+*`, `a{2}{3}` | Refused | Nested repetition |
//! | `a{`, `a{,2}`, `a{01}` | Literal text | Refused, or another meaning |
//! | `a{1001}`, `(a{100}){11}` | Refused: counts multiply to 1,000 at most | Limited by size only |
//! | `\1` to `\9` | Refused, or an octal escape (`\12`) | Refused |
//! | `\0`, `\012`, `\377` | Octal escapes | Refused |
//! | `\<`, `\>` | The characters | Word boundaries |
//! | `\b{start}` | `\b`, then literal text | A word boundary of another kind |
//! | `\uFFFF`, `\UFFFFFFFF`, `\u{FFFF}` | Refused | Escapes |
//! | `(?<n>…)`, `(?P<n>…)` | Names of letters, digits, marks and connectors, repeated freely | Other rules; a repeated name refused |
//! | `(?i)\w`, `(?i)\W` | Folded, then negated: U+017F and U+212A are word characters, and no other beyond ASCII | Unicode, or without the two in ASCII mode |
//!
//! Without `m`, `^` and `$` are the ends of the text: `$` does not match
//! before a final line feed, in RE2 or here. With `m` they match at every
//! line feed, and only there. `.` leaves out only the line feed. A match
//! begins and ends between scalar values (§6.7(1)); RE2 reads bytes, and
//! can find an empty one, such as that of `\B`, inside a character.
//!
//! **Two deliberate differences from RE2.** `\C`, one byte, is refused: it
//! can match half of a scalar value, and a `str` has no such part (§6.7(1)).
//! And a pattern is refused when it passes the limits below.
//!
//! One more comes from RE2's C++ library, not from its syntax. Of a greedy
//! repeat and a lazy one directly around something that can be empty, it
//! may take another match when a group is added that changes nothing: from
//! `aa`, `(?:(?:|a)*)+?` takes all, but `((?:|a)*)+?` the empty text. The
//! order of preference gives the empty text for both, as Go's port of RE2
//! does, and so does this module.
//!
//! # Limits
//!
//! - [`MAX_REPEAT`]: a count, or the product of nested counts, as in RE2.
//! - [`MAX_NESTING`]: groups and repetitions inside one another. Each is a
//!   level, so a group that is repeated, `(…)*`, is two.
//! - [`MAX_WEIGHT`]: the size of the pattern once its counted repetitions
//!   are written out. RE2 has such a limit as well, on its memory. The
//!   number of groups has no limit beside this one.
//! - [`MAX_FOLDED`]: the characters of all the ranges and named classes
//!   that `(?i)` applies to. They may be all of Unicode ninety times.
//!
//! # Alternatives rejected
//!
//! - **The crate's settings** (`unicode(false)`, `octal(true)`, …): they
//!   cover `\d` and octal escapes, but not class set operations, `\Q`,
//!   stacked repetition, the count limit, `\s` or the names of `\p`.
//! - **Refusing whatever the two dialects read differently**: a pattern RE2
//!   accepts would be an error, which the reader of RE2's page cannot
//!   foresee.
//! - **Walking the crate's own syntax tree** (`regex_syntax::ast`): it has
//!   already lost or refused what RE2 accepts (`a{,2}`, `[[]`, `\Q`).
//! - **Binding to the C++ library**: a second toolchain and a foreign
//!   memory model, for a syntax that is a few hundred lines to read.

use std::fmt;

use regex_syntax::hir::{Class, ClassUnicode, ClassUnicodeRange, HirKind};

/// The version of the Unicode tables behind `\p{…}` and `(?i)`.
pub const UNICODE_VERSION: (u8, u8, u8) = (16, 0, 0);

/// The largest count in `{n}`, `{n,}` and `{n,m}`, and the largest product
/// of the counts of repetitions inside one another.
pub const MAX_REPEAT: u32 = 1000;

/// How deep groups and repetitions may nest (§1.4), each of them a level.
pub const MAX_NESTING: u32 = 256;

/// The largest size of a pattern with its repetitions written out: each
/// character, class, assertion and branch counts one, a class one more for
/// each further range, a group and a repetition two, and a counted
/// repetition multiplies what it repeats. `\p{L}{1,100}` is about two
/// thirds of it.
///
/// It bounds what a compiled pattern costs, and only loosely, because a class
/// weighs its ranges and not the steps it compiles to. At the limit, a
/// pattern of `(?s).` or `[^x]` alone takes some 500 MiB while it is compiled
/// and keeps up to 200 MiB; ordinary patterns keep between a few KiB and a
/// few MiB. That cost is paid once for each pattern a program contains and
/// never depends on what a request sends.
pub const MAX_WEIGHT: u32 = 100_000;

/// The most characters whose case is folded for `(?i)`: those of each range
/// and named class, each time it is written. This is ninety times all the
/// characters there are, and up to five seconds of work in a pattern of a few
/// megabytes, the most where every character has another case.
pub const MAX_FOLDED: usize = MAX_WEIGHT as usize * 1024;

/// Why a pattern is not valid.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum PatternErrorKind {
    /// A `(` that is not closed.
    UnclosedGroup,
    /// A `)` that closes nothing.
    UnopenedGroup,
    /// A `[` that is not closed.
    UnclosedClass,
    /// A range in a class whose end is before its start.
    BadRange,
    /// `\` followed by something that is not an escape.
    BadEscape,
    /// A `\` at the end.
    TrailingBackslash,
    /// `\C`, a single byte.
    SingleByte,
    /// A repetition with nothing before it to repeat.
    NothingToRepeat,
    /// A repetition right after another.
    StackedRepeat,
    /// A count that is out of order or beyond [`MAX_REPEAT`], alone or
    /// multiplied by those around it.
    BadCount,
    /// `(?` followed by something that is neither flags nor a group:
    /// look-around and back-references among others.
    BadGroup,
    /// A group name that is empty or holds other characters than letters,
    /// digits, marks and connectors.
    BadGroupName,
    /// A class name that `\p{…}` or `[[:…:]]` does not know.
    UnknownClass,
    /// Nesting beyond [`MAX_NESTING`].
    TooDeep,
    /// A size beyond [`MAX_WEIGHT`] or [`MAX_FOLDED`].
    TooLarge,
    /// The system had no thread to compile the pattern on. The check never
    /// gives this one: the pattern is valid, and may compile another time.
    NoThread,
}

impl PatternErrorKind {
    /// What is wrong, in a few words.
    pub const fn message(self) -> &'static str {
        match self {
            PatternErrorKind::UnclosedGroup => "this group is not closed",
            PatternErrorKind::UnopenedGroup => "this `)` closes no group",
            PatternErrorKind::UnclosedClass => "this character class is not closed",
            PatternErrorKind::BadRange => "the range ends before it starts",
            PatternErrorKind::BadEscape => "unknown escape",
            PatternErrorKind::TrailingBackslash => "a `\\` at the end escapes nothing",
            PatternErrorKind::SingleByte => "`\\C` could match part of a character",
            PatternErrorKind::NothingToRepeat => "nothing to repeat",
            PatternErrorKind::StackedRepeat => "a repetition cannot follow another",
            PatternErrorKind::BadCount => "the count is out of order or too large",
            PatternErrorKind::BadGroup => "unknown flag or kind of group",
            PatternErrorKind::BadGroupName => "a group name is letters, digits and `_`",
            PatternErrorKind::UnknownClass => "unknown character class",
            PatternErrorKind::TooDeep => "the pattern nests too deeply",
            PatternErrorKind::TooLarge => "the pattern is too large",
            PatternErrorKind::NoThread => "no thread could be started to compile the pattern",
        }
    }
}

/// What is wrong with a pattern: the reason, and the bytes of the pattern it
/// is about. They are bytes of the text the check was given: for a literal,
/// what it stands for once its own escapes are read, not its source.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub struct PatternError {
    /// The reason.
    pub kind: PatternErrorKind,
    /// The first byte concerned.
    pub start: usize,
    /// The byte after the last one concerned.
    pub end: usize,
}

impl PatternError {
    /// An error about the whole of a pattern.
    pub fn about(kind: PatternErrorKind, pattern: &str) -> PatternError {
        PatternError {
            kind,
            start: 0,
            end: pattern.len(),
        }
    }
}

impl fmt::Display for PatternError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.kind.message())
    }
}

impl std::error::Error for PatternError {}

/// An assertion: it matches at a position and takes no text.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Look {
    /// The start of the text: `\A`, and `^` without `m`.
    TextStart,
    /// The end of the text: `\z`, and `$` without `m`.
    TextEnd,
    /// The start of a line: `(?m)^`.
    LineStart,
    /// The end of a line: `(?m)$`.
    LineEnd,
    /// `\b`: an ASCII word character on exactly one side.
    Word,
    /// `\B`: on both sides or on neither.
    NotWord,
}

/// A set of scalar values: ranges in ascending order that neither overlap
/// nor touch, with both ends included. It may be empty.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct CharSet(Box<[(char, char)]>);

impl CharSet {
    /// The ranges.
    pub fn ranges(&self) -> &[(char, char)] {
        &self.0
    }

    /// Whether `c` is in the set.
    pub fn contains(&self, c: char) -> bool {
        let i = self.0.partition_point(|r| r.1 < c);
        self.0.get(i).is_some_and(|r| r.0 <= c)
    }

    fn of(class: &ClassUnicode) -> CharSet {
        CharSet(class.iter().map(|r| (r.start(), r.end())).collect())
    }
}

/// A node of a pattern's tree.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Node {
    /// Nothing: matches the empty text.
    Empty,
    /// One scalar value of a set.
    Set(CharSet),
    /// An assertion.
    Look(Look),
    /// A group that remembers what it matched, by its number, from 1.
    Group(u32, Box<Node>),
    /// A repetition.
    Repeat {
        /// What is repeated.
        node: Box<Node>,
        /// The least number of times.
        min: u32,
        /// The largest number of times, or no limit.
        max: Option<u32>,
        /// Whether more repetitions are preferred to fewer.
        greedy: bool,
    },
    /// One after another. At least two.
    Concat(Vec<Node>),
    /// One of several, the earlier preferred. At least two.
    Alternate(Vec<Node>),
}

/// A valid pattern.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct Syntax {
    /// Its tree.
    pub root: Node,
    /// How many groups it has: those of [`Node::Group`].
    pub groups: u32,
    /// Its size, as [`MAX_WEIGHT`] counts it.
    pub weight: u32,
    /// How deep its groups and repetitions nest, at most [`MAX_NESTING`].
    /// Whoever compiles the tree by recursion can tell what stack it needs.
    pub depth: u32,
}

/// Checks a pattern.
///
/// The work is linear in the pattern's length, its weight and the characters
/// it folds, which [`MAX_WEIGHT`] and [`MAX_FOLDED`] bound.
pub fn check(pattern: &str) -> Result<Syntax, PatternError> {
    Parser::new(pattern).run()
}

impl Syntax {
    /// The pattern as the `regex` crate must be given it, without any flag
    /// of the crate's builder. Groups keep their numbers and lose their
    /// names. (The crate forgets a group repeated zero times when none
    /// follows it: use [`Syntax::groups`] for their number.)
    pub fn to_engine(&self) -> String {
        self.written(true)
    }

    /// The same pattern without its groups, for a search that does not ask
    /// what they matched. It matches the same texts at the same places. The
    /// crate sets memory aside for every group a pattern has, whether a
    /// search asks for it or not.
    pub fn to_engine_without_groups(&self) -> String {
        self.written(false)
    }

    fn written(&self, groups: bool) -> String {
        let mut out = String::new();
        write_node(&self.root, groups, &mut out);
        out
    }
}

/// How many levels the crate's parser may need for one level here: a
/// group, its alternation and concatenation, the repetition and the group
/// around its operand.
pub const ENGINE_NESTING: u32 = 5 * MAX_NESTING + 8;

fn write_node(node: &Node, groups: bool, out: &mut String) {
    match node {
        Node::Empty => out.push_str("(?:)"),
        Node::Set(set) => write_set(set, out),
        Node::Look(l) => out.push_str(match l {
            Look::TextStart => r"\A",
            Look::TextEnd => r"\z",
            Look::LineStart => "(?m:^)",
            Look::LineEnd => "(?m:$)",
            Look::Word => r"(?-u:\b)",
            Look::NotWord => r"(?-u:\B)",
        }),
        Node::Group(_, node) => {
            out.push_str(if groups { "(" } else { "(?:" });
            write_node(node, groups, out);
            out.push(')');
        }
        Node::Repeat {
            node,
            min,
            max,
            greedy,
        } => {
            let atom = matches!(**node, Node::Set(_) | Node::Group(..));
            out.push_str(if atom { "" } else { "(?:" });
            write_node(node, groups, out);
            out.push_str(if atom { "" } else { ")" });
            match (min, max) {
                (0, None) => out.push('*'),
                (1, None) => out.push('+'),
                (0, Some(1)) => out.push('?'),
                (n, None) => out.push_str(&format!("{{{n},}}")),
                (n, Some(m)) if n == m => out.push_str(&format!("{{{n}}}")),
                (n, Some(m)) => out.push_str(&format!("{{{n},{m}}}")),
            }
            if !greedy {
                out.push('?');
            }
        }
        Node::Concat(nodes) => nodes.iter().for_each(|n| {
            // An alternation inside a concatenation was a group without a
            // number, which the tree does not keep.
            let split = matches!(n, Node::Alternate(_));
            out.push_str(if split { "(?:" } else { "" });
            write_node(n, groups, out);
            out.push_str(if split { ")" } else { "" });
        }),
        Node::Alternate(nodes) => {
            for (i, n) in nodes.iter().enumerate() {
                out.push_str(if i > 0 { "|" } else { "" });
                write_node(n, groups, out);
            }
        }
    }
}

fn write_set(set: &CharSet, out: &mut String) {
    let put = |c: char, out: &mut String| {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else {
            out.push_str(&format!("\\x{{{:X}}}", u32::from(c)));
        }
    };
    match *set.ranges() {
        [] => out.push_str(r"[^\x{0}-\x{10FFFF}]"),
        [(a, b)] if a == b => put(a, out),
        ref ranges => {
            out.push('[');
            for &(a, b) in ranges {
                put(a, out);
                if a != b {
                    out.push('-');
                    put(b, out);
                }
            }
            out.push(']');
        }
    }
}

/// The flags a pattern can change (`i`, `m`, `s`, `U`).
#[derive(Clone, Copy, Default)]
struct Flags {
    fold: bool,
    lines: bool,
    dot_all: bool,
    swap: bool,
}

/// A node with what its parents need to know of it.
struct Item {
    node: Node,
    /// How deep groups and repetitions nest in it.
    depth: u32,
    /// The largest product of nested counts in it.
    count: u32,
    /// Its size, as [`MAX_WEIGHT`] counts it.
    weight: u32,
}

/// A group being read: what was read before it, on its level.
struct Frame {
    /// The byte of its `(`.
    start: usize,
    /// Its number, unless it is `(?:…)`.
    group: Option<u32>,
    /// The flags to restore after it.
    flags: Flags,
    branches: Vec<Item>,
    items: Vec<Item>,
}

struct Parser<'p> {
    text: &'p str,
    at: usize,
    flags: Flags,
    groups: u32,
    stack: Vec<Frame>,
    /// The branches of the current group before the current one.
    branches: Vec<Item>,
    /// The items of the current branch.
    items: Vec<Item>,
    /// The weight of every item read so far, before repetition: an early
    /// stop for patterns whose size alone is beyond the limit.
    read: u32,
    /// How many characters were folded so far: see [`MAX_FOLDED`].
    folded: usize,
    /// Whether a `:]` may still follow: once none does, none is looked for
    /// again, which keeps `[[:[:[:…` linear.
    posix_ends: bool,
}

type Parsed<T> = Result<T, PatternError>;

impl<'p> Parser<'p> {
    fn new(text: &'p str) -> Parser<'p> {
        Parser {
            text,
            at: 0,
            flags: Flags::default(),
            groups: 0,
            stack: Vec::new(),
            branches: Vec::new(),
            items: Vec::new(),
            read: 0,
            folded: 0,
            posix_ends: true,
        }
    }

    fn err<T>(&self, kind: PatternErrorKind, start: usize) -> Parsed<T> {
        Err(PatternError {
            kind,
            start,
            end: self.at,
        })
    }

    fn rest(&self) -> &'p str {
        &self.text[self.at..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += c.len_utf8();
        Some(c)
    }

    /// Takes `s` if it comes next.
    fn eat(&mut self, s: &str) -> bool {
        let found = self.rest().starts_with(s);
        if found {
            self.at += s.len();
        }
        found
    }

    fn run(mut self) -> Parsed<Syntax> {
        // Where the repetition just before starts, if one is just before.
        let mut repeated = None;
        while let Some(c) = self.peek() {
            let start = self.at;
            let last_repeat = repeated.take();
            match c {
                '(' => self.open(start)?,
                ')' => {
                    self.at += 1;
                    self.close(start)?;
                }
                '|' => {
                    self.at += 1;
                    let branch = self.branch(start)?;
                    self.branches.push(branch);
                }
                '^' => {
                    self.at += 1;
                    let lines = self.flags.lines;
                    self.look(
                        if lines {
                            Look::LineStart
                        } else {
                            Look::TextStart
                        },
                        start,
                    )?;
                }
                '$' => {
                    self.at += 1;
                    let lines = self.flags.lines;
                    self.look(if lines { Look::LineEnd } else { Look::TextEnd }, start)?;
                }
                '.' => {
                    self.at += 1;
                    let class = if self.flags.dot_all {
                        ranges(&[('\0', char::MAX)])
                    } else {
                        ranges(&[('\0', '\t'), ('\u{B}', char::MAX)])
                    };
                    self.set(&class, start)?;
                }
                '[' => {
                    let class = self.class(start)?;
                    self.set(&class, start)?;
                }
                '*' | '+' | '?' => {
                    self.at += 1;
                    let (min, max) = match c {
                        '*' => (0, None),
                        '+' => (1, None),
                        _ => (0, Some(1)),
                    };
                    self.repeat(min, max, start, last_repeat)?;
                    repeated = Some(start);
                }
                '{' => match self.counts() {
                    Some((min, max)) => {
                        self.repeat(min, max, start, last_repeat)?;
                        repeated = Some(start);
                    }
                    None => {
                        self.at += 1;
                        self.literal('{', start)?;
                    }
                },
                '\\' => self.escape(start)?,
                c => {
                    self.at += c.len_utf8();
                    self.literal(c, start)?;
                }
            }
        }
        if let Some(frame) = self.stack.first() {
            return self.err(PatternErrorKind::UnclosedGroup, frame.start);
        }
        let root = self.alternation(0)?;
        Ok(Syntax {
            root: root.node,
            groups: self.groups,
            weight: root.weight,
            depth: root.depth,
        })
    }

    fn push(&mut self, item: Item, start: usize) -> Parsed<()> {
        if item.depth > MAX_NESTING {
            return self.err(PatternErrorKind::TooDeep, start);
        }
        if item.weight > MAX_WEIGHT {
            return self.err(PatternErrorKind::TooLarge, start);
        }
        self.items.push(item);
        Ok(())
    }

    /// Pushes an item that holds no other.
    fn leaf(&mut self, node: Node, weight: u32, start: usize) -> Parsed<()> {
        self.read = self.read.saturating_add(weight);
        if self.read > MAX_WEIGHT {
            return self.err(PatternErrorKind::TooLarge, start);
        }
        let item = Item {
            node,
            depth: 0,
            count: 1,
            weight,
        };
        self.push(item, start)
    }

    fn look(&mut self, look: Look, start: usize) -> Parsed<()> {
        self.leaf(Node::Look(look), 1, start)
    }

    fn set(&mut self, class: &ClassUnicode, start: usize) -> Parsed<()> {
        let set = CharSet::of(class);
        let weight = set.ranges().len().max(1) as u32;
        self.leaf(Node::Set(set), weight, start)
    }

    fn literal(&mut self, c: char, start: usize) -> Parsed<()> {
        let mut class = ranges(&[(c, c)]);
        if self.flags.fold {
            self.fold(&mut class, start)?;
        }
        self.set(&class, start)
    }

    /// Adds every character that differs from one of the class only in
    /// case. The work grows with the characters of the class, not with its
    /// ranges, so they have a limit of their own.
    fn fold(&mut self, class: &mut ClassUnicode, start: usize) -> Parsed<()> {
        let chars: usize = class.iter().map(ClassUnicodeRange::len).sum();
        self.folded = self.folded.saturating_add(chars);
        if self.folded > MAX_FOLDED || class.try_case_fold_simple().is_err() {
            return self.err(PatternErrorKind::TooLarge, start);
        }
        Ok(())
    }

    /// Ends the current branch: its items become one.
    fn branch(&mut self, start: usize) -> Parsed<Item> {
        let mut items = std::mem::take(&mut self.items);
        // A branch counts one, so that empty ones have a size.
        self.read = self.read.saturating_add(1);
        if items.len() == 1
            && let Some(item) = items.pop()
        {
            return Ok(item);
        }
        let mut whole = Item {
            node: Node::Empty,
            depth: 0,
            count: 1,
            weight: 1,
        };
        join(&mut whole, &items);
        if !items.is_empty() {
            whole.node = Node::Concat(items.into_iter().map(|i| i.node).collect());
        }
        if whole.weight > MAX_WEIGHT || self.read > MAX_WEIGHT {
            return self.err(PatternErrorKind::TooLarge, start);
        }
        Ok(whole)
    }

    /// Ends the current group: its branches become one item.
    fn alternation(&mut self, start: usize) -> Parsed<Item> {
        let last = self.branch(start)?;
        let mut branches = std::mem::take(&mut self.branches);
        if branches.is_empty() {
            return Ok(last);
        }
        branches.push(last);
        let mut whole = Item {
            node: Node::Empty,
            depth: 0,
            count: 1,
            weight: branches.len() as u32,
        };
        join(&mut whole, &branches);
        whole.node = Node::Alternate(branches.into_iter().map(|i| i.node).collect());
        if whole.weight > MAX_WEIGHT {
            return self.err(PatternErrorKind::TooLarge, start);
        }
        Ok(whole)
    }

    /// `(` and what follows it: a group, or flags.
    fn open(&mut self, start: usize) -> Parsed<()> {
        self.at += 1;
        if !self.eat("?") {
            return self.enter(start, true, self.flags);
        }
        let named = !(self.rest().starts_with("<=") || self.rest().starts_with("<!"))
            && (self.eat("P<") || self.eat("<"));
        if named {
            let Some(len) = self.rest().find('>') else {
                self.at = self.text.len();
                return self.err(PatternErrorKind::BadGroupName, start);
            };
            let name = &self.rest()[..len];
            self.at += len + 1;
            if name.is_empty() || !name.chars().all(|c| name_class().contains(c)) {
                return self.err(PatternErrorKind::BadGroupName, start);
            }
            return self.enter(start, true, self.flags);
        }
        let mut flags = self.flags;
        let mut on = true;
        // Whether a flag is still owed after `-`.
        let mut owed = false;
        loop {
            let c = self.next();
            match c {
                Some('i') => flags.fold = on,
                Some('m') => flags.lines = on,
                Some('s') => flags.dot_all = on,
                Some('U') => flags.swap = on,
                Some('-') if on => on = false,
                Some(':') if !owed => return self.enter(start, false, flags),
                Some(')') if !owed => {
                    self.flags = flags;
                    return Ok(());
                }
                _ => return self.err(PatternErrorKind::BadGroup, start),
            }
            owed = c == Some('-');
        }
    }

    /// Begins a group whose inside is read with `flags`.
    fn enter(&mut self, start: usize, numbered: bool, flags: Flags) -> Parsed<()> {
        if numbered {
            self.groups += 1;
        }
        self.stack.push(Frame {
            start,
            group: numbered.then_some(self.groups),
            flags: std::mem::replace(&mut self.flags, flags),
            branches: std::mem::take(&mut self.branches),
            items: std::mem::take(&mut self.items),
        });
        Ok(())
    }

    /// `)`.
    fn close(&mut self, start: usize) -> Parsed<()> {
        let Some(frame) = self.stack.pop() else {
            return self.err(PatternErrorKind::UnopenedGroup, start);
        };
        let mut item = self.alternation(frame.start)?;
        item.depth += 1;
        item.weight += 2;
        if let Some(n) = frame.group {
            item.node = Node::Group(n, Box::new(item.node));
        }
        self.flags = frame.flags;
        self.branches = frame.branches;
        self.items = frame.items;
        self.push(item, frame.start)
    }

    /// The counts of `{n}`, `{n,}` or `{n,m}`, or `None`, with nothing
    /// taken, when the text is something else: then the `{` is a character.
    fn counts(&mut self) -> Option<(u32, Option<u32>)> {
        let start = self.at;
        let counts = self.try_counts();
        if counts.is_none() {
            self.at = start;
        }
        counts
    }

    fn try_counts(&mut self) -> Option<(u32, Option<u32>)> {
        self.at += 1;
        let min = self.integer()?;
        let max = if !self.eat(",") {
            Some(min)
        } else if self.rest().starts_with('}') {
            None
        } else {
            Some(self.integer()?)
        };
        self.eat("}").then_some((min, max))
    }

    /// Digits without a zero in front. A number that reaches 100,000,000
    /// before its last digit is not one to RE2.
    fn integer(&mut self) -> Option<u32> {
        let digits = self.rest().bytes().take_while(u8::is_ascii_digit).count();
        let text = &self.rest()[..digits];
        if digits == 0 || digits > 1 && text.starts_with('0') {
            return None;
        }
        self.at += digits;
        text.parse().ok().filter(|n| n / 10 < 100_000_000)
    }

    /// A repetition of the last item. `last` is where the repetition right
    /// before it starts, if there is one.
    fn repeat(
        &mut self,
        min: u32,
        max: Option<u32>,
        start: usize,
        last: Option<usize>,
    ) -> Parsed<()> {
        let lazy = self.eat("?");
        if let Some(first) = last {
            return self.err(PatternErrorKind::StackedRepeat, first);
        }
        if max.is_some_and(|m| m < min) || max.unwrap_or(min).max(min) > MAX_REPEAT {
            return self.err(PatternErrorKind::BadCount, start);
        }
        let Some(item) = self.items.pop() else {
            return self.err(PatternErrorKind::NothingToRepeat, start);
        };
        let times = max.unwrap_or(min).max(1);
        // At most 1000 × 1000: no overflow.
        let count = item.count * times;
        if count > MAX_REPEAT {
            return self.err(PatternErrorKind::BadCount, start);
        }
        // A weight is at most MAX_WEIGHT + 2 and `times` at most 1000.
        let weight = (item.weight + 2) * times;
        let node = Node::Repeat {
            node: Box::new(item.node),
            min,
            max,
            greedy: lazy == self.flags.swap,
        };
        let item = Item {
            node,
            depth: item.depth + 1,
            count,
            weight,
        };
        self.push(item, start)
    }

    /// `\` outside a class.
    fn escape(&mut self, start: usize) -> Parsed<()> {
        for (text, look) in [
            (r"\b", Look::Word),
            (r"\B", Look::NotWord),
            (r"\A", Look::TextStart),
            (r"\z", Look::TextEnd),
        ] {
            if self.eat(text) {
                return self.look(look, start);
            }
        }
        if self.eat(r"\C") {
            return self.err(PatternErrorKind::SingleByte, start);
        }
        if self.eat(r"\Q") {
            while !self.eat(r"\E") {
                let at = self.at;
                let Some(c) = self.next() else {
                    break;
                };
                self.literal(c, at)?;
            }
            return Ok(());
        }
        if let Some(class) = self.named_escape(start)? {
            return self.set(&class, start);
        }
        match self.character(start)? {
            Some(c) => self.literal(c, start),
            None => self.set(&ClassUnicode::empty(), start),
        }
    }

    /// `\d`, `\p{…}` and their like, in a class or outside one.
    fn named_escape(&mut self, start: usize) -> Parsed<Option<ClassUnicode>> {
        if !self.rest().starts_with('\\') {
            return Ok(None);
        }
        let Some(letter) = self.rest()[1..].chars().next() else {
            return Ok(None);
        };
        let class = match letter {
            'd' | 'D' => ranges(&[('0', '9')]),
            's' | 'S' => ranges(&[('\t', '\n'), ('\u{C}', '\r'), (' ', ' ')]),
            'w' | 'W' => word(),
            'p' | 'P' => {
                self.at += 2;
                return self.property(letter == 'P', start).map(Some);
            }
            _ => return Ok(None),
        };
        self.at += 2;
        self.group_class(class, letter.is_ascii_uppercase(), start)
            .map(Some)
    }

    /// Folds a named class if the flags say so, then negates it if asked:
    /// in that order, as RE2 does.
    fn group_class(
        &mut self,
        mut class: ClassUnicode,
        not: bool,
        start: usize,
    ) -> Parsed<ClassUnicode> {
        if self.flags.fold {
            self.fold(&mut class, start)?;
        }
        if not {
            class.negate();
        }
        Ok(class)
    }

    /// The name after `\p` or `\P`, and its class.
    fn property(&mut self, mut not: bool, start: usize) -> Parsed<ClassUnicode> {
        let name = if self.eat("{") {
            let Some(len) = self.rest().find('}') else {
                self.at = self.text.len();
                return self.err(PatternErrorKind::UnknownClass, start);
            };
            let name = &self.rest()[..len];
            self.at += len + 1;
            name
        } else {
            let from = self.at;
            self.next();
            &self.text[from..self.at]
        };
        let name = match name.strip_prefix('^') {
            Some(name) => {
                not = !not;
                name
            }
            None => name,
        };
        match unicode_class(name) {
            Some(class) => self.group_class(class, not, start),
            None => self.err(PatternErrorKind::UnknownClass, start),
        }
    }

    /// An escape that stands for one code point. `None` is a surrogate,
    /// which RE2 accepts and no text holds.
    fn character(&mut self, start: usize) -> Parsed<Option<char>> {
        self.at += 1;
        let Some(c) = self.next() else {
            return self.err(PatternErrorKind::TrailingBackslash, start);
        };
        let c = match c {
            'a' => '\u{7}',
            'f' => '\u{C}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'v' => '\u{B}',
            '0'..='7' => {
                let octal = |p: &Self| p.peek().and_then(|c| c.to_digit(8));
                // A single digit other than 0 would be a back-reference.
                if c != '0' && octal(self).is_none() {
                    return self.err(PatternErrorKind::BadEscape, start);
                }
                let mut code = c as u32 - '0' as u32;
                for _ in 0..2 {
                    let Some(d) = octal(self) else {
                        break;
                    };
                    self.at += 1;
                    code = code * 8 + d;
                }
                return Ok(char::from_u32(code));
            }
            'x' => return self.hex(start),
            c if c.is_ascii() && !c.is_ascii_alphanumeric() => c,
            _ => return self.err(PatternErrorKind::BadEscape, start),
        };
        Ok(Some(c))
    }

    /// The digits of `\xHH` or `\x{H…}`.
    fn hex(&mut self, start: usize) -> Parsed<Option<char>> {
        let (least, braced) = if self.eat("{") { (1, true) } else { (2, false) };
        let mut code = 0u32;
        let mut digits = 0;
        while let Some(d) = self.peek().and_then(|c| c.to_digit(16)) {
            if !braced && digits == 2 {
                break;
            }
            self.at += 1;
            digits += 1;
            code = code * 16 + d;
            if code > u32::from(char::MAX) {
                return self.err(PatternErrorKind::BadEscape, start);
            }
        }
        if digits < least || braced && !self.eat("}") {
            return self.err(PatternErrorKind::BadEscape, start);
        }
        Ok(char::from_u32(code))
    }

    /// `[…]`.
    fn class(&mut self, start: usize) -> Parsed<ClassUnicode> {
        self.at += 1;
        let not = self.eat("^");
        let mut parts = Vec::new();
        let mut first = true;
        loop {
            let at = self.at;
            match self.peek() {
                None => return self.err(PatternErrorKind::UnclosedClass, start),
                Some(']') if !first => {
                    self.at += 1;
                    break;
                }
                Some(_) => {}
            }
            first = false;
            let named = match self.posix(at)? {
                Some(named) => Some(named),
                None => self.named_escape(at)?,
            };
            if let Some(named) = named {
                self.read = self.read.saturating_add(named.ranges().len() as u32);
                if self.read > MAX_WEIGHT {
                    return self.err(PatternErrorKind::TooLarge, start);
                }
                parts.extend(named.iter().copied());
                continue;
            }
            let (from, to) = self.range(start)?;
            // The surrogates between the ends, if any, fall away.
            let from = char::from_u32(from).unwrap_or('\u{E000}');
            let to = char::from_u32(to).unwrap_or('\u{D7FF}');
            if from <= to {
                let mut range = ranges(&[(from, to)]);
                if self.flags.fold {
                    self.fold(&mut range, at)?;
                }
                parts.extend(range.iter().copied());
            }
        }
        // Sorted and merged once, so that a long class stays linear.
        let mut class = ClassUnicode::new(parts);
        if not {
            class.negate();
        }
        Ok(class)
    }

    /// One character of a class or a range of them, as code points.
    fn range(&mut self, class: usize) -> Parsed<(u32, u32)> {
        let at = self.at;
        let from = self.class_character(class)?;
        // `-` before the final `]` is itself.
        let rest = self.rest().as_bytes();
        if rest.len() < 2 || rest[0] != b'-' || rest[1] == b']' {
            return Ok((from, from));
        }
        self.at += 1;
        let to = self.class_character(class)?;
        if to < from {
            return self.err(PatternErrorKind::BadRange, at);
        }
        Ok((from, to))
    }

    fn class_character(&mut self, class: usize) -> Parsed<u32> {
        let at = self.at;
        match self.peek() {
            None => self.err(PatternErrorKind::UnclosedClass, class),
            Some('\\') => {
                let c = self.character(at)?;
                // A surrogate written `\x{D800}` keeps its place in a
                // range; the number is read again from its digits.
                Ok(c.map_or_else(|| self.surrogate(at), u32::from))
            }
            Some(c) => {
                self.at += c.len_utf8();
                Ok(u32::from(c))
            }
        }
    }

    /// The code point of the escape `\x{…}` that was just read, known to
    /// be a surrogate.
    fn surrogate(&self, at: usize) -> u32 {
        let digits = self.text[at..self.at]
            .trim_start_matches(r"\x{")
            .trim_end_matches('}');
        u32::from_str_radix(digits, 16).unwrap_or(0xD800)
    }

    /// `[:name:]` or `[:^name:]` in a class. A `[:` that no `:]` follows
    /// anywhere is two characters.
    fn posix(&mut self, start: usize) -> Parsed<Option<ClassUnicode>> {
        if !self.posix_ends || !self.rest().starts_with("[:") {
            return Ok(None);
        }
        let Some(len) = self.rest()[2..].find(":]") else {
            self.posix_ends = false;
            return Ok(None);
        };
        let name = &self.rest()[2..2 + len];
        self.at += len + 4;
        let (name, not) = match name.strip_prefix('^') {
            Some(name) => (name, true),
            None => (name, false),
        };
        let class = match name {
            "alnum" => ranges(&[('0', '9'), ('A', 'Z'), ('a', 'z')]),
            "alpha" => ranges(&[('A', 'Z'), ('a', 'z')]),
            "ascii" => ranges(&[('\0', '\u{7F}')]),
            "blank" => ranges(&[('\t', '\t'), (' ', ' ')]),
            "cntrl" => ranges(&[('\0', '\u{1F}'), ('\u{7F}', '\u{7F}')]),
            "digit" => ranges(&[('0', '9')]),
            "graph" => ranges(&[('!', '~')]),
            "lower" => ranges(&[('a', 'z')]),
            "print" => ranges(&[(' ', '~')]),
            "punct" => ranges(&[('!', '/'), (':', '@'), ('[', '`'), ('{', '~')]),
            "space" => ranges(&[('\t', '\r'), (' ', ' ')]),
            "upper" => ranges(&[('A', 'Z')]),
            "word" => word(),
            "xdigit" => ranges(&[('0', '9'), ('A', 'F'), ('a', 'f')]),
            _ => return self.err(PatternErrorKind::UnknownClass, start),
        };
        self.group_class(class, not, start).map(Some)
    }
}

/// Adds what the parent of `items` needs to know of them.
fn join(whole: &mut Item, items: &[Item]) {
    for i in items {
        whole.depth = whole.depth.max(i.depth);
        whole.count = whole.count.max(i.count);
        whole.weight = whole.weight.saturating_add(i.weight);
    }
}

fn ranges(list: &[(char, char)]) -> ClassUnicode {
    ClassUnicode::new(list.iter().map(|&(a, b)| ClassUnicodeRange::new(a, b)))
}

fn word() -> ClassUnicode {
    ranges(&[('0', '9'), ('A', 'Z'), ('_', '_'), ('a', 'z')])
}

/// The characters of a group name.
fn name_class() -> &'static CharSet {
    static NAME: std::sync::LazyLock<CharSet> = std::sync::LazyLock::new(|| {
        let mut all = ClassUnicode::empty();
        for name in ["Lu", "Ll", "Lt", "Lm", "Lo", "Nl", "Mn", "Mc", "Nd", "Pc"] {
            if let Some(class) = unicode_class(name) {
                all.union(&class);
            }
        }
        CharSet::of(&all)
    });
    &NAME
}

/// The class `\p{name}` names, if RE2 knows the name.
fn unicode_class(name: &str) -> Option<ClassUnicode> {
    if name == "Any" {
        return Some(ranges(&[('\0', char::MAX)]));
    }
    if CATEGORIES.binary_search(&name).is_ok() {
        return match name {
            // Scalar values are never surrogates.
            "Cs" => Some(ClassUnicode::empty()),
            // The crate counts unassigned code points in; RE2 does not.
            "C" => {
                let mut class = table("gc=Cc")?;
                class.union(&table("gc=Cf")?);
                class.union(&table("gc=Co")?);
                Some(class)
            }
            _ => table(&format!("gc={name}")),
        };
    }
    SCRIPTS
        .binary_search(&name)
        .is_ok()
        .then(|| table(&format!("sc={name}")))?
}

/// The class the crate's tables give a property.
fn table(property: &str) -> Option<ClassUnicode> {
    match regex_syntax::parse(&format!(r"\p{{{property}}}"))
        .ok()?
        .into_kind()
    {
        HirKind::Class(Class::Unicode(class)) => Some(class),
        // A class of one character is a literal to the crate.
        HirKind::Literal(l) => {
            let c = std::str::from_utf8(&l.0).ok()?.chars().next()?;
            Some(ranges(&[(c, c)]))
        }
        _ => None,
    }
}

/// The general categories RE2 knows, in byte order.
const CATEGORIES: [&str; 36] = [
    "C", "Cc", "Cf", "Co", "Cs", "L", "Ll", "Lm", "Lo", "Lt", "Lu", "M", "Mc", "Me", "Mn", "N",
    "Nd", "Nl", "No", "P", "Pc", "Pd", "Pe", "Pf", "Pi", "Po", "Ps", "S", "Sc", "Sk", "Sm", "So",
    "Z", "Zl", "Zp", "Zs",
];

/// The scripts RE2 knows, in byte order.
const SCRIPTS: [&str; 163] = [
    "Adlam",
    "Ahom",
    "Anatolian_Hieroglyphs",
    "Arabic",
    "Armenian",
    "Avestan",
    "Balinese",
    "Bamum",
    "Bassa_Vah",
    "Batak",
    "Bengali",
    "Bhaiksuki",
    "Bopomofo",
    "Brahmi",
    "Braille",
    "Buginese",
    "Buhid",
    "Canadian_Aboriginal",
    "Carian",
    "Caucasian_Albanian",
    "Chakma",
    "Cham",
    "Cherokee",
    "Chorasmian",
    "Common",
    "Coptic",
    "Cuneiform",
    "Cypriot",
    "Cypro_Minoan",
    "Cyrillic",
    "Deseret",
    "Devanagari",
    "Dives_Akuru",
    "Dogra",
    "Duployan",
    "Egyptian_Hieroglyphs",
    "Elbasan",
    "Elymaic",
    "Ethiopic",
    "Georgian",
    "Glagolitic",
    "Gothic",
    "Grantha",
    "Greek",
    "Gujarati",
    "Gunjala_Gondi",
    "Gurmukhi",
    "Han",
    "Hangul",
    "Hanifi_Rohingya",
    "Hanunoo",
    "Hatran",
    "Hebrew",
    "Hiragana",
    "Imperial_Aramaic",
    "Inherited",
    "Inscriptional_Pahlavi",
    "Inscriptional_Parthian",
    "Javanese",
    "Kaithi",
    "Kannada",
    "Katakana",
    "Kawi",
    "Kayah_Li",
    "Kharoshthi",
    "Khitan_Small_Script",
    "Khmer",
    "Khojki",
    "Khudawadi",
    "Lao",
    "Latin",
    "Lepcha",
    "Limbu",
    "Linear_A",
    "Linear_B",
    "Lisu",
    "Lycian",
    "Lydian",
    "Mahajani",
    "Makasar",
    "Malayalam",
    "Mandaic",
    "Manichaean",
    "Marchen",
    "Masaram_Gondi",
    "Medefaidrin",
    "Meetei_Mayek",
    "Mende_Kikakui",
    "Meroitic_Cursive",
    "Meroitic_Hieroglyphs",
    "Miao",
    "Modi",
    "Mongolian",
    "Mro",
    "Multani",
    "Myanmar",
    "Nabataean",
    "Nag_Mundari",
    "Nandinagari",
    "New_Tai_Lue",
    "Newa",
    "Nko",
    "Nushu",
    "Nyiakeng_Puachue_Hmong",
    "Ogham",
    "Ol_Chiki",
    "Old_Hungarian",
    "Old_Italic",
    "Old_North_Arabian",
    "Old_Permic",
    "Old_Persian",
    "Old_Sogdian",
    "Old_South_Arabian",
    "Old_Turkic",
    "Old_Uyghur",
    "Oriya",
    "Osage",
    "Osmanya",
    "Pahawh_Hmong",
    "Palmyrene",
    "Pau_Cin_Hau",
    "Phags_Pa",
    "Phoenician",
    "Psalter_Pahlavi",
    "Rejang",
    "Runic",
    "Samaritan",
    "Saurashtra",
    "Sharada",
    "Shavian",
    "Siddham",
    "SignWriting",
    "Sinhala",
    "Sogdian",
    "Sora_Sompeng",
    "Soyombo",
    "Sundanese",
    "Syloti_Nagri",
    "Syriac",
    "Tagalog",
    "Tagbanwa",
    "Tai_Le",
    "Tai_Tham",
    "Tai_Viet",
    "Takri",
    "Tamil",
    "Tangsa",
    "Tangut",
    "Telugu",
    "Thaana",
    "Thai",
    "Tibetan",
    "Tifinagh",
    "Tirhuta",
    "Toto",
    "Ugaritic",
    "Vai",
    "Vithkuqi",
    "Wancho",
    "Warang_Citi",
    "Yezidi",
    "Yi",
    "Zanabazar_Square",
];
