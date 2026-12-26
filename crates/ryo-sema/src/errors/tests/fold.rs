//! The rules once more, as a loop that goes on until nothing changes. It takes
//! the program as it is, node by node, and is slow on purpose: nothing in it is
//! clever. It has the acts in common with the search, and the few questions about
//! types, tables and parameters that `calls` and `origin` answer for both.
//!
//! [`Made::inferred`](super::world::Made::inferred) asks it about every small
//! program, so whatever a test looks at, the sets of all units are compared. It
//! does not see how a program came to be, so it knows the interim readings, and
//! what it cannot tell is whether one of them was understood wrongly by both.

use crate::calls::acts::is_library_type;
use crate::calls::library::library_def;
use crate::calls::{Act, Calls, Doer, Gaps, Known, Place, Unit, can_hold};
use crate::errors::{Inferred, MAX_ERROR_TYPES, written};
use crate::hir::{
    Arg, ArgParam, ArgValue, Body, BodyId, BodyKind, BodyOwner, Callee, Conversion, DefKind,
    ErrorSet, ExprId, ExprKind, Handler, LambdaId, LocalId, Node, Origin, Otherwise, Parent, PatId,
    PatKind, PlaceRoot, Program, StmtKind, Subject, WalkEvent,
};
use crate::ty::{ColumnKind, DefId, Scalar, TableKey, Ty, TyKind};
use crate::web::routes::origin;
use ryo_base::Span;
use std::collections::{BTreeMap, BTreeSet};

/// `None` is *any*.
type Set = BTreeSet<Option<DefId>>;

/// Its own errors, those of policies in two parts, and the later ones.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Four {
    own: Set,
    first: Set,
    second: Set,
    later: Set,
}

impl Four {
    fn add(&mut self, other: Four) {
        self.own.extend(other.own);
        self.first.extend(other.first);
        self.second.extend(other.second);
        self.later.extend(other.later);
    }

    fn union(self) -> Set {
        let Four {
            own,
            first,
            second,
            later,
        } = self;
        [own, first, second, later].into_iter().flatten().collect()
    }
}

struct Fold<'c, 'p> {
    calls: &'c Calls<'p>,
    /// The errors of the program that do not fit.
    unfit: BTreeSet<DefId>,
    units: BTreeMap<Unit, Four>,
}

/// What `infer` has to say.
pub(super) fn fold(calls: &Calls<'_>) -> Inferred {
    let program = calls.program();
    let declared = program.defs().iter().filter(|(_, def)| {
        matches!(def.kind, DefKind::Error(_)) && !matches!(def.parent, Parent::Library(_))
    });
    let mut units = BTreeMap::new();
    for (id, body) in program.bodies().iter() {
        units.insert(Unit::Body(id), Four::default());
        // One that an edit has cut off is still listed, and nobody runs it.
        for event in body.walk() {
            if let WalkEvent::Enter(Node::Lambda(lambda)) = event {
                units.insert(Unit::Lambda(id, lambda), Four::default());
            }
        }
    }
    for id in calls.decoders() {
        units.insert(Unit::Decoder(id), Four::default());
    }
    let mut fold = Fold {
        calls,
        unfit: declared.skip(MAX_ERROR_TYPES).map(|(id, _)| id).collect(),
        units,
    };
    loop {
        let all: Vec<Unit> = fold.units.keys().copied().collect();
        let before = fold.units.clone();
        for unit in all {
            let now = fold.unit(unit);
            fold.units.insert(unit, now);
        }
        if fold.units == before {
            break;
        }
    }
    let set = |unit| {
        let all = fold.units.get(&unit).cloned().unwrap_or_default().union();
        ErrorSet::of(all.iter().copied().flatten(), all.contains(&None))
    };
    let mut inferred = Inferred::default();
    for (id, body) in program.bodies().iter() {
        inferred.bodies.push((id, set(Unit::Body(id))));
        for lambda in body.lambdas().ids() {
            let found = set(Unit::Lambda(id, lambda));
            inferred.lambdas.push((id, lambda, found));
        }
    }
    for (id, def) in program.defs().iter() {
        if matches!(def.kind, DefKind::ClientFn(_)) {
            let errors = ["Upstream", "Timeout"].map(|name| library_def(program, name));
            let set = ErrorSet::of(errors.into_iter().flatten(), false);
            inferred.clients.push((id, set));
        }
    }
    inferred
}

