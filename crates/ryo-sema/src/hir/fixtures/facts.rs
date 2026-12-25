//! The slots of a fixture, by the rules of §9.8, §10.3 and §10.5 and the
//! plan's rulings on them, computed over all bodies until nothing changes.
//! It is made for programs of this size and is no model for the tasks that
//! compute the slots of real ones.

use super::super::*;
use super::{EntryFacts, complete};
use crate::ty::{
    ColumnKind, DeclKind, DefId, EntryRef, Id, IdVec, LibraryPart, Name, ParamDefault,
    PolicyAction, Presence, SiteId, TableKey, Ty, TyKind, TypeId, Types, Via,
};
use rustc_hash::FxHashMap;
use ryo_sig::{Effect, Effects};
use std::collections::{BTreeMap, BTreeSet};

/// What running a node can do.
#[derive(Debug, Clone, Default, PartialEq)]
struct Does {
    errors: ErrorSet,
    effects: Effects,
    after_commit: Effects,
    after_response: Effects,
    contexts: BTreeSet<ContextRef>,
    read: BTreeSet<DefId>,
    written: BTreeSet<DefId>,
    sql: bool,
    wait: bool,
    /// The policies of the statements it sends.
    policies: BTreeMap<SiteId, Leaves>,
    /// The same for what it starts and does not finish: neither a `sudo`
    /// around it nor the body of a test switches these off (§21.5(1)).
    later: BTreeMap<SiteId, Leaves>,
}

/// What a policy can make a statement throw, as long as nothing caught it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Leaves {
    /// What the contexts of the policy throw.
    contexts: bool,
    /// `Forbidden`, because the policy refuses a row (§9.8(5)).
    refusal: bool,
}

impl Leaves {
    const NOTHING: Leaves = Leaves {
        contexts: false,
        refusal: false,
    };

    fn add(&mut self, other: Leaves) {
        self.contexts |= other.contexts;
        self.refusal |= other.refusal;
    }
}

impl Does {
    fn effect(effect: Effect) -> Does {
        Does {
            effects: Effects::NONE.with(effect),
            ..Does::default()
        }
    }

    fn add(&mut self, other: &Does) {
        self.errors.add(&other.errors);
        self.effects = self.effects.union(other.effects);
        self.after_commit = self.after_commit.union(other.after_commit);
        self.after_response = self.after_response.union(other.after_response);
        self.contexts.extend(&other.contexts);
        self.read.extend(&other.read);
        self.written.extend(&other.written);
        self.sql |= other.sql;
        self.wait |= other.wait;
        for (own, others) in [
            (&mut self.policies, &other.policies),
            (&mut self.later, &other.later),
        ] {
            for (site, leaves) in others {
                own.entry(*site).or_default().add(*leaves);
            }
        }
    }

    /// Everything that a policy can make it throw.
    fn leaves(&mut self) -> impl Iterator<Item = &mut Leaves> {
        self.policies.values_mut().chain(self.later.values_mut())
    }

    /// What naming it without running it does (§10.3(2)).
    fn named(mut self) -> Does {
        self.wait = false;
        self
    }

    /// The same for what runs when a `sudo` around it may be over.
    fn later(mut self) -> Does {
        for (site, leaves) in std::mem::take(&mut self.policies) {
            self.later.entry(site).or_default().add(leaves);
        }
        self
    }
}

/// The library's definition with this name, if the program has it.
pub(super) fn library_def(program: &Program, name: &str) -> Option<DefId> {
    let named = |def: &Def| {
        matches!(def.parent, Parent::Library(_))
            && def
                .name
                .is_some_and(|own| program.types.text(own.symbol) == name)
    };
    program
        .defs()
        .iter()
        .find(|(_, def)| named(def))
        .map(|(id, _)| id)
}

/// Computes every slot of the program.
pub(super) fn fill(program: &mut Program, library: &[EntryFacts]) {
    clients(program);
    let (pass, lambdas) = Pass::over(program, library);
    let filled: Vec<(Slots, Vec<Slots>)> = pass
        .bodies
        .iter()
        .zip(&lambdas)
        .map(|((_, root), inner)| {
            (
                pass.slots(root),
                inner.iter().map(|d| pass.slots(d)).collect(),
            )
        })
        .collect();
    for (id, (root, inner)) in program.bodies().ids().zip(filled) {
        let body = program.body_mut(id);
        body.slots = root;
        for (n, slots) in inner.into_iter().enumerate() {
            *body.lambda_slots_mut(LambdaId::new(n)) = slots;
        }
    }
}

/// The errors and effects of client functions (§10.2, §23.3).
fn clients(program: &mut Program) {
    let errors = ["Upstream", "Timeout"]
        .into_iter()
        .filter_map(|e| library_def(program, e));
    let errors = ErrorSet::of(errors, false);
    for id in program.defs().ids() {
        let def = program.def(id);
        let DefKind::ClientFn(client) = &def.kind else {
            continue;
        };
        let around = match def.parent {
            Parent::Def(client) => program.def(client).kind.options(),
            _ => &[],
        };
        let idempotent = client.options.iter().chain(around).any(|option| {
            program.types.text(option.name.symbol) == "idempotent"
                && program.bodies_of(BodyOwner::Site(option.site)).any(|body| {
                    let body = program.body(body);
                    matches!(&body.expr(body.root).kind, ExprKind::Literal(literal)
                        if literal.kind == LiteralKind::True)
                })
        });
        let effect = match client.verb {
            _ if idempotent => Effect::NetIdem,
            Verb::Get => Effect::NetRead,
            Verb::Put | Verb::Delete => Effect::NetIdem,
            Verb::Post | Verb::Patch | Verb::Ws => Effect::NetWrite,
        };
        let DefKind::ClientFn(client) = &mut program.def_mut(id).kind else {
            continue;
        };
        client.errors = Some(errors.clone());
        client.effects = Some(Effects::NONE.with(effect));
    }
}

