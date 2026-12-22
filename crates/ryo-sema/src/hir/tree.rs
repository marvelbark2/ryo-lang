//! Whether the nodes of a body form a tree, and what follows from it: the
//! captures of its lambdas and the list of what it names.

use super::body::{Body, Use, UseKind, UseTarget};
use super::node::{ArgValue, Call, Callee, ExprKind, NameRef, PatKind, Subject};
use super::walk::{Node, Part, WalkEvent};
use super::{LambdaId, LocalId};
use crate::ty::{Id, Ty, TyKind, Types};
use std::fmt;

/// Why nodes are no body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TreeError {
    /// A node names one that the body does not have.
    ForeignNode {
        /// The node that names it; `None` for the root.
        parent: Option<Node>,
        /// What it names.
        node: Node,
    },
    /// A node names a local that the body does not have.
    ForeignLocal {
        /// The node; `None` for the parameters.
        node: Option<Node>,
        /// What it names.
        local: LocalId,
    },
    /// A node stands in two places, or inside itself.
    NodeTwice(Node),
    /// A node stands nowhere.
    NodeUnused(Node),
    /// A local that nothing declares.
    LocalUndeclared(LocalId),
    /// A local declared in two places that are not alternatives of one
    /// pattern.
    LocalTwice(LocalId),
    /// A local of a lambda, used outside of it.
    LocalOutOfReach {
        /// The node that uses it.
        node: Node,
        /// The local.
        local: LocalId,
    },
}

impl fmt::Display for TreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TreeError::ForeignNode { parent, node } => {
                write!(
                    f,
                    "{parent:?} names {node:?}, which this body does not have"
                )
            }
            TreeError::ForeignLocal { node, local } => {
                write!(f, "{node:?} names {local:?}, which this body does not have")
            }
            TreeError::NodeTwice(node) => write!(f, "{node:?} stands in two places"),
            TreeError::NodeUnused(node) => write!(f, "{node:?} stands nowhere"),
            TreeError::LocalUndeclared(local) => write!(f, "nothing declares {local:?}"),
            TreeError::LocalTwice(local) => write!(f, "{local:?} is declared twice"),
            TreeError::LocalOutOfReach { node, local } => {
                write!(f, "{node:?} uses {local:?} outside of its lambda")
            }
        }
    }
}

impl std::error::Error for TreeError {}

/// What each node was found to be.
struct Seen {
    exprs: Vec<bool>,
    stmts: Vec<bool>,
    pats: Vec<bool>,
    lambdas: Vec<bool>,
}

impl Seen {
    fn new(body: &Body) -> Seen {
        Seen {
            exprs: vec![false; body.exprs.len()],
            stmts: vec![false; body.stmts.len()],
            pats: vec![false; body.pats.len()],
            lambdas: vec![false; body.lambdas.len()],
        }
    }

    fn mark(&mut self, node: Node) -> bool {
        let seen = match node {
            Node::Expr(id) => &mut self.exprs[id.index()],
            Node::Stmt(id) => &mut self.stmts[id.index()],
            Node::Pat(id) => &mut self.pats[id.index()],
            Node::Lambda(id) => &mut self.lambdas[id.index()],
        };
        !std::mem::replace(seen, true)
    }

    fn missing(&self) -> Option<Node> {
        let first = |seen: &[bool]| seen.iter().position(|seen| !seen);
        None.or(first(&self.exprs).map(|n| Node::Expr(Id::new(n))))
            .or(first(&self.stmts).map(|n| Node::Stmt(Id::new(n))))
            .or(first(&self.pats).map(|n| Node::Pat(Id::new(n))))
            .or(first(&self.lambdas).map(|n| Node::Lambda(Id::new(n))))
    }
}

/// Where a local is declared.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Declared {
    lambda: Option<LambdaId>,
    /// The outermost `p | q` around the declaration, if there is one.
    either: Option<Node>,
}

/// Checks that the nodes form one tree from the root, in which every local is
/// declared once and used within reach.
///
/// Every id is checked before it is followed, so a walk of a body that
/// passes cannot fail.
pub(super) fn check(body: &Body) -> Result<(), TreeError> {
    let mut cut_off = vec![false; body.locals.len()];
    for local in &body.dropped {
        cut_off[local.index()] = true;
    }
    let declared = check_nodes(body, &mut cut_off)?;
    check_reads(body, &declared, &cut_off)
}