/// Where acts stand.
#[derive(Clone, Copy)]
struct At {
    is_off: bool,
    yields_stream: bool,
}

impl Fold<'_, '_> {
    fn is(&self, name: &str) -> Set {
        let def = library_def(self.calls.program(), name);
        def.into_iter().map(Some).collect()
    }

    fn all(&self, names: &[&str]) -> Set {
        names.iter().flat_map(|name| self.is(name)).collect()
    }

    fn declared(&self, error: DefId) -> Option<DefId> {
        Some(error).filter(|error| !self.unfit.contains(error))
    }

    fn unit(&self, unit: Unit) -> Four {
        let calls = self.calls;
        match unit {
            Unit::Body(id) => {
                let body = calls.program().body(id);
                let mut late = Four::default();
                let mut all = self.node(id, unit, Node::Expr(body.root), &mut late);
                all.add(late);
                let at = At {
                    is_off: calls.policies_are_off(id, None),
                    yields_stream: false,
                };
                for act in calls.header(id) {
                    all.add(self.act(at, act));
                }
                all.own.extend(self.params(body));
                all
            }
            Unit::Lambda(id, lambda) => {
                let mut late = Four::default();
                let inner = calls.program().body(id).lambda(lambda).body;
                let mut all = self.node(id, unit, Node::Expr(inner), &mut late);
                all.add(late);
                all
            }
            Unit::Decoder(id) => {
                let at = At {
                    is_off: false,
                    yields_stream: false,
                };
                let mut all = Four::default();
                for act in calls.decoder(id) {
                    all.add(self.act(at, act));
                }
                all
            }
            Unit::Values(_) => unreachable!("it has no set of its own"),
        }
    }

    /// What comes out of a node, but for what a `defer` in it does.
    fn node(&self, id: BodyId, unit: Unit, node: Node, late: &mut Four) -> Four {
        let calls = self.calls;
        let body = calls.program().body(id);
        let own = match unit {
            Unit::Lambda(_, lambda) => Some(lambda),
            _ => None,
        };
        let mut all = Four::default();
        let yields_stream = match node {
            Node::Expr(expr) => can_hold(&calls.program().types, body.expr(expr).ty, |kind| {
                matches!(kind, TyKind::Stream(_))
            }),
            _ => false,
        };
        let at = At {
            is_off: calls.policies_are_off(id, own),
            yields_stream,
        };
        for act in calls.acts(id, node) {
            all.add(self.act(at, act));
        }
        all.own.extend(self.leaf(body, node));
        if let Node::Stmt(stmt) = node
            && let StmtKind::Defer(value) = body.stmt(stmt).kind
        {
            let inner = self.node(id, unit, Node::Expr(value), late);
            late.add(inner);
            return all;
        }
        let mut parts = Vec::new();
        body.each_child(node, &mut |part| parts.push(part));
        if let Node::Expr(expr) = node
            && let ExprKind::Catch { operand, handler } = &body.expr(expr).kind
        {
            assert_eq!(parts.remove(0), Node::Expr(*operand));
            let thrown = self.node(id, unit, Node::Expr(*operand), late);
            all.add(self.caught(body, *operand, handler, thrown));
        }
        for part in parts {
            if !matches!(part, Node::Lambda(_)) {
                all.add(self.node(id, unit, part, late));
            }
        }
        all
    }

