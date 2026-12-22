//! What stands at a position: the question an editor asks.

use super::body::{Body, BodyOwner, Local, LocalOrigin, UseTarget};
use super::decl::{
    DefKind, HeaderPart, HeaderRef, Implementation, Mention, PartKind, RoutePath, Segment, Target,
    TypeDecl,
};
use super::node::{
    Arg, ArgParam, ArgValue, CallForm, Callee, ExprKind, FieldPat, Handler, NameRef, PatKind,
    Place, PlaceRoot, ProjectEntry, RecordEntry, StepKind, Subject,
};
use super::program::Program;
use super::walk::Node;
use super::{BodyId, ContextRef, ExprId, LocalId};
use crate::ty::{Contents, DefId, Id, Name, ParamOwner, Ty, TyKind, TypeParam, TypeRef, Via};
use ryo_base::{FileId, Span, Symbol, TextRange};
use std::cmp::Ordering;

/// What stands at a position of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found {
    /// The innermost declaration around it.
    pub def: DefId,
    /// The innermost node around it, if it is in a body; at the name of a
    /// parameter, the root of the body that has it. Of the bodies of a
    /// function with type parameters it is the first that counts.
    pub node: Option<(BodyId, Node)>,
    /// The type of the node, or the type written there.
    pub ty: Option<Ty>,
    /// What the name there stands for. A short form such as `{ name }`, in a
    /// record or a pattern, names two things at once: this is the local or
    /// whatever else gives the value, and [`short`](Found::short) the field.
    pub meaning: Option<Meaning>,
    /// The field that a short form names. Its declaration is that of a found
    /// place with this as its `meaning`.
    pub short: Option<Meaning>,
    /// The span that was found. That of a name is the name alone, without
    /// what stands before it in `a.b`.
    pub span: Span,
}

/// What a name stands for. A name has the same meaning where it is declared
/// and wherever it is used, so whoever looks for the uses of one compares
/// meanings, for a field [`Found::short`] as well; only a
/// [`Param`](Meaning::Param) of what has a body is a local where it is
/// declared.
///
/// Every name that a program chooses has a meaning, but for these: the names
/// of modules, in a `use` and before a `.`, and that of a library type before
/// one of its functions, as in `Password.hash`, which all belong to the tables
/// of name resolution; a parameter in the path of a group, which each route in
/// it declares for itself; a name in the database; and a name for which an
/// error was reported. The words of the language have none either, wherever they
/// stand: `int`, `parse` and `cases` after a type, the operations on tables and
/// queries with their labels, the names of options, and those of elements and
/// attributes, `Deferred` with its `of` and `fallback` included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Meaning {
    /// A definition or a library entry.
    Global(UseTarget),
    /// A local of the body that was found, parameters included.
    Local(LocalId),
    /// A case of an enum.
    Case {
        /// The enum.
        def: DefId,
        /// Its place among the cases.
        case: u32,
    },
    /// A field, column or relation.
    Field {
        /// The type that declares it: for one that a `...T` brings in, `T`.
        /// `None` if its type is written in place.
        def: Option<DefId>,
        /// For a field of a case, the place of the case: two cases may have a
        /// field of one name.
        case: Option<u32>,
        /// Its name.
        name: Symbol,
    },
    /// The parameter that the label of an argument names.
    Param {
        /// What has the parameter.
        of: UseTarget,
        /// Its place.
        param: u32,
    },
    /// A type parameter.
    TypeParam(TypeParam),
    /// `req`.
    Request,
}

/// Keeps the narrowest span that holds the position; of two alike, one with a
/// meaning, and else the later.
struct Narrowest<'a> {
    program: &'a Program,
    file: FileId,
    offset: u32,
    best: Option<Found>,
}

