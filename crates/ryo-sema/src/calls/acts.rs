//! The acts of each node.

use super::held::{Decoded, DecoderId, Decoders, Holds};
use super::later;
use super::library::{Known, Library, library_def};
use super::tables::{Tables, governing};
use super::{Act, Doer, Place, Unit};
use crate::hir::{
    self, Arg, ArgParam, ArgValue, Body, BodyId, BodyKind, BodyOwner, Call, Callee, ContextRef,
    Conversion, ExprId, ExprKind, IdVec, Implementation, ItRole, LambdaId, LocalId, LocalOrigin,
    NameRef, Node, Over, Parent, PatKind, PlaceRoot, PlaceStep, Program, ProjectEntry,
    ResultConversion, ResultRow, StepKind, StmtId, StmtKind, Subject, WalkEvent,
};
use crate::ty::{
    DefId, EntryRef, Field, ParamDefault, PolicyAction, Presence, SiteId, TableKey, Ty, TyKind,
    TypeId, Types, Via,
};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::Symbol;
use ryo_sig::{Effect, Effects};

/// The acts of one body.
#[derive(Debug)]
pub(super) struct Acts<'p> {
    nodes: FxHashMap<Node, Vec<Act<'p>>>,
    pub(super) header: Vec<Act<'p>>,
    /// Whether policies are off, outside the lambdas and in each.
    off: bool,
    lambdas_off: IdVec<LambdaId, bool>,
}

impl<'p> Acts<'p> {
    pub(super) fn of(&self, node: Node) -> &[Act<'p>] {
        self.nodes.get(&node).map_or(&[], Vec::as_slice)
    }

    pub(super) fn all(&self) -> impl Iterator<Item = &Act<'p>> {
        self.header.iter().chain(self.nodes.values().flatten())
    }

    pub(super) fn policies_are_off(&self, lambda: Option<LambdaId>) -> bool {
        lambda.map_or(self.off, |lambda| self.lambdas_off[lambda])
    }
}

/// What is collected over all bodies.
pub(super) struct Shared<'p> {
    pub(super) program: &'p Program,
    pub(super) library: &'p Library,
    pub(super) tables: Tables,
    /// The functions that are used as values, by their type.
    pub(super) values: FxHashMap<TypeId, Vec<Doer<'p>>>,
    listed: FxHashSet<(TypeId, Doer<'p>)>,
    /// The nodes that make a stream or are a function that does, by its type.
    pub(super) streams: FxHashMap<TypeId, Vec<(BodyId, ExprId)>>,
    /// The units in which something is not known.
    pub(super) unknown: FxHashSet<Unit>,
    /// Whether a value can hold something whose statements are sent when
    /// somebody runs or reads it.
    sent_later: Holds<'p, Question<'p>>,
    /// Whether a value can be or hold a function.
    functions: Holds<'p, Question<'p>>,
    /// Whether it can be or hold a query or a function.
    queries: Holds<'p, Question<'p>>,
    /// For the defaults of parameters, whether they read an earlier one.
    reads_earlier: FxHashMap<BodyId, bool>,
    /// For what is called, whether it can be given a function.
    takers: FxHashMap<Unit, bool>,
    decoders: Decoders,
}

type Question<'p> = Box<dyn Fn(TyKind<'p>) -> bool + 'p>;

impl<'p> Shared<'p> {
    pub(super) fn new(program: &'p Program, library: &'p Library) -> Shared<'p> {
        let response = library_def(program, "Response");
        let sent_later: Question<'p> = Box::new(move |kind| match kind {
            TyKind::Query(_) | TyKind::Stream(_) => true,
            // Its type does not say whether there is a stream in it.
            TyKind::Declared(def, _) => Some(def) == response,
            _ => false,
        });
        let is_function = |kind: &TyKind<'p>| matches!(kind, TyKind::Function(..));
        let functions: Question<'p> = Box::new(move |kind| is_function(&kind));
        let queries: Question<'p> =
            Box::new(move |kind| is_function(&kind) || matches!(kind, TyKind::Query(_)));
        Shared {
            program,
            library,
            tables: Tables::of(program),
            values: FxHashMap::default(),
            listed: FxHashSet::default(),
            streams: FxHashMap::default(),
            unknown: FxHashSet::default(),
            sent_later: Holds::new(&program.types, sent_later),
            functions: Holds::new(&program.types, functions),
            queries: Holds::new(&program.types, queries),
            reads_earlier: FxHashMap::default(),
            takers: FxHashMap::default(),
            decoders: Decoders::default(),
        }
    }

    pub(super) fn types(&self) -> &'p Types {
        &self.program.types
    }

    /// Whether a function can be in a value of this type, or be the value.
    pub(super) fn has_function(&mut self, ty: Ty) -> bool {
        self.functions.ask(ty)
    }

    /// Whether a query can come out of a value of this type: it can be or hold
    /// one, or a function, or it is a function that yields such a value.
    pub(super) fn may_have_query(&mut self, ty: Ty) -> bool {
        let types = self.types();
        let ty = types.resolve(types.without_null(ty));
        self.queries.ask(match types.kind(ty) {
            TyKind::Function(_, result) => result,
            _ => ty,
        })
    }

    /// Whether the default of a parameter reads one that stands before it.
    pub(super) fn reads_earlier(&mut self, id: BodyId) -> bool {
        let body = self.program.body(id);
        *self.reads_earlier.entry(id).or_insert_with(|| {
            let is_earlier =
                |local: LocalId| matches!(body.local(local).origin, LocalOrigin::Earlier(_));
            let mut reads = body.walk().filter_map(|event| match event {
                WalkEvent::Enter(Node::Expr(id)) => Some(&body.expr(id).kind),
                _ => None,
            });
            reads.any(|kind| matches!(kind, ExprKind::Local(local) if is_earlier(*local)))
        })
    }

    /// Whether a function can be in one of the parameters. A default has those
    /// before it that it names.
    pub(super) fn gets_a_function(&mut self, unit: Unit) -> bool {
        if let Some(&known) = self.takers.get(&unit) {
            return known;
        }
        let program = self.program;
        let gets = match unit {
            Unit::Body(id) => {
                let body = program.body(id);
                let mut params = body.params.iter().map(|&own| body.local(own).ty);
                params.any(|ty| self.has_function(ty))
            }
            Unit::Values(ty) => {
                let types = &program.types;
                match types.kind(types.resolve(types.without_null(ty.as_ty()))) {
                    TyKind::Function(params, _) => params.iter().any(|&ty| self.has_function(ty)),
                    _ => false,
                }
            }
            Unit::Lambda(..) | Unit::Decoder(_) => false,
        };
        self.takers.insert(unit, gets);
        gets
    }

    /// Adds a function that is used as a value of this type.
    fn list(&mut self, ty: Ty, doer: &Doer<'p>) {
        if let Some(ty) = type_of_value(self.types(), ty)
            && self.listed.insert((ty, doer.clone()))
        {
            self.values.entry(ty).or_default().push(doer.clone());
        }
    }

    /// Adds a node that makes a stream of this type, or a value that does.
    fn list_stream(&mut self, ty: Ty, made: (BodyId, ExprId)) {
        if let Some(ty) = type_of_value(self.types(), ty) {
            self.streams.entry(ty).or_default().push(made);
        }
    }

    /// What a function value of this type may be: all that the program uses as
    /// one, which may be nothing (§10.3(4)). `None` if the type is not known.
    pub(super) fn summary(&mut self, ty: Ty) -> Option<Doer<'p>> {
        let ty = type_of_value(self.types(), ty)?;
        self.values.entry(ty).or_default();
        Some(Doer::Unit(Unit::Values(ty)))
    }

    /// The acts of the decoders that were asked for.
    pub(super) fn decoders(&mut self) -> IdVec<DecoderId, Vec<Act<'p>>> {
        let all = std::mem::take(&mut self.decoders.all);
        let acts = all.iter().map(|(id, decoded)| {
            let mut finder = Finder::new(self, Unit::Decoder(id));
            finder.decoder(decoded);
            finder.found
        });
        acts.collect::<Vec<_>>().into()
    }
}

