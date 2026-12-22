//! All the matches of a pattern in a text, in time linear in the text.
//!
//! Searching again from the end of each match is quadratic at worst, with
//! any engine: `.*[^A-Z]|[A-Z]` on a run of `A`s reads to the end of the
//! text, finds that its first branch fails, and reports one letter; the
//! next search does the same from the next letter. The `regex` crate
//! documents O(m · n²) for its iterators, m being the pattern's size.
//!
//! [`Sweep`] reads the text twice instead. Backwards, it notes for every
//! position which character sets of the pattern can take the character
//! there and still reach a match: whether a match starts at a position, and
//! which way a search should go, is then known without looking ahead. Then
//! forwards, it takes at each position the first way, in the order of
//! preference, that is known to succeed. It never gives up a character it
//! took, so the matches of the whole text cost one pass.
//!
//! A sweep of one match, whose ends are known, gives its groups
//! ([`Sweep::of_match`]).
//!
//! The matches are those of repeated leftmost-first searches: the same the
//! `regex` crate's iterators and RE2's `GlobalReplace` find, with the same
//! groups. The tests below compare them on random patterns and texts.
//!
//! # Cost
//!
//! The backward pass is a deterministic automaton built as it runs, whose
//! states are sets of the pattern's instructions: a table lookup per
//! character once the states exist, and O(m) for each new one. Its states
//! are kept up to a size ([`CACHE_BYTES`]) and forgotten when they pass it.
//! Noting a state for every position of a large text would take four times
//! its size, so the text is cut into blocks, of about half as many bytes as
//! states are kept, or fewer. The first backward pass only marks the text:
//! it keeps the state at no more places than there are states kept, or than
//! [`MIN_MARKS`] if that is more. When the forward pass comes to a stretch
//! between two marks, that is marked in the same way, until what is left
//! before the nearest mark is one block, whose states are noted.
//!
//! One round of marks is enough for most patterns and texts, and five are
//! for any pattern and a text of 2³¹ bytes: each leaves, before the nearest
//! mark, one part in [`MIN_MARKS`] of the stretch and a few bytes at most.
//! In all a character is read backwards at most six times, the last to note
//! its state, and forwards once: O(m · n) time.
//!
//! The memory is O(m), whatever the text. A state is m bits and a number for
//! each class of characters, of which there are O(m); all of them take a few
//! times [`CACHE_BYTES`], or are fewer than twice [`MIN_STATES`]. A mark is
//! m bits, and there are at most five rounds of them. The notes are a number
//! for each byte of a block.
//!
//! # Alternatives rejected
//!
//! - **Bounding how far a repeated search may look**: the answer itself can
//!   depend on the last character of the text, so a bound changes matches.
//! - **"Earliest" searches**, the crate's own suggestion: other matches than
//!   leftmost-first ones.
//! - **This engine for every search**: the crate finds the first matches of
//!   a large text much faster, with vector instructions. [`super::Pattern`]
//!   lets it read a text a fixed number of times before turning to this one.
//! - **Noting the end of the match at every position instead** (one pass
//!   that carries priorities backwards): the state must then hold an order
//!   of instructions, not a set, and there are many more such states.

use rustc_hash::FxHashMap;

use super::re2::{CharSet, Look, Node, Syntax};

/// How much memory the automaton's states may take before they are
/// forgotten.
const CACHE_BYTES: usize = 4 << 20;

/// The least number of states kept, whatever their size.
const MIN_STATES: usize = 8;

/// The most bytes of text whose states are noted at a time.
const MAX_BLOCK: usize = 1 << 16;

/// The most marks set in one pass over a stretch of text, unless more
/// states than that are kept.
const MIN_MARKS: usize = 64;

/// What a block may be longer than its size: the last character read can
/// begin before its end.
const OVER: usize = char::MAX_LEN_UTF8 - 1;

/// One step of a compiled pattern.
#[derive(Clone, Copy, Debug)]
enum Inst {
    /// Takes a character of a set. `bit` numbers these instructions.
    Set { set: u32, bit: u32, next: u32 },
    /// Goes on if the assertion holds.
    Look { look: Look, next: u32 },
    /// Goes both ways, `first` preferred.
    Split { first: u32, second: u32 },
    /// Notes the position: where a group starts (even) or ends (odd).
    Save { slot: u32, next: u32 },
    /// The end of a match.
    Match,
}

/// What an assertion must know of a character beside its position.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Kind {
    /// No character: an end of the text.
    Edge,
    /// A line feed.
    Line,
    /// An ASCII word character.
    Word,
    /// Any other, and every one when the pattern has no assertion.
    Other,
}

