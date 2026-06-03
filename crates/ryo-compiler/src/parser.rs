use crate::ast::*;
use crate::token::{Token, TokenKind};
use ryo_core::error::ParseError;
use ryo_core::span::Span;
use std::collections::HashSet;
use std::sync::Arc;

/// Convert a duration value + unit to nanoseconds (i64).
fn duration_to_ns(value: f64, unit: &str) -> i64 {
    let ns = match unit {
        "ns" => value,
        "us" => value * 1_000.0,
        "ms" => value * 1_000_000.0,
        "s" => value * 1_000_000_000.0,
        "m" => value * 60_000_000_000.0,
        "h" => value * 3_600_000_000_000.0,
        "d" => value * 86_400_000_000_000.0,
        other => {
            debug_assert!(false, "duration_to_ns: unexpected unit '{other}'");
            value * 1_000_000_000.0 // fallback: treat as seconds
        }
    };
    ns as i64
}

/// Convert a duration value + unit to milliseconds (for internal route attrs).
fn duration_to_ms(value: f64, unit: &str) -> u64 {
    (duration_to_ns(value, unit) / 1_000_000) as u64
}

/// Concatenate a group path prefix with a child path.
/// e.g. "/api" + "/users" => "/api/users", "" + "/health" => "/health"
fn join_path(prefix: &str, child: &str) -> String {
    if prefix.is_empty() {
        return child.to_string();
    }
    let prefix = prefix.trim_end_matches('/');
    let child = if child.starts_with('/') {
        child.to_string()
    } else {
        format!("/{}", child)
    };
    format!("{}{}", prefix, child)
}

pub struct Parser {
    tokens: Vec<Token>,
    i: usize,
    next_expr_id: u32,
    type_names: HashSet<String>,
    struct_names: HashSet<String>,
    event_names: HashSet<String>,
    interface_names: HashSet<String>,
    middleware_names: HashSet<String>,
    provider_names: HashSet<String>,
    store_names: HashSet<String>,
    /// When true, a `{` following an ORM fetch call must NOT be parsed as a
    /// GraphQL fetch-block selection set (spec §5) — the brace belongs to an
    /// enclosing `if`/`while`/`for`/`match`/`trace` body. Mirrors Rust's
    /// struct-literal restriction in condition position.
    no_fetch_block: bool,
}

