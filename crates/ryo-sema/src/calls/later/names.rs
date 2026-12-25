//! What the names in a body stand for, and which expressions need a row.
//!
//! Both are found in one walk over the body, in which everything that a name
//! stands for comes before the uses of the name.

use super::is_query;
use crate::calls::Place;
use crate::hir::{
    self, ArgParam, ArgValue, Body, Call, Callee, ContextRef, ExprId, ExprKind, LambdaId, LocalId,
    NameRef, Node, Over, PatId, PatKind, PlaceRoot, StepKind, StmtKind, WalkEvent,
};
use crate::ty::{Ty, TyKind, Types};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::Symbol;

/// Something that has a value which may be a query, or may hold one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Holder {
    Expr(ExprId),
    Local(LocalId),
    /// A context, as far as this body sets it.
    Context(ContextRef),
    /// What this lambda is given by whoever calls it without its name being
    /// there: what one of these [has](Names::given).
    Given(LambdaId),
    /// What this call gives to a function that it has got: one of its other
    /// arguments, what that function has yielded before, or something that
    /// the callee makes.
    Handed(ExprId),
    /// What a function is given of which it is not known who calls it: what
    /// any of the [`open_calls`](Names::open_calls) hands on.
    Anything,
}

/// How a name gets its value from a holder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum By {
    /// It is the value, or an element of it, or has it for an element.
    Itself,
    /// It is what this field has.
    Out(Symbol),
    /// The value was put into this field of it.
    Into(Symbol),
}

/// One of the values that a name has at one time or another.
#[derive(Debug, Clone, Copy)]
pub(super) struct Source {
    pub(super) from: Holder,
    pub(super) by: By,
}

pub(super) struct Names<'b> {
    body: &'b Body,
    types: &'b Types,
    /// A name that is missing here gets its value from outside of the body, or
    /// has one that holds no query: a parameter of the body itself, a row, an
    /// error, a number.
    sources: FxHashMap<LocalId, Vec<Source>>,
    /// What each context is set to in this body.
    contexts: FxHashMap<ContextRef, Vec<ExprId>>,
    /// What a lambda is given may come from any of these. It is kept once for
    /// all its parameters, of which there may be many.
    given: FxHashMap<LambdaId, FxHashSet<Holder>>,
    /// The lambdas that the name of a `let` stands for.
    lambdas: FxHashMap<LocalId, LambdaId>,
    /// The calls of which it is not known what they run: a function value is
    /// called, or given to somebody, and no lambda is known to be it.
    pub(super) open_calls: Vec<ExprId>,
    /// The expressions that cannot be evaluated without a row of the statement
    /// around them. Of the rows that each needs, the outermost: how many
    /// statements are around it.
    needs_row: FxHashMap<ExprId, usize>,
}

