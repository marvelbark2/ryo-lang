//! What an editor asks: what stands at a position, and where it is declared.

use rustc_hash::FxHashMap;
use ryo_base::{Span, TextRange};
use ryo_sema::hir::fixtures::{self, Fixture};
use ryo_sema::hir::{
    Arg, ArgParam, ArgValue, Body, BodyOwner, Call, Callee, Child, ContextRef, DefKind, ExprId,
    ExprKind, FieldPat, Found, HeaderPart, HeaderRef, LiteralKind, LocalOrigin, Meaning, NameRef,
    Node, PartKind, PatKind, Place, PlaceRoot, PlaceStep, Program, RecordEntry, StepKind, StmtKind,
    Subject, Target, TypeDecl, UseTarget, WalkEvent,
};
use ryo_sema::ty::{DefId, EntryRef, LibraryPart, Name, Ty, TyKind};
use std::collections::{BTreeMap, BTreeSet};

fn text(fixture: &Fixture, span: Span) -> &str {
    fixture.sources.file(span.file).slice(span.range).unwrap()
}

fn at(fixture: &Fixture, span: Span) -> Found {
    let found = fixture.program.at(span.file, span.range.start());
    found.unwrap_or_else(|| panic!("nothing at `{}`", text(fixture, span)))
}

fn handler(kind: &DefKind) -> Option<&HeaderRef> {
    match kind {
        DefKind::Route(route) => route.handler.as_ref(),
        DefKind::On(on) => on.handler.as_ref(),
        _ => None,
    }
}

#[test]
fn every_name_leads_to_its_declaration() {
    for fixture in fixtures::all() {
        let program = &fixture.program;
        for (id, def) in program.defs().iter() {
            // The declaration of a `use` is the module's.
            if let Some(name) = def.name
                && !matches!(def.kind, DefKind::Use(_))
            {
                let found = at(&fixture, name.span);
                assert_eq!(found.meaning, Some(Meaning::Global(UseTarget::Def(id))));
                assert_eq!((found.def, found.span), (id, name.span));
                assert_eq!(program.declaration(&found), Some(name.span));
            }
        }

        let (mut owners, mut names, mut fields) = (BTreeSet::new(), 0, 0);
        for (id, body) in program.bodies().iter() {
            // Of several bodies from one text the first is found.
            if !owners.insert((
                body.span.file,
                body.span.range.start(),
                body.span.range.end(),
            )) {
                continue;
            }
            // A body made for a named handler stands at that name.
            if let BodyOwner::Def(def) = body.owner
                && let Some(handler) = handler(&program.def(def).kind)
            {
                let Target::Def(function) = handler.target else {
                    continue;
                };
                let found = at(&fixture, body.span);
                assert_eq!(
                    found.meaning,
                    Some(Meaning::Global(UseTarget::Def(function)))
                );
                continue;
            }
            let named = |span: Span| text(&fixture, span).starts_with(|c: char| c.is_alphabetic());
            for (_, local) in body.locals().iter() {
                if let Some(span) = local.written {
                    assert_eq!(at(&fixture, span).ty, Some(local.ty));
                }
            }
            for event in body.walk() {
                let WalkEvent::Enter(Node::Expr(expr)) = event else {
                    continue;
                };
                let expr = body.expr(expr);
                match &expr.kind {
                    // An `it` that is left out has no text of its own.
                    ExprKind::Local(local)
                        if named(expr.span)
                            && !matches!(
                                body.locals()[*local].origin,
                                LocalOrigin::It(_) | LocalOrigin::Receiver
                            ) =>
                    {
                        let found = at(&fixture, expr.span);
                        assert_eq!(found.meaning, Some(Meaning::Local(*local)));
                        assert_eq!(found.node.map(|(body, _)| body), Some(id));
                        assert_eq!(found.ty, Some(expr.ty));
                        let declared = program.declaration(&found).unwrap();
                        assert_eq!(declared, body.locals()[*local].span);
                        assert_eq!(text(&fixture, declared), text(&fixture, expr.span));
                        names += 1;
                    }
                    ExprKind::Name(NameRef::Let(def) | NameRef::Table(def)) => {
                        let found = at(&fixture, expr.span);
                        assert_eq!(found.meaning, Some(Meaning::Global(UseTarget::Def(*def))));
                        names += 1;
                    }
                    ExprKind::Field { name, .. } | ExprKind::Relation { name, .. } => {
                        // Its name ends the expression.
                        let name = program.types.text(*name);
                        let whole = text(&fixture, expr.span);
                        assert!(whole.ends_with(name), "{whole}, {name}");
                        let length = u32::try_from(name.len()).unwrap();
                        let start = expr.span.range.end() - length;
                        let found = program.at(expr.span.file, start).unwrap();
                        let Some(Meaning::Field { def, .. }) = found.meaning else {
                            panic!("{whole}: {found:?}")
                        };
                        match program.declaration(&found) {
                            Some(declared) => assert_eq!(text(&fixture, declared), name),
                            // `id`, and what the compiler defines.
                            None => {
                                let own = ["id", "message", "name", "status"].contains(&name);
                                assert!(def.is_none() || own, "{whole}");
                            }
                        }
                        fields += 1;
                    }
                    _ => {}
                }
            }
            if let BodyOwner::Def(def) = body.owner
                && matches!(
                    program.def(def).kind,
                    DefKind::Function(_) | DefKind::Job(_)
                )
            {
                for &param in &body.params {
                    let local = &body.locals()[param];
                    let found = at(&fixture, local.span);
                    assert_eq!(found.meaning, Some(Meaning::Local(param)));
                    assert_eq!(program.declaration(&found), Some(local.span));
                    assert_eq!(found.ty, Some(local.ty));
                    names += 1;
                }
            }
        }
        assert!(
            names > 10 && fields > 1,
            "{}: {names}, {fields}",
            fixture.name
        );
    }
}

