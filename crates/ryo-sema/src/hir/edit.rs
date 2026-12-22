//! Changing a body that is built: a later pass wraps nodes, replaces them,
//! gives them other types and fills in values, and no other id changes.

use super::body::{Body, Lambda, Local, LocalOrigin, Slots};
use super::map::Expand;
use super::node::{
    Child, Expr, ExprKind, Literal, Pat, PatKind, Stmt, StmtKind, TemplateKind, TemplatePart, Text,
};
use super::tree::{self, TreeError};
use super::walk::{Node, PartMut, WalkEvent};
use super::{ExprId, LambdaId, LocalId, PatId, StmtId};
use crate::ty::{Id, Ty, Types};
use ryo_base::{Span, Symbol};
use ryo_sig::Effects;
use ryo_syntax::lex::keeps_space;
use std::collections::BTreeSet;

/// Leave to change a body; made by [`Body::edit`].
#[derive(Debug)]
pub struct Edit<'b> {
    body: &'b mut Body,
    exprs: Vec<Option<Node>>,
    stmts: Vec<Option<Node>>,
    pats: Vec<Option<Node>>,
    lambdas: Vec<Option<Node>>,
    /// The uppermost nodes of what is cut off.
    cut_off: BTreeSet<Node>,
    /// The locals that a replaced node declared.
    dropped: BTreeSet<LocalId>,
}

/// A value that the source text of a literal has and that
/// [`Edit::each_value`] offers to fill in.
#[derive(Debug)]
pub enum ValueSlot<'a> {
    /// Of a literal.
    Literal {
        /// The literal.
        literal: &'a mut Literal,
        /// The type the checker gave it.
        ty: Ty,
    },
    /// Of the pieces of a literal with holes. They are read together, because
    /// the lines are adjusted over the whole literal (§2.7).
    Template {
        /// What it is a literal of.
        kind: TemplateKind,
        /// Its pieces, in order; `None` for a hole.
        pieces: Vec<Option<&'a mut Text>>,
    },
    /// Of a piece of text in markup.
    Text {
        /// The text.
        text: &'a mut Text,
        /// Where it stands, which says how it is read.
        space: TextIn,
    },
}

/// Where a piece of text in markup stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TextIn {
    /// In content.
    Markup {
        /// Whether an element around it, at any depth, keeps its white space
        /// (§2.10).
        kept: bool,
    },
    /// In `script` or `style`.
    Raw,
    /// In a comment.
    Comment,
}

impl Body {
    /// Changes the body. `f` gets leave to change it, and the types, to make
    /// those of new nodes. Afterwards the captures of the lambdas and the list
    /// of what the body names are computed anew.
    ///
    /// # Errors
    ///
    /// If the nodes are no tree any more. The body is then as `f` left it, and
    /// must not be used.
    pub fn edit<R>(
        &mut self,
        types: &mut Types,
        f: impl FnOnce(&mut Edit<'_>, &mut Types) -> R,
    ) -> Result<R, TreeError> {
        let mut edit = Edit {
            exprs: vec![None; self.exprs.len()],
            stmts: vec![None; self.stmts.len()],
            pats: vec![None; self.pats.len()],
            lambdas: vec![None; self.lambdas.len()],
            cut_off: self.detached.iter().copied().collect(),
            dropped: self.dropped.iter().copied().collect(),
            body: self,
        };
        let mut pairs = Vec::new();
        tree::each_parent(edit.body, &mut |child, parent| pairs.push((child, parent)));
        for (child, parent) in pairs {
            *edit.slot(child) = Some(parent);
        }
        let result = f(&mut edit, types);
        let (cut_off, mut dropped) = (edit.cut_off, edit.dropped);
        self.detached = cut_off.into_iter().collect();
        self.dropped = dropped.iter().copied().collect();
        tree::check(self)?;
        // Another node may declare one that a replaced node declared.
        for event in self.walk() {
            if let WalkEvent::Enter(node) = event {
                self.each_declared(node, &mut |local| {
                    dropped.remove(&local);
                });
            }
        }
        self.dropped = dropped.into_iter().collect();
        self.map_ids(&mut Expand(types));
        tree::derive(self, types);
        Ok(result)
    }
}

impl Edit<'_> {
    /// The body as it is now.
    #[must_use]
    pub const fn body(&self) -> &Body {
        self.body
    }

