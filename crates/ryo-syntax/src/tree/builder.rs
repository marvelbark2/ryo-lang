//! The builders of green trees: [`GreenBuilder`], for tests and the
//! formatter, and [`GreenSink`], which the parser core builds into as it
//! goes. Both store elements in chunks ([`Elems`]), so that a tree grows
//! without copying what it already holds.

use std::sync::Arc;

use ryo_base::MAX_FILE_LEN;

use super::green::{
    CHECKPOINT_EVERY, CHUNK, CHUNK_MASK, CHUNK_SHIFT, Chunk, GAP_ESC, GAP_SHIFT, GreenData,
    GreenTree, HEADER_BYTES, NODE_BIT, SIZE_ESC, SIZE_SHIFT, TEXT_ESC, TEXT_SHIFT,
};
use super::trivia;
use crate::kinds::SyntaxKind;

/// The smallest room the first chunk is given when nothing is reserved.
const FIRST_CHUNK: usize = 64;

/// Bytes held on the heap changed: `Some(freed)` when they did, with
/// `freed` the bytes of an old buffer that was held together with its
/// replacement while it was copied (0 when nothing was copied).
type Grew = Option<usize>;

#[inline]
fn max_grew(a: Grew, b: Grew) -> Grew {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (x, None) => x,
        (None, y) => y,
    }
}

/// Pushes onto `v`, growing it to twice its capacity when full.
fn push_vec<T>(v: &mut Vec<T>, value: T) -> Grew {
    let mut grew = None;
    if v.len() == v.capacity() {
        let old = v.capacity();
        v.reserve_exact((old * 2).max(4) - v.len());
        grew = Some(old * std::mem::size_of::<T>());
    }
    v.push(value);
    grew
}

/// The bytes a shrink of `v` to its length copies (0 when it has no spare
/// room).
fn shrink_copy<T>(v: &Vec<T>) -> usize {
    if v.capacity() > v.len() {
        v.len() * std::mem::size_of::<T>()
    } else {
        0
    }
}

/// Shrinks `v` to its length; returns the bytes of the new buffer, held
/// together with the old one while copying.
fn shrink_vec<T>(v: &mut Vec<T>) -> usize {
    let copy = shrink_copy(v);
    v.shrink_to_fit();
    copy
}

/// Checks a token against the invariants of the green tree, with the
/// panics [`GreenBuilder::token`] documents.
#[inline(always)]
fn check_token(kind: SyntaxKind, gap: &str, text: &str) {
    assert!(kind.is_token(), "{kind:?} is not a token kind");
    assert!(
        trivia::is_trivia(gap),
        "the gap before a {kind:?} token is not trivia: {gap:?}"
    );
    if kind == SyntaxKind::EOF {
        assert!(text.is_empty(), "EOF has empty text");
    } else {
        assert!(!text.is_empty(), "a {kind:?} token has empty text");
    }
    if kind == SyntaxKind::NEWLINE {
        assert!(
            text == "\n" || text == "\r\n",
            "NEWLINE is one line terminator, not {text:?}"
        );
    } else if let Some(fixed) = kind.fixed_text() {
        assert!(
            text == fixed,
            "a {kind:?} token must read {fixed:?}, not {text:?}"
        );
    }
    // §2.7: a path is written in double quotes. A malformed one still
    // begins with its quote (SFI-40), but may lack the closing one, which
    // the tree cannot tell from a lexical error it does not record; the
    // parser core checks the closing quote where it knows the errors.
    debug_assert!(
        kind != SyntaxKind::PATH || text.starts_with('"'),
        "a PATH token begins with a double quote (§2.7), not {text:?}"
    );
}