    fn doer(&self, doer: &Doer<'_>, runs_a_stream: bool) -> Four {
        let mut errors = Set::new();
        match doer {
            Doer::Unit(Unit::Values(ty)) => {
                let mut all = Four::default();
                for doer in self.calls.values(*ty) {
                    all.add(self.doer(doer, runs_a_stream));
                }
                return all;
            }
            Doer::Unit(unit) => return self.units[unit].clone(),
            Doer::Param(_) | Doer::Value => {}
            Doer::Client(_) => errors = self.all(&["Upstream", "Timeout"]),
            Doer::Entry { entry, .. } => {
                if let Some(info) = self.calls.library().get(*entry) {
                    errors = info.errors.errors().iter().copied().map(Some).collect();
                    if info.errors.any() || info.known == Some(Known::RunAll) {
                        errors.insert(None);
                    }
                }
            }
        }
        let of_reading = self.all(&["Overflow", "Upstream"]);
        let is_later = |error: &Option<DefId>| runs_a_stream && of_reading.contains(error);
        let (later, own) = errors.into_iter().partition(is_later);
        Four {
            own,
            later,
            ..Four::default()
        }
    }

    fn act(&self, at: At, act: &Act<'_>) -> Four {
        let mut found = match act {
            Act::Runs(doer) => self.doer(doer, at.yields_stream),
            Act::Names(doer) => exposed(self.doer(doer, false)),
            Act::Given { place, what } => {
                if !place.throws() {
                    return Four::default();
                }
                let mut given = self.doer(what, false);
                match place {
                    Place::Producer => {
                        return Four {
                            later: given.union(),
                            ..Four::default()
                        };
                    }
                    Place::Sudo => {
                        given.first.clear();
                        given
                    }
                    _ if place.is_over() => given,
                    _ => exposed(given),
                }
            }
            Act::Policy {
                site,
                refuses,
                is_later,
            } => {
                let mut thrown = Set::new();
                let program = self.calls.program();
                for body in program.bodies_of(BodyOwner::Site(*site)) {
                    thrown.extend(self.units[&Unit::Body(body)].clone().union());
                }
                if *refuses {
                    thrown.extend(self.is("Forbidden"));
                }
                let mut all = Four::default();
                match is_later {
                    true => all.later = thrown,
                    false => all.first = thrown,
                }
                all
            }
            Act::Does { .. } | Act::Context(_) | Act::Reads(_) | Act::Writes(_) | Act::Sql => {
                Four::default()
            }
        };
        if at.is_off {
            found.first.clear();
        }
        found
    }

    // ── What nodes throw by themselves ─────────────────────────────────────

    fn thrown(&self, body: &Body, operand: ExprId) -> Set {
        let program = self.calls.program();
        let types = &program.types;
        let operand = match body.expr(operand).kind {
            ExprKind::Convert {
                operand,
                conversion: Conversion::ToError,
            } => operand,
            _ => operand,
        };
        let ty = body.expr(operand).ty;
        if is_library_type(program, ty, "Error") {
            return Set::from([None]);
        }
        match types.kind(types.base(ty)) {
            TyKind::Declared(def, _) => Set::from([self.declared(def)]),
            _ => Set::new(),
        }
    }

    fn leaf(&self, body: &Body, node: Node) -> Set {
        match node {
            Node::Stmt(id) => match &body.stmt(id).kind {
                StmtKind::Require { otherwise, .. } => match otherwise {
                    Otherwise::Bare => self.is("Forbidden"),
                    Otherwise::Message(_) => self.is("Invalid"),
                    Otherwise::Error(error) => self.thrown(body, *error),
                },
                _ => Set::new(),
            },
            Node::Expr(id) => match &body.expr(id).kind {
                ExprKind::Throw(error) => self.thrown(body, *error),
                ExprKind::Call(call) | ExprKind::Update { call, .. } => match call.callee {
                    Callee::Parse(_) => self.is("Invalid"),
                    _ => Set::new(),
                },
                ExprKind::Operation {
                    subject,
                    name,
                    args,
                    ..
                } => {
                    let name = self.calls.program().types.text(name.symbol);
                    self.operation(body, *subject, name, args)
                }
                _ => Set::new(),
            },
            Node::Pat(_) | Node::Lambda(_) => Set::new(),
        }
    }

