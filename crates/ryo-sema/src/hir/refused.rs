//! Every way in which hand-written HIR can be malformed, and what refuses it.

use super::*;
use crate::ty::{
    CaseDecl, Column, ColumnKind, Contents, DeclKind, DefId, EntryRef, ErrorDecl, Field, Id, IdMap,
    Kind, LibraryPart, MapIds, Name, OpaqueDecl, Param, ParamDefault, ParamForm, ParamOwner,
    RecordDecl, ResultType, Signature, SiteId, TableDecl, TableKey, ToMany, Ty, TypeParam,
    TypeParamDecl, TypeRef, Types, Via,
};
use ryo_base::{FileId, SourceDb, Span, Symbol, TextRange};
use std::collections::BTreeSet;

const TEXT: &str = "0123456789012345678901234567890123456789012345678901234567890123456789";

/// A small program with one definition of most kinds. The body under test is
/// that of `main`.
pub(super) struct World {
    pub(super) p: ProgramBuilder,
    pub(super) file: FileId,
    pub(super) other: FileId,
    pub(super) module: ModuleId,
    pub(super) record: DefId,
    pub(super) default: SiteId,
    pub(super) choice: DefId,
    pub(super) error: DefId,
    pub(super) table: DefId,
    pub(super) owner: DefId,
    pub(super) any_error: DefId,
    pub(super) fault: DefId,
    /// `Atom` with one type parameter, a handle of the library.
    pub(super) atom: DefId,
    /// `Response`, what a route yields.
    pub(super) response: DefId,
    pub(super) function: DefId,
    pub(super) second: SiteId,
    pub(super) job: DefId,
    pub(super) route: DefId,
    pub(super) main: DefId,
    pub(super) push: EntryRef,
    pub(super) pick: EntryRef,
    pub(super) decode: EntryRef,
    pub(super) enqueue: EntryRef,
}

impl World {
    pub(super) fn new() -> World {
        let mut sources = SourceDb::new();
        let file = sources.add("a.ryo", TEXT).unwrap();
        let other = sources.add("b.ryo", TEXT).unwrap();
        let mut p = ProgramBuilder::new();
        let at = |start: u32| Span::new(file, TextRange::new(start, start + 1));
        let prelude = LibraryPart::Prelude(p.name("t"));
        let any_error = p.def(
            Parent::Library(prelude),
            None,
            "Error",
            at(0),
            Visibility::Public,
        );
        let fault = p.def(
            Parent::Library(prelude),
            None,
            "Fault",
            at(1),
            Visibility::Public,
        );
        let atom = p.def(
            Parent::Library(prelude),
            None,
            "Atom",
            at(2),
            Visibility::Public,
        );
        let response = p.def(
            Parent::Library(prelude),
            None,
            "Response",
            at(3),
            Visibility::Public,
        );
        let package = p.package("app", "1");
        let files = vec![ModuleFile {
            file,
            name: "a.ryo".into(),
        }];
        let module = p.module(package, "", files);
        let mut defs = Vec::new();
        for (n, name) in ["P", "E", "Er", "T", "U", "f", "j", "route", "main"]
            .iter()
            .enumerate()
        {
            let start = 2 * n as u32;
            let name = Name {
                symbol: p.name(name),
                span: at(start),
            };
            let text = p.types().text(name.symbol).to_owned();
            defs.push(p.def(
                Parent::Module(module),
                Some(name),
                &text,
                at(start),
                Visibility::Module,
            ));
        }
        let [
            record,
            choice,
            error,
            table,
            owner,
            function,
            job,
            route,
            main,
        ] = defs[..]
        else {
            unreachable!()
        };
        let y = p.name("y");
        let default = p.site(
            record,
            SiteKind::FieldDefault {
                case: None,
                field: y,
            },
            at(0),
        );
        let second = p.site(function, SiteKind::ParamDefault(1), at(10));
        let third = p.site(job, SiteKind::ParamDefault(1), at(12));
        let mut w = World {
            p,
            file,
            other,
            module,
            record,
            default,
            choice,
            error,
            table,
            owner,
            any_error,
            fault,
            atom,
            response,
            function,
            second,
            job,
            route,
            main,
            push: EntryRef {
                part: prelude,
                name: y,
                overload: 0,
            },
            pick: EntryRef {
                part: prelude,
                name: y,
                overload: 1,
            },
            decode: EntryRef {
                part: prelude,
                name: y,
                overload: 2,
            },
            enqueue: EntryRef {
                part: prelude,
                name: y,
                overload: 3,
            },
        };
        w.types();
        w.headers(third);
        w.entries();
        w
    }

    pub(super) fn at(&self, start: u32) -> Span {
        Span::new(self.file, TextRange::new(start, start + 1))
    }

    pub(super) fn name(&mut self, text: &str) -> Symbol {
        self.p.name(text)
    }

    /// The id that the next definition gets.
    pub(super) fn next(&self) -> DefId {
        DefId::new(self.p.program().defs().len())
    }

    /// One more declared type behind those that there are, for
    /// [`fill`](World::fill) to say what is in it.
    pub(super) fn declare(&mut self, kind: DeclKind, name: &str, params: &[&str]) -> DefId {
        let def = self.define(name);
        self.p.types_mut().declare(def, kind, name, params);
        def
    }

    /// A definition of the module, after all others and without a kind.
    pub(super) fn define(&mut self, name: &str) -> DefId {
        let start = 2 * u32::try_from(self.next().index()).unwrap();
        let span = self.at(start);
        let symbol = self.name(name);
        let own = Some(Name { symbol, span });
        let parent = Parent::Module(self.module);
        self.p.def(parent, own, name, span, Visibility::Module)
    }

    /// Says what a type from [`declare`](World::declare) has: a record type
    /// these fields, an enum one case with them, an alias the type of the
    /// first.
    pub(super) fn fill(&mut self, def: DefId, list: &[(&str, Ty)]) {
        let span = self.p.program().def(def).span;
        let fields: Vec<Field> = list
            .iter()
            .map(|&(name, ty)| Field::required(self.p.name(name), ty))
            .collect();
        let case = self.name("only");
        let types = self.p.types_mut();
        let part = |kind, name: Option<Symbol>, ty: Option<Ty>| HeaderPart {
            kind,
            name: name.map(|symbol| Name { symbol, span }),
            ty: ty.map(|ty| TypeRef { ty, span }),
            span,
        };
        let own = |case| {
            let one = move |field: &Field| (PartKind::Field(case), field.name, field.ty);
            fields.iter().map(one)
        };
        let of = |(kind, name, ty)| part(kind, Some(name), Some(ty));
        let mut parts: Vec<HeaderPart> = types
            .decl_params(def)
            .iter()
            .map(|&name| part(PartKind::TypeParam, Some(name), None))
            .collect();
        let kind = types.decl_kind(def).unwrap();
        let contents = match kind {
            DeclKind::Alias => {
                let (_, ty) = list[0];
                parts.push(part(PartKind::Alias, None, Some(ty)));
                Contents::Alias(ty)
            }
            DeclKind::Enum => {
                parts.push(part(PartKind::Case, Some(case), None));
                parts.extend(own(Some(0)).map(of));
                let payload = types.record(&fields);
                let name = case;
                Contents::Enum(vec![CaseDecl { name, payload }])
            }
            _ => {
                parts.extend(own(None).map(of));
                let fields = types.record(&fields);
                let invariants = Vec::new();
                Contents::Record(RecordDecl { fields, invariants })
            }
        };
        types.set_contents(def, contents);
        let decl = TypeDecl { parts };
        self.p.set_kind(
            def,
            match kind {
                DeclKind::Enum => DefKind::Enum(decl),
                _ => DefKind::Type(decl),
            },
        );
    }

