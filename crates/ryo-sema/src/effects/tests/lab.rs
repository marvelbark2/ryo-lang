//! Declarations and expressions for the programs that are written by hand.

use super::tree::{Pen, Piece, World, numbered};
use crate::calls::library::{EntryInfo, Known, Library, library_def};
use crate::calls::{Calls, Gaps, Order, Unit};
use crate::effects;
use crate::hir::{
    Arg, ArgParam, ArgValue, At, Block, BodyId, BodyKind, BodyOwner, Branch, Call, CallForm,
    Callee, ClientDecl, ClientFnDecl, ContextDecl, Conversion, DefKind, ErrorSet, ExprId, ExprKind,
    FunctionDecl, GivenJob, HeaderPart, Implementation, JobDecl, LetDecl, LibraryEntry,
    LiteralKind, LocalId, LocalOrigin, NameRef, Node, OptionDecl, Over, Parent, PartKind, PatKind,
    Program, ResultConversion, ResultRow, RouteDecl, RoutePath, Segment, SiteKind, Slots, StmtKind,
    TypeDecl, Verb, Visibility,
};
use crate::ty::{
    CaseDecl, Contents, DeclKind, DefId, EntryRef, ErrorDecl, Field, Invariant, LibraryPart,
    ParamForm, ParamOwner, Presence, RecordDecl, ResultType, Signature, SiteId, Ty, TyKind,
    TypeParam, TypeParamDecl, TypeRef,
};
use ryo_base::{Diagnostic, Span};
use ryo_sig::{Effect, Effects};

/// A finished program. Its slots are filled, the errors with none.
pub struct Lab {
    pub program: Program,
    pub library: Library,
}

impl Lab {
    /// Finishes the program and infers.
    pub fn new(w: World) -> Lab {
        Lab::of(w.finish())
    }

    /// The same for a program that may lack a body, as one in which something
    /// was refused before all bodies were made.
    pub fn unchecked(w: World) -> Lab {
        let World { mut p, library, .. } = w;
        assert_eq!(p.types_mut().settle(), [], "an alias reaches itself");
        Lab::of((p.finish_unchecked(), library))
    }

    fn of((mut program, library): (Program, Library)) -> Lab {
        let inferred = {
            let calls = Calls::new(&program, &library);
            effects::infer(&calls, &Order::of(&calls))
        };
        inferred.fill(&mut program);
        let bodies: Vec<BodyId> = program.bodies().ids().collect();
        for id in bodies {
            let body = program.body_mut(id);
            body.slots.errors = Some(ErrorSet::new());
            let lambdas: Vec<_> = body.lambdas().ids().collect();
            for lambda in lambdas {
                body.lambda_slots_mut(lambda).errors = Some(ErrorSet::new());
            }
        }
        Lab { program, library }
    }

    pub fn calls(&self) -> Calls<'_> {
        Calls::new(&self.program, &self.library)
    }

    /// The only lambda of a definition.
    pub fn lambda(&self, def: DefId) -> Unit {
        let body = self.body(def);
        let mut all = self.program.body(body).lambdas().ids();
        let lambda = all.next().expect("it has a lambda");
        assert_eq!(all.next(), None, "it has one lambda");
        Unit::Lambda(body, lambda)
    }

    /// The first body of a definition.
    pub fn body(&self, def: DefId) -> BodyId {
        let mut bodies = self.program.bodies_of(BodyOwner::Def(def));
        bodies.next().expect("it has a body")
    }

    pub fn slots(&self, def: DefId) -> &Slots {
        &self.program.body(self.body(def)).slots
    }

    /// The effects of a definition: its own, those for after the commit, and
    /// those for after the response.
    pub fn effects(&self, def: DefId) -> [String; 3] {
        let slots = self.slots(def);
        [slots.effects, slots.after_commit, slots.after_response]
            .map(|set| set.expect("it is filled").to_string())
    }

    pub fn waits(&self, def: DefId) -> bool {
        self.slots(def).can_wait.expect("it is filled")
    }

    /// The reports of `check`.
    pub fn check(&self) -> Vec<Diagnostic> {
        effects::check(&self.calls())
    }

    /// Where calls do nothing.
    pub fn idle(&self, def: DefId) -> Vec<Span> {
        let calls = self.calls();
        let gaps = Gaps::of(&calls, &Order::of(&calls));
        let reports = effects::check_idle_calls(&calls, &gaps, self.body(def));
        reports.iter().map(Diagnostic::span).collect()
    }

    /// What says that this may be thrown.
    pub fn throws(&mut self, unit: Unit, error: DefId) {
        let slots = match unit {
            Unit::Body(id) => &mut self.program.body_mut(id).slots,
            Unit::Lambda(id, lambda) => self.program.body_mut(id).lambda_slots_mut(lambda),
            _ => panic!("{unit:?} has no slots"),
        };
        slots.errors = Some(ErrorSet::of([error], false));
    }

    /// The nodes of a definition for which this holds, those in lambdas too.
    pub fn nodes(&self, def: DefId, is_it: impl Fn(&ExprKind) -> bool) -> Vec<Node> {
        let body = self.program.body(self.body(def));
        let all = body.exprs().iter();
        let all = all.filter(|(_, expr)| is_it(&expr.kind));
        all.map(|(id, _)| Node::Expr(id)).collect()
    }
}