/// The bytes of text the element `raw` at `index` covers itself (a token's
/// gap and text; nothing for a node), its escaped values in `long_text` and
/// `long_gap`.
#[inline(always)]
fn own_len(index: u32, raw: u32, long_text: &[(u32, u32)], long_gap: &[(u32, u32)]) -> u32 {
    if raw & NODE_BIT != 0 {
        return 0;
    }
    let side = |table: &[(u32, u32)]| match table.binary_search_by_key(&index, |(i, _)| *i) {
        Ok(p) => table[p].1,
        Err(_) => unreachable!("escaped value missing from its side table"),
    };
    let mut len = (raw >> TEXT_SHIFT) & TEXT_ESC;
    if len == TEXT_ESC {
        len = side(long_text);
    }
    let mut gap = (raw >> GAP_SHIFT) & GAP_ESC;
    if gap == GAP_ESC {
        gap = side(long_gap);
    }
    gap + len
}

/// Elements in chunks, with their checkpoints and side tables, as a builder
/// collects them.
#[derive(Debug, Default)]
struct Elems {
    /// Full chunks of [`CHUNK`] elements.
    chunks: Vec<Chunk>,
    /// The chunk being filled: its room, zeroed beyond the elements in it
    /// (`len` less those of the full chunks).
    cur: Vec<u32>,
    cur_checkpoints: Vec<u32>,
    len: u32,
    /// The bytes of text the elements cover.
    offset: u32,
    long_text: Vec<(u32, u32)>,
    long_gap: Vec<(u32, u32)>,
    long_size: Vec<(u32, u32)>,
    /// The element indexes of the open nodes.
    open: Vec<u32>,
    /// The elements added outside any node, and whether the first was a node.
    top: u32,
    top_node: bool,
    /// The number of elements reserved, which sizes the chunks to come.
    reserved: usize,
    /// Whether the bytes held changed since [`Elems::take_grown`] was last
    /// called, and the largest old buffer held together with its
    /// replacement meanwhile (0 when nothing was copied).
    grown: Grew,
}

impl std::fmt::Debug for Chunk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Chunk")
            .field("elems", &self.elems.len())
            .finish_non_exhaustive()
    }
}

impl Elems {
    fn with_capacity(elements: usize) -> Elems {
        Elems {
            chunks: Vec::with_capacity(elements.div_ceil(CHUNK)),
            reserved: elements,
            ..Elems::default()
        }
    }

    fn heap_bytes(&self) -> usize {
        let chunks: usize = self
            .chunks
            .iter()
            .map(|c| (c.elems.len() + c.checkpoints.len()) * 4)
            .sum();
        self.chunks.capacity() * std::mem::size_of::<Chunk>()
            + chunks
            + (self.cur.capacity() + self.cur_checkpoints.capacity()) * 4
            + (self.long_text.capacity() + self.long_gap.capacity() + self.long_size.capacity()) * 8
            + self.open.capacity() * 4
    }

    /// The room for the chunk after `len` elements: what is reserved, up to
    /// a whole chunk.
    fn next_room(&self) -> usize {
        let left = self.reserved.saturating_sub(self.len as usize);
        if left > 0 {
            left.min(CHUNK)
        } else if self.chunks.is_empty() {
            FIRST_CHUNK
        } else {
            CHUNK
        }
    }

    /// Notes that the bytes held changed, `freed` being an old buffer held
    /// together with its replacement.
    fn grew(&mut self, freed: Grew) {
        self.grown = max_grew(self.grown, freed);
    }

    /// Whether the bytes held changed since the last call; see
    /// [`Elems::grown`].
    #[inline(always)]
    fn take_grown(&mut self) -> Grew {
        self.grown.take()
    }

    /// The elements in the chunk being filled (none once sealed, when the
    /// last chunk is in the table).
    #[inline(always)]
    fn cur_len(&self) -> usize {
        (self.len as usize).saturating_sub(self.chunks.len() * CHUNK)
    }

