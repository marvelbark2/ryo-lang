use crate::ast::*;
use std::fmt::{self};

pub fn format_program(p: &Program) -> String {
    let mut out = String::new();
    let mut f = Formatter::new(&mut out);
    f.program(p).unwrap();
    out
}

struct Formatter<'a> {
    out: &'a mut String,
    indent: usize,
}

impl<'a> Formatter<'a> {
    fn new(out: &'a mut String) -> Self {
        Self { out, indent: 0 }
    }

    fn line(&mut self, s: impl AsRef<str>) -> fmt::Result {
        for _ in 0..self.indent {
            self.out.push_str("  ");
        }
        self.out.push_str(s.as_ref());
        self.out.push('\n');
        Ok(())
    }

    fn with_indent<F>(&mut self, f: F) -> fmt::Result
    where
        F: FnOnce(&mut Self) -> fmt::Result,
    {
        self.indent += 1;
        let r = f(self);
        self.indent -= 1;
        r
    }

    // ── Program ───────────────────────────────────────────────

    fn program(&mut self, p: &Program) -> fmt::Result {
        self.line("Program")?;
        self.with_indent(|this| {
            for imp in &p.imports {
                match &imp.kind {
                    ImportKind::Named(names) => {
                        this.line(format!(
                            "Import {{ {} }} from \"{}\"",
                            names.join(", "),
                            imp.path
                        ))?;
                    }
                    ImportKind::Module(alias) => {
                        this.line(format!("Import {} from \"{}\"", alias, imp.path))?;
                    }
                }
            }
            for (alias, fns) in &p.module_bindings {
                this.line(format!("ModuleBinding {} {{ {} }}", alias, fns.join(", ")))?;
            }
            if let Some(db) = &p.database {
                this.database_config(db)?;
            }
            if let Some(sched) = &p.schedule {
                this.schedule_block(sched)?;
            }
            for s in &p.structs {
                this.struct_decl(s)?;
            }
            for i in &p.interfaces {
                this.interface_decl(i)?;
            }
            for e in &p.events {
                this.event_decl(e)?;
            }
            for t in &p.types {
                this.type_decl(t)?;
            }
            for f in &p.functions {
                this.fn_decl(f)?;
            }
            for m in &p.methods {
                this.method_decl(m)?;
            }
            for c in &p.clients {
                this.client_decl(c)?;
            }
            for mw in &p.middleware_decls {
                this.middleware_decl_top(mw)?;
            }
            for prov in &p.providers {
                this.provider_decl(prov)?;
            }
            this.server(&p.server)
        })
    }

    // ── Top-level declarations ────────────────────────────────

