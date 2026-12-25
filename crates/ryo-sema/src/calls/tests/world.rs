//! Small programs for the tests of this module, written node by node. Each is
//! checked by the verifier when it is finished, so that no test rests on a
//! program that the checker could not hand over.

use crate::calls::library::{EntryInfo, Known, Library};
use crate::calls::{Act, Calls, Doer, Place, Unit};
use crate::hir::{
    Arg, ArgParam, ArgValue, At, BinaryOp, Block, BodyBuilder, BodyId, BodyKind, BodyOwner, Call,
    CallForm, Callee, ContextDecl, ContextRef, Conversion, DefKind, ErrorSet, ExprId, ExprKind,
    FunctionDecl, GroupDecl, GroupMember, HeaderPart, HeaderRef, Implementation, ItRole, LambdaId,
    LibraryEntry, Literal, LiteralKind, LocalId, LocalOrigin, ModuleFile, ModuleId, NameRef, Node,
    OptionDecl, Over, Parent, PartKind, PatKind, Program, ProgramBuilder, ProjectEntry, RouteDecl,
    RouteParam, RoutePath, Segment, SiteKind, StmtId, StmtKind, Subject, Target, TestDecl,
    TypeDecl, Verb, Visibility,
};
use crate::ty::{
    CaseDecl, Column, ColumnKind, Contents, DeclKind, DefId, EntryRef, ErrorDecl, Field, Id, Kind,
    LibraryPart, Name, OpaqueDecl, Param, ParamDefault, ParamForm, ParamOwner, Policy,
    PolicyAction, Presence, RecordDecl, ResultType, Signature, SiteId, TableDecl, TableKey, Ty,
    TyKind, TypeParam, TypeParamDecl, TypeRef, Types,
};
use ryo_base::{FileId, SourceDb, Span, Symbol, TextRange};
use ryo_sig::Effects;
use std::collections::BTreeSet;

/// A program that is being written.
pub(super) struct World {
    pub(super) p: ProgramBuilder,
    pub(super) library: Vec<(EntryRef, EntryInfo)>,
    pub(super) span: Span,
    module: ModuleId,
    pub(super) any_error: DefId,
    pub(super) response: DefId,
    pub(super) sql: DefId,
}

/// One body that is being written.
pub(super) struct Draw<'w> {
    pub(super) w: &'w mut World,
    pub(super) b: BodyBuilder,
    pub(super) params: Vec<LocalId>,
}

/// A program that is finished.
pub(super) struct Made {
    pub(super) program: Program,
    pub(super) library: Library,
}

impl Made {
    pub(super) fn calls(&self) -> Calls<'_> {
        Calls::new(&self.program, &self.library)
    }

    /// The only body of a definition.
    pub(super) fn body(&self, def: DefId) -> BodyId {
        let mut all = self.program.bodies_of(BodyOwner::Def(def));
        let body = all.next().expect("it has a body");
        assert_eq!(all.next(), None, "it has one body");
        body
    }

    /// The only body of a site.
    pub(super) fn site(&self, site: SiteId) -> BodyId {
        let mut all = self.program.bodies_of(BodyOwner::Site(site));
        let body = all.next().expect("it has a body");
        assert_eq!(all.next(), None, "it has one body");
        body
    }

    pub(super) fn unit(&self, def: DefId) -> Unit {
        Unit::Body(self.body(def))
    }

    pub(super) fn lambda(&self, def: DefId, n: usize) -> Unit {
        Unit::Lambda(self.body(def), LambdaId::new(n))
    }
}

/// The acts, and in place of each decoder what it and those in it do. Where
/// one is given, so is what it runs.
pub(super) fn decoded<'p>(calls: &Calls<'p>, acts: &[Act<'p>]) -> Vec<Act<'p>> {
    let mut found = Vec::new();
    let mut seen = BTreeSet::new();
    let mut pending: Vec<(Act<'p>, Option<Place>)> =
        acts.iter().rev().map(|act| (act.clone(), None)).collect();
    while let Some((act, around)) = pending.pop() {
        let (id, place) = match (act, around) {
            (Act::Runs(Doer::Unit(Unit::Decoder(id))), around) => (id, around),
            (Act::Given { place, what }, _) => match what {
                Doer::Unit(Unit::Decoder(id)) => (id, Some(place)),
                what => {
                    found.push(Act::Given { place, what });
                    continue;
                }
            },
            (Act::Runs(what), Some(place)) => {
                found.push(Act::Given { place, what });
                continue;
            }
            (act, _) => {
                found.push(act);
                continue;
            }
        };
        if seen.insert((id, place.is_some())) {
            pending.extend(calls.decoder(id).iter().map(|act| (act.clone(), place)));
        }
    }
    found
}

/// The acts of all nodes of a unit, without its header.
pub(super) fn acts_of<'p>(calls: &Calls<'p>, unit: Unit) -> Vec<Act<'p>> {
    let (Unit::Body(body) | Unit::Lambda(body, _)) = unit else {
        panic!("{unit:?} has no nodes");
    };
    let nodes = calls.unit_nodes(unit);
    let acts = nodes.iter().flat_map(|&node| calls.acts(body, node));
    acts.cloned().collect()
}

impl World {
    pub(super) fn new() -> World {
        World::for_definitions(100)
    }