impl Narrowest<'_> {
    fn holds(&self, span: Span) -> bool {
        let (start, end) = (span.range.start(), span.range.end());
        span.file == self.file && start <= self.offset && self.offset < end
    }

    fn offer(&mut self, found: Found) {
        // The name of `a.b` stands at its end, and says nothing about `a`.
        let name = found.meaning.and_then(|it| self.program.spelled(it));
        let end = found.span.range.end();
        let start = name.and_then(|name| end.checked_sub(u32::try_from(name.len()).ok()?));
        match start {
            Some(start) if start > found.span.range.start() => {
                self.take(Found {
                    meaning: None,
                    ..found
                });
                self.take(Found {
                    span: Span::new(found.span.file, TextRange::new(start, end)),
                    ..found
                });
            }
            _ => self.take(found),
        }
    }

    fn take(&mut self, mut found: Found) {
        // The field of a short form is offered before its value.
        if let Some(best) = self.best
            && best.span == found.span
        {
            found.short = match best.meaning {
                Some(Meaning::Field { .. }) if found.meaning != best.meaning => best.meaning,
                _ => best.short,
            };
        }
        let width = |found: &Found| found.span.range.len();
        let wins = |best: Found| match width(&found).cmp(&width(&best)) {
            Ordering::Less => true,
            // An attribute without a value is a label and a `true` at once.
            Ordering::Equal => found.meaning.is_some() || best.meaning.is_none(),
            Ordering::Greater => false,
        };
        if self.holds(found.span) && self.best.is_none_or(wins) {
            self.best = Some(found);
        }
    }

    fn name(&mut self, found: Found, name: Name, meaning: Option<Meaning>) {
        self.offer(Found {
            meaning,
            span: name.span,
            ty: None,
            ..found
        });
    }

    /// A written type as a whole. The names in it are offered apart: that of
    /// what is around another one says nothing about it.
    fn type_ref(&mut self, found: Found, ty: TypeRef) {
        self.offer(Found {
            meaning: None,
            span: ty.span,
            ty: Some(ty.ty),
            ..found
        });
    }

    fn header_ref(&mut self, found: Found, name: &HeaderRef) {
        let meaning = match name.target {
            Target::Def(def) => Some(Meaning::Global(UseTarget::Def(def))),
            Target::Entry(entry) => Some(Meaning::Global(UseTarget::Entry(entry))),
            Target::Error => None,
        };
        self.name(found, name.name, meaning);
    }
}

/// Whether an expression is a local that nobody wrote: the receiver of a `?.`,
/// which has the span of the value before it, or the `it` of a short form such
/// as `title` in `x.{ title }`, whose span is that of the whole short form.
fn is_left_out(body: &Body, expr: ExprId, ancestors: &[Node]) -> bool {
    let ExprKind::Local(local) = body.exprs[expr].kind else {
        return false;
    };
    let mut around = ancestors.iter().rev().map_while(|&node| match node {
        Node::Expr(around) => Some(&body.exprs[around]),
        _ => None,
    });
    match body.locals[local].origin {
        LocalOrigin::Receiver => true,
        LocalOrigin::It(_) => around
            .find(|expr| !matches!(expr.kind, ExprKind::Convert { .. } | ExprKind::Narrow(_)))
            .is_some_and(|around| around.span == body.exprs[expr].span),
        _ => false,
    }
}

impl Program {
    /// What stands at the byte `offset` of `file`: the innermost declaration,
    /// node, type and name. `None` between declarations, and in what the
    /// library's files say of an entry, which is no definition.
    #[must_use]
    pub fn at(&self, file: FileId, offset: u32) -> Option<Found> {
        let mut search = Narrowest {
            program: self,
            file,
            offset,
            best: None,
        };
        for (id, def) in self.defs.iter() {
            if !search.holds(def.span) {
                continue;
            }
            let found = Found {
                def: id,
                node: None,
                ty: None,
                meaning: None,
                short: None,
                span: def.span,
            };
            search.offer(found);
            if let Some(name) = def.name {
                let own = Some(Meaning::Global(UseTarget::Def(id)));
                search.name(found, name, own);
            }
            self.header_at(found, &def.kind, &def.mentions, &mut search);
        }
        let around = search.best?;
        let mut last = None;
        for (id, body) in self.bodies.iter() {
            // The bodies of one function follow each other.
            if last.replace(body.owner) == Some(body.owner) {
                continue;
            }
            let node = Some((id, Node::Expr(body.root)));
            let found = Found {
                node,
                ty: None,
                meaning: None,
                ..around
            };
            // A body made for a named handler has that function's parameters.
            if body.owner == BodyOwner::Def(around.def) {
                for &param in &body.params {
                    self.local_at(found, body, param, &mut search);
                }
                if let DefKind::Route(route) = &self.defs[around.def].kind {
                    let named = |name| {
                        let of = |param: &&LocalId| body.locals[**param].name == name;
                        let &param = body.params.iter().find(of)?;
                        Some((body.locals[param].ty, Meaning::Local(param)))
                    };
                    self.path_at(found, &route.path, named, &mut search);
                }
            }
            // The body made for a named handler stands at that name.
            let named = |best: Found| best.meaning.is_some() && best.span == body.span;
            if search.holds(body.span) && !search.best.is_some_and(named) {
                self.body_at(found, id, body, &mut search);
            }
        }
        // The declaration is the innermost one, whatever was found in it.
        search.best.map(|found| Found {
            def: around.def,
            ..found
        })
    }

