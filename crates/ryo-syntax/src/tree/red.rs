//! Red cursors over a green tree: parent pointers, offsets and identity.

use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use ryo_base::TextRange;

use super::green::{CHECKPOINT_EVERY, Elem, GreenTree};
use super::trivia::{self, TriviaPieces};
use super::{NodeId, TokenId};
use crate::kinds::SyntaxKind;

/// A node of a tree, with its parent and its position: a red cursor.
///
/// A cursor is an [`Arc`] holding the green tree, the parent cursor, the
/// node's element index and its offset. Cloning is cheap. Two cursors are
/// equal when they denote the same node of the same green tree; the node's
/// identity is its [`NodeId`], which is the same every time the same text is
/// parsed by the same parser.
#[derive(Clone)]
pub struct SyntaxNode(Arc<NodeData>);

struct NodeData {
    tree: GreenTree,
    parent: Option<SyntaxNode>,
    index: u32,
    /// Where the node's full range begins.
    offset: u32,
}

/// A token of a tree, with its parent node and its position.
#[derive(Clone)]
pub struct SyntaxToken {
    parent: SyntaxNode,
    index: u32,
    /// Where the token's gap begins.
    offset: u32,
}

/// A node or a token.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum SyntaxElement {
    /// A node.
    Node(SyntaxNode),
    /// A token.
    Token(SyntaxToken),
}

impl SyntaxNode {
    /// The root node of `tree`.
    #[must_use]
    pub fn new_root(tree: GreenTree) -> SyntaxNode {
        SyntaxNode(Arc::new(NodeData {
            tree,
            parent: None,
            index: 0,
            offset: 0,
        }))
    }

    /// The node `id` of the tree under `root`, with its parents, or `None` if
    /// `id` is not a node of that subtree. It descends from `root`, making a
    /// cursor only for each node on the way down and skipping the other
    /// children by their subtree sizes, one packed word each: the cost is the
    /// depth plus the number of children passed over.
    #[must_use]
    pub fn find(root: &SyntaxNode, id: NodeId) -> Option<SyntaxNode> {
        let tree = root.tree();
        let Some(Elem::Node { .. }) = (id.0 < tree.element_count()).then(|| tree.elem(id.0)) else {
            return None;
        };
        let (start, end) = root.element_span();
        (start <= id.0 && id.0 < end).then(|| root.descend_to(id.0))
    }

