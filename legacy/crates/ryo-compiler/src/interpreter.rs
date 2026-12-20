use crate::ast::*;
use ryo_core::span::Span;
pub trait AstPass {
    type Err;

    // lifecycle
    fn on_program_start(&mut self, _p: &Program) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_program_end(&mut self) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_server_start(&mut self) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_server_end(&mut self) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_state_var(&mut self, _name: &str) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_route_start(&mut self, _r: &RouteDecl) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_route_end(&mut self, _r: &mut RouteDecl) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_ws_route_start(&mut self, _r: &WsRouteDecl) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_ws_route_end(&mut self, _r: &mut WsRouteDecl) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_ws_handler_start(&mut self, _span: Span, _param: Option<&str>) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_ws_handler_end(&mut self, _local_count: &mut u16) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_ws_upgrade_start(&mut self) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_ws_upgrade_end(&mut self, _local_count: &mut u16) -> Result<(), Self::Err> {
        Ok(())
    }

    // Lifecycle events & resources
    fn on_lifecycle_handler_start(&mut self, _handler: &LifecycleHandler) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_lifecycle_handler_end(
        &mut self,
        _handler: &mut LifecycleHandler,
    ) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_resource_start_start(&mut self, _res: &ResourceDecl) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_resource_start_end(&mut self, _res: &mut ResourceDecl) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_resource_stop_start(&mut self, _stop: &ResourceStopBlock) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_resource_stop_end(&mut self, _stop: &mut ResourceStopBlock) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_fn_decl_start(&mut self, _f: &mut FnDecl) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_fn_decl_end(&mut self, _f: &mut FnDecl) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_struct_decl(&mut self) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_type_decl(&mut self) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_event_decl(&mut self) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_event_handler_start(&mut self, _span: Span, _param: &str) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_event_handler_end(&mut self, _local_count: &mut u16) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_method_decl_start(&mut self, _m: &mut MethodDecl) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_method_decl_end(&mut self, _m: &mut MethodDecl) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_test_decl_start(&mut self, _t: &mut TestDecl) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_test_decl_end(&mut self, _t: &mut TestDecl) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_fixture_decl_start(&mut self, _f: &mut FixtureDecl) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_fixture_decl_end(&mut self, _f: &mut FixtureDecl) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_middleware_decl_start(&mut self) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_middleware_decl_end(&mut self, _m: &mut MiddlewareDeclTop) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_provider_decl_start(&mut self) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_provider_decl_end(&mut self, _p: &mut ProviderDecl) -> Result<(), Self::Err> {
        Ok(())
    }

    /// Fired on a Call expression whose callee is a plain identifier.
    /// `call_id` is the ExprId of the Call node itself.
    fn on_call_ident(&mut self, _call_id: ExprId, _sp: Span, _name: &str) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_fn_start(&mut self, _f: &mut FnExpr) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_fn_end(&mut self, _f: &mut FnExpr) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_block_start(&mut self) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_block_end(&mut self) -> Result<(), Self::Err> {
        Ok(())
    }

    // statements
    fn on_let_decl(
        &mut self,
        _id: ExprId,
        _span: ryo_core::span::Span,
        _name: &str,
    ) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_return_stmt(&mut self, _span: ryo_core::span::Span) -> Result<(), Self::Err> {
        Ok(())
    }

    // expressions (ident usage is the most important for resolver)
    fn on_ident(&mut self, _id: ExprId, _span: Span, _name: &str) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_assign_target(&mut self, _id: ExprId, _sp: Span, _name: &str) -> Result<(), Self::Err> {
        // default: treat as a normal ident (read)
        Ok(())
    }

    /// Fired on a field read `obj.field`. `id` is the ExprId of the Member node
    /// (used to key compile-time slot resolutions).
    fn on_member_access(
        &mut self,
        _id: ExprId,
        _span: Span,
        _obj: &Expr,
        _field: &str,
    ) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_lambda_start(&mut self, _params: &[String]) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_lambda_end(&mut self) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_parallel_start(&mut self, _tasks: &[ParallelTask]) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_parallel_end(&mut self) -> Result<(), Self::Err> {
        Ok(())
    }

