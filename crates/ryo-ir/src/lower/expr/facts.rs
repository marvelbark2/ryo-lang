//! When things happen in a body.
//!
//! A value that was read from a `var` is copied, or gets a count, if something
//! that runs before the value is used can change the variable. To find that out
//! by looking through what comes in between would cost the square of a chain of
//! operators. So one walk over the body gives a number to each node as it is
//! entered and as it is left, in the order in which the source is evaluated, and
//! notes at which numbers variables are changed. Whether one is changed between
//! two numbers is then a search in a sorted list.
//!
//! A lambda is walked where it stands. What it reads of the variables around it
//! it has captured there, and it changes none of them.
//!
//! The number of a node in the body of a loop says nothing of the next time that
//! the body runs. Nobody has to ask: all operands of a node are evaluated on one
//! way through the body.
//!
//! ## Alternatives rejected
//!
//! - **A copy of every variable that is read** beside another operand: a list
//!   would be retained for each `xs[i] + xs[j]`.
//! - **A set of changed variables for each node**: as many sets as nodes, each
//!   the union of those inside.

use ryo_sema::hir::{Body, ExprId, ExprKind, LocalId, Node, PatId, StmtKind, WalkEvent};
use ryo_sema::ty::Id;
use std::collections::HashMap;

/// When each thing in a body happens.
#[derive(Debug, Default)]
pub(in crate::lower) struct Facts {
    /// For each expression, when it begins and ends.
    exprs: Vec<(u32, u32)>,
    /// For each pattern, the same.
    pats: Vec<(u32, u32)>,
    /// For each local, when it is declared.
    declared: Vec<u32>,
    /// For each local, when it is assigned or updated.
    writes: Vec<Vec<u32>>,
    /// For each local, when it is read, captured or named as a place.
    uses: Vec<Vec<u32>>,
    /// For each local, whether deferred code names it.
    deferred: Vec<bool>,
    /// When a statement leaves a loop or the function.
    exits: Vec<u32>,
    /// When a pattern gives something a name.
    binds: Vec<u32>,
    /// The same, for the names that deferred code uses.
    kept: Vec<u32>,
    /// For each change in the operand of a `catch`, by when it begins: when the
    /// innermost such operand begins.
    caught: HashMap<u32, u32>,
}

/// A stretch of a body, from after one number to another.
#[derive(Debug, Clone, Copy)]
pub(in crate::lower) struct Stretch {
    from: u32,
    to: u32,
}

impl Facts {
    /// Walks a body.
    pub(in crate::lower) fn of(body: &Body) -> Facts {
        let mut facts = Facts {
            exprs: vec![(0, 0); body.exprs().len()],
            pats: vec![(0, 0); body.pats().len()],
            declared: vec![0; body.locals().len()],
            writes: vec![Vec::new(); body.locals().len()],
            uses: vec![Vec::new(); body.locals().len()],
            deferred: vec![false; body.locals().len()],
            ..Facts::default()
        };
        let (mut now, mut defers) = (0u32, 0u32);
        // The operands of the `catch`es around, and when they begin.
        let mut operands: Vec<(ExprId, u32)> = Vec::new();
        let mut operand = None;
        let mut names = Vec::new();
        for event in body.walk() {
            now += 1;
            match event {
                WalkEvent::Enter(node) => {
                    if let Node::Expr(expr) = node
                        && operand.take() == Some(expr)
                    {
                        operands.push((expr, now));
                    }
                    facts.enter(body, node, now);
                    if defers > 0 {
                        body.each_read(node, &mut |local| facts.deferred[local.index()] = true);
                    }
                    match node {
                        Node::Expr(expr) => match &body.expr(expr).kind {
                            ExprKind::Catch { operand: inner, .. } => operand = Some(*inner),
                            ExprKind::Update { .. } => {
                                if let Some(&(_, start)) = operands.last() {
                                    facts.caught.insert(now, start);
                                }
                            }
                            _ => {}
                        },
                        Node::Stmt(stmt) => match &body.stmt(stmt).kind {
                            StmtKind::Defer(_) => defers += 1,
                            StmtKind::Assign { .. } => {
                                if let Some(&(_, start)) = operands.last() {
                                    facts.caught.insert(now, start);
                                }
                            }
                            _ => {}
                        },
                        Node::Pat(_) => {
                            body.each_declared(node, &mut |local| names.push((now, local)));
                        }
                        Node::Lambda(_) => {}
                    }
                }
                WalkEvent::Leave(node) => {
                    facts.leave(body, node, now);
                    match node {
                        Node::Expr(expr) => {
                            if operands.last().is_some_and(|&(inner, _)| inner == expr) {
                                operands.pop();
                            }
                        }
                        Node::Stmt(stmt) => {
                            if matches!(body.stmt(stmt).kind, StmtKind::Defer(_)) {
                                defers -= 1;
                            }
                        }
                        Node::Pat(_) | Node::Lambda(_) => {}
                    }
                }
            }
        }
        // What defers something stands behind the name that it uses.
        names.retain(|&(_, local)| facts.deferred[local.index()]);
        facts.kept = names.into_iter().map(|(time, _)| time).collect();
        facts
    }

