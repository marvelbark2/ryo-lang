//! Compile-time SQL literal registry.
//!
//! Phase 1 of the DB plan (see `spec/db-to-IR.md`). After resolve, we walk
//! every `database.query` / `database.query_one` / `database.execute` call.
//! When the SQL argument is a string literal, the pass:
//!
//! 1. Records the SQL + method + config_name in a registry, deduping by the
//!    triple so the same SQL at multiple sites shares one `query_id`.
//! 2. Maps the call's `ExprId` to the assigned `query_id`, so the runtime /
//!    JIT can look it up by call site.
//!
//! Dynamic SQL (concatenations, variables, interpolation) is left
//! unannotated — those calls keep the existing generic dispatch path.
//!
//! The registry intentionally mirrors three method variants from the
//! runtime's `ryo_value::protocol::DatabaseMethod` rather than depending on
//! `ryo-value` (which would introduce a crate cycle, since `ryo-value`
//! already depends on `ryo-compiler`). `Transaction` / `Prepare` are not
//! representable here on purpose — they don't take a SQL literal.

use crate::ast::{Arg, Expr, ExprId, ExprKind, Program, TypeAnnotation};
use crate::interpreter::{AstPass, Interpreter};
use ryo_core::span::Span;
use std::collections::HashMap;
use std::sync::Arc;

/// Maximum unique compiled queries per program; bounded by `u16` query_id.
/// Hitting this almost certainly means a generator emitting unique SQL — we
/// surface a clean error rather than silently overflow.
pub const MAX_QUERIES: usize = u16::MAX as usize;

/// One of `database.query`, `database.query_one`, `database.execute`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompiledQueryMethod {
    Query,
    QueryOne,
    Execute,
}

