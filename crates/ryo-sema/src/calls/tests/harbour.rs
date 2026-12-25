//! A program that has most of what a rule can ask about: tables with policies,
//! defaults and deletions that go on, contexts that build on others, a client,
//! and some functions. What its library does is read from the manifests.
//!
//! | Table | Its columns | Its policies |
//! |---|---|---|
//! | `Port` | `title` | |
//! | `Sailor` | `nick` (unique), `port`, `chief` (default), `mentor`? | |
//! | `Tally` | `n` | |
//! | `Boat` | `port` (default: the context), `label`, `made` (default: now) | `read` |
//! | `Crate` | `boat` (cascade), `owner` (default: `me`), `grams`, `stage` | `read`, `write` |
//! | `Seal` | `crate`, `grams` | |
//! | `Remark` | `boat`?, `text` | |
//! | `Check` | `boat` (cascade), `taken`, `clean` | `read` |
//! | `Spot` | `check` (cascade), `ok` | `read`, which follows `check` |

use super::errors::Errors;
use super::fixtures;
use super::fold::{Answer, Fold};
use super::world::{Draw, Made, World, positional};
use crate::calls::library::Library;
use crate::calls::{Calls, Unit};
use crate::hir::fixtures::{EntryFacts, fill_slots};
use crate::hir::{
    Arg, ArgParam, ArgValue, BodyKind, BodyOwner, Branch, Callee, Child, ClientDecl, ClientFnDecl,
    ContextRef, Conversion, DefKind, Element, ErrorSet, ExprId, ExprKind, GivenJob, Handler,
    HeaderPart, HeaderRef, Implementation, ItRole, JobDecl, LetDecl, LibraryEntry, LocalId,
    LocalOrigin, LogicOp, NameRef, OnDecl, OptionDecl, Otherwise, Parent, PartKind, PatKind,
    ProjectEntry, RecordEntry, RoutePath, Segment, SiteKind, StmtId, StmtKind, Target, TypeDecl,
    Verb, Visibility,
};
use crate::ty::{
    Column, ColumnKind, Contents, DeclKind, DefId, EntryRef, Field, Invariant, Kind, LibraryPart,
    Name, OpaqueDecl, Param, ParamDefault, ParamForm, ParamOwner, Policy, PolicyAction, ResultType,
    Signature, SiteId, TableDecl, TableKey, ToMany, Ty, TyKind, TypeParam, TypeParamDecl, TypeRef,
    Via,
};
use ryo_base::{Span, TextRange};
use ryo_sig::{Effect, Effects};
use std::collections::BTreeSet;

// ── What a test expects ────────────────────────────────────────────────────

/// What is expected of a unit. Whatever is not said is expected to be empty.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Want {
    pub(super) effects: Vec<Effect>,
    pub(super) after_commit: Vec<Effect>,
    pub(super) after_response: Vec<Effect>,
    pub(super) contexts: Vec<ContextRef>,
    pub(super) policy_contexts: Vec<ContextRef>,
    pub(super) read: Vec<DefId>,
    pub(super) written: Vec<DefId>,
    pub(super) sql: bool,
    pub(super) waits: bool,
    /// The errors that acts bring, and those thrown by name. What an operation
    /// on a table throws by itself, such as `NotFound`, is not among them: no
    /// act says it.
    pub(super) errors: Vec<DefId>,
}

fn sorted<T: Ord + Copy>(all: &[T]) -> BTreeSet<T> {
    all.iter().copied().collect()
}

/// The answers for all units of a program.
pub(super) struct Answers<'c, 'p> {
    pub(super) calls: &'c Calls<'p>,
    fold: Fold<'c, 'p>,
    errors: Errors<'c, 'p>,
}

impl<'c, 'p> Answers<'c, 'p> {
    pub(super) fn of(calls: &'c Calls<'p>, forbidden: DefId) -> Answers<'c, 'p> {
        Answers {
            calls,
            fold: Fold::of(calls),
            errors: Errors::of(calls, forbidden),
        }
    }

    pub(super) fn answer(&self, unit: Unit) -> Answer {
        self.fold.answer(unit)
    }

    pub(super) fn errors(&self, unit: Unit) -> ErrorSet {
        self.errors.answer(unit)
    }

    /// Whether the walk that fills the slots of the fixtures finds the same for
    /// these units. That is so only where the two follow the same rules: see
    /// `fixtures`.
    #[track_caller]
    pub(super) fn are_in_the_slots(&self, made: &Made, units: &[Unit]) {
        let library = made.program.library().map(|(entry, _)| {
            let info = self.calls.library().get(entry).expect("a known entry");
            EntryFacts {
                entry,
                errors: info.errors.clone(),
                effects: info.effects,
                can_wait: info.waits,
                is_test: info.is_test,
            }
        });
        let library: Vec<EntryFacts> = library.collect();
        let mut program = made.program.clone();
        fill_slots(&mut program, &library);
        for &unit in units {
            let slots = fixtures::answer(fixtures::slots(&program, unit));
            assert_eq!(self.answer(unit), slots, "{unit:?}");
        }
    }

    #[track_caller]
    pub(super) fn is(&self, unit: Unit, want: &Want) {
        let effects = |all: &[Effect]| all.iter().copied().collect::<Effects>();
        let expected = Answer {
            effects: effects(&want.effects),
            after_commit: effects(&want.after_commit),
            after_response: effects(&want.after_response),
            contexts: sorted(&want.contexts),
            policy_contexts: sorted(&want.policy_contexts),
            read: sorted(&want.read),
            written: sorted(&want.written),
            sql: want.sql,
            waits: want.waits,
        };
        assert_eq!(self.fold.answer(unit), expected);
        let errors = ErrorSet::of(want.errors.iter().copied(), false);
        assert_eq!(self.errors(unit), errors, "the errors");
    }
}

// ── The program ────────────────────────────────────────────────────────────