    /// Fired when entering the body of a `parallel(source) { param => ... }` expression.
    fn on_parallel_stream_start(&mut self) -> Result<(), Self::Err> {
        Ok(())
    }
    /// Fired when leaving the body of a `parallel(source) { param => ... }` expression.
    fn on_parallel_stream_end(&mut self) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_map_entry(&mut self, _span: Span, _value: &Expr) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_list_element(&mut self, _span: Span, _value: &Expr) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_struct_init_field(
        &mut self,
        _span: Span,
        _field: &str,
        _value: &Expr,
    ) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_let_init(&mut self, _span: Span, _name: &str, _init: &Expr) -> Result<(), Self::Err> {
        Ok(())
    }

    /// Fired for `let x: T = init` (and untyped `let x = init`), in addition
    /// to the simpler `on_let_init`. Carries the optional type annotation,
    /// which lets passes correlate a typed binding with its init expression
    /// (e.g. struct-targeted DB query result decoders). Default no-op so
    /// existing passes are unaffected.
    fn on_let_init_with_type(
        &mut self,
        _span: Span,
        _name: &str,
        _type_ann: Option<&TypeAnnotation>,
        _init: &Expr,
    ) -> Result<(), Self::Err> {
        Ok(())
    }

    /// Fired for a bare expression statement (`Stmt::Expr`) — an expression whose
    /// value is discarded. Lets passes distinguish "result used" (let-init,
    /// return, …) from "result thrown away".
    fn on_expr_stmt(&mut self, _expr: &Expr) -> Result<(), Self::Err> {
        Ok(())
    }
    /// Fired on a field write `obj.field = value`. `id` is the ExprId of the
    /// FieldAssign node (used to key compile-time slot resolutions).
    fn on_field_assign(
        &mut self,
        _id: ExprId,
        _span: Span,
        _obj: &Expr,
        _field: &str,
    ) -> Result<(), Self::Err> {
        Ok(())
    }

    /// Fired once per `StructInit` (`Type { ... }`), before its fields are walked.
    /// `id` is the ExprId of the StructInit node and `fields` the provided
    /// `(name, value)` pairs in source order.
    fn on_struct_init(
        &mut self,
        _id: ExprId,
        _span: Span,
        _name: &str,
        _fields: &[(String, Expr)],
    ) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_index_assign(&mut self, _span: Span, _obj: &Expr) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_method_call(&mut self, _span: Span, _obj: &Expr, _method: &str) -> Result<(), Self::Err> {
        Ok(())
    }

    /// Fired for every `obj.method(args...)` call, including the call's
    /// `ExprId` and the full positional/named argument list. Default no-op.
    /// Used by passes that need to look at args (e.g. the SQL literal
    /// registry in `crate::query_registry`); the simpler `on_method_call`
    /// hook above stays in place for passes that only need obj+method.
    fn on_method_call_args(
        &mut self,
        _call_id: ExprId,
        _span: Span,
        _obj: &Expr,
        _method: &str,
        _args: &[Arg],
    ) -> Result<(), Self::Err> {
        Ok(())
    }

    // ── Store callbacks ───────────────────────────────────────────
    fn on_store_decl(&mut self, _s: &StoreDecl) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_store_fn_start(&mut self, _span: Span, _params: &[Param]) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_store_fn_end(&mut self, _local_count: &mut u16) -> Result<(), Self::Err> {
        Ok(())
    }

    /// Fired for `emit value` (stream/SSE emission, `is_event_emit = false`)
    /// and `emit EventType { }` (domain event dispatch, `is_event_emit = true`).
    fn on_emit_stmt(&mut self, _span: Span, _is_event_emit: bool) -> Result<(), Self::Err> {
        Ok(())
    }
}

pub struct Interpreter<'a, P: AstPass> {
    pass: &'a mut P,
}

impl<'a, P: AstPass> Interpreter<'a, P> {
    pub fn new(pass: &'a mut P) -> Self {
        Self { pass }
    }