/// The slots of a body that the program does not have, and of its lambdas.
#[cfg(test)]
pub(super) fn of_body(
    program: &Program,
    library: &[EntryFacts],
    body: &Body,
) -> (Slots, Vec<Slots>) {
    let (pass, _) = Pass::over(program, library);
    let (root, lambdas) = pass.body(body, &mut FxHashMap::default());
    let lambdas = lambdas.iter().map(|does| pass.slots(does));
    (pass.slots(&root), lambdas.collect())
}

/// The slots of a body that does nothing but take a value of the type from
/// outside.
#[cfg(test)]
pub(super) fn of_ids_in(program: &Program, library: &[EntryFacts], ty: Ty) -> Slots {
    let (pass, _) = Pass::over(program, library);
    pass.slots(&pass.resolving(ty))
}

struct Pass<'p> {
    program: &'p Program,
    library: FxHashMap<EntryRef, &'p EntryFacts>,
    /// What the last round found about each body.
    bodies: IdVec<BodyId, Does>,
    /// And about the functions used as values, by their type (§10.3(4)).
    values: FxHashMap<TypeId, Does>,
}

impl<'p> Pass<'p> {
    /// What every body of the program does, and the lambdas in each.
    fn over(program: &'p Program, library: &'p [EntryFacts]) -> (Pass<'p>, Vec<Vec<Does>>) {
        let mut pass = Pass {
            program,
            library: library.iter().map(|facts| (facts.entry, facts)).collect(),
            bodies: program
                .bodies()
                .iter()
                .map(|_| Does::default())
                .collect::<Vec<_>>()
                .into(),
            values: FxHashMap::default(),
        };
        loop {
            let mut lambdas = Vec::new();
            let mut values: FxHashMap<TypeId, Does> = FxHashMap::default();
            let mut bodies = Vec::new();
            for (_, body) in program.bodies().iter() {
                let (root, inner) = pass.body(body, &mut values);
                bodies.push(root);
                lambdas.push(inner);
            }
            let bodies = IdVec::from(bodies);
            if bodies == pass.bodies && values == pass.values {
                return (pass, lambdas);
            }
            (pass.bodies, pass.values) = (bodies, values);
        }
    }