    fn slot(&mut self, node: Node) -> &mut Option<Node> {
        match node {
            Node::Expr(id) => &mut self.exprs[id.index()],
            Node::Stmt(id) => &mut self.stmts[id.index()],
            Node::Pat(id) => &mut self.pats[id.index()],
            Node::Lambda(id) => &mut self.lambdas[id.index()],
        }
    }

    /// The node around `node`; `None` for the root, for a node that is cut off
    /// and for one that was added and that no other names yet.
    ///
    /// A node that is [added](Edit::add) is the parent of the nodes that it
    /// names from then on, wherever they stood before.
    ///
    /// # Panics
    ///
    /// If the id is of another body.
    #[must_use]
    pub fn parent(&self, node: Node) -> Option<Node> {
        match node {
            Node::Expr(id) => self.exprs[id.index()],
            Node::Stmt(id) => self.stmts[id.index()],
            Node::Pat(id) => self.pats[id.index()],
            Node::Lambda(id) => self.lambdas[id.index()],
        }
    }

    /// The nodes around `node`, the innermost first.
    ///
    /// # Panics
    ///
    /// If the id is of another body.
    pub fn ancestors(&self, node: Node) -> impl Iterator<Item = Node> {
        std::iter::successors(self.parent(node), |&node| self.parent(node))
    }

    /// The nodes as they are now, what is in a node before the node. A pass
    /// goes over this list instead of recursing; nodes that it adds are not
    /// in it.
    #[must_use]
    pub fn post_order(&self) -> Vec<Node> {
        tree::post_order(self.body)
    }

    /// Adds an expression that is not in place yet, for a node that is given
    /// to [`replace`](Edit::replace). It takes over the nodes that it names:
    /// the place that they had has to be replaced before the edit ends, and
    /// what is around it then stays theirs.
    pub fn add(&mut self, ty: Ty, span: Span, kind: ExprKind) -> ExprId {
        let id = self.body.exprs.push(Expr { ty, span, kind });
        self.exprs.push(None);
        self.adopt(Node::Expr(id));
        id
    }

    /// Adds a statement, like [`add`](Edit::add), for a block that is given to
    /// [`replace`](Edit::replace).
    pub fn add_stmt(&mut self, span: Span, kind: StmtKind) -> StmtId {
        let id = self.body.stmts.push(Stmt { span, kind });
        self.stmts.push(None);
        self.adopt(Node::Stmt(id));
        id
    }

    /// Adds a pattern, like [`add`](Edit::add).
    pub fn add_pat(&mut self, ty: Ty, span: Span, kind: PatKind) -> PatId {
        let id = self.body.pats.push(Pat { ty, span, kind });
        self.pats.push(None);
        self.adopt(Node::Pat(id));
        id
    }

    /// Adds a lambda, like [`add`](Edit::add). Its slots are not computed.
    pub fn add_lambda(
        &mut self,
        params: Vec<LocalId>,
        body: ExprId,
        result: Ty,
        span: Span,
    ) -> LambdaId {
        let id = self.body.lambdas.push(Lambda {
            params,
            body,
            result,
            span,
            captures: Vec::new(),
            slots: Slots::default(),
        });
        self.lambdas.push(None);
        self.adopt(Node::Lambda(id));
        id
    }

    /// Adds a local. The node that declares it names it.
    pub fn add_local(&mut self, name: Symbol, ty: Ty, span: Span, origin: LocalOrigin) -> LocalId {
        self.body.locals.push(Local {
            name,
            ty,
            span,
            origin,
            written: None,
        })
    }