impl<'b> Names<'b> {
    pub(super) fn of(
        body: &'b Body,
        types: &'b Types,
        places: &FxHashMap<LambdaId, Place>,
        has_function: &mut dyn FnMut(Ty) -> bool,
    ) -> Names<'b> {
        let mut walk = Walk {
            names: Names {
                body,
                types,
                sources: FxHashMap::default(),
                contexts: FxHashMap::default(),
                given: FxHashMap::default(),
                lambdas: FxHashMap::default(),
                open_calls: Vec::new(),
                needs_row: FxHashMap::default(),
            },
            has_function,
            settled: FxHashSet::default(),
            takers: FxHashMap::default(),
            from_contexts: Vec::new(),
            depth: 0,
            rows: FxHashMap::default(),
            needs: Vec::new(),
        };
        for event in body.walk() {
            match event {
                WalkEvent::Enter(node) => walk.enter(node, places),
                WalkEvent::Leave(node) => walk.leave(node, places),
            }
        }
        let Walk {
            mut names,
            from_contexts,
            ..
        } = walk;
        for (call, context) in from_contexts {
            if names.contexts.contains_key(&context) {
                names.open_calls.push(call);
            }
        }
        names
    }

    pub(super) fn sources(&self, local: LocalId) -> &[Source] {
        self.sources.get(&local).map_or(&[], Vec::as_slice)
    }

    pub(super) fn context(&self, context: ContextRef) -> &[ExprId] {
        self.contexts.get(&context).map_or(&[], Vec::as_slice)
    }

    pub(super) fn given(&self, lambda: LambdaId) -> impl Iterator<Item = Holder> {
        self.given.get(&lambda).into_iter().flatten().copied()
    }

    /// Whether the expression cannot be evaluated without a row of the
    /// statement around it (§18.3(3)). Such a row that only something inside of
    /// the expression has does not count: a query with a condition of its own
    /// is run by itself.
    pub(super) fn needs_row(&self, expr: ExprId) -> bool {
        self.needs_row.contains_key(&expr)
    }

    /// The lambda that the value is, if it stands there or a `let` has given it
    /// this name.
    pub(super) fn lambda(&self, value: ExprId) -> Option<LambdaId> {
        match &self.body.expr(behind(self.body, value)).kind {
            ExprKind::Lambda(lambda) => Some(*lambda),
            ExprKind::Local(local) => self.lambdas.get(local).copied(),
            _ => None,
        }
    }

    fn add(&mut self, local: LocalId, from: Holder, by: By) {
        self.sources
            .entry(local)
            .or_default()
            .push(Source { from, by });
    }

    /// The names in a pattern for the value. Of fields in fields only the
    /// outermost counts.
    fn pattern(&mut self, pat: PatId, value: ExprId) {
        let from = Holder::Expr(value);
        let mut open = vec![(pat, By::Itself)];
        while let Some((pat, by)) = open.pop() {
            match &self.body.pat(pat).kind {
                PatKind::Bind(local) => self.add(*local, from, by),
                PatKind::Case { fields, .. }
                | PatKind::ErrorType { fields, .. }
                | PatKind::Record(fields) => open.extend(fields.iter().map(|field| {
                    let by = match by {
                        By::Itself => By::Out(field.name.symbol),
                        by => by,
                    };
                    (field.pat, by)
                })),
                PatKind::List { items, rest } => {
                    open.extend(items.iter().map(|&item| (item, by)));
                    if let Some(local) = rest.and_then(|rest| rest.local) {
                        self.add(local, from, by);
                    }
                }
                PatKind::Or(pats) => open.extend(pats.iter().map(|&pat| (pat, by))),
                PatKind::Wildcard
                | PatKind::Literal(_)
                | PatKind::Range { .. }
                | PatKind::Error(_) => {}
            }
        }
    }

    /// A value that is put into a place.
    fn put(&mut self, place: &hir::Place, value: ExprId) {
        if let PlaceRoot::Local(local) = place.root {
            let by = field_of(place).map_or(By::Itself, By::Into);
            self.add(local, Holder::Expr(value), by);
        }
    }
}

/// The outermost field that a place is in.
pub(super) fn field_of(place: &hir::Place) -> Option<Symbol> {
    place.steps.iter().find_map(|step| match step.kind {
        StepKind::Field(name) => Some(name),
        StepKind::Index(_) | StepKind::Error(_) => None,
    })
}

/// The value behind the conversions around it.
pub(super) fn behind(body: &Body, mut id: ExprId) -> ExprId {
    while let ExprKind::Convert { operand, .. } | ExprKind::Narrow(operand) = &body.expr(id).kind {
        id = *operand;
    }
    id
}

pub(super) const fn is_constructor(callee: &Callee) -> bool {
    matches!(
        callee,
        Callee::Record(_) | Callee::Error(_) | Callee::Case(_)
    )
}

struct Walk<'b, 'f> {
    names: Names<'b>,
    /// Whether a function can be in a value of this type, or be the value.
    has_function: &'f mut dyn FnMut(Ty) -> bool,
    /// The uses of a function that say who calls it: it is called there, or
    /// gets a name by which it is called, or only the callee has it.
    settled: FxHashSet<ExprId>,
    /// For the types of arguments, whether such a value may be a function that
    /// gets another one.
    takers: FxHashMap<Ty, bool>,
    /// The calls that give somebody a function which a context has. That may be
    /// a lambda if the body sets the context, be it further down.
    from_contexts: Vec<(ExprId, ContextRef)>,
    /// How many statements are around the node.
    depth: usize,
    /// The names of rows, each with the depth of its statement.
    rows: FxHashMap<LocalId, usize>,
    /// Of each node around this one, and of this one, the outermost row that is
    /// needed in it so far.
    needs: Vec<Option<usize>>,
}

/// The smaller one, where nothing is larger than any number.
fn outermost(one: Option<usize>, other: Option<usize>) -> Option<usize> {
    one.into_iter().chain(other).min()
}

