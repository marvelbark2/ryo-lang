use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::ast::*;
use crate::interpreter::{AstPass, run_pass};
use crate::stability::{Diagnostic, DiagnosticCode};
use ryo_core::error::{SemanticError, SemanticErrorCode};
use ryo_core::span::Span;
use ryo_core::varref::VarRef;

fn sem_err(span: Span, code: SemanticErrorCode, message: impl Into<String>) -> SemanticError {
    SemanticError {
        span,
        code,
        message: message.into(),
    }
}

#[derive(Debug, Clone)]
struct ThrowableViolation {
    span: Span,
    message: String,
}

/// A compile-time-resolved struct field access (roadmap #3, Move 1).
///
/// Emitted for field reads/writes and struct-init fields whose receiver type is
/// statically known (sealed declared structs). `layout_id` indexes
/// [`Resolver::struct_layouts`]; `slot` is the field's position in that layout.
/// The interpreter already does slot access at eval time, so this map is the
/// annotation the JIT (Move 3) consumes to emit direct slot loads/stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldSlot {
    pub layout_id: u32,
    pub slot: u32,
}

/// The compile-time layout of a declared struct: its name and fields in slot
/// order. Indexed by `layout_id`. Mirrors the runtime `StructLayout` shape so
/// Move 3 can match a resolved slot to a concrete layout.
#[derive(Debug, Clone)]
pub struct StructLayoutInfo {
    pub name: String,
    pub fields: Vec<String>,
}

#[derive(Debug)]
pub struct Resolver {
    // compile-time scope stack: name -> slot
    scopes: Vec<HashMap<String, u16>>,
    // slot allocator for the *current function*
    next_slot: u16,
    // function name -> index in the FunctionRegistry Vec
    fn_indices: HashMap<String, usize>,
    // known struct names
    struct_names: HashSet<String>,
    // known event names
    event_names: HashSet<String>,
    // known module aliases (import math from "std/math" → "math")
    module_aliases: HashSet<String>,
    // known server state variable names
    state_vars: HashSet<String>,
    // known resource names (top-level `resource <name> { ... }` declarations)
    resource_names: HashSet<String>,
    // known client trait names
    client_names: HashSet<String>,
    route_injected_vars: HashSet<String>,
    in_function: bool,
    /// Names defined by sibling tasks inside the current `parallel {}` block.
    /// Used to detect illegal sibling reads. Empty when not inside a parallel.
    parallel_sibling_defs: HashMap<String, Span>,
    // OUTPUT: node id -> where to read/write at runtime
    pub resolutions: HashMap<ExprId, VarRef>,
    // OUTPUT: call expr id -> function vec index (for O(1) dispatch)
    pub call_resolutions: HashMap<ExprId, usize>,

    // ── State-usage tracking ──────────────────────────────────────────
    /// True while the resolver is processing a named function declaration body.
    /// Set by on_fn_decl_start / cleared by on_fn_decl_end.
    in_route: bool,
    /// Name of the function currently being resolved (for fn_uses_state).
    current_fn_name: Option<String>,
    /// True if the current named function (directly) references a state var.
    current_fn_uses_state: bool,
    /// Set of named functions that (directly) reference at least one state var.
    /// Populated during on_fn_decl_end.
    fn_uses_state: HashSet<String>,
    /// True if the current route (directly or via a fn in fn_uses_state) uses state.
    current_route_uses_state: bool,
    /// Names of structs that have a `model {}` block (ORM model names).
    /// These are treated as known identifiers so `User.find(...)` etc. resolve.
    pub model_names: HashSet<String>,

    // ── Middleware v2 ─────────────────────────────────────────────────
    /// Known top-level middleware names → param count (for validation).
    middleware_names: HashMap<String, usize>,
    /// Known top-level provider names.
    provider_names: HashSet<String>,
    /// Providers whose body references state (directly).
    providers_use_state: HashSet<String>,
    /// Middleware whose body references state (directly).
    mw_use_state: HashSet<String>,

    // ── Mutating-method detection ─────────────────────────────────────
    /// While resolving a method body, holds the receiver parameter name
    /// (e.g. "self", "counter") and the method name so we can detect writes through it.
    current_method_receiver: Option<(String, String)>,
    /// Set of method names (unqualified) whose body assigns to their receiver.
    /// Populated during method resolution, queried during route resolution.
    mutating_method_names: HashSet<String>,

    // ── Store rules ───────────────────────────────────────────────
    /// Known top-level store names.
    store_names: HashSet<String>,
    /// True while resolving a store query/action body (for Rule A/B checks).
    in_store: bool,
    /// Name of the store currently being resolved (for error messages).
    current_store_name: Option<String>,
    /// State variable names of the store currently being resolved.
    current_store_state_vars: Vec<String>,

    // ── Type member validation ────────────────────────────────────
    /// Type name → set of field names (from `type Foo { field: type }` declarations).
    type_fields: HashMap<String, HashSet<String>>,
    /// Type name → ordered field list, declaration order. Mirrors
    /// `struct_field_order` but for `type T { … }`. Drives the typed-map
    /// slot resolution in Phase 6.3 (DB-row maps decoded in field order).
    type_field_order: HashMap<String, Vec<String>>,
    /// Variable name → type name for typed bindings (e.g., `body` → `"CreateTodo"`).
    typed_bindings: HashMap<String, String>,
    /// Variable name → user-declared `type T { … }` name. Populated when a
    /// `let x: T = …` annotation names a known `type`. Phase 6.3 uses this
    /// in `on_member_access` to record the slot index of `x.field` reads,
    /// so the JIT can emit a positional access against the typed map.
    typed_type_bindings: HashMap<String, String>,
    /// OUTPUT: ExprId of `obj.field` where `obj` is a typed-map local →
    /// `(type_name, slot_idx)`. Slot index is the field's position in the
    /// declaration order of `type T { … }`. Consumed by the JIT to lower
    /// the access to a direct `RyoMap::Small[idx]` read instead of a
    /// key-scan. Empty when no typed lets are present.
    pub typed_map_field_slots: HashMap<ExprId, (Arc<str>, u32)>,

    // ── Sealed structs + compile-time slots (roadmap #3, Moves 1 & 2) ──────
    /// Declared struct name → its fields in slot order (from `struct Foo { ... }`).
    /// Drives both sealing (closed field set) and slot resolution.
    struct_field_order: HashMap<String, Vec<String>>,
    /// Declared struct name → its stable layout id (index into `struct_layouts`).
    struct_layout_ids: HashMap<String, u32>,
    /// Receiver type of the method currently being resolved (for typing `self`).
    current_receiver_type: Option<String>,
    /// OUTPUT: stable layout table, indexed by `layout_id`.
    pub struct_layouts: Vec<StructLayoutInfo>,
    /// OUTPUT: ExprId of a field read/write/init → its resolved slot. Consumed by
    /// the JIT (Move 3) to emit direct slot loads instead of name lookups.
    pub field_slots: HashMap<ExprId, FieldSlot>,

    // ── Diagnostic warnings ───────────────────────────────────────
    /// Non-fatal warnings collected during resolution (printed but don't fail).
    /// Kept as strings for backward compatibility with early ad-hoc warnings.
    pub warnings: Vec<String>,
    /// Structured stability diagnostics carrying stable codes (roadmap #74).
    /// Preferred over `warnings` for anything new.
    pub diagnostics: Vec<Diagnostic>,

    // ── Route context flags ───────────────────────────────────────
    /// True when the current route is an SSE route (`get sse "/path" { ... }`).
    in_sse_route: bool,
    /// Depth counter for `parallel(source) { ... }` bodies.
    /// `emit` inside a parallel stream body is intentional and must not warn.
    in_parallel_stream: u32,
    /// True when the current route handler has at least one explicit param (e.g. `(req)`).
    route_has_explicit_params: bool,

    // ── Blocking-function analysis ────────────────────────────────
    /// Names of functions that may block the event loop (recursive, heavy loops, I/O).
    /// Populated by `analyze_blocking_functions()`, consumed by codegen / server startup.
    pub blocking_fn_names: HashSet<String>,
    /// Names of functions that must not be entered through the JIT fast path.
    /// This is narrower than `blocking_fn_names`: CPU-only loops still block
    /// route scheduling, but are safe to execute as native code.
    pub jit_blocked_fn_names: HashSet<String>,

    // ── Source text for diagnostic line numbers ──────────────────
    /// Raw source text set before `resolve()`. Used to convert byte offsets
    /// to line:col in warning messages. `None` when not available.
    source: Option<String>,
}

impl Default for Resolver {
    fn default() -> Self {
        Self::new()
    }
}

impl Resolver {
    pub fn new() -> Self {
        Self {
            scopes: Vec::new(),
            in_function: false,
            fn_indices: HashMap::new(),
            struct_names: HashSet::new(),
            event_names: HashSet::new(),
            module_aliases: HashSet::new(),
            state_vars: HashSet::new(),
            resource_names: HashSet::new(),
            client_names: HashSet::new(),
            route_injected_vars: HashSet::new(),
            parallel_sibling_defs: HashMap::new(),
            next_slot: 0,
            resolutions: HashMap::new(),
            call_resolutions: HashMap::new(),
            in_route: false,
            current_fn_name: None,
            current_fn_uses_state: false,
            fn_uses_state: HashSet::new(),
            current_route_uses_state: false,
            model_names: HashSet::new(),
            middleware_names: HashMap::new(),
            provider_names: HashSet::new(),
            providers_use_state: HashSet::new(),
            mw_use_state: HashSet::new(),
            current_method_receiver: None,
            mutating_method_names: HashSet::new(),
            store_names: HashSet::new(),
            in_store: false,
            current_store_name: None,
            current_store_state_vars: Vec::new(),
            type_fields: HashMap::new(),
            type_field_order: HashMap::new(),
            typed_type_bindings: HashMap::new(),
            typed_map_field_slots: HashMap::new(),
            struct_field_order: HashMap::new(),
            struct_layout_ids: HashMap::new(),
            current_receiver_type: None,
            struct_layouts: Vec::new(),
            field_slots: HashMap::new(),
            typed_bindings: HashMap::new(),
            warnings: Vec::new(),
            diagnostics: Vec::new(),
            in_sse_route: false,
            in_parallel_stream: 0,
            route_has_explicit_params: false,
            blocking_fn_names: HashSet::new(),
            jit_blocked_fn_names: HashSet::new(),
            source: None,
        }
    }

    pub fn set_source(&mut self, src: &str) {
        self.source = Some(src.to_string());
    }

    fn offset_to_line(&self, offset: usize) -> Option<usize> {
        let src = self.source.as_ref()?;
        Some(
            src[..offset.min(src.len())]
                .bytes()
                .filter(|&b| b == b'\n')
                .count()
                + 1,
        )
    }

    /// Returns `true` if `block` (a route handler or function body) may block
    /// the event loop given the set of already-known blocking function names.
    pub fn block_is_blocking(block: &Block, blocking_fn_names: &HashSet<String>) -> bool {
        Self::is_blocking_in_block(block, blocking_fn_names)
    }

    pub fn resolve(&mut self, program: &mut Program) -> Result<(), SemanticError> {
        self.check_interface_compliance(program)?;
        self.check_uncaught_throwables(program)?;
        self.analyze_blocking_functions(program);
        run_pass(program, self)?;
        // Phase 1 of the DB plan: extract literal SQL into a query registry
        // attached to the program. Pure annotation — no runtime path consumes
        // this yet (phases 2–4 will). Errors only on `u16` query_id overflow,
        // which is essentially never.
        match crate::query_registry::build(program) {
            Ok(registry) => program.query_registry = registry,
            Err(crate::query_registry::QueryRegistryError::TooManyQueries { span, .. }) => {
                return Err(SemanticError {
                    span,
                    code: SemanticErrorCode::QueryRegistryOverflow,
                    message: "too many unique compiled SQL queries (limit: 65,535)".into(),
                });
            }
        }
        Ok(())
    }

    /// If `field` is a declared field of `type_name`, record its compile-time
    /// slot for `node` and return `true`; otherwise record nothing and return
    /// `false` (the field is a method/builtin, or — for writes — an error).
    /// Caller guarantees `type_name` is a known struct.
    fn annotate_field_slot(&mut self, node: ExprId, type_name: &str, field: &str) -> bool {
        let Some(slot) = self.struct_field_order[type_name]
            .iter()
            .position(|f| f == field)
        else {
            return false;
        };
        let layout_id = self.struct_layout_ids[type_name];
        self.field_slots.insert(
            node,
            FieldSlot {
                layout_id,
                slot: slot as u32,
            },
        );
        true
    }

    /// Record any params with an explicit struct type (`p: Foo`) as typed
    /// bindings, so direct field access through them resolves to slots and is
    /// sealed. Only known declared structs are registered.
    fn register_typed_struct_params(&mut self, params: &[Param]) {
        for p in params {
            if let Some(TypeAnnotation::Struct(type_name)) = &p.type_ann
                && self.struct_field_order.contains_key(type_name)
            {
                self.typed_bindings
                    .insert(p.name.clone(), type_name.clone());
            }
        }
    }

    /// Extract the root identifier name from a (possibly chained) expression.
    fn expr_root_name(expr: &Expr) -> Option<&str> {
        match &expr.kind {
            ExprKind::Ident(name) => Some(name.as_str()),
            ExprKind::Member(inner, _) | ExprKind::OptMember(inner, _) => {
                Self::expr_root_name(inner)
            }
            ExprKind::Index(inner, _) => Self::expr_root_name(inner),
            _ => None,
        }
    }

