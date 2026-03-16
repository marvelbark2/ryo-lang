use crate::core::span::Span;

/// Import style:
/// - `Named`: `import { sqrt, PI } from "std/math"` — cherry-pick specific names
/// - `Module`: `import math from "std/math"` — bind entire module to an alias
#[derive(Debug, Clone)]
pub enum ImportKind {
    Named(Vec<String>),
    Module(String), // alias name, e.g. "math"
}

#[derive(Debug, Clone)]
pub struct ImportDecl {
    pub span: Span,
    pub kind: ImportKind,
    pub path: String,
}

#[derive(Debug, Clone)]
pub struct Program {
    pub imports: Vec<ImportDecl>,
    pub functions: Vec<FnDecl>,
    pub types: Vec<TypeDecl>,
    pub structs: Vec<StructDecl>,
    pub methods: Vec<MethodDecl>,
    pub events: Vec<EventDecl>,
    pub interfaces: Vec<InterfaceDecl>,
    pub server: ServerDecl,
    /// Module-level imports: (alias, vec of fn_names exported by the module)
    pub module_bindings: Vec<(String, Vec<String>)>,
    /// Optional top-level `database { url: "..." }` declaration.
    pub database: Option<DatabaseConfig>,
    pub schedule: Option<ScheduleBlock>,
}

// ── Event-driven ──────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct EventDecl {
    pub span: Span,
    pub name: String,
    pub fields: Vec<EventField>,
    pub handlers: Vec<EventHandler>,
}

#[derive(Debug, Clone)]
pub struct EventField {
    pub name: String,
    pub type_ann: Option<TypeAnnotation>,
    pub optional: bool,
}

/// A single handler inside an event declaration.
#[derive(Debug, Clone)]
pub enum EventHandler {
    /// `(param) { body }` or `(param) where guard { body }`
    Block {
        span: Span,
        param: String,
        guard: Option<Expr>,
        body: Block,
        local_count: u16,
    },
    /// `(param) |> filter(...) |> map(...) |> each(...)`
    Pipeline {
        span: Span,
        param: String,
        pipeline: Expr,
        local_count: u16,
    },
}

#[derive(Debug, Clone)]
pub struct TypeDecl {
    pub span: Span,
    pub name: String,
    pub fields: Vec<TypeField>,
}

#[derive(Debug, Clone)]
pub struct TypeField {
    pub name: String,
    pub type_ann: TypeAnnotation,
    pub optional: bool,
}

#[derive(Debug, Clone)]
pub struct InterfaceDecl {
    pub span: Span,
    pub name: String,
    pub methods: Vec<InterfaceMethod>,
}

/// A method signature inside an interface body.
/// `default_body` is `Some(block)` for default (mixin) methods, `None` for abstract.
#[derive(Debug, Clone)]
pub struct InterfaceMethod {
    pub name: String,
    pub params: Vec<String>,
    pub default_body: Option<Block>,
}

// ── ORM / Model block ─────────────────────────────────────────

/// Directive on a model field: `id => primary_key auto_increment`, `email => unique index`, etc.
#[derive(Debug, Clone)]
pub enum FieldDirective {
    PrimaryKey {
        auto_increment: bool,
    },
    Unique,
    Index,
    ForeignKey {
        target_type: String,
        target_field: String,
    },
    Default(Expr),
}

/// Relation kind inside a `model {}` block.
#[derive(Debug, Clone)]
pub enum RelationKind {
    HasMany { target: String, fk: String },
    BelongsTo { target: String, fk: String },
    HasOne { target: String, fk: String },
}

/// A relation declaration: `posts => has_many(Post, "user_id")`.
#[derive(Debug, Clone)]
pub struct RelationDecl {
    pub field: String,
    pub kind: RelationKind,
}

/// Per-field ORM metadata from the `model {}` block.
#[derive(Debug, Clone, Default)]
pub struct FieldMeta {
    pub directives: Vec<FieldDirective>,
}

/// The `model { table "x" ... }` sub-block inside a struct.
#[derive(Debug, Clone)]
pub struct ModelBlock {
    pub table: String,
    pub field_meta: std::collections::HashMap<String, FieldMeta>,
    pub relations: Vec<RelationDecl>,
}

/// Top-level `database { url: "sqlite://..." }` declaration.
#[derive(Debug, Clone)]
pub struct DatabaseConfig {
    pub span: Span,
    pub url_expr: Expr,
    pub max_connections_expr: Option<Expr>,
}