    pub fn walk_program(&mut self, p: &mut Program) -> Result<(), P::Err> {
        self.pass.on_program_start(p)?;
        for _ in &p.types {
            self.pass.on_type_decl()?;
        }
        for _ in &p.structs {
            self.pass.on_struct_decl()?;
        }
        for e in &mut p.events {
            self.walk_event_decl(e)?;
        }
        for f in &mut p.functions {
            self.walk_fn_decl(f)?;
        }
        for m in &mut p.methods {
            self.walk_method_decl(m)?;
        }
        for t in &mut p.tests {
            self.walk_test_decl(t)?;
        }
        for f in &mut p.fixtures {
            self.walk_fixture_decl(f)?;
        }
        // Walk client header expressions so the resolver can validate them.
        for c in &p.clients {
            self.walk_expr(&c.base_url)?;
            for (_key, val_expr) in &c.headers {
                self.walk_expr(val_expr)?;
            }
        }
        // Pre-register state variable names so middleware/provider bodies
        // can reference `state` even though the full server block hasn't
        // been walked yet.
        for sv in &p.server.state {
            self.pass.on_state_var(&sv.name)?;
        }
        // Walk top-level middleware declaration bodies
        for mw in &mut p.middleware_decls {
            self.pass.on_middleware_decl_start()?;
            self.walk_block(&mw.body)?;
            self.pass.on_middleware_decl_end(mw)?;
        }
        // Walk top-level provider declaration bodies
        for prov in &mut p.providers {
            self.pass.on_provider_decl_start()?;
            self.walk_block(&prov.body)?;
            self.pass.on_provider_decl_end(prov)?;
        }
        // Walk store declarations
        for store in &mut p.stores {
            self.walk_store_decl(store)?;
        }
        // Walk top-level resource declarations
        for res in &mut p.resources {
            self.pass.on_resource_start_start(res)?;
            self.walk_block(&res.start_body)?;
            self.pass.on_resource_start_end(res)?;
            if let Some(ref mut stop) = res.stop {
                self.pass.on_resource_stop_start(stop)?;
                self.walk_block(&stop.body)?;
                self.pass.on_resource_stop_end(stop)?;
            }
        }
        self.walk_server(&mut p.server)?;
        self.pass.on_program_end()?;
        Ok(())
    }

    fn walk_server(&mut self, s: &mut ServerDecl) -> Result<(), P::Err> {
        self.pass.on_server_start()?;
        // Walk state variable init expressions, then register each name
        for sv in &s.state {
            self.walk_expr(&sv.init)?;
            self.pass.on_state_var(&sv.name)?;
        }
        for r in &mut s.routes {
            self.walk_route(r)?;
        }
        for ws in &mut s.ws_routes {
            self.walk_ws_route(ws)?;
        }
        // Walk middleware reference arguments (no bodies here — those are in top-level decls)
        for mw in &s.middlewares {
            for arg in &mw.args {
                self.walk_expr(arg)?;
            }
        }
        // Walk lifecycle handlers
        for lh in &mut s.lifecycle_handlers {
            self.pass.on_lifecycle_handler_start(lh)?;
            self.walk_block(&lh.body)?;
            self.pass.on_lifecycle_handler_end(lh)?;
        }
        self.pass.on_server_end()?;
        Ok(())
    }

    fn walk_route(&mut self, r: &mut RouteDecl) -> Result<(), P::Err> {
        self.pass.on_route_start(r)?;
        self.walk_fn(&mut r.handler)?;
        self.pass.on_route_end(r)?; // r is &mut, resolver writes uses_state here
        Ok(())
    }

    fn walk_ws_route(&mut self, ws: &mut WsRouteDecl) -> Result<(), P::Err> {
        self.pass.on_ws_route_start(ws)?;

        // Walk config expressions
        for cfg in &ws.config {
            self.walk_expr(&cfg.value)?;
        }

        // Walk upgrade block
        if let Some(ref mut up) = ws.upgrade {
            self.pass.on_ws_upgrade_start()?;
            self.walk_block(&up.body)?;
            self.pass.on_ws_upgrade_end(&mut up.local_count)?;
        }

        // Walk event handlers
        for handler in &mut ws.handlers {
            self.pass
                .on_ws_handler_start(handler.span, handler.param.as_deref())?;
            self.walk_block(&handler.body)?;
            self.pass.on_ws_handler_end(&mut handler.local_count)?;
        }

        // Walk cleanup block
        if let Some(ref cleanup) = ws.cleanup {
            self.walk_block(cleanup)?;
        }

        self.pass.on_ws_route_end(ws)?;
        Ok(())
    }