/// Every position between the first and the last declaration of a file has an
/// answer that does not panic, and whose span holds the position.
#[test]
fn every_position_has_an_answer() {
    for fixture in fixtures::all() {
        let program = &fixture.program;
        for (_, module) in program.modules().iter() {
            for file in &module.files {
                let length = fixture.sources.file(file.file).len();
                for offset in 0..=length + 1 {
                    let Some(found) = program.at(file.file, offset) else {
                        continue;
                    };
                    let (start, end) = (found.span.range.start(), found.span.range.end());
                    assert_eq!(found.span.file, file.file);
                    assert!(start <= offset && offset < end);
                    let around = program.def(found.def).span;
                    assert!(around.range.start() <= start && end <= around.range.end());
                    let _ = program.declaration(&found);
                }
            }
        }
    }
}

/// The declaration behind a type, whatever is around its name.
fn declared_by(program: &Program, ty: Ty) -> Option<DefId> {
    let types = &program.types;
    let mut ty = types.resolve(types.without_null(ty));
    while let TyKind::Refined(base, _) = types.kind(ty) {
        ty = types.resolve(base);
    }
    match types.kind(ty) {
        TyKind::Declared(def, _) => Some(def),
        _ => None,
    }
}

fn parts(program: &Program, def: DefId) -> &[HeaderPart] {
    match &program.def(def).kind {
        DefKind::Type(TypeDecl { parts })
        | DefKind::Enum(TypeDecl { parts })
        | DefKind::Error(TypeDecl { parts })
        | DefKind::Table(TypeDecl { parts })
        | DefKind::Opaque(TypeDecl { parts }) => parts,
        _ => &[],
    }
}

/// Checks names at their places, and counts what it has seen of each kind.
struct Names<'a> {
    fixture: &'a Fixture,
    seen: &'a mut BTreeMap<&'static str, usize>,
}