    /// The name that a use of this is written with; `None` where nothing can
    /// stand before it.
    fn spelled(&self, meaning: Meaning) -> Option<&str> {
        let symbol = match meaning {
            Meaning::Global(UseTarget::Def(def)) => self.defs.get(def)?.name?.symbol,
            Meaning::Global(UseTarget::Entry(entry)) => entry.name,
            Meaning::Case { def, case } => match self.types.contents(def)? {
                Contents::Enum(cases) => cases.get(case as usize)?.name,
                _ => return None,
            },
            Meaning::Field { name, .. } => name,
            Meaning::Local(_)
            | Meaning::Param { .. }
            | Meaning::TypeParam(_)
            | Meaning::Request => return None,
        };
        // The name of an entry such as `auth.sign` has its path in it.
        self.types.text(symbol).rsplit('.').next()
    }

    /// The declaration that a type names.
    fn named_by(&self, ty: Ty) -> Option<Meaning> {
        match self.types.kind(ty) {
            TyKind::Declared(def, _) => Some(Meaning::Global(UseTarget::Def(def))),
            TyKind::Param(param) => Some(Meaning::TypeParam(param)),
            _ => None,
        }
    }

    /// The declaration behind a type that may be nullable, refined or an
    /// alias.
    fn declared_by(&self, ty: Ty) -> Option<DefId> {
        let mut ty = self.types.resolve(self.types.without_null(ty));
        loop {
            match self.types.kind(ty) {
                TyKind::Refined(base, _) => ty = self.types.resolve(base),
                TyKind::Declared(def, _) => return Some(def),
                _ => return None,
            }
        }
    }

    /// The names in a written type. The node around one is that of the type.
    fn mentions(&self, found: Found, names: &[Mention], search: &mut Narrowest<'_>) {
        for name in names {
            let (span, ty, meaning) = match *name {
                Mention::Type(TypeRef { ty, span }) => (span, Some(ty), self.named_by(ty)),
                Mention::Field { of, name } => {
                    (name.span, None, Some(self.field_of(of, name.symbol)))
                }
                Mention::Client { def, span } => {
                    (span, None, Some(Meaning::Global(UseTarget::Def(def))))
                }
            };
            if search.holds(span) {
                let around = search.best.unwrap_or(found);
                search.offer(Found {
                    ty,
                    meaning,
                    short: None,
                    span,
                    ..around
                });
            }
        }
    }

    /// The parameters that a path names, each with what `named` says of it,
    /// and the fields by which rows are found.
    fn path_at(
        &self,
        found: Found,
        path: &RoutePath,
        named: impl Fn(Symbol) -> Option<(Ty, Meaning)>,
        search: &mut Narrowest<'_>,
    ) {
        for segment in &path.segments {
            let (name, field) = match *segment {
                Segment::Literal { .. } => continue,
                Segment::Param { name, field } => (name, field),
                Segment::Rest(name) => (name, None),
            };
            let Some((ty, meaning)) = named(name.symbol) else {
                continue;
            };
            search.offer(Found {
                ty: Some(ty),
                meaning: Some(meaning),
                span: name.span,
                ..found
            });
            if let Some(field) = field {
                search.name(found, field, Some(self.field_of(ty, field.symbol)));
            }
        }
    }

    fn case_of(&self, ty: Ty, case: u32) -> Option<Meaning> {
        self.declared_by(ty).map(|def| Meaning::Case { def, case })
    }

    /// The parts of the declaration of a type.
    fn parts_of(&self, def: DefId) -> &[HeaderPart] {
        match self.defs.get(def).map(|def| &def.kind) {
            Some(
                DefKind::Type(decl)
                | DefKind::Enum(decl)
                | DefKind::Error(decl)
                | DefKind::Table(decl)
                | DefKind::Opaque(decl),
            ) => &decl.parts,
            _ => &[],
        }
    }

    /// The part that declares a field, and the type it is in: `def` itself,
    /// or one whose fields a `...T` brings in.
    fn field_part(
        &self,
        def: DefId,
        case: Option<u32>,
        name: Symbol,
    ) -> Option<(DefId, &HeaderPart)> {
        let is_field = |part: &&HeaderPart| {
            let of_case = match part.kind {
                PartKind::Field(of) => of == case,
                PartKind::Column | PartKind::ToMany => case.is_none(),
                _ => false,
            };
            of_case && part.name.is_some_and(|own| own.symbol == name)
        };
        let mut open = vec![def];
        let mut seen = 0;
        while let Some(&def) = open.get(seen) {
            seen += 1;
            let parts = self.parts_of(def);
            if let Some(part) = parts.iter().find(is_field) {
                return Some((def, part));
            }
            let spread = parts.iter().filter(|part| part.kind == PartKind::Spread);
            for other in spread.filter_map(|part| self.declared_by(part.ty?.ty)) {
                if !open.contains(&other) {
                    open.push(other);
                }
            }
        }
        None
    }