    fn walk_fn_decl(&mut self, f: &mut FnDecl) -> Result<(), P::Err> {
        self.pass.on_fn_decl_start(f)?;
        self.walk_block(&f.body)?;
        self.pass.on_fn_decl_end(f)?;
        Ok(())
    }

    fn walk_method_decl(&mut self, m: &mut MethodDecl) -> Result<(), P::Err> {
        self.pass.on_method_decl_start(m)?;
        self.walk_block(&m.body)?;
        self.pass.on_method_decl_end(m)?;
        Ok(())
    }

    fn walk_test_decl(&mut self, t: &mut TestDecl) -> Result<(), P::Err> {
        self.pass.on_test_decl_start(t)?;
        // Walk with_cases expressions
        for case in &t.with_cases {
            self.walk_expr(case)?;
        }
        self.walk_block(&t.body)?;
        self.pass.on_test_decl_end(t)?;
        Ok(())
    }

    fn walk_fixture_decl(&mut self, f: &mut FixtureDecl) -> Result<(), P::Err> {
        self.pass.on_fixture_decl_start(f)?;
        self.walk_block(&f.body)?;
        self.pass.on_fixture_decl_end(f)?;
        Ok(())
    }

    fn walk_event_decl(&mut self, e: &mut EventDecl) -> Result<(), P::Err> {
        self.pass.on_event_decl()?;
        for handler in &mut e.handlers {
            match handler {
                EventHandler::Block {
                    span,
                    param,
                    guard,
                    body,
                    local_count,
                } => {
                    self.pass.on_event_handler_start(*span, param)?;
                    if let Some(g) = guard {
                        self.walk_expr(g)?;
                    }
                    self.walk_block(body)?;
                    self.pass.on_event_handler_end(local_count)?;
                }
                EventHandler::Pipeline {
                    span,
                    param,
                    pipeline,
                    local_count,
                } => {
                    self.pass.on_event_handler_start(*span, param)?;
                    self.walk_expr(pipeline)?;
                    self.pass.on_event_handler_end(local_count)?;
                }
            }
        }
        Ok(())
    }

    fn walk_store_decl(&mut self, s: &mut StoreDecl) -> Result<(), P::Err> {
        self.pass.on_store_decl(s)?;
        // Walk state var init expressions
        for sv in &s.state_vars {
            self.walk_expr(&sv.init)?;
        }
        // Walk query bodies
        for q in &mut s.queries {
            self.pass.on_store_fn_start(q.span, &q.params)?;
            self.walk_block(&q.body)?;
            self.pass.on_store_fn_end(&mut q.local_count)?;
        }
        // Walk action bodies
        for a in &mut s.actions {
            self.pass.on_store_fn_start(a.span, &a.params)?;
            self.walk_block(&a.body)?;
            self.pass.on_store_fn_end(&mut a.local_count)?;
        }
        Ok(())
    }

    fn walk_fn(&mut self, f: &mut FnExpr) -> Result<(), P::Err> {
        self.pass.on_fn_start(f)?;
        self.walk_block(&f.body)?;
        self.pass.on_fn_end(f)?;
        Ok(())
    }

    fn walk_block(&mut self, b: &Block) -> Result<(), P::Err> {
        self.pass.on_block_start()?;
        for st in &b.stmts {
            self.walk_stmt(st)?;
        }
        self.pass.on_block_end()?;
        Ok(())
    }