    #[inline(always)]
    fn push(&mut self, raw: u32) {
        let used = self.cur_len();
        if used >= self.cur.len() {
            return self.push_slow(raw);
        }
        if used.is_multiple_of(CHECKPOINT_EVERY as usize) {
            if self.cur_checkpoints.len() == self.cur_checkpoints.capacity() {
                return self.push_slow(raw);
            }
            self.cur_checkpoints.push(self.offset);
        }
        self.cur[used] = raw;
        self.len += 1;
    }

    /// [`Elems::push`] at a chunk's end, a full buffer or a checkpoint.
    fn push_slow(&mut self, raw: u32) {
        let mut grew = None;
        if self.cur_len() == CHUNK {
            let elems = std::mem::take(&mut self.cur).into_boxed_slice();
            let checkpoints = std::mem::take(&mut self.cur_checkpoints).into_boxed_slice();
            grew = max_grew(
                grew,
                push_vec(&mut self.chunks, Chunk { elems, checkpoints }),
            );
        }
        let used = self.cur_len();
        if used == self.cur.len() {
            let old = self.cur.capacity();
            let room = if used == 0 {
                self.next_room()
            } else {
                (used * 2).min(CHUNK)
            };
            self.cur.reserve_exact(room - used);
            self.cur.resize(room, 0);
            grew = max_grew(grew, Some(old * 4));
        }
        if used.is_multiple_of(CHECKPOINT_EVERY as usize) {
            let cps = &mut self.cur_checkpoints;
            if cps.len() == cps.capacity() {
                let old = cps.capacity();
                let room = self.cur.len().div_ceil(CHECKPOINT_EVERY as usize);
                cps.reserve_exact(room.max(old + 1) - cps.len());
                grew = max_grew(grew, Some(old * 4));
            }
            cps.push(self.offset);
        }
        self.cur[used] = raw;
        self.len += 1;
        self.grew(grew);
    }

    /// Cuts the chunk being filled to the elements in it.
    fn cut_cur(&mut self) {
        let used = self.cur_len();
        self.cur.truncate(used);
    }

    #[inline(always)]
    fn get_mut(&mut self, index: u32) -> &mut u32 {
        let c = (index >> CHUNK_SHIFT) as usize;
        let i = (index & CHUNK_MASK) as usize;
        if c < self.chunks.len() {
            &mut self.chunks[c].elems[i]
        } else {
            &mut self.cur[i]
        }
    }

    fn get(&self, index: u32) -> u32 {
        let c = (index >> CHUNK_SHIFT) as usize;
        let i = (index & CHUNK_MASK) as usize;
        if c < self.chunks.len() {
            self.chunks[c].elems[i]
        } else {
            self.cur[i]
        }
    }

    #[inline(always)]
    fn note_top(&mut self, node: bool) {
        if self.open.is_empty() {
            if self.top == 0 {
                self.top_node = node;
            }
            self.top += 1;
        }
    }

    /// Opens a node of `kind` (a node kind); returns its index.
    #[inline(always)]
    fn start_node(&mut self, kind: SyntaxKind) -> u32 {
        let index = self.len;
        self.note_top(true);
        self.push(NODE_BIT | u32::from(kind.tree_index()));
        let grew = push_vec(&mut self.open, index);
        self.grew(grew);
        index
    }

    /// Gives the node at `index` the kind `kind` (a node kind).
    fn set_kind(&mut self, index: u32, kind: SyntaxKind) {
        let e = self.get_mut(index);
        *e = (*e & !0xff) | u32::from(kind.tree_index());
    }

    #[inline(always)]
    fn finish_node(&mut self) {
        let index = self.open.pop().expect("finish_node with no open node");
        let size = self.len - index - 1;
        let field = if size >= SIZE_ESC {
            let grew = push_vec(&mut self.long_size, (index, size));
            self.grew(grew);
            SIZE_ESC
        } else {
            size
        };
        *self.get_mut(index) |= field << SIZE_SHIFT;
    }