fn holds(look: Look, prev: Kind, next: Kind) -> bool {
    match look {
        Look::TextStart => prev == Kind::Edge,
        Look::TextEnd => next == Kind::Edge,
        Look::LineStart => matches!(prev, Kind::Edge | Kind::Line),
        Look::LineEnd => matches!(next, Kind::Edge | Kind::Line),
        Look::Word => (prev == Kind::Word) != (next == Kind::Word),
        Look::NotWord => (prev == Kind::Word) == (next == Kind::Word),
    }
}

/// A pattern compiled for [`Sweep`].
pub(super) struct Program {
    insts: Vec<Inst>,
    start: u32,
    /// The instructions of each `bit`.
    takers: Vec<u32>,
    sets: Vec<CharSet>,
    /// The instructions that lead to instruction `i`:
    /// `sources[source_ends[i]..source_ends[i + 1]]`.
    sources: Vec<u32>,
    source_ends: Vec<u32>,
    classes: Classes,
    looks: bool,
}

impl Program {
    pub(super) fn new(syntax: &Syntax) -> Program {
        let mut b = Builder {
            insts: vec![Inst::Match],
            takers: Vec::new(),
            sets: Vec::new(),
            set_ids: FxHashMap::default(),
            looks: false,
        };
        let start = b.add(&syntax.root, MATCH);
        let mut source_ends = vec![0u32; b.insts.len() + 1];
        let targets = |i: Inst| match i {
            Inst::Set { next, .. } | Inst::Look { next, .. } | Inst::Save { next, .. } => {
                [Some(next), None]
            }
            Inst::Split { first, second } => [Some(first), Some(second)],
            Inst::Match => [None, None],
        };
        // Counting sort by target: how many lead to each, then where each
        // one's sources end, then the sources, filled from the back.
        for to in b.insts.iter().flat_map(|&i| targets(i)).flatten() {
            source_ends[to as usize] += 1;
        }
        let mut sum = 0;
        for e in &mut source_ends {
            sum += *e;
            *e = sum;
        }
        let mut sources = vec![0; sum as usize];
        for (from, &inst) in b.insts.iter().enumerate() {
            for to in targets(inst).into_iter().flatten() {
                let e = &mut source_ends[to as usize];
                *e -= 1;
                sources[*e as usize] = from as u32;
            }
        }
        let classes = Classes::new(&b.sets, b.looks);
        Program {
            insts: b.insts,
            start,
            takers: b.takers,
            sets: b.sets,
            sources,
            source_ends,
            classes,
            looks: b.looks,
        }
    }

    fn sources(&self, i: u32) -> &[u32] {
        let i = i as usize;
        &self.sources[self.source_ends[i] as usize..self.source_ends[i + 1] as usize]
    }

    fn kind(&self, c: char) -> Kind {
        if !self.looks {
            Kind::Other
        } else if c == '\n' {
            Kind::Line
        } else if c.is_ascii_alphanumeric() || c == '_' {
            Kind::Word
        } else {
            Kind::Other
        }
    }

    fn edge(&self) -> Kind {
        if self.looks { Kind::Edge } else { Kind::Other }
    }
}

/// The index of [`Inst::Match`].
const MATCH: u32 = 0;

struct Builder<'s> {
    insts: Vec<Inst>,
    takers: Vec<u32>,
    sets: Vec<CharSet>,
    set_ids: FxHashMap<&'s CharSet, u32>,
    looks: bool,
}

impl<'s> Builder<'s> {
    fn push(&mut self, inst: Inst) -> u32 {
        self.insts.push(inst);
        (self.insts.len() - 1) as u32
    }

    fn split(&mut self, greedy: bool, more: u32, less: u32) -> u32 {
        let (first, second) = if greedy { (more, less) } else { (less, more) };
        self.push(Inst::Split { first, second })
    }