    fn types(&self) -> &'p Types {
        &self.program.types
    }

    fn text(&self, name: Name) -> &'p str {
        self.types().text(name.symbol)
    }

    fn throws(&self, name: &str) -> Does {
        let error = library_def(self.program, name);
        let error = error.unwrap_or_else(|| panic!("the library has no {name}"));
        let errors = ErrorSet::of([error], false);
        Does {
            errors,
            ..Does::default()
        }
    }

    fn throws_a(&self, ty: Ty) -> Does {
        let types = self.types();
        let errors = match types.kind(types.base(ty)) {
            TyKind::Declared(def, _) if types.decl_kind(def) == Some(DeclKind::Error) => {
                ErrorSet::of([def], false)
            }
            TyKind::Error => ErrorSet::new(),
            _ => ErrorSet::of([], true),
        };
        Does {
            errors,
            ..Does::default()
        }
    }

    /// What the bodies of an owner do, together.
    fn of(&self, owner: BodyOwner) -> Does {
        let mut does = Does::default();
        for body in self.program.bodies_of(owner) {
            does.add(&self.bodies[body]);
        }
        does
    }

    fn of_function(&self, def: DefId, type_args: &[Ty]) -> Does {
        match self.program.body_of(BodyOwner::Def(def), type_args) {
            Some(body) => self.bodies[body].clone(),
            None => self.of(BodyOwner::Def(def)),
        }
    }

    fn of_entry(&self, entry: EntryRef, type_args: &[Ty]) -> Does {
        if let Some(def) = complete::implementation(self.program, entry) {
            return self.of_function(def, type_args);
        }
        let facts = self.library[&entry];
        Does {
            errors: facts.errors.clone(),
            effects: facts.effects,
            wait: facts.can_wait && self.encoding_waits(entry, type_args),
            ..Does::default()
        }
    }

    /// Whether what an entry encodes, if it does, can hold markup: that is
    /// all that the functions of `log`, `Json` and `to_json` wait for.
    fn encoding_waits(&self, entry: EntryRef, type_args: &[Ty]) -> bool {
        let types = self.types();
        let encodes = match entry.part {
            LibraryPart::Module(module) => types.text(module) == "std.log",
            LibraryPart::Prelude(_) => ["Json", "to_json"].contains(&types.text(entry.name)),
        };
        !encodes || type_args.iter().any(|&ty| complete::holds_html(types, ty))
    }

    fn of_client(&self, def: DefId) -> Does {
        let mut does = Does {
            wait: true,
            ..Does::default()
        };
        if let DefKind::ClientFn(client) = &self.program.def(def).kind {
            does.errors = client.errors.clone().unwrap_or_default();
            does.effects = client.effects.unwrap_or_default();
        }
        does
    }

    /// What a name used as a value stands for, if that is a function.
    fn of_name(&self, name: &NameRef) -> Option<Does> {
        match name {
            NameRef::Function { def, type_args } => Some(self.of_function(*def, type_args)),
            NameRef::Entry { entry, type_args } => Some(self.of_entry(*entry, type_args)),
            NameRef::ClientFn(def) => Some(self.of_client(*def)),
            NameRef::Let(_) | NameRef::Context(_) | NameRef::Table(_) | NameRef::Case(_) => None,
        }
    }

    /// Adds the policy that governs an action on a table (§21.1(1)).
    /// `refusal` says that a row it refuses makes the statement throw.
    fn policy(&self, does: &mut Does, table: DefId, action: PolicyAction, refusal: bool) {
        let Some(decl) = self.types().table(table) else {
            return;
        };
        let next: &[PolicyAction] = match action {
            PolicyAction::Read => &[PolicyAction::Read],
            PolicyAction::Write => &[PolicyAction::Write, PolicyAction::Read],
            PolicyAction::Create => &[
                PolicyAction::Create,
                PolicyAction::Write,
                PolicyAction::Read,
            ],
        };
        if let Some(policy) = next.iter().find_map(|&action| decl.policy(action)) {
            let leaves = Leaves {
                contexts: true,
                refusal,
            };
            does.policies.entry(policy.site).or_default().add(leaves);
        }
    }

    fn read(&self, does: &mut Does, table: DefId) {
        does.read.insert(table);
        self.policy(does, table, PolicyAction::Read, false);
    }

    /// What a body does, and each lambda in it.
    fn body(&self, body: &Body, values: &mut FxHashMap<TypeId, Does>) -> (Does, Vec<Does>) {
        let mut found: FxHashMap<Node, Does> = FxHashMap::default();
        let nodes = nodes(body);
        let without = self.without_policies(body, &nodes);
        let parts = self.parts(body, &nodes);
        for (node, around) in nodes {
            let around = Around {
                nodes: &around,
                parts: &parts,
            };
            let mut does = Does::default();
            let call = match node {
                Node::Expr(id) => matches!(
                    body.expr(id).kind,
                    ExprKind::Call(_)
                        | ExprKind::Update { .. }
                        | ExprKind::Operation { .. }
                        | ExprKind::Catch { .. }
                ),
                _ => false,
            };
            if !call {
                body.each_child(node, &mut |child| does.add(&found[&child]));
            }
            match node {
                Node::Expr(id) => self.expr(body, id, around, &mut found, &mut does, values),
                Node::Stmt(id) => match &body.stmt(id).kind {
                    StmtKind::Require { cond: _, otherwise } => does.add(&match otherwise {
                        Otherwise::Bare => self.throws("Forbidden"),
                        Otherwise::Message(_) => self.throws("Invalid"),
                        Otherwise::Error(error) => self.throws_a(body.expr(*error).ty),
                    }),
                    StmtKind::Parallel(_) => does.wait = true,
                    _ => {}
                },
                Node::Pat(_) | Node::Lambda(_) => {}
            }
            // The statements of a policy or an invariant are those of whoever
            // uses the table.
            if body.kind == BodyKind::Policy
                || matches!(node, Node::Lambda(id) if without.contains(&id))
            {
                does.policies.clear();
            }
            found.insert(node, does);
        }
        let lambdas = body.lambdas().ids();
        let lambdas = lambdas.map(|id| found.remove(&Node::Lambda(id)).unwrap_or_default());
        let lambdas = lambdas.collect();
        let mut root = found.remove(&Node::Expr(body.root)).unwrap_or_default();
        if body.kind == BodyKind::Test {
            root.policies.clear();
        }
        if let BodyOwner::Def(def) = body.owner
            && let DefKind::Route(route) = &self.program.def(def).kind
        {
            root.add(&self.binding(route));
        }
        (root, lambdas)
    }

    /// The lambdas that run while policies are off: one given to `sudo`, and
    /// one that is over before the call that it is given to, where that call
    /// is in such a lambda or in the body of a test (§21.5(1), §29.6(2)).
    fn without_policies(&self, body: &Body, nodes: &[(Node, Vec<Node>)]) -> BTreeSet<LambdaId> {
        let mut without = BTreeSet::new();
        // What is around a lambda comes before it.
        for (node, around) in nodes.iter().rev() {
            let Node::Lambda(id) = *node else { continue };
            let outside = around.iter().rev().find_map(|node| match node {
                Node::Lambda(lambda) => Some(without.contains(lambda)),
                _ => None,
            });
            let is_off = outside.unwrap_or(body.kind == BodyKind::Test);
            let holds = match around[..] {
                [.., Node::Stmt(id)] => {
                    is_off && matches!(body.stmt(id).kind, StmtKind::Parallel(_))
                }
                [.., Node::Expr(user), Node::Expr(_)] => match &body.expr(user).kind {
                    ExprKind::Operation { .. } => is_off,
                    ExprKind::Call(Call {
                        callee: Callee::Library { entry, .. },
                        ..
                    }) => match self.types().text(entry.name) {
                        "sudo" => !self.is_sent_later(body.expr(user).ty),
                        "after_commit" | "after_response" | "stream" => false,
                        _ => is_off,
                    },
                    _ => false,
                },
                _ => false,
            };
            if holds {
                without.insert(id);
            }
        }
        without
    }

    /// Whether a value of the type can have statements that are sent after it is
    /// made: a query, a stream, or a response with a stream in it.
    fn is_sent_later(&self, ty: Ty) -> bool {
        let types = self.types();
        complete::holds(types, ty, |part| {
            matches!(types.kind(part), TyKind::Query(_) | TyKind::Stream(_))
                || complete::is_library_type(self.program, part, "Response")
        })
    }

    /// The expressions whose value is reached from the row of a statement around
    /// them. A relation, a projection or an aggregate of one is a part of that
    /// statement (§18.3(3), §18.6).
    fn parts(&self, body: &Body, nodes: &[(Node, Vec<Node>)]) -> BTreeSet<ExprId> {
        let exprs = || {
            nodes.iter().rev().filter_map(|(node, _)| match node {
                Node::Expr(id) => Some((*id, &body.expr(*id).kind)),
                _ => None,
            })
        };
        let receivers = exprs().filter_map(|(_, kind)| match kind {
            ExprKind::Safe {
                subject, receiver, ..
            } => Some((*receiver, *subject)),
            _ => None,
        });
        let receivers = receivers.collect();
        let own = body.locals().iter().filter_map(|(id, local)| {
            let is_row = matches!(
                local.origin,
                LocalOrigin::It(ItRole::PolicyRow | ItRole::StoredRow)
            );
            is_row.then_some(id)
        });
        let mut rows: BTreeSet<LocalId> = own.collect();
        // What is around a node comes before it.
        for (_, kind) in exprs() {
            match kind {
                ExprKind::Operation { args, .. } => {
                    for arg in args {
                        let ArgValue::Expr(mut value) = arg.value else {
                            continue;
                        };
                        while let ExprKind::Convert { operand, .. } = body.expr(value).kind {
                            value = operand;
                        }
                        if let ExprKind::Lambda(lambda) = body.expr(value).kind {
                            rows.extend(&body.lambda(lambda).params);
                        }
                    }
                }
                ExprKind::Project { subject, it, .. }
                    if is_query(self.types(), body.expr(*subject).ty)
                        || starts_at(body, *subject, &rows, &receivers) =>
                {
                    rows.insert(*it);
                }
                _ => {}
            }
        }
        let parts = exprs().filter(|&(id, _)| starts_at(body, id, &rows, &receivers));
        parts.map(|(id, _)| id).collect()
    }

    /// What the runtime does with the ids in a value from outside: where a
    /// policy says who can read the table, it looks up whether the caller can
    /// read the row (§12.4(9), §21.3(2)).
    fn resolving(&self, ty: Ty) -> Does {
        let types = self.types();
        let mut tables = BTreeSet::new();
        complete::holds(types, ty, |part| {
            if let TyKind::Id(row) = types.kind(part) {
                tables.extend(types.row_table(row));
            }
            false
        });
        let mut does = Does::default();
        for table in tables {
            let decl = types.table(table);
            if decl.is_some_and(|decl| decl.policy(PolicyAction::Read).is_some()) {
                does.add(&Does::effect(Effect::DbRead));
                self.read(&mut does, table);
            }
        }
        does
    }

    /// What finding the values of a route's parameters does (§9.8(2), §10.2).
    /// The route's body is called with them, so that it does not wait for it.
    fn binding(&self, route: &RouteDecl) -> Does {
        let mut does = Does::default();
        for param in &route.params {
            let errors: &[&str] = match param.origin {
                Some(Origin::Connection) => &[],
                // A token that is refused (§12.9(5)).
                Some(Origin::LinkToken) => &["Invalid", "NotFound", "Forbidden"],
                // A decoder reads the body (§12.4(5)).
                Some(Origin::RecordBody | Origin::JsonBody) => {
                    &["Invalid", "NotFound", "BadRequest", "UnsupportedMediaType"]
                }
                _ => &["Invalid", "NotFound"],
            };
            for error in errors {
                does.add(&self.throws(error));
            }
            let row = self.types().without_null(param.ty.ty);
            if let Some(table) = self.types().row_table(row) {
                does.add(&Does::effect(Effect::DbRead));
                self.read(&mut does, table);
            } else if param.origin != Some(Origin::Connection) {
                does.add(&self.resolving(row));
            }
            for site in [param.scope, param.default].into_iter().flatten() {
                does.add(&self.of(BodyOwner::Site(site)).named());
            }
        }
        does
    }

    fn expr(
        &self,
        body: &Body,
        id: ExprId,
        around: Around<'_>,
        found: &mut FxHashMap<Node, Does>,
        does: &mut Does,
        values: &mut FxHashMap<TypeId, Does>,
    ) {
        let expr = body.expr(id);
        let mut value = |does: &Does| {
            if let Some(ty) = self.types().try_identity(expr.ty) {
                values.entry(ty).or_default().add(does);
            }
        };
        match &expr.kind {
            ExprKind::Name(name) => match name {
                NameRef::Context(context) => {
                    does.contexts.insert(*context);
                    if let ContextRef::Def(def) = context {
                        does.add(&self.of(BodyOwner::Def(*def)));
                    }
                }
                NameRef::Table(table) => self.read(does, *table),
                _ => {
                    if let Some(named) = self.of_name(name) {
                        value(&named);
                        does.add(&named.named().later());
                    }
                }
            },
            ExprKind::Lambda(_) => {
                value(does);
                *does = std::mem::take(does).named().later();
            }
            ExprKind::Throw(error) => does.add(&self.throws_a(body.expr(*error).ty)),
            ExprKind::Call(call) => self.call(body, expr.ty, call, found, does),
            ExprKind::Update { place, call } => {
                for step in &place.steps {
                    if let StepKind::Index(at) = step.kind {
                        does.add(&found[&Node::Expr(at)]);
                    }
                }
                self.call(body, expr.ty, call, found, does);
            }
            ExprKind::Operation {
                subject,
                name,
                args,
                it: _,
            } => {
                let reads = self.operation(body, *subject, *name, args, found, does);
                let is_part =
                    matches!(subject, Subject::Value(value) if around.parts.contains(value));
                if reads && !is_part {
                    does.add(&Does {
                        wait: true,
                        ..Does::effect(Effect::DbRead)
                    });
                }
            }
            ExprKind::Relation { subject, name } => {
                self.relation(body, *subject, *name, around, does);
            }
            ExprKind::Project {
                subject, entries, ..
            } => {
                let types = self.types();
                let runs = |entry: &ProjectEntry| match entry {
                    ProjectEntry::Field { value, .. } => {
                        matches!(
                            types.kind(types.resolve(body.expr(*value).ty)),
                            TyKind::Query(_)
                        )
                    }
                    ProjectEntry::Spread(_) => false,
                };
                let is_part =
                    is_query(types, body.expr(*subject).ty) || around.parts.contains(subject);
                if !is_part && entries.iter().any(runs) {
                    does.add(&Does::effect(Effect::DbRead));
                    does.wait = true;
                }
            }
            ExprKind::Record { defaults, .. } => {
                let fields = self.types().constructor_fields(expr.ty).unwrap_or_default();
                for &n in defaults {
                    does.add(&self.field_default(fields[n as usize].presence()));
                }
            }
            ExprKind::Catch { operand, handler } => {
                let mut tried = found[&Node::Expr(*operand)].clone();
                let mut rest = Does::default();
                match handler {
                    Handler::All { error: _, body } => {
                        tried.errors = ErrorSet::new();
                        tried.leaves().for_each(|leaves| *leaves = Leaves::NOTHING);
                        rest.add(&found[&Node::Expr(*body)]);
                    }
                    Handler::Arms(arms) => {
                        let refused = self.throws("Forbidden").errors;
                        for arm in arms {
                            tried.errors = left_by(body, arm, &tried.errors);
                            if left_by(body, arm, &refused).is_empty() {
                                tried.leaves().for_each(|leaves| leaves.refusal = false);
                            }
                            for part in arm.guard.iter().chain([&arm.body]) {
                                rest.add(&found[&Node::Expr(*part)]);
                            }
                        }
                    }
                }
                does.add(&tried);
                does.add(&rest);
            }
            ExprKind::For {
                over: Over::Query(_),
                ..
            } => {
                does.add(&Does::effect(Effect::DbRead));
                does.wait = true;
            }
            ExprKind::For {
                over: Over::Stream(_),
                ..
            } => does.wait = true,
            ExprKind::ResultConversion(result) => {
                does.effects = does.effects.union(result.effects.unwrap_or_default());
                does.wait |= result.can_wait.unwrap_or_default();
            }
            _ => {}
        }
    }

    /// What evaluating the default of a field does.
    fn field_default(&self, presence: Presence) -> Does {
        match presence {
            Presence::Default(default) => {
                self.of(BodyOwner::Site(self.types().used_site(default).0))
            }
            Presence::Required | Presence::Optional => Does::default(),
        }
    }

    fn call(
        &self,
        body: &Body,
        ty: Ty,
        call: &Call,
        found: &mut FxHashMap<Node, Does>,
        does: &mut Does,
    ) {
        let types = self.types();
        let mut defaults: Vec<Does> = Vec::new();
        let param_default = |default: ParamDefault| match default {
            ParamDefault::Site(site) => self.of(BodyOwner::Site(site)),
            ParamDefault::None | ParamDefault::Entry => Does::default(),
        };
        let signature_defaults = |def: DefId, left_out: &[u32]| -> Vec<Does> {
            let Some(signature) = self.program.def(def).kind.signature() else {
                return Vec::new();
            };
            let default = |&n: &u32| param_default(signature.params[n as usize].default);
            left_out.iter().map(default).collect()
        };
        let mut entry_name = None;
        match &call.callee {
            Callee::Function { def, type_args } => {
                does.add(&self.of_function(*def, type_args));
                defaults.extend(signature_defaults(*def, &call.defaults));
            }
            Callee::Job(def) => {
                does.add(&self.of(BodyOwner::Def(*def)));
                defaults.extend(signature_defaults(*def, &call.defaults));
            }
            Callee::Library {
                entry,
                type_args,
                job,
                choices,
            } => {
                let mut args = type_args.clone();
                args.extend(choices.iter().map(|(_, ty)| *ty));
                does.add(&self.of_entry(*entry, &args));
                entry_name = Some((entry.part, types.text(entry.name)));
                if types.text(entry.name) == "run_all" {
                    // The error of a run that failed comes out of it
                    // (SFI-182).
                    does.errors.add(&ErrorSet::of([], true));
                }
                for &param in &call.defaults {
                    defaults.push(self.of(BodyOwner::EntryDefault {
                        entry: *entry,
                        param,
                    }));
                }
                if let Some(job) = job {
                    defaults.extend(signature_defaults(job.def, &job.defaults));
                }
            }
            Callee::ClientFn(def) => {
                does.add(&self.of_client(*def));
                defaults.extend(signature_defaults(*def, &call.defaults));
            }
            Callee::Value(callee) => {
                does.add(&found[&Node::Expr(*callee)]);
                does.wait = true;
                // The caller has given a parameter, and counts it (§10.3).
                let is_param = match body.expr(*callee).kind {
                    ExprKind::Local(local) => {
                        matches!(body.local(local).origin, LocalOrigin::Param(_))
                    }
                    _ => false,
                };
                if !is_param && let Some(ty) = types.try_identity(body.expr(*callee).ty) {
                    does.add(&self.values.get(&ty).cloned().unwrap_or_default().later());
                }
            }
            Callee::Record(_) | Callee::Error(_) | Callee::Case(_) => {
                let fields = match call.callee {
                    Callee::Case(case) => types.payload(ty, case),
                    _ => types.constructor_fields(ty),
                };
                let fields = fields.unwrap_or_default();
                let default = |&n: &u32| self.field_default(fields[n as usize].presence());
                defaults.extend(call.defaults.iter().map(default));
            }
            Callee::Parse(_) => does.add(&self.throws("Invalid")),
            Callee::Convert | Callee::Cases(_) => {}
        }
        for default in defaults {
            does.add(&default);
        }
        for arg in &call.args {
            let ArgValue::Expr(value) = arg.value else {
                continue;
            };
            let can_run = self.can_run(body, call, arg.param);
            // A nullable parameter has a conversion around the lambda.
            let mut inner = value;
            while let ExprKind::Convert { operand, .. } = body.expr(inner).kind {
                inner = operand;
            }
            match &body.expr(inner).kind {
                ExprKind::Lambda(lambda) if !can_run => {
                    let given = found[&Node::Lambda(*lambda)].clone();
                    does.add(&without_errors(given).named().later());
                }
                ExprKind::Lambda(lambda) => {
                    let mut given = found[&Node::Lambda(*lambda)].clone();
                    match entry_name {
                        Some((
                            LibraryPart::Prelude(_),
                            name @ ("after_commit" | "after_response"),
                        )) => {
                            let effects = std::mem::take(&mut given.effects);
                            if name == "after_commit" {
                                given.after_commit = given.after_commit.union(effects);
                            } else {
                                given.after_response = given.after_response.union(effects);
                            }
                            given = without_errors(given).later();
                        }
                        // Its failure ends the connection (SFI-72), and so
                        // does that of an id in a message (§16.4(3)).
                        Some((LibraryPart::Prelude(_), "each" | "fold")) => {
                            if let Callee::Library { type_args, .. } = &call.callee {
                                given.add(&self.resolving(type_args[0]));
                            }
                            given = without_errors(given);
                        }
                        // The block counts as if it stood outside.
                        Some((_, "sudo")) if self.is_sent_later(ty) => given = given.later(),
                        Some((_, "stream")) | None => given = given.later(),
                        Some(_) => {}
                    }
                    does.add(&given);
                }
                kind => {
                    does.add(&found[&Node::Expr(value)]);
                    let ty = types.resolve(body.expr(value).ty);
                    if can_run && matches!(types.kind(ty), TyKind::Function(..)) {
                        does.wait |= match kind {
                            ExprKind::Name(name) => {
                                self.of_name(name).is_none_or(|named| named.wait)
                            }
                            _ => true,
                        };
                    }
                }
            }
        }
    }

    /// Whether the call can run a function that it is given for a parameter:
    /// whether the parameter is function-typed (SFI-254). One whose type is
    /// nullable is not, and a `x: T` is if the type argument for `T` is a
    /// function type. Fields and contexts are no parameters; what is given for
    /// one counts in full, and so it does where the program does not have the
    /// header.
    fn can_run(&self, body: &Body, call: &Call, param: ArgParam) -> bool {
        let types = self.types();
        let is_function = |ty: Ty, args: &[Ty]| match types.kind(types.resolve(ty)) {
            TyKind::Function(..) => true,
            TyKind::Param(own) => args
                .get(own.index as usize)
                .is_some_and(|&ty| matches!(types.kind(types.resolve(ty)), TyKind::Function(..))),
            _ => false,
        };
        let of_def = |def: DefId| self.program.def(def).kind.signature();
        let (signature, type_args) = match &call.callee {
            Callee::Function { def, type_args } => (of_def(*def), &type_args[..]),
            Callee::Job(def) | Callee::ClientFn(def) => (of_def(*def), &[][..]),
            Callee::Library {
                entry, type_args, ..
            } => {
                let known = self.program.entry(*entry);
                (known.map(|known| &known.signature), &type_args[..])
            }
            Callee::Value(callee) => {
                let ty = types.base(body.expr(*callee).ty);
                return match (types.kind(ty), param) {
                    (TyKind::Function(params, _), ArgParam::Position(n)) => {
                        is_function(params[n as usize], &[])
                    }
                    _ => true,
                };
            }
            _ => return true,
        };
        match (signature, param) {
            (Some(signature), ArgParam::Param(n)) => {
                let ty = signature.params[n as usize].ty();
                ty.is_some_and(|ty| is_function(ty, type_args))
            }
            _ => true,
        }
    }

    /// An operation, but for the effect of one that reads: whether it does is
    /// the answer.
    fn operation(
        &self,
        body: &Body,
        subject: Subject,
        name: Name,
        args: &[Arg],
        found: &FxHashMap<Node, Does>,
        does: &mut Does,
    ) -> bool {
        let types = self.types();
        let name = self.text(name);
        for arg in args {
            let ArgValue::Expr(arg) = arg.value else {
                continue;
            };
            // A lambda here is a part of the statement.
            does.add(&match &body.expr(arg).kind {
                ExprKind::Lambda(lambda) => found[&Node::Lambda(*lambda)].clone().named(),
                _ => found[&Node::Expr(arg)].clone(),
            });
        }
        // The table, and whether one row of it is meant.
        let (table, is_row) = match subject {
            Subject::Markup => return false,
            Subject::Table { def, .. } => (Some(def), false),
            Subject::Value(value) => {
                does.add(&found[&Node::Expr(value)]);
                let ty = body.expr(value).ty;
                if complete::is_library_type(self.program, ty, "Sql") {
                    let effect = if name == "run" {
                        Effect::DbWrite
                    } else {
                        Effect::DbRead
                    };
                    does.add(&Does {
                        sql: true,
                        wait: true,
                        ..Does::effect(effect)
                    });
                    if name == "one" {
                        does.add(&self.throws("NotFound"));
                    }
                    return false;
                }
                match types.kind(types.resolve(ty)) {
                    TyKind::Query(item) => (types.row_table(item), false),
                    _ => (types.row_table(ty), true),
                }
            }
        };
        let writes = matches!(
            name,
            "insert" | "insert_many" | "upsert" | "update" | "delete"
        );
        if matches!(subject, Subject::Table { .. })
            && !matches!(name, "insert" | "insert_many" | "upsert" | "id")
            && let Some(table) = table
        {
            self.read(does, table);
        }
        if writes {
            does.add(&Does {
                wait: true,
                ..Does::effect(Effect::DbWrite)
            });
            if let Some(table) = table {
                self.write(body, table, is_row, name, args, does);
            }
            return false;
        }
        let reads = !matches!(name, "where" | "order_by" | "limit" | "offset" | "id");
        if reads {
            if matches!(name, "get" | "one") {
                does.add(&self.throws("NotFound"));
            }
            // A position that was made for another query (§18.8(4)).
            let is_after = |arg: &Arg| arg.label.is_some_and(|label| self.text(label) == "after");
            if name == "page" && args.iter().any(is_after) {
                does.add(&self.throws("Invalid"));
            }
        }
        reads
    }

    /// What changing a table does (§17.6, §17.7, §18.9, §21.2).
    fn write(
        &self,
        body: &Body,
        table: DefId,
        is_row: bool,
        name: &str,
        args: &[Arg],
        does: &mut Does,
    ) {
        does.written.insert(table);
        let types = self.types();
        let Some(decl) = types.table(table) else {
            return;
        };
        let actions: &[PolicyAction] = match name {
            "insert" | "insert_many" => &[PolicyAction::Create],
            "upsert" => &[
                PolicyAction::Read,
                PolicyAction::Write,
                PolicyAction::Create,
            ],
            _ => &[PolicyAction::Read, PolicyAction::Write],
        };
        for &action in actions {
            let refusal = action != PolicyAction::Read && (is_row || name != "delete");
            self.policy(does, table, action, refusal);
        }
        // The runtime makes the key when it stores the row (§10.2, §17.4(2)).
        let inserts = matches!(name, "insert" | "insert_many" | "upsert");
        if inserts && decl.key == TableKey::Generated {
            does.add(&Does::effect(Effect::Time));
        }
        if is_row {
            does.add(&self.throws("NotFound"));
        }
        if name == "delete" {
            self.delete(table, does);
            return;
        }
        let unique = matches!(decl.key, TableKey::Column(_))
            || !decl.uniques.is_empty()
            || decl.columns.iter().any(|column| column.unique);
        if unique {
            does.add(&self.throws("Conflict"));
        }
        let Some(ArgValue::Expr(value)) = args.first().map(|arg| arg.value) else {
            return;
        };
        let ty = types.base(body.expr(value).ty);
        let ty = match types.kind(ty) {
            TyKind::List(element) => element,
            _ => ty,
        };
        let mut invalid = !decl.invariants.is_empty();
        for column in &decl.columns {
            // A column that is left out takes its default.
            let given = types.field(ty, column.name).is_some();
            let default = match column.default {
                Some(site) if !given && name != "update" => {
                    does.add(&self.of(BodyOwner::Site(site)));
                    true
                }
                _ => false,
            };
            // The other row may be gone (§17.6(2)), and no text with a zero
            // character can be stored (§17.8(7)).
            invalid |= (given || default)
                && (matches!(column.kind, ColumnKind::ToOne { .. })
                    || holds_text(types, column.ty));
        }
        if invalid {
            does.add(&self.throws("Invalid"));
        }
    }

    /// What deleting rows of a table does to the others (§17.7).
    fn delete(&self, table: DefId, does: &mut Does) {
        let types = self.types();
        let tables = || {
            let defs = self.program.defs().iter();
            defs.filter_map(|(id, _)| Some((id, types.table(id)?)))
        };
        let mut pending = vec![table];
        let mut gone = BTreeSet::from([table]);
        while let Some(table) = pending.pop() {
            for (other, decl) in tables() {
                for column in &decl.columns {
                    let ColumnKind::ToOne { target, cascade } = column.kind else {
                        continue;
                    };
                    if target != table {
                        continue;
                    }
                    if cascade {
                        does.written.insert(other);
                        if gone.insert(other) {
                            pending.push(other);
                        }
                    } else if types.is_nullable(column.ty) {
                        does.written.insert(other);
                    } else {
                        does.add(&self.throws("Conflict"));
                    }
                }
            }
        }
    }

    /// What following a relation does. In a statement it is a part of it; in
    /// a projection of rows that the program holds, it is a statement.
    fn relation(
        &self,
        body: &Body,
        subject: ExprId,
        name: ryo_base::Symbol,
        around: Around<'_>,
        does: &mut Does,
    ) {
        let types = self.types();
        let row = types.without_null(body.expr(subject).ty);
        let Some(table) = types.row_table(row) else {
            return;
        };
        if let Some(target) = types.to_one(table, name) {
            does.read.insert(target);
            // A row that is required and may not be read (§18.6(7)).
            let column = types.table(table).and_then(|decl| decl.column(name));
            let required = column.is_some_and(|column| !types.is_nullable(column.ty));
            self.policy(does, target, PolicyAction::Read, required);
            let consumer = around.nodes.iter().rev().find_map(|node| match node {
                Node::Expr(id) => match &body.expr(*id).kind {
                    ExprKind::Operation { .. } => Some(false),
                    ExprKind::Project { subject, .. } => Some(
                        !is_query(types, body.expr(*subject).ty) && !around.parts.contains(subject),
                    ),
                    _ => None,
                },
                _ => None,
            });
            if consumer == Some(true) {
                does.add(&Does {
                    wait: true,
                    ..Does::effect(Effect::DbRead)
                });
            }
        } else if let Some(many) = types.table(table).and_then(|decl| decl.to_many(name)) {
            self.read(does, many.target);
            if let Via::Table { table, .. } = many.via {
                self.read(does, table);
            }
        }
    }

    /// The slots that say it, with what the policies add.
    fn slots(&self, does: &Does) -> Slots {
        let mut does = does.clone();
        let mut contexts = BTreeSet::new();
        let mut seen: BTreeMap<SiteId, bool> = BTreeMap::new();
        if does.leaves().any(|leaves| leaves.refusal) {
            does.add(&self.throws("Forbidden"));
        }
        let mut pending: Vec<(SiteId, bool)> = does
            .policies
            .iter()
            .chain(&does.later)
            .map(|(site, leaves)| (*site, leaves.contexts))
            .collect();
        while let Some((site, escapes)) = pending.pop() {
            if seen.get(&site).is_some_and(|&before| before || !escapes) {
                continue;
            }
            seen.insert(site, escapes);
            let policy = self.of(BodyOwner::Site(site));
            contexts.extend(&policy.contexts);
            if escapes {
                does.errors.add(&policy.errors);
            }
            does.effects = does.effects.union(policy.effects);
            does.read.extend(&policy.read);
            for (site, leaves) in policy.policies.iter().chain(&policy.later) {
                pending.push((*site, leaves.contexts && escapes));
            }
        }
        Slots {
            errors: Some(does.errors),
            effects: Some(does.effects),
            after_commit: Some(does.after_commit),
            after_response: Some(does.after_response),
            policy_contexts: Some(contexts.into_iter().collect()),
            contexts: Some(does.contexts.into_iter().collect()),
            tables_read: Some(does.read.into_iter().collect()),
            tables_written: Some(does.written.into_iter().collect()),
            runs_sql: Some(does.sql),
            can_wait: Some(does.wait),
        }
    }
}

