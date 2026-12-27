//! Programs as statements, and the trees that the checker would make of them.
//!
//! The bench makes its program with this file as well, so it names the crate
//! as `sema`, which whoever includes it brings in.

use super::sema::calls::library::{EntryInfo, Known, Library};
use super::sema::calls::{Calls, Unit};
use super::sema::hir::{
    Arg, ArgParam, ArgValue, Block, BodyBuilder, BodyKind, BodyOwner, Branch, Call, CallForm,
    Callee, ContextDecl, ContextRef, Conversion, DefKind, ErrorSet, ExprId, ExprKind, FunctionDecl,
    HeaderPart, Implementation, ItRole, LetDecl, LibraryEntry, Literal, LiteralKind, LocalId,
    LocalOrigin, LogicOp, ModuleFile, ModuleId, NameRef, OptionDecl, Parent, PartKind, PatKind,
    Program, ProgramBuilder, RouteDecl, RouteParam, RoutePath, Segment, SiteKind, StmtId, StmtKind,
    Subject, TestDecl, TypeDecl, Verb, Visibility,
};
use super::sema::ty::{
    Contents, DeclKind, DefId, EntryRef, Kind, LibraryPart, Name, OpaqueDecl, Param, ParamDefault,
    ParamForm, Policy, PolicyAction, ResultType, Signature, SiteId, TableDecl, TableKey, Ty,
    TypeRef,
};
use ryo_base::{FileId, SourceDb, Span, TextRange};
use ryo_sig::{Effect, Effects};
use std::collections::BTreeMap;

/// A program.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Source {
    pub tables: Vec<Table>,
    /// Each yields a `bool`.
    pub contexts: Vec<Vec<Stmt>>,
    pub functions: Vec<Function>,
}

/// A table without columns, with the conditions of its policies. Without one
/// for writing, that for reading holds.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Table {
    pub read: Option<Vec<Cond>>,
    pub write: Option<Vec<Cond>>,
}

/// What a policy asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cond {
    /// The value of a context.
    Context(usize),
    /// Whether a table has a row.
    Exists(usize),
}

/// A declaration with a body.
#[derive(Debug, Clone, PartialEq)]
pub struct Function {
    pub kind: Which,
    pub body: Vec<Stmt>,
}

/// What it is.
#[derive(Debug, Clone, PartialEq)]
pub enum Which {
    /// `() -> void`.
    Plain,
    /// `(f: () -> void) -> void`.
    Taker,
    /// A route with a parameter.
    Route {
        /// What the default of the parameter does.
        default: Vec<Stmt>,
        /// The value of its option `error_page`, if it has one.
        page: Option<Value>,
    },
    /// A test, in which policies are off.
    Test,
    /// A `let` at the top of a file.
    Let,
}

/// A statement.
#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    /// Calls an entry that has this effect, and waits unless it is `time`.
    Do(Effect),
    /// Calls an entry that has none and waits.
    Wait,
    /// Runs an `sql` literal.
    Sql,
    /// Calls a function, which gets the value if it is a [`Which::Taker`].
    Call(usize, Option<Value>),
    /// `let x = f`.
    Name(usize),
    /// `let x = f` and `x(…)`.
    CallValue(usize, Option<Value>),
    /// `let x = () => …`.
    Keep(Lambda),
    /// Calls the parameter.
    CallParam,
    /// Reads a context.
    Context(usize),
    /// Counts the rows of a table.
    Read(usize),
    /// Makes a query with a condition.
    Build(usize, Lambda),
    /// Deletes the rows of a table.
    Delete(usize),
    /// Gives a function to an entry.
    Give(To, Value),
    /// `parallel`.
    Parallel(Vec<Lambda>),
}

/// An entry that is given a function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum To {
    /// One of which no rule knows.
    Library,
    Sudo,
    AfterCommit,
    AfterResponse,
    /// The `each` of a connection.
    Each,
    /// What makes a stream of others.
    Stream,
    /// One whose parameter may be `null`, so that it keeps the function.
    Nullable,
}