    /// Adds the instructions of `node` in front of `next`, and returns the
    /// first. At most [`Syntax::weight`] are added in all, and the
    /// recursion is as deep as the pattern nests.
    fn add(&mut self, node: &'s Node, next: u32) -> u32 {
        match node {
            Node::Empty => next,
            Node::Set(set) => {
                let sets = &mut self.sets;
                let set = *self.set_ids.entry(set).or_insert_with(|| {
                    sets.push(set.clone());
                    (sets.len() - 1) as u32
                });
                let bit = self.takers.len() as u32;
                let i = self.push(Inst::Set { set, bit, next });
                self.takers.push(i);
                i
            }
            &Node::Look(look) => {
                self.looks = true;
                self.push(Inst::Look { look, next })
            }
            Node::Group(n, node) => {
                let slot = 2 * (n - 1);
                let end = self.push(Inst::Save {
                    slot: slot + 1,
                    next,
                });
                let next = self.add(node, end);
                self.push(Inst::Save { slot, next })
            }
            &Node::Repeat {
                ref node,
                min,
                max,
                greedy,
            } => {
                let (mut at, copies) = match max {
                    None => {
                        // The last copy loops, and an `x*` whose `x` can be
                        // empty is `(x+)?`: as a loop that starts with the
                        // choice, an empty `x` would lead back to a choice
                        // already made, and lose its rank.
                        let round = self.split(greedy, MATCH, next);
                        let first = self.add(node, round);
                        self.insts[round as usize] = if greedy {
                            Inst::Split {
                                first,
                                second: next,
                            }
                        } else {
                            Inst::Split {
                                first: next,
                                second: first,
                            }
                        };
                        match min {
                            0 if nullable(node) => (self.split(greedy, first, next), 0),
                            0 => (round, 0),
                            _ => (first, min - 1),
                        }
                    }
                    Some(max) => {
                        let mut at = next;
                        for _ in min..max {
                            let more = self.add(node, at);
                            at = self.split(greedy, more, next);
                        }
                        (at, min)
                    }
                };
                for _ in 0..copies {
                    at = self.add(node, at);
                }
                at
            }
            Node::Concat(nodes) => nodes.iter().rev().fold(next, |next, n| self.add(n, next)),
            Node::Alternate(nodes) => {
                let firsts: Vec<u32> = nodes.iter().map(|n| self.add(n, next)).collect();
                firsts
                    .into_iter()
                    .rev()
                    .reduce(|second, first| self.push(Inst::Split { first, second }))
                    .unwrap_or(next)
            }
        }
    }
}

/// Whether a node can match the empty text (assertions count as if they
/// held).
fn nullable(node: &Node) -> bool {
    match node {
        Node::Empty | Node::Look(_) => true,
        Node::Set(_) => false,
        Node::Group(_, node) => nullable(node),
        Node::Repeat { node, min, .. } => *min == 0 || nullable(node),
        Node::Concat(nodes) => nodes.iter().all(nullable),
        Node::Alternate(nodes) => nodes.iter().any(nullable),
    }
}

/// Characters no instruction tells apart, numbered: a column of the
/// automaton's table each.
struct Classes {
    ascii: [u32; 128],
    /// Beyond ASCII: where each run of one class starts, from U+0080, and
    /// the class.
    high: Vec<(char, u32)>,
    /// One character of each class.
    samples: Vec<char>,
}

impl Classes {
    fn new(sets: &[CharSet], looks: bool) -> Classes {
        // Where each set begins and ends, as (code point, set).
        let mut cuts: Vec<(u32, u32)> = Vec::new();
        let mut cut = |ranges: &[(char, char)], set: u32| {
            for &(a, b) in ranges {
                cuts.extend([(u32::from(a), set), (u32::from(b) + 1, set)]);
            }
        };
        for (i, set) in sets.iter().enumerate() {
            cut(set.ranges(), i as u32);
        }
        if looks {
            // Assertions tell these apart as well.
            let n = sets.len() as u32;
            cut(&[('\n', '\n')], n);
            cut(&[('0', '9'), ('A', 'Z'), ('_', '_'), ('a', 'z')], n + 1);
        }
        cuts.sort_unstable();
        // Walk the code points; `key` stands for the sets that hold the
        // current one. Entering or leaving a set goes to the key noted for
        // that step, or to a new one, noted for both directions: leaving
        // comes back to where entering started. Two keys can stand for the
        // same sets when they were entered in another order. That costs a
        // column, never a wrong answer, and keeps this step linear.
        let mut steps: FxHashMap<(u32, u32), u32> = FxHashMap::default();
        let mut keys = 1;
        let mut key = 0;
        let mut ids: FxHashMap<u32, u32> = FxHashMap::default();
        let mut samples = Vec::new();
        let mut ascii = [0; 128];
        let mut high = Vec::new();
        let mut cuts = cuts.into_iter().peekable();
        let mut from = 0;
        while from <= u32::from(char::MAX) {
            // A run that starts among the surrogates starts after them.
            let first = char::from_u32(from).unwrap_or('\u{E000}');
            while let Some(&(_, set)) = cuts.peek().filter(|c| c.0 <= u32::from(first)) {
                cuts.next();
                let to = *steps.entry((key, set)).or_insert(keys);
                if to == keys {
                    keys += 1;
                    steps.insert((to, set), key);
                }
                key = to;
            }
            // The run ends where the next cut is. One that begins past the
            // last character ends the walk.
            let end = cuts.peek().map_or(u32::from(char::MAX) + 1, |c| c.0);
            let id = *ids.entry(key).or_insert_with(|| {
                samples.push(first);
                (samples.len() - 1) as u32
            });
            for c in from..end.min(128) {
                ascii[c as usize] = id;
            }
            if end > 128 {
                let first = first.max('\u{80}');
                if high.last().is_none_or(|&(_, last)| last != id) {
                    high.push((first, id));
                }
            }
            from = end;
        }
        Classes {
            ascii,
            high,
            samples,
        }
    }

