//! The green tree: an immutable, shared, packed pre-order array of elements.

use std::fmt;
use std::sync::Arc;

use ryo_base::TextRange;

use super::{NodeId, TokenId};
use crate::kinds::SyntaxKind;

// The encoding of one element in a `u32`.
//
// Token (bit 31 clear): bits 0..8 the token kind, bits 8..20 the text length,
// bits 20..31 the length of the gap (the trivia before the token).
// Node (bit 31 set): bits 0..8 the node kind counted from the first node
// kind, bits 8..31 the number of elements of the subtree after the node.
// A length or count that does not fit is stored as all ones in its field,
// and its value is kept in a side table sorted by element index.
pub(super) const NODE_BIT: u32 = 1 << 31;
pub(super) const TEXT_SHIFT: u32 = 8;
pub(super) const TEXT_ESC: u32 = (1 << 12) - 1;
pub(super) const GAP_SHIFT: u32 = 20;
pub(super) const GAP_ESC: u32 = (1 << 11) - 1;
pub(super) const SIZE_SHIFT: u32 = 8;
pub(super) const SIZE_ESC: u32 = (1 << 23) - 1;
/// One checkpoint of the running offset every this many elements.
pub(super) const CHECKPOINT_EVERY: u32 = 32;
/// The elements are stored in chunks of this many (a power of two), so
/// that a tree grows without copying what it holds and holds no spare room
/// but in its last chunk.
pub(super) const CHUNK_SHIFT: u32 = 12;
pub(super) const CHUNK: usize = 1 << CHUNK_SHIFT;
pub(super) const CHUNK_MASK: u32 = (1 << CHUNK_SHIFT) - 1;
/// The checkpoints of one full chunk.
pub(super) const CHUNK_CHECKPOINTS: usize = CHUNK / CHECKPOINT_EVERY as usize;
/// The bytes of the shared header a tree allocates: its fields and the two
/// counts of the `Arc`.
pub(super) const HEADER_BYTES: usize =
    std::mem::size_of::<GreenData>() + 2 * std::mem::size_of::<usize>();

/// An immutable syntax tree with its text: the green tree.
///
/// It holds the text of the file it was built from (or the text given to
/// the builder) and one 32-bit element per token and node, in pre-order,
/// stored in chunks of 4096. A token element holds its kind, the length of
/// its text and the length of the trivia before it (its *gap*); a node
/// element holds its kind and the size of its subtree. Offsets are not
/// stored per element: one running offset is kept every 32 elements, and
/// positions are computed from it.
///
/// A `GreenTree` is cheap to clone (it is an [`Arc`]) and is `Send` and
/// `Sync`. Walk it with the cursors of [`crate::tree::SyntaxNode`], or ask it
/// about a [`NodeId`] directly. Printing it ([`GreenTree::text`], or
/// `Display`) gives back the text byte for byte.
#[derive(Clone)]
pub struct GreenTree(pub(super) Arc<GreenData>);

pub(super) struct GreenData {
    pub(super) text: Box<str>,
    /// Every chunk but the last holds [`CHUNK`] elements; the last holds the
    /// rest, at least one.
    pub(super) chunks: Box<[Chunk]>,
    /// The number of elements.
    pub(super) len: u32,
    pub(super) long_text: Box<[(u32, u32)]>,
    pub(super) long_gap: Box<[(u32, u32)]>,
    pub(super) long_size: Box<[(u32, u32)]>,
}

/// Up to [`CHUNK`] consecutive elements and their checkpoints: the offset at
/// which the elements `32 k`, `32 k + 32`, … of the chunk begin.
pub(super) struct Chunk {
    pub(super) elems: Box<[u32]>,
    pub(super) checkpoints: Box<[u32]>,
}

/// What one element of the tree is, decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Elem {
    Token {
        kind: SyntaxKind,
        gap: u32,
        len: u32,
    },
    Node {
        kind: SyntaxKind,
        size: u32,
    },
}

fn side(table: &[(u32, u32)], index: u32) -> u32 {
    match table.binary_search_by_key(&index, |(i, _)| *i) {
        Ok(p) => table[p].1,
        // The builder records every escaped value; a miss is a corrupted tree.
        Err(_) => unreachable!("escaped value missing from its side table"),
    }
}

impl GreenTree {
    /// The text the tree was built from; printing the tree gives exactly this.
    #[inline]
    #[must_use]
    pub fn text(&self) -> &str {
        &self.0.text
    }

    /// The length of the text in bytes.
    #[inline]
    #[must_use]
    pub fn text_len(&self) -> u32 {
        self.0.text.len() as u32
    }

    /// The number of elements (tokens and nodes).
    #[inline]
    #[must_use]
    pub fn element_count(&self) -> u32 {
        self.0.len
    }

    /// The root node.
    #[inline]
    #[must_use]
    pub fn root_id(&self) -> NodeId {
        NodeId(0)
    }