impl Parser {
    pub fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            i: 0,
            next_expr_id: 0,
            type_names: HashSet::new(),
            struct_names: HashSet::new(),
            event_names: HashSet::new(),
            interface_names: HashSet::new(),
            middleware_names: HashSet::new(),
            provider_names: HashSet::new(),
            store_names: HashSet::new(),
            no_fetch_block: false,
        }
    }

    /// Parse an expression with fetch-block selection sets suppressed — used for
    /// the condition/scrutinee position of `if`/`while`/`for-in`/`match`/`trace`,
    /// where a trailing `{` opens the construct's body, not a selection set.
    fn parse_cond_expr(&mut self, min_bp: u8) -> Result<Expr, ParseError> {
        let prev = self.no_fetch_block;
        self.no_fetch_block = true;
        let result = self.parse_expr(min_bp);
        self.no_fetch_block = prev;
        result
    }

    /// Return the current expression-ID counter (one past the highest allocated ID).
    pub fn next_expr_id(&self) -> u32 {
        self.next_expr_id
    }

    /// Set the starting expression-ID counter (used by the module loader to
    /// avoid ID collisions with the main program).
    pub fn set_next_expr_id(&mut self, id: u32) {
        self.next_expr_id = id;
    }

    fn fresh_expr_id(&mut self) -> ExprId {
        let id = self.next_expr_id;
        self.next_expr_id += 1;
        ExprId(id)
    }

    fn mk_expr(&mut self, span: Span, kind: ExprKind) -> Expr {
        Expr {
            id: self.fresh_expr_id(),
            span,
            kind,
        }
    }

    fn peek(&self) -> &Token {
        self.tokens
            .get(self.i)
            .unwrap_or_else(|| self.tokens.last().unwrap())
    }

    fn peek_at(&self, offset: usize) -> &Token {
        self.tokens
            .get(self.i + offset)
            .unwrap_or_else(|| self.tokens.last().unwrap())
    }

    fn prev(&self) -> &Token {
        self.tokens.get(self.i.saturating_sub(1)).unwrap()
    }

    fn next(&mut self) -> Token {
        let t = self.peek().clone();
        if !matches!(t.kind, TokenKind::Eof) {
            self.i += 1;
        }
        t
    }

    fn check(&self, kind: &TokenKind) -> bool {
        &self.peek().kind == kind
    }

    fn match_kind(&mut self, kind: &TokenKind) -> bool {
        if self.check(kind) {
            self.next();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: &TokenKind, msg: &str) -> Result<Token, ParseError> {
        if self.check(kind) {
            Ok(self.next())
        } else {
            Err(ParseError {
                span: self.peek().span,
                message: format!("{msg}, found {:?}", self.peek().kind),
            })
        }
    }

    fn error(&self, msg: &str) -> ParseError {
        ParseError {
            span: self.peek().span,
            message: msg.into(),
        }
    }

    fn expect_ident(&mut self) -> Result<(Span, String), ParseError> {
        let t = self.next();
        match &t.kind {
            TokenKind::Ident(s) => Ok((t.span, s.clone())),
            // Allow contextual keywords to be used as identifiers
            // (e.g., method names like `get`, `post`, struct fields like `state`)
            kind if kind.as_contextual_ident().is_some() => {
                Ok((t.span, kind.as_contextual_ident().unwrap().to_string()))
            }
            _ => Err(self.error("Expected identifier")),
        }
    }

    fn expect_string(&mut self) -> Result<(Span, String), ParseError> {
        let t = self.next();
        match t.kind {
            TokenKind::Str(s) => Ok((t.span, s)),
            _ => Err(ParseError {
                span: t.span,
                message: "Expected string literal".into(),
            }),
        }
    }

    fn consume_opt_semi(&mut self) {
        let _ = self.match_kind(&TokenKind::Semi);
    }

    pub fn parse_program(&mut self) -> Result<Program, ParseError> {
        self.prescan_type_names();
        // Pre-scan for struct names (enables forward references in type annotations)
        self.prescan_struct_names();
        // Pre-scan for event names (so `emit EventName { ... }` parses correctly)
        self.prescan_event_names();
        // Pre-scan for interface names (so interface-typed params resolve correctly)
        self.prescan_interface_names();
        // Pre-scan for fixture names (so fixture-typed params in tests resolve)
        self.prescan_fixture_names();
        // Pre-scan for middleware names (so `use MiddlewareName` resolves in server block)
        self.prescan_middleware_names();
        // Pre-scan for provider names (so `(ctx: ProviderName)` resolves in route handlers)
        self.prescan_provider_names();
        // Pre-scan for store names (so `Counter()` resolves in state init)
        self.prescan_store_names();

        // Parse imports first: import { x, y } from "path"
        let mut imports = Vec::new();
        while self.check(&TokenKind::KwImport) {
            imports.push(self.parse_import_decl()?);
            self.consume_opt_semi();
        }

        let mut types = Vec::new();
        let mut structs = Vec::new();
        let mut functions = Vec::new();
        let mut methods = Vec::new();
        let mut events = Vec::new();
        let mut interfaces = Vec::new();
        let mut clients = Vec::new();
        let mut database: Option<DatabaseConfig> = None;
        let mut schedule: Option<ScheduleBlock> = None;
        let mut tests = Vec::new();
        let mut fixtures = Vec::new();
        let mut middleware_decls = Vec::new();
        let mut providers = Vec::new();
        let mut stores = Vec::new();
        let mut servers: Vec<crate::ast::VirtualServerDecl> = Vec::new();
        let mut configs: Vec<crate::ast::ConfigDecl> = Vec::new();
        let mut resources: Vec<crate::ast::ResourceDecl> = Vec::new();

        loop {
            match &self.peek().kind {
                TokenKind::KwInterface => {
                    interfaces.push(self.parse_interface_decl()?);
                    self.consume_opt_semi();
                }
                TokenKind::KwType => {
                    types.push(self.parse_type_decl()?);
                    self.consume_opt_semi();
                }
                TokenKind::KwStruct => {
                    structs.push(self.parse_struct_decl()?);
                    self.consume_opt_semi();
                }
                TokenKind::KwEvent => {
                    events.push(self.parse_event_decl()?);
                    self.consume_opt_semi();
                }
                TokenKind::KwFn => {
                    // fn ( → method definition
                    if self.tokens.get(self.i + 1).map(|t| &t.kind) == Some(&TokenKind::LParen) {
                        methods.push(self.parse_method_decl()?);
                    } else {
                        functions.push(self.parse_fn_decl()?);
                    }
                    self.consume_opt_semi();
                }
                TokenKind::KwMemo | TokenKind::KwStream => {
                    functions.push(self.parse_fn_decl()?);
                    self.consume_opt_semi();
                }
                // Contextual `database { ... }` top-level block
                TokenKind::KwSchedule => {
                    schedule = Some(self.parse_schedule_block()?);
                    self.consume_opt_semi();
                }
                TokenKind::Ident(s) if s == "database" => {
                    self.next(); // consume "database"
                    database = Some(self.parse_database_decl()?);
                    self.consume_opt_semi();
                }
                TokenKind::KwClient => {
                    clients.push(self.parse_client_decl()?);
                    self.consume_opt_semi();
                }
                TokenKind::KwTest => {
                    tests.push(self.parse_test_decl()?);
                    self.consume_opt_semi();
                }
                TokenKind::KwFixture => {
                    fixtures.push(self.parse_fixture_decl()?);
                    self.consume_opt_semi();
                }
                TokenKind::KwMiddleware => {
                    middleware_decls.push(self.parse_middleware_decl_top()?);
                    self.consume_opt_semi();
                }
                TokenKind::KwProvide => {
                    providers.push(self.parse_provider_decl()?);
                    self.consume_opt_semi();
                }
                TokenKind::KwStore => {
                    stores.push(self.parse_store_decl()?);
                    self.consume_opt_semi();
                }
                TokenKind::KwServer => {
                    servers.push(self.parse_server_decl()?);
                    self.consume_opt_semi();
                }
                TokenKind::KwConfig => {
                    // Top-level `config <kind> [<name>] { ... }` block.
                    // Note: inside ws routes another KwConfig is used for `config { }` sub-blocks
                    // but that arm is handled by parse_ws_route_decl(), so this arm is only
                    // reached at the top level.
                    self.next(); // consume 'config'
                    let mut decl = self.parse_config_decl()?;
                    decl.test_only = false;
                    configs.push(decl);
                    self.consume_opt_semi();
                }
                TokenKind::Hash => {
                    // `#[test] config <kind> [<name>] { ... }` — test-only config override.
                    self.next(); // consume '#'
                    self.expect(&TokenKind::LBracket, "Expected '[' after '#'")?;
                    let (_, attr) = self.expect_ident()?;
                    if attr != "test" {
                        return Err(self.error(&format!(
                            "Unknown attribute '#[{attr}]'. Only '#[test]' is supported on config blocks."
                        )));
                    }
                    self.expect(&TokenKind::RBracket, "Expected ']' after attribute name")?;
                    self.expect(&TokenKind::KwConfig, "Expected 'config' after '#[test]'")?;
                    let mut decl = self.parse_config_decl()?;
                    decl.test_only = true;
                    configs.push(decl);
                    self.consume_opt_semi();
                }
                TokenKind::KwResource => {
                    resources.push(self.parse_resource_decl()?);
                    self.consume_opt_semi();
                }
                TokenKind::KwLet => {
                    return Err(self.error(
                        "Variables cannot be declared at the top level. \
                         Use state { } inside server for shared data, \
                         or move this inside a fn",
                    ));
                }
                _ => break,
            }
        }

        // Keep a backward-compatible aggregate `program.server` while exposing
        // canonical V2 declarations in `program.servers`.
        let server = Self::merge_virtual_servers(&servers);

        // Allow test/fixture blocks after the server block (colocated tests)
        loop {
            match &self.peek().kind {
                TokenKind::KwTest => {
                    tests.push(self.parse_test_decl()?);
                    self.consume_opt_semi();
                }
                TokenKind::KwFixture => {
                    fixtures.push(self.parse_fixture_decl()?);
                    self.consume_opt_semi();
                }
                TokenKind::KwFn => {
                    if self.tokens.get(self.i + 1).map(|t| &t.kind) == Some(&TokenKind::LParen) {
                        methods.push(self.parse_method_decl()?);
                    } else {
                        functions.push(self.parse_fn_decl()?);
                    }
                    self.consume_opt_semi();
                }
                _ => break,
            }
        }

        self.expect(&TokenKind::Eof, "Expected end of file")?;
        Ok(Program {
            imports,
            functions,
            types,
            structs,
            methods,
            events,
            interfaces,
            clients,
            server,
            servers,
            module_bindings: Vec::new(),
            database,
            schedule,
            tests,
            fixtures,
            middleware_decls,
            providers,
            stores,
            configs,
            resources,
            query_registry: crate::query_registry::QueryRegistry::default(),
        })
    }

    fn empty_server_decl() -> ServerDecl {
        ServerDecl {
            span: Span { start: 0, end: 0 },
            config: Vec::new(),
            security: Vec::new(),
            state: Vec::new(),
            routes: Vec::new(),
            ws_routes: Vec::new(),
            graphql: Vec::new(),
            statics: Vec::new(),
            middlewares: Vec::new(),
            telemetry: None,
            lifecycle_handlers: Vec::new(),
        }
    }

    fn merge_virtual_servers(servers: &[crate::ast::VirtualServerDecl]) -> ServerDecl {
        if servers.is_empty() {
            return Self::empty_server_decl();
        }

        // Prefer fallback server metadata when present for backward-compat
        // consumers that still read `program.server.config/security`.
        let base_idx = servers.iter().position(|s| s.fallback).unwrap_or(0);
        let mut merged = servers[base_idx].server.clone();

        if servers.len() == 1 {
            return merged;
        }

        merged.routes = Vec::new();
        merged.ws_routes = Vec::new();
        merged.graphql = Vec::new();
        merged.statics = Vec::new();
        merged.state = Vec::new();
        merged.middlewares = Vec::new();
        merged.lifecycle_handlers = Vec::new();

        let mut span = servers[0].span;
        for v in servers {
            span = Span::join(span, v.span);
            merged.routes.extend(v.server.routes.clone());
            merged.ws_routes.extend(v.server.ws_routes.clone());
            merged.graphql.extend(v.server.graphql.clone());
            merged.statics.extend(v.server.statics.clone());
            merged.state.extend(v.server.state.clone());
            merged.middlewares.extend(v.server.middlewares.clone());
            merged
                .lifecycle_handlers
                .extend(v.server.lifecycle_handlers.clone());
        }
        // If the base server (often the fallback) has no telemetry block,
        // fall back to the first virtual server that declares one so the
        // legacy `program.server.telemetry` consumer still sees it.
        if merged.telemetry.is_none()
            && let Some(found) = servers
                .iter()
                .find_map(|v| v.server.telemetry.as_ref().cloned())
            {
                merged.telemetry = Some(found);
            }
        merged.span = span;
        merged
    }

    fn parse_schedule_block(&mut self) -> Result<ScheduleBlock, ParseError> {
        let start = self
            .expect(&TokenKind::KwSchedule, "Expected 'schedule'")?
            .span;
        self.expect(&TokenKind::LBrace, "Expected '{' after schedule")?;

        let mut tasks = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let t_start = self.peek().span;

            let trigger = if self.check(&TokenKind::KwEvery) {
                self.next(); // consume 'every'
                match self.peek().kind.clone() {
                    TokenKind::Duration(v, unit) => {
                        self.next();
                        ScheduleTrigger::Every(v, unit)
                    }
                    TokenKind::Number(v) => {
                        // gracefully handle default seconds / ms
                        self.next();
                        ScheduleTrigger::Every(v, "s".to_string())
                    }
                    _ => {
                        return Err(ParseError {
                            span: self.peek().span,
                            message: "Expected duration after 'every'".to_string(),
                        });
                    }
                }
            } else if self.check(&TokenKind::KwCron) {
                self.next(); // consume 'cron'
                match self.peek().kind.clone() {
                    TokenKind::Str(s) => {
                        self.next();
                        ScheduleTrigger::Cron(s)
                    }
                    _ => {
                        return Err(ParseError {
                            span: self.peek().span,
                            message: "Expected string after 'cron'".to_string(),
                        });
                    }
                }
            } else {
                return Err(ParseError {
                    span: self.peek().span,
                    message: "Expected 'every' or 'cron' in schedule block".to_string(),
                });
            };

            self.expect(&TokenKind::Arrow, "Expected '=>' after schedule trigger")?;

            // Rule 1: schedule entries MUST be `emit EventName { ... }` — no arbitrary blocks.
            self.expect(&TokenKind::KwEmit, "Expected 'emit' after '=>' in schedule")?;

            let event_name = if let TokenKind::Ident(name) = self.peek().kind.clone() {
                self.next();
                name
            } else {
                return Err(ParseError {
                    span: self.peek().span,
                    message: "Expected event name after 'emit' in schedule".to_string(),
                });
            };

            self.expect(
                &TokenKind::LBrace,
                "Expected '{' after emit event name in schedule",
            )?;
            let mut fields = Vec::new();
            while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                let (_, field_name) = self.expect_ident()?;
                self.expect(&TokenKind::Colon, "Expected ':' after field name in emit")?;
                let value = self.parse_expr(0)?;
                fields.push((field_name, value));
                if !self.match_kind(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RBrace, "Expected '}' to close emit in schedule")?;
            self.consume_opt_semi();

            let t_end = self.prev().span;
            tasks.push(ScheduleTask {
                span: Span {
                    start: t_start.start,
                    end: t_end.end,
                },
                trigger,
                event_name,
                fields,
            });
        }

        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close schedule block")?
            .span;

        Ok(ScheduleBlock {
            span: Span {
                start: start.start,
                end: end.end,
            },
            tasks,
        })
    }

    // ── Test / Fixture / Assert parsing ───────────────────────────

    /// `test "description" (timeout: N) with [...] (case, db: Fixture) { ... }`
    fn parse_test_decl(&mut self) -> Result<TestDecl, ParseError> {
        let start = self.expect(&TokenKind::KwTest, "Expected 'test'")?.span;

        // Test name is a string literal
        let name = match self.peek().kind.clone() {
            TokenKind::Str(s) => {
                self.next();
                s
            }
            _ => {
                return Err(self.error("Expected string literal after 'test'"));
            }
        };

        // Optional `(timeout: N)` — only if next is `(` and followed by `timeout`
        let mut timeout = None;
        if self.check(&TokenKind::LParen) && self.peek_is_timeout_option() {
            self.next(); // consume '('
            self.next(); // consume 'timeout' ident
            self.expect(&TokenKind::Colon, "Expected ':' after 'timeout'")?;
            match self.peek().kind.clone() {
                TokenKind::Number(n) => {
                    self.next();
                    timeout = Some(n as u64);
                }
                _ => return Err(self.error("Expected number for timeout value")),
            }
            self.expect(&TokenKind::RParen, "Expected ')' after timeout option")?;
        }

        // Optional `with [...]`
        let mut with_cases = Vec::new();
        let mut case_binding = None;
        if self.check_ident("with") {
            self.next(); // consume 'with'
            self.expect(&TokenKind::LBracket, "Expected '[' after 'with'")?;
            while !self.check(&TokenKind::RBracket) && !self.check(&TokenKind::Eof) {
                let case_expr = self.parse_expr(0)?;
                with_cases.push(case_expr);
                if !self.match_kind(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RBracket, "Expected ']' to close with cases")?;
        }

        // Optional `(case_var, fixture1: Type1, fixture2: Type2)`
        let mut params = Vec::new();
        if self.check(&TokenKind::LParen) {
            self.next(); // consume '('
            if !self.check(&TokenKind::RParen) {
                // If parameterized, first param is the case binding (no type annotation)
                if !with_cases.is_empty() {
                    let (_, case_name) = self.expect_ident()?;
                    case_binding = Some(case_name);
                    if self.match_kind(&TokenKind::Comma) {
                        // Parse fixture params
                        while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
                            params.push(self.parse_param()?);
                            if !self.match_kind(&TokenKind::Comma) {
                                break;
                            }
                        }
                    }
                } else {
                    // No with cases — all params are fixture injections
                    loop {
                        params.push(self.parse_param()?);
                        if self.match_kind(&TokenKind::Comma) {
                            continue;
                        }
                        break;
                    }
                }
            }
            self.expect(&TokenKind::RParen, "Expected ')' after test parameters")?;
        }

        let body = self.parse_block()?;
        let span = Span::join(start, body.span);

        Ok(TestDecl {
            span,
            name,
            params,
            timeout,
            with_cases,
            case_binding,
            body,
            local_count: 0,
        })
    }

    /// Check if current token is `(` and next is "timeout" ident.
    fn peek_is_timeout_option(&self) -> bool {
        if let Some(next) = self.tokens.get(self.i + 1) {
            matches!(&next.kind, TokenKind::Ident(s) if s == "timeout")
        } else {
            false
        }
    }

    /// `fixture Name (shared) (dep: OtherFixture) { ... }`
    fn parse_fixture_decl(&mut self) -> Result<FixtureDecl, ParseError> {
        let start = self
            .expect(&TokenKind::KwFixture, "Expected 'fixture'")?
            .span;
        let (_, name) = self.expect_ident()?;

        // Optional `(shared)` — only valid if `(` followed by `shared` then `)`
        let mut shared = false;
        if self.check(&TokenKind::LParen) && self.peek_is_shared_option() {
            self.next(); // consume '('
            self.next(); // consume 'shared' ident
            shared = true;
            self.expect(&TokenKind::RParen, "Expected ')' after 'shared'")?;
        }

        // Optional `(dep1: FixtureType, dep2: FixtureType2)`
        let mut params = Vec::new();
        if self.check(&TokenKind::LParen) {
            self.next(); // consume '('
            if !self.check(&TokenKind::RParen) {
                loop {
                    params.push(self.parse_param()?);
                    if self.match_kind(&TokenKind::Comma) {
                        continue;
                    }
                    break;
                }
            }
            self.expect(&TokenKind::RParen, "Expected ')' after fixture parameters")?;
        }

        let body = self.parse_block()?;
        let span = Span::join(start, body.span);

        Ok(FixtureDecl {
            span,
            name,
            params,
            shared,
            body,
            local_count: 0,
        })
    }

    /// Check if current token is `(` and next is "shared" ident.
    fn peek_is_shared_option(&self) -> bool {
        if let Some(next) = self.tokens.get(self.i + 1) {
            matches!(&next.kind, TokenKind::Ident(s) if s == "shared")
        } else {
            false
        }
    }

    /// `assert expr` / `assert expr, "msg"` / `assert throws expr ...`
    fn parse_assert_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start = self.next().span; // consume 'assert'

        // `assert throws expr`
        if self.check(&TokenKind::KwThrow) {
            self.next(); // consume 'throws' — we reuse KwThrow but check for `throws` ident
            // Actually `throws` is not a keyword. Let's check for ident "throws" instead.
            // We already consumed KwThrow. That's fine — treat throw as throws here.
            let expr = self.parse_expr(0)?;

            // `assert throws expr as name`
            if self.check_ident("as") {
                self.next(); // consume 'as'
                let (_, capture_name) = self.expect_ident()?;
                self.consume_opt_semi();
                return Ok(Stmt::AssertThrows {
                    span: Span::join(start, self.prev().span),
                    expr,
                    expected_msg: None,
                    capture: Some(capture_name),
                });
            }

            // `assert throws expr, "message"`
            if self.match_kind(&TokenKind::Comma) {
                let msg = self.parse_expr(0)?;
                self.consume_opt_semi();
                return Ok(Stmt::AssertThrows {
                    span: Span::join(start, self.prev().span),
                    expr,
                    expected_msg: Some(msg),
                    capture: None,
                });
            }

            self.consume_opt_semi();
            return Ok(Stmt::AssertThrows {
                span: Span::join(start, self.prev().span),
                expr,
                expected_msg: None,
                capture: None,
            });
        }

        // Check for `throws` as an ident (in case it's not a keyword)
        if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "throws") {
            self.next(); // consume 'throws'
            let expr = self.parse_expr(0)?;

            if self.check_ident("as") {
                self.next();
                let (_, capture_name) = self.expect_ident()?;
                self.consume_opt_semi();
                return Ok(Stmt::AssertThrows {
                    span: Span::join(start, self.prev().span),
                    expr,
                    expected_msg: None,
                    capture: Some(capture_name),
                });
            }

            if self.match_kind(&TokenKind::Comma) {
                let msg = self.parse_expr(0)?;
                self.consume_opt_semi();
                return Ok(Stmt::AssertThrows {
                    span: Span::join(start, self.prev().span),
                    expr,
                    expected_msg: Some(msg),
                    capture: None,
                });
            }

            self.consume_opt_semi();
            return Ok(Stmt::AssertThrows {
                span: Span::join(start, self.prev().span),
                expr,
                expected_msg: None,
                capture: None,
            });
        }

        // Regular assert: `assert expr` or `assert expr, "message"`
        let expr = self.parse_expr(0)?;
        let message = if self.match_kind(&TokenKind::Comma) {
            Some(self.parse_expr(0)?)
        } else {
            None
        };
        self.consume_opt_semi();
        Ok(Stmt::Assert {
            span: Span::join(start, self.prev().span),
            expr,
            message,
        })
    }

    /// `assert_approx left, right` or `assert_approx left, right, tolerance: expr`
    fn parse_assert_approx_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start = self.next().span; // consume 'assert_approx'
        let left = self.parse_expr(0)?;
        self.expect(
            &TokenKind::Comma,
            "Expected ',' after first value in assert_approx",
        )?;
        let right = self.parse_expr(0)?;

        let tolerance = if self.match_kind(&TokenKind::Comma) {
            // expect `tolerance: expr`
            if self.check_ident("tolerance") {
                self.next(); // consume 'tolerance'
                self.expect(&TokenKind::Colon, "Expected ':' after 'tolerance'")?;
                Some(self.parse_expr(0)?)
            } else {
                // tolerance value directly
                Some(self.parse_expr(0)?)
            }
        } else {
            None
        };

        self.consume_opt_semi();
        Ok(Stmt::AssertApprox {
            span: Span::join(start, self.prev().span),
            left,
            right,
            tolerance,
        })
    }

    fn parse_import_decl(&mut self) -> Result<ImportDecl, ParseError> {
        let start = self.expect(&TokenKind::KwImport, "Expected 'import'")?.span;

        let kind = if self.check(&TokenKind::LBrace) {
            self.next(); // consume '{'
            let mut names = Vec::new();
            let (_, first) = self.expect_ident()?;
            names.push(first);
            while self.match_kind(&TokenKind::Comma) {
                if self.check(&TokenKind::RBrace) {
                    break; // trailing comma
                }
                let (_, name) = self.expect_ident()?;
                names.push(name);
            }
            self.expect(&TokenKind::RBrace, "Expected '}' after import names")?;
            ImportKind::Named(names)
        } else {
            // Module import: import math from "path"
            let (_, alias) = self.expect_ident()?;
            ImportKind::Module(alias)
        };

        self.expect(&TokenKind::KwFrom, "Expected 'from' after import")?;
        let (end_span, path) = self.expect_string()?;

        Ok(ImportDecl {
            span: Span::join(start, end_span),
            kind,
            path,
        })
    }

    fn prescan_type_names(&mut self) {
        for i in 0..self.tokens.len() {
            if matches!(self.tokens[i].kind, TokenKind::KwType)
                && let Some(Token {
                    kind: TokenKind::Ident(name),
                    ..
                }) = self.tokens.get(i + 1)
            {
                self.type_names.insert(name.clone());
            }
        }
    }

    /// Pre-scan tokens for struct names so they can be used in type annotations
    /// and struct init expressions before the struct is actually parsed.
    fn prescan_struct_names(&mut self) {
        for i in 0..self.tokens.len() {
            if matches!(self.tokens[i].kind, TokenKind::KwStruct)
                && let Some(Token {
                    kind: TokenKind::Ident(name),
                    ..
                }) = self.tokens.get(i + 1)
            {
                self.struct_names.insert(name.clone());
            }
        }
    }

    /// Pre-scan tokens for interface names so they can be used in type annotations
    /// for polymorphic parameters before the interface is actually parsed.
    fn prescan_interface_names(&mut self) {
        for i in 0..self.tokens.len() {
            if matches!(self.tokens[i].kind, TokenKind::KwInterface)
                && let Some(Token {
                    kind: TokenKind::Ident(name),
                    ..
                }) = self.tokens.get(i + 1)
            {
                self.interface_names.insert(name.clone());
            }
        }
    }

    /// Pre-scan tokens for fixture names so they can be used as type annotations
    /// in test parameters (e.g. `test "name" (db: TestDB) { ... }`).
    fn prescan_fixture_names(&mut self) {
        for i in 0..self.tokens.len() {
            if matches!(self.tokens[i].kind, TokenKind::KwFixture)
                && let Some(Token {
                    kind: TokenKind::Ident(name),
                    ..
                }) = self.tokens.get(i + 1)
            {
                // Register as struct name so TypeAnnotation::Struct resolves.
                self.struct_names.insert(name.clone());
            }
        }
    }

    /// Pre-scan tokens for top-level `middleware Name` declarations.
    fn prescan_middleware_names(&mut self) {
        for i in 0..self.tokens.len() {
            if matches!(self.tokens[i].kind, TokenKind::KwMiddleware)
                && let Some(Token {
                    kind: TokenKind::Ident(name),
                    ..
                }) = self.tokens.get(i + 1)
            {
                self.middleware_names.insert(name.clone());
            }
        }
    }

    /// Pre-scan tokens for top-level `provide Name` declarations.
    fn prescan_provider_names(&mut self) {
        for i in 0..self.tokens.len() {
            if matches!(self.tokens[i].kind, TokenKind::KwProvide)
                && let Some(Token {
                    kind: TokenKind::Ident(name),
                    ..
                }) = self.tokens.get(i + 1)
            {
                self.provider_names.insert(name.clone());
            }
        }
    }

    /// Pre-scan tokens for store names so `Counter()` resolves in state init.
    fn prescan_store_names(&mut self) {
        for i in 0..self.tokens.len() {
            if matches!(self.tokens[i].kind, TokenKind::KwStore)
                && let Some(Token {
                    kind: TokenKind::Ident(name),
                    ..
                }) = self.tokens.get(i + 1)
            {
                self.store_names.insert(name.clone());
            }
        }
    }

    /// Parse `store Name { let x = expr  query name(params) { body }  action name(params) { body } }`
    fn parse_store_decl(&mut self) -> Result<StoreDecl, ParseError> {
        let start = self.expect(&TokenKind::KwStore, "Expected 'store'")?.span;
        let (_, name) = self.expect_ident()?;
        self.expect(&TokenKind::LBrace, "Expected '{' after store name")?;

        let mut state_vars = Vec::new();
        let mut queries = Vec::new();
        let mut actions = Vec::new();

        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            match &self.peek().kind {
                TokenKind::KwLet => {
                    // let name = expr
                    self.next(); // consume 'let'
                    let (_, var_name) = self.expect_ident()?;
                    self.expect(&TokenKind::Eq, "Expected '=' after store let binding")?;
                    let init = self.parse_expr(0)?;
                    self.consume_opt_semi();
                    state_vars.push(StoreStateVar {
                        name: var_name,
                        init,
                    });
                }
                TokenKind::Ident(s) if s == "query" => {
                    let q_start = self.next().span; // consume 'query'
                    let (_, q_name) = self.expect_ident()?;
                    let params = self.parse_paren_params()?;
                    let body = self.parse_block()?;
                    queries.push(StoreFnDecl {
                        span: Span::join(q_start, body.span),
                        name: q_name,
                        params,
                        body,
                        local_count: 0,
                    });
                }
                TokenKind::Ident(s) if s == "action" => {
                    let a_start = self.next().span; // consume 'action'
                    let (_, a_name) = self.expect_ident()?;
                    let params = self.parse_paren_params()?;
                    let body = self.parse_block()?;
                    actions.push(StoreFnDecl {
                        span: Span::join(a_start, body.span),
                        name: a_name,
                        params,
                        body,
                        local_count: 0,
                    });
                }
                _ => {
                    return Err(
                        self.error("Expected 'let', 'query', or 'action' inside store body")
                    );
                }
            }
        }

        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close store")?
            .span;
        Ok(StoreDecl {
            span: Span::join(start, end),
            name,
            state_vars,
            queries,
            actions,
        })
    }

    /// Parse `interface Name { method(params) { optional_body } ... }`
    fn parse_interface_decl(&mut self) -> Result<InterfaceDecl, ParseError> {
        let start = self
            .expect(&TokenKind::KwInterface, "Expected 'interface'")?
            .span;
        let (_, name) = self.expect_ident()?;

        self.expect(&TokenKind::LBrace, "Expected '{' after interface name")?;

        let mut methods = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let (_, method_name) = self.expect_ident()?;

            // Parse typed parameters (types optional until Stage 1 enforcement).
            self.expect(
                &TokenKind::LParen,
                "Expected '(' after interface method name",
            )?;
            let mut params = Vec::new();
            if !self.check(&TokenKind::RParen) {
                loop {
                    params.push(self.parse_param()?);
                    if !self.match_kind(&TokenKind::Comma) {
                        break;
                    }
                }
            }
            self.expect(
                &TokenKind::RParen,
                "Expected ')' after interface method params",
            )?;

            // Optional return type, same `: T` syntax as methods/free functions.
            let return_type = if self.match_kind(&TokenKind::Colon) {
                Some(self.parse_type_annotation()?)
            } else {
                None
            };

            // Optional default body
            let default_body = if self.check(&TokenKind::LBrace) {
                Some(self.parse_block()?)
            } else {
                self.consume_opt_semi();
                None
            };

            methods.push(InterfaceMethod {
                name: method_name,
                params,
                return_type,
                default_body,
            });
        }

        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close interface")?
            .span;
        Ok(InterfaceDecl {
            span: Span::join(start, end),
            name,
            methods,
        })
    }

    /// Parse `type Name { field: type, field2: [type], field3: type?, ... }`
    fn parse_type_decl(&mut self) -> Result<TypeDecl, ParseError> {
        let start = self.expect(&TokenKind::KwType, "Expected 'type'")?.span;
        let (_, name) = self.expect_ident()?;

        self.expect(&TokenKind::LBrace, "Expected '{' after type name")?;

        let mut fields = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let (_, field_name) = self.expect_ident()?;
            self.expect(&TokenKind::Colon, "Expected ':' after type field name")?;
            let type_ann = self.parse_type_annotation()?;
            let optional = self.match_kind(&TokenKind::Question);
            fields.push(TypeField {
                name: field_name,
                type_ann,
                optional,
            });
            let _ = self.match_kind(&TokenKind::Comma);
        }

        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close type")?
            .span;
        Ok(TypeDecl {
            span: Span::join(start, end),
            name,
            fields,
        })
    }

    /// Pre-scan tokens for event names so `emit EventName { ... }` and
    /// type annotations referencing events work.
    fn prescan_event_names(&mut self) {
        for i in 0..self.tokens.len() {
            if matches!(self.tokens[i].kind, TokenKind::KwEvent)
                && let Some(Token {
                    kind: TokenKind::Ident(name),
                    ..
                }) = self.tokens.get(i + 1)
            {
                self.event_names.insert(name.clone());
                // Also register as a struct name so StructInit syntax works
                self.struct_names.insert(name.clone());
            }
        }
    }

    /// Parse `event Name { field1: type, ... on (e) { ... } on (e) where ... { ... } }`
    fn parse_event_decl(&mut self) -> Result<EventDecl, ParseError> {
        let start = self.expect(&TokenKind::KwEvent, "Expected 'event'")?.span;
        let (_, name) = self.expect_ident()?;
        self.expect(&TokenKind::LBrace, "Expected '{' after event name")?;

        let mut fields = Vec::new();
        let mut handlers = Vec::new();

        // Parse fields until we hit `on (...)` or `}`
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let is_on = match &self.peek().kind {
                TokenKind::KwOn => true,
                TokenKind::Ident(s) if s == "on" => true,
                _ => false,
            };
            if is_on && self.tokens.get(self.i + 1).map(|t| &t.kind) == Some(&TokenKind::LParen) {
                break;
            }
            let (_, field_name) = self.expect_ident()?;
            self.expect(&TokenKind::Colon, "Expected ':' after event field name")?;
            let type_ann = self.parse_type_annotation()?;
            // Check for optional marker `?` (e.g. `method: string?`)
            let optional = self.match_kind(&TokenKind::Question);
            fields.push(EventField {
                name: field_name,
                type_ann: Some(type_ann),
                optional,
            });
            // Optional comma or newline separator
            let _ = self.match_kind(&TokenKind::Comma);
        }

        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let is_on = matches!(&self.peek().kind, TokenKind::KwOn)
                || matches!(&self.peek().kind, TokenKind::Ident(s) if s == "on");
            if is_on {
                handlers.push(self.parse_event_handler()?);
                self.consume_opt_semi();
                let _ = self.match_kind(&TokenKind::Comma);
            } else {
                return Err(ParseError {
                    span: self.peek().span,
                    message: "Expected event field or 'on' handler inside event declaration".into(),
                });
            }
        }

        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close event")?
            .span;

        Ok(EventDecl {
            span: Span::join(start, end),
            name,
            fields,
            handlers,
        })
    }

    /// Parse a single event handler:
    /// - Block: `on (param) { body }` or `on (param) where guard { body }`
    /// - Pipeline: `on (param) |> stage |> stage ...`
    fn parse_event_handler(&mut self) -> Result<EventHandler, ParseError> {
        let is_on = matches!(&self.peek().kind, TokenKind::KwOn)
            || matches!(&self.peek().kind, TokenKind::Ident(s) if s == "on");
        if is_on {
            self.next();
        } else {
            return Err(ParseError {
                span: self.peek().span,
                message: "Expected 'on' for event handler".into(),
            });
        }
        let start = self
            .expect(&TokenKind::LParen, "Expected '(' for event handler")?
            .span;
        let (_, param) = self.expect_ident()?;
        self.expect(&TokenKind::RParen, "Expected ')' after handler param")?;

        // Pipeline handler: `(p) |> ...`
        if self.check(&TokenKind::Pipe) {
            // Build a pipe expression: start with Ident(param), chain pipes
            let param_expr = self.mk_expr(start, ExprKind::Ident(param.clone()));
            let pipeline = self.parse_pipeline_chain(param_expr)?;
            let span = Span::join(start, pipeline.span);
            return Ok(EventHandler::Pipeline {
                span,
                param,
                pipeline,
                local_count: 0,
            });
        }

        // Guard: `where condition`
        let guard = if self.match_kind(&TokenKind::KwWhere) {
            Some(self.parse_expr(0)?)
        } else {
            None
        };

        // Body block
        let body = self.parse_block()?;
        let span = Span::join(start, body.span);

        Ok(EventHandler::Block {
            span,
            param,
            guard,
            body,
            local_count: 0,
        })
    }

    /// Parse `|> expr |> expr ...` chain starting from an initial left expression.
    fn parse_pipeline_chain(&mut self, mut left: Expr) -> Result<Expr, ParseError> {
        while self.match_kind(&TokenKind::Pipe) {
            let right = self.parse_expr(13)?; // rbp for pipe
            let span = Span::join(left.span, right.span);
            left = self.mk_expr(span, ExprKind::Pipe(Box::new(left), Box::new(right)));
        }
        Ok(left)
    }

    /// Parse `struct Name { field1, field2: type, ... }`
    /// or `struct Name: Interface1, Interface2 { ... }`
    fn parse_struct_decl(&mut self) -> Result<StructDecl, ParseError> {
        let start = self.expect(&TokenKind::KwStruct, "Expected 'struct'")?.span;
        let (_, name) = self.expect_ident()?;

        // Optional `: Interface1, Interface2` clause
        let mut implements = Vec::new();
        if self.match_kind(&TokenKind::Colon) {
            let (_, first) = self.expect_ident()?;
            implements.push(first);
            while self.match_kind(&TokenKind::Comma) {
                // Peek: if next is an ident, it's more interface names; otherwise stop
                // (could be start of fields)
                if matches!(self.peek().kind, TokenKind::Ident(_)) {
                    let (_, iname) = self.expect_ident()?;
                    implements.push(iname);
                } else {
                    break;
                }
            }
        }

        self.expect(&TokenKind::LBrace, "Expected '{' after struct name")?;

        let mut fields = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            // Stop if we see `model {` — that's the ORM metadata block, not a field.
            if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "model")
                && matches!(
                    self.tokens.get(self.i + 1).map(|t| &t.kind),
                    Some(TokenKind::LBrace)
                )
            {
                break;
            }
            let (_, field_name) = self.expect_ident()?;
            let type_ann = if self.match_kind(&TokenKind::Colon) {
                Some(self.parse_type_annotation()?)
            } else {
                None
            };
            fields.push(StructField {
                name: field_name,
                type_ann,
            });
            if !self.match_kind(&TokenKind::Comma) {
                break;
            }
        }

        // Optional `model { ... }` ORM block.
        let model = if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "model")
            && matches!(
                self.tokens.get(self.i + 1).map(|t| &t.kind),
                Some(TokenKind::LBrace)
            ) {
            self.next(); // consume "model"
            Some(self.parse_model_block()?)
        } else {
            None
        };

        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close struct")?
            .span;
        Ok(StructDecl {
            span: Span::join(start, end),
            name,
            fields,
            implements,
            model,
        })
    }

    /// Parse the `model { ... }` block inside a struct declaration.
    fn parse_model_block(&mut self) -> Result<ModelBlock, ParseError> {
        use std::collections::HashMap;
        self.expect(&TokenKind::LBrace, "Expected '{' after 'model'")?;

        let mut table = String::new();
        let mut field_meta: HashMap<String, FieldMeta> = HashMap::new();
        let mut relations: Vec<RelationDecl> = Vec::new();
        let mut cache: Option<CacheBlock> = None;

        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            // `table "name"` directive
            if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "table") {
                self.next(); // consume "table"
                let (_, t) = self.expect_string()?;
                table = t;
                self.consume_opt_semi();
                continue;
            }

            // `cache { ttl 5m, write evict }` directive (relational cache, §4)
            if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "cache") {
                self.next(); // consume "cache"
                cache = Some(self.parse_model_cache_block()?);
                self.consume_opt_semi();
                continue;
            }

            // `field_name => directive...`
            let (_, field_name) = self.expect_ident()?;
            self.expect(&TokenKind::Arrow, "Expected '=>' in model block")?;

            // What follows the `=>`?
            let directive_name = match &self.peek().kind {
                TokenKind::Ident(s) => s.clone(),
                _ => {
                    return Err(
                        self.error("Expected directive or relation after '=>' in model block")
                    );
                }
            };

            match directive_name.as_str() {
                "has_many" | "belongs_to" | "has_one" => {
                    self.next(); // consume relation keyword
                    self.expect(&TokenKind::LParen, "Expected '(' after relation type")?;
                    let (_, target) = self.expect_ident()?;
                    self.expect(
                        &TokenKind::Comma,
                        "Expected ',' after target type in relation",
                    )?;
                    let (_, fk) = self.expect_string()?;
                    self.expect(&TokenKind::RParen, "Expected ')' to close relation")?;
                    let kind = match directive_name.as_str() {
                        "has_many" => RelationKind::HasMany { target, fk },
                        "belongs_to" => RelationKind::BelongsTo { target, fk },
                        _ => RelationKind::HasOne { target, fk },
                    };
                    relations.push(RelationDecl {
                        field: field_name,
                        kind,
                    });
                }
                "primary_key" => {
                    self.next(); // consume "primary_key"
                    let auto_increment =
                        matches!(&self.peek().kind, TokenKind::Ident(s) if s == "auto_increment");
                    if auto_increment {
                        self.next(); // consume "auto_increment"
                    }
                    field_meta
                        .entry(field_name)
                        .or_default()
                        .directives
                        .push(FieldDirective::PrimaryKey { auto_increment });
                }
                "foreign_key" => {
                    self.next(); // consume "foreign_key"
                    self.expect(&TokenKind::LParen, "Expected '(' after 'foreign_key'")?;
                    let (_, target_type) = self.expect_ident()?;
                    self.expect(&TokenKind::Dot, "Expected '.' in foreign_key(Type.field)")?;
                    let (_, target_field) = self.expect_ident()?;
                    self.expect(&TokenKind::RParen, "Expected ')' to close foreign_key")?;
                    field_meta.entry(field_name).or_default().directives.push(
                        FieldDirective::ForeignKey {
                            target_type,
                            target_field,
                        },
                    );
                }
                _ => {
                    // Accumulate any combination of `unique` and `index` on one line.
                    let meta = field_meta.entry(field_name).or_default();
                    loop {
                        match &self.peek().kind {
                            TokenKind::Ident(s) if s == "unique" => {
                                self.next();
                                meta.directives.push(FieldDirective::Unique);
                            }
                            TokenKind::Ident(s) if s == "index" => {
                                self.next();
                                meta.directives.push(FieldDirective::Index);
                            }
                            _ => break,
                        }
                    }
                }
            }
            self.consume_opt_semi();
        }

        self.expect(&TokenKind::RBrace, "Expected '}' to close model block")?;
        Ok(ModelBlock {
            table,
            field_meta,
            relations,
            cache,
        })
    }

    /// Parse the `cache { ttl 5m, write refresh|evict }` block inside a model.
    fn parse_model_cache_block(&mut self) -> Result<CacheBlock, ParseError> {
        self.expect(&TokenKind::LBrace, "Expected '{' after 'cache'")?;
        let mut cb = CacheBlock::default();

        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let key = match &self.peek().kind {
                TokenKind::Ident(s) => s.clone(),
                _ => {
                    return Err(
                        self.error("Expected a cache option (ttl, write, track) in cache block")
                    );
                }
            };
            self.next(); // consume option name

            match key.as_str() {
                "ttl" => match &self.peek().kind {
                    TokenKind::Duration(v, unit) => {
                        let (v, unit) = (*v, unit.clone());
                        self.next();
                        cb.ttl_ms = Some(duration_to_ms(v, &unit));
                    }
                    _ => return Err(self.error("Expected a duration after 'ttl' (e.g. `ttl 5m`)")),
                },
                "write" => {
                    let (_, mode) = self.expect_ident()?;
                    cb.write = match mode.as_str() {
                        "refresh" => CacheWrite::Refresh,
                        "evict" => CacheWrite::Evict,
                        other => {
                            return Err(self.error(&format!(
                                "Unknown cache write strategy '{other}' (expected refresh or evict)"
                            )));
                        }
                    };
                }
                "track" => {
                    let (_, mode) = self.expect_ident()?;
                    cb.track = match mode.as_str() {
                        "auto" => CacheTrack::Auto,
                        "hook" => CacheTrack::Hook,
                        "trigger" => CacheTrack::Trigger,
                        "off" => CacheTrack::Off,
                        other => {
                            return Err(self.error(&format!(
                                "Unknown cache track mode '{other}' (expected auto, hook, trigger, off)"
                            )));
                        }
                    };
                }
                other => {
                    return Err(self.error(&format!(
                        "Unknown cache option '{other}' (expected ttl, write, track)"
                    )));
                }
            }

            // Options may be separated by `,` or a newline/`;`.
            if self.check(&TokenKind::Comma) {
                self.next();
            }
            self.consume_opt_semi();
        }

        self.expect(&TokenKind::RBrace, "Expected '}' to close cache block")?;
        Ok(cb)
    }

    /// Parse the top-level `database { url: expr [max_connections: expr] }` block.
    fn parse_database_decl(&mut self) -> Result<DatabaseConfig, ParseError> {
        let start = self.peek().span; // span of the "database" ident (already consumed by caller)
        self.expect(&TokenKind::LBrace, "Expected '{' after 'database'")?;

        let mut url_expr: Option<Expr> = None;
        let mut max_connections_expr: Option<Expr> = None;

        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let (_, key) = self.expect_ident()?;
            self.expect(
                &TokenKind::Colon,
                "Expected ':' after key in database block",
            )?;
            let val = self.parse_expr(0)?;
            if key == "url" {
                url_expr = Some(val);
            } else if key == "max_connections" {
                max_connections_expr = Some(val);
            }
            // pool and other keys are parsed but currently ignored at runtime
            self.consume_opt_semi();
        }

        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close database block")?
            .span;

        let url_expr = url_expr.ok_or_else(|| ParseError {
            span: start,
            message: "database block is missing 'url' field".into(),
        })?;

        Ok(DatabaseConfig {
            span: Span::join(start, end),
            url_expr,
            max_connections_expr,
        })
    }

    // ── Generic config system ─────────────────────────────────────────────

    /// Parse a top-level `config <kind> [<name>] { ... }` declaration.
    /// The `config` keyword has already been consumed by the caller.
    fn parse_config_decl(&mut self) -> Result<crate::ast::ConfigDecl, ParseError> {
        use crate::ast::ConfigDecl;

        let start = self.peek().span;

        // Expect the config kind (mail, database, cache, …)
        let (_, kind) = self.expect_ident()?;

        // Optional name — present when the next token is an ident/contextual ident
        // and NOT a `{`.
        let name: Option<String> = if !self.check(&TokenKind::LBrace) {
            // Next token is not '{', try to parse an optional label ident.
            // Must be a plain ident or contextual ident.
            let is_ident = matches!(&self.peek().kind, TokenKind::Ident(_))
                || self.peek().kind.as_contextual_ident().is_some();
            if is_ident {
                let (_, n) = self.expect_ident()?;
                const RESERVED_CONFIG_NAMES: &[&str] = &["default", "test", "memory", "mock"];
                if RESERVED_CONFIG_NAMES.contains(&n.as_str()) {
                    return Err(ParseError {
                        span: start,
                        message: format!(
                            "E-CONFIG-011: '{}' is a reserved config name and cannot be used",
                            n
                        ),
                    });
                }
                Some(n)
            } else {
                None
            }
        } else {
            None
        };

        self.expect(&TokenKind::LBrace, "Expected '{' after config declaration")?;
        let entries = self.parse_config_body()?;
        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close config block")?
            .span;

        Ok(ConfigDecl {
            span: Span::join(start, end),
            kind,
            name,
            entries,
            test_only: false, // set by caller for #[test] config
        })
    }

    /// Parse the body of a `config { }` block: a sequence of fields and sub-blocks.
    ///
    /// Fields:    `key: <expr>`
    /// Sub-blocks: `<name> { <entries>* }` or `<name> <label> { <entries>* }`
    fn parse_config_body(&mut self) -> Result<Vec<crate::ast::ConfigEntry>, ParseError> {
        use crate::ast::ConfigEntry;

        let mut entries = Vec::new();

        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            // Consume optional semicolons between entries
            if self.match_kind(&TokenKind::Semi) {
                continue;
            }

            // Each entry starts with a key identifier (or contextual keyword like `from`).
            let (_, key) = self.expect_ident()?;

            if self.check(&TokenKind::Colon) {
                // ── Field: key: <expr> ──────────────────────────────
                self.next(); // consume ':'
                let value = self.parse_expr(0)?;
                Self::validate_config_value(&value)?;
                entries.push(ConfigEntry::Field { key, value });
                self.consume_opt_semi();
            } else if self.check(&TokenKind::LBrace) {
                // ── Sub-block without label: smtp { ... } ───────────
                self.next(); // consume '{'
                let sub_entries = self.parse_config_body()?;
                self.expect(&TokenKind::RBrace, "Expected '}' to close sub-block")?;
                entries.push(ConfigEntry::Block {
                    name: key,
                    label: None,
                    entries: sub_entries,
                });
                self.consume_opt_semi();
            } else {
                // ── Sub-block with optional label: incoming support { ... } ──
                let is_ident = matches!(&self.peek().kind, TokenKind::Ident(_))
                    || self.peek().kind.as_contextual_ident().is_some();
                if is_ident {
                    let (_, label) = self.expect_ident()?;
                    self.expect(
                        &TokenKind::LBrace,
                        "Expected '{' after sub-block label in config",
                    )?;
                    let sub_entries = self.parse_config_body()?;
                    self.expect(&TokenKind::RBrace, "Expected '}' to close sub-block")?;
                    entries.push(ConfigEntry::Block {
                        name: key,
                        label: Some(label),
                        entries: sub_entries,
                    });
                    self.consume_opt_semi();
                } else {
                    return Err(ParseError {
                        span: self.peek().span,
                        message: format!(
                            "Expected ':', '{{', or a sub-block label after config key '{key}'"
                        ),
                    });
                }
            }
        }

        Ok(entries)
    }

    /// Validate that an expression inside a `config` block is purely declarative.
    /// Only string/number/bool/null literals, array/object literals,
    /// env() and secret() calls are permitted. (E-CONFIG-010)
    fn validate_config_value(expr: &crate::ast::Expr) -> Result<(), ParseError> {
        use crate::ast::ExprKind;
        match &expr.kind {
            ExprKind::Str(_) | ExprKind::Number(_) | ExprKind::Bool(_) | ExprKind::Null => Ok(()),

            // env("KEY") / env("KEY", "fallback") / secret("KEY")
            ExprKind::Call(callee, args) => {
                if let ExprKind::Ident(name) = &callee.kind
                    && (name == "env" || name == "secret") {
                        // Validate that all arguments are also declarative
                        for arg in args {
                            Self::validate_config_value(arg.expr())?;
                        }
                        return Ok(());
                    }
                Err(ParseError {
                    span: expr.span,
                    message: "E-CONFIG-010: non-declarative expression in config block. \
                              Only literals, env(), and secret() are allowed."
                        .into(),
                })
            }

            // Array literal: [item, item, ...]
            ExprKind::List(items) => {
                for item in items {
                    Self::validate_config_value(item)?;
                }
                Ok(())
            }

            // Map / object literal: { key: value, ... }
            ExprKind::Map(pairs) => {
                for (_, v) in pairs {
                    Self::validate_config_value(v)?;
                }
                Ok(())
            }

            // Negation is allowed for negative numbers
            ExprKind::Unary(crate::ast::UnOp::Neg, inner) => Self::validate_config_value(inner),

            // Anything else is non-declarative
            _ => Err(ParseError {
                span: expr.span,
                message: "E-CONFIG-010: non-declarative expression in config block. \
                          Only literals, env(), and secret() are allowed."
                    .into(),
            }),
        }
    }

    /// Parse `fn (receiver: Type) method_name(params...) { body }`
    fn parse_method_decl(&mut self) -> Result<MethodDecl, ParseError> {
        let start = self.expect(&TokenKind::KwFn, "Expected 'fn'")?.span;

        // Parse receiver: (name: Type)
        self.expect(&TokenKind::LParen, "Expected '(' for receiver")?;
        let (_, receiver_name) = self.expect_ident()?;
        self.expect(&TokenKind::Colon, "Expected ':' after receiver name")?;
        let (_, receiver_type) = self.expect_ident()?;
        self.expect(&TokenKind::RParen, "Expected ')' after receiver type")?;

        // Method name
        let (_, name) = self.expect_ident()?;

        // Parameters
        self.expect(&TokenKind::LParen, "Expected '(' after method name")?;
        let mut params = Vec::new();
        if !self.check(&TokenKind::RParen) {
            loop {
                params.push(self.parse_param()?);
                if self.match_kind(&TokenKind::Comma) {
                    continue;
                }
                break;
            }
        }
        self.expect(&TokenKind::RParen, "Expected ')' after method params")?;

        // Optional return type, same `: T` syntax as free functions.
        let return_type = if self.match_kind(&TokenKind::Colon) {
            Some(self.parse_type_annotation()?)
        } else {
            None
        };

        let body = self.parse_block()?;
        let span = Span::join(start, body.span);

        Ok(MethodDecl {
            span,
            receiver_name,
            receiver_type,
            name,
            params,
            return_type,
            body,
            local_count: 0,
        })
    }

    /// Parse `StructName { field: expr, ... }`
    fn parse_struct_init(&mut self, start: Span, name: String) -> Result<Expr, ParseError> {
        self.expect(&TokenKind::LBrace, "Expected '{'")?;

        let mut fields = Vec::new();
        if !self.check(&TokenKind::RBrace) {
            loop {
                let (_, field_name) = self.expect_ident()?;
                self.expect(&TokenKind::Colon, "Expected ':' in struct field")?;
                let value = self.parse_expr(0)?;
                fields.push((field_name, value));
                if self.match_kind(&TokenKind::Comma) {
                    continue;
                }
                break;
            }
        }

        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close struct init")?
            .span;
        Ok(self.mk_expr(Span::join(start, end), ExprKind::StructInit(name, fields)))
    }

    /// Parse a single parameter: `name` or `name: type`
    fn parse_param(&mut self) -> Result<Param, ParseError> {
        let (_, name) = self.expect_ident()?;
        let type_ann = if self.match_kind(&TokenKind::Colon) {
            Some(self.parse_type_annotation()?)
        } else {
            None
        };
        Ok(Param { name, type_ann })
    }

    /// Parse a parenthesised  parameter list: `(a, b: int, c)` → `Vec<Param>`.
    fn parse_paren_params(&mut self) -> Result<Vec<Param>, ParseError> {
        self.expect(&TokenKind::LParen, "Expected '(' before parameters")?;
        let mut params = Vec::new();
        if !self.check(&TokenKind::RParen) {
            loop {
                params.push(self.parse_param()?);
                if self.match_kind(&TokenKind::Comma) {
                    continue;
                }
                break;
            }
        }
        self.expect(&TokenKind::RParen, "Expected ')' after parameters")?;
        Ok(params)
    }

    /// Parse a type annotation keyword: str | string | int | float | num | number |
    /// bool | boolean | bytes | [type] | list | map | any | upload | TypeName | StructName
    fn parse_type_annotation(&mut self) -> Result<TypeAnnotation, ParseError> {
        if self.match_kind(&TokenKind::LBracket) {
            let inner = self.parse_type_annotation()?;
            self.expect(&TokenKind::RBracket, "Expected ']' to close array type")?;
            return Ok(TypeAnnotation::Array(Box::new(inner)));
        }

        let (_, ident) = self.expect_ident()?;
        match ident.as_str() {
            "str" | "string" => Ok(TypeAnnotation::Str),
            "int" => Ok(TypeAnnotation::Int),
            "float" => Ok(TypeAnnotation::Float),
            "num" | "number" => Ok(TypeAnnotation::Num),
            "bool" | "boolean" => Ok(TypeAnnotation::Bool),
            "bytes" => Ok(TypeAnnotation::Bytes),
            "list" => Ok(TypeAnnotation::List),
            "map" | "object" => Ok(TypeAnnotation::Map),
            "any" => Ok(TypeAnnotation::Any),
            "upload" => Ok(TypeAnnotation::Upload),
            other => {
                if self.type_names.contains(other) {
                    Ok(TypeAnnotation::Type(other.to_string()))
                } else if self.struct_names.contains(other)
                    || self.interface_names.contains(other)
                    || self.provider_names.contains(other)
                {
                    // Interface names are represented as Struct type annotations;
                    // the runtime differentiates them via the FunctionRegistry.
                    // Provider names also resolve here so `(ctx: ProviderName)` works in routes.
                    Ok(TypeAnnotation::Struct(other.to_string()))
                } else {
                    Err(self.error(&format!(
                        "Unknown type '{}'. Expected: str, string, int, float, num, number, bool, boolean, bytes, list, map, any, upload, [type], or a declared type",
                        other
                    )))
                }
            }
        }
    }

    fn parse_fn_decl(&mut self) -> Result<FnDecl, ParseError> {
        // Optional `memo` modifier before `fn`
        let memo = self.match_kind(&TokenKind::KwMemo);

        // Optional `stream` modifier: `stream fn name(...) { emit ... }`
        // desugars to `fn name(...) { return stream { <body> } }`
        let is_stream_fn = self.match_kind(&TokenKind::KwStream);

        let start = self.expect(&TokenKind::KwFn, "Expected 'fn'")?.span;
        let (_, name) = self.expect_ident()?;

        self.expect(&TokenKind::LParen, "Expected '(' after function name")?;

        let mut params = Vec::new();
        if !self.check(&TokenKind::RParen) {
            loop {
                params.push(self.parse_param()?);
                if self.match_kind(&TokenKind::Comma) {
                    continue;
                }
                break;
            }
        }
        self.expect(&TokenKind::RParen, "Expected ')' after parameters")?;

        let return_type = if self.match_kind(&TokenKind::Colon) {
            Some(self.parse_type_annotation()?)
        } else {
            None
        };

        let body = self.parse_block()?;
        let span = Span::join(start, body.span);

        // Desugar `stream fn`: wrap the parsed body in `return stream { <body> }`
        let body = if is_stream_fn {
            let stream_expr = self.mk_expr(body.span, ExprKind::Stream(body.clone()));
            let return_stmt = Stmt::Return {
                span: body.span,
                value: stream_expr,
            };
            Block {
                span: body.span,
                stmts: vec![return_stmt],
            }
        } else {
            body
        };

        Ok(FnDecl {
            span,
            name,
            params,
            return_type,
            has_defer: crate::ast::block_has_defer(&body),
            body,
            local_count: 0,
            memo,
        })
    }

    // ── Client Trait Parsing ──────────────────────────────────────

    fn parse_client_decl(&mut self) -> Result<ClientDecl, ParseError> {
        let start = self.expect(&TokenKind::KwClient, "Expected 'client'")?.span;
        let (_, name) = self.expect_ident()?;
        self.expect(&TokenKind::LBrace, "Expected '{' after client name")?;

        // Parse base URL: `base: "https://..."`
        let base_url = if self.check_ident("base") {
            self.next(); // consume "base"
            self.expect(&TokenKind::Colon, "Expected ':' after 'base'")?;
            self.parse_expr(0)?
        } else {
            return Err(self.error("Expected 'base:' as first field in client block"));
        };
        self.consume_opt_semi();

        // Parse optional shared headers block: `headers { "Key": expr, ... }`
        let mut headers = Vec::new();
        if self.check(&TokenKind::KwHeaders) {
            self.next(); // consume "headers"
            self.expect(&TokenKind::LBrace, "Expected '{' after headers")?;
            while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                let (_, key) = self.expect_string()?;
                self.expect(&TokenKind::Colon, "Expected ':' after header key")?;
                let val = self.parse_expr(0)?;
                headers.push((key, val));
                let _ = self.match_kind(&TokenKind::Comma);
            }
            self.expect(&TokenKind::RBrace, "Expected '}' to close headers block")?;
        }

        // Parse endpoint declarations: `verb methodName("/path") { contract }`
        let mut endpoints = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            if self.peek().kind.is_route_method() {
                endpoints.push(self.parse_client_endpoint()?);
                self.consume_opt_semi();
            } else if self.match_kind(&TokenKind::Semi) {
                continue;
            } else {
                return Err(self.error(
                    "Expected endpoint declaration (get/post/put/patch/delete) inside client block",
                ));
            }
        }

        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close client")?
            .span;
        Ok(ClientDecl {
            span: Span::join(start, end),
            name,
            base_url,
            headers,
            endpoints,
        })
    }

    fn parse_client_endpoint(&mut self) -> Result<ClientEndpoint, ParseError> {
        let (mspan, method) = self.parse_http_method()?;
        let (_, endpoint_name) = self.expect_ident()?;
        self.expect(&TokenKind::LParen, "Expected '(' after endpoint name")?;
        let (_, path) = self.expect_string()?;
        self.expect(&TokenKind::RParen, "Expected ')' after path")?;

        let path_params = self.parse_path_param(&path)?;

        self.expect(&TokenKind::LBrace, "Expected '{' to open endpoint contract")?;
        let contract = self.parse_endpoint_contract()?;
        let end = self
            .expect(
                &TokenKind::RBrace,
                "Expected '}' to close endpoint contract",
            )?
            .span;

        Ok(ClientEndpoint {
            span: Span::join(mspan, end),
            method,
            name: endpoint_name,
            path,
            path_params,
            contract,
        })
    }

    fn parse_endpoint_contract(&mut self) -> Result<EndpointContract, ParseError> {
        let mut contract = EndpointContract::default();

        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let peeked = self.peek().kind.clone();
            let section_name =
                match &peeked {
                    TokenKind::Ident(s) => s.clone(),
                    TokenKind::KwHeaders => "headers".to_string(),
                    _ => return Err(self.error(
                        "Expected contract section (params, query, body, form, headers, expect)",
                    )),
                };

            match section_name.as_str() {
                "params" | "query" | "body" | "form" => {
                    self.next(); // consume section name
                    self.expect(&TokenKind::Colon, &format!("Expected ':' after '{}'", section_name))?;
                    self.expect(&TokenKind::LBrace, &format!("Expected '{{' to open {}", section_name))?;
                    let fields = self.parse_contract_fields()?;
                    self.expect(&TokenKind::RBrace, &format!("Expected '}}' to close {}", section_name))?;
                    match section_name.as_str() {
                        "params" => contract.params = fields,
                        "query" => contract.query = fields,
                        "body" => contract.body = fields,
                        "form" => contract.form = fields,
                        _ => unreachable!(),
                    }
                }
                "headers" => {
                    self.next(); // consume "headers"
                    self.expect(&TokenKind::Colon, "Expected ':' after 'headers'")?;
                    self.expect(&TokenKind::LBrace, "Expected '{' to open headers")?;
                    let fields = self.parse_contract_fields()?;
                    self.expect(&TokenKind::RBrace, "Expected '}' to close headers")?;
                    contract.headers = fields;
                }
                "expect" => {
                    self.next(); // consume "expect"
                    self.expect(&TokenKind::Colon, "Expected ':' after 'expect'")?;
                    let (_, type_name) = self.expect_ident()?;
                    contract.expect_type = Some(type_name);
                }
                _ => return Err(self.error(&format!("Unknown contract section '{}'. Expected params, query, body, form, headers, or expect", section_name))),
            }
            self.consume_opt_semi();
        }

        Ok(contract)
    }

    fn parse_contract_fields(&mut self) -> Result<Vec<ContractField>, ParseError> {
        let mut fields = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let (_, field_name) = self.expect_ident()?;
            self.expect(&TokenKind::Colon, "Expected ':' after field name")?;
            let type_ann = self.parse_type_annotation()?;
            let optional = self.match_kind(&TokenKind::Question);
            fields.push(ContractField {
                name: field_name,
                type_ann,
                optional,
            });
            let _ = self.match_kind(&TokenKind::Comma);
        }
        Ok(fields)
    }

    /// Check if the current token is an identifier with the given name.
    /// Also matches contextual keywords (e.g. `with`, `without`, `group`, `middleware`).
    fn check_ident(&self, name: &str) -> bool {
        match &self.peek().kind {
            TokenKind::Ident(s) => s == name,
            other => other.as_contextual_ident() == Some(name),
        }
    }

    fn parse_server_decl(&mut self) -> Result<crate::ast::VirtualServerDecl, ParseError> {
        use crate::ast::ConfigEntry;

        let start = self.expect(&TokenKind::KwServer, "Expected 'server'")?.span;
        let mut hosts = Vec::new();
        let mut fallback = true;

        // V2 forms:
        //   server "example.com" { ... }
        //   server ["example.com", "www.example.com"] { ... }
        //   server { ... }
        if matches!(self.peek().kind, TokenKind::Str(_)) {
            let (_, host) = self.expect_string()?;
            hosts.push(host);
            fallback = false;
        } else if self.check(&TokenKind::LBracket) {
            self.next(); // consume '['
            fallback = false;
            while !self.check(&TokenKind::RBracket) && !self.check(&TokenKind::Eof) {
                let (_, host) = self.expect_string()?;
                hosts.push(host);
                if !self.match_kind(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(
                &TokenKind::RBracket,
                "Expected ']' to close server host list",
            )?;
        }

        self.expect(&TokenKind::LBrace, "Expected '{' after server")?;

        // Optional state block: state { name = expr; ... }
        let mut state = Vec::new();
        if self.match_kind(&TokenKind::KwState) {
            self.expect(&TokenKind::LBrace, "Expected '{' after state")?;
            while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                let (_, name) = self.expect_ident()?;
                self.expect(&TokenKind::Eq, "Expected '=' after state variable name")?;
                let init = self.parse_expr(0)?;
                self.consume_opt_semi();
                state.push(StateVar { name, init });
            }
            self.expect(&TokenKind::RBrace, "Expected '}' to close state block")?;
        }

        // Optional telemetry block: telemetry { service_name: "...", exporter: console(), ... }
        let mut telemetry = None;
        if self.match_kind(&TokenKind::KwTelemetry) {
            telemetry = Some(self.parse_telemetry_config()?);
        }

        let mut routes = Vec::new();
        let mut ws_routes = Vec::new();
        let mut graphql = Vec::new();
        let mut statics = Vec::new();
        let mut middlewares = Vec::new();
        let mut lifecycle_handlers = Vec::new();
        let mut config: Option<Vec<ConfigEntry>> = None;
        let mut security: Option<Vec<ConfigEntry>> = None;

        // Parse server items, flattening groups into the top-level lists
        self.parse_server_items(
            "",
            &[],
            &hosts,
            fallback,
            &mut routes,
            &mut ws_routes,
            &mut graphql,
            &mut statics,
            &mut middlewares,
            &mut lifecycle_handlers,
            &mut config,
            &mut security,
            true,
        )?;

        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close server")?
            .span;
        let server = ServerDecl {
            span: Span::join(start, end),
            config: config.unwrap_or_default(),
            security: security.unwrap_or_default(),
            state,
            routes,
            ws_routes,
            graphql,
            statics,
            middlewares,
            telemetry,
            lifecycle_handlers,
        };

        Ok(crate::ast::VirtualServerDecl {
            span: server.span,
            hosts,
            fallback,
            server,
        })
    }

    /// Parse `telemetry { service_name: "...", exporter: console(), ... }` config block.
    fn parse_telemetry_config(&mut self) -> Result<crate::ast::TelemetryConfig, ParseError> {
        use crate::ast::{TelemetryConfig, TelemetryExporter};

        self.expect(&TokenKind::LBrace, "Expected '{' after telemetry")?;

        let mut service_name = String::from("ryo-app");
        let mut exporter = TelemetryExporter::Console;
        let mut sampling: Option<f64> = None;
        let mut file_path: Option<String> = None;
        let mut traces_exporter: Option<TelemetryExporter> = None;
        let mut metrics_exporter: Option<TelemetryExporter> = None;
        let mut logs_exporter: Option<TelemetryExporter> = None;
        let mut resource: Option<Vec<(String, String)>> = None;
        let mut enabled: Option<bool> = None;
        let mut silent: Option<bool> = None;

        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let (_, key) = self.expect_ident()?;
            self.expect(&TokenKind::Colon, &format!("Expected ':' after '{}'", key))?;

            match key.as_str() {
                "service_name" => {
                    if let TokenKind::Str(s) = &self.peek().kind.clone() {
                        service_name = s.clone();
                        self.next();
                    } else {
                        return Err(ParseError {
                            span: self.peek().span,
                            message: "Expected string for service_name".into(),
                        });
                    }
                }
                "sampling" => {
                    if let TokenKind::Number(n) = self.peek().kind {
                        sampling = Some(n);
                        self.next();
                    } else {
                        return Err(ParseError {
                            span: self.peek().span,
                            message: "Expected number for sampling".into(),
                        });
                    }
                }
                "enabled" => match &self.peek().kind {
                    TokenKind::KwTrue => {
                        enabled = Some(true);
                        self.next();
                    }
                    TokenKind::KwFalse => {
                        enabled = Some(false);
                        self.next();
                    }
                    _ => {
                        return Err(ParseError {
                            span: self.peek().span,
                            message: "Expected true or false for enabled".into(),
                        });
                    }
                },
                "silent" => match &self.peek().kind {
                    TokenKind::KwTrue => {
                        silent = Some(true);
                        self.next();
                    }
                    TokenKind::KwFalse => {
                        silent = Some(false);
                        self.next();
                    }
                    _ => {
                        return Err(ParseError {
                            span: self.peek().span,
                            message: "Expected true or false for silent".into(),
                        });
                    }
                },
                "resource" => {
                    // Parse resource: { "key": "value", ... }
                    self.expect(&TokenKind::LBrace, "Expected '{' for resource")?;
                    let mut attrs = Vec::new();
                    while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                        let rk = if let TokenKind::Str(s) = &self.peek().kind.clone() {
                            let s = s.clone();
                            self.next();
                            s
                        } else {
                            let (_, ident) = self.expect_ident()?;
                            ident
                        };
                        self.expect(&TokenKind::Colon, "Expected ':' in resource attribute")?;
                        if let TokenKind::Str(rv) = &self.peek().kind.clone() {
                            attrs.push((rk, rv.clone()));
                            self.next();
                        } else {
                            // Skip non-string values
                            self.parse_expr(0)?;
                        }
                        self.match_kind(&TokenKind::Comma);
                    }
                    self.expect(&TokenKind::RBrace, "Expected '}' to close resource")?;
                    resource = Some(attrs);
                }
                "exporter" | "traces" | "metrics" | "logs" => {
                    let parsed_exporter = self.parse_exporter_value(&mut file_path, &mut silent)?;
                    match key.as_str() {
                        "exporter" => exporter = parsed_exporter,
                        "traces" => traces_exporter = Some(parsed_exporter),
                        "metrics" => metrics_exporter = Some(parsed_exporter),
                        "logs" => logs_exporter = Some(parsed_exporter),
                        _ => unreachable!(),
                    }
                }
                _ => {
                    // Skip unknown keys
                    self.parse_expr(0)?;
                }
            }
            self.consume_opt_semi();
            // Optional comma between fields
            self.match_kind(&TokenKind::Comma);
        }

        self.expect(&TokenKind::RBrace, "Expected '}' to close telemetry")?;

        Ok(TelemetryConfig {
            service_name,
            exporter,
            sampling,
            file_path,
            traces_exporter,
            metrics_exporter,
            logs_exporter,
            resource,
            enabled,
            silent,
        })
    }

    /// Parse a single exporter value: `console()`, `otlp("url")`, `otlp_grpc("url")`, `prometheus({ port: N })`
    fn parse_exporter_value(
        &mut self,
        file_path: &mut Option<String>,
        silent: &mut Option<bool>,
    ) -> Result<crate::ast::TelemetryExporter, ParseError> {
        use crate::ast::{PrometheusConfig, TelemetryExporter};

        let (_, exp_name) = self.expect_ident()?;
        self.expect(&TokenKind::LParen, "Expected '(' after exporter name")?;

        let result = match exp_name.as_str() {
            "console" => {
                if self.check(&TokenKind::LBrace) {
                    self.next();
                    while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                        let (_, cfg_key) = self.expect_ident()?;
                        self.expect(&TokenKind::Colon, "Expected ':' in exporter config")?;
                        if cfg_key == "file" {
                            if let TokenKind::Str(s) = &self.peek().kind.clone() {
                                *file_path = Some(s.clone());
                                self.next();
                            }
                        } else if cfg_key == "silent" {
                            match &self.peek().kind {
                                TokenKind::KwTrue => {
                                    *silent = Some(true);
                                    self.next();
                                }
                                TokenKind::KwFalse => {
                                    *silent = Some(false);
                                    self.next();
                                }
                                _ => {
                                    self.parse_expr(0)?;
                                }
                            }
                        } else {
                            self.parse_expr(0)?;
                        }
                        self.match_kind(&TokenKind::Comma);
                    }
                    self.expect(&TokenKind::RBrace, "Expected '}' to close exporter config")?;
                    TelemetryExporter::ConsoleFile(file_path.clone().unwrap_or_default())
                } else {
                    TelemetryExporter::Console
                }
            }
            "otlp" | "otlp_grpc" => {
                let is_grpc = exp_name == "otlp_grpc";
                let config = self.parse_otlp_config()?;
                if is_grpc {
                    TelemetryExporter::OtlpGrpc(config)
                } else {
                    TelemetryExporter::Otlp(config)
                }
            }
            "prometheus" => {
                // Parse prometheus({ port: 9090 })
                self.expect(&TokenKind::LBrace, "Expected '{' for prometheus config")?;
                let mut port: u16 = 9090;
                while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                    let (_, cfg_key) = self.expect_ident()?;
                    self.expect(&TokenKind::Colon, "Expected ':' in prometheus config")?;
                    if cfg_key == "port" {
                        if let TokenKind::Number(n) = self.peek().kind {
                            port = n as u16;
                            self.next();
                        }
                    } else {
                        self.parse_expr(0)?;
                    }
                    self.match_kind(&TokenKind::Comma);
                }
                self.expect(
                    &TokenKind::RBrace,
                    "Expected '}' to close prometheus config",
                )?;
                TelemetryExporter::Prometheus(PrometheusConfig { port })
            }
            _ => {
                return Err(ParseError {
                    span: self.peek().span,
                    message: format!(
                        "Unknown exporter '{}'. Supported: console, otlp, otlp_grpc, prometheus",
                        exp_name
                    ),
                });
            }
        };

        self.expect(&TokenKind::RParen, "Expected ')' after exporter")?;
        Ok(result)
    }

    /// Parse OTLP config: either a simple URL string or a config object.
    /// `otlp("http://localhost:4318")` or `otlp({ endpoint: "...", headers: { ... }, ... })`
    fn parse_otlp_config(&mut self) -> Result<crate::ast::OtlpConfig, ParseError> {
        use crate::ast::OtlpConfig;

        if let TokenKind::Str(url) = &self.peek().kind.clone() {
            // Simple URL form: otlp("http://localhost:4318")
            let endpoint = url.clone();
            self.next();
            return Ok(OtlpConfig {
                endpoint,
                headers: None,
                timeout_ms: None,
                batch_size: None,
                flush_interval_ms: None,
                compression: None,
            });
        }

        // Object form: otlp({ endpoint: "...", headers: { ... }, timeout: N, ... })
        self.expect(
            &TokenKind::LBrace,
            "Expected string URL or '{' for otlp config",
        )?;

        let mut endpoint = String::new();
        let mut headers: Option<Vec<(String, String)>> = None;
        let mut timeout_ms: Option<u64> = None;
        let mut batch_size: Option<u32> = None;
        let mut flush_interval_ms: Option<u64> = None;
        let mut compression: Option<String> = None;

        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let (_, cfg_key) = self.expect_ident()?;
            self.expect(
                &TokenKind::Colon,
                &format!("Expected ':' after '{}'", cfg_key),
            )?;

            match cfg_key.as_str() {
                "endpoint" => {
                    if let TokenKind::Str(s) = &self.peek().kind.clone() {
                        endpoint = s.clone();
                        self.next();
                    }
                }
                "headers" => {
                    self.expect(&TokenKind::LBrace, "Expected '{' for headers")?;
                    let mut hdrs = Vec::new();
                    while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                        let hk = if let TokenKind::Str(s) = &self.peek().kind.clone() {
                            let s = s.clone();
                            self.next();
                            s
                        } else {
                            let (_, ident) = self.expect_ident()?;
                            ident
                        };
                        self.expect(&TokenKind::Colon, "Expected ':' in header")?;
                        if let TokenKind::Str(hv) = &self.peek().kind.clone() {
                            hdrs.push((hk, hv.clone()));
                            self.next();
                        } else {
                            self.parse_expr(0)?;
                        }
                        self.match_kind(&TokenKind::Comma);
                    }
                    self.expect(&TokenKind::RBrace, "Expected '}' to close headers")?;
                    headers = Some(hdrs);
                }
                "timeout" => {
                    if let TokenKind::Number(n) = self.peek().kind {
                        timeout_ms = Some(n as u64);
                        self.next();
                    }
                }
                "batch_size" => {
                    if let TokenKind::Number(n) = self.peek().kind {
                        batch_size = Some(n as u32);
                        self.next();
                    }
                }
                "flush_interval" => {
                    if let TokenKind::Number(n) = self.peek().kind {
                        flush_interval_ms = Some(n as u64);
                        self.next();
                    }
                }
                "compression" => {
                    if let TokenKind::Str(s) = &self.peek().kind.clone() {
                        compression = Some(s.clone());
                        self.next();
                    }
                }
                _ => {
                    self.parse_expr(0)?;
                }
            }
            self.match_kind(&TokenKind::Comma);
        }
        self.expect(&TokenKind::RBrace, "Expected '}' to close otlp config")?;

        Ok(OtlpConfig {
            endpoint,
            headers,
            timeout_ms,
            batch_size,
            flush_interval_ms,
            compression,
        })
    }

    /// Recursively parse server items (routes, ws, static, use, group).
    /// Groups are flattened: path prefixes are concatenated and middleware context is inherited.
    fn parse_server_items(
        &mut self,
        prefix: &str,
        inherited_mw: &[MiddlewareRef],
        host_targets: &[String],
        fallback_host: bool,
        routes: &mut Vec<RouteDecl>,
        ws_routes: &mut Vec<WsRouteDecl>,
        graphql: &mut Vec<GraphqlDecl>,
        statics: &mut Vec<StaticDir>,
        global_mw: &mut Vec<MiddlewareRef>,
        lifecycle_handlers: &mut Vec<crate::ast::LifecycleHandler>,
        server_config: &mut Option<Vec<crate::ast::ConfigEntry>>,
        server_security: &mut Option<Vec<crate::ast::ConfigEntry>>,
        allow_server_config: bool,
    ) -> Result<(), ParseError> {
        // Track middleware accumulated in this scope (inherited + local `use`s)
        let mut scope_mw: Vec<MiddlewareRef> = inherited_mw.to_vec();

        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            if self.peek().kind.is_route_method() {
                let mut route = self.parse_route_decl()?;
                // Apply path prefix
                route.path = join_path(prefix, &route.path);
                route.host_targets = host_targets.to_vec();
                route.fallback_host = fallback_host;
                // Record inherited middleware for this route
                route.inherited_mw = scope_mw.clone();
                routes.push(route);
                self.consume_opt_semi();
            } else if self.check(&TokenKind::KwWs) {
                let mut ws = self.parse_ws_route_decl()?;
                ws.path = join_path(prefix, &ws.path);
                ws.host_targets = host_targets.to_vec();
                ws.fallback_host = fallback_host;
                ws_routes.push(ws);
                self.consume_opt_semi();
            } else if self.check_ident("graphql") {
                let mut gql = self.parse_graphql_decl()?;
                gql.path = join_path(prefix, &gql.path);
                gql.host_targets = host_targets.to_vec();
                gql.fallback_host = fallback_host;
                graphql.push(gql);
                self.consume_opt_semi();
            } else if self.check(&TokenKind::KwStatic) {
                statics.push(self.parse_static_dir()?);
                self.consume_opt_semi();
            } else if self.check(&TokenKind::KwConfig) {
                if !allow_server_config {
                    return Err(ParseError {
                        span: self.peek().span,
                        message:
                            "`config { ... }` is only allowed at the top level of `server { ... }`"
                                .into(),
                    });
                }
                if server_config.is_some() {
                    return Err(ParseError {
                        span: self.peek().span,
                        message: "E-SERVER-CONFIG-001: only one `config { ... }` block is allowed inside `server { ... }`".into(),
                    });
                }
                *server_config = Some(self.parse_server_config_block()?);
                self.consume_opt_semi();
            } else if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "security") {
                if !allow_server_config {
                    return Err(ParseError {
                        span: self.peek().span,
                        message:
                            "`security { ... }` is only allowed at the top level of `server { ... }`"
                                .into(),
                    });
                }
                if server_security.is_some() {
                    return Err(ParseError {
                        span: self.peek().span,
                        message: "RYO_SEC_007: E_SERVER_SECURITY_DUPLICATE: only one `security { ... }` block is allowed inside `server { ... }`".into(),
                    });
                }
                *server_security = Some(self.parse_server_security_block()?);
                self.consume_opt_semi();
            } else if self.check(&TokenKind::KwUse) {
                let mw_ref = self.parse_middleware_use()?;
                // Track in both the scope chain and the global list (for top-level uses)
                if prefix.is_empty() && inherited_mw.is_empty() {
                    global_mw.push(mw_ref.clone());
                }
                scope_mw.push(mw_ref);
                self.consume_opt_semi();
            } else if self.check(&TokenKind::KwGroup) {
                self.parse_group_block(
                    prefix,
                    &scope_mw,
                    host_targets,
                    fallback_host,
                    routes,
                    ws_routes,
                    graphql,
                    statics,
                    global_mw,
                    server_config,
                    server_security,
                )?;
                self.consume_opt_semi();
            } else if self.check(&TokenKind::KwOn) {
                lifecycle_handlers.push(self.parse_lifecycle_handler()?);
                self.consume_opt_semi();
            } else if self.match_kind(&TokenKind::Semi) {
                continue;
            } else {
                return Err(ParseError {
                    span: self.peek().span,
                    message: "RYO_SRV_006: unknown directive inside server block".into(),
                });
            }
        }
        Ok(())
    }

    fn parse_server_config_block(&mut self) -> Result<Vec<crate::ast::ConfigEntry>, ParseError> {
        self.expect(&TokenKind::KwConfig, "Expected 'config'")?;
        self.expect(&TokenKind::LBrace, "Expected '{' after server config")?;
        let entries = self.parse_server_config_body()?;
        self.expect(&TokenKind::RBrace, "Expected '}' to close server config")?;
        Ok(entries)
    }

    /// Parse `security { ... }` block (see spec/18-server-config-spec-v2.md).
    /// Reuses the same body grammar as `config { ... }`.
    fn parse_server_security_block(&mut self) -> Result<Vec<crate::ast::ConfigEntry>, ParseError> {
        // `security` is parsed as a contextual identifier, not a keyword.
        let tok = self.next();
        debug_assert!(matches!(&tok.kind, TokenKind::Ident(s) if s == "security"));
        self.expect(&TokenKind::LBrace, "Expected '{' after server security")?;
        let entries = self.parse_server_config_body()?;
        self.expect(
            &TokenKind::RBrace,
            "Expected '}' to close server security block",
        )?;
        Ok(entries)
    }

    fn parse_server_config_body(&mut self) -> Result<Vec<crate::ast::ConfigEntry>, ParseError> {
        use crate::ast::{ConfigEntry, ExprKind};

        let mut entries = Vec::new();

        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            if self.match_kind(&TokenKind::Semi) || self.match_kind(&TokenKind::Comma) {
                continue;
            }

            let (_, key) = self.expect_ident()?;

            if self.check(&TokenKind::Colon) {
                self.next();
                let value = match self.peek().kind.clone() {
                    TokenKind::Duration(v, unit) => {
                        let span = self.next().span;
                        self.mk_expr(span, ExprKind::Number(duration_to_ms(v, &unit) as f64))
                    }
                    TokenKind::ByteSize(bytes) => {
                        let span = self.next().span;
                        self.mk_expr(span, ExprKind::Number(bytes as f64))
                    }
                    _ => {
                        let expr = self.parse_expr(0)?;
                        Self::validate_config_value(&expr)?;
                        expr
                    }
                };
                entries.push(ConfigEntry::Field { key, value });
                self.consume_opt_semi();
                self.match_kind(&TokenKind::Comma);
            } else if self.check(&TokenKind::LBrace) {
                self.next();
                let sub_entries = self.parse_server_config_body()?;
                self.expect(
                    &TokenKind::RBrace,
                    "Expected '}' to close server config block",
                )?;
                entries.push(ConfigEntry::Block {
                    name: key,
                    label: None,
                    entries: sub_entries,
                });
                self.consume_opt_semi();
                self.match_kind(&TokenKind::Comma);
            } else {
                return Err(ParseError {
                    span: self.peek().span,
                    message: format!("Expected ':' or '{{' after server config key '{key}'"),
                });
            }
        }

        Ok(entries)
    }

    /// Parse `on <event> { ... }` or `on <event>(param) { ... }` lifecycle handler.
    fn parse_lifecycle_handler(&mut self) -> Result<crate::ast::LifecycleHandler, ParseError> {
        use crate::ast::{LifecycleEvent, LifecycleHandler};

        let start = self.expect(&TokenKind::KwOn, "Expected 'on'")?.span;
        let (name_span, event_name) = self.expect_ident()?;

        let event = LifecycleEvent::from_str(&event_name).ok_or_else(|| ParseError {
            span: name_span,
            message: format!(
                "Unknown lifecycle event '{}'. Expected: start, listening, shutdown, drained, stop, reload, error",
                event_name
            ),
        })?;

        // Optional parameter: (ctx)
        let param = if self.check(&TokenKind::LParen) {
            self.next();
            let (_, name) = self.expect_ident()?;
            self.expect(
                &TokenKind::RParen,
                "Expected ')' after lifecycle event parameter",
            )?;
            Some(name)
        } else {
            None
        };

        let body = self.parse_block()?;

        Ok(LifecycleHandler {
            span: Span::join(start, body.span),
            event,
            param,
            body,
            local_count: 0,
        })
    }

    /// Parse `resource <name> { start { ... } stop(<param>) { ... } }` declaration.
    fn parse_resource_decl(&mut self) -> Result<crate::ast::ResourceDecl, ParseError> {
        use crate::ast::{ResourceDecl, ResourceStopBlock};

        let start = self
            .expect(&TokenKind::KwResource, "Expected 'resource'")?
            .span;
        let (_, name) = self.expect_ident()?;
        self.expect(&TokenKind::LBrace, "Expected '{' after resource name")?;

        // Must have `start { ... }`
        let start_ident_span = self.peek().span;
        let (_, start_kw) = self.expect_ident()?;
        if start_kw != "start" {
            return Err(ParseError {
                span: start_ident_span,
                message: format!(
                    "Expected 'start' block inside resource, found '{}'",
                    start_kw
                ),
            });
        }
        let start_body = self.parse_block()?;

        // Optional `stop(<param>) { ... }`
        let stop = if self.check_ident("stop") {
            self.next(); // consume 'stop'
            self.expect(&TokenKind::LParen, "Expected '(' after stop")?;
            let (_, stop_param) = self.expect_ident()?;
            self.expect(&TokenKind::RParen, "Expected ')' after stop parameter name")?;
            let stop_body = self.parse_block()?;
            Some(ResourceStopBlock {
                param: stop_param,
                body: stop_body,
                local_count: 0,
            })
        } else {
            None
        };

        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close resource")?
            .span;

        Ok(ResourceDecl {
            span: Span::join(start, end),
            name,
            start_body,
            start_local_count: 0,
            stop,
        })
    }

    /// Parse `graphql "/path" { ... }` declaration inside server/group blocks.
    ///
    /// v0 request transport wiring only needs the mount path + host scope.
    /// Schema internals are consumed by a dedicated GraphQL pipeline later, so
    /// this parser intentionally accepts any balanced-brace body here.
    /// Parse `graphql "/path" { query { ... } mutation { ... } }` declaration.
    ///
    /// The body grammar:
    ///
    /// ```text
    /// graphql "/path" {
    ///   query {
    ///     fieldName: ReturnType = literal
    ///     fieldName(arg: ArgType, ...): ReturnType = literal
    ///     ...
    ///   }
    ///   mutation { ... }   # same shape
    /// }
    /// ```
    ///
    /// `literal` is any expression accepted by the generic config-value
    /// validator (string / number / bool / null / list / map). Resolvers
    /// returning arbitrary Ryo blocks are reserved for a follow-up slice.
    fn parse_graphql_decl(&mut self) -> Result<crate::ast::GraphqlDecl, ParseError> {
        use crate::ast::{GraphqlOpKind, GraphqlSchema};

        let start = self.peek().span;

        let (kw_span, name) = self.expect_ident()?;
        if name != "graphql" {
            return Err(ParseError {
                span: kw_span,
                message: "Expected 'graphql' directive".to_string(),
            });
        }

        let (_, path) = self.expect_string()?;
        let lbrace = self.expect(&TokenKind::LBrace, "Expected '{' after graphql path")?;
        let body_start_span = lbrace.span;

        let mut schema = GraphqlSchema::default();

        // Top-level grammar (see spec/22-graphql-spec.md §3):
        //
        //   <decl> ::= "config" "{" ... "}"
        //            | "limits" "{" ... "}"
        //            | "introspection" "{" ... "}"
        //            | "security" "{" ... "}"
        //            | "telemetry" "{" ... "}"
        //            | "enum" Name "{" ... "}"
        //            | "input" Name "{" ... "}"
        //            | "object" Name "{" ... "}"
        //            | "loader" Name ":" Type "{" ... "}"
        //            | "query" SectionOrField
        //            | "mutation" SectionOrField
        //            | "subscription" SectionOrField
        //            | "paginate" SectionOrField
        //
        // SectionOrField is either `{ FieldShorthand* }` (legacy/section
        // form) or `Name(args)?: Type { ... }` (single-field form).
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let (sec_span, section) = self.expect_ident()?;
            match section.as_str() {
                "query" => self.parse_graphql_op_section_or_field(
                    sec_span,
                    GraphqlOpKind::Query,
                    &mut schema,
                )?,
                "mutation" => self.parse_graphql_op_section_or_field(
                    sec_span,
                    GraphqlOpKind::Mutation,
                    &mut schema,
                )?,
                "subscription" => self.parse_graphql_op_section_or_field(
                    sec_span,
                    GraphqlOpKind::Subscription,
                    &mut schema,
                )?,
                "paginate" => self.parse_graphql_op_section_or_field(
                    sec_span,
                    GraphqlOpKind::Paginate,
                    &mut schema,
                )?,
                "object" => {
                    let obj = self.parse_graphql_object_decl()?;
                    if schema.objects.iter().any(|o| o.name == obj.name) {
                        return Err(ParseError {
                            span: obj.span,
                            message: format!("[E-GQL-003] Duplicate graphql object '{}'", obj.name),
                        });
                    }
                    schema.objects.push(obj);
                    let _ = self.match_kind(&TokenKind::Semi);
                }
                "input" => {
                    let inp = self.parse_graphql_input_decl()?;
                    if schema.inputs.iter().any(|i| i.name == inp.name) {
                        return Err(ParseError {
                            span: inp.span,
                            message: format!("[E-GQL-003] Duplicate graphql input '{}'", inp.name),
                        });
                    }
                    schema.inputs.push(inp);
                    let _ = self.match_kind(&TokenKind::Semi);
                }
                "enum" => {
                    let en = self.parse_graphql_enum_decl()?;
                    if schema.enums.iter().any(|e| e.name == en.name) {
                        return Err(ParseError {
                            span: en.span,
                            message: format!("[E-GQL-003] Duplicate graphql enum '{}'", en.name),
                        });
                    }
                    schema.enums.push(en);
                    let _ = self.match_kind(&TokenKind::Semi);
                }
                "loader" => {
                    let loader = self.parse_graphql_loader_decl()?;
                    if schema.loaders.iter().any(|l| l.name == loader.name) {
                        return Err(ParseError {
                            span: loader.span,
                            message: format!(
                                "[E-GQL-003] Duplicate graphql loader '{}'",
                                loader.name
                            ),
                        });
                    }
                    schema.loaders.push(loader);
                    let _ = self.match_kind(&TokenKind::Semi);
                }
                "config" | "limits" | "introspection" | "security" | "telemetry" => {
                    self.parse_graphql_config_block(&section, &mut schema)?;
                    let _ = self.match_kind(&TokenKind::Semi);
                }
                "interface" => {
                    let iface = self.parse_graphql_interface_decl()?;
                    if schema.interfaces.iter().any(|i| i.name == iface.name) {
                        return Err(ParseError {
                            span: iface.span,
                            message: format!(
                                "[E-GQL-003] Duplicate graphql interface '{}'",
                                iface.name
                            ),
                        });
                    }
                    schema.interfaces.push(iface);
                    let _ = self.match_kind(&TokenKind::Semi);
                }
                "union" => {
                    let u = self.parse_graphql_union_decl()?;
                    if schema.unions.iter().any(|x| x.name == u.name) {
                        return Err(ParseError {
                            span: u.span,
                            message: format!("[E-GQL-003] Duplicate graphql union '{}'", u.name),
                        });
                    }
                    schema.unions.push(u);
                    let _ = self.match_kind(&TokenKind::Semi);
                }
                "scalar" => {
                    let s = self.parse_graphql_scalar_decl()?;
                    if schema.custom_scalars.iter().any(|x| x.name == s.name) {
                        return Err(ParseError {
                            span: s.span,
                            message: format!("[E-GQL-003] Duplicate graphql scalar '{}'", s.name),
                        });
                    }
                    schema.custom_scalars.push(s);
                    let _ = self.match_kind(&TokenKind::Semi);
                }
                other => {
                    return Err(ParseError {
                        span: sec_span,
                        message: format!(
                            "Unknown graphql section '{}'. Expected one of: \
                             query, mutation, subscription, paginate, object, \
                             input, enum, loader, interface, union, scalar, \
                             config, limits, introspection, security, telemetry.",
                            other
                        ),
                    });
                }
            }
        }

        let rbrace = self.expect(&TokenKind::RBrace, "Expected '}' to close graphql block")?;
        let body_end_span = rbrace.span;
        let end = rbrace.span;

        // body_span captures bytes strictly between '{' and matching '}'.
        let body_inner_start = body_start_span.end;
        let body_inner_end = body_end_span.start.max(body_inner_start);

        Ok(crate::ast::GraphqlDecl {
            span: Span::join(start, end),
            path,
            host_targets: Vec::new(),
            fallback_host: false,
            body_span: Span {
                start: body_inner_start,
                end: body_inner_end,
            },
            schema,
        })
    }

    /// Push the field into the right schema bucket.
    fn graphql_push_op(
        schema: &mut crate::ast::GraphqlSchema,
        kind: crate::ast::GraphqlOpKind,
        field: crate::ast::GraphqlSchemaField,
    ) {
        use crate::ast::GraphqlOpKind;
        match kind {
            GraphqlOpKind::Query => schema.queries.push(field),
            GraphqlOpKind::Mutation => schema.mutations.push(field),
            GraphqlOpKind::Subscription => schema.subscriptions.push(field),
            GraphqlOpKind::Paginate => schema.paginates.push(field),
            GraphqlOpKind::Field => {} // not reachable for ops
        }
    }

    /// Dispatch `query|mutation|subscription|paginate` between section form
    /// and single-field form.
    fn parse_graphql_op_section_or_field(
        &mut self,
        sec_span: Span,
        kind: crate::ast::GraphqlOpKind,
        schema: &mut crate::ast::GraphqlSchema,
    ) -> Result<(), ParseError> {
        if self.check(&TokenKind::LBrace) {
            // Section block form: `query { f1: T = lit f2(...): T = lit ... }`.
            self.next();
            while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                let mut field = self.parse_graphql_field_shorthand()?;
                Self::validate_graphql_op_name(&field.name, sec_span)?;
                field.kind = kind;
                Self::graphql_push_op(schema, kind, field);
                let _ = self.match_kind(&TokenKind::Comma);
                let _ = self.match_kind(&TokenKind::Semi);
            }
            self.expect(&TokenKind::RBrace, "Expected '}' to close graphql section")?;
        } else {
            // Single-field form with body: `Name(args)?: Type { ... }`.
            let mut field = self.parse_graphql_resolver_field()?;
            Self::validate_graphql_op_name(&field.name, sec_span)?;
            field.kind = kind;
            Self::graphql_push_op(schema, kind, field);
        }
        let _ = self.match_kind(&TokenKind::Semi);
        Ok(())
    }

    /// Parse `config { ... }` / `limits { ... }` / etc — record into schema.
    fn parse_graphql_config_block(
        &mut self,
        kind: &str,
        schema: &mut crate::ast::GraphqlSchema,
    ) -> Result<(), ParseError> {
        use serde_json::Value as JsonValue;
        self.expect(
            &TokenKind::LBrace,
            "Expected '{' to open graphql config block",
        )?;
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let (_, key) = self.expect_ident()?;
            self.expect(&TokenKind::Colon, "Expected ':' after config key")?;
            let expr = self.parse_expr(0)?;
            let value = Self::expr_to_json_literal(&expr).unwrap_or(JsonValue::Null);
            match (kind, key.as_str()) {
                ("limits", "max_depth") => {
                    schema.limits.max_depth = value.as_u64().map(|v| v as u32);
                }
                ("limits", "max_complexity") => {
                    schema.limits.max_complexity = value.as_u64();
                }
                ("limits", "max_aliases") => {
                    schema.limits.max_aliases = value.as_u64().map(|v| v as u32);
                }
                ("limits", "max_tokens") => {
                    schema.limits.max_tokens = value.as_u64().map(|v| v as u32);
                }
                ("limits", "timeout") | ("limits", "timeout_ms") => {
                    schema.limits.timeout_ms = value.as_u64();
                }
                ("introspection", "enabled") => {
                    schema.introspection = value.as_bool();
                }
                ("security", "mode") => {
                    schema.security_mode = value.as_str().map(String::from);
                }
                ("telemetry", "service_name") => {
                    schema.telemetry_service_name = value.as_str().map(String::from);
                }
                _ => {
                    // Unknown keys are tolerated for forward-compat.
                }
            }
            let _ = self.match_kind(&TokenKind::Comma);
            let _ = self.match_kind(&TokenKind::Semi);
        }
        self.expect(
            &TokenKind::RBrace,
            "Expected '}' to close graphql config block",
        )?;
        Ok(())
    }

    /// Parse `enum Name { VARIANT [= "wire"] [@deprecated[(reason: "...")]] ... }`.
    fn parse_graphql_enum_decl(&mut self) -> Result<crate::ast::GraphqlEnumDecl, ParseError> {
        use crate::ast::{GraphqlEnumDecl, GraphqlEnumVariant};
        let (name_span, name) = self.expect_ident()?;
        Self::validate_graphql_type_name(&name, name_span)?;
        self.expect(&TokenKind::LBrace, "Expected '{' to open enum body")?;
        let mut variants: Vec<GraphqlEnumVariant> = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let (vspan, vname) = self.expect_ident()?;
            Self::validate_graphql_enum_variant_name(&vname, vspan)?;
            if variants.iter().any(|v| v.name == vname) {
                return Err(ParseError {
                    span: vspan,
                    message: format!("[E-GQL-003] Duplicate enum variant '{}'", vname),
                });
            }
            let mut wire = vname.clone();
            if self.match_kind(&TokenKind::Eq) {
                let (_, w) = self.expect_string()?;
                wire = w;
            }
            // GQ6.3: optional `@deprecated[(reason: "...")]` directive.
            let deprecated = if self.check(&TokenKind::At) {
                let saved = self.i;
                self.next(); // consume '@'
                let (dspan, dname) = self.expect_ident()?;
                if dname == "deprecated" {
                    
                    if self.match_kind(&TokenKind::LParen) {
                        // expect `reason: "..."`
                        let (_, rname) = self.expect_ident()?;
                        if rname == "reason" {
                            self.expect(&TokenKind::Colon, "Expected ':' after 'reason'")?;
                            let (_, msg) = self.expect_string()?;
                            self.expect(
                                &TokenKind::RParen,
                                "Expected ')' after deprecated reason",
                            )?;
                            Some(msg)
                        } else {
                            self.expect(
                                &TokenKind::RParen,
                                "Expected ')' to close @deprecated args",
                            )?;
                            Some("No longer supported".to_string())
                        }
                    } else {
                        Some("No longer supported".to_string())
                    }
                } else {
                    // Not @deprecated — backtrack and ignore
                    let _ = dspan;
                    self.i = saved;
                    None
                }
            } else {
                None
            };
            variants.push(GraphqlEnumVariant {
                name: vname,
                wire_value: wire,
                deprecated,
            });
            let _ = self.match_kind(&TokenKind::Comma);
            let _ = self.match_kind(&TokenKind::Semi);
        }
        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close enum body")?
            .span;
        Ok(GraphqlEnumDecl {
            span: Span::join(name_span, end),
            name,
            doc: None,
            variants,
        })
    }

    /// Parse `input Name { field: T [= default] [{ validators }] ... }`.
    fn parse_graphql_input_decl(&mut self) -> Result<crate::ast::GraphqlInputDecl, ParseError> {
        use crate::ast::{GraphqlArgDef, GraphqlInputDecl};
        let (name_span, name) = self.expect_ident()?;
        Self::validate_graphql_type_name(&name, name_span)?;
        self.expect(&TokenKind::LBrace, "Expected '{' to open input body")?;
        let mut fields: Vec<GraphqlArgDef> = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let (fspan, fname) = self.expect_ident()?;
            Self::validate_graphql_field_name(&fname, fspan)?;
            if fields.iter().any(|f| f.name == fname) {
                return Err(ParseError {
                    span: fspan,
                    message: format!("[E-GQL-003] Duplicate input field '{}'", fname),
                });
            }
            self.expect(&TokenKind::Colon, "Expected ':' after input field name")?;
            let type_ref = self.parse_graphql_type_ref()?;
            let mut default = None;
            if self.match_kind(&TokenKind::Eq) {
                let expr = self.parse_expr(0)?;
                default = Self::expr_to_json_literal(&expr);
            }
            let mut validators = Vec::new();
            if self.match_kind(&TokenKind::LBrace) {
                validators = self.parse_graphql_validator_pairs()?;
                self.expect(
                    &TokenKind::RBrace,
                    "Expected '}' to close input field validators",
                )?;
            }
            fields.push(GraphqlArgDef {
                name: fname,
                type_ref,
                default,
                validators,
                doc: None,
            });
            let _ = self.match_kind(&TokenKind::Comma);
            let _ = self.match_kind(&TokenKind::Semi);
        }
        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close input body")?
            .span;
        Ok(GraphqlInputDecl {
            span: Span::join(name_span, end),
            name,
            doc: None,
            fields,
        })
    }

    /// Parse `object Name [implements I [& J ...]] { field x: T [{ ... }] ... }`.
    fn parse_graphql_object_decl(&mut self) -> Result<crate::ast::GraphqlObjectDecl, ParseError> {
        use crate::ast::{GraphqlObjectDecl, GraphqlOpKind};
        let (name_span, name) = self.expect_ident()?;
        Self::validate_graphql_type_name(&name, name_span)?;
        // GQ2.7: optional `implements I [, J ...]` clause before '{'.
        let mut implements: Vec<String> = Vec::new();
        if let TokenKind::Ident(ref s) = self.peek().kind.clone()
            && s == "implements" {
                self.next(); // consume 'implements'
                loop {
                    let (_, iname) = self.expect_ident()?;
                    implements.push(iname);
                    // Optional comma separator between interface names
                    let _ = self.match_kind(&TokenKind::Comma);
                    // Stop when we hit '{'
                    if matches!(&self.peek().kind, TokenKind::LBrace | TokenKind::Eof) {
                        break;
                    }
                }
            }
        self.expect(&TokenKind::LBrace, "Expected '{' to open object body")?;
        let mut fields: Vec<crate::ast::GraphqlSchemaField> = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            // Each member must start with `field`.
            let (kw_span, kw) = self.expect_ident()?;
            if kw != "field" {
                return Err(ParseError {
                    span: kw_span,
                    message: format!(
                        "Expected 'field' inside `object {} {{ ... }}`, found '{}'",
                        name, kw
                    ),
                });
            }
            let mut f = self.parse_graphql_object_field()?;
            f.kind = GraphqlOpKind::Field;
            if fields.iter().any(|x| x.name == f.name) {
                return Err(ParseError {
                    span: f.span,
                    message: format!(
                        "[E-GQL-003] Duplicate field '{}' in object '{}'",
                        f.name, name
                    ),
                });
            }
            fields.push(f);
            let _ = self.match_kind(&TokenKind::Semi);
        }
        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close object body")?
            .span;
        Ok(GraphqlObjectDecl {
            span: Span::join(name_span, end),
            name,
            doc: None,
            fields,
            implements,
        })
    }

    /// GQ2.7: Parse `interface Name { field x: T { ... } ... }`.
    fn parse_graphql_interface_decl(
        &mut self,
    ) -> Result<crate::ast::GraphqlInterfaceDecl, ParseError> {
        use crate::ast::{GraphqlInterfaceDecl, GraphqlOpKind};
        let (name_span, name) = self.expect_ident()?;
        Self::validate_graphql_type_name(&name, name_span)?;
        self.expect(&TokenKind::LBrace, "Expected '{' to open interface body")?;
        let mut fields: Vec<crate::ast::GraphqlSchemaField> = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let (kw_span, kw) = self.expect_ident()?;
            if kw != "field" {
                return Err(ParseError {
                    span: kw_span,
                    message: format!(
                        "Expected 'field' inside `interface {} {{ ... }}`, found '{}'",
                        name, kw
                    ),
                });
            }
            let mut f = self.parse_graphql_object_field()?;
            f.kind = GraphqlOpKind::Field;
            if fields.iter().any(|x| x.name == f.name) {
                return Err(ParseError {
                    span: f.span,
                    message: format!(
                        "[E-GQL-003] Duplicate field '{}' in interface '{}'",
                        f.name, name
                    ),
                });
            }
            fields.push(f);
            let _ = self.match_kind(&TokenKind::Semi);
        }
        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close interface body")?
            .span;
        Ok(GraphqlInterfaceDecl {
            span: Span::join(name_span, end),
            name,
            doc: None,
            fields,
        })
    }

    /// GQ2.8: Parse `union Name { A, B, C }` (brace-list; Ryo lexer does not
    /// allow bare `|` so we use braces instead of the standard SDL `= A | B`).
    fn parse_graphql_union_decl(&mut self) -> Result<crate::ast::GraphqlUnionDecl, ParseError> {
        use crate::ast::GraphqlUnionDecl;
        let (name_span, name) = self.expect_ident()?;
        Self::validate_graphql_type_name(&name, name_span)?;
        self.expect(&TokenKind::LBrace, "Expected '{' to open union member list")?;
        let mut members: Vec<String> = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let (mspan, mname) = self.expect_ident()?;
            Self::validate_graphql_type_name(&mname, mspan)?;
            if members.contains(&mname) {
                return Err(ParseError {
                    span: mspan,
                    message: format!(
                        "[E-GQL-003] Duplicate union member '{}' in '{}'",
                        mname, name
                    ),
                });
            }
            members.push(mname);
            let _ = self.match_kind(&TokenKind::Comma);
            let _ = self.match_kind(&TokenKind::Semi);
        }
        if members.is_empty() {
            return Err(ParseError {
                span: name_span,
                message: format!("Union '{}' must have at least one member type", name),
            });
        }
        let end = self
            .expect(
                &TokenKind::RBrace,
                "Expected '}' to close union member list",
            )?
            .span;
        Ok(GraphqlUnionDecl {
            span: Span::join(name_span, end),
            name,
            doc: None,
            members,
        })
    }

    /// GQ2.11/GQ6.4: Parse `scalar Name [@specifiedBy(url: \"...\")]`.
    fn parse_graphql_scalar_decl(
        &mut self,
    ) -> Result<crate::ast::GraphqlCustomScalarDecl, ParseError> {
        use crate::ast::GraphqlCustomScalarDecl;
        let (name_span, name) = self.expect_ident()?;
        Self::validate_graphql_type_name(&name, name_span)?;
        let mut specified_by_url = None;
        if self.check(&TokenKind::At) {
            let saved = self.i;
            self.next(); // consume '@'
            let (dspan, dname) = self.expect_ident()?;
            if dname == "specifiedBy" {
                self.expect(&TokenKind::LParen, "Expected '(' after @specifiedBy")?;
                let (_, arg_name) = self.expect_ident()?;
                if arg_name == "url" {
                    self.expect(&TokenKind::Colon, "Expected ':' after 'url'")?;
                    let (_, url) = self.expect_string()?;
                    self.expect(&TokenKind::RParen, "Expected ')' to close @specifiedBy")?;
                    specified_by_url = Some(url);
                } else {
                    self.expect(&TokenKind::RParen, "Expected ')' to close @specifiedBy")?;
                }
            } else {
                let _ = dspan;
                self.i = saved;
            }
        }
        let mut serialize_body = None;
        let mut parse_value_body = None;
        if self.check(&TokenKind::LBrace) {
            self.next(); // consume '{'
            while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                let (_, kw) = self.expect_ident()?;
                match kw.as_str() {
                    "serialize" => {
                        self.expect(&TokenKind::LBrace, "Expected '{' after serialize")?;
                        let body_start = self.peek().span;
                        let mut stmts = Vec::new();
                        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                            stmts.push(self.parse_stmt()?);
                        }
                        let body_end = self.peek().span;
                        self.expect(&TokenKind::RBrace, "Expected '}' to close serialize")?;
                        serialize_body = Some(Block {
                            span: Span {
                                start: body_start.start,
                                end: body_end.end,
                            },
                            stmts,
                        });
                    }
                    "parse_value" => {
                        self.expect(&TokenKind::LBrace, "Expected '{' after parse_value")?;
                        let body_start = self.peek().span;
                        let mut stmts = Vec::new();
                        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                            stmts.push(self.parse_stmt()?);
                        }
                        let body_end = self.peek().span;
                        self.expect(&TokenKind::RBrace, "Expected '}' to close parse_value")?;
                        parse_value_body = Some(Block {
                            span: Span {
                                start: body_start.start,
                                end: body_end.end,
                            },
                            stmts,
                        });
                    }
                    other => {
                        return Err(ParseError {
                            span: name_span,
                            message: format!(
                                "Unknown keyword '{}' in scalar body. Expected 'serialize' or 'parse_value'",
                                other
                            ),
                        });
                    }
                }
                let _ = self.match_kind(&TokenKind::Comma);
                let _ = self.match_kind(&TokenKind::Semi);
            }
            self.expect(&TokenKind::RBrace, "Expected '}' to close scalar body")?;
        }
        Ok(GraphqlCustomScalarDecl {
            span: name_span,
            name,
            doc: None,
            specified_by_url,
            serialize_body,
            parse_value_body,
        })
    }

    /// Parse a single `field name(args)?: Type [{ sub-blocks }]` member of
    /// an object.
    fn parse_graphql_object_field(&mut self) -> Result<crate::ast::GraphqlSchemaField, ParseError> {
        use crate::ast::GraphqlSchemaField;

        let (name_span, name) = self.expect_ident()?;
        Self::validate_graphql_field_name(&name, name_span)?;

        let args = self.parse_graphql_field_args()?;

        self.expect(&TokenKind::Colon, "Expected ':' before field type")?;
        let return_type = self.parse_graphql_type_ref()?;

        let mut field = GraphqlSchemaField::empty(&name, return_type);
        field.span = name_span;
        field.args = args;

        if self.check(&TokenKind::LBrace) {
            self.next(); // consume '{'
            self.parse_graphql_field_body(&mut field)?;
            let end = self
                .expect(
                    &TokenKind::RBrace,
                    "Expected '}' to close object field body",
                )?
                .span;
            field.span = Span::join(name_span, end);
        }

        Ok(field)
    }

    /// Parse the arg list `( name: T [= default] [{ validators }], ... )`.
    fn parse_graphql_field_args(&mut self) -> Result<Vec<crate::ast::GraphqlArgDef>, ParseError> {
        use crate::ast::GraphqlArgDef;
        let mut args = Vec::new();
        if self.match_kind(&TokenKind::LParen) {
            if !self.check(&TokenKind::RParen) {
                loop {
                    let (aspan, arg_name) = self.expect_ident()?;
                    Self::validate_graphql_field_name(&arg_name, aspan)?;
                    self.expect(&TokenKind::Colon, "Expected ':' after arg name")?;
                    let type_ref = self.parse_graphql_type_ref()?;
                    let mut default = None;
                    if self.match_kind(&TokenKind::Eq) {
                        let expr = self.parse_expr(0)?;
                        default = Self::expr_to_json_literal(&expr);
                    }
                    let mut validators = Vec::new();
                    if self.check(&TokenKind::LBrace) {
                        // Lookahead: only consume a `{` here when it appears
                        // to be a validator block (first inner token is an
                        // ident followed by ':'). Otherwise leave it for the
                        // field body.
                        if self.is_validator_block_lookahead() {
                            self.next();
                            validators = self.parse_graphql_validator_pairs()?;
                            self.expect(
                                &TokenKind::RBrace,
                                "Expected '}' to close arg validators",
                            )?;
                        }
                    }
                    args.push(GraphqlArgDef {
                        name: arg_name,
                        type_ref,
                        default,
                        validators,
                        doc: None,
                    });
                    if !self.match_kind(&TokenKind::Comma) {
                        break;
                    }
                }
            }
            self.expect(&TokenKind::RParen, "Expected ')' after arg list")?;
        }
        Ok(args)
    }

    fn is_validator_block_lookahead(&self) -> bool {
        // We're at '{'. Peek tokens[i+1] and tokens[i+2].
        let i = self.i;
        if i + 2 >= self.tokens.len() {
            return false;
        }
        let t1 = &self.tokens[i + 1];
        let t2 = &self.tokens[i + 2];
        matches!(&t1.kind, TokenKind::Ident(_)) && matches!(&t2.kind, TokenKind::Colon)
    }

    /// Parse `{ key: literal, ... }` validator pairs (caller has consumed '{').
    fn parse_graphql_validator_pairs(
        &mut self,
    ) -> Result<Vec<crate::ast::GraphqlValidator>, ParseError> {
        use crate::ast::GraphqlValidator;
        let mut out = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let (_, vk) = self.expect_ident()?;
            self.expect(&TokenKind::Colon, "Expected ':' after validator key")?;
            let expr = self.parse_expr(0)?;
            let value = Self::expr_to_json_literal(&expr).unwrap_or(serde_json::Value::Null);
            out.push(GraphqlValidator { kind: vk, value });
            let _ = self.match_kind(&TokenKind::Comma);
            let _ = self.match_kind(&TokenKind::Semi);
        }
        Ok(out)
    }

    /// Parse the body of a field/operation between its `{` (already consumed)
    /// and its matching `}` (NOT consumed). Recognized inner items:
    ///   - load LoaderName { key: <key-expr> }
    ///   - resolve { return <literal> }
    ///   - auth { ... }
    ///   - cache { ... }
    ///   - complexity { ... }
    ///   - errors { name: "msg" }
    ///   - audit { ... }
    ///   - transaction <ident> { resolve { ... } }
    ///   - stream <Event> as <binding> [{ where ... }]
    ///   - page { ... }
    ///   - connection: <Name>
    ///   - deprecated { reason: "..." }
    ///   - depends_on self.x[, self.y]
    fn parse_graphql_field_body(
        &mut self,
        field: &mut crate::ast::GraphqlSchemaField,
    ) -> Result<(), ParseError> {
        use crate::ast::{
            GraphqlAudit, GraphqlAuth, GraphqlAuthDenied, GraphqlAuthKind, GraphqlCache,
            GraphqlCacheScope, GraphqlComplexity, GraphqlErrorDecl, GraphqlFieldLoaderRef,
            GraphqlPageConfig, GraphqlStreamBinding,
        };
        use serde_json::Value as JsonValue;

        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            // Capture next-ident dispatch.
            let kw = match &self.peek().kind {
                TokenKind::Ident(s) => s.clone(),
                _ => {
                    // Unknown token; skip defensively.
                    self.next();
                    continue;
                }
            };
            match kw.as_str() {
                "load" => {
                    self.next();
                    let (_, loader_name) = self.expect_ident()?;
                    self.expect(&TokenKind::LBrace, "Expected '{' after loader name")?;
                    let (_, key_kw) = self.expect_ident()?;
                    if key_kw != "key" {
                        return Err(ParseError {
                            span: self.peek().span,
                            message: "Expected `key:` inside graphql load block".to_string(),
                        });
                    }
                    self.expect(&TokenKind::Colon, "Expected ':' after key")?;
                    // key may be `argName` or `self.fieldName`.
                    let (_, head) = self.expect_ident()?;
                    let (key_arg, key_is_self) =
                        if head == "self" && self.match_kind(&TokenKind::Dot) {
                            let (_, fname) = self.expect_ident()?;
                            (fname, true)
                        } else {
                            (head, false)
                        };
                    // Tolerate trailing options (max_size, etc.) until '}'.
                    while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                        if self.check(&TokenKind::LBrace) {
                            self.next();
                            self.skip_balanced_braces()?;
                        } else {
                            self.next();
                        }
                    }
                    self.expect(&TokenKind::RBrace, "Expected '}' to close load block")?;
                    field.loader = Some(GraphqlFieldLoaderRef {
                        loader_name,
                        key_arg,
                        key_is_self,
                    });
                }
                "resolve" => {
                    self.next();
                    self.expect(&TokenKind::LBrace, "Expected '{' after resolve")?;
                    self.parse_graphql_resolve_body(field)?;
                    self.expect(&TokenKind::RBrace, "Expected '}' to close resolve block")?;
                }
                "auth" => {
                    self.next();
                    self.expect(&TokenKind::LBrace, "Expected '{' after auth")?;
                    let mut auth = GraphqlAuth {
                        kind: GraphqlAuthKind::Required,
                        allow_src: None,
                        role: None,
                        on_denied: GraphqlAuthDenied::default(),
                    };
                    // Body forms:
                    //   `required`
                    //   `role: "name"`
                    //   `allow <expr-tokens-until-newline-or-on_denied>`
                    //   `on_denied: null | error("...")`
                    while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                        match &self.peek().kind {
                            TokenKind::Ident(s) if s == "required" => {
                                self.next();
                                auth.kind = GraphqlAuthKind::Required;
                            }
                            TokenKind::Ident(s) if s == "role" => {
                                self.next();
                                self.expect(&TokenKind::Colon, "Expected ':' after role")?;
                                let expr = self.parse_expr(0)?;
                                auth.kind = GraphqlAuthKind::Role;
                                auth.role = Self::expr_to_json_literal(&expr)
                                    .and_then(|v| v.as_str().map(String::from));
                            }
                            TokenKind::Ident(s) if s == "allow" => {
                                self.next();
                                // Skip expression tokens until comma/newline-ish/on_denied/`}`.
                                auth.kind = GraphqlAuthKind::Allow;
                                let mut depth = 0usize;
                                let mut buf = String::new();
                                while !self.check(&TokenKind::Eof) {
                                    if depth == 0 {
                                        if self.check(&TokenKind::RBrace) {
                                            break;
                                        }
                                        if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "on_denied")
                                        {
                                            break;
                                        }
                                    }
                                    match &self.peek().kind {
                                        TokenKind::LBrace
                                        | TokenKind::LParen
                                        | TokenKind::LBracket => depth += 1,
                                        TokenKind::RBrace
                                        | TokenKind::RParen
                                        | TokenKind::RBracket => {
                                            if depth == 0 {
                                                break;
                                            }
                                            depth -= 1;
                                        }
                                        _ => {}
                                    }
                                    buf.push_str(&format!("{:?} ", self.peek().kind));
                                    self.next();
                                }
                                auth.allow_src = Some(buf);
                            }
                            TokenKind::Ident(s) if s == "on_denied" => {
                                self.next();
                                self.expect(&TokenKind::Colon, "Expected ':' after on_denied")?;
                                // Either `null` or `error("msg")`.
                                if matches!(self.peek().kind, TokenKind::KwNull) {
                                    self.next();
                                    auth.on_denied = GraphqlAuthDenied::Null;
                                } else if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "error")
                                {
                                    self.next();
                                    self.expect(&TokenKind::LParen, "Expected '(' after error")?;
                                    let (_, msg) = self.expect_string()?;
                                    self.expect(
                                        &TokenKind::RParen,
                                        "Expected ')' after error message",
                                    )?;
                                    auth.on_denied = GraphqlAuthDenied::Error(msg);
                                } else {
                                    // Tolerate any expression by skipping.
                                    let _ = self.parse_expr(0);
                                }
                            }
                            _ => {
                                self.next();
                            }
                        }
                        let _ = self.match_kind(&TokenKind::Comma);
                        let _ = self.match_kind(&TokenKind::Semi);
                    }
                    self.expect(&TokenKind::RBrace, "Expected '}' to close auth")?;
                    field.auth = Some(auth);
                }
                "cache" => {
                    self.next();
                    self.expect(&TokenKind::LBrace, "Expected '{' after cache")?;
                    let mut cache = GraphqlCache::default();
                    while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                        let (_, k) = self.expect_ident()?;
                        self.expect(&TokenKind::Colon, "Expected ':' after cache key")?;
                        match k.as_str() {
                            "ttl" => {
                                let expr = self.parse_expr(0)?;
                                let v =
                                    Self::expr_to_json_literal(&expr).unwrap_or(JsonValue::Null);
                                cache.ttl_ms = v.as_u64();
                            }
                            "scope" => {
                                let expr = self.parse_expr(0)?;
                                if let Some(s) = Self::expr_to_json_literal(&expr)
                                    .and_then(|v| v.as_str().map(String::from))
                                {
                                    cache.scope = match s.as_str() {
                                        "user" => GraphqlCacheScope::User,
                                        "global" => GraphqlCacheScope::Global,
                                        _ => GraphqlCacheScope::Request,
                                    };
                                }
                            }
                            "key" => {
                                // Accept `[ ... ]` — capture key paths.
                                self.expect(&TokenKind::LBracket, "Expected '[' after cache key")?;
                                while !self.check(&TokenKind::RBracket)
                                    && !self.check(&TokenKind::Eof)
                                {
                                    let mut buf = String::new();
                                    while !self.check(&TokenKind::Comma)
                                        && !self.check(&TokenKind::RBracket)
                                        && !self.check(&TokenKind::Eof)
                                    {
                                        buf.push_str(&format!("{:?}", self.peek().kind));
                                        self.next();
                                    }
                                    cache.key_src.push(buf);
                                    let _ = self.match_kind(&TokenKind::Comma);
                                }
                                self.expect(
                                    &TokenKind::RBracket,
                                    "Expected ']' after cache key list",
                                )?;
                            }
                            _ => {
                                let _ = self.parse_expr(0);
                            }
                        }
                        let _ = self.match_kind(&TokenKind::Comma);
                        let _ = self.match_kind(&TokenKind::Semi);
                    }
                    self.expect(&TokenKind::RBrace, "Expected '}' to close cache")?;
                    field.cache = Some(cache);
                }
                "complexity" => {
                    self.next();
                    self.expect(&TokenKind::LBrace, "Expected '{' after complexity")?;
                    let mut comp = GraphqlComplexity::default();
                    while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                        let (_, k) = self.expect_ident()?;
                        self.expect(&TokenKind::Colon, "Expected ':' after key")?;
                        match k.as_str() {
                            "base" => {
                                let expr = self.parse_expr(0)?;
                                if let Some(v) =
                                    Self::expr_to_json_literal(&expr).and_then(|v| v.as_f64())
                                {
                                    comp.base = v;
                                }
                            }
                            "multiplier" => {
                                // Either an ident (arg name) or a literal.
                                let next_kind = self.tokens.get(self.i + 1).map(|t| &t.kind);
                                if matches!(self.peek().kind, TokenKind::Ident(_))
                                    && !matches!(
                                        next_kind,
                                        Some(TokenKind::LBrace) | Some(TokenKind::LParen)
                                    )
                                {
                                    let (_, ident) = self.expect_ident()?;
                                    comp.multiplier_arg = Some(ident);
                                } else {
                                    let expr = self.parse_expr(0)?;
                                    if let Some(v) =
                                        Self::expr_to_json_literal(&expr).and_then(|v| v.as_f64())
                                    {
                                        comp.multiplier_const = Some(v);
                                    }
                                }
                            }
                            _ => {
                                let _ = self.parse_expr(0);
                            }
                        }
                        let _ = self.match_kind(&TokenKind::Comma);
                        let _ = self.match_kind(&TokenKind::Semi);
                    }
                    self.expect(&TokenKind::RBrace, "Expected '}' to close complexity")?;
                    field.complexity = Some(comp);
                }
                "errors" => {
                    self.next();
                    self.expect(&TokenKind::LBrace, "Expected '{' after errors")?;
                    while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                        let (espan, ename) = self.expect_ident()?;
                        Self::validate_graphql_field_name(&ename, espan)?;
                        self.expect(&TokenKind::Colon, "Expected ':' after error name")?;
                        let expr = self.parse_expr(0)?;
                        let msg = Self::expr_to_json_literal(&expr)
                            .and_then(|v| v.as_str().map(String::from))
                            .unwrap_or_default();
                        field.errors.push(GraphqlErrorDecl {
                            name: ename,
                            message: msg,
                        });
                        let _ = self.match_kind(&TokenKind::Comma);
                        let _ = self.match_kind(&TokenKind::Semi);
                    }
                    self.expect(&TokenKind::RBrace, "Expected '}' to close errors")?;
                }
                "audit" => {
                    self.next();
                    self.expect(&TokenKind::LBrace, "Expected '{' after audit")?;
                    let mut audit = GraphqlAudit::default();
                    while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                        let (_, k) = self.expect_ident()?;
                        self.expect(&TokenKind::Colon, "Expected ':' after audit key")?;
                        let expr = self.parse_expr(0)?;
                        let raw = Self::expr_to_json_literal(&expr);
                        let s_val = raw
                            .as_ref()
                            .and_then(|v| v.as_str())
                            .map(String::from)
                            .unwrap_or_default();
                        match k.as_str() {
                            "action" => audit.action = s_val,
                            "scope" => audit.scope = s_val,
                            "scope_id" => audit.scope_id_src = s_val,
                            "actor" => audit.actor_src = Some(s_val),
                            "metadata" => {
                                audit.metadata_src = raw.map(|v| v.to_string());
                            }
                            _ => {}
                        }
                        let _ = self.match_kind(&TokenKind::Comma);
                        let _ = self.match_kind(&TokenKind::Semi);
                    }
                    self.expect(&TokenKind::RBrace, "Expected '}' to close audit")?;
                    field.audit = Some(audit);
                }
                "transaction" => {
                    self.next();
                    let (_, source) = self.expect_ident()?;
                    field.transaction = Some(source);
                    self.expect(
                        &TokenKind::LBrace,
                        "Expected '{' after transaction <source>",
                    )?;
                    // Recurse into body to pick up `resolve { ... }` etc.
                    self.parse_graphql_field_body(field)?;
                    self.expect(
                        &TokenKind::RBrace,
                        "Expected '}' to close transaction block",
                    )?;
                }
                "stream" => {
                    self.next();
                    let (_, event_type) = self.expect_ident()?;
                    let (_, as_kw) = self.expect_ident()?;
                    if as_kw != "as" {
                        return Err(ParseError {
                            span: self.peek().span,
                            message: "Expected 'as' after stream <Event>".to_string(),
                        });
                    }
                    let (_, binding) = self.expect_ident()?;
                    let mut where_src = None;
                    if self.check(&TokenKind::LBrace) {
                        self.next();
                        // Look for `where <expr>`.
                        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                            if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "where") {
                                self.next();
                                let mut buf = String::new();
                                let mut depth = 0usize;
                                while !self.check(&TokenKind::Eof) {
                                    if depth == 0 && self.check(&TokenKind::RBrace) {
                                        break;
                                    }
                                    match &self.peek().kind {
                                        TokenKind::LBrace
                                        | TokenKind::LParen
                                        | TokenKind::LBracket => depth += 1,
                                        TokenKind::RBrace
                                        | TokenKind::RParen
                                        | TokenKind::RBracket => {
                                            if depth == 0 {
                                                break;
                                            }
                                            depth -= 1;
                                        }
                                        _ => {}
                                    }
                                    buf.push_str(&format!("{:?} ", self.peek().kind));
                                    self.next();
                                }
                                where_src = Some(buf);
                            } else {
                                self.next();
                            }
                        }
                        self.expect(&TokenKind::RBrace, "Expected '}' to close stream block")?;
                    }
                    field.stream = Some(GraphqlStreamBinding {
                        event_type,
                        binding,
                        where_src,
                    });
                }
                "page" => {
                    self.next();
                    self.expect(&TokenKind::LBrace, "Expected '{' after page")?;
                    let mut p = GraphqlPageConfig::default();
                    while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                        let (_, k) = self.expect_ident()?;
                        self.expect(&TokenKind::Colon, "Expected ':' after page key")?;
                        match k.as_str() {
                            "cursor" => {
                                let (_, col) = self.expect_ident()?;
                                p.cursor_column = col;
                                if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "desc") {
                                    self.next();
                                    p.cursor_desc = true;
                                } else if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "asc")
                                {
                                    self.next();
                                }
                            }
                            "default_first" => {
                                let expr = self.parse_expr(0)?;
                                p.default_first =
                                    Self::expr_to_json_literal(&expr).and_then(|v| v.as_u64());
                            }
                            "max_first" => {
                                let expr = self.parse_expr(0)?;
                                p.max_first =
                                    Self::expr_to_json_literal(&expr).and_then(|v| v.as_u64());
                            }
                            "default_last" => {
                                let expr = self.parse_expr(0)?;
                                p.default_last =
                                    Self::expr_to_json_literal(&expr).and_then(|v| v.as_u64());
                            }
                            "max_last" => {
                                let expr = self.parse_expr(0)?;
                                p.max_last =
                                    Self::expr_to_json_literal(&expr).and_then(|v| v.as_u64());
                            }
                            _ => {
                                let _ = self.parse_expr(0);
                            }
                        }
                        let _ = self.match_kind(&TokenKind::Comma);
                        let _ = self.match_kind(&TokenKind::Semi);
                    }
                    self.expect(&TokenKind::RBrace, "Expected '}' to close page")?;
                    field.page = Some(p);
                }
                "connection" => {
                    self.next();
                    self.expect(&TokenKind::Colon, "Expected ':' after connection")?;
                    let (_, n) = self.expect_ident()?;
                    field.connection_name = Some(n);
                }
                "deprecated" => {
                    self.next();
                    self.expect(&TokenKind::LBrace, "Expected '{' after deprecated")?;
                    let mut reason = String::new();
                    while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                        let (_, k) = self.expect_ident()?;
                        self.expect(&TokenKind::Colon, "Expected ':' after key")?;
                        let expr = self.parse_expr(0)?;
                        if k == "reason" {
                            reason = Self::expr_to_json_literal(&expr)
                                .and_then(|v| v.as_str().map(String::from))
                                .unwrap_or_default();
                        }
                        let _ = self.match_kind(&TokenKind::Comma);
                        let _ = self.match_kind(&TokenKind::Semi);
                    }
                    self.expect(&TokenKind::RBrace, "Expected '}' to close deprecated")?;
                    field.deprecated = Some(reason);
                }
                "depends_on" => {
                    self.next();
                    loop {
                        let (_, head) = self.expect_ident()?;
                        let path = if head == "self" && self.match_kind(&TokenKind::Dot) {
                            let (_, n) = self.expect_ident()?;
                            format!("self.{}", n)
                        } else {
                            head
                        };
                        field.depends_on.push(path);
                        if !self.match_kind(&TokenKind::Comma) {
                            break;
                        }
                    }
                }
                _ => {
                    // Tolerate unknown keywords by skipping a token (or a
                    // balanced `{ ... }` if present).
                    self.next();
                    if self.match_kind(&TokenKind::LBrace) {
                        self.skip_balanced_braces()?;
                    }
                }
            }
            let _ = self.match_kind(&TokenKind::Comma);
            let _ = self.match_kind(&TokenKind::Semi);
        }
        Ok(())
    }

    /// Parse the inside of `resolve { ... }`. The opening/closing braces
    /// are handled by the caller. The body is parsed as a normal sequence
    /// of Ryo statements (so `print(...)`, `let`, `if`, etc. are honored).
    ///
    /// Fast-path: if the body is a single `return <json-literal>`, the
    /// literal is stored directly on `field.default` so trivial cases
    /// keep working without a runtime hydration pass.
    ///
    /// Otherwise the whole block (including any leading `print` calls,
    /// branching, store accesses, etc.) is stashed in `field.resolve_body`
    /// so the server can execute it once at startup against the live
    /// actor-model state and snapshot the returned value into `default`.
    fn parse_graphql_resolve_body(
        &mut self,
        field: &mut crate::ast::GraphqlSchemaField,
    ) -> Result<(), ParseError> {
        let start_span = self.peek().span;
        let mut stmts: Vec<Stmt> = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            stmts.push(self.parse_stmt()?);
        }
        let end_span = self.peek().span;

        // Fast-path: single `return <literal>` collapses to a static default.
        if stmts.len() == 1
            && let Stmt::Return { value, .. } = &stmts[0]
            && let Some(v) = Self::expr_to_json_literal(value)
        {
            field.default = v;
            return Ok(());
        }

        if !stmts.is_empty() {
            field.resolve_body = Some(Block {
                span: Span::join(start_span, end_span),
                stmts,
            });
        }
        Ok(())
    }

    /// Legacy short form: `name(args)?: ReturnType = literal`.
    fn parse_graphql_field_shorthand(
        &mut self,
    ) -> Result<crate::ast::GraphqlSchemaField, ParseError> {
        use crate::ast::GraphqlSchemaField;

        let (name_span, name) = self.expect_ident()?;
        Self::validate_graphql_op_name(&name, name_span)?;

        let args = self.parse_graphql_field_args()?;

        self.expect(
            &TokenKind::Colon,
            "Expected ':' before graphql field return type",
        )?;
        let return_type = self.parse_graphql_type_ref()?;

        self.expect(
            &TokenKind::Eq,
            "Expected '=' before graphql field literal value",
        )?;
        let value_expr = self.parse_expr(0)?;
        Self::validate_config_value(&value_expr)?;
        let default = Self::expr_to_json_literal(&value_expr).ok_or_else(|| ParseError {
            span: value_expr.span,
            message:
                "graphql field default must be a JSON literal (string, number, bool, null, list, map)"
                    .to_string(),
        })?;

        let span = Span::join(name_span, value_expr.span);

        let mut f = GraphqlSchemaField::empty(&name, return_type);
        f.span = span;
        f.args = args;
        f.default = default;
        Ok(f)
    }

    /// Parse a top-level GraphQL loader declaration:
    /// `loader Name: ReturnType { key: KeyType [args { ... }] [batch { ... }] resolve { return { ... } } }`.
    fn parse_graphql_loader_decl(&mut self) -> Result<crate::ast::GraphqlLoaderDecl, ParseError> {
        use crate::ast::{GraphqlCacheScope, GraphqlLoaderBatch, GraphqlLoaderDecl};
        use serde_json::Value as JsonValue;

        let (name_span, name) = self.expect_ident()?;
        Self::validate_graphql_type_name(&name, name_span)?;
        self.expect(
            &TokenKind::Colon,
            "Expected ':' before graphql loader return type",
        )?;
        let return_type = self.parse_graphql_type_ref()?;
        self.expect(
            &TokenKind::LBrace,
            "Expected '{' to open graphql loader body",
        )?;

        let mut key_type = None;
        let mut entries = None;
        let mut loader_resolve_body: Option<Block> = None;
        let mut args: Vec<crate::ast::GraphqlArgDef> = Vec::new();
        let mut batch = GraphqlLoaderBatch::default();
        let mut cache_name: Option<String> = None;

        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let kw = match &self.peek().kind {
                TokenKind::Ident(s) => s.clone(),
                _ => {
                    self.next();
                    continue;
                }
            };
            match kw.as_str() {
                "key" => {
                    self.next();
                    self.expect(&TokenKind::Colon, "Expected ':' after loader key")?;
                    key_type = Some(self.parse_graphql_type_ref()?);
                    let _ = self.match_kind(&TokenKind::Comma);
                    let _ = self.match_kind(&TokenKind::Semi);
                }
                "args" => {
                    self.next();
                    self.expect(&TokenKind::LBrace, "Expected '{' after loader args")?;
                    while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                        let (aspan, an) = self.expect_ident()?;
                        Self::validate_graphql_field_name(&an, aspan)?;
                        self.expect(&TokenKind::Colon, "Expected ':' after arg name")?;
                        let tref = self.parse_graphql_type_ref()?;
                        let mut default = None;
                        if self.match_kind(&TokenKind::Eq) {
                            let expr = self.parse_expr(0)?;
                            default = Self::expr_to_json_literal(&expr);
                        }
                        args.push(crate::ast::GraphqlArgDef {
                            name: an,
                            type_ref: tref,
                            default,
                            validators: Vec::new(),
                            doc: None,
                        });
                        let _ = self.match_kind(&TokenKind::Comma);
                        let _ = self.match_kind(&TokenKind::Semi);
                    }
                    self.expect(&TokenKind::RBrace, "Expected '}' to close loader args")?;
                }
                "batch" => {
                    self.next();
                    self.expect(&TokenKind::LBrace, "Expected '{' after batch")?;
                    while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                        let (_, k) = self.expect_ident()?;
                        self.expect(&TokenKind::Colon, "Expected ':' after key")?;
                        let expr = self.parse_expr(0)?;
                        let v = Self::expr_to_json_literal(&expr);
                        match k.as_str() {
                            "max_size" => batch.max_size = v.and_then(|x| x.as_u64()),
                            "cache" => {
                                if let Some(s) = v.and_then(|x| x.as_str().map(String::from)) {
                                    batch.cache = match s.as_str() {
                                        "user" => GraphqlCacheScope::User,
                                        "global" => GraphqlCacheScope::Global,
                                        _ => GraphqlCacheScope::Request,
                                    };
                                }
                            }
                            _ => {}
                        }
                        let _ = self.match_kind(&TokenKind::Comma);
                        let _ = self.match_kind(&TokenKind::Semi);
                    }
                    self.expect(&TokenKind::RBrace, "Expected '}' to close batch")?;
                }
                "cache" => {
                    self.next();
                    // `cache <name>` or bare `cache` (implies "default")
                    if let TokenKind::Ident(cname) = &self.peek().kind {
                        cache_name = Some(cname.clone());
                        self.next();
                    } else {
                        cache_name = Some("default".to_string());
                    }
                    let _ = self.match_kind(&TokenKind::Comma);
                    let _ = self.match_kind(&TokenKind::Semi);
                }
                "resolve" => {
                    self.next();
                    self.expect(
                        &TokenKind::LBrace,
                        "Expected '{' after 'resolve' inside graphql loader",
                    )?;
                    let body_start = self.peek().span;
                    let mut body_stmts: Vec<Stmt> = Vec::new();
                    while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                        body_stmts.push(self.parse_stmt()?);
                    }
                    let body_end = self.peek().span;
                    self.expect(
                        &TokenKind::RBrace,
                        "Expected '}' to close graphql loader resolve block",
                    )?;
                    let _ = self.match_kind(&TokenKind::Comma);
                    let _ = self.match_kind(&TokenKind::Semi);

                    // Fast-path: a single `return <json-literal-map>` becomes
                    // the static entries table.
                    let single_literal_map = if body_stmts.len() == 1 {
                        if let Stmt::Return { value, .. } = &body_stmts[0] {
                            match Self::expr_to_json_literal(value) {
                                Some(JsonValue::Object(map)) => Some(Ok(map)),
                                Some(_) => Some(Err(ParseError {
                                    span: value.span,
                                    message:
                                        "graphql loader resolve return must be a JSON object map"
                                            .to_string(),
                                })),
                                None => None,
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    };

                    match single_literal_map {
                        Some(Ok(map)) => entries = Some(map),
                        Some(Err(e)) => return Err(e),
                        None => {
                            if !body_stmts.is_empty() {
                                loader_resolve_body = Some(Block {
                                    span: Span::join(body_start, body_end),
                                    stmts: body_stmts,
                                });
                            }
                        }
                    }
                }
                _ => {
                    self.next();
                    if self.match_kind(&TokenKind::LBrace) {
                        self.skip_balanced_braces()?;
                    }
                }
            }
        }

        let end = self
            .expect(
                &TokenKind::RBrace,
                "Expected '}' to close graphql loader body",
            )?
            .span;

        let key_type = key_type.ok_or_else(|| ParseError {
            span: name_span,
            message: format!("graphql loader '{}' is missing `key: <Type>`", name),
        })?;
        let entries = entries.unwrap_or_default();

        Ok(GraphqlLoaderDecl {
            span: Span::join(name_span, end),
            name,
            doc: None,
            return_type,
            key_type,
            args,
            batch,
            cache_name,
            entries,
            resolve_body: loader_resolve_body,
        })
    }

    /// Parse a graphql type reference. Accepts:
    ///   - `Name`             — non-null user/scalar type
    ///   - `Name?`            — nullable
    ///   - `Name!`            — non-null (legacy syntax)
    ///   - `[Name]`           — list, non-null elements, non-null list
    ///   - `[Name?]`          — list of nullable elements
    ///   - `[Name]?`          — nullable list
    ///   - `[Name!]!`         — legacy syntax equivalent to `[Name]`
    fn parse_graphql_type_ref(&mut self) -> Result<crate::ast::GraphqlTypeRef, ParseError> {
        use crate::ast::GraphqlTypeRef;

        if self.match_kind(&TokenKind::LBracket) {
            let inner = self.parse_graphql_type_ref()?;
            self.expect(
                &TokenKind::RBracket,
                "Expected ']' to close graphql list type",
            )?;
            // List nullability suffix: `?` (nullable), `!` (legacy non-null),
            // none (default non-null per Ryo spec §5.4).
            let mut non_null = true;
            if self.match_kind(&TokenKind::Question) {
                non_null = false;
            } else if self.match_kind(&TokenKind::Bang) {
                non_null = true;
            }
            return Ok(GraphqlTypeRef {
                name: inner.name,
                list: true,
                non_null,
                inner_non_null: inner.non_null,
            });
        }

        let (name_span, type_name) = self.expect_ident()?;
        // Type names must be PascalCase or one of the Ryo primitives. We do
        // not enforce here — duplicate `validate_graphql_type_ref_name` is
        // applied at executor time so unknown types still parse.
        let _ = name_span;
        let mut non_null = true;
        if self.match_kind(&TokenKind::Question) {
            non_null = false;
        } else if self.match_kind(&TokenKind::Bang) {
            non_null = true;
        }
        Ok(GraphqlTypeRef {
            name: type_name,
            list: false,
            non_null,
            inner_non_null: false,
        })
    }

    /// Parse a single-field graphql declaration with a body:
    /// `NAME(args)?: ReturnType { sub-blocks }`.
    fn parse_graphql_resolver_field(
        &mut self,
    ) -> Result<crate::ast::GraphqlSchemaField, ParseError> {
        use crate::ast::GraphqlSchemaField;

        let (name_span, name) = self.expect_ident()?;

        let args = self.parse_graphql_field_args()?;

        self.expect(
            &TokenKind::Colon,
            "Expected ':' before graphql field return type",
        )?;
        let return_type = self.parse_graphql_type_ref()?;

        self.expect(
            &TokenKind::LBrace,
            "Expected '{' to open graphql resolver body",
        )?;

        let mut field = GraphqlSchemaField::empty(&name, return_type);
        field.span = name_span;
        field.args = args;

        self.parse_graphql_field_body(&mut field)?;

        let end = self
            .expect(
                &TokenKind::RBrace,
                "Expected '}' to close graphql field body",
            )?
            .span;
        field.span = Span::join(name_span, end);

        Ok(field)
    }

    /// Reserved keyword set per spec/22-graphql-spec.md §3.5.
    fn graphql_reserved_keywords() -> &'static [&'static str] {
        &[
            "query",
            "mutation",
            "subscription",
            "paginate",
            "fragment",
            "on",
            "true",
            "false",
            "null",
            "schema",
            "type",
            "input",
            "enum",
            "scalar",
            "interface",
            "union",
            "directive",
            "implements",
            "extend",
            "repeatable",
        ]
    }

    /// E-GQL-001 helper: assert PascalCase (first char uppercase, no underscore).
    fn validate_graphql_type_name(name: &str, span: Span) -> Result<(), ParseError> {
        Self::check_reserved_graphql(name, span)?;
        let ok = name
            .chars()
            .next()
            .map(|c| c.is_ascii_uppercase())
            .unwrap_or(false)
            && !name.contains('_')
            && name.chars().all(|c| c.is_ascii_alphanumeric());
        if !ok {
            return Err(ParseError {
                span,
                message: format!(
                    "[E-GQL-001] graphql type/operation/loader/enum/input name '{}' must be PascalCase",
                    name
                ),
            });
        }
        Ok(())
    }

    /// E-GQL-001 helper: assert snake_case (lower + digits + `_`).
    fn validate_graphql_field_name(name: &str, span: Span) -> Result<(), ParseError> {
        Self::check_reserved_graphql(name, span)?;
        let ok = name
            .chars()
            .next()
            .map(|c| c.is_ascii_lowercase())
            .unwrap_or(false)
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if !ok {
            return Err(ParseError {
                span,
                message: format!(
                    "[E-GQL-001] graphql field/argument name '{}' must be snake_case",
                    name
                ),
            });
        }
        Ok(())
    }

    /// E-GQL-001 helper for top-level operation names: snake_case.
    fn validate_graphql_op_name(name: &str, span: Span) -> Result<(), ParseError> {
        Self::validate_graphql_field_name(name, span)
    }

    /// E-GQL-001 helper: assert SCREAMING_SNAKE for enum variants.
    fn validate_graphql_enum_variant_name(name: &str, span: Span) -> Result<(), ParseError> {
        Self::check_reserved_graphql(name, span)?;
        let ok = name
            .chars()
            .next()
            .map(|c| c.is_ascii_uppercase())
            .unwrap_or(false)
            && name
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        if !ok {
            return Err(ParseError {
                span,
                message: format!(
                    "[E-GQL-001] graphql enum variant '{}' must be SCREAMING_SNAKE_CASE",
                    name
                ),
            });
        }
        Ok(())
    }

    fn check_reserved_graphql(name: &str, span: Span) -> Result<(), ParseError> {
        if Self::graphql_reserved_keywords().contains(&name) {
            return Err(ParseError {
                span,
                message: format!(
                    "[E-GQL-002] '{}' is a reserved GraphQL keyword and cannot be used as an identifier",
                    name
                ),
            });
        }
        Ok(())
    }

    /// Skip tokens until the matching `}` is consumed. Assumes the caller has
    /// already consumed the opening `{`.
    fn skip_balanced_braces(&mut self) -> Result<(), ParseError> {
        let mut depth: usize = 1;
        while depth > 0 {
            match &self.peek().kind {
                TokenKind::Eof => {
                    return Err(ParseError {
                        span: self.peek().span,
                        message: "Unexpected end of input inside braces".to_string(),
                    });
                }
                TokenKind::LBrace => {
                    self.next();
                    depth += 1;
                }
                TokenKind::RBrace => {
                    self.next();
                    depth -= 1;
                }
                _ => {
                    self.next();
                }
            }
        }
        Ok(())
    }

    /// Convert a parsed declarative expression into a `serde_json::Value`.
    /// Mirrors the strict surface enforced by `validate_config_value`.
    fn expr_to_json_literal(expr: &crate::ast::Expr) -> Option<serde_json::Value> {
        use crate::ast::{ExprKind, UnOp};
        use serde_json::Value as JsonValue;

        match &expr.kind {
            ExprKind::Duration(nanos) => Some(JsonValue::String(
                ryo_core::duration::format_duration(*nanos),
            )),
            ExprKind::Str(s) => Some(JsonValue::String(s.clone())),
            ExprKind::Number(n) => {
                if n.fract() == 0.0
                    && n.is_finite()
                    && *n >= i64::MIN as f64
                    && *n <= i64::MAX as f64
                {
                    Some(JsonValue::Number(serde_json::Number::from(*n as i64)))
                } else {
                    serde_json::Number::from_f64(*n).map(JsonValue::Number)
                }
            }
            ExprKind::Bool(b) => Some(JsonValue::Bool(*b)),
            ExprKind::Null => Some(JsonValue::Null),
            ExprKind::Unary(UnOp::Neg, inner) => match &inner.kind {
                ExprKind::Number(n) => {
                    let neg = -*n;
                    if neg.fract() == 0.0
                        && neg.is_finite()
                        && neg >= i64::MIN as f64
                        && neg <= i64::MAX as f64
                    {
                        Some(JsonValue::Number(serde_json::Number::from(neg as i64)))
                    } else {
                        serde_json::Number::from_f64(neg).map(JsonValue::Number)
                    }
                }
                _ => None,
            },
            ExprKind::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(Self::expr_to_json_literal(item)?);
                }
                Some(JsonValue::Array(out))
            }
            ExprKind::Map(pairs) => {
                let mut map = serde_json::Map::with_capacity(pairs.len());
                for (k, v) in pairs {
                    let key = match k {
                        crate::ast::MapKey::Ident(s) | crate::ast::MapKey::Str(s) => s.to_string(),
                    };
                    map.insert(key, Self::expr_to_json_literal(v)?);
                }
                Some(JsonValue::Object(map))
            }
            _ => None,
        }
    }

    /// Parse `group "/prefix" { ... }` inside server block.
    fn parse_group_block(
        &mut self,
        parent_prefix: &str,
        parent_mw: &[MiddlewareRef],
        host_targets: &[String],
        fallback_host: bool,
        routes: &mut Vec<RouteDecl>,
        ws_routes: &mut Vec<WsRouteDecl>,
        graphql: &mut Vec<GraphqlDecl>,
        statics: &mut Vec<StaticDir>,
        global_mw: &mut Vec<MiddlewareRef>,
        server_config: &mut Option<Vec<crate::ast::ConfigEntry>>,
        server_security: &mut Option<Vec<crate::ast::ConfigEntry>>,
    ) -> Result<(), ParseError> {
        self.expect(&TokenKind::KwGroup, "Expected 'group'")?;
        let (_, group_path) = self.expect_string()?;
        self.expect(&TokenKind::LBrace, "Expected '{' after group path")?;

        let new_prefix = join_path(parent_prefix, &group_path);
        // lifecycle/resource vecs are not used in groups, but we need to pass them
        let mut ignored_lc = Vec::new();
        self.parse_server_items(
            &new_prefix,
            parent_mw,
            host_targets,
            fallback_host,
            routes,
            ws_routes,
            graphql,
            statics,
            global_mw,
            &mut ignored_lc,
            server_config,
            server_security,
            false,
        )?;

        self.expect(&TokenKind::RBrace, "Expected '}' to close group")?;
        Ok(())
    }

    /// Parse `use MiddlewareName` or `use MiddlewareName(args)` inside server/group blocks.
    fn parse_middleware_use(&mut self) -> Result<MiddlewareRef, ParseError> {
        let start = self.expect(&TokenKind::KwUse, "Expected 'use'")?.span;
        let (name_span, name) = self.expect_ident()?;

        if !self.middleware_names.contains(&name) {
            return Err(ParseError {
                span: name_span,
                message: format!(
                    "Unknown middleware '{}'. Declare it with `middleware {} {{ ... }}`",
                    name, name
                ),
            });
        }

        let mut args = Vec::new();
        if self.check(&TokenKind::LParen) {
            self.next(); // consume '('
            if !self.check(&TokenKind::RParen) {
                loop {
                    args.push(self.parse_expr(0)?);
                    if !self.match_kind(&TokenKind::Comma) {
                        break;
                    }
                }
            }
            self.expect(
                &TokenKind::RParen,
                "Expected ')' after middleware arguments",
            )?;
        }

        Ok(MiddlewareRef {
            span: Span::join(start, name_span),
            name,
            args,
        })
    }

    /// Parse a middleware reference inside `with [...]`: `Name` or `Name(args)`.
    fn parse_middleware_ref(&mut self) -> Result<MiddlewareRef, ParseError> {
        let (name_span, name) = self.expect_ident()?;

        if !self.middleware_names.contains(&name) {
            return Err(ParseError {
                span: name_span,
                message: format!("Unknown middleware '{}' in with clause", name),
            });
        }

        let mut args = Vec::new();
        if self.check(&TokenKind::LParen) {
            self.next(); // consume '('
            if !self.check(&TokenKind::RParen) {
                loop {
                    args.push(self.parse_expr(0)?);
                    if !self.match_kind(&TokenKind::Comma) {
                        break;
                    }
                }
            }
            self.expect(
                &TokenKind::RParen,
                "Expected ')' after middleware arguments",
            )?;
        }

        Ok(MiddlewareRef {
            span: name_span,
            name,
            args,
        })
    }

    /// Parse a duration value (e.g. `5s`, `500ms`, `1m`) or a bare number (defaults to seconds).
    /// Used by route attributes like `timeout`, `heartbeat`.
    fn parse_duration_value(&mut self, attr: &str) -> Result<u64, ParseError> {
        match self.peek().kind.clone() {
            TokenKind::Duration(v, unit) => {
                self.next();
                Ok(duration_to_ms(v, &unit))
            }
            TokenKind::Number(v) => {
                self.next();
                Ok((v * 1000.0) as u64)
            }
            _ => Err(ParseError {
                span: self.peek().span,
                message: format!("Expected duration after '{}' (e.g. 5s, 500ms, 1m)", attr),
            }),
        }
    }

    /// Parse a byte size value (e.g. `4kb`, `1mb`) or a bare number (interpreted as bytes).
    /// Used by route attributes like `max_body`.
    fn parse_size_value(&mut self, attr: &str) -> Result<usize, ParseError> {
        match self.peek().kind.clone() {
            TokenKind::ByteSize(bytes) => {
                self.next();
                Ok(bytes)
            }
            TokenKind::Number(v) => {
                self.next();
                Ok(v as usize)
            }
            _ => Err(ParseError {
                span: self.peek().span,
                message: format!("Expected size after '{}' (e.g. 4kb, 1mb, 4096)", attr),
            }),
        }
    }

    /// Build a duplicate-attribute error with both the previous and current spans cited.
    fn dup_attribute_error(&self, current: Span, attr: &str) -> ParseError {
        ParseError {
            span: current,
            message: format!(
                "Route attribute '{}' specified more than once. Each route attribute may appear at most once (in any order).",
                attr
            ),
        }
    }

    fn parse_http_method(&mut self) -> Result<(Span, HttpMethod), ParseError> {
        let t = self.next();
        let m = match t.kind {
            TokenKind::KwGet => HttpMethod::Get,
            TokenKind::KwPost => HttpMethod::Post,
            TokenKind::KwPut => HttpMethod::Put,
            TokenKind::KwPatch => HttpMethod::Patch,
            TokenKind::KwDelete => HttpMethod::Delete,
            TokenKind::KwHead => HttpMethod::Head,
            TokenKind::KwOptions => HttpMethod::Options,
            _ => {
                return Err(ParseError {
                    span: t.span,
                    message: "Expected HTTP method".into(),
                });
            }
        };
        Ok((t.span, m))
    }

    fn parse_route_decl(&mut self) -> Result<RouteDecl, ParseError> {
        let (mspan, method) = self.parse_http_method()?;

        // Optional `prebuilt` and `sse` modifiers between method and path.
        // They may appear in any order; each at most once.
        // `prebuilt` and `sse` are mutually exclusive: a prebuilt response is a
        // single buffered payload, while SSE is a long-lived event stream — the
        // two semantics are incompatible.
        let mut prebuilt = false;
        let mut sse = false;
        let mut prebuilt_span: Option<Span> = None;
        let mut sse_span: Option<Span> = None;
        loop {
            match &self.peek().kind {
                TokenKind::Ident(name) if name == "prebuilt" && !prebuilt => {
                    let tok = self.next();
                    prebuilt = true;
                    prebuilt_span = Some(tok.span);
                }
                TokenKind::Ident(name) if name == "sse" && !sse => {
                    let tok = self.next();
                    sse = true;
                    sse_span = Some(tok.span);
                }
                _ => break,
            }
        }

        if prebuilt && sse {
            // Report the second modifier (whichever appeared later) for a precise caret.
            let (later_span, later_name, earlier_name) = match (prebuilt_span, sse_span) {
                (Some(p), Some(s)) if s.start > p.start => (s, "sse", "prebuilt"),
                (Some(p), Some(_s)) => (p, "prebuilt", "sse"),
                _ => (mspan, "prebuilt", "sse"),
            };
            return Err(ParseError {
                span: later_span,
                message: format!(
                    "`{later_name}` cannot be combined with `{earlier_name}`: a prebuilt route returns a single buffered response, while `sse` opens a long-lived event stream. Pick one."
                ),
            });
        }

        let (pspan, route_pattern) = self.expect_string()?;

        let (path, query_params) = self.parse_route_pattern(&route_pattern)?;
        let params = self.parse_path_param(&path)?;

        // ─── Order-independent route attributes ───
        //
        // The following attributes may appear in ANY order between the path and the
        // handler body. Each may appear at most once; duplicates produce a clear error.
        // Some attributes have BOTH a bare-modifier form (e.g. `timeout 5s`) AND a
        // `with { ... }` config-block form (e.g. `with { timeout: 5s }`); we detect
        // duplication across forms as well.
        //
        // Bare-modifier attributes:    heartbeat, timeout, max_body, without
        // `with` clause:               with [Mw1, Mw2]   OR   with { key: value, ... }
        // Typed injections:            body: T   headers: T   cookies: T   events: E
        let mut heartbeat_ms: Option<u64> = None;
        let mut heartbeat_span: Option<Span> = None;
        let mut timeout_ms: Option<u64> = None;
        let mut timeout_span: Option<Span> = None;
        let mut max_body_size: Option<usize> = None;
        let mut max_body_span: Option<Span> = None;
        let mut without_mw: Vec<String> = Vec::new();
        let mut without_span: Option<Span> = None;
        let mut with_mw: Vec<MiddlewareRef> = Vec::new();
        let mut with_span: Option<Span> = None;
        let mut rate_limit: Option<(u32, String)> = None;
        let mut auth_mode: Option<String> = None;
        let mut csrf: Option<bool> = None;
        let mut cors_origins: Option<Vec<String>> = None;
        let mut route_headers: Vec<(String, String)> = Vec::new();
        let mut upload_config: Option<crate::ast::UploadConfig> = None;
        let mut body_type: Option<String> = None;
        let mut body_inj_span: Option<Span> = None;
        let mut headers_type: Option<String> = None;
        let mut headers_inj_span: Option<Span> = None;
        let mut cookies_type: Option<String> = None;
        let mut cookies_inj_span: Option<Span> = None;
        let mut events_type: Option<String> = None;
        let mut events_inj_span: Option<Span> = None;

        loop {
            let attr_span = self.peek().span;

            // Detect typed injection: one of {body, headers, cookies, events} followed by ':'.
            // `headers`/`cookies` are lexed as KwHeaders/KwCookies; `body`/`events` as Ident.
            let is_inject_kw = matches!(
                &self.peek().kind,
                TokenKind::KwHeaders | TokenKind::KwCookies
            ) || matches!(&self.peek().kind, TokenKind::Ident(n) if n == "body" || n == "events");
            let is_typed_injection = is_inject_kw
                && self.tokens.get(self.i + 1).map(|t| &t.kind) == Some(&TokenKind::Colon);
            if is_typed_injection {
                let (kspan, kw) = self.expect_ident()?;
                self.expect(&TokenKind::Colon, "Expected ':' after injection keyword")?;
                let (_, type_name) = self.expect_ident()?;
                if kw != "events" && !self.type_names.contains(&type_name) {
                    return Err(self.error(&format!(
                        "Unknown type '{}'. Expected a declared type",
                        type_name
                    )));
                }
                if kw == "events" && !self.event_names.contains(&type_name) {
                    return Err(self.error(&format!(
                        "Unknown event '{}'. Expected a declared event name",
                        type_name
                    )));
                }
                match kw.as_str() {
                    "body" => {
                        if let Some(_prev) = body_inj_span {
                            return Err(self.dup_attribute_error(kspan, "body:"));
                        }
                        body_type = Some(type_name);
                        body_inj_span = Some(kspan);
                    }
                    "headers" => {
                        if let Some(_prev) = headers_inj_span {
                            return Err(self.dup_attribute_error(kspan, "headers:"));
                        }
                        headers_type = Some(type_name);
                        headers_inj_span = Some(kspan);
                    }
                    "cookies" => {
                        if let Some(_prev) = cookies_inj_span {
                            return Err(self.dup_attribute_error(kspan, "cookies:"));
                        }
                        cookies_type = Some(type_name);
                        cookies_inj_span = Some(kspan);
                    }
                    "events" => {
                        if let Some(_prev) = events_inj_span {
                            return Err(self.dup_attribute_error(kspan, "events:"));
                        }
                        events_type = Some(type_name);
                        events_inj_span = Some(kspan);
                    }
                    _ => unreachable!(),
                }
                continue;
            }

            match &self.peek().kind {
                TokenKind::Ident(name) if name == "heartbeat" => {
                    if let Some(_prev) = heartbeat_span {
                        return Err(self.dup_attribute_error(attr_span, "heartbeat"));
                    }
                    self.next();
                    heartbeat_ms = Some(self.parse_duration_value("heartbeat")?);
                    heartbeat_span = Some(attr_span);
                }
                TokenKind::Ident(name) if name == "timeout" => {
                    if let Some(_prev) = timeout_span {
                        return Err(self.dup_attribute_error(attr_span, "timeout"));
                    }
                    self.next();
                    timeout_ms = Some(self.parse_duration_value("timeout")?);
                    timeout_span = Some(attr_span);
                }
                TokenKind::Ident(name) if name == "max_body" => {
                    if let Some(_prev) = max_body_span {
                        return Err(self.dup_attribute_error(attr_span, "max_body"));
                    }
                    self.next();
                    max_body_size = Some(self.parse_size_value("max_body")?);
                    max_body_span = Some(attr_span);
                }
                TokenKind::KwWithout => {
                    if let Some(_prev) = without_span {
                        return Err(self.dup_attribute_error(attr_span, "without"));
                    }
                    without_span = Some(attr_span);
                    self.next();
                    self.expect(&TokenKind::LBracket, "Expected '[' after 'without'")?;
                    while !self.check(&TokenKind::RBracket) && !self.check(&TokenKind::Eof) {
                        let (ws, wname) = self.expect_ident()?;
                        if !self.middleware_names.contains(&wname) {
                            return Err(ParseError {
                                span: ws,
                                message: format!(
                                    "Unknown middleware '{}' in without clause",
                                    wname
                                ),
                            });
                        }
                        without_mw.push(wname);
                        if !self.match_kind(&TokenKind::Comma) {
                            break;
                        }
                    }
                    self.expect(&TokenKind::RBracket, "Expected ']' to close without list")?;
                }
                TokenKind::KwWith => {
                    if let Some(_prev) = with_span {
                        return Err(self.dup_attribute_error(attr_span, "with"));
                    }
                    with_span = Some(attr_span);
                    self.next(); // consume 'with'

                    if self.check(&TokenKind::LBrace) {
                        // ── with { ... } config block ──
                        self.next(); // consume '{'
                        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                            let (kspan, key) = self.expect_ident()?;
                            self.expect(
                                &TokenKind::Colon,
                                &format!("Expected ':' after config key '{key}'"),
                            )?;

                            match key.as_str() {
                                "timeout" => {
                                    if let Some(_prev) = timeout_span {
                                        return Err(self.dup_attribute_error(kspan, "timeout"));
                                    }
                                    timeout_ms = Some(self.parse_duration_value("timeout")?);
                                    timeout_span = Some(kspan);
                                }
                                "max_body" => {
                                    if let Some(_prev) = max_body_span {
                                        return Err(self.dup_attribute_error(kspan, "max_body"));
                                    }
                                    max_body_size = Some(self.parse_size_value("max_body")?);
                                    max_body_span = Some(kspan);
                                }
                                "rate_limit" => {
                                    if rate_limit.is_some() {
                                        return Err(self.dup_attribute_error(kspan, "rate_limit"));
                                    }
                                    match self.peek().kind.clone() {
                                        TokenKind::Number(v) => {
                                            self.next();
                                            self.expect(
                                                &TokenKind::Slash,
                                                "Expected '/' after rate limit count",
                                            )?;
                                            let (_, window) = self.expect_ident()?;
                                            rate_limit = Some((v as u32, window));
                                        }
                                        _ => {
                                            return Err(ParseError {
                                                span: self.peek().span,
                                                message:
                                                    "Expected rate limit (e.g. 100/min, 1000/s)"
                                                        .into(),
                                            });
                                        }
                                    }
                                }
                                "auth" => {
                                    if auth_mode.is_some() {
                                        return Err(self.dup_attribute_error(kspan, "auth"));
                                    }
                                    let (_, mode) = self.expect_ident()?;
                                    auth_mode = Some(mode);
                                }
                                "csrf" => {
                                    if csrf.is_some() {
                                        return Err(self.dup_attribute_error(kspan, "csrf"));
                                    }
                                    let val_span = self.peek().span;
                                    let (_, val) = self.expect_ident()?;
                                    match val.as_str() {
                                        "on" | "true" => csrf = Some(true),
                                        "off" | "false" => csrf = Some(false),
                                        _ => {
                                            return Err(ParseError {
                                                span: val_span,
                                                message: "Expected 'on', 'off', 'true', or 'false' for csrf"
                                                    .into(),
                                            });
                                        }
                                    }
                                }
                                "cors" => {
                                    if cors_origins.is_some() {
                                        return Err(self.dup_attribute_error(kspan, "cors"));
                                    }
                                    self.expect(&TokenKind::LBrace, "Expected '{' after cors")?;
                                    while !self.check(&TokenKind::RBrace)
                                        && !self.check(&TokenKind::Eof)
                                    {
                                        let (cks, cors_key) = self.expect_ident()?;
                                        self.expect(
                                            &TokenKind::Colon,
                                            &format!("Expected ':' after '{cors_key}'"),
                                        )?;
                                        match cors_key.as_str() {
                                            "origins" => {
                                                self.expect(
                                                    &TokenKind::LBracket,
                                                    "Expected '[' for origins list",
                                                )?;
                                                let mut origins = Vec::new();
                                                while !self.check(&TokenKind::RBracket)
                                                    && !self.check(&TokenKind::Eof)
                                                {
                                                    let (_, origin) = self.expect_string()?;
                                                    origins.push(origin);
                                                    if !self.match_kind(&TokenKind::Comma) {
                                                        break;
                                                    }
                                                }
                                                self.expect(&TokenKind::RBracket, "Expected ']'")?;
                                                cors_origins = Some(origins);
                                            }
                                            _ => {
                                                return Err(ParseError {
                                                    span: cks,
                                                    message: format!(
                                                        "Unknown cors config key '{}'. Expected: origins",
                                                        cors_key
                                                    ),
                                                });
                                            }
                                        }
                                        self.match_kind(&TokenKind::Comma);
                                    }
                                    self.expect(
                                        &TokenKind::RBrace,
                                        "Expected '}' to close cors block",
                                    )?;
                                }
                                "headers" => {
                                    self.expect(&TokenKind::LBrace, "Expected '{' after headers")?;
                                    while !self.check(&TokenKind::RBrace)
                                        && !self.check(&TokenKind::Eof)
                                    {
                                        let (_, hdr_key) = self.expect_ident()?;
                                        self.expect(
                                            &TokenKind::Colon,
                                            &format!("Expected ':' after '{hdr_key}'"),
                                        )?;
                                        let (_, hdr_val) = self.expect_string()?;
                                        // Convert underscore_case to kebab-case for HTTP headers
                                        let hdr_name = hdr_key.replace('_', "-");
                                        route_headers.push((hdr_name, hdr_val));
                                        self.match_kind(&TokenKind::Comma);
                                    }
                                    self.expect(
                                        &TokenKind::RBrace,
                                        "Expected '}' to close headers block",
                                    )?;
                                }
                                "middleware" => {
                                    self.expect(
                                        &TokenKind::LBracket,
                                        "Expected '[' after middleware",
                                    )?;
                                    while !self.check(&TokenKind::RBracket)
                                        && !self.check(&TokenKind::Eof)
                                    {
                                        let mw_ref = self.parse_middleware_ref()?;
                                        with_mw.push(mw_ref);
                                        if !self.match_kind(&TokenKind::Comma) {
                                            break;
                                        }
                                    }
                                    self.expect(
                                        &TokenKind::RBracket,
                                        "Expected ']' to close middleware list",
                                    )?;
                                }
                                "upload" => {
                                    if upload_config.is_some() {
                                        return Err(self.dup_attribute_error(kspan, "upload"));
                                    }
                                    self.expect(&TokenKind::LBrace, "Expected '{' after upload")?;
                                    let mut ucfg = crate::ast::UploadConfig::default();
                                    while !self.check(&TokenKind::RBrace)
                                        && !self.check(&TokenKind::Eof)
                                    {
                                        let (uspan, ukey) = self.expect_ident()?;
                                        self.expect(
                                            &TokenKind::Colon,
                                            &format!("Expected ':' after '{ukey}'"),
                                        )?;
                                        match ukey.as_str() {
                                            "max_files" => match self.peek().kind.clone() {
                                                TokenKind::Number(v) => {
                                                    self.next();
                                                    ucfg.max_files = Some(v as usize);
                                                }
                                                _ => {
                                                    return Err(ParseError {
                                                        span: self.peek().span,
                                                        message: "Expected number for 'max_files'"
                                                            .into(),
                                                    });
                                                }
                                            },
                                            "max_file_size" => {
                                                ucfg.max_file_size =
                                                    Some(self.parse_size_value("max_file_size")?);
                                            }
                                            "max_total_size" => {
                                                ucfg.max_total_size =
                                                    Some(self.parse_size_value("max_total_size")?);
                                            }
                                            "max_materialize_size" => {
                                                ucfg.max_materialize_size = Some(
                                                    self.parse_size_value("max_materialize_size")?,
                                                );
                                            }
                                            "chunk_size" => {
                                                ucfg.chunk_size =
                                                    Some(self.parse_size_value("chunk_size")?);
                                            }
                                            "allowed_types" | "reject_types" | "allowed_exts" => {
                                                self.expect(
                                                    &TokenKind::LBracket,
                                                    &format!("Expected '[' for {ukey} list"),
                                                )?;
                                                let mut items = Vec::new();
                                                while !self.check(&TokenKind::RBracket)
                                                    && !self.check(&TokenKind::Eof)
                                                {
                                                    let (_, item) = self.expect_string()?;
                                                    items.push(item);
                                                    if !self.match_kind(&TokenKind::Comma) {
                                                        break;
                                                    }
                                                }
                                                self.expect(&TokenKind::RBracket, "Expected ']'")?;
                                                match ukey.as_str() {
                                                    "allowed_types" => {
                                                        ucfg.allowed_types = Some(items)
                                                    }
                                                    "reject_types" => {
                                                        ucfg.reject_types = Some(items)
                                                    }
                                                    "allowed_exts" => {
                                                        ucfg.allowed_exts = Some(items)
                                                    }
                                                    _ => unreachable!(),
                                                }
                                            }
                                            "temp_dir" => {
                                                let (_, dir) = self.expect_string()?;
                                                ucfg.temp_dir = Some(dir);
                                            }
                                            _ => {
                                                return Err(ParseError {
                                                    span: uspan,
                                                    message: format!(
                                                        "Unknown upload config key '{}'. Expected: max_files, max_file_size, max_total_size, max_materialize_size, chunk_size, allowed_types, reject_types, allowed_exts, temp_dir",
                                                        ukey
                                                    ),
                                                });
                                            }
                                        }
                                        self.match_kind(&TokenKind::Comma);
                                    }
                                    self.expect(
                                        &TokenKind::RBrace,
                                        "Expected '}' to close upload block",
                                    )?;
                                    upload_config = Some(ucfg);
                                }
                                _ => {
                                    return Err(ParseError {
                                        span: kspan,
                                        message: format!(
                                            "Unknown route config key '{}'. Expected: timeout, max_body, rate_limit, auth, csrf, cors, headers, middleware, upload",
                                            key
                                        ),
                                    });
                                }
                            }
                            // skip comma/newline between config entries
                            self.match_kind(&TokenKind::Comma);
                        }
                        self.expect(
                            &TokenKind::RBrace,
                            "Expected '}' to close with config block",
                        )?;
                    } else if self.check(&TokenKind::LBracket) {
                        // ── with [Mw1, Mw2(args)] middleware list ──
                        self.next(); // consume '['
                        while !self.check(&TokenKind::RBracket) && !self.check(&TokenKind::Eof) {
                            let mw_ref = self.parse_middleware_ref()?;
                            with_mw.push(mw_ref);
                            if !self.match_kind(&TokenKind::Comma) {
                                break;
                            }
                        }
                        self.expect(&TokenKind::RBracket, "Expected ']' to close with list")?;
                    } else {
                        return Err(ParseError {
                            span: self.peek().span,
                            message:
                                "Expected '[' (middleware list) or '{' (config block) after 'with'"
                                    .into(),
                        });
                    }
                }
                _ => break,
            }
        }

        let handler = self.parse_route_handler_expr(
            params.clone(),
            query_params.clone(),
            headers_type.is_some(),
            cookies_type.is_some(),
        )?;

        // Extract provider injections from handler params:
        // Any param with a type annotation that names a declared provider is a provider injection.
        let mut providers = Vec::new();
        let mut handler = handler;
        let regular_params: Vec<Param> = handler
            .params
            .drain(..)
            .filter(|p| {
                if let Some(TypeAnnotation::Struct(ref tname) | TypeAnnotation::Type(ref tname)) =
                    p.type_ann
                    && self.provider_names.contains(tname) {
                        providers.push(ProviderRef {
                            binding: p.name.clone(),
                            provider: tname.clone(),
                        });
                        return false; // remove from handler params
                    }
                true
            })
            .collect();
        handler.params = regular_params;

        // Inject provider bindings into handler body as `let binding = null;`
        for pref in providers.iter().rev() {
            let stmt = Stmt::Let {
                id: self.fresh_expr_id(),
                span: handler.body.span,
                mutable: false,
                name: pref.binding.clone(),
                type_ann: None,
                init: self.mk_expr(handler.body.span, ExprKind::Null),
            };
            handler.body.stmts.insert(0, stmt);
        }

        let span = Span::join(mspan, handler.span);
        Ok(RouteDecl {
            span: Span::join(span, pspan),
            method,
            path,
            body_type,
            headers_type,
            cookies_type,
            handler,
            path_params: params,
            query_params,
            uses_state: false,
            uses_body: false,    // populated by resolver
            uses_req: false,     // populated by resolver
            uses_query: false,   // populated by resolver
            uses_headers: false, // populated by resolver
            uses_cookies: false, // populated by resolver
            prebuilt,
            sse,
            heartbeat_ms,
            events_type,
            inherited_mw: Vec::new(), // populated by parse_server_items
            with_mw,
            without_mw,
            providers,
            middleware_chain: Vec::new(), // populated by resolver
            max_body_size,
            timeout_ms,
            rate_limit,
            auth_mode,
            csrf,
            cors_origins,
            route_headers,
            upload_config,
            host_targets: Vec::new(),
            fallback_host: false,
        })
    }

    fn parse_route_pattern(&self, pattern: &str) -> Result<(String, Vec<String>), ParseError> {
        let Some((path, query)) = pattern.split_once('?') else {
            return Ok((pattern.to_string(), Vec::new()));
        };

        let mut query_params = Vec::new();
        for raw_name in query.split('&') {
            let name = raw_name.trim();
            if name.is_empty() {
                continue;
            }
            if !query_params.iter().any(|existing| existing == name) {
                query_params.push(name.to_string());
            }
        }

        Ok((path.to_string(), query_params))
    }

    fn parse_path_param(&mut self, path: &str) -> Result<Vec<String>, ParseError> {
        let mut params = Vec::new();
        let mut chars = path.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '{' {
                let mut param_name = String::new();
                while let Some(&nc) = chars.peek() {
                    if nc == '}' {
                        chars.next(); // consume '}'
                        break;
                    } else {
                        param_name.push(nc);
                        chars.next();
                    }
                }
                if param_name.is_empty() {
                    return Err(ParseError {
                        span: Span { start: 0, end: 0 }, // no real span info here
                        message: "Empty path parameter name".into(),
                    });
                }
                params.push(param_name);
            }
        }
        Ok(params)
    }

    fn inject_path_params_into_body(&mut self, body: &mut Block, params: &[String]) {
        // For each param, inject `let <name> = null` at the start of the block.
        // The null init is overwritten at runtime by `define_path_param`.
        for param in params.iter().rev() {
            let stmt = Stmt::Let {
                id: self.fresh_expr_id(),
                span: body.span,
                mutable: false,
                name: param.clone(),
                type_ann: None,
                init: self.mk_expr(body.span, ExprKind::Null),
            };
            body.stmts.insert(0, stmt);
        }
    }

    fn inject_query_params_into_body(&mut self, body: &mut Block, params: &[String]) {
        for param in params.iter().rev() {
            let stmt = Stmt::Let {
                id: self.fresh_expr_id(),
                span: body.span,
                mutable: false,
                name: param.clone(),
                type_ann: None,
                init: self.mk_expr(body.span, ExprKind::Null),
            };
            body.stmts.insert(0, stmt);
        }
    }

    fn inject_headers_into_body(&mut self, body: &mut Block) {
        let stmt = Stmt::Let {
            id: self.fresh_expr_id(),
            span: body.span,
            mutable: false,
            name: "headers".into(),
            type_ann: None,
            init: self.mk_expr(body.span, ExprKind::Null),
        };
        body.stmts.insert(0, stmt);
    }

    fn inject_cookies_into_body(&mut self, body: &mut Block) {
        let stmt = Stmt::Let {
            id: self.fresh_expr_id(),
            span: body.span,
            mutable: false,
            name: "cookies".into(),
            type_ann: None,
            init: self.mk_expr(body.span, ExprKind::Null),
        };
        body.stmts.insert(0, stmt);
    }

    /// Parse `headers { "Key": expr, ... }` statement inside a route handler.
    fn parse_set_headers_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start = self.next().span; // consume 'headers'
        self.expect(&TokenKind::LBrace, "Expected '{' after 'headers'")?;
        let mut fields: Vec<(String, Expr)> = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            // Key is either a quoted string or an identifier
            let key = match self.next().kind {
                TokenKind::Str(s) => s,
                TokenKind::Ident(s) => s,
                kind if kind.as_contextual_ident().is_some() => {
                    kind.as_contextual_ident().unwrap().to_string()
                }
                _ => {
                    return Err(ParseError {
                        span: self.prev().span,
                        message: "Expected string or identifier as header key".into(),
                    });
                }
            };
            self.expect(&TokenKind::Colon, "Expected ':' after header key")?;
            let val = self.parse_expr(0)?;
            fields.push((key, val));
            self.consume_opt_semi();
        }
        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close headers block")?
            .span;
        Ok(Stmt::SetHeaders {
            span: Span::join(start, end),
            fields,
        })
    }

    /// Parse `cookies { name: expr (http_only: true, secure: true, ...) }` statement.
    fn parse_set_cookies_stmt(&mut self) -> Result<Stmt, ParseError> {
        use crate::ast::{CookieEntry, CookieOption};
        let start = self.next().span; // consume 'cookies'
        self.expect(&TokenKind::LBrace, "Expected '{' after 'cookies'")?;
        let mut entries: Vec<CookieEntry> = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let (_, name) = self.expect_ident()?;
            self.expect(&TokenKind::Colon, "Expected ':' after cookie name")?;
            // Use min_bp=91 to stop before '(' (postfix call, bp=90),
            // so the options list `(http_only: true, ...)` isn't consumed
            // as a function-call argument list.
            let value = self.parse_expr(91)?;

            // Optional attribute list: (http_only: true, secure: true, ...)
            let mut options: Vec<CookieOption> = Vec::new();
            if self.match_kind(&TokenKind::LParen) {
                while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
                    let (_, opt_name) = self.expect_ident()?;
                    self.expect(&TokenKind::Colon, "Expected ':' in cookie option")?;
                    match opt_name.as_str() {
                        "http_only" => {
                            let b = match self.next().kind {
                                TokenKind::KwTrue => true,
                                TokenKind::KwFalse => false,
                                _ => {
                                    return Err(ParseError {
                                        span: self.prev().span,
                                        message: "Expected true/false for http_only".into(),
                                    });
                                }
                            };
                            options.push(CookieOption::HttpOnly(b));
                        }
                        "secure" => {
                            let b = match self.next().kind {
                                TokenKind::KwTrue => true,
                                TokenKind::KwFalse => false,
                                _ => {
                                    return Err(ParseError {
                                        span: self.prev().span,
                                        message: "Expected true/false for secure".into(),
                                    });
                                }
                            };
                            options.push(CookieOption::Secure(b));
                        }
                        "same_site" => {
                            let (_, val) = self.expect_ident()?;
                            options.push(CookieOption::SameSite(val));
                        }
                        "max_age" => {
                            let expr = self.parse_expr(0)?;
                            options.push(CookieOption::MaxAge(expr));
                        }
                        "path" => {
                            let (_, val) = self.expect_string()?;
                            options.push(CookieOption::Path(val));
                        }
                        "domain" => {
                            let (_, val) = self.expect_string()?;
                            options.push(CookieOption::Domain(val));
                        }
                        other => {
                            return Err(ParseError {
                                span: self.prev().span,
                                message: format!("Unknown cookie option '{other}'"),
                            });
                        }
                    }
                    if !self.match_kind(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RParen, "Expected ')' to close cookie options")?;
            }
            entries.push(CookieEntry {
                name,
                value,
                options,
            });
            self.consume_opt_semi();
        }
        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close cookies block")?
            .span;
        Ok(Stmt::SetCookies {
            span: Span::join(start, end),
            entries,
        })
    }

    /// Parse `static "/public"` inside server block.
    fn parse_static_dir(&mut self) -> Result<StaticDir, ParseError> {
        let start = self.expect(&TokenKind::KwStatic, "Expected 'static'")?.span;
        let (end, path) = self.expect_string()?;
        Ok(StaticDir {
            span: Span::join(start, end),
            path,
        })
    }

    /// Parse top-level `middleware Name(params) { body }` declaration.
    /// `req` and `next` are implicitly available inside the body.
    fn parse_middleware_decl_top(&mut self) -> Result<MiddlewareDeclTop, ParseError> {
        let start = self
            .expect(&TokenKind::KwMiddleware, "Expected 'middleware'")?
            .span;
        let (_, name) = self.expect_ident()?;

        // Optional parameters: (max_requests: int, ...)
        let mut params = Vec::new();
        if self.check(&TokenKind::LParen) {
            self.next(); // consume '('
            if !self.check(&TokenKind::RParen) {
                loop {
                    params.push(self.parse_param()?);
                    if !self.match_kind(&TokenKind::Comma) {
                        break;
                    }
                }
            }
            self.expect(
                &TokenKind::RParen,
                "Expected ')' after middleware parameters",
            )?;
        }

        let mut body = self.parse_block()?;

        // Inject implicit `req` and `next` as `let req = null; let next = null;`
        // These placeholder slots are filled by the runtime.
        for implicit_name in ["next", "req"].iter() {
            let stmt = Stmt::Let {
                id: self.fresh_expr_id(),
                span: body.span,
                mutable: false,
                name: implicit_name.to_string(),
                type_ann: None,
                init: self.mk_expr(body.span, ExprKind::Null),
            };
            body.stmts.insert(0, stmt);
        }

        // Inject config params as `let param_name = null;`
        // Skip `req` — it is always injected implicitly above.
        for p in params.iter().rev() {
            if p.name == "req" {
                continue;
            }
            let stmt = Stmt::Let {
                id: self.fresh_expr_id(),
                span: body.span,
                mutable: false,
                name: p.name.clone(),
                type_ann: None,
                init: self.mk_expr(body.span, ExprKind::Null),
            };
            body.stmts.insert(0, stmt);
        }

        let span = Span::join(start, body.span);
        Ok(MiddlewareDeclTop {
            span,
            name,
            params,
            body,
            local_count: 0,
        })
    }

    /// Parse top-level `provide Name { body }` or `provide Name(req) { body }` declaration.
    /// `req` is implicitly available inside the body; an explicit `(req)` param is allowed for clarity.
    fn parse_provider_decl(&mut self) -> Result<ProviderDecl, ParseError> {
        let start = self
            .expect(&TokenKind::KwProvide, "Expected 'provide'")?
            .span;
        let (_, name) = self.expect_ident()?;

        // Optional parameters: (req, ...)
        let mut params = Vec::new();
        if self.check(&TokenKind::LParen) {
            self.next(); // consume '('
            if !self.check(&TokenKind::RParen) {
                loop {
                    params.push(self.parse_param()?);
                    if !self.match_kind(&TokenKind::Comma) {
                        break;
                    }
                }
            }
            self.expect(&TokenKind::RParen, "Expected ')' after provider parameters")?;
        }

        let mut body = self.parse_block()?;

        // Always inject `req` as `let req = null;` — it is filled by the runtime.
        // The explicit `(req)` param is decorative only; `req` is always available.
        let stmt = Stmt::Let {
            id: self.fresh_expr_id(),
            span: body.span,
            mutable: false,
            name: "req".to_string(),
            type_ann: None,
            init: self.mk_expr(body.span, ExprKind::Null),
        };
        body.stmts.insert(0, stmt);

        let span = Span::join(start, body.span);
        Ok(ProviderDecl {
            span,
            name,
            body,
            local_count: 0,
        })
    }

    fn parse_route_handler_expr(
        &mut self,
        path_params: Vec<String>,
        query_params: Vec<String>,
        inject_headers: bool,
        inject_cookies: bool,
    ) -> Result<FnExpr, ParseError> {
        let start = self.peek().span;
        let (params, mut body) = if self.check(&TokenKind::LParen) {
            self.next(); // consume '('
            let mut params = Vec::new();
            if !self.check(&TokenKind::RParen) {
                loop {
                    params.push(self.parse_param()?);
                    if self.match_kind(&TokenKind::Comma) {
                        continue;
                    }
                    break;
                }
            }
            self.expect(
                &TokenKind::RParen,
                "Expected ')' after route handler parameters",
            )?;
            let body = self.parse_block()?;
            (params, body)
        } else if self.check(&TokenKind::LBrace) {
            (Vec::new(), self.parse_block()?)
        } else {
            return Err(ParseError {
                span: self.peek().span,
                message: "Expected route handler function (e.g. `(x) { ... }` or `{ ... }`)".into(),
            });
        };

        let query_params: Vec<String> = query_params
            .into_iter()
            .filter(|name| !path_params.iter().any(|path_param| path_param == name))
            .collect();
        self.inject_query_params_into_body(&mut body, &query_params);
        self.inject_path_params_into_body(&mut body, &path_params);
        if inject_cookies {
            self.inject_cookies_into_body(&mut body);
        }
        if inject_headers {
            self.inject_headers_into_body(&mut body);
        }
        let span = Span::join(start, body.span);
        Ok(FnExpr {
            span,
            params,
            has_defer: crate::ast::block_has_defer(&body),
            body,
            local_count: 0,
        })
    }

    // ── WebSocket route parsing ───────────────────────────────

    /// Parse `ws "/path" (ctx) { config { ... } upgrade { ... } on open { ... } ... cleanup { ... } }`
    fn parse_ws_route_decl(&mut self) -> Result<WsRouteDecl, ParseError> {
        let start = self.expect(&TokenKind::KwWs, "Expected 'ws'")?.span;
        let (_, route_pattern) = self.expect_string()?;

        let (path, query_params) = self.parse_route_pattern(&route_pattern)?;
        let path_params = self.parse_path_param(&path)?;

        // Optional context parameter: (ctx)
        let ctx_param = if self.check(&TokenKind::LParen) {
            self.next(); // consume '('
            let (_, name) = self.expect_ident()?;
            self.expect(
                &TokenKind::RParen,
                "Expected ')' after ws context parameter",
            )?;
            Some(name)
        } else {
            None
        };

        self.expect(&TokenKind::LBrace, "Expected '{' after ws route")?;

        let mut config = Vec::new();
        let mut upgrade = None;
        let mut handlers = Vec::new();
        let mut cleanup = None;

        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            if self.check(&TokenKind::KwConfig) {
                self.next();
                config = self.parse_ws_config_block()?;
            } else if self.check(&TokenKind::KwUpgrade) {
                let up_start = self.next().span;
                let body = self.parse_block()?;
                upgrade = Some(WsUpgradeBlock {
                    span: Span::join(up_start, body.span),
                    body,
                    local_count: 0,
                });
            } else if self.check(&TokenKind::KwOn) {
                handlers.push(self.parse_ws_event_handler()?);
            } else if self.check(&TokenKind::KwSubscribe) {
                handlers.push(self.parse_ws_subscribe_handler()?);
            } else if self.check(&TokenKind::KwCleanup) {
                self.next();
                cleanup = Some(self.parse_block()?);
            } else if self.match_kind(&TokenKind::Semi) {
                continue;
            } else {
                return Err(ParseError {
                    span: self.peek().span,
                    message: "Expected 'config', 'upgrade', 'on', 'subscribe', 'cleanup', or '}' in ws route"
                        .into(),
                });
            }
        }

        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close ws route")?
            .span;

        Ok(WsRouteDecl {
            span: Span::join(start, end),
            path,
            ctx_param,
            path_params,
            query_params,
            config,
            upgrade,
            handlers,
            cleanup,
            uses_state: false,
            host_targets: Vec::new(),
            fallback_host: false,
        })
    }

    /// Parse `config { key: expr, ... }`.
    fn parse_ws_config_block(&mut self) -> Result<Vec<WsConfigEntry>, ParseError> {
        self.expect(&TokenKind::LBrace, "Expected '{' after config")?;
        let mut entries = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let (_, name) = self.expect_ident()?;
            self.expect(&TokenKind::Colon, "Expected ':' after config key")?;
            let value = self.parse_expr(0)?;
            self.consume_opt_semi();
            // Allow optional comma
            let _ = self.match_kind(&TokenKind::Comma);
            entries.push(WsConfigEntry { name, value });
        }
        self.expect(&TokenKind::RBrace, "Expected '}' to close config block")?;
        Ok(entries)
    }

    /// Parse `subscribe EventName(param) { ... }` — attaches a custom-event subscription to a ws route.
    fn parse_ws_subscribe_handler(&mut self) -> Result<WsEventHandler, ParseError> {
        let start = self
            .expect(&TokenKind::KwSubscribe, "Expected 'subscribe'")?
            .span;

        let (ev_span, event_name) = self.expect_ident()?;
        if !self.event_names.contains(event_name.as_str()) {
            return Err(ParseError {
                span: ev_span,
                message: format!(
                    "Unknown event '{}'. 'subscribe' is only for declared events (e.g. `event {0} {{ ... }}`)",
                    event_name
                ),
            });
        }

        // Optional parameter: (e)
        let param = if self.check(&TokenKind::LParen) {
            self.next();
            let (_, name) = self.expect_ident()?;
            self.expect(&TokenKind::RParen, "Expected ')' after subscribe parameter")?;
            Some(name)
        } else {
            None
        };

        // Optional guard: where <expr>
        let guard = if self.match_kind(&TokenKind::KwWhere) {
            Some(self.parse_expr(0)?)
        } else {
            None
        };

        let body = self.parse_block()?;

        Ok(WsEventHandler {
            span: Span::join(start, body.span),
            event: WsEventKind::Subscribe(event_name),
            param,
            guard,
            body,
            local_count: 0,
        })
    }

    /// Parse `on open { ... }` or `on message(msg) { ... }`.
    fn parse_ws_event_handler(&mut self) -> Result<WsEventHandler, ParseError> {
        let start = self.expect(&TokenKind::KwOn, "Expected 'on'")?.span;

        // The event name is an identifier (open, message, text, json, binary, ping, pong, close, error)
        let (_, event_name) = self.expect_ident()?;
        let event = match event_name.as_str() {
            "open" => WsEventKind::Open,
            "message" => WsEventKind::Message,
            "text" => WsEventKind::Text,
            "json" => WsEventKind::Json,
            "binary" => WsEventKind::Binary,
            "ping" => WsEventKind::Ping,
            "pong" => WsEventKind::Pong,
            "close" => WsEventKind::Close,
            "error" => WsEventKind::Error,
            c if self.event_names.contains(c) => {
                return Err(ParseError {
                    span: self.peek().span,
                    message: format!(
                        "Custom event '{c}' must use 'subscribe {c}(...)' instead of 'on {c}(...)'"
                    ),
                });
            }
            _ => {
                return Err(ParseError {
                    span: self.peek().span,
                    message: format!(
                        "Unknown WebSocket event '{}'. Expected: open, message, text, json, binary, ping, pong, close, error, or a declared event",
                        event_name
                    ),
                });
            }
        };

        // Optional parameter: (msg)
        let param = if self.check(&TokenKind::LParen) {
            self.next();
            let (_, name) = self.expect_ident()?;
            self.expect(&TokenKind::RParen, "Expected ')' after event parameter")?;
            Some(name)
        } else {
            None
        };

        // Optional guard: where <expr>
        let guard = if self.match_kind(&TokenKind::KwWhere) {
            Some(self.parse_expr(0)?)
        } else {
            None
        };

        let body = self.parse_block()?;

        Ok(WsEventHandler {
            span: Span::join(start, body.span),
            event,
            param,
            guard,
            body,
            local_count: 0,
        })
    }

    fn parse_block(&mut self) -> Result<Block, ParseError> {
        let start = self.expect(&TokenKind::LBrace, "Expected '{'")?.span;
        let mut stmts = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            stmts.push(self.parse_stmt()?);
        }
        let end = self.expect(&TokenKind::RBrace, "Expected '}'")?.span;
        Ok(Block {
            span: Span::join(start, end),
            stmts,
        })
    }

    fn parse_stmt(&mut self) -> Result<Stmt, ParseError> {
        match &self.peek().kind {
            TokenKind::KwLet => self.parse_decl(),
            TokenKind::KwMut => self.parse_mut_decl(),
            TokenKind::KwReturn => {
                let start = self.next().span;
                let value = self.parse_expr(0)?;
                self.consume_opt_semi();
                Ok(Stmt::Return {
                    span: Span::join(start, self.prev().span),
                    value,
                })
            }
            TokenKind::KwBreak => {
                let start = self.next().span;
                //self.consume_opt_semi();
                Ok(Stmt::Break { span: start })
            }
            TokenKind::KwContinue => {
                let start = self.next().span;
                // self.consume_opt_semi();
                Ok(Stmt::Continue { span: start })
            }
            TokenKind::KwIf => self.parse_if_stmt(),
            TokenKind::KwWhile => self.parse_while_stmt(),
            TokenKind::KwFor => self.parse_for_stmt(),
            TokenKind::KwMatch => self.parse_match_stmt(),
            TokenKind::KwLoop => self.parse_loop_stmt(),
            TokenKind::KwDefer => self.parse_defer_stmt(),
            TokenKind::KwThrow => self.parse_throw_stmt(),
            TokenKind::KwParallel => self.parse_parallel_stmt(),
            TokenKind::KwEmit => self.parse_emit_stmt(),
            TokenKind::KwAssert => self.parse_assert_stmt(),
            TokenKind::KwAssertApprox => self.parse_assert_approx_stmt(),
            // `headers { "Key": expr }` or `cookies { name: expr (opts) }`
            // Only treat as block statement when immediately followed by `{`.
            TokenKind::KwHeaders
                if self.tokens.get(self.i + 1).map(|t| &t.kind) == Some(&TokenKind::LBrace) =>
            {
                self.parse_set_headers_stmt()
            }
            TokenKind::KwCookies
                if self.tokens.get(self.i + 1).map(|t| &t.kind) == Some(&TokenKind::LBrace) =>
            {
                self.parse_set_cookies_stmt()
            }
            TokenKind::LBrace => {
                let block = self.parse_block()?;
                Ok(Stmt::Block(block))
            }
            TokenKind::KwFn => {
                let span = self.peek().span;
                Err(ParseError {
                    span,
                    message: "Functions cannot be declared inside another function or block. Define all functions at the top level".to_string(),
                })
            }

            TokenKind::KwIs => {
                let stmt = self.parse_is_stmt()?;
                Ok(stmt)
            }
            _ => {
                let start = self.peek().span;
                let expr = self.parse_expr(0)?;
                self.consume_opt_semi();
                Ok(Stmt::Expr {
                    span: Span::join(start, self.prev().span),
                    expr,
                })
            }
        }
    }

    fn parse_mut_decl(&mut self) -> Result<Stmt, ParseError> {
        let start = self.next().span;
        let (_, name) = self.expect_ident()?;
        let type_ann = if self.match_kind(&TokenKind::Colon) {
            Some(self.parse_type_annotation()?)
        } else {
            None
        };
        self.expect(&TokenKind::Eq, "Expected '=' in mut")?;
        let init = self.parse_expr(0)?;
        self.consume_opt_semi();
        Ok(Stmt::Let {
            id: self.fresh_expr_id(),
            span: Span::join(start, self.prev().span),
            mutable: true,
            name,
            type_ann,
            init,
        })
    }
    fn parse_decl(&mut self) -> Result<Stmt, ParseError> {
        let start = self.next().span;
        let (_, name) = self.expect_ident()?;
        let type_ann = if self.match_kind(&TokenKind::Colon) {
            Some(self.parse_type_annotation()?)
        } else {
            None
        };
        self.expect(&TokenKind::Eq, "Expected '=' in let")?;
        let init = self.parse_expr(0)?;
        self.consume_opt_semi();
        Ok(Stmt::Let {
            id: self.fresh_expr_id(),
            span: Span::join(start, self.prev().span),
            mutable: false,
            name,
            type_ann,
            init,
        })
    }

    fn parse_match_pattern(&mut self) -> Result<Pattern, ParseError> {
        let t = self.next();
        let pattern = match t.kind {
            TokenKind::Underscore => Pattern::Wildcard,
            TokenKind::KwNull => Pattern::Null,
            TokenKind::KwTrue => Pattern::Bool(true),
            TokenKind::KwFalse => Pattern::Bool(false),
            TokenKind::Number(n) => Pattern::Number(n),
            TokenKind::Duration(v, unit) => Pattern::Duration(duration_to_ns(v, &unit)),
            TokenKind::Str(s) => Pattern::Str(s),
            TokenKind::Ident(s) => Pattern::Str(s),
            TokenKind::IStr(s) => Pattern::IStr(s),
            _ => {
                return Err(ParseError {
                    span: t.span,
                    message: "Expected match pattern (literal or '_')".into(),
                });
            }
        };
        Ok(pattern)
    }

    fn parse_is_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start = self.expect(&TokenKind::KwIs, "Expected 'is'")?.span;
        let bool_expr = self.parse_expr(0)?;

        Ok(Stmt::Is {
            span: Span::join(start, bool_expr.span),
            cond: bool_expr,
        })
    }

    fn parse_match_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start = self.expect(&TokenKind::KwMatch, "Expected 'match'")?.span;
        let match_expr = self.parse_match_expr(start)?;
        Ok(Stmt::Expr {
            span: match_expr.span,
            expr: match_expr,
        })
    }
    fn parse_if_stmt(&mut self) -> Result<Stmt, ParseError> {
        // 'if'
        let if_tok = self.expect(&TokenKind::KwIf, "Expected 'if'")?;
        let start = if_tok.span;

        // condition (allow optional parentheses)
        let cond = if self.match_kind(&TokenKind::LParen) {
            let e = self.parse_expr(0)?;
            self.expect(&TokenKind::RParen, "Expected ')' after if condition")?;
            e
        } else {
            self.parse_cond_expr(0)?
        };

        let then_ = self.parse_block()?; // e.g. parses: { ... }

        let else_ = if self.match_kind(&TokenKind::KwElse) {
            if self.check(&TokenKind::KwIf) {
                // else if → parse nested if as a single-statement block
                let nested_if = self.parse_if_stmt()?;
                let span = match &nested_if {
                    Stmt::If { span, .. } => *span,
                    _ => unreachable!(),
                };
                Some(Block {
                    span,
                    stmts: vec![nested_if],
                })
            } else {
                Some(self.parse_block()?) // plain else { ... }
            }
        } else {
            None
        };

        // span should include else if present
        let end_span = else_.as_ref().map(|b| b.span).unwrap_or(then_.span);

        Ok(Stmt::If {
            span: Span::join(start, end_span),
            cond,
            then_,
            else_,
        })
    }

    fn parse_loop_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start = self.expect(&TokenKind::KwLoop, "Expected 'loop'")?.span;
        let body = self.parse_block()?;
        Ok(Stmt::Loop {
            span: Span::join(start, body.span),
            body,
        })
    }

    fn parse_defer_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start = self.next().span; // consume 'defer'
        let body = self.parse_block()?;
        Ok(Stmt::Defer {
            span: Span::join(start, body.span),
            body,
        })
    }

    /// Parse `parallel { <task>* }`
    ///
    /// Each task inside is one of:
    ///   - `let x = expr`  → JoinValue (barrier + stores result)
    ///   - `_ = expr`      → JoinVoid  (barrier + discards result)
    ///   - `expr`           → Detach    (fire-and-forget)
    fn parse_parallel_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start = self.next().span; // consume 'parallel'

        // New form: parallel(source, limit: N, keep_order: bool) { item => body }
        if self.check(&TokenKind::LParen) {
            return self.parse_parallel_stream_stmt(start);
        }

        // Old form: parallel { ... }
        self.expect(&TokenKind::LBrace, "Expected '{' after parallel")?;

        let mut tasks = Vec::new();

        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let task_start = self.peek().span;

            if self.check(&TokenKind::Underscore) {
                // `_ = expr` → JoinVoid
                self.next(); // consume '_'
                self.expect(&TokenKind::Eq, "Expected '=' after '_' in parallel")?;
                let expr = self.parse_expr(0)?;
                self.consume_opt_semi();
                tasks.push(ParallelTask {
                    id: self.fresh_expr_id(),
                    span: Span::join(task_start, self.prev().span),
                    mode: ParallelMode::JoinVoid,
                    target: None,
                    expr,
                });
            } else if matches!(self.peek().kind, TokenKind::Ident(_))
                && self.tokens.get(self.i + 1).map(|t| &t.kind) == Some(&TokenKind::Eq)
            {
                // `x = expr` → JoinValue
                let (_, name) = self.expect_ident()?;
                self.next(); // consume '='
                let expr = self.parse_expr(0)?;
                self.consume_opt_semi();
                tasks.push(ParallelTask {
                    id: self.fresh_expr_id(),
                    span: Span::join(task_start, self.prev().span),
                    mode: ParallelMode::JoinValue,
                    target: Some(name),
                    expr,
                });
            } else {
                // bare expression → Detach
                let expr = self.parse_expr(0)?;
                self.consume_opt_semi();
                tasks.push(ParallelTask {
                    id: self.fresh_expr_id(),
                    span: Span::join(task_start, self.prev().span),
                    mode: ParallelMode::Detach,
                    target: None,
                    expr,
                });
            }
        }

        let end = self.expect(&TokenKind::RBrace, "Expected '}' after parallel block")?;
        Ok(Stmt::Parallel {
            span: Span::join(start, end.span),
            tasks,
        })
    }

    /// Parse `parallel(source, limit: N, keep_order: bool) { item => body }`.
    /// `start` is the span of the already-consumed `parallel` keyword.
    fn parse_parallel_stream_stmt(&mut self, start: Span) -> Result<Stmt, ParseError> {
        let expr = self.parse_parallel_stream_expr(start)?;
        self.consume_opt_semi();
        Ok(Stmt::Expr {
            span: expr.span,
            expr,
        })
    }

    /// Parse `parallel(source, limit: N, keep_order: bool) { item => body }` as an expression.
    /// `start` is the span of the already-consumed `parallel` keyword.
    fn parse_parallel_stream_expr(&mut self, start: Span) -> Result<Expr, ParseError> {
        self.next(); // consume '('
        let source = self.parse_expr(0)?;

        let mut limit: Option<Expr> = None;
        let mut keep_order = true;

        while self.match_kind(&TokenKind::Comma) {
            let (_, key) = self.expect_ident()?;
            self.expect(&TokenKind::Colon, "Expected ':' after parallel option name")?;
            match key.as_str() {
                "limit" => {
                    limit = Some(self.parse_expr(0)?);
                }
                "keep_order" => {
                    let v = self.parse_expr(0)?;
                    keep_order = matches!(&v.kind, ExprKind::Bool(true));
                }
                other => {
                    return Err(self.error(&format!(
                        "Unknown parallel option '{}'; expected 'limit' or 'keep_order'",
                        other
                    )));
                }
            }
        }

        self.expect(&TokenKind::RParen, "Expected ')' after parallel arguments")?;
        self.expect(&TokenKind::LBrace, "Expected '{' after parallel(...)")?;

        // Parse `item => body_stmts`
        let (_, param) = self.expect_ident()?;
        self.expect(
            &TokenKind::Arrow,
            "Expected '=>' after item name in parallel block",
        )?;

        let body_start = self.prev().span;
        let mut stmts = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            stmts.push(self.parse_stmt()?);
        }
        let end = self.expect(&TokenKind::RBrace, "Expected '}' to close parallel block")?;

        let body = Block {
            span: Span::join(body_start, end.span),
            stmts,
        };

        let span = Span::join(start, end.span);
        Ok(self.mk_expr(
            span,
            ExprKind::ParallelStream {
                source: Box::new(source),
                limit: limit.map(Box::new),
                keep_order,
                param,
                body,
            },
        ))
    }

    fn parse_throw_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start = self.next().span; // consume 'throw'
        let value = self.parse_expr(0)?;
        self.consume_opt_semi();
        Ok(Stmt::Throw {
            span: Span::join(start, self.prev().span),
            value,
        })
    }

    fn parse_emit_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start = self.next().span; // consume 'emit'
        if self.match_kind(&TokenKind::KwFrom) {
            let value = self.parse_expr(0)?;
            self.consume_opt_semi();
            Ok(Stmt::EmitFrom {
                span: Span::join(start, self.prev().span),
                value,
            })
        } else if let TokenKind::Ident(ref name) = self.peek().kind {
            // Check if this is `emit EventName { ... }`
            let name_clone = name.clone();
            if self.event_names.contains(&name_clone) {
                // Look ahead for `{` after the ident
                if self.tokens.get(self.i + 1).map(|t| &t.kind) == Some(&TokenKind::LBrace) {
                    self.next(); // consume event name
                    self.expect(&TokenKind::LBrace, "Expected '{' after event name")?;
                    let mut fields = Vec::new();
                    if !self.check(&TokenKind::RBrace) {
                        loop {
                            let (_, field_name) = self.expect_ident()?;
                            self.expect(&TokenKind::Colon, "Expected ':' in event field")?;
                            let value = self.parse_expr(0)?;
                            fields.push((field_name, value));
                            if self.match_kind(&TokenKind::Comma) {
                                continue;
                            }
                            break;
                        }
                    }
                    self.expect(&TokenKind::RBrace, "Expected '}' to close event emit")?;
                    self.consume_opt_semi();
                    return Ok(Stmt::EmitEvent {
                        span: Span::join(start, self.prev().span),
                        event_name: name_clone,
                        fields,
                    });
                }
            }

            // Fallback: stream emit
            let value = self.parse_expr(0)?;
            self.consume_opt_semi();
            Ok(Stmt::Emit {
                span: Span::join(start, self.prev().span),
                value,
            })
        } else {
            let value = self.parse_expr(0)?;
            self.consume_opt_semi();
            Ok(Stmt::Emit {
                span: Span::join(start, self.prev().span),
                value,
            })
        }
    }

    fn parse_for_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start = self.expect(&TokenKind::KwFor, "Expected 'for'")?.span;

        let (span, variable) = self.expect_ident()?;
        let ident_expr = self.mk_expr(span, ExprKind::Ident(variable.clone()));
        let index_variable = if self.match_kind(&TokenKind::Comma) {
            let (index_span, index_name) = self.expect_ident()?;
            Some(self.mk_expr(index_span, ExprKind::Ident(index_name)))
        } else {
            None
        };
        self.expect(&TokenKind::KwIn, "Expected 'in' in for loop")?;
        let iterable = self.parse_cond_expr(0)?;
        let body = self.parse_block()?;

        Ok(Stmt::ForIn {
            span: Span::join(start, body.span),
            variable: ident_expr,
            index_variable,
            iterable: Box::new(iterable),
            body,
        })
    }
    fn parse_while_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start = self.expect(&TokenKind::KwWhile, "Expected 'while'")?.span;

        // condition: allow optional parentheses
        let cond = if self.match_kind(&TokenKind::LParen) {
            let e = self.parse_expr(0)?;
            self.expect(&TokenKind::RParen, "Expected ')' after while condition")?;
            e
        } else {
            self.parse_cond_expr(0)?
        };

        let body = self.parse_block()?;

        Ok(Stmt::While {
            span: Span::join(start, body.span),
            cond,
            body,
        })
    }

    fn parse_expr(&mut self, min_bp: u8) -> Result<Expr, ParseError> {
        let mut left = self.parse_prefix()?;

        loop {
            // stop tokens that can't continue an expression
            if matches!(
                self.peek().kind,
                TokenKind::RParen
                    | TokenKind::RBracket
                    | TokenKind::RBrace
                    | TokenKind::Comma
                    | TokenKind::Semi
                    | TokenKind::Eof
            ) {
                break;
            }

            // postfix: call, member, opt member
            if let Some((lbp, rbp, kind)) = self.postfix_bp() {
                let _ = rbp;
                if lbp < min_bp {
                    break;
                }
                match kind {
                    PostfixKind::Call => {
                        let call_span_start = span_of(&left);
                        self.expect(&TokenKind::LParen, "Expected '('")?;
                        let args = self.parse_arg_list(TokenKind::RParen)?;
                        let end = self.expect(&TokenKind::RParen, "Expected ')'")?.span;
                        //Expr::Call(Span::join(call_span_start, end), Box::new(left), args)
                        left = self.mk_expr(
                            Span::join(call_span_start, end),
                            ExprKind::Call(Box::new(left), args),
                        );
                        // GraphQL fetch block: `Type.find(pk) { sel }` /
                        // `Type.all(args) { sel }` (spec §5). Only attaches to an
                        // ORM fetch verb, and never when a `{` opens an enclosing
                        // control-flow body (`no_fetch_block`).
                        if !self.no_fetch_block
                            && self.check(&TokenKind::LBrace)
                            && Self::is_fetch_call(&left)
                        {
                            left = self.parse_fetch_block(left)?;
                        }
                        continue;
                    }
                    PostfixKind::Member => {
                        self.next(); // consume '.'
                        let (s, name) = self.expect_ident()?;
                        let span = Span::join(span_of(&left), s);
                        left = self.mk_expr(span, ExprKind::Member(Box::new(left), name));
                        continue;
                    }
                    PostfixKind::OptMember => {
                        self.next(); // consume '?.'
                        let (s, name) = self.expect_ident()?;
                        let span = Span::join(span_of(&left), s);
                        left = self.mk_expr(span, ExprKind::OptMember(Box::new(left), name));
                        continue;
                    }

                    PostfixKind::Index => {
                        let start = span_of(&left);
                        self.expect(&TokenKind::LBracket, "Expected '['")?;
                        let index = self.parse_expr(0)?;
                        let end = self
                            .expect(&TokenKind::RBracket, "Expected ']' after index")?
                            .span;

                        left = self.mk_expr(
                            Span::join(start, end),
                            ExprKind::Index(Box::new(left), Box::new(index)),
                        );
                        continue;
                    }

                    PostfixKind::Unwrap => {
                        let bang = self.next(); // consume `!`
                        let span = Span::join(span_of(&left), bang.span);
                        left = self.mk_expr(span, ExprKind::ForceThrow(Box::new(left)));
                        continue;
                    }
                }
            }

            // infix operators
            let op = self.peek().kind.clone();
            let (lbp, rbp) = match infix_bp(&op) {
                Some(p) => p,
                None => break,
            };
            if lbp < min_bp {
                break;
            }

            // special infix: catch (needs handler parsing)
            if matches!(op, TokenKind::KwCatch) {
                let start = span_of(&left);
                self.next(); // consume 'catch'

                // Optional error binding: catch(e) or catch
                let err_param = if self.match_kind(&TokenKind::LParen) {
                    let name = match self.next().kind {
                        TokenKind::Ident(n) => n,
                        _ => return Err(self.error("expected identifier in catch(e)")),
                    };
                    if !self.match_kind(&TokenKind::RParen) {
                        return Err(self.error("expected ')' after catch parameter"));
                    }
                    Some(name)
                } else {
                    None
                };

                let handler = if self.match_kind(&TokenKind::Arrow) {
                    let e = self.parse_expr(rbp)?;
                    CatchHandler::Arrow(err_param, Box::new(e))
                } else {
                    let b = self.parse_block()?;
                    CatchHandler::Block(err_param, b)
                };
                let end = match &handler {
                    CatchHandler::Block(_, b) => b.span,
                    CatchHandler::Arrow(_, e) => span_of(e),
                };
                left = self.mk_expr(
                    Span::join(start, end),
                    ExprKind::Catch(Box::new(left), handler),
                );
                continue;
            } else if self.check(&TokenKind::LBracket) {
                let (l_bp, _) = (90u8, 91u8);
                if l_bp < min_bp {
                    break;
                }

                let start = span_of(&left);
                self.next(); // consume '['

                let index = self.parse_expr(0)?;
                let end = self
                    .expect(&TokenKind::RBracket, "Expected ']' after index")?
                    .span;
                let span = Span::join(start, end);

                left = self.mk_expr(span, ExprKind::Index(Box::new(left), Box::new(index)));
                continue;
            }

            // `expr is TypeName` — runtime type-check expression
            if matches!(op, TokenKind::KwIs) {
                let start = span_of(&left);
                self.next(); // consume 'is'
                // Accept identifiers and keywords that serve as type names
                let t = self.next();
                let (end, type_name) = match &t.kind {
                    TokenKind::Ident(s) => (t.span, s.clone()),
                    TokenKind::KwNull => (t.span, "null".to_string()),
                    kind if kind.as_contextual_ident().is_some() => {
                        (t.span, kind.as_contextual_ident().unwrap().to_string())
                    }
                    _ => return Err(self.error("Expected type name after 'is'")),
                };
                let span = Span::join(start, end);
                left = self.mk_expr(span, ExprKind::IsType(Box::new(left), type_name));
                continue;
            }

            // consume operator and parse right
            let op_tok = self.next();
            let right = self.parse_expr(rbp)?;

            let full_span = Span::join(span_of(&left), span_of(&right));

            left = match op_tok.kind {
                TokenKind::QQ => self.mk_expr(
                    full_span,
                    ExprKind::Coalesce(Box::new(left), Box::new(right)),
                ),

                TokenKind::Plus => self.mk_expr(
                    full_span,
                    ExprKind::Binary(Box::new(left), BinOp::Add, Box::new(right)),
                ),
                TokenKind::Minus => self.mk_expr(
                    full_span,
                    ExprKind::Binary(Box::new(left), BinOp::Sub, Box::new(right)),
                ),
                TokenKind::Star => self.mk_expr(
                    full_span,
                    ExprKind::Binary(Box::new(left), BinOp::Mul, Box::new(right)),
                ),
                TokenKind::Slash => self.mk_expr(
                    full_span,
                    ExprKind::Binary(Box::new(left), BinOp::Div, Box::new(right)),
                ),
                TokenKind::Percent => self.mk_expr(
                    full_span,
                    ExprKind::Binary(Box::new(left), BinOp::Mod, Box::new(right)),
                ),

                TokenKind::EqEq => self.mk_expr(
                    full_span,
                    ExprKind::Binary(Box::new(left), BinOp::Eq, Box::new(right)),
                ),
                TokenKind::Neq => self.mk_expr(
                    full_span,
                    ExprKind::Binary(Box::new(left), BinOp::Ne, Box::new(right)),
                ),

                TokenKind::Lt => self.mk_expr(
                    full_span,
                    ExprKind::Binary(Box::new(left), BinOp::Lt, Box::new(right)),
                ),
                TokenKind::Lte => self.mk_expr(
                    full_span,
                    ExprKind::Binary(Box::new(left), BinOp::Lte, Box::new(right)),
                ),
                TokenKind::Gt => self.mk_expr(
                    full_span,
                    ExprKind::Binary(Box::new(left), BinOp::Gt, Box::new(right)),
                ),
                TokenKind::Gte => self.mk_expr(
                    full_span,
                    ExprKind::Binary(Box::new(left), BinOp::Gte, Box::new(right)),
                ),

                TokenKind::AndAnd => self.mk_expr(
                    full_span,
                    ExprKind::Binary(Box::new(left), BinOp::And, Box::new(right)),
                ),
                TokenKind::OrOr => self.mk_expr(
                    full_span,
                    ExprKind::Binary(Box::new(left), BinOp::Or, Box::new(right)),
                ),
                TokenKind::Pipe => {
                    self.mk_expr(full_span, ExprKind::Pipe(Box::new(left), Box::new(right)))
                }
                TokenKind::Eq => {
                    if let ExprKind::Ident(name) = left.kind {
                        self.mk_expr(full_span, ExprKind::Assign(name, Box::new(right)))
                    } else if let ExprKind::Member(obj, field) = left.kind {
                        self.mk_expr(
                            full_span,
                            ExprKind::FieldAssign(obj, field, Box::new(right)),
                        )
                    } else if let ExprKind::Index(obj, idx) = left.kind {
                        self.mk_expr(full_span, ExprKind::IndexAssign(obj, idx, Box::new(right)))
                    } else {
                        return Err(ParseError {
                            span: op_tok.span,
                            message: "Invalid assignment target; only variables, fields, and indices allowed"
                                .into(),
                        });
                    }
                }
                TokenKind::PlusEq => {
                    let name = match &left.kind {
                        ExprKind::Ident(name) => name.clone(),
                        _ => {
                            return Err(ParseError {
                                span: op_tok.span,
                                message: "Invalid += target; only simple variables allowed".into(),
                            });
                        }
                    };
                    let add_expr = self.mk_expr(
                        full_span,
                        ExprKind::Binary(Box::new(left), BinOp::Add, Box::new(right)),
                    );
                    self.mk_expr(full_span, ExprKind::Assign(name, Box::new(add_expr)))
                }

                other => {
                    return Err(ParseError {
                        span: op_tok.span,
                        message: format!("Unexpected infix operator: {:?}", other),
                    });
                }
            };
        }

        Ok(left)
    }

    fn parse_match_expr(&mut self, start: Span) -> Result<Expr, ParseError> {
        let value = self.parse_cond_expr(0)?;
        self.expect(&TokenKind::LBrace, "Expected '{' after match value")?;

        let mut arms = Vec::new();

        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let pattern = self.parse_match_pattern()?;
            self.expect(&TokenKind::Arrow, "Expected '=>' after match pattern")?;
            let body = self.parse_expr(0)?;
            arms.push((pattern, body));

            if self.match_kind(&TokenKind::Comma) {
                continue;
            }
        }

        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close match")?
            .span;
        Ok(self.mk_expr(
            Span::join(start, end),
            ExprKind::Match {
                value: Box::new(value),
                arms,
            },
        ))
    }

    /// True when `expr` is a call to an ORM fetch entry point — the only calls a
    /// GraphQL selection set (spec §5) may follow: `Type.find(...)`,
    /// `Type.all(...)`, `Type.first(...)`, `Type.get(...)`, or a query-builder
    /// terminal of the same name.
    fn is_fetch_call(expr: &Expr) -> bool {
        if let ExprKind::Call(callee, _) = &expr.kind
            && let ExprKind::Member(_, name) = &callee.kind
        {
            matches!(name.as_str(), "find" | "all" | "first" | "get")
        } else {
            false
        }
    }

    /// Parse a fetch-block selection set attached to a fetch call, producing a
    /// `Fetch` expression (spec §5). Assumes the next token is `{`.
    fn parse_fetch_block(&mut self, base: Expr) -> Result<Expr, ParseError> {
        let start = span_of(&base);
        self.expect(&TokenKind::LBrace, "Expected '{' to open fetch selection")?;
        // Inside a selection set, nested selections and field arguments may again
        // contain `{`, so the control-flow guard is lifted for the body.
        let prev = self.no_fetch_block;
        self.no_fetch_block = false;
        let selection = self.parse_selection_set()?;
        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close fetch selection")?
            .span;
        self.no_fetch_block = prev;
        Ok(self.mk_expr(
            Span::join(start, end),
            ExprKind::Fetch {
                base: Box::new(base),
                selection,
            },
        ))
    }

    /// Parse the comma/whitespace-separated fields between `{` and `}`:
    /// `alias: name(args) { nested }`, where alias, args and nested are optional.
    fn parse_selection_set(&mut self) -> Result<Vec<FieldSel>, ParseError> {
        let mut fields = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            // `name` or `alias: name`
            let (_, first) = self.expect_ident()?;
            let (alias, name) = if self.match_kind(&TokenKind::Colon) {
                let (_, real) = self.expect_ident()?;
                (Some(first), real)
            } else {
                (None, first)
            };

            // optional `(arg: value, ...)`
            let args = if self.match_kind(&TokenKind::LParen) {
                let a = self.parse_arg_list(TokenKind::RParen)?;
                self.expect(&TokenKind::RParen, "Expected ')' after fetch field arguments")?;
                a
            } else {
                Vec::new()
            };

            // optional nested `{ ... }`
            let selection = if self.check(&TokenKind::LBrace) {
                self.expect(&TokenKind::LBrace, "Expected '{'")?;
                let s = self.parse_selection_set()?;
                self.expect(&TokenKind::RBrace, "Expected '}' to close nested selection")?;
                s
            } else {
                Vec::new()
            };

            fields.push(FieldSel {
                alias,
                name,
                args,
                selection,
            });

            // Fields are separated by an optional comma (GraphQL allows none).
            self.match_kind(&TokenKind::Comma);
        }
        Ok(fields)
    }

    fn parse_str_expr(&mut self, start: Span, s: String) -> Result<Expr, ParseError> {
        Ok(self.mk_expr(start, ExprKind::Str(s)))
    }

    fn parse_interp_str_expr(&mut self, start: Span, s: String) -> Result<Expr, ParseError> {
        // We'll split into parts: Str(...) and arbitrary Expr(...)
        // Example: "Hi ${name}!" => [Str("Hi "), Ident("name"), Str("!")]
        let mut parts: Vec<Expr> = Vec::new();

        // We'll scan by byte offsets (safe because we're slicing by known ASCII markers).
        let bytes = s.as_bytes();
        let mut i: usize = 0;
        let mut literal_start: usize = 0;

        while i + 1 < bytes.len() {
            // Handle escaped interpolation: "\${" should be treated as literal "${"
            if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                // Keep scanning; we will later include "${" as literal (without backslash).
                // We just skip the backslash here by letting the literal include '$' '{'.
                // Push the literal up to the backslash, then continue after it.
                if i > literal_start {
                    let lit = &s[literal_start..i];
                    let sp = Span {
                        start: start.start + literal_start,
                        end: start.start + i,
                    };
                    parts.push(self.mk_expr(sp, ExprKind::Str(lit.to_string())));
                }
                // push "${" as literal (skip the backslash)
                let sp = Span {
                    start: start.start + (i + 1),
                    end: start.start + (i + 2),
                };
                parts.push(self.mk_expr(sp, ExprKind::Str("{".to_string())));
                i += 2;
                literal_start = i;
                continue;
            }

            // Start of interpolation: "${"
            if bytes[i] == b'{' {
                // Push literal chunk before "${"
                if i > literal_start {
                    let lit = &s[literal_start..i];
                    let sp = Span {
                        start: start.start + literal_start,
                        end: start.start + i,
                    };
                    parts.push(self.mk_expr(sp, ExprKind::Str(lit.to_string())));
                }

                // Find closing "}"
                let expr_start = i + 1;
                let mut j = expr_start;
                while j < bytes.len() && bytes[j] != b'}' {
                    j += 1;
                }
                if j >= bytes.len() {
                    return Err(ParseError {
                        span: Span {
                            start: start.start + i,
                            end: start.end,
                        },
                        message: "Unclosed string interpolation: expected '}'".into(),
                    });
                }

                let expr_src = s[expr_start..j].trim();
                if expr_src.is_empty() {
                    return Err(ParseError {
                        span: Span {
                            start: start.start + expr_start,
                            end: start.start + j,
                        },
                        message: "Empty interpolation: '{}' is not allowed".into(),
                    });
                }

                // Span covering just the inside of ${ ... }
                let expr_span = Span {
                    start: start.start + expr_start,
                    end: start.start + j,
                };

                // Parse the embedded expression using a sub-parser.
                // You need to implement/wire `parse_embedded_expr` to your lexer/parser.
                //
                // IMPORTANT: the embedded parser must consume the whole expr_src (or error),
                // otherwise "Hello ${a b}" would silently parse 'a' and ignore 'b'.
                let embedded = self.parse_embedded_expr(expr_span, expr_src)?;

                parts.push(embedded);

                // Continue after the closing '}'
                i = j + 1;
                literal_start = i;
                continue;
            }

            i += 1;
        }

        // Push any trailing literal.
        if s.len() > literal_start {
            let lit = &s[literal_start..s.len()];
            let sp = Span {
                start: start.start + literal_start,
                end: start.start + s.len(),
            };
            parts.push(self.mk_expr(sp, ExprKind::Str(lit.to_string())));
        }

        // If splitting produced only a single literal, keep it as Str (optional nicety).
        if parts.len() == 1
            && let ExprKind::Str(_) = parts[0].kind
        {
            return Ok(self.mk_expr(start, parts.remove(0).kind));
        }

        Ok(self.mk_expr(start, ExprKind::InterpolatedStr(parts)))
    }

    fn parse_embedded_expr(&mut self, span: Span, src: &str) -> Result<Expr, ParseError> {
        let maybe_token = crate::lexer::lex(src, 0);
        match maybe_token {
            Ok(tokens) => {
                // Create a new parser instance for the embedded expression,
                // continuing from the parent parser's ExprId counter to avoid collisions.
                let mut sub_parser = Parser::new(tokens);
                sub_parser.next_expr_id = self.next_expr_id;
                let expr = sub_parser.parse_expr(0)?;

                // Ensure the entire src was consumed by the embedded parser.
                if !matches!(sub_parser.peek().kind, TokenKind::Eof) {
                    return Err(ParseError {
                        span: Span {
                            start: span.start + sub_parser.peek().span.start,
                            end: span.start + sub_parser.peek().span.end,
                        },
                        message: "Unexpected token in string interpolation".into(),
                    });
                }

                // Sync back the ExprId counter so the parent parser continues
                // from where the sub-parser left off.
                self.next_expr_id = sub_parser.next_expr_id;

                Ok(expr)
            }
            Err(e) => Err(ParseError {
                span,
                message: format!(
                    "Failed to parse expression in string interpolation: {:?}",
                    e
                ),
            }),
        }
    }

    fn parse_prefix(&mut self) -> Result<Expr, ParseError> {
        let t: Token = self.next();
        match t.kind {
            TokenKind::KwNull => Ok(self.mk_expr(t.span, ExprKind::Null)),
            TokenKind::KwTrue => Ok(self.mk_expr(t.span, ExprKind::Bool(true))),
            TokenKind::KwFalse => Ok(self.mk_expr(t.span, ExprKind::Bool(false))),
            TokenKind::Number(n) => Ok(self.mk_expr(t.span, ExprKind::Number(n))),
            // Duration literal: accumulate consecutive Duration tokens for compound forms
            // like `1h30m` (lexed as two tokens: Duration(1.0,"h") Duration(30.0,"m")).
            TokenKind::Duration(v, unit) => {
                let mut nanos = duration_to_ns(v, &unit);
                let mut end_span = t.span;
                while let TokenKind::Duration(v2, unit2) = self.peek().kind.clone() {
                    end_span = self.next().span;
                    nanos += duration_to_ns(v2, &unit2);
                }
                let span = Span::join(t.span, end_span);
                Ok(self.mk_expr(span, ExprKind::Duration(nanos)))
            }
            TokenKind::Str(s) => self.parse_str_expr(t.span, s),
            TokenKind::IStr(s) => self.parse_interp_str_expr(t.span, s),
            TokenKind::Ident(s) => {
                // Check for single-param lambda: `x => expr`
                if self.check(&TokenKind::Arrow) {
                    self.next(); // consume '=>'
                    if self.check(&TokenKind::LBrace) {
                        return Err(ParseError {
                            span: self.peek().span,
                            message: "Lambdas must be a single expression — block bodies `{ ... }` are not allowed. Extract the logic into a named top-level fn".into(),
                        });
                    }
                    let body = self.parse_expr(0)?;
                    let span = Span::join(t.span, span_of(&body));
                    return Ok(self.mk_expr(span, ExprKind::Lambda(vec![s], Box::new(body))));
                }
                // Check for struct init: StructName { field: value, ... }
                if self.struct_names.contains(&s) && self.check(&TokenKind::LBrace) {
                    return self.parse_struct_init(t.span, s);
                }
                Ok(self.mk_expr(t.span, ExprKind::Ident(s)))
            }
            TokenKind::KwState => Ok(self.mk_expr(t.span, ExprKind::Ident("state".into()))),
            TokenKind::KwMatch => self.parse_match_expr(t.span),
            TokenKind::KwStream => {
                let body = self.parse_block()?;
                let span = Span::join(t.span, body.span);
                Ok(self.mk_expr(span, ExprKind::Stream(body)))
            }

            // parallel(source, limit: N, keep_order: bool) { item => body }
            // as an expression — returns a LazyStream of emitted values.
            TokenKind::KwParallel if self.check(&TokenKind::LParen) => {
                self.parse_parallel_stream_expr(t.span)
            }

            TokenKind::KwHtml => {
                self.expect(&TokenKind::LBrace, "Expected '{' after 'html'")?;
                let nodes = self.parse_html_children()?;
                let end = self
                    .expect(&TokenKind::RBrace, "Expected '}' to close html block")?
                    .span;
                let span = Span::join(t.span, end);
                Ok(self.mk_expr(span, ExprKind::Html(nodes)))
            }

            TokenKind::KwTrace => {
                // trace.set_attribute(...) / trace.add_event(...) → treat as Ident
                if self.check(&TokenKind::Dot) {
                    Ok(self.mk_expr(t.span, ExprKind::Ident("trace".to_string())))
                } else {
                    // trace "Name" { body } → trace block (lexically-scoped span)
                    let name = self.parse_cond_expr(0)?;
                    self.expect(&TokenKind::LBrace, "Expected '{' after trace block name")?;
                    let mut stmts = Vec::new();
                    while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                        stmts.push(self.parse_stmt()?);
                    }
                    let end = self
                        .expect(&TokenKind::RBrace, "Expected '}' to close trace block")?
                        .span;
                    let body = Block {
                        span: Span::join(t.span, end),
                        stmts,
                    };
                    let span = Span::join(t.span, end);
                    Ok(self.mk_expr(
                        span,
                        ExprKind::TraceBlock {
                            name: Box::new(name),
                            body,
                        },
                    ))
                }
            }

            // `sh$"cmd {expr}"` — run-and-capture shell command
            TokenKind::KwSh => {
                if self.check(&TokenKind::Dot) {
                    // sh.exec(...) — resolve as Ident so the Resource dispatch fires
                    Ok(self.mk_expr(t.span, ExprKind::Ident("sh".to_string())))
                } else if let TokenKind::IStr(_) = self.peek().kind.clone() {
                    let istr_tok = self.next();
                    if let TokenKind::IStr(s) = istr_tok.kind {
                        // Parse as interpolated parts, then wrap as ShCmd
                        let interp = self.parse_interp_str_expr(istr_tok.span, s)?;
                        let parts = match interp.kind {
                            ExprKind::InterpolatedStr(ps) => ps,
                            other => vec![self.mk_expr(interp.span, other)],
                        };
                        let span = Span::join(t.span, istr_tok.span);
                        Ok(self.mk_expr(
                            span,
                            ExprKind::ShCmd {
                                parts,
                                opts: crate::ast::ShCmdOpts::default(),
                            },
                        ))
                    } else {
                        unreachable!()
                    }
                } else {
                    Err(ParseError {
                        span: t.span,
                        message: "Expected '$\"...\"' after 'sh' (e.g. sh$\"git status\")".into(),
                    })
                }
            }

            // `shell { cmd1; cmd2; }` — fail-fast sequential block
            TokenKind::KwShell => {
                self.expect(&TokenKind::LBrace, "Expected '{' after 'shell'")?;
                let mut lines: Vec<Vec<crate::ast::Expr>> = Vec::new();
                while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                    // Each command is an IStr (possibly with interpolations)
                    if let TokenKind::IStr(_) = self.peek().kind.clone() {
                        let istr_tok = self.next();
                        if let TokenKind::IStr(s) = istr_tok.kind {
                            let interp = self.parse_interp_str_expr(istr_tok.span, s)?;
                            let parts = match interp.kind {
                                ExprKind::InterpolatedStr(ps) => ps,
                                other => vec![self.mk_expr(interp.span, other)],
                            };
                            lines.push(parts);
                        }
                    } else {
                        // skip any non-IStr tokens (e.g., Str used as plain command)
                        // Also handle plain Str tokens for commands without interpolation
                        if let TokenKind::Str(s) = self.peek().kind.clone() {
                            let str_tok = self.next();
                            let part = self.mk_expr(str_tok.span, ExprKind::Str(s));
                            lines.push(vec![part]);
                        } else {
                            // Unknown token in shell block — skip it
                            self.next();
                        }
                    }
                }
                let end = self
                    .expect(&TokenKind::RBrace, "Expected '}' to close shell block")?
                    .span;
                let span = Span::join(t.span, end);
                Ok(self.mk_expr(
                    span,
                    ExprKind::ShBlock {
                        lines,
                        opts: crate::ast::ShCmdOpts::default(),
                    },
                ))
            }

            TokenKind::Bang => {
                let rhs = self.parse_expr(80)?; // higher than postfix(90)? lower is ok too, but keep it high
                let span = Span::join(t.span, span_of(&rhs));
                Ok(self.mk_expr(span, ExprKind::Unary(UnOp::Not, Box::new(rhs))))
            }

            TokenKind::Minus => {
                let rhs = self.parse_expr(80)?;
                let span = Span::join(t.span, span_of(&rhs));
                //Expr::Unary(span, UnOp::Neg, Box::new(rhs))
                Ok(self.mk_expr(span, ExprKind::Unary(UnOp::Neg, Box::new(rhs))))
            }

            TokenKind::LParen => {
                // Check if this is a multi-param lambda: `(x, y) => expr`
                // Lookahead: save position, try to parse comma-separated idents, then `)`  `=>`
                if self.is_lambda_params() {
                    let params = self.parse_lambda_params()?;
                    self.expect(&TokenKind::Arrow, "Expected '=>' after lambda params")?;
                    if self.check(&TokenKind::LBrace) {
                        return Err(ParseError {
                            span: self.peek().span,
                            message: "Lambdas must be a single expression — block bodies `{ ... }` are not allowed. Extract the logic into a named top-level fn".into(),
                        });
                    }
                    let body = self.parse_expr(0)?;
                    let span = Span::join(t.span, span_of(&body));
                    return Ok(self.mk_expr(span, ExprKind::Lambda(params, Box::new(body))));
                }
                let e = self.parse_expr(0)?;
                self.expect(&TokenKind::RParen, "Expected ')'")?;
                Ok(e)
            }

            TokenKind::LBracket => {
                // list literal
                let mut items = Vec::new();
                if !self.check(&TokenKind::RBracket) {
                    loop {
                        items.push(self.parse_expr(0)?);
                        if self.match_kind(&TokenKind::Comma) {
                            continue;
                        }
                        break;
                    }
                }
                let end = self.expect(&TokenKind::RBracket, "Expected ']'")?.span;
                Ok(self.mk_expr(Span::join(t.span, end), ExprKind::List(items)))
            }

            TokenKind::LBrace => {
                // map literal: { key: expr, ... }
                let mut entries = Vec::new();
                if !self.check(&TokenKind::RBrace) {
                    loop {
                        let key_tok = self.next();
                        let key = match &key_tok.kind {
                            TokenKind::Ident(s) => MapKey::Ident(Arc::from(s.as_str())),
                            TokenKind::Str(s) => MapKey::Str(Arc::from(s.as_str())),
                            other if other.as_contextual_ident().is_some() => {
                                MapKey::Ident(Arc::from(other.as_contextual_ident().unwrap()))
                            }
                            _ => {
                                return Err(ParseError {
                                    span: key_tok.span,
                                    message: "Expected map key (ident or string)".into(),
                                });
                            }
                        };

                        self.expect(&TokenKind::Colon, "Expected ':' in map entry")?;
                        let val = self.parse_expr(0)?;
                        entries.push((key, val));
                        if self.match_kind(&TokenKind::Comma) {
                            continue;
                        }
                        break;
                    }
                }
                let end = self.expect(&TokenKind::RBrace, "Expected '}'")?.span;
                Ok(self.mk_expr(Span::join(t.span, end), ExprKind::Map(entries)))
            }

            // Any contextual keyword (config, ws, on, upgrade, cleanup, reject,
            // protocol, get, post, state, etc.) used as a variable reference.
            other if other.as_contextual_ident().is_some() => {
                let name = other.as_contextual_ident().unwrap();
                // Check for struct-init: StructName { ... }
                if self.struct_names.contains(name) && self.check(&TokenKind::LBrace) {
                    return self.parse_struct_init(t.span, name.to_string());
                }
                // Check for single-param lambda: `config => expr`
                if self.check(&TokenKind::Arrow) {
                    self.next(); // consume `=>`
                    if self.check(&TokenKind::LBrace) {
                        return Err(ParseError {
                            span: self.peek().span,
                            message: "Lambdas must be a single expression — block bodies `{ ... }` are not allowed. Extract the logic into a named top-level fn".into(),
                        });
                    }
                    let body = self.parse_expr(0)?;
                    let span = Span::join(t.span, span_of(&body));
                    return Ok(self.mk_expr(
                        span,
                        ExprKind::Lambda(vec![name.to_string()], Box::new(body)),
                    ));
                }
                Ok(self.mk_expr(t.span, ExprKind::Ident(name.to_string())))
            }

            other => Err(ParseError {
                span: t.span,
                message: format!("Unexpected token in expression: {:?}", other),
            }),
        }
    }

    // ── HTML parsing ──────────────────────────────────────────

    /// Parse children inside an HTML block until we hit `}` (end of html block),
    /// `</` (closing tag), or EOF.
    fn parse_html_children(&mut self) -> Result<Vec<HtmlNode>, ParseError> {
        let mut nodes = Vec::new();
        loop {
            // Stop at: RBrace (end of html/if/for block), closing tag `</`, or EOF
            if self.check(&TokenKind::RBrace) || self.check(&TokenKind::Eof) {
                break;
            }
            // Closing tag `</ ...` — stop, let parent handle it
            if self.check(&TokenKind::Lt) && self.peek_is_closing_tag() {
                break;
            }
            // If there's a span gap between the last consumed token and the current
            // token, there was source whitespace — inject a single space text node
            // to preserve inline spacing (e.g. `text ${var}`, `</span> ${x}`).
            if !nodes.is_empty() && self.i > 0 {
                let curr_start = self.tokens[self.i].span.start;
                let prev_end = self.tokens[self.i - 1].span.end;
                if curr_start > prev_end {
                    nodes.push(HtmlNode::Text(" ".to_string()));
                }
            }
            nodes.push(self.parse_html_node()?);
        }
        Ok(nodes)
    }

    /// Check if current position is `< /` (a closing tag).
    fn peek_is_closing_tag(&self) -> bool {
        matches!(
            self.tokens.get(self.i),
            Some(Token {
                kind: TokenKind::Lt,
                ..
            })
        ) && matches!(
            self.tokens.get(self.i + 1),
            Some(Token {
                kind: TokenKind::Slash,
                ..
            })
        )
    }

    /// Parse a single HTML node: element, text, interpolation, if, or for.
    fn parse_html_node(&mut self) -> Result<HtmlNode, ParseError> {
        // `<` — start of element or component
        if self.check(&TokenKind::Lt) {
            // Doctype: `<!DOCTYPE html>` — treat as raw text
            if self.peek_is_doctype() {
                return self.parse_html_doctype();
            }
            return self.parse_html_element();
        }

        // `{ if ... }` or `{ for ... }` — control flow block
        if self.check(&TokenKind::LBrace) {
            return self.parse_html_block();
        }

        // Collect text from non-HTML tokens
        self.parse_html_text()
    }

    /// Check if current position is `<!` (doctype or comment)
    fn peek_is_doctype(&self) -> bool {
        matches!(
            self.tokens.get(self.i),
            Some(Token {
                kind: TokenKind::Lt,
                ..
            })
        ) && matches!(
            self.tokens.get(self.i + 1),
            Some(Token {
                kind: TokenKind::Bang,
                ..
            })
        )
    }

    /// Parse a `{ ... }` block in HTML: `{ if ... }`, `{ for ... }`, or `{ expr }`
    fn parse_html_block(&mut self) -> Result<HtmlNode, ParseError> {
        self.expect(&TokenKind::LBrace, "Expected '{' to open html block")?;
        let node = if self.check(&TokenKind::KwIf) {
            self.parse_html_if()?
        } else if self.check(&TokenKind::KwFor) {
            self.parse_html_for(false)?
        } else if self.check(&TokenKind::At) && self.peek_next_is_for() {
            self.next(); // consume @
            self.parse_html_for(true)?
        } else {
            // `{ expr }` — expression interpolation (alternative to `${expr}`)
            let expr = self.parse_expr(0)?;
            HtmlNode::Interpolation(expr)
        };
        self.expect(&TokenKind::RBrace, "Expected '}' to close html block")?;
        Ok(node)
    }

    /// Parse `<!DOCTYPE html>` as a raw text node
    fn parse_html_doctype(&mut self) -> Result<HtmlNode, ParseError> {
        self.next(); // <
        self.next(); // !
        // consume tokens until >, preserving spaces between them
        let mut text = String::from("<!");
        let mut first = true;
        while !self.check(&TokenKind::Gt) && !self.check(&TokenKind::Eof) {
            let tok = self.next();
            if !first {
                text.push(' ');
            }
            text.push_str(&self.token_to_text(&tok));
            first = false;
        }
        self.expect(&TokenKind::Gt, "Expected '>' to close doctype")?;
        text.push('>');
        Ok(HtmlNode::Text(text))
    }

    /// Parse an HTML element or component: `<tag attrs>children</tag>` or `<tag />`
    fn parse_html_element(&mut self) -> Result<HtmlNode, ParseError> {
        self.expect(&TokenKind::Lt, "Expected '<'")?;
        let deferred = self.match_kind(&TokenKind::At);
        let (_, tag_name) = self.parse_html_tag_name()?;

        let is_component = tag_name.chars().next().is_some_and(|c| c.is_uppercase());
        if deferred && !is_component {
            return Err(self.error("'@' is only valid on PascalCase components"));
        }

        // Parse attributes
        let attrs = self.parse_html_attrs()?;

        // Self-closing: `/>` or just `>`
        if self.check(&TokenKind::Slash) {
            self.next(); // consume /
            self.expect(&TokenKind::Gt, "Expected '>' after '/' in self-closing tag")?;
            return if is_component {
                Ok(HtmlNode::Component {
                    name: tag_name,
                    deferred,
                    attrs,
                    children: vec![],
                })
            } else {
                Ok(HtmlNode::Element {
                    tag: tag_name,
                    attrs,
                    children: vec![],
                })
            };
        }

        self.expect(&TokenKind::Gt, "Expected '>'")?;

        // Void elements (no closing tag needed)
        if is_void_element(&tag_name) {
            return Ok(HtmlNode::Element {
                tag: tag_name,
                attrs,
                children: vec![],
            });
        }

        // Parse children
        let children = self.parse_html_children()?;

        // Expect closing tag: `</tag>`
        self.expect(&TokenKind::Lt, "Expected '</' closing tag")?;
        self.expect(&TokenKind::Slash, "Expected '/' in closing tag")?;
        let close_deferred = self.match_kind(&TokenKind::At);
        let (_, close_name) = self.parse_html_tag_name()?;
        if close_name != tag_name {
            return Err(self.error(&format!(
                "Mismatched closing tag: expected </{tag_name}>, found </{close_name}>"
            )));
        }
        if close_deferred != deferred {
            return Err(self.error(&format!(
                "Mismatched deferred component marker on <{}{}>",
                if deferred { "@" } else { "" },
                tag_name
            )));
        }
        self.expect(&TokenKind::Gt, "Expected '>' to close tag")?;

        if is_component {
            Ok(HtmlNode::Component {
                name: tag_name,
                deferred,
                attrs,
                children,
            })
        } else {
            Ok(HtmlNode::Element {
                tag: tag_name,
                attrs,
                children,
            })
        }
    }

    /// Parse a tag name which might contain hyphens (e.g. `my-component`, `meta`)
    fn parse_html_tag_name(&mut self) -> Result<(Span, String), ParseError> {
        // Tag names can be keywords too (e.g. `<head>`, `<option>`, `<for>` won't happen but `<meta>` etc.)
        let t = self.next();
        let start = t.span;
        let mut name = match &t.kind {
            TokenKind::Ident(s) => s.clone(),
            // Allow keywords as tag names (head, option, loop, etc.)
            _ => self.token_to_html_tag(&t)?,
        };
        // Consume hyphenated parts: `-ident`
        while self.check(&TokenKind::Minus) {
            if let Some(Token {
                kind: TokenKind::Ident(_),
                ..
            }) = self.tokens.get(self.i + 1)
            {
                self.next(); // consume -
                let (_, part) = self.expect_ident()?;
                name.push('-');
                name.push_str(&part);
            } else {
                break;
            }
        }
        Ok((start, name))
    }

    /// Convert a keyword token to its string representation for use as an HTML tag name
    fn token_to_html_tag(&self, t: &Token) -> Result<String, ParseError> {
        match &t.kind {
            TokenKind::Ident(s) => Ok(s.clone()),
            TokenKind::KwLoop => Ok("loop".to_string()),
            TokenKind::KwMatch => Ok("match".to_string()),
            TokenKind::KwHead => Ok("head".to_string()),
            TokenKind::KwOptions => Ok("options".to_string()),
            TokenKind::KwDelete => Ok("delete".to_string()),
            TokenKind::KwFn => Ok("fn".to_string()),
            TokenKind::KwHtml => Ok("html".to_string()),
            TokenKind::KwType => Ok("type".to_string()),
            _ => Err(ParseError {
                span: t.span,
                message: format!("Expected tag name, found {:?}", t.kind),
            }),
        }
    }

    /// Generic helper: convert any token into displayable text for doctype
    fn token_to_text(&self, t: &Token) -> String {
        match &t.kind {
            TokenKind::Ident(s) => s.clone(),
            TokenKind::Str(s) => format!("\"{}\"", s),
            TokenKind::Number(n) => n.to_string(),
            TokenKind::KwHtml => "html".to_string(),
            _ => format!("{:?}", t.kind).to_lowercase(),
        }
    }

    /// Parse attributes: `name="value"` or `name={expr}`
    fn parse_html_attrs(&mut self) -> Result<Vec<HtmlAttr>, ParseError> {
        let mut attrs = Vec::new();
        loop {
            // Attributes end at: `>`, `/`, `}`, EOF
            if matches!(
                self.peek().kind,
                TokenKind::Gt | TokenKind::Slash | TokenKind::RBrace | TokenKind::Eof
            ) {
                break;
            }
            attrs.push(self.parse_html_attr()?);
        }
        Ok(attrs)
    }

    /// Parse a single attribute: `name="value"` or `name={expr}`
    fn parse_html_attr(&mut self) -> Result<HtmlAttr, ParseError> {
        let (_, name) = self.parse_html_tag_name()?;
        // Boolean attribute (no value): `checked`, `disabled`
        if !self.check(&TokenKind::Eq) {
            return Ok(HtmlAttr::Static {
                name,
                value: String::new(),
            });
        }
        self.expect(&TokenKind::Eq, "Expected '=' in attribute")?;

        // Static: `name="value"`
        if matches!(self.peek().kind, TokenKind::Str(_)) {
            let t = self.next();
            if let TokenKind::Str(s) = t.kind {
                return Ok(HtmlAttr::Static { name, value: s });
            }
        }

        // Dynamic: `name={expr}`
        if self.check(&TokenKind::LBrace) {
            self.next(); // consume {
            let expr = self.parse_expr(0)?;
            self.expect(
                &TokenKind::RBrace,
                "Expected '}' after dynamic attribute expression",
            )?;
            return Ok(HtmlAttr::Dynamic { name, value: expr });
        }

        Err(self.error("Expected string or {expr} for attribute value"))
    }

    /// Parse `if cond { nodes } else { nodes }` inside an html block
    fn parse_html_if(&mut self) -> Result<HtmlNode, ParseError> {
        self.expect(&TokenKind::KwIf, "Expected 'if'")?;
        let cond = self.parse_expr(0)?;
        self.expect(
            &TokenKind::LBrace,
            "Expected '{' after if condition in html",
        )?;
        let then_ = self.parse_html_children()?;
        self.expect(&TokenKind::RBrace, "Expected '}' to close if block in html")?;

        let else_ = if self.match_kind(&TokenKind::KwElse) {
            if self.check(&TokenKind::KwIf) {
                // else if → wrap in a single If node
                let nested = self.parse_html_if()?;
                vec![nested]
            } else {
                self.expect(&TokenKind::LBrace, "Expected '{' after else in html")?;
                let nodes = self.parse_html_children()?;
                self.expect(
                    &TokenKind::RBrace,
                    "Expected '}' to close else block in html",
                )?;
                nodes
            }
        } else {
            vec![]
        };

        Ok(HtmlNode::If { cond, then_, else_ })
    }

    /// Parse `for var in expr { nodes }` inside an html block.
    /// When `streamed` is true (`@for` syntax), each iteration flushes its
    /// rendered HTML as a separate chunk for incremental streaming.
    fn parse_html_for(&mut self, streamed: bool) -> Result<HtmlNode, ParseError> {
        self.expect(&TokenKind::KwFor, "Expected 'for'")?;
        let var_id = self.fresh_expr_id();
        let (_, variable) = self.expect_ident()?;
        self.expect(&TokenKind::KwIn, "Expected 'in' in for loop")?;
        let iterable = self.parse_expr(0)?;
        self.expect(&TokenKind::LBrace, "Expected '{' after for..in in html")?;
        let body = self.parse_html_children()?;
        self.expect(
            &TokenKind::RBrace,
            "Expected '}' to close for block in html",
        )?;
        // Optional `else { fallback nodes }` — visible while stream is running.
        let fallback = if matches!(self.peek().kind, TokenKind::KwElse) {
            self.next(); // consume `else`
            self.expect(&TokenKind::LBrace, "Expected '{' after else in @for")?;
            let nodes = self.parse_html_children()?;
            self.expect(&TokenKind::RBrace, "Expected '}' to close @for else block")?;
            nodes
        } else {
            vec![]
        };
        Ok(HtmlNode::ForIn {
            var_id,
            variable,
            iterable,
            body,
            fallback,
            streamed,
        })
    }

    /// Check if the token after current `@` is `for`.
    fn peek_next_is_for(&self) -> bool {
        matches!(
            self.tokens.get(self.i + 1),
            Some(Token {
                kind: TokenKind::KwFor,
                ..
            })
        )
    }

    /// Parse raw text content between HTML tags.
    /// Collects ident tokens, keywords, punctuation, etc. as text.
    /// Stops at `<` (new tag), `{` (could be start of control flow within parent),
    /// `}` (end of block), or EOF.
    fn parse_html_text(&mut self) -> Result<HtmlNode, ParseError> {
        let mut text = String::new();

        loop {
            // Stop conditions
            if matches!(
                self.peek().kind,
                TokenKind::Lt | TokenKind::LBrace | TokenKind::RBrace | TokenKind::Eof
            ) {
                break;
            }

            // Handle IStr tokens as interpolation: $"...{expr}..."
            if matches!(self.peek().kind, TokenKind::IStr(_)) {
                if !text.is_empty() {
                    break;
                }
                let t = self.next();
                if let TokenKind::IStr(s) = t.kind {
                    let iexpr = self.parse_interp_str_expr(t.span, s)?;
                    return Ok(HtmlNode::Interpolation(iexpr));
                }
            }

            // `${expr}` — Dollar followed by LBrace: parse expression, expect RBrace
            if matches!(self.peek().kind, TokenKind::Dollar) {
                if !text.is_empty() {
                    break;
                }
                let _dollar = self.next(); // consume $
                self.expect(&TokenKind::LBrace, "Expected '{' after '$'")?;
                let expr = self.parse_expr(0)?;
                self.expect(
                    &TokenKind::RBrace,
                    "Expected '}' after interpolation expression",
                )?;
                return Ok(HtmlNode::Interpolation(expr));
            }

            let tok = self.next();

            // Accumulate token text with appropriate spacing
            let tok_text = self.token_to_html_text(&tok);
            if !text.is_empty() && self.needs_space_before(&tok, &text) {
                text.push(' ');
            }
            text.push_str(&tok_text);
        }

        if text.is_empty() {
            return Err(self.error("Expected HTML content"));
        }
        Ok(HtmlNode::Text(text))
    }

    /// Convert a token to its text representation for use in HTML text content
    fn token_to_html_text(&self, t: &Token) -> String {
        match &t.kind {
            TokenKind::Ident(s) => s.clone(),
            TokenKind::Str(s) => s.clone(),
            TokenKind::Number(n) => n.to_string(),
            TokenKind::Dot => ".".to_string(),
            TokenKind::Comma => ",".to_string(),
            TokenKind::Colon => ":".to_string(),
            TokenKind::Semi => ";".to_string(),
            TokenKind::Bang => "!".to_string(),
            TokenKind::Question => "?".to_string(),
            TokenKind::Minus => "-".to_string(),
            TokenKind::Plus => "+".to_string(),
            TokenKind::Eq => "=".to_string(),
            TokenKind::Slash => "/".to_string(),
            TokenKind::Star => "*".to_string(),
            TokenKind::LParen => "(".to_string(),
            TokenKind::RParen => ")".to_string(),
            // Keywords appearing as text
            TokenKind::KwNull => "null".to_string(),
            TokenKind::KwTrue => "true".to_string(),
            TokenKind::KwFalse => "false".to_string(),
            TokenKind::KwReturn => "return".to_string(),
            TokenKind::KwLet => "let".to_string(),
            TokenKind::KwHtml => "html".to_string(),
            TokenKind::KwIf => "if".to_string(),
            TokenKind::KwElse => "else".to_string(),
            TokenKind::KwFor => "for".to_string(),
            TokenKind::KwIn => "in".to_string(),
            TokenKind::KwFn => "fn".to_string(),
            TokenKind::KwMatch => "match".to_string(),
            TokenKind::KwWhile => "while".to_string(),
            TokenKind::KwBreak => "break".to_string(),
            TokenKind::KwContinue => "continue".to_string(),
            TokenKind::KwMut => "mut".to_string(),
            TokenKind::KwCatch => "catch".to_string(),
            TokenKind::KwServer => "server".to_string(),
            TokenKind::KwState => "state".to_string(),
            TokenKind::KwMemo => "memo".to_string(),
            TokenKind::KwGet => "get".to_string(),
            TokenKind::KwPost => "post".to_string(),
            TokenKind::KwPut => "put".to_string(),
            TokenKind::KwPatch => "patch".to_string(),
            TokenKind::KwDelete => "delete".to_string(),
            TokenKind::KwHead => "head".to_string(),
            TokenKind::KwOptions => "options".to_string(),
            TokenKind::KwStream => "stream".to_string(),
            TokenKind::KwEmit => "emit".to_string(),
            TokenKind::KwLoop => "loop".to_string(),
            TokenKind::KwFrom => "from".to_string(),
            TokenKind::KwDefer => "defer".to_string(),
            TokenKind::KwStruct => "struct".to_string(),
            TokenKind::KwInterface => "interface".to_string(),
            TokenKind::KwEvent => "event".to_string(),
            TokenKind::KwWhere => "where".to_string(),
            _ => String::new(),
        }
    }

    /// Determine if a space is needed before this token in HTML text
    fn needs_space_before(&self, tok: &Token, prev_text: &str) -> bool {
        // Don't add space after punctuation that clings to next word
        if prev_text.ends_with(['(', '/']) {
            return false;
        }
        // Don't add space before punctuation that clings to previous word
        if matches!(
            tok.kind,
            TokenKind::Dot
                | TokenKind::Comma
                | TokenKind::Colon
                | TokenKind::Semi
                | TokenKind::Bang
                | TokenKind::Question
                | TokenKind::RParen
        ) {
            return false;
        }
        true
    }

    fn parse_arg_list(&mut self, terminator: TokenKind) -> Result<Vec<Arg>, ParseError> {
        let mut args: Vec<Arg> = Vec::new();
        let mut seen_named = false;
        // Inside a bracketed argument list a trailing `{` cannot be a control-flow
        // body, so fetch-block selections are allowed even within a condition.
        // (Parse errors abort compilation, so restoring only on success is fine.)
        let prev_no_fetch = self.no_fetch_block;
        self.no_fetch_block = false;
        if !self.check(&terminator) {
            loop {
                // Named arg: lookahead is `Ident ':'`
                let is_named = matches!(&self.peek().kind, TokenKind::Ident(_))
                    && self.peek_at(1).kind == TokenKind::Colon;
                if is_named {
                    seen_named = true;
                    let (_, name) = self.expect_ident()?;
                    self.expect(&TokenKind::Colon, "Expected ':' after named argument")?;
                    let value = self.parse_expr(0)?;
                    args.push(Arg::Named(name, value));
                } else {
                    if seen_named {
                        return Err(self.error("Positional argument after named argument"));
                    }
                    let value = self.parse_expr(0)?;
                    args.push(Arg::Pos(value));
                }
                if self.match_kind(&TokenKind::Comma) {
                    // Allow trailing comma
                    if self.check(&terminator) {
                        break;
                    }
                    continue;
                }
                break;
            }
        }
        self.no_fetch_block = prev_no_fetch;
        Ok(args)
    }

    fn postfix_bp(&self) -> Option<(u8, u8, PostfixKind)> {
        let current = self.peek();
        match current.kind {
            TokenKind::LParen => Some((90, 91, PostfixKind::Call)),
            TokenKind::Dot => Some((90, 91, PostfixKind::Member)),
            TokenKind::QDot => Some((90, 91, PostfixKind::OptMember)),
            TokenKind::LBracket => Some((90, 91, PostfixKind::Index)),
            TokenKind::Bang => Some((90, 91, PostfixKind::Unwrap)),
            _ => None,
        }
    }

    /// Lookahead check: is the current position a lambda parameter list?
    /// Pattern: `ident (, ident)* ) =>`
    /// Called right after consuming `(`, so self.i points at the first token inside parens.
    fn is_lambda_params(&self) -> bool {
        let mut j = self.i;
        let tokens = &self.tokens;
        let len = tokens.len();

        // Empty params: `() =>`
        if j < len && matches!(tokens[j].kind, TokenKind::RParen) {
            return j + 1 < len && matches!(tokens[j + 1].kind, TokenKind::Arrow);
        }

        loop {
            // Expect ident or contextual keyword used as a param name
            if j >= len
                || (!matches!(tokens[j].kind, TokenKind::Ident(_))
                    && tokens[j].kind.as_contextual_ident().is_none())
            {
                return false;
            }
            j += 1;

            // After ident: `)` or `,`
            if j >= len {
                return false;
            }
            match &tokens[j].kind {
                TokenKind::RParen => {
                    // Check for `=>`
                    return j + 1 < len && matches!(tokens[j + 1].kind, TokenKind::Arrow);
                }
                TokenKind::Comma => {
                    j += 1; // skip comma, expect another ident
                    continue;
                }
                _ => return false,
            }
        }
    }

    /// Parse lambda parameter names. Called after `(` was consumed.
    /// Consumes `ident, ident, ... )`.
    fn parse_lambda_params(&mut self) -> Result<Vec<String>, ParseError> {
        let mut params = Vec::new();
        if !self.check(&TokenKind::RParen) {
            loop {
                let (_, name) = self.expect_ident()?;
                params.push(name);
                if self.match_kind(&TokenKind::Comma) {
                    continue;
                }
                break;
            }
        }
        self.expect(&TokenKind::RParen, "Expected ')' after lambda parameters")?;
        Ok(params)
    }
}