    #[inline]
    fn of(&self, c: char) -> u32 {
        if c.is_ascii() {
            self.ascii[c as usize]
        } else {
            let i = self.high.partition_point(|run| run.0 <= c);
            self.high[i - 1].1
        }
    }
}

/// The states of the backward automaton.
///
/// The state at a position is the set of [`Inst::Set`] instructions that
/// can take the character there and still reach the end of a match, with
/// the kind of that character.
struct States {
    /// `words` words of bits for each state.
    bits: Vec<u64>,
    kinds: Vec<Kind>,
    /// Whether a match starts here, by the kind of the character before;
    /// `None` until it is asked.
    starts: Vec<[Option<bool>; 4]>,
    /// The state one character back, by its class: a row for each state.
    back: Vec<u32>,
    ids: FxHashMap<(Kind, Box<[u64]>), u32>,
    words: usize,
    /// The number of states kept.
    capacity: usize,
    seen: Seen,
    work: Vec<u32>,
    next: Vec<u64>,
}

/// No state yet.
const NONE: u32 = u32::MAX;

impl States {
    /// Keeps states of up to `cache` bytes in all, but at least a few.
    fn new(program: &Program, cache: usize) -> States {
        let words = program.takers.len().div_ceil(64);
        let size = 2 * 8 * words + 4 * program.classes.samples.len() + 64;
        States {
            bits: Vec::new(),
            kinds: Vec::new(),
            starts: Vec::new(),
            back: Vec::new(),
            ids: FxHashMap::default(),
            words,
            capacity: (cache / size).max(MIN_STATES),
            seen: Seen::new(program.insts.len()),
            work: Vec::new(),
            next: vec![0; words],
        }
    }

    fn clear(&mut self) {
        self.bits.clear();
        self.kinds.clear();
        self.starts.clear();
        self.back.clear();
        self.ids.clear();
    }

    fn is_full(&self) -> bool {
        self.kinds.len() >= self.capacity
    }

    fn bits(&self, state: u32) -> &[u64] {
        &self.bits[state as usize * self.words..][..self.words]
    }

    /// The state with these contents.
    fn state(&mut self, program: &Program, kind: Kind, bits: Box<[u64]>) -> u32 {
        let new = self.kinds.len() as u32;
        self.bits.extend_from_slice(&bits);
        let id = *self.ids.entry((kind, bits)).or_insert(new);
        if id == new {
            self.kinds.push(kind);
            self.starts.push([None; 4]);
            let row = program.classes.samples.len();
            self.back.resize(self.back.len() + row, NONE);
        } else {
            self.bits.truncate(new as usize * self.words);
        }
        id
    }

    /// The state before a character of `class`, in front of `state`.
    #[inline]
    fn step(&mut self, program: &Program, state: u32, class: u32) -> u32 {
        let cell = state as usize * program.classes.samples.len() + class as usize;
        match self.back[cell] {
            NONE => {
                let to = self.build(program, state, class);
                self.back[cell] = to;
                to
            }
            to => to,
        }
    }

    #[cold]
    fn build(&mut self, program: &Program, state: u32, class: u32) -> u32 {
        let c = program.classes.samples[class as usize];
        let (prev, next) = (program.kind(c), self.kinds[state as usize]);
        // From everything that succeeds after the character, back over the
        // steps that take none, to the instructions that take it.
        self.seen.clear();
        self.work.clear();
        self.work.push(MATCH);
        for (i, &word) in self.bits[state as usize * self.words..][..self.words]
            .iter()
            .enumerate()
        {
            let mut word = word;
            while word != 0 {
                let bit = i * 64 + word.trailing_zeros() as usize;
                self.work.push(program.takers[bit]);
                word &= word - 1;
            }
        }
        self.next.fill(0);
        while let Some(to) = self.work.pop() {
            for &from in program.sources(to) {
                let passes = match program.insts[from as usize] {
                    Inst::Set { set, bit, .. } => {
                        if program.sets[set as usize].contains(c) {
                            self.next[bit as usize / 64] |= 1 << (bit % 64);
                        }
                        false
                    }
                    Inst::Look { look, .. } => holds(look, prev, next),
                    _ => true,
                };
                if passes && self.seen.insert(from) {
                    self.work.push(from);
                }
            }
        }
        let bits = self.next.as_slice().into();
        self.state(program, prev, bits)
    }
}