    /// Walk an expression tree to see if the root identifier is `state` or a state variable.
    /// Handles chains like `state.users`, `state.config["theme"]`, `state.users.something`.
    fn expr_is_state_root(expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::Ident(name) => name == "state",
            ExprKind::Member(inner, _) | ExprKind::OptMember(inner, _) => {
                Self::expr_is_state_root(inner)
            }
            ExprKind::Index(inner, _) => Self::expr_is_state_root(inner),
            _ => false,
        }
    }

    /// Reject entrypoint blocks that can perform throwable operations without
    /// an enclosing `catch(...)` expression.
    fn check_uncaught_throwables(&mut self, program: &Program) -> Result<(), SemanticError> {
        // Fixed-point: mark functions that may throw uncaught.
        // Warnings pushed during this loop may duplicate across iterations;
        // discard them and re-scan once after convergence.
        let warnings_before = self.warnings.len();
        let mut may_throw_fns: HashSet<String> = HashSet::new();
        loop {
            let mut changed = false;
            for f in &program.functions {
                if self
                    .find_uncaught_in_block(&f.body, &may_throw_fns, false)
                    .is_some()
                    && may_throw_fns.insert(f.name.clone())
                {
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        // Discard duplicates pushed during multi-pass convergence, then re-scan
        // once with the final may_throw set so each ForceThrow site emits exactly one warning.
        self.warnings.truncate(warnings_before);
        for f in &program.functions {
            self.find_uncaught_in_block(&f.body, &may_throw_fns, false);
        }

        if program.servers.is_empty() {
            if let Some(v) = self.find_uncaught_in_server(&program.server, &may_throw_fns) {
                return Err(sem_err(
                    v.span,
                    SemanticErrorCode::UncaughtThrowable,
                    v.message,
                ));
            }
        } else {
            for vserver in &program.servers {
                if let Some(v) = self.find_uncaught_in_server(&vserver.server, &may_throw_fns) {
                    return Err(sem_err(
                        v.span,
                        SemanticErrorCode::UncaughtThrowable,
                        v.message,
                    ));
                }
            }
        }

        for provider in &program.providers {
            if let Some(v) = self.find_uncaught_in_block(&provider.body, &may_throw_fns, false) {
                return Err(sem_err(
                    v.span,
                    SemanticErrorCode::UncaughtThrowable,
                    v.message,
                ));
            }
        }

        for middleware in &program.middleware_decls {
            if let Some(v) = self.find_uncaught_in_block(&middleware.body, &may_throw_fns, false) {
                return Err(sem_err(
                    v.span,
                    SemanticErrorCode::UncaughtThrowable,
                    v.message,
                ));
            }
        }

        for resource in &program.resources {
            if let Some(v) =
                self.find_uncaught_in_block(&resource.start_body, &may_throw_fns, false)
            {
                return Err(sem_err(
                    v.span,
                    SemanticErrorCode::UncaughtThrowable,
                    v.message,
                ));
            }
            if let Some(stop) = &resource.stop
                && let Some(v) = self.find_uncaught_in_block(&stop.body, &may_throw_fns, false) {
                    return Err(sem_err(
                        v.span,
                        SemanticErrorCode::UncaughtThrowable,
                        v.message,
                    ));
                }
        }

        for event in &program.events {
            for handler in &event.handlers {
                match handler {
                    EventHandler::Block { body, guard, .. } => {
                        if let Some(g) = guard
                            && let Some(v) = self.find_uncaught_in_expr(g, &may_throw_fns, false) {
                                return Err(sem_err(
                                    v.span,
                                    SemanticErrorCode::UncaughtThrowable,
                                    v.message,
                                ));
                            }
                        if let Some(v) = self.find_uncaught_in_block(body, &may_throw_fns, false) {
                            return Err(sem_err(
                                v.span,
                                SemanticErrorCode::UncaughtThrowable,
                                v.message,
                            ));
                        }
                    }
                    EventHandler::Pipeline { pipeline, .. } => {
                        if let Some(v) = self.find_uncaught_in_expr(pipeline, &may_throw_fns, false)
                        {
                            return Err(sem_err(
                                v.span,
                                SemanticErrorCode::UncaughtThrowable,
                                v.message,
                            ));
                        }
                    }
                }
            }
        }

        for test in &program.tests {
            if let Some(v) = self.find_uncaught_in_block(&test.body, &may_throw_fns, false) {
                return Err(sem_err(
                    v.span,
                    SemanticErrorCode::UncaughtThrowable,
                    v.message,
                ));
            }
        }

        for fixture in &program.fixtures {
            if let Some(v) = self.find_uncaught_in_block(&fixture.body, &may_throw_fns, false) {
                return Err(sem_err(
                    v.span,
                    SemanticErrorCode::UncaughtThrowable,
                    v.message,
                ));
            }
        }

        Ok(())
    }

    fn find_uncaught_in_server(
        &mut self,
        server: &ServerDecl,
        may_throw_fns: &HashSet<String>,
    ) -> Option<ThrowableViolation> {
        for route in &server.routes {
            if let Some(v) = self.find_uncaught_in_block(&route.handler.body, may_throw_fns, false)
            {
                return Some(v);
            }
        }

        for ws in &server.ws_routes {
            for cfg in &ws.config {
                if let Some(v) = self.find_uncaught_in_expr(&cfg.value, may_throw_fns, false) {
                    return Some(v);
                }
            }

            if let Some(upgrade) = &ws.upgrade
                && let Some(v) = self.find_uncaught_in_block(&upgrade.body, may_throw_fns, false) {
                    return Some(v);
                }

            for handler in &ws.handlers {
                if let Some(guard) = &handler.guard
                    && let Some(v) = self.find_uncaught_in_expr(guard, may_throw_fns, false) {
                        return Some(v);
                    }
                if let Some(v) = self.find_uncaught_in_block(&handler.body, may_throw_fns, false) {
                    return Some(v);
                }
            }

            if let Some(cleanup) = &ws.cleanup
                && let Some(v) = self.find_uncaught_in_block(cleanup, may_throw_fns, false) {
                    return Some(v);
                }
        }

        for lifecycle in &server.lifecycle_handlers {
            if let Some(v) = self.find_uncaught_in_block(&lifecycle.body, may_throw_fns, false) {
                return Some(v);
            }
        }

        None
    }

    fn find_uncaught_in_block(
        &mut self,
        block: &Block,
        may_throw_fns: &HashSet<String>,
        caught: bool,
    ) -> Option<ThrowableViolation> {
        for stmt in &block.stmts {
            if let Some(v) = self.find_uncaught_in_stmt(stmt, may_throw_fns, caught) {
                return Some(v);
            }
        }
        None
    }

    fn find_uncaught_in_stmt(
        &mut self,
        stmt: &Stmt,
        may_throw_fns: &HashSet<String>,
        caught: bool,
    ) -> Option<ThrowableViolation> {
        match stmt {
            Stmt::Let { init, .. }
            | Stmt::Return { value: init, .. }
            | Stmt::Is { cond: init, .. }
            | Stmt::Emit { value: init, .. }
            | Stmt::EmitFrom { value: init, .. }
            | Stmt::Expr { expr: init, .. } => {
                self.find_uncaught_in_expr(init, may_throw_fns, caught)
            }

            Stmt::Throw { span, .. } => {
                if caught {
                    None
                } else {
                    Some(ThrowableViolation {
                        span: *span,
                        message: "Uncaught `throw` statement. Wrap throwable calls with `catch(err) => ...` or `catch(err) { ... }`.".to_string(),
                    })
                }
            }

            Stmt::If {
                cond, then_, else_, ..
            } => {
                if let Some(v) = self.find_uncaught_in_expr(cond, may_throw_fns, caught) {
                    return Some(v);
                }
                if let Some(v) = self.find_uncaught_in_block(then_, may_throw_fns, caught) {
                    return Some(v);
                }
                if let Some(else_block) = else_
                    && let Some(v) = self.find_uncaught_in_block(else_block, may_throw_fns, caught)
                    {
                        return Some(v);
                    }
                None
            }

            Stmt::While { cond, body, .. } => {
                if let Some(v) = self.find_uncaught_in_expr(cond, may_throw_fns, caught) {
                    return Some(v);
                }
                self.find_uncaught_in_block(body, may_throw_fns, caught)
            }

            Stmt::ForIn { iterable, body, .. } => {
                if let Some(v) = self.find_uncaught_in_expr(iterable, may_throw_fns, caught) {
                    return Some(v);
                }
                self.find_uncaught_in_block(body, may_throw_fns, caught)
            }

            Stmt::EmitEvent { fields, .. } => {
                for (_, value) in fields {
                    if let Some(v) = self.find_uncaught_in_expr(value, may_throw_fns, caught) {
                        return Some(v);
                    }
                }
                None
            }

            Stmt::Loop { body, .. } | Stmt::Defer { body, .. } | Stmt::Block(body) => {
                self.find_uncaught_in_block(body, may_throw_fns, caught)
            }

            Stmt::Break { .. } | Stmt::Continue { .. } => None,

            Stmt::Parallel { tasks, .. } => {
                for task in tasks {
                    if let Some(v) = self.find_uncaught_in_expr(&task.expr, may_throw_fns, caught) {
                        return Some(v);
                    }
                }
                None
            }

            Stmt::SetHeaders { fields, .. } => {
                for (_, value) in fields {
                    if let Some(v) = self.find_uncaught_in_expr(value, may_throw_fns, caught) {
                        return Some(v);
                    }
                }
                None
            }

            Stmt::SetCookies { entries, .. } => {
                for entry in entries {
                    if let Some(v) = self.find_uncaught_in_expr(&entry.value, may_throw_fns, caught)
                    {
                        return Some(v);
                    }
                    for opt in &entry.options {
                        if let CookieOption::MaxAge(expr) = opt
                            && let Some(v) = self.find_uncaught_in_expr(expr, may_throw_fns, caught)
                            {
                                return Some(v);
                            }
                    }
                }
                None
            }

            Stmt::Assert { expr, message, .. } => {
                if let Some(v) = self.find_uncaught_in_expr(expr, may_throw_fns, caught) {
                    return Some(v);
                }
                if let Some(msg) = message
                    && let Some(v) = self.find_uncaught_in_expr(msg, may_throw_fns, caught) {
                        return Some(v);
                    }
                None
            }

            Stmt::AssertThrows {
                expr, expected_msg, ..
            } => {
                if let Some(v) = self.find_uncaught_in_expr(expr, may_throw_fns, true) {
                    return Some(v);
                }
                if let Some(msg) = expected_msg
                    && let Some(v) = self.find_uncaught_in_expr(msg, may_throw_fns, caught) {
                        return Some(v);
                    }
                None
            }

            Stmt::AssertApprox {
                left,
                right,
                tolerance,
                ..
            } => {
                if let Some(v) = self.find_uncaught_in_expr(left, may_throw_fns, caught) {
                    return Some(v);
                }
                if let Some(v) = self.find_uncaught_in_expr(right, may_throw_fns, caught) {
                    return Some(v);
                }
                if let Some(tol) = tolerance
                    && let Some(v) = self.find_uncaught_in_expr(tol, may_throw_fns, caught) {
                        return Some(v);
                    }
                None
            }
        }
    }

    fn find_uncaught_in_expr(
        &mut self,
        expr: &Expr,
        may_throw_fns: &HashSet<String>,
        caught: bool,
    ) -> Option<ThrowableViolation> {
        match &expr.kind {
            ExprKind::Null
            | ExprKind::Bool(_)
            | ExprKind::Number(_)
            | ExprKind::Duration(_)
            | ExprKind::Str(_)
            | ExprKind::Ident(_) => None,

            ExprKind::InterpolatedStr(parts) | ExprKind::List(parts) => {
                for part in parts {
                    if let Some(v) = self.find_uncaught_in_expr(part, may_throw_fns, caught) {
                        return Some(v);
                    }
                }
                None
            }

            ExprKind::Map(entries) => {
                for (_, value) in entries {
                    if let Some(v) = self.find_uncaught_in_expr(value, may_throw_fns, caught) {
                        return Some(v);
                    }
                }
                None
            }

            ExprKind::Member(obj, _) | ExprKind::OptMember(obj, _) => {
                self.find_uncaught_in_expr(obj, may_throw_fns, caught)
            }

            ExprKind::Unary(_, rhs) => self.find_uncaught_in_expr(rhs, may_throw_fns, caught),

            ExprKind::Index(left, right)
            | ExprKind::Binary(left, _, right)
            | ExprKind::Coalesce(left, right)
            | ExprKind::Pipe(left, right) => {
                if let Some(v) = self.find_uncaught_in_expr(left, may_throw_fns, caught) {
                    return Some(v);
                }
                self.find_uncaught_in_expr(right, may_throw_fns, caught)
            }

            ExprKind::Call(callee, args) => {
                if let Some(v) = self.find_uncaught_in_expr(callee, may_throw_fns, caught) {
                    return Some(v);
                }
                for arg in args {
                    if let Some(v) = self.find_uncaught_in_expr(arg.expr(), may_throw_fns, caught) {
                        return Some(v);
                    }
                }

                if !caught
                    && let Some(label) = Self::throwable_call_label(callee, may_throw_fns) {
                        return Some(ThrowableViolation {
                            span: expr.span,
                            message: format!(
                                "Uncaught throwable call to {label}. Wrap it with `catch(err) => ...` or `catch(err) {{ ... }}`."
                            ),
                        });
                    }
                None
            }

            ExprKind::Fetch { base, selection } => {
                if let Some(v) = self.find_uncaught_in_expr(base, may_throw_fns, caught) {
                    return Some(v);
                }
                for arg in crate::ast::selection_arg_exprs(selection) {
                    if let Some(v) = self.find_uncaught_in_expr(arg, may_throw_fns, caught) {
                        return Some(v);
                    }
                }
                None
            }

            ExprKind::Assign(_, value) => self.find_uncaught_in_expr(value, may_throw_fns, caught),

            ExprKind::Catch(inner, handler) => {
                if let Some(v) = self.find_uncaught_in_expr(inner, may_throw_fns, true) {
                    return Some(v);
                }
                match handler {
                    CatchHandler::Block(_, block) => {
                        self.find_uncaught_in_block(block, may_throw_fns, caught)
                    }
                    CatchHandler::Arrow(_, fallback) => {
                        self.find_uncaught_in_expr(fallback, may_throw_fns, caught)
                    }
                }
            }

            ExprKind::ForceThrow(inner) => {
                if let ExprKind::Call(callee, _) = &inner.kind {
                    Self::throwable_call_label(callee, may_throw_fns);
                }

                let call_name = if let ExprKind::Call(callee, _) = &inner.kind {
                    Self::call_name(callee).unwrap_or_else(|| "expression".to_string())
                } else {
                    "expression".to_string()
                };
                let location = self
                    .offset_to_line(inner.span.start)
                    .map(|line| format!(" (line {line})"))
                    .unwrap_or_default();
                self.warnings.push(format!(
                    "\x1b[1;33mwarning[W-THROW-001]\x1b[0m: `{call_name}()` may throw — silenced with `!`{location}\n  \
                     \x1b[1;34m=\x1b[0m \x1b[1mhint\x1b[0m: use `{call_name}(...) catch(err) => ...` to handle the error safely"
                ));

                self.find_uncaught_in_expr(inner, may_throw_fns, true)
            }

            ExprKind::Stream(block) => self.find_uncaught_in_block(block, may_throw_fns, caught),

            ExprKind::ParallelStream {
                source,
                limit,
                body,
                ..
            } => {
                if let Some(v) = self.find_uncaught_in_expr(source, may_throw_fns, caught) {
                    return Some(v);
                }
                if let Some(limit_expr) = limit
                    && let Some(v) = self.find_uncaught_in_expr(limit_expr, may_throw_fns, caught) {
                        return Some(v);
                    }
                self.find_uncaught_in_block(body, may_throw_fns, caught)
            }

            ExprKind::Lambda(_, _) => None,

            ExprKind::Match { value, arms } => {
                if let Some(v) = self.find_uncaught_in_expr(value, may_throw_fns, caught) {
                    return Some(v);
                }
                for (_, body) in arms {
                    if let Some(v) = self.find_uncaught_in_expr(body, may_throw_fns, caught) {
                        return Some(v);
                    }
                }
                None
            }

            ExprKind::StructInit(_, fields) => {
                for (_, value) in fields {
                    if let Some(v) = self.find_uncaught_in_expr(value, may_throw_fns, caught) {
                        return Some(v);
                    }
                }
                None
            }

            ExprKind::FieldAssign(obj, _, value) => {
                if let Some(v) = self.find_uncaught_in_expr(obj, may_throw_fns, caught) {
                    return Some(v);
                }
                self.find_uncaught_in_expr(value, may_throw_fns, caught)
            }

            ExprKind::IndexAssign(obj, index, value) => {
                if let Some(v) = self.find_uncaught_in_expr(obj, may_throw_fns, caught) {
                    return Some(v);
                }
                if let Some(v) = self.find_uncaught_in_expr(index, may_throw_fns, caught) {
                    return Some(v);
                }
                self.find_uncaught_in_expr(value, may_throw_fns, caught)
            }

            ExprKind::IsType(inner, _) => self.find_uncaught_in_expr(inner, may_throw_fns, caught),

            ExprKind::Html(nodes) => self.find_uncaught_in_html_nodes(nodes, may_throw_fns, caught),

            ExprKind::TraceBlock { name, body } => {
                if let Some(v) = self.find_uncaught_in_expr(name, may_throw_fns, caught) {
                    return Some(v);
                }
                self.find_uncaught_in_block(body, may_throw_fns, caught)
            }

            ExprKind::ShCmd { parts, opts: _ } => {
                for part in parts {
                    if let Some(v) = self.find_uncaught_in_expr(part, may_throw_fns, caught) {
                        return Some(v);
                    }
                }
                None
            }

            ExprKind::ShBlock { lines, opts: _ } => {
                for line in lines {
                    for part in line {
                        if let Some(v) = self.find_uncaught_in_expr(part, may_throw_fns, caught) {
                            return Some(v);
                        }
                    }
                }
                None
            }
        }
    }

    fn find_uncaught_in_html_nodes(
        &mut self,
        nodes: &[HtmlNode],
        may_throw_fns: &HashSet<String>,
        caught: bool,
    ) -> Option<ThrowableViolation> {
        for node in nodes {
            if let Some(v) = self.find_uncaught_in_html_node(node, may_throw_fns, caught) {
                return Some(v);
            }
        }
        None
    }

    fn find_uncaught_in_html_node(
        &mut self,
        node: &HtmlNode,
        may_throw_fns: &HashSet<String>,
        caught: bool,
    ) -> Option<ThrowableViolation> {
        match node {
            HtmlNode::Text(_) => None,
            HtmlNode::Interpolation(expr) => {
                self.find_uncaught_in_expr(expr, may_throw_fns, caught)
            }
            HtmlNode::Element {
                attrs, children, ..
            }
            | HtmlNode::Component {
                attrs, children, ..
            } => {
                for attr in attrs {
                    if let HtmlAttr::Dynamic { value, .. } = attr
                        && let Some(v) = self.find_uncaught_in_expr(value, may_throw_fns, caught) {
                            return Some(v);
                        }
                }
                self.find_uncaught_in_html_nodes(children, may_throw_fns, caught)
            }
            HtmlNode::If { cond, then_, else_ } => {
                if let Some(v) = self.find_uncaught_in_expr(cond, may_throw_fns, caught) {
                    return Some(v);
                }
                if let Some(v) = self.find_uncaught_in_html_nodes(then_, may_throw_fns, caught) {
                    return Some(v);
                }
                self.find_uncaught_in_html_nodes(else_, may_throw_fns, caught)
            }
            HtmlNode::ForIn {
                iterable,
                body,
                fallback,
                ..
            } => {
                if let Some(v) = self.find_uncaught_in_expr(iterable, may_throw_fns, caught) {
                    return Some(v);
                }
                if let Some(v) = self.find_uncaught_in_html_nodes(body, may_throw_fns, caught) {
                    return Some(v);
                }
                self.find_uncaught_in_html_nodes(fallback, may_throw_fns, caught)
            }
        }
    }

    // ── Blocking-function analysis ─────────────────────────────────────────

    /// Fixed-point propagation: mark all functions that may block the event loop.
    /// Seeds: While, Loop, Parallel, ShCmd/ShBlock, I/O builtins/methods, recursion.
    fn analyze_blocking_functions(&mut self, program: &Program) {
        let entries: Vec<(String, &Block)> = program
            .functions
            .iter()
            .map(|f| (f.name.clone(), &f.body))
            .chain(
                program
                    .methods
                    .iter()
                    .map(|m| (format!("{}::{}", m.receiver_type, m.name), &m.body)),
            )
            .collect();

        // Step 1: Build a call graph (fn_name → set of directly-called fn names).
        let call_graph: HashMap<String, HashSet<String>> = entries
            .iter()
            .map(|(name, body)| (name.clone(), Self::collect_fn_calls_in_block(body)))
            .collect();

        let mut may_block: HashSet<String> = HashSet::new();

        // Step 2: Seed with all recursive functions (direct OR mutual).
        // A function is recursive if it can reach itself in the call graph.
        for (name, _) in &entries {
            if Self::can_reach_self(name, &call_graph) {
                may_block.insert(name.clone());
            }
        }

        // Step 3: Fixed-point — structural seeds (While, Loop, Shell, I/O) and
        // any function that calls an already-blocking function.
        loop {
            let mut changed = false;
            for (name, body) in &entries {
                if !may_block.contains(name)
                    && Self::is_blocking_in_block(body, &may_block)
                    && may_block.insert(name.clone())
                {
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }

        // Seed jit_blocked with functions that directly call builtins requiring
        // block_on inside the JIT trampoline.  __file_* is intentionally excluded
        // because rt_call_builtin handles it on a synchronous fast-path.
        let mut jit_blocked: HashSet<String> = entries
            .iter()
            .filter_map(|(name, body)| {
                if Self::is_jit_blocked_in_block(body, &HashSet::new()) {
                    Some(name.clone())
                } else {
                    None
                }
            })
            .collect();
        loop {
            let mut changed = false;
            for (name, body) in &entries {
                if !jit_blocked.contains(name)
                    && Self::is_jit_blocked_in_block(body, &jit_blocked)
                    && jit_blocked.insert(name.clone())
                {
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }

        self.blocking_fn_names = may_block;
        self.jit_blocked_fn_names = jit_blocked;
    }

    /// Collect the names of all user-defined functions directly called in a block.
    fn collect_fn_calls_in_block(block: &Block) -> HashSet<String> {
        let mut out = HashSet::new();
        Self::collect_calls_block(block, &mut out);
        out
    }

    fn collect_calls_block(block: &Block, out: &mut HashSet<String>) {
        for stmt in &block.stmts {
            Self::collect_calls_stmt(stmt, out);
        }
    }

    fn collect_calls_stmt(stmt: &Stmt, out: &mut HashSet<String>) {
        match stmt {
            Stmt::Let { init, .. }
            | Stmt::Return { value: init, .. }
            | Stmt::Is { cond: init, .. }
            | Stmt::Emit { value: init, .. }
            | Stmt::EmitFrom { value: init, .. }
            | Stmt::Expr { expr: init, .. } => Self::collect_calls_expr(init, out),

            Stmt::If {
                cond, then_, else_, ..
            } => {
                Self::collect_calls_expr(cond, out);
                Self::collect_calls_block(then_, out);
                if let Some(e) = else_ {
                    Self::collect_calls_block(e, out);
                }
            }
            Stmt::While { cond, body, .. } => {
                Self::collect_calls_expr(cond, out);
                Self::collect_calls_block(body, out);
            }
            Stmt::ForIn { iterable, body, .. } => {
                Self::collect_calls_expr(iterable, out);
                Self::collect_calls_block(body, out);
            }
            Stmt::Loop { body, .. } | Stmt::Defer { body, .. } | Stmt::Block(body) => {
                Self::collect_calls_block(body, out);
            }
            Stmt::Parallel { tasks, .. } => {
                for t in tasks {
                    Self::collect_calls_expr(&t.expr, out);
                }
            }
            Stmt::Assert { expr, message, .. } => {
                Self::collect_calls_expr(expr, out);
                if let Some(m) = message {
                    Self::collect_calls_expr(m, out);
                }
            }
            Stmt::EmitEvent { fields, .. } => {
                for (_, v) in fields {
                    Self::collect_calls_expr(v, out);
                }
            }
            Stmt::SetHeaders { fields, .. } => {
                for (_, v) in fields {
                    Self::collect_calls_expr(v, out);
                }
            }
            Stmt::SetCookies { entries, .. } => {
                for e in entries {
                    Self::collect_calls_expr(&e.value, out);
                }
            }
            Stmt::AssertThrows {
                expr, expected_msg, ..
            } => {
                Self::collect_calls_expr(expr, out);
                if let Some(m) = expected_msg {
                    Self::collect_calls_expr(m, out);
                }
            }
            Stmt::AssertApprox {
                left,
                right,
                tolerance,
                ..
            } => {
                Self::collect_calls_expr(left, out);
                Self::collect_calls_expr(right, out);
                if let Some(t) = tolerance {
                    Self::collect_calls_expr(t, out);
                }
            }
            Stmt::Throw { .. } | Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }

    fn collect_calls_expr(expr: &Expr, out: &mut HashSet<String>) {
        match &expr.kind {
            ExprKind::Call(callee, args) => {
                // Record the call target if it's a bare identifier (user-defined fn).
                if let ExprKind::Ident(name) = &callee.kind {
                    out.insert(name.clone());
                }
                Self::collect_calls_expr(callee, out);
                for a in args {
                    Self::collect_calls_expr(a.expr(), out);
                }
            }
            ExprKind::Fetch { base, selection } => {
                Self::collect_calls_expr(base, out);
                for arg in crate::ast::selection_arg_exprs(selection) {
                    Self::collect_calls_expr(arg, out);
                }
            }
            ExprKind::Binary(l, _, r)
            | ExprKind::Index(l, r)
            | ExprKind::Coalesce(l, r)
            | ExprKind::Pipe(l, r) => {
                Self::collect_calls_expr(l, out);
                Self::collect_calls_expr(r, out);
            }
            ExprKind::Unary(_, e)
            | ExprKind::Member(e, _)
            | ExprKind::OptMember(e, _)
            | ExprKind::ForceThrow(e)
            | ExprKind::IsType(e, _) => {
                Self::collect_calls_expr(e, out);
            }
            ExprKind::Assign(_, e) => Self::collect_calls_expr(e, out),
            ExprKind::FieldAssign(o, _, v) => {
                Self::collect_calls_expr(o, out);
                Self::collect_calls_expr(v, out);
            }
            ExprKind::IndexAssign(o, i, v) => {
                Self::collect_calls_expr(o, out);
                Self::collect_calls_expr(i, out);
                Self::collect_calls_expr(v, out);
            }
            ExprKind::InterpolatedStr(parts) | ExprKind::List(parts) => {
                for p in parts {
                    Self::collect_calls_expr(p, out);
                }
            }
            ExprKind::Map(entries) => {
                for (_, v) in entries {
                    Self::collect_calls_expr(v, out);
                }
            }
            ExprKind::StructInit(_, fields) => {
                for (_, v) in fields {
                    Self::collect_calls_expr(v, out);
                }
            }
            ExprKind::Catch(inner, handler) => {
                Self::collect_calls_expr(inner, out);
                match handler {
                    CatchHandler::Block(_, b) => Self::collect_calls_block(b, out),
                    CatchHandler::Arrow(_, e) => Self::collect_calls_expr(e, out),
                }
            }
            ExprKind::Stream(b) => Self::collect_calls_block(b, out),
            ExprKind::ParallelStream {
                source,
                limit,
                body,
                ..
            } => {
                Self::collect_calls_expr(source, out);
                if let Some(l) = limit {
                    Self::collect_calls_expr(l, out);
                }
                Self::collect_calls_block(body, out);
            }
            ExprKind::Match { value, arms } => {
                Self::collect_calls_expr(value, out);
                for (_, b) in arms {
                    Self::collect_calls_expr(b, out);
                }
            }
            ExprKind::TraceBlock { name, body } => {
                Self::collect_calls_expr(name, out);
                Self::collect_calls_block(body, out);
            }
            ExprKind::ShCmd { parts, .. } => {
                for p in parts {
                    Self::collect_calls_expr(p, out);
                }
            }
            ExprKind::ShBlock { lines, .. } => {
                for line in lines {
                    for p in line {
                        Self::collect_calls_expr(p, out);
                    }
                }
            }
            ExprKind::Html(nodes) => {
                for n in nodes {
                    Self::collect_calls_html_node(n, out);
                }
            }
            // True leaf nodes
            ExprKind::Null
            | ExprKind::Bool(_)
            | ExprKind::Number(_)
            | ExprKind::Duration(_)
            | ExprKind::Str(_)
            | ExprKind::Ident(_)
            | ExprKind::Lambda(_, _) => {}
        }
    }

    fn collect_calls_html_node(node: &HtmlNode, out: &mut HashSet<String>) {
        match node {
            HtmlNode::Text(_) => {}
            HtmlNode::Interpolation(e) => Self::collect_calls_expr(e, out),
            HtmlNode::Element {
                attrs, children, ..
            }
            | HtmlNode::Component {
                attrs, children, ..
            } => {
                for a in attrs {
                    if let HtmlAttr::Dynamic { value, .. } = a {
                        Self::collect_calls_expr(value, out);
                    }
                }
                for c in children {
                    Self::collect_calls_html_node(c, out);
                }
            }
            HtmlNode::If { cond, then_, else_ } => {
                Self::collect_calls_expr(cond, out);
                for n in then_ {
                    Self::collect_calls_html_node(n, out);
                }
                for n in else_ {
                    Self::collect_calls_html_node(n, out);
                }
            }
            HtmlNode::ForIn {
                iterable,
                body,
                fallback,
                ..
            } => {
                Self::collect_calls_expr(iterable, out);
                for n in body {
                    Self::collect_calls_html_node(n, out);
                }
                for n in fallback {
                    Self::collect_calls_html_node(n, out);
                }
            }
        }
    }

    /// Returns `true` if `name` can reach itself in `call_graph` (direct or mutual recursion).
    fn can_reach_self(name: &str, call_graph: &HashMap<String, HashSet<String>>) -> bool {
        let mut visited: HashSet<&str> = HashSet::new();
        let mut stack: Vec<&str> = Vec::new();
        if let Some(callees) = call_graph.get(name) {
            for callee in callees {
                stack.push(callee.as_str());
            }
        }
        while let Some(current) = stack.pop() {
            if current == name {
                return true;
            }
            if visited.insert(current)
                && let Some(callees) = call_graph.get(current) {
                    for callee in callees {
                        stack.push(callee.as_str());
                    }
                }
        }
        false
    }

    fn is_blocking_in_block(block: &Block, may_block: &HashSet<String>) -> bool {
        block
            .stmts
            .iter()
            .any(|s| Self::is_blocking_in_stmt(s, may_block))
    }

    fn is_jit_blocked_in_block(block: &Block, jit_blocked: &HashSet<String>) -> bool {
        block
            .stmts
            .iter()
            .any(|s| Self::is_jit_blocked_in_stmt(s, jit_blocked))
    }

    fn is_jit_blocked_in_stmt(stmt: &Stmt, jit_blocked: &HashSet<String>) -> bool {
        match stmt {
            Stmt::Let { init, .. }
            | Stmt::Return { value: init, .. }
            | Stmt::Is { cond: init, .. }
            | Stmt::Emit { value: init, .. }
            | Stmt::EmitFrom { value: init, .. }
            | Stmt::Expr { expr: init, .. }
            | Stmt::Throw { value: init, .. } => Self::is_jit_blocked_in_expr(init, jit_blocked),

            Stmt::If {
                cond, then_, else_, ..
            } => {
                Self::is_jit_blocked_in_expr(cond, jit_blocked)
                    || Self::is_jit_blocked_in_block(then_, jit_blocked)
                    || else_
                        .as_ref()
                        .map(|b| Self::is_jit_blocked_in_block(b, jit_blocked))
                        .unwrap_or(false)
            }

            Stmt::While { cond, body, .. } => {
                Self::is_jit_blocked_in_expr(cond, jit_blocked)
                    || Self::is_jit_blocked_in_block(body, jit_blocked)
            }

            Stmt::ForIn { iterable, body, .. } => {
                Self::is_jit_blocked_in_expr(iterable, jit_blocked)
                    || Self::is_jit_blocked_in_block(body, jit_blocked)
            }

            Stmt::Loop { body, .. } | Stmt::Defer { body, .. } | Stmt::Block(body) => {
                Self::is_jit_blocked_in_block(body, jit_blocked)
            }

            Stmt::Parallel { tasks, .. } => tasks
                .iter()
                .any(|t| Self::is_jit_blocked_in_expr(&t.expr, jit_blocked)),

            Stmt::SetHeaders { fields, .. } => fields
                .iter()
                .any(|(_, v)| Self::is_jit_blocked_in_expr(v, jit_blocked)),

            Stmt::SetCookies { entries, .. } => entries.iter().any(|e| {
                Self::is_jit_blocked_in_expr(&e.value, jit_blocked)
                    || e.options.iter().any(|opt| {
                        if let CookieOption::MaxAge(expr) = opt {
                            Self::is_jit_blocked_in_expr(expr, jit_blocked)
                        } else {
                            false
                        }
                    })
            }),

            Stmt::EmitEvent { fields, .. } => fields
                .iter()
                .any(|(_, v)| Self::is_jit_blocked_in_expr(v, jit_blocked)),

            Stmt::Assert { expr, message, .. } => {
                Self::is_jit_blocked_in_expr(expr, jit_blocked)
                    || message
                        .as_ref()
                        .map(|m| Self::is_jit_blocked_in_expr(m, jit_blocked))
                        .unwrap_or(false)
            }

            Stmt::AssertThrows {
                expr, expected_msg, ..
            } => {
                Self::is_jit_blocked_in_expr(expr, jit_blocked)
                    || expected_msg
                        .as_ref()
                        .map(|m| Self::is_jit_blocked_in_expr(m, jit_blocked))
                        .unwrap_or(false)
            }

            Stmt::AssertApprox {
                left,
                right,
                tolerance,
                ..
            } => {
                Self::is_jit_blocked_in_expr(left, jit_blocked)
                    || Self::is_jit_blocked_in_expr(right, jit_blocked)
                    || tolerance
                        .as_ref()
                        .map(|t| Self::is_jit_blocked_in_expr(t, jit_blocked))
                        .unwrap_or(false)
            }

            Stmt::Break { .. } | Stmt::Continue { .. } => false,
        }
    }

    fn is_blocking_in_stmt(stmt: &Stmt, may_block: &HashSet<String>) -> bool {
        match stmt {
            // Conservative: any `while` is treated as potentially blocking for
            // event-loop scheduling. JIT eligibility is tracked separately by
            // `jit_blocked_fn_names` and by the runtime lowerer's support check.
            Stmt::While { cond, body, .. } => {
                // Conservative: any `while` may loop indefinitely, so treat it as
                // blocking regardless of its condition/body.
                let _ = Self::is_blocking_in_expr(cond, may_block);
                let _ = Self::is_blocking_in_block(body, may_block);
                true
            }
            Stmt::Loop { body, .. } => {
                // Infinite loop — always blocking (event-loop starvation risk).
                let _ = Self::is_blocking_in_block(body, may_block);
                true
            }
            Stmt::Parallel { tasks, .. } => {
                // Spawns concurrent work — considered blocking at the task level.
                let _ = tasks
                    .iter()
                    .any(|t| Self::is_blocking_in_expr(&t.expr, may_block));
                true
            }

            // Recurse into sub-blocks / expressions.
            Stmt::Let { init, .. }
            | Stmt::Return { value: init, .. }
            | Stmt::Is { cond: init, .. }
            | Stmt::Emit { value: init, .. }
            | Stmt::EmitFrom { value: init, .. }
            | Stmt::Expr { expr: init, .. } => Self::is_blocking_in_expr(init, may_block),

            Stmt::If {
                cond, then_, else_, ..
            } => {
                Self::is_blocking_in_expr(cond, may_block)
                    || Self::is_blocking_in_block(then_, may_block)
                    || else_
                        .as_ref()
                        .map(|b| Self::is_blocking_in_block(b, may_block))
                        .unwrap_or(false)
            }

            Stmt::ForIn { iterable, body, .. } => {
                Self::is_blocking_in_expr(iterable, may_block)
                    || Self::is_blocking_in_block(body, may_block)
            }

            Stmt::Defer { body, .. } | Stmt::Block(body) => {
                Self::is_blocking_in_block(body, may_block)
            }

            Stmt::SetHeaders { fields, .. } => fields
                .iter()
                .any(|(_, v)| Self::is_blocking_in_expr(v, may_block)),

            Stmt::SetCookies { entries, .. } => entries.iter().any(|e| {
                Self::is_blocking_in_expr(&e.value, may_block)
                    || e.options.iter().any(|opt| {
                        if let CookieOption::MaxAge(expr) = opt {
                            Self::is_blocking_in_expr(expr, may_block)
                        } else {
                            false
                        }
                    })
            }),

            Stmt::EmitEvent { fields, .. } => fields
                .iter()
                .any(|(_, v)| Self::is_blocking_in_expr(v, may_block)),

            Stmt::Assert { expr, message, .. } => {
                Self::is_blocking_in_expr(expr, may_block)
                    || message
                        .as_ref()
                        .map(|m| Self::is_blocking_in_expr(m, may_block))
                        .unwrap_or(false)
            }

            Stmt::AssertThrows {
                expr, expected_msg, ..
            } => {
                Self::is_blocking_in_expr(expr, may_block)
                    || expected_msg
                        .as_ref()
                        .map(|m| Self::is_blocking_in_expr(m, may_block))
                        .unwrap_or(false)
            }

            Stmt::AssertApprox {
                left,
                right,
                tolerance,
                ..
            } => {
                Self::is_blocking_in_expr(left, may_block)
                    || Self::is_blocking_in_expr(right, may_block)
                    || tolerance
                        .as_ref()
                        .map(|t| Self::is_blocking_in_expr(t, may_block))
                        .unwrap_or(false)
            }

            Stmt::Throw { .. } | Stmt::Break { .. } | Stmt::Continue { .. } => false,
        }
    }

    fn is_blocking_in_expr(expr: &Expr, may_block: &HashSet<String>) -> bool {
        match &expr.kind {
            // Leaf nodes — never blocking on their own.
            ExprKind::Null
            | ExprKind::Bool(_)
            | ExprKind::Number(_)
            | ExprKind::Duration(_)
            | ExprKind::Str(_)
            | ExprKind::Lambda(_, _) => false,

            ExprKind::Ident(_) => false,

            ExprKind::InterpolatedStr(parts) | ExprKind::List(parts) => parts
                .iter()
                .any(|p| Self::is_blocking_in_expr(p, may_block)),

            ExprKind::Map(entries) => entries
                .iter()
                .any(|(_, v)| Self::is_blocking_in_expr(v, may_block)),

            ExprKind::Member(obj, _) | ExprKind::OptMember(obj, _) => {
                Self::is_blocking_in_expr(obj, may_block)
            }

            ExprKind::Unary(_, rhs) => Self::is_blocking_in_expr(rhs, may_block),

            ExprKind::Index(l, r)
            | ExprKind::Binary(l, _, r)
            | ExprKind::Coalesce(l, r)
            | ExprKind::Pipe(l, r) => {
                Self::is_blocking_in_expr(l, may_block) || Self::is_blocking_in_expr(r, may_block)
            }

            ExprKind::Call(callee, args) => {
                // Check if this call itself is a blocking seed.
                let callee_blocks = match &callee.kind {
                    ExprKind::Ident(name) => {
                        // User-defined function in may_block, or I/O builtin.
                        may_block.contains(name) || Self::is_blocking_builtin_ident(name)
                    }
                    ExprKind::Member(_, _) | ExprKind::OptMember(_, _) => Self::member_path(callee)
                        .map(|p| Self::is_throwable_io_method_call(&p))
                        .unwrap_or(false),
                    _ => false,
                };
                callee_blocks
                    || Self::is_blocking_in_expr(callee, may_block)
                    || args
                        .iter()
                        .any(|a| Self::is_blocking_in_expr(a.expr(), may_block))
            }

            ExprKind::Fetch { base, selection } => {
                // A fetch block performs ORM/DB I/O via its base call.
                Self::is_blocking_in_expr(base, may_block)
                    || crate::ast::selection_arg_exprs(selection)
                        .iter()
                        .any(|e| Self::is_blocking_in_expr(e, may_block))
            }

            ExprKind::Assign(_, value) => Self::is_blocking_in_expr(value, may_block),

            ExprKind::Catch(inner, handler) => {
                Self::is_blocking_in_expr(inner, may_block)
                    || match handler {
                        CatchHandler::Block(_, block) => {
                            Self::is_blocking_in_block(block, may_block)
                        }
                        CatchHandler::Arrow(_, fallback) => {
                            Self::is_blocking_in_expr(fallback, may_block)
                        }
                    }
            }

            ExprKind::ForceThrow(inner) => Self::is_blocking_in_expr(inner, may_block),

            ExprKind::Stream(block) => Self::is_blocking_in_block(block, may_block),

            ExprKind::ParallelStream {
                source,
                limit,
                body,
                ..
            } => {
                Self::is_blocking_in_expr(source, may_block)
                    || limit
                        .as_ref()
                        .map(|l| Self::is_blocking_in_expr(l, may_block))
                        .unwrap_or(false)
                    || Self::is_blocking_in_block(body, may_block)
            }

            // Shell commands — fork an OS process, always blocking.
            ExprKind::ShCmd { .. } | ExprKind::ShBlock { .. } => true,

            ExprKind::Match { value, arms } => {
                Self::is_blocking_in_expr(value, may_block)
                    || arms
                        .iter()
                        .any(|(_, b)| Self::is_blocking_in_expr(b, may_block))
            }

            ExprKind::StructInit(_, fields) => fields
                .iter()
                .any(|(_, v)| Self::is_blocking_in_expr(v, may_block)),

            ExprKind::FieldAssign(obj, _, value) => {
                Self::is_blocking_in_expr(obj, may_block)
                    || Self::is_blocking_in_expr(value, may_block)
            }

            ExprKind::IndexAssign(obj, index, value) => {
                Self::is_blocking_in_expr(obj, may_block)
                    || Self::is_blocking_in_expr(index, may_block)
                    || Self::is_blocking_in_expr(value, may_block)
            }

            ExprKind::IsType(inner, _) => Self::is_blocking_in_expr(inner, may_block),

            ExprKind::Html(nodes) => nodes
                .iter()
                .any(|n| Self::is_blocking_in_html_node(n, may_block)),

            ExprKind::TraceBlock { name, body } => {
                Self::is_blocking_in_expr(name, may_block)
                    || Self::is_blocking_in_block(body, may_block)
            }
        }
    }

    fn is_jit_blocked_in_expr(expr: &Expr, jit_blocked: &HashSet<String>) -> bool {
        match &expr.kind {
            ExprKind::Null
            | ExprKind::Bool(_)
            | ExprKind::Number(_)
            | ExprKind::Duration(_)
            | ExprKind::Str(_)
            | ExprKind::Ident(_)
            | ExprKind::Lambda(_, _) => false,

            ExprKind::InterpolatedStr(parts) | ExprKind::List(parts) => parts
                .iter()
                .any(|p| Self::is_jit_blocked_in_expr(p, jit_blocked)),

            ExprKind::Map(entries) => entries
                .iter()
                .any(|(_, v)| Self::is_jit_blocked_in_expr(v, jit_blocked)),

            ExprKind::Member(obj, _) | ExprKind::OptMember(obj, _) => {
                Self::is_jit_blocked_in_expr(obj, jit_blocked)
            }

            ExprKind::Unary(_, rhs) => Self::is_jit_blocked_in_expr(rhs, jit_blocked),

            ExprKind::Index(l, r)
            | ExprKind::Binary(l, _, r)
            | ExprKind::Coalesce(l, r)
            | ExprKind::Pipe(l, r) => {
                Self::is_jit_blocked_in_expr(l, jit_blocked)
                    || Self::is_jit_blocked_in_expr(r, jit_blocked)
            }

            ExprKind::Call(callee, args) => {
                let callee_blocks_jit = match &callee.kind {
                    ExprKind::Ident(name) => {
                        jit_blocked.contains(name) || Self::is_jit_blocked_builtin_ident(name)
                    }
                    ExprKind::Member(_, _) | ExprKind::OptMember(_, _) => {
                        Self::member_path(callee)
                            .map(|p| {
                                Self::is_throwable_io_method_call(&p)
                                    || Self::is_orm_method_call(&p)
                            })
                            .unwrap_or(false)
                    }
                    _ => false,
                };
                callee_blocks_jit
                    || Self::is_jit_blocked_in_expr(callee, jit_blocked)
                    || args
                        .iter()
                        .any(|a| Self::is_jit_blocked_in_expr(a.expr(), jit_blocked))
            }

            ExprKind::Fetch { base, selection } => {
                // ORM/DB I/O — never JIT this path (see project memory).
                Self::is_jit_blocked_in_expr(base, jit_blocked)
                    || crate::ast::selection_arg_exprs(selection)
                        .iter()
                        .any(|e| Self::is_jit_blocked_in_expr(e, jit_blocked))
            }

            ExprKind::Assign(_, value) => Self::is_jit_blocked_in_expr(value, jit_blocked),

            ExprKind::Catch(inner, handler) => {
                Self::is_jit_blocked_in_expr(inner, jit_blocked)
                    || match handler {
                        CatchHandler::Block(_, block) => {
                            Self::is_jit_blocked_in_block(block, jit_blocked)
                        }
                        CatchHandler::Arrow(_, fallback) => {
                            Self::is_jit_blocked_in_expr(fallback, jit_blocked)
                        }
                    }
            }

            ExprKind::ForceThrow(inner) => Self::is_jit_blocked_in_expr(inner, jit_blocked),

            ExprKind::Stream(block) => Self::is_jit_blocked_in_block(block, jit_blocked),

            ExprKind::ParallelStream {
                source,
                limit,
                body,
                ..
            } => {
                Self::is_jit_blocked_in_expr(source, jit_blocked)
                    || limit
                        .as_ref()
                        .map(|l| Self::is_jit_blocked_in_expr(l, jit_blocked))
                        .unwrap_or(false)
                    || Self::is_jit_blocked_in_block(body, jit_blocked)
            }

            ExprKind::ShCmd { .. } | ExprKind::ShBlock { .. } => true,

            ExprKind::Match { value, arms } => {
                Self::is_jit_blocked_in_expr(value, jit_blocked)
                    || arms
                        .iter()
                        .any(|(_, b)| Self::is_jit_blocked_in_expr(b, jit_blocked))
            }

            ExprKind::StructInit(_, fields) => fields
                .iter()
                .any(|(_, v)| Self::is_jit_blocked_in_expr(v, jit_blocked)),

            ExprKind::FieldAssign(obj, _, value) => {
                Self::is_jit_blocked_in_expr(obj, jit_blocked)
                    || Self::is_jit_blocked_in_expr(value, jit_blocked)
            }

            ExprKind::IndexAssign(obj, index, value) => {
                Self::is_jit_blocked_in_expr(obj, jit_blocked)
                    || Self::is_jit_blocked_in_expr(index, jit_blocked)
                    || Self::is_jit_blocked_in_expr(value, jit_blocked)
            }

            ExprKind::IsType(inner, _) => Self::is_jit_blocked_in_expr(inner, jit_blocked),

            ExprKind::Html(nodes) => nodes
                .iter()
                .any(|n| Self::is_jit_blocked_in_html_node(n, jit_blocked)),

            ExprKind::TraceBlock { name, body } => {
                Self::is_jit_blocked_in_expr(name, jit_blocked)
                    || Self::is_jit_blocked_in_block(body, jit_blocked)
            }
        }
    }

    fn is_blocking_in_html_node(node: &HtmlNode, may_block: &HashSet<String>) -> bool {
        match node {
            HtmlNode::Text(_) => false,
            HtmlNode::Interpolation(expr) => Self::is_blocking_in_expr(expr, may_block),
            HtmlNode::Element {
                attrs, children, ..
            }
            | HtmlNode::Component {
                attrs, children, ..
            } => {
                attrs.iter().any(|a| match a {
                    HtmlAttr::Dynamic { value, .. } => Self::is_blocking_in_expr(value, may_block),
                    HtmlAttr::Static { .. } => false,
                }) || children
                    .iter()
                    .any(|c| Self::is_blocking_in_html_node(c, may_block))
            }
            HtmlNode::If { cond, then_, else_ } => {
                Self::is_blocking_in_expr(cond, may_block)
                    || then_
                        .iter()
                        .any(|n| Self::is_blocking_in_html_node(n, may_block))
                    || else_
                        .iter()
                        .any(|n| Self::is_blocking_in_html_node(n, may_block))
            }
            HtmlNode::ForIn {
                iterable,
                body,
                fallback,
                ..
            } => {
                Self::is_blocking_in_expr(iterable, may_block)
                    || body
                        .iter()
                        .any(|n| Self::is_blocking_in_html_node(n, may_block))
                    || fallback
                        .iter()
                        .any(|n| Self::is_blocking_in_html_node(n, may_block))
            }
        }
    }

    fn is_jit_blocked_in_html_node(node: &HtmlNode, jit_blocked: &HashSet<String>) -> bool {
        match node {
            HtmlNode::Text(_) => false,
            HtmlNode::Interpolation(expr) => Self::is_jit_blocked_in_expr(expr, jit_blocked),
            HtmlNode::Element {
                attrs, children, ..
            }
            | HtmlNode::Component {
                attrs, children, ..
            } => {
                attrs.iter().any(|a| match a {
                    HtmlAttr::Dynamic { value, .. } => {
                        Self::is_jit_blocked_in_expr(value, jit_blocked)
                    }
                    HtmlAttr::Static { .. } => false,
                }) || children
                    .iter()
                    .any(|c| Self::is_jit_blocked_in_html_node(c, jit_blocked))
            }
            HtmlNode::If { cond, then_, else_ } => {
                Self::is_jit_blocked_in_expr(cond, jit_blocked)
                    || then_
                        .iter()
                        .any(|n| Self::is_jit_blocked_in_html_node(n, jit_blocked))
                    || else_
                        .iter()
                        .any(|n| Self::is_jit_blocked_in_html_node(n, jit_blocked))
            }
            HtmlNode::ForIn {
                iterable,
                body,
                fallback,
                ..
            } => {
                Self::is_jit_blocked_in_expr(iterable, jit_blocked)
                    || body
                        .iter()
                        .any(|n| Self::is_jit_blocked_in_html_node(n, jit_blocked))
                    || fallback
                        .iter()
                        .any(|n| Self::is_jit_blocked_in_html_node(n, jit_blocked))
            }
        }
    }
    fn throwable_call_label(callee: &Expr, may_throw_fns: &HashSet<String>) -> Option<String> {
        match &callee.kind {
            ExprKind::Ident(name) => {
                if may_throw_fns.contains(name) {
                    Some(format!("function '{name}()'"))
                } else if Self::is_throwable_builtin_ident(name) {
                    Some(format!("I/O builtin '{name}()'"))
                } else {
                    None
                }
            }
            ExprKind::Member(_, _) | ExprKind::OptMember(_, _) => {
                let path = Self::member_path(callee)?;
                if Self::is_throwable_io_method_call(&path) {
                    Some(format!("I/O call '{}()'", path.join(".")))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn call_name(callee: &Expr) -> Option<String> {
        match &callee.kind {
            ExprKind::Ident(name) => Some(name.clone()),
            ExprKind::Member(_, _) | ExprKind::OptMember(_, _) => {
                Self::member_path(callee).map(|p| p.join("."))
            }
            _ => None,
        }
    }

    fn is_throwable_builtin_ident(name: &str) -> bool {
        matches!(
            name,
            "fetch" | "read_file" | "write_file" | "append_file" | "delete_file" | "migrate"
        )
    }

    fn is_blocking_builtin_ident(name: &str) -> bool {
        Self::is_throwable_builtin_ident(name) || name == "sleep" || name.starts_with("__file_")
    }

    /// Returns true for builtins that require `block_on` inside the JIT trampoline
    /// and therefore make a function unsafe to run as JIT-compiled code.
    /// `__file_*` and `__telemetry_*` are handled on the *sync* fast-path inside
    /// `rt_call_builtin` (no `block_on` needed), so they are deliberately excluded.
    fn is_jit_blocked_builtin_ident(name: &str) -> bool {
        Self::is_throwable_builtin_ident(name) || name == "sleep"
    }

    fn member_path(expr: &Expr) -> Option<Vec<String>> {
        fn walk(expr: &Expr, out: &mut Vec<String>) -> bool {
            match &expr.kind {
                ExprKind::Ident(name) => {
                    out.push(name.clone());
                    true
                }
                ExprKind::Member(inner, name) | ExprKind::OptMember(inner, name) => {
                    if walk(inner, out) {
                        out.push(name.clone());
                        true
                    } else {
                        false
                    }
                }
                _ => false,
            }
        }

        let mut parts = Vec::new();
        if walk(expr, &mut parts) {
            Some(parts)
        } else {
            None
        }
    }

    /// JIT-only check for ORM method calls. Returns true when the method
    /// is one the runtime auto-dispatches to an ORM builtin (`__orm_*`),
    /// regardless of the receiver: the resolver doesn't carry enough type
    /// info to know whether an identifier names a model. The cost of a
    /// false positive is bounded (a list's own `.find()` stays
    /// interpreted), but the bug we prevent — JIT `block_on` deadlocking
    /// on the async `await` inside `orm_save`/`orm_get`/etc., per
    /// `[[project_jit_db_blockon]]` — is a hard hang.
    ///
    /// Kept separate from `is_throwable_io_method_call` so we don't also
    /// demand `catch(err) => ...` on every ORM call site; throwability
    /// for ORM is handled by the existing `Fetch` + struct dispatch.
    fn is_orm_method_call(path: &[String]) -> bool {
        if path.len() < 2 {
            return false;
        }
        let method = path[path.len() - 1].as_str();
        // Class methods (`Order.find`, `User.all`, `Order.query`, …) and
        // instance methods (`u.save`, `u.reload`, `u.delete`). See
        // `crates/ryo-runtime/src/exec/service.rs:67-119` for the dispatch.
        matches!(
            method,
            "save"
                | "save_many"
                | "saveMany"
                | "reload"
                | "delete"
                | "find"
                | "all"
                | "exists"
                | "query"
        )
    }

    fn is_throwable_io_method_call(path: &[String]) -> bool {
        if path.len() < 2 {
            return false;
        }
        let method = path[path.len() - 1].as_str();
        let chain = &path[..path.len() - 1];

        let has_any = |candidates: &[&str]| -> bool {
            chain
                .iter()
                .any(|segment| candidates.contains(&segment.as_str()))
        };

        // Database services and aliases: db.query(...), state.db.query(...),
        // database.query(...), database.reports.execute(...)
        if has_any(&["db", "database"]) {
            return matches!(
                method,
                "query" | "query_one" | "execute" | "exec" | "run" | "transaction"
            );
        }

        // Storage/file services and aliases.
        if has_any(&["file", "storage"]) {
            return matches!(
                method,
                "read"
                    | "read_text"
                    | "write"
                    | "write_text"
                    | "append"
                    | "delete"
                    | "del"
                    | "remove"
                    | "copy"
                    | "move"
                    | "exists"
                    | "list"
            );
        }

        // HTTP namespace calls.
        if has_any(&["http"]) {
            return matches!(
                method,
                "get"
                    | "post"
                    | "put"
                    | "patch"
                    | "delete"
                    | "request"
                    | "send"
                    | "head"
                    | "options"
            );
        }

        // Cache service API (provided element): cache.get/set/...
        if has_any(&["cache"]) {
            return matches!(
                method,
                "get"
                    | "set"
                    | "del"
                    | "delete"
                    | "has"
                    | "clear"
                    | "keys"
                    | "values"
                    | "entries"
                    | "size"
                    | "len"
                    | "get_many"
                    | "set_many"
                    | "del_many"
                    | "take"
                    | "get_or_set"
                    | "rename"
                    | "increment"
                    | "incr"
                    | "decrement"
                    | "decr"
                    | "ttl"
                    | "expire"
                    | "persist"
                    | "stats"
            );
        }

        // Queue service API (provided element): queue.publish/pop/...
        if has_any(&["queue"]) {
            return matches!(
                method,
                "publish"
                    | "push"
                    | "publish_many"
                    | "pop"
                    | "wait"
                    | "pop_wait"
                    | "pop_many"
                    | "peek"
                    | "peek_many"
                    | "ack"
                    | "nack"
                    | "retry"
                    | "dead_letter"
                    | "count"
                    | "len"
                    | "size"
                    | "pending"
                    | "dead_count"
                    | "dead_letters"
                    | "drain"
                    | "topics"
                    | "has_topic"
                    | "clear"
                    | "purge"
                    | "stats"
            );
        }

        false
    }

    /// Validate that every struct which declares `implements [I1, I2, ...]` provides
    /// all required methods from those interfaces.  Missing abstract methods are
    /// reported as errors; missing default (mixin) methods are auto-injected.
    fn check_interface_compliance(&self, program: &mut Program) -> Result<(), SemanticError> {
        // Build lookup: interface name → InterfaceDecl
        let iface_map: HashMap<&str, &InterfaceDecl> = program
            .interfaces
            .iter()
            .map(|i| (i.name.as_str(), i))
            .collect();

        // Build lookup: (struct_type, method_name) → method arity
        let method_set: HashMap<(&str, &str), usize> = program
            .methods
            .iter()
            .map(|m| ((m.receiver_type.as_str(), m.name.as_str()), m.params.len()))
            .collect();

        let mut injected: Vec<MethodDecl> = Vec::new();

        for s in &program.structs {
            if s.implements.is_empty() {
                continue;
            }

            // Detect ambiguous abstract methods across multiple interfaces
            let mut required_sources: HashMap<String, Vec<String>> = HashMap::new();
            for iface_name in &s.implements {
                let iface = iface_map.get(iface_name.as_str()).ok_or_else(|| {
                    sem_err(
                        s.span,
                        SemanticErrorCode::InterfaceComplianceError,
                        format!("Unknown interface '{iface_name}'"),
                    )
                })?;
                for m in &iface.methods {
                    if m.default_body.is_none() {
                        required_sources
                            .entry(m.name.clone())
                            .or_default()
                            .push(iface_name.clone());
                    }
                }
            }
            // Ambiguity: two interfaces require the same abstract method and the
            // struct does not provide its own implementation.
            for (method_name, sources) in &required_sources {
                if sources.len() > 1
                    && !method_set.contains_key(&(s.name.as_str(), method_name.as_str()))
                {
                    return Err(sem_err(
                        s.span,
                        SemanticErrorCode::InterfaceComplianceError,
                        format!(
                            "Ambiguous method '{}' from interfaces {}. \
                             Provide an explicit implementation on '{}'.",
                            method_name,
                            sources.join(", "),
                            s.name
                        ),
                    ));
                }
            }

            for iface_name in &s.implements {
                let iface = iface_map[iface_name.as_str()];

                for m in &iface.methods {
                    let implemented = method_set.contains_key(&(s.name.as_str(), m.name.as_str()));

                    if implemented {
                        // Check arity
                        let found_arity = method_set[&(s.name.as_str(), m.name.as_str())];
                        if found_arity != m.params.len() {
                            return Err(sem_err(
                                s.span,
                                SemanticErrorCode::InterfaceComplianceError,
                                format!(
                                    "Method '{}' on '{}' expects {} argument(s) per interface '{}', found {}",
                                    m.name,
                                    s.name,
                                    m.params.len(),
                                    iface_name,
                                    found_arity,
                                ),
                            ));
                        }
                    } else if let Some(default_body) = &m.default_body {
                        // Inject default method: receiver `self`, then interface params
                        let params: Vec<crate::ast::Param> = m.params.clone();
                        injected.push(MethodDecl {
                            span: iface.span,
                            receiver_name: "self".to_string(),
                            receiver_type: s.name.clone(),
                            name: m.name.clone(),
                            params,
                            return_type: None,
                            body: default_body.clone(),
                            local_count: 0,
                        });
                    } else {
                        return Err(sem_err(
                            s.span,
                            SemanticErrorCode::InterfaceComplianceError,
                            format!(
                                "Struct '{}' declares compliance with '{}' but is missing \
                                 implementation for method '{}'",
                                s.name, iface_name, m.name
                            ),
                        ));
                    }
                }
            }
        }

        program.methods.extend(injected);
        Ok(())
    }

    /// Pre-compute flat indexed arrays from the resolver HashMaps.
    /// Returns `(resolutions, call_resolutions)` as `Arc` slices for zero-copy sharing.
    #[allow(clippy::type_complexity)]
    pub fn build_flat_arrays(&self) -> (Arc<[Option<VarRef>]>, Arc<[Option<usize>]>) {
        let max_id = self
            .resolutions
            .keys()
            .chain(self.call_resolutions.keys())
            .map(|k| k.0)
            .max()
            .unwrap_or(0) as usize;

        let mut res_arr = vec![None; max_id + 1];
        for (id, vr) in &self.resolutions {
            res_arr[id.0 as usize] = Some(*vr);
        }

        let mut call_arr = vec![None; max_id + 1];
        for (id, idx) in &self.call_resolutions {
            call_arr[id.0 as usize] = Some(*idx);
        }

        (Arc::from(res_arr), Arc::from(call_arr))
    }

    fn begin_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn end_scope(&mut self) {
        self.scopes.pop();
    }

    fn declare(&mut self, span: Span, name: &str) -> Result<(), SemanticError> {
        if let Some(scope) = self.scopes.last_mut() {
            if scope.contains_key(name) {
                return Err(sem_err(
                    span,
                    SemanticErrorCode::DuplicateVariable,
                    format!("Variable '{name}' already declared in this scope"),
                ));
            }
            scope.insert(name.to_string(), 0); // Placeholder slot, will be allocated later
            Ok(())
        } else {
            // Shouldn't happen if we scope correctly.
            Err(sem_err(
                span,
                SemanticErrorCode::InvalidServerShape,
                "Internal error: declare() with no active scope",
            ))
        }
    }

    fn alloc_local(&mut self, span: Span, name: &str) -> Result<u16, SemanticError> {
        let scope = self.scopes.last_mut().expect("no scope");
        if scope.contains_key(name) {
            return Err(sem_err(
                span,
                SemanticErrorCode::DuplicateVariable,
                format!("Duplicate variable '{name}'"),
            ));
        }
        let slot = self.next_slot;
        self.next_slot = self.next_slot.checked_add(1).ok_or_else(|| {
            sem_err(
                span,
                SemanticErrorCode::TooManyLocals,
                "Too many local variables in function",
            )
        })?;
        scope.insert(name.to_string(), slot);
        Ok(slot)
    }

    fn resolve_local(&self, name: &str) -> Option<u16> {
        for scope in self.scopes.iter().rev() {
            if let Some(&slot) = scope.get(name) {
                return Some(slot);
            }
        }
        None
    }
}

impl AstPass for Resolver {
    type Err = SemanticError;

    fn on_program_start(&mut self, p: &Program) -> Result<(), Self::Err> {
        // Register struct names + sealed-struct layouts (slot order from the
        // declaration). Each gets a stable layout id = its index in `struct_layouts`.
        for s in &p.structs {
            self.struct_names.insert(s.name.clone());
            // Track ORM model names so `User.find(...)` etc. are recognised.
            if s.model.is_some() {
                self.model_names.insert(s.name.clone());
            }
            let fields: Vec<String> = s.fields.iter().map(|f| f.name.clone()).collect();
            let layout_id = self.struct_layouts.len() as u32;
            self.struct_layout_ids.insert(s.name.clone(), layout_id);
            self.struct_field_order.insert(s.name.clone(), fields.clone());
            self.struct_layouts.push(StructLayoutInfo {
                name: s.name.clone(),
                fields,
            });
        }

        // Register event names (also as struct names for StructInit resolution)
        for e in &p.events {
            self.event_names.insert(e.name.clone());
            self.struct_names.insert(e.name.clone());
        }

        // Register module aliases (import math from "std/math" → "math")
        for (alias, _) in &p.module_bindings {
            self.module_aliases.insert(alias.clone());
        }

        // Register client trait names so `StripeAPI.getCustomer(...)` resolves
        for c in &p.clients {
            self.client_names.insert(c.name.clone());
        }

        for (i, f) in p.functions.iter().enumerate() {
            // Optional: prevent redefining builtins
            if matches!(f.name.as_str(), "text" | "json") {
                return Err(sem_err(
                    f.span,
                    SemanticErrorCode::InvalidServerShape,
                    format!("Function name '{}' is reserved", f.name),
                ));
            }

            if self.fn_indices.contains_key(&f.name) {
                return Err(sem_err(
                    f.span,
                    SemanticErrorCode::DuplicateVariable,
                    format!("Duplicate function '{}'", f.name),
                ));
            }

            self.fn_indices.insert(f.name.clone(), i);
        }

        // Register middleware names → param count
        for mw in &p.middleware_decls {
            self.middleware_names
                .insert(mw.name.clone(), mw.params.len());
        }

        // Register provider names
        for prov in &p.providers {
            self.provider_names.insert(prov.name.clone());
        }

        // Register store names
        for store in &p.stores {
            self.store_names.insert(store.name.clone());
        }

        // Register type fields for member validation, in BOTH unordered
        // (`type_fields`, for membership checks) and ordered (`type_field_order`,
        // for slot-index resolution in Phase 6.3) forms.
        for t in &p.types {
            let ordered: Vec<String> = t.fields.iter().map(|f| f.name.clone()).collect();
            let unordered: HashSet<String> = ordered.iter().cloned().collect();
            self.type_fields.insert(t.name.clone(), unordered);
            self.type_field_order.insert(t.name.clone(), ordered);
        }

        // Register config kind names so `mail`, `database`, etc. resolve without
        // "undefined variable" errors.  `mail` is already granted unconditionally above;
        // this loop covers any additional kinds declared in `config` blocks.
        //
        // Also validate: no duplicate (kind, name) pairs (E-CONFIG-002),
        // no collision with state bindings (E-CONFIG-040).
        {
            let mut seen_configs: HashSet<(String, Option<String>)> = HashSet::new();
            for cfg in &p.configs {
                let key = (cfg.kind.clone(), cfg.name.clone());
                if !seen_configs.insert(key) {
                    let label = cfg
                        .name
                        .as_deref()
                        .map_or(cfg.kind.clone(), |n| format!("{} {}", cfg.kind, n));
                    return Err(sem_err(
                        cfg.span,
                        SemanticErrorCode::DuplicateVariable,
                        format!("E-CONFIG-002: duplicate config declaration '{label}'"),
                    ));
                }
                // Check that config kind doesn't collide with state bindings
                for st in &p.server.state {
                    if st.name == cfg.kind {
                        return Err(sem_err(
                            cfg.span,
                            SemanticErrorCode::DuplicateVariable,
                            format!(
                                "E-CONFIG-040: config kind '{}' collides with state binding '{}'",
                                cfg.kind, st.name
                            ),
                        ));
                    }
                }
                self.module_aliases.insert(cfg.kind.clone());
            }
        }

        Ok(())
    }

    fn on_call_ident(&mut self, call_id: ExprId, _sp: Span, name: &str) -> Result<(), Self::Err> {
        // Rule B: no I/O inside store bodies
        if self.in_store {
            const FORBIDDEN_CALLS: &[&str] =
                &["fetch", "sleep", "parallel", "read_file", "write_file"];
            if FORBIDDEN_CALLS.contains(&name) {
                return Err(sem_err(
                    _sp,
                    SemanticErrorCode::StoreRuleViolation,
                    format!(
                        "'{}' is forbidden inside a store (Rule B: no I/O in store bodies)",
                        name
                    ),
                ));
            }
        }

        if let Some(&idx) = self.fn_indices.get(name) {
            self.call_resolutions.insert(call_id, idx);
        }
        // If we're in a route body and the called function uses state,
        // this route transitively uses state.
        if self.in_route && self.fn_uses_state.contains(name) {
            self.current_route_uses_state = true;
        }
        Ok(())
    }

    fn on_fn_decl_start(&mut self, f: &mut FnDecl) -> Result<(), Self::Err> {
        self.in_function = true;
        self.current_fn_name = Some(f.name.clone());
        self.current_fn_uses_state = false;
        self.next_slot = 0;
        self.register_typed_struct_params(&f.params);
        self.begin_scope();

        for p in &f.params {
            self.alloc_local(f.span, &p.name)?;
        }
        Ok(())
    }

    fn on_fn_decl_end(&mut self, f: &mut FnDecl) -> Result<(), Self::Err> {
        f.local_count = self.next_slot;
        self.typed_bindings.clear();
        self.typed_type_bindings.clear();
        self.end_scope();
        self.in_function = false;
        if self.current_fn_uses_state {
            if let Some(name) = self.current_fn_name.take() {
                self.fn_uses_state.insert(name);
            }
        } else {
            self.current_fn_name = None;
        }
        self.current_fn_uses_state = false;
        Ok(())
    }

    fn on_middleware_decl_start(&mut self) -> Result<(), Self::Err> {
        self.in_function = true;
        self.next_slot = 0;
        self.begin_scope();
        // Config params and implicit `req`/`next` are already injected as
        // `let name = null` stmts in the body — they will be allocated
        // as locals when the Let stmts are walked.
        Ok(())
    }

    fn on_middleware_decl_end(
        &mut self,
        mw: &mut crate::ast::MiddlewareDeclTop,
    ) -> Result<(), Self::Err> {
        mw.local_count = self.next_slot;
        if self.current_fn_uses_state {
            self.mw_use_state.insert(mw.name.clone());
        }
        self.current_fn_uses_state = false;
        self.end_scope();
        self.in_function = false;
        Ok(())
    }

    fn on_provider_decl_start(&mut self) -> Result<(), Self::Err> {
        self.in_function = true;
        self.next_slot = 0;
        self.begin_scope();
        // `req` is injected as `let req = null` in the body.
        Ok(())
    }

    fn on_provider_decl_end(
        &mut self,
        prov: &mut crate::ast::ProviderDecl,
    ) -> Result<(), Self::Err> {
        prov.local_count = self.next_slot;
        if self.current_fn_uses_state {
            self.providers_use_state.insert(prov.name.clone());
        }
        self.current_fn_uses_state = false;
        self.end_scope();
        self.in_function = false;
        Ok(())
    }

    fn on_method_decl_start(&mut self, m: &mut MethodDecl) -> Result<(), Self::Err> {
        self.in_function = true;
        self.next_slot = 0;
        self.current_method_receiver = Some((m.receiver_name.clone(), m.name.clone()));
        self.current_receiver_type = Some(m.receiver_type.clone());
        // Type `self` (and any struct-typed params) so direct field access
        // resolves to slots and is sealed against undeclared fields.
        if self.struct_field_order.contains_key(&m.receiver_type) {
            self.typed_bindings
                .insert(m.receiver_name.clone(), m.receiver_type.clone());
        }
        self.register_typed_struct_params(&m.params);
        self.begin_scope();

        // Receiver gets slot 0
        self.alloc_local(m.span, &m.receiver_name)?;

        // Then method params
        for p in &m.params {
            self.alloc_local(m.span, &p.name)?;
        }
        Ok(())
    }

    fn on_method_decl_end(&mut self, m: &mut MethodDecl) -> Result<(), Self::Err> {
        m.local_count = self.next_slot;
        self.current_method_receiver = None;
        self.current_receiver_type = None;
        self.typed_bindings.clear();
        self.typed_type_bindings.clear();
        self.end_scope();
        self.in_function = false;
        Ok(())
    }

    fn on_test_decl_start(&mut self, t: &mut TestDecl) -> Result<(), Self::Err> {
        self.in_function = true;
        self.next_slot = 0;
        self.begin_scope();

        // Case binding gets a slot if parameterized
        if let Some(ref case_name) = t.case_binding {
            self.alloc_local(t.span, case_name)?;
        }
        // Fixture params get slots
        for p in &t.params {
            self.alloc_local(t.span, &p.name)?;
        }
        Ok(())
    }

    fn on_test_decl_end(&mut self, t: &mut TestDecl) -> Result<(), Self::Err> {
        t.local_count = self.next_slot;
        self.end_scope();
        self.in_function = false;
        Ok(())
    }

    fn on_fixture_decl_start(&mut self, f: &mut FixtureDecl) -> Result<(), Self::Err> {
        self.in_function = true;
        self.next_slot = 0;
        self.begin_scope();

        // Fixture dependency params get slots
        for p in &f.params {
            self.alloc_local(f.span, &p.name)?;
        }
        Ok(())
    }

    fn on_fixture_decl_end(&mut self, f: &mut FixtureDecl) -> Result<(), Self::Err> {
        f.local_count = self.next_slot;
        self.end_scope();
        self.in_function = false;
        Ok(())
    }

    fn on_event_handler_start(&mut self, span: Span, param: &str) -> Result<(), Self::Err> {
        self.in_function = true;
        self.next_slot = 0;
        self.begin_scope();
        // Handler param gets slot 0
        self.alloc_local(span, param)?;
        Ok(())
    }

    fn on_event_handler_end(&mut self, local_count: &mut u16) -> Result<(), Self::Err> {
        *local_count = self.next_slot;
        self.end_scope();
        self.in_function = false;
        Ok(())
    }

    fn on_fn_start(&mut self, f: &mut FnExpr) -> Result<(), Self::Err> {
        self.in_function = true;
        self.next_slot = 0;
        self.begin_scope();

        // params get slots first: n => 0
        for p in &f.params {
            self.alloc_local(f.span, &p.name)?;
        }
        Ok(())
    }

    fn on_fn_end(&mut self, f: &mut FnExpr) -> Result<(), Self::Err> {
        f.local_count = self.next_slot;

        self.end_scope();
        self.in_function = false;
        Ok(())
    }

    fn on_block_start(&mut self) -> Result<(), Self::Err> {
        self.begin_scope();
        Ok(())
    }

    fn on_block_end(&mut self) -> Result<(), Self::Err> {
        self.end_scope();
        Ok(())
    }

    fn on_let_decl(&mut self, id: ExprId, span: Span, name: &str) -> Result<(), Self::Err> {
        if self.in_function {
            let slot = self.alloc_local(span, name)?;
            self.resolutions.insert(id, VarRef::Local(slot));
        } else {
            // Top-level let: lives in the env, no slot needed.
            self.declare(span, name)?;
        }
        Ok(())
    }

    fn on_return_stmt(&mut self, span: Span) -> Result<(), Self::Err> {
        if !self.in_function {
            return Err(sem_err(
                span,
                SemanticErrorCode::ReturnOutsideFunction,
                "return is only allowed inside functions",
            ));
        }
        Ok(())
    }

    fn on_assign_target(&mut self, id: ExprId, sp: Span, name: &str) -> Result<(), Self::Err> {
        // State is immutable — cannot reassign state or its variables
        if !self.state_vars.is_empty() && (name == "state" || self.state_vars.contains(name)) {
            return Err(sem_err(
                sp,
                SemanticErrorCode::ImmutableState,
                format!("Cannot assign to '{name}': state is immutable"),
            ));
        }

        // Reserved builtins / function names can't be assignment targets
        if crate::builtins_meta::is_reserved_builtin(name) || self.fn_indices.contains_key(name) {
            return Err(sem_err(
                sp,
                SemanticErrorCode::InvalidAssignmentTarget,
                format!("Cannot assign to '{name}'"),
            ));
        }

        // If it’s a local, record the local slot
        if let Some(slot) = self.resolve_local(name) {
            if slot == u16::MAX {
                // Lambda parameter — resolved at runtime via env
                return Ok(());
            }
            self.resolutions.insert(id, VarRef::Local(slot));
            return Ok(());
        }

        // If you support globals (top-level vars), you can allow it as Global.
        // If you *don't* support globals yet, then treat as undefined.
        //
        // Since your current resolver errors on undefined vars, keep consistent:
        Err(sem_err(
            sp,
            SemanticErrorCode::UndefinedVariable,
            format!("Assignment to undefined variable '{name}'! No Global vars"),
        ))
    }

    // (I’ll include on_ident next, because reads must match writes)
    fn on_ident(&mut self, id: ExprId, sp: Span, name: &str) -> Result<(), Self::Err> {
        // Rule A: stores cannot reference other stores
        if self.in_store && self.store_names.contains(name) {
            return Err(sem_err(
                sp,
                SemanticErrorCode::StoreRuleViolation,
                format!(
                    "Store-to-store reference '{}' is forbidden (Rule A: no store-to-store calls)",
                    name
                ),
            ));
        }

        // Check for illegal sibling reads inside parallel blocks
        if self.parallel_sibling_defs.contains_key(name) {
            return Err(sem_err(
                sp,
                SemanticErrorCode::IllegalParallelDependency,
                format!(
                    "Illegal sibling dependency inside parallel block: \
                     '{}' is produced by another parallel statement; \
                     parallel siblings must depend only on parent-scope values",
                    name,
                ),
            ));
        }

        // Local variables always take priority
        if let Some(slot) = self.resolve_local(name) {
            if slot == u16::MAX {
                // Lambda parameter — resolved at runtime via env, no VarRef needed
                return Ok(());
            }
            self.resolutions.insert(id, VarRef::Local(slot));
            return Ok(());
        }

        // Then check builtins, user-defined functions, module aliases, and state vars
        let is_state_var =
            self.state_vars.contains(name) || (!self.state_vars.is_empty() && name == "state");

        // ── Rule: no bare state field names in route handlers ────────────────
        // `counter` → error; use `state.counter` instead.
        if self.in_route && self.state_vars.contains(name) && name != "state" {
            return Err(sem_err(
                sp,
                SemanticErrorCode::BareStoreName,
                format!(
                    "Use 'state.{name}' instead of bare '{name}' in route handlers. \
                     State fields must be accessed through the 'state' object."
                ),
            ));
        }

        if is_state_var {
            // Route handlers are FnExprs, so in_function=true inside their body.
            // Prioritize in_route: any state access within a route body (including
            // nested lambdas) marks the route as using state.
            if self.in_route {
                self.current_route_uses_state = true;
            } else if self.in_function {
                self.current_fn_uses_state = true;
            }
        }

        // ── sh: warn when used without explicit import ────────────────────────
        if name == "sh" && !self.module_aliases.contains("sh") {
            let msg = "'sh' used without import".to_string();
            let hint = "Add `import sh from \"std/sh\"` to make shell access explicit.".to_string();
            self.warnings.push(format!("warning: {msg}. {hint}"));
            self.diagnostics.push(Diagnostic {
                code: DiagnosticCode::SoftChange,
                span: sp,
                message: msg,
                hint: Some(hint),
            });
            return Ok(());
        }

        if is_state_var
            || crate::builtins_meta::is_builtin(name)
            || self.fn_indices.contains_key(name)
            || self.module_aliases.contains(name)
            || self.route_injected_vars.contains(name)
            || self.model_names.contains(name)
            || self.client_names.contains(name)
            || self.store_names.contains(name)
            || self.resource_names.contains(name)
            || matches!(name, "trace" | "metric" | "log" | "sh" | "mail" | "upload")
        {
            return Ok(());
        }

        // ── Contextual hints for common request variables in route handlers ───
        if self.in_route {
            let hint = match name {
                "body" => Some(
                    "Declare a '(req)' param to access request body via 'req.body'. \
                     For typed access, annotate the route with `body: TypeName`."
                        .to_string(),
                ),
                "headers" => Some(
                    "Declare a '(req)' param to access request headers via 'req.headers'. \
                     For typed access, annotate the route with `headers: TypeName`."
                        .to_string(),
                ),
                "cookies" => Some(
                    "Declare a '(req)' param to access cookies via 'req.cookies'. \
                     For typed access, annotate the route with `cookies: TypeName`."
                        .to_string(),
                ),
                _ => None,
            };
            if let Some(msg) = hint {
                return Err(sem_err(sp, SemanticErrorCode::MissingReqParam, msg));
            }
        }

        Err(sem_err(
            sp,
            SemanticErrorCode::UndefinedVariable,
            format!("Use of undefined variable '{name}'"),
        ))
    }

    fn on_state_var(&mut self, name: &str) -> Result<(), Self::Err> {
        self.state_vars.insert(name.to_string());
        Ok(())
    }

    fn on_map_entry(&mut self, span: Span, value: &Expr) -> Result<(), Self::Err> {
        if matches!(value.kind, ExprKind::Lambda(..)) {
            return Err(sem_err(
                span,
                SemanticErrorCode::FunctionInMap,
                "Maps cannot contain functions or lambdas. Store data only — use top-level fn declarations for behavior".to_string(),
            ));
        }
        if let ExprKind::Ident(name) = &value.kind
            && self.fn_indices.contains_key(name.as_str()) {
                return Err(sem_err(
                    span,
                    SemanticErrorCode::FunctionInMap,
                    format!(
                        "Maps cannot contain function references. '{}' is a function — store data only",
                        name
                    ),
                ));
            }
        Ok(())
    }

    fn on_list_element(&mut self, span: Span, value: &Expr) -> Result<(), Self::Err> {
        if matches!(value.kind, ExprKind::Lambda(..)) {
            return Err(sem_err(
                span,
                SemanticErrorCode::FunctionInList,
                "Lists cannot contain lambdas. Store data only — use top-level fn declarations for behavior".to_string(),
            ));
        }
        if let ExprKind::Ident(name) = &value.kind
            && self.fn_indices.contains_key(name.as_str()) {
                return Err(sem_err(
                    span,
                    SemanticErrorCode::FunctionInList,
                    format!(
                        "Lists cannot contain function references. '{}' is a function — store data only",
                        name
                    ),
                ));
            }
        Ok(())
    }

    fn on_struct_init_field(
        &mut self,
        span: Span,
        field: &str,
        value: &Expr,
    ) -> Result<(), Self::Err> {
        if matches!(value.kind, ExprKind::Lambda(..)) {
            return Err(sem_err(
                span,
                SemanticErrorCode::FunctionInStruct,
                format!(
                    "Struct field '{}' cannot contain a lambda. Structs are pure data — declare methods outside with receiver syntax",
                    field
                ),
            ));
        }
        if let ExprKind::Ident(name) = &value.kind
            && self.fn_indices.contains_key(name.as_str()) {
                return Err(sem_err(
                    span,
                    SemanticErrorCode::FunctionInStruct,
                    format!(
                        "Struct field '{}' cannot contain function reference '{}'. Structs are pure data",
                        field, name
                    ),
                ));
            }
        Ok(())
    }

    fn on_let_init(&mut self, span: Span, name: &str, init: &Expr) -> Result<(), Self::Err> {
        if matches!(init.kind, ExprKind::Lambda(..)) {
            return Err(sem_err(
                span,
                SemanticErrorCode::FunctionAsLetBinding,
                format!(
                    "Cannot store a lambda in variable '{}'. Extract to a top-level fn declaration",
                    name
                ),
            ));
        }
        if let ExprKind::Ident(ref fn_name) = init.kind
            && self.fn_indices.contains_key(fn_name.as_str()) {
                return Err(sem_err(
                    span,
                    SemanticErrorCode::FunctionAsLetBinding,
                    format!(
                        "Cannot store function '{}' in variable '{}'. Functions are not first-class values — call them directly",
                        fn_name, name
                    ),
                ));
            }
        // Assigning a `parallel(src){…}` stream that never emits → the binding is
        // always empty. The body must `emit` for the result to carry data.
        if let ExprKind::ParallelStream { body, .. } = &init.kind
            && !crate::ast::block_emits(body)
        {
            return Err(sem_err(
                span,
                SemanticErrorCode::InvalidParallelStream,
                format!(
                    "'{}' is assigned a parallel stream whose body never emits — it would always be empty. Add `emit value` in the body, or drop the assignment if it's for side-effects only.",
                    name
                ),
            ));
        }
        Ok(())
    }

    /// Phase 6.3a: track `let x: T = …` where `T` is a declared `type T { … }`.
    /// Records the binding so `on_member_access` can resolve `x.field` to a
    /// slot index in `T`'s declared field order — the JIT then lowers the
    /// access to a direct positional read on the typed map.
    ///
    /// Only `TypeAnnotation::Type(name)` registers here. `TypeAnnotation::Struct`
    /// is a sealed slot heap and already covered by `typed_bindings` via
    /// `register_typed_struct_params`. Other annotations (primitive types,
    /// `List`, `Map`, `Any`, …) carry no slot layout — left alone.
    fn on_let_init_with_type(
        &mut self,
        _span: Span,
        name: &str,
        type_ann: Option<&TypeAnnotation>,
        _init: &Expr,
    ) -> Result<(), Self::Err> {
        let Some(TypeAnnotation::Type(type_name)) = type_ann else {
            return Ok(());
        };
        if self.type_field_order.contains_key(type_name) {
            self.typed_type_bindings
                .insert(name.to_string(), type_name.clone());
        }
        Ok(())
    }

    fn on_expr_stmt(&mut self, expr: &Expr) -> Result<(), Self::Err> {
        // A `parallel(src){…}` used as a bare statement discards its result. If
        // the body `emit`s, the collected values are thrown away — almost always
        // a mistake. Assign it (`let out = parallel(...)`) or drop the emit.
        //
        // Exception: a body whose every emit is the literal `emit null` is the
        // "await-discard" pattern — wait for all workers without allocating a
        // result list. The runtime recognises the same predicate and skips
        // per-worker collection.
        if let ExprKind::ParallelStream { body, .. } = &expr.kind
            && crate::ast::block_emits(body)
            && !crate::ast::block_only_emits_literal_null(body)
        {
            return Err(sem_err(
                expr.span,
                SemanticErrorCode::InvalidParallelStream,
                "parallel stream emits values but its result is discarded. Assign it (`let out = parallel(...)`), remove the `emit` to run fire-and-forget, or use `emit null` (literal) to await all workers without allocating a result list.".to_string(),
            ));
        }
        Ok(())
    }

    fn on_field_assign(
        &mut self,
        id: ExprId,
        span: Span,
        obj: &Expr,
        field: &str,
    ) -> Result<(), Self::Err> {
        if !self.state_vars.is_empty() && Self::expr_is_state_root(obj) {
            return Err(sem_err(
                span,
                SemanticErrorCode::ImmutableState,
                format!(
                    "Cannot assign to 'state.{field}': state is immutable. Use a thread-safe type (Store) for mutable shared data"
                ),
            ));
        }
        // Sealing: a write through a *direct* ident receiver of known struct type
        // can only target a declared field — assigning an unknown field would add
        // one, which sealed structs forbid (it would also force a Slots→Map
        // promotion at runtime). Direct-ident only (see `on_member_access`).
        if let ExprKind::Ident(name) = &obj.kind
            && let Some(type_name) = self.typed_bindings.get(name).cloned()
            && self.struct_field_order.contains_key(&type_name)
        {
            if self.annotate_field_slot(id, &type_name, field) {
                // declared field → slot recorded; fall through to mutation tracking
            } else {
                let available = self.struct_field_order[&type_name].join(", ");
                return Err(sem_err(
                    span,
                    SemanticErrorCode::UndefinedTypeMember,
                    format!(
                        "Struct '{}' has no field '{}' — structs are sealed and cannot gain fields. Available fields: {}",
                        type_name, field, available
                    ),
                ));
            }
        }
        // Detect methods that mutate their receiver
        if let Some((ref receiver, ref method_name)) = self.current_method_receiver
            && Self::expr_root_name(obj) == Some(receiver.as_str()) {
                self.mutating_method_names.insert(method_name.clone());
            }
        Ok(())
    }

    fn on_struct_init(
        &mut self,
        _id: ExprId,
        span: Span,
        name: &str,
        fields: &[(String, Expr)],
    ) -> Result<(), Self::Err> {
        // Only declared structs are sealed. Events use StructInit syntax too but
        // keep their existing (tolerant) behavior; unknown names error elsewhere.
        let Some(declared) = self.struct_field_order.get(name).cloned() else {
            return Ok(());
        };
        let layout_id = self.struct_layout_ids[name];

        // No unknown fields (sealing), and record each field's slot (Move 1).
        for (fname, fexpr) in fields {
            match declared.iter().position(|d| d == fname) {
                Some(slot) => {
                    self.field_slots.insert(
                        fexpr.id,
                        FieldSlot {
                            layout_id,
                            slot: slot as u32,
                        },
                    );
                }
                None => {
                    return Err(sem_err(
                        span,
                        SemanticErrorCode::UndefinedTypeMember,
                        format!(
                            "Struct '{}' has no field '{}' — structs are sealed. Available fields: {}",
                            name,
                            fname,
                            declared.join(", ")
                        ),
                    ));
                }
            }
        }

        // Every declared field must be provided (sealing).
        for d in &declared {
            if !fields.iter().any(|(fname, _)| fname == d) {
                return Err(sem_err(
                    span,
                    SemanticErrorCode::MissingStructField,
                    format!("Missing field '{}' in struct '{}' initialization", d, name),
                ));
            }
        }
        Ok(())
    }

    fn on_index_assign(&mut self, span: Span, obj: &Expr) -> Result<(), Self::Err> {
        if !self.state_vars.is_empty() && Self::expr_is_state_root(obj) {
            return Err(sem_err(
                span,
                SemanticErrorCode::ImmutableState,
                "Cannot index-assign into state: state is immutable. Use a thread-safe type (Store) for mutable shared data".to_string(),
            ));
        }
        // Detect methods that mutate their receiver via index assign
        if let Some((ref receiver, ref method_name)) = self.current_method_receiver
            && Self::expr_root_name(obj) == Some(receiver.as_str()) {
                self.mutating_method_names.insert(method_name.clone());
            }
        Ok(())
    }

    fn on_method_call(&mut self, span: Span, obj: &Expr, method: &str) -> Result<(), Self::Err> {
        // Rule B: no I/O method calls inside store bodies
        if self.in_store {
            const FORBIDDEN_METHODS: &[&str] = &["query", "execute", "run"];
            if let Some(root) = Self::expr_root_name(obj)
                && root == "db" && FORBIDDEN_METHODS.contains(&method) {
                    return Err(sem_err(
                        span,
                        SemanticErrorCode::StoreRuleViolation,
                        format!(
                            "'db.{}()' is forbidden inside a store (Rule B: no I/O in store bodies)",
                            method
                        ),
                    ));
                }
        }

        // Extra method names that look like mutations from the user's perspective,
        // even if the runtime implements them as read-only (returning new values).
        // These are blocked on state vars as a safety policy.
        const BLOCKED_ON_STATE: &[&str] = &[
            "pop", "shift", "unshift", "splice", "reverse", "sort", "clear",
        ];

        if !self.state_vars.is_empty()
            && Self::expr_is_state_root(obj)
            && (crate::builtins_meta::is_any_mutating(method)
                || BLOCKED_ON_STATE.contains(&method)
                || self.mutating_method_names.contains(method))
        {
            return Err(sem_err(
                span,
                SemanticErrorCode::ImmutableState,
                format!("Cannot call '.{method}()' on state: state is immutable"),
            ));
        }

        // Detect methods that mutate their receiver via nested builtin calls.
        // e.g. `self.items.push(x)` inside a method body → method is mutating.
        if let Some((ref receiver, ref method_name)) = self.current_method_receiver
            && (crate::builtins_meta::is_any_mutating(method) || BLOCKED_ON_STATE.contains(&method))
                && Self::expr_root_name(obj) == Some(receiver.as_str())
            {
                self.mutating_method_names.insert(method_name.clone());
            }

        Ok(())
    }

    fn on_member_access(
        &mut self,
        id: ExprId,
        span: Span,
        obj: &Expr,
        field: &str,
    ) -> Result<(), Self::Err> {
        // Sealed-struct field read: a *direct* ident receiver of known struct
        // type. Direct-ident only, because `expr_root_name` digs through nested
        // access (`self.items.push` → root `self`) and would mis-resolve `push`
        // against the root's layout. Reads only annotate the slot when `field`
        // is a real field — they never error, since `self.foo()` method/builtin
        // calls reach this same node and a read cannot add a field anyway.
        if let ExprKind::Ident(name) = &obj.kind
            && let Some(type_name) = self.typed_bindings.get(name).cloned()
            && self.struct_field_order.contains_key(&type_name)
        {
            self.annotate_field_slot(id, &type_name, field);
            return Ok(());
        }

        // Phase 6.3a: typed-map field access (`x.field` where `x` is a
        // `let x: T = …` and `T` is a declared `type T { … }`). Records
        // the field's position in `T`'s declared order; the JIT then
        // lowers the access to a positional read on the `RyoMap::Small`
        // entries that the typed decoder produces in matching order.
        //
        // Unlike struct slots, this never errors on an unknown field —
        // the existing `type_fields` check at line ~3162 already enforces
        // membership. We just record the slot when it's known.
        if let ExprKind::Ident(name) = &obj.kind
            && let Some(type_name) = self.typed_type_bindings.get(name).cloned()
            && let Some(fields) = self.type_field_order.get(&type_name)
            && let Some(slot_idx) = fields.iter().position(|f| f == field)
        {
            self.typed_map_field_slots
                .insert(id, (Arc::from(type_name.as_str()), slot_idx as u32));
            // Fall through to the type_fields membership check below.
        }

        // Check if the object is a typed binding (e.g., body with body: CreateTodo)
        if let Some(root) = Self::expr_root_name(obj)
            && let Some(type_name) = self.typed_bindings.get(root)
                && let Some(fields) = self.type_fields.get(type_name)
                    && !fields.contains(field) {
                        let available: Vec<&String> = fields.iter().collect();
                        return Err(sem_err(
                            span,
                            SemanticErrorCode::UndefinedTypeMember,
                            format!(
                                "Type '{}' has no field '{}'. Available fields: {}",
                                type_name,
                                field,
                                available
                                    .iter()
                                    .map(|f| f.as_str())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ),
                        ));
                    }
        Ok(())
    }

    fn on_route_start(&mut self, r: &RouteDecl) -> Result<(), Self::Err> {
        self.in_route = true;
        self.in_sse_route = r.sse;
        self.route_has_explicit_params = !r.handler.params.is_empty();
        self.current_route_uses_state = false;
        self.route_injected_vars.clear();
        self.typed_bindings.clear();
        self.typed_type_bindings.clear();

        // Semantic error: body injection is not valid on GET routes
        if r.body_type.is_some() && r.method == HttpMethod::Get {
            return Err(sem_err(
                r.span,
                SemanticErrorCode::InvalidBodyOnGet,
                "Cannot inject 'body' on a GET route",
            ));
        }

        // `body` is ambient ONLY when a typed `body: TypeName` annotation is present.
        // Without the annotation, routes must use `(req)` param and access `req.body`.
        if r.body_type.is_some() {
            self.route_injected_vars.insert("body".to_string());
        }
        // Track typed body/headers/cookies bindings for member validation
        if let Some(ref type_name) = r.body_type {
            self.typed_bindings
                .insert("body".to_string(), type_name.clone());
        }
        if let Some(ref type_name) = r.headers_type {
            self.route_injected_vars.insert("headers".to_string());
            self.typed_bindings
                .insert("headers".to_string(), type_name.clone());
        }
        if let Some(ref type_name) = r.cookies_type {
            self.route_injected_vars.insert("cookies".to_string());
            self.typed_bindings
                .insert("cookies".to_string(), type_name.clone());
        }
        if r.events_type.is_some() {
            self.route_injected_vars.insert("events".to_string());
        }
        for name in &r.query_params {
            self.route_injected_vars.insert(name.clone());
        }

        // Inject provider bindings for routes that use providers
        for prov_ref in &r.providers {
            self.route_injected_vars.insert(prov_ref.binding.clone());
        }
        Ok(())
    }

    fn on_route_end(&mut self, r: &mut RouteDecl) -> Result<(), Self::Err> {
        // Propagate state usage from providers/middleware to the route
        for prov_ref in &r.providers {
            if self.providers_use_state.contains(&prov_ref.provider) {
                self.current_route_uses_state = true;
                break;
            }
        }

        // Resolve middleware chain: inherited - without + with
        let mut chain: Vec<crate::ast::MiddlewareRef> = r
            .inherited_mw
            .iter()
            .filter(|mw| !r.without_mw.contains(&mw.name))
            .cloned()
            .collect();
        chain.extend(r.with_mw.iter().cloned());

        // Also check if any middleware in the resolved chain uses state
        if !self.current_route_uses_state {
            for mw_ref in &chain {
                if self.mw_use_state.contains(&mw_ref.name) {
                    self.current_route_uses_state = true;
                    break;
                }
            }
        }

        r.middleware_chain = chain;
        r.uses_state = self.current_route_uses_state;
        // Conservative static-metadata formula: if any of these are true, the
        // route handler (or its middleware/providers) may read the request body.
        // When false, handle_fast skips Limited::new(...).collect() entirely.
        r.uses_body = r.body_type.is_some()
            || !r.handler.params.is_empty()
            || !r.middleware_chain.is_empty()
            || r.upload_config.is_some()
            || !r.providers.is_empty();
        // `req` map is needed only when the handler accepts `(req)`, or
        // middleware / providers are present (they always receive `req`).
        r.uses_req = !r.handler.params.is_empty()
            || !r.middleware_chain.is_empty()
            || !r.providers.is_empty();
        // Query string parsing is needed for named ?param bindings or req map.
        r.uses_query = !r.query_params.is_empty() || r.uses_req;
        // Header/cookie iteration is needed for typed injections or req map.
        r.uses_headers = r.headers_type.is_some() || r.uses_req;
        r.uses_cookies = r.cookies_type.is_some() || r.uses_req;

        self.in_route = false;
        self.in_sse_route = false;
        self.route_has_explicit_params = false;
        self.current_route_uses_state = false;
        self.route_injected_vars.clear();
        self.typed_bindings.clear();
        self.typed_type_bindings.clear();
        Ok(())
    }

    fn on_ws_route_start(&mut self, ws: &WsRouteDecl) -> Result<(), Self::Err> {
        self.in_route = true;
        self.current_route_uses_state = false;
        self.route_injected_vars.clear();
        // Inject ctx param, socket, path params, query params as known names
        if let Some(ref ctx) = ws.ctx_param {
            self.route_injected_vars.insert(ctx.clone());
        }
        // Common implicit names available in ws handlers
        self.route_injected_vars.insert("socket".to_string());
        for name in &ws.path_params {
            self.route_injected_vars.insert(name.clone());
        }
        for name in &ws.query_params {
            self.route_injected_vars.insert(name.clone());
        }
        Ok(())
    }

    fn on_ws_route_end(&mut self, ws: &mut WsRouteDecl) -> Result<(), Self::Err> {
        ws.uses_state = self.current_route_uses_state;
        self.in_route = false;
        self.current_route_uses_state = false;
        self.route_injected_vars.clear();
        Ok(())
    }

    fn on_ws_handler_start(&mut self, span: Span, param: Option<&str>) -> Result<(), Self::Err> {
        self.in_function = true;
        self.next_slot = 0;
        self.begin_scope();
        if let Some(p) = param {
            self.alloc_local(span, p)?;
        }
        Ok(())
    }

    fn on_ws_handler_end(&mut self, local_count: &mut u16) -> Result<(), Self::Err> {
        *local_count = self.next_slot;
        self.end_scope();
        self.in_function = false;
        Ok(())
    }

    fn on_ws_upgrade_start(&mut self) -> Result<(), Self::Err> {
        self.in_function = true;
        self.next_slot = 0;
        self.begin_scope();
        // Make 'reject' and 'protocol' known as builtins — they're handled at runtime
        Ok(())
    }

    fn on_ws_upgrade_end(&mut self, local_count: &mut u16) -> Result<(), Self::Err> {
        *local_count = self.next_slot;
        self.end_scope();
        self.in_function = false;
        Ok(())
    }

    // ── Lifecycle handlers ────────────────────────────────────────
    fn on_lifecycle_handler_start(&mut self, handler: &LifecycleHandler) -> Result<(), Self::Err> {
        self.in_function = true;
        self.next_slot = 0;
        self.begin_scope();
        if let Some(ref p) = handler.param {
            self.alloc_local(handler.span, p)?;
        }
        Ok(())
    }

    fn on_lifecycle_handler_end(
        &mut self,
        handler: &mut LifecycleHandler,
    ) -> Result<(), Self::Err> {
        handler.local_count = self.next_slot;
        self.end_scope();
        self.in_function = false;
        Ok(())
    }

    // ── Resource blocks ───────────────────────────────────────────
    fn on_resource_start_start(&mut self, res: &ResourceDecl) -> Result<(), Self::Err> {
        self.resource_names.insert(res.name.clone());
        self.in_function = true;
        self.next_slot = 0;
        self.begin_scope();
        Ok(())
    }

    fn on_resource_start_end(&mut self, res: &mut ResourceDecl) -> Result<(), Self::Err> {
        res.start_local_count = self.next_slot;
        self.end_scope();
        self.in_function = false;
        Ok(())
    }

    fn on_resource_stop_start(&mut self, stop: &ResourceStopBlock) -> Result<(), Self::Err> {
        self.in_function = true;
        self.next_slot = 0;
        self.begin_scope();
        self.alloc_local(stop.body.span, &stop.param)?;
        Ok(())
    }

    fn on_resource_stop_end(&mut self, stop: &mut ResourceStopBlock) -> Result<(), Self::Err> {
        stop.local_count = self.next_slot;
        self.end_scope();
        self.in_function = false;
        Ok(())
    }

    fn on_lambda_start(&mut self, params: &[String]) -> Result<(), Self::Err> {
        self.begin_scope();
        // Insert lambda params with sentinel slot u16::MAX
        // so on_ident knows they exist but won't assign VarRef::Local
        if let Some(scope) = self.scopes.last_mut() {
            for p in params {
                scope.insert(p.to_string(), u16::MAX);
            }
        }
        Ok(())
    }

    fn on_lambda_end(&mut self) -> Result<(), Self::Err> {
        self.end_scope();
        Ok(())
    }

    fn on_parallel_start(&mut self, tasks: &[ParallelTask]) -> Result<(), Self::Err> {
        // Collect all JoinValue target names so on_ident can detect
        // illegal reads of sibling-defined variables.
        self.parallel_sibling_defs.clear();
        for task in tasks {
            if let Some(name) = &task.target {
                if let Some(_prev_span) = self.parallel_sibling_defs.get(name) {
                    return Err(sem_err(
                        task.span,
                        SemanticErrorCode::DuplicateVariable,
                        format!("Duplicate assignment to '{}' inside parallel block", name),
                    ));
                }
                self.parallel_sibling_defs.insert(name.clone(), task.span);
            }
        }
        Ok(())
    }

    fn on_parallel_end(&mut self) -> Result<(), Self::Err> {
        self.parallel_sibling_defs.clear();
        Ok(())
    }

    fn on_parallel_stream_start(&mut self) -> Result<(), Self::Err> {
        self.in_parallel_stream += 1;
        Ok(())
    }

    fn on_parallel_stream_end(&mut self) -> Result<(), Self::Err> {
        self.in_parallel_stream = self.in_parallel_stream.saturating_sub(1);
        Ok(())
    }

    // ── Store callbacks ───────────────────────────────────────────
    fn on_store_decl(&mut self, s: &StoreDecl) -> Result<(), Self::Err> {
        self.current_store_name = Some(s.name.clone());
        self.current_store_state_vars = s.state_vars.iter().map(|sv| sv.name.clone()).collect();
        Ok(())
    }

    fn on_store_fn_start(&mut self, span: Span, params: &[Param]) -> Result<(), Self::Err> {
        self.in_function = true;
        self.in_store = true;
        self.next_slot = 0;
        self.begin_scope();

        // Inject store state vars as sentinel locals (u16::MAX) so on_ident
        // recognises them without assigning VarRef::Local — they'll be resolved
        // from the store's state map at runtime.
        if let Some(scope) = self.scopes.last_mut() {
            for sv_name in &self.current_store_state_vars {
                scope.insert(sv_name.clone(), u16::MAX);
            }
        }

        for p in params {
            self.alloc_local(span, &p.name)?;
        }
        Ok(())
    }

    fn on_store_fn_end(&mut self, local_count: &mut u16) -> Result<(), Self::Err> {
        *local_count = self.next_slot;
        self.end_scope();
        self.in_function = false;
        self.in_store = false;
        Ok(())
    }

    fn on_emit_stmt(&mut self, span: Span, is_event_emit: bool) -> Result<(), Self::Err> {
        // `emit value` (stream emission) in a regular non-SSE route is likely a mistake,
        // UNLESS it's inside a `parallel(source) { ... }` body — there `emit` is the
        // canonical way to yield values from a parallel stream back to the results list.
        if !is_event_emit && self.in_route && !self.in_sse_route && self.in_parallel_stream == 0 {
            let msg = "'emit value' in a non-SSE route".to_string();
            let hint = "For SSE streaming, use `get sse \"/path\" { emit value }`. \
                 For domain events, use `emit EventType { field: value }`."
                .to_string();
            self.warnings.push(format!(
                "warning at {}:{}: {msg}. {hint}",
                span.start, span.end
            ));
            self.diagnostics.push(Diagnostic {
                code: DiagnosticCode::SoftChange,
                span,
                message: msg,
                hint: Some(hint),
            });
        }
        Ok(())
    }
}