#[derive(Debug, Clone)]
pub struct StructDecl {
    pub span: Span,
    pub name: String,
    pub fields: Vec<StructField>,
    /// Interface names this struct declares it implements.
    pub implements: Vec<String>,
    /// Optional ORM model metadata.
    pub model: Option<ModelBlock>,
}

#[derive(Debug, Clone)]
pub struct StructField {
    pub name: String,
    pub type_ann: Option<TypeAnnotation>,
}

#[derive(Debug, Clone)]
pub struct MethodDecl {
    pub span: Span,
    pub receiver_name: String,
    pub receiver_type: String,
    pub name: String,
    pub params: Vec<Param>,
    pub body: Block,
    pub local_count: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeAnnotation {
    Str,
    Int,
    Float,
    Num,
    Bool,
    Array(Box<TypeAnnotation>),
    List,
    Map,
    Any,
    Type(String),
    Struct(String),
}

impl std::fmt::Display for TypeAnnotation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TypeAnnotation::Str => write!(f, "str"),
            TypeAnnotation::Int => write!(f, "int"),
            TypeAnnotation::Float => write!(f, "float"),
            TypeAnnotation::Num => write!(f, "num"),
            TypeAnnotation::Bool => write!(f, "bool"),
            TypeAnnotation::Array(inner) => write!(f, "[{}]", inner),
            TypeAnnotation::List => write!(f, "list"),
            TypeAnnotation::Map => write!(f, "map"),
            TypeAnnotation::Any => write!(f, "any"),
            TypeAnnotation::Type(name) => write!(f, "{}", name),
            TypeAnnotation::Struct(name) => write!(f, "{}", name),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: String,
    pub type_ann: Option<TypeAnnotation>,
}

impl Param {
    pub fn untyped(name: String) -> Self {
        Self {
            name,
            type_ann: None,
        }
    }

    pub fn typed(name: String, type_ann: TypeAnnotation) -> Self {
        Self {
            name,
            type_ann: Some(type_ann),
        }
    }
}

#[derive(Debug, Clone)]
pub struct FnDecl {
    pub span: Span,
    pub name: String,
    pub params: Vec<Param>,
    pub body: Block,
    pub local_count: u16,
    pub memo: bool,
}

#[derive(Debug, Clone)]
pub struct ServerDecl {
    pub span: Span,
    pub state: Vec<StateVar>,
    pub routes: Vec<RouteDecl>,
    pub ws_routes: Vec<WsRouteDecl>,
    pub statics: Vec<StaticDir>,
    pub middlewares: Vec<MiddlewareDecl>,
}

/// A `static "/public"` directive inside `server { }`.
/// Serves files from the given directory path.
#[derive(Debug, Clone)]
pub struct StaticDir {
    pub span: Span,
    pub path: String,
}

/// A `use fn(req, next) { ... }` or `use middleware_name` directive.
#[derive(Debug, Clone)]
pub struct MiddlewareDecl {
    pub span: Span,
    pub handler: FnExpr,
}

/// A variable declared inside `server { state { name = expr } }`.
/// Evaluated once at server startup, available in all route handlers.
#[derive(Debug, Clone)]
pub struct StateVar {
    pub name: String,
    pub init: Expr,
}

#[derive(Debug, Clone)]
pub struct RouteDecl {
    pub span: Span,
    pub method: HttpMethod,
    pub path: String,
    pub body_type: Option<String>,
    pub headers_type: Option<String>,
    pub cookies_type: Option<String>,
    pub handler: FnExpr,
    pub path_params: Vec<String>,
    pub query_params: Vec<String>,
    /// Set by the resolver: true if this route's handler (or any function it
    /// transitively calls) references a server `state { }` variable.
    pub uses_state: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
}

// ── WebSocket route ───────────────────────────────────────────

/// `ws "/path" (ctx) { config { ... } upgrade { ... } on open { ... } ... cleanup { ... } }`
#[derive(Debug, Clone)]
pub struct WsRouteDecl {
    pub span: Span,
    pub path: String,
    /// The context parameter name (e.g. `ctx`). Empty string if none.
    pub ctx_param: Option<String>,
    pub path_params: Vec<String>,
    pub query_params: Vec<String>,
    pub config: Vec<WsConfigEntry>,
    pub upgrade: Option<WsUpgradeBlock>,
    pub handlers: Vec<WsEventHandler>,
    pub cleanup: Option<Block>,
}

/// A key-value pair inside `config { ... }`.
#[derive(Debug, Clone)]
pub struct WsConfigEntry {
    pub name: String,
    pub value: Expr,
}