    /// Adds a token of `kind` (a token kind) with a gap of `gap` bytes and a
    /// text of `len` bytes.
    #[inline(always)]
    fn token(&mut self, kind: SyntaxKind, gap: u32, len: u32) {
        let index = self.len;
        let len_field = if len >= TEXT_ESC {
            let grew = push_vec(&mut self.long_text, (index, len));
            self.grew(grew);
            TEXT_ESC
        } else {
            len
        };
        let gap_field = if gap >= GAP_ESC {
            let grew = push_vec(&mut self.long_gap, (index, gap));
            self.grew(grew);
            GAP_ESC
        } else {
            gap
        };
        self.note_top(false);
        self.push(u32::from(kind.tree_index()) | len_field << TEXT_SHIFT | gap_field << GAP_SHIFT);
        self.offset += gap + len;
    }

    /// Moves the first `n` elements `k` places on, onto room already made
    /// at the end: one move of memory per chunk while `k` fits in the chunk
    /// being filled (as it does when a few wrappers are put in front), one
    /// element at a time otherwise. Linear in the number of elements.
    fn move_up(&mut self, n: u32, k: u32) {
        let (ku, cur_len) = (k as usize, self.cur_len());
        if ku > cur_len {
            for i in (0..n).rev() {
                let e = self.get(i);
                *self.get_mut(i + k) = e;
            }
            return;
        }
        // From the last chunk to the first: each moves within itself and
        // takes its first `k` elements from the end of the chunk before it,
        // which has not moved yet.
        let cur = &mut self.cur[..cur_len];
        cur.copy_within(..cur_len - ku, ku);
        if let Some(last) = self.chunks.last() {
            cur[..ku].copy_from_slice(&last.elems[CHUNK - ku..]);
        }
        for c in (0..self.chunks.len()).rev() {
            let (before, rest) = self.chunks.split_at_mut(c);
            let elems = &mut rest[0].elems;
            elems.copy_within(..CHUNK - ku, ku);
            if let Some(prev) = before.last() {
                elems[..ku].copy_from_slice(&prev.elems[CHUNK - ku..]);
            }
        }
    }

    /// The checkpoints after fewer than [`CHECKPOINT_EVERY`] nodes, `k`,
    /// were put in front of the `n` elements, which moved `k` places on
    /// (with the side tables): the offset before element `i` is now the old
    /// offset before element `i - k`, which is the old checkpoint at `i`
    /// less the text of the `k` elements that moved into its block from
    /// before it (at most `n`; past `n` the checkpoint held the old total,
    /// as recorded when the room was made). Reads `k` elements per block.
    fn shift_checkpoints(&mut self, n: u32, k: u32) {
        let cur_len = self.cur_len();
        let (long_text, long_gap) = (&self.long_text, &self.long_gap);
        let blocks = self
            .chunks
            .iter_mut()
            .map(|c| (&c.elems[..], &mut c.checkpoints[..]))
            .chain(std::iter::once((
                &self.cur[..cur_len],
                &mut self.cur_checkpoints[..],
            )));
        let mut base = 0u32;
        for (elems, checkpoints) in blocks {
            for (i, checkpoint) in (base..).step_by(CHECKPOINT_EVERY as usize).zip(checkpoints) {
                if i < k {
                    // Only the nodes put in front lie before it.
                    *checkpoint = 0;
                    continue;
                }
                let mut moved = 0;
                for e in i..i.min(n) + k {
                    moved += own_len(e, elems[(e - base) as usize], long_text, long_gap);
                }
                *checkpoint -= moved;
            }
            base += elems.len() as u32;
        }
    }

    /// Computes every checkpoint again, in one pass over the elements of
    /// each chunk.
    fn recompute_checkpoints(&mut self) {
        let cur_len = self.cur_len();
        let (long_text, long_gap) = (&self.long_text, &self.long_gap);
        let blocks = self
            .chunks
            .iter_mut()
            .map(|c| (&c.elems[..], &mut c.checkpoints[..]))
            .chain(std::iter::once((
                &self.cur[..cur_len],
                &mut self.cur_checkpoints[..],
            )));
        let (mut offset, mut index) = (0u32, 0u32);
        for (elems, checkpoints) in blocks {
            let every = CHECKPOINT_EVERY as usize;
            for (block, checkpoint) in elems.chunks(every).zip(checkpoints.iter_mut()) {
                *checkpoint = offset;
                for &raw in block {
                    offset += own_len(index, raw, long_text, long_gap);
                    index += 1;
                }
            }
        }
    }