    fn interface_decl(&mut self, i: &InterfaceDecl) -> fmt::Result {
        self.line(format!("InterfaceDecl {}", i.name))?;
        self.with_indent(|this| {
            for m in &i.methods {
                let params = m
                    .params
                    .iter()
                    .map(|p| match &p.type_ann {
                        Some(t) => format!("{}: {}", p.name, t),
                        None => format!("{}: any", p.name),
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let ret = m
                    .return_type
                    .as_ref()
                    .map(|t| t.to_string())
                    .unwrap_or_else(|| "any".into());
                if let Some(body) = &m.default_body {
                    this.line(format!(
                        "Method {} ({}) -> {} (default)",
                        m.name, params, ret
                    ))?;
                    this.with_indent(|this| this.block(body))?;
                } else {
                    this.line(format!("Method {} ({}) -> {}", m.name, params, ret))?;
                }
            }
            Ok(())
        })
    }

    fn event_decl(&mut self, e: &EventDecl) -> fmt::Result {
        self.line(format!("EventDecl {}", e.name))?;
        self.with_indent(|this| {
            for f in &e.fields {
                let mut type_str = f
                    .type_ann
                    .as_ref()
                    .map(|t| format!(": {}", t))
                    .unwrap_or_default();
                if f.optional {
                    type_str.push('?');
                }
                this.line(format!("Field {}{}", f.name, type_str))?;
            }
            for h in &e.handlers {
                match h {
                    EventHandler::Block {
                        param, guard, body, ..
                    } => {
                        if let Some(g) = guard {
                            this.line(format!("Handler ({}) where", param))?;
                            this.with_indent(|this| {
                                this.line("Guard")?;
                                this.with_indent(|this| this.expr(g))?;
                                this.line("Body")?;
                                this.with_indent(|this| this.block(body))
                            })?;
                        } else {
                            this.line(format!("Handler ({})", param))?;
                            this.with_indent(|this| this.block(body))?;
                        }
                    }
                    EventHandler::Pipeline {
                        param, pipeline, ..
                    } => {
                        this.line(format!("HandlerPipeline ({})", param))?;
                        this.with_indent(|this| this.expr(pipeline))?;
                    }
                }
            }
            Ok(())
        })
    }

    fn database_config(&mut self, db: &DatabaseConfig) -> fmt::Result {
        self.line("DatabaseConfig")?;
        self.with_indent(|this| {
            this.line("URL")?;
            this.with_indent(|this| this.expr(&db.url_expr))?;
            if let Some(max) = &db.max_connections_expr {
                this.line("MaxConnections")?;
                this.with_indent(|this| this.expr(max))?;
            }
            Ok(())
        })
    }

    fn schedule_block(&mut self, s: &ScheduleBlock) -> fmt::Result {
        self.line("ScheduleBlock")?;
        self.with_indent(|this| {
            for task in &s.tasks {
                let trigger_str = match &task.trigger {
                    ScheduleTrigger::Every(v, unit) => {
                        format!("Every({}{}) => emit {}", v, unit, task.event_name)
                    }
                    ScheduleTrigger::Cron(expr) => {
                        format!("Cron({:?}) => emit {}", expr, task.event_name)
                    }
                };
                this.line(trigger_str)?;
                this.with_indent(|this| {
                    for (name, expr) in &task.fields {
                        this.line(format!("field {name}:"))?;
                        this.with_indent(|this| this.expr(expr))?;
                    }
                    Ok(())
                })?;
            }
            Ok(())
        })
    }

    fn struct_decl(&mut self, s: &StructDecl) -> fmt::Result {
        let fields_str = s
            .fields
            .iter()
            .map(|f| match &f.type_ann {
                Some(t) => format!("{}: {}", f.name, t),
                None => format!("{}: any", f.name),
            })
            .collect::<Vec<_>>()
            .join(", ");
        let implements_str = if s.implements.is_empty() {
            String::new()
        } else {
            format!(" implements {}", s.implements.join(", "))
        };

        self.line(format!(
            "StructDecl {}{} {{ {} }}",
            s.name, implements_str, fields_str
        ))?;

        if let Some(model) = &s.model {
            self.with_indent(|this| {
                this.line(format!("Model table: {:?}", model.table))?;
                this.with_indent(|this| {
                    for (field, meta) in &model.field_meta {
                        if !meta.directives.is_empty() {
                            let dirs: Vec<String> = meta
                                .directives
                                .iter()
                                .map(|d| match d {
                                    FieldDirective::PrimaryKey { auto_increment } => {
                                        if *auto_increment {
                                            "primary_key auto_increment".into()
                                        } else {
                                            "primary_key".into()
                                        }
                                    }
                                    FieldDirective::Unique => "unique".into(),
                                    FieldDirective::Index => "index".into(),
                                    FieldDirective::ForeignKey {
                                        target_type,
                                        target_field,
                                    } => format!("fk({}.{})", target_type, target_field),
                                    FieldDirective::Default(_) => "default(...)".into(),
                                })
                                .collect();
                            this.line(format!("{} => {}", field, dirs.join(" ")))?;
                        }
                    }
                    for rel in &model.relations {
                        let kind_str = match &rel.kind {
                            RelationKind::HasMany { target, fk } => {
                                format!("has_many({}, {:?})", target, fk)
                            }
                            RelationKind::BelongsTo { target, fk } => {
                                format!("belongs_to({}, {:?})", target, fk)
                            }
                            RelationKind::HasOne { target, fk } => {
                                format!("has_one({}, {:?})", target, fk)
                            }
                        };
                        this.line(format!("{} => {}", rel.field, kind_str))?;
                    }
                    Ok(())
                })
            })?;
        }
        Ok(())
    }

    fn type_decl(&mut self, t: &TypeDecl) -> fmt::Result {
        let fields_str = t
            .fields
            .iter()
            .map(|field| {
                let suffix = if field.optional { "?" } else { "" };
                format!("{}: {}{}", field.name, field.type_ann, suffix)
            })
            .collect::<Vec<_>>()
            .join(", ");
        self.line(format!("TypeDecl {} {{ {} }}", t.name, fields_str))
    }

    fn method_decl(&mut self, m: &MethodDecl) -> fmt::Result {
        let params_str = fmt_params(&m.params);
        let ret = m
            .return_type
            .as_ref()
            .map(|t| t.to_string())
            .unwrap_or_else(|| "any".into());
        self.line(format!(
            "MethodDecl ({}: {}) {}({}) -> {}",
            m.receiver_name, m.receiver_type, m.name, params_str, ret
        ))?;
        self.with_indent(|this| this.block(&m.body))
    }

    fn fn_decl(&mut self, f: &FnDecl) -> fmt::Result {
        let params_str = fmt_params(&f.params);
        let ret = f
            .return_type
            .as_ref()
            .map(|t| t.to_string())
            .unwrap_or_else(|| "any".into());
        let memo_tag = if f.memo { " [memo]" } else { "" };
        self.line(format!(
            "FnDecl {}({}) -> {}{}",
            f.name, params_str, ret, memo_tag
        ))?;
        self.with_indent(|this| this.block(&f.body))
    }

    // ── Client Traits ─────────────────────────────────────────

    fn client_decl(&mut self, c: &ClientDecl) -> fmt::Result {
        self.line(format!("ClientDecl {}", c.name))?;
        self.with_indent(|this| {
            this.line("Base:")?;
            this.with_indent(|this| this.expr(&c.base_url))?;
            if !c.headers.is_empty() {
                this.line("Headers")?;
                this.with_indent(|this| {
                    for (k, v) in &c.headers {
                        this.line(format!("\"{}\":", k))?;
                        this.with_indent(|this| this.expr(v))?;
                    }
                    Ok(())
                })?;
            }
            for ep in &c.endpoints {
                this.line(format!("{:?} {}(\"{}\")", ep.method, ep.name, ep.path))?;
                if let Some(ref t) = ep.contract.expect_type {
                    this.with_indent(|this| this.line(format!("expect: {}", t)))?;
                }
            }
            Ok(())
        })
    }

    // ── Middleware & Provider declarations ──────────────────

    fn middleware_decl_top(&mut self, mw: &MiddlewareDeclTop) -> fmt::Result {
        let params_str = if mw.params.is_empty() {
            String::new()
        } else {
            let names: Vec<String> = mw
                .params
                .iter()
                .map(|p| match &p.type_ann {
                    Some(t) => format!("{}: {}", p.name, t),
                    None => format!("{}: any", p.name),
                })
                .collect();
            format!("({})", names.join(", "))
        };
        self.line(format!("MiddlewareDecl {}{}", mw.name, params_str))?;
        self.with_indent(|this| this.block(&mw.body))
    }

    fn provider_decl(&mut self, p: &ProviderDecl) -> fmt::Result {
        self.line(format!("ProviderDecl {}", p.name))?;
        self.with_indent(|this| this.block(&p.body))
    }

    // ── Server ────────────────────────────────────────────────

    fn server(&mut self, s: &ServerDecl) -> fmt::Result {
        self.line("ServerDecl")?;
        self.with_indent(|this| {
            if !s.state.is_empty() {
                this.line("State")?;
                this.with_indent(|this| {
                    for sv in &s.state {
                        this.line(format!("{}:", sv.name))?;
                        this.with_indent(|this| this.expr(&sv.init))?;
                    }
                    Ok(())
                })?;
            }
            for sd in &s.statics {
                this.line(format!("Static \"{}\"", sd.path))?;
            }
            for mw in &s.middlewares {
                let args_str = if mw.args.is_empty() {
                    String::new()
                } else {
                    format!("({})", mw.args.len())
                };
                this.line(format!("Use {}{}", mw.name, args_str))?;
            }
            for r in &s.routes {
                this.route(r)?;
            }
            for ws in &s.ws_routes {
                this.ws_route(ws)?;
            }

            for gql in &s.graphql {
                this.graphql(gql)?;
            }
            Ok(())
        })
    }

    fn graphql(&mut self, g: &GraphqlDecl) -> fmt::Result {
        let host = if g.fallback_host {
            " [fallback host]".to_string()
        } else if g.host_targets.is_empty() {
            String::new()
        } else {
            format!(" [hosts: {}]", g.host_targets.join(", "))
        };
        self.line(format!("GraphqlDecl \"{}\"{}", g.path, host))?;
        self.with_indent(|this| {
            let s = &g.schema;

            if let Some(intro) = s.introspection {
                this.line(format!("Introspection {}", intro))?;
            }
            if let Some(mode) = &s.security_mode {
                this.line(format!("Security mode: {}", mode))?;
            }
            if let Some(svc) = &s.telemetry_service_name {
                this.line(format!("Telemetry service: {}", svc))?;
            }

            for obj in &s.objects {
                this.line(format!("Object {}", obj.name))?;
                this.with_indent(|this| {
                    for f in &obj.fields {
                        this.graphql_field("Field", f)?;
                    }
                    Ok(())
                })?;
            }

            for inp in &s.inputs {
                this.line(format!("Input {}", inp.name))?;
                this.with_indent(|this| {
                    for a in &inp.fields {
                        this.line(format!("{}: {}", a.name, fmt_gql_type(&a.type_ref)))?;
                    }
                    Ok(())
                })?;
            }

            for en in &s.enums {
                let variants: Vec<String> = en
                    .variants
                    .iter()
                    .map(|v| format!("{} = \"{}\"", v.name, v.wire_value))
                    .collect();
                this.line(format!("Enum {} {{ {} }}", en.name, variants.join(", ")))?;
            }

            for l in &s.loaders {
                this.line(format!(
                    "Loader {} (key: {}) -> {}",
                    l.name,
                    fmt_gql_type(&l.key_type),
                    fmt_gql_type(&l.return_type)
                ))?;
                if !l.entries.is_empty() {
                    this.with_indent(|this| {
                        this.line(format!("entries: {} key(s)", l.entries.len()))
                    })?;
                }
            }

            for q in &s.queries {
                this.graphql_field("Query", q)?;
            }
            for m in &s.mutations {
                this.graphql_field("Mutation", m)?;
            }
            for sub in &s.subscriptions {
                this.graphql_field("Subscription", sub)?;
            }
            for p in &s.paginates {
                this.graphql_field("Paginate", p)?;
            }
            Ok(())
        })
    }

    fn graphql_field(&mut self, kind: &str, f: &GraphqlSchemaField) -> fmt::Result {
        let args_str = if f.args.is_empty() {
            String::new()
        } else {
            let parts: Vec<String> = f
                .args
                .iter()
                .map(|a| format!("{}: {}", a.name, fmt_gql_type(&a.type_ref)))
                .collect();
            format!("({})", parts.join(", "))
        };
        self.line(format!(
            "{} {}{} -> {}",
            kind,
            f.name,
            args_str,
            fmt_gql_type(&f.return_type)
        ))?;
        self.with_indent(|this| {
            if let Some(lref) = &f.loader {
                let key = if lref.key_is_self {
                    format!("self.{}", lref.key_arg)
                } else {
                    lref.key_arg.clone()
                };
                this.line(format!("load {} (key: {})", lref.loader_name, key))?;
            }
            if let Some(body) = &f.resolve_body {
                this.line("Resolve")?;
                this.with_indent(|this| this.block(body))?;
            } else if !f.default.is_null() {
                this.line(format!("Default {}", f.default))?;
            }
            if let Some(role) = f.auth.as_ref().and_then(|a| a.role.as_ref()) {
                this.line(format!("Auth role: {}", role))?;
            }
            if let Some(c) = &f.cache {
                this.line(format!("Cache {:?}", c))?;
            }
            if let Some(t) = &f.transaction {
                this.line(format!("Transaction {}", t))?;
            }
            if let Some(conn) = &f.connection_name {
                this.line(format!("Connection {}", conn))?;
            }
            if let Some(reason) = &f.deprecated {
                this.line(format!("Deprecated: {}", reason))?;
            }
            if !f.depends_on.is_empty() {
                this.line(format!("DependsOn [{}]", f.depends_on.join(", ")))?;
            }
            Ok(())
        })
    }

    fn route(&mut self, r: &RouteDecl) -> fmt::Result {
        let route_path = if r.query_params.is_empty() {
            r.path.clone()
        } else {
            format!("{}?{}", r.path, r.query_params.join("&"))
        };

        let mut extras = Vec::new();
        if let Some(body_type) = &r.body_type {
            extras.push(format!("body: {}", body_type));
        }
        if let Some(headers_type) = &r.headers_type {
            extras.push(format!("headers: {}", headers_type));
        }
        if let Some(cookies_type) = &r.cookies_type {
            extras.push(format!("cookies: {}", cookies_type));
        }
        if !r.path_params.is_empty() {
            extras.push(format!("params: [{}]", r.path_params.join(", ")));
        }

        let extras_str = if extras.is_empty() {
            String::new()
        } else {
            format!(" ({})", extras.join(", "))
        };

        self.line(format!(
            "Route {} {}{}",
            fmt_method(r.method),
            route_path,
            extras_str
        ))?;
        self.with_indent(|this| {
            if !r.with_mw.is_empty() {
                let names: Vec<&str> = r.with_mw.iter().map(|m| m.name.as_str()).collect();
                this.line(format!("with [{}]", names.join(", ")))?;
            }
            if !r.without_mw.is_empty() {
                this.line(format!("without [{}]", r.without_mw.join(", ")))?;
            }
            if !r.providers.is_empty() {
                let provs: Vec<String> = r
                    .providers
                    .iter()
                    .map(|p| format!("{}: {}", p.binding, p.provider))
                    .collect();
                this.line(format!("providers [{}]", provs.join(", ")))?;
            }
            if !r.middleware_chain.is_empty() {
                let names: Vec<&str> = r.middleware_chain.iter().map(|m| m.name.as_str()).collect();
                this.line(format!("chain [{}]", names.join(", ")))?;
            }
            this.fn_expr(&r.handler)
        })
    }

    fn ws_route(&mut self, ws: &WsRouteDecl) -> fmt::Result {
        let ctx = ws
            .ctx_param
            .as_deref()
            .map(|c| format!(" ({})", c))
            .unwrap_or_default();

        let mut extras = Vec::new();
        if !ws.path_params.is_empty() {
            extras.push(format!("params: [{}]", ws.path_params.join(", ")));
        }
        if !ws.query_params.is_empty() {
            extras.push(format!("query: [{}]", ws.query_params.join(", ")));
        }
        let extras_str = if extras.is_empty() {
            String::new()
        } else {
            format!(" ({})", extras.join(", "))
        };

        self.line(format!("WsRoute \"{}\"{}{}", ws.path, ctx, extras_str))?;
        self.with_indent(|this| {
            if !ws.config.is_empty() {
                this.line("Config")?;
                this.with_indent(|this| {
                    for c in &ws.config {
                        this.line(format!("{}:", c.name))?;
                        this.with_indent(|this| this.expr(&c.value))?;
                    }
                    Ok(())
                })?;
            }
            if let Some(upgrade) = &ws.upgrade {
                this.line("Upgrade")?;
                this.with_indent(|this| this.block(&upgrade.body))?;
            }
            for h in &ws.handlers {
                let p = h
                    .param
                    .as_deref()
                    .map(|p| format!("({})", p))
                    .unwrap_or_default();
                this.line(format!("On {}{}", h.event, p))?;
                this.with_indent(|this| this.block(&h.body))?;
            }
            if let Some(cleanup) = &ws.cleanup {
                this.line("Cleanup")?;
                this.with_indent(|this| this.block(cleanup))?;
            }
            Ok(())
        })
    }

    // ── Expressions / shared ──────────────────────────────────

    fn fn_expr(&mut self, fexpr: &FnExpr) -> fmt::Result {
        let params_str = fmt_params(&fexpr.params);
        self.line(format!("Fn({})", params_str))?;
        self.with_indent(|this| this.block(&fexpr.body))
    }

    fn block(&mut self, b: &Block) -> fmt::Result {
        self.line("Block")?;
        self.with_indent(|this| {
            for s in &b.stmts {
                this.stmt(s)?;
            }
            Ok(())
        })
    }

    // ── Statements ────────────────────────────────────────────

    fn stmt(&mut self, s: &Stmt) -> fmt::Result {
        match s {
            Stmt::Let {
                mutable,
                name,
                type_ann,
                init,
                ..
            } => {
                let ty = type_ann
                    .as_ref()
                    .map(|t| format!(": {}", t))
                    .unwrap_or_else(|| ": any".into());
                self.line(format!(
                    "{} {}{}",
                    if *mutable { "Mut" } else { "Let" },
                    name,
                    ty
                ))?;
                self.with_indent(|this| this.expr(init))
            }
            Stmt::Return { value, .. } => {
                self.line("Return")?;
                self.with_indent(|this| this.expr(value))
            }

            Stmt::Is { cond, .. } => {
                self.line("Is")?;
                self.with_indent(|this| this.expr(cond))
            }

            Stmt::Break { .. } => self.line("Break"),
            Stmt::Continue { .. } => self.line("Continue"),
            Stmt::If {
                cond, then_, else_, ..
            } => {
                self.line("If")?;
                self.with_indent(|this| {
                    this.line("Cond")?;
                    this.with_indent(|this| this.expr(cond))?;
                    this.line("Then")?;
                    this.with_indent(|this| this.block(then_))?;
                    if let Some(e) = else_ {
                        this.line("Else")?;
                        this.with_indent(|this| this.block(e))?;
                    }
                    Ok(())
                })
            }
            Stmt::Expr { expr, .. } => {
                self.line("ExprStmt")?;
                self.with_indent(|this| this.expr(expr))
            }
            Stmt::While { cond, body, .. } => {
                self.line("While")?;
                self.with_indent(|this| {
                    this.line("Cond")?;
                    this.with_indent(|this| this.expr(cond))?;
                    this.line("Body")?;
                    this.with_indent(|this| this.block(body))
                })
            }
            Stmt::Block(b) => {
                self.line("Block")?;
                self.with_indent(|this| {
                    for s in &b.stmts {
                        this.stmt(s)?;
                    }
                    Ok(())
                })
            }
            Stmt::ForIn {
                variable,
                index_variable,
                iterable,
                body,
                ..
            } => {
                self.line("ForIn")?;
                self.with_indent(|this| {
                    this.line("Variable")?;
                    this.with_indent(|this| this.expr(variable))?;
                    if let Some(index_variable) = index_variable {
                        this.line("IndexVariable")?;
                        this.with_indent(|this| this.expr(index_variable))?;
                    }
                    this.line("Iterable")?;
                    this.with_indent(|this| this.expr(iterable))?;
                    this.line("Body")?;
                    this.with_indent(|this| this.block(body))
                })
            }
            Stmt::Emit { value, .. } => {
                self.line("Emit")?;
                self.with_indent(|this| this.expr(value))
            }
            Stmt::EmitFrom { value, .. } => {
                self.line("EmitFrom")?;
                self.with_indent(|this| this.expr(value))
            }
            Stmt::Loop { body, .. } => {
                self.line("Loop")?;
                self.with_indent(|this| this.block(body))
            }
            Stmt::EmitEvent {
                event_name, fields, ..
            } => {
                self.line(format!("EmitEvent {}", event_name))?;
                self.with_indent(|this| {
                    for (k, v) in fields {
                        this.line(format!("Field {}", k))?;
                        this.with_indent(|this| this.expr(v))?;
                    }
                    Ok(())
                })
            }
            Stmt::Defer { body, .. } => {
                self.line("Defer")?;
                self.with_indent(|this| this.block(body))
            }
            Stmt::Throw { value, .. } => {
                self.line("Throw")?;
                self.with_indent(|this| this.expr(value))
            }
            Stmt::Parallel { tasks, .. } => {
                self.line("Parallel")?;
                self.with_indent(|this| {
                    for task in tasks {
                        let label = match &task.mode {
                            ParallelMode::JoinValue => {
                                format!("JoinValue({})", task.target.as_deref().unwrap_or("?"))
                            }
                            ParallelMode::JoinVoid => "JoinVoid".into(),
                            ParallelMode::Detach => "Detach".into(),
                        };
                        this.line(label)?;
                        this.with_indent(|this| this.expr(&task.expr))?;
                    }
                    Ok(())
                })
            }

            Stmt::SetHeaders { fields, .. } => {
                self.line("SetHeaders")?;
                self.with_indent(|this| {
                    for (key, val) in fields {
                        this.line(format!("Header({:?})", key))?;
                        this.with_indent(|this| this.expr(val))?;
                    }
                    Ok(())
                })
            }

            Stmt::SetCookies { entries, .. } => {
                self.line("SetCookies")?;
                self.with_indent(|this| {
                    for entry in entries {
                        this.line(format!("Cookie({})", entry.name))?;
                        this.with_indent(|this| {
                            this.line("Value")?;
                            this.with_indent(|this| this.expr(&entry.value))?;
                            if !entry.options.is_empty() {
                                this.line("Options")?;
                                this.with_indent(|this| {
                                    for opt in &entry.options {
                                        this.line(fmt_cookie_option(opt))?;
                                    }
                                    Ok(())
                                })?;
                            }
                            Ok(())
                        })?;
                    }
                    Ok(())
                })
            }

            Stmt::Assert { expr, message, .. } => {
                self.line("Assert")?;
                self.with_indent(|this| {
                    this.expr(expr)?;
                    if let Some(msg) = message {
                        this.line("Message")?;
                        this.with_indent(|this| this.expr(msg))?;
                    }
                    Ok(())
                })
            }

            Stmt::AssertThrows {
                expr,
                expected_msg,
                capture,
                ..
            } => {
                self.line("AssertThrows")?;
                self.with_indent(|this| {
                    this.expr(expr)?;
                    if let Some(msg) = expected_msg {
                        this.line("ExpectedMsg")?;
                        this.with_indent(|this| this.expr(msg))?;
                    }
                    if let Some(name) = capture {
                        this.line(format!("Capture({})", name))?;
                    }
                    Ok(())
                })
            }

            Stmt::AssertApprox {
                left,
                right,
                tolerance,
                ..
            } => {
                self.line("AssertApprox")?;
                self.with_indent(|this| {
                    this.expr(left)?;
                    this.expr(right)?;
                    if let Some(tol) = tolerance {
                        this.line("Tolerance")?;
                        this.with_indent(|this| this.expr(tol))?;
                    }
                    Ok(())
                })
            }
        }
    }

    // ── Expressions ───────────────────────────────────────────

    fn fetch_field(&mut self, f: &FieldSel) -> fmt::Result {
        let label = match &f.alias {
            Some(a) => format!("Field({}: {})", a, f.name),
            None => format!("Field({})", f.name),
        };
        self.line(label)?;
        self.with_indent(|this| {
            if !f.args.is_empty() {
                this.line(format!("Args [{}]", f.args.len()))?;
                this.with_indent(|this| {
                    for a in &f.args {
                        this.expr(a.expr())?;
                    }
                    Ok(())
                })?;
            }
            for sub in &f.selection {
                this.fetch_field(sub)?;
            }
            Ok(())
        })
    }

    fn expr(&mut self, e: &Expr) -> fmt::Result {
        let kind = &e.kind;
        match kind {
            ExprKind::Null => self.line("Null"),
            ExprKind::Bool(b) => self.line(format!("Bool({})", b)),
            ExprKind::Number(n) => self.line(format!("Number({})", n)),
            ExprKind::Duration(n) => self.line(format!("Duration({}ns)", n)),
            ExprKind::Str(s) => self.line(format!("String({:?})", s)),
            ExprKind::Ident(s) => self.line(format!("Ident({})", s)),
            ExprKind::Index(obj, index) => {
                self.line("Index")?;
                self.with_indent(|this| {
                    this.line("Object")?;
                    this.with_indent(|this| this.expr(obj))?;
                    this.line("Index")?;
                    this.with_indent(|this| this.expr(index))
                })
            }

            ExprKind::InterpolatedStr(exprs) => {
                self.line("InterpolatedStr")?;
                self.with_indent(|this| {
                    for e in exprs {
                        this.expr(e)?;
                    }
                    Ok(())
                })
            }

            ExprKind::List(items) => {
                self.line(format!("List [{}]", items.len()))?;
                self.with_indent(|this| {
                    for it in items {
                        this.expr(it)?;
                    }
                    Ok(())
                })
            }

            ExprKind::Map(entries) => {
                self.line(format!("Map {{{}}}", entries.len()))?;
                self.with_indent(|this| {
                    for (k, v) in entries {
                        this.line(format!("Key({})", fmt_key(k)))?;
                        this.with_indent(|this| this.expr(v))?;
                    }
                    Ok(())
                })
            }

            ExprKind::Call(callee, args) => {
                self.line("Call")?;
                self.with_indent(|this| {
                    this.line("Callee")?;
                    this.with_indent(|this| this.expr(callee))?;
                    if !args.is_empty() {
                        this.line(format!("Args [{}]", args.len()))?;
                        this.with_indent(|this| {
                            for a in args {
                                this.expr(a.expr())?;
                            }
                            Ok(())
                        })?;
                    }
                    Ok(())
                })
            }

            ExprKind::Fetch { base, selection } => {
                self.line("Fetch")?;
                self.with_indent(|this| {
                    this.line("Base")?;
                    this.with_indent(|this| this.expr(base))?;
                    this.line(format!("Selection [{}]", selection.len()))?;
                    this.with_indent(|this| {
                        for f in selection {
                            this.fetch_field(f)?;
                        }
                        Ok(())
                    })
                })
            }

            ExprKind::Member(obj, name) => {
                self.line(format!("Member(.{})", name))?;
                self.with_indent(|this| this.expr(obj))
            }

            ExprKind::OptMember(obj, name) => {
                self.line(format!("OptMember(?.{})", name))?;
                self.with_indent(|this| this.expr(obj))
            }

            ExprKind::Unary(op, rhs) => {
                self.line(format!("Unary({})", fmt_unop(*op)))?;
                self.with_indent(|this| this.expr(rhs))
            }

            ExprKind::Binary(left, op, right) => {
                self.line(format!("Binary({})", fmt_binop(*op)))?;
                self.with_indent(|this| {
                    this.line("Left")?;
                    this.with_indent(|this| this.expr(left))?;
                    this.line("Right")?;
                    this.with_indent(|this| this.expr(right))
                })
            }

            ExprKind::Coalesce(left, right) => {
                self.line("Coalesce(??)")?;
                self.with_indent(|this| {
                    this.line("Left")?;
                    this.with_indent(|this| this.expr(left))?;
                    this.line("Right")?;
                    this.with_indent(|this| this.expr(right))
                })
            }

            ExprKind::ForceThrow(inner) => {
                self.line("ForceThrow(!)")?;
                self.with_indent(|this| this.expr(inner))
            }

            ExprKind::Catch(expr, handler) => {
                self.line("Catch")?;
                self.with_indent(|this| {
                    this.line("Expr")?;
                    this.with_indent(|this| this.expr(expr))?;
                    match handler {
                        CatchHandler::Block(param, b) => {
                            let p = param
                                .as_ref()
                                .map(|n| format!(", {}", n))
                                .unwrap_or_default();
                            this.line(format!("Handler(Block{})", p))?;
                            this.with_indent(|this| this.block(b))
                        }
                        CatchHandler::Arrow(param, e) => {
                            let p = param
                                .as_ref()
                                .map(|n| format!(", {}", n))
                                .unwrap_or_default();
                            this.line(format!("Handler(=>{})", p))?;
                            this.with_indent(|this| this.expr(e))
                        }
                    }
                })
            }

            ExprKind::Assign(name, value) => {
                self.line(format!("Assign({})", name))?;
                self.with_indent(|this| this.expr(value))
            }
            ExprKind::Pipe(left, right) => {
                self.line("Pipe(|>)")?;
                self.with_indent(|this| {
                    this.line("Left")?;
                    this.with_indent(|this| this.expr(left))?;
                    this.line("Right")?;
                    this.with_indent(|this| this.expr(right))
                })
            }
            ExprKind::Stream(body) => {
                self.line("Stream")?;
                self.with_indent(|this| this.block(body))
            }
            ExprKind::ParallelStream {
                source,
                limit,
                keep_order,
                param,
                body,
            } => {
                let mut opts = Vec::new();
                if let Some(lim) = limit {
                    opts.push(format!("limit: {}", fmt_expr_inline(lim)));
                }
                if *keep_order {
                    opts.push("keep_order".into());
                }
                let opts_str = if opts.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", opts.join(", "))
                };
                self.line(format!("ParallelStream({}){}", param, opts_str))?;
                self.with_indent(|this| {
                    this.line("Source")?;
                    this.with_indent(|this| this.expr(source))?;
                    this.line("Body")?;
                    this.with_indent(|this| this.block(body))
                })
            }
            ExprKind::Lambda(params, body) => {
                self.line(format!("Lambda({})", params.join(", ")))?;
                self.with_indent(|this| this.expr(body))
            }
            ExprKind::Match { value, arms } => {
                self.line("Match")?;
                self.with_indent(|this| {
                    this.line("Value")?;
                    this.with_indent(|this| this.expr(value))?;
                    this.line("Arms")?;
                    this.with_indent(|this| {
                        for (pat, body) in arms {
                            this.line(format!("Pattern({})", fmt_pattern(pat)))?;
                            this.with_indent(|this| this.expr(body))?;
                        }
                        Ok(())
                    })
                })
            }

            ExprKind::StructInit(name, fields) => {
                self.line(format!("StructInit {}", name))?;
                self.with_indent(|this| {
                    for (fname, val) in fields {
                        this.line(format!("{}:", fname))?;
                        this.with_indent(|this| this.expr(val))?;
                    }
                    Ok(())
                })
            }

            ExprKind::FieldAssign(obj, field, value) => {
                self.line(format!("FieldAssign .{}", field))?;
                self.with_indent(|this| {
                    this.line("Object")?;
                    this.with_indent(|this| this.expr(obj))?;
                    this.line("Value")?;
                    this.with_indent(|this| this.expr(value))
                })
            }

            ExprKind::IndexAssign(obj, idx, value) => {
                self.line("IndexAssign")?;
                self.with_indent(|this| {
                    this.line("Object")?;
                    this.with_indent(|this| this.expr(obj))?;
                    this.line("Index")?;
                    this.with_indent(|this| this.expr(idx))?;
                    this.line("Value")?;
                    this.with_indent(|this| this.expr(value))
                })
            }

            ExprKind::Html(nodes) => {
                self.line(format!("Html [{}]", nodes.len()))?;
                self.with_indent(|this| {
                    for node in nodes {
                        this.html_node(node)?;
                    }
                    Ok(())
                })
            }

            ExprKind::IsType(inner, type_name) => {
                self.line(format!("IsType '{}'", type_name))?;
                self.with_indent(|this| this.expr(inner))
            }

            ExprKind::TraceBlock { name, body } => {
                self.line("TraceBlock")?;
                self.with_indent(|this| {
                    this.line("Name")?;
                    this.with_indent(|this| this.expr(name))?;
                    this.line(format!("Body [{}]", body.stmts.len()))?;
                    this.with_indent(|this| {
                        for s in &body.stmts {
                            this.stmt(s)?;
                        }
                        Ok(())
                    })
                })
            }

            ExprKind::ShCmd { parts, opts: _ } => {
                self.line("ShCmd")?;
                self.with_indent(|this| {
                    for p in parts {
                        this.expr(p)?;
                    }
                    Ok(())
                })
            }

            ExprKind::ShBlock { lines, opts: _ } => {
                self.line(format!("ShBlock [{} lines]", lines.len()))?;
                self.with_indent(|this| {
                    for line in lines {
                        this.line("Cmd")?;
                        this.with_indent(|this| {
                            for p in line {
                                this.expr(p)?;
                            }
                            Ok(())
                        })?;
                    }
                    Ok(())
                })
            }
        }
    }

    // ── HTML nodes ────────────────────────────────────────────

    fn html_node(&mut self, node: &HtmlNode) -> fmt::Result {
        match node {
            HtmlNode::Text(text) => self.line(format!("Text({:?})", text)),

            HtmlNode::Interpolation(expr) => {
                self.line("Interpolation")?;
                self.with_indent(|this| this.expr(expr))
            }

            HtmlNode::Element {
                tag,
                attrs,
                children,
            } => {
                self.line(format!("<{}>", tag))?;
                self.with_indent(|this| {
                    for attr in attrs {
                        this.html_attr(attr)?;
                    }
                    for child in children {
                        this.html_node(child)?;
                    }
                    Ok(())
                })
            }

            HtmlNode::Component {
                name,
                deferred,
                attrs,
                children,
            } => {
                let defer_tag = if *deferred { " [deferred]" } else { "" };
                self.line(format!("<@{}>{}", name, defer_tag))?;
                self.with_indent(|this| {
                    for attr in attrs {
                        this.html_attr(attr)?;
                    }
                    for child in children {
                        this.html_node(child)?;
                    }
                    Ok(())
                })
            }

            HtmlNode::If { cond, then_, else_ } => {
                self.line("HtmlIf")?;
                self.with_indent(|this| {
                    this.line("Cond")?;
                    this.with_indent(|this| this.expr(cond))?;
                    this.line("Then")?;
                    this.with_indent(|this| {
                        for node in then_ {
                            this.html_node(node)?;
                        }
                        Ok(())
                    })?;
                    if !else_.is_empty() {
                        this.line("Else")?;
                        this.with_indent(|this| {
                            for node in else_ {
                                this.html_node(node)?;
                            }
                            Ok(())
                        })?;
                    }
                    Ok(())
                })
            }

            HtmlNode::ForIn {
                variable,
                iterable,
                body,
                fallback,
                streamed,
                ..
            } => {
                let stream_tag = if *streamed { " [streamed]" } else { "" };
                self.line(format!("HtmlFor({}){}", variable, stream_tag))?;
                self.with_indent(|this| {
                    this.line("Iterable")?;
                    this.with_indent(|this| this.expr(iterable))?;
                    this.line("Body")?;
                    this.with_indent(|this| {
                        for node in body {
                            this.html_node(node)?;
                        }
                        Ok(())
                    })?;
                    if !fallback.is_empty() {
                        this.line("Fallback")?;
                        this.with_indent(|this| {
                            for node in fallback {
                                this.html_node(node)?;
                            }
                            Ok(())
                        })?;
                    }
                    Ok(())
                })
            }
        }
    }

    fn html_attr(&mut self, attr: &HtmlAttr) -> fmt::Result {
        match attr {
            HtmlAttr::Static { name, value } => self.line(format!("Attr {}={:?}", name, value)),
            HtmlAttr::Dynamic { name, value } => {
                self.line(format!("Attr {}=", name))?;
                self.with_indent(|this| this.expr(value))
            }
        }
    }
}

// ── Free helper functions ─────────────────────────────────────

fn fmt_params(params: &[Param]) -> String {
    params
        .iter()
        .map(|p| match &p.type_ann {
            Some(t) => format!("{}: {}", p.name, t),
            None => format!("{}: any", p.name),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn fmt_gql_type(t: &GraphqlTypeRef) -> String {
    let inner = if t.list {
        let elem_suffix = if t.inner_non_null { "" } else { "?" };
        format!("[{}{}]", t.name, elem_suffix)
    } else {
        t.name.clone()
    };
    if t.non_null {
        inner
    } else {
        format!("{}?", inner)
    }
}

fn fmt_method(m: HttpMethod) -> &'static str {
    match m {
        HttpMethod::Get => "GET",
        HttpMethod::Post => "POST",
        HttpMethod::Put => "PUT",
        HttpMethod::Patch => "PATCH",
        HttpMethod::Delete => "DELETE",
        HttpMethod::Head => "HEAD",
        HttpMethod::Options => "OPTIONS",
    }
}

fn fmt_key(k: &MapKey) -> String {
    match k {
        MapKey::Ident(s) => s.to_string(),
        MapKey::Str(s) => format!("{:?}", s.as_ref()),
    }
}

fn fmt_unop(op: UnOp) -> &'static str {
    match op {
        UnOp::Not => "!",
        UnOp::Neg => "-",
    }
}

fn fmt_binop(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Mod => "%",

        BinOp::Eq => "==",
        BinOp::Ne => "!=",
        BinOp::Lt => "<",
        BinOp::Lte => "<=",
        BinOp::Gt => ">",
        BinOp::Gte => ">=",

        BinOp::And => "&&",
        BinOp::Or => "||",
    }
}

fn fmt_pattern(p: &Pattern) -> String {
    match p {
        Pattern::Wildcard => "_".into(),
        Pattern::Null => "null".into(),
        Pattern::Bool(b) => b.to_string(),
        Pattern::Number(n) => n.to_string(),
        Pattern::Duration(n) => ryo_core::duration::format_duration(*n),
        Pattern::Str(s) => format!("{:?}", s),
        Pattern::IStr(s) => format!("`{}`", s),
    }
}

fn fmt_cookie_option(opt: &CookieOption) -> String {
    match opt {
        CookieOption::HttpOnly(v) => format!("httpOnly: {}", v),
        CookieOption::Secure(v) => format!("secure: {}", v),
        CookieOption::SameSite(v) => format!("sameSite: {:?}", v),
        CookieOption::MaxAge(_) => "maxAge: <expr>".into(),
        CookieOption::Path(v) => format!("path: {:?}", v),
        CookieOption::Domain(v) => format!("domain: {:?}", v),
    }
}

/// Quick inline representation for simple expressions (used in annotations).
fn fmt_expr_inline(e: &Expr) -> String {
    match &e.kind {
        ExprKind::Number(n) => n.to_string(),
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Str(s) => format!("{:?}", s),
        ExprKind::Ident(s) => s.clone(),
        ExprKind::Null => "null".into(),
        _ => "<expr>".into(),
    }
}