/// The `upgrade { ... }` block — runs before the WebSocket handshake completes.
#[derive(Debug, Clone)]
pub struct WsUpgradeBlock {
    pub span: Span,
    pub body: Block,
    pub local_count: u16,
}

/// A single `on <event>(<param>) { body }` handler inside a `ws` route.
#[derive(Debug, Clone)]
pub struct WsEventHandler {
    pub span: Span,
    pub event: WsEventKind,
    pub param: Option<String>,
    pub body: Block,
    pub local_count: u16,
}

/// The built-in WebSocket event names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsEventKind {
    Open,
    Message,
    Text,
    Json,
    Binary,
    Ping,
    Pong,
    Close,
    Error,
}

impl std::fmt::Display for WsEventKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WsEventKind::Open => write!(f, "open"),
            WsEventKind::Message => write!(f, "message"),
            WsEventKind::Text => write!(f, "text"),
            WsEventKind::Json => write!(f, "json"),
            WsEventKind::Binary => write!(f, "binary"),
            WsEventKind::Ping => write!(f, "ping"),
            WsEventKind::Pong => write!(f, "pong"),
            WsEventKind::Close => write!(f, "close"),
            WsEventKind::Error => write!(f, "error"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct FnExpr {
    pub span: Span,
    pub params: Vec<Param>,
    pub body: Block,
    pub local_count: u16,
}

#[derive(Debug, Clone)]
pub struct Block {
    pub span: Span,
    pub stmts: Vec<Stmt>,
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Let {
        id: ExprId,
        span: Span,
        mutable: bool,
        name: String,
        init: Expr,
    },
    Return {
        span: Span,
        value: Expr,
    },
    If {
        span: Span,
        cond: Expr,
        then_: Block,
        else_: Option<Block>,
    },
    While {
        span: Span,
        cond: Expr,
        body: Block,
    },
    ForIn {
        span: Span,
        variable: Expr,      // loop variable name
        iterable: Box<Expr>, // expression that produces an array
        body: Block,
    },
    Emit {
        span: Span,
        value: Expr,
    },
    EmitFrom {
        span: Span,
        value: Expr,
    },
    /// `emit EventName { field: expr, ... }` — dispatches to event handlers.
    EmitEvent {
        span: Span,
        event_name: String,
        fields: Vec<(String, Expr)>,
    },
    Loop {
        span: Span,
        body: Block,
    },
    Expr {
        span: Span,
        expr: Expr,
    },

    Block(Block),

    Break {
        span: Span,
    },
    Continue {
        span: Span,
    },
    Defer {
        span: Span,
        body: Block,
    },
    Throw {
        span: Span,
        value: Expr,
    },
    Parallel {
        span: Span,
        tasks: Vec<ParallelTask>,
    },
    /// `headers { "Key": expr, ... }` — sets response headers.
    SetHeaders {
        span: Span,
        fields: Vec<(String, Expr)>,
    },
    /// `cookies { name: expr (options) }` — sets response cookies.
    SetCookies {
        span: Span,
        entries: Vec<CookieEntry>,
    },
}

/// A cookie attribute inside a `cookies { name: value (options) }` block.
#[derive(Clone, Debug)]
pub enum CookieOption {
    HttpOnly(bool),
    Secure(bool),
    SameSite(String),
    MaxAge(Expr),
    Path(String),
    Domain(String),
}

/// A single entry inside a `cookies { ... }` block.
#[derive(Clone, Debug)]
pub struct CookieEntry {
    pub name: String,
    pub value: Expr,
    pub options: Vec<CookieOption>,
}

/// Classification of a statement inside a `parallel { }` block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParallelMode {
    /// `x = expr` — barrier, stores result in variable.
    JoinValue,
    /// `_ = expr` — barrier, discards result.
    JoinVoid,
    /// `expr` — fire-and-forget, no barrier.
    Detach,
}

/// A single task inside a `parallel { }` block.
#[derive(Clone, Debug)]
pub struct ParallelTask {
    pub id: ExprId,
    pub span: Span,
    pub mode: ParallelMode,
    /// Target variable name for `JoinValue`, `None` for `JoinVoid`/`Detach`.
    pub target: Option<String>,
    /// The expression to evaluate.
    pub expr: Expr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ExprId(pub u32);

#[derive(Clone, Debug)]
pub struct Expr {
    pub id: ExprId,
    pub span: Span,
    pub kind: ExprKind,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Null,
    Bool(bool),
    Number(f64),
    Str(String),
    InterpolatedStr(Vec<Expr>),

    Ident(String),
    Index(Box<Expr>, Box<Expr>), // e.g. users[0]

