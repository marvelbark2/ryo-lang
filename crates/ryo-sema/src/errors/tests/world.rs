//! Small programs for the tests of this module, written node by node. Each is
//! checked by the verifier when it is finished, so no test rests on a program
//! that the checker could not hand over.

use super::by_hand::shown;
use crate::calls::library::{EntryInfo, Known, Library, library_def};
use crate::calls::{Calls, Order};
use crate::errors::{Inferred, infer};
use crate::hir::{
    Arg, ArgParam, ArgValue, Arm, Block, BodyBuilder, BodyId, BodyKind, BodyOwner, Branch, Call,
    CallForm, Callee, ClientDecl, ClientFnDecl, ContextDecl, ContextRef, Conversion, DefKind,
    ErrorSet, ExprId, ExprKind, FieldPat, FunctionDecl, GivenJob, GroupDecl, GroupMember, Handler,
    HeaderPart, Implementation, ItRole, JobDecl, LetDecl, LibraryEntry, Literal, LiteralKind,
    LocalId, LocalOrigin, ModuleFile, ModuleId, NameRef, OptionDecl, Otherwise, Over, Parent,
    PartKind, PatId, PatKind, PatLiteral, Place, PlaceRoot, Program, ProgramBuilder,
    ResultConversion, ResultRow, RouteDecl, RouteParam, RoutePath, Segment, SiteKind, StmtId,
    StmtKind, Subject, TestDecl, TypeDecl, Verb, Visibility,
};
use crate::ty::{
    CaseDecl, Column, ColumnKind, Contents, DeclKind, DefId, EntryRef, ErrorDecl, Field, Invariant,
    Kind, LibraryPart, Name, OpaqueDecl, Param, ParamDefault, ParamForm, ParamOwner, Policy,
    PolicyAction, RecordDecl, ResultType, Signature, SiteId, TableDecl, TableKey, Ty, TyKind,
    TypeParam, TypeParamDecl, TypeRef, Types,
};
use ryo_base::{SourceDb, Span, Symbol, TextRange};
use ryo_sig::Effects;

/// The errors of the library that the language throws, and one that it does not.
const ERRORS: [&str; 10] = [
    "BadRequest",
    "Unauthorized",
    "Forbidden",
    "NotFound",
    "Conflict",
    "UnsupportedMediaType",
    "Invalid",
    "Upstream",
    "Overflow",
    "Timeout",
];

/// A program that is being written.
pub(super) struct World {
    pub(super) p: ProgramBuilder,
    pub(super) library: Vec<(EntryRef, EntryInfo)>,
    pub(super) span: Span,
    module: ModuleId,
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

/// A column of a table that is about to be declared.
#[derive(Clone, Copy)]
pub(super) struct Col {
    pub(super) name: &'static str,
    pub(super) ty: Ty,
    pub(super) has_default: bool,
    pub(super) is_unique: bool,
    pub(super) cascades: bool,
}

pub(super) fn col(name: &'static str, ty: Ty) -> Col {
    Col {
        name,
        ty,
        has_default: false,
        is_unique: false,
        cascades: false,
    }
}

/// What a table has beside its columns.
#[derive(Default)]
pub(super) struct Has<'a> {
    pub(super) policies: &'a [PolicyAction],
    pub(super) key: Option<u32>,
    pub(super) uniques: Vec<Vec<u32>>,
    pub(super) invariants: usize,
}

/// A table with the sites of what it has, in the order declared.
pub(super) struct Tabled {
    pub(super) def: DefId,
    pub(super) row: Ty,
    pub(super) defaults: Vec<SiteId>,
    pub(super) policies: Vec<SiteId>,
    pub(super) invariants: Vec<SiteId>,
}

/// A pattern of an arm.
pub(super) enum P {
    /// `_`.
    Any,
    /// A name.
    Name,
    Int(i64),
    Is(DefId),
    With(DefId, Vec<(&'static str, P)>),
    Or(Vec<P>),
    /// One that was refused.
    Wrong,
}

impl Made {
    pub(super) fn calls(&self) -> Calls<'_> {
        Calls::new(&self.program, &self.library)
    }

    pub(super) fn inferred(&self) -> Inferred {
        let calls = self.calls();
        let inferred = infer(&calls, &Order::of(&calls));
        let nodes = self.program.bodies().iter();
        let nodes: usize = nodes.map(|(_, body)| body.node_count()).sum();
        if nodes < 3_000 {
            super::fold::agrees(&calls, &inferred);
        }
        inferred
    }

    /// The only body of a definition.
    pub(super) fn body(&self, def: DefId) -> BodyId {
        self.only(BodyOwner::Def(def))
    }

    pub(super) fn site(&self, site: SiteId) -> BodyId {
        self.only(BodyOwner::Site(site))
    }

    pub(super) fn only(&self, owner: BodyOwner) -> BodyId {
        let mut all = self.program.bodies_of(owner);
        let body = all.next().expect("it has a body");
        assert_eq!(all.next(), None, "it has one body");
        body
    }

    /// The set of a body, and behind bars those of its lambdas.
    pub(super) fn sets(&self, inferred: &Inferred, body: BodyId) -> String {
        let own = inferred.bodies.iter().find(|(id, _)| *id == body);
        let mut all = vec![shown(&self.program, &own.expect("it has a set").1)];
        for (id, _, set) in &inferred.lambdas {
            if *id == body {
                all.push(shown(&self.program, set));
            }
        }
        all.join(" | ")
    }

    /// Checks the sets of these definitions.
    #[track_caller]
    pub(super) fn have(&self, expected: &[(DefId, &str)]) {
        let inferred = self.inferred();
        for &(def, expected) in expected {
            let found = self.sets(&inferred, self.body(def));
            assert_eq!(found, expected, "`{}`", self.program.types.path(def));
        }
    }
}

impl World {
    /// One with room for so many definitions: each has a place of its own in the
    /// source, after those before it.
    pub(super) fn with_room(count: usize) -> World {
        World::with_errors(count, &ERRORS)
    }

    /// One whose library has only these errors.
    pub(super) fn with_errors(count: usize, errors: &[&str]) -> World {
        let mut sources = SourceDb::new();
        let file = sources.add("a.ryo", " ".repeat(count + 1));
        let span = Span::new(file.expect("a source of spaces"), TextRange::new(0, 1));
        let mut p = ProgramBuilder::new();
        let package = p.package("app", "1");
        let files = vec![ModuleFile {
            file: span.file,
            name: "a.ryo".into(),
        }];
        let module = p.module(package, "", files);
        let mut w = World {
            p,
            library: Vec::new(),
            span,
            module,
        };
        w.opaque("Error", &[], Kind::Data);
        for name in errors {
            let def = w.define_of_library(name);
            w.types().declare(def, DeclKind::Error, name, &[]);
            w.fill_error(def, &[]);
        }
        for name in ["Fault", "Response", "Request", "Sql", "LinkToken"] {
            w.opaque(name, &[], Kind::Handle);
        }
        w.opaque("Sink", &["T"], Kind::Handle);
        w.opaque("Socket", &["In", "Out"], Kind::Handle);
        w
    }