/// Collects acts for a unit. It says of the unit that something in it is not
/// known where a body or a declaration is missing.
pub(super) struct Finder<'s, 'p> {
    pub(super) shared: &'s mut Shared<'p>,
    /// The unit whose node is looked at.
    pub(super) unit: Unit,
    /// Whether it is the condition of a policy, in which no policy applies: it
    /// is a part of another statement.
    is_policy: bool,
    pub(super) found: Vec<Act<'p>>,
}

impl<'s, 'p> Finder<'s, 'p> {
    pub(super) fn new(shared: &'s mut Shared<'p>, unit: Unit) -> Finder<'s, 'p> {
        let is_policy = match unit {
            Unit::Body(id) | Unit::Lambda(id, _) => {
                shared.program.body(id).kind == BodyKind::Policy
            }
            Unit::Values(_) | Unit::Decoder(_) => false,
        };
        Finder {
            shared,
            unit,
            is_policy,
            found: Vec::new(),
        }
    }

    pub(super) fn types(&self) -> &'p Types {
        self.shared.types()
    }

    pub(super) fn gap(&mut self) {
        self.shared.unknown.insert(self.unit);
    }

    pub(super) fn does(&mut self, effects: Effects, waits: bool) {
        self.found.push(Act::Does { effects, waits });
    }

    pub(super) fn given(&mut self, place: Place, what: Doer<'p>) {
        self.found.push(Act::Given { place, what });
    }

    /// The body of something for these type arguments, or the one that serves
    /// them all.
    pub(super) fn body_of(&mut self, owner: BodyOwner, type_args: &[Ty]) -> Option<Doer<'p>> {
        let program = self.shared.program;
        let body = program.body_of(owner, type_args);
        let body = body.or_else(|| program.body_of(owner, &[]));
        if body.is_none() {
            self.gap();
        }
        body.map(|body| Doer::Unit(Unit::Body(body)))
    }

    pub(super) fn runs(&mut self, owner: BodyOwner, type_args: &[Ty]) {
        let doer = self.body_of(owner, type_args);
        self.found.extend(doer.map(Act::Runs));
    }

    pub(super) fn runs_site(&mut self, site: SiteId) {
        self.runs(BodyOwner::Site(site), &[]);
    }

    fn field_default(&mut self, field: Option<&Field>) {
        if let Some(Presence::Default(used)) = field.map(Field::presence) {
            let (site, type_args) = self.types().used_site(used);
            self.runs(BodyOwner::Site(site), type_args);
        }
    }

    /// An entry of the library: the body that it is written as, if the program
    /// has it for these type arguments, or else what the manifest says.
    fn entry(&mut self, entry: EntryRef, type_args: &'p [Ty], choices: &[(u32, Ty)]) -> Doer<'p> {
        let program = self.shared.program;
        if let Some(def) = written_in_ryo(program, entry) {
            // The member chosen for a parameter is one more type argument of
            // the function written in Ryo.
            let mut all = type_args.to_vec();
            all.extend(choices.iter().map(|&(_, ty)| ty));
            if let Some(body) = program.body_of(BodyOwner::Def(def), &all) {
                return Doer::Unit(Unit::Body(body));
            }
        }
        if self.shared.library.get(entry).is_none() {
            self.gap();
        }
        Doer::Entry { entry, type_args }
    }

    /// Who runs when a value that a name stands for is called. Nobody, if it
    /// is no function.
    fn named(&mut self, name: &'p NameRef) -> Option<Doer<'p>> {
        match name {
            NameRef::Function { def, type_args } => self.body_of(BodyOwner::Def(*def), type_args),
            NameRef::Entry { entry, type_args } => Some(self.entry(*entry, type_args, &[])),
            NameRef::ClientFn(def) => Some(Doer::Client(*def)),
            NameRef::Let(_) | NameRef::Context(_) | NameRef::Table(_) | NameRef::Case(_) => None,
        }
    }

    pub(super) fn reads(&mut self, table: DefId) {
        self.found.push(Act::Reads(table));
        self.policy(table, PolicyAction::Read, false);
    }

    fn policy(&mut self, table: DefId, action: PolicyAction, refuses: bool) {
        let Some(decl) = self.types().table(table) else {
            self.gap();
            return;
        };
        let Some(site) = governing(decl, action).filter(|_| !self.is_policy) else {
            return;
        };
        if self.body_of(BodyOwner::Site(site), &[]).is_some() {
            self.found.push(Act::Policy {
                site,
                refuses,
                is_later: false,
            });
        }
    }

    /// What reads a value of this type from outside, if that makes anything
    /// happen. With `looks_up`, its keys are looked up where a policy says who
    /// can read the table (§12.4(9), §21.3(2)).
    pub(super) fn decodes(&mut self, ty: Ty, looks_up: bool) -> Option<Doer<'p>> {
        let types = self.types();
        // Of a table that is not known, that is a gap of the decoder.
        let has_policy = |table| {
            let decl = types.table(table);
            decl.is_none_or(|decl| governing(decl, PolicyAction::Read).is_some())
        };
        let looks_up: Option<&dyn Fn(DefId) -> bool> = match looks_up {
            true => Some(&has_policy),
            false => None,
        };
        let id = self.shared.decoders.ask(types, ty, looks_up)?;
        Some(Doer::Unit(Unit::Decoder(id)))
    }

    /// The acts of a decoder. The default of a field that is absent runs
    /// (§24.4(1)).
    fn decoder(&mut self, decoded: &Decoded) {
        if decoded.has_error {
            self.gap();
        }
        if let Some(table) = decoded.table {
            self.does(Effects::NONE.with(Effect::DbRead), false);
            self.reads(table);
        }
        for &used in &decoded.defaults {
            let (site, type_args) = self.types().used_site(used);
            self.runs(BodyOwner::Site(site), type_args);
        }
        let held = decoded.held.iter();
        self.found
            .extend(held.map(|&id| Act::Runs(Doer::Unit(Unit::Decoder(id)))));
    }
}