    /// The innermost node of this subtree whose subtree contains the element
    /// at `target`: the element itself when it is a node, its parent when it
    /// is a token. `target` must lie in this node's element span. Siblings
    /// off the path are skipped by their subtree sizes without cursors.
    fn descend_to(&self, target: u32) -> SyntaxNode {
        let tree = &self.0.tree;
        let mut node = self.clone();
        'down: loop {
            if node.0.index == target {
                return node;
            }
            let (start, end) = node.element_span();
            debug_assert!(start < target && target < end, "target outside the node");
            let mut j = start + 1;
            while j < end {
                match tree.elem(j) {
                    Elem::Node { size, .. } if target < j + 1 + size => {
                        node = node.child_node(j, tree.offset_of(j));
                        continue 'down;
                    }
                    Elem::Node { size, .. } => j += 1 + size,
                    Elem::Token { .. } if j == target => return node,
                    Elem::Token { .. } => j += 1,
                }
            }
            unreachable!("an element inside a node's span is one of its descendants");
        }
    }

    /// The green tree the node is in.
    #[inline]
    #[must_use]
    pub fn tree(&self) -> &GreenTree {
        &self.0.tree
    }

    /// The node's kind.
    #[inline]
    #[must_use]
    pub fn kind(&self) -> SyntaxKind {
        match self.0.tree.elem(self.0.index) {
            Elem::Node { kind, .. } => kind,
            Elem::Token { .. } => unreachable!("a node cursor on a token element"),
        }
    }

    /// The node's identity, stable for an unchanged text.
    #[inline]
    #[must_use]
    pub fn id(&self) -> NodeId {
        NodeId(self.0.index)
    }

    fn size(&self) -> u32 {
        match self.0.tree.elem(self.0.index) {
            Elem::Node { size, .. } => size,
            Elem::Token { .. } => 0,
        }
    }

    /// The node's element index and the index just past its subtree.
    fn element_span(&self) -> (u32, u32) {
        (self.0.index, self.0.index + 1 + self.size())
    }

    /// The parent node; `None` for the root. It returns a new handle (one
    /// reference count), not a reference into this cursor, so that how a
    /// cursor keeps its parent stays private to this module.
    #[inline]
    #[must_use]
    pub fn parent(&self) -> Option<SyntaxNode> {
        self.0.parent.clone()
    }

    /// The node and its ancestors, innermost first.
    pub fn ancestors(&self) -> impl Iterator<Item = SyntaxNode> + use<> {
        std::iter::successors(Some(self.clone()), |n| n.0.parent.clone())
    }

    /// The node's range, including the trivia before its first token.
    #[must_use]
    pub fn full_range(&self) -> TextRange {
        let (_, end) = self.element_span();
        TextRange::new(self.0.offset, self.0.tree.offset_of(end))
    }

    /// The node's range, without the trivia before its first token.
    #[must_use]
    pub fn text_range(&self) -> TextRange {
        let full = self.full_range();
        let (start, end) = self.element_span();
        let mut at = self.0.offset;
        for i in start + 1..end {
            if let Elem::Token { gap, .. } = self.0.tree.elem(i) {
                at += gap;
                return TextRange::new(at, full.end());
            }
        }
        TextRange::empty(full.end())
    }

    /// The text of [`SyntaxNode::full_range`]: printing the node.
    #[must_use]
    pub fn full_text(&self) -> &str {
        &self.0.tree.text()[self.full_range().to_usize()]
    }

    /// The text of [`SyntaxNode::text_range`].
    #[must_use]
    pub fn text(&self) -> &str {
        &self.0.tree.text()[self.text_range().to_usize()]
    }

    /// Prints the node by concatenating the gap and text of each of its
    /// tokens, as their packed lengths give them. It equals
    /// [`SyntaxNode::full_text`]; the tiling test checks it. It reads the
    /// packed elements directly, making no cursors.
    #[must_use]
    pub fn print(&self) -> String {
        let mut out = String::with_capacity(self.full_range().len() as usize);
        let text = self.0.tree.text();
        for e in self.preorder() {
            if let WalkEvent::Token { gap, range, .. } = e {
                out.push_str(&text[gap.to_usize()]);
                out.push_str(&text[range.to_usize()]);
            }
        }
        out
    }

    /// Every node and token of the subtree, the node itself included, as
    /// [`WalkEvent`]s in pre-order: a node is entered before its children
    /// and left after them. Unlike [`SyntaxNode::descendants_with_tokens`]
    /// it makes no cursors: each step decodes one packed element and keeps
    /// the offset running, so it allocates nothing but a stack as deep as
    /// the subtree. This is the fast way to read a whole tree (printing,
    /// formatting); make a cursor from an event's identity with
    /// [`SyntaxNode::find`] where one is needed.
    #[must_use]
    pub fn preorder(&self) -> Preorder<'_> {
        let (start, end) = self.element_span();
        Preorder {
            tree: &self.0.tree,
            next: start,
            end,
            offset: self.0.offset,
            open: Vec::new(),
        }
    }

    /// The child nodes and tokens, in order.
    #[must_use]
    pub fn children_with_tokens(&self) -> Children {
        let (start, end) = self.element_span();
        Children {
            parent: self.clone(),
            next: start + 1,
            end,
            offset: self.0.offset,
            stale: false,
        }
    }

    /// The child nodes, in order.
    pub fn children(&self) -> impl Iterator<Item = SyntaxNode> + use<> {
        self.children_with_tokens()
            .filter_map(SyntaxElement::into_node)
    }

    /// The first child node of `kind`.
    #[must_use]
    pub fn child_of_kind(&self, kind: SyntaxKind) -> Option<SyntaxNode> {
        self.children().find(|c| c.kind() == kind)
    }

    /// The first child token of `kind`.
    #[must_use]
    pub fn token_of_kind(&self, kind: SyntaxKind) -> Option<SyntaxToken> {
        self.children_with_tokens()
            .filter_map(SyntaxElement::into_token)
            .find(|t| t.kind() == kind)
    }

    /// The first child node.
    #[must_use]
    pub fn first_child(&self) -> Option<SyntaxNode> {
        self.children().next()
    }

    /// The first child node or token.
    #[must_use]
    pub fn first_child_or_token(&self) -> Option<SyntaxElement> {
        self.children_with_tokens().next()
    }

    /// The last child node or token.
    #[must_use]
    pub fn last_child_or_token(&self) -> Option<SyntaxElement> {
        self.children_with_tokens().last()
    }

    /// The next sibling node or token.
    #[must_use]
    pub fn next_sibling_or_token(&self) -> Option<SyntaxElement> {
        let parent = self.0.parent.as_ref()?;
        let (_, end) = self.element_span();
        let mut it = parent.children_with_tokens();
        it.seek(end, self.full_range().end());
        it.next()
    }

    /// The previous sibling node or token. It reads the packed words of the
    /// siblings before it, skipping their subtrees, and makes one cursor:
    /// the cost is linear in the number of siblings before it.
    #[must_use]
    pub fn prev_sibling_or_token(&self) -> Option<SyntaxElement> {
        self.0.parent.as_ref()?.child_before(self.0.index)
    }

    /// The next sibling node. It skips the tokens between without making
    /// cursors for them.
    #[must_use]
    pub fn next_sibling(&self) -> Option<SyntaxNode> {
        let parent = self.0.parent.as_ref()?;
        let (_, parent_end) = parent.element_span();
        let tree = &self.0.tree;
        let mut j = self.element_span().1;
        while j < parent_end {
            match tree.elem(j) {
                Elem::Node { .. } => return Some(parent.child_node(j, tree.offset_of(j))),
                Elem::Token { .. } => j += 1,
            }
        }
        None
    }

    /// The first token of the subtree, if it has one. It finds the token's
    /// packed word and then descends to its parent (see
    /// [`SyntaxNode::find`]).
    #[must_use]
    pub fn first_token(&self) -> Option<SyntaxToken> {
        let (start, end) = self.element_span();
        let tree = &self.0.tree;
        // Every element before the first token is a node, which covers no
        // bytes of its own: the token's gap begins where this node does.
        let j = (start + 1..end).find(|&j| matches!(tree.elem(j), Elem::Token { .. }))?;
        Some(SyntaxToken {
            parent: self.descend_to(j),
            index: j,
            offset: self.0.offset,
        })
    }

    /// The last token of the subtree, if it has one: the last token word of
    /// the subtree's span, then the descent to its parent.
    #[must_use]
    pub fn last_token(&self) -> Option<SyntaxToken> {
        let (start, end) = self.element_span();
        let tree = &self.0.tree;
        let j = (start + 1..end)
            .rev()
            .find(|&j| matches!(tree.elem(j), Elem::Token { .. }))?;
        Some(SyntaxToken {
            parent: self.descend_to(j),
            index: j,
            offset: tree.offset_of(j),
        })
    }

    /// The child node at element index `index`, which begins at `offset`.
    fn child_node(&self, index: u32, offset: u32) -> SyntaxNode {
        SyntaxNode(Arc::new(NodeData {
            tree: self.0.tree.clone(),
            parent: Some(self.clone()),
            index,
            offset,
        }))
    }

    /// The child element at element index `index`.
    fn child_at(&self, index: u32) -> SyntaxElement {
        let offset = self.0.tree.offset_of(index);
        match self.0.tree.elem(index) {
            Elem::Node { .. } => SyntaxElement::Node(self.child_node(index, offset)),
            Elem::Token { .. } => SyntaxElement::Token(SyntaxToken {
                parent: self.clone(),
                index,
                offset,
            }),
        }
    }

    /// The child element just before the child at element index `index`.
    fn child_before(&self, index: u32) -> Option<SyntaxElement> {
        let tree = &self.0.tree;
        let (start, _) = self.element_span();
        let mut j = start + 1;
        let mut prev = None;
        while j < index {
            prev = Some(j);
            j += match tree.elem(j) {
                Elem::Node { size, .. } => 1 + size,
                Elem::Token { .. } => 1,
            };
        }
        prev.map(|p| self.child_at(p))
    }

    /// Every token of the subtree, in order.
    pub fn tokens(&self) -> impl Iterator<Item = SyntaxToken> + use<> {
        self.descendants_with_tokens()
            .filter_map(SyntaxElement::into_token)
    }

    /// The node and every node below it, in pre-order.
    pub fn descendants(&self) -> impl Iterator<Item = SyntaxNode> + use<> {
        std::iter::once(self.clone()).chain(
            self.descendants_with_tokens()
                .filter_map(SyntaxElement::into_node),
        )
    }

    /// Every node and token below the node (not the node itself), in pre-order.
    #[must_use]
    pub fn descendants_with_tokens(&self) -> Descendants {
        Descendants {
            stack: vec![self.children_with_tokens()],
        }
    }

    /// The token whose full range (gap and text) contains `offset`, or at
    /// the end of the subtree its last token. `None` when `offset` is outside
    /// the node's full range or the node has no tokens.
    #[must_use]
    pub fn token_at_offset(&self, offset: u32) -> Option<SyntaxToken> {
        let full = self.full_range();
        if offset < full.start() || offset > full.end() {
            return None;
        }
        // The tokens are in text order in the pre-order array. Every element
        // before checkpoint `k` ends at or before the checkpoint's offset, so
        // the scan starts at the last checkpoint at or before `offset` (or at
        // the node, if later) and reads at most the elements up to the token:
        // O(log n) for the checkpoint, then at most 32 packed words (the next
        // checkpoint lies past `offset`), then the descent to the token's
        // parent (see `descend_to`).
        let tree = &self.0.tree;
        let (start, end) = self.element_span();
        let k = tree.checkpoint_at_or_before(offset);
        let mut j = (k * CHECKPOINT_EVERY).max(start + 1);
        let mut at = tree.offset_of(j.min(end));
        while j < end {
            if let Elem::Token { gap, len, .. } = tree.elem(j) {
                if offset < at + gap + len {
                    return Some(SyntaxToken {
                        parent: self.descend_to(j),
                        index: j,
                        offset: at,
                    });
                }
                at += gap + len;
            }
            j += 1;
        }
        self.last_token()
    }

    /// The smallest node or token whose text range contains `range`, starting
    /// from this node; `None` if this node's text range does not contain it.
    #[must_use]
    pub fn covering_element(&self, range: TextRange) -> Option<SyntaxElement> {
        if !self.text_range().contains_range(range) {
            return None;
        }
        let mut best = SyntaxElement::Node(self.clone());
        loop {
            let SyntaxElement::Node(n) = &best else {
                return Some(best);
            };
            let next = n
                .children_with_tokens()
                .find(|c| c.text_range().contains_range(range));
            match next {
                Some(c) => best = c,
                None => return Some(best),
            }
        }
    }

    /// An indented listing of the subtree, one element per line: a node as
    /// `KIND@start..end`, a token as `KIND@start..end "text"` (text range).
    /// It is deterministic and meant for tests and debugging.
    #[must_use]
    pub fn debug_dump(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        let mut depth = 0usize;
        let tree = &self.0.tree;
        for e in self.preorder() {
            match e {
                WalkEvent::Enter { id, kind, .. } => {
                    let r = tree.node_range(id).unwrap_or(TextRange::empty(0));
                    let _ = writeln!(
                        out,
                        "{}{kind:?}@{}..{}",
                        "  ".repeat(depth),
                        r.start(),
                        r.end()
                    );
                    depth += 1;
                }
                WalkEvent::Leave { .. } => depth -= 1,
                WalkEvent::Token { kind, range, .. } => {
                    let _ = writeln!(
                        out,
                        "{}{kind:?}@{}..{} {:?}",
                        "  ".repeat(depth),
                        range.start(),
                        range.end(),
                        &tree.text()[range.to_usize()]
                    );
                }
            }
        }
        out
    }
}

