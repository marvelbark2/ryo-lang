//! Where the `defer`s of a function stand, and what they name.
//!
//! One walk over the body finds it, before any of it is lowered. A function
//! without a `defer` is not walked.
//!
//! Some words. A deferred expression with a `defer` in it is a *body* of its own,
//! as the function is. The *items* of a body are the statements and the value of
//! its outermost block; if it is no block, it is one item itself. A `defer` that
//! is an item is *direct*: it is registered once, and what it names lives as long
//! as the body. Any other one is *deep*. It may be registered any number of times,
//! and names that are declared in its item may be gone when it runs.

use ryo_sema::hir::{Body, ExprId, ExprKind, LocalId, Node, StmtId, StmtKind, WalkEvent};
use std::collections::{HashMap, HashSet};

/// The `defer`s of one function.
#[derive(Debug, Default)]
pub(super) struct Plan {
    /// For each item that has any, its deep ones, in the order written.
    pub(super) deep: HashMap<Node, Vec<StmtId>>,
    /// For each deep one, the names of its item that it uses, in the order in which
    /// it does.
    pub(super) uses: HashMap<StmtId, Vec<LocalId>>,
    /// The deferred expressions that are bodies.
    pub(super) bodies: HashSet<ExprId>,
    has_any: bool,
}

/// A body that is being walked.
struct Level {
    /// The `defer` that it belongs to, if it is not the function.
    defer: Option<StmtId>,
    root: ExprId,
    is_block: bool,
    /// The item in which the walk is.
    item: Option<Node>,
}

impl Level {
    fn of(body: &Body, defer: Option<StmtId>, root: ExprId) -> Level {
        Level {
            defer,
            root,
            is_block: matches!(body.expr(root).kind, ExprKind::Block(_)),
            item: None,
        }
    }
}

impl Plan {
    /// Whether the function defers nothing: what is in its lambdas is not here.
    pub(super) fn is_empty(&self) -> bool {
        !self.has_any
    }

    /// That of the function with this root.
    pub(super) fn of(body: &Body, root: ExprId) -> Plan {
        let mut plan = Plan::default();
        let mut levels = vec![Level::of(body, None, root)];
        // For each name, how deep its body is, and its item there.
        let mut declared: HashMap<LocalId, (usize, Node)> = HashMap::new();
        let mut known: HashSet<(StmtId, LocalId)> = HashSet::new();
        // What a lambda defers is its own, but it reads what is around it.
        let mut lambdas = 0;
        let mut walk = body.walk_from(Node::Expr(root));
        while let Some(event) = walk.next() {
            let depth = levels.len() - 1;
            match event {
                WalkEvent::Enter(Node::Lambda(_)) => {
                    lambdas += 1;
                    if depth == 0 {
                        walk.skip_children();
                    }
                }
                WalkEvent::Leave(Node::Lambda(_)) => lambdas -= 1,
                WalkEvent::Enter(node) => {
                    if lambdas == 0 {
                        let level = &mut levels[depth];
                        let is_around = level.is_block && node == Node::Expr(level.root);
                        if level.item.is_none() && !is_around {
                            level.item = Some(node);
                        }
                        if let Some(item) = level.item {
                            body.each_declared(node, &mut |local| {
                                declared.insert(local, (depth, item));
                            });
                        }
                    }
                    body.each_read(node, &mut |local| {
                        // The one that takes the name out of its body.
                        let Some(&(of, item)) = declared.get(&local) else {
                            return;
                        };
                        if let Some(Some(defer)) = levels.get(of + 1).map(|inner| inner.defer)
                            && levels[of].item == Some(item)
                            && known.insert((defer, local))
                        {
                            plan.uses.entry(defer).or_default().push(local);
                        }
                    });
                    if lambdas == 0
                        && let Node::Stmt(stmt) = node
                        && let StmtKind::Defer(expr) = body.stmt(stmt).kind
                    {
                        plan.has_any = true;
                        let level = &levels[depth];
                        if level.defer.is_some() {
                            plan.bodies.insert(level.root);
                        }
                        if let Some(item) = level.item.filter(|&item| item != node) {
                            plan.deep.entry(item).or_default().push(stmt);
                        }
                        levels.push(Level::of(body, Some(stmt), expr));
                    }
                }
                WalkEvent::Leave(node) => {
                    if lambdas > 0 {
                        continue;
                    }
                    if let Node::Stmt(stmt) = node
                        && levels[depth].defer == Some(stmt)
                    {
                        levels.pop();
                    }
                    if let Some(level) = levels.last_mut()
                        && level.item == Some(node)
                    {
                        level.item = None;
                    }
                }
            }
        }
        plan
    }
}