    /// Puts a node of `kind` in front of every element, as their parent;
    /// every node must be closed. Linear in the number of elements.
    fn wrap_all(&mut self, kind: SyntaxKind) {
        let n = self.len;
        self.wrap_front(std::iter::once((kind, n)));
        self.top = 1;
        self.top_node = true;
    }

    /// Puts nested nodes in front of every element, in one move of the
    /// elements: `wrappers` lists them innermost first, each as its kind and
    /// its end, the number of elements before this call that it holds (an
    /// outer one holds the inner ones too, so the ends must not decrease).
    /// Every node must be closed. Linear in the number of elements and
    /// wrappers; the elements outside every node are left as counted.
    fn wrap_front(&mut self, wrappers: impl ExactSizeIterator<Item = (SyntaxKind, u32)>) {
        assert!(self.open.is_empty(), "wrapping with open nodes");
        let k = u32::try_from(wrappers.len()).expect("fewer wrappers than elements");
        if k == 0 {
            return;
        }
        let n = self.len;
        // Make room at the end, then move every element `k` places on.
        for _ in 0..k {
            self.push(0);
        }
        self.move_up(n, k);
        for table in [&mut self.long_text, &mut self.long_gap, &mut self.long_size] {
            for (i, _) in table.iter_mut() {
                *i += k;
            }
        }
        // The wrapper `i` places from the innermost stands at `k - 1 - i`
        // and holds the elements up to its end (moved `k` places on) and
        // the `i` wrappers inside it.
        let mut last_end = 0;
        for (i, (kind, end)) in (0u32..).zip(wrappers) {
            assert!(
                end >= last_end && end <= n,
                "a wrapper ends at {end}, outside {last_end}..={n}"
            );
            last_end = end;
            let at = k - 1 - i;
            let size = end + i;
            let field = if size >= SIZE_ESC {
                let grew = push_vec(&mut self.long_size, (at, size));
                self.grew(grew);
                SIZE_ESC
            } else {
                size
            };
            *self.get_mut(at) = NODE_BIT | u32::from(kind.tree_index()) | field << SIZE_SHIFT;
        }
        // The blocks of 32 hold other elements now: their checkpoints
        // follow from the old ones when few nodes were put in front.
        if k < CHECKPOINT_EVERY {
            self.shift_checkpoints(n, k);
        } else {
            self.recompute_checkpoints();
        }
    }

    /// The bytes [`Elems::seal`] would copy, at most, all at once.
    fn seal_copies(&self) -> usize {
        let used = self.cur_len();
        let table_copy = if used == 0 || self.chunks.capacity() == self.chunks.len() + 1 {
            0
        } else {
            (self.chunks.len() + 1) * std::mem::size_of::<Chunk>()
        };
        let cur_copy = if self.cur.capacity() > used {
            used * 4
        } else {
            0
        };
        cur_copy
            + shrink_copy(&self.cur_checkpoints)
            + table_copy
            + shrink_copy(&self.long_text)
            + shrink_copy(&self.long_gap)
            + shrink_copy(&self.long_size)
    }