impl PartialEq for SyntaxNode {
    fn eq(&self, other: &SyntaxNode) -> bool {
        self.0.index == other.0.index && self.0.tree.ptr_eq(&other.0.tree)
    }
}

impl Eq for SyntaxNode {}

impl Hash for SyntaxNode {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (Arc::as_ptr(&self.0.tree.0) as usize).hash(state);
        self.0.index.hash(state);
    }
}

impl fmt::Debug for SyntaxNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let r = self.text_range();
        write!(f, "{:?}@{}..{}", self.kind(), r.start(), r.end())
    }
}

impl fmt::Display for SyntaxNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.full_text())
    }
}

impl SyntaxToken {
    /// The token's kind.
    #[inline]
    #[must_use]
    pub fn kind(&self) -> SyntaxKind {
        self.elem().0
    }

    fn elem(&self) -> (SyntaxKind, u32, u32) {
        match self.parent.0.tree.elem(self.index) {
            Elem::Token { kind, gap, len } => (kind, gap, len),
            Elem::Node { .. } => unreachable!("a token cursor on a node element"),
        }
    }

    /// The token's identity, stable for an unchanged text.
    #[inline]
    #[must_use]
    pub fn id(&self) -> TokenId {
        TokenId(self.index)
    }

    /// The node the token is a child of, as a new handle (see
    /// [`SyntaxNode::parent`]).
    #[inline]
    #[must_use]
    pub fn parent(&self) -> SyntaxNode {
        self.parent.clone()
    }