/// A function as a value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// By its name.
    Function(usize),
    /// `let x = f` before, and `x`.
    Local(usize),
    Lambda(Lambda),
    /// The own parameter.
    Param,
}

/// A lambda. The number is its own in the whole program.
#[derive(Debug, Clone, PartialEq)]
pub struct Lambda {
    pub id: usize,
    pub body: Vec<Stmt>,
}

/// What became of the program.
#[derive(Debug)]
pub struct Made {
    pub program: Program,
    pub library: Library,
    pub tables: Vec<DefId>,
    pub contexts: Vec<DefId>,
    pub functions: Vec<DefId>,
    /// The policies by table: for reading, and for writing.
    pub policies: Vec<[Option<SiteId>; 2]>,
    /// The defaults of the routes, by function.
    pub defaults: BTreeMap<usize, SiteId>,
    /// The options that have the pages of the routes, by function.
    pub pages: BTreeMap<usize, SiteId>,
    /// By [`Lambda::id`].
    pub lambdas: BTreeMap<usize, Unit>,
    /// The types of a [`Which::Plain`] and of a [`Which::Taker`].
    pub types: [Ty; 2],
}

impl Made {
    pub fn calls(&self) -> Calls<'_> {
        Calls::new(&self.program, &self.library)
    }

    /// The unit of the only body that this has.
    pub fn unit(&self, owner: BodyOwner) -> Unit {
        let mut all = self.program.bodies_of(owner);
        let body = all.next().expect("it has a body");
        assert_eq!(all.next(), None, "it has one body");
        Unit::Body(body)
    }
}

/// Makes the tree. It has passed the verifier.
pub fn made(source: &Source) -> Made {
    let mut w = World::new();
    let tables: Vec<DefId> = (0..source.tables.len())
        .map(|n| w.define(&format!("t{n}")))
        .collect();
    let mut policies = Vec::new();
    for (table, &def) in source.tables.iter().zip(&tables) {
        policies.push(w.table(def, [table.read.is_some(), table.write.is_some()]));
    }
    let contexts: Vec<DefId> = (0..source.contexts.len())
        .map(|n| {
            let def = w.define(&format!("c{n}"));
            let span = w.span();
            let ty = TypeRef { ty: Ty::BOOL, span };
            w.p.set_kind(def, DefKind::Context(ContextDecl { ty }));
            def
        })
        .collect();
    let (mut defaults, mut pages) = (BTreeMap::new(), BTreeMap::new());
    let mut functions = Vec::new();
    for (n, function) in source.functions.iter().enumerate() {
        let (def, [default, page]) = w.function(n, &function.kind);
        functions.push(def);
        defaults.extend(default.map(|site| (n, site)));
        pages.extend(page.map(|site| (n, site)));
    }
    let mut made = Drawn {
        w,
        source,
        tables: &tables,
        contexts: &contexts,
        functions: &functions,
        lambdas: BTreeMap::new(),
    };
    for (table, sites) in source.tables.iter().zip(&policies) {
        for (conds, site) in [&table.read, &table.write].into_iter().zip(sites) {
            if let (Some(conds), Some(site)) = (conds, *site) {
                made.policy(site, conds);
            }
        }
    }
    for (body, &def) in source.contexts.iter().zip(&contexts) {
        let owner = BodyOwner::Def(def);
        made.body(owner, BodyKind::Context, Ty::BOOL, false, body);
    }
    for (n, function) in source.functions.iter().enumerate() {
        let owner = BodyOwner::Def(functions[n]);
        let takes = function.kind == Which::Taker;
        let kind = match &function.kind {
            Which::Plain | Which::Taker => BodyKind::Function,
            Which::Route { .. } => BodyKind::Route,
            Which::Test => BodyKind::Test,
            Which::Let => BodyKind::Let,
        };
        made.body(owner, kind, Ty::VOID, takes, &function.body);
        if let Which::Route { default, page } = &function.kind {
            let owner = BodyOwner::Site(defaults[&n]);
            made.body(owner, BodyKind::Default, Ty::BOOL, false, default);
            if let Some(page) = page {
                made.option(pages[&n], page);
            }
        }
    }
    let Drawn { mut w, lambdas, .. } = made;
    let thunk = w.thunk();
    let types = [thunk, w.p.types_mut().function(&[thunk], Ty::VOID)];
    let (program, library) = w.finish();
    // The number of a body is known when all are there.
    let lambdas = lambdas.into_iter().map(|(id, (owner, lambda))| {
        let mut bodies = program.bodies_of(owner);
        let body = bodies.next().expect("it has a body");
        (id, Unit::Lambda(body, lambda))
    });
    Made {
        lambdas: lambdas.collect(),
        program,
        library,
        tables,
        contexts,
        functions,
        policies,
        defaults,
        pages,
        types,
    }
}