/// A set of instructions that is emptied in no time.
struct Seen {
    marks: Vec<u32>,
    round: u32,
}

impl Seen {
    fn new(len: usize) -> Seen {
        Seen {
            marks: vec![0; len],
            round: 1,
        }
    }

    fn clear(&mut self) {
        self.round = self.round.checked_add(1).unwrap_or_else(|| {
            self.marks.fill(0);
            1
        });
    }

    /// Whether `i` was not in the set yet.
    #[inline]
    fn insert(&mut self, i: u32) -> bool {
        std::mem::replace(&mut self.marks[i as usize], self.round) != self.round
    }
}

/// A state of the backward pass, kept until the forward pass has gone by.
struct Mark {
    at: usize,
    kind: Kind,
    bits: Box<[u64]>,
}

/// The matches of a pattern in a text, from a position on.
pub(super) struct Sweep<'p, 't> {
    program: &'p Program,
    text: &'t str,
    /// Where the next match may start, or `None` when there is no more.
    at: Option<usize>,
    /// Where the last match ended: an empty one may not follow it there.
    last_end: Option<usize>,
    states: States,
    /// The marks not passed yet, the nearest last. The first is the end of
    /// `text`, and is never taken away.
    marks: Vec<Mark>,
    /// The state at each byte of the block, from its end back: the first
    /// `held` are filled.
    noted: Vec<u32>,
    held: usize,
    block: usize,
    /// The ways not taken yet from a position, each with the length of
    /// `trail` when it was passed.
    ways: Vec<(u32, usize)>,
    /// The slots noted on the way from a position.
    trail: Vec<u32>,
}

impl<'p, 't> Sweep<'p, 't> {
    /// Starts at byte `at`, the last match having ended at `last_end`.
    pub(super) fn new(
        program: &'p Program,
        text: &'t str,
        at: Option<usize>,
        last_end: Option<usize>,
    ) -> Sweep<'p, 't> {
        Sweep::limited(program, text, program.edge(), at, last_end, CACHE_BYTES)
    }

    /// For the groups of one match: the one a search found at bytes `start`
    /// to `end` of the text. It is the first that [`Sweep::next`] finds.
    ///
    /// Only the match is read, and the characters beside it. The search took
    /// the first of all ways to match from `start`, in the order of
    /// preference, and it ends at `end`; so it is also the first of those
    /// that end there or before, which are the ones seen here.
    pub(super) fn of_match(
        program: &'p Program,
        text: &'t str,
        start: usize,
        end: usize,
    ) -> Sweep<'p, 't> {
        Sweep::of_match_limited(program, text, start, end, CACHE_BYTES)
    }

    fn of_match_limited(
        program: &'p Program,
        text: &'t str,
        start: usize,
        end: usize,
        cache: usize,
    ) -> Sweep<'p, 't> {
        let (text, rest) = text.split_at(end);
        let next = rest.chars().next();
        let next = next.map_or(program.edge(), |c| program.kind(c));
        Sweep::limited(program, text, next, Some(start), None, cache)
    }

    /// As [`Sweep::new`], with a cache of a given size, on a text before a
    /// character of the kind `next`.
    fn limited(
        program: &'p Program,
        text: &'t str,
        next: Kind,
        at: Option<usize>,
        last_end: Option<usize>,
        cache: usize,
    ) -> Sweep<'p, 't> {
        let states = States::new(program, cache);
        let end = Mark {
            at: text.len(),
            kind: next,
            bits: vec![0; states.words].into(),
        };
        // So that a block adds at most half as many states again, and `OVER`.
        let block = (states.capacity / 2).min(MAX_BLOCK);
        let left = text.len() - at.unwrap_or(text.len());
        Sweep {
            program,
            text,
            at,
            last_end,
            states,
            marks: vec![end],
            noted: vec![NONE; block.min(left) + OVER + 1],
            held: 0,
            block,
            ways: Vec::new(),
            trail: Vec::new(),
        }
    }

    /// The state at a position. Positions are asked in ascending order.
    #[inline]
    fn state_at(&mut self, at: usize) -> u32 {
        match self.marks.last() {
            Some(end) if at <= end.at && end.at - at < self.held => self.noted[end.at - at],
            _ => self.fill(at),
        }
    }

