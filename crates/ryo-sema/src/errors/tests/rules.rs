//! The rules on who turns callers away once more, by plain repetition over all
//! units of a program at once: nothing in it waits until somebody asks, and
//! nothing is clever. It has the acts and [`Follower`] in common with the code, so
//! it does not see if a call, a `let` or a stream is taken for something else than
//! it is. For that there is [`runs`](super::runs).
//!
//! It hands each parameter on from lambda to lambda, where the code has one fact for
//! the way out of a lambda, whatever comes along it. So the two count differently how
//! far a place is that is not clear: here each lambda counts that something passes, and
//! in the code only those that it has to leave. If lambdas run each other by their
//! names, or if a lambda that reads a stream is given to a function that reads one too,
//! of two places nearly as far the code can name the other one. No program of these
//! tests is like that, so the places are compared as well.
//!
//! It follows every parameter that a default uses, and compares the types of streams as
//! deep as they are, where the code has a limit for each. No program of these tests gets
//! there: for that there are the [`choices`](super::choices) and a test in
//! [`alike`](super::alike).
//!
//! [`agree`] compares both for each body of a program, and asks in several orders.

use crate::calls::follow::{
    Follow, Follower, Function, Lets, ParamOf, Stands, function_params, is_run_by, read_by,
};
use crate::calls::library::library_def;
use crate::calls::{Act, Calls, Doer, Order, Place, Unit};
use crate::errors::{Refusal, Refusals, can_contain, infer};
use crate::hir::{
    Body, BodyId, BodyKind, BodyOwner, Conversion, ExprId, ExprKind, Handler, LambdaId,
    LocalOrigin, Node, Otherwise, Parent, PatId, PatKind, Program, StmtKind, Subject, WalkEvent,
};
use crate::ty::{DeclKind, DefId, Ty, TyKind, TypeId, Types};
use std::collections::{BTreeMap, BTreeSet};

/// For `Unauthorized` and `Forbidden`: 0 if it does not come out, 1 if it may,
/// and 2 if that is sure.
type Levels = [u8; 2];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum What {
    Unit(Unit),
    /// A function with the defaults that a call leaves out.
    With(Option<BodyId>, Vec<(u32, BodyId)>),
    Stream(BodyId, ExprId),
    /// Any function of this type, or any stream that can have it.
    Value(TypeId),
}

/// `None` is what was written, and else a parameter.
type Member = Option<ParamOf>;

/// A place, by its number in the walk over the body.
type Spot = (BodyId, u32, Node);

/// What comes along a way: as which member of its end, how surely, and because of
/// which facts.
type Found = (Member, Levels, Vec<(What, Member)>);

/// One of the ways on which something comes out of a unit.
#[derive(Debug, Clone)]
struct Way {
    from: Source,
    gate: Option<(What, Member)>,
    lets: Levels,
    spot: Option<Spot>,
    own: Own,
}

/// What the parameters of the source itself are at the end of a way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Own {
    /// Nothing: they were given something there.
    Bound,
    /// The same: one is a part of the other.
    Same,
    /// Those of any value of a type, of which the source is one.
    Listed,
}

#[derive(Debug, Clone)]
enum Source {
    Member(Member),
    What(What),
}

/// All that comes out of the units of a program.
struct Rules<'c, 'p> {
    calls: &'c Calls<'p>,
    errors: [Option<DefId>; 2],
    units: BTreeMap<What, Vec<Way>>,
    out: BTreeMap<(What, Member), Levels>,
    /// For each error that may come out but not surely, the nearest place.
    doubts: BTreeMap<(What, Member, usize), (u32, Spot)>,
}