/// A program that is being made. Each thing in it has a place of its own in the
/// source, after all that was made before.
pub struct World {
    pub p: ProgramBuilder,
    pub library: Library,
    module: ModuleId,
    file: FileId,
    /// Where the next thing stands. Whoever sets it back gives two bodies the
    /// same places, as the instances of a function have them.
    pub next: u32,
    pub sql: DefId,
}

impl World {
    pub fn new() -> World {
        let mut p = ProgramBuilder::new();
        let file = SourceDb::new().add("a.ryo", " ").expect("one space");
        // The library's own types are defined before the package.
        let part = LibraryPart::Prelude(p.name("types"));
        let mut next = 0;
        let [sql, _, _] = ["Sql", "Response", "Error"].map(|text| {
            let span = Span::new(file, TextRange::at(next, 1));
            next += 1;
            let symbol = p.name(text);
            let name = Some(Name { symbol, span });
            let def = p.def(Parent::Library(part), name, text, span, Visibility::Public);
            let types = p.types_mut();
            types.declare(def, DeclKind::Opaque, text, &[]);
            let is_error = text == "Error";
            let fields = is_error.then(|| types.record(&[]));
            let kind = if is_error { Kind::Data } else { Kind::Handle };
            let encodable = is_error;
            let opaque = OpaqueDecl {
                kind,
                encodable,
                fields,
            };
            types.set_contents(def, Contents::Opaque(opaque));
            p.set_kind(def, DefKind::Opaque(TypeDecl { parts: Vec::new() }));
            def
        });
        let package = p.package("app", "1");
        let name = "a.ryo".into();
        let module = p.module(package, "", vec![ModuleFile { file, name }]);
        World {
            p,
            library: Library::default(),
            module,
            file,
            next,
            sql,
        }
    }

    /// The next place.
    pub fn span(&mut self) -> Span {
        let span = Span::new(self.file, TextRange::at(self.next, 1));
        self.next += 1;
        span
    }

    pub fn name(&mut self, text: &str) -> Name {
        let span = self.span();
        let symbol = self.p.name(text);
        Name { symbol, span }
    }

    pub fn define(&mut self, name: &str) -> DefId {
        let parent = Parent::Module(self.module);
        let own = self.name(name);
        let def = self
            .p
            .def(parent, Some(own), name, own.span, Visibility::Module);
        self.next += 1;
        def
    }

    /// A definition without a name.
    pub fn define_unnamed(&mut self) -> DefId {
        let span = self.span();
        let parent = Parent::Module(self.module);
        self.p.def(parent, None, "", span, Visibility::Module)
    }

    pub fn table(&mut self, def: DefId, has: [bool; 2]) -> [Option<SiteId>; 2] {
        let name = self.p.program().def(def).name.expect("a table has a name");
        let text = self.p.types().text(name.symbol).to_owned();
        self.p.types_mut().declare(def, DeclKind::Table, &text, &[]);
        let mut parts = Vec::new();
        let mut policies = Vec::new();
        let actions = [PolicyAction::Read, PolicyAction::Write];
        let sites = [0, 1].map(|n| {
            has[n].then(|| {
                let (action, span) = (actions[n], self.span());
                let site = self.p.site(def, SiteKind::Policy(action), span);
                parts.push(HeaderPart {
                    kind: PartKind::Policy(action),
                    name: None,
                    ty: None,
                    span,
                });
                policies.push(Policy { action, site });
                site
            })
        });
        let decl = TableDecl {
            stored_name: None,
            key: TableKey::Generated,
            columns: Vec::new(),
            many: Vec::new(),
            uniques: Vec::new(),
            indexes: Vec::new(),
            policies,
            invariants: Vec::new(),
        };
        self.p.types_mut().set_contents(def, Contents::Table(decl));
        self.p.set_kind(def, DefKind::Table(TypeDecl { parts }));
        sites
    }