    /// The token's parent and its ancestors, innermost first.
    pub fn ancestors(&self) -> impl Iterator<Item = SyntaxNode> + use<> {
        self.parent.ancestors()
    }

    /// The range of the token's text.
    #[must_use]
    pub fn text_range(&self) -> TextRange {
        let (_, gap, len) = self.elem();
        TextRange::at(self.offset + gap, len)
    }

    /// The range of the token's gap and text together.
    #[must_use]
    pub fn full_range(&self) -> TextRange {
        let (_, gap, len) = self.elem();
        TextRange::at(self.offset, gap + len)
    }

    /// The range of the token's gap: the trivia before it.
    #[must_use]
    pub fn gap_range(&self) -> TextRange {
        let (_, gap, _) = self.elem();
        TextRange::at(self.offset, gap)
    }

    /// The token's text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.parent.0.tree.text()[self.text_range().to_usize()]
    }

    /// The token's gap: all the trivia stored before it.
    #[must_use]
    pub fn gap(&self) -> &str {
        &self.parent.0.tree.text()[self.gap_range().to_usize()]
    }

    /// The token's leading trivia: the part of its gap on the lines that
    /// begin after the token before it ended (see the module documentation
    /// of [`crate::tree`]). That is the whole gap when the gap begins a line,
    /// as it does for the first token and after a token whose text ends with
    /// a line terminator (a `NEWLINE`); otherwise it is the gap from its
    /// first line terminator on, the part before being the previous token's
    /// trailing trivia. O(1) beyond reading the gap.
    #[must_use]
    pub fn leading_trivia(&self) -> TriviaPieces<'_> {
        let gap = self.gap();
        let text = self.parent.0.tree.text();
        let skip = trivia::trailing_len(text, self.offset, gap);
        trivia::trivia_pieces(&gap[skip..], self.offset + skip as u32)
    }

    /// The token's trailing trivia: the part of the next token's gap on the
    /// line where this token ends, that is up to, not including, the gap's
    /// first line terminator. It is empty (at the start of that gap) when
    /// this token's text ends with a line terminator, as a `NEWLINE`'s does,
    /// and for the last token.
    #[must_use]
    pub fn trailing_trivia(&self) -> TrailingTrivia {
        match self.next_token() {
            Some(next) => {
                let text = self.parent.0.tree.text();
                let len = trivia::trailing_len(text, next.offset, next.gap()) as u32;
                TrailingTrivia {
                    range: TextRange::at(next.offset, len),
                    token: Some(next),
                }
            }
            None => TrailingTrivia {
                range: TextRange::empty(self.text_range().end()),
                token: None,
            },
        }
    }

    /// The next sibling node or token.
    #[must_use]
    pub fn next_sibling_or_token(&self) -> Option<SyntaxElement> {
        let mut it = self.parent.children_with_tokens();
        it.seek(self.index + 1, self.full_range().end());
        it.next()
    }

    /// The previous sibling node or token. Linear in the number of siblings
    /// before it, as for [`SyntaxNode::prev_sibling_or_token`].
    #[must_use]
    pub fn prev_sibling_or_token(&self) -> Option<SyntaxElement> {
        self.parent.child_before(self.index)
    }

    /// The next token of the tree, in text order.
    #[must_use]
    pub fn next_token(&self) -> Option<SyntaxToken> {
        let mut next = self.next_sibling_or_token();
        let mut parent = self.parent.clone();
        loop {
            match next {
                Some(SyntaxElement::Token(t)) => return Some(t),
                Some(SyntaxElement::Node(n)) => match n.first_token() {
                    Some(t) => return Some(t),
                    None => next = n.next_sibling_or_token(),
                },
                None => {
                    next = parent.next_sibling_or_token();
                    parent = parent.parent()?;
                }
            }
        }
    }

    /// The previous token of the tree, in text order. Its cost is that of
    /// [`SyntaxToken::prev_sibling_or_token`] at each level it climbs, so
    /// walking a whole file backwards token by token is quadratic in the
    /// width of its nodes; walk forwards, or use [`SyntaxNode::preorder`],
    /// to read a file in order.
    #[must_use]
    pub fn prev_token(&self) -> Option<SyntaxToken> {
        let mut prev = self.prev_sibling_or_token();
        let mut parent = self.parent.clone();
        loop {
            match prev {
                Some(SyntaxElement::Token(t)) => return Some(t),
                Some(SyntaxElement::Node(n)) => match n.last_token() {
                    Some(t) => return Some(t),
                    None => prev = n.prev_sibling_or_token(),
                },
                None => {
                    prev = parent.prev_sibling_or_token();
                    parent = parent.parent()?;
                }
            }
        }
    }
}