/// Whether the two are one type, or types of streams that only refinements keep apart
/// (§5.11, row 6): each two parts that stand at the same place in both, one pair after
/// the other.
fn are_alike(types: &Types, one: TypeId, other: TypeId) -> bool {
    let bare = |ty: Ty| types.identity(types.base(types.identity(ty).as_ty()));
    let is_stream = |ty: TypeId| matches!(types.kind(ty.as_ty()), TyKind::Stream(_));
    if !is_stream(one) || !is_stream(other) {
        return one == other;
    }
    let mut met = BTreeSet::new();
    let mut pending = vec![(one.as_ty(), other.as_ty())];
    while let Some((a, b)) = pending.pop() {
        let (a, b) = (bare(a), bare(b));
        if a == b || !met.insert((a, b)) {
            continue;
        }
        let ends = |ty: TypeId| match types.kind(ty.as_ty()) {
            TyKind::Declared(def, _) | TyKind::Recursive(def, _) => !types.grows(def),
            _ => true,
        };
        match (types.kind(a.as_ty()), types.kind(b.as_ty())) {
            (TyKind::List(a), TyKind::List(b))
            | (TyKind::Nullable(a), TyKind::Nullable(b))
            | (TyKind::Stream(a), TyKind::Stream(b))
            | (TyKind::Query(a), TyKind::Query(b)) => pending.push((a, b)),
            (TyKind::Map(key, value), TyKind::Map(other, to)) => {
                pending.extend([(key, other), (value, to)]);
            }
            _ if !ends(a) || !ends(b) => return false,
            (
                TyKind::Declared(one, args) | TyKind::Recursive(one, args),
                TyKind::Declared(other, others) | TyKind::Recursive(other, others),
            ) if one == other && types.decl_kind(one) == Some(DeclKind::Enum) => {
                pending.extend(args.iter().copied().zip(others.iter().copied()));
            }
            _ => {
                let (Some(fields), Some(mut others)) = (by_name(types, a), by_name(types, b))
                else {
                    return false;
                };
                for (name, (ty, is_optional)) in fields {
                    match others.remove(name) {
                        Some((to, other)) if other == is_optional => pending.push((ty, to)),
                        _ => return false,
                    }
                }
                if !others.is_empty() {
                    return false;
                }
            }
        }
    }
    true
}

/// The types of the fields of a record, and whether each may be missing. Nothing for
/// what is known by its name, such as an error or a row.
fn by_name(types: &Types, ty: TypeId) -> Option<BTreeMap<&str, (Ty, bool)>> {
    if let TyKind::Declared(def, _) | TyKind::Recursive(def, _) = types.kind(ty.as_ty())
        && !matches!(
            types.decl_kind(def),
            Some(DeclKind::Record | DeclKind::Alias)
        )
    {
        return None;
    }
    let fields = types.fields(ty.as_ty())?.iter();
    let fields = fields.map(|field| (types.text(field.name), (field.ty, field.is_optional())));
    Some(fields.collect())
}

fn least(one: Levels, other: Levels) -> Levels {
    [0, 1].map(|n| one[n].min(other[n]))
}

impl<'c, 'p> Rules<'c, 'p> {
    fn of(calls: &'c Calls<'p>) -> Rules<'c, 'p> {
        let program = calls.program();
        let errors = ["Unauthorized", "Forbidden"].map(|name| library_def(program, name));
        let mut rules = Rules {
            calls,
            errors,
            units: BTreeMap::new(),
            out: BTreeMap::new(),
            doubts: BTreeMap::new(),
        };
        for id in program.bodies().ids() {
            rules.read(id);
        }
        rules.repeat();
        rules.look_for_doubts();
        rules
    }

    fn answer(&self, id: BodyId) -> Refusal {
        let own = What::Unit(Unit::Body(id));
        let levels = self.out.get(&(own.clone(), None)).copied();
        match levels.unwrap_or_default().into_iter().max() {
            None | Some(0) => Refusal::Never,
            Some(1) => {
                let doubts = [0, 1].map(|error| self.doubts.get(&(own.clone(), None, error)));
                let nearest = doubts.into_iter().flatten().min();
                let &(_, (body, _, node)) = nearest.expect("it has a place");
                Refusal::Unclear { body, node }
            }
            Some(_) => Refusal::Can,
        }
    }

    // ── What the program says ──────────────────────────────────────────────

    fn add(&mut self, to: &What, way: Way) {
        let sources = [
            match &way.from {
                Source::What(what) => Some(what.clone()),
                Source::Member(_) => None,
            },
            way.gate.as_ref().map(|(what, _)| what.clone()),
        ];
        self.units.entry(to.clone()).or_default().push(way);
        for what in sources.into_iter().flatten() {
            self.meet(what);
        }
    }