    fn operation(&self, body: &Body, subject: Subject, name: &str, args: &[Arg]) -> Set {
        let program = self.calls.program();
        let types = &program.types;
        let mut is_row = false;
        let mut on_table = false;
        let table = match subject {
            Subject::Markup => return Set::new(),
            Subject::Table { def, .. } => {
                on_table = true;
                Some(def)
            }
            Subject::Value(value) => {
                let ty = body.expr(value).ty;
                if is_library_type(program, ty, "Sql") {
                    return self.all(if name == "one" { &["NotFound"] } else { &[] });
                }
                let ty = types.resolve(types.without_null(ty));
                match types.kind(ty) {
                    TyKind::Query(item) => types.row_table(item),
                    _ => {
                        is_row = true;
                        types.row_table(ty)
                    }
                }
            }
        };
        let decl = table.and_then(|table| types.table(table));
        let mut found = Set::new();
        let first = args.first().and_then(|arg| match arg.value {
            ArgValue::Expr(value) => Some(body.expr(value).ty),
            _ => None,
        });
        match name {
            "get" | "one" => found.extend(self.is("NotFound")),
            "page" => {
                let gives_after = args.iter().enumerate().any(|(n, arg)| {
                    let label = match (arg.param, &arg.label) {
                        (ArgParam::Label(label), _) => Some(label),
                        (_, label) => label.map(|label| label.symbol),
                    };
                    match label {
                        Some(label) => types.text(label) == "after",
                        None => n == 0,
                    }
                });
                if gives_after {
                    found.extend(self.is("Invalid"));
                }
            }
            "id" if on_table && decl.is_some_and(|decl| decl.key == TableKey::Generated) => {
                found.extend(self.is("Invalid"));
            }
            _ => {}
        }
        let (Some(table), Some(decl)) = (table, decl) else {
            return found;
        };
        if is_row && matches!(name, "update" | "delete") {
            found.extend(self.is("NotFound"));
        }
        if name == "delete" && self.calls.deletion(table).is_restricted {
            found.extend(self.is("Conflict"));
        }
        if matches!(name, "insert" | "insert_many" | "upsert" | "update") {
            if decl.key != TableKey::Generated
                || decl.columns.iter().any(|column| column.unique)
                || !decl.uniques.is_empty()
            {
                found.extend(self.is("Conflict"));
            }
            let given = first.map(|ty| match types.kind(types.base(ty)) {
                TyKind::List(element) => element,
                _ => ty,
            });
            let given = given.and_then(|ty| types.fields(types.base(ty)));
            let given = given.unwrap_or_default();
            let refuses = decl.columns.iter().any(|column| {
                let gets_a_value = given.iter().any(|field| field.name == column.name)
                    || (name != "update" && column.default.is_some());
                let has_text = can_hold(types, column.ty, |kind| {
                    matches!(
                        kind,
                        TyKind::Scalar(Scalar::Str | Scalar::Secret | Scalar::Json)
                    )
                });
                gets_a_value && (has_text || matches!(column.kind, ColumnKind::ToOne { .. }))
            });
            if refuses || !decl.invariants.is_empty() {
                found.extend(self.is("Invalid"));
            }
        }
        found
    }

    fn params(&self, body: &Body) -> Set {
        let program = self.calls.program();
        let mut found = Set::new();
        if let BodyOwner::Def(def) = body.owner
            && let DefKind::Route(route) = &program.def(def).kind
        {
            for n in 0..route.params.len() {
                found.extend(match origin::of_param(program, route, n) {
                    Origin::Connection => Set::new(),
                    Origin::LinkToken => self.all(&["Invalid", "NotFound", "Forbidden"]),
                    Origin::RecordBody | Origin::JsonBody => {
                        self.all(&["Invalid", "NotFound", "BadRequest", "UnsupportedMediaType"])
                    }
                    _ => self.all(&["Invalid", "NotFound"]),
                });
            }
        }
        found
    }

    // ── What a `catch` takes ───────────────────────────────────────────────