    fn types(&mut self) {
        let [x, y, n, us, ts, up] = ["x", "y", "n", "u", "ts", "up"].map(|text| self.name(text));
        let default = self.default;
        let t = self.p.types_mut();
        t.declare(self.any_error, DeclKind::Opaque, "Error", &[]);
        t.declare(self.fault, DeclKind::Opaque, "Fault", &[]);
        t.declare(self.record, DeclKind::Record, "P", &[]);
        t.declare(self.choice, DeclKind::Enum, "E", &[]);
        t.declare(self.error, DeclKind::Error, "Er", &[]);
        t.declare(self.table, DeclKind::Table, "T", &[]);
        t.declare(self.owner, DeclKind::Table, "U", &[]);
        let none = t.record(&[]);
        let opaque = OpaqueDecl {
            kind: Kind::Data,
            encodable: true,
            fields: Some(none),
        };
        t.set_contents(self.any_error, Contents::Opaque(opaque));
        let fields = t.record(&[Field::required(n, Ty::STR)]);
        let opaque = OpaqueDecl {
            kind: Kind::Handle,
            encodable: false,
            fields: Some(fields),
        };
        t.set_contents(self.fault, Contents::Opaque(opaque));
        t.declare(self.atom, DeclKind::Opaque, "Atom", &["T"]);
        let opaque = OpaqueDecl {
            kind: Kind::Handle,
            encodable: false,
            fields: None,
        };
        t.set_contents(self.atom, Contents::Opaque(opaque));
        t.declare(self.response, DeclKind::Opaque, "Response", &[]);
        let opaque = OpaqueDecl {
            kind: Kind::Handle,
            encodable: false,
            fields: None,
        };
        t.set_contents(self.response, Contents::Opaque(opaque));
        let default = t.site_use(default, &[]);
        let fields = t.record(&[
            Field::required(x, Ty::INT),
            Field::defaulted(y, Ty::INT, default),
        ]);
        let record = RecordDecl {
            fields,
            invariants: Vec::new(),
        };
        t.set_contents(self.record, Contents::Record(record));
        let payload = t.record(&[Field::required(n, Ty::INT)]);
        t.set_contents(
            self.choice,
            Contents::Enum(vec![
                CaseDecl {
                    name: x,
                    payload: none,
                },
                CaseDecl { name: y, payload },
            ]),
        );
        t.set_contents(
            self.error,
            Contents::Error(ErrorDecl {
                status: 400,
                fields: payload,
            }),
        );
        let owner = t.declared(self.owner, &[]);
        let column = |name, ty, kind| Column {
            name,
            ty,
            kind,
            default: None,
            unique: false,
            stored_name: None,
        };
        let table = |columns, many| {
            Contents::Table(TableDecl {
                stored_name: None,
                key: TableKey::Generated,
                columns,
                many,
                uniques: Vec::new(),
                indexes: Vec::new(),
                policies: Vec::new(),
                invariants: Vec::new(),
            })
        };
        let to_owner = ColumnKind::ToOne {
            target: self.owner,
            cascade: false,
        };
        let owner_id = t.id(owner);
        let above = t.declared(self.table, &[]);
        let above = t.id(above);
        let above = t.nullable(above);
        let to_above = ColumnKind::ToOne {
            target: self.table,
            cascade: false,
        };
        t.set_contents(
            self.table,
            table(
                vec![
                    column(x, Ty::INT, ColumnKind::Stored),
                    column(us, owner_id, to_owner),
                    column(up, above, to_above),
                ],
                Vec::new(),
            ),
        );
        let many = ToMany {
            name: ts,
            target: self.table,
            via: Via::Field(us),
        };
        t.set_contents(
            self.owner,
            table(vec![column(n, Ty::INT, ColumnKind::Stored)], vec![many]),
        );
        assert_eq!(t.settle(), []);
    }

    fn param(&mut self, name: &str, form: ParamForm, default: ParamDefault) -> Param {
        let name = Name {
            symbol: self.name(name),
            span: self.at(10),
        };
        Param {
            name,
            form,
            type_span: self.at(10),
            default,
        }
    }

    fn headers(&mut self, third: SiteId) {
        let [x, y, n, us, ts, up] = ["x", "y", "n", "u", "ts", "up"].map(|text| self.name(text));
        let types = self.p.types_mut();
        let row = types.declared(self.table, &[]);
        let owner = types.declared(self.owner, &[]);
        let rows = types.list(row);
        let above = types.nullable(row);
        let span = self.at(10);
        let part = |kind, name: Option<Symbol>, ty: Option<Ty>| HeaderPart {
            kind,
            name: name.map(|symbol| Name { symbol, span }),
            ty: ty.map(|ty| TypeRef { ty, span }),
            span,
        };
        let field = |name, ty| part(PartKind::Field(None), Some(name), Some(ty));
        let of = |parts| TypeDecl { parts };
        self.p.set_kind(self.any_error, DefKind::Opaque(of(vec![])));
        let parts = of(vec![field(n, Ty::STR)]);
        self.p.set_kind(self.fault, DefKind::Opaque(parts));
        let own = self.name("T");
        let parts = of(vec![part(PartKind::TypeParam, Some(own), None)]);
        self.p.set_kind(self.atom, DefKind::Opaque(parts));
        self.p.set_kind(self.response, DefKind::Opaque(of(vec![])));
        let parts = of(vec![field(x, Ty::INT), field(y, Ty::INT)]);
        self.p.set_kind(self.record, DefKind::Type(parts));
        let parts = of(vec![
            part(PartKind::Case, Some(x), None),
            part(PartKind::Case, Some(y), None),
            part(PartKind::Field(Some(1)), Some(n), Some(Ty::INT)),
        ]);
        self.p.set_kind(self.choice, DefKind::Enum(parts));
        let parts = of(vec![field(n, Ty::INT), part(PartKind::Status, None, None)]);
        self.p.set_kind(self.error, DefKind::Error(parts));
        let parts = of(vec![
            part(PartKind::Column, Some(x), Some(Ty::INT)),
            part(PartKind::Column, Some(us), Some(owner)),
            part(PartKind::Column, Some(up), Some(above)),
        ]);
        self.p.set_kind(self.table, DefKind::Table(parts));
        let parts = of(vec![
            part(PartKind::Column, Some(n), Some(Ty::INT)),
            part(PartKind::ToMany, Some(ts), Some(rows)),
        ]);
        self.p.set_kind(self.owner, DefKind::Table(parts));
        let a = Name {
            symbol: self.name("A"),
            span: self.at(10),
        };
        let owner = ParamOwner::Def(self.function);
        let ty = self.p.types_mut().param(TypeParam {
            owner,
            index: 0,
            name: a.symbol,
        });
        let params = vec![
            self.param("a", ParamForm::Value(ty), ParamDefault::None),
            self.param(
                "b",
                ParamForm::Value(Ty::INT),
                ParamDefault::Site(self.second),
            ),
        ];
        let result = ResultType::Written(TypeRef {
            ty: Ty::INT,
            span: self.at(10),
        });
        let type_params = vec![TypeParamDecl {
            name: a,
            bound: None,
        }];
        let signature = Signature {
            type_params,
            params,
            result,
        };
        self.p.set_kind(
            self.function,
            DefKind::Function(FunctionDecl {
                signature,
                component: false,
            }),
        );
        let params = vec![
            self.param("a", ParamForm::Value(Ty::INT), ParamDefault::None),
            self.param("b", ParamForm::Value(Ty::INT), ParamDefault::Site(third)),
        ];
        let signature = Signature {
            type_params: Vec::new(),
            params,
            result: ResultType::Inferred(Some(Ty::VOID)),
        };
        self.p.set_kind(
            self.job,
            DefKind::Job(JobDecl {
                signature,
                options: Vec::new(),
            }),
        );
        self.p.set_kind(
            self.route,
            DefKind::Route(RouteDecl {
                verb: Verb::Get,
                path: RoutePath {
                    segments: Vec::new(),
                    span: self.at(14),
                },
                params: Vec::new(),
                options: Vec::new(),
                handler: None,
            }),
        );
        self.p.set_kind(self.main, main_kind());
    }

    fn entries(&mut self) {
        for entry in [self.push, self.pick, self.decode, self.enqueue] {
            let name = Name {
                symbol: self.name("A"),
                span: self.at(0),
            };
            let owner = ParamOwner::Entry(entry);
            let t = self.p.types_mut();
            let ty = t.param(TypeParam {
                owner,
                index: 0,
                name: name.symbol,
            });
            let list = t.list(ty);
            let mut type_params = vec![TypeParamDecl { name, bound: None }];
            let none = ParamDefault::None;
            let forms = match entry.overload {
                0 => vec![
                    (ParamForm::Updated(list), none),
                    (ParamForm::Value(ty), none),
                ],
                1 => vec![
                    (ParamForm::Value(ty), none),
                    (ParamForm::Choice(vec![list, Ty::STR]), ParamDefault::Entry),
                ],
                2 => vec![(ParamForm::Type(0), none)],
                _ => {
                    type_params.clear();
                    vec![(ParamForm::Job, none), (ParamForm::JobRest, none)]
                }
            };
            let params = forms
                .into_iter()
                .map(|(form, default)| self.param("p", form, default))
                .collect();
            let signature = Signature {
                type_params,
                params,
                result: ResultType::Inferred(Some(Ty::VOID)),
            };
            let implementation = Implementation::Native;
            self.p.entry(
                entry,
                LibraryEntry {
                    signature,
                    implementation,
                },
            );
        }
    }