    /// Makes `node` the parent of the nodes in it.
    fn adopt(&mut self, node: Node) {
        let mut children = Vec::new();
        self.body
            .each_child(node, &mut |child| children.push(child));
        for child in children {
            // An id that the body lacks is reported at the end of the edit.
            if self.body.has(child) && self.slot(child).replace(node).is_none() {
                self.cut_off.remove(&child);
            }
        }
    }

    /// Puts a node around an expression. `make` gets the expression's id and
    /// says what stands around it. The new node takes the place of the old
    /// one, has its span and gets the next id; the old one keeps its own.
    ///
    /// This goes over what is directly in the parent, so to wrap every element
    /// of a long list one by one takes time that grows with the square of its
    /// length. Instead, [`add`](Edit::add) the node around each element, and
    /// [`replace`](Edit::replace) the list once by one of these nodes.
    ///
    /// # Panics
    ///
    /// If the id is of another body.
    pub fn wrap(&mut self, expr: ExprId, ty: Ty, make: impl FnOnce(ExprId) -> ExprKind) -> ExprId {
        let parent = self.parent(Node::Expr(expr));
        let was_cut_off = self.cut_off.contains(&Node::Expr(expr));
        let span = self.body.exprs[expr].span;
        let outer = self.add(ty, span, make(expr));
        *self.slot(Node::Expr(outer)) = parent;
        match parent {
            Some(parent) => self.body.parts_mut(parent, &mut |part| {
                if let PartMut::Expr(id) = part
                    && *id == expr
                {
                    *id = outer;
                }
            }),
            None if self.body.root == expr => self.body.root = outer,
            None if was_cut_off => {
                self.cut_off.insert(Node::Expr(outer));
            }
            None => {}
        }
        outer
    }

    /// Makes an expression something else. It keeps its id, span and place.
    /// What was in it, is not in the new kind and was not taken over by a node
    /// added before is cut off: it keeps its id and is not walked any more.
    ///
    /// So is a local that the expression declared itself, such as the `it` of
    /// a projection or the variable of a `for`, if the new kind does not
    /// declare it. What still reads it has to go in the same edit; otherwise
    /// that is an error, as it is for a local of a node that was cut off.
    ///
    /// # Panics
    ///
    /// If the id is of another body.
    pub fn replace(&mut self, expr: ExprId, ty: Ty, kind: ExprKind) {
        self.change(Node::Expr(expr), |body| {
            body.exprs[expr].ty = ty;
            body.exprs[expr].kind = kind;
        });
    }

    /// Makes a statement something else, like [`replace`](Edit::replace).
    ///
    /// # Panics
    ///
    /// If the id is of another body.
    pub fn replace_stmt(&mut self, stmt: StmtId, kind: StmtKind) {
        self.change(Node::Stmt(stmt), |body| body.stmts[stmt].kind = kind);
    }

    fn change(&mut self, node: Node, change: impl FnOnce(&mut Body)) {
        let mut before = Vec::new();
        self.body.each_child(node, &mut |child| before.push(child));
        let dropped = &mut self.dropped;
        self.body.each_declared(node, &mut |local| {
            dropped.insert(local);
        });
        change(self.body);
        for child in before {
            // What an added node has taken over has its place there.
            if self.parent(child) == Some(node) {
                *self.slot(child) = None;
                self.cut_off.insert(child);
            }
        }
        self.adopt(node);
    }

    /// Gives an expression another type, as what is around a converted value
    /// may need.
    ///
    /// # Panics
    ///
    /// If the id is of another body.
    pub fn retype(&mut self, expr: ExprId, ty: Ty) {
        self.body.exprs[expr].ty = ty;
    }

