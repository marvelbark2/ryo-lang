use std::sync::Arc;
use ryo_core::span::Span;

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
    pub clients: Vec<ClientDecl>,
    pub server: ServerDecl,
    /// Canonical V2 server declarations, preserving host targets and fallback.
    pub servers: Vec<VirtualServerDecl>,
    /// Module-level imports: (alias, vec of fn_names exported by the module)
    pub module_bindings: Vec<(String, Vec<String>)>,
    /// Optional top-level `database { url: "..." }` declaration.
    pub database: Option<DatabaseConfig>,
    pub schedule: Option<ScheduleBlock>,
    /// Test declarations: `test "name" { ... }`
    pub tests: Vec<TestDecl>,
    /// Fixture declarations: `fixture Name { ... }`
    pub fixtures: Vec<FixtureDecl>,
    /// Top-level middleware declarations: `middleware Name(params) { body }`
    pub middleware_decls: Vec<MiddlewareDeclTop>,
    /// Top-level provider declarations: `provide Name { body }`
    pub providers: Vec<ProviderDecl>,
    /// Top-level store declarations: `store Name { let ..., query ..., action ... }`
    pub stores: Vec<StoreDecl>,
    /// Top-level `config <kind> [<name>] { ... }` declarations.
    pub configs: Vec<ConfigDecl>,
    /// Top-level `resource <name> { start { ... } stop(p) { ... } }` declarations.
    pub resources: Vec<ResourceDecl>,
    /// Compile-time SQL literal registry. Empty after parse; populated at the
    /// end of `Resolver::resolve` by walking every `database.query*` /
    /// `database.execute` call and assigning a `query_id` to each unique
    /// (sql, method, config_name) triple. Dynamic-SQL call sites are absent.
    /// Phases 2–4 of the DB plan (pre-prepare, typed parsers, JIT lowering)
    /// read this by `query_id`.
    pub query_registry: crate::query_registry::QueryRegistry,
}

// ── Testing ───────────────────────────────────────────────────

/// A single parameterized test case entry: `{ input: 100, expected: 105 }`.
pub type WithCase = Expr;

/// `test "name" (timeout: 5000) (db: TestDB) { ... }`
#[derive(Debug, Clone)]
pub struct TestDecl {
    pub span: Span,
    /// Descriptive name string.
    pub name: String,
    /// Fixture injections: `(db: TestDB, cache: TestCache)`.
    pub params: Vec<Param>,
    /// Per-test timeout override in ms (from `(timeout: N)`).
    pub timeout: Option<u64>,
    /// Parameterized cases: `with [...]`.
    pub with_cases: Vec<WithCase>,
    /// If parameterized, the case binding name (first param before fixtures).
    pub case_binding: Option<String>,
    pub body: Block,
    pub local_count: u16,
}

/// `fixture Name { ... }` or `fixture Name (shared) { ... }`
#[derive(Debug, Clone)]
pub struct FixtureDecl {
    pub span: Span,
    pub name: String,
    /// Fixture dependencies: `fixture SeededDB (db: TestDB) { ... }`.
    pub params: Vec<Param>,
    /// `shared` flag — constructed once per file, shared across tests.
    pub shared: bool,
    pub body: Block,
    pub local_count: u16,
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
    /// Method parameters (receiver `self` is implicit, not listed). Types are
    /// optional until Stage 1 enforcement requires them.
    pub params: Vec<Param>,
    /// Declared return type (`name(...): T`). `None` until annotated.
    pub return_type: Option<TypeAnnotation>,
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

/// Write strategy for a cached model: how a committed write propagates to the
/// cache node once the database write succeeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CacheWrite {
    /// Re-read the row and replace the node (warm cache). Default.
    #[default]
    Refresh,
    /// Delete the node; the next read repopulates lazily.
    Evict,
}

/// How a cached model learns about writes (spec/trees-ryo.md §9.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CacheTrack {
    /// Best in-process tracking for the driver. Default.
    #[default]
    Auto,
    /// In-process only: ORM + raw writes on this process invalidate.
    Hook,
    /// DB triggers / CDC feed (parsed; not yet wired — behaves as Auto).
    Trigger,
    /// No automatic invalidation; coherence is TTL-only.
    Off,
}

/// The `cache { ttl 5m, write evict, track off }` directive inside a `model {}`
/// block (see spec/trees-ryo.md §4). Opt-in relational caching for the struct.
#[derive(Debug, Clone, Default)]
pub struct CacheBlock {
    /// Per-node TTL in milliseconds (falls back to the service default).
    pub ttl_ms: Option<u64>,
    /// What a committed write does to the node.
    pub write: CacheWrite,
    /// Change-tracking mode (§9.2).
    pub track: CacheTrack,
}

/// The `model { table "x" ... }` sub-block inside a struct.
#[derive(Debug, Clone)]
pub struct ModelBlock {
    pub table: String,
    pub field_meta: std::collections::HashMap<String, FieldMeta>,
    pub relations: Vec<RelationDecl>,
    /// Optional relational-cache configuration (`cache { ... }`).
    pub cache: Option<CacheBlock>,
}

/// Top-level `database { url: "sqlite://..." }` declaration.
#[derive(Debug, Clone)]
pub struct DatabaseConfig {
    pub span: Span,
    pub url_expr: Expr,
    pub max_connections_expr: Option<Expr>,
}

// ── Generic config system ─────────────────────────────────────────────────

/// An entry inside a `config` block: either a simple key-value field or
/// a named sub-block (e.g. `smtp { ... }` or `incoming support { ... }`).
#[derive(Debug, Clone)]
pub enum ConfigEntry {
    /// `key: <expr>` — a declarative field (str, num, bool, env(), secret(), …)
    Field { key: String, value: Expr },
    /// `<name> [<label>] { <entries>* }` — a named sub-block
    Block {
        name: String,
        /// Optional label: `incoming support { }` → label = Some("support")
        label: Option<String>,
        entries: Vec<ConfigEntry>,
    },
}

/// Top-level `config <kind> [<name>] { ... }` declaration.
///
/// Examples:
/// ```ryo
/// config mail { smtp { host: env("SMTP_HOST") } }
/// config mail billing { from: "billing@acme.com" }
/// #[test] config database { driver: "sqlite", path: ":memory:" }
/// ```
#[derive(Debug, Clone)]
pub struct ConfigDecl {
    pub span: Span,
    /// Config kind: "mail", "database", "cache", etc.
    pub kind: String,
    /// Optional name. `None` means "default".
    pub name: Option<String>,
    pub entries: Vec<ConfigEntry>,
    /// If `true`, this config is only active during test compilation.
    /// Parsed from `#[test] config ...`.
    pub test_only: bool,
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
    /// Declared return type (`fn (self) name(...): T`). `None` until annotated;
    /// Stage 1 will require this on every struct method.
    pub return_type: Option<TypeAnnotation>,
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
    Bytes,
    Array(Box<TypeAnnotation>),
    List,
    Map,
    Any,
    Upload,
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
            TypeAnnotation::Bytes => write!(f, "bytes"),
            TypeAnnotation::Array(inner) => write!(f, "[{}]", inner),
            TypeAnnotation::List => write!(f, "list"),
            TypeAnnotation::Map => write!(f, "map"),
            TypeAnnotation::Any => write!(f, "any"),
            TypeAnnotation::Upload => write!(f, "upload"),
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
    pub return_type: Option<TypeAnnotation>,
    pub body: Block,
    pub local_count: u16,
    pub memo: bool,
    /// Cached result of scanning the body for `defer` statements.
    pub has_defer: bool,
}