impl CompiledQueryMethod {
    pub fn from_method_name(name: &str) -> Option<Self> {
        match name {
            "query" => Some(Self::Query),
            "query_one" => Some(Self::QueryOne),
            "execute" | "exec" => Some(Self::Execute),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CompiledQuery {
    pub query_id: u16,
    pub sql: Arc<str>,
    pub method: CompiledQueryMethod,
    /// `"default"` for `database.query(...)`, `"foo"` for `database.foo.query(...)`.
    pub config_name: Arc<str>,
    pub call_sites: Vec<Span>,
}

#[derive(Debug, Default, Clone)]
pub struct QueryRegistry {
    queries: Vec<CompiledQuery>,
    by_key: HashMap<(Arc<str>, CompiledQueryMethod, Arc<str>), u16>,
    call_to_query: HashMap<u32, u16>,
    /// Phase 6.1 of the DB plan: per-call-site **type** return binding.
    /// When a `let x: T = database.query_one(literal)` is seen, the inner
    /// call expression's `ExprId.0` maps to the user-declared type name
    /// `T`. The runtime uses this to validate column shape at boot and
    /// produce a known-shape map (Phase 6.2/6.3).
    ///
    /// `type` (not `struct`) is the right annotation here: DB rows are
    /// map-shaped — column-name keyed — and Ryo's `type T { … }` declares
    /// exactly that shape. `struct T { … }` is a sealed slot-based heap
    /// value, allocated from `StructInit { … }`, and cannot be cast from
    /// a row.
    ///
    /// Lives on the call site (not the registry entry) because the same
    /// SQL may be consumed as a typed shape at one site and as a generic
    /// map at another — each call site gets its own decode preference.
    call_to_type: HashMap<u32, Arc<str>>,
}

impl QueryRegistry {
    pub fn queries(&self) -> &[CompiledQuery] {
        &self.queries
    }

    pub fn query_id_for_call(&self, call_id: ExprId) -> Option<u16> {
        self.call_to_query.get(&call_id.0).copied()
    }

    /// Look up the user-declared `type T { … }` return name for a
    /// literal-SQL `database.query_one` call site (Phase 6.1). Returns
    /// `None` for call sites whose result wasn't bound to a typed
    /// `let x: T = ...`.
    pub fn type_for_call(&self, call_id: ExprId) -> Option<&str> {
        self.call_to_type.get(&call_id.0).map(|s| s.as_ref())
    }

    /// Iterate every recorded `(call_id, type_name)` binding. Used by
    /// tests + by the runtime cross-crate handoff (the dense resolutions
    /// array, similar to `build_dense_resolutions` for `query_id`).
    pub fn type_bindings(&self) -> impl Iterator<Item = (ExprId, &str)> {
        self.call_to_type
            .iter()
            .map(|(k, v)| (ExprId(*k), v.as_ref()))
    }

    /// Number of distinct call sites with a typed return binding.
    pub fn type_binding_count(&self) -> usize {
        self.call_to_type.len()
    }

    /// Record a `let x: T = database.query_one(literal)` binding. The
    /// resolver pass calls this once per typed let; idempotent on re-call
    /// (the second registration silently overwrites with the same value,
    /// which is fine — same SQL + same type at the same call site).
    pub(crate) fn bind_call_to_type(&mut self, call_id: ExprId, type_name: Arc<str>) {
        self.call_to_type.insert(call_id.0, type_name);
    }

    /// Look up the `query_id` for a (sql, method, config_name) triple.
    /// Used by the JIT lowering (`crates/ryo-jit/src/lowering.rs::try_compile_db_query`)
    /// at compile time — by then the call's `ExprId` may be a step removed
    /// from the call lowering and re-threading it would be invasive, but
    /// the SQL string, method, and config name are already in scope.
    ///
    /// Linear scan: the registry holds at most ~hundreds of entries in
    /// practice and lookups happen once per compiled call site at JIT
    /// time, never on the request path. If this becomes a hot point a
    /// secondary `HashMap<(&str, method, &str), u16>` keyed by the entry's
    /// owned strings would be the next step.
    pub fn lookup_query_id(
        &self,
        sql: &str,
        method: CompiledQueryMethod,
        config_name: &str,
    ) -> Option<u16> {
        self.queries.iter().find_map(|q| {
            (q.sql.as_ref() == sql
                && q.method == method
                && q.config_name.as_ref() == config_name)
                .then_some(q.query_id)
        })
    }

    /// Build a dense `Arc<[Option<u16>]>` indexed by `ExprId.0`, suitable
    /// for carrying alongside the resolver's existing `Arc<[Option<VarRef>]>`
    /// / `Arc<[Option<usize>]>` resolution tables. `len` should be one past
    /// the maximum `ExprId.0` in the program (caller computes from the
    /// resolver). Sites without a `query_id` get `None`.
    pub fn build_dense_resolutions(&self, len: usize) -> Arc<[Option<u16>]> {
        let mut out: Vec<Option<u16>> = vec![None; len];
        for (&call_id, &query_id) in &self.call_to_query {
            let idx = call_id as usize;
            if idx < out.len() {
                out[idx] = Some(query_id);
            }
        }
        Arc::from(out)
    }

    pub fn get(&self, query_id: u16) -> Option<&CompiledQuery> {
        self.queries.get(query_id as usize)
    }

    pub fn len(&self) -> usize {
        self.queries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queries.is_empty()
    }

    fn intern(
        &mut self,
        sql: Arc<str>,
        method: CompiledQueryMethod,
        config_name: Arc<str>,
        call_id: ExprId,
        call_site: Span,
    ) -> Result<u16, QueryRegistryError> {
        let key = (sql.clone(), method, config_name.clone());
        let query_id = if let Some(&existing) = self.by_key.get(&key) {
            self.queries[existing as usize].call_sites.push(call_site);
            existing
        } else {
            if self.queries.len() >= MAX_QUERIES {
                return Err(QueryRegistryError::TooManyQueries {
                    span: call_site,
                    limit: MAX_QUERIES,
                });
            }
            let id = self.queries.len() as u16;
            self.queries.push(CompiledQuery {
                query_id: id,
                sql,
                method,
                config_name,
                call_sites: vec![call_site],
            });
            self.by_key.insert(key, id);
            id
        };
        self.call_to_query.insert(call_id.0, query_id);
        Ok(query_id)
    }
}

#[derive(Debug, Clone)]
pub enum QueryRegistryError {
    TooManyQueries { span: Span, limit: usize },
}

impl std::fmt::Display for QueryRegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooManyQueries { limit, .. } => write!(
                f,
                "more than {limit} unique compiled SQL queries in this program — \
                 the registry is bounded by the u16 query_id space"
            ),
        }
    }
}

/// Run the registry pass over `program`. The AST is not mutated; the
/// resulting registry holds the call-site → query_id map.
pub fn build(program: &mut Program) -> Result<QueryRegistry, QueryRegistryError> {
    let mut pass = RegistryPass {
        reg: QueryRegistry::default(),
        err: None,
    };
    // The walker's `Err` is `()` for this pass; we stash registry errors
    // separately and re-raise after walking completes.
    let _ = Interpreter::new(&mut pass).walk_program(program);
    if let Some(e) = pass.err {
        Err(e)
    } else {
        Ok(pass.reg)
    }
}

// ── pass implementation ─────────────────────────────────────────────────

struct RegistryPass {
    reg: QueryRegistry,
    err: Option<QueryRegistryError>,
}

impl AstPass for RegistryPass {
    type Err = ();

    fn on_method_call_args(
        &mut self,
        call_id: ExprId,
        span: Span,
        obj: &Expr,
        method: &str,
        args: &[Arg],
    ) -> Result<(), Self::Err> {
        if self.err.is_some() {
            return Ok(());
        }
        let Some(compiled_method) = CompiledQueryMethod::from_method_name(method) else {
            return Ok(());
        };
        let Some(config_name) = extract_db_config_name(obj) else {
            return Ok(());
        };
        let Some(sql) = args.first().and_then(positional_string_literal) else {
            return Ok(());
        };

        if let Err(e) = self.reg.intern(
            Arc::<str>::from(sql),
            compiled_method,
            Arc::<str>::from(config_name),
            call_id,
            span,
        ) {
            self.err = Some(e);
        }
        Ok(())
    }