    fn walk_stmt(&mut self, s: &Stmt) -> Result<(), P::Err> {
        match s {
            Stmt::Let {
                id,
                span,
                mutable: _,
                name,
                init,
                type_ann,
                ..
            } => {
                // Check if the init value violates data-only rules before walking
                self.pass.on_let_init(*span, name, init)?;
                // Sibling hook that carries the optional type annotation —
                // additive, default no-op for existing passes.
                self.pass
                    .on_let_init_with_type(*span, name, type_ann.as_ref(), init)?;
                // initializer expression first (so `let x = x + 1` fails if you want)
                self.walk_expr(init)?;
                self.pass.on_let_decl(*id, *span, name)?;
                Ok(())
            }
            Stmt::Return { span, value } => {
                self.pass.on_return_stmt(*span)?;
                self.walk_expr(value)
            }
            Stmt::If {
                cond, then_, else_, ..
            } => {
                self.walk_expr(cond)?;
                self.walk_block(then_)?;
                if let Some(e) = else_ {
                    self.walk_block(e)?;
                }
                Ok(())
            }

            Stmt::While { cond, body, .. } => {
                self.walk_expr(cond)?;
                self.walk_block(body)
            }
            Stmt::Expr { expr, .. } => {
                self.pass.on_expr_stmt(expr)?;
                self.walk_expr(expr)
            }

            Stmt::Block(b) => {
                self.pass.on_block_start()?;
                for s in &b.stmts {
                    self.walk_stmt(s)?;
                }
                self.pass.on_block_end()
            }
            Stmt::Break { .. } => {
                self.pass.on_block_start()?;
                self.pass.on_block_end()
            }
            Stmt::Continue { .. } => {
                self.pass.on_block_start()?;
                self.pass.on_block_end()
            }

            Stmt::Is { cond, .. } => {
                self.walk_expr(cond)?;
                Ok(())
            }
            Stmt::ForIn {
                span: _,
                variable,
                index_variable,
                iterable,
                body,
                ..
            } => {
                self.walk_expr(iterable)?;
                self.pass.on_block_start()?;
                // We can treat the loop variable as an implicit let decl in the block scope of the loop body.
                if let ExprKind::Ident(name) = &variable.kind {
                    self.pass.on_let_decl(variable.id, variable.span, name)?;
                }
                if let Some(index_variable) = index_variable
                    && let ExprKind::Ident(name) = &index_variable.kind
                {
                    self.pass
                        .on_let_decl(index_variable.id, index_variable.span, name)?;
                }
                self.walk_block(body)?;
                self.pass.on_block_end()
            }

            Stmt::Emit { span, value } => {
                self.pass.on_emit_stmt(*span, false)?;
                self.walk_expr(value)
            }

            Stmt::EmitFrom { value, .. } => self.walk_expr(value),

            Stmt::EmitEvent { span, fields, .. } => {
                self.pass.on_emit_stmt(*span, true)?;
                for (_, val) in fields {
                    self.walk_expr(val)?;
                }
                Ok(())
            }

            Stmt::Loop { body, .. } => self.walk_block(body),

            Stmt::Defer { body, .. } => self.walk_block(body),

            Stmt::Throw { value, .. } => self.walk_expr(value),

            Stmt::Parallel { tasks, .. } => {
                // First, declare all target variables (they're available after the block).
                for task in tasks {
                    if let Some(name) = &task.target {
                        self.pass.on_let_decl(task.id, task.span, name)?;
                    }
                }
                // Then validate sibling dependencies and walk expressions.
                self.pass.on_parallel_start(tasks)?;
                for task in tasks {
                    self.walk_expr(&task.expr)?;
                }
                self.pass.on_parallel_end()?;
                Ok(())
            }

            Stmt::SetHeaders { fields, .. } => {
                for (_, val) in fields {
                    self.walk_expr(val)?;
                }
                Ok(())
            }

            Stmt::SetCookies { entries, .. } => {
                use crate::ast::CookieOption;
                for entry in entries {
                    self.walk_expr(&entry.value)?;
                    for opt in &entry.options {
                        if let CookieOption::MaxAge(expr) = opt {
                            self.walk_expr(expr)?;
                        }
                    }
                }
                Ok(())
            }

            Stmt::Assert { expr, message, .. } => {
                self.walk_expr(expr)?;
                if let Some(msg) = message {
                    self.walk_expr(msg)?;
                }
                Ok(())
            }

            Stmt::AssertThrows {
                expr, expected_msg, ..
            } => {
                self.walk_expr(expr)?;
                if let Some(msg) = expected_msg {
                    self.walk_expr(msg)?;
                }
                Ok(())
            }

            Stmt::AssertApprox {
                left,
                right,
                tolerance,
                ..
            } => {
                self.walk_expr(left)?;
                self.walk_expr(right)?;
                if let Some(tol) = tolerance {
                    self.walk_expr(tol)?;
                }
                Ok(())
            }
        }
    }