/// Finds the acts of a body, and adds to what is collected over all of them.
pub(super) fn of_body<'p>(shared: &mut Shared<'p>, id: BodyId) -> Acts<'p> {
    let body = shared.program.body(id);
    let lambdas = body.lambdas().ids().map(|_| false).collect::<Vec<_>>();
    let mut acts = Acts {
        nodes: FxHashMap::default(),
        header: Vec::new(),
        off: body.kind == BodyKind::Test,
        lambdas_off: lambdas.into(),
    };
    let mut nodes = Nodes {
        id,
        body,
        finder: Finder::new(shared, Unit::Body(id)),
        places: FxHashMap::default(),
        given: FxHashSet::default(),
        known: FxHashMap::default(),
        lost: FxHashSet::default(),
        rows: FxHashSet::default(),
        receivers: FxHashMap::default(),
        parts: FxHashMap::default(),
        takers: Vec::new(),
        has_batches: false,
    };
    // The lambdas around the node.
    let mut around = Vec::new();
    for event in body.walk() {
        let node = match event {
            WalkEvent::Enter(node) => node,
            WalkEvent::Leave(node) => {
                match node {
                    Node::Lambda(_) => {
                        around.pop();
                        nodes.finder.unit = unit_in(id, around.last());
                    }
                    Node::Expr(expr) if nodes.is_taker(expr) => {
                        nodes.takers.pop();
                    }
                    _ => {}
                }
                continue;
            }
        };
        match node {
            Node::Expr(expr) => nodes.expr(expr),
            Node::Stmt(stmt) => nodes.stmt(stmt),
            // What is around a lambda was entered before it, so it is known
            // where the lambda is given.
            Node::Lambda(lambda) => {
                acts.lambdas_off[lambda] = match nodes.places.get(&lambda) {
                    Some(Place::Sudo) => true,
                    Some(place) => place.is_over() && acts.policies_are_off(around.last().copied()),
                    None => false,
                };
                around.push(lambda);
                nodes.finder.unit = unit_in(id, around.last());
            }
            Node::Pat(pat) => {
                if matches!(body.pat(pat).kind, PatKind::Error(_)) {
                    nodes.finder.gap();
                }
            }
        }
        let found = std::mem::take(&mut nodes.finder.found);
        if !found.is_empty() {
            acts.nodes.insert(node, found);
        }
    }
    if nodes.has_batches {
        let places = nodes.places;
        later::mark(&mut acts.nodes, shared, body, &places);
    }
    acts
}

fn unit_in(body: BodyId, lambda: Option<&LambdaId>) -> Unit {
    lambda.map_or(Unit::Body(body), |&lambda| Unit::Lambda(body, lambda))
}

/// The nodes of one body, each entered after what is around it.
struct Nodes<'s, 'p> {
    id: BodyId,
    body: &'p Body,
    finder: Finder<'s, 'p>,
    /// Where the lambdas are given that are given anywhere.
    places: FxHashMap<LambdaId, Place>,
    /// The names that stand where something may run them: the node that is
    /// given them has the act.
    given: FxHashSet<ExprId>,
    /// The function that a name from an immutable `let` is another name for,
    /// where it is known which.
    known: FxHashMap<LocalId, Doer<'p>>,
    /// The locals that stand for one function by a `let`, and for one of which
    /// nothing is known, so that no function of the type is meant by them.
    lost: FxHashSet<LocalId>,
    /// The locals that stand for a row of the statement around them. That of
    /// a policy and that of the changes of an `update` say so themselves.
    rows: FxHashSet<LocalId>,
    /// What stands before the `?.` that a local is the receiver of.
    receivers: FxHashMap<LocalId, ExprId>,
    /// What was found out by [`is_part`](Self::is_part).
    parts: FxHashMap<ExprId, bool>,
    /// The operations and projections around the node, and whether a relation
    /// that is followed there is a statement by itself.
    takers: Vec<bool>,
    /// Whether a stream of rows is made in the body.
    has_batches: bool,
}