    pub(super) fn header_ref(&mut self, name: &str, target: Target) -> HeaderRef {
        let (symbol, span) = (self.name(name), self.at(16));
        let name = Name { symbol, span };
        HeaderRef { name, target }
    }

    /// An entry of a module of which the program knows nothing.
    pub(super) fn unknown(&self) -> EntryRef {
        let LibraryPart::Prelude(path) = self.push.part else {
            unreachable!()
        };
        EntryRef {
            part: LibraryPart::Module(path),
            ..self.push
        }
    }

    fn body(&self) -> BodyBuilder {
        BodyBuilder::new(BodyOwner::Def(self.main), BodyKind::Function, self.at(16))
    }

    /// The program, with a body for each owner that has none, but for `left`.
    pub(super) fn finish(mut self, left: Option<BodyOwner>) -> Result<Program, Vec<HirError>> {
        let program = self.p.program();
        let has = |owner| program.bodies().iter().any(|(_, body)| body.owner == owner);
        let of_defs = program.defs().iter().filter_map(|(def, decl)| {
            let types = decl.kind.signature().map_or(&[][..], |s| &s.type_params);
            let kind = decl.kind.body_kind().filter(|_| types.is_empty())?;
            Some((BodyOwner::Def(def), kind, decl.span))
        });
        let of_sites = program.sites().iter().map(|(id, site)| {
            let owner = BodyOwner::Site(id);
            (owner, site.kind.body_kind(), site.span)
        });
        let lacking: Vec<_> = of_defs
            .chain(of_sites)
            .filter(|&(owner, ..)| !has(owner) && Some(owner) != left)
            .collect();
        for (owner, kind, span) in lacking {
            let mut b = BodyBuilder::new(owner, kind, span);
            if owner == BodyOwner::Def(self.job) {
                for (n, name) in ["a", "b"].into_iter().enumerate() {
                    let origin = LocalOrigin::Param(n as u32);
                    b.param(self.p.name(name), Ty::INT, span, origin);
                }
            }
            // The parameter of an `on` is the event.
            if let BodyOwner::Def(def) = owner
                && let DefKind::On(on) = &self.p.program().defs[def].kind
            {
                let event = match on.event.target {
                    Target::Def(event) => Some(event),
                    Target::Entry(_) | Target::Error => None,
                };
                let types = self.p.types_mut();
                let is_type = |event: &DefId| types.decl_kind(*event).is_some();
                let ty = match event.filter(is_type) {
                    Some(event) => types.declared(event, &[]),
                    None => Ty::ERROR,
                };
                let origin = LocalOrigin::Param(0);
                b.param(self.p.name("event"), ty, span, origin);
            }
            let (root, ty) = match kind {
                BodyKind::Function | BodyKind::Default => (int(&mut b, span), Ty::INT),
                _ => (nothing(&mut b, span), Ty::VOID),
            };
            self.p.body(b.finish(root, ty, self.p.types()).unwrap());
        }
        self.p.finish()
    }

    /// One more function behind the definitions that there are, with one
    /// parameter of the type and a body.
    pub(super) fn overload(&mut self, name: &str, visibility: Visibility, ty: Ty) -> DefId {
        let span = self.at(2 * u32::try_from(self.next().index()).unwrap());
        let symbol = self.name(name);
        let own = Some(Name { symbol, span });
        let parent = Parent::Module(self.module);
        let def = self.p.def(parent, own, name, span, visibility);
        let signature = Signature {
            type_params: Vec::new(),
            params: vec![self.param("a", ParamForm::Value(ty), ParamDefault::None)],
            result: ResultType::Written(TypeRef { ty: Ty::INT, span }),
        };
        let component = false;
        let decl = FunctionDecl {
            signature,
            component,
        };
        self.p.set_kind(def, DefKind::Function(decl));
        let mut b = BodyBuilder::new(BodyOwner::Def(def), BodyKind::Function, span);
        b.param(self.p.name("a"), ty, span, LocalOrigin::Param(0));
        let root = int(&mut b, span);
        self.p
            .body(b.finish(root, Ty::INT, self.p.types()).unwrap());
        def
    }

    /// Adds the body of `f` for this type argument.
    pub(super) fn instance(&mut self, ty: Ty) {
        let (owner, span) = (BodyOwner::Def(self.function), self.at(10));
        let mut b = BodyBuilder::new(owner, BodyKind::Function, span).with_type_args(vec![ty]);
        for (n, (name, ty)) in (0..).zip([("a", ty), ("b", Ty::INT)]) {
            b.param(self.p.name(name), ty, span, LocalOrigin::Param(n));
        }
        let root = int(&mut b, span);
        let body = b.finish(root, Ty::INT, self.p.types()).unwrap();
        self.p.body(body);
    }

    pub(super) fn library(
        &self,
        entry: EntryRef,
        type_args: Vec<Ty>,
        choices: Vec<(u32, Ty)>,
    ) -> Callee {
        Callee::Library {
            entry,
            type_args,
            job: None,
            choices,
        }
    }
}

fn main_kind() -> DefKind {
    let signature = Signature {
        type_params: Vec::new(),
        params: Vec::new(),
        result: ResultType::Inferred(None),
    };
    DefKind::Function(FunctionDecl {
        signature,
        component: false,
    })
}

pub(super) fn int(b: &mut BodyBuilder, span: Span) -> ExprId {
    b.expr(
        Ty::INT,
        span,
        ExprKind::Literal(Literal {
            kind: LiteralKind::Int,
            text: "1".into(),
            value: None,
        }),
    )
}

/// A block with nothing in it.
pub(super) fn nothing(b: &mut BodyBuilder, span: Span) -> ExprId {
    let block = Block {
        stmts: Vec::new(),
        value: None,
    };
    b.expr(Ty::VOID, span, ExprKind::Block(block))
}

pub(super) fn arg(n: u32, value: ExprId) -> Arg {
    Arg {
        param: ArgParam::Param(n),
        label: None,
        value: ArgValue::Expr(value),
    }
}

pub(super) fn call(callee: Callee, args: Vec<Arg>, defaults: Vec<u32>) -> ExprKind {
    ExprKind::Call(Call {
        callee,
        args,
        defaults,
        form: CallForm::Plain,
        name: Span::empty(SourceDb::new().add("a.ryo", TEXT).unwrap(), 0),
    })
}

/// What refuses a program whose `main` has the expression that `make` yields.
pub(super) fn refused(make: impl FnOnce(&mut World, &mut BodyBuilder) -> ExprId) -> Vec<HirError> {
    finished(make).err().unwrap_or_default()
}

/// The world with this body of `main`, or what refuses it.
pub(super) fn finished(
    make: impl FnOnce(&mut World, &mut BodyBuilder) -> ExprId,
) -> Result<Program, Vec<HirError>> {
    let mut w = World::new();
    let mut b = w.body();
    let root = make(&mut w, &mut b);
    let body = b
        .finish(root, Ty::INT, w.p.types())
        .expect("the nodes are a tree");
    w.p.body(body);
    w.finish(None)
}

/// What refuses a program that `change` has made something else of.
pub(super) fn refused_header(change: impl FnOnce(&mut World)) -> Vec<HirError> {
    let mut w = World::new();
    change(&mut w);
    w.finish(None).err().unwrap_or_default()
}

/// What refuses the program after `change` was made to it as it stands.
pub(super) fn refused_after(change: impl FnOnce(&mut Program)) -> Vec<HirError> {
    let mut program = World::new().finish(None).unwrap();
    change(&mut program);
    program.verify().err().unwrap_or_default()
}

/// The body of `main`, where no header is changed.
const MAIN: usize = 2;