    /// The nearest mark, with its state among the states kept.
    fn nearest(&mut self) -> (usize, u32) {
        if self.states.is_full() {
            self.states.clear();
        }
        // There is always one: see `marks`.
        let (at, kind, bits) = match self.marks.last() {
            Some(m) => (m.at, m.kind, m.bits.clone()),
            None => (self.text.len(), self.program.edge(), Box::default()),
        };
        (at, self.states.state(self.program, kind, bits))
    }

    /// Notes the states of the block that begins at `at`.
    #[cold]
    fn fill(&mut self, at: usize) -> u32 {
        while self.marks.len() > 1 && self.marks.last().is_some_and(|m| m.at < at) {
            self.marks.pop();
        }
        while self
            .marks
            .last()
            .is_some_and(|m| m.at - at > self.block + OVER)
        {
            self.mark(at);
        }
        let text = self.text;
        let (end, mut state) = self.nearest();
        self.noted[0] = state;
        let mut pos = end;
        // The notes name the states, so none is forgotten on the way: there
        // may be as many too many as a block has characters.
        for c in text[at..end].chars().rev() {
            state = self
                .states
                .step(self.program, state, self.program.classes.of(c));
            pos -= c.len_utf8();
            // Only the entry of a character's first byte is ever read.
            self.noted[end - pos] = state;
        }
        self.held = end - at + 1;
        state
    }

    /// Sets marks between `at` and the nearest one, no closer to each other
    /// than a block. The stretch must be longer than a block and `OVER`, so
    /// that there is room for one.
    fn mark(&mut self, at: usize) {
        let text = self.text;
        let (mut end, mut state) = self.nearest();
        let most = self.states.capacity.max(MIN_MARKS);
        let gap = (end - at).div_ceil(most).max(self.block);
        let mut pos = end;
        for c in text[at..end].chars().rev() {
            let far = end - pos >= gap;
            if far || self.states.is_full() {
                let kind = self.states.kinds[state as usize];
                let bits: Box<[u64]> = self.states.bits(state).into();
                if self.states.is_full() {
                    self.states.clear();
                    state = self.states.state(self.program, kind, bits.clone());
                }
                if far {
                    self.marks.push(Mark {
                        at: pos,
                        kind,
                        bits,
                    });
                    end = pos;
                }
            }
            state = self
                .states
                .step(self.program, state, self.program.classes.of(c));
            pos -= c.len_utf8();
        }
    }

    /// The first way from instruction `from` that succeeds, in the order of
    /// preference: the instruction that takes the next character, or
    /// [`MATCH`]. The slots passed are left in `trail`.
    #[inline]
    fn follow(&mut self, from: u32, state: u32, prev: Kind) -> Option<u32> {
        let next = self.states.kinds[state as usize];
        let bits = &self.states.bits[state as usize * self.states.words..];
        self.states.seen.clear();
        self.ways.clear();
        self.trail.clear();
        let mut at = from;
        loop {
            let onward = if self.states.seen.insert(at) {
                match self.program.insts[at as usize] {
                    Inst::Match => return Some(at),
                    Inst::Set { bit, .. } => {
                        if bits[bit as usize / 64] >> (bit % 64) & 1 == 1 {
                            return Some(at);
                        }
                        None
                    }
                    Inst::Look { look, next: to } => holds(look, prev, next).then_some(to),
                    Inst::Save { slot, next } => {
                        self.trail.push(slot);
                        Some(next)
                    }
                    Inst::Split { first, second } => {
                        self.ways.push((second, self.trail.len()));
                        Some(first)
                    }
                }
            } else {
                None
            };
            at = match onward {
                Some(to) => to,
                None => {
                    let (way, passed) = self.ways.pop()?;
                    self.trail.truncate(passed);
                    way
                }
            };
        }
    }

    /// Whether a match starts at a position with this state.
    #[inline]
    fn starts(&mut self, state: u32, prev: Kind) -> bool {
        if let Some(known) = self.states.starts[state as usize][prev as usize] {
            return known;
        }
        let found = self.follow(self.program.start, state, prev).is_some();
        self.states.starts[state as usize][prev as usize] = Some(found);
        found
    }