impl PartialEq for SyntaxToken {
    fn eq(&self, other: &SyntaxToken) -> bool {
        self.index == other.index && self.parent.0.tree.ptr_eq(&other.parent.0.tree)
    }
}

impl Eq for SyntaxToken {}

impl Hash for SyntaxToken {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (Arc::as_ptr(&self.parent.0.tree.0) as usize).hash(state);
        self.index.hash(state);
    }
}

impl fmt::Debug for SyntaxToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let r = self.text_range();
        write!(
            f,
            "{:?}@{}..{} {:?}",
            self.kind(),
            r.start(),
            r.end(),
            self.text()
        )
    }
}

impl fmt::Display for SyntaxToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}

/// The trailing trivia of a token: see [`SyntaxToken::trailing_trivia`].
#[derive(Clone, Debug)]
pub struct TrailingTrivia {
    range: TextRange,
    token: Option<SyntaxToken>,
}

impl TrailingTrivia {
    /// Where the trailing trivia is.
    #[must_use]
    pub fn range(&self) -> TextRange {
        self.range
    }

    /// Its text.
    #[must_use]
    pub fn text(&self) -> &str {
        match &self.token {
            Some(t) => &t.parent.0.tree.text()[self.range.to_usize()],
            None => "",
        }
    }