    /// A declaration, and of a route the default and the page.
    fn function(&mut self, n: usize, kind: &Which) -> (DefId, [Option<SiteId>; 2]) {
        let taken = match kind {
            Which::Route { page, .. } => return self.route(n, page.is_some()),
            Which::Test => {
                let def = self.define_unnamed();
                let title = format!("test {n}").into();
                self.p.set_kind(def, DefKind::Test(TestDecl { title }));
                return (def, [None; 2]);
            }
            Which::Let => {
                let def = self.define(&format!("f{n}"));
                let decl = LetDecl {
                    written: None,
                    ty: Some(Ty::VOID),
                    order: None,
                };
                self.p.set_kind(def, DefKind::Let(decl));
                return (def, [None; 2]);
            }
            Which::Plain => Vec::new(),
            Which::Taker => vec![self.thunk()],
        };
        let def = self.define(&format!("f{n}"));
        let signature = self.signature(&taken, Ty::VOID);
        let component = false;
        let decl = FunctionDecl {
            signature,
            component,
        };
        self.p.set_kind(def, DefKind::Function(decl));
        (def, [None; 2])
    }

    fn route(&mut self, n: usize, has_page: bool) -> (DefId, [Option<SiteId>; 2]) {
        let def = self.define_unnamed();
        let span = self.span();
        let site = self.p.site(def, SiteKind::ParamDefault(0), span);
        let page = has_page.then(|| {
            let name = self.name("error_page");
            let site = self.p.site(def, SiteKind::Option(name.symbol), name.span);
            OptionDecl { name, site }
        });
        let of_page = page.as_ref().map(|page| page.site);
        let text = format!("r{n}").into();
        let decl = RouteDecl {
            verb: Verb::Get,
            path: RoutePath {
                segments: vec![Segment::Literal { text, span }],
                span,
            },
            params: vec![RouteParam {
                name: self.name("p"),
                ty: TypeRef { ty: Ty::BOOL, span },
                scope: None,
                default: Some(site),
                origin: None,
            }],
            options: page.into_iter().collect(),
            handler: None,
        };
        self.p.set_kind(def, DefKind::Route(decl));
        (def, [Some(site), of_page])
    }

    /// A signature without type parameters and defaults.
    pub fn signature(&mut self, params: &[Ty], result: Ty) -> Signature {
        let params = params.iter().map(|&ty| Param {
            name: self.name("p"),
            form: ParamForm::Value(ty),
            type_span: self.span(),
            default: ParamDefault::None,
        });
        Signature {
            params: params.collect(),
            type_params: Vec::new(),
            result: ResultType::Inferred(Some(result)),
        }
    }

    /// `() -> void`.
    pub fn thunk(&mut self) -> Ty {
        self.p.types_mut().function(&[], Ty::VOID)
    }

    /// An entry of the library, made when it is first asked for.
    pub fn entry(&mut self, part: &str, name: &str, params: &[Ty], result: Ty) -> EntryRef {
        let entry = EntryRef {
            part: LibraryPart::Prelude(self.p.name(part)),
            name: self.p.name(name),
            overload: 0,
        };
        if self.library.get(entry).is_none() {
            let signature = self.signature(params, result);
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
                waits: false,
                is_test: false,
                known: Known::of(self.p.types(), entry),
                symbol: None,
            };
            self.library.insert(entry, info);
        }
        entry
    }

    /// An entry that has this effect. It waits unless it is `time`.
    pub fn doer(&mut self, effect: Effect) -> EntryRef {
        let entry = self.entry("doers", effect.name(), &[], Ty::VOID);
        let mut info = self.library.get(entry).expect("it is there").clone();
        info.effects = Effects::NONE.with(effect);
        info.waits = effect != Effect::Time;
        self.library.insert(entry, info);
        entry
    }

    /// An entry that has no effect and waits.
    pub fn waiter(&mut self) -> EntryRef {
        let entry = self.entry("doers", "wait", &[], Ty::VOID);
        let mut info = self.library.get(entry).expect("it is there").clone();
        info.waits = true;
        self.library.insert(entry, info);
        entry
    }

    pub fn finish(self) -> (Program, Library) {
        let mut p = self.p;
        assert_eq!(p.types_mut().settle(), [], "an alias reaches itself");
        let program = p.finish().expect("the program is well-formed");
        (program, self.library)
    }
}