    /// Finds what a unit has that is no part of a body.
    fn meet(&mut self, what: What) {
        if self.units.contains_key(&what) {
            return;
        }
        self.units.insert(what.clone(), Vec::new());
        let calls = self.calls;
        let program = calls.program();
        let all = |from: What| Way {
            from: Source::What(from),
            gate: None,
            lets: [2, 2],
            spot: None,
            own: Own::Bound,
        };
        match &what {
            What::Unit(Unit::Decoder(id)) => {
                for act in calls.decoder(*id) {
                    if let Act::Runs(Doer::Unit(unit)) = act {
                        self.add(&what, all(What::Unit(*unit)));
                    }
                }
            }
            What::With(function, left_out) => {
                let defaults = left_out.iter().map(|&(_, id)| id);
                for id in function.iter().copied().chain(defaults) {
                    let mut way = all(What::Unit(Unit::Body(id)));
                    way.own = Own::Same;
                    self.add(&what, way);
                }
                for &(n, id) in left_out {
                    let value = Follower::new(calls, &mut Lets::default(), id).value();
                    let Some(value) = value else { continue };
                    let gate = Some((what.clone(), Some(ParamOf::Own(n))));
                    let spot = (id, 0, Node::Expr(program.body(id).root));
                    self.runs(&what, value, gate, [2, 2], spot);
                }
            }
            What::Value(ty) => {
                let types = &program.types;
                let is_open = types.has_param(ty.as_ty());
                let mut like: BTreeSet<TypeId> = calls.value_types().into_iter().collect();
                like.extend(calls.stream_types());
                like.retain(|other| {
                    is_open || types.has_param(other.as_ty()) || are_alike(types, *ty, *other)
                });
                like.insert(*ty);
                for ty in like {
                    self.of_type(&what, ty);
                }
            }
            What::Unit(_) | What::Stream(..) => {}
        }
    }

    fn of_type(&mut self, to: &What, ty: TypeId) {
        let calls = self.calls;
        let program = calls.program();
        let listed = |from: Source, gate| Way {
            from,
            gate,
            lets: [1, 1],
            spot: None,
            own: Own::Listed,
        };
        for &(body, made) in calls.streams(ty) {
            let from = Source::What(What::Stream(body, made));
            self.add(to, listed(from, None));
        }
        for doer in calls.values(ty) {
            let entry = match doer {
                Doer::Unit(Unit::Body(id)) if answers_for_itself(program, *id) => None,
                Doer::Entry { entry, .. } => Some(*entry),
                Doer::Unit(unit) => {
                    let from = Source::What(What::Unit(*unit));
                    self.add(to, listed(from, None));
                    continue;
                }
                Doer::Client(_) | Doer::Param(_) | Doer::Value => continue,
            };
            for read in entry
                .into_iter()
                .flat_map(|one| read_by(program, one, ty.as_ty()))
            {
                let mut way = listed(Source::What(What::Value(read)), None);
                way.own = Own::Bound;
                self.add(to, way);
            }
            // The library runs it.
            for (n, ty) in function_params(&program.types, ty.as_ty()) {
                if entry.is_some_and(|entry| !is_run_by(program, entry, n)) {
                    continue;
                }
                let own = Some(ParamOf::Own(n));
                self.add(to, listed(Source::Member(own), None));
                let what = Stands::Some(type_id(program, ty).expect("a type of the program"));
                for (n, given) in function_params(&program.types, ty) {
                    let (Some(given), Stands::Some(of)) = (type_id(program, given), what) else {
                        continue;
                    };
                    let gate = (What::Value(of), Some(ParamOf::Own(n)));
                    let mut way = listed(Source::What(What::Value(given)), Some(gate));
                    // What it gives is no value of this list.
                    way.own = Own::Bound;
                    self.add(to, way);
                }
            }
        }
    }

    fn read(&mut self, id: BodyId) {
        let calls = self.calls;
        let program = calls.program();
        let body = program.body(id);
        self.meet(What::Unit(Unit::Body(id)));
        for lambda in body.lambdas().ids() {
            self.meet(What::Unit(Unit::Lambda(id, lambda)));
        }
        if is_of_library(program, body.owner) {
            return;
        }
        let mut lets = Lets::default();
        let mut follower = Follower::new(calls, &mut lets, id);
        let mut nodes: BTreeMap<Node, (u32, Option<Follow>)> = BTreeMap::new();
        for event in body.walk() {
            if let WalkEvent::Enter(node) = event {
                let place = u32::try_from(nodes.len()).expect("a small body") + 1;
                nodes.insert(node, (place, follower.enter(node)));
            }
        }
        self.node(id, &nodes, Node::Expr(body.root), None, [2, 2]);
    }