fn check_nodes(body: &Body, cut_off: &mut [bool]) -> Result<Vec<Option<Declared>>, TreeError> {
    let mut seen = Seen::new(body);
    let mut declared: Vec<Option<Declared>> = vec![None; body.locals.len()];
    let nowhere = Declared {
        lambda: None,
        either: None,
    };
    for &param in &body.params {
        let slot = declared
            .get_mut(param.index())
            .ok_or(TreeError::ForeignLocal {
                node: None,
                local: param,
            })?;
        if slot.replace(nowhere).is_some() {
            return Err(TreeError::LocalTwice(param));
        }
    }
    let root = Node::Expr(body.root);
    if !body.has(root) {
        return Err(TreeError::ForeignNode {
            parent: None,
            node: root,
        });
    }
    seen.mark(root);
    let mut stack = vec![(root, nowhere)];
    while let Some((node, mut within)) = stack.pop() {
        if let Node::Lambda(id) = node {
            within.lambda = Some(id);
        }
        if let Node::Pat(id) = node
            && matches!(body.pats[id].kind, PatKind::Or(_))
        {
            within.either = within.either.or(Some(node));
        }
        let mut result = Ok(());
        body.parts(node, &mut |part| {
            if result.is_ok() {
                result = check_part(body, node, &part, within, &mut seen, &mut declared);
            }
            if result.is_ok()
                && let Some(child) = part.node()
            {
                stack.push((child, within));
            }
        });
        result?;
    }
    check_cut_off(body, &mut seen, cut_off)?;
    match seen.missing() {
        Some(node) => Err(TreeError::NodeUnused(node)),
        None => Ok(declared),
    }
}

/// Marks what an edit has cut off. It is not walked any more, so what is new
/// in the tree may declare the same locals.
fn check_cut_off(body: &Body, seen: &mut Seen, cut_off: &mut [bool]) -> Result<(), TreeError> {
    let mut stack = body.detached.clone();
    let mut foreign = None;
    while let Some(node) = stack.pop() {
        if !seen.mark(node) {
            continue;
        }
        body.parts(node, &mut |part| match (part.node(), &part) {
            (Some(child), _) if body.has(child) => stack.push(child),
            (Some(child), _) => foreign = Some((node, child)),
            (None, Part::Declares(local)) if local.index() < cut_off.len() => {
                cut_off[local.index()] = true;
            }
            (None, _) => {}
        });
    }
    match foreign {
        Some((parent, node)) => Err(TreeError::ForeignNode {
            parent: Some(parent),
            node,
        }),
        None => Ok(()),
    }
}

fn check_part(
    body: &Body,
    node: Node,
    part: &Part<'_>,
    within: Declared,
    seen: &mut Seen,
    declared: &mut [Option<Declared>],
) -> Result<(), TreeError> {
    if let Some(child) = part.node() {
        if !body.has(child) {
            return Err(TreeError::ForeignNode {
                parent: Some(node),
                node: child,
            });
        }
        if !seen.mark(child) {
            return Err(TreeError::NodeTwice(child));
        }
    }
    if let Part::Declares(&local) | Part::Reads(&local) = *part {
        let slot = declared
            .get_mut(local.index())
            .ok_or(TreeError::ForeignLocal {
                node: Some(node),
                local,
            })?;
        if matches!(part, Part::Declares(_)) {
            let alternative = within.either.is_some() && *slot == Some(within);
            if slot.is_some() && !alternative {
                return Err(TreeError::LocalTwice(local));
            }
            *slot = Some(within);
        }
    }
    Ok(())
}

fn check_reads(
    body: &Body,
    declared: &[Option<Declared>],
    cut_off: &[bool],
) -> Result<(), TreeError> {
    let undeclared =
        |(declared, cut_off): (&Option<Declared>, &bool)| declared.is_none() && !cut_off;
    if let Some(local) = declared.iter().zip(cut_off).position(undeclared) {
        return Err(TreeError::LocalUndeclared(LocalId::new(local)));
    }
    let mut result = Ok(());
    each_node(body, &mut |node, around| {
        body.each_read(node, &mut |local| {
            let found = match declared[local.index()] {
                None => Err(TreeError::LocalUndeclared(local)),
                Some(Declared {
                    lambda: Some(lambda),
                    ..
                }) if !around.contains(&lambda) => Err(TreeError::LocalOutOfReach { node, local }),
                Some(_) => Ok(()),
            };
            if result.is_ok() {
                result = found;
            }
        });
    });
    result
}

/// Calls `f` with every node from the root on, in the order written, and the
/// lambdas around it.
fn each_node(body: &Body, f: &mut dyn FnMut(Node, &[LambdaId])) {
    let mut around = Vec::new();
    for event in body.walk() {
        match event {
            WalkEvent::Enter(node) => {
                f(node, &around);
                if let Node::Lambda(id) = node {
                    around.push(id);
                }
            }
            WalkEvent::Leave(Node::Lambda(_)) => {
                around.pop();
            }
            WalkEvent::Leave(_) => {}
        }
    }
}