pub(super) fn at(node: ExprId) -> NodeAt {
    NodeAt {
        body: BodyId::new(MAIN),
        node: Node::Expr(node),
    }
}

fn trees() -> Vec<(TreeError, Result<Body, TreeError>)> {
    let w = World::new();
    let span = w.at(16);
    let types = w.p.types();
    let x = types.names().get("x").unwrap();
    let (first, second) = (ExprId::new(0), ExprId::new(1));
    let mut all = Vec::new();

    let mut b = w.body();
    let unary = |operand| ExprKind::Unary {
        op: UnaryOp::Neg,
        operand,
    };
    let root = b.expr(Ty::INT, span, unary(ExprId::new(7)));
    all.push((
        TreeError::ForeignNode {
            parent: Some(Node::Expr(first)),
            node: Node::Expr(ExprId::new(7)),
        },
        b.finish(root, Ty::INT, types),
    ));

    let mut b = w.body();
    let root = b.expr(Ty::INT, span, ExprKind::Local(LocalId::new(3)));
    all.push((
        TreeError::ForeignLocal {
            node: Some(Node::Expr(first)),
            local: LocalId::new(3),
        },
        b.finish(root, Ty::INT, types),
    ));

    let mut b = w.body();
    let one = int(&mut b, span);
    let sum = ExprKind::Binary {
        op: BinaryOp::Add,
        left: one,
        right: one,
    };
    let root = b.expr(Ty::INT, span, sum);
    all.push((
        TreeError::NodeTwice(Node::Expr(first)),
        b.finish(root, Ty::INT, types),
    ));

    let mut b = w.body();
    int(&mut b, span);
    let root = int(&mut b, span);
    all.push((
        TreeError::NodeUnused(Node::Expr(first)),
        b.finish(root, Ty::INT, types),
    ));

    let mut b = w.body();
    let local = b.local(x, Ty::INT, span, LocalOrigin::Let);
    let root = b.expr(Ty::INT, span, ExprKind::Local(local));
    all.push((
        TreeError::LocalUndeclared(local),
        b.finish(root, Ty::INT, types),
    ));

    let mut b = w.body();
    let local = b.param(x, Ty::INT, span, LocalOrigin::Param(0));
    let value = int(&mut b, span);
    let pat = b.pat(Ty::INT, span, PatKind::Bind(local));
    let bound = b.stmt(
        span,
        StmtKind::Let {
            pat,
            ty: None,
            value,
        },
    );
    let root = b.expr(
        Ty::VOID,
        span,
        ExprKind::Block(Block {
            stmts: vec![bound],
            value: None,
        }),
    );
    all.push((TreeError::LocalTwice(local), b.finish(root, Ty::INT, types)));

    let mut b = w.body();
    let local = b.local(x, Ty::INT, span, LocalOrigin::Lambda(0));
    let value = int(&mut b, span);
    let lambda = b.lambda(vec![local], value, Ty::INT, span);
    let lambda = b.expr(Ty::ERROR, span, ExprKind::Lambda(lambda));
    let outside = b.expr(Ty::INT, span, ExprKind::Local(local));
    let root = b.expr(Ty::ERROR, span, ExprKind::Error(vec![lambda, outside]));
    let node = Node::Expr(outside);
    all.push((
        TreeError::LocalOutOfReach { node, local },
        b.finish(root, Ty::INT, types),
    ));
    assert_eq!(second.index(), 1);
    all
}

#[test]
fn a_body_that_is_no_tree() {
    let mut seen = BTreeSet::new();
    for (expected, found) in trees() {
        assert_eq!(found.err(), Some(expected));
        assert!(!expected.to_string().is_empty());
        // A case that is added to the enum needs a tree here.
        seen.insert(match expected {
            TreeError::ForeignNode { .. } => 0,
            TreeError::ForeignLocal { .. } => 1,
            TreeError::NodeTwice(_) => 2,
            TreeError::NodeUnused(_) => 3,
            TreeError::LocalUndeclared(_) => 4,
            TreeError::LocalTwice(_) => 5,
            TreeError::LocalOutOfReach { .. } => 6,
        });
    }
    assert_eq!(seen.len(), 7);
}

