//! The lossless syntax tree (task T-FE-01; contract).
//!
//! A parse produces a [`GreenTree`]: an immutable, shared array of packed
//! elements in pre-order together with the text it was built from. Every
//! byte of the text belongs to exactly one token, either to its text or to
//! its *gap*, the trivia (white space, line terminators and comments) stored
//! before it. The trivia at the end of the file is the gap of the `EOF`
//! token. Printing a tree, or any subtree, therefore reproduces its text
//! byte for byte.
//!
//! [`SyntaxNode`] and [`SyntaxToken`] are red cursors over a green tree: they
//! add parent pointers and offsets, and compare equal when they denote the
//! same element of the same tree. Each cursor of a node is one small shared
//! allocation; to read a whole subtree in order, [`SyntaxNode::preorder`]
//! gives its elements as [`WalkEvent`]s without making cursors. [`NodeId`] and [`TokenId`] are the
//! elements' indexes in pre-order; they are stable for an unchanged text,
//! and later passes key their side tables by them (where the 0.1 compiler
//! kept an `ExprId` in each node).
//!
//! The gap of a token splits into two parts by a fixed rule: the part on
//! the line where the token before it ends is the *trailing trivia* of that
//! token, and the rest is the token's own *leading trivia*. Concretely:
//!
//! - if the gap begins a line, because it is the gap of the first token or
//!   the token before ends with a line terminator (as a `NEWLINE`, whose
//!   text is the terminator, does), the token before has no trailing
//!   trivia and the whole gap leads;
//! - otherwise the gap up to, not including, its first line terminator
//!   trails the token before, and the gap from that terminator on leads.
//!
//! A comment on the same line as a token therefore trails that token, and a
//! comment on a line of its own leads the next token, also when a `NEWLINE`
//! token ended the line before. Trailing trivia never contains a line
//! terminator, and trailing and leading trivia together are the gap.
//!
//! See the crate documentation for the encoding, the memory budget and the
//! alternatives that were rejected.

mod builder;
mod green;
mod red;
mod trivia;

pub use builder::GreenBuilder;
pub(crate) use builder::GreenSink;
pub use green::GreenTree;
pub use red::{
    Children, Descendants, Preorder, SyntaxElement, SyntaxNode, SyntaxToken, TrailingTrivia,
    WalkEvent,
};
pub use trivia::{TriviaKind, TriviaPiece, TriviaPieces, is_trivia, trivia_pieces};

/// The identity of a node: its index among the elements of its tree, in
/// pre-order. Parsing the same text with the same parser gives every node
/// the same identity, so later passes can key side tables by it. It is not
/// dense over nodes (tokens have indexes too), and it means nothing for
/// another tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub(crate) u32);

/// The identity of a token, in the same numbering as [`NodeId`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TokenId(pub(crate) u32);

impl NodeId {
    /// The node's index among the elements of its tree.
    #[inline]
    #[must_use]
    pub const fn index(self) -> u32 {
        self.0
    }
}

impl TokenId {
    /// The token's index among the elements of its tree.
    #[inline]
    #[must_use]
    pub const fn index(self) -> u32 {
        self.0
    }
}