// ── Telemetry ─────────────────────────────────────────────────

/// Telemetry configuration block inside `server {}`.
/// When present, the runtime auto-instruments all routes, middleware, and providers.
#[derive(Debug, Clone)]
pub struct TelemetryConfig {
    pub service_name: String,
    pub exporter: TelemetryExporter,
    pub sampling: Option<f64>,
    pub file_path: Option<String>,
    /// Optional per-signal exporters (multi-exporter config)
    pub traces_exporter: Option<TelemetryExporter>,
    pub metrics_exporter: Option<TelemetryExporter>,
    pub logs_exporter: Option<TelemetryExporter>,
    /// Resource attributes attached to every span, metric, and log
    pub resource: Option<Vec<(String, String)>>,
    /// Whether telemetry is enabled (defaults to true)
    pub enabled: Option<bool>,
    /// Suppress stdout output; only write to file/exporter (defaults to false)
    pub silent: Option<bool>,
}

/// Exporter variant for the telemetry block.
#[derive(Debug, Clone)]
pub enum TelemetryExporter {
    Console,
    ConsoleFile(String),
    /// OTLP HTTP/JSON exporter: `otlp("http://localhost:4318")`
    Otlp(OtlpConfig),
    /// OTLP gRPC exporter: `otlp_grpc("http://localhost:4317")`
    OtlpGrpc(OtlpConfig),
    /// Prometheus pull-based metrics endpoint: `prometheus({ port: 9090 })`
    Prometheus(PrometheusConfig),
}

/// Configuration for OTLP exporters (HTTP or gRPC).
#[derive(Debug, Clone)]
pub struct OtlpConfig {
    pub endpoint: String,
    pub headers: Option<Vec<(String, String)>>,
    pub timeout_ms: Option<u64>,
    pub batch_size: Option<u32>,
    pub flush_interval_ms: Option<u64>,
    pub compression: Option<String>,
}

/// Configuration for Prometheus exporter.
#[derive(Debug, Clone)]
pub struct PrometheusConfig {
    pub port: u16,
}

#[derive(Debug, Clone)]
pub struct ServerDecl {
    pub span: Span,
    /// Declarative server config from `server { config { ... } }`.
    pub config: Vec<ConfigEntry>,
    /// Declarative security config from `server { security { ... } }`
    /// (see spec/18-server-config-spec-v2.md).
    pub security: Vec<ConfigEntry>,
    pub state: Vec<StateVar>,
    pub routes: Vec<RouteDecl>,
    pub ws_routes: Vec<WsRouteDecl>,
    /// GraphQL endpoints mounted inside `server { graphql "/path" { ... } }`.
    pub graphql: Vec<GraphqlDecl>,
    pub statics: Vec<StaticDir>,
    /// Global middleware references (use Name or use Name(args))
    pub middlewares: Vec<MiddlewareRef>,
    /// Optional telemetry configuration for auto-instrumentation
    pub telemetry: Option<TelemetryConfig>,
    /// Lifecycle event handlers: `on start { ... }`, `on shutdown(ctx) { ... }`, etc.
    pub lifecycle_handlers: Vec<LifecycleHandler>,
}

/// A single V2 `server` declaration with host targeting metadata.
///
/// Forms:
/// - `server "example.com" { ... }`
/// - `server ["example.com", "www.example.com"] { ... }`
/// - `server { ... }` (fallback)
#[derive(Debug, Clone)]
pub struct VirtualServerDecl {
    pub span: Span,
    /// Host targets as written in source (normalized at boot).
    pub hosts: Vec<String>,
    /// `true` for bare `server { ... }` fallback declarations.
    pub fallback: bool,
    pub server: ServerDecl,
}

/// A `static "/public"` directive inside `server { }`.
/// Serves files from the given directory path.
#[derive(Debug, Clone)]
pub struct StaticDir {
    pub span: Span,
    pub path: String,
}

/// A `graphql "/path" { ... }` directive inside `server { }`.
///
/// Carries the mount metadata plus the parsed schema. The schema models the
/// full Ryo GraphQL surface (see spec/22-graphql-spec.md): enums, inputs,
/// objects with `field` declarations, loaders, and the four operation kinds
/// (query, mutation, subscription, paginate). Resolver bodies that are
/// pure JSON literals are captured here; resolver bodies with real Ryo
/// expressions are recorded structurally and surfaced to the executor at
/// request time.
#[derive(Debug, Clone)]
pub struct GraphqlDecl {
    pub span: Span,
    pub path: String,
    /// Host targets inherited from the enclosing `server` declaration.
    /// Empty when this endpoint belongs to the fallback server.
    pub host_targets: Vec<String>,
    /// True when this endpoint belongs to a bare `server { ... }` fallback server.
    pub fallback_host: bool,
    /// Byte span of the schema body inside the source — the bytes between
    /// the opening `{` and matching closing `}`. Reserved for diagnostics.
    pub body_span: Span,
    /// Parsed schema (every top-level declaration inside the block body).
    pub schema: GraphqlSchema,
}

/// The parsed schema body of a `graphql "/path" { ... }` block.
#[derive(Debug, Clone, Default)]
pub struct GraphqlSchema {
    pub queries: Vec<GraphqlSchemaField>,
    pub mutations: Vec<GraphqlSchemaField>,
    pub subscriptions: Vec<GraphqlSchemaField>,
    pub paginates: Vec<GraphqlSchemaField>,
    pub loaders: Vec<GraphqlLoaderDecl>,
    pub objects: Vec<GraphqlObjectDecl>,
    pub inputs: Vec<GraphqlInputDecl>,
    pub enums: Vec<GraphqlEnumDecl>,
    /// GQ2.7: `interface Name { field x: T ... }` declarations.
    pub interfaces: Vec<GraphqlInterfaceDecl>,
    /// GQ2.8: `union Name { A, B, C }` declarations.
    pub unions: Vec<GraphqlUnionDecl>,
    /// GQ2.11: `scalar Name [@specifiedBy(url: "...")]` declarations.
    pub custom_scalars: Vec<GraphqlCustomScalarDecl>,
    /// Optional `limits { ... }` config block.
    pub limits: GraphqlLimits,
    /// Optional `introspection { enabled: ... }` config block. `None` means
    /// "not declared"; the executor treats unset as introspection enabled.
    pub introspection: Option<bool>,
    /// Optional `security { mode: "api" | "web_app" }` config block.
    pub security_mode: Option<String>,
    /// Optional `telemetry { service_name: "..." }` config block. Captured
    /// for observability wiring.
    pub telemetry_service_name: Option<String>,
}