    /// Finds the next match. `slots` receives the bytes where it starts and
    /// ends, then those of each group that took part.
    pub(super) fn next(&mut self, slots: &mut [Option<usize>]) -> bool {
        while let Some(mut at) = self.at {
            let before = self.text[..at].chars().next_back();
            let mut prev = before.map_or(self.program.edge(), |c| self.program.kind(c));
            let mut state = self.state_at(at);
            while !self.starts(state, prev) {
                let Some(c) = self.text[at..].chars().next() else {
                    self.at = None;
                    return false;
                };
                prev = self.program.kind(c);
                at += c.len_utf8();
                state = self.state_at(at);
            }
            let start = at;
            slots.fill(None);
            let mut inst = self.program.start;
            // `starts` promises a way to the end, and each step keeps it.
            while let Some(way) = self.follow(inst, state, prev) {
                for &slot in &self.trail {
                    slots[2 + slot as usize] = Some(at);
                }
                let Inst::Set { next, .. } = self.program.insts[way as usize] else {
                    break;
                };
                let Some(c) = self.text[at..].chars().next() else {
                    break;
                };
                inst = next;
                prev = self.program.kind(c);
                at += c.len_utf8();
                state = self.state_at(at);
            }
            if start == at && self.last_end == Some(at) {
                self.at = after(self.text, at);
                continue;
            }
            self.at = Some(at);
            self.last_end = Some(at);
            slots[0] = Some(start);
            slots[1] = Some(at);
            return true;
        }
        false
    }
}