/// Every refused program, by the error that has to be among those found.
fn programs() -> Vec<(HirError, Vec<HirError>)> {
    let w = World::new();
    let (next, far) = (w.next(), DefId::new(99));
    let first = ExprId::new(0);
    let second = ExprId::new(1);
    let mut all = vec![
        (
            HirError::DefCount {
                defs: next.index(),
                in_types: next.index() + 1,
            },
            // The body has a type of the one that only the type table has.
            refused(|w, b| {
                let types = w.p.types_mut();
                let ghost = types.add_def("app.Ghost");
                types.declare(ghost, DeclKind::Opaque, "Ghost", &[]);
                let contents = OpaqueDecl {
                    kind: Kind::Data,
                    encodable: true,
                    fields: None,
                };
                types.set_contents(ghost, Contents::Opaque(contents));
                let ty = types.declared(ghost, &[]);
                assert_eq!(types.settle(), []);
                let literal = Literal {
                    kind: LiteralKind::Regex,
                    text: "x".into(),
                    value: None,
                };
                b.expr(ty, w.at(16), ExprKind::Literal(literal))
            }),
        ),
        (
            HirError::Tree {
                body: BodyId::new(MAIN),
                error: TreeError::NodeUnused(Node::Expr(second)),
            },
            {
                let mut w = World::new();
                let mut b = w.body();
                let root = int(&mut b, w.at(16));
                let mut body = b.finish(root, Ty::INT, w.p.types()).unwrap();
                let one = body.exprs[root].clone();
                body.exprs.push(one);
                w.p.body(body);
                w.finish(None).unwrap_err()
            },
        ),
        (
            HirError::ForeignInBody {
                body: BodyId::new(MAIN),
                id: ForeignId::Def(far),
            },
            refused(|w, b| b.expr(Ty::INT, w.at(16), ExprKind::Name(NameRef::Let(far)))),
        ),
        (
            HirError::ForeignInHeader {
                def: w.main,
                id: ForeignId::Def(far),
            },
            refused_header(|w| {
                let name = Name {
                    symbol: w.name("x"),
                    span: w.at(16),
                };
                let event = HeaderRef {
                    name,
                    target: Target::Def(far),
                };
                w.p.set_kind(
                    w.main,
                    DefKind::On(OnDecl {
                        event,
                        param: None,
                        options: Vec::new(),
                        handler: None,
                    }),
                );
            }),
        ),
        (
            HirError::ForeignInSite {
                site: w.default,
                id: ForeignId::Def(far),
            },
            refused_after(|p| p.sites[w.default].owner = far),
        ),
        (
            HirError::ForeignInEntry {
                entry: w.push,
                id: ForeignId::Def(far),
            },
            refused_after(|p| {
                let known = p.library.iter_mut().find(|(entry, _)| *entry == w.push);
                known.unwrap().1.implementation = Implementation::Prelude {
                    function: Some(far),
                };
            }),
        ),
        (
            HirError::WrongFunction(w.push),
            refused_after(|p| {
                let known = p.library.iter_mut().find(|(entry, _)| *entry == w.push);
                // It has no parameters, and the entry has two.
                known.unwrap().1.implementation = Implementation::Prelude {
                    function: Some(w.main),
                };
            }),
        ),
        (
            HirError::HeaderDiffers(w.record),
            refused_header(|w| {
                w.p.set_kind(w.record, DefKind::Type(TypeDecl { parts: Vec::new() }));
            }),
        ),
        (
            HirError::WrongName(w.main),
            refused_header(|w| {
                let event = w.header_ref("P", Target::Def(w.table));
                w.p.set_kind(
                    w.main,
                    DefKind::On(OnDecl {
                        event,
                        param: None,
                        options: Vec::new(),
                        handler: None,
                    }),
                );
            }),
        ),
        (
            HirError::WrongMention(BodyId::new(MAIN)),
            refused(|w, b| {
                let name = Name {
                    symbol: w.name("far"),
                    span: w.at(16),
                };
                let of = w.p.types_mut().declared(w.record, &[]);
                b.mention(Mention::Field { of, name });
                int(b, w.at(16))
            }),
        ),
        (
            HirError::UnknownImport {
                def: w.main,
                entry: w.unknown(),
            },
            refused_header(|w| {
                let name = w.header_ref("far", Target::Entry(w.unknown()));
                let LibraryPart::Prelude(path) = w.push.part else {
                    unreachable!()
                };
                w.p.set_kind(
                    w.main,
                    DefKind::Use(UseDecl {
                        path: name.name,
                        module: UseModule::Library(path),
                        names: Some(vec![name]),
                    }),
                );
            }),
        ),
        (
            HirError::KindMissing(next),
            refused_header(|w| {
                w.p.def(
                    Parent::Module(w.module),
                    None,
                    "test",
                    w.at(20),
                    Visibility::Module,
                );
            }),
        ),
        (
            HirError::ContentsMissing(next),
            refused_header(|w| {
                let module = Parent::Module(w.module);
                let def = w.p.def(module, None, "Q", w.at(20), Visibility::Module);
                w.p.types_mut().declare(def, DeclKind::Enum, "Q", &[]);
                w.p.set_kind(def, DefKind::Enum(TypeDecl { parts: Vec::new() }));
            }),
        ),
        (
            HirError::KindDiffers(w.record),
            refused_header(|w| {
                w.p.set_kind(w.record, DefKind::Enum(TypeDecl { parts: Vec::new() }));
            }),
        ),
        (
            HirError::DefOrder {
                first: w.main,
                second: next,
            },
            refused_header(|w| {
                let module = Parent::Module(w.module);
                let def = w.p.def(module, None, "test", w.at(3), Visibility::Module);
                w.p.set_kind(def, DefKind::Test(TestDecl { title: "t".into() }));
            }),
        ),
        (
            HirError::SiteOrder {
                first: SiteId::new(2),
                second: SiteId::new(3),
            },
            refused_header(|w| {
                w.p.site(w.record, SiteKind::Invariant, w.at(1));
            }),
        ),
        (
            HirError::ModuleOrder(ModuleId::new(1)),
            refused_header(|w| {
                let file = |file, name: &str| ModuleFile {
                    file,
                    name: name.into(),
                };
                let files = vec![file(w.other, "b.ryo"), file(w.other, "a.ryo")];
                w.p.module(PackageId::new(0), "z", files);
            }),
        ),
        (
            HirError::WrongParent(next),
            refused_header(|w| {
                let parent = Parent::Def(w.main);
                let def = w.p.def(parent, None, "test", w.at(17), Visibility::Module);
                w.p.set_kind(def, DefKind::Test(TestDecl { title: "t".into() }));
            }),
        ),
        (
            HirError::WrongSite {
                def: w.main,
                site: w.default,
            },
            refused_header(|w| {
                let name = Name {
                    symbol: w.name("x"),
                    span: w.at(16),
                };
                let options = vec![OptionDecl {
                    name,
                    site: w.default,
                }];
                w.p.set_kind(
                    w.main,
                    DefKind::Group(GroupDecl {
                        path: None,
                        options,
                        members: Vec::new(),
                    }),
                );
            }),
        ),
        (
            HirError::WrongOwner(BodyId::new(MAIN)),
            refused_header(|w| {
                let owner = BodyOwner::Def(w.main);
                let mut b = BodyBuilder::new(owner, BodyKind::Job, w.at(16));
                let root = int(&mut b, w.at(16));
                w.p.body(b.finish(root, Ty::INT, w.p.types()).unwrap());
            }),
        ),
        (
            // The bodies of definitions and of three sites come before it.
            HirError::WrongGuard(BodyId::new(MAIN + 3)),
            refused_header(|w| {
                let site = w.p.site(w.main, SiteKind::Guard, w.at(16));
                w.p.set_kind(
                    w.main,
                    DefKind::Group(GroupDecl {
                        path: None,
                        options: Vec::new(),
                        members: vec![GroupMember::Guard(site)],
                    }),
                );
                let mut b = BodyBuilder::new(BodyOwner::Site(site), BodyKind::Guard, w.at(16));
                let root = int(&mut b, w.at(16));
                w.p.body(b.finish(root, Ty::INT, w.p.types()).unwrap());
            }),
        ),
        (
            HirError::BodyTwice(BodyId::new(MAIN)),
            refused_header(|w| {
                for _ in 0..2 {
                    let mut b = w.body();
                    let root = int(&mut b, w.at(16));
                    w.p.body(b.finish(root, Ty::INT, w.p.types()).unwrap());
                }
            }),
        ),
        (
            HirError::BodyArguments(BodyId::new(MAIN)),
            refused_header(|w| {
                let mut b = w.body().with_type_args(vec![Ty::INT]);
                let root = int(&mut b, w.at(16));
                w.p.body(b.finish(root, Ty::INT, w.p.types()).unwrap());
            }),
        ),
        (
            HirError::WrongDef {
                at: at(first),
                def: w.table,
            },
            refused(|w, b| {
                let callee = Callee::Function {
                    def: w.table,
                    type_args: Vec::new(),
                };
                b.expr(Ty::INT, w.at(16), call(callee, Vec::new(), Vec::new()))
            }),
        ),
        (
            HirError::UnknownEntry {
                at: Some(at(first)),
                entry: EntryRef {
                    overload: 9,
                    ..w.pick
                },
            },
            refused(|w, b| {
                let entry = EntryRef {
                    overload: 9,
                    ..w.pick
                };
                let callee = w.library(entry, Vec::new(), Vec::new());
                b.expr(Ty::INT, w.at(16), call(callee, Vec::new(), Vec::new()))
            }),
        ),
        (
            HirError::TypeArguments(at(second)),
            refused(|w, b| {
                let one = int(b, w.at(16));
                let callee = Callee::Function {
                    def: w.function,
                    type_args: Vec::new(),
                };
                b.expr(Ty::INT, w.at(16), call(callee, vec![arg(0, one)], vec![1]))
            }),
        ),
        (
            HirError::ArgumentWithoutParameter {
                at: at(second),
                arg: 0,
            },
            refused(|w, b| {
                let one = int(b, w.at(16));
                let callee = Callee::Function {
                    def: w.function,
                    type_args: vec![Ty::INT],
                };
                b.expr(Ty::INT, w.at(16), call(callee, vec![arg(2, one)], vec![1]))
            }),
        ),
        (
            HirError::ArgumentTwice {
                at: at(ExprId::new(2)),
                param: 0,
            },
            refused(|w, b| {
                let args = vec![arg(0, int(b, w.at(16))), arg(0, int(b, w.at(16)))];
                let callee = Callee::Error(w.error);
                b.expr(Ty::INT, w.at(16), call(callee, args, Vec::new()))
            }),
        ),
        (
            HirError::ParameterMissing {
                at: at(first),
                param: 0,
            },
            refused(|w, b| {
                let callee = Callee::Job(w.job);
                b.expr(Ty::VOID, w.at(16), call(callee, Vec::new(), vec![1]))
            }),
        ),
        (
            HirError::WrongDefault {
                at: at(second),
                param: 0,
            },
            refused(|w, b| {
                let one = int(b, w.at(16));
                let callee = Callee::Function {
                    def: w.function,
                    type_args: vec![Ty::INT],
                };
                b.expr(Ty::INT, w.at(16), call(callee, vec![arg(0, one)], vec![0]))
            }),
        ),
        (
            HirError::WrongChoice {
                at: at(second),
                param: 1,
            },
            refused(|w, b| {
                let one = int(b, w.at(16));
                let callee = w.library(w.pick, vec![Ty::INT], vec![(1, Ty::BOOL)]);
                b.expr(Ty::VOID, w.at(16), call(callee, vec![arg(0, one)], vec![1]))
            }),
        ),
        (
            HirError::WrongUpdate(at(second)),
            refused(|w, b| {
                let one = int(b, w.at(16));
                let callee = w.library(w.push, vec![Ty::INT], Vec::new());
                b.expr(
                    Ty::VOID,
                    w.at(16),
                    call(callee, vec![arg(1, one)], Vec::new()),
                )
            }),
        ),
        (
            HirError::NotAVariable(at(ExprId::new(1))),
            refused(|w, b| {
                let span = w.at(16);
                let name = w.name("x");
                let ints = w.p.types_mut().list(Ty::INT);
                let local = b.param(name, ints, span, LocalOrigin::Param(0));
                let one = int(b, span);
                let root = PlaceRoot::Local(local);
                let place = Place {
                    root,
                    root_ty: ints,
                    steps: Vec::new(),
                    root_span: span,
                    span,
                };
                let callee = w.library(w.push, vec![Ty::INT], Vec::new());
                let ExprKind::Call(call) = call(callee, vec![arg(1, one)], Vec::new()) else {
                    unreachable!()
                };
                b.expr(Ty::VOID, span, ExprKind::Update { place, call })
            }),
        ),
        (
            HirError::UnknownMember(at(second)),
            refused(|w, b| {
                let one = int(b, w.at(16));
                let name = w.name("x");
                b.expr(Ty::INT, w.at(16), ExprKind::Field { subject: one, name })
            }),
        ),
        (
            HirError::WrongType {
                at: at(second),
                ty: Ty::INT,
            },
            refused(|w, b| {
                let one = int(b, w.at(16));
                b.expr(Ty::INT, w.at(16), ExprKind::Throw(one))
            }),
        ),
    ];
    all.extend(other_programs(&w));
    all
}