    /// One with room for so many definitions: each has a place of its own in
    /// the source, after those before it.
    pub(super) fn for_definitions(count: usize) -> World {
        let mut sources = SourceDb::new();
        let file = sources.add("a.ryo", " ".repeat(count));
        let file = file.expect("a source of spaces");
        let span = Span::new(file, TextRange::new(0, 1));
        let mut p = ProgramBuilder::new();
        let part = LibraryPart::Prelude(p.name("types"));
        let [any_error, response, sql] = ["Error", "Response", "Sql"].map(|name| {
            let span = place(&p, file);
            let own = Name {
                symbol: p.name(name),
                span,
            };
            let def = p.def(
                Parent::Library(part),
                Some(own),
                name,
                span,
                Visibility::Public,
            );
            let types = p.types_mut();
            types.declare(def, DeclKind::Opaque, name, &[]);
            let is_data = name == "Error";
            let fields = is_data.then(|| types.record(&[]));
            let opaque = OpaqueDecl {
                kind: if is_data { Kind::Data } else { Kind::Handle },
                encodable: is_data,
                fields,
            };
            types.set_contents(def, Contents::Opaque(opaque));
            p.set_kind(def, DefKind::Opaque(TypeDecl { parts: Vec::new() }));
            def
        });
        let package = p.package("app", "1");
        let files = vec![ModuleFile {
            file,
            name: "a.ryo".into(),
        }];
        let module = p.module(package, "", files);
        World {
            p,
            library: Vec::new(),
            span,
            module,
            any_error,
            response,
            sql,
        }
    }

    pub(super) fn name(&mut self, text: &str) -> Name {
        Name {
            symbol: self.p.name(text),
            span: self.span,
        }
    }

    pub(super) fn types(&mut self) -> &mut Types {
        self.p.types_mut()
    }

    fn function_type(&mut self, params: &[Ty], result: Ty) -> Ty {
        self.types().function(params, result)
    }

    /// `() -> T`.
    pub(super) fn thunk(&mut self, result: Ty) -> Ty {
        self.function_type(&[], result)
    }

    pub(super) fn define(&mut self, name: &str) -> DefId {
        let own = Some(self.name(name));
        self.define_in(Parent::Module(self.module), own, name)
    }

    fn define_in(&mut self, parent: Parent, name: Option<Name>, path: &str) -> DefId {
        let span = place(&self.p, self.span.file);
        let name = name.map(|name| Name { span, ..name });
        self.p.def(parent, name, path, span, Visibility::Module)
    }

    // ── Types ──────────────────────────────────────────────────────────────

    fn part(&self, kind: PartKind, name: Option<Symbol>, ty: Option<Ty>) -> HeaderPart {
        let span = self.span;
        HeaderPart {
            kind,
            name: name.map(|symbol| Name { symbol, span }),
            ty: ty.map(|ty| TypeRef { ty, span }),
            span,
        }
    }

    /// Declares a type, whose contents `fill` says later.
    pub(super) fn declare(&mut self, kind: DeclKind, name: &str, params: &[&str]) -> DefId {
        let def = self.define(name);
        self.types().declare(def, kind, name, params);
        def
    }

    /// Says what a record type, an error, an enum of one case or an alias
    /// holds. The type of an alias is that of its only field.
    pub(super) fn fill(&mut self, def: DefId, fields: &[Field]) {
        let kind = self.p.types().decl_kind(def).expect("it is declared");
        let params: Vec<Symbol> = self.p.types().decl_params(def).to_vec();
        let mut parts: Vec<HeaderPart> = params
            .iter()
            .map(|&name| self.part(PartKind::TypeParam, Some(name), None))
            .collect();
        let of = |world: &World, case| -> Vec<HeaderPart> {
            let part =
                |field: &Field| world.part(PartKind::Field(case), Some(field.name), Some(field.ty));
            fields.iter().map(part).collect()
        };
        let only = self.p.name("only");
        let record = self.types().record(fields);
        let contents = match kind {
            DeclKind::Alias => {
                parts.push(self.part(PartKind::Alias, None, Some(fields[0].ty)));
                Contents::Alias(fields[0].ty)
            }
            DeclKind::Enum => {
                parts.push(self.part(PartKind::Case, Some(only), None));
                parts.extend(of(self, Some(0)));
                Contents::Enum(vec![CaseDecl {
                    name: only,
                    payload: record,
                }])
            }
            DeclKind::Error => {
                parts.extend(of(self, None));
                parts.push(self.part(PartKind::Status, None, None));
                Contents::Error(ErrorDecl {
                    status: 400,
                    fields: record,
                })
            }
            _ => {
                parts.extend(of(self, None));
                Contents::Record(RecordDecl {
                    fields: record,
                    invariants: Vec::new(),
                })
            }
        };
        self.types().set_contents(def, contents);
        let decl = TypeDecl { parts };
        let kind = match kind {
            DeclKind::Enum => DefKind::Enum(decl),
            DeclKind::Error => DefKind::Error(decl),
            _ => DefKind::Type(decl),
        };
        self.p.set_kind(def, kind);
    }