impl Names<'_> {
    fn program(&self) -> &Program {
        &self.fixture.program
    }

    /// The name at `span` means `meaning`, and leads to a name in the
    /// declaration `inside`, spelled alike; `None` if it has no declaration.
    fn is(&mut self, what: &'static str, span: Span, meaning: Meaning, inside: Option<Span>) {
        // What stands before the name is not found with it: `.lost`,
        // `tides.at`.
        let name = text(self.fixture, span).rsplit('.').next().unwrap();
        let (file, end) = (span.file, span.range.end());
        let start = end - u32::try_from(name.len()).unwrap();
        let span = Span::new(file, TextRange::new(start, end));
        let mut found = at(self.fixture, span);
        if what.starts_with("a short form") {
            // The value has the name's place, and the field stands beside it.
            assert!(found.meaning.is_some(), "{what} `{name}`");
            assert_ne!(found.meaning, found.short, "{what} `{name}`");
            found.meaning = found.short.take();
        }
        assert_eq!(found.short, None, "{what} `{name}`");
        assert_eq!(found.meaning, Some(meaning), "{what} `{name}`");
        assert_eq!(found.span, span, "{what} `{name}`");
        let declared = self.program().declaration(&found);
        if let Some(inside) = inside {
            let declared = declared.unwrap_or_else(|| panic!("{what} `{name}` is nowhere"));
            assert_eq!(text(self.fixture, declared), name, "{what}");
            assert_eq!(declared.file, inside.file);
            assert!(
                inside.range.start() <= declared.range.start()
                    && declared.range.end() <= inside.range.end(),
                "{what} `{name}` leads to another declaration"
            );
        }
        *self.seen.entry(what).or_default() += 1;
    }

    fn def(&mut self, what: &'static str, span: Span, def: DefId) {
        let inside = self.program().def(def).span;
        self.is(
            what,
            span,
            Meaning::Global(UseTarget::Def(def)),
            Some(inside),
        );
    }

    fn case_part(&self, def: DefId, case: u32) -> Span {
        let cases = parts(self.program(), def)
            .iter()
            .filter(|p| p.kind == PartKind::Case);
        cases.map(|part| part.span).nth(case as usize).unwrap()
    }

    fn case(&mut self, what: &'static str, span: Span, def: DefId, case: u32) {
        let inside = self.case_part(def, case);
        self.is(what, span, Meaning::Case { def, case }, Some(inside));
    }

    /// The field `name` that a value of the type `def` has: of one case, if
    /// `case` is given.
    fn field(&mut self, what: &'static str, name: Name, def: DefId, case: Option<u32>) {
        let program = self.program();
        // The first type on the way through each `...T` that declares it.
        let mut open = vec![def];
        let mut n = 0;
        let own = loop {
            let Some(&def) = open.get(n) else {
                break None;
            };
            n += 1;
            let parts = parts(program, def);
            let is_own = |p: &HeaderPart| {
                p.name.is_some_and(|own| own.symbol == name.symbol)
                    && matches!(
                        p.kind,
                        PartKind::Field(_) | PartKind::Column | PartKind::ToMany
                    )
                    && case.is_none_or(|case| p.kind == PartKind::Field(Some(case)))
            };
            if parts.iter().any(is_own) {
                break Some(def);
            }
            let spread = parts.iter().filter(|p| p.kind == PartKind::Spread);
            open.extend(spread.filter_map(|p| declared_by(program, p.ty?.ty)));
        };
        let what = if own.is_some_and(|own| own != def) && !what.starts_with("a short form") {
            "a field through a spread"
        } else {
            what
        };
        let inside = own.map(|own| match case {
            Some(case) => self.case_part(own, case),
            None => program.def(own).span,
        });
        let meaning = Meaning::Field {
            def: Some(own.unwrap_or(def)),
            case,
            name: name.symbol,
        };
        self.is(what, name.span, meaning, inside);
    }

    fn param(&mut self, what: &'static str, label: Name, of: DefId, param: u32) {
        let inside = self.program().def(of).span;
        let meaning = Meaning::Param {
            of: UseTarget::Def(of),
            param,
        };
        self.is(what, label.span, meaning, Some(inside));
    }

    fn header(&mut self, def: DefId) {
        let program = &self.fixture.program;
        let mut cases = 0;
        for part in parts(program, def) {
            let Some(name) = part.name else { continue };
            match part.kind {
                PartKind::Case => {
                    self.case("a case, declared", name.span, def, cases);
                    cases += 1;
                }
                PartKind::Field(case) => {
                    let what = match case {
                        Some(_) => "a field of a case, declared",
                        None => "a field, declared",
                    };
                    self.field(what, name, def, case);
                }
                PartKind::Column => self.field("a column, declared", name, def, None),
                PartKind::ToMany => self.field("a relation, declared", name, def, None),
                PartKind::TypeParam => {
                    let found = at(self.fixture, name.span);
                    assert!(matches!(found.meaning, Some(Meaning::TypeParam(_))));
                    assert_eq!(program.declaration(&found), Some(name.span));
                }
                PartKind::Via => {
                    let found = at(self.fixture, name.span);
                    let declared = program.declaration(&found).unwrap();
                    assert_eq!(text(self.fixture, declared), text(self.fixture, name.span));
                    *self.seen.entry("a relation's other side").or_default() += 1;
                }
                PartKind::StoredName => {
                    assert_eq!(at(self.fixture, name.span).meaning, None);
                    *self.seen.entry("a stored name").or_default() += 1;
                }
                _ => {}
            }
        }
        let signature = program.def(def).kind.signature();
        for param in signature.map_or(&[][..], |signature| &signature.type_params) {
            let found = at(self.fixture, param.name.span);
            assert!(matches!(found.meaning, Some(Meaning::TypeParam(_))));
            assert_eq!(program.declaration(&found), Some(param.name.span));
            *self.seen.entry("a type parameter").or_default() += 1;
        }
    }

    fn place(&mut self, place: &Place) {
        let mut before = place.root_ty;
        if let PlaceRoot::Local(local) = place.root {
            let found = at(self.fixture, place.span);
            assert_eq!(found.meaning, Some(Meaning::Local(local)));
            *self.seen.entry("the root of a place").or_default() += 1;
        }
        for step in &place.steps {
            if let StepKind::Field(symbol) = step.kind
                && let Some(def) = declared_by(self.program(), before)
            {
                let span = step.span;
                self.field("a step of a place", Name { symbol, span }, def, None);
            }
            before = step.ty;
        }
    }

    fn call(&mut self, body: &Body, expr: ExprId, call: &Call) {
        let ty = body.expr(expr).ty;
        let of_enum = declared_by(self.program(), ty);
        match &call.callee {
            Callee::Function { def, .. } => self.def("a function called", call.name, *def),
            Callee::Job(def) => self.def("a job called", call.name, *def),
            Callee::ClientFn(def) => self.def("a client's function called", call.name, *def),
            Callee::Error(def) => self.def("an error built", call.name, *def),
            Callee::Case(case) => {
                self.case("a case built", call.name, of_enum.unwrap(), *case);
            }
            Callee::Record(ty) | Callee::Parse(ty) | Callee::Cases(ty) => {
                let def = declared_by(self.program(), *ty).unwrap();
                self.def("a type in a call", call.name, def);
            }
            Callee::Library { entry, .. } => {
                let meaning = Meaning::Global(UseTarget::Entry(*entry));
                self.is("a library function called", call.name, meaning, None);
            }
            Callee::Value(_) | Callee::Convert => {}
        }
        for arg in &call.args {
            self.label(&call.callee, of_enum, arg);
            if let ArgValue::Job { def, span } = arg.value {
                self.def("a job given", span, def);
            }
        }
    }

    fn label(&mut self, callee: &Callee, of_enum: Option<DefId>, arg: &Arg) {
        // The label of a tag's content is written by nobody.
        let Some(label) = arg.label.filter(|label| !label.span.range.is_empty()) else {
            return;
        };
        match (arg.param, callee) {
            (ArgParam::Param(n), Callee::Function { def, .. }) => {
                self.param("a label for a function", label, *def, n);
            }
            (ArgParam::Param(n), Callee::Job(def)) => {
                self.param("a label for a job", label, *def, n);
            }
            (ArgParam::Param(n), Callee::ClientFn(def)) => {
                self.param("a label for a client", label, *def, n);
            }
            (ArgParam::JobParam(n), Callee::Library { job: Some(job), .. }) => {
                self.param("a label for an enqueued job", label, job.def, n);
            }
            (ArgParam::Param(param), Callee::Library { entry, .. }) => {
                let of = UseTarget::Entry(*entry);
                let meaning = Meaning::Param { of, param };
                self.is("a label for the library", label.span, meaning, None);
            }
            (ArgParam::Param(_), Callee::Case(case)) => {
                self.field("a label for a case", label, of_enum.unwrap(), Some(*case));
            }
            (ArgParam::Param(_), Callee::Error(def)) => {
                self.field("a label for an error", label, *def, None);
            }
            (ArgParam::Param(_), Callee::Record(ty)) => {
                let def = declared_by(self.program(), *ty).unwrap();
                self.field("a label for a record", label, def, None);
            }
            (ArgParam::Context(ContextRef::Def(def)), _) => {
                self.def("a label for a context", label.span, def);
            }
            _ => panic!("the label `{}`", text(self.fixture, label.span)),
        }
    }

    /// The record literals among the arguments of an operation on a table
    /// name its columns.
    fn columns(&mut self, body: &Body, table: DefId, value: ExprId, done: &mut BTreeSet<ExprId>) {
        match &body.expr(value).kind {
            ExprKind::Convert { operand, .. } => self.columns(body, table, *operand, done),
            ExprKind::List(rows) => {
                for &row in rows {
                    self.columns(body, table, row, done);
                }
            }
            ExprKind::Record { entries, .. } => {
                for entry in entries {
                    if let RecordEntry::Field { name, value } = entry {
                        let what = match body.expr(*value).span == name.span {
                            true => "a short form of a column",
                            false => "a column given",
                        };
                        self.field(what, *name, table, None);
                    }
                }
                done.insert(value);
            }
            _ => {}
        }
    }

    /// The fields of a pattern. In the short form `{ name }` the name is first
    /// the local that it declares.
    fn pattern(&mut self, body: &Body, of: DefId, case: Option<u32>, fields: &[FieldPat]) {
        for field in fields {
            let is_short = body.pat(field.pat).span == field.name.span;
            if is_short {
                let found = at(self.fixture, field.name.span);
                assert!(matches!(found.meaning, Some(Meaning::Local(_))));
            }
            let what = match (case, is_short) {
                (Some(_), false) => "a field in a pattern of a case",
                (Some(_), true) => "a short form in a pattern of a case",
                (None, false) => "a field in a pattern",
                (None, true) => "a short form in a pattern",
            };
            self.field(what, field.name, of, case);
        }
    }

    fn body(&mut self, body: &Body) {
        let mut given = BTreeSet::new();
        for event in body.walk() {
            match event {
                WalkEvent::Enter(Node::Expr(id)) => {
                    let expr = body.expr(id);
                    match &expr.kind {
                        ExprKind::Name(NameRef::Case(case)) => {
                            let def = declared_by(self.program(), expr.ty).unwrap();
                            self.case("a case named", expr.span, def, *case);
                        }
                        ExprKind::Call(call) => self.call(body, id, call),
                        ExprKind::Update { place, call } => {
                            self.place(place);
                            self.call(body, id, call);
                        }
                        ExprKind::Operation {
                            subject,
                            name,
                            args,
                            ..
                        } => {
                            let types = &self.fixture.program.types;
                            let table = match *subject {
                                Subject::Table { def, span } => {
                                    self.def("a table asked", span, def);
                                    Some(def)
                                }
                                Subject::Value(value) => {
                                    let ty = types.without_null(body.expr(value).ty);
                                    match types.kind(ty) {
                                        TyKind::Query(row) => types.row_table(row),
                                        _ => types.row_table(ty),
                                    }
                                }
                                Subject::Markup => None,
                            };
                            let Some(table) = table else { continue };
                            for arg in args {
                                if let Some(label) = arg.label
                                    && types.text(name.symbol) == "where"
                                {
                                    self.field("a column compared", label, table, None);
                                }
                                if let ArgValue::Expr(value) = arg.value {
                                    self.columns(body, table, value, &mut given);
                                }
                            }
                        }
                        ExprKind::Record { entries, .. } if !given.contains(&id) => {
                            let def = declared_by(self.program(), expr.ty);
                            for entry in entries {
                                if let RecordEntry::Field { name, value } = entry
                                    && let Some(def) = def
                                {
                                    let what = match body.expr(*value).span == name.span {
                                        true => "a short form of a field",
                                        false => "a field given",
                                    };
                                    self.field(what, *name, def, None);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                WalkEvent::Enter(Node::Stmt(id)) => {
                    if let StmtKind::Assign { place, .. } = &body.stmt(id).kind {
                        self.place(place);
                    }
                }
                WalkEvent::Enter(Node::Pat(id)) => {
                    let pat = body.pat(id);
                    match &pat.kind {
                        PatKind::Case { case, name, fields } => {
                            let def = declared_by(self.program(), pat.ty).unwrap();
                            self.case("a case in a pattern", *name, def, *case);
                            self.pattern(body, def, Some(*case), fields);
                        }
                        PatKind::ErrorType {
                            error,
                            name,
                            fields,
                        } => {
                            self.def("an error in a pattern", *name, *error);
                            self.pattern(body, *error, None, fields);
                        }
                        PatKind::Record(fields) => {
                            if let Some(def) = declared_by(self.program(), pat.ty) {
                                self.pattern(body, def, None, fields);
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
}

/// Cases, their fields, constructors, labels, columns and the steps of places
/// have a meaning wherever they are named, and it leads to one declaration:
/// two cases of an enum may have fields of one name.
#[test]
fn names_that_are_no_nodes_lead_to_their_declarations() {
    let mut seen = BTreeMap::new();
    for fixture in fixtures::all() {
        let mut names = Names {
            fixture: &fixture,
            seen: &mut seen,
        };
        for id in fixture.program.defs().ids() {
            names.header(id);
        }
        let mut owners = BTreeSet::new();
        for (_, body) in fixture.program.bodies().iter() {
            // The defaults of the library are in no declaration.
            if matches!(body.owner, BodyOwner::EntryDefault { .. }) {
                continue;
            }
            let range = body.span.range;
            if owners.insert((body.span.file, range.start(), range.end())) {
                names.body(body);
            }
        }
    }
    let kinds: Vec<_> = seen.keys().copied().collect();
    assert_eq!(
        kinds,
        [
            "a case built",
            "a case in a pattern",
            "a case named",
            "a case, declared",
            "a client's function called",
            "a column compared",
            "a column given",
            "a column, declared",
            "a field given",
            "a field in a pattern",
            "a field in a pattern of a case",
            "a field of a case, declared",
            "a field through a spread",
            "a field, declared",
            "a function called",
            "a job called",
            "a job given",
            "a label for a case",
            "a label for a client",
            "a label for a context",
            "a label for a function",
            "a label for a job",
            "a label for a record",
            "a label for an enqueued job",
            "a label for an error",
            "a label for the library",
            "a library function called",
            "a relation's other side",
            "a relation, declared",
            "a short form in a pattern",
            "a short form in a pattern of a case",
            "a short form of a column",
            "a short form of a field",
            "a step of a place",
            "a stored name",
            "a table asked",
            "a type in a call",
            "a type parameter",
            "an error built",
            "an error in a pattern",
            "the root of a place",
        ]
    );
    println!("{seen:?}");
}

/// Two cases of one enum have a field of one name, and each use leads to its
/// own case.
#[test]
fn fields_of_cases_are_told_apart() {
    let mut twice = BTreeSet::new();
    for fixture in fixtures::all() {
        let program = &fixture.program;
        for (def, _) in program.defs().iter() {
            let mut fields = FxHashMap::default();
            for part in parts(program, def) {
                let (PartKind::Field(Some(case)), Some(name)) = (part.kind, part.name) else {
                    continue;
                };
                let found = at(&fixture, name.span);
                let meaning = found.meaning.unwrap();
                assert_eq!(program.declaration(&found), Some(name.span));
                if let Some(before) = fields.insert(name.symbol, meaning) {
                    assert_ne!(before, meaning, "case {case}");
                    twice.insert(program.types.text(name.symbol).to_owned());
                }
            }
        }
    }
    assert!(!twice.is_empty());
}

/// The words of a source with their places: outside of comments, and inside
/// of literals only in the holes. Text in markup is still among them.
fn words(text: &str) -> Vec<(usize, &str)> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    // For each literal that is open, the number of braces open in its hole;
    // `None` in its text.
    let mut open: Vec<Option<usize>> = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let in_text = open.last() == Some(&None);
        let c = bytes[at];
        if in_text {
            match c {
                b'\\' => at += 1,
                b'"' => {
                    open.pop();
                }
                b'{' => *open.last_mut().unwrap() = Some(0),
                _ => {}
            }
            at += 1;
        } else if text[at..].starts_with("//") {
            at += text[at..].find('\n').unwrap_or(text.len() - at);
        } else if text[at..].starts_with("re\"") {
            at += 3 + text[at + 3..].find('"').unwrap() + 1;
        } else if c == b'\'' {
            at += 1 + text[at + 1..].find('\'').unwrap() + 1;
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let rest = &text[at..];
            let is_part = |c: char| c.is_ascii_alphanumeric() || c == '_';
            let end = rest.find(|c| !is_part(c)).unwrap_or(rest.len());
            // `sql` before a text is a part of the literal, and `_` no name.
            if !rest[end..].starts_with('"') && &rest[..end] != "_" {
                found.push((at, &rest[..end]));
            }
            at += end;
        } else if c.is_ascii_digit() {
            // `20mb` and `1_000` are one number each.
            let is_part = |c: char| c.is_ascii_alphanumeric() || c == '_';
            at += text[at..].find(|c| !is_part(c)).unwrap_or(text.len() - at);
        } else {
            match (c, open.last_mut()) {
                (b'"', _) => open.push(None),
                (b'{', Some(Some(depth))) => *depth += 1,
                (b'}', Some(hole)) if *hole == Some(0) => *hole = None,
                (b'}', Some(Some(depth))) => *depth -= 1,
                _ => {}
            }
            at += 1;
        }
    }
    found
}

/// Why a word has no meaning, or none that leads to a declaration.
fn apart(
    fixture: &Fixture,
    found: &Found,
    word: &str,
    follows: &str,
    offset: u32,
) -> Option<&'static str> {
    const KEYWORDS: &str = "as break case catch client context continue defer else enum error \
        false fn for get group if in index is it job key let match null on parallel patch \
        policy post private pub put delete read require return sudo table test throw true type \
        unique use var via while with write create cascade ws";
    const TYPES: &str = "bool bytes date decimal duration float html id int json map query secret \
        str stream time void";
    let program = &fixture.program;
    let holds = |span: Span| span.range.start() <= offset && offset < span.range.end();
    if found.meaning.is_some() {
        return None;
    }
    let def = program.def(found.def);
    let is = |list: &str| list.split_whitespace().any(|other| other == word);
    if let DefKind::Use(decl) = &def.kind {
        if holds(decl.path.span) {
            return Some("a module in a use");
        }
        let wrong = |name: &HeaderRef| name.target == Target::Error && holds(name.name.span);
        if decl.names.iter().flatten().any(wrong) {
            return Some("a name with an error");
        }
    }
    if def
        .kind
        .options()
        .iter()
        .any(|option| holds(option.name.span))
    {
        return Some("the name of an option");
    }
    if let DefKind::Group(group) = &def.kind
        && group.path.as_ref().is_some_and(|path| holds(path.span))
    {
        return Some("a parameter in the path of a group");
    }
    if let Some((body, Node::Stmt(id))) = found.node
        && let StmtKind::Assign { place, .. } = &program.body(body).stmt(id).kind
    {
        let is_root = matches!(place.root, PlaceRoot::Error(_)) && holds(place.root_span);
        let is_wrong = |step: &PlaceStep| matches!(step.kind, StepKind::Error(_));
        if is_root
            || place
                .steps
                .iter()
                .any(|step| is_wrong(step) && holds(step.span))
        {
            return Some("a name with an error");
        }
    }
    if let Some((body, Node::Expr(id))) = found.node {
        let body = program.body(body);
        match &body.expr(id).kind {
            ExprKind::Operation { name, args, .. } => {
                if holds(name.span) {
                    return Some("an operation");
                }
                if args
                    .iter()
                    .filter_map(|arg| arg.label)
                    .any(|label| holds(label.span))
                {
                    return Some("a label of an operation");
                }
            }
            ExprKind::Element(element) => {
                let text = element.children.iter().any(|child| match child {
                    Child::Text(text) | Child::Raw(text) | Child::Comment(text) => holds(text.span),
                    Child::Hole(_) | Child::Markup(_) => false,
                });
                return Some(if text {
                    "text in markup"
                } else {
                    "an element or attribute"
                });
            }
            ExprKind::Fragment(children)
                if children
                    .iter()
                    .any(|child| matches!(child, Child::Text(text) if holds(text.span))) =>
            {
                return Some("text in markup");
            }
            ExprKind::Call(call) if matches!(call.callee, Callee::Convert) && holds(call.name) => {
                return Some("a conversion written as a call");
            }
            ExprKind::Call(call)
                if matches!(call.callee, Callee::Parse(_) | Callee::Cases(_))
                    && !holds(call.name) =>
            {
                return Some("an operation");
            }
            // An attribute that `Field` passes on is a value of its argument.
            ExprKind::Literal(literal)
                if literal.kind == LiteralKind::Str && text(fixture, found.span) == word =>
            {
                return Some("an element or attribute");
            }
            ExprKind::Error(_) => return Some("a name with an error"),
            _ => {}
        }
    }
    if found.ty == Some(Ty::ERROR) {
        return Some("a name with an error");
    }
    let types = &program.types;
    let is_last = |path: &str| path.rsplit('.').next() == Some(word);
    let is_path = |(entry, _): (EntryRef, _)| {
        let before = types.text(entry.name).rsplit_once('.');
        matches!(entry.part, LibraryPart::Module(path) if is_last(types.text(path)))
            || before.is_some_and(|(path, _)| path == word)
    };
    let mut modules = program.modules().iter();
    if follows.starts_with('.')
        && (modules.any(|(_, module)| is_last(&module.path)) || program.library().any(is_path))
    {
        return Some("a module or a library type before a name");
    }
    if is(KEYWORDS) {
        return Some("a word of the language");
    }
    // A field may be called `date`.
    let is_scale = word == "scale" && text(fixture, found.span).starts_with("decimal(");
    let is_field = follows.starts_with(':') || follows.starts_with("?:");
    if is(TYPES) && !is_field || is_scale {
        return Some("a type of the language");
    }
    None
}

/// Every word that a program chose means something, and what it means is
/// declared under that name. What has no meaning is one of a few kinds.
#[test]
fn every_word_has_a_meaning_or_a_reason() {
    let (mut kinds, mut wrong, mut known) = (BTreeMap::new(), Vec::new(), 0);
    let mut labels = BTreeSet::new();
    for fixture in fixtures::all() {
        let program = &fixture.program;
        for (_, module) in program.modules().iter() {
            for file in &module.files {
                let source = fixture.sources.file(file.file);
                for (at, word) in words(source.text()) {
                    let offset = u32::try_from(at).unwrap();
                    let place = || {
                        let line = source.text()[..at].matches('\n').count() + 1;
                        format!("{} {}:{line} `{word}`", fixture.name, file.name)
                    };
                    let Some(found) = program.at(file.file, offset) else {
                        wrong.push(format!("{}: nothing there", place()));
                        continue;
                    };
                    if let Some(kind) = apart(
                        &fixture,
                        &found,
                        word,
                        &source.text()[at + word.len()..],
                        offset,
                    ) {
                        *kinds.entry(kind).or_insert(0) += 1;
                        if kind == "a label of an operation" {
                            labels.insert(word.to_owned());
                        }
                        continue;
                    }
                    let whole = text(&fixture, found.span);
                    if found.meaning.is_none() || whole != word {
                        wrong.push(format!("{}: {found:?} `{whole}`", place()));
                        continue;
                    }
                    known += 1;
                    // An `it` is declared by what it stands in.
                    if let (Some((body, _)), Some(Meaning::Local(local))) =
                        (found.node, found.meaning)
                        && let LocalOrigin::It(_) = program.body(body).locals()[local].origin
                        && word == "it"
                    {
                        *kinds.entry("an it").or_insert(0) += 1;
                        continue;
                    }
                    for meaning in [found.meaning, found.short].into_iter().flatten() {
                        let own = Found {
                            meaning: Some(meaning),
                            ..found
                        };
                        match program.declaration(&own) {
                            Some(declared) if text(&fixture, declared) == word => {}
                            Some(declared) => {
                                let declared = text(&fixture, declared);
                                wrong.push(format!("{}: leads to `{declared}`", place()));
                            }
                            None => {
                                let kind = match meaning {
                                    Meaning::Global(UseTarget::Entry(_)) => "a library function",
                                    Meaning::Param {
                                        of: UseTarget::Entry(_),
                                        ..
                                    } => "a parameter of a library function",
                                    Meaning::Request => "the request",
                                    Meaning::Field { def: None, .. } => {
                                        "a field of a type written in place"
                                    }
                                    Meaning::Field { .. }
                                        if ["id", "message", "name", "status"].contains(&word) =>
                                    {
                                        "a field that the language adds"
                                    }
                                    _ => {
                                        wrong.push(format!("{}: {meaning:?}", place()));
                                        continue;
                                    }
                                };
                                *kinds.entry(kind).or_insert(0) += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    println!("{known} names; {kinds:?}");
    assert!(
        wrong.is_empty(),
        "{} words:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    // An attribute that `Deferred` passes on is a parameter of the program.
    let labels: Vec<_> = labels.iter().map(String::as_str).collect();
    assert_eq!(labels, ["after", "fallback", "key", "of", "size"]);
}