    /// Reads a node and what is in it. `lets` is what the `catch`es of its unit
    /// leave of what is thrown here.
    fn node(
        &mut self,
        id: BodyId,
        nodes: &BTreeMap<Node, (u32, Option<Follow>)>,
        node: Node,
        lambda: Option<LambdaId>,
        lets: Levels,
    ) {
        let calls = self.calls;
        let program = calls.program();
        let body = program.body(id);
        let to = What::Unit(match lambda {
            Some(lambda) => Unit::Lambda(id, lambda),
            None => Unit::Body(id),
        });
        let (place, follow) = &nodes[&node];
        let spot = (id, *place, node);
        if let Some(error) = self.throws(body, node) {
            let mut only = [0; 2];
            only[error] = lets[error];
            let way = Way {
                from: Source::Member(None),
                gate: None,
                lets: only,
                spot: Some(spot),
                own: Own::Bound,
            };
            self.add(&to, way);
        }
        let is_markup = matches!(node, Node::Expr(expr)
            if matches!(body.expr(expr).kind, ExprKind::Operation { subject: Subject::Markup, .. }));
        for act in calls.acts(id, node) {
            match act {
                Act::Runs(Doer::Unit(unit)) if !matches!(unit, Unit::Values(_)) => {
                    let unit = Function::untyped(Stands::Unit(*unit));
                    self.runs(&to, unit, None, lets, spot);
                }
                Act::Given {
                    place: Place::Handed,
                    what: Doer::Unit(unit @ Unit::Body(_)),
                } if is_markup => {
                    let unit = Function::untyped(Stands::Unit(*unit));
                    self.runs(&to, unit, None, least(lets, [1, 1]), spot);
                }
                _ => {}
            }
        }
        if let Some(follow) = follow {
            self.follow(&to, follow, lets, spot);
        }
        let mut parts = Vec::new();
        body.each_child(node, &mut |part| parts.push(part));
        let (mut operand, mut taken) = (None, [false; 2]);
        if let Node::Expr(expr) = node
            && let ExprKind::Catch {
                operand: inner,
                handler,
            } = &body.expr(expr).kind
        {
            operand = Some(Node::Expr(*inner));
            taken = self
                .errors
                .map(|error| error.is_some_and(|error| takes(body, handler, error)));
        }
        let is_defer = matches!(node, Node::Stmt(stmt)
            if matches!(body.stmt(stmt).kind, StmtKind::Defer(_)));
        for part in parts {
            let (lambda, lets) = match part {
                Node::Lambda(inner) => (Some(inner), [2, 2]),
                _ if is_defer => (lambda, [2, 2]),
                _ if operand == Some(part) => {
                    let left = [0, 1].map(|n| if taken[n] { 0 } else { lets[n] });
                    (lambda, left)
                }
                _ => (lambda, lets),
            };
            self.node(id, nodes, part, lambda, lets);
        }
    }

    fn throws(&self, body: &Body, node: Node) -> Option<usize> {
        let program = self.calls.program();
        let thrown = match node {
            Node::Expr(id) => match body.expr(id).kind {
                ExprKind::Throw(thrown) => thrown,
                _ => return None,
            },
            Node::Stmt(id) => match &body.stmt(id).kind {
                StmtKind::Require { otherwise, .. } => match otherwise {
                    Otherwise::Error(thrown) => *thrown,
                    Otherwise::Bare => return self.errors[1].map(|_| 1),
                    Otherwise::Message(_) => return None,
                },
                _ => return None,
            },
            Node::Pat(_) | Node::Lambda(_) => return None,
        };
        let thrown = match body.expr(thrown).kind {
            ExprKind::Convert {
                operand,
                conversion: Conversion::ToError,
            } => operand,
            _ => thrown,
        };
        let types = &program.types;
        match types.kind(types.base(body.expr(thrown).ty)) {
            TyKind::Declared(def, _) => self.errors.iter().position(|&error| error == Some(def)),
            _ => None,
        }
    }