/// Reports as `code message`, each with what is said beside it in lines of their
/// own.
pub fn said(reports: &[Diagnostic]) -> Vec<String> {
    let one = |report: &Diagnostic| {
        let mut text = format!("{} {}", report.code(), report.message());
        for related in report.related() {
            text += "\n  ";
            text += &related.message;
        }
        text
    };
    reports.iter().map(one).collect()
}

impl World {
    pub fn body(
        &mut self,
        owner: BodyOwner,
        kind: BodyKind,
        result: Ty,
        draw: impl FnOnce(&mut Pen<'_>) -> ExprId,
    ) {
        let span = self.span();
        let mut pen = Pen::new(self, owner, kind, span);
        let root = draw(&mut pen);
        pen.finish(root, result);
    }

    /// A function without a body so far.
    pub fn declare(&mut self, name: &str, params: &[Ty], result: Ty) -> DefId {
        let def = self.define(name);
        let signature = self.signature(params, result);
        let component = false;
        let decl = FunctionDecl {
            signature,
            component,
        };
        self.p.set_kind(def, DefKind::Function(decl));
        def
    }

    /// The body of a declared function. `draw` gets its parameters.
    pub fn draw(&mut self, def: DefId, draw: impl FnOnce(&mut Pen<'_>, &[LocalId]) -> ExprId) {
        let signature = self.p.program().def(def).kind.signature();
        let signature = signature.expect("it is a function").clone();
        let kind = match self.p.program().def(def).kind {
            DefKind::Job(_) => BodyKind::Job,
            _ => BodyKind::Function,
        };
        let result = signature.result.ty().expect("its result is known");
        self.body(BodyOwner::Def(def), kind, result, |d| {
            let types = signature.params.iter().filter_map(crate::ty::Param::ty);
            let params: Vec<LocalId> = (0..)
                .zip(types)
                .map(|(n, ty)| d.param("p", ty, LocalOrigin::Param(n)))
                .collect();
            draw(d, &params)
        });
    }

    /// `name() { … }`, which yields nothing.
    pub fn plain(&mut self, name: &str, draw: impl FnOnce(&mut Pen<'_>) -> ExprId) -> DefId {
        let def = self.declare(name, &[], Ty::VOID);
        self.draw(def, |d, _| draw(d));
        def
    }

    /// `let name = …` at the top of a file.
    pub fn constant(
        &mut self,
        name: &str,
        ty: Ty,
        draw: impl FnOnce(&mut Pen<'_>) -> ExprId,
    ) -> DefId {
        let def = self.define(name);
        let decl = LetDecl {
            written: None,
            ty: Some(ty),
            order: None,
        };
        self.p.set_kind(def, DefKind::Let(decl));
        self.body(BodyOwner::Def(def), BodyKind::Let, ty, draw);
        def
    }

    pub fn context(&mut self, name: &str) -> DefId {
        let def = self.define(name);
        let span = self.span();
        let ty = TypeRef { ty: Ty::BOOL, span };
        self.p.set_kind(def, DefKind::Context(ContextDecl { ty }));
        def
    }

    pub fn draw_context(&mut self, def: DefId, draw: impl FnOnce(&mut Pen<'_>) -> ExprId) {
        self.body(BodyOwner::Def(def), BodyKind::Context, Ty::BOOL, draw);
    }

    pub fn job(&mut self, name: &str, draw: impl FnOnce(&mut Pen<'_>) -> ExprId) -> DefId {
        let def = self.define(name);
        let signature = self.signature(&[], Ty::VOID);
        let options = Vec::new();
        self.p
            .set_kind(def, DefKind::Job(JobDecl { signature, options }));
        self.draw(def, |d, _| draw(d));
        def
    }

    pub fn path(&mut self) -> RoutePath {
        let span = self.span();
        let text = format!("r{}", span.start()).into();
        RoutePath {
            segments: vec![Segment::Literal { text, span }],
            span,
        }
    }

    pub fn option_of(&mut self, owner: DefId, name: &str) -> OptionDecl {
        let name = self.name(name);
        let site = self.p.site(owner, SiteKind::Option(name.symbol), name.span);
        OptionDecl { name, site }
    }

    /// A route whose handler yields a value of this type.
    pub fn answering(&mut self, ty: Ty, draw: impl FnOnce(&mut Pen<'_>) -> ExprId) -> DefId {
        let def = self.define_unnamed();
        let path = self.path();
        self.route_with(def, path, Vec::new(), ty, draw);
        def
    }

    fn route_with(
        &mut self,
        def: DefId,
        path: RoutePath,
        options: Vec<OptionDecl>,
        ty: Ty,
        draw: impl FnOnce(&mut Pen<'_>) -> ExprId,
    ) {
        let decl = RouteDecl {
            verb: Verb::Get,
            path,
            params: Vec::new(),
            options,
            handler: None,
        };
        self.p.set_kind(def, DefKind::Route(decl));
        self.body(BodyOwner::Def(def), BodyKind::Route, ty, draw);
    }

    /// A type of the library.
    pub fn of_library(&mut self, name: &str) -> Ty {
        let def = library_def(self.p.program(), name).expect("the library has it");
        self.p.types_mut().declared(def, &[])
    }

    /// An error with a field of this type.
    pub fn error(&mut self, name: &str, ty: Ty) -> DefId {
        let def = self.define(name);
        let own = self.name("x");
        let types = self.p.types_mut();
        types.declare(def, DeclKind::Error, name, &[]);
        let fields = types.record(&[Field::new(own.symbol, ty, Presence::Required)]);
        let decl = ErrorDecl {
            fields,
            status: 400,
        };
        types.set_contents(def, Contents::Error(decl));
        let part = HeaderPart {
            kind: PartKind::Field(None),
            name: Some(own),
            ty: Some(TypeRef { ty, span: own.span }),
            span: own.span,
        };
        let status = HeaderPart {
            kind: PartKind::Status,
            name: None,
            ty: None,
            span: self.span(),
        };
        let parts = vec![part, status];
        self.p.set_kind(def, DefKind::Error(TypeDecl { parts }));
        def
    }

    /// An entry `<T>(x: T) -> void`.
    pub fn taker_of_any(&mut self, part: LibraryPart, name: &str, waits: bool) -> EntryRef {
        self.of_any(part, name, waits, |own| (vec![own], Ty::VOID))
    }

    /// An entry `<T>() -> T` of the prelude, which does not wait.
    pub fn maker_of_any(&mut self, part: &str, name: &str) -> EntryRef {
        let part = LibraryPart::Prelude(self.p.name(part));
        self.of_any(part, name, false, |own| (Vec::new(), own))
    }

    /// An entry with one type parameter, which is in what it takes and yields.
    fn of_any(
        &mut self,
        part: LibraryPart,
        name: &str,
        waits: bool,
        of: impl FnOnce(Ty) -> (Vec<Ty>, Ty),
    ) -> EntryRef {
        let entry = EntryRef {
            part,
            name: self.p.name(name),
            overload: 0,
        };
        let own = self.name("T");
        let param = TypeParam {
            owner: ParamOwner::Entry(entry),
            index: 0,
            name: own.symbol,
        };
        let param = self.p.types_mut().param(param);
        let (params, result) = of(param);
        let mut signature = self.signature(&params, result);
        signature.type_params.push(TypeParamDecl {
            name: own,
            bound: None,
        });
        let implementation = Implementation::Native;
        self.p.entry(
            entry,
            LibraryEntry {
                signature,
                implementation,
            },
        );
        let info = EntryInfo {
            errors: ErrorSet::new(),
            effects: Effects::NONE,
            waits,
            is_test: false,
            known: Known::of(self.p.types(), entry),
            symbol: None,
        };
        self.library.insert(entry, info);
        entry
    }

    /// A route that does nothing and has an option with this value.
    pub fn option(
        &mut self,
        name: &str,
        ty: Ty,
        draw: impl FnOnce(&mut Pen<'_>) -> ExprId,
    ) -> DefId {
        let def = self.define_unnamed();
        let option = self.option_of(def, name);
        let path = self.path();
        self.route_with(def, path, vec![option], Ty::STR, |d| d.text());
        let owner = BodyOwner::Site(option.site);
        self.body(owner, BodyKind::Option, ty, draw);
        def
    }

    /// A client with these functions, which take nothing and yield nothing.
    /// Each has the option `idempotent` with this value, if it has one, and so
    /// has the client.
    pub fn client(&mut self, own: Option<bool>, all: &[(Verb, Option<bool>)]) -> Vec<DefId> {
        let client = self.define("sky");
        let options: Vec<OptionDecl> = own
            .map(|_| self.option_of(client, "idempotent"))
            .into_iter()
            .collect();
        let mut bodies: Vec<(SiteId, bool)> = Vec::new();
        bodies.extend(options.iter().map(|option| option.site).zip(own));
        let defs = all.iter().enumerate().map(|(n, _)| {
            let text = format!("call{n}");
            let name = self.name(&text);
            let parent = Parent::Def(client);
            self.p
                .def(parent, Some(name), &text, name.span, Visibility::Module)
        });
        let defs: Vec<DefId> = defs.collect();
        let functions = defs.clone();
        let decl = ClientDecl { options, functions };
        self.p.set_kind(client, DefKind::Client(decl));
        for (&def, &(verb, own)) in defs.iter().zip(all) {
            let options: Vec<OptionDecl> = own
                .map(|_| self.option_of(def, "idempotent"))
                .into_iter()
                .collect();
            bodies.extend(options.iter().map(|option| option.site).zip(own));
            let decl = ClientFnDecl {
                signature: self.signature(&[], Ty::VOID),
                verb,
                path: self.path(),
                origins: Vec::new(),
                options,
                errors: Some(ErrorSet::new()),
                effects: None,
            };
            self.p.set_kind(def, DefKind::ClientFn(decl));
        }
        for (site, value) in bodies {
            let owner = BodyOwner::Site(site);
            self.body(owner, BodyKind::Option, Ty::BOOL, |d| match value {
                true => d.yes(),
                false => d.literal(Ty::BOOL, LiteralKind::False, "false"),
            });
        }
        defs
    }

    /// A record type with one line `require`, or with one field that has a
    /// default. `draw` writes what the one asks or the other is.
    pub fn record(
        &mut self,
        name: &str,
        has_invariant: bool,
        draw: impl FnOnce(&mut Pen<'_>) -> ExprId,
    ) -> Ty {
        let (def, ty) = self.declare_record(name);
        let (site, kind) = if has_invariant {
            let span = self.span();
            let site = self.p.site(def, SiteKind::Invariant, span);
            let message = "m".into();
            let parts = vec![HeaderPart {
                kind: PartKind::Invariant,
                name: None,
                ty: None,
                span,
            }];
            let types = self.p.types_mut();
            let decl = RecordDecl {
                fields: types.record(&[]),
                invariants: vec![Invariant { site, message }],
            };
            types.set_contents(def, Contents::Record(decl));
            self.p.set_kind(def, DefKind::Type(TypeDecl { parts }));
            (site, BodyKind::Invariant)
        } else {
            (self.fill_record(def, &[]), BodyKind::Default)
        };
        self.body(BodyOwner::Site(site), kind, Ty::BOOL, draw);
        ty
    }

    /// A record type without contents so far.
    pub fn declare_record(&mut self, name: &str) -> (DefId, Ty) {
        let def = self.define(name);
        let types = self.p.types_mut();
        types.declare(def, DeclKind::Record, name, &[]);
        (def, types.declared(def, &[]))
    }

    /// Gives a record a field of each of these types, and behind them a `bool`
    /// with a default, whose body is still to be drawn.
    pub fn fill_record(&mut self, def: DefId, held: &[Ty]) -> SiteId {
        let (mut fields, mut parts) = (Vec::new(), Vec::new());
        for (n, &ty) in held.iter().enumerate() {
            let own = self.name(&format!("held{n}"));
            fields.push(Field::new(own.symbol, ty, Presence::Required));
            parts.push((own, ty));
        }
        let own = self.name("x");
        let kind = SiteKind::FieldDefault {
            case: None,
            field: own.symbol,
        };
        let site = self.p.site(def, kind, own.span);
        let types = self.p.types_mut();
        let used = types.site_use(site, &[]);
        fields.push(Field::new(own.symbol, Ty::BOOL, Presence::Default(used)));
        parts.push((own, Ty::BOOL));
        let decl = RecordDecl {
            fields: types.record(&fields),
            invariants: Vec::new(),
        };
        types.set_contents(def, Contents::Record(decl));
        let parts = parts.into_iter().map(|(own, ty)| HeaderPart {
            kind: PartKind::Field(None),
            name: Some(own),
            ty: Some(TypeRef { ty, span: own.span }),
            span: own.span,
        });
        let parts = parts.collect();
        self.p.set_kind(def, DefKind::Type(TypeDecl { parts }));
        site
    }

    /// An enum with one case, which has a `bool` with a default. The body of that
    /// is still to be drawn.
    pub fn choice(&mut self, name: &str) -> (Ty, SiteId) {
        let def = self.define(name);
        let (case, own) = (self.name("only"), self.name("x"));
        let kind = SiteKind::FieldDefault {
            case: Some(0),
            field: own.symbol,
        };
        let site = self.p.site(def, kind, own.span);
        let types = self.p.types_mut();
        types.declare(def, DeclKind::Enum, name, &[]);
        let used = types.site_use(site, &[]);
        let field = Field::new(own.symbol, Ty::BOOL, Presence::Default(used));
        let payload = types.record(&[field]);
        let name = case.symbol;
        types.set_contents(def, Contents::Enum(vec![CaseDecl { name, payload }]));
        let ty = types.declared(def, &[]);
        let only = HeaderPart {
            kind: PartKind::Case,
            name: Some(case),
            ty: None,
            span: case.span,
        };
        let (span, held) = (own.span, Ty::BOOL);
        let part = HeaderPart {
            kind: PartKind::Field(Some(0)),
            name: Some(own),
            ty: Some(TypeRef { ty: held, span }),
            span,
        };
        let parts = vec![only, part];
        self.p.set_kind(def, DefKind::Enum(TypeDecl { parts }));
        (ty, site)
    }

    /// The body of the default that [`World::fill_record`] made.
    pub fn draw_default(&mut self, site: SiteId, draw: impl FnOnce(&mut Pen<'_>) -> ExprId) {
        self.body(BodyOwner::Site(site), BodyKind::Default, Ty::BOOL, draw);
    }

    /// An entry that is given a job, stores something and does not wait.
    pub fn entry_of_job(&mut self, part: &str, name: &str, result: Ty) -> EntryRef {
        let entry = self.entry(part, name, &[], result);
        let mut signature = self.signature(&[Ty::INT], result);
        signature.params[0].form = ParamForm::Job;
        let implementation = Implementation::Native;
        self.p.entry(
            entry,
            LibraryEntry {
                signature,
                implementation,
            },
        );
        self.change(entry, |info| info.effects = set(&[Effect::Emit]));
        entry
    }

    /// An entry `() -> void` that is written in Ryo, with the function that is
    /// its body if the program has it, and what the library says of it.
    pub fn written_in_ryo(
        &mut self,
        name: &str,
        function: Option<DefId>,
        effects: &[Effect],
        waits: bool,
    ) -> EntryRef {
        let entry = EntryRef {
            part: LibraryPart::Prelude(self.p.name("ryo")),
            name: self.p.name(name),
            overload: 0,
        };
        let signature = self.signature(&[], Ty::VOID);
        let implementation = Implementation::Prelude { function: None };
        self.p.entry(
            entry,
            LibraryEntry {
                signature,
                implementation,
            },
        );
        if let Some(function) = function {
            assert!(self.p.implement(entry, function));
        }
        let info = EntryInfo {
            errors: ErrorSet::new(),
            effects: set(effects),
            waits,
            is_test: false,
            known: Known::of(self.p.types(), entry),
            symbol: None,
        };
        self.library.insert(entry, info);
        entry
    }

    /// An entry that is given a function `() -> void`.
    pub fn runner(&mut self, part: &str, name: &str) -> EntryRef {
        let thunk = self.thunk();
        self.entry(part, name, &[thunk], Ty::VOID)
    }

    /// An entry that yields an `int` and does nothing.
    pub fn finder(&mut self) -> EntryRef {
        self.entry("doers", "find", &[], Ty::INT)
    }

    /// Changes what is said of an entry.
    pub fn change(&mut self, entry: EntryRef, change: impl FnOnce(&mut EntryInfo)) {
        let mut info = self.library.get(entry).expect("it is there").clone();
        change(&mut info);
        self.library.insert(entry, info);
    }

    /// A signature whose result is not written.
    pub fn result(signature: &Signature) -> Ty {
        match signature.result {
            ResultType::Written(ty) => ty.ty,
            ResultType::Inferred(ty) => ty.expect("it is known"),
        }
    }
}

impl Pen<'_> {
    pub fn span_of(&self, expr: ExprId) -> Span {
        self.b.exprs()[expr].span
    }

    pub fn text(&mut self) -> ExprId {
        self.literal(Ty::STR, LiteralKind::Str, "\"x\"")
    }

    pub fn int(&mut self) -> ExprId {
        self.literal(Ty::INT, LiteralKind::Int, "1")
    }

    /// Does this.
    pub fn does(&mut self, effect: Effect) -> ExprId {
        let entry = self.w.doer(effect);
        self.call_entry(entry, Vec::new(), Ty::VOID)
    }

    /// Waits and does nothing.
    pub fn waits(&mut self) -> ExprId {
        let entry = self.w.waiter();
        self.call_entry(entry, Vec::new(), Ty::VOID)
    }

    pub fn nothing(&mut self) -> ExprId {
        self.block(Vec::new(), None)
    }

    /// What stands for an expression that was refused.
    pub fn refused(&mut self) -> ExprId {
        self.expr(Ty::ERROR, ExprKind::Error(Vec::new()))
    }

    /// `let x: ty = value`.
    pub fn bind_as(&mut self, ty: Ty, value: ExprId) -> (Piece, LocalId) {
        let name = self.w.name("x");
        let local = self.b.local(name.symbol, ty, name.span, LocalOrigin::Let);
        let pat = self.b.pat(ty, name.span, PatKind::Bind(local));
        let span = name.span;
        let ty = Some(TypeRef { ty, span });
        let stmt = self.stmt(StmtKind::Let { pat, ty, value });
        (Piece::Stmt(stmt), local)
    }

    /// `value[1]` of a list.
    pub fn item(&mut self, value: ExprId) -> ExprId {
        let TyKind::List(item) = self.w.p.types().kind(self.ty(value)) else {
            panic!("it is no list");
        };
        let at = At::One(self.int());
        let subject = value;
        self.expr(item, ExprKind::Index { subject, at })
    }

    /// These one after the other. What one yields gets a name.
    pub fn all(&mut self, exprs: Vec<ExprId>) -> ExprId {
        self.with_value(exprs, None)
    }

    /// The same, and then this value.
    pub fn with_value(&mut self, exprs: Vec<ExprId>, value: Option<ExprId>) -> ExprId {
        let pieces = exprs.into_iter().map(|expr| {
            if self.ty(expr) == Ty::VOID {
                Piece::Void(expr)
            } else {
                Piece::Stmt(self.bind(expr).0)
            }
        });
        let pieces = pieces.collect();
        self.block(pieces, value)
    }

    /// A block that ends in this, whose value nobody uses.
    pub fn dropped(&mut self, last: ExprId) -> ExprId {
        let ty = match self.ty(last) {
            Ty::NEVER => Ty::NEVER,
            _ => Ty::VOID,
        };
        let value = Some(last);
        let stmts = Vec::new();
        self.expr(ty, ExprKind::Block(Block { stmts, value }))
    }

    /// The same, after these statements.
    pub fn dropped_after(&mut self, pieces: Vec<Piece>, last: ExprId) -> ExprId {
        let last = self.dropped(last);
        self.block(pieces, Some(last))
    }

    /// `(params) => …`.
    pub fn lambda_of(
        &mut self,
        params: &[Ty],
        draw: impl FnOnce(&mut Self, &[LocalId]) -> ExprId,
    ) -> ExprId {
        let mut locals = Vec::new();
        for (n, &ty) in (0..).zip(params) {
            let name = self.w.name("p");
            let origin = LocalOrigin::Lambda(n);
            locals.push(self.b.local(name.symbol, ty, name.span, origin));
        }
        let body = draw(self, &locals);
        let result = self.ty(body);
        self.lambda_yielding(params, locals, body, result)
    }

    pub fn lambda_yielding(
        &mut self,
        params: &[Ty],
        locals: Vec<LocalId>,
        body: ExprId,
        result: Ty,
    ) -> ExprId {
        let ty = self.w.p.types_mut().function(params, result);
        let span = self.w.span();
        let lambda = self.b.lambda(locals, body, result, span);
        self.expr(ty, ExprKind::Lambda(lambda))
    }

    /// `{ … }` without parameters.
    pub fn thunk(&mut self, draw: impl FnOnce(&mut Self) -> ExprId) -> ExprId {
        self.lambda_of(&[], |d, _| draw(d))
    }

    /// The name of a function without type parameters.
    pub fn named(&mut self, def: DefId) -> ExprId {
        let signature = self.w.p.program().def(def).kind.signature();
        let signature = signature.expect("it is a function").clone();
        let params = signature.params.iter().filter_map(crate::ty::Param::ty);
        let params: Vec<Ty> = params.collect();
        let result = World::result(&signature);
        let ty = self.w.p.types_mut().function(&params, result);
        let name = match self.w.p.program().def(def).kind {
            DefKind::ClientFn(_) => NameRef::ClientFn(def),
            _ => NameRef::Function {
                def,
                type_args: Vec::new(),
            },
        };
        self.expr(ty, ExprKind::Name(name))
    }

    pub fn named_entry(&mut self, entry: EntryRef) -> ExprId {
        let signature = &self
            .w
            .p
            .program()
            .entry(entry)
            .expect("it is there")
            .signature;
        let params = signature.params.iter().filter_map(crate::ty::Param::ty);
        let (params, result) = (params.collect::<Vec<Ty>>(), World::result(signature));
        let ty = self.w.p.types_mut().function(&params, result);
        let type_args = Vec::new();
        self.expr(ty, ExprKind::Name(NameRef::Entry { entry, type_args }))
    }

    /// A call of a function, a job, or a function of a client.
    pub fn call_def(&mut self, def: DefId, args: Vec<ExprId>) -> ExprId {
        let kind = &self.w.p.program().def(def).kind;
        let result = World::result(kind.signature().expect("it is a function"));
        let callee = match kind {
            DefKind::Job(_) => Callee::Job(def),
            DefKind::ClientFn(_) => Callee::ClientFn(def),
            _ => Callee::Function {
                def,
                type_args: Vec::new(),
            },
        };
        self.call(result, callee, numbered(args, ArgParam::Param))
    }

    pub fn call_value(&mut self, value: ExprId, args: Vec<ExprId>) -> ExprId {
        let TyKind::Function(_, result) = self.w.p.types().kind(self.ty(value)) else {
            panic!("it is no function");
        };
        let args = numbered(args, ArgParam::Position);
        self.call(result, Callee::Value(value), args)
    }

    /// `parallel` with these branches, as all of a body.
    pub fn parallel<F, const N: usize>(&mut self, branches: [F; N]) -> ExprId
    where
        F: FnOnce(&mut Pen<'_>) -> ExprId,
    {
        let branches = branches.map(|draw| {
            let body = draw(self);
            let (result, span) = (self.ty(body), self.w.span());
            Branch {
                pat: None,
                ty: None,
                lambda: self.b.lambda(Vec::new(), body, result, span),
                span,
            }
        });
        let stmt = self.stmt(StmtKind::Parallel(branches.into()));
        self.block(vec![Piece::Stmt(stmt)], None)
    }

    /// `for x in over { }`, as all of a body.
    pub fn each(&mut self, over: Over, item: Ty) -> ExprId {
        let name = self.w.name("x");
        let local = self.b.local(name.symbol, item, name.span, LocalOrigin::For);
        let kind = ExprKind::For {
            over,
            names: vec![local],
            body: self.nothing(),
            yields: false,
        };
        self.expr(Ty::VOID, kind)
    }

    /// The result of a route, made of this value.
    pub fn answer(
        &mut self,
        operand: ExprId,
        row: ResultRow,
        does: Effects,
        waits: bool,
    ) -> ExprId {
        let response = self.w.of_library("Response");
        let result = ResultConversion {
            operand: Some(operand),
            row,
            effects: Some(does),
            can_wait: Some(waits),
        };
        self.expr(response, ExprKind::ResultConversion(result))
    }

    /// A call of an entry with one type parameter.
    pub fn call_with(&mut self, entry: EntryRef, type_arg: Ty, args: Vec<ExprId>) -> ExprId {
        let callee = Callee::Library {
            entry,
            type_args: vec![type_arg],
            job: None,
            choices: Vec::new(),
        };
        self.call(Ty::VOID, callee, numbered(args, ArgParam::Param))
    }

    /// A call of an entry that [`World::maker_of_any`] made.
    pub fn make_with(&mut self, entry: EntryRef, ty: Ty) -> ExprId {
        let callee = Callee::Library {
            entry,
            type_args: vec![ty],
            job: None,
            choices: Vec::new(),
        };
        self.call(ty, callee, Vec::new())
    }

    /// Gives a function `() -> void` to an entry.
    pub fn give(&mut self, part: &str, name: &str, value: ExprId) -> ExprId {
        let entry = self.w.runner(part, name);
        self.call_entry(entry, vec![value], Ty::VOID)
    }

    /// Gives a job to an entry.
    pub fn give_job(&mut self, entry: EntryRef, def: DefId, ty: Ty) -> ExprId {
        let span = self.w.span();
        let arg = Arg {
            param: ArgParam::Param(0),
            label: None,
            value: ArgValue::Job { def, span },
        };
        let defaults = Vec::new();
        let call = Call {
            callee: Callee::Library {
                entry,
                type_args: Vec::new(),
                job: Some(GivenJob { def, defaults }),
                choices: Vec::new(),
            },
            args: vec![arg],
            defaults: Vec::new(),
            form: CallForm::Plain,
            name: self.w.span(),
        };
        self.expr(ty, ExprKind::Call(call))
    }

    pub fn convert(&mut self, operand: ExprId, conversion: Conversion, ty: Ty) -> ExprId {
        let kind = ExprKind::Convert {
            operand,
            conversion,
        };
        self.expr(ty, kind)
    }

    /// `subject?.…`.
    pub fn safe(
        &mut self,
        subject: ExprId,
        draw: impl FnOnce(&mut Self, ExprId) -> ExprId,
    ) -> ExprId {
        let ty = self.w.p.types().without_null(self.ty(subject));
        let name = self.w.name("it");
        let origin = LocalOrigin::Receiver;
        let receiver = self.b.local(name.symbol, ty, name.span, origin);
        let value = self.local(receiver);
        let access = draw(self, value);
        let ty = self.ty(access);
        let ty = self.w.p.types_mut().nullable(ty);
        let kind = ExprKind::Safe {
            subject,
            receiver,
            access,
        };
        self.expr(ty, kind)
    }

    /// The value where it may be `null`.
    pub fn nullable(&mut self, value: ExprId) -> ExprId {
        let ty = self.ty(value);
        let ty = self.w.p.types_mut().nullable(ty);
        self.convert(value, Conversion::Nullable, ty)
    }

    /// `T.name()` of a table for a number.
    pub fn count(&mut self, table: DefId, name: &str) -> ExprId {
        self.of_table(table, name, Vec::new(), Ty::INT)
    }
}

/// A set of these.
pub fn set(effects: &[Effect]) -> Effects {
    effects.iter().copied().collect()
}