    List(Vec<Expr>),
    Map(Vec<(MapKey, Expr)>),

    Call(Box<Expr>, Vec<Expr>),
    Member(Box<Expr>, String),
    OptMember(Box<Expr>, String),

    Unary(UnOp, Box<Expr>),
    Binary(Box<Expr>, BinOp, Box<Expr>),
    Assign(String, Box<Expr>),

    Coalesce(Box<Expr>, Box<Expr>),
    Catch(Box<Expr>, CatchHandler),
    Pipe(Box<Expr>, Box<Expr>),     // expr |> expr (lazy pipeline)
    Stream(Block),                  // stream { ... emit ... }
    Lambda(Vec<String>, Box<Expr>), // x => expr  or  (x, y) => expr

    /// `parallel(source, limit: N, keep_order: bool) { item => body }`
    ///
    /// Evaluates to a `LazyStream` of all values emitted by `body`.
    /// Workers run concurrently (up to `limit`); ordering depends on `keep_order`.
    ParallelStream {
        source: Box<Expr>,
        limit: Option<Box<Expr>>,
        keep_order: bool,
        param: String,
        body: Block,
    },

    Match {
        value: Box<Expr>,
        arms: Vec<(Pattern, Expr)>,
    },

    StructInit(String, Vec<(String, Expr)>), // Point { x: 1, y: 2 }
    FieldAssign(Box<Expr>, String, Box<Expr>), // obj.field = value
    IndexAssign(Box<Expr>, Box<Expr>, Box<Expr>), // list[idx] = value

    /// `html { <tag>...</tag> }` — server-side HTML block
    Html(Vec<HtmlNode>),
}

#[derive(Clone, Debug)]
pub enum Pattern {
    Wildcard,
    Null,
    Bool(bool),
    Number(f64),
    Str(String),
    IStr(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Not, // !
    Neg, // -expr
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Lte,
    Gt,
    Gte,
    And,
    Or,
}

#[derive(Debug, Clone)]
pub enum CatchHandler {
    Block(Option<String>, Block),
    Arrow(Option<String>, Box<Expr>),
}

#[derive(Debug, Clone)]
pub enum MapKey {
    Ident(String),
    Str(String),
}

// ── HTML AST ──────────────────────────────────────────────────

/// A single node inside an `html { ... }` block.
#[derive(Debug, Clone)]
pub enum HtmlNode {
    /// Raw text: `Hello world`
    Text(String),
    /// `${expr}` — interpolation (auto-escaped, unless wrapped in `raw()`)
    Interpolation(Expr),
    /// `<tag attr="val" attr={expr}>children</tag>` or `<tag />`
    Element {
        tag: String,
        attrs: Vec<HtmlAttr>,
        children: Vec<HtmlNode>,
    },
    /// `<Component attr="val">children</Component>` — PascalCase → component call
    Component {
        name: String,
        deferred: bool,
        attrs: Vec<HtmlAttr>,
        children: Vec<HtmlNode>,
    },
    /// `if cond { nodes } else { nodes }` inside html blocks
    If {
        cond: Expr,
        then_: Vec<HtmlNode>,
        else_: Vec<HtmlNode>,
    },
    /// `for var in expr { nodes }` inside html blocks
    /// When `streamed` is true (`@for` syntax), each iteration flushes
    /// its rendered HTML as a separate chunk — enabling row-by-row streaming
    /// for large datasets (e.g. SQLite cursors).
    /// `fallback` contains nodes to display while the stream is running
    /// (rendered into the shell; removed when the first row arrives).
    ForIn {
        var_id: ExprId,
        variable: String,
        iterable: Expr,
        body: Vec<HtmlNode>,
        fallback: Vec<HtmlNode>,
        streamed: bool,
    },
}

/// An attribute on an HTML element or component.
#[derive(Debug, Clone)]
pub enum HtmlAttr {
    /// `name="literal"` — static attribute
    Static { name: String, value: String },
    /// `name={expr}` — dynamic attribute
    Dynamic { name: String, value: Expr },
}
#[derive(Debug, Clone)]
pub struct ScheduleBlock {
    pub span: Span,
    pub tasks: Vec<ScheduleTask>,
}

#[derive(Debug, Clone)]
pub struct ScheduleTask {
    pub span: Span,
    pub trigger: ScheduleTrigger,
    /// The event to emit: name + field initializers (evaluated lazily at trigger time).
    pub event_name: String,
    pub fields: Vec<(String, Expr)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ScheduleTrigger {
    Every(f64, String), // e.g. 30, "s"
    Cron(String),       // e.g. "* * * * *"
}