/// Computes the captures of the lambdas, and what the body names. The body
/// has passed [`check`].
pub(super) fn derive(body: &mut Body, types: &Types) {
    let mut depth_of: Vec<usize> = vec![0; body.locals.len()];
    let mut captures: Vec<Vec<LocalId>> = vec![Vec::new(); body.lambdas.len()];
    let mut uses = Vec::new();
    // How many lambdas are around the declaration of each local.
    each_node(body, &mut |node, around| {
        let depth = around.len() + usize::from(matches!(node, Node::Lambda(_)));
        body.each_declared(node, &mut |local| depth_of[local.index()] = depth);
    });
    each_node(body, &mut |node, around| {
        body.each_read(node, &mut |local| {
            for lambda in &around[depth_of[local.index()].min(around.len())..] {
                captures[lambda.index()].push(local);
            }
        });
        if let Node::Expr(expr) = node {
            let lambda = around.last().copied();
            named(
                &body.exprs[expr].kind,
                body.exprs[expr].ty,
                types,
                &mut |target, how| {
                    uses.push(Use {
                        target,
                        how,
                        expr,
                        lambda,
                    });
                },
            );
        }
    });
    for (n, list) in captures.into_iter().enumerate() {
        body.lambdas[LambdaId::new(n)].captures = super::body::sorted(list);
    }
    body.uses = uses;
}

/// Calls `f` with what one expression names by itself.
fn named(kind: &ExprKind, ty: Ty, types: &Types, f: &mut dyn FnMut(UseTarget, UseKind)) {
    match kind {
        ExprKind::Name(name) => match name {
            NameRef::Function { def, .. } | NameRef::ClientFn(def) => {
                f(UseTarget::Def(*def), UseKind::Passed);
            }
            NameRef::Entry { entry, .. } => f(UseTarget::Entry(*entry), UseKind::Passed),
            NameRef::Let(def) | NameRef::Table(def) => f(UseTarget::Def(*def), UseKind::Read),
            NameRef::Context(super::ContextRef::Def(def)) => {
                f(UseTarget::Def(*def), UseKind::Read);
            }
            NameRef::Context(super::ContextRef::Request) => {}
            NameRef::Case(_) => declared(ty, types, UseKind::Read, f),
        },
        ExprKind::Call(call) | ExprKind::Update { place: _, call } => {
            called(call, ty, types, f);
        }
        ExprKind::Operation { subject, args, .. } => {
            if let Subject::Table { def, .. } = subject {
                f(UseTarget::Def(*def), UseKind::Read);
            }
            args.iter().for_each(|arg| argument(&arg.value, types, f));
        }
        _ => {}
    }
}

fn called(call: &Call, ty: Ty, types: &Types, f: &mut dyn FnMut(UseTarget, UseKind)) {
    match &call.callee {
        Callee::Function { def, .. }
        | Callee::Job(def)
        | Callee::ClientFn(def)
        | Callee::Error(def) => f(UseTarget::Def(*def), UseKind::Called),
        Callee::Library { entry, .. } => f(UseTarget::Entry(*entry), UseKind::Called),
        Callee::Record(ty) | Callee::Parse(ty) | Callee::Cases(ty) => {
            declared(*ty, types, UseKind::Called, f);
        }
        Callee::Case(_) => declared(ty, types, UseKind::Called, f),
        Callee::Value(_) | Callee::Convert => {}
    }
    for arg in &call.args {
        if let super::ArgParam::Context(super::ContextRef::Def(def)) = arg.param {
            f(UseTarget::Def(def), UseKind::Read);
        }
        argument(&arg.value, types, f);
    }
}

fn argument(value: &ArgValue, types: &Types, f: &mut dyn FnMut(UseTarget, UseKind)) {
    match value {
        ArgValue::Expr(_) => {}
        ArgValue::Type(ty) => declared(ty.ty, types, UseKind::Read, f),
        ArgValue::Job { def, .. } => f(UseTarget::Def(*def), UseKind::JobArgument),
    }
}

/// The declaration that a type names, if it is one. A type that the table
/// lacks is for the verifier to refuse.
fn declared(ty: Ty, types: &Types, how: UseKind, f: &mut dyn FnMut(UseTarget, UseKind)) {
    if ty.index() < types.len()
        && let TyKind::Declared(def, _) = types.kind(ty)
    {
        f(UseTarget::Def(def), how);
    }
}

/// For every expression of a body, its parent.
pub(super) fn each_parent(body: &Body, f: &mut dyn FnMut(Node, Node)) {
    let mut nodes = vec![Node::Expr(body.root)];
    nodes.extend(&body.detached);
    while let Some(node) = nodes.pop() {
        body.each_child(node, &mut |child| {
            f(child, node);
            nodes.push(child);
        });
    }
}

/// Every node from the root on, children first.
pub(super) fn post_order(body: &Body) -> Vec<Node> {
    body.walk()
        .filter_map(|event| match event {
            WalkEvent::Enter(_) => None,
            WalkEvent::Leave(node) => Some(node),
        })
        .collect()
}