/// The nodes of a body, what is in one before it, each with those around it.
fn nodes(body: &Body) -> Vec<(Node, Vec<Node>)> {
    let mut nodes = Vec::new();
    let mut walk = body.walk();
    while let Some(event) = walk.next() {
        if let WalkEvent::Leave(node) = event {
            nodes.push((node, walk.ancestors().to_vec()));
        }
    }
    nodes
}

fn without_errors(mut does: Does) -> Does {
    does.errors = ErrorSet::new();
    does.leaves().for_each(|leaves| *leaves = Leaves::NOTHING);
    does
}

/// Whether a value of the type can hold a text of the program's choice.
fn holds_text(types: &Types, ty: Ty) -> bool {
    complete::holds(types, ty, |part| {
        [Ty::STR, Ty::SECRET, Ty::JSON].contains(&part)
    })
}

/// Where a node stands.
#[derive(Clone, Copy)]
struct Around<'a> {
    /// The nodes around it.
    nodes: &'a [Node],
    /// What [`Pass::parts`] says of its body.
    parts: &'a BTreeSet<ExprId>,
}

/// Whether a value is reached from one of the locals by relations, projections
/// and operations. `receivers` has what stands before each `?.`.
fn starts_at(
    body: &Body,
    id: ExprId,
    locals: &BTreeSet<LocalId>,
    receivers: &BTreeMap<LocalId, ExprId>,
) -> bool {
    let at = |id| starts_at(body, id, locals, receivers);
    match &body.expr(id).kind {
        ExprKind::Local(local) => {
            locals.contains(local) || receivers.get(local).is_some_and(|&subject| at(subject))
        }
        ExprKind::Convert { operand: inner, .. }
        | ExprKind::Narrow(inner)
        | ExprKind::Safe { access: inner, .. }
        | ExprKind::Relation { subject: inner, .. }
        | ExprKind::Project { subject: inner, .. }
        | ExprKind::Operation {
            subject: Subject::Value(inner),
            ..
        } => at(*inner),
        _ => false,
    }
}

fn is_query(types: &Types, ty: Ty) -> bool {
    matches!(types.kind(types.resolve(ty)), TyKind::Query(_))
}

/// What an arm of a `catch` leaves of the errors (§9.8(3)).
fn left_by(body: &Body, arm: &Arm, errors: &ErrorSet) -> ErrorSet {
    let names = |pat: PatId| matches!(body.pat(pat).kind, PatKind::Bind(_) | PatKind::Wildcard);
    if arm.guard.is_some() {
        return errors.clone();
    }
    match &body.pat(arm.pat).kind {
        PatKind::Wildcard | PatKind::Bind(_) => ErrorSet::new(),
        PatKind::ErrorType { error, fields, .. } if fields.iter().all(|field| names(field.pat)) => {
            let left = errors
                .errors()
                .iter()
                .copied()
                .filter(|other| other != error);
            ErrorSet::of(left, errors.any())
        }
        _ => errors.clone(),
    }
}