    fn enter(&mut self, body: &Body, node: Node, now: u32) {
        body.each_declared(node, &mut |local| self.declared[local.index()] = now);
        body.each_read(node, &mut |local| self.uses[local.index()].push(now));
        match node {
            Node::Expr(expr) => self.exprs[expr.index()].0 = now,
            Node::Stmt(stmt) => {
                let kind = &body.stmt(stmt).kind;
                if matches!(
                    kind,
                    StmtKind::Return(_) | StmtKind::Break | StmtKind::Continue
                ) {
                    self.exits.push(now);
                }
            }
            Node::Pat(pat) => {
                self.pats[pat.index()].0 = now;
                body.each_declared(node, &mut |_| self.binds.push(now));
            }
            Node::Lambda(_) => {}
        }
    }

    fn leave(&mut self, body: &Body, node: Node, now: u32) {
        let place = match node {
            Node::Expr(expr) => {
                self.exprs[expr.index()].1 = now;
                match &body.expr(expr).kind {
                    ExprKind::Update { place, .. } => Some(place),
                    _ => None,
                }
            }
            Node::Stmt(stmt) => match &body.stmt(stmt).kind {
                StmtKind::Assign { place, .. } => Some(place),
                _ => None,
            },
            Node::Pat(pat) => {
                self.pats[pat.index()].1 = now;
                None
            }
            Node::Lambda(_) => None,
        };
        if let Some(place) = place
            && let ryo_sema::hir::PlaceRoot::Local(local) = place.root
        {
            self.writes[local.index()].push(now);
        }
    }

    /// From the end of one expression to the end of another, which is evaluated
    /// after it.
    pub(in crate::lower) fn between(&self, first: ExprId, last: ExprId) -> Stretch {
        Stretch {
            from: self.exprs[first.index()].1,
            to: self.exprs[last.index()].1,
        }
    }

    /// The whole of an expression.
    pub(in crate::lower) fn during(&self, expr: ExprId) -> Stretch {
        let (from, to) = self.exprs[expr.index()];
        Stretch {
            from: from.saturating_sub(1),
            to,
        }
    }

    /// From the beginning of one expression to the end of another.
    pub(in crate::lower) fn across(&self, first: ExprId, last: ExprId) -> Stretch {
        Stretch {
            from: self.exprs[first.index()].0.saturating_sub(1),
            to: self.exprs[last.index()].1,
        }
    }

    /// Whether a variable is changed there.
    pub(in crate::lower) fn is_changed(&self, local: LocalId, there: Stretch) -> bool {
        some_in(&self.writes[local.index()], there)
    }

    /// Whether a local is read, changed or captured there.
    pub(in crate::lower) fn is_used(&self, local: LocalId, there: Stretch) -> bool {
        some_in(&self.uses[local.index()], there)
    }

    /// Whether a statement there leaves a loop or the function.
    pub(in crate::lower) fn has_exit(&self, there: Stretch) -> bool {
        some_in(&self.exits, there)
    }

    /// Whether something in an expression gives a name to something.
    pub(in crate::lower) fn has_names(&self, expr: ExprId) -> bool {
        some_in(&self.binds, self.during(expr))
    }

    /// Whether something in an expression gives a name that deferred code uses.
    pub(in crate::lower) fn has_kept_names(&self, expr: ExprId) -> bool {
        some_in(&self.kept, self.during(expr))
    }

    /// Whether a pattern gives something a name.
    pub(in crate::lower) fn binds(&self, pat: PatId) -> bool {
        let (from, to) = self.pats[pat.index()];
        some_in(
            &self.binds,
            Stretch {
                from: from.saturating_sub(1),
                to,
            },
        )
    }

    /// Whether a variable can be read after the change that `node` makes has
    /// failed: deferred code names it, or a `catch` stands between the two.
    pub(in crate::lower) fn outlives(&self, local: LocalId, node: Change) -> bool {
        let start = node.start;
        self.deferred[local.index()]
            || self
                .caught
                .get(&start)
                .is_some_and(|&operand| self.declared[local.index()] < operand)
    }

    /// Whether deferred code names a local.
    pub(in crate::lower) fn is_deferred(&self, local: LocalId) -> bool {
        self.deferred[local.index()]
    }

    /// The change that a call makes to the place before its dot.
    pub(in crate::lower) fn update(&self, expr: ExprId) -> Change {
        Change {
            start: self.exprs[expr.index()].0,
        }
    }

    /// The change that an assignment makes, of which this is the first index or
    /// the right side. Its statement begins right before the first expression in
    /// it.
    pub(in crate::lower) fn assignment(&self, first: ExprId) -> Change {
        Change {
            start: self.exprs[first.index()].0.saturating_sub(1),
        }
    }
}