    /// Whether the two handles share one tree.
    #[inline]
    #[must_use]
    pub fn ptr_eq(&self, other: &GreenTree) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// The bytes the tree holds on the heap: its text, its elements and
    /// checkpoints, the table of its chunks, its side tables (each at its
    /// allocated capacity, which is its length), and the shared header. This
    /// is the figure the memory budget of the plan (at most 3 times the text)
    /// is measured by for the tree a parse leaves.
    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        let d = &self.0;
        let chunks: usize = d
            .chunks
            .iter()
            .map(|c| (c.elems.len() + c.checkpoints.len()) * 4)
            .sum();
        HEADER_BYTES
            + d.text.len()
            + d.chunks.len() * std::mem::size_of::<Chunk>()
            + chunks
            + (d.long_text.len() + d.long_gap.len() + d.long_size.len()) * 8
    }

    /// The kind of the node `id`, or `None` if `id` is not a node of this tree.
    #[must_use]
    pub fn node_kind(&self, id: NodeId) -> Option<SyntaxKind> {
        match self.get(id.0)? {
            Elem::Node { kind, .. } => Some(kind),
            Elem::Token { .. } => None,
        }
    }

    /// The kind of the token `id`, or `None` if `id` is not a token of this tree.
    #[must_use]
    pub fn token_kind(&self, id: TokenId) -> Option<SyntaxKind> {
        match self.get(id.0)? {
            Elem::Token { kind, .. } => Some(kind),
            Elem::Node { .. } => None,
        }
    }

    /// The range of the node `id` including the trivia before its first
    /// token, or `None` if `id` is not a node of this tree.
    #[must_use]
    pub fn node_full_range(&self, id: NodeId) -> Option<TextRange> {
        let Elem::Node { size, .. } = self.get(id.0)? else {
            return None;
        };
        Some(TextRange::new(
            self.offset_of(id.0),
            self.offset_of(id.0 + 1 + size),
        ))
    }

    /// The range of the node `id` without the trivia before its first token,
    /// or `None` if `id` is not a node of this tree.
    #[must_use]
    pub fn node_range(&self, id: NodeId) -> Option<TextRange> {
        let Elem::Node { size, .. } = self.get(id.0)? else {
            return None;
        };
        let end = self.offset_of(id.0 + 1 + size);
        let mut start = self.offset_of(id.0);
        for i in id.0 + 1..id.0 + 1 + size {
            if let Elem::Token { gap, .. } = self.elem(i) {
                start += gap;
                return Some(TextRange::new(start, end));
            }
        }
        Some(TextRange::empty(end))
    }

    /// The range of the token `id` without its gap, or `None` if `id` is not
    /// a token of this tree.
    #[must_use]
    pub fn token_range(&self, id: TokenId) -> Option<TextRange> {
        let Elem::Token { gap, len, .. } = self.get(id.0)? else {
            return None;
        };
        Some(TextRange::at(self.offset_of(id.0) + gap, len))
    }

    fn get(&self, index: u32) -> Option<Elem> {
        if index < self.element_count() {
            Some(self.elem(index))
        } else {
            None
        }
    }

    /// The element at `index`, decoded.
    #[inline]
    pub(crate) fn elem(&self, index: u32) -> Elem {
        let raw =
            self.0.chunks[(index >> CHUNK_SHIFT) as usize].elems[(index & CHUNK_MASK) as usize];
        if raw & NODE_BIT != 0 {
            let kind = SyntaxKind::node_from_u8(raw as u8);
            let mut size = (raw >> SIZE_SHIFT) & SIZE_ESC;
            if size == SIZE_ESC {
                size = side(&self.0.long_size, index);
            }
            Elem::Node { kind, size }
        } else {
            let kind = SyntaxKind::token_from_u8(raw as u8);
            let mut len = (raw >> TEXT_SHIFT) & TEXT_ESC;
            if len == TEXT_ESC {
                len = side(&self.0.long_text, index);
            }
            let mut gap = (raw >> GAP_SHIFT) & GAP_ESC;
            if gap == GAP_ESC {
                gap = side(&self.0.long_gap, index);
            }
            Elem::Token { kind, gap, len }
        }
    }

    /// The number of bytes (gap and text) the element at `index` covers,
    /// without its subtree.
    #[inline]
    fn own_len(&self, index: u32) -> u32 {
        match self.elem(index) {
            Elem::Token { gap, len, .. } => gap + len,
            Elem::Node { .. } => 0,
        }
    }

    /// The offset at which the element at `index` begins (for a token, where
    /// its gap begins); `index` may be the element count, for the end.
    pub(crate) fn offset_of(&self, index: u32) -> u32 {
        if index >= self.0.len {
            return self.text_len();
        }
        let chunk = &self.0.chunks[(index >> CHUNK_SHIFT) as usize];
        let k = index / CHECKPOINT_EVERY;
        let mut offset =
            chunk.checkpoints[(index & CHUNK_MASK) as usize / CHECKPOINT_EVERY as usize];
        for i in k * CHECKPOINT_EVERY..index {
            offset += self.own_len(i);
        }
        offset
    }

    /// The number `k` of the last checkpoint at or before `offset`: element
    /// `k * 32` begins at or before `offset`, and every element before it
    /// ends at or before where element `k * 32` begins. O(log n).
    pub(crate) fn checkpoint_at_or_before(&self, offset: u32) -> u32 {
        let chunks = &self.0.chunks;
        // Checkpoints never decrease, and the first of the tree is 0.
        let c = chunks
            .partition_point(|c| c.checkpoints[0] <= offset)
            .saturating_sub(1);
        let local = chunks[c]
            .checkpoints
            .partition_point(|&o| o <= offset)
            .saturating_sub(1);
        (c * CHUNK_CHECKPOINTS + local) as u32
    }
}

impl fmt::Debug for GreenTree {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GreenTree")
            .field("text_len", &self.text_len())
            .field("elements", &self.element_count())
            .finish_non_exhaustive()
    }
}

impl fmt::Display for GreenTree {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}