    /// A record type with these fields.
    pub(super) fn record(&mut self, name: &str, fields: &[(&str, Ty)]) -> Ty {
        let def = self.declare(DeclKind::Record, name, &[]);
        let fields: Vec<Field> = fields
            .iter()
            .map(|&(name, ty)| Field::required(self.p.name(name), ty))
            .collect();
        self.fill(def, &fields);
        self.types().declared(def, &[])
    }

    /// A record type `{ n: int, d: int = … }`, whose default `draw` writes.
    pub(super) fn with_default(
        &mut self,
        name: &str,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> (Ty, SiteId) {
        let def = self.declare(DeclKind::Record, name, &[]);
        let (n, d) = (self.p.name("n"), self.p.name("d"));
        let kind = SiteKind::FieldDefault {
            case: None,
            field: d,
        };
        let site = self.p.site(def, kind, self.span);
        let used = self.types().site_use(site, &[]);
        let fields = [
            Field::required(n, Ty::INT),
            Field::defaulted(d, Ty::INT, used),
        ];
        self.fill(def, &fields);
        self.body(BodyOwner::Site(site), BodyKind::Default, &[], Ty::INT, draw);
        (self.types().declared(def, &[]), site)
    }

    /// A table with the generated key, these columns, and a policy for `read`
    /// if `read` writes one. Its condition gets the row.
    pub(super) fn table(&mut self, name: &str, columns: &[(&str, Ty)]) -> DefId {
        self.table_with(name, columns, false).0
    }

    pub(super) fn table_with(
        &mut self,
        name: &str,
        columns: &[(&str, Ty)],
        has_policy: bool,
    ) -> (DefId, Option<SiteId>) {
        let def = self.define(name);
        self.types().declare(def, DeclKind::Table, name, &[]);
        let read = PolicyAction::Read;
        let site = has_policy.then(|| self.p.site(def, SiteKind::Policy(read), self.span));
        let policies = site.map(|site| Policy { action: read, site });
        let mut parts = Vec::new();
        let mut decls = Vec::new();
        for &(name, ty) in columns {
            let name = self.p.name(name);
            let types = self.p.types();
            let target = types.row_table(types.without_null(ty));
            parts.push(self.part(PartKind::Column, Some(name), Some(ty)));
            let kind = target.map_or(ColumnKind::Stored, |target| ColumnKind::ToOne {
                target,
                cascade: false,
            });
            let nullable = types.is_nullable(ty);
            let ty = match target {
                Some(target) => {
                    let row = self.types().declared(target, &[]);
                    let id = self.types().id(row);
                    if nullable {
                        self.types().nullable(id)
                    } else {
                        id
                    }
                }
                None => ty,
            };
            decls.push(Column {
                name,
                ty,
                kind,
                default: None,
                unique: false,
                stored_name: None,
            });
        }
        parts.extend(site.map(|_| self.part(PartKind::Policy(read), None, None)));
        let table = TableDecl {
            stored_name: None,
            key: TableKey::Generated,
            columns: decls,
            many: Vec::new(),
            uniques: Vec::new(),
            indexes: Vec::new(),
            policies: policies.into_iter().collect(),
            invariants: Vec::new(),
        };
        self.types().set_contents(def, Contents::Table(table));
        self.p.set_kind(def, DefKind::Table(TypeDecl { parts }));
        (def, site)
    }

    /// The condition of a policy, of which `draw` gets the row.
    pub(super) fn policy(
        &mut self,
        table: DefId,
        site: SiteId,
        draw: impl FnOnce(&mut Draw<'_>, ExprId) -> ExprId,
    ) {
        let row = self.types().declared(table, &[]);
        self.body(
            BodyOwner::Site(site),
            BodyKind::Policy,
            &[],
            Ty::BOOL,
            |d| {
                let it = d.w.p.name("it");
                let origin = LocalOrigin::It(ItRole::PolicyRow);
                let it = d.b.param(it, row, d.w.span, origin);
                let it = d.local(it);
                draw(d, it)
            },
        );
    }

    pub(super) fn row(&mut self, table: DefId) -> Ty {
        self.types().declared(table, &[])
    }

    // ── Declarations ───────────────────────────────────────────────────────

    /// A definition with a signature, without a body.
    pub(super) fn signature(
        &mut self,
        def: DefId,
        type_params: &[&str],
        params: &[(&str, Ty, ParamDefault)],
        result: Ty,
    ) {
        let type_params = self.type_params(type_params);
        let params = params
            .iter()
            .map(|&(name, ty, default)| self.param(name, ParamForm::Value(ty), default))
            .collect();
        let signature = Signature {
            type_params,
            params,
            result: ResultType::Inferred(Some(result)),
        };
        let component = false;
        let decl = FunctionDecl {
            signature,
            component,
        };
        self.p.set_kind(def, DefKind::Function(decl));
    }

    fn type_params(&mut self, names: &[&str]) -> Vec<TypeParamDecl> {
        let decl = |name| TypeParamDecl { name, bound: None };
        names.iter().map(|name| decl(self.name(name))).collect()
    }

    fn param(&mut self, name: &str, form: ParamForm, default: ParamDefault) -> Param {
        Param {
            name: self.name(name),
            form,
            type_span: self.span,
            default,
        }
    }

    /// The type parameter with this number of a function or an entry.
    pub(super) fn type_param(&mut self, owner: ParamOwner, index: u32, name: &str) -> Ty {
        let name = self.p.name(name);
        self.types().param(TypeParam { owner, index, name })
    }

    pub(super) fn body(
        &mut self,
        owner: BodyOwner,
        kind: BodyKind,
        type_args: &[Ty],
        result: Ty,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) {
        let b = BodyBuilder::new(owner, kind, self.span).with_type_args(type_args.to_vec());
        let mut d = Draw {
            b,
            w: self,
            params: Vec::new(),
        };
        let root = draw(&mut d);
        let Draw { b, .. } = d;
        let body = b.finish(root, result, self.p.types());
        self.p.body(body.expect("the body is a tree"));
    }

    /// A function with these parameters, which `draw` finds in `params`.
    pub(super) fn function(
        &mut self,
        name: &str,
        params: &[(&str, Ty)],
        result: Ty,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> DefId {
        let def = self.define(name);
        self.function_at(def, params, result, draw);
        def
    }

    /// The same for one that is defined already, so that others can call it.
    pub(super) fn function_at(
        &mut self,
        def: DefId,
        params: &[(&str, Ty)],
        result: Ty,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) {
        let all: Vec<_> = params
            .iter()
            .map(|&(name, ty)| (name, ty, ParamDefault::None))
            .collect();
        self.signature(def, &[], &all, result);
        self.body(BodyOwner::Def(def), BodyKind::Function, &[], result, |d| {
            d.take(params);
            draw(d)
        });
    }

    pub(super) fn context(
        &mut self,
        name: &str,
        ty: Ty,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> DefId {
        let def = self.define(name);
        let ty_ref = TypeRef {
            ty,
            span: self.span,
        };
        self.p
            .set_kind(def, DefKind::Context(ContextDecl { ty: ty_ref }));
        self.body(BodyOwner::Def(def), BodyKind::Context, &[], ty, draw);
        def
    }

    /// A route with these parameters, without a body. The path has none of
    /// them, so they come from the query or from the body.
    pub(super) fn route_header(
        &mut self,
        def: DefId,
        verb: Verb,
        params: &[(&str, Ty, Option<SiteId>)],
        options: Vec<OptionDecl>,
        handler: Option<DefId>,
    ) {
        let span = self.span;
        let params = params
            .iter()
            .map(|&(name, ty, default)| RouteParam {
                name: self.name(name),
                ty: TypeRef { ty, span },
                scope: None,
                default,
                origin: None,
            })
            .collect();
        let handler = handler.map(|def| HeaderRef {
            name: self.name("handler"),
            target: Target::Def(def),
        });
        let text = format!("r{}", def.index()).into();
        let path = RoutePath {
            segments: vec![Segment::Literal { text, span }],
            span,
        };
        let decl = RouteDecl {
            verb,
            path,
            params,
            options,
            handler,
        };
        self.p.set_kind(def, DefKind::Route(decl));
    }

    /// Changes the header of a route.
    pub(super) fn change_route(&mut self, def: DefId, change: impl FnOnce(&mut RouteDecl)) {
        let DefKind::Route(route) = &self.p.program().def(def).kind else {
            panic!("it is no route");
        };
        let mut route = route.clone();
        change(&mut route);
        self.p.set_kind(def, DefKind::Route(route));
    }

    /// The body of a route with these parameters, which yields a text.
    pub(super) fn route_body(&mut self, def: DefId, params: &[(&str, Ty)]) {
        self.body(BodyOwner::Def(def), BodyKind::Route, &[], Ty::STR, |d| {
            d.take(params);
            d.text()
        });
    }

    pub(super) fn define_without_name_here(&mut self) -> DefId {
        self.define_without_name(Parent::Module(self.module))
    }

    pub(super) fn define_without_name(&mut self, parent: Parent) -> DefId {
        self.define_in(parent, None, "")
    }

    /// A group with one route in it that does nothing.
    pub(super) fn group(&mut self, verb: Verb, of_route: &[&str], of_group: &[&str]) -> Grouped {
        let group = self.define_without_name(Parent::Module(self.module));
        let route = self.define_without_name(Parent::Def(group));
        let mut site = |owner, name: &&str| {
            let name = self.name(name);
            let site = self.p.site(owner, SiteKind::Option(name.symbol), self.span);
            OptionDecl { name, site }
        };
        let outer: Vec<OptionDecl> = of_group.iter().map(|name| site(group, name)).collect();
        let inner: Vec<OptionDecl> = of_route.iter().map(|name| site(route, name)).collect();
        let decl = GroupDecl {
            path: None,
            options: outer.clone(),
            members: vec![GroupMember::Def(route)],
        };
        self.p.set_kind(group, DefKind::Group(decl));
        self.route_header(route, verb, &[], inner.clone(), None);
        let owner = BodyOwner::Def(route);
        match verb {
            Verb::Ws => self.body(owner, BodyKind::Route, &[], Ty::VOID, |d| d.nothing()),
            _ => self.body(owner, BodyKind::Route, &[], Ty::STR, |d| d.text()),
        }
        Grouped {
            route,
            inner: inner.iter().map(|option| option.site).collect(),
            outer: outer.iter().map(|option| option.site).collect(),
        }
    }

    /// The value of an option.
    pub(super) fn value(
        &mut self,
        site: SiteId,
        ty: Ty,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) {
        self.body(BodyOwner::Site(site), BodyKind::Option, &[], ty, draw);
    }

    /// A test.
    pub(super) fn test(&mut self, draw: impl FnOnce(&mut Draw<'_>) -> ExprId) -> DefId {
        let def = self.define_without_name(Parent::Module(self.module));
        let title = "a test".into();
        self.p.set_kind(def, DefKind::Test(TestDecl { title }));
        self.body(BodyOwner::Def(def), BodyKind::Test, &[], Ty::VOID, draw);
        def
    }

    // ── The library ────────────────────────────────────────────────────────

    /// An entry that does nothing by itself and does not wait. `sign` gives
    /// the types of its parameters and its result from its type parameters.
    pub(super) fn entry(
        &mut self,
        part: LibraryPart,
        name: &str,
        type_params: &[&str],
        sign: impl FnOnce(&mut Types, &[Ty]) -> (Vec<Ty>, Ty),
    ) -> EntryRef {
        self.entry_without(part, name, type_params, 0, sign)
    }

    /// The same for one of which a call may leave out the last `defaults`
    /// parameters. Their bodies the caller writes.
    pub(super) fn entry_without(
        &mut self,
        part: LibraryPart,
        name: &str,
        type_params: &[&str],
        defaults: usize,
        sign: impl FnOnce(&mut Types, &[Ty]) -> (Vec<Ty>, Ty),
    ) -> EntryRef {
        self.entry_with(part, name, type_params, defaults, |types, own| {
            let (params, result) = sign(types, own);
            (params.into_iter().map(ParamForm::Value).collect(), result)
        })
    }

    /// The same for one that may have a parameter which is no value.
    pub(super) fn entry_with(
        &mut self,
        part: LibraryPart,
        name: &str,
        type_params: &[&str],
        defaults: usize,
        sign: impl FnOnce(&mut Types, &[Ty]) -> (Vec<ParamForm>, Ty),
    ) -> EntryRef {
        let entry = EntryRef {
            part,
            name: self.p.name(name),
            overload: 0,
        };
        if self.p.program().entry(entry).is_some() {
            return entry;
        }
        let own: Vec<Ty> = (0..)
            .zip(type_params)
            .map(|(n, name)| self.type_param(ParamOwner::Entry(entry), n, name))
            .collect();
        let (params, result) = sign(self.types(), &own);
        let first = params.len() - defaults;
        let default = |n| match n >= first {
            true => ParamDefault::Entry,
            false => ParamDefault::None,
        };
        let signature = Signature {
            type_params: self.type_params(type_params),
            params: (0..)
                .zip(params)
                .map(|(n, form)| self.param("p", form, default(n)))
                .collect(),
            result: ResultType::Inferred(Some(result)),
        };
        let implementation = Implementation::Native;
        let known = LibraryEntry {
            signature,
            implementation,
        };
        self.p.entry(entry, known);
        let info = EntryInfo {
            errors: ErrorSet::new(),
            effects: Effects::NONE,
            waits: false,
            is_test: false,
            known: Known::of(self.p.types(), entry),
            symbol: None,
        };
        self.library.push((entry, info));
        entry
    }

    pub(super) fn prelude(&mut self, part: &str) -> LibraryPart {
        LibraryPart::Prelude(self.p.name(part))
    }

    /// What is said of an entry.
    pub(super) fn info(&mut self, entry: EntryRef) -> &mut EntryInfo {
        let own = self.library.iter_mut().find(|(own, _)| *own == entry);
        &mut own.expect("it is an entry of this program").1
    }

    /// An entry with one parameter `() -> T`, which yields a `T`: `sudo`, and
    /// whatever else is over with its block when it is.
    pub(super) fn runner(&mut self, part: &str, name: &str) -> EntryRef {
        let part = self.prelude(part);
        self.entry(part, name, &["T"], |types, own| {
            (vec![types.function(&[], own[0])], own[0])
        })
    }

    /// `map` of a list.
    pub(super) fn map(&mut self) -> EntryRef {
        let part = self.prelude("coll");
        self.entry(part, "map", &["T", "U"], |types, own| {
            let given = types.function(&[own[0]], own[1]);
            (vec![types.list(own[0]), given], types.list(own[1]))
        })
    }

    pub(super) fn finish(self) -> Made {
        let mut p = self.p;
        assert_eq!(p.types_mut().settle(), [], "an alias reaches itself");
        let program = p.finish().expect("the program is well-formed");
        let mut library = Library::default();
        for (entry, info) in self.library {
            library.insert(entry, info);
        }
        Made { program, library }
    }

    /// For what the verifier refuses and the module has to bear, since it also
    /// reads programs with errors.
    pub(super) fn finish_unchecked(self) -> Made {
        let mut library = Library::default();
        for (entry, info) in self.library {
            library.insert(entry, info);
        }
        let program = self.p.finish_unchecked();
        Made { program, library }
    }
}

/// A route in a group, with the sites of the options of both.
pub(super) struct Grouped {
    pub(super) route: DefId,
    pub(super) inner: Vec<SiteId>,
    pub(super) outer: Vec<SiteId>,
}

impl Draw<'_> {
    /// Gives the body these parameters.
    pub(super) fn take(&mut self, params: &[(&str, Ty)]) {
        for (n, &(name, ty)) in (0..).zip(params) {
            let name = self.w.p.name(name);
            let origin = LocalOrigin::Param(n);
            let local = self.b.param(name, ty, self.w.span, origin);
            self.params.push(local);
        }
    }

    pub(super) fn expr(&mut self, ty: Ty, kind: ExprKind) -> ExprId {
        self.b.expr(ty, self.w.span, kind)
    }

    fn literal(&mut self, ty: Ty, kind: LiteralKind, text: &str) -> ExprId {
        let text = text.into();
        let value = None;
        self.expr(ty, ExprKind::Literal(Literal { kind, text, value }))
    }

    pub(super) fn int(&mut self) -> ExprId {
        self.literal(Ty::INT, LiteralKind::Int, "1")
    }

    pub(super) fn text(&mut self) -> ExprId {
        self.literal(Ty::STR, LiteralKind::Str, "\"x\"")
    }

    pub(super) fn yes(&mut self) -> ExprId {
        self.literal(Ty::BOOL, LiteralKind::True, "true")
    }

    pub(super) fn null(&mut self) -> ExprId {
        self.literal(Ty::NULL, LiteralKind::Null, "null")
    }

    pub(super) fn no(&mut self) -> ExprId {
        self.literal(Ty::BOOL, LiteralKind::False, "false")
    }

    pub(super) fn local(&mut self, local: LocalId) -> ExprId {
        let ty = self.b.local_mut(local).ty;
        self.expr(ty, ExprKind::Local(local))
    }

    pub(super) fn param(&mut self, n: usize) -> ExprId {
        self.local(self.params[n])
    }

    pub(super) fn list(&mut self, items: Vec<ExprId>) -> ExprId {
        let element = self.ty(items[0]);
        let ty = self.w.types().list(element);
        self.expr(ty, ExprKind::List(items))
    }

    pub(super) fn ty(&self, expr: ExprId) -> Ty {
        self.b.exprs()[expr].ty
    }

    /// `let name = value`.
    pub(super) fn bind(&mut self, name: &str, value: ExprId) -> (StmtId, LocalId) {
        let (ty, span) = (self.ty(value), self.w.span);
        let name = self.w.p.name(name);
        let local = self.b.local(name, ty, span, LocalOrigin::Let);
        let pat = self.b.pat(ty, span, PatKind::Bind(local));
        let ty = None;
        let stmt = self.b.stmt(span, StmtKind::Let { pat, ty, value });
        (stmt, local)
    }

    /// `var name = value`.
    pub(super) fn variable(&mut self, name: &str, value: ExprId) -> (StmtId, LocalId) {
        let (ty, span) = (self.ty(value), self.w.span);
        let name = self.w.p.name(name);
        let local = self.b.local(name, ty, span, LocalOrigin::Var);
        let ty = None;
        let kind = StmtKind::Var { local, ty, value };
        (self.b.stmt(span, kind), local)
    }

    /// A page without anything in it.
    pub(super) fn markup(&mut self) -> ExprId {
        self.expr(Ty::HTML, ExprKind::Fragment(Vec::new()))
    }

    /// All rows of a table, for the type of a query over them.
    pub(super) fn value_of(&mut self, ty: Ty) -> ExprId {
        let TyKind::Query(row) = self.w.p.types().kind(ty) else {
            panic!("only queries are asked for");
        };
        let table = self.w.p.types().row_table(row).expect("a query of rows");
        self.query(table)
    }

    /// A statement that evaluates this. A value that comes of it gets a name,
    /// since none is dropped (§7.2).
    pub(super) fn stmt(&mut self, expr: ExprId) -> StmtId {
        if self.ty(expr) != Ty::VOID {
            return self.bind("unused", expr).0;
        }
        self.b.stmt(self.w.span, StmtKind::Expr(expr))
    }

    /// The statements, and the value of the block if it has one.
    pub(super) fn block(&mut self, stmts: Vec<StmtId>, value: Option<ExprId>) -> ExprId {
        let ty = value.map_or(Ty::VOID, |value| self.ty(value));
        self.expr(ty, ExprKind::Block(Block { stmts, value }))
    }

    /// A block that runs this and yields nothing.
    pub(super) fn only(&mut self, expr: ExprId) -> ExprId {
        self.all(vec![expr])
    }

    /// A block that runs these one after the other and yields nothing.
    pub(super) fn all(&mut self, mut exprs: Vec<ExprId>) -> ExprId {
        // What ends a block is its value, also if it is of type `void`.
        let ends = exprs.pop_if(|last| self.ty(*last) == Ty::VOID);
        let stmts = exprs.into_iter().map(|expr| self.stmt(expr)).collect();
        self.block(stmts, ends)
    }

    pub(super) fn nothing(&mut self) -> ExprId {
        self.block(Vec::new(), None)
    }

    /// Names a function without type parameters.
    pub(super) fn function(&mut self, def: DefId) -> ExprId {
        let signature = self.w.p.program().def(def).kind.signature();
        let signature = signature.expect("it is a function");
        let params: Vec<Ty> = signature.params.iter().filter_map(Param::ty).collect();
        let result = signature.result.ty().expect("its result is known");
        let ty = self.w.function_type(&params, result);
        let type_args = Vec::new();
        self.expr(ty, ExprKind::Name(NameRef::Function { def, type_args }))
    }

    pub(super) fn context(&mut self, def: DefId) -> ExprId {
        let DefKind::Context(context) = &self.w.p.program().def(def).kind else {
            panic!("it is no context");
        };
        let ty = context.ty.ty;
        self.expr(ty, ExprKind::Name(NameRef::Context(ContextRef::Def(def))))
    }

    /// `(params) => …`. `draw` gets the parameters.
    pub(super) fn lambda(
        &mut self,
        params: &[(&str, Ty)],
        draw: impl FnOnce(&mut Self, &[LocalId]) -> ExprId,
    ) -> ExprId {
        let span = self.w.span;
        let mut locals = Vec::new();
        for (n, &(name, ty)) in (0..).zip(params) {
            let name = self.w.p.name(name);
            locals.push(self.b.local(name, ty, span, LocalOrigin::Lambda(n)));
        }
        let body = draw(self, &locals);
        let result = self.ty(body);
        let types: Vec<Ty> = params.iter().map(|&(_, ty)| ty).collect();
        let ty = self.w.function_type(&types, result);
        let lambda = self.b.lambda(locals, body, result, span);
        self.expr(ty, ExprKind::Lambda(lambda))
    }

    pub(super) fn called(&mut self, ty: Ty, callee: Callee, args: Vec<Arg>) -> ExprId {
        self.called_without(ty, callee, args, Vec::new())
    }

    /// A call that leaves out the parameters with these numbers.
    pub(super) fn called_without(
        &mut self,
        ty: Ty,
        callee: Callee,
        args: Vec<Arg>,
        defaults: Vec<u32>,
    ) -> ExprId {
        let call = Call {
            callee,
            args,
            defaults,
            form: CallForm::Plain,
            name: self.w.span,
        };
        self.expr(ty, ExprKind::Call(call))
    }

    /// Calls a function without type parameters.
    pub(super) fn call(&mut self, def: DefId, args: Vec<ExprId>) -> ExprId {
        let signature = self.w.p.program().def(def).kind.signature();
        let result = signature.and_then(|signature| signature.result.ty());
        let type_args = Vec::new();
        let callee = Callee::Function { def, type_args };
        let result = result.expect("its result is known");
        self.called(result, callee, positional(args, ArgParam::Param))
    }

    /// A call of an entry of the library.
    pub(super) fn library(
        &mut self,
        entry: EntryRef,
        type_args: Vec<Ty>,
        args: Vec<ExprId>,
        ty: Ty,
    ) -> ExprId {
        let callee = Callee::Library {
            entry,
            type_args,
            job: None,
            choices: Vec::new(),
        };
        self.called(ty, callee, positional(args, ArgParam::Param))
    }

    /// `sudo { … }`, or a call of another [`World::runner`], around a value
    /// that is a function.
    pub(super) fn run(&mut self, runner: EntryRef, function: ExprId) -> ExprId {
        let ty = self.ty(function);
        let types = self.w.p.types();
        let TyKind::Function(_, result) = types.kind(ty) else {
            panic!("it is no function");
        };
        self.library(runner, vec![result], vec![function], result)
    }

    /// `sudo` with a block that `draw` writes.
    pub(super) fn sudo(&mut self, draw: impl FnOnce(&mut Self) -> ExprId) -> ExprId {
        let sudo = self.w.runner("sudo", "sudo");
        let block = self.lambda(&[], |d, _| draw(d));
        self.run(sudo, block)
    }

    /// `[1].map(function)`.
    pub(super) fn mapped(&mut self, function: ExprId) -> ExprId {
        let map = self.w.map();
        let one = self.int();
        let ones = self.list(vec![one]);
        let types = self.w.p.types();
        let TyKind::Function(_, result) = types.kind(self.ty(function)) else {
            panic!("it is no function");
        };
        let ty = self.w.types().list(result);
        self.library(map, vec![Ty::INT, result], vec![ones, function], ty)
    }

    /// A call of a function value.
    pub(super) fn call_value(&mut self, callee: ExprId, args: Vec<ExprId>) -> ExprId {
        let types = self.w.p.types();
        let ty = types.without_null(self.ty(callee));
        let TyKind::Function(_, result) = types.kind(ty) else {
            panic!("it is no function");
        };
        self.called(
            result,
            Callee::Value(callee),
            positional(args, ArgParam::Position),
        )
    }

    /// `Table.name(args)`.
    pub(super) fn of_table(
        &mut self,
        table: DefId,
        name: &str,
        args: Vec<ExprId>,
        ty: Ty,
    ) -> ExprId {
        let span = self.w.span;
        self.operation(Subject::Table { def: table, span }, name, args, ty)
    }

    /// `value.name(args)`.
    pub(super) fn of_value(
        &mut self,
        value: ExprId,
        name: &str,
        args: Vec<ExprId>,
        ty: Ty,
    ) -> ExprId {
        self.operation(Subject::Value(value), name, args, ty)
    }

    fn operation(&mut self, subject: Subject, name: &str, args: Vec<ExprId>, ty: Ty) -> ExprId {
        let name = self.w.name(name);
        let args = positional(args, ArgParam::Position);
        let it = None;
        let kind = ExprKind::Operation {
            subject,
            name,
            args,
            it,
        };
        self.expr(ty, kind)
    }

    /// `Table.where(…)` with a condition that is always true.
    pub(super) fn query(&mut self, table: DefId) -> ExprId {
        let row = self.w.row(table);
        let ty = self.w.types().query(row);
        let all = self.lambda(&[("row", row)], |d, _| d.yes());
        self.of_table(table, "where", vec![all], ty)
    }

    pub(super) fn field(&mut self, subject: ExprId, name: &str, ty: Ty) -> ExprId {
        let name = self.w.p.name(name);
        self.expr(ty, ExprKind::Field { subject, name })
    }

    /// `left == right`.
    pub(super) fn equal(&mut self, left: ExprId, right: ExprId) -> ExprId {
        let op = BinaryOp::Eq;
        self.expr(Ty::BOOL, ExprKind::Binary { op, left, right })
    }

    /// `[value][0]`, for a value that comes out of a list.
    pub(super) fn first(&mut self, list: ExprId) -> ExprId {
        let TyKind::List(element) = self.w.p.types().kind(self.ty(list)) else {
            panic!("it is no list");
        };
        let at = At::One(self.int());
        self.expr(element, ExprKind::Index { subject: list, at })
    }

    /// `query.{ title }` of a query over a table with the column `title`.
    pub(super) fn titles(&mut self, query: ExprId) -> ExprId {
        let TyKind::Query(row) = self.w.p.types().kind(self.ty(query)) else {
            panic!("it is no query");
        };
        let (it, title) = (self.w.p.name("it"), self.w.name("title"));
        let origin = LocalOrigin::It(ItRole::Subject);
        let it = self.b.local(it, row, self.w.span, origin);
        let own = self.local(it);
        let value = self.field(own, "title", Ty::STR);
        let types = self.w.types();
        let made = types.record(&[Field::required(title.symbol, Ty::STR)]);
        let ty = types.query(made);
        let entries = vec![ProjectEntry::Field { name: title, value }];
        let kind = ExprKind::Project {
            subject: query,
            it,
            entries,
        };
        self.expr(ty, kind)
    }

    /// `value` where a value of the type that may be `null` is expected.
    pub(super) fn nullable(&mut self, operand: ExprId) -> ExprId {
        let ty = self.ty(operand);
        let ty = self.w.types().nullable(ty);
        let conversion = Conversion::Nullable;
        let kind = ExprKind::Convert {
            operand,
            conversion,
        };
        self.expr(ty, kind)
    }

    /// A value that is known not to be `null` here.
    pub(super) fn narrowed(&mut self, value: ExprId) -> ExprId {
        let ty = self.w.p.types().without_null(self.ty(value));
        self.expr(ty, ExprKind::Narrow(value))
    }

    /// `for x in over { }`.
    pub(super) fn each_of(&mut self, over: Over, item: Ty) -> ExprId {
        self.each_with(over, item, |d, _| d.nothing())
    }

    /// `for x in over { … }`.
    pub(super) fn each_with(
        &mut self,
        over: Over,
        item: Ty,
        draw: impl FnOnce(&mut Self, LocalId) -> ExprId,
    ) -> ExprId {
        let name = self.w.p.name("x");
        let local = self.b.local(name, item, self.w.span, LocalOrigin::For);
        let body = draw(self, local);
        let kind = ExprKind::For {
            over,
            names: vec![local],
            body,
            yields: false,
        };
        self.expr(Ty::VOID, kind)
    }

    /// `Table.count()`.
    pub(super) fn count(&mut self, table: DefId) -> ExprId {
        self.of_table(table, "count", Vec::new(), Ty::INT)
    }
}

/// Where the next definition stands.
fn place(p: &ProgramBuilder, file: FileId) -> Span {
    let start = u32::try_from(p.program().defs().len()).expect("a small program");
    Span::new(file, TextRange::new(start, start + 1))
}

/// Values for the parameters in their order.
pub(super) fn positional(args: Vec<ExprId>, param: fn(u32) -> ArgParam) -> Vec<Arg> {
    let arg = |(n, value)| Arg {
        param: param(n),
        label: None,
        value: ArgValue::Expr(value),
    };
    (0..).zip(args).map(arg).collect()
}

/// A field that may be left out for the default at `site`.
pub(super) fn defaulted(types: &mut Types, name: &str, ty: Ty, site: SiteId, args: &[Ty]) -> Field {
    let used = types.site_use(site, args);
    Field::new(types.name(name), ty, Presence::Default(used))
}

/// The nodes of a unit whose expression this holds for.
pub(super) fn nodes_where(
    calls: &Calls<'_>,
    unit: Unit,
    is_it: impl Fn(&ExprKind) -> bool,
) -> Vec<Node> {
    let (Unit::Body(body) | Unit::Lambda(body, _)) = unit else {
        panic!("{unit:?} has no nodes");
    };
    let body = calls.program().body(body);
    let nodes = calls.unit_nodes(unit).into_iter();
    nodes
        .filter(|node| matches!(node, Node::Expr(id) if is_it(&body.expr(*id).kind)))
        .collect()
}