    fn walk_expr(&mut self, e: &Expr) -> Result<(), P::Err> {
        use ExprKind::*;

        match &e.kind {
            Null | Bool(_) | Number(_) | Duration(_) | Str(_) => Ok(()),

            InterpolatedStr(exprs) => {
                for ex in exprs {
                    self.walk_expr(ex)?;
                }
                Ok(())
            }

            Ident(name) => self.pass.on_ident(e.id, e.span, name),

            Index(obj, index) => {
                self.walk_expr(obj)?;
                self.walk_expr(index)
            }

            List(items) => {
                for it in items {
                    self.pass.on_list_element(it.span, it)?;
                    self.walk_expr(it)?;
                }
                Ok(())
            }

            Map(entries) => {
                for (_k, v) in entries {
                    self.pass.on_map_entry(v.span, v)?;
                    self.walk_expr(v)?;
                }
                Ok(())
            }

            Unary(_op, rhs) => self.walk_expr(rhs),

            Binary(left, _op, right) => {
                self.walk_expr(left)?;
                self.walk_expr(right)
            }

            Member(obj, name) | OptMember(obj, name) => {
                self.pass.on_member_access(e.id, e.span, obj, name)?;
                self.walk_expr(obj)
            }

            Call(callee, args) => {
                // Fire on_call_ident so the resolver can pre-resolve this call.
                if let ExprKind::Ident(name) = &callee.kind {
                    self.pass.on_call_ident(e.id, e.span, name)?;
                }
                // Fire on_method_call for obj.method(...) so resolver can check state immutability.
                if let ExprKind::Member(obj, method) = &callee.kind {
                    self.pass.on_method_call(e.span, obj, method)?;
                    // Extended hook with the call's ExprId and args, for
                    // passes that need to inspect arg shape (e.g. the SQL
                    // literal registry).
                    self.pass.on_method_call_args(e.id, e.span, obj, method, args)?;
                }
                self.walk_expr(callee)?;
                for a in args {
                    self.walk_expr(a.expr())?;
                }
                Ok(())
            }

            Fetch { base, selection } => {
                self.walk_expr(base)?;
                for arg in crate::ast::selection_arg_exprs(selection) {
                    self.walk_expr(arg)?;
                }
                Ok(())
            }

            Coalesce(left, right) => {
                self.walk_expr(left)?;
                self.walk_expr(right)
            }

            Catch(expr, handler) => {
                self.walk_expr(expr)?;
                match handler {
                    CatchHandler::Block(param, b) => {
                        if let Some(name) = param {
                            self.pass.on_lambda_start(std::slice::from_ref(name))?;
                            self.walk_block(b)?;
                            self.pass.on_lambda_end()
                        } else {
                            self.walk_block(b)
                        }
                    }
                    CatchHandler::Arrow(param, ex) => {
                        if let Some(name) = param {
                            self.pass.on_lambda_start(std::slice::from_ref(name))?;
                            self.walk_expr(ex)?;
                            self.pass.on_lambda_end()
                        } else {
                            self.walk_expr(ex)
                        }
                    }
                }
            }

            Assign(name, value) => {
                // IMPORTANT: resolve the assignment target as a write
                self.pass.on_assign_target(e.id, e.span, name)?;
                self.walk_expr(value)?;
                Ok(())
            }

            Pipe(left, right) => {
                self.walk_expr(left)?;
                self.walk_expr(right)
            }

            Stream(body) => self.walk_block(body),

            ParallelStream {
                source,
                limit,
                param,
                body,
                ..
            } => {
                self.walk_expr(source)?;
                if let Some(limit_expr) = limit {
                    self.walk_expr(limit_expr)?;
                }
                self.pass.on_parallel_stream_start()?;
                self.pass.on_lambda_start(std::slice::from_ref(param))?;
                self.walk_block(body)?;
                self.pass.on_lambda_end()?;
                self.pass.on_parallel_stream_end()
            }

            Lambda(params, body) => {
                self.pass.on_lambda_start(params)?;
                self.walk_expr(body)?;
                self.pass.on_lambda_end()?;
                Ok(())
            }

            Match { value, arms } => {
                self.walk_expr(value)?;
                for (_, body) in arms {
                    // patterns can only be literals or idents, so no need to recurse into them.
                    self.walk_expr(body)?;
                }
                Ok(())
            }

            StructInit(name, fields) => {
                self.pass.on_struct_init(e.id, e.span, name, fields)?;
                for (field_name, val) in fields {
                    self.pass.on_struct_init_field(e.span, field_name, val)?;
                    self.walk_expr(val)?;
                }
                Ok(())
            }

            FieldAssign(obj, field, value) => {
                self.pass.on_field_assign(e.id, e.span, obj, field)?;
                self.walk_expr(obj)?;
                self.walk_expr(value)?;
                Ok(())
            }

            IsType(inner, _type_name) => self.walk_expr(inner),

            IndexAssign(obj, idx, value) => {
                self.pass.on_index_assign(e.span, obj)?;
                self.walk_expr(obj)?;
                self.walk_expr(idx)?;
                self.walk_expr(value)?;
                Ok(())
            }

            Html(nodes) => self.walk_html_nodes(nodes),

            ForceThrow(inner) => self.walk_expr(inner),

            TraceBlock { name, body } => {
                self.walk_expr(name)?;
                for s in &body.stmts {
                    self.walk_stmt(s)?;
                }
                Ok(())
            }

            ShCmd { parts, opts: _ } => {
                for p in parts {
                    self.walk_expr(p)?;
                }
                Ok(())
            }

            ShBlock { lines, opts: _ } => {
                for line in lines {
                    for p in line {
                        self.walk_expr(p)?;
                    }
                }
                Ok(())
            }
        }
    }