/// The bodies of a [`Source`], drawn one after the other.
struct Drawn<'s> {
    w: World,
    source: &'s Source,
    tables: &'s [DefId],
    contexts: &'s [DefId],
    functions: &'s [DefId],
    lambdas: BTreeMap<usize, (BodyOwner, super::sema::hir::LambdaId)>,
}

/// A statement of a block, or an expression of type `void`, which is one unless
/// it stands at the end.
pub enum Piece {
    Stmt(StmtId),
    Void(ExprId),
}

impl Drawn<'_> {
    fn body(&mut self, owner: BodyOwner, kind: BodyKind, ty: Ty, takes: bool, body: &[Stmt]) {
        let mut writer = self.writer(owner, kind, takes);
        let root = writer.block(body, ty == Ty::BOOL);
        writer.pen.finish(root, ty);
    }

    /// An option whose value is this function.
    fn option(&mut self, site: SiteId, value: &Value) {
        let mut writer = self.writer(BodyOwner::Site(site), BodyKind::Option, false);
        let mut pieces = Vec::new();
        let mut root = writer.value(&mut pieces, value);
        if !pieces.is_empty() {
            root = writer.pen.block(pieces, Some(root));
        }
        let ty = writer.pen.ty(root);
        writer.pen.finish(root, ty);
    }

    fn writer(&mut self, owner: BodyOwner, kind: BodyKind, takes: bool) -> Writer<'_, '_> {
        let span = self.w.span();
        let mut pen = Pen::new(&mut self.w, owner, kind, span);
        let param = takes.then(|| {
            let ty = pen.w.thunk();
            pen.param("p", ty, LocalOrigin::Param(0))
        });
        if kind == BodyKind::Route {
            pen.param("p", Ty::BOOL, LocalOrigin::Param(0));
        }
        Writer {
            pen,
            source: self.source,
            tables: self.tables,
            contexts: self.contexts,
            functions: self.functions,
            lambdas: &mut self.lambdas,
            owner,
            param,
        }
    }

    fn policy(&mut self, site: SiteId, conds: &[Cond]) {
        let span = self.w.span();
        let owner = BodyOwner::Site(site);
        let table = self.w.p.program().sites()[site].owner;
        let row = self.w.p.types_mut().declared(table, &[]);
        let mut pen = Pen::new(&mut self.w, owner, BodyKind::Policy, span);
        pen.param("it", row, LocalOrigin::It(ItRole::PolicyRow));
        let mut root = pen.yes();
        for cond in conds {
            let right = match *cond {
                Cond::Context(n) => pen.context(self.contexts[n]),
                Cond::Exists(n) => pen.of_table(self.tables[n], "exists", Vec::new(), Ty::BOOL),
            };
            let (op, left) = (LogicOp::And, root);
            root = pen.expr(Ty::BOOL, ExprKind::Logic { op, left, right });
        }
        pen.finish(root, Ty::BOOL);
    }
}

/// Draws the nodes of one body.
pub struct Pen<'w> {
    pub w: &'w mut World,
    pub b: BodyBuilder,
}