    /// Moves the last chunk, shrunk to fit, into the table and shrinks every
    /// table to its length; returns the most bytes one step held besides
    /// what was held before it.
    fn seal(&mut self) -> usize {
        self.cut_cur();
        let mut most = shrink_vec(&mut self.cur).max(shrink_vec(&mut self.cur_checkpoints));
        if !self.cur.is_empty() {
            let elems = std::mem::take(&mut self.cur).into_boxed_slice();
            let checkpoints = std::mem::take(&mut self.cur_checkpoints).into_boxed_slice();
            if self.chunks.len() == self.chunks.capacity() {
                most = most.max((self.chunks.len() + 1) * std::mem::size_of::<Chunk>());
                self.chunks.reserve_exact(1);
            }
            self.chunks.push(Chunk { elems, checkpoints });
        }
        most = most.max(shrink_vec(&mut self.chunks));
        most = most.max(shrink_vec(&mut self.long_text));
        most = most.max(shrink_vec(&mut self.long_gap));
        most.max(shrink_vec(&mut self.long_size))
    }

    /// The tree of these elements over `text`.
    fn into_tree(mut self, text: Box<str>) -> GreenTree {
        assert!(
            self.open.is_empty(),
            "finish with {} open node(s)",
            self.open.len()
        );
        assert_eq!(
            self.offset as usize,
            text.len(),
            "the elements cover the whole text"
        );
        self.seal();
        // Nodes finish in post-order; lookups need the table by element index.
        self.long_size.sort_unstable_by_key(|(index, _)| *index);
        GreenTree(Arc::new(GreenData {
            text,
            chunks: self.chunks.into_boxed_slice(),
            len: self.len,
            long_text: self.long_text.into_boxed_slice(),
            long_gap: self.long_gap.into_boxed_slice(),
            long_size: self.long_size.into_boxed_slice(),
        }))
    }
}

/// Builds a [`GreenTree`] from tokens and nodes given in pre-order.
///
/// Open a node with [`GreenBuilder::start_node`], add its tokens and child
/// nodes, and close it with [`GreenBuilder::finish_node`]. Each token is given
/// with its gap (the trivia before it) and its text; the builder appends both
/// to the tree's text, so the text of the tree is the concatenation of every
/// gap and token text in order, and printing the tree reproduces it. The
/// tree must have exactly one root node, and the last token is normally
/// `EOF`, whose gap holds the trivia at the end of the file.
///
/// The elements are stored in chunks of 4096, so the builder never copies
/// the elements it holds as it grows (only the first chunk grows by
/// doubling while nothing is reserved, and the last is shrunk to fit when
/// the tree is finished); the text grows like a `String` unless reserved.
///
/// The parser core ([`crate::parse::Parser`]) builds its trees with a
/// builder of its own that shares this one's storage; the formatter
/// (T-FE-07) and tests use this one directly.
///
/// # Panics
///
/// The methods panic when the tree would break an invariant of the green
/// tree; each says when. These are mistakes of the calling code, never of
/// the source text being parsed.
#[derive(Debug, Default)]
pub struct GreenBuilder {
    text: String,
    elems: Elems,
    done: bool,
    peak: usize,
}

impl GreenBuilder {
    /// A builder with nothing reserved.
    #[must_use]
    pub fn new() -> GreenBuilder {
        GreenBuilder::default()
    }

    /// A builder with room for `text` bytes of text and `elements` elements,
    /// so that building a tree of that size copies nothing, neither while
    /// building nor when finishing.
    #[must_use]
    pub fn with_capacity(text: usize, elements: usize) -> GreenBuilder {
        let mut b = GreenBuilder {
            text: String::with_capacity(text),
            elems: Elems::with_capacity(elements),
            ..GreenBuilder::default()
        };
        b.peak = b.heap_bytes();
        b
    }

    /// Opens a node of `kind`; the tokens and nodes added until the matching
    /// [`GreenBuilder::finish_node`] are its children.
    ///
    /// # Panics
    ///
    /// If `kind` is not a node kind, or if the root node is already finished.
    pub fn start_node(&mut self, kind: SyntaxKind) {
        assert!(kind.is_node(), "{kind:?} is not a node kind");
        assert!(!self.done, "the tree already has its root node");
        self.elems.start_node(kind);
        let grew = self.elems.take_grown();
        self.track(grew);
    }