    /// What a node calls, runs and reads.
    fn follow(&mut self, to: &What, follow: &Follow, lets: Levels, spot: Spot) {
        let program = self.calls.program();
        let types = &program.types;
        let (to, lets) = match (follow.makes_a_stream, spot.2) {
            (true, Node::Expr(made)) => {
                let made = What::Stream(spot.0, made);
                self.meet(made.clone());
                (made, [2, 2])
            }
            _ => (to.clone(), lets),
        };
        for &function in &follow.runs {
            self.runs(&to, function, None, lets, spot);
            for (n, given) in function_params(types, function.ty) {
                if let Some(given) = type_id(program, given)
                    && let Some((gate, own)) = self.gate(function, n)
                {
                    let lets = least(lets, own);
                    let given = Function::untyped(Stands::Some(given));
                    self.runs(&to, given, gate, lets, spot);
                }
            }
        }
        for &stream in &follow.reads {
            self.runs(&to, Function::untyped(stream), None, lets, spot);
        }
        let Some(mut callee) = follow.callee else {
            return;
        };
        let mut with = None;
        if !follow.left_out.is_empty() {
            let function = match callee.what {
                Stands::Unit(Unit::Body(id)) if !answers_for_itself(program, id) => Some(id),
                _ => None,
            };
            with = Some(What::With(function, follow.left_out.clone()));
            callee.what = Stands::Nothing;
        }
        self.runs(&to, callee, None, lets, spot);
        if let Some(with) = &with {
            let way = Way {
                from: Source::What(with.clone()),
                gate: None,
                lets,
                spot: Some(spot),
                own: Own::Bound,
            };
            self.add(&to, way);
        }
        for &(n, given) in &follow.given {
            let gate = match &with {
                Some(with) => Some((Some((with.clone(), Some(ParamOf::Own(n)))), [2, 2])),
                None => self.gate(callee, n),
            };
            if let Some((gate, own)) = gate {
                self.runs(&to, given, gate, least(lets, own), spot);
            }
        }
    }

    /// The place that says how far a parameter is let out, and how sure it is that
    /// this is the function.
    fn gate(&self, function: Function, n: u32) -> Option<(Option<(What, Member)>, Levels)> {
        let program = self.calls.program();
        let own = Some(ParamOf::Own(n));
        match function.what {
            Stands::Unit(Unit::Body(id)) if answers_for_itself(program, id) => None,
            Stands::Unit(Unit::Lambda(id, lambda)) => {
                let what = What::Unit(Unit::Lambda(id, lambda));
                Some((Some((what, Some(ParamOf::Lambda(lambda, n)))), [2, 2]))
            }
            Stands::Unit(unit) => Some((Some((What::Unit(unit), own)), [2, 2])),
            Stands::Param(_) | Stands::Some(_) => {
                let ty = type_id(program, function.ty)?;
                Some((Some((What::Value(ty), own)), [1, 1]))
            }
            Stands::Entry(entry) => is_run_by(program, entry, n).then_some((None, [2, 2])),
            Stands::Stream(..) | Stands::Nothing => None,
        }
    }

    fn runs(
        &mut self,
        to: &What,
        what: Function,
        gate: Option<(What, Member)>,
        lets: Levels,
        spot: Spot,
    ) {
        let program = self.calls.program();
        let (from, own) = match what.what {
            Stands::Unit(Unit::Body(id)) if answers_for_itself(program, id) => return,
            Stands::Unit(unit) => (Source::What(What::Unit(unit)), [2, 2]),
            Stands::Param(param) => (Source::Member(Some(param)), [2, 2]),
            Stands::Stream(body, made) => (Source::What(What::Stream(body, made)), [1, 1]),
            Stands::Some(ty) => (Source::What(What::Value(ty)), [1, 1]),
            Stands::Entry(entry) => {
                for read in read_by(program, entry, what.ty) {
                    let read = Function::untyped(Stands::Some(read));
                    self.runs(to, read, gate.clone(), lets, spot);
                }
                return;
            }
            Stands::Nothing => return,
        };
        let way = Way {
            from,
            gate,
            lets: least(lets, own),
            spot: Some(spot),
            own: Own::Bound,
        };
        self.add(to, way);
    }

    // ── What comes of it ───────────────────────────────────────────────────

    fn level(&self, what: &What, member: Member) -> Levels {
        let known = self.out.get(&(what.clone(), member));
        known.copied().unwrap_or_default()
    }