/// A top-level `loader Name: ReturnType { ... }` declaration.
#[derive(Debug, Clone)]
pub struct GraphqlLoaderDecl {
    pub span: Span,
    pub name: String,
    pub doc: Option<String>,
    pub return_type: GraphqlTypeRef,
    pub key_type: GraphqlTypeRef,
    /// Optional `args { ... }` declared on the loader (extra args from the
    /// field site, see spec §7.3).
    pub args: Vec<GraphqlArgDef>,
    /// Optional `batch { max_size, cache }` configuration.
    pub batch: GraphqlLoaderBatch,
    /// Named `config cache` to use for caching loader results per key.
    /// References a `config cache <name> { ... }` declaration; `"default"`
    /// means the unnamed `config cache { ... }`.
    pub cache_name: Option<String>,
    /// Static lookup table keyed by the selected argument value, captured
    /// from `resolve { return { "k": <literal>, ... } }`.
    pub entries: serde_json::Map<String, serde_json::Value>,
    /// Optional Ryo statement block captured from `resolve { ... }` when
    /// the body is not a single JSON-literal `return` (e.g. it contains
    /// `print(...)` debug calls or its return value comes from
    /// `state.<store>.<method>(...)`). Executed once at server startup
    /// against the live actor state and the resulting map is folded into
    /// `entries`.
    pub resolve_body: Option<Block>,
}

/// A single field declared inside `query { }`, `mutation { }`,
/// `subscription { }`, or `paginate { }`. Also reused for fields nested
/// inside an `object` declaration (see [`GraphqlObjectDecl`]).
#[derive(Debug, Clone)]
pub struct GraphqlSchemaField {
    pub span: Span,
    pub name: String,
    /// Doc comment (`/// ...`) attached to this declaration.
    pub doc: Option<String>,
    pub args: Vec<GraphqlArgDef>,
    pub return_type: GraphqlTypeRef,
    /// JSON-literal value returned when this field is selected. Set to
    /// `null` when no `resolve { return <literal> }` was captured.
    pub default: serde_json::Value,
    /// Optional Ryo statement block captured from `resolve { ... }` when
    /// the body is not a single JSON-literal `return` (e.g. it contains
    /// `print(...)` debug calls or its return value comes from a runtime
    /// call such as `state.users.all()`). Executed once at server startup
    /// against the live state and the resulting JSON snapshot is written
    /// into `default`.
    pub resolve_body: Option<Block>,
    /// Optional loader binding for fields declared via
    /// `... { load LoaderName { key: <expr> } }`.
    pub loader: Option<GraphqlFieldLoaderRef>,
    /// `auth { ... }` sub-block.
    pub auth: Option<GraphqlAuth>,
    /// `cache { ... }` sub-block.
    pub cache: Option<GraphqlCache>,
    /// `complexity { ... }` sub-block.
    pub complexity: Option<GraphqlComplexity>,
    /// `errors { name: "msg" }` sub-block (mutations only in spec, but
    /// recorded for any field for parser convenience).
    pub errors: Vec<GraphqlErrorDecl>,
    /// `audit { ... }` sub-block.
    pub audit: Option<GraphqlAudit>,
    /// `transaction <source> { resolve { ... } }` source name.
    pub transaction: Option<String>,
    /// `stream <Event> as <binding> [{ where ... }]` for subscriptions.
    pub stream: Option<GraphqlStreamBinding>,
    /// `page { ... }` sub-block for `paginate` operations.
    pub page: Option<GraphqlPageConfig>,
    /// `connection: <Name>` for `paginate` operations.
    pub connection_name: Option<String>,
    /// `deprecated { reason: "..." }` sub-block.
    pub deprecated: Option<String>,
    /// `depends_on self.x, self.y` parent-field hints.
    pub depends_on: Vec<String>,
    /// Field-level validators when used inside an `object` (e.g.
    /// `field email: str { format: "email" }`).
    pub validators: Vec<GraphqlValidator>,
    /// Operation kind for top-level operations; `Field` for object fields.
    pub kind: GraphqlOpKind,
}

impl GraphqlSchemaField {
    /// Construct a minimal field with all sub-blocks defaulted. Useful for
    /// tests and the executor's fixture builders.
    pub fn empty(name: &str, return_type: GraphqlTypeRef) -> Self {
        Self {
            span: Span { start: 0, end: 0 },
            name: name.to_string(),
            doc: None,
            args: Vec::new(),
            return_type,
            default: serde_json::Value::Null,
            resolve_body: None,
            loader: None,
            auth: None,
            cache: None,
            complexity: None,
            errors: Vec::new(),
            audit: None,
            transaction: None,
            stream: None,
            page: None,
            connection_name: None,
            deprecated: None,
            depends_on: Vec::new(),
            validators: Vec::new(),
            kind: GraphqlOpKind::Query,
        }
    }
}

/// What kind of declaration produced this field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[derive(Default)]
pub enum GraphqlOpKind {
    #[default]
    Query,
    Mutation,
    Subscription,
    Paginate,
    /// Field declared inside an `object` body (not a top-level operation).
    Field,
}


/// A reference to a named loader from a field site:
/// `field x: Y { load LoaderName { key: <expr> } }`.
#[derive(Debug, Clone)]
pub struct GraphqlFieldLoaderRef {
    pub loader_name: String,
    /// Source expression for the loader key. v0 supports two shapes:
    /// - `key: argName`            — refers to a field/operation argument
    /// - `key: self.field_name`    — refers to a parent-record field
    pub key_arg: String,
    /// True when `key_arg` was written as `self.<name>` (parent-field lookup
    /// rather than an operation/field argument).
    pub key_is_self: bool,
}

/// A single argument declaration on a schema field, operation, or loader.
#[derive(Debug, Clone)]
pub struct GraphqlArgDef {
    pub name: String,
    pub type_ref: GraphqlTypeRef,
    /// Default value (parsed from `arg: T = <literal>`); not yet enforced
    /// by the executor but recorded for introspection.
    pub default: Option<serde_json::Value>,
    /// Inline validators (`{ min: 1, max: 100 }`).
    pub validators: Vec<GraphqlValidator>,
    /// Optional doc comment (`/// ...`) preceding the arg declaration,
    /// surfaced via introspection (`__InputValue.description`).
    pub doc: Option<String>,
}

/// A GraphQL type reference. The `name` is preserved as written so that
/// the executor can distinguish Ryo primitives (`num`, `str`, `bool`,
/// `timestamp`, `any`, `duration`) from user-declared types.
///
/// Examples and their representation:
///
/// | Source     | name      | list | non_null | inner_non_null |
/// |------------|-----------|------|----------|----------------|
/// | `User`     | `User`    | f    | t        | f              |
/// | `User?`    | `User`    | f    | f        | f              |
/// | `[Post]`   | `Post`    | t    | t        | t              |
/// | `[Post]?`  | `Post`    | t    | f        | t              |
/// | `[Post?]`  | `Post`    | t    | t        | f              |
/// | `[Post?]?` | `Post`    | t    | f        | f              |
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphqlTypeRef {
    pub name: String,
    pub list: bool,
    pub non_null: bool,
    /// Whether each list element is itself non-null. Ignored when
    /// `list == false`.
    pub inner_non_null: bool,
}