    fn field_in(&self, def: DefId, case: Option<u32>, name: Symbol) -> Meaning {
        let declared = self.field_part(def, case, name).map(|(def, _)| def);
        Meaning::Field {
            def: Some(declared.unwrap_or(def)),
            case,
            name,
        }
    }

    /// What the name in the part at `n` of the declaration of a type stands
    /// for.
    fn part_meaning(&self, def: DefId, parts: &[HeaderPart], n: usize) -> Option<Meaning> {
        let part = &parts[n];
        let name = part.name?.symbol;
        let place = || {
            let before = parts[..n].iter().filter(|other| other.kind == part.kind);
            u32::try_from(before.count()).ok()
        };
        match part.kind {
            PartKind::TypeParam => Some(Meaning::TypeParam(TypeParam {
                owner: ParamOwner::Def(def),
                index: place()?,
                name,
            })),
            PartKind::Case => Some(Meaning::Case {
                def,
                case: place()?,
            }),
            PartKind::Field(case) => Some(Meaning::Field {
                def: Some(def),
                case,
                name,
            }),
            PartKind::Column | PartKind::ToMany | PartKind::KeyColumn => {
                Some(self.field_in(def, None, name))
            }
            PartKind::Via => {
                // It belongs to the relation before it.
                let relation = parts[..n].iter().rfind(|p| p.kind == PartKind::ToMany)?;
                let many = self.types.table(def)?.to_many(relation.name?.symbol)?;
                Some(match many.via {
                    Via::Field(field) => self.field_in(many.target, None, field),
                    Via::Table { table, .. } => Meaning::Global(UseTarget::Def(table)),
                })
            }
            PartKind::Alias
            | PartKind::Spread
            | PartKind::Invariant
            | PartKind::Status
            | PartKind::Index
            | PartKind::Unique
            | PartKind::Policy(_)
            | PartKind::StoredName => None,
        }
    }

    fn header_at(
        &self,
        found: Found,
        kind: &DefKind,
        names: &[Mention],
        search: &mut Narrowest<'_>,
    ) {
        if let Some(signature) = kind.signature() {
            for (index, param) in (0..).zip(&signature.type_params) {
                let own = Meaning::TypeParam(TypeParam {
                    owner: ParamOwner::Def(found.def),
                    index,
                    name: param.name.symbol,
                });
                search.name(found, param.name, Some(own));
            }
            for (n, param) in (0..).zip(&signature.params) {
                // Where there is a body, its local is offered later.
                search.offer(Found {
                    ty: param.ty(),
                    meaning: Some(Meaning::Param {
                        of: UseTarget::Def(found.def),
                        param: n,
                    }),
                    span: param.name.span,
                    ..found
                });
                if let Some(ty) = param.ty() {
                    search.type_ref(
                        found,
                        TypeRef {
                            ty,
                            span: param.type_span,
                        },
                    );
                }
            }
            if let crate::ty::ResultType::Written(ty) = signature.result {
                search.type_ref(found, ty);
            }
        }
        for option in kind.options() {
            search.name(found, option.name, None);
        }
        match kind {
            DefKind::Use(decl) => {
                search.name(found, decl.path, None);
                decl.names
                    .iter()
                    .flatten()
                    .for_each(|name| search.header_ref(found, name));
            }
            DefKind::Let(decl) => {
                if let Some(ty) = decl.written {
                    search.type_ref(found, ty);
                }
            }
            DefKind::Type(TypeDecl { parts })
            | DefKind::Enum(TypeDecl { parts })
            | DefKind::Error(TypeDecl { parts })
            | DefKind::Table(TypeDecl { parts })
            | DefKind::Opaque(TypeDecl { parts }) => {
                for (n, part) in parts.iter().enumerate() {
                    search.offer(Found {
                        span: part.span,
                        ..found
                    });
                    if let Some(name) = part.name {
                        search.name(found, name, self.part_meaning(found.def, parts, n));
                    }
                    if let Some(ty) = part.ty {
                        search.type_ref(found, ty);
                    }
                }
            }
            DefKind::Route(route) => {
                for param in &route.params {
                    search.name(found, param.name, None);
                    search.type_ref(found, param.ty);
                }
                if let Some(handler) = &route.handler {
                    search.header_ref(found, handler);
                }
            }
            DefKind::Context(context) => search.type_ref(found, context.ty),
            DefKind::On(on) => {
                search.header_ref(found, &on.event);
                if let Some(param) = on.param {
                    search.name(found, param, None);
                }
                if let Some(handler) = &on.handler {
                    search.header_ref(found, handler);
                }
            }
            DefKind::ClientFn(function) => {
                let params = &function.signature.params;
                let named = |name| {
                    let n = params.iter().position(|param| param.name.symbol == name)?;
                    let meaning = Meaning::Param {
                        of: UseTarget::Def(found.def),
                        param: u32::try_from(n).ok()?,
                    };
                    Some((params[n].ty()?, meaning))
                };
                self.path_at(found, &function.path, named, search);
            }
            DefKind::Function(_)
            | DefKind::Group(_)
            | DefKind::Job(_)
            | DefKind::Client(_)
            | DefKind::Test(_) => {}
        }
        self.mentions(found, names, search);
    }