impl Walk<'_, '_> {
    fn enter(&mut self, node: Node, places: &FxHashMap<LambdaId, Place>) {
        self.needs.push(None);
        let body = self.names.body;
        match node {
            Node::Expr(id) => self.expr(id),
            Node::Stmt(id) => self.stmt(&body.stmt(id).kind),
            Node::Lambda(lambda) if places.get(&lambda) == Some(&Place::Statement) => {
                self.depth += 1;
                let params = body.lambda(lambda).params.iter();
                self.rows.extend(params.map(|&row| (row, self.depth)));
            }
            Node::Lambda(_) | Node::Pat(_) => {}
        }
    }

    fn leave(&mut self, node: Node, places: &FxHashMap<LambdaId, Place>) {
        let mut need = self.needs.pop().flatten();
        let is_statement = match node {
            Node::Expr(id) => match &self.names.body.expr(id).kind {
                ExprKind::Local(local) => {
                    need = self.row_of(*local);
                    false
                }
                ExprKind::Project { subject, .. } => self.is_query(*subject),
                _ => false,
            },
            Node::Lambda(lambda) => places.get(&lambda) == Some(&Place::Statement),
            Node::Stmt(_) | Node::Pat(_) => false,
        };
        if is_statement {
            need = need.filter(|&row| row < self.depth);
            self.depth -= 1;
        }
        if let (Node::Expr(id), Some(row)) = (node, need) {
            self.names.needs_row.insert(id, row);
        }
        if let Some(around) = self.needs.last_mut() {
            *around = outermost(*around, need);
        }
    }

    /// The row that is needed for the value of a name: the name is the row, or
    /// stands for one value that needs it. In a statement nothing else gives a
    /// name (§18.4(2)).
    fn row_of(&self, local: LocalId) -> Option<usize> {
        let own = self.rows.get(&local).copied();
        own.or_else(|| match self.names.sources(local) {
            [
                Source {
                    from: Holder::Expr(value),
                    ..
                },
            ] => self.names.needs_row.get(value).copied(),
            _ => None,
        })
    }

    fn is_query(&self, id: ExprId) -> bool {
        is_query(self.names.types, self.names.body.expr(id).ty)
    }

    fn stmt(&mut self, kind: &StmtKind) {
        let names = &mut self.names;
        match kind {
            StmtKind::Let { pat, value, .. } => {
                names.pattern(*pat, *value);
                if let PatKind::Bind(local) = names.body.pat(*pat).kind
                    && let Some(lambda) = names.lambda(*value)
                {
                    names.lambdas.insert(local, lambda);
                    self.settled.insert(behind(names.body, *value));
                }
            }
            StmtKind::Var { local, value, .. } => {
                names.add(*local, Holder::Expr(*value), By::Itself);
            }
            StmtKind::Assign { place, value, .. } => names.put(place, *value),
            StmtKind::Parallel(branches) => {
                for branch in branches {
                    if let Some(pat) = branch.pat {
                        names.pattern(pat, names.body.lambda(branch.lambda).body);
                    }
                }
            }
            StmtKind::While { .. }
            | StmtKind::Return(_)
            | StmtKind::Break
            | StmtKind::Continue
            | StmtKind::Require { .. }
            | StmtKind::Defer(_)
            | StmtKind::Expr(_) => {}
        }
    }

    fn expr(&mut self, id: ExprId) {
        let names = &mut self.names;
        match &names.body.expr(id).kind {
            ExprKind::Match { subject, arms } => {
                for arm in arms {
                    names.pattern(arm.pat, *subject);
                }
            }
            ExprKind::Is { value, pat } => names.pattern(*pat, *value),
            ExprKind::For {
                over: Over::List(value) | Over::Map(value) | Over::Stream(value),
                names: own,
                ..
            } => {
                for &local in own {
                    names.add(local, Holder::Expr(*value), By::Itself);
                }
            }
            ExprKind::Safe {
                subject, receiver, ..
            } => names.add(*receiver, Holder::Expr(*subject), By::Itself),
            ExprKind::Project { subject, it, .. } => {
                if self.is_query(*subject) {
                    self.depth += 1;
                    self.rows.insert(*it, self.depth);
                } else {
                    self.names.add(*it, Holder::Expr(*subject), By::Itself);
                }
            }
            ExprKind::Lambda(lambda) => self.is_used(id, *lambda),
            ExprKind::Local(local) => {
                if let Some(&lambda) = names.lambdas.get(local) {
                    self.is_used(id, lambda);
                }
            }
            ExprKind::Call(call) => self.call(id, call, None),
            ExprKind::Update { place, call } => {
                for arg in &call.args {
                    if let ArgValue::Expr(value) = arg.value {
                        names.put(place, value);
                    }
                }
                self.call(id, call, Some(place));
            }
            _ => {}
        }
    }