    fn caught(&self, body: &Body, operand: ExprId, handler: &Handler, mut thrown: Four) -> Four {
        let is_name =
            |pat: PatId| matches!(body.pat(pat).kind, PatKind::Bind(_) | PatKind::Wildcard);
        let mut takes_all = false;
        let mut takes = BTreeSet::new();
        match handler {
            Handler::All { .. } => takes_all = true,
            Handler::Arms(arms) => {
                for arm in arms {
                    if arm.guard.is_some() {
                        continue;
                    }
                    takes_all |= is_name(arm.pat);
                    if let PatKind::ErrorType { error, fields, .. } = &body.pat(arm.pat).kind
                        && fields.iter().all(|field| is_name(field.pat))
                    {
                        takes.insert(Some(*error));
                    }
                }
            }
        }
        let leave = |set: &mut Set| {
            set.retain(|error| !takes_all && (error.is_none() || !takes.contains(error)));
        };
        leave(&mut thrown.own);
        leave(&mut thrown.first);
        leave(&mut thrown.second);
        if !self.is_still_open(body, operand) {
            leave(&mut thrown.later);
        }
        thrown
    }

    /// Whether a stream of the operand may be read when the `catch` is over:
    /// the five ways, one after the other.
    fn is_still_open(&self, body: &Body, operand: ExprId) -> bool {
        if self.yields_open(body, operand) {
            return true;
        }
        let mut within: Vec<(Node, Option<LambdaId>)> = Vec::new();
        let mut declared: BTreeSet<LocalId> = BTreeSet::new();
        let mut walk = body.walk_from(Node::Expr(operand));
        while let Some(event) = walk.next() {
            if let WalkEvent::Enter(node) = event {
                within.push((node, walk.lambda()));
                body.each_declared(node, &mut |local| _ = declared.insert(local));
            }
        }
        let is_outside = |local: LocalId| !declared.contains(&local);
        within.into_iter().any(|(node, lambda)| {
            let mut leaves = false;
            body.each_read(node, &mut |local| {
                leaves |= is_outside(local) && self.takes_open(body.local(local).ty);
            });
            let place = match node {
                Node::Stmt(id) => match &body.stmt(id).kind {
                    StmtKind::Return(Some(value)) => return self.yields_open(body, *value),
                    StmtKind::Defer(_) => return lambda.is_none(),
                    StmtKind::Assign { place, .. } => place,
                    _ => return leaves,
                },
                Node::Expr(id) => match &body.expr(id).kind {
                    ExprKind::Update { place, .. } => place,
                    _ => return leaves,
                },
                Node::Pat(_) | Node::Lambda(_) => return leaves,
            };
            leaves
                || matches!(place.root, PlaceRoot::Local(local)
                    if is_outside(local) && self.is_open(body.local(local).ty))
        })
    }

    fn is_open_kind(&self, kind: TyKind<'_>) -> bool {
        match kind {
            TyKind::Stream(_) | TyKind::Function(..) => true,
            TyKind::Declared(def, _) => library_def(self.calls.program(), "Response") == Some(def),
            _ => false,
        }
    }

    fn is_open(&self, ty: Ty) -> bool {
        can_hold(&self.calls.program().types, ty, |kind| {
            self.is_open_kind(kind)
        })
    }

    fn takes_open(&self, ty: Ty) -> bool {
        let sink = library_def(self.calls.program(), "Sink");
        can_hold(&self.calls.program().types, ty, |kind| match kind {
            TyKind::Declared(def, items) => {
                Some(def) == sink && items.iter().any(|&ty| self.is_open(ty))
            }
            TyKind::Function(params, _) => params.iter().any(|&ty| self.is_open(ty)),
            _ => false,
        })
    }