    fn body_at(&self, around: Found, id: BodyId, body: &Body, search: &mut Narrowest<'_>) {
        // Children come after what is around them, so a node wins over an
        // equal span outside of it: a conversion yields to its operand.
        let mut walk = body.walk();
        while let Some(event) = walk.next() {
            let super::WalkEvent::Enter(node) = event else {
                continue;
            };
            let found = Found {
                node: Some((id, node)),
                span: body.span_of(node),
                ..around
            };
            match node {
                Node::Expr(expr) => {
                    if is_left_out(body, expr, walk.ancestors()) {
                        continue;
                    }
                    let ty = Some(body.exprs[expr].ty);
                    let meaning = self.meaning(body, expr);
                    search.offer(Found {
                        ty,
                        meaning,
                        ..found
                    });
                    self.names_in(found, body, expr, walk.ancestors(), search);
                }
                Node::Pat(pat) => {
                    let pat = &body.pats[pat];
                    let ty = Some(pat.ty);
                    let own = |meaning| Found {
                        ty,
                        meaning,
                        ..found
                    };
                    let bound = match pat.kind {
                        PatKind::Bind(local) => Some(Meaning::Local(local)),
                        _ => None,
                    };
                    search.offer(own(bound));
                    let mut named = |meaning, name: Span, fields: &[FieldPat]| {
                        let named = own(meaning);
                        search.offer(Found {
                            span: name,
                            ..named
                        });
                        let (def, case) = match meaning {
                            Some(Meaning::Case { def, case }) => (Some(def), Some(case)),
                            Some(Meaning::Global(UseTarget::Def(def))) => (Some(def), None),
                            _ => (None, None),
                        };
                        for FieldPat { name, pat: _ } in fields {
                            let field = def.map(|def| self.field_in(def, case, name.symbol));
                            search.name(found, *name, field);
                        }
                    };
                    match &pat.kind {
                        PatKind::ErrorType {
                            error,
                            name,
                            fields,
                        } => {
                            named(Some(Meaning::Global(UseTarget::Def(*error))), *name, fields);
                        }
                        PatKind::Case { case, name, fields } => {
                            named(self.case_of(pat.ty, *case), *name, fields);
                        }
                        PatKind::Record(fields) => {
                            for FieldPat { name, pat: _ } in fields {
                                let field = self.field_of(pat.ty, name.symbol);
                                search.name(found, *name, Some(field));
                            }
                        }
                        PatKind::List { items: _, rest } => {
                            if let Some(rest) = rest.and_then(|rest| rest.local) {
                                self.local_at(found, body, rest, search);
                            }
                        }
                        PatKind::Wildcard
                        | PatKind::Bind(_)
                        | PatKind::Literal(_)
                        | PatKind::Range { .. }
                        | PatKind::Or(_)
                        | PatKind::Error(_) => {}
                    }
                }
                Node::Stmt(stmt) => {
                    search.offer(found);
                    self.stmt_at(found, body, &body.stmts[stmt].kind, search);
                }
                Node::Lambda(lambda) => {
                    search.offer(found);
                    for &param in &body.lambdas[lambda].params {
                        self.local_at(found, body, param, search);
                        let Local { ty, written, .. } = body.locals[param];
                        if let Some(span) = written {
                            search.type_ref(found, TypeRef { ty, span });
                        }
                    }
                }
            }
        }
        self.mentions(around, &body.mentions, search);
    }