    /// Closes the innermost open node.
    ///
    /// # Panics
    ///
    /// If no node is open.
    pub fn finish_node(&mut self) {
        self.elems.finish_node();
        let grew = self.elems.take_grown();
        self.track(grew);
        if self.elems.open.is_empty() {
            self.done = true;
        }
    }

    /// Adds a token of `kind` with the trivia `gap` before it and its `text`.
    ///
    /// # Panics
    ///
    /// If no node is open; if `kind` is not a token kind; if `gap` is not
    /// trivia (see [`crate::tree::is_trivia`]); if `text` is empty for any
    /// kind but `EOF`, or not empty for `EOF`; if `kind` has fixed text and
    /// `text` differs from it (`NEWLINE` must be one line terminator); or if
    /// the tree's text would exceed the largest file of `ryo-base`. In a
    /// debug build, also if a `PATH` does not begin with a double quote.
    pub fn token(&mut self, kind: SyntaxKind, gap: &str, text: &str) {
        assert!(!self.elems.open.is_empty(), "token outside any node");
        check_token(kind, gap, text);
        let total = self.text.len() as u64 + gap.len() as u64 + text.len() as u64;
        assert!(
            total <= u64::from(MAX_FILE_LEN),
            "the tree's text is longer than the largest file"
        );
        self.elems.token(kind, gap.len() as u32, text.len() as u32);
        let grew = self.elems.take_grown();
        self.track(grew);
        let before = self.text.capacity();
        self.text.push_str(gap);
        self.text.push_str(text);
        if self.text.capacity() != before {
            self.track(Some(before));
        }
    }

    /// Finishes the tree.
    ///
    /// # Panics
    ///
    /// If a node is still open or no root node was built.
    #[must_use]
    pub fn finish(self) -> GreenTree {
        assert!(
            self.elems.open.is_empty(),
            "finish with {} open node(s)",
            self.elems.open.len()
        );
        assert!(self.done, "finish with no root node");
        self.elems.into_tree(self.text.into_boxed_str())
    }

    /// The bytes the builder holds on the heap now (at allocated capacity).
    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        self.text.capacity() + self.elems.heap_bytes()
    }

    /// The most bytes the builder has held on the heap at once so far,
    /// counting both buffers while one grows. Finishing the tree may copy
    /// the last chunk, the tables and the text once more to shrink them;
    /// [`GreenBuilder::finish_peak`] gives the figure including that.
    #[must_use]
    pub fn peak_heap_bytes(&self) -> usize {
        self.peak.max(self.heap_bytes())
    }

    /// The most bytes held at once while finishing now: finishing shrinks
    /// each buffer that has room to spare, and shrinking may copy it, so the
    /// old and new buffers can coexist; it also allocates the tree's shared
    /// header, which [`GreenTree::heap_bytes`] counts. With room reserved
    /// exactly ([`GreenBuilder::with_capacity`]) nothing is copied, and the
    /// figure is at least the finished tree's [`GreenTree::heap_bytes`].
    #[must_use]
    pub fn finish_peak(&self) -> usize {
        let copies = self.elems.seal_copies() + shrink_copy_str(&self.text);
        self.peak_heap_bytes()
            .max(self.heap_bytes() + copies + HEADER_BYTES)
    }

    /// Records the bytes held now, plus the old buffer of a vector that has
    /// just grown, which was held together with the new one.
    #[inline]
    fn track(&mut self, grew: Grew) {
        if let Some(freed) = grew {
            self.peak = self.peak.max(self.heap_bytes() + freed);
        }
    }
}

fn shrink_copy_str(s: &String) -> usize {
    if s.capacity() > s.len() { s.len() } else { 0 }
}

/// The builder the parser core builds its tree into as it goes
/// ([`crate::parse::Parser`]). It holds elements only: the text is the
/// source's, copied once when the tree is finished. Unlike
/// [`GreenBuilder`], it accepts several elements outside any node and
/// a node whose kind is decided later, and can put a root in front of
/// everything at the end.
#[derive(Debug, Default)]
pub(crate) struct GreenSink {
    elems: Elems,
}