impl Pen<'_> {
    pub fn new(w: &mut World, owner: BodyOwner, kind: BodyKind, span: Span) -> Pen<'_> {
        let b = BodyBuilder::new(owner, kind, span);
        Pen { w, b }
    }

    pub fn finish(self, root: ExprId, result: Ty) {
        let body = self.b.finish(root, result, self.w.p.types());
        self.w.p.body(body.expect("the body is a tree"));
    }

    pub fn param(&mut self, name: &str, ty: Ty, origin: LocalOrigin) -> LocalId {
        let name = self.w.name(name);
        self.b.param(name.symbol, ty, name.span, origin)
    }

    pub fn expr(&mut self, ty: Ty, kind: ExprKind) -> ExprId {
        let span = self.w.span();
        self.b.expr(ty, span, kind)
    }

    pub fn stmt(&mut self, kind: StmtKind) -> StmtId {
        let span = self.w.span();
        self.b.stmt(span, kind)
    }

    pub fn ty(&self, expr: ExprId) -> Ty {
        self.b.exprs()[expr].ty
    }

    pub fn literal(&mut self, ty: Ty, kind: LiteralKind, text: &str) -> ExprId {
        let (text, value) = (text.into(), None);
        self.expr(ty, ExprKind::Literal(Literal { kind, text, value }))
    }

    pub fn yes(&mut self) -> ExprId {
        self.literal(Ty::BOOL, LiteralKind::True, "true")
    }

    pub fn local(&mut self, local: LocalId) -> ExprId {
        let ty = self.b.locals()[local].ty;
        self.expr(ty, ExprKind::Local(local))
    }

    /// `let x = value`.
    pub fn bind(&mut self, value: ExprId) -> (StmtId, LocalId) {
        let ty = self.ty(value);
        let name = self.w.name("x");
        let local = self.b.local(name.symbol, ty, name.span, LocalOrigin::Let);
        let pat = self.b.pat(ty, name.span, PatKind::Bind(local));
        let stmt = self.stmt(StmtKind::Let {
            pat,
            ty: None,
            value,
        });
        (stmt, local)
    }

    /// A block of these, with a value if it has one.
    pub fn block(&mut self, mut pieces: Vec<Piece>, value: Option<ExprId>) -> ExprId {
        let ends = match (value, pieces.last()) {
            (None, Some(&Piece::Void(end))) => {
                pieces.pop();
                Some(end)
            }
            _ => value,
        };
        let stmts = pieces.into_iter().map(|piece| match piece {
            Piece::Stmt(stmt) => stmt,
            Piece::Void(expr) => self.stmt(StmtKind::Expr(expr)),
        });
        let stmts = stmts.collect();
        let ty = ends.map_or(Ty::VOID, |end| self.ty(end));
        let value = ends;
        self.expr(ty, ExprKind::Block(Block { stmts, value }))
    }

    pub fn context(&mut self, def: DefId) -> ExprId {
        let context = NameRef::Context(ContextRef::Def(def));
        self.expr(Ty::BOOL, ExprKind::Name(context))
    }

    pub fn call(&mut self, ty: Ty, callee: Callee, args: Vec<Arg>) -> ExprId {
        let call = Call {
            callee,
            args,
            defaults: Vec::new(),
            form: CallForm::Plain,
            name: self.w.span(),
        };
        self.expr(ty, ExprKind::Call(call))
    }

    pub fn call_entry(&mut self, entry: EntryRef, args: Vec<ExprId>, ty: Ty) -> ExprId {
        let callee = Callee::Library {
            entry,
            type_args: Vec::new(),
            job: None,
            choices: Vec::new(),
        };
        self.call(ty, callee, numbered(args, ArgParam::Param))
    }

    /// `Table.name(args)`.
    pub fn of_table(&mut self, def: DefId, name: &str, args: Vec<ExprId>, ty: Ty) -> ExprId {
        let span = self.w.span();
        self.operation(Subject::Table { def, span }, name, args, ty)
    }

    pub fn operation(&mut self, subject: Subject, name: &str, args: Vec<ExprId>, ty: Ty) -> ExprId {
        let name = self.w.name(name);
        let (args, it) = (numbered(args, ArgParam::Position), None);
        self.expr(
            ty,
            ExprKind::Operation {
                subject,
                name,
                args,
                it,
            },
        )
    }
}