    /// A local at the place where it is declared.
    fn local_at(&self, found: Found, body: &Body, local: LocalId, search: &mut Narrowest<'_>) {
        let known = &body.locals[local];
        let meaning = Some(Meaning::Local(local));
        search.offer(Found {
            ty: Some(known.ty),
            meaning,
            span: known.span,
            ..found
        });
    }

    fn stmt_at(
        &self,
        found: Found,
        body: &Body,
        kind: &super::StmtKind,
        search: &mut Narrowest<'_>,
    ) {
        match kind {
            super::StmtKind::Let { ty: Some(ty), .. } => search.type_ref(found, *ty),
            super::StmtKind::Var { local, ty, .. } => {
                self.local_at(found, body, *local, search);
                if let Some(ty) = ty {
                    search.type_ref(found, *ty);
                }
            }
            super::StmtKind::Assign { place, .. } => self.place_at(found, place, search),
            _ => {}
        }
    }

    /// The local that a place starts at, and the fields it goes to.
    fn place_at(&self, found: Found, place: &Place, search: &mut Narrowest<'_>) {
        let mut before = place.root_ty;
        if let PlaceRoot::Local(local) = place.root {
            search.offer(Found {
                ty: Some(before),
                meaning: Some(Meaning::Local(local)),
                span: place.root_span,
                ..found
            });
        }
        for step in &place.steps {
            if let StepKind::Field(name) = step.kind {
                search.offer(Found {
                    ty: Some(step.ty),
                    meaning: Some(self.field_of(before, name)),
                    span: step.span,
                    ..found
                });
            }
            before = step.ty;
        }
    }

    /// The field with this name of a value of this type, or of one that may
    /// be `null`.
    fn field_of(&self, ty: Ty, name: Symbol) -> Meaning {
        match self.declared_by(ty) {
            Some(def) => self.field_in(def, None, name),
            None => Meaning::Field {
                def: None,
                case: None,
                name,
            },
        }
    }

    /// The table whose columns a record literal gives, if it is an argument of
    /// an operation such as `insert`. Its own type is written in place, so
    /// only what is around it says what its fields are.
    fn columns_given(&self, body: &Body, ancestors: &[Node]) -> Option<DefId> {
        ancestors
            .iter()
            .rev()
            .find_map(|&node| match node {
                Node::Expr(around) => match &body.exprs[around].kind {
                    ExprKind::List(_) | ExprKind::Convert { .. } => None,
                    ExprKind::Operation { subject, .. } => Some(self.table_of(body, subject)),
                    _ => Some(None),
                },
                _ => Some(None),
            })
            .flatten()
    }

    /// The table that an operation reads or writes.
    fn table_of(&self, body: &Body, subject: &Subject) -> Option<DefId> {
        match *subject {
            Subject::Table { def, .. } => Some(def),
            Subject::Value(value) => {
                let ty = self.types.without_null(body.exprs[value].ty);
                match self.types.kind(ty) {
                    TyKind::Query(row) => self.types.row_table(row),
                    _ => self.types.row_table(ty),
                }
            }
            Subject::Markup => None,
        }
    }