    fn walk_html_nodes(&mut self, nodes: &[HtmlNode]) -> Result<(), P::Err> {
        for node in nodes {
            self.walk_html_node(node)?;
        }
        Ok(())
    }

    fn walk_html_node(&mut self, node: &HtmlNode) -> Result<(), P::Err> {
        match node {
            HtmlNode::Text(_) => Ok(()),
            HtmlNode::Interpolation(expr) => self.walk_expr(expr),
            HtmlNode::Element {
                attrs, children, ..
            }
            | HtmlNode::Component {
                attrs, children, ..
            } => {
                for attr in attrs {
                    if let HtmlAttr::Dynamic { value, .. } = attr {
                        self.walk_expr(value)?;
                    }
                }
                self.walk_html_nodes(children)
            }
            HtmlNode::If { cond, then_, else_ } => {
                self.walk_expr(cond)?;
                self.walk_html_nodes(then_)?;
                self.walk_html_nodes(else_)
            }
            HtmlNode::ForIn {
                var_id,
                variable,
                iterable,
                body,
                ..
            } => {
                self.walk_expr(iterable)?;
                // The loop variable needs a scope — use a synthetic block
                let span = iterable.span;
                self.pass.on_block_start()?;
                // Declare the loop variable with its unique ExprId
                self.pass.on_let_decl(*var_id, span, variable)?;
                self.walk_html_nodes(body)?;
                self.pass.on_block_end()
            }
        }
    }
}

// Optional: helper to run a pass easily.
pub fn run_pass<P: AstPass>(p: &mut Program, pass: &mut P) -> Result<(), P::Err> {
    Interpreter::new(pass).walk_program(p)
}