/// `object Name [implements I & J] { field x: T { ... } ... }` declaration.
#[derive(Debug, Clone)]
pub struct GraphqlObjectDecl {
    pub span: Span,
    pub name: String,
    pub doc: Option<String>,
    pub fields: Vec<GraphqlSchemaField>,
    /// GQ2.7: interface names this object claims to implement.
    pub implements: Vec<String>,
}

/// `input Name { field: T = default { validators } ... }` declaration.
#[derive(Debug, Clone)]
pub struct GraphqlInputDecl {
    pub span: Span,
    pub name: String,
    pub doc: Option<String>,
    pub fields: Vec<GraphqlArgDef>,
}

/// `enum Name { VARIANT = "wire" ... }` declaration.
#[derive(Debug, Clone)]
pub struct GraphqlEnumDecl {
    pub span: Span,
    pub name: String,
    pub doc: Option<String>,
    pub variants: Vec<GraphqlEnumVariant>,
}

#[derive(Debug, Clone)]
pub struct GraphqlEnumVariant {
    pub name: String,
    pub wire_value: String,
    /// GQ6.3: optional `@deprecated(reason: "...")` directive on this variant.
    pub deprecated: Option<String>,
}

/// GQ2.7: `interface Name { field x: T { ... } ... }` declaration.
#[derive(Debug, Clone)]
pub struct GraphqlInterfaceDecl {
    pub span: Span,
    pub name: String,
    pub doc: Option<String>,
    pub fields: Vec<GraphqlSchemaField>,
}

/// GQ2.8: `union Name { A, B, C }` declaration (members separated by
/// commas or semicolons; GraphQL SDL `|` pipe not used in Ryo syntax).
#[derive(Debug, Clone)]
pub struct GraphqlUnionDecl {
    pub span: Span,
    pub name: String,
    pub doc: Option<String>,
    pub members: Vec<String>,
}

/// GQ2.11: `scalar Name [@specifiedBy(url: "...")]` declaration.
/// GQ2.12: optional coercion hooks `serialize { body }` / `parse_value { body }`.
#[derive(Debug, Clone)]
pub struct GraphqlCustomScalarDecl {
    pub span: Span,
    pub name: String,
    pub doc: Option<String>,
    /// GQ6.4: URL from `@specifiedBy(url: "...")` directive.
    pub specified_by_url: Option<String>,
    /// GQ2.12: Ryo block executed to serialize an internal value to JSON output.
    /// Receives `value` as an implicit binding.
    pub serialize_body: Option<Block>,
    /// GQ2.12: Ryo block executed to parse a JSON input value into the internal
    /// representation. Receives `input` as an implicit binding.
    pub parse_value_body: Option<Block>,
}

/// `auth { ... }` sub-block in three forms:
/// - `auth { required }`
/// - `auth { role: "admin" }`
/// - `auth { allow <expr> [on_denied: null|error("...")] }`
#[derive(Debug, Clone)]
pub struct GraphqlAuth {
    pub kind: GraphqlAuthKind,
    /// Captured raw text of the `allow` expression (resolved at request
    /// time by the executor; not currently evaluated as Ryo code).
    pub allow_src: Option<String>,
    pub role: Option<String>,
    pub on_denied: GraphqlAuthDenied,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphqlAuthKind {
    Required,
    Role,
    Allow,
}

#[derive(Debug, Clone)]
pub enum GraphqlAuthDenied {
    /// Default for `required` and `role` — produce a typed error.
    Error(String),
    /// `on_denied: null` — silently nullify the field.
    Null,
}

impl Default for GraphqlAuthDenied {
    fn default() -> Self {
        GraphqlAuthDenied::Error("Forbidden".to_string())
    }
}

/// `cache { ttl: <duration>, scope: request|user|global, key: [...] }`.
#[derive(Debug, Clone, Default)]
pub struct GraphqlCache {
    pub ttl_ms: Option<u64>,
    pub scope: GraphqlCacheScope,
    /// Source text of the `key: [ ... ]` expression list, captured for
    /// future executor-driven evaluation.
    pub key_src: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[derive(Default)]
pub enum GraphqlCacheScope {
    #[default]
    Request,
    User,
    Global,
}


/// `complexity { base: N, multiplier: <expr> }`.
#[derive(Debug, Clone)]
pub struct GraphqlComplexity {
    pub base: f64,
    /// Argument name that scales the cost. Captures the simple form
    /// `multiplier: <argName>` used by the spec examples.
    pub multiplier_arg: Option<String>,
    /// Constant numeric multiplier, used when `multiplier: <number>`.
    pub multiplier_const: Option<f64>,
}

impl Default for GraphqlComplexity {
    fn default() -> Self {
        Self {
            base: 1.0,
            multiplier_arg: None,
            multiplier_const: None,
        }
    }
}

/// One entry inside `errors { name: "message" }`.
#[derive(Debug, Clone)]
pub struct GraphqlErrorDecl {
    pub name: String,
    pub message: String,
}

/// `audit { action, scope, scope_id, actor?, metadata? }`.
#[derive(Debug, Clone, Default)]
pub struct GraphqlAudit {
    pub action: String,
    pub scope: String,
    /// Source text of the `scope_id` expression.
    pub scope_id_src: String,
    pub actor_src: Option<String>,
    pub metadata_src: Option<String>,
}

/// `stream <EventType> as <binding> [{ where <expr> }]` on a subscription.
#[derive(Debug, Clone)]
pub struct GraphqlStreamBinding {
    pub event_type: String,
    pub binding: String,
    /// Source text of the optional `where` clause.
    pub where_src: Option<String>,
}

/// `page { cursor: <col> <dir>, default_first, max_first, ... }` for paginate.
#[derive(Debug, Clone, Default)]
pub struct GraphqlPageConfig {
    pub cursor_column: String,
    pub cursor_desc: bool,
    pub default_first: Option<u64>,
    pub max_first: Option<u64>,
    pub default_last: Option<u64>,
    pub max_last: Option<u64>,
}

/// One entry in a validator list: `{ min: 1, max: 100, format: "email" }`.
#[derive(Debug, Clone)]
pub struct GraphqlValidator {
    pub kind: String,
    pub value: serde_json::Value,
}

/// `limits { max_depth, max_complexity, max_aliases, max_tokens, timeout }`.
#[derive(Debug, Clone, Default)]
pub struct GraphqlLimits {
    pub max_depth: Option<u32>,
    pub max_complexity: Option<u64>,
    pub max_aliases: Option<u32>,
    pub max_tokens: Option<u32>,
    pub timeout_ms: Option<u64>,
}

/// `batch { max_size, cache }` on a loader.
#[derive(Debug, Clone)]
pub struct GraphqlLoaderBatch {
    pub max_size: Option<u64>,
    pub cache: GraphqlCacheScope,
}

impl Default for GraphqlLoaderBatch {
    fn default() -> Self {
        Self {
            max_size: None,
            cache: GraphqlCacheScope::Request,
        }
    }
}

// ── Lifecycle events & resources ──────────────────────────────

/// The set of built-in lifecycle event names.
#[derive(Debug, Clone, PartialEq)]
pub enum LifecycleEvent {
    Start,
    Listening,
    Shutdown,
    Drained,
    Stop,
    Reload,
    Error,
}

impl LifecycleEvent {
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "start" => Some(Self::Start),
            "listening" => Some(Self::Listening),
            "shutdown" => Some(Self::Shutdown),
            "drained" => Some(Self::Drained),
            "stop" => Some(Self::Stop),
            "reload" => Some(Self::Reload),
            "error" => Some(Self::Error),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Listening => "listening",
            Self::Shutdown => "shutdown",
            Self::Drained => "drained",
            Self::Stop => "stop",
            Self::Reload => "reload",
            Self::Error => "error",
        }
    }
}