/// A change of a variable, by when its node begins.
#[derive(Debug, Clone, Copy)]
pub(in crate::lower) struct Change {
    start: u32,
}

/// Whether one of the numbers, which are in order, is in a stretch.
fn some_in(times: &[u32], there: Stretch) -> bool {
    let first = times.partition_point(|&time| time <= there.from);
    times.get(first).is_some_and(|&time| time <= there.to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ryo_base::{FileId, SourceDb, Span};
    use ryo_sema::hir::{
        Block, BodyBuilder, BodyKind, BodyOwner, Handler, Literal, LiteralKind, LocalOrigin, Place,
        PlaceRoot, StmtId,
    };
    use ryo_sema::ty::{Ty, Types};

    struct Maker {
        body: BodyBuilder,
        types: Types,
        span: Span,
    }

    impl Maker {
        fn one(&mut self) -> ExprId {
            let literal = Literal {
                kind: LiteralKind::Int,
                text: "1".into(),
                value: None,
            };
            let kind = ExprKind::Literal(literal);
            self.body.expr(Ty::INT, self.span, kind)
        }

        fn variable(&mut self, name: &str) -> (LocalId, StmtId) {
            let name = self.types.name(name);
            let local = self.body.local(name, Ty::INT, self.span, LocalOrigin::Var);
            let value = self.one();
            let kind = StmtKind::Var {
                local,
                ty: None,
                value,
            };
            (local, self.body.stmt(self.span, kind))
        }

        /// Assigns 1. Gives the right side too, by which the change is known.
        fn assign(&mut self, local: LocalId) -> (ExprId, StmtId) {
            let value = self.one();
            let place = Place {
                root: PlaceRoot::Local(local),
                root_ty: Ty::INT,
                steps: Vec::new(),
                root_span: self.span,
                span: self.span,
            };
            let kind = StmtKind::Assign {
                place,
                op: None,
                value,
            };
            (value, self.body.stmt(self.span, kind))
        }

        fn block(&mut self, stmts: Vec<StmtId>) -> ExprId {
            let value = Some(self.one());
            let kind = ExprKind::Block(Block { stmts, value });
            self.body.expr(Ty::INT, self.span, kind)
        }

        fn caught(&mut self, operand: ExprId, body: ExprId) -> ExprId {
            let handler = Handler::All { error: None, body };
            let kind = ExprKind::Catch { operand, handler };
            self.body.expr(Ty::INT, self.span, kind)
        }
    }

    /// `{ var a; { var b; { var c; a = 1; b = 1; c = 1; 1 } catch { b = 1; 1 } }
    /// catch { a = 1; 1 } }`: a change outlives its failure if the variable is
    /// declared outside of a `catch` whose operand has the change.
    #[test]
    fn a_variable_outlives_a_change_in_the_operand_of_a_catch() {
        let mut sources = SourceDb::new();
        let file: FileId = sources.add("main.ryo", "").expect("a source");
        let mut types = Types::new();
        let owner = BodyOwner::Def(types.add_def("it"));
        let span = sources.file(file).full_span();
        let mut m = Maker {
            body: BodyBuilder::new(owner, BodyKind::Function, span),
            types,
            span,
        };
        let (a, var_a) = m.variable("a");
        let (b, var_b) = m.variable("b");
        let (c, var_c) = m.variable("c");
        let (in_a, set_a) = m.assign(a);
        let (in_b, set_b) = m.assign(b);
        let (in_c, set_c) = m.assign(c);
        let (handler_b, again_b) = m.assign(b);
        let (handler_a, again_a) = m.assign(a);
        let innermost = m.block(vec![var_c, set_a, set_b, set_c]);
        let inner_handler = m.block(vec![again_b]);
        let inner = m.caught(innermost, inner_handler);
        let statement = m.body.stmt(span, StmtKind::Expr(inner));
        let middle = m.block(vec![var_b, statement]);
        let outer_handler = m.block(vec![again_a]);
        let outer = m.caught(middle, outer_handler);
        let statement = m.body.stmt(span, StmtKind::Expr(outer));
        let root = m.block(vec![var_a, statement]);
        let body = m.body.finish(root, Ty::INT, &m.types).expect("a tree");

        let facts = Facts::of(&body);
        let outlives = |local, value| facts.outlives(local, facts.assignment(value));
        assert!(outlives(a, in_a), "declared outside of both");
        assert!(outlives(b, in_b), "declared between the two");
        assert!(!outlives(c, in_c), "declared in the operand itself");
        assert!(!outlives(b, handler_b), "the outer operand declares it");
        assert!(!outlives(a, handler_a), "a handler is no operand");
        assert!([a, b, c].iter().all(|&local| !facts.is_deferred(local)));
    }
}