/// Further programs for errors that several rules lead to.
fn other_programs(w: &World) -> Vec<(HirError, Vec<HirError>)> {
    let first = ExprId::new(0);
    let entry = EntryRef {
        overload: 9,
        ..w.pick
    };
    vec![
        (
            HirError::BodyMissing {
                owner: BodyOwner::Def(w.function),
                type_args: vec![Ty::INT],
            },
            // `f` has a body for each instance that is called.
            refused(|w, b| {
                let one = int(b, w.at(16));
                let callee = Callee::Function {
                    def: w.function,
                    type_args: vec![Ty::INT],
                };
                b.expr(Ty::INT, w.at(16), call(callee, vec![arg(0, one)], vec![1]))
            }),
        ),
        (
            HirError::BodyMissing {
                owner: BodyOwner::Def(w.function),
                type_args: vec![Ty::STR],
            },
            // The member chosen is a type argument of the entry's function.
            refused(|w, b| {
                let entry = EntryRef {
                    overload: 4,
                    ..w.pick
                };
                let mut signature = {
                    let mut entries = w.p.program().library();
                    let known = entries.find(|(entry, _)| *entry == w.pick);
                    known.unwrap().1.signature.clone()
                };
                signature.type_params.clear();
                signature.params[0].form = ParamForm::Choice(vec![Ty::INT, Ty::STR]);
                signature.params[1].form = ParamForm::Value(Ty::INT);
                signature.params[1].default = ParamDefault::None;
                let implementation = Implementation::Prelude {
                    function: Some(w.function),
                };
                let known = LibraryEntry {
                    signature,
                    implementation,
                };
                w.p.entry(entry, known);
                let literal = Literal {
                    kind: LiteralKind::Str,
                    text: "a".into(),
                    value: None,
                };
                let text = b.expr(Ty::STR, w.at(16), ExprKind::Literal(literal));
                let callee = w.library(entry, Vec::new(), vec![(0, Ty::STR)]);
                let args = vec![arg(0, text), arg(1, int(b, w.at(16)))];
                b.expr(Ty::VOID, w.at(16), call(callee, args, vec![]))
            }),
        ),
        (
            HirError::BodyDiffers(BodyId::new(MAIN - 1)),
            // The route is given a parameter that its header does not have.
            refused_header(|w| {
                let owner = BodyOwner::Def(w.route);
                let mut b = BodyBuilder::new(owner, BodyKind::Route, w.at(14));
                let name = w.name("x");
                b.param(name, Ty::INT, w.at(14), LocalOrigin::Param(0));
                let root = nothing(&mut b, w.at(14));
                w.p.body(b.finish(root, Ty::VOID, w.p.types()).unwrap());
            }),
        ),
        (
            HirError::ValueMissed(at(ExprId::new(1))),
            refused(|w, b| {
                let span = w.at(16);
                let one = int(b, span);
                let last = b.stmt(span, StmtKind::Expr(one));
                let block = Block {
                    stmts: vec![last],
                    value: None,
                };
                b.expr(Ty::VOID, span, ExprKind::Block(block))
            }),
        ),
        (
            HirError::UnknownEntry { at: None, entry },
            refused_header(|w| {
                let owner = BodyOwner::EntryDefault { entry, param: 0 };
                let mut b = BodyBuilder::new(owner, BodyKind::Default, w.at(0));
                let root = int(&mut b, w.at(0));
                w.p.body(b.finish(root, Ty::INT, w.p.types()).unwrap());
            }),
        ),
        (
            // The bodies of the library come last.
            HirError::WrongOwner(BodyId::new(MAIN + 4)),
            // The first parameter of the entry has no default.
            refused_header(|w| {
                let owner = BodyOwner::EntryDefault {
                    entry: w.pick,
                    param: 0,
                };
                let mut b = BodyBuilder::new(owner, BodyKind::Default, w.at(0));
                let root = int(&mut b, w.at(0));
                w.p.body(b.finish(root, Ty::INT, w.p.types()).unwrap());
            }),
        ),
        (
            HirError::ParameterMissing {
                at: at(first),
                param: 0,
            },
            // `enqueue` without the argument of the job.
            refused(|w, b| {
                let span = w.at(16);
                let job = Some(GivenJob {
                    def: w.job,
                    defaults: vec![1],
                });
                let callee = Callee::Library {
                    entry: w.enqueue,
                    type_args: Vec::new(),
                    job,
                    choices: Vec::new(),
                };
                let value = ArgValue::Job { def: w.job, span };
                let args = vec![Arg {
                    param: ArgParam::Param(0),
                    label: None,
                    value,
                }];
                b.expr(Ty::VOID, span, call(callee, args, Vec::new()))
            }),
        ),
        (
            HirError::ArgumentWithoutParameter {
                at: at(first),
                arg: 0,
            },
            // A type that is not the type argument.
            refused(|w, b| {
                let span = w.at(16);
                let value = ArgValue::Type(TypeRef { ty: Ty::STR, span });
                let args = vec![Arg {
                    param: ArgParam::Param(0),
                    label: None,
                    value,
                }];
                let callee = w.library(w.decode, vec![Ty::INT], Vec::new());
                b.expr(Ty::VOID, span, call(callee, args, Vec::new()))
            }),
        ),
        (
            HirError::ArgumentWithoutParameter {
                at: at(ExprId::new(1)),
                arg: 0,
            },
            // The receiver of an updating call is a place and no argument.
            refused(|w, b| {
                let span = w.at(16);
                let one = int(b, span);
                let args = vec![arg(0, one)];
                let callee = w.library(w.push, vec![Ty::INT], Vec::new());
                b.expr(Ty::VOID, span, call(callee, args, Vec::new()))
            }),
        ),
        (
            HirError::WrongDefault {
                at: at(first),
                param: 0,
            },
            // `x` has no default, and `y` is the second field.
            refused(|w, b| {
                let ty = w.p.types_mut().declared(w.record, &[]);
                let kind = ExprKind::Record {
                    entries: Vec::new(),
                    defaults: vec![0],
                };
                b.expr(ty, w.at(16), kind)
            }),
        ),
        (
            HirError::WrongDef {
                at: at(ExprId::new(1)),
                def: w.main,
            },
            refused(|w, b| {
                let text = b.expr(Ty::ERROR, w.at(16), ExprKind::Error(Vec::new()));
                let target = LinkTarget::Route(w.main);
                b.expr(
                    Ty::STR,
                    w.at(16),
                    ExprKind::Link {
                        literal: text,
                        target,
                    },
                )
            }),
        ),
        (
            HirError::UnknownMember(at(ExprId::new(1))),
            // `x` of a row is a stored field, and no relation.
            refused(|w, b| {
                let span = w.at(16);
                let name = w.name("x");
                let row = w.p.types_mut().declared(w.table, &[]);
                let query = w.p.types_mut().query(row);
                let local = b.param(name, row, span, LocalOrigin::Param(0));
                let subject = b.expr(row, span, ExprKind::Local(local));
                b.expr(query, span, ExprKind::Relation { subject, name })
            }),
        ),
    ]
}

