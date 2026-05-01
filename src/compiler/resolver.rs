use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::compiler::ast::*;
use crate::compiler::interpreter::{AstPass, run_pass};
use crate::compiler::stability::{Diagnostic, DiagnosticCode};
use crate::core::error::{SemanticError, SemanticErrorCode};
use crate::core::span::Span;
use crate::runtime::exec::VarRef;

fn sem_err(span: Span, code: SemanticErrorCode, message: impl Into<String>) -> SemanticError {
    SemanticError {
        span,
        code,
        message: message.into(),
    }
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
    /// Variable name → type name for typed bindings (e.g., `body` → `"CreateTodo"`).
    typed_bindings: HashMap<String, String>,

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
    /// True when the current route handler has at least one explicit param (e.g. `(req)`).
    route_has_explicit_params: bool,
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
            typed_bindings: HashMap::new(),
            warnings: Vec::new(),
            diagnostics: Vec::new(),
            in_sse_route: false,
            route_has_explicit_params: false,
        }
    }

    pub fn resolve(&mut self, program: &mut Program) -> Result<(), SemanticError> {
        self.check_interface_compliance(program)?;
        run_pass(program, self)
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
                        let params: Vec<crate::compiler::ast::Param> = m
                            .params
                            .iter()
                            .map(|p| crate::compiler::ast::Param::untyped(p.clone()))
                            .collect();
                        injected.push(MethodDecl {
                            span: iface.span,
                            receiver_name: "self".to_string(),
                            receiver_type: s.name.clone(),
                            name: m.name.clone(),
                            params,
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
        // Register struct names
        for s in &p.structs {
            self.struct_names.insert(s.name.clone());
            // Track ORM model names so `User.find(...)` etc. are recognised.
            if s.model.is_some() {
                self.model_names.insert(s.name.clone());
            }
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

        // Register type fields for member validation
        for t in &p.types {
            let fields: HashSet<String> = t.fields.iter().map(|f| f.name.clone()).collect();
            self.type_fields.insert(t.name.clone(), fields);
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
        self.begin_scope();

        for p in &f.params {
            self.alloc_local(f.span, &p.name)?;
        }
        Ok(())
    }

    fn on_fn_decl_end(&mut self, f: &mut FnDecl) -> Result<(), Self::Err> {
        f.local_count = self.next_slot;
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

    fn on_middleware_decl_start(
        &mut self,
        _mw: &mut crate::compiler::ast::MiddlewareDeclTop,
    ) -> Result<(), Self::Err> {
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
        mw: &mut crate::compiler::ast::MiddlewareDeclTop,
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

    fn on_provider_decl_start(
        &mut self,
        _prov: &mut crate::compiler::ast::ProviderDecl,
    ) -> Result<(), Self::Err> {
        self.in_function = true;
        self.next_slot = 0;
        self.begin_scope();
        // `req` is injected as `let req = null` in the body.
        Ok(())
    }

    fn on_provider_decl_end(
        &mut self,
        prov: &mut crate::compiler::ast::ProviderDecl,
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

    fn on_event_handler_end(
        &mut self,
        _span: Span,
        local_count: &mut u16,
    ) -> Result<(), Self::Err> {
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

    fn on_block_start(&mut self, _b: &Block) -> Result<(), Self::Err> {
        self.begin_scope();
        Ok(())
    }

    fn on_block_end(&mut self, _b: &Block) -> Result<(), Self::Err> {
        self.end_scope();
        Ok(())
    }

    fn on_let_decl(
        &mut self,
        id: ExprId,
        span: Span,
        name: &str,
        _mutable: bool,
    ) -> Result<(), Self::Err> {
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
        if crate::runtime::builtins::is_reserved_builtin(name) || self.fn_indices.contains_key(name)
        {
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
            format!("Assignment to undefined variable '{name}'"),
        ))

        // If you DO want implicit globals, replace the Err(...) with:
        // self.resolutions.insert(id, VarRef::Global);
        // Ok(())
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
            let hint = "Add `import sh from \"std/sh\"` to make shell access explicit."
                .to_string();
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
            || crate::runtime::builtins::is_builtin(name)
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

    fn on_map_entry(&mut self, span: Span, _key: &MapKey, value: &Expr) -> Result<(), Self::Err> {
        if matches!(value.kind, ExprKind::Lambda(..)) {
            return Err(sem_err(
                span,
                SemanticErrorCode::FunctionInMap,
                "Maps cannot contain functions or lambdas. Store data only — use top-level fn declarations for behavior".to_string(),
            ));
        }
        if let ExprKind::Ident(name) = &value.kind {
            if self.fn_indices.contains_key(name.as_str()) {
                return Err(sem_err(
                    span,
                    SemanticErrorCode::FunctionInMap,
                    format!(
                        "Maps cannot contain function references. '{}' is a function — store data only",
                        name
                    ),
                ));
            }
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
        if let ExprKind::Ident(name) = &value.kind {
            if self.fn_indices.contains_key(name.as_str()) {
                return Err(sem_err(
                    span,
                    SemanticErrorCode::FunctionInList,
                    format!(
                        "Lists cannot contain function references. '{}' is a function — store data only",
                        name
                    ),
                ));
            }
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
        if let ExprKind::Ident(name) = &value.kind {
            if self.fn_indices.contains_key(name.as_str()) {
                return Err(sem_err(
                    span,
                    SemanticErrorCode::FunctionInStruct,
                    format!(
                        "Struct field '{}' cannot contain function reference '{}'. Structs are pure data",
                        field, name
                    ),
                ));
            }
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
        if let ExprKind::Ident(ref fn_name) = init.kind {
            if self.fn_indices.contains_key(fn_name.as_str()) {
                return Err(sem_err(
                    span,
                    SemanticErrorCode::FunctionAsLetBinding,
                    format!(
                        "Cannot store function '{}' in variable '{}'. Functions are not first-class values — call them directly",
                        fn_name, name
                    ),
                ));
            }
        }
        Ok(())
    }

    fn on_field_assign(&mut self, span: Span, obj: &Expr, field: &str) -> Result<(), Self::Err> {
        if !self.state_vars.is_empty() && Self::expr_is_state_root(obj) {
            return Err(sem_err(
                span,
                SemanticErrorCode::ImmutableState,
                format!(
                    "Cannot assign to 'state.{field}': state is immutable. Use a thread-safe type (Store) for mutable shared data"
                ),
            ));
        }
        // Detect methods that mutate their receiver
        if let Some((ref receiver, ref method_name)) = self.current_method_receiver {
            if Self::expr_root_name(obj) == Some(receiver.as_str()) {
                self.mutating_method_names.insert(method_name.clone());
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
        if let Some((ref receiver, ref method_name)) = self.current_method_receiver {
            if Self::expr_root_name(obj) == Some(receiver.as_str()) {
                self.mutating_method_names.insert(method_name.clone());
            }
        }
        Ok(())
    }

    fn on_method_call(&mut self, span: Span, obj: &Expr, method: &str) -> Result<(), Self::Err> {
        // Rule B: no I/O method calls inside store bodies
        if self.in_store {
            const FORBIDDEN_METHODS: &[&str] = &["query", "execute", "run"];
            if let Some(root) = Self::expr_root_name(obj) {
                if root == "db" && FORBIDDEN_METHODS.contains(&method) {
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
        }

        // Extra method names that look like mutations from the user's perspective,
        // even if the runtime implements them as read-only (returning new values).
        // These are blocked on state vars as a safety policy.
        const BLOCKED_ON_STATE: &[&str] = &[
            "pop", "shift", "unshift", "splice", "reverse", "sort", "clear",
        ];

        if !self.state_vars.is_empty()
            && Self::expr_is_state_root(obj)
            && (crate::runtime::method::is_any_mutating(method)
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
        if let Some((ref receiver, ref method_name)) = self.current_method_receiver {
            if (crate::runtime::method::is_any_mutating(method)
                || BLOCKED_ON_STATE.contains(&method))
                && Self::expr_root_name(obj) == Some(receiver.as_str())
            {
                self.mutating_method_names.insert(method_name.clone());
            }
        }

        Ok(())
    }

    fn on_member_access(&mut self, span: Span, obj: &Expr, field: &str) -> Result<(), Self::Err> {
        // Check if the object is a typed binding (e.g., body with body: CreateTodo)
        if let Some(root) = Self::expr_root_name(obj) {
            if let Some(type_name) = self.typed_bindings.get(root) {
                if let Some(fields) = self.type_fields.get(type_name) {
                    if !fields.contains(field) {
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
                }
            }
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
        let mut chain: Vec<crate::compiler::ast::MiddlewareRef> = r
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

        self.in_route = false;
        self.in_sse_route = false;
        self.route_has_explicit_params = false;
        self.current_route_uses_state = false;
        self.route_injected_vars.clear();
        self.typed_bindings.clear();
        Ok(())
    }

    fn on_ws_route_start(&mut self, ws: &WsRouteDecl) -> Result<(), Self::Err> {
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

    fn on_ws_route_end(&mut self, _ws: &WsRouteDecl) -> Result<(), Self::Err> {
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

    fn on_ws_handler_end(&mut self, _span: Span, local_count: &mut u16) -> Result<(), Self::Err> {
        *local_count = self.next_slot;
        self.end_scope();
        self.in_function = false;
        Ok(())
    }

    fn on_ws_upgrade_start(&mut self, span: Span) -> Result<(), Self::Err> {
        self.in_function = true;
        self.next_slot = 0;
        self.begin_scope();
        // Make 'reject' and 'protocol' known as builtins — they're handled at runtime
        let _ = span;
        Ok(())
    }

    fn on_ws_upgrade_end(&mut self, _span: Span, local_count: &mut u16) -> Result<(), Self::Err> {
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

    fn on_resource_stop_start(
        &mut self,
        _res_name: &str,
        stop: &ResourceStopBlock,
    ) -> Result<(), Self::Err> {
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

    fn on_lambda_start(&mut self, _span: Span, params: &[String]) -> Result<(), Self::Err> {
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

    fn on_lambda_end(&mut self, _span: Span) -> Result<(), Self::Err> {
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

    fn on_parallel_end(&mut self, _tasks: &[ParallelTask]) -> Result<(), Self::Err> {
        self.parallel_sibling_defs.clear();
        Ok(())
    }

    // ── Store callbacks ───────────────────────────────────────────
    fn on_store_decl(&mut self, s: &StoreDecl) -> Result<(), Self::Err> {
        self.current_store_name = Some(s.name.clone());
        self.current_store_state_vars = s.state_vars.iter().map(|sv| sv.name.clone()).collect();
        Ok(())
    }

    fn on_store_fn_start(
        &mut self,
        span: Span,
        _name: &str,
        params: &[Param],
        _is_action: bool,
    ) -> Result<(), Self::Err> {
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

    fn on_store_fn_end(&mut self, _span: Span, local_count: &mut u16) -> Result<(), Self::Err> {
        *local_count = self.next_slot;
        self.end_scope();
        self.in_function = false;
        self.in_store = false;
        Ok(())
    }

    fn on_emit_stmt(&mut self, span: Span, is_event_emit: bool) -> Result<(), Self::Err> {
        // `emit value` (stream emission) in a regular non-SSE route is likely a mistake.
        // Emit a non-breaking warning: the user may be dispatching a struct value.
        // To make this an error when the feature matures, return Err(EmitOutsideSse).
        if !is_event_emit && self.in_route && !self.in_sse_route {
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