/// The position after the character at `at`, or `None` at the end.
pub(super) fn after(text: &str, at: usize) -> Option<usize> {
    text[at..].chars().next().map(|c| at + c.len_utf8())
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use proptest::test_runner::Config;

    use super::*;
    use crate::text::re2;

    type Found = Vec<Vec<Option<(usize, usize)>>>;

    /// Every match, with the spans of the whole and of each group.
    fn sweep(syntax: &Syntax, text: &str, cache: usize) -> Found {
        let program = Program::new(syntax);
        let mut sweep = Sweep::limited(&program, text, program.edge(), Some(0), None, cache);
        let mut slots = vec![None; 2 * (syntax.groups as usize + 1)];
        let mut found = Vec::new();
        while sweep.next(&mut slots) {
            found.push(slots.chunks(2).map(|s| s[0].zip(s[1])).collect());
        }
        found
    }

    /// The same matches, each swept alone.
    fn one_by_one(syntax: &Syntax, text: &str, matches: &Found, cache: usize) -> Found {
        let program = Program::new(syntax);
        let mut slots = vec![None; 2 * (syntax.groups as usize + 1)];
        let whole = |spans: &Vec<Option<(usize, usize)>>| spans[0].unwrap();
        let alone = |(start, end)| {
            let mut sweep = Sweep::of_match_limited(&program, text, start, end, cache);
            assert!(sweep.next(&mut slots));
            slots.chunks(2).map(|s| s[0].zip(s[1])).collect()
        };
        matches.iter().map(whole).map(alone).collect()
    }

    /// The same by the iterator of the `regex` crate.
    fn search(syntax: &Syntax, text: &str) -> Found {
        let engine = regex::Regex::new(&syntax.to_engine()).unwrap();
        let span = |m: regex::Match<'_>| (m.start(), m.end());
        engine
            .captures_iter(text)
            .map(|c| {
                (0..=syntax.groups as usize)
                    .map(|i| c.get(i).map(span))
                    .collect()
            })
            .collect()
    }

    fn agree(pattern: &str, text: &str) {
        let syntax = re2::check(pattern).unwrap();
        let expected = search(&syntax, text);
        assert_eq!(
            sweep(&syntax, text, CACHE_BYTES),
            expected,
            "{pattern:?} on {text:?}"
        );
        // With hardly any room, states are forgotten all the time and a
        // block is a few characters.
        assert_eq!(
            sweep(&syntax, text, 0),
            expected,
            "{pattern:?} on {text:?}, no cache"
        );
        for cache in [CACHE_BYTES, 0] {
            assert_eq!(
                one_by_one(&syntax, text, &expected, cache),
                expected,
                "{pattern:?} on {text:?}, one by one"
            );
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "compiling a pattern takes seconds there")]
    fn preference_and_groups_are_those_of_a_search() {
        for pattern in [
            "a|ab",
            "ab|a",
            "a*",
            "a*?",
            "a+?b",
            "(a)|b",
            "(a|b)*",
            "(a*)*",
            "(a*)+",
            "(a*?)*?",
            "(|a)*",
            "(|a)+",
            "(a|)*",
            "((a)|b)*",
            "(?:(a)|b)*",
            "(a){0}(b)",
            "(b)(a){0}",
            "(a?){3}",
            "(a{2}){2}",
            "a{2,3}?",
            "(a|b){2,}",
            "x*",
            "",
            "()",
            "(?:)|a",
            ".*b|a",
            "^",
            "$",
            "(?m)^",
            "(?m)$",
            "(?m)^.*$",
            r"\b",
            r"\B",
            r"\b.",
            r"(\b){3}a?",
            r"(?:\Ba|\bb)+",
            r"\A(a)|b\z",
            "(?i)É|a",
            "[^a]",
            "(?s).",
            "é+|a",
        ] {
            for text in [
                "",
                "a",
                "b",
                "ab",
                "aab",
                "abab\nba",
                "éaé bb\n",
                "\n\n",
                "baaaaab",
                "a_é9",
            ] {
                agree(pattern, text);
            }
        }
    }

    /// With no room for states a block is four bytes, so this text needs
    /// three rounds of marks: 64² blocks are fewer than it has.
    #[test]
    #[cfg_attr(miri, ignore = "compiling a pattern takes seconds there")]
    fn a_long_text_keeps_few_marks() {
        let mut seed = 1u32;
        let text: String = (0..30_000)
            .map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                ['a', 'a', 'a', 'b', 'é', '日', '😀', '\n'][(seed >> 16) as usize % 8]
            })
            .collect();
        for pattern in [
            "a|ab",
            "(?s).*b|(a)",
            "(?s).{700}|é",
            "[^b]*(b?)",
            r"\b|(?m:$)",
            "x|",
            "x",
        ] {
            let syntax = re2::check(pattern).unwrap();
            let expected = search(&syntax, &text);
            let program = Program::new(&syntax);
            let mut sweep = Sweep::limited(&program, &text, program.edge(), Some(0), None, 0);
            assert_eq!(sweep.block, 4);
            let mut slots = vec![None; 2 * (syntax.groups as usize + 1)];
            let (mut found, mut most) = (0, 0);
            while sweep.next(&mut slots) {
                let spans: Vec<_> = slots.chunks(2).map(|s| s[0].zip(s[1])).collect();
                assert_eq!(expected.get(found), Some(&spans), "{pattern:?}");
                found += 1;
                most = most.max(sweep.marks.len());
            }
            assert_eq!(found, expected.len(), "{pattern:?}");
            assert!(most <= 3 * MIN_MARKS + 1, "{pattern:?} kept {most} marks");
            // The room a list once had tells of states forgotten since.
            let room = sweep.states.kinds.capacity();
            assert!(room <= 2 * MIN_STATES, "{pattern:?} kept {room} states");
        }
    }

    /// Patterns over a small alphabet, so that they match often.
    fn pattern() -> impl Strategy<Value = String> {
        let leaf = prop_oneof![
            8 => prop::sample::select(vec!["a", "b", "é", " ", "ab"]),
            4 => prop::sample::select(vec![
                ".", "[ab]", "[^a]", r"\w", r"\W", r"\s", r"\d", "(?s:.)", "(?i:É|A)",
                r"[^\x{0}-\x{10FFFF}]",
            ]),
            3 => prop::sample::select(vec![
                "^", "$", r"\b", r"\B", r"\A", r"\z", "(?m:^)", "(?m:$)", "", "()",
            ]),
        ]
        .prop_map(str::to_owned);
        leaf.prop_recursive(5, 24, 4, |inner| {
            prop_oneof![
                3 => prop::collection::vec(inner.clone(), 1..4).prop_map(|v| v.concat()),
                2 => prop::collection::vec(inner.clone(), 2..4)
                    .prop_map(|v| format!("(?:{})", v.join("|"))),
                2 => inner.clone().prop_map(|p| format!("({p})")),
                3 => (inner, prop::sample::select(vec![
                    "*", "+", "?", "*?", "+?", "??", "{2}", "{0}", "{1,3}", "{0,2}?", "{2,}",
                ]))
                .prop_map(|(p, op)| format!("(?:{p}){op}")),
            ]
        })
    }

    fn text() -> impl Strategy<Value = String> {
        let c = prop::sample::select(vec!['a', 'a', 'b', 'A', 'é', 'É', ' ', '\n', '_', '7']);
        prop::collection::vec(c, 0..60).prop_map(|v| v.into_iter().collect())
    }

    proptest! {
        #![proptest_config(Config {
            cases: if cfg!(miri) { 4 } else { Config::default().cases * 8 },
            failure_persistence: None,
            ..Config::default()
        })]

        #[test]
        fn a_sweep_finds_what_repeated_searches_find(p in pattern(), t in text()) {
            prop_assume!(re2::check(&p).is_ok());
            agree(&p, &t);
        }
    }
}