    /// All that comes along a way.
    fn along(&self, way: &Way) -> Vec<Found> {
        let gate = way.gate.as_ref();
        let through = gate.map_or([2, 2], |(what, member)| self.level(what, *member));
        let through = least(through, way.lets);
        let mut found = Vec::new();
        let from = match &way.from {
            Source::Member(member) => {
                return vec![(*member, through, gate.cloned().into_iter().collect())];
            }
            Source::What(from) => from,
        };
        let facts = self.out.range((from.clone(), None)..);
        for ((what, member), &levels) in facts.take_while(|((what, _), _)| what == from) {
            let is_own = match (from, member) {
                (_, None) => false,
                (What::Unit(Unit::Lambda(_, own)), Some(param)) => {
                    matches!(param, ParamOf::Lambda(lambda, _) if lambda == own)
                }
                (What::Stream(..), Some(_)) => false,
                (_, Some(param)) => matches!(param, ParamOf::Own(_)),
            };
            let becomes = match (member, way.own) {
                (None, _) => None,
                (Some(ParamOf::Own(n) | ParamOf::Lambda(_, n)), Own::Listed) if is_own => {
                    Some(ParamOf::Own(*n))
                }
                // What is around a value is taken by its type.
                (Some(_), Own::Listed) => continue,
                (Some(_), Own::Bound) if is_own => continue,
                (Some(param), _) => Some(*param),
            };
            let reasons = gate.cloned().into_iter();
            let reasons = reasons.chain([(what.clone(), *member)]);
            found.push((becomes, least(levels, through), reasons.collect()));
        }
        found
    }

    fn repeat(&mut self) {
        loop {
            let mut news = Vec::new();
            let mut around = Vec::new();
            for (to, ways) in &self.units {
                for way in ways {
                    for (member, levels, _) in self.along(way) {
                        let old = self.level(to, member);
                        let new = [0, 1].map(|n| old[n].max(levels[n]));
                        if new != old {
                            news.push(((to.clone(), member), levels));
                        }
                    }
                    if way.own == Own::Listed
                        && let Source::What(from) = &way.from
                    {
                        around.extend(self.captured(to, from));
                    }
                }
            }
            if news.is_empty() && around.is_empty() {
                return;
            }
            for (fact, levels) in news {
                let own = self.out.entry(fact).or_default();
                *own = [0, 1].map(|n| own[n].max(levels[n]));
            }
            for (to, way) in around {
                self.add(&to, way);
            }
        }
    }

    /// The ways for the parameters around a value that it lets out, if they are
    /// not there yet.
    fn captured(&self, to: &What, from: &What) -> Vec<(What, Way)> {
        let (What::Unit(Unit::Lambda(id, _)) | What::Stream(id, _)) = from else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for (what, member) in self.out.keys().filter(|(what, _)| what == from) {
            let Some(param) = member else { continue };
            if let (What::Unit(Unit::Lambda(_, own)), ParamOf::Lambda(lambda, _)) = (what, param)
                && own == lambda
            {
                continue;
            }
            let gate = (from.clone(), Some(*param));
            let has = |way: &Way| way.gate.as_ref() == Some(&gate);
            if self.units[to].iter().any(has) {
                continue;
            }
            if let Some(ty) = type_of_param(self.calls.program(), *id, *param) {
                let way = Way {
                    from: Source::What(What::Value(ty)),
                    gate: Some(gate),
                    lets: [1, 1],
                    spot: None,
                    own: Own::Bound,
                };
                found.push((to.clone(), way));
            }
        }
        found
    }

    fn look_for_doubts(&mut self) {
        loop {
            let mut news = Vec::new();
            for (to, ways) in &self.units {
                for way in ways {
                    for (member, levels, reasons) in self.along(way) {
                        for error in 0..2 {
                            if levels[error] == 0 || self.level(to, member)[error] == 2 {
                                continue;
                            }
                            let own = way.spot.map(|spot| (0, spot));
                            let found = match way.lets[error] {
                                1 => own,
                                _ => {
                                    let known = reasons.iter().filter_map(|(what, member)| {
                                        self.doubts.get(&(what.clone(), *member, error))
                                    });
                                    known.min().map(|&(far, spot)| (far + 1, spot))
                                }
                            };
                            let fact = (to.clone(), member, error);
                            if let Some(found) = found
                                && self.doubts.get(&fact).is_none_or(|old| found < *old)
                            {
                                news.push((fact, found));
                            }
                        }
                    }
                }
            }
            if news.is_empty() {
                return;
            }
            for (fact, found) in news {
                let own = self.doubts.entry(fact).or_insert(found);
                *own = found.min(*own);
            }
        }
    }
}