impl<'p> Nodes<'_, 'p> {
    fn kind(&self, id: ExprId) -> &'p ExprKind {
        &self.body.expr(id).kind
    }

    fn types(&self) -> &'p Types {
        self.finder.types()
    }

    /// The value behind the conversions around it, and behind a test for
    /// `null`.
    fn behind(&self, id: ExprId) -> ExprId {
        behind(self.body, id)
    }

    fn is_query(&self, id: ExprId) -> bool {
        let types = self.types();
        let ty = types.resolve(types.without_null(self.body.expr(id).ty));
        matches!(types.kind(ty), TyKind::Query(_))
    }

    /// The table whose rows a query of this type yields. None for one that has
    /// a projection.
    fn queried(&self, id: ExprId) -> Option<DefId> {
        let types = self.types();
        let ty = types.resolve(types.without_null(self.body.expr(id).ty));
        match types.kind(ty) {
            TyKind::Query(item) => types.row_table(item),
            _ => None,
        }
    }

    /// Where a query runs it meets the policy of its table, wherever it was
    /// built. That the table is read was said there.
    fn runs_query(&mut self, id: ExprId) {
        if let Some(table) = self.queried(id) {
            self.finder.policy(table, PolicyAction::Read, false);
        }
    }

    /// Whether the value is reached from the row of a statement around it, by
    /// relations, projections and operations. Then it is a part of that
    /// statement and nothing is sent for it (§18.3(3), §18.6(4), (5)). From a
    /// row that the program has, each of them is a statement of its own
    /// (§18.6(6)).
    fn is_part(&mut self, id: ExprId) -> bool {
        // All that is met on the way starts at the same row.
        let mut way = Vec::new();
        let mut at = id;
        let answer = loop {
            at = self.behind(at);
            if let Some(&known) = self.parts.get(&at) {
                break known;
            }
            way.push(at);
            at = match self.kind(at) {
                ExprKind::Local(local) => match self.receivers.get(local) {
                    Some(&subject) => subject,
                    None => break self.is_row(*local),
                },
                ExprKind::Relation { subject, .. }
                | ExprKind::Project { subject, .. }
                | ExprKind::Operation {
                    subject: Subject::Value(subject),
                    ..
                } => *subject,
                ExprKind::Safe {
                    subject,
                    receiver,
                    access,
                } => {
                    self.receivers.insert(*receiver, *subject);
                    *access
                }
                _ => break false,
            };
        };
        self.parts.extend(way.into_iter().map(|id| (id, answer)));
        answer
    }

    fn is_row(&self, local: LocalId) -> bool {
        let of_itself = matches!(
            self.body.local(local).origin,
            LocalOrigin::It(ItRole::PolicyRow | ItRole::StoredRow)
        );
        of_itself || self.rows.contains(&local)
    }

    /// Whether it decides how a relation in it is followed.
    fn is_taker(&self, id: ExprId) -> bool {
        matches!(
            self.kind(id),
            ExprKind::Operation { .. } | ExprKind::Project { .. }
        )
    }

    fn lambda(&mut self, place: Place, lambda: LambdaId) {
        self.places.insert(lambda, place);
        if place == Place::Statement {
            self.rows.extend(&self.body.lambda(lambda).params);
        }
        let what = Doer::Unit(Unit::Lambda(self.id, lambda));
        self.finder.given(place, what);
    }

    fn stmt(&mut self, id: StmtId) {
        match &self.body.stmt(id).kind {
            StmtKind::Parallel(branches) => {
                self.finder.does(Effects::NONE, true);
                for branch in branches {
                    self.lambda(Place::Branch, branch.lambda);
                }
            }
            StmtKind::Let { pat, value, .. } => {
                if let PatKind::Bind(local) = self.body.pat(*pat).kind {
                    if let Some(doer) = self.stands_for(*value) {
                        self.known.insert(local, doer);
                    } else if self.is_lost(*value) {
                        self.lost.insert(local);
                    }
                }
            }
            StmtKind::Assign { place, .. } => self.place(place),
            _ => {}
        }
    }

    /// What is changed is no node, so an error in it is looked for here.
    fn place(&mut self, place: &hir::Place) {
        let is_error = |step: &PlaceStep| matches!(step.kind, StepKind::Error(_));
        if matches!(place.root, PlaceRoot::Error(_)) || place.steps.iter().any(is_error) {
            self.finder.gap();
        }
    }

    /// The function that a value is, where it says so by itself: a lambda, a
    /// name, or a local that stands for one.
    fn stands_for(&mut self, value: ExprId) -> Option<Doer<'p>> {
        match self.kind(self.behind(value)) {
            ExprKind::Lambda(lambda) => Some(Doer::Unit(Unit::Lambda(self.id, *lambda))),
            ExprKind::Name(name) => self.finder.named(name),
            ExprKind::Local(local) => match self.param(*local) {
                Some(param) => Some(param),
                None => self.known.get(local).cloned(),
            },
            _ => None,
        }
    }

    /// Whether a value that [stands for](Self::stands_for) no function would
    /// have stood for one: it was refused, it names a function without a body,
    /// or it is another such local.
    fn is_lost(&self, value: ExprId) -> bool {
        let value = self.behind(value);
        let is_lost = match self.kind(value) {
            ExprKind::Local(local) => self.lost.contains(local),
            ExprKind::Name(name) => is_function_name(name),
            _ => false,
        };
        is_lost || self.types().has_error(self.body.expr(value).ty)
    }

    /// The local, if it is a parameter that the body's own declaration has.
    /// One of a lambda is none: nobody names what it is given (§10.3).
    fn param(&self, local: LocalId) -> Option<Doer<'p>> {
        let origin = self.body.local(local).origin;
        let is_param = matches!(origin, LocalOrigin::Param(_) | LocalOrigin::Earlier(_));
        is_param.then_some(Doer::Param(local))
    }

    fn expr(&mut self, id: ExprId) {
        let expr = self.body.expr(id);
        if self.types().has_error(expr.ty) {
            self.finder.gap();
        }
        match &expr.kind {
            ExprKind::Name(NameRef::Context(context)) => {
                self.finder.found.push(Act::Context(*context));
                if let ContextRef::Def(def) = context {
                    self.finder.runs(BodyOwner::Def(*def), &[]);
                }
            }
            ExprKind::Name(NameRef::Table(table)) => self.finder.reads(*table),
            ExprKind::Name(name) => {
                if let Some(doer) = self.finder.named(name) {
                    self.finder.shared.list(expr.ty, &doer);
                    self.stream_maker(id, name);
                    if !self.given.contains(&id) {
                        self.finder.found.push(Act::Names(doer));
                    }
                }
            }
            ExprKind::Lambda(lambda) => {
                let doer = Doer::Unit(Unit::Lambda(self.id, *lambda));
                self.finder.shared.list(expr.ty, &doer);
                if !self.places.contains_key(lambda) {
                    self.finder.found.push(Act::Names(doer));
                }
            }
            ExprKind::Call(call) => self.call(id, call),
            ExprKind::Update { place, call } => {
                self.place(place);
                self.call(id, call);
            }
            ExprKind::Operation {
                subject,
                name,
                args,
                ..
            } => {
                // A relation in it is a part of its statement.
                self.takers.push(false);
                self.operation(*subject, self.types().text(name.symbol), args);
            }
            ExprKind::Relation { subject, name } => self.relation(*subject, *name),
            ExprKind::Project {
                subject,
                it,
                entries,
            } => {
                let is_part = self.is_query(*subject) || self.is_part(*subject);
                self.takers.push(!is_part);
                if is_part {
                    self.rows.insert(*it);
                } else {
                    self.project(entries);
                }
            }
            ExprKind::Safe {
                subject, receiver, ..
            } => {
                self.receivers.insert(*receiver, *subject);
            }
            ExprKind::Record { defaults, .. } => {
                let fields = self.types().constructor_fields(expr.ty).unwrap_or_default();
                for &n in defaults {
                    self.finder.field_default(fields.get(n as usize));
                }
            }
            ExprKind::Convert {
                conversion: Conversion::Record { filled, .. },
                ..
            } => {
                for &name in filled {
                    self.finder.field_default(self.types().field(expr.ty, name));
                }
            }
            ExprKind::For { over, .. } => match over {
                Over::Query(query) => {
                    self.finder.does(Effects::NONE.with(Effect::DbRead), true);
                    self.runs_query(*query);
                }
                Over::Stream(_) => self.finder.does(Effects::NONE, true),
                Over::List(_) | Over::Map(_) | Over::Range(_) => {}
            },
            ExprKind::ResultConversion(result) => self.result(result),
            ExprKind::Error(_) => self.finder.gap(),
            ExprKind::Literal(_)
            | ExprKind::Template(_)
            | ExprKind::Local(_)
            | ExprKind::OwnField(_)
            | ExprKind::Unary { .. }
            | ExprKind::Binary { .. }
            | ExprKind::Logic { .. }
            | ExprKind::In { .. }
            | ExprKind::Is { .. }
            | ExprKind::Throw(_)
            | ExprKind::Field { .. }
            | ExprKind::Index { .. }
            | ExprKind::List(_)
            | ExprKind::Map(_)
            | ExprKind::Block(_)
            | ExprKind::If { .. }
            | ExprKind::Match { .. }
            | ExprKind::Catch { .. }
            | ExprKind::Element(_)
            | ExprKind::Fragment(_)
            | ExprKind::Convert { .. }
            | ExprKind::Narrow(_)
            | ExprKind::Link { .. } => {}
        }
    }

    /// The conversion of a result, by what was said of it. Until somebody has,
    /// it may wait, it does what its row always does, and the rest is unknown.
    fn result(&mut self, result: &ResultConversion) {
        let effects = result.effects.unwrap_or_else(|| {
            self.finder.gap();
            match result.row {
                ResultRow::Query => Effects::NONE.with(Effect::DbRead),
                ResultRow::Response
                | ResultRow::Void
                | ResultRow::Html
                | ResultRow::Stream
                | ResultRow::Data => Effects::NONE,
            }
        });
        self.finder.does(effects, result.can_wait.unwrap_or(true));
    }

    /// A projection of rows at hand, which runs the queries among its entries.
    fn project(&mut self, entries: &[ProjectEntry]) {
        let mut runs = false;
        for entry in entries {
            if let ProjectEntry::Field { value, .. } = entry
                && self.is_query(*value)
            {
                runs = true;
                self.runs_query(*value);
            }
        }
        if runs {
            self.finder.does(Effects::NONE.with(Effect::DbRead), true);
        }
    }

    /// Lists a function of the library that makes streams where it is a value.
    fn stream_maker(&mut self, id: ExprId, name: &NameRef) {
        let types = self.types();
        if let NameRef::Entry { entry, .. } = name
            && Known::of(types, *entry).is_some_and(Known::makes_a_stream)
            && let TyKind::Function(_, made) = types.kind(types.resolve(self.body.expr(id).ty))
        {
            self.finder.shared.list_stream(made, (self.id, id));
        }
    }

    fn call(&mut self, id: ExprId, call: &'p Call) {
        let types = self.types();
        let ty = self.body.expr(id).ty;
        let mut known = None;
        match &call.callee {
            Callee::Function { def, type_args } => {
                self.finder.runs(BodyOwner::Def(*def), type_args);
                self.param_defaults(*def, type_args, &call.defaults);
            }
            Callee::Job(def) => {
                self.finder.runs(BodyOwner::Def(*def), &[]);
                self.param_defaults(*def, &[], &call.defaults);
            }
            Callee::Library {
                entry,
                type_args,
                job,
                choices,
            } => {
                known = Known::of(types, *entry);
                if known.is_some_and(Known::makes_a_stream) {
                    self.finder.shared.list_stream(ty, (self.id, id));
                }
                let doer = self.finder.entry(*entry, type_args, choices);
                self.finder.found.push(Act::Runs(doer));
                for &param in &call.defaults {
                    let owner = BodyOwner::EntryDefault {
                        entry: *entry,
                        param,
                    };
                    self.finder.runs(owner, type_args);
                }
                // Naming a job here is no use of its body (§22.1(2)).
                if let Some(job) = job {
                    self.param_defaults(job.def, &[], &job.defaults);
                }
                match (known, &type_args[..]) {
                    // What goes wrong with a message ends the connection.
                    (Some(Known::Each | Known::Fold), [message, ..]) => {
                        if let Some(what) = self.finder.decodes(*message, true) {
                            self.finder.given(Place::Message, what);
                        }
                    }
                    // A form without values shows the defaults (§15.2).
                    (Some(Known::Decode | Known::EmptyForm), [read, ..]) => {
                        let what = self.finder.decodes(*read, false);
                        self.finder.found.extend(what.map(Act::Runs));
                    }
                    _ => {}
                }
            }
            Callee::ClientFn(def) => {
                self.finder.found.push(Act::Runs(Doer::Client(*def)));
                self.param_defaults(*def, &[], &call.defaults);
            }
            Callee::Value(callee) => {
                let param = match self.kind(self.behind(*callee)) {
                    ExprKind::Local(local) => self.param(*local),
                    _ => None,
                };
                let ty = self.body.expr(*callee).ty;
                let doer = param.or_else(|| self.finder.shared.summary(ty));
                self.finder
                    .found
                    .push(Act::Runs(doer.unwrap_or(Doer::Value)));
            }
            Callee::Record(_) | Callee::Error(_) | Callee::Case(_) => {
                let fields = match call.callee {
                    Callee::Case(case) => types.payload(ty, case),
                    _ => types.constructor_fields(ty),
                };
                let fields = fields.unwrap_or_default();
                for &n in &call.defaults {
                    self.finder.field_default(fields.get(n as usize));
                }
            }
            Callee::Convert | Callee::Parse(_) | Callee::Cases(_) => {}
        }
        for arg in &call.args {
            self.argument(ty, call, known, arg);
        }
    }

    fn param_defaults(&mut self, def: DefId, type_args: &[Ty], left_out: &[u32]) {
        let signature = self.finder.shared.program.def(def).kind.signature();
        let params = signature.map_or(&[][..], |signature| &signature.params);
        for &n in left_out {
            if let ParamDefault::Site(site) = params[n as usize].default {
                self.finder.runs(BodyOwner::Site(site), type_args);
            }
        }
    }

    /// What a call, whose value has the type `ty`, does with a function that
    /// it is given.
    fn argument(&mut self, ty: Ty, call: &'p Call, known: Option<Known>, arg: &Arg) {
        let ArgValue::Expr(value) = arg.value else {
            return;
        };
        let expects = self.expects_function(call, arg.param);
        let can_run = expects.unwrap_or(true);
        let place = match (known, &call.callee) {
            _ if !can_run => Place::Kept,
            (Some(Known::AfterCommit), _) => Place::AfterCommit,
            (Some(Known::AfterResponse), _) => Place::AfterResponse,
            (Some(Known::Each | Known::Fold), _) => Place::Message,
            (Some(Known::Stream | Known::StreamStep), _) => Place::Producer,
            // A query is sent when somebody runs it, and what a stream yields
            // when somebody reads it. That may be after the `sudo` that has it
            // for its value. The type does not name every table that is read
            // then, so nothing in the block is exempt.
            (Some(Known::Sudo), _) if self.finder.shared.sent_later.ask(ty) => Place::Handed,
            (Some(Known::Sudo), _) => Place::Sudo,
            (_, Callee::Library { .. }) => Place::Library,
            _ => Place::Handed,
        };
        let inner = self.behind(value);
        match self.kind(inner) {
            ExprKind::Lambda(lambda) => self.lambda(place, *lambda),
            ExprKind::Name(name) if is_function_name(name) => {
                // One that is only kept counts by its own node.
                if can_run {
                    let doer = self.finder.named(name).unwrap_or(Doer::Value);
                    self.given.insert(inner);
                    self.finder.given(place, doer);
                }
            }
            _ => {
                let types = self.types();
                let own = self.body.expr(value).ty;
                let is_constructor = matches!(
                    call.callee,
                    Callee::Record(_) | Callee::Error(_) | Callee::Case(_)
                );
                if is_constructor {
                    // It is put there and given to nobody.
                    if is_function(types, own) {
                        self.finder.given(place, Doer::Value);
                    }
                } else if is_function(types, types.without_null(own))
                    || (expects == Some(true) && types.has_error(own))
                {
                    self.function_value(place, inner, own);
                }
            }
        }
    }

    /// A function that comes from somewhere, given to a parameter. One of which
    /// nothing is known is not any of its type (D-209).
    fn function_value(&mut self, place: Place, value: ExprId, ty: Ty) {
        if let ExprKind::Local(local) = self.kind(value) {
            if let Some(param) = self.param(*local) {
                self.finder.given(place, param);
                return;
            }
            if let Some(doer) = self.known.get(local).cloned() {
                self.finder.given(place, doer);
                // A name does not say how long it takes (D-47(4)).
                self.finder.given(place, Doer::Value);
                return;
            }
        }
        if self.is_lost(value) {
            self.finder.gap();
            self.finder.given(place, Doer::Value);
            return;
        }
        let doer = self.finder.shared.summary(ty).unwrap_or(Doer::Value);
        self.finder.given(place, doer);
    }

    /// Whether the callee may run what it is given for the parameter: whether
    /// the parameter has a function type once the type arguments stand in it.
    /// If it may be `null` as well, a function that the program declares still
    /// runs what it gets, and one of the library keeps it (SFI-254). `None` for a
    /// field or a context, which is no parameter and counts in full.
    fn expects_function(&self, call: &Call, param: ArgParam) -> Option<bool> {
        let program = self.finder.shared.program;
        let types = self.types();
        let is_library = matches!(call.callee, Callee::Library { .. });
        let behind = |ty: Ty| {
            if is_library {
                ty
            } else {
                types.without_null(ty)
            }
        };
        let can_run = |ty: Ty, args: &[Ty]| {
            let ty = behind(ty);
            match types.kind(types.resolve(ty)) {
                TyKind::Param(own) => {
                    let arg = args.get(own.index as usize);
                    arg.is_some_and(|&ty| is_function(types, behind(ty)))
                }
                _ => is_function(types, ty),
            }
        };
        let of_def = |def: DefId| program.def(def).kind.signature();
        let (signature, type_args) = match &call.callee {
            Callee::Function { def, type_args } => (of_def(*def), &type_args[..]),
            Callee::Job(def) | Callee::ClientFn(def) => (of_def(*def), &[][..]),
            Callee::Library {
                entry, type_args, ..
            } => {
                let known = program.entry(*entry);
                (known.map(|known| &known.signature), &type_args[..])
            }
            Callee::Value(callee) => {
                let ty = types.without_null(self.body.expr(*callee).ty);
                return match (types.kind(types.base(ty)), param) {
                    (TyKind::Function(params, _), ArgParam::Position(n)) => {
                        Some(can_run(params[n as usize], &[]))
                    }
                    _ => None,
                };
            }
            _ => return None,
        };
        match (signature, param) {
            (Some(signature), ArgParam::Param(n)) => {
                let ty = signature.params[n as usize].ty();
                Some(ty.is_some_and(|ty| can_run(ty, type_args)))
            }
            _ => None,
        }
    }

    /// An operation on a table, a query, a row or an `sql` literal.
    fn operation(&mut self, subject: Subject, name: &str, args: &[Arg]) {
        if subject == Subject::Markup {
            self.markup(args);
            return;
        }
        // What decides about rows belongs to the statement, a lambda and the
        // name of a function alike (§18.3).
        for arg in args {
            let ArgValue::Expr(value) = arg.value else {
                continue;
            };
            let inner = self.behind(value);
            match self.kind(inner) {
                ExprKind::Lambda(lambda) => self.lambda(Place::Statement, *lambda),
                ExprKind::Name(name) => {
                    if let Some(doer) = self.finder.named(name) {
                        self.given.insert(inner);
                        self.finder.given(Place::Statement, doer);
                    }
                }
                _ => {}
            }
        }
        let types = self.types();
        let (table, is_row) = match subject {
            Subject::Markup => return,
            Subject::Table { def, .. } => (Some(def), false),
            Subject::Value(value) => {
                let ty = types.without_null(self.body.expr(value).ty);
                if is_library_type(self.finder.shared.program, ty, "Sql") {
                    self.sql(name, args);
                    return;
                }
                match types.kind(types.resolve(ty)) {
                    TyKind::Query(item) => (types.row_table(item), false),
                    _ => (types.row_table(ty), true),
                }
            }
        };
        self.has_batches |= name == BATCHES;
        let does = match name {
            "where" | "order_by" | "limit" | "offset" | "id" => Does::Nothing,
            "insert" | "insert_many" | "upsert" => Does::Inserts,
            "update" | "delete" => Does::Changes,
            _ => Does::Reads,
        };
        match does {
            Does::Nothing => {}
            Does::Inserts | Does::Changes => {
                self.finder.does(Effects::NONE.with(Effect::DbWrite), true);
            }
            Does::Reads => {
                let is_part = matches!(subject, Subject::Value(value) if self.is_part(value));
                if !is_part {
                    self.finder.does(Effects::NONE.with(Effect::DbRead), true);
                }
            }
        }
        let Some(table) = table else { return };
        match subject {
            Subject::Table { .. } if does != Does::Inserts && name != "id" => {
                self.finder.reads(table);
            }
            // That the table is read was said where the query was built.
            Subject::Value(_) if does == Does::Reads => {
                self.finder.policy(table, PolicyAction::Read, false);
            }
            _ => {}
        }
        match does {
            Does::Inserts => self.insert(table, name, args),
            Does::Changes => self.change(table, is_row, name),
            Does::Reads | Does::Nothing => {}
        }
    }

    /// `Deferred`. Its component has a node, which names it. The attributes
    /// but `of` and `fallback` are the arguments of the component (§14.7(1)), so a
    /// parameter that none of them names has its default, also one that is called
    /// like one of these two. It runs here or with the component, which is when
    /// the page is on its way, and so counts for both.
    fn markup(&mut self, args: &[Arg]) {
        let types = self.types();
        let mut component = None;
        let mut given = FxHashSet::default();
        for arg in args {
            let Some(label) = arg.label.map(|label| label.symbol) else {
                continue;
            };
            match types.text(label) {
                "of" => component = Some(arg.value),
                "fallback" => {}
                _ => _ = given.insert(label),
            }
        }
        let Some(ArgValue::Expr(component)) = component else {
            return;
        };
        let ExprKind::Name(NameRef::Function { def, type_args }) =
            self.kind(self.behind(component))
        else {
            return;
        };
        let signature = self.finder.shared.program.def(*def).kind.signature();
        for param in signature.map_or(&[][..], |signature| &signature.params) {
            if let ParamDefault::Site(site) = param.default
                && !given.contains(&param.name.symbol)
                && let Some(what) = self.finder.body_of(BodyOwner::Site(site), type_args)
            {
                self.finder.given(Place::Handed, what);
            }
        }
    }

    /// An `sql` literal is sent to the database, or to the one that `on` names,
    /// which is another program (§20.6(3)).
    fn sql(&mut self, name: &str, args: &[Arg]) {
        let is_elsewhere = args.iter().any(|arg| {
            arg.label
                .is_some_and(|label| self.types().text(label.symbol) == "on")
        });
        let effect = match (name, is_elsewhere) {
            ("run", false) => Effect::DbWrite,
            (_, false) => Effect::DbRead,
            ("run", true) => Effect::NetWrite,
            (_, true) => Effect::NetRead,
        };
        self.finder.does(Effects::NONE.with(effect), true);
        self.finder.found.push(Act::Sql);
    }

    /// `update` and `delete`, of a row or of what a query finds (§18.9, §21.2).
    fn change(&mut self, table: DefId, is_row: bool, name: &str) {
        self.finder.found.push(Act::Writes(table));
        for action in [PolicyAction::Read, PolicyAction::Write] {
            let refuses = action == PolicyAction::Write && (is_row || name != "delete");
            self.finder.policy(table, action, refuses);
        }
        if name == "delete" {
            let reached = &self.finder.shared.tables.deletion(table).written;
            let reached = reached.iter().map(|&table| Act::Writes(table));
            self.finder.found.extend(reached);
        }
    }

    /// A row that is made, or changed if it is there already (§17.4, §21.2).
    fn insert(&mut self, table: DefId, name: &str, args: &[Arg]) {
        let types = self.types();
        self.finder.found.push(Act::Writes(table));
        let actions: &[PolicyAction] = match name {
            "upsert" => &[
                PolicyAction::Read,
                PolicyAction::Write,
                PolicyAction::Create,
            ],
            _ => &[PolicyAction::Create],
        };
        for &action in actions {
            let refuses = action != PolicyAction::Read;
            self.finder.policy(table, action, refuses);
        }
        let Some(decl) = types.table(table) else {
            return;
        };
        // The key is made when the row is stored.
        if decl.key == TableKey::Generated {
            self.finder.does(Effects::NONE.with(Effect::Time), false);
        }
        let given = args.first().and_then(|arg| match arg.value {
            ArgValue::Expr(value) => {
                // How long a list has to be may be a part of its type.
                let ty = types.base(self.body.expr(value).ty);
                types.fields(match types.kind(ty) {
                    TyKind::List(element) => element,
                    _ => ty,
                })
            }
            _ => None,
        });
        // One that may be absent leaves the column to its default.
        let given = given.unwrap_or_default().iter();
        let given = given.filter(|field| field.presence() != Presence::Optional);
        let given: FxHashSet<Symbol> = given.map(|field| field.name).collect();
        for column in &decl.columns {
            if let Some(site) = column.default.filter(|_| !given.contains(&column.name)) {
                self.finder.runs_site(site);
            }
        }
    }

    /// A relation that is followed.
    fn relation(&mut self, subject: ExprId, name: Symbol) {
        let types = self.types();
        let row = types.without_null(self.body.expr(subject).ty);
        let Some(table) = types.row_table(row) else {
            return;
        };
        let Some(decl) = types.table(table) else {
            self.finder.gap();
            return;
        };
        if let Some(target) = types.to_one(table, name) {
            self.finder.found.push(Act::Reads(target));
            // A required row that may not be read (§18.6(7)).
            let column = decl.column(name);
            let refuses = column.is_some_and(|column| !types.is_nullable(column.ty));
            self.finder.policy(target, PolicyAction::Read, refuses);
            if self.takers.last() == Some(&true) {
                self.finder.does(Effects::NONE.with(Effect::DbRead), true);
            }
        } else if let Some(many) = decl.to_many(name) {
            self.finder.reads(many.target);
            if let Via::Table { table, .. } = many.via {
                self.finder.reads(table);
            }
        }
    }
}