    /// Whether the value of an expression is open. That of a result of a route
    /// is what it was before it became a `Response`.
    fn yields_open(&self, body: &Body, value: ExprId) -> bool {
        let expr = body.expr(value);
        if !is_library_type(self.calls.program(), expr.ty, "Response") {
            return self.is_open(expr.ty);
        }
        let any = |values: &[ExprId]| values.iter().any(|&value| self.yields_open(body, value));
        match &expr.kind {
            ExprKind::ResultConversion(result) => any(result.operand.as_slice()),
            ExprKind::Block(block) => any(block.value.as_slice()),
            ExprKind::If {
                then, otherwise, ..
            } => any(&[*then]) || any(otherwise.as_slice()),
            ExprKind::Match { arms, .. } => arms.iter().any(|arm| any(&[arm.body])),
            ExprKind::Catch { operand, handler } => {
                any(&[*operand])
                    || match handler {
                        Handler::All { body: value, .. } => any(&[*value]),
                        Handler::Arms(arms) => arms.iter().any(|arm| any(&[arm.body])),
                    }
            }
            _ => true,
        }
    }
}

/// Of something that is named, or that may be kept: no `sudo` reaches it.
fn exposed(mut four: Four) -> Four {
    four.second.append(&mut four.first);
    four
}

/// What [`written`](crate::errors::written()) has to say of each body: the same
/// loop with the few leaves and acts that count there.
pub(super) fn fold_written(calls: &Calls<'_>, asked: BodyId) -> ErrorSet {
    let mut fold = Fold {
        calls,
        unfit: BTreeSet::new(),
        units: BTreeMap::new(),
    };
    loop {
        let all: Vec<Unit> = fold.units.keys().copied().collect();
        let before = fold.units.clone();
        for unit in all.into_iter().chain([Unit::Body(asked)]) {
            let mut met = Vec::new();
            let found = fold.written_unit(asked, unit, &mut met);
            for unit in met {
                fold.units.entry(unit).or_default();
            }
            let own = found;
            fold.units.insert(
                unit,
                Four {
                    own,
                    ..Four::default()
                },
            );
        }
        if fold.units == before {
            let own = &fold.units[&Unit::Body(asked)].own;
            return ErrorSet::of(own.iter().copied().flatten(), own.contains(&None));
        }
    }
}

impl Fold<'_, '_> {
    fn written_unit(&self, asked: BodyId, unit: Unit, met: &mut Vec<Unit>) -> Set {
        let calls = self.calls;
        let (id, root) = match unit {
            Unit::Body(id) => (id, calls.program().body(id).root),
            Unit::Lambda(id, lambda) => (id, calls.program().body(id).lambda(lambda).body),
            Unit::Decoder(id) => {
                let acts = calls.decoder(id).iter();
                return acts
                    .flat_map(|act| self.written_act(asked, act, false, met))
                    .collect();
            }
            Unit::Values(_) => unreachable!("nobody follows it"),
        };
        let mut late = Set::new();
        let mut all = self.written_node(asked, id, Node::Expr(root), met, &mut late);
        all.append(&mut late);
        all
    }

    fn written_node(
        &self,
        asked: BodyId,
        id: BodyId,
        node: Node,
        met: &mut Vec<Unit>,
        late: &mut Set,
    ) -> Set {
        let calls = self.calls;
        let body = calls.program().body(id);
        let mut all = Set::new();
        let mut stores = false;
        match node {
            Node::Expr(expr) => match &body.expr(expr).kind {
                ExprKind::Throw(_) => all = self.leaf(body, node),
                ExprKind::Call(call) | ExprKind::Update { call, .. } => {
                    stores = matches!(
                        call.callee,
                        Callee::Record(_) | Callee::Error(_) | Callee::Case(_)
                    );
                }
                _ => {}
            },
            Node::Stmt(_) => all = self.leaf(body, node),
            Node::Pat(_) | Node::Lambda(_) => {}
        }
        // What has the type `Error` was not written down by its name.
        all.remove(&None);
        for act in calls.acts(id, node) {
            all.extend(self.written_act(asked, act, stores, met));
        }
        if let Node::Stmt(stmt) = node
            && let StmtKind::Defer(value) = body.stmt(stmt).kind
        {
            let inner = self.written_node(asked, id, Node::Expr(value), met, late);
            late.extend(inner);
            return all;
        }
        let mut parts = Vec::new();
        body.each_child(node, &mut |part| parts.push(part));
        for part in parts {
            if matches!(part, Node::Lambda(_)) {
                continue;
            }
            let mut found = self.written_node(asked, id, part, met, late);
            if let Node::Expr(expr) = node
                && let ExprKind::Catch { operand, handler } = &body.expr(expr).kind
                && part == Node::Expr(*operand)
            {
                let own = found;
                let thrown = Four {
                    own,
                    ..Four::default()
                };
                found = self.caught(body, *operand, handler, thrown).own;
            }
            all.append(&mut found);
        }
        all
    }

