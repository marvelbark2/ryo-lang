//! Walking a body without recursion.
//!
//! What a node is made of is written down once, in the macro `parts`. The
//! walker, the editor, the checks and the printer all read it there.

use super::body::Body;
use super::node::{
    ArgValue, At, Block, Call, Callee, Child, ExprKind, Handler, Over, PatKind, Place, PlaceRoot,
    ProjectEntry, Range, RecordEntry, StepKind, StmtKind, Subject, TemplatePart, Within,
};
use super::{ExprId, LambdaId, LocalId, PatId, StmtId};

/// A node of a body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Node {
    /// An expression.
    Expr(ExprId),
    /// A statement.
    Stmt(StmtId),
    /// A pattern.
    Pat(PatId),
    /// A lambda or a branch of `parallel`: the node around its body.
    Lambda(LambdaId),
}

/// What a node is made of, by reference.
pub(super) enum Part<'a> {
    Expr(&'a ExprId),
    Stmt(&'a StmtId),
    Pat(&'a PatId),
    Lambda(&'a LambdaId),
    /// A local that the node declares.
    Declares(&'a LocalId),
    /// A local that the node uses.
    Reads(&'a LocalId),
}

impl Part<'_> {
    pub(super) const fn node(&self) -> Option<Node> {
        match *self {
            Part::Expr(id) => Some(Node::Expr(*id)),
            Part::Stmt(id) => Some(Node::Stmt(*id)),
            Part::Pat(id) => Some(Node::Pat(*id)),
            Part::Lambda(id) => Some(Node::Lambda(*id)),
            Part::Declares(_) | Part::Reads(_) => None,
        }
    }
}

/// The same with leave to change it.
#[expect(
    dead_code,
    reason = "`parts` makes every kind; only expressions are moved so far"
)]
pub(super) enum PartMut<'a> {
    Expr(&'a mut ExprId),
    Stmt(&'a mut StmtId),
    Pat(&'a mut PatId),
    Lambda(&'a mut LambdaId),
    Declares(&'a mut LocalId),
    Reads(&'a mut LocalId),
}

macro_rules! parts {
    ($part:ident, $expr:ident, $stmt:ident, $pat:ident, $range:ident, $place:ident, $call:ident,
     $arg:ident $(, $mut:tt)?) => {
        /// Calls `f` with every part of an expression, in the order written.
        pub(super) fn $expr(kind: &$($mut)? ExprKind, f: &mut dyn FnMut($part<'_>)) {
            match kind {
                ExprKind::Literal(_) | ExprKind::Name(_) | ExprKind::OwnField(_) => {}
                ExprKind::Template(template) => {
                    for part in &$($mut)? template.parts {
                        match part {
                            TemplatePart::Text(_) => {}
                            TemplatePart::Hole(hole) => f($part::Expr(hole)),
                        }
                    }
                }
                ExprKind::Local(local) => f($part::Reads(local)),
                ExprKind::Unary { op: _, operand }
                | ExprKind::Throw(operand)
                | ExprKind::Field { subject: operand, name: _ }
                | ExprKind::Relation { subject: operand, name: _ }
                | ExprKind::Convert { operand, conversion: _ }
                | ExprKind::Narrow(operand)
                | ExprKind::Link { literal: operand, target: _ } => f($part::Expr(operand)),
                ExprKind::Binary { op: _, left, right } | ExprKind::Logic { op: _, left, right } => {
                    f($part::Expr(left));
                    f($part::Expr(right));
                }
                ExprKind::In { value, within } => {
                    f($part::Expr(value));
                    match within {
                        Within::Values(values) => f($part::Expr(values)),
                        Within::Range(range) => $range(range, f),
                    }
                }
                ExprKind::Is { value, pat } => {
                    f($part::Expr(value));
                    f($part::Pat(pat));
                }
                ExprKind::Safe { subject, receiver, access } => {
                    f($part::Expr(subject));
                    f($part::Declares(receiver));
                    f($part::Expr(access));
                }
                ExprKind::Index { subject, at } => {
                    f($part::Expr(subject));
                    match at {
                        At::One(at) => f($part::Expr(at)),
                        At::Range(range) => $range(range, f),
                    }
                }
                ExprKind::Call(call) => $call(call, f),
                ExprKind::Update { place, call } => {
                    $place(place, f);
                    $call(call, f);
                }
                ExprKind::Operation { subject, name: _, args, it } => {
                    match subject {
                        Subject::Table { def: _, span: _ } | Subject::Markup => {}
                        Subject::Value(subject) => f($part::Expr(subject)),
                    }
                    if let Some(it) = it {
                        f($part::Declares(it));
                    }
                    for arg in args {
                        $arg(&$($mut)? arg.value, f);
                    }
                }
                ExprKind::Project { subject, it, entries } => {
                    f($part::Expr(subject));
                    f($part::Declares(it));
                    for entry in entries {
                        match entry {
                            ProjectEntry::Field { name: _, value } => f($part::Expr(value)),
                            ProjectEntry::Spread(_) => {}
                        }
                    }
                }
                ExprKind::Record { entries, defaults: _ } => {
                    for entry in entries {
                        match entry {
                            RecordEntry::Field { name: _, value } | RecordEntry::Spread(value) => {
                                f($part::Expr(value));
                            }
                        }
                    }
                }
                ExprKind::List(items) | ExprKind::Error(items) => {
                    for item in items {
                        f($part::Expr(item));
                    }
                }
                ExprKind::Map(entries) => {
                    for (key, value) in entries {
                        f($part::Expr(key));
                        f($part::Expr(value));
                    }
                }
                ExprKind::Block(Block { stmts, value }) => {
                    for stmt in stmts {
                        f($part::Stmt(stmt));
                    }
                    if let Some(value) = value {
                        f($part::Expr(value));
                    }
                }
                ExprKind::If { cond, then, otherwise } => {
                    f($part::Expr(cond));
                    f($part::Expr(then));
                    if let Some(otherwise) = otherwise {
                        f($part::Expr(otherwise));
                    }
                }
                ExprKind::Match { subject, arms } => {
                    f($part::Expr(subject));
                    for arm in arms {
                        f($part::Pat(&$($mut)? arm.pat));
                        if let Some(guard) = &$($mut)? arm.guard {
                            f($part::Expr(guard));
                        }
                        f($part::Expr(&$($mut)? arm.body));
                    }
                }
                ExprKind::Catch { operand, handler } => {
                    f($part::Expr(operand));
                    match handler {
                        Handler::All { error, body } => {
                            if let Some(error) = error {
                                f($part::Declares(error));
                            }
                            f($part::Expr(body));
                        }
                        Handler::Arms(arms) => {
                            for arm in arms {
                                f($part::Pat(&$($mut)? arm.pat));
                                if let Some(guard) = &$($mut)? arm.guard {
                                    f($part::Expr(guard));
                                }
                                f($part::Expr(&$($mut)? arm.body));
                            }
                        }
                    }
                }
                ExprKind::For { over, names, body, yields: _ } => {
                    match over {
                        Over::List(over) | Over::Map(over) | Over::Stream(over) | Over::Query(over) => {
                            f($part::Expr(over));
                        }
                        Over::Range(range) => $range(range, f),
                    }
                    for name in names {
                        f($part::Declares(name));
                    }
                    f($part::Expr(body));
                }
                ExprKind::Lambda(lambda) => f($part::Lambda(lambda)),
                ExprKind::Element(element) => {
                    for attr in &$($mut)? element.attrs {
                        if let Some(value) = &$($mut)? attr.value {
                            f($part::Expr(value));
                        }
                    }
                    for child in &$($mut)? element.children {
                        match child {
                            Child::Text(_) | Child::Raw(_) | Child::Comment(_) => {}
                            Child::Hole(child) | Child::Markup(child) => f($part::Expr(child)),
                        }
                    }
                }
                ExprKind::Fragment(children) => {
                    for child in children {
                        match child {
                            Child::Text(_) | Child::Raw(_) | Child::Comment(_) => {}
                            Child::Hole(child) | Child::Markup(child) => f($part::Expr(child)),
                        }
                    }
                }
                ExprKind::ResultConversion(conversion) => {
                    if let Some(operand) = &$($mut)? conversion.operand {
                        f($part::Expr(operand));
                    }
                }
            }
        }

        fn $range(range: &$($mut)? Range, f: &mut dyn FnMut($part<'_>)) {
            f($part::Expr(&$($mut)? range.low));
            f($part::Expr(&$($mut)? range.high));
        }

        fn $place(place: &$($mut)? Place, f: &mut dyn FnMut($part<'_>)) {
            match &$($mut)? place.root {
                PlaceRoot::Local(local) => f($part::Reads(local)),
                PlaceRoot::Error(parts) => {
                    for part in parts {
                        f($part::Expr(part));
                    }
                }
            }
            for step in &$($mut)? place.steps {
                match &$($mut)? step.kind {
                    StepKind::Field(_) => {}
                    StepKind::Index(index) => f($part::Expr(index)),
                    StepKind::Error(parts) => {
                        for part in parts {
                            f($part::Expr(part));
                        }
                    }
                }
            }
        }

        fn $arg(value: &$($mut)? ArgValue, f: &mut dyn FnMut($part<'_>)) {
            match value {
                ArgValue::Expr(value) => f($part::Expr(value)),
                ArgValue::Type(_) | ArgValue::Job { def: _, span: _ } => {}
            }
        }

        fn $call(call: &$($mut)? Call, f: &mut dyn FnMut($part<'_>)) {
            if let Callee::Value(callee) = &$($mut)? call.callee {
                f($part::Expr(callee));
            }
            for arg in &$($mut)? call.args {
                $arg(&$($mut)? arg.value, f);
            }
        }

        /// Calls `f` with every part of a statement, in the order written.
        pub(super) fn $stmt(kind: &$($mut)? StmtKind, f: &mut dyn FnMut($part<'_>)) {
            match kind {
                StmtKind::Let { pat, ty: _, value } => {
                    f($part::Pat(pat));
                    f($part::Expr(value));
                }
                StmtKind::Var { local, ty: _, value } => {
                    f($part::Declares(local));
                    f($part::Expr(value));
                }
                StmtKind::Assign { place, op: _, value } => {
                    $place(place, f);
                    f($part::Expr(value));
                }
                StmtKind::While { cond, body } => {
                    f($part::Expr(cond));
                    f($part::Expr(body));
                }
                StmtKind::Return(value) => {
                    if let Some(value) = value {
                        f($part::Expr(value));
                    }
                }
                StmtKind::Break | StmtKind::Continue => {}
                StmtKind::Require { cond, otherwise } => {
                    f($part::Expr(cond));
                    match otherwise {
                        super::Otherwise::Bare => {}
                        super::Otherwise::Error(value) | super::Otherwise::Message(value) => {
                            f($part::Expr(value));
                        }
                    }
                }
                StmtKind::Parallel(branches) => {
                    for branch in branches {
                        if let Some(pat) = &$($mut)? branch.pat {
                            f($part::Pat(pat));
                        }
                        f($part::Lambda(&$($mut)? branch.lambda));
                    }
                }
                StmtKind::Defer(value) | StmtKind::Expr(value) => f($part::Expr(value)),
            }
        }

        /// Calls `f` with every part of a pattern, in the order written.
        pub(super) fn $pat(kind: &$($mut)? PatKind, f: &mut dyn FnMut($part<'_>)) {
            match kind {
                PatKind::Wildcard
                | PatKind::Literal(_)
                | PatKind::Range { low: _, high: _, inclusive: _ } => {}
                PatKind::Bind(local) => f($part::Declares(local)),
                PatKind::Case { case: _, name: _, fields }
                | PatKind::ErrorType { error: _, name: _, fields }
                | PatKind::Record(fields) => {
                    for field in fields {
                        f($part::Pat(&$($mut)? field.pat));
                    }
                }
                PatKind::List { items, rest } => {
                    for item in items {
                        f($part::Pat(item));
                    }
                    if let Some(rest) = rest
                        && let Some(local) = &$($mut)? rest.local
                    {
                        f($part::Declares(local));
                    }
                }
                PatKind::Or(items) | PatKind::Error(items) => {
                    for item in items {
                        f($part::Pat(item));
                    }
                }
            }
        }
    };
}

parts!(
    Part,
    expr_parts,
    stmt_parts,
    pat_parts,
    range_parts,
    place_parts,
    call_parts,
    arg_parts
);
parts!(
    PartMut,
    expr_parts_mut,
    stmt_parts_mut,
    pat_parts_mut,
    range_parts_mut,
    place_parts_mut,
    call_parts_mut,
    arg_parts_mut,
    mut
);

impl Body {
    /// Calls `f` with every part of a node: the nodes in it, and the locals
    /// it declares or uses.
    pub(super) fn parts(&self, node: Node, f: &mut dyn FnMut(Part<'_>)) {
        match node {
            Node::Expr(id) => expr_parts(&self.exprs[id].kind, f),
            Node::Stmt(id) => stmt_parts(&self.stmts[id].kind, f),
            Node::Pat(id) => pat_parts(&self.pats[id].kind, f),
            Node::Lambda(id) => {
                let lambda = &self.lambdas[id];
                for param in &lambda.params {
                    f(Part::Declares(param));
                }
                f(Part::Expr(&lambda.body));
            }
        }
    }

    pub(super) fn parts_mut(&mut self, node: Node, f: &mut dyn FnMut(PartMut<'_>)) {
        match node {
            Node::Expr(id) => expr_parts_mut(&mut self.exprs[id].kind, f),
            Node::Stmt(id) => stmt_parts_mut(&mut self.stmts[id].kind, f),
            Node::Pat(id) => pat_parts_mut(&mut self.pats[id].kind, f),
            Node::Lambda(id) => {
                let lambda = &mut self.lambdas[id];
                for param in &mut lambda.params {
                    f(PartMut::Declares(param));
                }
                f(PartMut::Expr(&mut lambda.body));
            }
        }
    }

    /// Calls `f` with every node directly inside `node`, in the order
    /// written. The parts of a pattern, the arms of a `match`, the entries of
    /// a literal and the steps of a place are no nodes; what is in them
    /// belongs to the node that has them.
    ///
    /// # Panics
    ///
    /// If the id is of another body.
    pub fn each_child(&self, node: Node, f: &mut dyn FnMut(Node)) {
        self.parts(node, &mut |part| {
            if let Some(node) = part.node() {
                f(node);
            }
        });
    }

    /// Calls `f` with every local that `node` itself declares.
    ///
    /// # Panics
    ///
    /// If the id is of another body.
    pub fn each_declared(&self, node: Node, f: &mut dyn FnMut(LocalId)) {
        self.parts(node, &mut |part| {
            if let Part::Declares(local) = part {
                f(*local);
            }
        });
    }

    /// Calls `f` with every local that `node` itself reads or assigns.
    ///
    /// # Panics
    ///
    /// If the id is of another body.
    pub fn each_read(&self, node: Node, f: &mut dyn FnMut(LocalId)) {
        self.parts(node, &mut |part| {
            if let Part::Reads(local) = part {
                f(*local);
            }
        });
    }

    /// Walks the whole body from its root.
    #[must_use]
    pub fn walk(&self) -> Walk<'_> {
        self.walk_from(Node::Expr(self.root))
    }

    /// Walks a node and everything in it.
    #[must_use]
    pub fn walk_from(&self, node: Node) -> Walk<'_> {
        Walk {
            body: self,
            pending: vec![WalkEvent::Enter(node)],
            path: Vec::new(),
            lambdas: Vec::new(),
            entered: None,
        }
    }
}

/// A step of a [`Walk`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkEvent {
    /// A node, before what is in it.
    Enter(Node),
    /// The same node, after what is in it.
    Leave(Node),
}

/// A walk over the nodes of a body, in the order written, each once before
/// and once after what is in it. It keeps its path in a vector, so depth
/// costs no stack.
#[derive(Debug, Clone)]
pub struct Walk<'b> {
    body: &'b Body,
    pending: Vec<WalkEvent>,
    path: Vec<Node>,
    /// The lambdas in the path.
    lambdas: Vec<LambdaId>,
    /// The node of the last event, if that was its `Enter`.
    entered: Option<Node>,
}

impl Walk<'_> {
    /// The nodes around the node of the last event, the outermost first.
    #[must_use]
    pub fn ancestors(&self) -> &[Node] {
        &self.path
    }

    /// How many nodes are around the node of the last event.
    #[must_use]
    pub fn depth(&self) -> usize {
        self.path.len()
    }

    /// The innermost lambda around the node of the last event. It is kept, not
    /// searched for, so a pass may ask at every node.
    #[must_use]
    pub fn lambda(&self) -> Option<LambdaId> {
        self.lambdas.last().copied()
    }

    /// After `Enter`: leaves out what is in the node. Its `Leave` comes next.
    pub fn skip_children(&mut self) {
        let leave = self
            .pending
            .iter()
            .rposition(|event| matches!(event, WalkEvent::Leave(_)));
        self.pending.truncate(leave.map_or(0, |n| n + 1));
    }
}

impl Iterator for Walk<'_> {
    type Item = WalkEvent;

    fn next(&mut self) -> Option<WalkEvent> {
        // The node of the last `Enter` joins the path only now, so that
        // `ancestors` does not have it in between.
        let event = self.pending.pop()?;
        match event {
            WalkEvent::Enter(node) => {
                if let Some(parent) = self.entered.take() {
                    self.path.push(parent);
                    if let Node::Lambda(lambda) = parent {
                        self.lambdas.push(lambda);
                    }
                }
                self.pending.push(WalkEvent::Leave(node));
                let start = self.pending.len();
                let Walk { body, pending, .. } = self;
                body.each_child(node, &mut |child| pending.push(WalkEvent::Enter(child)));
                self.pending[start..].reverse();
                self.entered = Some(node);
            }
            WalkEvent::Leave(node) => {
                if self.entered.take() != Some(node)
                    && let Some(Node::Lambda(_)) = self.path.pop()
                {
                    self.lambdas.pop();
                }
            }
        }
        Some(event)
    }
}