/// Whether a `catch` takes this error.
fn takes(body: &Body, handler: &Handler, error: DefId) -> bool {
    let is_name = |pat: PatId| matches!(body.pat(pat).kind, PatKind::Bind(_) | PatKind::Wildcard);
    match handler {
        Handler::All { .. } => true,
        Handler::Arms(arms) => arms.iter().any(|arm| {
            arm.guard.is_none()
                && (is_name(arm.pat)
                    || matches!(&body.pat(arm.pat).kind,
                        PatKind::ErrorType { error: named, fields, .. }
                            if *named == error && fields.iter().all(|field| is_name(field.pat))))
        }),
    }
}

fn type_id(program: &Program, ty: crate::ty::Ty) -> Option<TypeId> {
    let what = Stands::Nothing;
    Function { what, ty }.type_id(&program.types)
}

fn answers_for_itself(program: &Program, id: BodyId) -> bool {
    let body = program.body(id);
    body.kind == BodyKind::Context || is_of_library(program, body.owner)
}

fn is_of_library(program: &Program, owner: BodyOwner) -> bool {
    let mut def = match owner {
        BodyOwner::Def(def) => def,
        BodyOwner::Site(site) => program.sites()[site].owner,
        BodyOwner::EntryDefault { .. } => return true,
    };
    loop {
        match program.def(def).parent {
            Parent::Def(parent) => def = parent,
            Parent::Module(_) => return false,
            Parent::Library(_) => return true,
        }
    }
}

/// Checks what [`Refusals`] says of each body of a program against the rules, and
/// that it says the same in whatever order it is asked. Who refuses for sure has
/// the error in its set, too.
#[track_caller]
pub(super) fn agree(calls: &Calls<'_>) -> BTreeMap<BodyId, Refusal> {
    let ids: Vec<BodyId> = calls.program().bodies().ids().collect();
    let rules = Rules::of(calls);
    let (mut one, mut other) = (Refusals::new(calls), Refusals::new(calls));
    let backwards: BTreeMap<BodyId, Refusal> =
        ids.iter().rev().map(|&id| (id, other.of(id))).collect();
    let sets = infer(calls, &Order::of(calls)).bodies;
    let mut all = BTreeMap::new();
    for id in ids {
        let owner = calls.program().body(id).owner;
        let found = one.of(id);
        assert_eq!(found, rules.answer(id), "{id:?} of {owner:?}, by the rules");
        assert_eq!(found, backwards[&id], "{id:?} of {owner:?}, asked later");
        let alone = Refusals::new(calls).of(id);
        assert_eq!(found, alone, "{id:?} of {owner:?}, asked alone");
        assert_eq!(found, one.of(id), "{id:?} of {owner:?}, asked again");
        if found == Refusal::Can {
            let (_, set) = sets
                .iter()
                .find(|(other, _)| *other == id)
                .expect("it has a set");
            let mut errors = rules.errors.iter().flatten();
            assert!(
                errors.any(|&error| can_contain(set, error)),
                "{id:?} of {owner:?}"
            );
        }
        all.insert(id, found);
    }
    all
}

/// The type of a parameter of a body or of a lambda in it, by which its values are
/// listed. `None` if it was refused.
fn type_of_param(program: &Program, id: BodyId, param: ParamOf) -> Option<TypeId> {
    let body = program.body(id);
    let local = match param {
        ParamOf::Own(n) => body.params.iter().copied().find(|&local| {
            matches!(body.local(local).origin,
                LocalOrigin::Param(own) | LocalOrigin::Earlier(own) if own == n)
        }),
        ParamOf::Lambda(lambda, n) => {
            let params = body.lambdas().get(lambda).map(|lambda| &lambda.params);
            params.and_then(|params| params.get(n as usize)).copied()
        }
    };
    let value = Function {
        what: Stands::Param(param),
        ty: body.local(local?).ty,
    };
    value.type_id(&program.types)
}