    fn written_act(&self, asked: BodyId, act: &Act<'_>, stores: bool, met: &mut Vec<Unit>) -> Set {
        let program = self.calls.program();
        let (unit, follows) = match act {
            Act::Runs(Doer::Unit(unit)) => {
                (*unit, matches!(unit, Unit::Body(_) | Unit::Decoder(_)))
            }
            Act::Given {
                place,
                what: Doer::Unit(unit),
            } => {
                let follows = match unit {
                    Unit::Body(_) => place.throws() && place.is_over(),
                    Unit::Lambda(..) => place.throws() && *place != Place::Producer && !stores,
                    Unit::Values(_) | Unit::Decoder(_) => false,
                };
                (*unit, follows)
            }
            _ => return Set::new(),
        };
        let is_apart = |id: BodyId| {
            let body = program.body(id);
            let of_library = match body.owner {
                BodyOwner::Def(def) => is_of_library(program, def),
                BodyOwner::Site(site) => is_of_library(program, program.sites()[site].owner),
                BodyOwner::EntryDefault { .. } => true,
            };
            of_library || body.kind == BodyKind::Context
        };
        match unit {
            _ if !follows => return Set::new(),
            Unit::Body(id) if id != asked && is_apart(id) => return Set::new(),
            _ => {}
        }
        met.push(unit);
        let known = self.units.get(&unit);
        known.map(|four| four.own.clone()).unwrap_or_default()
    }
}

fn is_of_library(program: &Program, mut def: DefId) -> bool {
    loop {
        match program.def(def).parent {
            Parent::Def(parent) => def = parent,
            Parent::Module(_) => return false,
            Parent::Library(_) => return true,
        }
    }
}

/// Where [`check_bare_requires`](crate::errors::check_bare_requires) has to
/// report something: each `require` for itself, and each question anew.
pub(super) fn fold_requires(calls: &Calls<'_>, gaps: &Gaps) -> Vec<Span> {
    let program = calls.program();
    let mut found = Vec::new();
    for (id, body) in program.bodies().iter() {
        let mut walk = body.walk();
        while let Some(event) = walk.next() {
            let WalkEvent::Enter(Node::Stmt(stmt)) = event else {
                continue;
            };
            let unit = match walk.lambda() {
                Some(lambda) => Unit::Lambda(id, lambda),
                None => Unit::Body(id),
            };
            let StmtKind::Require {
                cond,
                otherwise: Otherwise::Bare,
            } = body.stmt(stmt).kind
            else {
                continue;
            };
            let is_off = calls.policies_are_off(id, walk.lambda());
            let mut nodes = vec![Node::Expr(cond)];
            let mut reads = false;
            while let Some(node) = nodes.pop() {
                for act in calls.acts(id, node) {
                    reads |= reads_a_context(calls, act, is_off);
                }
                body.each_child(node, &mut |part| {
                    if !matches!(part, Node::Lambda(_)) {
                        nodes.push(part);
                    }
                });
            }
            let span = body.stmt(stmt).span;
            if !reads && !gaps.contains(unit) && !found.contains(&span) {
                found.push(span);
            }
        }
    }
    found
}