/// `on start { ... }` or `on shutdown(ctx) { ... }` inside `server { }`.
#[derive(Debug, Clone)]
pub struct LifecycleHandler {
    pub span: Span,
    pub event: LifecycleEvent,
    /// Optional parameter name (e.g. `ctx` in `on shutdown(ctx) { ... }`).
    pub param: Option<String>,
    pub body: Block,
    pub local_count: u16,
}

/// Top-level `resource db { start { ... } stop(conn) { ... } }` declaration.
#[derive(Debug, Clone)]
pub struct ResourceDecl {
    pub span: Span,
    pub name: String,
    pub start_body: Block,
    pub start_local_count: u16,
    /// Optional stop block with a parameter name for the resource value.
    pub stop: Option<ResourceStopBlock>,
}

/// The `stop(conn) { ... }` block inside a `resource`.
#[derive(Debug, Clone)]
pub struct ResourceStopBlock {
    pub param: String,
    pub body: Block,
    pub local_count: u16,
}

// ── Middleware v2 ──────────────────────────────────────────────

/// Top-level `middleware Name(params) { body }` declaration.
/// `req` and `next()` are implicit inside the body.
#[derive(Debug, Clone)]
pub struct MiddlewareDeclTop {
    pub span: Span,
    pub name: String,
    pub params: Vec<Param>,
    pub body: Block,
    pub local_count: u16,
}

/// Top-level `provide Name { body }` declaration.
/// `req` is implicit inside the body. Use `reject(status, body)` to abort.
#[derive(Debug, Clone)]
pub struct ProviderDecl {
    pub span: Span,
    pub name: String,
    pub body: Block,
    pub local_count: u16,
}

// ── Store primitive ───────────────────────────────────────────

/// Top-level `store Name { let ..., query ..., action ... }` declaration.
#[derive(Debug, Clone)]
pub struct StoreDecl {
    pub span: Span,
    pub name: String,
    pub state_vars: Vec<StoreStateVar>,
    pub queries: Vec<StoreFnDecl>,
    pub actions: Vec<StoreFnDecl>,
}

/// A `let` binding inside a `store {}` body — private state.
#[derive(Debug, Clone)]
pub struct StoreStateVar {
    pub name: String,
    pub init: Expr,
}

/// A `query` or `action` inside a `store {}` body.
#[derive(Debug, Clone)]
pub struct StoreFnDecl {
    pub span: Span,
    pub name: String,
    pub params: Vec<Param>,
    pub body: Block,
    pub local_count: u16,
}

/// A reference to a named middleware: `use Name` or `use Name(args)` inside server/group blocks,
/// or entries in `with [Name, Name(arg)]` on routes.
#[derive(Debug, Clone)]
pub struct MiddlewareRef {
    pub span: Span,
    pub name: String,
    pub args: Vec<Expr>,
}

/// A provider injection in a route handler signature: `(binding: ProviderName)`.
#[derive(Debug, Clone)]
pub struct ProviderRef {
    pub binding: String,
    pub provider: String,
}

/// A variable declared inside `server { state { name = expr } }`.
/// Evaluated once at server startup, available in all route handlers.
#[derive(Debug, Clone)]
pub struct StateVar {
    pub name: String,
    pub init: Expr,
}

/// Per-route upload configuration from `with { upload: { ... } }`.
#[derive(Debug, Clone, Default)]
pub struct UploadConfig {
    /// Maximum number of file parts allowed.
    pub max_files: Option<usize>,
    /// Maximum size of a single file part in bytes.
    pub max_file_size: Option<usize>,
    /// Maximum total size of all file parts in bytes.
    pub max_total_size: Option<usize>,
    /// Maximum size that `upload.read_text()` / `upload.bytes()` may load
    /// into memory at once.  Defaults to 4 MiB.
    pub max_materialize_size: Option<usize>,
    /// Chunk size used by streaming methods (`save`, `save_to`, `hash`,
    /// `stream`).  Defaults to 8 KiB.
    pub chunk_size: Option<usize>,
    /// Content-type whitelist (e.g. ["image/png", "application/pdf"]).
    pub allowed_types: Option<Vec<String>>,
    /// Content-type blacklist.
    pub reject_types: Option<Vec<String>>,
    /// Filename extension whitelist (e.g. [".png", ".pdf"]).
    pub allowed_exts: Option<Vec<String>>,
    /// Custom temp directory for uploaded file parts.
    pub temp_dir: Option<String>,
}

/// Default `max_materialize_size` when not specified per-route (4 MiB).
pub const UPLOAD_MAX_MATERIALIZE_SIZE_DEFAULT: usize = 4 * 1024 * 1024;
/// Default `chunk_size` for streaming I/O (8 KiB).
pub const UPLOAD_CHUNK_SIZE_DEFAULT: usize = 8 * 1024;
/// Spill threshold — parts larger than this are written to a temp file
/// instead of being held in memory.
pub const UPLOAD_SPILL_THRESHOLD: usize = 256 * 1024;