/// Arguments for the parameters in their order.
pub fn numbered(args: Vec<ExprId>, param: fn(u32) -> ArgParam) -> Vec<Arg> {
    let arg = |(n, value)| Arg {
        param: param(n),
        label: None,
        value: ArgValue::Expr(value),
    };
    (0..).zip(args).map(arg).collect()
}

/// Draws the statements of one body.
struct Writer<'w, 's> {
    pen: Pen<'w>,
    source: &'s Source,
    tables: &'s [DefId],
    contexts: &'s [DefId],
    functions: &'s [DefId],
    lambdas: &'w mut BTreeMap<usize, (BodyOwner, super::sema::hir::LambdaId)>,
    owner: BodyOwner,
    param: Option<LocalId>,
}

impl Writer<'_, '_> {
    /// The statements, and `true` at the end if a `bool` is asked for.
    fn block(&mut self, stmts: &[Stmt], yields: bool) -> ExprId {
        let mut pieces = Vec::new();
        for stmt in stmts {
            self.stmt(&mut pieces, stmt);
        }
        let value = yields.then(|| self.pen.yes());
        self.pen.block(pieces, value)
    }

    fn lambda(&mut self, lambda: &Lambda, row: Option<Ty>) -> super::sema::hir::LambdaId {
        let params = row.map(|row| {
            let name = self.pen.w.name("row");
            let origin = LocalOrigin::Lambda(0);
            self.pen.b.local(name.symbol, row, name.span, origin)
        });
        let body = self.block(&lambda.body, row.is_some());
        let (span, result) = (self.pen.w.span(), self.pen.ty(body));
        let made = self
            .pen
            .b
            .lambda(params.into_iter().collect(), body, result, span);
        let old = self.lambdas.insert(lambda.id, (self.owner, made));
        assert_eq!(old, None, "two lambdas have the number {}", lambda.id);
        made
    }

    fn function(&mut self, n: usize) -> ExprId {
        let takes = self.source.functions[n].kind == Which::Taker;
        let thunk = self.pen.w.thunk();
        let ty = match takes {
            true => self.pen.w.p.types_mut().function(&[thunk], Ty::VOID),
            false => thunk,
        };
        let (def, type_args) = (self.functions[n], Vec::new());
        self.pen
            .expr(ty, ExprKind::Name(NameRef::Function { def, type_args }))
    }

    fn value(&mut self, pieces: &mut Vec<Piece>, value: &Value) -> ExprId {
        match value {
            Value::Function(n) => self.function(*n),
            Value::Local(n) => {
                let function = self.function(*n);
                let (stmt, local) = self.pen.bind(function);
                pieces.push(Piece::Stmt(stmt));
                self.pen.local(local)
            }
            Value::Lambda(lambda) => {
                let ty = self.pen.w.thunk();
                let lambda = self.lambda(lambda, None);
                self.pen.expr(ty, ExprKind::Lambda(lambda))
            }
            Value::Param => {
                let param = self.param.expect("it has a parameter");
                self.pen.local(param)
            }
        }
    }

    fn bound(&mut self, pieces: &mut Vec<Piece>, value: ExprId) -> LocalId {
        let (stmt, local) = self.pen.bind(value);
        pieces.push(Piece::Stmt(stmt));
        local
    }