    pub(super) fn new() -> World {
        World::with_room(200)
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

    pub(super) fn field(&mut self, name: &str, ty: Ty) -> Field {
        Field::required(self.p.name(name), ty)
    }

    /// A type or an error of the library.
    pub(super) fn lib(&self, name: &str) -> DefId {
        library_def(self.p.program(), name).expect("the library has it")
    }

    pub(super) fn lib_ty(&mut self, name: &str, args: &[Ty]) -> Ty {
        let def = self.lib(name);
        self.types().declared(def, args)
    }

    /// Where the next definition stands.
    pub(super) fn next_place(&self) -> Span {
        let start = u32::try_from(self.p.program().defs().len()).expect("a small program");
        Span::new(self.span.file, TextRange::new(start, start + 1))
    }

    fn define_in(&mut self, parent: Parent, name: Option<&str>) -> DefId {
        let span = self.next_place();
        let path = name.unwrap_or("");
        let name = name.map(|name| Name {
            symbol: self.p.name(name),
            span,
        });
        // It goes on after its name.
        let (start, end) = (span.range.start(), span.range.end());
        let whole = Span::new(span.file, TextRange::new(start, end + 1));
        self.p.def(parent, name, path, whole, Visibility::Public)
    }

    fn define_of_library(&mut self, name: &str) -> DefId {
        let part = LibraryPart::Prelude(self.p.name("types"));
        self.define_in(Parent::Library(part), Some(name))
    }

    pub(super) fn define(&mut self, name: &str) -> DefId {
        self.define_in(Parent::Module(self.module), Some(name))
    }

    fn part(&self, kind: PartKind, name: Option<Symbol>, ty: Option<Ty>) -> HeaderPart {
        let span = self.span;
        HeaderPart {
            kind,
            name: name.map(|symbol| Name { symbol, span }),
            ty: ty.map(|ty| TypeRef { ty, span }),
            span,
        }
    }

    // ── Types ──────────────────────────────────────────────────────────────

    pub(super) fn opaque(&mut self, name: &str, params: &[&str], kind: Kind) -> DefId {
        let def = self.define_of_library(name);
        self.types().declare(def, DeclKind::Opaque, name, params);
        let is_data = kind == Kind::Data;
        let has_fields = is_data || name == "Fault";
        let fields = has_fields.then(|| self.types().record(&[]));
        let contents = OpaqueDecl {
            kind,
            encodable: is_data,
            fields,
        };
        self.types().set_contents(def, Contents::Opaque(contents));
        let names: Vec<Symbol> = params.iter().map(|name| self.p.name(name)).collect();
        let parts = names.into_iter();
        let parts = parts.map(|name| self.part(PartKind::TypeParam, Some(name), None));
        let parts = parts.collect();
        self.p.set_kind(def, DefKind::Opaque(TypeDecl { parts }));
        def
    }

    fn fill_error(&mut self, def: DefId, fields: &[Field]) {
        let mut parts: Vec<HeaderPart> = fields
            .iter()
            .map(|field| self.part(PartKind::Field(None), Some(field.name), Some(field.ty)))
            .collect();
        parts.push(self.part(PartKind::Status, None, None));
        let fields = self.types().record(fields);
        let contents = Contents::Error(ErrorDecl {
            status: 400,
            fields,
        });
        self.types().set_contents(def, contents);
        self.p.set_kind(def, DefKind::Error(TypeDecl { parts }));
    }

    /// An error of the program.
    pub(super) fn error_with(&mut self, name: &str, fields: &[Field]) -> DefId {
        let def = self.define(name);
        self.types().declare(def, DeclKind::Error, name, &[]);
        self.fill_error(def, fields);
        def
    }

    pub(super) fn error(&mut self, name: &str) -> DefId {
        self.error_with(name, &[])
    }

    /// Several, without fields.
    pub(super) fn errors<const N: usize>(&mut self, names: [&str; N]) -> [DefId; N] {
        names.map(|name| self.error(name))
    }

    /// `type Name = …`.
    pub(super) fn alias(&mut self, name: &str, of: Ty) -> Ty {
        let def = self.define(name);
        self.types().declare(def, DeclKind::Alias, name, &[]);
        self.types().set_contents(def, Contents::Alias(of));
        let parts = vec![self.part(PartKind::Alias, None, Some(of))];
        self.p.set_kind(def, DefKind::Type(TypeDecl { parts }));
        self.types().declared(def, &[])
    }

    /// `type Name { … }`.
    pub(super) fn record(&mut self, name: &str, fields: &[Field]) -> Ty {
        let def = self.define(name);
        self.types().declare(def, DeclKind::Record, name, &[]);
        self.fill_record(def, fields)
    }

    pub(super) fn fill_record(&mut self, def: DefId, fields: &[Field]) -> Ty {
        let parts = fields
            .iter()
            .map(|field| self.part(PartKind::Field(None), Some(field.name), Some(field.ty)))
            .collect();
        let record = RecordDecl {
            fields: self.types().record(fields),
            invariants: Vec::new(),
        };
        self.types().set_contents(def, Contents::Record(record));
        self.p.set_kind(def, DefKind::Type(TypeDecl { parts }));
        self.types().declared(def, &[])
    }

    /// `type Name = { … }`, where a field has the type itself.
    pub(super) fn alias_to_itself(
        &mut self,
        name: &str,
        fields: impl FnOnce(&mut World, Ty) -> Vec<Field>,
    ) -> Ty {
        let def = self.define(name);
        self.types().declare(def, DeclKind::Alias, name, &[]);
        let own = self.types().declared(def, &[]);
        let fields = fields(self, own);
        let record = self.types().record(&fields);
        self.types().set_contents(def, Contents::Alias(record));
        let parts = vec![self.part(PartKind::Alias, None, Some(record))];
        self.p.set_kind(def, DefKind::Type(TypeDecl { parts }));
        own
    }

    /// An enum with one case, which has these fields.
    pub(super) fn choice(&mut self, name: &str, fields: &[Field]) -> Ty {
        let def = self.define(name);
        self.types().declare(def, DeclKind::Enum, name, &[]);
        let only = self.p.name("only");
        let mut parts = vec![self.part(PartKind::Case, Some(only), None)];
        let of = |field: &Field| {
            let kind = PartKind::Field(Some(0));
            self.part(kind, Some(field.name), Some(field.ty))
        };
        parts.extend(fields.iter().map(of));
        let case = CaseDecl {
            name: only,
            payload: self.types().record(fields),
        };
        self.types().set_contents(def, Contents::Enum(vec![case]));
        self.p.set_kind(def, DefKind::Enum(TypeDecl { parts }));
        self.types().declared(def, &[])
    }

    /// `type Name<T> { … }`, or an enum with one case like that. `fields` gets the
    /// declaration and its `T`.
    pub(super) fn generic_type(
        &mut self,
        kind: DeclKind,
        name: &str,
        fields: impl FnOnce(&mut World, DefId, Ty) -> Vec<Field>,
    ) -> DefId {
        let def = self.define(name);
        self.types().declare(def, kind, name, &["T"]);
        let own = self.types().decl_param(def, 0);
        let fields = fields(self, def, own);
        let (param, only) = (self.p.name("T"), self.p.name("only"));
        let mut parts = vec![self.part(PartKind::TypeParam, Some(param), None)];
        let case = (kind == DeclKind::Enum).then_some(0);
        if case.is_some() {
            parts.push(self.part(PartKind::Case, Some(only), None));
        }
        let of = |field: &Field| {
            let kind = PartKind::Field(case);
            self.part(kind, Some(field.name), Some(field.ty))
        };
        parts.extend(fields.iter().map(of));
        let fields = self.types().record(&fields);
        let (contents, kind) = match case {
            Some(_) => {
                let case = CaseDecl {
                    name: only,
                    payload: fields,
                };
                (
                    Contents::Enum(vec![case]),
                    DefKind::Enum(TypeDecl { parts }),
                )
            }
            None => {
                let record = RecordDecl {
                    fields,
                    invariants: Vec::new(),
                };
                (Contents::Record(record), DefKind::Type(TypeDecl { parts }))
            }
        };
        self.types().set_contents(def, contents);
        self.p.set_kind(def, kind);
        def
    }

    /// `type Name { …, require … }`.
    pub(super) fn record_with_line(&mut self, name: &str, fields: &[Field]) -> Ty {
        let def = self.define(name);
        self.types().declare(def, DeclKind::Record, name, &[]);
        let site = self.p.site(def, SiteKind::Invariant, self.span);
        let of = |field: &Field| {
            let kind = PartKind::Field(None);
            self.part(kind, Some(field.name), Some(field.ty))
        };
        let mut parts: Vec<HeaderPart> = fields.iter().map(of).collect();
        parts.push(self.part(PartKind::Invariant, None, None));
        let invariant = Invariant {
            site,
            message: "it does not hold".into(),
        };
        let record = RecordDecl {
            fields: self.types().record(fields),
            invariants: vec![invariant],
        };
        self.types().set_contents(def, Contents::Record(record));
        self.p.set_kind(def, DefKind::Type(TypeDecl { parts }));
        let owner = BodyOwner::Site(site);
        self.body(owner, BodyKind::Invariant, &[], Ty::BOOL, |d| d.yes());
        self.types().declared(def, &[])
    }

    /// `type Name { n: int, d: int = … }`, whose default `draw` writes, and where
    /// that stands.
    pub(super) fn record_with_default(
        &mut self,
        name: &str,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> (Ty, SiteId) {
        let def = self.define(name);
        self.types().declare(def, DeclKind::Record, name, &[]);
        let field = self.p.name("d");
        let kind = SiteKind::FieldDefault { case: None, field };
        let site = self.p.site(def, kind, self.span);
        let used = self.types().site_use(site, &[]);
        let n = self.field("n", Ty::INT);
        let ty = self.fill_record(def, &[n, Field::defaulted(field, Ty::INT, used)]);
        self.default(site, Ty::INT, draw);
        (ty, site)
    }

    /// The body of a default.
    pub(super) fn default(
        &mut self,
        site: SiteId,
        ty: Ty,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) {
        self.body(BodyOwner::Site(site), BodyKind::Default, &[], ty, draw);
    }

    pub(super) fn table(&mut self, name: &str, columns: &[Col], has: Has<'_>) -> Tabled {
        let def = self.define(name);
        self.types().declare(def, DeclKind::Table, name, &[]);
        let span = self.span;
        let mut parts = Vec::new();
        let mut decls = Vec::new();
        let mut defaults = Vec::new();
        for column in columns {
            let name = self.p.name(column.name);
            parts.push(self.part(PartKind::Column, Some(name), Some(column.ty)));
            let target = self.p.types().row_table(column.ty);
            let default = column.has_default.then(|| {
                let kind = SiteKind::FieldDefault {
                    case: None,
                    field: name,
                };
                self.p.site(def, kind, span)
            });
            defaults.extend(default);
            decls.push(Column {
                name,
                ty: target.map_or(column.ty, |_| self.types().id(column.ty)),
                kind: target.map_or(ColumnKind::Stored, |target| ColumnKind::ToOne {
                    target,
                    cascade: column.cascades,
                }),
                default,
                unique: column.is_unique,
                stored_name: None,
            });
        }
        let mut policies = Vec::new();
        for &action in has.policies {
            parts.push(self.part(PartKind::Policy(action), None, None));
            policies.push(self.p.site(def, SiteKind::Policy(action), span));
        }
        let mut invariants = Vec::new();
        for _ in 0..has.invariants {
            parts.push(self.part(PartKind::Invariant, None, None));
            invariants.push(self.p.site(def, SiteKind::Invariant, span));
        }
        for list in &has.uniques {
            parts.push(self.part(PartKind::Unique, None, None));
            let names = list.iter().map(|&n| decls[n as usize].name);
            parts.extend(names.map(|name| self.part(PartKind::KeyColumn, Some(name), None)));
        }
        let own = has.policies.iter().zip(&policies);
        let lines = invariants.iter().map(|&site| Invariant {
            site,
            message: "it does not hold".into(),
        });
        let decl = TableDecl {
            stored_name: None,
            key: has.key.map_or(TableKey::Generated, TableKey::Column),
            columns: decls,
            many: Vec::new(),
            uniques: has.uniques,
            indexes: Vec::new(),
            policies: own
                .map(|(&action, &site)| Policy { action, site })
                .collect(),
            invariants: lines.collect(),
        };
        self.types().set_contents(def, Contents::Table(decl));
        self.p.set_kind(def, DefKind::Table(TypeDecl { parts }));
        let row = self.types().declared(def, &[]);
        for &site in &invariants {
            let owner = BodyOwner::Site(site);
            self.body(owner, BodyKind::Invariant, &[], Ty::BOOL, |d| d.yes());
        }
        Tabled {
            def,
            row,
            defaults,
            policies,
            invariants,
        }
    }

    /// The condition of a policy.
    pub(super) fn policy(
        &mut self,
        table: &Tabled,
        n: usize,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) {
        let (site, row) = (table.policies[n], table.row);
        self.body(
            BodyOwner::Site(site),
            BodyKind::Policy,
            &[],
            Ty::BOOL,
            |d| {
                let it = d.w.p.name("it");
                let origin = LocalOrigin::It(ItRole::PolicyRow);
                let it = d.b.param(it, row, d.w.span, origin);
                d.params.push(it);
                draw(d)
            },
        );
    }

    // ── Declarations ───────────────────────────────────────────────────────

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

    fn signature(&mut self, params: &[(&str, Ty)], defaults: &[SiteId], result: Ty) -> Signature {
        let first = params.len() - defaults.len();
        let of = |n: usize| n.checked_sub(first).map(|n| defaults[n]);
        let params = params.iter().enumerate().map(|(n, &(name, ty))| Param {
            name: self.name(name),
            form: ParamForm::Value(ty),
            type_span: self.span,
            default: of(n).map_or(ParamDefault::None, ParamDefault::Site),
        });
        Signature {
            type_params: Vec::new(),
            params: params.collect(),
            result: ResultType::Inferred(Some(result)),
        }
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

    /// The same for one that is defined already, so that others can call it. Its
    /// header is written first, since a body may call itself.
    pub(super) fn function_at(
        &mut self,
        def: DefId,
        params: &[(&str, Ty)],
        result: Ty,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) {
        self.header(def, params, &[], result);
        self.body(BodyOwner::Def(def), BodyKind::Function, &[], result, |d| {
            d.take(params);
            draw(d)
        });
    }

    /// The body of a default that names these parameters before its own, by their
    /// numbers.
    pub(super) fn default_after(
        &mut self,
        site: SiteId,
        ty: Ty,
        before: &[(u32, Ty)],
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) {
        self.default(site, ty, |d| {
            for &(n, ty) in before {
                let name = d.w.p.name("p");
                let local = d.b.param(name, ty, d.w.span, LocalOrigin::Earlier(n));
                d.params.push(local);
            }
            draw(d)
        });
    }

    /// `let name = …` outside of all functions.
    pub(super) fn top(
        &mut self,
        name: &str,
        ty: Ty,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> DefId {
        let def = self.define(name);
        let decl = LetDecl {
            written: None,
            ty: Some(ty),
            order: None,
        };
        self.p.set_kind(def, DefKind::Let(decl));
        self.body(BodyOwner::Def(def), BodyKind::Let, &[], ty, draw);
        def
    }

    /// The header of a function, of which the last parameters have defaults.
    pub(super) fn header(
        &mut self,
        def: DefId,
        params: &[(&str, Ty)],
        defaults: &[SiteId],
        result: Ty,
    ) {
        let signature = self.signature(params, defaults, result);
        let decl = FunctionDecl {
            signature,
            component: false,
        };
        self.p.set_kind(def, DefKind::Function(decl));
    }

    /// Declares `fn name<T>(x: T, …) -> int`: `more` says which parameters there are
    /// for `T`, and which has a default.
    fn generic_header(
        &mut self,
        def: DefId,
        more: impl FnOnce(&mut World, Ty) -> (Vec<(&'static str, Ty)>, Vec<SiteId>),
    ) -> Ty {
        let param = TypeParam {
            owner: ParamOwner::Def(def),
            index: 0,
            name: self.p.name("T"),
        };
        let own = self.types().param(param);
        let (more, sites) = more(self, own);
        let params: Vec<(&str, Ty)> = [("x", own)].into_iter().chain(more).collect();
        let mut signature = self.signature(&params, &sites, Ty::INT);
        let name = self.name("T");
        signature.type_params = vec![TypeParamDecl { name, bound: None }];
        signature.result = ResultType::Written(TypeRef {
            ty: Ty::INT,
            span: self.span,
        });
        let decl = FunctionDecl {
            signature,
            component: false,
        };
        self.p.set_kind(def, DefKind::Function(decl));
        own
    }

    /// `fn name<T>(x: T) -> int` with a body for each of these types, which gets
    /// its number.
    pub(super) fn generic(
        &mut self,
        name: &str,
        args: &[Ty],
        draw: impl Fn(&mut Draw<'_>, usize) -> ExprId,
    ) -> DefId {
        let def = self.define(name);
        self.generic_header(def, |_, _| (Vec::new(), Vec::new()));
        for (n, &arg) in args.iter().enumerate() {
            let owner = BodyOwner::Def(def);
            self.body(owner, BodyKind::Function, &[arg], Ty::INT, |d| {
                d.take(&[("x", arg)]);
                draw(d, n)
            });
        }
        def
    }

    /// `fn name<T>(x: T, g: … = …) -> int` with a body for each of these types, and
    /// with one body of the default for all of them. `of` says which type `g` has.
    pub(super) fn generic_with_default(
        &mut self,
        name: &str,
        args: &[Ty],
        of: impl Fn(&mut World, Ty) -> Ty,
        default: impl FnOnce(&mut Draw<'_>, Ty) -> ExprId,
        draw: impl Fn(&mut Draw<'_>) -> ExprId,
    ) -> DefId {
        let def = self.define(name);
        let site = self.p.site(def, SiteKind::ParamDefault(1), self.span);
        let own = self.generic_header(def, |w, own| (vec![("g", of(w, own))], vec![site]));
        let given = of(self, own);
        self.default(site, given, |d| default(d, own));
        for &arg in args {
            let given = of(self, arg);
            let owner = BodyOwner::Def(def);
            self.body(owner, BodyKind::Function, &[arg], Ty::INT, |d| {
                d.take(&[("x", arg), ("g", given)]);
                draw(d)
            });
        }
        def
    }

    /// `fn name() -> int` which only throws this.
    pub(super) fn thrower(&mut self, name: &str, error: DefId) -> DefId {
        self.function(name, &[], Ty::INT, |d| d.throws(error))
    }

    /// A function with one parameter, which has a default that `draw` writes.
    pub(super) fn with_default(
        &mut self,
        name: &str,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> DefId {
        let def = self.define(name);
        let site = self.p.site(def, SiteKind::ParamDefault(0), self.span);
        let params = [("n", Ty::INT)];
        self.header(def, &params, &[site], Ty::INT);
        let owner = BodyOwner::Def(def);
        self.body(owner, BodyKind::Function, &[], Ty::INT, |d| {
            d.take(&params);
            d.param(0)
        });
        self.default(site, Ty::INT, draw);
        def
    }

    pub(super) fn context(
        &mut self,
        name: &str,
        ty: Ty,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> DefId {
        let def = self.define(name);
        self.context_at(def, ty, draw);
        def
    }

    /// The header of a context.
    pub(super) fn context_header(&mut self, def: DefId, ty: Ty) {
        let span = self.span;
        let ty = TypeRef { ty, span };
        self.p.set_kind(def, DefKind::Context(ContextDecl { ty }));
    }

    /// The same for one that is defined already.
    pub(super) fn context_at(
        &mut self,
        def: DefId,
        ty: Ty,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) {
        self.context_header(def, ty);
        self.body(BodyOwner::Def(def), BodyKind::Context, &[], ty, draw);
    }

    pub(super) fn job(&mut self, name: &str, draw: impl FnOnce(&mut Draw<'_>) -> ExprId) -> DefId {
        let def = self.define(name);
        let signature = self.signature(&[], &[], Ty::VOID);
        let options = Vec::new();
        self.p
            .set_kind(def, DefKind::Job(JobDecl { signature, options }));
        self.body(BodyOwner::Def(def), BodyKind::Job, &[], Ty::VOID, draw);
        def
    }

    pub(super) fn test(&mut self, draw: impl FnOnce(&mut Draw<'_>) -> ExprId) -> DefId {
        let def = self.define_in(Parent::Module(self.module), None);
        let title = "a test".into();
        self.p.set_kind(def, DefKind::Test(TestDecl { title }));
        self.body(BodyOwner::Def(def), BodyKind::Test, &[], Ty::VOID, draw);
        def
    }

    /// A function of a client, without parameters.
    pub(super) fn client(&mut self, result: Ty) -> DefId {
        let client = self.define("sky");
        let def = self.define_in(Parent::Def(client), Some("ask"));
        let decl = ClientDecl {
            options: Vec::new(),
            functions: vec![def],
        };
        self.p.set_kind(client, DefKind::Client(decl));
        let decl = ClientFnDecl {
            signature: self.signature(&[], &[], result),
            verb: Verb::Get,
            path: self.path("ask".into(), &[]),
            origins: Vec::new(),
            options: Vec::new(),
            errors: None,
            effects: None,
        };
        self.p.set_kind(def, DefKind::ClientFn(decl));
        def
    }

    fn path(&mut self, text: Box<str>, params: &[Segment]) -> RoutePath {
        let span = self.span;
        let mut segments = vec![Segment::Literal { text, span }];
        segments.extend(params.iter().cloned());
        RoutePath { segments, span }
    }

    /// A route whose body `draw` writes. The parameters that stand in the path
    /// come first there, as these segments.
    pub(super) fn route(
        &mut self,
        verb: Verb,
        path: &[Segment],
        params: &[(&str, Ty)],
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> DefId {
        self.route_in(Parent::Module(self.module), verb, path, params, &[], draw)
    }

    /// The same in a group, or with options. Those are declared here, and the
    /// caller writes their values.
    pub(super) fn route_in(
        &mut self,
        parent: Parent,
        verb: Verb,
        path: &[Segment],
        params: &[(&str, Ty)],
        options: &[&str],
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> DefId {
        let result = match verb {
            Verb::Ws => Ty::VOID,
            _ => Ty::INT,
        };
        let def = self.route_header(parent, verb, path, params, options);
        self.route_body(def, params, result, draw);
        def
    }

    /// `get "/": …` whose body has this type.
    pub(super) fn route_of(
        &mut self,
        result: Ty,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> DefId {
        let parent = Parent::Module(self.module);
        let def = self.route_header(parent, Verb::Get, &[], &[], &[]);
        self.route_body(def, &[], result, draw);
        def
    }

    fn route_body(
        &mut self,
        def: DefId,
        params: &[(&str, Ty)],
        result: Ty,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) {
        self.body(BodyOwner::Def(def), BodyKind::Route, &[], result, |d| {
            d.take(params);
            draw(d)
        });
    }

    fn route_header(
        &mut self,
        parent: Parent,
        verb: Verb,
        path: &[Segment],
        params: &[(&str, Ty)],
        options: &[&str],
    ) -> DefId {
        let def = self.define_in(parent, None);
        let span = self.span;
        let text = format!("r{}", self.p.program().defs().len());
        let own = params.iter().map(|&(name, ty)| RouteParam {
            name: self.name(name),
            ty: TypeRef { ty, span },
            scope: None,
            default: None,
            origin: None,
        });
        let own = own.collect();
        let decl = RouteDecl {
            verb,
            path: self.path(text.into(), path),
            params: own,
            options: self.options(def, options),
            handler: None,
        };
        self.p.set_kind(def, DefKind::Route(decl));
        def
    }

    fn options(&mut self, def: DefId, names: &[&str]) -> Vec<OptionDecl> {
        let of = |name: &&str| {
            let name = self.name(name);
            let site = self.p.site(def, SiteKind::Option(name.symbol), self.span);
            OptionDecl { name, site }
        };
        names.iter().map(of).collect()
    }

    /// The value of an option of a route or a group.
    pub(super) fn option(
        &mut self,
        def: DefId,
        n: usize,
        ty: Ty,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> SiteId {
        let site = self.p.program().def(def).kind.options()[n].site;
        self.body(BodyOwner::Site(site), BodyKind::Option, &[], ty, draw);
        site
    }

    /// A group with these options and one `require`, which `draw` writes, and a
    /// route in it.
    pub(super) fn group(
        &mut self,
        options: &[&str],
        draw: impl FnOnce(&mut Draw<'_>) -> StmtId,
    ) -> (DefId, SiteId, DefId) {
        let group = self.define_in(Parent::Module(self.module), None);
        let options = self.options(group, options);
        let guard = self.p.site(group, SiteKind::Guard, self.span);
        let owner = BodyOwner::Site(guard);
        self.body(owner, BodyKind::Guard, &[], Ty::VOID, |d| {
            let require = draw(d);
            d.block(vec![require], None)
        });
        let route = self.route_in(Parent::Def(group), Verb::Get, &[], &[], &[], |d| d.int());
        let decl = GroupDecl {
            path: None,
            options,
            members: vec![GroupMember::Guard(guard), GroupMember::Def(route)],
        };
        self.p.set_kind(group, DefKind::Group(decl));
        (group, guard, route)
    }

    // ── The library ────────────────────────────────────────────────────────

    /// An entry, which throws these errors. `sign` gives the types of its
    /// parameters and its result from its type parameters.
    pub(super) fn entry(
        &mut self,
        part: &str,
        name: &str,
        errors: &[DefId],
        type_params: &[&str],
        sign: impl FnOnce(&mut World, &[Ty]) -> (Vec<ParamForm>, Ty),
    ) -> EntryRef {
        let symbol = self.p.name(part);
        let part = match part.contains('.') {
            true => LibraryPart::Module(symbol),
            false => LibraryPart::Prelude(symbol),
        };
        let entry = EntryRef {
            part,
            name: self.p.name(name),
            overload: 0,
        };
        if self.p.program().entry(entry).is_some() {
            return entry;
        }
        let mut own = Vec::new();
        let mut decls = Vec::new();
        for (index, name) in (0..).zip(type_params) {
            let name = self.name(name);
            let owner = ParamOwner::Entry(entry);
            let param = TypeParam {
                owner,
                index,
                name: name.symbol,
            };
            own.push(self.types().param(param));
            decls.push(TypeParamDecl { name, bound: None });
        }
        let (forms, result) = sign(self, &own);
        let params = forms.into_iter().map(|form| Param {
            name: self.name("p"),
            form,
            type_span: self.span,
            default: ParamDefault::None,
        });
        let signature = Signature {
            type_params: decls,
            params: params.collect(),
            result: ResultType::Inferred(Some(result)),
        };
        let implementation = Implementation::Native;
        let known = LibraryEntry {
            signature,
            implementation,
        };
        self.p.entry(entry, known);
        let info = EntryInfo {
            errors: ErrorSet::of(errors.iter().copied(), false),
            effects: Effects::NONE,
            waits: false,
            is_test: false,
            known: Known::of(self.p.types(), entry),
            symbol: None,
        };
        self.library.push((entry, info));
        entry
    }

    /// One with these parameters that is written in Ryo.
    pub(super) fn written_entry(
        &mut self,
        part: &str,
        name: &str,
        params: &[(&str, Ty)],
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> EntryRef {
        let types: Vec<Ty> = params.iter().map(|&(_, ty)| ty).collect();
        let entry = self.plain(part, name, &[], &types, Ty::INT);
        let def = self.define_in(Parent::Library(entry.part), Some(name));
        self.function_at(def, params, Ty::INT, draw);
        let signature = self.signature(params, &[], Ty::INT);
        let implementation = Implementation::Prelude {
            function: Some(def),
        };
        let known = LibraryEntry {
            signature,
            implementation,
        };
        self.p.entry(entry, known);
        entry
    }

    /// One with a parameter that has a default, which `draw` writes.
    pub(super) fn entry_with_default(
        &mut self,
        part: &str,
        name: &str,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> EntryRef {
        let entry = self.plain(part, name, &[], &[Ty::INT], Ty::INT);
        let mut known = self.p.program().entry(entry).expect("it was added").clone();
        known.signature.params[0].default = ParamDefault::Entry;
        self.p.entry(entry, known);
        let owner = BodyOwner::EntryDefault { entry, param: 0 };
        self.body(owner, BodyKind::Default, &[], Ty::INT, draw);
        entry
    }

    /// One with parameters that are values, and without type parameters.
    pub(super) fn plain(
        &mut self,
        part: &str,
        name: &str,
        errors: &[DefId],
        params: &[Ty],
        result: Ty,
    ) -> EntryRef {
        let forms = params.iter().copied().map(ParamForm::Value).collect();
        self.entry(part, name, errors, &[], |_, _| (forms, result))
    }

    /// One with a parameter `() -> T`, which yields a `T`: `sudo`, and others
    /// that are over with their block when they return.
    pub(super) fn runner(&mut self, part: &str, name: &str) -> EntryRef {
        self.entry(part, name, &[], &["T"], |w, own| {
            let block = w.types().function(&[], own[0]);
            (vec![ParamForm::Value(block)], own[0])
        })
    }

    pub(super) fn finish(self) -> Made {
        let mut p = self.p;
        assert_eq!(p.types_mut().settle(), [], "an alias reaches itself");
        let program = p.finish();
        let program = program.unwrap_or_else(|errors| panic!("{errors:#?}"));
        let mut library = Library::default();
        for (entry, info) in self.library {
            library.insert(entry, info);
        }
        Made { program, library }
    }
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

    pub(super) fn ty(&self, expr: ExprId) -> Ty {
        self.b.exprs()[expr].ty
    }

    pub(super) fn literal(&mut self, ty: Ty, kind: LiteralKind, text: &str) -> ExprId {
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

    /// `subject.name`.
    pub(super) fn field(&mut self, subject: ExprId, name: &str, ty: Ty) -> ExprId {
        let name = self.w.p.name(name);
        self.expr(ty, ExprKind::Field { subject, name })
    }

    /// `left == right`.
    pub(super) fn equal(&mut self, left: ExprId, right: ExprId) -> ExprId {
        let op = crate::hir::BinaryOp::Eq;
        self.expr(Ty::BOOL, ExprKind::Binary { op, left, right })
    }

    /// `[value][0]`: a value of which nobody knows where it comes from.
    pub(super) fn some_of(&mut self, value: ExprId) -> ExprId {
        let ty = self.ty(value);
        let subject = self.list(vec![value]);
        let at = crate::hir::At::One(self.int());
        self.expr(ty, ExprKind::Index { subject, at })
    }

    // ── Statements ─────────────────────────────────────────────────────────

    pub(super) fn let_(&mut self, name: &str, value: ExprId) -> (StmtId, LocalId) {
        let (ty, span) = (self.ty(value), self.w.span);
        let name = self.w.p.name(name);
        let local = self.b.local(name, ty, span, LocalOrigin::Let);
        let pat = self.b.pat(ty, span, PatKind::Bind(local));
        let ty = None;
        let stmt = self.b.stmt(span, StmtKind::Let { pat, ty, value });
        (stmt, local)
    }

    pub(super) fn var(&mut self, name: &str, value: ExprId) -> (StmtId, LocalId) {
        let (ty, span) = (self.ty(value), self.w.span);
        let name = self.w.p.name(name);
        let local = self.b.local(name, ty, span, LocalOrigin::Var);
        let ty = None;
        let kind = StmtKind::Var { local, ty, value };
        (self.b.stmt(span, kind), local)
    }

    pub(super) fn place(&mut self, local: LocalId) -> Place {
        let span = self.w.span;
        Place {
            root: PlaceRoot::Local(local),
            root_ty: self.b.local_mut(local).ty,
            steps: Vec::new(),
            root_span: span,
            span,
        }
    }

    pub(super) fn assign(&mut self, local: LocalId, value: ExprId) -> StmtId {
        let place = self.place(local);
        let op = None;
        self.b
            .stmt(self.w.span, StmtKind::Assign { place, op, value })
    }

    /// A statement that evaluates this. A value that comes of it gets a name,
    /// since none is dropped (§7.2).
    pub(super) fn stmt(&mut self, expr: ExprId) -> StmtId {
        if ![Ty::VOID, Ty::NEVER].contains(&self.ty(expr)) {
            return self.let_("unused", expr).0;
        }
        self.b.stmt(self.w.span, StmtKind::Expr(expr))
    }

    pub(super) fn return_(&mut self, value: ExprId) -> StmtId {
        self.b.stmt(self.w.span, StmtKind::Return(Some(value)))
    }

    pub(super) fn defer(&mut self, expr: ExprId) -> StmtId {
        self.b.stmt(self.w.span, StmtKind::Defer(expr))
    }

    pub(super) fn require(&mut self, cond: ExprId, otherwise: Otherwise) -> StmtId {
        let kind = StmtKind::Require { cond, otherwise };
        self.b.stmt(self.w.span, kind)
    }

    /// `parallel { value … }`.
    pub(super) fn parallel(&mut self, values: Vec<ExprId>) -> StmtId {
        let span = self.w.span;
        let mut branches = Vec::new();
        for value in values {
            let ty = self.ty(value);
            let lambda = self.b.lambda(Vec::new(), value, ty, span);
            let pat = self.b.pat(ty, span, PatKind::Wildcard);
            branches.push(Branch {
                pat: Some(pat),
                ty: None,
                lambda,
                span,
            });
        }
        self.b.stmt(span, StmtKind::Parallel(branches))
    }

    /// A block of these statements, with a value if it has one.
    pub(super) fn block(&mut self, stmts: Vec<StmtId>, value: Option<ExprId>) -> ExprId {
        let ty = value.map_or(Ty::VOID, |value| self.ty(value));
        self.expr(ty, ExprKind::Block(Block { stmts, value }))
    }

    /// `{ first; …; last }`.
    pub(super) fn then(&mut self, stmts: Vec<StmtId>, value: ExprId) -> ExprId {
        self.block(stmts, Some(value))
    }

    /// Evaluates this, and yields nothing.
    pub(super) fn only(&mut self, expr: ExprId) -> ExprId {
        // What ends a block is its value, whatever type it has.
        if [Ty::VOID, Ty::NEVER].contains(&self.ty(expr)) {
            return self.block(Vec::new(), Some(expr));
        }
        let stmt = self.stmt(expr);
        self.block(vec![stmt], None)
    }

    // ── Errors ─────────────────────────────────────────────────────────────

    /// `Name(args)` of an error.
    pub(super) fn made(&mut self, error: DefId, args: Vec<ExprId>) -> ExprId {
        let ty = self.w.types().declared(error, &[]);
        let args = positional(args, ArgParam::Param);
        self.called(ty, Callee::Error(error), args)
    }

    pub(super) fn throw(&mut self, error: ExprId) -> ExprId {
        self.expr(Ty::NEVER, ExprKind::Throw(error))
    }

    pub(super) fn throws(&mut self, error: DefId) -> ExprId {
        let error = self.made(error, Vec::new());
        self.throw(error)
    }

    pub(super) fn converted(&mut self, operand: ExprId, conversion: Conversion, ty: Ty) -> ExprId {
        let kind = ExprKind::Convert {
            operand,
            conversion,
        };
        self.expr(ty, kind)
    }

    /// What the value of a route becomes when it is made a response (§13.1).
    pub(super) fn answered(&mut self, value: ExprId, row: ResultRow) -> ExprId {
        let response = self.w.lib_ty("Response", &[]);
        let conversion = ResultConversion {
            operand: Some(value),
            row,
            effects: None,
            can_wait: None,
        };
        self.expr(response, ExprKind::ResultConversion(conversion))
    }

    /// `operand catch _ => other`.
    pub(super) fn catch(&mut self, operand: ExprId, other: ExprId) -> ExprId {
        let ty = self.ty(operand);
        let handler = Handler::All {
            error: None,
            body: other,
        };
        self.expr(ty, ExprKind::Catch { operand, handler })
    }

    /// `operand catch { … }`.
    pub(super) fn arms(
        &mut self,
        operand: ExprId,
        arms: Vec<(P, Option<ExprId>, ExprId)>,
    ) -> ExprId {
        let ty = self.ty(operand);
        self.arms_of(ty, operand, arms)
    }

    /// The same with this type.
    pub(super) fn arms_of(
        &mut self,
        ty: Ty,
        operand: ExprId,
        arms: Vec<(P, Option<ExprId>, ExprId)>,
    ) -> ExprId {
        let any = self.w.lib_ty("Error", &[]);
        let span = self.w.span;
        let arms = arms
            .into_iter()
            .map(|(pat, guard, body)| Arm {
                pat: self.pattern(pat, any),
                guard,
                body,
                span,
            })
            .collect();
        let handler = Handler::Arms(arms);
        self.expr(ty, ExprKind::Catch { operand, handler })
    }

    /// `operand catch { error => 1 }`.
    pub(super) fn takes(&mut self, operand: ExprId, error: DefId) -> ExprId {
        let one = self.int();
        self.arms(operand, vec![(P::Is(error), None, one)])
    }

    fn pattern(&mut self, pat: P, ty: Ty) -> PatId {
        let span = self.w.span;
        // Among errors it stands for something that is none (§9.4(3)).
        let fault = self.w.lib("Fault");
        let ty = match &pat {
            P::Is(error) | P::With(error, _) if *error == fault => self.w.lib_ty("Fault", &[]),
            _ => ty,
        };
        let kind = match pat {
            P::Any => PatKind::Wildcard,
            P::Name => {
                let name = self.w.p.name("e");
                PatKind::Bind(self.b.local(name, ty, span, LocalOrigin::Pattern))
            }
            P::Int(n) => PatKind::Literal(PatLiteral {
                negative: false,
                literal: Literal {
                    kind: LiteralKind::Int,
                    text: n.to_string().into(),
                    value: None,
                },
            }),
            P::Is(error) => PatKind::ErrorType {
                error,
                name: span,
                fields: Vec::new(),
            },
            P::With(error, fields) => {
                let mut own = Vec::new();
                for (name, pat) in fields {
                    let name = self.w.name(name);
                    own.push(FieldPat {
                        name,
                        pat: self.pattern(pat, Ty::INT),
                    });
                }
                PatKind::ErrorType {
                    error,
                    name: span,
                    fields: own,
                }
            }
            P::Or(all) => PatKind::Or(all.into_iter().map(|p| self.pattern(p, ty)).collect()),
            P::Wrong => PatKind::Error(Vec::new()),
        };
        self.b.pat(ty, span, kind)
    }

    /// An expression that was refused, around what was checked.
    pub(super) fn wrong(&mut self, parts: Vec<ExprId>) -> ExprId {
        self.expr(Ty::ERROR, ExprKind::Error(parts))
    }

    // ── Calls ──────────────────────────────────────────────────────────────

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
        let call = self.a_call(callee, args, defaults);
        self.expr(ty, ExprKind::Call(call))
    }

    pub(super) fn a_call(&self, callee: Callee, args: Vec<Arg>, defaults: Vec<u32>) -> Call {
        Call {
            callee,
            args,
            defaults,
            form: CallForm::Plain,
            name: self.w.span,
        }
    }

    fn type_of(&mut self, def: DefId) -> (Vec<Ty>, Ty) {
        let signature = self.w.p.program().def(def).kind.signature();
        let signature = signature.expect("it has a signature");
        let params = signature.params.iter().filter_map(Param::ty).collect();
        (params, signature.result.ty().expect("its result is known"))
    }

    /// Calls a function, a job or a function of a client.
    pub(super) fn call(&mut self, def: DefId, args: Vec<ExprId>) -> ExprId {
        let (params, result) = self.type_of(def);
        let callee = match &self.w.p.program().def(def).kind {
            DefKind::Job(_) => Callee::Job(def),
            DefKind::ClientFn(_) => Callee::ClientFn(def),
            _ => Callee::Function {
                def,
                type_args: Vec::new(),
            },
        };
        let left_out = (0..).take(params.len()).skip(args.len()).collect();
        let args = positional(args, ArgParam::Param);
        self.called_without(result, callee, args, left_out)
    }

    /// Names a function, or one of a client.
    pub(super) fn named(&mut self, def: DefId) -> ExprId {
        let (params, result) = self.type_of(def);
        let ty = self.w.types().function(&params, result);
        let name = match &self.w.p.program().def(def).kind {
            DefKind::ClientFn(_) => NameRef::ClientFn(def),
            _ => NameRef::Function {
                def,
                type_args: Vec::new(),
            },
        };
        self.expr(ty, ExprKind::Name(name))
    }

    pub(super) fn context(&mut self, def: DefId) -> ExprId {
        let DefKind::Context(context) = &self.w.p.program().def(def).kind else {
            panic!("it is no context");
        };
        let ty = context.ty.ty;
        self.expr(ty, ExprKind::Name(NameRef::Context(ContextRef::Def(def))))
    }

    /// The value of a [`World::top`].
    pub(super) fn of_top(&mut self, def: DefId) -> ExprId {
        let DefKind::Let(decl) = &self.w.p.program().def(def).kind else {
            panic!("it is no `let`");
        };
        let ty = decl.ty.expect("its type is known");
        self.expr(ty, ExprKind::Name(NameRef::Let(def)))
    }

    /// Names a library function without type parameters.
    pub(super) fn named_entry(&mut self, entry: EntryRef, ty: Ty) -> ExprId {
        let type_args = Vec::new();
        self.expr(ty, ExprKind::Name(NameRef::Entry { entry, type_args }))
    }

    /// `if true { then } else { other }`.
    pub(super) fn either(&mut self, then: ExprId, other: ExprId) -> ExprId {
        let ty = self.ty(then);
        let kind = ExprKind::If {
            cond: self.yes(),
            then,
            otherwise: Some(other),
        };
        self.expr(ty, kind)
    }

    /// `req`.
    pub(super) fn request(&mut self) -> ExprId {
        let ty = self.w.lib_ty("Request", &[]);
        self.expr(ty, ExprKind::Name(NameRef::Context(ContextRef::Request)))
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
        self.lambda_of(params, locals, body)
    }

    fn lambda_of(&mut self, params: &[(&str, Ty)], locals: Vec<LocalId>, body: ExprId) -> ExprId {
        // One that does not end is an `int`, so that it fits where others do.
        let result = match self.ty(body) {
            Ty::NEVER => Ty::INT,
            ty => ty,
        };
        let types: Vec<Ty> = params.iter().map(|&(_, ty)| ty).collect();
        let ty = self.w.types().function(&types, result);
        let lambda = self.b.lambda(locals, body, result, self.w.span);
        self.expr(ty, ExprKind::Lambda(lambda))
    }

    /// `() => …` for a body that is written already.
    pub(super) fn thunk(&mut self, body: ExprId) -> ExprId {
        self.lambda_of(&[], Vec::new(), body)
    }

    /// Calls a function value.
    pub(super) fn call_value(&mut self, callee: ExprId, args: Vec<ExprId>) -> ExprId {
        let result = self.result_of(callee);
        let args = positional(args, ArgParam::Position);
        self.called(result, Callee::Value(callee), args)
    }

    fn result_of(&self, function: ExprId) -> Ty {
        match self.w.p.types().kind(self.ty(function)) {
            TyKind::Function(_, result) => result,
            _ => panic!("it is no function"),
        }
    }

    /// A call of an entry of the library.
    pub(super) fn library(
        &mut self,
        entry: EntryRef,
        type_args: &[Ty],
        args: Vec<ArgValue>,
        ty: Ty,
    ) -> ExprId {
        let mut job = None;
        let args = (0..).zip(args).map(|(n, value)| {
            if let ArgValue::Job { def, .. } = value {
                let defaults = Vec::new();
                job = Some(GivenJob { def, defaults });
            }
            Arg {
                param: ArgParam::Param(n),
                label: None,
                value,
            }
        });
        let args = args.collect();
        let callee = Callee::Library {
            entry,
            type_args: type_args.to_vec(),
            job,
            choices: Vec::new(),
        };
        self.called(ty, callee, args)
    }

    /// `name(function)` for a [`World::runner`].
    pub(super) fn run(&mut self, runner: EntryRef, function: ExprId) -> ExprId {
        let result = self.result_of(function);
        self.library(runner, &[result], vec![ArgValue::Expr(function)], result)
    }

    /// `sudo(function)`.
    pub(super) fn sudo_of(&mut self, function: ExprId) -> ExprId {
        let sudo = self.w.runner("sudo", "sudo");
        self.run(sudo, function)
    }

    /// `sudo { … }` around what is written already.
    pub(super) fn sudo(&mut self, body: ExprId) -> ExprId {
        let block = self.thunk(body);
        self.sudo_of(block)
    }

    /// `part.name(function)`, for an entry that takes `() -> int` and yields
    /// nothing.
    pub(super) fn hand(&mut self, part: &str, name: &str, function: ExprId) -> ExprId {
        let ty = self.ty(function);
        let entry = self.w.plain(part, name, &[], &[ty], Ty::VOID);
        self.library(entry, &[], vec![ArgValue::Expr(function)], Ty::VOID)
    }

    // ── Streams ────────────────────────────────────────────────────────────

    /// `stream(int, function)`.
    pub(super) fn stream_of(&mut self, function: ExprId) -> ExprId {
        self.stream_with(Ty::INT, function)
    }

    /// `stream(item, function)`.
    pub(super) fn stream_with(&mut self, item: Ty, function: ExprId) -> ExprId {
        let entry = self.w.entry("stream", "stream", &[], &["T"], |w, own| {
            let sink = w.lib_ty("Sink", own);
            let body = w.types().function(&[sink], Ty::INT);
            let result = w.types().stream(own[0]);
            (vec![ParamForm::Type(0), ParamForm::Value(body)], result)
        });
        let span = self.w.span;
        let given = ArgValue::Type(TypeRef { ty: item, span });
        let ty = self.w.types().stream(item);
        self.library(entry, &[item], vec![given, ArgValue::Expr(function)], ty)
    }

    /// `stream(int) { out => … }`: `draw` gets the sink.
    pub(super) fn stream(&mut self, draw: impl FnOnce(&mut Self, LocalId) -> ExprId) -> ExprId {
        let sink = self.w.lib_ty("Sink", &[Ty::INT]);
        let body = self.lambda(&[("out", sink)], |d, params| draw(d, params[0]));
        self.stream_of(body)
    }

    /// `all.collect()`.
    pub(super) fn collect(&mut self, all: ExprId) -> ExprId {
        let entry = self.w.entry("streams", "collect", &[], &["T"], |w, own| {
            let given = w.types().stream(own[0]);
            (vec![ParamForm::Value(given)], w.types().list(own[0]))
        });
        let item = self.item(all);
        let ty = self.w.types().list(item);
        self.library(entry, &[item], vec![ArgValue::Expr(all)], ty)
    }

    fn item(&self, all: ExprId) -> Ty {
        match self.w.p.types().kind(self.ty(all)) {
            TyKind::Stream(item) | TyKind::Query(item) => item,
            _ => panic!("it has no items"),
        }
    }

    /// `for x in all { }`.
    pub(super) fn read(&mut self, all: ExprId) -> ExprId {
        let item = self.item(all);
        let name = self.w.p.name("x");
        let local = self.b.local(name, item, self.w.span, LocalOrigin::For);
        let body = self.block(Vec::new(), None);
        let kind = ExprKind::For {
            over: Over::Stream(all),
            names: vec![local],
            body,
            yields: false,
        };
        self.expr(Ty::VOID, kind)
    }

    // ── Tables ─────────────────────────────────────────────────────────────

    pub(super) fn operation(
        &mut self,
        subject: Subject,
        name: &str,
        args: Vec<Arg>,
        ty: Ty,
    ) -> ExprId {
        let name = self.w.name(name);
        let kind = ExprKind::Operation {
            subject,
            name,
            args,
            it: None,
        };
        self.expr(ty, kind)
    }

    /// `Table.name(args)`.
    pub(super) fn of_table(
        &mut self,
        table: &Tabled,
        name: &str,
        args: Vec<ExprId>,
        ty: Ty,
    ) -> ExprId {
        let span = self.w.span;
        let def = table.def;
        let args = positional(args, ArgParam::Position);
        self.operation(Subject::Table { def, span }, name, args, ty)
    }

    /// `value.name(args)`.
    pub(super) fn of_value(
        &mut self,
        value: ExprId,
        name: &str,
        args: Vec<ExprId>,
        ty: Ty,
    ) -> ExprId {
        let args = positional(args, ArgParam::Position);
        self.operation(Subject::Value(value), name, args, ty)
    }

    /// `Table.where(function)`.
    pub(super) fn where_(&mut self, table: &Tabled, function: ExprId) -> ExprId {
        let ty = self.w.types().query(table.row);
        self.of_table(table, "where", vec![function], ty)
    }

    /// `Table.limit(1)`: a query without a lambda.
    pub(super) fn query(&mut self, table: &Tabled) -> ExprId {
        let (one, ty) = (self.int(), self.w.types().query(table.row));
        self.of_table(table, "limit", vec![one], ty)
    }

    /// `Table.count()`.
    pub(super) fn count(&mut self, table: &Tabled) -> ExprId {
        self.of_table(table, "count", Vec::new(), Ty::INT)
    }

    /// `query.batches(1)`.
    pub(super) fn batches(&mut self, query: ExprId) -> ExprId {
        let item = self.item(query);
        let items = self.w.types().list(item);
        let ty = self.w.types().stream(items);
        let one = self.int();
        self.of_value(query, "batches", vec![one], ty)
    }

    /// `{ name: value, … }` with a type of its own.
    pub(super) fn record(&mut self, entries: &[(&str, ExprId)]) -> ExprId {
        let mut fields = Vec::new();
        let mut own = Vec::new();
        for &(name, value) in entries {
            let name = self.w.name(name);
            fields.push(Field::required(name.symbol, self.ty(value)));
            own.push(crate::hir::RecordEntry::Field { name, value });
        }
        let ty = self.w.types().record(&fields);
        let kind = ExprKind::Record {
            entries: own,
            defaults: Vec::new(),
        };
        self.expr(ty, kind)
    }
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