    /// A use of a lambda, by which somebody may come to call it.
    fn is_used(&mut self, at: ExprId, lambda: LambdaId) {
        if !self.settled.contains(&at) {
            self.is_given(lambda, Holder::Anything);
        }
    }

    fn is_given(&mut self, lambda: LambdaId, from: Holder) {
        let names = &mut self.names;
        let given = names.given.entry(lambda).or_default();
        let is_first = given.is_empty();
        given.insert(from);
        if is_first {
            for &param in &names.body.lambda(lambda).params {
                names.add(param, Holder::Given(lambda), By::Itself);
            }
        }
    }

    /// A call, which may update a place.
    fn call(&mut self, id: ExprId, call: &Call, place: Option<&hir::Place>) {
        let mut is_open = false;
        if let Callee::Value(callee) = call.callee {
            if let Some(lambda) = self.names.lambda(callee) {
                self.settled.insert(behind(self.names.body, callee));
                for arg in &call.args {
                    let params = &self.names.body.lambda(lambda).params;
                    if let (ArgParam::Position(n), ArgValue::Expr(value)) = (arg.param, arg.value)
                        && let Some(&param) = params.get(n as usize)
                    {
                        self.names.add(param, Holder::Expr(value), By::Itself);
                    }
                }
            } else {
                is_open = true;
            }
        }
        if !is_constructor(&call.callee) {
            let has_them_alone = self.has_lambdas_alone(id, call, place);
            for arg in &call.args {
                let ArgValue::Expr(value) = arg.value else {
                    continue;
                };
                let lambda = self.names.lambda(value);
                if let ArgParam::Context(context) = arg.param {
                    self.names.contexts.entry(context).or_default().push(value);
                } else if has_them_alone && lambda.is_some() {
                    self.settled.insert(behind(self.names.body, value));
                }
                match lambda {
                    Some(lambda) => self.is_given(lambda, Holder::Handed(id)),
                    None => is_open |= self.may_be_a_lambda(id, value),
                }
            }
            // Whoever is given what the place holds may call a lambda in it.
            is_open |= place.is_some_and(|place| (self.has_function)(place.ty()))
                && self.hands_functions_on(call);
        }
        if is_open {
            self.names.open_calls.push(id);
        }
    }

    /// Whether nobody in this body calls the lambdas among the arguments. Somebody
    /// may if they come out of the call again, by the result or in the place.
    /// The callee may too if it is a value, and so may an argument that it hands
    /// them to, since each of these may be a lambda that stands here.
    fn has_lambdas_alone(&mut self, id: ExprId, call: &Call, place: Option<&hir::Place>) -> bool {
        let body = self.names.body;
        let comes_back = (self.has_function)(body.expr(id).ty)
            || place.is_some_and(|place| (self.has_function)(place.ty()));
        let is_called_here =
            matches!(call.callee, Callee::Value(_)) || self.hands_functions_on(call);
        !comes_back && !is_called_here
    }

    /// Whether one of the arguments may be a function that gets another one.
    fn hands_functions_on(&mut self, call: &Call) -> bool {
        let body = self.names.body;
        call.args.iter().any(|arg| match arg.value {
            ArgValue::Expr(value) => self.may_get_a_function(body.expr(value).ty),
            ArgValue::Type(_) | ArgValue::Job { .. } => false,
        })
    }

    /// Whether a value of the type may be a function that gets another one, or
    /// have one in it.
    fn may_get_a_function(&mut self, ty: Ty) -> bool {
        if let Some(&known) = self.takers.get(&ty) {
            return known;
        }
        let types = self.names.types;
        let may_get = match types.kind(types.resolve(types.without_null(ty))) {
            TyKind::Function(params, result) => {
                let mut parts = params.iter().chain([&result]);
                parts.any(|&part| (self.has_function)(part))
            }
            _ => (self.has_function)(ty),
        };
        self.takers.insert(ty, may_get);
        may_get
    }

    /// Whether a lambda of this body may be this argument of the call, or in it.
    /// A name of the program or of the library is none. For a context that is
    /// seen at the end of the walk.
    fn may_be_a_lambda(&mut self, call: ExprId, value: ExprId) -> bool {
        let body = self.names.body;
        if !(self.has_function)(body.expr(value).ty) {
            return false;
        }
        match &body.expr(behind(body, value)).kind {
            ExprKind::Name(NameRef::Context(context)) => {
                self.from_contexts.push((call, *context));
                false
            }
            ExprKind::Name(_) => false,
            _ => true,
        }
    }
}