// Defaults that gate multipart bodies even when the route declares no
// `upload { ... }` block (roadmap #64). These are conservative caps —
// operators who need more must opt in explicitly.
/// Default maximum number of file parts per request.
pub const UPLOAD_DEFAULT_MAX_FILES: usize = 20;
/// Default maximum size of a single file part (5 MiB).
pub const UPLOAD_DEFAULT_MAX_FILE_SIZE: usize = 5 * 1024 * 1024;
/// Default maximum combined size of all file parts (8 MiB).
pub const UPLOAD_DEFAULT_MAX_TOTAL_SIZE: usize = 8 * 1024 * 1024;
/// Default maximum number of text fields per request.
pub const UPLOAD_DEFAULT_MAX_FIELDS: usize = 100;
/// Default maximum size of a single text field value (64 KiB).
pub const UPLOAD_DEFAULT_MAX_FIELD_SIZE: usize = 64 * 1024;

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
    /// Set by the resolver: true if this route may read the request body
    /// (typed `body: T` injection, bare `(req)` param, middleware, provider,
    /// or upload config).  When false, `handle_fast` skips body collection.
    pub uses_body: bool,
    /// Set by the resolver: true if the handler, any middleware, or any provider
    /// in this route's chain accepts a `req` parameter.  When false,
    /// `execute_route_fast` skips the expensive `build_request_value()` map.
    pub uses_req: bool,
    /// Set by the resolver: true if the query string needs to be parsed for
    /// this route (named `?param` bindings declared, or `uses_req` is set).
    /// When false, `parse_query()` is skipped entirely.
    pub uses_query: bool,
    /// Set by the resolver: true if request headers need to be iterated for
    /// this route (typed `headers: T` injection or `uses_req` is set).
    /// When false, header iteration is skipped on both fast and SSE paths.
    pub uses_headers: bool,
    /// Set by the resolver: true if request cookies need to be parsed for
    /// this route (typed `cookies: T` injection or `uses_req` is set).
    /// When false, cookie header parsing is skipped entirely.
    pub uses_cookies: bool,
    /// When true (`get prebuilt "/..." { ... }`), the route handler is
    /// evaluated once and the response bytes are cached. Native `ryo build`
    /// output embeds static prebuilt routes; other prebuilt routes fall back
    /// to startup caching.
    pub prebuilt: bool,
    /// When true (`get sse "/..." { ... }`), the route is an SSE endpoint
    /// that streams events to the client over a persistent connection.
    pub sse: bool,
    /// Optional heartbeat interval in milliseconds for SSE routes.
    /// Sends `: ping\n\n` keep-alive comments at this interval.
    pub heartbeat_ms: Option<u64>,
    /// The event type name injected via `events: EventType`.
    pub events_type: Option<String>,
    /// Middleware inherited from enclosing server/group scopes.
    pub inherited_mw: Vec<MiddlewareRef>,
    /// Route-specific middleware additions via `with [...]`.
    pub with_mw: Vec<MiddlewareRef>,
    /// Middleware names to exclude from inherited via `without [...]`.
    pub without_mw: Vec<String>,
    /// Provider injections from the handler signature: `(binding: ProviderName)`.
    pub providers: Vec<ProviderRef>,
    /// RESOLVED: final middleware chain to execute (inherited - without + with).
    /// Populated by the resolver.
    pub middleware_chain: Vec<MiddlewareRef>,
    /// Per-route body size limit in bytes.  When `Some`, overrides the global
    /// `MAX_REQUEST_BODY_SIZE` for this route only.
    pub max_body_size: Option<usize>,
    /// Per-route handler timeout in milliseconds.  When `Some`, overrides the
    /// global `REQUEST_TIMEOUT` for this route only.
    pub timeout_ms: Option<u64>,
    /// Per-route rate limit: (max_requests, window e.g. "s"/"min"/"h").
    pub rate_limit: Option<(u32, String)>,
    /// Per-route auth mode (e.g. "bearer", "basic", "api_key").
    pub auth_mode: Option<String>,
    /// Per-route CSRF toggle: Some(true) = on, Some(false) = off, None = inherit global.
    pub csrf: Option<bool>,
    /// Per-route CORS allowed origins. None = inherit global `*`.
    pub cors_origins: Option<Vec<String>>,
    /// Per-route extra response headers set via `with { headers: { ... } }`.
    pub route_headers: Vec<(String, String)>,
    /// Per-route upload configuration from `with { upload: { ... } }`.
    pub upload_config: Option<UploadConfig>,
    /// Host targets inherited from the enclosing `server` declaration.
    /// Empty when this route belongs to the fallback server.
    pub host_targets: Vec<String>,
    /// True when this route belongs to a bare `server { ... }` fallback server.
    pub fallback_host: bool,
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

// ── HTTP Client Traits ────────────────────────────────────────

/// `client Name { base: "..." headers { ... } verb method("/path") { ... } }`
#[derive(Debug, Clone)]
pub struct ClientDecl {
    pub span: Span,
    pub name: String,
    pub base_url: Expr,
    pub headers: Vec<(String, Expr)>,
    pub endpoints: Vec<ClientEndpoint>,
}

/// A single endpoint inside a `client` block.
/// `get getCustomer("/customers/{id}") { params: { ... } query: { ... } expect: Type }`
#[derive(Debug, Clone)]
pub struct ClientEndpoint {
    pub span: Span,
    pub method: HttpMethod,
    pub name: String,
    pub path: String,
    pub path_params: Vec<String>,
    pub contract: EndpointContract,
}

/// The contract block inside an endpoint definition.
#[derive(Debug, Clone, Default)]
pub struct EndpointContract {
    pub params: Vec<ContractField>,
    pub query: Vec<ContractField>,
    pub body: Vec<ContractField>,
    pub form: Vec<ContractField>,
    pub headers: Vec<ContractField>,
    pub expect_type: Option<String>,
}

/// A single field inside a contract section (params, query, body, form, headers).
#[derive(Debug, Clone)]
pub struct ContractField {
    pub name: String,
    pub type_ann: TypeAnnotation,
    pub optional: bool,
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
    /// Set by the resolver: true if this route's upgrade/handler/cleanup
    /// blocks or any transitively-called function reference server state.
    pub uses_state: bool,
    /// Host targets inherited from the enclosing `server` declaration.
    /// Empty when this route belongs to the fallback server.
    pub host_targets: Vec<String>,
    /// True when this route belongs to a bare `server { ... }` fallback server.
    pub fallback_host: bool,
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

/// A single `on <event>(<param>) [where <guard>] { body }` handler inside a `ws` route.
#[derive(Debug, Clone)]
pub struct WsEventHandler {
    pub span: Span,
    pub event: WsEventKind,
    pub param: Option<String>,
    pub guard: Option<Expr>,
    pub body: Block,
    pub local_count: u16,
}

/// The built-in WebSocket event names.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    Subscribe(String), // on EVENT(iden) { ... }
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
            WsEventKind::Subscribe(name) => write!(f, "EVENT({})", name),
        }
    }
}

#[derive(Debug, Clone)]
pub struct FnExpr {
    pub span: Span,
    pub params: Vec<Param>,
    pub body: Block,
    pub local_count: u16,
    /// True if the body (transitively) contains a `defer` statement.
    /// Computed once at parse/construction time to avoid rescanning on every call.
    pub has_defer: bool,
}

/// Returns true if `block` (or any nested control-flow block inside it) contains a `defer` statement.
pub fn block_has_defer(block: &Block) -> bool {
    block.stmts.iter().any(stmt_has_defer)
}

/// True if `block` contains a value-emitting statement (`emit` / `emit from`) at
/// any depth, descending into control-flow blocks but NOT into nested
/// `parallel`/`stream` expressions (those own their emit scope). `emit Event {…}`
/// is event dispatch, not a value emit, so it does not count.
///
/// Single-sourced: the resolver uses this to require `parallel` streams to couple
/// emit with assignment, and the runtime uses it to decide whether a `parallel`
/// stream collects (emits) or runs fire-and-forget/detached (no emit). The two
/// must agree, so they share this one predicate. See also
/// [`block_only_emits_literal_null`] for the await-discard escape hatch.
pub fn block_emits(block: &Block) -> bool {
    block.stmts.iter().any(stmt_emits)
}