    /// Gives a local another type.
    ///
    /// # Panics
    ///
    /// If the id is of another body.
    pub fn retype_local(&mut self, local: LocalId, ty: Ty) {
        self.body.locals[local].ty = ty;
    }

    /// Gives a pattern another type.
    ///
    /// # Panics
    ///
    /// If the id is of another body.
    pub fn retype_pat(&mut self, pat: PatId, ty: Ty) {
        self.body.pats[pat].ty = ty;
    }

    /// Gives the body, or a lambda in it, another type of result.
    ///
    /// # Panics
    ///
    /// If the id is of another body.
    pub fn retype_result(&mut self, lambda: Option<LambdaId>, ty: Ty) {
        match lambda {
            Some(id) => self.body.lambdas[id].result = ty,
            None => self.body.result = ty,
        }
    }

    /// Fills in what the conversion of a result does. `false` if the
    /// expression is none.
    ///
    /// # Panics
    ///
    /// If the id is of another body.
    pub fn set_result_facts(&mut self, expr: ExprId, effects: Effects, can_wait: bool) -> bool {
        let ExprKind::ResultConversion(conversion) = &mut self.body.exprs[expr].kind else {
            return false;
        };
        conversion.effects = Some(effects);
        conversion.can_wait = Some(can_wait);
        true
    }

    /// Calls `f` with every literal and piece of text of the body, patterns
    /// included, for its value to be filled in.
    pub fn each_value(&mut self, types: &Types, f: &mut dyn FnMut(ValueSlot<'_>)) {
        let kept: Vec<ExprId> = {
            let keeps = |node: Node| match node {
                Node::Expr(id) => match &self.body.exprs[id].kind {
                    ExprKind::Element(element) => keeps_space(types.text(element.name.symbol)),
                    _ => false,
                },
                _ => false,
            };
            let texts = self.body.exprs.iter().filter(|(_, expr)| {
                matches!(expr.kind, ExprKind::Element(_) | ExprKind::Fragment(_))
            });
            let inside = |id| keeps(Node::Expr(id)) || self.ancestors(Node::Expr(id)).any(keeps);
            texts.map(|(id, _)| id).filter(|&id| inside(id)).collect()
        };
        for (id, expr) in self.body.exprs.iter_mut() {
            let ty = expr.ty;
            let kept = kept.binary_search(&id).is_ok();
            match &mut expr.kind {
                ExprKind::Literal(literal) => {
                    f(ValueSlot::Literal { literal, ty });
                }
                ExprKind::Template(template) => {
                    let pieces = template.parts.iter_mut().map(|part| match part {
                        TemplatePart::Text(text) => Some(text),
                        TemplatePart::Hole(_) => None,
                    });
                    f(ValueSlot::Template {
                        kind: template.kind,
                        pieces: pieces.collect(),
                    });
                }
                ExprKind::Element(element) => each_text(&mut element.children, kept, f),
                ExprKind::Fragment(children) => each_text(children, kept, f),
                _ => {}
            }
        }
        for (_, pat) in self.body.pats.iter_mut() {
            let ty = pat.ty;
            let mut one = |literal: &mut super::PatLiteral| {
                f(ValueSlot::Literal {
                    literal: &mut literal.literal,
                    ty,
                });
            };
            match &mut pat.kind {
                PatKind::Literal(literal) => one(literal),
                PatKind::Range {
                    low,
                    high,
                    inclusive: _,
                } => {
                    one(low);
                    one(high);
                }
                _ => {}
            }
        }
    }
}

fn each_text(children: &mut [Child], kept: bool, f: &mut dyn FnMut(ValueSlot<'_>)) {
    for child in children {
        let (text, space) = match child {
            Child::Text(text) => (text, TextIn::Markup { kept }),
            Child::Raw(text) => (text, TextIn::Raw),
            Child::Comment(text) => (text, TextIn::Comment),
            Child::Hole(_) | Child::Markup(_) => continue,
        };
        f(ValueSlot::Text { text, space });
    }
}