/// The value behind the conversions around it, and behind a test for `null`.
pub(super) fn behind(body: &Body, mut id: ExprId) -> ExprId {
    while let ExprKind::Convert { operand: inner, .. } | ExprKind::Narrow(inner) =
        &body.expr(id).kind
    {
        id = *inner;
    }
    id
}

const BATCHES: &str = "batches";

/// Whether an operation of this name makes a stream (§18.7).
pub(super) fn is_batches(types: &Types, name: Symbol) -> bool {
    types.text(name) == BATCHES
}

/// What an operation on a table or a query is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Does {
    /// It makes a query, or a key.
    Nothing,
    Reads,
    Inserts,
    Changes,
}

/// The type by which functions and streams are listed that are used as values:
/// that of the value where it is not `null`. `None` if an error is in it, for
/// that would be one type with every other that has one.
pub(super) fn type_of_value(types: &Types, ty: Ty) -> Option<TypeId> {
    let ty = types.without_null(ty);
    (!types.has_error(ty)).then(|| types.try_identity(ty))?
}

/// Whether this is the type of a stream, or of one that can be `null`.
pub(super) fn is_stream(types: &Types, ty: Ty) -> bool {
    let ty = types.resolve(types.without_null(ty));
    matches!(types.kind(ty), TyKind::Stream(_))
}

pub(super) fn is_function(types: &Types, ty: Ty) -> bool {
    matches!(types.kind(types.resolve(ty)), TyKind::Function(..))
}

/// Whether the name is that of a function, of the program or of the library.
pub(super) const fn is_function_name(name: &NameRef) -> bool {
    match name {
        NameRef::Function { .. } | NameRef::Entry { .. } | NameRef::ClientFn(_) => true,
        NameRef::Let(_) | NameRef::Context(_) | NameRef::Table(_) | NameRef::Case(_) => false,
    }
}

/// The function that is the body of an entry, if the program has it.
#[must_use]
pub fn written_in_ryo(program: &Program, entry: EntryRef) -> Option<DefId> {
    match program.entry(entry)?.implementation {
        Implementation::Native => None,
        Implementation::Prelude { function } => function,
    }
}

/// Whether a type is this one of the library's.
#[must_use]
pub fn is_library_type(program: &Program, ty: Ty, name: &str) -> bool {
    let types = &program.types;
    match types.kind(types.base(types.without_null(ty))) {
        TyKind::Declared(def, _) => {
            matches!(program.def(def).parent, Parent::Library(_))
                && types.text(types.decl_name(def)) == name
        }
        _ => false,
    }
}