#[test]
fn a_program_that_is_malformed() {
    let mut seen = BTreeSet::new();
    for (expected, found) in programs() {
        assert!(
            found.contains(&expected),
            "expected {expected:?}, found {found:?}"
        );
        assert!(!expected.to_string().is_empty());
        // A case that is added to the enum needs a program here.
        seen.insert(match expected {
            HirError::Tree { .. } => 0,
            HirError::ForeignInBody { .. } => 1,
            HirError::ForeignInHeader { .. } => 2,
            HirError::KindMissing(_) => 3,
            HirError::ContentsMissing(_) => 4,
            HirError::KindDiffers(_) => 5,
            HirError::DefOrder { .. } => 6,
            HirError::SiteOrder { .. } => 7,
            HirError::ModuleOrder(_) => 8,
            HirError::WrongParent(_) => 9,
            HirError::WrongSite { .. } => 10,
            HirError::WrongOwner(_) => 11,
            HirError::BodyTwice(_) => 12,
            HirError::WrongGuard(_) => 26,
            HirError::BodyArguments(_) => 13,
            HirError::WrongDef { .. } => 14,
            HirError::UnknownEntry { .. } => 15,
            HirError::TypeArguments(_) => 16,
            HirError::ArgumentWithoutParameter { .. } => 17,
            HirError::ArgumentTwice { .. } => 18,
            HirError::ParameterMissing { .. } => 19,
            HirError::WrongDefault { .. } => 20,
            HirError::WrongChoice { .. } => 21,
            HirError::WrongUpdate(_) => 22,
            HirError::NotAVariable(_) => 23,
            HirError::UnknownMember(_) => 24,
            HirError::WrongType { .. } => 25,
            HirError::BodyMissing { .. } => 27,
            HirError::BodyDiffers(_) => 28,
            HirError::ValueMissed(_) => 29,
            HirError::ForeignInSite { .. } => 30,
            HirError::ForeignInEntry { .. } => 31,
            HirError::HeaderDiffers(_) => 32,
            HirError::WrongName(_) => 33,
            HirError::WrongMention(_) => 34,
            HirError::UnknownImport { .. } => 35,
            HirError::WrongFunction(_) => 36,
            HirError::DefCount { .. } => 37,
        });
    }
    assert_eq!(seen.len(), 38);
}

/// What puts a program in order prints types and names, and leaves those that
/// are not there to the verifier.
#[test]
fn a_foreign_id_in_what_orders_a_program() {
    let mut types = Types::new();
    let (mut ty, mut name) = (Ty::INT, types.name("far"));
    for n in 0..999 {
        ty = types.list(ty);
        name = types.name(&format!("far{n}"));
    }
    let errors = refused_header(|w| {
        let (owner, span) = (BodyOwner::Def(w.function), w.at(10));
        let mut b = BodyBuilder::new(owner, BodyKind::Function, span).with_type_args(vec![ty]);
        let root = nothing(&mut b, span);
        let body = b.finish(root, Ty::VOID, w.p.types()).unwrap();
        w.p.body(body);
    });
    let is_foreign = |error: &HirError| {
        let id = ForeignId::Type(ty);
        matches!(error, HirError::ForeignInBody { id: found, .. } if *found == id)
    };
    assert!(errors.iter().any(is_foreign), "{errors:?}");
    for part in [LibraryPart::Module, LibraryPart::Prelude] {
        let known = World::new().name("x");
        for (part, own) in [(part(name), known), (part(known), name)] {
            let entry = EntryRef {
                part,
                name: own,
                overload: 0,
            };
            let errors = refused_header(|w| {
                let known = LibraryEntry {
                    signature: Signature {
                        type_params: Vec::new(),
                        params: Vec::new(),
                        result: ResultType::Inferred(None),
                    },
                    implementation: Implementation::Native,
                };
                w.p.entry(entry, known);
            });
            let id = ForeignId::Name(name);
            assert_eq!(errors, [HirError::ForeignInEntry { entry, id }]);
        }
    }
}

/// Whoever declares something without type parameters needs a body.
#[test]
fn a_body_that_is_missing() {
    let w = World::new();
    let sites = [w.default, SiteId::new(2)].map(BodyOwner::Site);
    let defs = [w.main, w.job, w.route].map(BodyOwner::Def);
    let mut owners = Vec::from(sites);
    owners.extend(defs);
    for owner in owners {
        let missing = HirError::BodyMissing {
            owner,
            type_args: Vec::new(),
        };
        assert_eq!(World::new().finish(Some(owner)).unwrap_err(), [missing]);
    }
    // The default of a parameter of `f` is needed where `f` is called.
    let default = Some(BodyOwner::Site(w.second));
    assert!(w.finish(default).is_ok());
}

/// What a body names is listed when it is made or changed, and a type of
/// another table is not looked up for that: it is refused like every other.
#[test]
fn a_foreign_type_that_a_body_names() {
    let far = Ty::new(9999);
    let is_far = |found: &[HirError]| matches!(found, [HirError::ForeignInBody { id: ForeignId::Type(ty), .. }] if *ty == far);
    let made = refused(|w, b| {
        let args = vec![arg(0, int(b, w.at(16)))];
        b.expr(
            Ty::INT,
            w.at(16),
            call(Callee::Parse(far), args, Vec::new()),
        )
    });
    assert!(is_far(&made), "{made:?}");
    let given = refused(|w, b| {
        let (ty, span) = (far, w.at(16));
        let mut given = arg(0, ExprId::new(0));
        given.value = ArgValue::Type(TypeRef { ty, span });
        let callee = w.library(w.push, vec![Ty::INT], Vec::new());
        b.expr(Ty::INT, span, call(callee, vec![given], Vec::new()))
    });
    assert!(is_far(&given), "{given:?}");
}

#[test]
fn every_kind_of_foreign_id() {
    // Ids of a table that has more of everything.
    let mut types = Types::new();
    let mut symbol = types.name("0");
    let mut deep = Ty::INT;
    for n in 1..999 {
        symbol = types.name(&n.to_string());
        deep = types.list(deep);
    }
    let far = Name {
        symbol,
        span: World::new().at(16),
    };
    let ids: Vec<ForeignId> = [
        refused(|w, b| b.expr(Ty::INT, w.at(16), ExprKind::OwnField(far.symbol))),
        refused(|w, b| b.expr(deep, w.at(16), ExprKind::Error(Vec::new()))),
        refused(|w, b| {
            b.expr(
                Ty::INT,
                w.at(16),
                ExprKind::Name(NameRef::Table(DefId::new(99))),
            )
        }),
        refused_header(|w| {
            let name = w.header_ref("x", Target::Error).name;
            w.p.set_kind(
                w.main,
                DefKind::Client(ClientDecl {
                    options: vec![OptionDecl {
                        name,
                        site: SiteId::new(77),
                    }],
                    functions: Vec::new(),
                }),
            );
        }),
        refused_header(|w| {
            let path = w.header_ref("x", Target::Error).name;
            w.p.set_kind(
                w.main,
                DefKind::Use(UseDecl {
                    path,
                    module: UseModule::Module(ModuleId::new(99)),
                    names: None,
                }),
            );
        }),
    ]
    .into_iter()
    .flatten()
    .filter_map(|error| match error {
        HirError::ForeignInBody { id, .. } | HirError::ForeignInHeader { id, .. } => Some(id),
        _ => None,
    })
    .collect();
    let seen: BTreeSet<u8> = ids
        .iter()
        .map(|id| match id {
            ForeignId::Name(_) => 0,
            ForeignId::Type(_) => 1,
            ForeignId::Def(_) => 2,
            ForeignId::Site(_) => 3,
            ForeignId::Module(_) => 4,
        })
        .collect();
    assert_eq!(seen.len(), 5, "{ids:?}");
}

/// Changes the id that comes at its turn into one that no program has.
struct Nth {
    turn: usize,
    far: (Ty, DefId, SiteId, Symbol),
}

impl Nth {
    fn is_it(&mut self) -> bool {
        let is_it = self.turn == 0;
        self.turn = self.turn.wrapping_sub(1);
        is_it
    }

    /// Whether the last turn was still to come.
    fn is_left(&self) -> bool {
        self.turn < usize::MAX / 2
    }
}

impl MapIds for Nth {
    fn ty(&mut self, ty: Ty) -> Ty {
        if self.is_it() { self.far.0 } else { ty }
    }

    fn def(&mut self, def: DefId) -> DefId {
        if self.is_it() { self.far.1 } else { def }
    }

    fn site(&mut self, site: SiteId) -> SiteId {
        if self.is_it() { self.far.2 } else { site }
    }