/// Bytes held changed; see [`GreenSink::start_node`].
pub(crate) type SinkGrew = Grew;

impl GreenSink {
    /// Opens a node of `kind`; returns its index, and `Some(freed)` when the
    /// bytes held changed (`freed` being an old buffer held together with
    /// its replacement while it was copied).
    pub(crate) fn start_node(&mut self, kind: SyntaxKind) -> (u32, SinkGrew) {
        assert!(kind.is_node(), "{kind:?} is not a node kind");
        let index = self.elems.start_node(kind);
        (index, self.elems.take_grown())
    }

    /// Gives the node at `index` its kind, decided after it was opened.
    pub(crate) fn set_kind(&mut self, index: u32, kind: SyntaxKind) {
        assert!(kind.is_node(), "{kind:?} is not a node kind");
        self.elems.set_kind(index, kind);
    }

    /// Closes the innermost open node.
    pub(crate) fn finish_node(&mut self) -> SinkGrew {
        self.elems.finish_node();
        self.elems.take_grown()
    }

    /// Adds a token with the panics of [`GreenBuilder::token`] (but outside
    /// a node too).
    pub(crate) fn token(&mut self, kind: SyntaxKind, gap: &str, text: &str) -> SinkGrew {
        check_token(kind, gap, text);
        self.elems.token(kind, gap.len() as u32, text.len() as u32);
        self.elems.take_grown()
    }

    /// The bytes of text the elements cover so far.
    pub(crate) fn covered(&self) -> u32 {
        self.elems.offset
    }

    /// The number of open nodes.
    pub(crate) fn open_nodes(&self) -> usize {
        self.elems.open.len()
    }

    /// Whether exactly one element, a node, lies outside every node.
    pub(crate) fn one_root(&self) -> bool {
        self.elems.top == 1 && self.elems.top_node
    }

    /// The number of elements so far.
    pub(crate) fn len(&self) -> u32 {
        self.elems.len
    }

    /// A node to be put in front of every element at the end
    /// ([`GreenSink::wrap_front`]) ends here, with every element so far
    /// inside it: from now on it is the one element outside every node.
    pub(crate) fn front_closed(&mut self) {
        assert!(
            self.elems.open.is_empty(),
            "a front node ends inside a node"
        );
        self.elems.top = 1;
        self.elems.top_node = true;
    }

    /// Puts a node of `kind` in front of every element, as the root; every
    /// node must be closed. Linear in the number of elements.
    pub(crate) fn wrap_all(&mut self, kind: SyntaxKind) -> SinkGrew {
        self.elems.wrap_all(kind);
        self.elems.take_grown()
    }

    /// Puts the front nodes in front of every element, in one move:
    /// `wrappers` lists them innermost first, each as its kind and the
    /// number of elements it holds of those before this call (marked by
    /// [`GreenSink::front_closed`] when it ended). Every node must be
    /// closed. Linear in the number of elements and wrappers.
    pub(crate) fn wrap_front(
        &mut self,
        wrappers: impl ExactSizeIterator<Item = (SyntaxKind, u32)>,
    ) -> SinkGrew {
        self.elems.wrap_front(wrappers);
        self.elems.take_grown()
    }

    /// The bytes held on the heap now, at allocated capacity.
    pub(crate) fn heap_bytes(&self) -> usize {
        self.elems.heap_bytes()
    }

    /// Shrinks the last chunk and the tables to fit, before the text is
    /// copied; returns the most bytes one step held besides what was held.
    pub(crate) fn seal(&mut self) -> usize {
        self.elems.seal()
    }

    /// The tree over `text`, which the elements must cover exactly.
    pub(crate) fn finish(self, text: Box<str>) -> GreenTree {
        self.elems.into_tree(text)
    }
}