    fn stmt(&mut self, pieces: &mut Vec<Piece>, stmt: &Stmt) {
        match stmt {
            Stmt::Do(effect) => {
                let entry = self.pen.w.doer(*effect);
                pieces.push(Piece::Void(self.pen.call_entry(
                    entry,
                    Vec::new(),
                    Ty::VOID,
                )));
            }
            Stmt::Wait => {
                let entry = self.pen.w.waiter();
                pieces.push(Piece::Void(self.pen.call_entry(
                    entry,
                    Vec::new(),
                    Ty::VOID,
                )));
            }
            Stmt::Sql => {
                let def = self.pen.w.sql;
                let ty = self.pen.w.p.types_mut().declared(def, &[]);
                let literal = self.pen.literal(ty, LiteralKind::Sql, "sql\"x\"");
                let subject = Subject::Value(literal);
                let run = self.pen.operation(subject, "run", Vec::new(), Ty::INT);
                self.bound(pieces, run);
            }
            Stmt::Call(n, value) => {
                let args = value.iter().map(|value| self.value(pieces, value));
                let args: Vec<ExprId> = args.collect();
                let (def, type_args) = (self.functions[*n], Vec::new());
                let callee = Callee::Function { def, type_args };
                let args = numbered(args, ArgParam::Param);
                pieces.push(Piece::Void(self.pen.call(Ty::VOID, callee, args)));
            }
            Stmt::Name(n) => {
                let function = self.function(*n);
                self.bound(pieces, function);
            }
            Stmt::CallValue(n, value) => {
                let function = self.function(*n);
                let local = self.bound(pieces, function);
                let args = value.iter().map(|value| self.value(pieces, value));
                let args: Vec<ExprId> = args.collect();
                self.call_local(pieces, local, args);
            }
            Stmt::Keep(lambda) => {
                let value = Value::Lambda(lambda.clone());
                let value = self.value(pieces, &value);
                self.bound(pieces, value);
            }
            Stmt::CallParam => {
                let param = self.param.expect("it has a parameter");
                self.call_local(pieces, param, Vec::new());
            }
            Stmt::Context(n) => {
                let value = self.pen.context(self.contexts[*n]);
                self.bound(pieces, value);
            }
            Stmt::Read(n) => {
                let table = self.tables[*n];
                let count = self.pen.of_table(table, "count", Vec::new(), Ty::INT);
                self.bound(pieces, count);
            }
            Stmt::Build(n, lambda) => {
                let table = self.tables[*n];
                let types = self.pen.w.p.types_mut();
                let row = types.declared(table, &[]);
                let (query, ty) = (types.query(row), types.function(&[row], Ty::BOOL));
                let lambda = self.lambda(lambda, Some(row));
                let lambda = self.pen.expr(ty, ExprKind::Lambda(lambda));
                let query = self.pen.of_table(table, "where", vec![lambda], query);
                self.bound(pieces, query);
            }
            Stmt::Delete(n) => {
                let table = self.tables[*n];
                let gone = self.pen.of_table(table, "delete", Vec::new(), Ty::INT);
                self.bound(pieces, gone);
            }
            Stmt::Give(to, value) => {
                let mut value = self.value(pieces, value);
                let mut ty = self.pen.w.thunk();
                if *to == To::Nullable {
                    ty = self.pen.w.p.types_mut().nullable(ty);
                    let (operand, conversion) = (value, Conversion::Nullable);
                    let kind = ExprKind::Convert {
                        operand,
                        conversion,
                    };
                    value = self.pen.expr(ty, kind);
                }
                let (part, name) = match to {
                    To::Library => ("doers", "run"),
                    To::Sudo => ("sudo", "sudo"),
                    To::AfterCommit => ("held", "after_commit"),
                    To::AfterResponse => ("held", "after_response"),
                    To::Each => ("sockets", "each"),
                    To::Stream => ("streams", "filter"),
                    To::Nullable => ("doers", "keep"),
                };
                let entry = self.pen.w.entry(part, name, &[ty], Ty::VOID);
                let call = self.pen.call_entry(entry, vec![value], Ty::VOID);
                pieces.push(Piece::Void(call));
            }
            Stmt::Parallel(branches) => {
                let branches = branches.iter().map(|branch| Branch {
                    pat: None,
                    ty: None,
                    lambda: self.lambda(branch, None),
                    span: self.pen.w.span(),
                });
                let kind = StmtKind::Parallel(branches.collect());
                let stmt = self.pen.stmt(kind);
                pieces.push(Piece::Stmt(stmt));
            }
        }
    }

    fn call_local(&mut self, pieces: &mut Vec<Piece>, local: LocalId, args: Vec<ExprId>) {
        let callee = Callee::Value(self.pen.local(local));
        let args = numbered(args, ArgParam::Position);
        pieces.push(Piece::Void(self.pen.call(Ty::VOID, callee, args)));
    }
}