    /// The names in an expression that are no nodes: of what is called, of
    /// arguments, types and jobs, and of the fields of a record literal.
    fn names_in(
        &self,
        found: Found,
        body: &Body,
        expr: ExprId,
        ancestors: &[Node],
        search: &mut Narrowest<'_>,
    ) {
        let ty = body.exprs[expr].ty;
        let args = match &body.exprs[expr].kind {
            ExprKind::Call(call) | ExprKind::Update { place: _, call } => {
                if !matches!(call.callee, Callee::Value(_)) {
                    let close = match call.form {
                        CallForm::Tag { close } => close,
                        CallForm::Plain | CallForm::Dot | CallForm::Bare => None,
                    };
                    for span in [Some(call.name), close].into_iter().flatten() {
                        search.offer(Found {
                            ty: Some(ty),
                            meaning: self.called(&call.callee, ty),
                            span,
                            ..found
                        });
                    }
                }
                if let ExprKind::Update { place, call: _ } = &body.exprs[expr].kind {
                    self.place_at(found, place, search);
                }
                for arg in &call.args {
                    if let Some(label) = arg.label {
                        search.name(found, label, self.label(&call.callee, ty, arg));
                    }
                }
                &call.args
            }
            ExprKind::Operation {
                subject,
                name,
                args,
                it: _,
            } => {
                let table = self.table_of(body, subject);
                if let Subject::Table { def, span } = *subject {
                    let meaning = Some(Meaning::Global(UseTarget::Def(def)));
                    search.offer(Found {
                        meaning,
                        span,
                        ..found
                    });
                }
                // `where(f: v)` names a column (§18.2).
                let by_column = self.types.text(name.symbol) == "where";
                for label in args.iter().filter_map(|arg| arg.label) {
                    let column = table
                        .filter(|_| by_column)
                        .map(|table| self.field_in(table, None, label.symbol));
                    let named = match subject {
                        Subject::Markup => self.passed_on(body, args, label.symbol),
                        Subject::Table { .. } | Subject::Value(_) => column,
                    };
                    search.name(found, label, named);
                }
                args
            }
            ExprKind::Record { entries, .. } => {
                let columns = self.columns_given(body, ancestors);
                for entry in entries {
                    if let RecordEntry::Field { name, value: _ } = entry {
                        let field = match columns {
                            Some(table) => self.field_in(table, None, name.symbol),
                            None => self.field_of(ty, name.symbol),
                        };
                        search.name(found, *name, Some(field));
                    }
                }
                return;
            }
            ExprKind::For { names, .. } => {
                for &local in names {
                    self.local_at(found, body, local, search);
                }
                return;
            }
            ExprKind::Catch { handler, .. } => {
                if let Handler::All {
                    error: Some(local), ..
                } = handler
                {
                    self.local_at(found, body, *local, search);
                }
                return;
            }
            ExprKind::Project { entries, .. } => {
                for entry in entries {
                    match entry {
                        ProjectEntry::Field { name, value: _ } => {
                            let field = self.field_of(ty, name.symbol);
                            search.name(found, *name, Some(field));
                        }
                        ProjectEntry::Spread(ty) => search.type_ref(found, *ty),
                    }
                }
                return;
            }
            _ => return,
        };
        for arg in args {
            match arg.value {
                ArgValue::Expr(_) => {}
                ArgValue::Type(ty) => search.type_ref(found, ty),
                ArgValue::Job { def, span } => {
                    let meaning = Some(Meaning::Global(UseTarget::Def(def)));
                    search.offer(Found {
                        meaning,
                        span,
                        ..found
                    });
                }
            }
        }
    }

    /// What the name in a call stands for.
    fn called(&self, callee: &Callee, ty: Ty) -> Option<Meaning> {
        match callee {
            Callee::Function { def, .. }
            | Callee::Job(def)
            | Callee::ClientFn(def)
            | Callee::Error(def) => Some(Meaning::Global(UseTarget::Def(*def))),
            Callee::Library { entry, .. } => Some(Meaning::Global(UseTarget::Entry(*entry))),
            Callee::Record(ty) | Callee::Parse(ty) | Callee::Cases(ty) => self.named_by(*ty),
            Callee::Case(case) => self.case_of(ty, *case),
            Callee::Value(_) | Callee::Convert => None,
        }
    }

    /// What an attribute of `Deferred` stands for that is none of its own: a
    /// parameter of the component that is given for `of` (§14.7).
    fn passed_on(&self, body: &Body, args: &[Arg], name: Symbol) -> Option<Meaning> {
        let is = |label: Option<Name>, text| {
            label.is_some_and(|label| self.types.text(label.symbol) == text)
        };
        let component = args.iter().find(|arg| is(arg.label, "of"))?;
        let ArgValue::Expr(component) = component.value else {
            return None;
        };
        let ExprKind::Name(NameRef::Function { def, .. }) = body.exprs[component].kind else {
            return None;
        };
        let params = &self.defs[def].kind.signature()?.params;
        let param = params.iter().position(|param| param.name.symbol == name)?;
        Some(Meaning::Param {
            of: UseTarget::Def(def),
            param: u32::try_from(param).ok()?,
        })
    }

    /// What the label of an argument stands for, in a call of type `ty`.
    fn label(&self, callee: &Callee, ty: Ty, arg: &Arg) -> Option<Meaning> {
        let name = arg.label?.symbol;
        let of = |def: DefId| UseTarget::Def(def);
        match (arg.param, callee) {
            (
                ArgParam::Param(param),
                Callee::Function { def, .. } | Callee::Job(def) | Callee::ClientFn(def),
            ) => Some(Meaning::Param {
                of: of(*def),
                param,
            }),
            (ArgParam::Param(param), Callee::Library { entry, .. }) => Some(Meaning::Param {
                of: UseTarget::Entry(*entry),
                param,
            }),
            (ArgParam::JobParam(param), Callee::Library { job: Some(job), .. }) => {
                Some(Meaning::Param {
                    of: of(job.def),
                    param,
                })
            }
            (ArgParam::Param(_), Callee::Record(record)) => Some(self.field_of(*record, name)),
            (ArgParam::Param(_), Callee::Error(def)) => Some(self.field_in(*def, None, name)),
            (ArgParam::Param(_), Callee::Case(case)) => {
                let def = self.declared_by(ty)?;
                Some(self.field_in(def, Some(*case), name))
            }
            (ArgParam::Context(ContextRef::Def(def)), _) => Some(Meaning::Global(of(def))),
            (ArgParam::Context(ContextRef::Request), _) => Some(Meaning::Request),
            _ => None,
        }
    }