    fn name(&mut self, name: Symbol) -> Symbol {
        if self.is_it() { self.far.3 } else { name }
    }
}

/// Whichever id of a header is one of another program, the verifier says so
/// before anything reads what it stands for.
#[test]
fn a_foreign_id_anywhere_outside_of_the_bodies() {
    let mut types = Types::new();
    let (mut ty, mut name) = (Ty::INT, types.name("far"));
    for n in 0..9999 {
        ty = types.list(ty);
        name = types.name(&format!("far{n}"));
    }
    let far = (ty, DefId::new(9999), SiteId::new(9999), name);
    let is_foreign = |error: &HirError| {
        matches!(
            error,
            HirError::ForeignInHeader { .. }
                | HirError::ForeignInSite { .. }
                | HirError::ForeignInEntry { .. }
        )
    };
    let mut tried = [0; 4];
    for fixture in fixtures::all() {
        let mut program = fixture.program;
        let mut refuses = |program: &Program, kind: usize| {
            let errors = program.verify().unwrap_err();
            assert!(errors.iter().any(is_foreign), "{errors:?}");
            tried[kind] += 1;
        };
        for id in program.defs.ids().collect::<Vec<_>>() {
            let own = program.defs[id].clone();
            for turn in 0.. {
                let mut nth = Nth { turn, far };
                program.defs[id].map_ids(&mut nth, &mut |module| module);
                if nth.is_left() {
                    break;
                }
                refuses(&program, 0);
                program.defs[id] = own.clone();
            }
            let mut modules = 0;
            program.defs[id].map_ids(
                &mut Nth {
                    turn: usize::MAX / 4,
                    far,
                },
                &mut |module| {
                    modules += 1;
                    if modules == 1 {
                        ModuleId::new(9999)
                    } else {
                        module
                    }
                },
            );
            if modules > 0 {
                refuses(&program, 1);
            }
            program.defs[id] = own;
        }
        for id in program.sites.ids().collect::<Vec<_>>() {
            let own = program.sites[id];
            for turn in 0.. {
                let mut nth = Nth { turn, far };
                program.sites[id].map_ids(&mut nth);
                if nth.is_left() {
                    break;
                }
                refuses(&program, 2);
                program.sites[id] = own;
            }
        }
        for n in 0..program.library.len() {
            let own = program.library[n].1.clone();
            for turn in 0.. {
                let mut nth = Nth { turn, far };
                program.library[n].1.map_ids(&mut nth);
                if nth.is_left() {
                    break;
                }
                refuses(&program, 3);
                program.library[n].1 = own.clone();
            }
        }
        program.verify().unwrap();
    }
    assert!(tried.iter().all(|&count| count > 100), "{tried:?}");
}

/// The contents of a type are part of the program too: here a relation to
/// many rows, of a table `Q` that is right with `target` and `via` of `T`.
#[test]
fn a_relation_that_leads_nowhere() {
    let refused = |make: fn(&mut World, Symbol) -> (DefId, Symbol)| {
        refused_header(|w| {
            let q = w.p.def(
                Parent::Module(w.module),
                None,
                "Q",
                w.at(20),
                Visibility::Module,
            );
            let [name, back] = ["qs", "q"].map(|text| w.name(text));
            let (target, via) = make(w, back);
            let span = w.at(20);
            let types = w.p.types_mut();
            types.declare(q, DeclKind::Table, "Q", &[]);
            let row = types.declared(q, &[]);
            // Rows of the target, so that only what leads back is wrong.
            let is_there = types.decl_kind(target).is_some();
            let to = if is_there {
                types.declared(target, &[])
            } else {
                row
            };
            let rows = types.list(to);
            let id = types.id(row);
            let many = ToMany {
                name,
                target,
                via: Via::Field(via),
            };
            let to_one = Column {
                name: back,
                ty: id,
                kind: ColumnKind::ToOne {
                    target: q,
                    cascade: false,
                },
                default: None,
                unique: false,
                stored_name: None,
            };
            types.set_contents(
                q,
                Contents::Table(TableDecl {
                    stored_name: None,
                    key: TableKey::Generated,
                    columns: vec![to_one],
                    many: vec![many],
                    uniques: Vec::new(),
                    indexes: Vec::new(),
                    policies: Vec::new(),
                    invariants: Vec::new(),
                }),
            );
            types.settle();
            let part = |kind, symbol, ty| HeaderPart {
                kind,
                name: Some(Name { symbol, span }),
                ty: Some(TypeRef { ty, span }),
                span,
            };
            let parts = vec![
                part(PartKind::Column, back, row),
                part(PartKind::ToMany, name, rows),
            ];
            w.p.set_kind(q, DefKind::Table(TypeDecl { parts }));
        })
    };
    let (q, far) = (World::new().next(), DefId::new(99));
    assert_eq!(refused(|_, back| (World::new().next(), back)), []);
    // The id of a table that is not there.
    let id = ForeignId::Def(far);
    let errors = refused(|_, back| (DefId::new(99), back));
    assert!(errors.contains(&HirError::ForeignInHeader { def: q, id }));
    // A column that is not there, one that is no relation, and one that
    // leads to another table.
    for errors in [
        refused(|w, back| (w.table, back)),
        refused(|w, _| (w.table, w.name("x"))),
        refused(|w, _| (w.table, w.name("u"))),
    ] {
        assert_eq!(errors, [HirError::HeaderDiffers(q)]);
    }
}

/// The parts of the declaration of a type say what its contents say: each
/// part, with its name and its type, in their order.
#[test]
fn a_part_that_the_contents_do_not_have() {
    let mut tried = 0;
    for fixture in fixtures::all() {
        let mut program = fixture.program;
        let other = program.types.name("no such name");
        let refuses = |program: &Program, def: DefId, what: &str| {
            let errors = program.verify().err().unwrap_or_default();
            let expected = HirError::HeaderDiffers(def);
            let def = &program.defs[def];
            assert!(errors.contains(&expected), "{what}: {def:?}: {errors:?}");
        };
        for id in program.defs.ids().collect::<Vec<_>>() {
            let own = program.defs[id].kind.clone();
            let mut with = |parts: Vec<HeaderPart>, what: &str| {
                *parts_of(&mut program.defs[id].kind).unwrap() = parts;
                refuses(&program, id, what);
                program.defs[id].kind = own.clone();
                tried += 1;
            };
            let Some(parts) = parts_of(&mut own.clone()).cloned() else {
                continue;
            };
            for (n, part) in parts.iter().enumerate() {
                // A `via` may be left out where only one relation leads back.
                if part.kind != PartKind::Via {
                    let mut fewer = parts.clone();
                    fewer.remove(n);
                    with(fewer, "a part less");
                }
                let mut twice = parts.clone();
                twice.insert(n, *part);
                with(twice, "a part twice");
                let mut changed = parts.clone();
                if let Some(name) = &mut changed[n].name
                    && !matches!(part.kind, PartKind::Via)
                {
                    name.symbol = other;
                    with(changed, "another name");
                }
                let mut changed = parts.clone();
                if let Some(ty) = &mut changed[n].ty {
                    ty.ty = Ty::NEVER;
                    with(changed, "another type");
                }
                if let Some(next) = parts.get(n + 1)
                    && next.kind == part.kind
                    && (next.name, next.ty) != (part.name, part.ty)
                {
                    let mut swapped = parts.clone();
                    swapped.swap(n, n + 1);
                    with(swapped, "another order");
                }
            }
        }
        program.verify().unwrap();
    }
    assert!(tried > 500, "{tried}");
}

pub(super) fn parts_of(kind: &mut DefKind) -> Option<&mut Vec<HeaderPart>> {
    match kind {
        DefKind::Type(decl)
        | DefKind::Enum(decl)
        | DefKind::Error(decl)
        | DefKind::Table(decl)
        | DefKind::Opaque(decl) => Some(&mut decl.parts),
        _ => None,
    }
}

#[test]
fn the_world_itself_is_accepted() {
    let w = World::new();
    let main = BodyOwner::Def(w.main);
    let program = w.finish(None).unwrap();
    assert_eq!(program.body_of(main, &[]), Some(BodyId::new(MAIN)));
    assert_eq!(refused(|w, b| int(b, w.at(16))), []);
    let none: IdMap<ExprId, ()> = IdMap::new();
    assert!(none.is_empty());
}