    /// Phase 6.1: when the `let x: T = init` annotation says T is a
    /// user-declared `type` (NOT a `struct`) and `init` is (or contains,
    /// directly) a literal-SQL DB call, record the binding so the runtime
    /// can decode into the declared shape. Only handles the most common
    /// form today:
    ///
    ///     let world: World = database.query_one("SELECT ...", [id]) catch { ... }
    ///
    /// `type` is the right annotation here: DB rows are column-name keyed
    /// maps, and `type T { … }` describes exactly that. `struct T { … }`
    /// is a sealed slot-backed heap value — allocated by `StructInit { … }`
    /// only — and cannot be cast from a row, so `: SomeStruct` is left
    /// untouched (the resolver will reject the cast separately).
    ///
    /// `catch {…}` and `expr!` wrappers are unwrapped so the idiomatic
    /// shape above behaves the same as the bare call. More complex init
    /// expressions (an `if` branch, a function call returning a query
    /// result, …) intentionally fall through — the runtime keeps emitting
    /// a `RyoMap` for those, matching the existing dispatch path.
    fn on_let_init_with_type(
        &mut self,
        _span: Span,
        _name: &str,
        type_ann: Option<&TypeAnnotation>,
        init: &Expr,
    ) -> Result<(), Self::Err> {
        // Accept either `: T` (single row, query_one) or `: [T]` (list of
        // rows, query) where T is either a `type` (decodes to RyoMap, with
        // pre-built per-cell keys) or a `struct` (decodes straight into
        // FieldStore::Slots — skips the RyoMap entirely). Per-row decode
        // diverges by output kind; the dispatcher picks the right shape.
        let type_name = match type_ann {
            Some(TypeAnnotation::Type(name)) => name.as_str(),
            Some(TypeAnnotation::Struct(name)) => name.as_str(),
            Some(TypeAnnotation::Array(inner)) => match inner.as_ref() {
                TypeAnnotation::Type(name) => name.as_str(),
                TypeAnnotation::Struct(name) => name.as_str(),
                _ => return Ok(()),
            },
            _ => return Ok(()),
        };
        let Some(call) = unwrap_literal_db_call(init) else {
            return Ok(());
        };
        self.reg
            .bind_call_to_type(call.id, Arc::<str>::from(type_name));
        Ok(())
    }
}

/// Walk past obvious wrappers (`expr catch {…}`, `expr!`) and return the
/// inner expression if it's a literal-SQL `database.X(...)` call. Returns
/// the *call expression* (not its callee), since callers want the call
/// site's `ExprId`. Unrecognised shapes return `None`.
fn unwrap_literal_db_call(expr: &Expr) -> Option<&Expr> {
    match &expr.kind {
        ExprKind::Call(callee, args) => {
            // The call itself: confirm shape is database.X(literal_sql, …).
            let ExprKind::Member(obj, method) = &callee.kind else {
                return None;
            };
            CompiledQueryMethod::from_method_name(method)?;
            extract_db_config_name(obj)?;
            args.first().and_then(positional_string_literal)?;
            Some(expr)
        }
        // `expr catch { … }` / `expr catch err => …` — the value is the
        // inner expression when the catch handler doesn't fire.
        ExprKind::Catch(inner, _) => unwrap_literal_db_call(inner),
        // `expr!` — the force-throw bypass. Same value, just suppresses
        // the resolver's UncaughtThrowable check.
        ExprKind::ForceThrow(inner) => unwrap_literal_db_call(inner),
        _ => None,
    }
}

/// Resolve the config name from a `database`/`db` member chain:
///   - `database` / `db` → `"default"`
///   - `database.foo` / `db.foo` → `"foo"`
/// Deeper chains (`database.foo.bar`) aren't treated as a config selector —
/// the call is left as dynamic, since we can't statically decide what `bar`
/// means without runtime resolution.
fn extract_db_config_name(obj: &Expr) -> Option<String> {
    let mut parts: Vec<&str> = Vec::with_capacity(2);
    walk_member_path(obj, &mut parts)?;
    match parts.as_slice() {
        ["database"] | ["db"] => Some("default".to_string()),
        ["database", name] | ["db", name] => Some((*name).to_string()),
        _ => None,
    }
}

fn walk_member_path<'a>(expr: &'a Expr, out: &mut Vec<&'a str>) -> Option<()> {
    match &expr.kind {
        ExprKind::Ident(name) => {
            out.push(name.as_str());
            Some(())
        }
        ExprKind::Member(inner, name) => {
            walk_member_path(inner, out)?;
            out.push(name.as_str());
            Some(())
        }
        _ => None,
    }
}

fn positional_string_literal(arg: &Arg) -> Option<&str> {
    match &arg.expr().kind {
        ExprKind::Str(s) => Some(s.as_str()),
        _ => None,
    }
}