    fn meaning(&self, body: &Body, expr: ExprId) -> Option<Meaning> {
        let global = |def: DefId| Some(Meaning::Global(UseTarget::Def(def)));
        let item = &body.exprs[expr];
        match &item.kind {
            ExprKind::Local(local) => Some(Meaning::Local(*local)),
            ExprKind::OwnField(name) => match body.owner {
                BodyOwner::Site(site) => {
                    Some(self.field_in(self.sites.get(site)?.owner, None, *name))
                }
                BodyOwner::Def(_) | BodyOwner::EntryDefault { .. } => None,
            },
            ExprKind::Name(name) => match name {
                NameRef::Function { def, .. }
                | NameRef::ClientFn(def)
                | NameRef::Let(def)
                | NameRef::Table(def)
                | NameRef::Context(ContextRef::Def(def)) => global(*def),
                NameRef::Entry { entry, .. } => Some(Meaning::Global(UseTarget::Entry(*entry))),
                NameRef::Context(ContextRef::Request) => Some(Meaning::Request),
                NameRef::Case(case) => self.case_of(item.ty, *case),
            },
            ExprKind::Field { subject, name } | ExprKind::Relation { subject, name } => {
                Some(self.field_of(body.exprs[*subject].ty, *name))
            }
            ExprKind::Convert { operand, .. } | ExprKind::Narrow(operand) => {
                // Conversions nest, and none of them has a name of its own.
                let mut inner = *operand;
                while let ExprKind::Convert { operand, .. } | ExprKind::Narrow(operand) =
                    &body.exprs[inner].kind
                {
                    inner = *operand;
                }
                self.meaning(body, inner)
            }
            _ => None,
        }
    }

    /// Where the thing that a name stands for is declared; `None` for native
    /// library entries, `req`, a field of a type written in place, and what
    /// the language itself defines, such as the `id` of a row.
    ///
    /// # Panics
    ///
    /// If the ids are of another program.
    #[must_use]
    pub fn declaration(&self, found: &Found) -> Option<Span> {
        match found.meaning? {
            Meaning::Global(UseTarget::Def(def)) => {
                let def = self.defs.get(def)?;
                Some(def.name.map_or(def.span, |name| name.span))
            }
            Meaning::Global(UseTarget::Entry(entry)) => match self.entry(entry)?.implementation {
                Implementation::Prelude {
                    function: Some(def),
                } => {
                    let def = self.defs.get(def)?;
                    Some(def.name.map_or(def.span, |name| name.span))
                }
                _ => None,
            },
            Meaning::Case { def, case } => {
                let mut cases = self
                    .parts_of(def)
                    .iter()
                    .filter(|part| part.kind == PartKind::Case);
                let part = cases.nth(case as usize)?;
                part.name.map(|name| name.span)
            }
            Meaning::Param { of, param } => {
                let def = match of {
                    UseTarget::Def(def) => def,
                    UseTarget::Entry(entry) => match self.entry(entry)?.implementation {
                        Implementation::Prelude { function } => function?,
                        Implementation::Native => return None,
                    },
                };
                let signature = self.defs.get(def)?.kind.signature()?;
                Some(signature.params.get(param as usize)?.name.span)
            }
            Meaning::TypeParam(param) => {
                let ParamOwner::Def(def) = param.owner else {
                    return None;
                };
                let index = param.index as usize;
                match self.defs.get(def)?.kind.signature() {
                    Some(signature) => Some(signature.type_params.get(index)?.name.span),
                    None => {
                        let is_param = |part: &&HeaderPart| part.kind == PartKind::TypeParam;
                        let part = self.parts_of(def).iter().filter(is_param).nth(index)?;
                        part.name.map(|name| name.span)
                    }
                }
            }
            Meaning::Local(local) => {
                let (body, _) = found.node?;
                (local.index() < self.bodies[body].locals.len())
                    .then(|| self.bodies[body].locals[local].span)
            }
            Meaning::Field { def, case, name } => {
                let (_, part) = self.field_part(def?, case, name)?;
                part.name.map(|name| name.span)
            }
            Meaning::Request => None,
        }
    }
}