#[derive(Debug, Clone, Copy)]
enum PostfixKind {
    Call,
    Member,
    OptMember,
    Index,
    /// Postfix `!` — force-throw bypass (`expr!`)
    Unwrap,
}

fn span_of(e: &Expr) -> Span {
    e.span
}

/// Infix binding powers (lbp, rbp).
/// v0.1: only wires `??` and `catch` into AST; others reserved.
fn infix_bp(k: &TokenKind) -> Option<(u8, u8)> {
    match k {
        // logical
        TokenKind::OrOr => Some((20, 21)),
        TokenKind::AndAnd => Some((30, 31)),

        // equality
        TokenKind::EqEq | TokenKind::Neq => Some((40, 41)),

        // comparison
        TokenKind::Lt | TokenKind::Lte | TokenKind::Gt | TokenKind::Gte => Some((50, 51)),

        // type check: expr is TypeName
        TokenKind::KwIs => Some((45, 46)),

        // additive
        TokenKind::Plus | TokenKind::Minus => Some((60, 61)),

        // multiplicative
        TokenKind::Star | TokenKind::Slash | TokenKind::Percent => Some((70, 71)),

        // coalesce (weaker than ||/&&)
        TokenKind::QQ => Some((15, 16)),

        // pipe (lazy pipeline, left-to-right)
        TokenKind::Pipe => Some((12, 13)),

        // catch (weakest)
        TokenKind::KwCatch => Some((10, 11)),

        TokenKind::Eq => Some((5, 4)), // (left_bp, right_bp)
        TokenKind::PlusEq => Some((5, 4)),

        _ => None,
    }
}

/// HTML void elements that cannot have children and don't need a closing tag.
fn is_void_element(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}