    /// Its pieces.
    #[must_use]
    pub fn pieces(&self) -> TriviaPieces<'_> {
        trivia::trivia_pieces(self.text(), self.range.start())
    }
}

impl SyntaxElement {
    /// The element's kind.
    #[must_use]
    pub fn kind(&self) -> SyntaxKind {
        match self {
            SyntaxElement::Node(n) => n.kind(),
            SyntaxElement::Token(t) => t.kind(),
        }
    }

    /// The element's range without leading trivia.
    #[must_use]
    pub fn text_range(&self) -> TextRange {
        match self {
            SyntaxElement::Node(n) => n.text_range(),
            SyntaxElement::Token(t) => t.text_range(),
        }
    }

    /// The element's range with the trivia before it.
    #[must_use]
    pub fn full_range(&self) -> TextRange {
        match self {
            SyntaxElement::Node(n) => n.full_range(),
            SyntaxElement::Token(t) => t.full_range(),
        }
    }

    /// The element's parent; `None` for the root node.
    #[must_use]
    pub fn parent(&self) -> Option<SyntaxNode> {
        match self {
            SyntaxElement::Node(n) => n.parent(),
            SyntaxElement::Token(t) => Some(t.parent()),
        }
    }

    /// The node, if the element is one.
    #[must_use]
    pub fn into_node(self) -> Option<SyntaxNode> {
        match self {
            SyntaxElement::Node(n) => Some(n),
            SyntaxElement::Token(_) => None,
        }
    }