/// The names of the program.
#[derive(Debug, Clone, Copy)]
pub(super) struct Harbour {
    pub(super) port: DefId,
    pub(super) sailor: DefId,
    pub(super) tally: DefId,
    pub(super) boat: DefId,
    pub(super) crate_: DefId,
    pub(super) seal: DefId,
    pub(super) remark: DefId,
    pub(super) check: DefId,
    pub(super) spot: DefId,
    /// `error Full(count: int)`.
    pub(super) full: DefId,
    /// `error Lost(by: str, at: time = now())`, and its default.
    pub(super) lost: DefId,
    /// `Sailor?`, from the request.
    pub(super) caller: DefId,
    /// `Sailor`: the caller, or `Unauthorized`.
    pub(super) me: DefId,
    /// `id<Port>`, of `me`.
    pub(super) here: DefId,
    /// `str`, from the request, without a query.
    pub(super) tide: DefId,
    pub(super) unauthorized: DefId,
    pub(super) forbidden: DefId,
    pub(super) not_found: DefId,
    pub(super) invalid: DefId,
    pub(super) unavailable: DefId,
    pub(super) upstream: DefId,
    pub(super) timeout: DefId,
    pub(super) overflow: DefId,
    /// `now()`.
    pub(super) now: EntryRef,
    /// `Atom<T>`, and `get` of one.
    pub(super) atom: DefId,
    /// `Sink<T>`, to which a producer sends, and `Socket<In, Out>`.
    pub(super) sink: DefId,
    pub(super) socket: DefId,
    /// `Topic<T, K>`, and `LinkToken`.
    pub(super) topic: DefId,
    pub(super) link: DefId,
    pub(super) sessions: DefId,
    pub(super) shell: DefId,
    /// `Form<T>`.
    pub(super) form: DefId,
    pub(super) seen: DefId,
    /// `(int) -> int`: one that adds, one that may throw `Full`, and one that
    /// reads the atom.
    pub(super) bump: DefId,
    pub(super) risky: DefId,
    pub(super) peek: DefId,
    /// `(int, (int) -> int) -> int`, which calls what it is given.
    pub(super) apply: DefId,
    /// `(Boat) -> bool`, which counts its crates.
    pub(super) crowded: DefId,
    /// Functions of a client, by the way they ask: `get`, `put` and `post`.
    pub(super) latest: DefId,
    pub(super) store: DefId,
    pub(super) report: DefId,
}

/// A column that is about to be declared.
#[derive(Clone, Copy)]
pub(super) struct Col {
    name: &'static str,
    ty: Ty,
    default: bool,
    cascade: bool,
    unique: bool,
}

pub(super) fn col(name: &'static str, ty: Ty) -> Col {
    Col {
        name,
        ty,
        default: false,
        cascade: false,
        unique: false,
    }
}

impl Col {
    pub(super) fn default(self) -> Col {
        Col {
            default: true,
            ..self
        }
    }

    pub(super) fn cascade(self) -> Col {
        Col {
            cascade: true,
            ..self
        }
    }

    pub(super) fn unique(self) -> Col {
        Col {
            unique: true,
            ..self
        }
    }
}

/// The sites of a table, in the order declared.
pub(super) struct Sites {
    pub(super) defaults: Vec<SiteId>,
    pub(super) policies: Vec<SiteId>,
    pub(super) invariants: Vec<SiteId>,
}

/// How a to-many relation is found from the other side.
#[derive(Clone, Copy)]
pub(super) enum Back {
    /// By this relation of the other table.
    By(&'static str),
    /// By the rows of a third table: its relation to this one, and that to the
    /// other.
    Over(DefId, &'static str, &'static str),
}

/// An argument for an entry of the library.
#[derive(Clone, Copy)]
pub(super) enum Give {
    Value(ExprId),
    Type(Ty),
    Job(DefId),
    /// For the parameter of the job at this place.
    ToJob(u32, ExprId),
    /// For this context.
    Context(DefId, ExprId),
}

impl World {
    fn next_place(&self) -> Span {
        let start = u32::try_from(self.p.program().defs().len()).expect("a small program");
        Span::new(self.span.file, TextRange::new(start, start + 1))
    }

    /// A definition of the library: an error, or a handle with these type
    /// parameters. Those of the program come after all of them.
    pub(super) fn outside(&mut self, kind: DeclKind, name: &str, params: &[&str]) -> DefId {
        let part = LibraryPart::Prelude(self.p.name("types"));
        let span = self.next_place();
        let own = Name {
            symbol: self.p.name(name),
            span,
        };
        let parent = Parent::Library(part);
        let def = self
            .p
            .def(parent, Some(own), name, span, Visibility::Public);
        self.types().declare(def, kind, name, params);
        if kind == DeclKind::Error {
            self.fill(def, &[]);
            return def;
        }
        let opaque = OpaqueDecl {
            kind: Kind::Handle,
            encodable: false,
            fields: None,
        };
        self.types().set_contents(def, Contents::Opaque(opaque));
        let parts = params
            .iter()
            .map(|name| {
                let symbol = self.p.name(name);
                self.piece(PartKind::TypeParam, Some(symbol), None)
            })
            .collect();
        self.p.set_kind(def, DefKind::Opaque(TypeDecl { parts }));
        def
    }

    fn piece(&self, kind: PartKind, name: Option<ryo_base::Symbol>, ty: Option<Ty>) -> HeaderPart {
        let span = self.span;
        HeaderPart {
            kind,
            name: name.map(|symbol| Name { symbol, span }),
            ty: ty.map(|ty| TypeRef { ty, span }),
            span,
        }
    }