fn stmt_emits(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Emit { .. } | Stmt::EmitFrom { .. } => true,
        Stmt::If { then_, else_, .. } => {
            block_emits(then_) || else_.as_ref().is_some_and(block_emits)
        }
        Stmt::While { body, .. } | Stmt::ForIn { body, .. } | Stmt::Loop { body, .. } => {
            block_emits(body)
        }
        Stmt::Block(b) => block_emits(b),
        _ => false,
    }
}

/// True if `block` emits at least once and every reachable value-emit is the
/// literal `emit null` (not `emit f()` that returns null, not `emit if ... null`).
/// `emit from` does not qualify — it forwards a stream of arbitrary values.
///
/// This is the "await-discard" pattern: `parallel(src){... emit null}` as a bare
/// statement waits for every worker but allocates no result list. The resolver
/// uses it to permit a bare-statement parallel stream as an exception to the
/// emit⟺assign rule; the runtime uses it to skip per-emit and per-worker
/// collection. The two must agree, so they share this predicate.
pub fn block_only_emits_literal_null(block: &Block) -> bool {
    block_emits(block) && block.stmts.iter().all(stmt_only_emits_literal_null)
}

fn stmt_only_emits_literal_null(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Emit { value, .. } => matches!(value.kind, ExprKind::Null),
        // `emit from x` forwards a runtime stream — we cannot prove its values
        // are null at compile time, so it always disqualifies.
        Stmt::EmitFrom { .. } => false,
        Stmt::If { then_, else_, .. } => {
            stmt_only_emits_literal_null_block(then_)
                && else_
                    .as_ref()
                    .is_none_or(stmt_only_emits_literal_null_block)
        }
        Stmt::While { body, .. } | Stmt::ForIn { body, .. } | Stmt::Loop { body, .. } => {
            stmt_only_emits_literal_null_block(body)
        }
        Stmt::Block(b) => stmt_only_emits_literal_null_block(b),
        _ => true,
    }
}

fn stmt_only_emits_literal_null_block(block: &Block) -> bool {
    block.stmts.iter().all(stmt_only_emits_literal_null)
}

/// True if `block` contains at least one reachable `database.X(...)` /
/// `db.X(...)` method call. Used by the parallel runtime
/// (`crates/ryo-runtime/src/exec/iter.rs`) to flip workers into pipelined
/// mode: I/O-bound bodies benefit from multiple in-flight queries on a
/// single PG connection, while pure-CPU bodies keep the existing
/// one-item-at-a-time loop. Recurses into nested control flow but NOT into
/// nested `parallel`/`stream` (those own their own dispatch).
pub fn block_contains_db_call(block: &Block) -> bool {
    block.stmts.iter().any(stmt_contains_db_call)
}

fn stmt_contains_db_call(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Let { init, .. } => expr_contains_db_call(init),
        Stmt::Return { value, .. } => expr_contains_db_call(value),
        Stmt::If { cond, then_, else_, .. } => {
            expr_contains_db_call(cond)
                || block_contains_db_call(then_)
                || else_.as_ref().is_some_and(block_contains_db_call)
        }
        Stmt::While { cond, body, .. } => {
            expr_contains_db_call(cond) || block_contains_db_call(body)
        }
        Stmt::ForIn { iterable, body, .. } => {
            expr_contains_db_call(iterable) || block_contains_db_call(body)
        }
        Stmt::Loop { body, .. } => block_contains_db_call(body),
        Stmt::Block(b) => block_contains_db_call(b),
        Stmt::Expr { expr, .. } => expr_contains_db_call(expr),
        Stmt::Emit { value, .. } | Stmt::EmitFrom { value, .. } => expr_contains_db_call(value),
        // Assignments, defer, is, emit-event etc. — recurse where we can,
        // conservatively ignore otherwise. A missed detection just means
        // the worker stays on the (still correct) serial path.
        _ => false,
    }
}

fn expr_contains_db_call(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Call(callee, args) => {
            if is_db_method_call(callee) {
                return true;
            }
            expr_contains_db_call(callee)
                || args.iter().any(|a| expr_contains_db_call(a.expr()))
        }
        ExprKind::Catch(inner, handler) => {
            if expr_contains_db_call(inner) {
                return true;
            }
            match handler {
                CatchHandler::Arrow(_, e) => expr_contains_db_call(e),
                CatchHandler::Block(_, b) => block_contains_db_call(b),
            }
        }
        ExprKind::Member(obj, _) | ExprKind::OptMember(obj, _) => expr_contains_db_call(obj),
        ExprKind::Index(o, i) => expr_contains_db_call(o) || expr_contains_db_call(i),
        ExprKind::Unary(_, inner) => expr_contains_db_call(inner),
        ExprKind::Binary(l, _, r) => expr_contains_db_call(l) || expr_contains_db_call(r),
        ExprKind::Coalesce(l, r) => expr_contains_db_call(l) || expr_contains_db_call(r),
        ExprKind::Pipe(l, r) => expr_contains_db_call(l) || expr_contains_db_call(r),
        ExprKind::List(items) => items.iter().any(expr_contains_db_call),
        ExprKind::Map(entries) => entries.iter().any(|(_, v)| expr_contains_db_call(v)),
        ExprKind::InterpolatedStr(parts) => parts.iter().any(expr_contains_db_call),
        ExprKind::Assign(_, v) => expr_contains_db_call(v),
        ExprKind::FieldAssign(o, _, v) => expr_contains_db_call(o) || expr_contains_db_call(v),
        ExprKind::IndexAssign(o, i, v) => {
            expr_contains_db_call(o) || expr_contains_db_call(i) || expr_contains_db_call(v)
        }
        ExprKind::StructInit(_, fields) => fields.iter().any(|(_, v)| expr_contains_db_call(v)),
        ExprKind::IsType(inner, _) | ExprKind::ForceThrow(inner) => expr_contains_db_call(inner),
        ExprKind::Match { value, arms } => {
            expr_contains_db_call(value) || arms.iter().any(|(_, e)| expr_contains_db_call(e))
        }
        // `parallel(...)` / `stream { ... }` own their own dispatch, so
        // nesting them inside the body doesn't toggle the parent's mode.
        ExprKind::ParallelStream { .. }
        | ExprKind::Stream(_)
        | ExprKind::Lambda(..)
        | ExprKind::Fetch { .. }
        | ExprKind::TraceBlock { .. }
        | ExprKind::Html(_)
        | ExprKind::Null
        | ExprKind::Bool(_)
        | ExprKind::Number(_)
        | ExprKind::Duration(_)
        | ExprKind::Str(_)
        | ExprKind::Ident(_) => false,
        // Shell/process expressions: not DB.
        _ => false,
    }
}