    /// The token, if the element is one.
    #[must_use]
    pub fn into_token(self) -> Option<SyntaxToken> {
        match self {
            SyntaxElement::Token(t) => Some(t),
            SyntaxElement::Node(_) => None,
        }
    }

    /// The node, if the element is one.
    #[must_use]
    pub fn as_node(&self) -> Option<&SyntaxNode> {
        match self {
            SyntaxElement::Node(n) => Some(n),
            SyntaxElement::Token(_) => None,
        }
    }

    /// The token, if the element is one.
    #[must_use]
    pub fn as_token(&self) -> Option<&SyntaxToken> {
        match self {
            SyntaxElement::Token(t) => Some(t),
            SyntaxElement::Node(_) => None,
        }
    }
}

impl fmt::Debug for SyntaxElement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SyntaxElement::Node(n) => n.fmt(f),
            SyntaxElement::Token(t) => t.fmt(f),
        }
    }
}

impl From<SyntaxNode> for SyntaxElement {
    fn from(n: SyntaxNode) -> SyntaxElement {
        SyntaxElement::Node(n)
    }
}

impl From<SyntaxToken> for SyntaxElement {
    fn from(t: SyntaxToken) -> SyntaxElement {
        SyntaxElement::Token(t)
    }
}

/// The children of a node, in order: see [`SyntaxNode::children_with_tokens`].
///
/// Each step makes a cursor. After a child node, the offset of the next
/// child is computed only when that child is asked for (or handed over by
/// [`Descendants`], which knows it from walking the child node).
#[derive(Clone, Debug)]
pub struct Children {
    parent: SyntaxNode,
    next: u32,
    end: u32,
    /// Where the child at `next` begins, unless `stale`.
    offset: u32,
    /// Whether `offset` is out of date because a child node was passed.
    stale: bool,
}

impl Children {
    /// Moves to the child at element index `index`, which begins at `offset`.
    fn seek(&mut self, index: u32, offset: u32) {
        self.next = index;
        self.offset = offset;
        self.stale = false;
    }

    /// Where the child at `next` begins (the parent's end, once exhausted),
    /// if it is known without computing it.
    fn known_offset(&self) -> Option<u32> {
        (!self.stale).then_some(self.offset)
    }
}

impl Iterator for Children {
    type Item = SyntaxElement;

    fn next(&mut self) -> Option<SyntaxElement> {
        if self.next >= self.end {
            return None;
        }
        let index = self.next;
        let tree = &self.parent.0.tree;
        if self.stale {
            self.offset = tree.offset_of(index);
            self.stale = false;
        }
        let offset = self.offset;
        match tree.elem(index) {
            Elem::Token { gap, len, .. } => {
                self.next += 1;
                self.offset += gap + len;
                Some(SyntaxElement::Token(SyntaxToken {
                    parent: self.parent.clone(),
                    index,
                    offset,
                }))
            }
            Elem::Node { size, .. } => {
                self.next += 1 + size;
                self.stale = true;
                Some(SyntaxElement::Node(self.parent.child_node(index, offset)))
            }
        }
    }
}