    /// An entry of a manifest, of which `sign` gives the parameters that the
    /// programs use. Each other one has a literal for its default, which does
    /// nothing. What is `written` with a dot is a module.
    pub(super) fn std(
        &mut self,
        written: &str,
        called: &str,
        type_params: &[&str],
        sign: impl FnOnce(&mut World, &[Ty]) -> (Vec<ParamForm>, Ty),
    ) -> EntryRef {
        let symbol = self.p.name(written);
        let part = match written.contains('.') {
            true => LibraryPart::Module(symbol),
            false => LibraryPart::Prelude(symbol),
        };
        let entry = EntryRef {
            part,
            name: self.p.name(called),
            overload: 0,
        };
        if self.p.program().entry(entry).is_some() {
            return entry;
        }
        let span = self.span;
        let mut own = Vec::new();
        let mut decls = Vec::new();
        for (index, name) in (0..).zip(type_params) {
            let name = Name {
                symbol: self.p.name(name),
                span,
            };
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
        let params = forms.into_iter().enumerate().map(|(n, form)| Param {
            name: Name {
                symbol: self.p.name(&format!("p{n}")),
                span,
            },
            form,
            type_span: span,
            default: ParamDefault::None,
        });
        let signature = Signature {
            type_params: decls,
            params: params.collect(),
            result: ResultType::Inferred(Some(result)),
        };
        let manifests = ryo_sig::std_library().expect("the manifests can be read");
        let is_ryo = manifests.entries().any(|(id, listed)| {
            let is_part = match id.part {
                ryo_sig::Namespace::Module { path } => path == written,
                ryo_sig::Namespace::Prelude { label } => label == written,
            };
            is_part
                && (id.name, id.overload) == (called, 0)
                && matches!(listed,
                ryo_sig::Entry::Function(function)
                    if function.implementation() == ryo_sig::Implementation::Prelude)
        });
        let implementation = match is_ryo {
            true => Implementation::Prelude { function: None },
            false => Implementation::Native,
        };
        self.p.entry(
            entry,
            LibraryEntry {
                signature,
                implementation,
            },
        );
        entry
    }

    /// The same for one that has values for parameters and no type parameter.
    pub(super) fn plain(&mut self, part: &str, name: &str, params: &[Ty], ty: Ty) -> EntryRef {
        let forms = params.iter().copied().map(ParamForm::Value).collect();
        self.std(part, name, &[], |_, _| (forms, ty))
    }

    pub(super) fn id_of(&mut self, table: DefId) -> Ty {
        let row = self.row(table);
        self.types().id(row)
    }

    /// Defines tables that may name each other.
    pub(super) fn tables<const N: usize>(&mut self, names: [&str; N]) -> [DefId; N] {
        names.map(|name| self.declare(DeclKind::Table, name, &[]))
    }

    /// Says what a table has. The type of a relation is the row, as written.
    /// `many` names a relation, the other table, and the column that leads
    /// back.
    pub(super) fn has(
        &mut self,
        def: DefId,
        columns: &[Col],
        many: &[(&str, DefId, Back)],
        policies: &[PolicyAction],
    ) -> Sites {
        self.has_lines(def, columns, many, policies, 0)
    }

    /// The same for one that has so many invariants too.
    pub(super) fn has_lines(
        &mut self,
        def: DefId,
        columns: &[Col],
        many: &[(&str, DefId, Back)],
        policies: &[PolicyAction],
        lines: usize,
    ) -> Sites {
        let mut sites = Sites {
            defaults: Vec::new(),
            policies: Vec::new(),
            invariants: Vec::new(),
        };
        let mut parts = Vec::new();
        let mut decls = Vec::new();
        for column in columns {
            let name = self.p.name(column.name);
            parts.push(self.piece(PartKind::Column, Some(name), Some(column.ty)));
            let types = self.p.types();
            let is_nullable = types.is_nullable(column.ty);
            let target = types.row_table(types.without_null(column.ty));
            let ty = target.map_or(column.ty, |target| {
                let id = self.id_of(target);
                match is_nullable {
                    true => self.types().nullable(id),
                    false => id,
                }
            });
            let cascade = column.cascade;
            let default = column.default.then(|| {
                let kind = SiteKind::FieldDefault {
                    case: None,
                    field: name,
                };
                self.p.site(def, kind, self.span)
            });
            sites.defaults.extend(default);
            decls.push(Column {
                name,
                ty,
                kind: target.map_or(ColumnKind::Stored, |target| ColumnKind::ToOne {
                    target,
                    cascade,
                }),
                default,
                unique: column.unique,
                stored_name: None,
            });
        }
        let mut relations = Vec::new();
        for &(name, target, back) in many {
            let name = self.p.name(name);
            let via = match back {
                Back::By(field) => Via::Field(self.p.name(field)),
                Back::Over(table, near, far) => Via::Table {
                    table,
                    near: self.p.name(near),
                    far: self.p.name(far),
                },
            };
            let row = self.row(target);
            let rows = self.types().list(row);
            parts.push(self.piece(PartKind::ToMany, Some(name), Some(rows)));
            relations.push(ToMany { name, target, via });
        }
        let mut own = Vec::new();
        for &action in policies {
            parts.push(self.piece(PartKind::Policy(action), None, None));
            let site = self.p.site(def, SiteKind::Policy(action), self.span);
            sites.policies.push(site);
            own.push(Policy { action, site });
        }
        for _ in 0..lines {
            parts.push(self.piece(PartKind::Invariant, None, None));
            let site = self.p.site(def, SiteKind::Invariant, self.span);
            sites.invariants.push(site);
        }
        let invariants = sites.invariants.iter().map(|&site| Invariant {
            site,
            message: "it does not hold".into(),
        });
        let table = TableDecl {
            stored_name: None,
            key: TableKey::Generated,
            columns: decls,
            many: relations,
            uniques: Vec::new(),
            indexes: Vec::new(),
            policies: own,
            invariants: invariants.collect(),
        };
        self.types().set_contents(def, Contents::Table(table));
        self.p.set_kind(def, DefKind::Table(TypeDecl { parts }));
        sites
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

    /// A function whose last parameters have defaults: the site of each, whose
    /// body the caller writes.
    pub(super) fn with_defaults(
        &mut self,
        name: &str,
        params: &[(&str, Ty)],
        defaults: usize,
        result: Ty,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> (DefId, Vec<SiteId>) {
        let def = self.define(name);
        let first = params.len() - defaults;
        let mut sites = Vec::new();
        let mut all = Vec::new();
        for (n, &(name, ty)) in params.iter().enumerate() {
            let default = match n >= first {
                true => {
                    let kind = SiteKind::ParamDefault(u32::try_from(n).expect("few parameters"));
                    let site = self.p.site(def, kind, self.span);
                    sites.push(site);
                    ParamDefault::Site(site)
                }
                false => ParamDefault::None,
            };
            all.push((name, ty, default));
        }
        self.signature(def, &[], &all, result);
        self.body(BodyOwner::Def(def), BodyKind::Function, &[], result, |d| {
            d.take(params);
            draw(d)
        });
        (def, sites)
    }

    /// `let name = …` at the top of a file.
    pub(super) fn constant(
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

    /// A client with these functions, each with one parameter.
    pub(super) fn client<const N: usize>(
        &mut self,
        functions: [(&str, Verb, Ty, Ty, Effect); N],
        errors: &[DefId],
    ) -> [DefId; N] {
        let client = self.define("sky");
        let span = self.span;
        let defs = functions.map(|(name, ..)| {
            let span = self.next_place();
            let own = Name {
                symbol: self.p.name(name),
                span,
            };
            let parent = Parent::Def(client);
            self.p
                .def(parent, Some(own), name, span, Visibility::Module)
        });
        self.p.set_kind(
            client,
            DefKind::Client(ClientDecl {
                options: Vec::new(),
                functions: defs.to_vec(),
            }),
        );
        for (def, (name, verb, param, result, effect)) in defs.into_iter().zip(functions) {
            let param = Param {
                name: self.name("x"),
                form: ParamForm::Value(param),
                type_span: span,
                default: ParamDefault::None,
            };
            let signature = Signature {
                type_params: Vec::new(),
                params: vec![param],
                result: ResultType::Inferred(Some(result)),
            };
            let text = name.into();
            let path = RoutePath {
                segments: vec![Segment::Literal { text, span }],
                span,
            };
            let decl = ClientFnDecl {
                signature,
                verb,
                path,
                origins: vec![None],
                options: Vec::new(),
                errors: Some(ErrorSet::of(errors.iter().copied(), false)),
                effects: Some(Effects::NONE.with(effect)),
            };
            self.p.set_kind(def, DefKind::ClientFn(decl));
        }
        defs
    }

    /// Gives a function of a client one parameter more, which has a default.
    pub(super) fn default_of_client(
        &mut self,
        def: DefId,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) {
        let DefKind::ClientFn(client) = &self.p.program().def(def).kind else {
            panic!("it is no function of a client");
        };
        let mut client = client.clone();
        let n = u32::try_from(client.signature.params.len()).expect("few parameters");
        let site = self.p.site(def, SiteKind::ParamDefault(n), self.span);
        client.signature.params.push(Param {
            name: self.name("more"),
            form: ParamForm::Value(Ty::INT),
            type_span: self.span,
            default: ParamDefault::Site(site),
        });
        client.origins.push(None);
        self.p.set_kind(def, DefKind::ClientFn(client));
        self.default(site, Ty::INT, draw);
    }

    /// A job with these parameters, of which the last `defaults` have one.
    pub(super) fn job(
        &mut self,
        name: &str,
        params: &[(&str, Ty)],
        defaults: usize,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> (DefId, Vec<SiteId>) {
        let def = self.define(name);
        let first = params.len() - defaults;
        let mut sites = Vec::new();
        let mut own = Vec::new();
        for (n, &(name, ty)) in params.iter().enumerate() {
            let default = (n >= first).then(|| {
                let kind = SiteKind::ParamDefault(u32::try_from(n).expect("few parameters"));
                self.p.site(def, kind, self.span)
            });
            sites.extend(default);
            own.push(Param {
                name: self.name(name),
                form: ParamForm::Value(ty),
                type_span: self.span,
                default: default.map_or(ParamDefault::None, ParamDefault::Site),
            });
        }
        let signature = Signature {
            type_params: Vec::new(),
            params: own,
            result: ResultType::Inferred(Some(Ty::VOID)),
        };
        let options = Vec::new();
        self.p
            .set_kind(def, DefKind::Job(JobDecl { signature, options }));
        self.body(BodyOwner::Def(def), BodyKind::Job, &[], Ty::VOID, |d| {
            d.take(params);
            draw(d)
        });
        (def, sites)
    }

    /// What an invariant asks.
    pub(super) fn invariant(&mut self, line: SiteId, draw: impl FnOnce(&mut Draw<'_>) -> ExprId) {
        let owner = BodyOwner::Site(line);
        self.body(owner, BodyKind::Invariant, &[], Ty::BOOL, draw);
    }

    /// A handler of an event, which is the type of a record. With a `function`
    /// it is the one written by its name.
    pub(super) fn handler(
        &mut self,
        event: Ty,
        function: Option<DefId>,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> DefId {
        let of = |w: &World, target| HeaderRef {
            name: w.p.program().def(target).name.expect("it has a name"),
            target: Target::Def(target),
        };
        let TyKind::Declared(declared, _) = self.p.types().kind(event) else {
            panic!("the event is a record");
        };
        let decl = OnDecl {
            event: of(self, declared),
            param: function.is_none().then(|| self.name("e")),
            options: Vec::new(),
            handler: function.map(|function| of(self, function)),
        };
        let def = self.define_without_name_here();
        self.p.set_kind(def, DefKind::On(decl));
        let owner = BodyOwner::Def(def);
        self.body(owner, BodyKind::Handler, &[], Ty::VOID, |d| {
            d.take(&[("e", event)]);
            draw(d)
        });
        def
    }

    /// The end of a program whose library is the one of the manifests.
    pub(super) fn with_manifests(self) -> Made {
        let mut p = self.p;
        assert_eq!(p.types_mut().settle(), [], "an alias reaches itself");
        let program = p.finish();
        let program = program.unwrap_or_else(|errors| panic!("{errors:#?}"));
        let manifests = ryo_sig::std_library().expect("the manifests can be read");
        let library = Library::read(&program, manifests);
        for (entry, _) in program.library() {
            let name = program.types.show_entry(entry);
            assert!(library.get(entry).is_some(), "no manifest has {name}");
        }
        Made { program, library }
    }
}

impl Harbour {
    pub(super) fn new() -> (World, Harbour) {
        let mut w = World::for_definitions(200);
        let error = |w: &mut World, name| w.outside(DeclKind::Error, name, &[]);
        let unauthorized = error(&mut w, "Unauthorized");
        let forbidden = error(&mut w, "Forbidden");
        let not_found = error(&mut w, "NotFound");
        let invalid = error(&mut w, "Invalid");
        let unavailable = error(&mut w, "Unavailable");
        let upstream = error(&mut w, "Upstream");
        let timeout = error(&mut w, "Timeout");
        let overflow = error(&mut w, "Overflow");
        let request = w.outside(DeclKind::Opaque, "Request", &[]);
        let atom = w.outside(DeclKind::Opaque, "Atom", &["T"]);
        let sink = w.outside(DeclKind::Opaque, "Sink", &["T"]);
        let socket = w.outside(DeclKind::Opaque, "Socket", &["In", "Out"]);
        let topic = w.outside(DeclKind::Opaque, "Topic", &["T", "K"]);
        let link = w.outside(DeclKind::Opaque, "LinkToken", &[]);
        let sessions = w.outside(DeclKind::Opaque, "Sessions", &["U"]);
        let shell = w.outside(DeclKind::Opaque, "Sh", &[]);
        let form = w.outside(DeclKind::Opaque, "Form", &["T"]);

        let names = [
            "Port", "Sailor", "Tally", "Boat", "Crate", "Seal", "Remark", "Check", "Spot",
        ];
        let tables = w.tables(names);
        let [port, sailor, tally, boat, crate_, seal, remark, check, spot] = tables;
        let rows = tables.map(|table| w.row(table));
        let [
            port_row,
            sailor_row,
            _,
            boat_row,
            crate_row,
            _,
            _,
            check_row,
            _,
        ] = rows;
        let some_sailor = w.types().nullable(sailor_row);
        let some_boat = w.types().nullable(boat_row);
        let (read, write) = (PolicyAction::Read, PolicyAction::Write);
        let sailors = [("sailors", sailor, Back::By("port"))];
        w.has(port, &[col("title", Ty::STR)], &sailors, &[]);
        let sailors = [
            col("nick", Ty::STR).unique(),
            col("port", port_row),
            col("chief", Ty::BOOL).default(),
            col("mentor", some_sailor),
        ];
        let sailors = w.has(sailor, &sailors, &[], &[]);
        w.has(tally, &[col("n", Ty::INT)], &[], &[]);
        let boats = [
            col("port", port_row).default(),
            col("label", Ty::STR),
            col("made", Ty::TIME).default(),
        ];
        let many = [
            ("crates", crate_, Back::By("boat")),
            ("remarks", remark, Back::By("boat")),
        ];
        let boats = w.has(boat, &boats, &many, &[read]);
        let crates = [
            col("boat", boat_row).cascade(),
            col("owner", sailor_row).default(),
            col("grams", Ty::INT).default(),
            col("stage", Ty::INT).default(),
        ];
        let crates = w.has(crate_, &crates, &[], &[read, write]);
        let seals = [col("crate", crate_row), col("grams", Ty::INT)];
        w.has(seal, &seals, &[], &[]);
        let remarks = [col("boat", some_boat), col("text", Ty::STR)];
        w.has(remark, &remarks, &[], &[]);
        let checks = [
            col("boat", boat_row).cascade(),
            col("taken", Ty::STR),
            col("clean", Ty::BOOL),
        ];
        let checks = w.has(check, &checks, &[], &[read]);
        let spots = [col("check", check_row).cascade(), col("ok", Ty::BOOL)];
        let spots = w.has(spot, &spots, &[], &[read]);

        let full = w.declare(DeclKind::Error, "Full", &[]);
        let count = w.p.name("count");
        w.fill(full, &[Field::required(count, Ty::INT)]);
        let lost = w.declare(DeclKind::Error, "Lost", &[]);
        let (by, at) = (w.p.name("by"), w.p.name("at"));
        let kind = SiteKind::FieldDefault {
            case: None,
            field: at,
        };
        let lost_at = w.p.site(lost, kind, w.span);
        let used = w.types().site_use(lost_at, &[]);
        let fields = [
            Field::required(by, Ty::STR),
            Field::defaulted(at, Ty::TIME, used),
        ];
        w.fill(lost, &fields);
        let now = w.plain("time", "now", &[], Ty::TIME);

        let port_id = w.id_of(port);
        let sailor_id = w.id_of(sailor);
        let caller = w.context("caller", some_sailor, |d| {
            let request = d.request(request);
            let request = d.stmt(request);
            let one = d.of_table(sailor, "first", Vec::new(), some_sailor);
            d.block(vec![request], Some(one))
        });
        let me = w.context("me", sailor_row, |d| {
            let caller = d.context(caller);
            let error = d.error(unauthorized, Vec::new(), Vec::new());
            let throw = d.throw(error);
            d.or(caller, throw)
        });
        let here = w.context("here", port_id, |d| {
            let me = d.context(me);
            d.field(me, "port", port_id)
        });
        let tide = w.context("tide", Ty::STR, |d| {
            let request = d.request(request);
            let request = d.stmt(request);
            let text = d.text();
            d.block(vec![request], Some(text))
        });

        w.default(sailors.defaults[0], Ty::BOOL, |d| d.no());
        w.default(boats.defaults[0], port_id, |d| d.context(here));
        w.default(boats.defaults[1], Ty::TIME, |d| {
            d.std(now, &[], &[], Ty::TIME)
        });
        w.default(crates.defaults[0], sailor_id, |d| {
            let me = d.context(me);
            d.id_of_row(me)
        });
        w.default(crates.defaults[1], Ty::INT, |d| d.int());
        w.default(crates.defaults[2], Ty::INT, |d| d.int());
        w.default(lost_at, Ty::TIME, |d| d.std(now, &[], &[], Ty::TIME));
        w.policy(boat, boats.policies[0], |d, it| {
            let port = d.field(it, "port", port_id);
            let here = d.context(here);
            d.equal(port, here)
        });
        for (n, &site) in crates.policies.iter().enumerate() {
            w.policy(crate_, site, |d, it| {
                let owner = d.field(it, "owner", sailor_id);
                let own = d.context(me);
                let own = d.id_of_row(own);
                let is_own = d.equal(owner, own);
                if n == 0 {
                    return is_own;
                }
                let me = d.context(me);
                let chief = d.field(me, "chief", Ty::BOOL);
                d.logic(LogicOp::And, is_own, chief)
            });
        }
        w.policy(check, checks.policies[0], |d, it| {
            let taken = d.field(it, "taken", Ty::STR);
            let tide = d.context(tide);
            d.equal(taken, tide)
        });
        w.policy(spot, spots.policies[0], |d, it| {
            let ok = d.field(it, "ok", Ty::BOOL);
            let it = d.again(it);
            let check = d.relation(it, "check", check_row);
            let clean = d.field(check, "clean", Ty::BOOL);
            d.logic(LogicOp::And, ok, clean)
        });

        let atom_of_int = w.types().declared(atom, &[Ty::INT]);
        let make = w.std("turns_app", "atom", &["T"], |w, own| {
            let atom = w.types().declared(atom, own);
            (vec![ParamForm::Value(own[0])], atom)
        });
        let seen = w.constant("seen", atom_of_int, |d| {
            let zero = d.int();
            d.std(make, &[Ty::INT], &[Give::Value(zero)], atom_of_int)
        });
        let get = w.std("turns_app", "get", &["T"], |w, own| {
            let atom = w.types().declared(atom, own);
            (vec![ParamForm::Value(atom)], own[0])
        });
        let one = [("n", Ty::INT)];
        let bump = w.function("bump", &one, Ty::INT, |d| d.param(0));
        let risky = w.function("risky", &one, Ty::INT, |d| {
            let count = d.param(0);
            let error = d.error(full, vec![count], Vec::new());
            let throw = d.throw(error);
            let (is_bad, n) = (d.yes(), d.param(0));
            d.choose(is_bad, throw, n)
        });
        let peek = w.function("peek", &one, Ty::INT, |d| {
            let seen = d.constant(seen);
            d.std(get, &[Ty::INT], &[Give::Value(seen)], Ty::INT)
        });
        let to_int = w.types().function(&[Ty::INT], Ty::INT);
        let apply = w.function("apply", &[("n", Ty::INT), ("f", to_int)], Ty::INT, |d| {
            let (n, f) = (d.param(0), d.param(1));
            d.call_value(f, vec![n])
        });
        let crowded = w.function("crowded", &[("b", boat_row)], Ty::BOOL, |d| {
            let boat = d.param(0);
            let count = d.crates_of(boat, crate_);
            let one = d.int();
            d.equal(count, one)
        });
        let functions = [
            ("latest", Verb::Get, Ty::STR, Ty::INT, Effect::NetRead),
            ("store", Verb::Put, Ty::INT, Ty::VOID, Effect::NetIdem),
            ("report", Verb::Post, Ty::INT, Ty::VOID, Effect::NetWrite),
        ];
        let [latest, store, report] = w.client(functions, &[upstream, timeout]);
        let harbour = Harbour {
            port,
            sailor,
            tally,
            boat,
            crate_,
            seal,
            remark,
            check,
            spot,
            full,
            lost,
            caller,
            me,
            here,
            tide,
            unauthorized,
            forbidden,
            not_found,
            invalid,
            unavailable,
            upstream,
            timeout,
            overflow,
            now,
            atom,
            sink,
            socket,
            topic,
            link,
            sessions,
            shell,
            form,
            seen,
            bump,
            risky,
            peek,
            apply,
            crowded,
            latest,
            store,
            report,
        };
        (w, harbour)
    }

    /// All that a read of `me` reaches, itself included.
    pub(super) fn by_me(&self) -> Vec<ContextRef> {
        vec![
            ContextRef::Def(self.me),
            ContextRef::Def(self.caller),
            ContextRef::Request,
        ]
    }

    /// The same for `here`.
    pub(super) fn by_here(&self) -> Vec<ContextRef> {
        let mut all = self.by_me();
        all.push(ContextRef::Def(self.here));
        all
    }

    /// The same for `tide`.
    pub(super) fn by_tide(&self) -> Vec<ContextRef> {
        vec![ContextRef::Def(self.tide), ContextRef::Request]
    }
}

impl Draw<'_> {
    pub(super) fn request(&mut self, request: DefId) -> ExprId {
        let ty = self.w.types().declared(request, &[]);
        self.expr(ty, ExprKind::Name(NameRef::Context(ContextRef::Request)))
    }

    /// Reads a `let` from the top of a file.
    pub(super) fn constant(&mut self, def: DefId) -> ExprId {
        let DefKind::Let(decl) = &self.w.p.program().def(def).kind else {
            panic!("it is no `let`");
        };
        let ty = decl.ty.expect("its type is known");
        self.expr(ty, ExprKind::Name(NameRef::Let(def)))
    }

    /// Reads the local that `expr` reads, once more.
    pub(super) fn again(&mut self, expr: ExprId) -> ExprId {
        let ExprKind::Local(local) = self.b.exprs()[expr].kind else {
            panic!("it reads no local");
        };
        self.local(local)
    }

    pub(super) fn throw(&mut self, error: ExprId) -> ExprId {
        self.expr(Ty::NEVER, ExprKind::Throw(error))
    }

    /// `Name(args)` of an error, without the fields with these numbers.
    pub(super) fn error(&mut self, def: DefId, args: Vec<ExprId>, left_out: Vec<u32>) -> ExprId {
        let ty = self.w.types().declared(def, &[]);
        let args = positional(args, ArgParam::Param);
        self.called_without(ty, Callee::Error(def), args, left_out)
    }

    pub(super) fn logic(&mut self, op: LogicOp, left: ExprId, right: ExprId) -> ExprId {
        self.expr(Ty::BOOL, ExprKind::Logic { op, left, right })
    }

    /// `value ?? other`.
    pub(super) fn or(&mut self, left: ExprId, right: ExprId) -> ExprId {
        let ty = self.w.p.types().without_null(self.ty(left));
        let op = LogicOp::Coalesce;
        self.expr(ty, ExprKind::Logic { op, left, right })
    }

    /// `if cond { then } else { other }`, of the type of `other`.
    pub(super) fn choose(&mut self, cond: ExprId, then: ExprId, other: ExprId) -> ExprId {
        let ty = self.ty(other);
        let kind = ExprKind::If {
            cond,
            then,
            otherwise: Some(other),
        };
        self.expr(ty, kind)
    }

    /// The row where its id is expected.
    pub(super) fn id_of_row(&mut self, operand: ExprId) -> ExprId {
        let row = self.ty(operand);
        let ty = self.w.types().id(row);
        let conversion = Conversion::RowToId;
        self.expr(
            ty,
            ExprKind::Convert {
                operand,
                conversion,
            },
        )
    }

    /// A relation that is followed: `ty` is the other row, or a query of them.
    pub(super) fn relation(&mut self, subject: ExprId, name: &str, ty: Ty) -> ExprId {
        let name = self.w.p.name(name);
        self.expr(ty, ExprKind::Relation { subject, name })
    }

    /// `subject?.…`: `draw` writes what is read from the value behind it.
    pub(super) fn guarded(
        &mut self,
        subject: ExprId,
        draw: impl FnOnce(&mut Self, ExprId) -> ExprId,
    ) -> ExprId {
        let ty = self.w.p.types().without_null(self.ty(subject));
        let name = self.w.p.name("it");
        let receiver = self.b.local(name, ty, self.w.span, LocalOrigin::Receiver);
        let value = self.local(receiver);
        let access = draw(self, value);
        let ty = self.ty(access);
        let ty = self.w.types().nullable(ty);
        let kind = ExprKind::Safe {
            subject,
            receiver,
            access,
        };
        self.expr(ty, kind)
    }

    /// `boat.crates.count()`.
    pub(super) fn crates_of(&mut self, boat: ExprId, crate_: DefId) -> ExprId {
        let row = self.w.row(crate_);
        let ty = self.w.types().query(row);
        let crates = self.relation(boat, "crates", ty);
        self.of_value(crates, "count", Vec::new(), Ty::INT)
    }

    /// A call of an entry of the library.
    pub(super) fn std(
        &mut self,
        entry: EntryRef,
        type_args: &[Ty],
        args: &[Give],
        ty: Ty,
    ) -> ExprId {
        let mut job = None;
        let mut given = Vec::new();
        let span = self.w.span;
        for (n, &arg) in (0..).zip(args) {
            let (param, value) = match arg {
                Give::Value(value) => (ArgParam::Param(n), ArgValue::Expr(value)),
                Give::Type(ty) => (ArgParam::Param(n), ArgValue::Type(TypeRef { ty, span })),
                Give::Job(def) => {
                    let signature = self.w.p.program().def(def).kind.signature();
                    let params = &signature.expect("it is a job").params;
                    let is_given = |place| {
                        let is_it = |arg: &Give| matches!(arg, Give::ToJob(n, _) if *n == place);
                        args.iter().any(is_it)
                    };
                    let left_out = (0..).zip(params).filter(|&(place, _)| !is_given(place));
                    let has_default = |param: &Param| param.default != ParamDefault::None;
                    let defaults = left_out.filter(|(_, param)| has_default(param));
                    let defaults = defaults.map(|(place, _)| place).collect();
                    job = Some(GivenJob { def, defaults });
                    (ArgParam::Param(n), ArgValue::Job { def, span })
                }
                Give::ToJob(place, value) => (ArgParam::JobParam(place), ArgValue::Expr(value)),
                Give::Context(context, value) => {
                    let context = ArgParam::Context(ContextRef::Def(context));
                    (context, ArgValue::Expr(value))
                }
            };
            let label = None;
            given.push(Arg {
                param,
                label,
                value,
            });
        }
        let callee = Callee::Library {
            entry,
            type_args: type_args.to_vec(),
            job,
            choices: Vec::new(),
        };
        self.called(ty, callee, given)
    }

    /// Calls a function of a client.
    pub(super) fn ask(&mut self, def: DefId, args: Vec<ExprId>) -> ExprId {
        let signature = self.w.p.program().def(def).kind.signature();
        let result = signature.and_then(|signature| signature.result.ty());
        let args = positional(args, ArgParam::Param);
        self.called(result.expect("it has one"), Callee::ClientFn(def), args)
    }

    /// Names a function of a client.
    pub(super) fn asker(&mut self, def: DefId) -> ExprId {
        let signature = self.w.p.program().def(def).kind.signature();
        let signature = signature.expect("it has one");
        let params: Vec<Ty> = signature.params.iter().filter_map(Param::ty).collect();
        let result = signature.result.ty().expect("it is known");
        let ty = self.w.types().function(&params, result);
        self.expr(ty, ExprKind::Name(NameRef::ClientFn(def)))
    }

    /// Calls a function without its parameters with these numbers.
    pub(super) fn call_without(&mut self, def: DefId, args: Vec<ExprId>, left: Vec<u32>) -> ExprId {
        let signature = self.w.p.program().def(def).kind.signature();
        let result = signature.and_then(|signature| signature.result.ty());
        let type_args = Vec::new();
        let callee = Callee::Function { def, type_args };
        let args = positional(args, ArgParam::Param);
        self.called_without(result.expect("it is known"), callee, args, left)
    }

    /// `{ name: value, … }` with a type of its own.
    pub(super) fn record(&mut self, entries: &[(&str, ExprId)]) -> ExprId {
        let mut fields = Vec::new();
        let mut own = Vec::new();
        for &(name, value) in entries {
            let name = self.w.name(name);
            fields.push(Field::required(name.symbol, self.ty(value)));
            own.push(RecordEntry::Field { name, value });
        }
        let ty = self.w.types().record(&fields);
        let kind = ExprKind::Record {
            entries: own,
            defaults: Vec::new(),
        };
        self.expr(ty, kind)
    }

    /// The same as a `ty`, without the fields with these numbers.
    pub(super) fn record_as(
        &mut self,
        ty: Ty,
        entries: &[(&str, ExprId)],
        defaults: Vec<u32>,
    ) -> ExprId {
        let entries = entries
            .iter()
            .map(|&(name, value)| RecordEntry::Field {
                name: self.w.name(name),
                value,
            })
            .collect();
        self.expr(ty, ExprKind::Record { entries, defaults })
    }

    /// `subject.{ … }`: `draw` writes the entries from the row, or from one of
    /// the query, and gives the type of what is made of one.
    pub(super) fn projected(
        &mut self,
        subject: ExprId,
        draw: impl FnOnce(&mut Self, LocalId) -> Vec<(&'static str, ExprId)>,
    ) -> ExprId {
        let of = self.w.p.types().without_null(self.ty(subject));
        let row = match self.w.p.types().kind(of) {
            TyKind::Query(row) => row,
            _ => of,
        };
        let name = self.w.p.name("it");
        let origin = LocalOrigin::It(ItRole::Subject);
        let it = self.b.local(name, row, self.w.span, origin);
        let mut fields = Vec::new();
        let mut entries = Vec::new();
        for (name, value) in draw(self, it) {
            let name = self.w.name(name);
            let ty = self.ty(value);
            let ty = match self.w.p.types().kind(ty) {
                TyKind::Query(row) => self.w.types().list(row),
                _ => ty,
            };
            fields.push(Field::required(name.symbol, ty));
            entries.push(ProjectEntry::Field { name, value });
        }
        let is_nullable = self.w.p.types().is_nullable(self.ty(subject));
        let types = self.w.types();
        let mut ty = types.record(&fields);
        if row != of {
            ty = types.query(ty);
        }
        if is_nullable {
            ty = types.nullable(ty);
        }
        let kind = ExprKind::Project {
            subject,
            it,
            entries,
        };
        self.expr(ty, kind)
    }

    /// `parallel { let name = value … }`: the statement, and the locals.
    pub(super) fn parallel(&mut self, values: &[ExprId]) -> (StmtId, Vec<LocalId>) {
        let span = self.w.span;
        let mut locals = Vec::new();
        let mut all = Vec::new();
        for &value in values {
            let ty = self.ty(value);
            let lambda = self.b.lambda(Vec::new(), value, ty, span);
            let name = self.w.p.name("part");
            let local = self.b.local(name, ty, span, LocalOrigin::Let);
            let pat = self.b.pat(ty, span, PatKind::Bind(local));
            locals.push(local);
            all.push(Branch {
                pat: Some(pat),
                ty: None,
                lambda,
                span,
            });
        }
        (self.b.stmt(span, StmtKind::Parallel(all)), locals)
    }

    /// `operand catch _ => other`.
    pub(super) fn rescued(&mut self, operand: ExprId, other: ExprId) -> ExprId {
        let ty = self.ty(operand);
        let handler = Handler::All {
            error: None,
            body: other,
        };
        self.expr(ty, ExprKind::Catch { operand, handler })
    }

    /// `require cond`, or with an error after `else`.
    pub(super) fn demand(&mut self, cond: ExprId, otherwise: Otherwise) -> StmtId {
        let kind = StmtKind::Require { cond, otherwise };
        self.b.stmt(self.w.span, kind)
    }

    pub(super) fn defer(&mut self, expr: ExprId) -> StmtId {
        self.b.stmt(self.w.span, StmtKind::Defer(expr))
    }
}

impl Draw<'_> {
    /// `<p>{hole}…</p>`.
    pub(super) fn element(&mut self, holes: Vec<ExprId>) -> ExprId {
        let element = Element {
            name: self.w.name("p"),
            attrs: Vec::new(),
            children: holes.into_iter().map(Child::Hole).collect(),
        };
        self.expr(Ty::HTML, ExprKind::Element(element))
    }
}

/// What a route is in the test program.
pub(super) struct Path<'a> {
    pub(super) verb: Verb,
    /// The parameters that stand in the path, and the others with the site of
    /// a default.
    pub(super) path: &'a [(&'a str, Ty)],
    pub(super) rest: &'a [(&'a str, Ty, Option<SiteId>)],
}

impl World {
    /// The header of a route. Its options and its body are the caller's.
    pub(super) fn path(&mut self, def: DefId, path: &Path<'_>, options: Vec<OptionDecl>) {
        let mut params: Vec<_> = path
            .path
            .iter()
            .map(|&(name, ty)| (name, ty, None))
            .collect();
        params.extend(path.rest);
        self.route_header(def, path.verb, &params, options, None);
        let span = self.span;
        let own: Vec<Name> = path.path.iter().map(|(name, _)| self.name(name)).collect();
        let segments = own
            .into_iter()
            .map(|name| Segment::Param { name, field: None });
        self.change_route(def, |route| {
            route.path = RoutePath {
                segments: segments.collect(),
                span,
            };
        });
    }

    /// A route without options.
    pub(super) fn route(
        &mut self,
        path: &Path<'_>,
        result: Ty,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> DefId {
        let def = self.define_without_name_here();
        self.path(def, path, Vec::new());
        let mut params: Vec<_> = path.path.to_vec();
        params.extend(path.rest.iter().map(|&(name, ty, _)| (name, ty)));
        self.body(BodyOwner::Def(def), BodyKind::Route, &[], result, |d| {
            d.take(&params);
            draw(d)
        });
        def
    }

    /// The site of the default of parameter `n` of a route.
    pub(super) fn default_of(&mut self, route: DefId, n: u32) -> SiteId {
        self.p.site(route, SiteKind::ParamDefault(n), self.span)
    }
}