/// True if `callee` is a member access shaped like `database.X` or `db.X` —
/// the receivers Ryo treats as the runtime DB namespace. Mirrors the
/// resolver's `is_throwable_io_method_call` check for `db`/`database`.
fn is_db_method_call(callee: &Expr) -> bool {
    let ExprKind::Member(obj, _) = &callee.kind else {
        return false;
    };
    match &obj.kind {
        ExprKind::Ident(name) => name == "database" || name == "db",
        ExprKind::Member(inner, _) => match &inner.kind {
            ExprKind::Ident(root) => root == "database" || root == "db",
            _ => false,
        },
        _ => false,
    }
}

fn stmt_has_defer(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Defer { .. } => true,
        Stmt::If { then_, else_, .. } => {
            block_has_defer(then_) || else_.as_ref().is_some_and(block_has_defer)
        }
        Stmt::While { body, .. } => block_has_defer(body),
        Stmt::ForIn { body, .. } => block_has_defer(body),
        Stmt::Loop { body, .. } => block_has_defer(body),
        Stmt::Block(b) => block_has_defer(b),
        _ => false,
    }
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
        type_ann: Option<TypeAnnotation>,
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

    Is {
        span: Span,
        cond: Expr,
    },
    While {
        span: Span,
        cond: Expr,
        body: Block,
    },
    ForIn {
        span: Span,
        variable: Expr, // loop variable name
        index_variable: Option<Expr>,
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
    /// `assert expr` or `assert expr, "message"`
    Assert {
        span: Span,
        expr: Expr,
        message: Option<Expr>,
    },
    /// `assert throws expr` or `assert throws expr, "message"` or `assert throws expr as name`
    AssertThrows {
        span: Span,
        expr: Expr,
        expected_msg: Option<Expr>,
        capture: Option<String>,
    },
    /// `assert_approx left, right` or `assert_approx left, right, tolerance: expr`
    AssertApprox {
        span: Span,
        left: Expr,
        right: Expr,
        tolerance: Option<Expr>,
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

/// A function call argument — positional or named.
#[derive(Debug, Clone)]
pub enum Arg {
    Pos(Expr),
    Named(String, Expr),
}

/// One field in a fetch-block selection set (spec/trees-ryo.md §5).
///
/// `name` is the selected column or relation; `alias` (if present) renames it in
/// the result; `args` filter/sort/page a plural relation or root collection;
/// `selection` is the nested set for a relation (empty for a scalar).
#[derive(Debug, Clone)]
pub struct FieldSel {
    pub alias: Option<String>,
    pub name: String,
    pub args: Vec<Arg>,
    pub selection: Vec<FieldSel>,
}

/// Flatten every field-argument expression in a selection subtree (including
/// nested relations). Lets AST walkers recurse into a `Fetch` node's arguments
/// without re-implementing the tree traversal each time.
pub fn selection_arg_exprs(selection: &[FieldSel]) -> Vec<&Expr> {
    let mut out = Vec::new();
    let mut stack: Vec<&FieldSel> = selection.iter().collect();
    while let Some(sel) = stack.pop() {
        for arg in &sel.args {
            out.push(arg.expr());
        }
        stack.extend(sel.selection.iter());
    }
    out
}

impl Arg {
    pub fn expr(&self) -> &Expr {
        match self {
            Arg::Pos(e) | Arg::Named(_, e) => e,
        }
    }
    pub fn expr_mut(&mut self) -> &mut Expr {
        match self {
            Arg::Pos(e) | Arg::Named(_, e) => e,
        }
    }
    pub fn into_expr(self) -> Expr {
        match self {
            Arg::Pos(e) | Arg::Named(_, e) => e,
        }
    }
    pub fn name(&self) -> Option<&str> {
        match self {
            Arg::Pos(_) => None,
            Arg::Named(n, _) => Some(n),
        }
    }
    pub fn is_named(&self) -> bool {
        matches!(self, Arg::Named(..))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ExprId(pub u32);

#[derive(Clone, Debug)]
pub struct Expr {
    pub id: ExprId,
    pub span: Span,
    pub kind: ExprKind,
}

/// Options for `sh$""` and `shell {}` commands
#[derive(Clone, Debug, Default)]
pub struct ShCmdOpts {
    pub cwd: Option<Box<Expr>>,
    pub env: Option<Box<Expr>>,
    pub timeout_ms: Option<Box<Expr>>,
    pub stdin: Option<Box<Expr>>,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Null,
    Bool(bool),
    Number(f64),
    /// Duration literal — nanoseconds as signed i64.
    Duration(i64),
    Str(String),
    InterpolatedStr(Vec<Expr>),

    Ident(String),
    Index(Box<Expr>, Box<Expr>), // e.g. users[0]

    List(Vec<Expr>),
    Map(Vec<(MapKey, Expr)>),

    Call(Box<Expr>, Vec<Arg>),
    Member(Box<Expr>, String),
    OptMember(Box<Expr>, String),

    Unary(UnOp, Box<Expr>),
    Binary(Box<Expr>, BinOp, Box<Expr>),
    Assign(String, Box<Expr>), // x = expr only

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

    /// `Type.find(pk) { selection }` / `Type.all(args) { selection }` — a
    /// GraphQL-style fetch block over the relational cache (spec/trees-ryo.md §5).
    /// `base` is the underlying ORM fetch call; `selection` shapes the response
    /// and chooses which relations to resolve.
    Fetch {
        base: Box<Expr>,
        selection: Vec<FieldSel>,
    },

    StructInit(String, Vec<(String, Expr)>), // Point { x: 1, y: 2 }
    FieldAssign(Box<Expr>, String, Box<Expr>), // obj.field = value
    IndexAssign(Box<Expr>, Box<Expr>, Box<Expr>), // list[idx] = value

    /// `expr is TypeName` — runtime type check, evaluates to bool
    IsType(Box<Expr>, String),

    /// `html { <tag>...</tag> }` — server-side HTML block
    Html(Vec<HtmlNode>),

    /// `expr!` — force-throw bypass.
    ///
    /// Suppresses the `UncaughtThrowable` *compiler* error for the inner
    /// expression and emits a yellow warning instead.  At runtime the inner
    /// expression is evaluated normally — if it throws the error still
    /// propagates.  Use this as an explicit "I know what I'm doing" escape
    /// hatch, not as a substitute for proper `catch` handling.
    ForceThrow(Box<Expr>),

    /// `trace "Name" { body }` — lexically-scoped tracing span
    TraceBlock {
        name: Box<Expr>,
        body: Block,
    },

    /// `sh$"cmd {expr}"` — run command and capture output
    ShCmd {
        parts: Vec<Expr>, // Str/Interp parts (same layout as InterpolatedStr)
        opts: ShCmdOpts,
    },

    /// `shell { cmd1; cmd2; }` — fail-fast sequential command block
    ShBlock {
        lines: Vec<Vec<Expr>>, // each inner Vec is one command's parts
        opts: ShCmdOpts,
    },
}

#[derive(Clone, Debug)]
pub enum Pattern {
    Wildcard,
    Null,
    Bool(bool),
    Number(f64),
    Duration(i64),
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
    Ident(Arc<str>),
    Str(Arc<str>),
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