/// Every element below a node, in pre-order: see
/// [`SyntaxNode::descendants_with_tokens`]. Each step makes a cursor; for a
/// walk that makes none, see [`SyntaxNode::preorder`].
#[derive(Clone, Debug)]
pub struct Descendants {
    stack: Vec<Children>,
}

impl Iterator for Descendants {
    type Item = SyntaxElement;

    fn next(&mut self) -> Option<SyntaxElement> {
        loop {
            let top = self.stack.last_mut()?;
            match top.next() {
                Some(SyntaxElement::Node(n)) => {
                    self.stack.push(n.children_with_tokens());
                    return Some(SyntaxElement::Node(n));
                }
                Some(t) => return Some(t),
                None => {
                    // The exhausted children end where their node ends,
                    // which is where the node's next sibling begins.
                    let end = self.stack.pop().and_then(|c| c.known_offset());
                    if let (Some(end), Some(parent)) = (end, self.stack.last_mut()) {
                        parent.offset = end;
                        parent.stale = false;
                    }
                }
            }
        }
    }
}

/// One step of a [`Preorder`] walk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WalkEvent {
    /// A node begins.
    Enter {
        /// The node.
        id: NodeId,
        /// Its kind.
        kind: SyntaxKind,
        /// Where its full range begins (the trivia before its first token
        /// included).
        offset: u32,
    },
    /// A token.
    Token {
        /// The token.
        id: TokenId,
        /// Its kind.
        kind: SyntaxKind,
        /// The range of its gap: the trivia before it.
        gap: TextRange,
        /// The range of its text.
        range: TextRange,
    },
    /// A node ends, after all its children.
    Leave {
        /// The node.
        id: NodeId,
        /// Its kind.
        kind: SyntaxKind,
        /// Where its full range ends.
        end: u32,
    },
}

/// A walk over a subtree that makes no cursors: see
/// [`SyntaxNode::preorder`]. Each step decodes one packed element.
#[derive(Clone, Debug)]
pub struct Preorder<'a> {
    tree: &'a GreenTree,
    next: u32,
    end: u32,
    offset: u32,
    /// The nodes entered and not yet left: the index just past each one's
    /// subtree, its identity and its kind.
    open: Vec<(u32, NodeId, SyntaxKind)>,
}

impl Iterator for Preorder<'_> {
    type Item = WalkEvent;

    #[inline]
    fn next(&mut self) -> Option<WalkEvent> {
        if let Some(&(end, id, kind)) = self.open.last()
            && self.next >= end
        {
            self.open.pop();
            return Some(WalkEvent::Leave {
                id,
                kind,
                end: self.offset,
            });
        }
        if self.next >= self.end {
            return None;
        }
        let index = self.next;
        self.next += 1;
        Some(match self.tree.elem(index) {
            Elem::Node { kind, size } => {
                self.open.push((index + 1 + size, NodeId(index), kind));
                WalkEvent::Enter {
                    id: NodeId(index),
                    kind,
                    offset: self.offset,
                }
            }
            Elem::Token { kind, gap, len } => {
                let start = self.offset;
                self.offset += gap + len;
                WalkEvent::Token {
                    id: TokenId(index),
                    kind,
                    gap: TextRange::at(start, gap),
                    range: TextRange::at(start + gap, len),
                }
            }
        })
    }
}

impl fmt::Debug for NodeData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NodeData")
            .field("index", &self.index)
            .field("offset", &self.offset)
            .finish_non_exhaustive()
    }
}

impl Drop for NodeData {
    /// Releases the chain of parents in a loop. The derived drop would
    /// release a uniquely held chain recursively, one stack frame per level,
    /// and a tree is as deep as its longest left-nested chain (a sum of a
    /// million terms is a chain a million nodes deep): a cursor made deep in
    /// such a tree would overflow the stack when dropped.
    fn drop(&mut self) {
        let mut parent = self.parent.take();
        while let Some(SyntaxNode(data)) = parent {
            // The last handle to that parent: take its own parent before it
            // is dropped, so its drop has nothing left to release.
            parent = Arc::into_inner(data).and_then(|mut d| d.parent.take());
        }
    }
}