/// Whether an act reads a context, or may.
fn reads_a_context(calls: &Calls<'_>, act: &Act<'_>, is_off: bool) -> bool {
    match act {
        Act::Context(_) => true,
        Act::Runs(doer) => {
            matches!(doer, Doer::Unit(unit) if unit_reads(calls, *unit, is_off, |_| !is_off))
        }
        Act::Names(doer) => {
            matches!(doer, Doer::Unit(unit) if unit_reads(calls, *unit, is_off, |_| true))
        }
        Act::Given { place, what } => {
            let of_policies = |unit| match place {
                _ if is_off && place.is_over() => false,
                Place::Sudo => matches!(unit, Unit::Lambda(id, lambda)
                    if calls.policies_are_off(id, Some(lambda))),
                _ => true,
            };
            matches!(what, Doer::Unit(unit) if unit_reads(calls, *unit, is_off, of_policies))
        }
        Act::Policy { site, is_later, .. } => {
            let mut bodies = calls.program().bodies_of(BodyOwner::Site(*site));
            (!is_off || *is_later)
                && bodies.any(|id| unit_reads(calls, Unit::Body(id), is_off, |_| true))
        }
        Act::Does { .. } | Act::Reads(_) | Act::Writes(_) | Act::Sql => false,
    }
}

/// Whether a slot of the unit has a context, or is not known. Those of policies
/// are asked where `of_policies` says so of whoever has the slot.
fn unit_reads(
    calls: &Calls<'_>,
    unit: Unit,
    is_off: bool,
    of_policies: impl Fn(Unit) -> bool + Copy,
) -> bool {
    let program = calls.program();
    let slots = match unit {
        Unit::Body(id) => &program.body(id).slots,
        Unit::Lambda(id, lambda) => &program.body(id).lambda(lambda).slots,
        Unit::Values(ty) => {
            let mut members = calls.values(ty).iter();
            return members.any(|doer| {
                matches!(doer, Doer::Unit(unit) if unit_reads(calls, *unit, is_off, of_policies))
            });
        }
        Unit::Decoder(id) => {
            // Those that it holds come back to it.
            let mut seen = vec![id];
            let mut next = 0;
            while let Some(&id) = seen.get(next) {
                next += 1;
                for act in calls.decoder(id) {
                    match act {
                        Act::Runs(Doer::Unit(Unit::Decoder(held))) => {
                            if !seen.contains(held) {
                                seen.push(*held);
                            }
                        }
                        act if reads_a_context(calls, act, is_off) => return true,
                        _ => {}
                    }
                }
            }
            return false;
        }
    };
    let has = |slot: &Option<Vec<_>>| slot.as_ref().is_none_or(|all| !all.is_empty());
    has(&slots.contexts) || of_policies(unit) && has(&slots.policy_contexts)
}

/// Checks what [`infer`](crate::errors::infer) says of a program.
#[track_caller]
pub(super) fn agrees(calls: &Calls<'_>, inferred: &Inferred) {
    let by_rules = fold(calls);
    let show = |set: &ErrorSet| super::by_hand::shown(calls.program(), set);
    for ((id, found), (_, expected)) in inferred.bodies.iter().zip(&by_rules.bodies) {
        let owner = calls.program().body(*id).owner;
        assert_eq!(show(found), show(expected), "{id:?} of {owner:?}");
    }
    for ((id, lambda, found), (.., expected)) in inferred.lambdas.iter().zip(&by_rules.lambdas) {
        assert_eq!(show(found), show(expected), "{lambda:?} of {id:?}");
    }
    assert_eq!(inferred.bodies, by_rules.bodies);
    assert_eq!(inferred.lambdas, by_rules.lambdas);
    assert_eq!(inferred.clients, by_rules.clients);
}

/// Checks what [`written`](crate::errors::written()) says of each body.
#[track_caller]
pub(super) fn agrees_on_written(calls: &Calls<'_>) {
    let show = |set: &ErrorSet| super::by_hand::shown(calls.program(), set);
    for id in calls.program().bodies().ids() {
        let (found, expected) = (written(calls, id), fold_written(calls, id));
        assert_eq!(show(&found), show(&expected), "what is written for {id:?}");
        assert_eq!(found, expected);
    }
}
