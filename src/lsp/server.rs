// ─── Ryo Language Server (Rust) ───────────────────────────────────────────
//
// Communicates over stdin/stdout using the Language Server Protocol.
// Uses the real Ryo lexer, parser and resolver for diagnostics,
// completions, symbols, hover, go-to-definition, formatting, etc.

use std::collections::HashMap;
use std::error::Error;

use lsp_server::{Connection, Message, Notification, Request, RequestId, Response};
use lsp_types::notification::{
    DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument, Notification as _,
};
use lsp_types::request::{
    Completion, DocumentSymbolRequest, Formatting, GotoDefinition, HoverRequest, References,
    Request as _, SignatureHelpRequest,
};
use lsp_types::*;

use crate::compiler::{ast, fmt, lexer, parser, resolver};
use crate::core::span::Span;

// ─── State ───────────────────────────────────────────────────

struct LspState {
    /// Open document contents keyed by URI.
    docs: HashMap<Uri, String>,
    /// Cached analysis per URI.
    analyses: HashMap<Uri, Analysis>,
}

/// Cached result of analysing a single document.
struct Analysis {
    program: Option<ast::Program>,
    symbols: Vec<SymInfo>,
    diagnostics: Vec<Diagnostic>,
    /// Every variable/param definition with its scope.
    vars: Vec<VarDef>,
}

#[derive(Clone)]
struct SymInfo {
    name: String,
    kind: SymbolKind,
    detail: String,
    range: Range,
    selection_range: Range,
}

/// A variable definition with scope information for go-to-definition & completions.
#[derive(Clone, Debug)]
struct VarDef {
    name: String,
    kind: VarKind,
    /// Human-readable type hint (e.g. "string", "number", "array", etc.)
    type_hint: String,
    /// Location where the name is defined.
    def_range: Range,
    /// The enclosing block range — this var is valid within this range.
    scope_range: Range,
}

#[derive(Clone, Debug)]
enum VarKind {
    Let,
    LetMut,
    Param,
    ForVar,
}

// ─── Helpers: byte-offset → line/col ────────────────────────

fn offset_to_position(src: &str, offset: usize) -> Position {
    let offset = offset.min(src.len());
    let mut line = 0u32;
    let mut col = 0u32;
    for (i, ch) in src.char_indices() {
        if i >= offset {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 0;
        } else {
            col += ch.len_utf16() as u32;
        }
    }
    Position::new(line, col)
}

fn span_to_range(src: &str, span: Span) -> Range {
    Range::new(
        offset_to_position(src, span.start),
        offset_to_position(src, span.end),
    )
}

fn position_to_offset(src: &str, pos: Position) -> usize {
    let mut line = 0u32;
    let mut col = 0u32;
    for (i, ch) in src.char_indices() {
        if line == pos.line && col == pos.character {
            return i;
        }
        if ch == '\n' {
            if line == pos.line {
                return i; // past end of line
            }
            line += 1;
            col = 0;
        } else {
            let step = ch.len_utf16() as u32;
            if line == pos.line && col + step > pos.character {
                // Cursor is in the middle of this scalar value in UTF-16 terms.
                return i;
            }
            col += step;
        }
    }
    src.len()
}

fn line_prefix_at<'a>(src: &'a str, pos: Position) -> Option<&'a str> {
    let off = position_to_offset(src, pos).min(src.len());
    let line_start = src[..off].rfind('\n').map(|i| i + 1).unwrap_or(0);
    Some(&src[line_start..off])
}

// ─── Entry Point ─────────────────────────────────────────────

pub fn run_lsp() -> Result<(), Box<dyn Error + Sync + Send>> {
    let (connection, io_threads) = Connection::stdio();

    let caps = ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::FULL)),
        completion_provider: Some(CompletionOptions {
            trigger_characters: Some(vec![".".into(), "\"".into(), "/".into(), " ".into()]),
            resolve_provider: Some(false),
            ..Default::default()
        }),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        definition_provider: Some(OneOf::Left(true)),
        references_provider: Some(OneOf::Left(true)),
        document_symbol_provider: Some(OneOf::Left(true)),
        document_formatting_provider: Some(OneOf::Left(true)),
        signature_help_provider: Some(SignatureHelpOptions {
            trigger_characters: Some(vec!["(".into(), ",".into()]),
            retrigger_characters: None,
            work_done_progress_options: Default::default(),
        }),
        folding_range_provider: Some(FoldingRangeProviderCapability::Simple(true)),
        rename_provider: Some(OneOf::Right(RenameOptions {
            prepare_provider: Some(true),
            work_done_progress_options: Default::default(),
        })),
        ..Default::default()
    };

    // `Connection::initialize` expects only `ServerCapabilities` as JSON.
    // Passing `InitializeResult` here nests capabilities incorrectly and clients
    // won't detect completion/definition providers.
    let init_value = serde_json::to_value(&caps)?;
    connection.initialize(init_value)?;
    eprintln!("[ryo-lsp] initialized (v{})", env!("CARGO_PKG_VERSION"));

    main_loop(connection)?;
    eprintln!("[ryo-lsp] shut down");
    io_threads.join()?;
    Ok(())
}

// ─── Main Loop ───────────────────────────────────────────────

fn main_loop(connection: Connection) -> Result<(), Box<dyn Error + Sync + Send>> {
    let mut state = LspState {
        docs: HashMap::new(),
        analyses: HashMap::new(),
    };

    for msg in &connection.receiver {
        match msg {
            Message::Request(req) => {
                if connection.handle_shutdown(&req)? {
                    return Ok(());
                }
                handle_request(&connection, &state, req);
            }
            Message::Notification(notif) => {
                handle_notification(&connection, &mut state, notif);
            }
            Message::Response(_) => {}
        }
    }
    Ok(())
}

// ─── Notification Handlers ──────────────────────────────────

fn handle_notification(conn: &Connection, state: &mut LspState, notif: Notification) {
    match notif.method.as_str() {
        DidOpenTextDocument::METHOD => {
            if let Ok(params) = serde_json::from_value::<DidOpenTextDocumentParams>(notif.params) {
                let uri = params.text_document.uri;
                let text = params.text_document.text;
                eprintln!("[ryo-lsp] opened: {}", uri.as_str());
                state.docs.insert(uri.clone(), text.clone());
                let analysis = analyze(&text);
                eprintln!(
                    "[ryo-lsp]   {} diagnostics, {} symbols",
                    analysis.diagnostics.len(),
                    analysis.symbols.len()
                );
                publish_diagnostics(conn, &uri, &analysis.diagnostics);
                state.analyses.insert(uri, analysis);
            }
        }
        DidChangeTextDocument::METHOD => {
            if let Ok(params) = serde_json::from_value::<DidChangeTextDocumentParams>(notif.params)
            {
                let uri = params.text_document.uri;
                // Full sync — take last content change
                if let Some(change) = params.content_changes.into_iter().last() {
                    let text = change.text;
                    state.docs.insert(uri.clone(), text.clone());
                    let analysis = analyze(&text);
                    publish_diagnostics(conn, &uri, &analysis.diagnostics);
                    state.analyses.insert(uri, analysis);
                }
            }
        }
        DidCloseTextDocument::METHOD => {
            if let Ok(params) = serde_json::from_value::<DidCloseTextDocumentParams>(notif.params) {
                state.docs.remove(&params.text_document.uri);
                state.analyses.remove(&params.text_document.uri);
                // Clear diagnostics
                publish_diagnostics(conn, &params.text_document.uri, &[]);
            }
        }
        _ => {}
    }
}

fn publish_diagnostics(conn: &Connection, uri: &Uri, diags: &[Diagnostic]) {
    let params = PublishDiagnosticsParams::new(uri.clone(), diags.to_vec(), None);
    let notif = Notification::new(
        lsp_types::notification::PublishDiagnostics::METHOD.to_string(),
        serde_json::to_value(params).unwrap(),
    );
    let _ = conn.sender.send(Message::Notification(notif));
}

// ─── Request Router ──────────────────────────────────────────

fn handle_request(conn: &Connection, state: &LspState, req: Request) {
    let id = req.id.clone();
    eprintln!("[ryo-lsp] request: {} (id={})", req.method, id);

    match req.method.as_str() {
        Completion::METHOD => {
            let params: CompletionParams = serde_json::from_value(req.params).unwrap();
            let result = on_completion(state, params);
            respond(conn, id, result);
        }
        HoverRequest::METHOD => {
            let params: HoverParams = serde_json::from_value(req.params).unwrap();
            let result = on_hover(state, params);
            respond(conn, id, result);
        }
        GotoDefinition::METHOD => {
            let params: GotoDefinitionParams = serde_json::from_value(req.params).unwrap();
            let result = on_goto_definition(state, params);
            respond(conn, id, result);
        }
        References::METHOD => {
            let params: ReferenceParams = serde_json::from_value(req.params).unwrap();
            let result = on_references(state, params);
            respond(conn, id, result);
        }
        DocumentSymbolRequest::METHOD => {
            let params: DocumentSymbolParams = serde_json::from_value(req.params).unwrap();
            let result = on_document_symbols(state, params);
            respond(conn, id, result);
        }
        Formatting::METHOD => {
            let params: DocumentFormattingParams = serde_json::from_value(req.params).unwrap();
            let result = on_formatting(state, params);
            respond(conn, id, result);
        }
        SignatureHelpRequest::METHOD => {
            let params: SignatureHelpParams = serde_json::from_value(req.params).unwrap();
            let result = on_signature_help(state, params);
            respond(conn, id, result);
        }
        "textDocument/foldingRange" => {
            let params: FoldingRangeParams = serde_json::from_value(req.params).unwrap();
            let result = on_folding_range(state, params);
            respond(conn, id, result);
        }
        "textDocument/prepareRename" => {
            let params: TextDocumentPositionParams = serde_json::from_value(req.params).unwrap();
            let result = on_prepare_rename(state, params);
            respond(conn, id, result);
        }
        "textDocument/rename" => {
            let params: RenameParams = serde_json::from_value(req.params).unwrap();
            let result = on_rename(state, params);
            respond(conn, id, result);
        }
        _ => {
            let resp = Response::new_err(
                id,
                lsp_server::ErrorCode::MethodNotFound as i32,
                "method not found".into(),
            );
            let _ = conn.sender.send(Message::Response(resp));
        }
    }
}

fn respond<T: serde::Serialize>(conn: &Connection, id: RequestId, result: T) {
    let resp = Response::new_ok(id, serde_json::to_value(result).unwrap());
    let _ = conn.sender.send(Message::Response(resp));
}

// ─── Analysis (uses real Ryo lexer / parser / resolver) ──────

fn analyze(src: &str) -> Analysis {
    let mut diagnostics = Vec::new();
    let mut symbols = Vec::new();

    // 1) Lex
    let tokens = match lexer::lex_all(src) {
        Ok(t) => t,
        Err(e) => {
            diagnostics.push(Diagnostic {
                range: span_to_range(src, e.span),
                severity: Some(DiagnosticSeverity::ERROR),
                source: Some("ryo".into()),
                message: e.message,
                ..Default::default()
            });
            return Analysis {
                program: None,
                symbols,
                diagnostics,
                vars: Vec::new(),
            };
        }
    };

    // 2) Parse
    let mut p = parser::Parser::new(tokens);
    let mut program = match p.parse_program() {
        Ok(prog) => prog,
        Err(e) => {
            diagnostics.push(Diagnostic {
                range: span_to_range(src, e.span),
                severity: Some(DiagnosticSeverity::ERROR),
                source: Some("ryo".into()),
                message: e.message,
                ..Default::default()
            });
            return Analysis {
                program: None,
                symbols,
                diagnostics,
                vars: Vec::new(),
            };
        }
    };

    // 2b) Pre-register import bindings (LSP does not run the module loader,
    //     so named imports like `import { open } from "std/db/sqlite"` would
    //     otherwise cause "undefined variable" errors in the resolver).
    for imp in &program.imports {
        match &imp.kind {
            ast::ImportKind::Named(names) => {
                for name in names {
                    if !program.functions.iter().any(|f| f.name == *name) {
                        program.functions.push(ast::FnDecl {
                            span: imp.span,
                            name: name.clone(),
                            params: vec![],
                            body: ast::Block {
                                span: imp.span,
                                stmts: vec![],
                            },
                            local_count: 0,
                            memo: false,
                        });
                    }
                }
            }
            ast::ImportKind::Module(alias) => {
                if !program.module_bindings.iter().any(|(a, _)| a == alias) {
                    let exports = stdlib_exports(&imp.path);
                    program.module_bindings.push((alias.clone(), exports));
                }
            }
        }
    }

    // 3) Resolve (semantic analysis)
    let mut res = resolver::Resolver::new();
    if let Err(e) = res.resolve(&mut program) {
        diagnostics.push(Diagnostic {
            range: span_to_range(src, e.span),
            severity: Some(DiagnosticSeverity::ERROR),
            source: Some("ryo".into()),
            message: e.message,
            ..Default::default()
        });
    }

    // 4) Collect symbols from the AST
    collect_symbols(src, &program, &mut symbols);

    // 5) Collect all variable definitions with scope info
    let vars = collect_all_vars(src, &program);

    Analysis {
        program: Some(program),
        symbols,
        diagnostics,
        vars,
    }
}

fn collect_symbols(src: &str, prog: &ast::Program, out: &mut Vec<SymInfo>) {
    // Imports
    for imp in &prog.imports {
        let name = match &imp.kind {
            ast::ImportKind::Named(names) => names.join(", "),
            ast::ImportKind::Module(alias) => alias.clone(),
        };
        out.push(SymInfo {
            name: format!("import {}", name),
            kind: SymbolKind::PACKAGE,
            detail: format!("from \"{}\"", imp.path),
            range: span_to_range(src, imp.span),
            selection_range: span_to_range(src, imp.span),
        });
    }

    // Types
    for ty in &prog.types {
        out.push(SymInfo {
            name: ty.name.clone(),
            kind: SymbolKind::INTERFACE,
            detail: format!("type ({} fields)", ty.fields.len()),
            range: span_to_range(src, ty.span),
            selection_range: span_to_range(src, ty.span),
        });
    }

    // Structs
    for st in &prog.structs {
        out.push(SymInfo {
            name: st.name.clone(),
            kind: SymbolKind::STRUCT,
            detail: format!("struct ({} fields)", st.fields.len()),
            range: span_to_range(src, st.span),
            selection_range: span_to_range(src, st.span),
        });
    }

    // Functions
    for f in &prog.functions {
        let params: Vec<_> = f.params.iter().map(|p| p.name.clone()).collect();
        out.push(SymInfo {
            name: f.name.clone(),
            kind: SymbolKind::FUNCTION,
            detail: format!("fn({})", params.join(", ")),
            range: span_to_range(src, f.span),
            selection_range: span_to_range(src, f.span),
        });
    }

    // Events
    for ev in &prog.events {
        out.push(SymInfo {
            name: ev.name.clone(),
            kind: SymbolKind::EVENT,
            detail: format!("event ({} fields)", ev.fields.len()),
            range: span_to_range(src, ev.span),
            selection_range: span_to_range(src, ev.span),
        });
    }

    // Middleware
    for mw in &prog.middleware_decls {
        out.push(SymInfo {
            name: mw.name.clone(),
            kind: SymbolKind::CLASS,
            detail: "middleware".into(),
            range: span_to_range(src, mw.span),
            selection_range: span_to_range(src, mw.span),
        });
    }

    // Providers
    for prov in &prog.providers {
        out.push(SymInfo {
            name: prov.name.clone(),
            kind: SymbolKind::CLASS,
            detail: "provider".into(),
            range: span_to_range(src, prov.span),
            selection_range: span_to_range(src, prov.span),
        });
    }

    // Interfaces
    for iface in &prog.interfaces {
        out.push(SymInfo {
            name: iface.name.clone(),
            kind: SymbolKind::INTERFACE,
            detail: format!("interface ({} methods)", iface.methods.len()),
            range: span_to_range(src, iface.span),
            selection_range: span_to_range(src, iface.span),
        });
    }

    // Clients
    for cl in &prog.clients {
        out.push(SymInfo {
            name: cl.name.clone(),
            kind: SymbolKind::MODULE,
            detail: "client".into(),
            range: span_to_range(src, cl.span),
            selection_range: span_to_range(src, cl.span),
        });
    }

    // Server routes
    for route in &prog.server.routes {
        let method = format!("{:?}", route.method).to_uppercase();
        out.push(SymInfo {
            name: format!("{} {}", method, route.path),
            kind: SymbolKind::FIELD,
            detail: "route".into(),
            range: span_to_range(src, route.span),
            selection_range: span_to_range(src, route.span),
        });
    }

    // WebSocket routes
    for ws in &prog.server.ws_routes {
        out.push(SymInfo {
            name: format!("ws {}", ws.path),
            kind: SymbolKind::FIELD,
            detail: "websocket".into(),
            range: span_to_range(src, ws.span),
            selection_range: span_to_range(src, ws.span),
        });
    }

    // Tests
    for t in &prog.tests {
        out.push(SymInfo {
            name: t.name.clone(),
            kind: SymbolKind::METHOD,
            detail: "test".into(),
            range: span_to_range(src, t.span),
            selection_range: span_to_range(src, t.span),
        });
    }

    // Fixtures
    for f in &prog.fixtures {
        out.push(SymInfo {
            name: f.name.clone(),
            kind: SymbolKind::CONSTRUCTOR,
            detail: "fixture".into(),
            range: span_to_range(src, f.span),
            selection_range: span_to_range(src, f.span),
        });
    }

    // Methods
    for m in &prog.methods {
        let params: Vec<_> = m.params.iter().map(|p| p.name.clone()).collect();
        out.push(SymInfo {
            name: format!("{}.{}", m.receiver_name, m.name),
            kind: SymbolKind::METHOD,
            detail: format!("method({})", params.join(", ")),
            range: span_to_range(src, m.span),
            selection_range: span_to_range(src, m.span),
        });
    }

    // Server state (if server has a span)
    if prog.server.span.end > prog.server.span.start {
        out.push(SymInfo {
            name: "server".into(),
            kind: SymbolKind::MODULE,
            detail: format!("{} routes", prog.server.routes.len()),
            range: span_to_range(src, prog.server.span),
            selection_range: span_to_range(src, prog.server.span),
        });
    }
}

// ─── Variable Collection (locals, params, for-vars) ──────────

fn collect_all_vars(src: &str, prog: &ast::Program) -> Vec<VarDef> {
    let mut vars = Vec::new();

    // Function params + body
    for f in &prog.functions {
        let scope = span_to_range(src, f.span);
        for p in &f.params {
            let type_hint = p.type_ann.as_ref().map_or("any".into(), type_ann_str);
            vars.push(VarDef {
                name: p.name.clone(),
                kind: VarKind::Param,
                type_hint,
                def_range: span_to_range(src, f.span), // approximate
                scope_range: scope,
            });
        }
        collect_vars_block(src, &f.body, scope, &mut vars);
    }

    // Method params + body
    for m in &prog.methods {
        let scope = span_to_range(src, m.span);
        // `self` param
        vars.push(VarDef {
            name: "self".into(),
            kind: VarKind::Param,
            type_hint: m.receiver_name.clone(),
            def_range: span_to_range(src, m.span),
            scope_range: scope,
        });
        for p in &m.params {
            let type_hint = p.type_ann.as_ref().map_or("any".into(), type_ann_str);
            vars.push(VarDef {
                name: p.name.clone(),
                kind: VarKind::Param,
                type_hint,
                def_range: span_to_range(src, m.span),
                scope_range: scope,
            });
        }
        collect_vars_block(src, &m.body, scope, &mut vars);
    }

    // Test bodies
    for t in &prog.tests {
        let scope = span_to_range(src, t.span);
        for p in &t.params {
            let type_hint = p.type_ann.as_ref().map_or("any".into(), type_ann_str);
            vars.push(VarDef {
                name: p.name.clone(),
                kind: VarKind::Param,
                type_hint,
                def_range: span_to_range(src, t.span),
                scope_range: scope,
            });
        }
        collect_vars_block(src, &t.body, scope, &mut vars);
    }

    // Fixture bodies
    for f in &prog.fixtures {
        let scope = span_to_range(src, f.span);
        for p in &f.params {
            let type_hint = p.type_ann.as_ref().map_or("any".into(), type_ann_str);
            vars.push(VarDef {
                name: p.name.clone(),
                kind: VarKind::Param,
                type_hint,
                def_range: span_to_range(src, f.span),
                scope_range: scope,
            });
        }
        collect_vars_block(src, &f.body, scope, &mut vars);
    }

    // Middleware bodies
    for mw in &prog.middleware_decls {
        let scope = span_to_range(src, mw.span);
        // `req` is implicitly available
        vars.push(VarDef {
            name: "req".into(),
            kind: VarKind::Param,
            type_hint: "Request".into(),
            def_range: span_to_range(src, mw.span),
            scope_range: scope,
        });
        collect_vars_block(src, &mw.body, scope, &mut vars);
    }

    // Provider bodies
    for prov in &prog.providers {
        let scope = span_to_range(src, prov.span);
        vars.push(VarDef {
            name: "req".into(),
            kind: VarKind::Param,
            type_hint: "Request".into(),
            def_range: span_to_range(src, prov.span),
            scope_range: scope,
        });
        collect_vars_block(src, &prov.body, scope, &mut vars);
    }

    // Route handler bodies
    for route in &prog.server.routes {
        let scope = span_to_range(src, route.span);
        vars.push(VarDef {
            name: "req".into(),
            kind: VarKind::Param,
            type_hint: "Request".into(),
            def_range: span_to_range(src, route.span),
            scope_range: scope,
        });
        // Route path params: both :param and {param} styles
        for param in &route.path_params {
            vars.push(VarDef {
                name: param.clone(),
                kind: VarKind::Param,
                type_hint: "string".into(),
                def_range: span_to_range(src, route.span),
                scope_range: scope,
            });
        }
        // Fallback: parse :param from path (covers cases path_params wasn't populated)
        for seg in route.path.split('/') {
            if let Some(param) = seg.strip_prefix(':') {
                if !route.path_params.contains(&param.to_string()) {
                    vars.push(VarDef {
                        name: param.to_string(),
                        kind: VarKind::Param,
                        type_hint: "string".into(),
                        def_range: span_to_range(src, route.span),
                        scope_range: scope,
                    });
                }
            }
        }
        // Query params (e.g., get "/add?a&b" → a, b as string params)
        for qp in &route.query_params {
            vars.push(VarDef {
                name: qp.clone(),
                kind: VarKind::Param,
                type_hint: "string".into(),
                def_range: span_to_range(src, route.span),
                scope_range: scope,
            });
        }
        // Provider injections (e.g., (user: CurrentUser) → user as any)
        for prov in &route.providers {
            vars.push(VarDef {
                name: prov.binding.clone(),
                kind: VarKind::Param,
                type_hint: "any".into(),
                def_range: span_to_range(src, route.span),
                scope_range: scope,
            });
        }
        // Body parameter
        if let Some(body_type) = &route.body_type {
            vars.push(VarDef {
                name: "body".into(),
                kind: VarKind::Param,
                type_hint: body_type.clone(),
                def_range: span_to_range(src, route.span),
                scope_range: scope,
            });
        }
        collect_vars_block(src, &route.handler.body, scope, &mut vars);
    }

    // WebSocket handler bodies
    for ws in &prog.server.ws_routes {
        let scope = span_to_range(src, ws.span);
        // `socket` is implicitly available in WS handlers
        vars.push(VarDef {
            name: "socket".into(),
            kind: VarKind::Param,
            type_hint: "WebSocket".into(),
            def_range: span_to_range(src, ws.span),
            scope_range: scope,
        });
        // `req` is available in WS handlers
        vars.push(VarDef {
            name: "req".into(),
            kind: VarKind::Param,
            type_hint: "Request".into(),
            def_range: span_to_range(src, ws.span),
            scope_range: scope,
        });
        // ctx param if present
        if let Some(ctx) = &ws.ctx_param {
            vars.push(VarDef {
                name: ctx.clone(),
                kind: VarKind::Param,
                type_hint: "any".into(),
                def_range: span_to_range(src, ws.span),
                scope_range: scope,
            });
        }
        // WS path params
        for param in &ws.path_params {
            vars.push(VarDef {
                name: param.clone(),
                kind: VarKind::Param,
                type_hint: "string".into(),
                def_range: span_to_range(src, ws.span),
                scope_range: scope,
            });
        }
        // WS query params
        for qp in &ws.query_params {
            vars.push(VarDef {
                name: qp.clone(),
                kind: VarKind::Param,
                type_hint: "string".into(),
                def_range: span_to_range(src, ws.span),
                scope_range: scope,
            });
        }
        // WS event handlers
        for wh in &ws.handlers {
            if let Some(param) = &wh.param {
                vars.push(VarDef {
                    name: param.clone(),
                    kind: VarKind::Param,
                    type_hint: match &wh.event {
                        ast::WsEventKind::Json => "any".into(),
                        ast::WsEventKind::Text | ast::WsEventKind::Message => "string".into(),
                        ast::WsEventKind::Binary => "bytes".into(),
                        ast::WsEventKind::Close => "any".into(),
                        ast::WsEventKind::Error => "any".into(),
                        ast::WsEventKind::Subscribe(ev_name) => ev_name.clone(),
                        _ => "any".into(),
                    },
                    def_range: span_to_range(src, wh.span),
                    scope_range: span_to_range(src, wh.span),
                });
            }
            collect_vars_block(src, &wh.body, scope, &mut vars);
        }
        if let Some(upgrade) = &ws.upgrade {
            collect_vars_block(src, &upgrade.body, scope, &mut vars);
        }
        if let Some(cleanup) = &ws.cleanup {
            collect_vars_block(src, cleanup, scope, &mut vars);
        }
    }

    // Event handler bodies
    for ev in &prog.events {
        for handler in &ev.handlers {
            match handler {
                ast::EventHandler::Block {
                    span, param, body, ..
                } => {
                    let scope = span_to_range(src, *span);
                    vars.push(VarDef {
                        name: param.clone(),
                        kind: VarKind::Param,
                        type_hint: ev.name.clone(),
                        def_range: span_to_range(src, *span),
                        scope_range: scope,
                    });
                    collect_vars_block(src, body, scope, &mut vars);
                }
                ast::EventHandler::Pipeline { span, param, .. } => {
                    let scope = span_to_range(src, *span);
                    vars.push(VarDef {
                        name: param.clone(),
                        kind: VarKind::Param,
                        type_hint: ev.name.clone(),
                        def_range: span_to_range(src, *span),
                        scope_range: scope,
                    });
                }
            }
        }
    }

    // Server state vars
    for sv in &prog.server.state {
        let scope = span_to_range(src, prog.server.span);
        vars.push(VarDef {
            name: sv.name.clone(),
            kind: VarKind::Let,
            type_hint: infer_expr_type(&sv.init),
            def_range: span_to_range(src, sv.init.span),
            scope_range: scope,
        });
    }

    vars
}

fn collect_vars_block(src: &str, block: &ast::Block, scope: Range, out: &mut Vec<VarDef>) {
    let block_range = span_to_range(src, block.span);
    // Use the wider of scope or block range
    let effective_scope = if range_contains(&scope, &block_range) {
        scope
    } else {
        block_range
    };
    for stmt in &block.stmts {
        collect_vars_stmt(src, stmt, effective_scope, out);
    }
}

fn collect_vars_stmt(src: &str, stmt: &ast::Stmt, scope: Range, out: &mut Vec<VarDef>) {
    match stmt {
        ast::Stmt::Let {
            span,
            mutable,
            name,
            init,
            ..
        } => {
            let def_range = span_to_range(src, *span);
            let type_hint = infer_expr_type(init);
            out.push(VarDef {
                name: name.clone(),
                kind: if *mutable {
                    VarKind::LetMut
                } else {
                    VarKind::Let
                },
                type_hint,
                def_range,
                scope_range: scope,
            });
            // Walk init expression for nested lambdas, etc.
            collect_vars_expr(src, init, scope, out);
        }
        ast::Stmt::ForIn {
            span,
            variable,
            body,
            ..
        } => {
            let for_scope = span_to_range(src, *span);
            if let ast::ExprKind::Ident(name) = &variable.kind {
                out.push(VarDef {
                    name: name.clone(),
                    kind: VarKind::ForVar,
                    type_hint: "any".into(),
                    def_range: span_to_range(src, variable.span),
                    scope_range: for_scope,
                });
            }
            collect_vars_block(src, body, for_scope, out);
        }
        ast::Stmt::If {
            then_, else_, cond, ..
        } => {
            collect_vars_expr(src, cond, scope, out);
            collect_vars_block(src, then_, scope, out);
            if let Some(else_block) = else_ {
                collect_vars_block(src, else_block, scope, out);
            }
        }
        ast::Stmt::While { body, cond, .. } => {
            collect_vars_expr(src, cond, scope, out);
            collect_vars_block(src, body, scope, out);
        }
        ast::Stmt::Loop { body, .. } => {
            collect_vars_block(src, body, scope, out);
        }
        ast::Stmt::Block(block) => {
            collect_vars_block(src, block, scope, out);
        }
        ast::Stmt::Defer { body, .. } => {
            collect_vars_block(src, body, scope, out);
        }
        ast::Stmt::Expr { expr, .. } => {
            collect_vars_expr(src, expr, scope, out);
        }
        ast::Stmt::Return { value, .. } => {
            collect_vars_expr(src, value, scope, out);
        }
        ast::Stmt::Parallel { tasks, .. } => {
            for task in tasks {
                collect_vars_expr(src, &task.expr, scope, out);
            }
        }
        _ => {}
    }
}

fn collect_vars_expr(src: &str, expr: &ast::Expr, scope: Range, out: &mut Vec<VarDef>) {
    match &expr.kind {
        ast::ExprKind::Lambda(params, body) => {
            let lambda_scope = span_to_range(src, expr.span);
            for p in params {
                out.push(VarDef {
                    name: p.clone(),
                    kind: VarKind::Param,
                    type_hint: "any".into(),
                    def_range: span_to_range(src, expr.span),
                    scope_range: lambda_scope,
                });
            }
            collect_vars_expr(src, body, lambda_scope, out);
        }
        ast::ExprKind::Call(callee, args) => {
            collect_vars_expr(src, callee, scope, out);
            for a in args {
                collect_vars_expr(src, a, scope, out);
            }
        }
        ast::ExprKind::Binary(l, _, r) => {
            collect_vars_expr(src, l, scope, out);
            collect_vars_expr(src, r, scope, out);
        }
        ast::ExprKind::Unary(_, e) => {
            collect_vars_expr(src, e, scope, out);
        }
        ast::ExprKind::Member(e, _) | ast::ExprKind::OptMember(e, _) => {
            collect_vars_expr(src, e, scope, out);
        }
        ast::ExprKind::Index(e, idx) => {
            collect_vars_expr(src, e, scope, out);
            collect_vars_expr(src, idx, scope, out);
        }
        ast::ExprKind::Pipe(l, r) | ast::ExprKind::Coalesce(l, r) => {
            collect_vars_expr(src, l, scope, out);
            collect_vars_expr(src, r, scope, out);
        }
        ast::ExprKind::Stream(block) => {
            collect_vars_block(src, block, scope, out);
        }
        ast::ExprKind::ParallelStream { body, param, .. } => {
            let ps_scope = span_to_range(src, expr.span);
            out.push(VarDef {
                name: param.clone(),
                kind: VarKind::Param,
                type_hint: "any".into(),
                def_range: span_to_range(src, expr.span),
                scope_range: ps_scope,
            });
            collect_vars_block(src, body, ps_scope, out);
        }
        ast::ExprKind::Match { value, arms } => {
            collect_vars_expr(src, value, scope, out);
            for (_, arm_expr) in arms {
                collect_vars_expr(src, arm_expr, scope, out);
            }
        }
        ast::ExprKind::List(items) => {
            for item in items {
                collect_vars_expr(src, item, scope, out);
            }
        }
        ast::ExprKind::Map(entries) => {
            for (_, v) in entries {
                collect_vars_expr(src, v, scope, out);
            }
        }
        ast::ExprKind::StructInit(_, fields) => {
            for (_, v) in fields {
                collect_vars_expr(src, v, scope, out);
            }
        }
        ast::ExprKind::Catch(e, _) => {
            collect_vars_expr(src, e, scope, out);
        }
        ast::ExprKind::FieldAssign(obj, _, val) => {
            collect_vars_expr(src, obj, scope, out);
            collect_vars_expr(src, val, scope, out);
        }
        ast::ExprKind::IndexAssign(obj, idx, val) => {
            collect_vars_expr(src, obj, scope, out);
            collect_vars_expr(src, idx, scope, out);
            collect_vars_expr(src, val, scope, out);
        }
        _ => {}
    }
}

fn range_contains(outer: &Range, inner: &Range) -> bool {
    (outer.start.line < inner.start.line
        || (outer.start.line == inner.start.line && outer.start.character <= inner.start.character))
        && (outer.end.line > inner.end.line
            || (outer.end.line == inner.end.line && outer.end.character >= inner.end.character))
}

fn position_in_range(pos: &Position, range: &Range) -> bool {
    (pos.line > range.start.line
        || (pos.line == range.start.line && pos.character >= range.start.character))
        && (pos.line < range.end.line
            || (pos.line == range.end.line && pos.character <= range.end.character))
}

/// Infer a simple type hint from an expression (best effort).
fn infer_expr_type(expr: &ast::Expr) -> String {
    match &expr.kind {
        ast::ExprKind::Str(_) | ast::ExprKind::InterpolatedStr(_) => "string".into(),
        ast::ExprKind::Number(n) => {
            if *n == (*n as i64) as f64 {
                "int".into()
            } else {
                "float".into()
            }
        }
        ast::ExprKind::Bool(_) => "bool".into(),
        ast::ExprKind::Null => "null".into(),
        ast::ExprKind::List(_) => "array".into(),
        ast::ExprKind::Map(_) => "map".into(),
        ast::ExprKind::Lambda(params, _) => format!("fn({})", params.join(", ")),
        ast::ExprKind::Call(callee, _) => match &callee.kind {
            ast::ExprKind::Ident(name) => match name.as_str() {
                "open" => "Database".into(),
                "connect" => "PgDatabase".into(),
                "clock" => "number".into(),
                "range" => "array".into(),
                "to_number" => "number".into(),
                "to_string" => "string".into(),
                "typeof" => "string".into(),
                "len" => "number".into(),
                "json" => "Response".into(),
                "text" => "Response".into(),
                "raw" => "Response".into(),
                "redirect" => "Response".into(),
                "keys" | "values" | "entries" => "array".into(),
                "now" | "utc" | "date" | "from_epoch" => "DateTime".into(),
                "stat" => "FileStat".into(),
                "sleep" => "null".into(),
                "print" | "dprint" => "null".into(),
                _ => "any".into(),
            },
            ast::ExprKind::Member(obj, method) => match method.as_str() {
                "query" => {
                    // Model.query() returns a QueryBuilder
                    if let ast::ExprKind::Ident(_) = &obj.kind {
                        "QueryBuilder".into()
                    } else {
                        "array".into()
                    }
                }
                "where_" | "order_by" | "limit" | "with_" => "QueryBuilder".into(),
                "fetch" => "array".into(),
                "cursor" => "array".into(),
                "exec" => "number".into(),
                "query_one" | "get" => "any".into(),
                "prepare" => {
                    // Detect if caller is Database vs PgDatabase
                    if matches!(&obj.kind, ast::ExprKind::Ident(n) if n == "pg" || n.starts_with("pg_"))
                    {
                        "PgStatement".into()
                    } else {
                        "Statement".into()
                    }
                }
                "now" | "utc" | "date" | "from_epoch" | "add" => "DateTime".into(),
                "to_iso" | "format" => "string".into(),
                "unix" | "unix_milli" | "unix_nano" => "number".into(),
                "map" | "filter" | "sort" | "reverse" | "flat" | "slice" | "collect" => {
                    "array".into()
                }
                "find" | "first" | "last" | "pop" => "any".into(),
                "join" | "trim" | "replace" => "string".into(),
                "len" | "count" | "sum" | "indexOf" | "push" => "number".into(),
                "contains" | "starts_with" | "ends_with" => "bool".into(),
                _ => "any".into(),
            },
            _ => "any".into(),
        },
        ast::ExprKind::StructInit(name, _) => name.clone(),
        ast::ExprKind::Pipe(_, r) => {
            // Pipeline type is the return type of the last stage
            match &r.kind {
                ast::ExprKind::Call(callee, _) => match &callee.kind {
                    ast::ExprKind::Ident(name) => match name.as_str() {
                        "take" | "map" | "filter" | "sort" | "reverse" | "flat" | "flat_map"
                        | "slice" | "collect" | "unique" | "zip" => "array".into(),
                        "sum" | "count" | "indexOf" => "number".into(),
                        "find" | "first" | "last" | "reduce" | "pop" => "any".into(),
                        "exists" | "contains" => "bool".into(),
                        "join" | "trim" | "replace" => "string".into(),
                        "each" => "null".into(),
                        "group_by" => "map".into(),
                        _ => "any".into(),
                    },
                    _ => "any".into(),
                },
                // Bare identifier pipeline stage (e.g. |> only_even)
                ast::ExprKind::Ident(_) => "array".into(),
                _ => "any".into(),
            }
        }
        ast::ExprKind::Member(_, _) => "any".into(),
        ast::ExprKind::Binary(_, op, _) => match op {
            ast::BinOp::Add
            | ast::BinOp::Sub
            | ast::BinOp::Mul
            | ast::BinOp::Div
            | ast::BinOp::Mod => "number".into(),
            ast::BinOp::Eq
            | ast::BinOp::Ne
            | ast::BinOp::Lt
            | ast::BinOp::Lte
            | ast::BinOp::Gt
            | ast::BinOp::Gte
            | ast::BinOp::And
            | ast::BinOp::Or => "bool".into(),
        },
        _ => "any".into(),
    }
}

fn type_ann_str(t: &ast::TypeAnnotation) -> String {
    match t {
        ast::TypeAnnotation::Str => "string".into(),
        ast::TypeAnnotation::Int => "int".into(),
        ast::TypeAnnotation::Float => "float".into(),
        ast::TypeAnnotation::Num => "number".into(),
        ast::TypeAnnotation::Bool => "bool".into(),
        ast::TypeAnnotation::Array(inner) => format!("{}[]", type_ann_str(inner)),
        ast::TypeAnnotation::List => "list".into(),
        ast::TypeAnnotation::Map => "map".into(),
        ast::TypeAnnotation::Any => "any".into(),
        ast::TypeAnnotation::Type(name) | ast::TypeAnnotation::Struct(name) => name.clone(),
    }
}

// ─── Completion ──────────────────────────────────────────────

fn on_completion(state: &LspState, params: CompletionParams) -> Option<CompletionResponse> {
    let uri = &params.text_document_position.text_document.uri;
    let pos = params.text_document_position.position;
    let src = state.docs.get(uri)?;
    let analysis = state.analyses.get(uri)?;

    let prefix = line_prefix_at(src, pos)?;

    let mut items = Vec::new();

    // ── Dot completion ──
    if prefix.trim_end().ends_with('.') {
        let root = extract_dot_root(prefix);
        items.extend(dot_completions(&root, analysis, src, &pos));
        if !items.is_empty() {
            return Some(CompletionResponse::Array(items));
        }
    }

    // ── Pipeline: after `|>` → prioritize pipeline-compatible functions ──
    if prefix.trim_end().ends_with("|>") || prefix.trim_end().ends_with("|> ") {
        let pipeline_fns: &[(&str, &str, &str)] = &[
            ("take", "take(n)", "Take first n items → [T]"),
            ("map", "map(fn)", "Transform each element → [T]"),
            ("filter", "filter(fn)", "Keep matching elements → [T]"),
            ("collect", "collect()", "Materialize stream → [T]"),
            ("each", "each(fn)", "Side-effect per element → null"),
            ("reduce", "reduce(fn, init)", "Fold into value → T"),
            ("sum", "sum()", "Sum all numbers → number"),
            ("count", "count()", "Count elements → number"),
            ("sort", "sort()", "Sort elements → [T]"),
            ("reverse", "reverse()", "Reverse order → [T]"),
            ("flat", "flat()", "Flatten one level → [T]"),
            ("flat_map", "flat_map(fn)", "Map then flatten → [T]"),
            ("find", "find(fn)", "First match → T | null"),
            ("first", "first()", "First element → T"),
            ("last", "last()", "Last element → T"),
            ("exists", "exists(fn)", "Any element matches → bool"),
            ("unique", "unique()", "Deduplicate → [T]"),
            ("group_by", "group_by(fn)", "Group by key → map"),
            ("zip", "zip(other)", "Zip two sequences → [[a, b]]"),
            ("join", "join(sep)", "Join to string → string"),
            ("slice", "slice(start, end)", "Sub-sequence → [T]"),
        ];
        for (i, &(name, sig, detail)) in pipeline_fns.iter().enumerate() {
            items.push(CompletionItem {
                label: name.into(),
                kind: Some(CompletionItemKind::FUNCTION),
                detail: Some(format!("{} — {}", sig, detail)),
                sort_text: Some(format!("0_{:02}_{}", i, name)),
                ..Default::default()
            });
        }

        // Also add local user-defined functions (for user-defined pipeline stages)
        for sym in &analysis.symbols {
            if sym.kind == lsp_types::SymbolKind::FUNCTION {
                items.push(CompletionItem {
                    label: sym.name.clone(),
                    kind: Some(CompletionItemKind::FUNCTION),
                    detail: Some(sym.detail.clone()),
                    sort_text: Some(format!("1_{}", sym.name)),
                    ..Default::default()
                });
            }
        }
        return Some(CompletionResponse::Array(items));
    }

    // ── After `use ` → middleware names ──
    if prefix.trim_start().starts_with("use ") {
        if let Some(prog) = &analysis.program {
            for mw in &prog.middleware_decls {
                items.push(CompletionItem {
                    label: mw.name.clone(),
                    kind: Some(CompletionItemKind::CLASS),
                    detail: Some("middleware".into()),
                    ..Default::default()
                });
            }
        }
        return Some(CompletionResponse::Array(items));
    }

    // ── After `body: ` → type names ──
    if prefix.trim_end().ends_with("body:") || prefix.trim_end().ends_with("body: ") {
        if let Some(prog) = &analysis.program {
            for ty in &prog.types {
                items.push(CompletionItem {
                    label: ty.name.clone(),
                    kind: Some(CompletionItemKind::STRUCT),
                    detail: Some("type".into()),
                    ..Default::default()
                });
            }
            for st in &prog.structs {
                items.push(CompletionItem {
                    label: st.name.clone(),
                    kind: Some(CompletionItemKind::STRUCT),
                    detail: Some("struct".into()),
                    ..Default::default()
                });
            }
        }
        return Some(CompletionResponse::Array(items));
    }

    // ── After `import ... from "` → module paths ──
    if prefix.contains("from \"") && !prefix.ends_with('"') {
        for &m in &[
            "std/db/sqlite",
            "std/db/postgres",
            "std/math",
            "std/time",
            "std/file",
            "std/net/tcp",
            "std/orm",
        ] {
            items.push(CompletionItem {
                label: m.into(),
                kind: Some(CompletionItemKind::MODULE),
                ..Default::default()
            });
        }
        return Some(CompletionResponse::Array(items));
    }

    // ── General: symbols + keywords + builtins + snippets ──

    // Local variables in scope at cursor position
    let mut seen_vars = std::collections::HashSet::new();
    for var in analysis.vars.iter().rev() {
        if position_in_range(&pos, &var.scope_range) && seen_vars.insert(var.name.clone()) {
            let kind = match var.kind {
                VarKind::Param => CompletionItemKind::VARIABLE,
                VarKind::ForVar => CompletionItemKind::VARIABLE,
                VarKind::Let | VarKind::LetMut => CompletionItemKind::VARIABLE,
            };
            let mut_tag = match var.kind {
                VarKind::LetMut => " (mut)",
                VarKind::Param => " (param)",
                VarKind::ForVar => " (loop var)",
                VarKind::Let => "",
            };
            items.push(CompletionItem {
                label: var.name.clone(),
                kind: Some(kind),
                detail: Some(format!("{}{}", var.type_hint, mut_tag)),
                sort_text: Some(format!("0_{}", var.name)), // sort locals first
                ..Default::default()
            });
        }
    }

    // Symbols from AST (top-level: functions, types, structs, etc.)
    for sym in &analysis.symbols {
        items.push(CompletionItem {
            label: sym.name.clone(),
            kind: Some(symbol_kind_to_completion(sym.kind)),
            detail: Some(sym.detail.clone()),
            sort_text: Some(format!("1_{}", sym.name)),
            ..Default::default()
        });
    }

    // Keywords
    for &kw in KEYWORDS {
        items.push(CompletionItem {
            label: kw.into(),
            kind: Some(CompletionItemKind::KEYWORD),
            detail: Some("keyword".into()),
            ..Default::default()
        });
    }

    // Built-in functions
    for &(name, sig) in BUILTINS {
        items.push(CompletionItem {
            label: name.into(),
            kind: Some(CompletionItemKind::FUNCTION),
            detail: Some(sig.into()),
            ..Default::default()
        });
    }

    // Snippets
    for (label, insert, detail) in snippets() {
        items.push(CompletionItem {
            label: label.into(),
            kind: Some(CompletionItemKind::SNIPPET),
            detail: Some(detail.into()),
            insert_text: Some(insert.into()),
            insert_text_format: Some(InsertTextFormat::SNIPPET),
            ..Default::default()
        });
    }

    Some(CompletionResponse::Array(items))
}

fn extract_dot_root(prefix: &str) -> String {
    let trimmed = prefix.trim_end().strip_suffix('.').unwrap_or(prefix);
    let start = trimmed
        .rfind(|c: char| !c.is_alphanumeric() && c != '_')
        .map(|i| i + 1)
        .unwrap_or(0);
    trimmed[start..].to_string()
}

fn dot_completions(
    root: &str,
    analysis: &Analysis,
    _src: &str,
    pos: &Position,
) -> Vec<CompletionItem> {
    let mut items = Vec::new();
    let prog = match &analysis.program {
        Some(p) => p,
        None => return items,
    };

    // ── 1. "state." → list all server state variables ──
    if root == "state" {
        for sv in &prog.server.state {
            let type_hint = infer_expr_type(&sv.init);
            items.push(CompletionItem {
                label: sv.name.clone(),
                kind: Some(CompletionItemKind::FIELD),
                detail: Some(format!("state var ({})", type_hint)),
                sort_text: Some(format!("0_{}", sv.name)),
                ..Default::default()
            });
        }
        return items;
    }

    // ── 2. "req." → request fields ──
    if root == "req" {
        for &(f, d) in &[
            ("method", "HTTP method (string)"),
            ("path", "Request path (string)"),
            ("headers", "Request headers (map)"),
            ("query", "Query parameters (map)"),
            ("params", "Path parameters (map)"),
            ("body", "Request body"),
            ("cookies", "Request cookies (map)"),
            ("ip", "Remote IP (string)"),
        ] {
            items.push(CompletionItem {
                label: f.into(),
                kind: Some(CompletionItemKind::FIELD),
                detail: Some(d.into()),
                ..Default::default()
            });
        }
        return items;
    }

    // ── 3. "self." → struct fields + methods for the enclosing method's receiver ──
    if root == "self" {
        for var in analysis.vars.iter().rev() {
            if var.name == "self" && position_in_range(pos, &var.scope_range) {
                add_struct_fields_by_name(&var.type_hint, prog, &mut items);
                add_methods_for_type(&var.type_hint, prog, &mut items);
                return items;
            }
        }
    }

    // ── 4. Module alias completions (math., time., file., etc.) ──
    for (alias, fn_names) in &prog.module_bindings {
        if alias == root {
            for fn_name in fn_names {
                items.push(CompletionItem {
                    label: fn_name.clone(),
                    kind: Some(CompletionItemKind::FUNCTION),
                    detail: Some(format!("{}.{}", alias, fn_name)),
                    ..Default::default()
                });
            }
            return items;
        }
    }
    // Also check import declarations directly (in case module_bindings wasn't populated)
    for imp in &prog.imports {
        if let ast::ImportKind::Module(alias) = &imp.kind {
            if alias == root {
                for fn_name in stdlib_exports(&imp.path) {
                    items.push(CompletionItem {
                        label: fn_name.clone(),
                        kind: Some(CompletionItemKind::FUNCTION),
                        detail: Some(format!("{}.{}", alias, fn_name)),
                        ..Default::default()
                    });
                }
                if !items.is_empty() {
                    return items;
                }
            }
        }
    }

    // ── 5. Static struct/type access (User., LoginBody., etc.) ──
    for ty in &prog.types {
        if ty.name == root {
            for f in &ty.fields {
                items.push(CompletionItem {
                    label: f.name.clone(),
                    kind: Some(CompletionItemKind::FIELD),
                    detail: Some(format!("{}", f.type_ann)),
                    ..Default::default()
                });
            }
            return items;
        }
    }
    for st in &prog.structs {
        if st.name == root {
            for f in &st.fields {
                items.push(CompletionItem {
                    label: f.name.clone(),
                    kind: Some(CompletionItemKind::FIELD),
                    detail: f.type_ann.as_ref().map(|t| format!("{}", t)),
                    ..Default::default()
                });
            }
            add_methods_for_type(root, prog, &mut items);
            // ORM model static methods
            if st.model.is_some() {
                for &(m, d) in &[
                    ("find", "Find by primary key → instance | null"),
                    ("all", "Fetch all rows → [instance]"),
                    ("exists", "Check if row exists → bool"),
                    ("query", "Start query builder → QueryBuilder"),
                    ("count", "Count rows → number"),
                    ("create", "Create and save → instance"),
                ] {
                    items.push(CompletionItem {
                        label: m.into(),
                        kind: Some(CompletionItemKind::METHOD),
                        detail: Some(d.into()),
                        ..Default::default()
                    });
                }
            }
            return items;
        }
    }

    // ── 5b. HTTP client access (JsonPlaceholder., etc.) ──
    for cl in &prog.clients {
        if cl.name == root {
            // Named endpoints
            for ep in &cl.endpoints {
                items.push(CompletionItem {
                    label: ep.name.clone(),
                    kind: Some(CompletionItemKind::METHOD),
                    detail: Some(format!(
                        "{} \"{}\" → Response",
                        format!("{:?}", ep.method).to_uppercase(),
                        ep.path
                    )),
                    ..Default::default()
                });
            }
            // Generic HTTP verb methods
            add_http_client_methods(&mut items);
            return items;
        }
    }

    // ── 6. Resolve the variable's type and offer type-specific completions ──
    let type_hint = resolve_dot_type(root, analysis, prog, pos);

    match type_hint.as_str() {
        "Database" | "database" | "PgDatabase" => add_database_methods(&mut items),
        "Statement" | "PgStatement" => add_statement_methods(&mut items),
        "Socket" | "socket" => add_socket_methods(&mut items),
        "WebSocket" | "websocket" => add_websocket_methods(&mut items),
        "QueryBuilder" => add_query_builder_methods(&mut items),
        "OrmInstance" => add_orm_instance_methods(&mut items),
        "HttpClient" => add_http_client_methods(&mut items),
        "string" | "str" => add_string_methods(&mut items),
        "array" | "list" => add_array_methods(&mut items),
        t if t.ends_with("[]") => add_array_methods(&mut items),
        "map" => add_map_methods(&mut items),
        "int" | "float" | "number" | "num" => add_number_methods(&mut items),
        "Response" => add_response_methods(&mut items),
        "Request" => {
            // Same as "req." completions
            for &(f, d) in &[
                ("method", "HTTP method"),
                ("path", "Request path"),
                ("headers", "Request headers"),
                ("query", "Query parameters"),
                ("params", "Path parameters"),
                ("body", "Request body"),
                ("cookies", "Request cookies"),
                ("ip", "Remote IP"),
            ] {
                items.push(CompletionItem {
                    label: f.into(),
                    kind: Some(CompletionItemKind::FIELD),
                    detail: Some(d.into()),
                    ..Default::default()
                });
            }
        }
        "DateTime" => add_datetime_methods(&mut items),
        "File" => add_file_methods(&mut items),
        "FileStat" => add_filestat_fields(&mut items),
        resolved => {
            // Check if the resolved type matches a known struct/type → show fields + methods
            let mut found = false;
            for ty in &prog.types {
                if ty.name == resolved {
                    for f in &ty.fields {
                        items.push(CompletionItem {
                            label: f.name.clone(),
                            kind: Some(CompletionItemKind::FIELD),
                            detail: Some(format!("{}", f.type_ann)),
                            ..Default::default()
                        });
                    }
                    found = true;
                    break;
                }
            }
            if !found {
                for st in &prog.structs {
                    if st.name == resolved {
                        for f in &st.fields {
                            items.push(CompletionItem {
                                label: f.name.clone(),
                                kind: Some(CompletionItemKind::FIELD),
                                detail: f.type_ann.as_ref().map(|t| format!("{}", t)),
                                ..Default::default()
                            });
                        }
                        found = true;
                        break;
                    }
                }
            }
            if found {
                add_methods_for_type(resolved, prog, &mut items);
            }
            // If type is "any" or no match, show all common methods
            if !found {
                add_all_common_methods(&mut items);
            }
        }
    }

    items
}

/// Resolve the type of a dot-completion root identifier.
fn resolve_dot_type(
    root: &str,
    analysis: &Analysis,
    prog: &ast::Program,
    pos: &Position,
) -> String {
    // 1. Check local variables in scope at cursor position (innermost first)
    for var in analysis.vars.iter().rev() {
        if var.name == root && position_in_range(pos, &var.scope_range) {
            if var.type_hint != "any" {
                return var.type_hint.clone();
            }
            // type_hint is "any" — fall through to heuristics
            break;
        }
    }

    // 2. Check state variables
    for sv in &prog.server.state {
        if sv.name == root {
            let t = infer_expr_type(&sv.init);
            if t != "any" {
                return t;
            }
            // Heuristic: state var named "db" is likely a Database
            if root == "db" || root.ends_with("_db") || root.starts_with("db_") {
                return "Database".to_string();
            }
        }
    }

    // 3. Name-based heuristics
    if root == "db"
        || root.ends_with("_db")
        || root.starts_with("db_")
        || root == "database"
        || root == "conn"
    {
        return "Database".to_string();
    }
    if root == "stmt" || root.ends_with("_stmt") {
        return "Statement".to_string();
    }
    if root == "socket" || root == "ws" {
        return "WebSocket".to_string();
    }
    if root == "pg" || root.ends_with("_pg") {
        return "PgDatabase".to_string();
    }

    // 4. Check if root is a parameter with a type annotation
    for var in analysis.vars.iter().rev() {
        if var.name == root && position_in_range(pos, &var.scope_range) {
            return var.type_hint.clone();
        }
    }

    "any".to_string()
}

fn add_struct_fields_by_name(
    type_name: &str,
    prog: &ast::Program,
    items: &mut Vec<CompletionItem>,
) {
    for ty in &prog.types {
        if ty.name == type_name {
            for f in &ty.fields {
                items.push(CompletionItem {
                    label: f.name.clone(),
                    kind: Some(CompletionItemKind::FIELD),
                    detail: Some(format!("{}", f.type_ann)),
                    ..Default::default()
                });
            }
            return;
        }
    }
    for st in &prog.structs {
        if st.name == type_name {
            for f in &st.fields {
                items.push(CompletionItem {
                    label: f.name.clone(),
                    kind: Some(CompletionItemKind::FIELD),
                    detail: f.type_ann.as_ref().map(|t| format!("{}", t)),
                    ..Default::default()
                });
            }
            return;
        }
    }
}

fn add_methods_for_type(type_name: &str, prog: &ast::Program, items: &mut Vec<CompletionItem>) {
    for m in &prog.methods {
        if m.receiver_type == type_name {
            let params: Vec<_> = m.params.iter().map(|p| p.name.as_str()).collect();
            items.push(CompletionItem {
                label: m.name.clone(),
                kind: Some(CompletionItemKind::METHOD),
                detail: Some(format!("({})", params.join(", "))),
                insert_text: Some(if params.is_empty() {
                    format!("{}()", m.name)
                } else {
                    format!("{}(${{1}})", m.name)
                }),
                insert_text_format: Some(InsertTextFormat::SNIPPET),
                ..Default::default()
            });
        }
    }
}

fn add_database_methods(items: &mut Vec<CompletionItem>) {
    for &(m, d, sig) in &[
        ("query", "Execute SELECT → [row]", "query(sql, params)"),
        (
            "exec",
            "Execute INSERT/UPDATE/DELETE → { changes }",
            "exec(sql, args)",
        ),
        ("prepare", "Prepare a statement → Statement", "prepare(sql)"),
        ("transaction", "Execute in transaction", "transaction(fn)"),
        ("close", "Close database connection", "close()"),
        (
            "query_one",
            "SELECT single row → row | null",
            "query_one(sql, params)",
        ),
    ] {
        items.push(CompletionItem {
            label: m.into(),
            kind: Some(CompletionItemKind::METHOD),
            detail: Some(format!("{} — {}", sig, d)),
            insert_text: Some(if sig.ends_with("()") {
                format!("{}()", m)
            } else {
                format!("{}(${{1}})", m)
            }),
            insert_text_format: Some(InsertTextFormat::SNIPPET),
            ..Default::default()
        });
    }
}

fn add_statement_methods(items: &mut Vec<CompletionItem>) {
    for &(m, d) in &[
        ("run", "Execute INSERT/UPDATE/DELETE → { changes }"),
        ("get", "SELECT single row → row | null"),
        ("all", "SELECT all rows → [row]"),
        ("iterate", "SELECT as stream → stream"),
        ("finalize", "Free memory"),
    ] {
        items.push(CompletionItem {
            label: m.into(),
            kind: Some(CompletionItemKind::METHOD),
            detail: Some(d.into()),
            ..Default::default()
        });
    }
}

fn add_string_methods(items: &mut Vec<CompletionItem>) {
    for &(m, d) in &[
        ("len", "String length → number"),
        ("split", "Split by separator → [string]"),
        ("trim", "Trim whitespace → string"),
        ("replace", "Replace occurrences → string"),
        ("starts_with", "Check prefix → bool"),
        ("ends_with", "Check suffix → bool"),
        ("contains", "Check if contains substring → bool"),
        ("indexOf", "Index of substring → number"),
        ("slice", "Substring → string"),
        ("to_number", "Parse to number → number"),
        ("upper", "Uppercase → string"),
        ("lower", "Lowercase → string"),
        ("chars", "Characters → [string]"),
        ("repeat", "Repeat n times → string"),
        ("pad_start", "Pad start → string"),
        ("pad_end", "Pad end → string"),
        ("match", "Regex match → [string] | null"),
        ("to_upper", "Uppercase → string"),
        ("to_lower", "Lowercase → string"),
        ("to_int", "Parse to integer → number"),
        ("to_json", "Parse JSON string → any"),
    ] {
        items.push(CompletionItem {
            label: m.into(),
            kind: Some(CompletionItemKind::METHOD),
            detail: Some(d.into()),
            ..Default::default()
        });
    }
}

fn add_array_methods(items: &mut Vec<CompletionItem>) {
    for &(m, d) in &[
        ("len", "Array length → number"),
        ("push", "Append item (mutates) → number"),
        ("pop", "Remove last → item"),
        ("map", "Transform each → [T]"),
        ("filter", "Keep matching → [T]"),
        ("reduce", "Fold → value"),
        ("sort", "Sort → [T]"),
        ("reverse", "Reverse → [T]"),
        ("flat", "Flatten one level → [T]"),
        ("find", "First match → T | null"),
        ("indexOf", "Index of item → number"),
        ("slice", "Sub-array → [T]"),
        ("contains", "Has item → bool"),
        ("join", "Join to string → string"),
        ("first", "First element → T"),
        ("last", "Last element → T"),
        ("each", "Side-effect per item → null"),
        ("count", "Count elements → number"),
        ("sum", "Sum numbers → number"),
        ("take", "First n items → [T]"),
        ("collect", "Materialize stream → [T]"),
        ("insert", "Insert at index (mutates)"),
        ("remove", "Remove at index (mutates)"),
        ("append", "Append item → [T]"),
        ("unique", "Deduplicate → [T]"),
        ("group_by", "Group by fn → map"),
        ("zip", "Zip with other array → [[a, b]]"),
        ("flat_map", "Map then flatten → [T]"),
    ] {
        items.push(CompletionItem {
            label: m.into(),
            kind: Some(CompletionItemKind::METHOD),
            detail: Some(d.into()),
            ..Default::default()
        });
    }
}

fn add_map_methods(items: &mut Vec<CompletionItem>) {
    for &(m, d) in &[
        ("keys", "Map keys → [string]"),
        ("values", "Map values → [T]"),
        ("entries", "Key-value pairs → [[key, value]]"),
        ("len", "Number of entries → number"),
        ("contains", "Has key → bool"),
        ("has", "Check if key exists → bool"),
        ("get", "Get value by key → T"),
        ("set", "Set key-value pair"),
        ("remove", "Remove entry by key"),
        ("merge", "Merge another map → map"),
    ] {
        items.push(CompletionItem {
            label: m.into(),
            kind: Some(CompletionItemKind::METHOD),
            detail: Some(d.into()),
            ..Default::default()
        });
    }
}

fn add_number_methods(items: &mut Vec<CompletionItem>) {
    for &(m, d) in &[
        ("abs", "Absolute value → number"),
        ("floor", "Floor → int"),
        ("ceil", "Ceiling → int"),
        ("round", "Round → int"),
        ("to_string", "Convert to string → string"),
    ] {
        items.push(CompletionItem {
            label: m.into(),
            kind: Some(CompletionItemKind::METHOD),
            detail: Some(d.into()),
            ..Default::default()
        });
    }
}

fn add_response_methods(items: &mut Vec<CompletionItem>) {
    for &(m, d) in &[
        ("status", "HTTP status code"),
        ("headers", "Response headers"),
        ("body", "Response body"),
    ] {
        items.push(CompletionItem {
            label: m.into(),
            kind: Some(CompletionItemKind::FIELD),
            detail: Some(d.into()),
            ..Default::default()
        });
    }
}

fn add_datetime_methods(items: &mut Vec<CompletionItem>) {
    for &(m, d) in &[
        ("to_iso", "ISO 8601 string → string"),
        ("format", "Format with pattern → string"),
        ("unix", "Unix timestamp (seconds) → number"),
        ("unix_milli", "Unix timestamp (ms) → number"),
        ("unix_nano", "Unix timestamp (ns) → number"),
        ("add", "Add duration → DateTime"),
        ("sub", "Subtract → nanoseconds"),
        ("before", "Is before other → bool"),
        ("after", "Is after other → bool"),
        ("equal", "Is equal → bool"),
        ("weekday", "Day of week → string"),
        ("year_day", "Day of year → number"),
        ("is_zero", "Is zero time → bool"),
    ] {
        items.push(CompletionItem {
            label: m.into(),
            kind: Some(CompletionItemKind::METHOD),
            detail: Some(d.into()),
            ..Default::default()
        });
    }
    // DateTime fields
    for &f in &[
        "year",
        "month",
        "day",
        "hour",
        "minute",
        "second",
        "nanosecond",
    ] {
        items.push(CompletionItem {
            label: f.into(),
            kind: Some(CompletionItemKind::FIELD),
            detail: Some("int".into()),
            ..Default::default()
        });
    }
}

fn add_file_methods(items: &mut Vec<CompletionItem>) {
    for &(m, d) in &[
        ("read", "Read entire contents → string"),
        ("write", "Write text (truncates)"),
        ("append", "Append text"),
        ("close", "Release OS handle"),
        ("lines", "Lazy line stream → stream"),
    ] {
        items.push(CompletionItem {
            label: m.into(),
            kind: Some(CompletionItemKind::METHOD),
            detail: Some(d.into()),
            ..Default::default()
        });
    }
    // File fields
    for &(f, d) in &[("path", "string"), ("mode", "string"), ("open", "bool")] {
        items.push(CompletionItem {
            label: f.into(),
            kind: Some(CompletionItemKind::FIELD),
            detail: Some(d.into()),
            ..Default::default()
        });
    }
}

fn add_filestat_fields(items: &mut Vec<CompletionItem>) {
    for &(f, d) in &[
        ("path", "string"),
        ("name", "string"),
        ("extension", "string"),
        ("size", "number"),
        ("modified", "string"),
        ("is_file", "bool"),
        ("is_dir", "bool"),
        ("is_symlink", "bool"),
    ] {
        items.push(CompletionItem {
            label: f.into(),
            kind: Some(CompletionItemKind::FIELD),
            detail: Some(d.into()),
            ..Default::default()
        });
    }
}

fn add_socket_methods(items: &mut Vec<CompletionItem>) {
    for &(m, d) in &[
        ("write", "Send data → bool"),
        ("send", "Send data (alias for write) → bool"),
        ("incoming", "Receive data as stream → stream"),
        ("close", "Close the socket connection"),
    ] {
        items.push(CompletionItem {
            label: m.into(),
            kind: Some(CompletionItemKind::METHOD),
            detail: Some(d.into()),
            ..Default::default()
        });
    }
    // Socket fields
    for &(f, d) in &[("connected", "bool")] {
        items.push(CompletionItem {
            label: f.into(),
            kind: Some(CompletionItemKind::FIELD),
            detail: Some(d.into()),
            ..Default::default()
        });
    }
}

fn add_websocket_methods(items: &mut Vec<CompletionItem>) {
    for &(m, d) in &[
        ("send", "Send text message to client"),
        ("send_json", "Send JSON object to client"),
        ("join", "Join a named room → null"),
        ("leave", "Leave a named room → null"),
        ("broadcast", "Broadcast message to room"),
        ("close", "Close the WebSocket connection"),
    ] {
        items.push(CompletionItem {
            label: m.into(),
            kind: Some(CompletionItemKind::METHOD),
            detail: Some(d.into()),
            ..Default::default()
        });
    }
}

fn add_query_builder_methods(items: &mut Vec<CompletionItem>) {
    for &(m, d) in &[
        ("where_", "Add WHERE clause → QueryBuilder"),
        ("order_by", "Add ORDER BY → QueryBuilder"),
        ("limit", "Set LIMIT → QueryBuilder"),
        ("with_", "Eager-load relation → QueryBuilder"),
        ("fetch", "Execute and return rows → [any]"),
        ("cursor", "Execute as lazy stream → stream"),
        ("count", "Count matching rows → number"),
        ("delete", "Delete matching rows → number"),
    ] {
        items.push(CompletionItem {
            label: m.into(),
            kind: Some(CompletionItemKind::METHOD),
            detail: Some(d.into()),
            ..Default::default()
        });
    }
}

fn add_orm_instance_methods(items: &mut Vec<CompletionItem>) {
    for &(m, d) in &[
        ("save", "INSERT or UPDATE this record"),
        ("reload", "Re-read from database"),
        ("delete", "Delete this record"),
        ("to_json", "Serialize to JSON → string"),
    ] {
        items.push(CompletionItem {
            label: m.into(),
            kind: Some(CompletionItemKind::METHOD),
            detail: Some(d.into()),
            ..Default::default()
        });
    }
}

fn add_http_client_methods(items: &mut Vec<CompletionItem>) {
    for &(m, d) in &[
        ("get", "HTTP GET request → Response"),
        ("post", "HTTP POST request → Response"),
        ("put", "HTTP PUT request → Response"),
        ("delete", "HTTP DELETE request → Response"),
        ("patch", "HTTP PATCH request → Response"),
        ("fetch", "Generic HTTP request → Response"),
    ] {
        items.push(CompletionItem {
            label: m.into(),
            kind: Some(CompletionItemKind::METHOD),
            detail: Some(d.into()),
            ..Default::default()
        });
    }
}

fn add_all_common_methods(items: &mut Vec<CompletionItem>) {
    let methods = [
        ("len", "Length → number"),
        ("push", "Append item"),
        ("pop", "Remove last → item"),
        ("map", "Transform each → [T]"),
        ("filter", "Keep matching → [T]"),
        ("reduce", "Fold → value"),
        ("sort", "Sort"),
        ("reverse", "Reverse"),
        ("flat", "Flatten one level"),
        ("find", "First match → T | null"),
        ("indexOf", "Index of item → number"),
        ("slice", "Sub-array or substring"),
        ("contains", "Has item/substring → bool"),
        ("join", "Join to string → string"),
        ("first", "First element"),
        ("last", "Last element"),
        ("each", "Side-effect per item"),
        ("count", "Count elements → number"),
        ("sum", "Sum numbers → number"),
        ("take", "First n items"),
        ("collect", "Materialize stream → [T]"),
        ("keys", "Map keys → [string]"),
        ("values", "Map values → [T]"),
        ("entries", "Key-value pairs"),
        ("has", "Check if key exists → bool"),
        ("get", "Get value by key → T"),
        ("set", "Set key-value pair"),
        ("split", "Split string → [string]"),
        ("trim", "Trim whitespace → string"),
        ("replace", "Replace substring → string"),
        ("starts_with", "Check prefix → bool"),
        ("ends_with", "Check suffix → bool"),
        ("to_upper", "Uppercase → string"),
        ("to_lower", "Lowercase → string"),
        ("to_int", "Parse to integer → number"),
        ("to_json", "Serialize to JSON → string"),
        ("to_string", "Convert to string → string"),
        // ORM instance methods (shown for unknown types)
        ("save", "INSERT or UPDATE record"),
        ("reload", "Re-read from database"),
        ("delete", "Delete record"),
        // WebSocket methods (shown for unknown types)
        ("send", "Send data"),
        ("close", "Close connection"),
        // HTTP client methods
        ("fetch", "HTTP request → Response"),
    ];
    let mut seen = std::collections::HashSet::new();
    for (m, d) in methods {
        if seen.insert(m) {
            items.push(CompletionItem {
                label: m.into(),
                kind: Some(CompletionItemKind::METHOD),
                detail: Some(d.into()),
                ..Default::default()
            });
        }
    }
}

/// Return known exported function names for a standard library module path.
fn stdlib_exports(path: &str) -> Vec<String> {
    match path {
        "std/db/sqlite" => vec!["open"],
        "std/db/postgres" => vec!["connect"],
        "std/net/tcp" => vec!["connect"],
        "std/math" => vec![
            "PI",
            "E",
            "TAU",
            "INF",
            "sqrt",
            "pow",
            "exp",
            "log",
            "log10",
            "log2",
            "sin",
            "cos",
            "tan",
            "asin",
            "acos",
            "atan",
            "atan2",
            "floor",
            "ceil",
            "round",
            "abs",
            "min",
            "max",
            "clamp",
            "random",
            "random_int",
            "is_nan",
            "is_finite",
            "to_radians",
            "to_degrees",
            "hypot",
            "lerp",
            "sign",
        ],
        "std/time" => vec![
            "now",
            "utc",
            "date",
            "parse",
            "from_epoch",
            "since",
            "sleep",
            "nanosecond",
            "microsecond",
            "millisecond",
            "second",
            "minute",
            "hour",
        ],
        "std/file" => vec![
            "open",
            "read",
            "read_bytes",
            "write",
            "append",
            "exists",
            "remove",
            "copy",
            "rename",
            "mkdir",
            "rmdir",
            "list",
            "stat",
        ],
        "std/orm" => vec![],
        _ => vec![],
    }
    .into_iter()
    .map(String::from)
    .collect()
}

// ─── Hover ───────────────────────────────────────────────────

fn on_hover(state: &LspState, params: HoverParams) -> Option<Hover> {
    let uri = &params.text_document_position_params.text_document.uri;
    let pos = params.text_document_position_params.position;
    let src = state.docs.get(uri)?;
    let analysis = state.analyses.get(uri)?;

    let word = word_at(src, pos)?;

    // Check keywords
    if let Some(doc) = keyword_doc(&word) {
        return Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: doc.into(),
            }),
            range: None,
        });
    }

    // Check builtins
    if let Some(doc) = builtin_doc(&word) {
        return Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: doc.into(),
            }),
            range: None,
        });
    }

    // Check local variables (innermost scope first)
    for var in analysis.vars.iter().rev() {
        if var.name == word && position_in_range(&pos, &var.scope_range) {
            let kind_label = match var.kind {
                VarKind::Let => "let",
                VarKind::LetMut => "let mut",
                VarKind::Param => "parameter",
                VarKind::ForVar => "loop variable",
            };
            let md = format!(
                "```ryo\n{} {}: {}\n```\n*{}*",
                kind_label, var.name, var.type_hint, kind_label
            );
            return Some(Hover {
                contents: HoverContents::Markup(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: md,
                }),
                range: None,
            });
        }
    }

    // Check top-level symbols
    if let Some(sym) = analysis.symbols.iter().find(|s| s.name == word) {
        let md = format!("**{}** — *{}*", sym.name, sym.detail);
        return Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: md,
            }),
            range: Some(sym.selection_range),
        });
    }

    None
}

// ─── Go to Definition ────────────────────────────────────────

fn on_goto_definition(
    state: &LspState,
    params: GotoDefinitionParams,
) -> Option<GotoDefinitionResponse> {
    let uri = &params.text_document_position_params.text_document.uri;
    let pos = params.text_document_position_params.position;
    let src = state.docs.get(uri)?;
    let analysis = state.analyses.get(uri)?;

    let word = word_at(src, pos)?;

    // 1) Check local variable definitions (innermost scope first)
    for var in analysis.vars.iter().rev() {
        if var.name == word && position_in_range(&pos, &var.scope_range) {
            return Some(GotoDefinitionResponse::Scalar(Location::new(
                uri.clone(),
                var.def_range,
            )));
        }
    }

    // 2) Check top-level symbols
    if let Some(sym) = analysis.symbols.iter().find(|s| s.name == word) {
        return Some(GotoDefinitionResponse::Scalar(Location::new(
            uri.clone(),
            sym.selection_range,
        )));
    }

    // 3) Check dot-member: e.g. cursor on "name" in "user.name" — find struct field
    if let Some(prog) = &analysis.program {
        // Try to resolve struct fields
        for ty in &prog.types {
            for f in &ty.fields {
                if f.name == word {
                    return Some(GotoDefinitionResponse::Scalar(Location::new(
                        uri.clone(),
                        span_to_range(src, ty.span),
                    )));
                }
            }
        }
        for st in &prog.structs {
            for f in &st.fields {
                if f.name == word {
                    return Some(GotoDefinitionResponse::Scalar(Location::new(
                        uri.clone(),
                        span_to_range(src, st.span),
                    )));
                }
            }
        }
    }

    None
}

// ─── References ──────────────────────────────────────────────

fn on_references(state: &LspState, params: ReferenceParams) -> Option<Vec<Location>> {
    let uri = &params.text_document_position.text_document.uri;
    let pos = params.text_document_position.position;
    let src = state.docs.get(uri)?;

    let word = word_at(src, pos)?;
    let lines: Vec<&str> = src.lines().collect();
    let mut refs = Vec::new();

    for (i, line) in lines.iter().enumerate() {
        let mut start = 0;
        while let Some(idx) = line[start..].find(&word) {
            let abs = start + idx;
            let before_ok = abs == 0 || !line.as_bytes()[abs - 1].is_ascii_alphanumeric();
            let after_pos = abs + word.len();
            let after_ok =
                after_pos >= line.len() || !line.as_bytes()[after_pos].is_ascii_alphanumeric();
            if before_ok && after_ok {
                refs.push(Location::new(
                    uri.clone(),
                    Range::new(
                        Position::new(i as u32, abs as u32),
                        Position::new(i as u32, (abs + word.len()) as u32),
                    ),
                ));
            }
            start = abs + word.len();
        }
    }

    Some(refs)
}

// ─── Document Symbols ────────────────────────────────────────

fn on_document_symbols(
    state: &LspState,
    params: DocumentSymbolParams,
) -> Option<DocumentSymbolResponse> {
    let analysis = state.analyses.get(&params.text_document.uri)?;
    let symbols: Vec<_> = analysis
        .symbols
        .iter()
        .map(|s| {
            #[allow(deprecated)]
            lsp_types::DocumentSymbol {
                name: s.name.clone(),
                detail: Some(s.detail.clone()),
                kind: s.kind,
                range: s.range,
                selection_range: s.selection_range,
                children: None,
                tags: None,
                deprecated: None,
            }
        })
        .collect();
    Some(DocumentSymbolResponse::Nested(symbols))
}

// ─── Formatting ──────────────────────────────────────────────

fn on_formatting(state: &LspState, params: DocumentFormattingParams) -> Option<Vec<TextEdit>> {
    let src = state.docs.get(&params.text_document.uri)?;
    let formatted = fmt::format_source(src);
    let last_line = src.lines().count().max(1) as u32;
    let last_col = src.lines().last().map_or(0, |l: &str| l.len()) as u32;

    Some(vec![TextEdit {
        range: Range::new(Position::new(0, 0), Position::new(last_line, last_col)),
        new_text: formatted,
    }])
}

// ─── Signature Help ──────────────────────────────────────────

fn on_signature_help(state: &LspState, params: SignatureHelpParams) -> Option<SignatureHelp> {
    let uri = &params.text_document_position_params.text_document.uri;
    let pos = params.text_document_position_params.position;
    let src = state.docs.get(uri)?;
    let analysis = state.analyses.get(uri)?;

    let prefix = line_prefix_at(src, pos)?;

    // Find function name before the open paren
    let paren_idx = prefix.rfind('(')?;
    let before = prefix[..paren_idx].trim_end();
    let fn_start = before
        .rfind(|c: char| !c.is_alphanumeric() && c != '_')
        .map(|i| i + 1)
        .unwrap_or(0);
    let fn_name = &before[fn_start..];
    if fn_name.is_empty() {
        return None;
    }

    // Count commas for active parameter
    let after_paren = &prefix[paren_idx + 1..];
    let active = after_paren.matches(',').count() as u32;

    // Check user-defined functions
    if let Some(prog) = &analysis.program {
        for f in &prog.functions {
            if f.name == fn_name {
                let params: Vec<_> = f
                    .params
                    .iter()
                    .map(|p| ParameterInformation {
                        label: ParameterLabel::Simple(p.name.clone()),
                        documentation: None,
                    })
                    .collect();
                let label = format!(
                    "{}({})",
                    f.name,
                    f.params
                        .iter()
                        .map(|p| p.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                return Some(SignatureHelp {
                    signatures: vec![SignatureInformation {
                        label,
                        documentation: None,
                        parameters: Some(params),
                        active_parameter: Some(active),
                    }],
                    active_signature: Some(0),
                    active_parameter: Some(active),
                });
            }
        }
    }

    // Check builtins
    if let Some((sig_label, param_names)) = builtin_signature(fn_name) {
        let params: Vec<_> = param_names
            .iter()
            .map(|p| ParameterInformation {
                label: ParameterLabel::Simple((*p).into()),
                documentation: None,
            })
            .collect();
        return Some(SignatureHelp {
            signatures: vec![SignatureInformation {
                label: sig_label.into(),
                documentation: builtin_doc(fn_name).map(|d| {
                    Documentation::MarkupContent(MarkupContent {
                        kind: MarkupKind::Markdown,
                        value: d.into(),
                    })
                }),
                parameters: Some(params),
                active_parameter: Some(active),
            }],
            active_signature: Some(0),
            active_parameter: Some(active),
        });
    }

    None
}

// ─── Folding Ranges ──────────────────────────────────────────

fn on_folding_range(state: &LspState, params: FoldingRangeParams) -> Option<Vec<FoldingRange>> {
    let src = state.docs.get(&params.text_document.uri)?;
    let lines: Vec<&str> = src.lines().collect();
    let mut ranges = Vec::new();
    let mut stack: Vec<u32> = Vec::new();
    let mut comment_start: Option<u32> = None;

    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let i = i as u32;

        // Comment folding
        if trimmed.starts_with("//") {
            if comment_start.is_none() {
                comment_start = Some(i);
            }
        } else {
            if let Some(start) = comment_start {
                if i - start > 1 {
                    ranges.push(FoldingRange {
                        start_line: start,
                        start_character: None,
                        end_line: i - 1,
                        end_character: None,
                        kind: Some(FoldingRangeKind::Comment),
                        collapsed_text: None,
                    });
                }
            }
            comment_start = None;
        }

        for ch in line.chars() {
            if ch == '{' {
                stack.push(i);
            } else if ch == '}' {
                if let Some(start) = stack.pop() {
                    if i > start {
                        ranges.push(FoldingRange {
                            start_line: start,
                            start_character: None,
                            end_line: i,
                            end_character: None,
                            kind: Some(FoldingRangeKind::Region),
                            collapsed_text: None,
                        });
                    }
                }
            }
        }
    }

    Some(ranges)
}

// ─── Rename ──────────────────────────────────────────────────

fn on_prepare_rename(
    state: &LspState,
    params: TextDocumentPositionParams,
) -> Option<PrepareRenameResponse> {
    let src = state.docs.get(&params.text_document.uri)?;
    let analysis = state.analyses.get(&params.text_document.uri)?;
    let word = word_at(src, params.position)?;

    // Don't rename keywords or builtins
    if keyword_doc(&word).is_some() || builtin_doc(&word).is_some() {
        return None;
    }

    // Must be a defined symbol or local variable
    let is_sym = analysis.symbols.iter().any(|s| s.name == word);
    let is_var = analysis
        .vars
        .iter()
        .any(|v| v.name == word && position_in_range(&params.position, &v.scope_range));
    if !is_sym && !is_var {
        return None;
    }

    let (start, end) = word_range_at(src, params.position)?;
    Some(PrepareRenameResponse::Range(Range::new(start, end)))
}

fn on_rename(state: &LspState, params: RenameParams) -> Option<WorkspaceEdit> {
    let uri = &params.text_document_position.text_document.uri;
    let pos = params.text_document_position.position;
    let src = state.docs.get(uri)?;

    let _word = word_at(src, pos)?;
    let locs = on_references(
        state,
        ReferenceParams {
            text_document_position: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: uri.clone() },
                position: pos,
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
            context: ReferenceContext {
                include_declaration: true,
            },
        },
    )?;

    let edits: Vec<TextEdit> = locs
        .into_iter()
        .map(|loc| TextEdit {
            range: loc.range,
            new_text: params.new_name.clone(),
        })
        .collect();

    let mut changes = HashMap::new();
    changes.insert(uri.clone(), edits);
    Some(WorkspaceEdit {
        changes: Some(changes),
        ..Default::default()
    })
}

// ─── Word Extraction ─────────────────────────────────────────

fn word_at(src: &str, pos: Position) -> Option<String> {
    let off = position_to_offset(src, pos).min(src.len());
    let bytes = src.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';

    let mut start = off;
    while start > 0 && is_word(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = off;
    while end < bytes.len() && is_word(bytes[end]) {
        end += 1;
    }

    if start == end {
        return None;
    }
    Some(src[start..end].to_string())
}

fn word_range_at(src: &str, pos: Position) -> Option<(Position, Position)> {
    let off = position_to_offset(src, pos).min(src.len());
    let bytes = src.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';

    let mut start = off;
    while start > 0 && is_word(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = off;
    while end < bytes.len() && is_word(bytes[end]) {
        end += 1;
    }

    if start == end {
        return None;
    }

    Some((offset_to_position(src, start), offset_to_position(src, end)))
}

// ─── Data Tables ─────────────────────────────────────────────

fn symbol_kind_to_completion(kind: SymbolKind) -> CompletionItemKind {
    match kind {
        SymbolKind::FUNCTION => CompletionItemKind::FUNCTION,
        SymbolKind::VARIABLE => CompletionItemKind::VARIABLE,
        SymbolKind::STRUCT | SymbolKind::INTERFACE => CompletionItemKind::STRUCT,
        SymbolKind::EVENT => CompletionItemKind::EVENT,
        SymbolKind::CLASS => CompletionItemKind::CLASS,
        SymbolKind::MODULE | SymbolKind::NAMESPACE => CompletionItemKind::MODULE,
        SymbolKind::FIELD => CompletionItemKind::FIELD,
        SymbolKind::METHOD => CompletionItemKind::METHOD,
        SymbolKind::CONSTRUCTOR => CompletionItemKind::CONSTRUCTOR,
        SymbolKind::PACKAGE => CompletionItemKind::MODULE,
        _ => CompletionItemKind::TEXT,
    }
}

const KEYWORDS: &[&str] = &[
    "server",
    "state",
    "get",
    "post",
    "put",
    "patch",
    "delete",
    "head",
    "options",
    "fn",
    "memo",
    "stream",
    "return",
    "let",
    "mut",
    "if",
    "else",
    "while",
    "for",
    "in",
    "loop",
    "break",
    "continue",
    "match",
    "type",
    "struct",
    "event",
    "emit",
    "import",
    "from",
    "defer",
    "throw",
    "catch",
    "use",
    "middleware",
    "provide",
    "group",
    "with",
    "without",
    "static",
    "html",
    "ws",
    "upgrade",
    "cleanup",
    "on",
    "reject",
    "next",
    "parallel",
    "interface",
    "headers",
    "cookies",
    "config",
    "client",
    "schedule",
    "every",
    "cron",
    "test",
    "fixture",
    "assert",
    "assert_approx",
    "self",
];

const BUILTINS: &[(&str, &str)] = &[
    ("print", "print(value)"),
    ("dprint", "dprint(value)"),
    ("json", "json(data, status?)"),
    ("text", "text(str)"),
    ("raw", "raw(str)"),
    ("range", "range(start, end)"),
    ("to_number", "to_number(str)"),
    ("to_string", "to_string(value)"),
    ("typeof", "typeof(value)"),
    ("clock", "clock()"),
    ("sleep", "sleep(ms)"),
    ("reject", "reject(status, message?)"),
    ("len", "len()"),
    ("keys", "keys()"),
    ("values", "values()"),
    ("entries", "entries()"),
    ("map", "map(fn)"),
    ("filter", "filter(fn)"),
    ("reduce", "reduce(fn, init)"),
    ("collect", "collect()"),
    ("sum", "sum()"),
    ("count", "count()"),
    ("each", "each(fn)"),
    ("find", "find(fn)"),
    ("take", "take(n)"),
    ("sort", "sort()"),
    ("reverse", "reverse()"),
    ("flat", "flat()"),
    ("push", "push(item)"),
    ("pop", "pop()"),
    ("first", "first()"),
    ("last", "last()"),
    ("indexOf", "indexOf(item)"),
    ("slice", "slice(start, end?)"),
    ("contains", "contains(item)"),
    ("split", "split(sep)"),
    ("join", "join(sep)"),
    ("trim", "trim()"),
    ("replace", "replace(old, new)"),
    ("starts_with", "starts_with(prefix)"),
    ("ends_with", "ends_with(suffix)"),
    ("append", "append(item)"),
    ("insert", "insert(index, item)"),
    ("remove", "remove(index)"),
    ("assert", "assert(expr)"),
    ("assert_approx", "assert_approx(a, b, epsilon)"),
];

fn snippets() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        (
            "server",
            "import { open } from \"std/db/sqlite\"\n\nserver {\n  state {\n    ${1:db} = ${2:open(\":memory:\")}\n  }\n\n  get \"${3:/}\" {\n    return ${4:text(\"hello\")}\n  }\n}",
            "server block",
        ),
        (
            "middleware",
            "middleware ${1:Name} {\n  ${2}\n  next()\n}",
            "middleware declaration",
        ),
        (
            "provide",
            "provide ${1:Name} {\n  let ${2:val} = ${3:req.headers[\"authorization\"]} ?? reject(401)\n  return ${4:val}\n}",
            "provider declaration",
        ),
        (
            "type",
            "type ${1:Name} {\n  ${2:field}: ${3:string}\n}",
            "type declaration",
        ),
        (
            "get",
            "get \"${1:/path}\" {\n  return ${2:json({ ok: true })}\n}",
            "GET route",
        ),
        (
            "post",
            "post \"${1:/path}\" body: ${2:Body} {\n  ${3}\n  return json({ ok: true }, 201)\n}",
            "POST route",
        ),
        (
            "test",
            "test \"${1:should work}\" {\n  ${2:assert(true)}\n}",
            "test block",
        ),
        (
            "fn",
            "fn ${1:name}(${2:params}) {\n  ${3:return null}\n}",
            "function",
        ),
        (
            "for",
            "for ${1:item} in ${2:items} {\n  ${3}\n}",
            "for-in loop",
        ),
        (
            "match",
            "match ${1:value} {\n  ${2:pattern} => ${3:result},\n  _ => ${4:default}\n}",
            "match expression",
        ),
        (
            "group",
            "group \"${1:/api}\" {\n  use ${2:Auth}\n  get \"${3:/}\" {\n    ${4}\n  }\n}",
            "route group",
        ),
        (
            "schedule",
            "schedule {\n  every ${1:5s} {\n    ${2}\n  }\n}",
            "schedule block",
        ),
        (
            "parallel",
            "let [${1:a}, ${2:b}] = parallel {\n  ${3:task1()}\n  ${4:task2()}\n}",
            "parallel block",
        ),
        (
            "import",
            "import { ${1:item} } from \"${2:std/module}\"",
            "import",
        ),
        (
            "struct",
            "struct ${1:Name} {\n  ${2:field}: ${3:string}\n}",
            "struct",
        ),
        (
            "event",
            "event ${1:Name} {\n  ${2:field}: ${3:string}\n}\n\non ${1:Name} (e) {\n  ${4}\n}",
            "event + handler",
        ),
        (
            "ws",
            "ws \"${1:/chat}\" {\n  on message(msg) {\n    ${2}\n  }\n}",
            "websocket route",
        ),
        (
            "pipeline",
            "${1:items} |> ${2:map}(${3:x => x}) |> ${4:collect}()",
            "pipeline expression",
        ),
        (
            "stream pipeline",
            "${1:source()} |> filter(${2:x => true}) |> take(${3:10})",
            "lazy stream pipeline",
        ),
        (
            "client",
            "client ${1:ApiClient} {\n    base: \"${2:https://api.example.com}\"\n\n    headers {\n        \"Accept\": \"application/json\"\n    }\n\n    get ${3:getItem}(\"${4:/items/{id}}\") {\n        params: {\n            id: ${5:number}\n        }\n    }\n}",
            "HTTP client declaration",
        ),
    ]
}

fn keyword_doc(word: &str) -> Option<&'static str> {
    match word {
        "server" => Some(
            "**server** — Declares an HTTP server block.\n\n```ryo\nserver {\n  get \"/\" { return text(\"hello\") }\n}\n```",
        ),
        "state" => Some(
            "**state** — Server-scoped shared state, initialized once.\n\n```ryo\nstate {\n  db = open(\":memory:\")\n}\n```",
        ),
        "get" => Some("**get** — HTTP GET route handler."),
        "post" => Some("**post** — HTTP POST route handler. Use `body: Type` for validation."),
        "put" => Some("**put** — HTTP PUT route handler."),
        "patch" => Some("**patch** — HTTP PATCH route handler."),
        "delete" => Some("**delete** — HTTP DELETE route handler."),
        "fn" => Some(
            "**fn** — Function declaration.\n\n```ryo\nfn greet(name) {\n  return $\"Hello {name}\"\n}\n```",
        ),
        "stream" => Some(
            "**stream** — Stream generator function. Supports lazy pipeline via `|>` operator.\n\n```ryo\nstream fn counter(max) {\n  let i = 0\n  while i < max { emit i; i += 1 }\n}\n\n// Pipeline usage:\nlet evens = counter(100) |> filter(x => x % 2 == 0) |> take(10)\nlet total = [1, 2, 3] |> map(x => x * 2) |> sum()\n```",
        ),
        "memo" => Some("**memo** — Memoized function. Result cached after first call."),
        "let" => Some(
            "**let** — Variable declaration (immutable by default).\n\n```ryo\nlet name = \"Ryo\"\nlet mut counter = 0\n```",
        ),
        "mut" => Some("**mut** — Mutable modifier for `let mut`."),
        "if" => Some("**if** — Conditional branching."),
        "else" => Some("**else** — Alternate branch for `if`."),
        "for" => Some("**for** — For-in loop.\n\n```ryo\nfor item in items { print(item) }\n```"),
        "while" => Some("**while** — Loop while condition is true."),
        "loop" => Some("**loop** — Infinite loop. Use `break` to exit."),
        "break" => Some("**break** — Exit the current loop."),
        "continue" => Some("**continue** — Skip to next iteration."),
        "match" => Some(
            "**match** — Pattern matching.\n\n```ryo\nmatch status {\n  200 => \"ok\",\n  _ => \"unknown\"\n}\n```",
        ),
        "return" => Some("**return** — Return from function."),
        "catch" => Some(
            "**catch** — Error handling.\n\n```ryo\nlet val = risky() catch => null\nlet val = risky() catch(e) { handle(e) }\n```",
        ),
        "defer" => Some("**defer** — Deferred execution at scope exit."),
        "throw" => Some("**throw** — Throw an error."),
        "type" => Some(
            "**type** — Type declaration for body validation.\n\n```ryo\ntype CreateUser {\n  name: string\n  email: string\n}\n```",
        ),
        "struct" => Some("**struct** — Struct declaration with typed fields."),
        "event" => Some("**event** — Domain event with fields and `on` handlers."),
        "emit" => Some("**emit** — Emit a domain event or stream value."),
        "import" => Some(
            "**import** — Import modules.\n\n```ryo\nimport { open } from \"std/db/sqlite\"\n```",
        ),
        "use" => Some(
            "**use** — Apply middleware.\n\n```ryo\nuse AuthGate\nuse RateLimit { max: 100 }\n```",
        ),
        "middleware" => Some(
            "**middleware** — Declare request middleware.\n\n```ryo\nmiddleware AuthGate {\n  let token = req.headers[\"authorization\"] ?? reject(401)\n  next()\n}\n```",
        ),
        "provide" => Some(
            "**provide** — Declare a value provider.\n\n```ryo\nprovide CurrentUser {\n  return find_user(token)\n}\n```",
        ),
        "group" => Some(
            "**group** — Route group with shared prefix/middleware.\n\n```ryo\ngroup \"/api\" {\n  use Auth\n  get \"/users\" { ... }\n}\n```",
        ),
        "next" => Some("**next()** — Continue to next middleware/handler."),
        "reject" => Some("**reject(status, msg?)** — Short-circuit with error response."),
        "parallel" => Some(
            "**parallel** — Execute tasks concurrently.\n\n```ryo\nlet [a, b] = parallel {\n  fetch_users()\n  fetch_posts()\n}\n\n// Parallel stream processing:\nlet results = parallel(items, limit: 3) { item =>\n  emit { id: item, result: item * 2 }\n}\n```",
        ),
        "html" => Some("**html** — HTML template block."),
        "ws" => Some("**ws** — WebSocket route handler."),
        "schedule" => Some("**schedule** — Schedule recurring tasks."),
        "test" => Some(
            "**test** — Test declaration.\n\n```ryo\ntest \"should work\" {\n  assert(1 + 1 == 2)\n}\n```",
        ),
        "fixture" => Some("**fixture** — Test fixture for setup/teardown."),
        "static" => Some("**static** — Serve static files."),
        "self" => Some("**self** — Reference to struct instance in methods."),
        "interface" => Some("**interface** — Interface declaration."),
        "client" => Some("**client** — HTTP client declaration."),
        _ => None,
    }
}

fn builtin_doc(word: &str) -> Option<&'static str> {
    match word {
        "print" => Some("**print**(value) — Print to stdout."),
        "dprint" => Some("**dprint**(value) — Debug print with type info."),
        "json" => Some("**json**(data, status?) — Return JSON HTTP response."),
        "text" => Some("**text**(str) — Return plain text response."),
        "raw" => Some("**raw**(str) — Return raw response."),
        "range" => Some("**range**(start, end) — Integer sequence [start, end)."),
        "to_number" => Some("**to_number**(str) — Parse string to number."),
        "to_string" => Some("**to_string**(value) — Convert to string."),
        "typeof" => Some("**typeof**(value) — Get type name."),
        "clock" => Some("**clock**() — Current timestamp in ms."),
        "sleep" => Some("**sleep**(ms) — Pause execution."),
        "map" => Some("**map**(fn) — Transform each element."),
        "filter" => Some("**filter**(fn) — Keep matching elements."),
        "collect" => Some("**collect**() — Materialize stream into array."),
        "reduce" => Some("**reduce**(fn, init) — Fold into single value."),
        "len" => Some("**len**() — Length of array or string."),
        "push" => Some("**push**(item) — Append to array."),
        "pop" => Some("**pop**() — Remove/return last element."),
        "keys" => Some("**keys**() — Get map keys as array."),
        "values" => Some("**values**() — Get map values as array."),
        "entries" => Some("**entries**() — Get [key, value] pairs."),
        "contains" => Some("**contains**(item) — Check if array/string contains item."),
        "split" => Some("**split**(sep) — Split string."),
        "join" => Some("**join**(sep) — Join array elements."),
        "trim" => Some("**trim**() — Trim whitespace."),
        "sort" => Some("**sort**() — Sort array."),
        "reverse" => Some("**reverse**() — Reverse array."),
        "flat" => Some("**flat**() — Flatten one level."),
        "find" => Some("**find**(fn) — Find first match."),
        "first" => Some("**first**() — First element."),
        "last" => Some("**last**() — Last element."),
        "sum" => Some("**sum**() — Sum numeric elements."),
        "count" => Some("**count**() — Count elements."),
        "each" => Some("**each**(fn) — Execute for each element."),
        "take" => Some("**take**(n) — Take first n elements."),
        "slice" => Some("**slice**(start, end?) — Sub-array or substring."),
        "indexOf" => Some("**indexOf**(item) — Index of first occurrence."),
        "replace" => Some("**replace**(old, new) — Replace substrings."),
        "starts_with" => Some("**starts_with**(prefix) — Check prefix."),
        "ends_with" => Some("**ends_with**(suffix) — Check suffix."),
        "assert" => Some("**assert**(expr) — Assert truthy."),
        "assert_approx" => Some("**assert_approx**(a, b, epsilon) — Approximate equality."),
        _ => None,
    }
}

fn builtin_signature(name: &str) -> Option<(&'static str, Vec<&'static str>)> {
    match name {
        "json" => Some(("json(data, status?)", vec!["data", "status?"])),
        "text" => Some(("text(str)", vec!["str"])),
        "raw" => Some(("raw(str)", vec!["str"])),
        "print" => Some(("print(value)", vec!["value"])),
        "dprint" => Some(("dprint(value)", vec!["value"])),
        "range" => Some(("range(start, end)", vec!["start", "end"])),
        "to_number" => Some(("to_number(str)", vec!["str"])),
        "to_string" => Some(("to_string(value)", vec!["value"])),
        "typeof" => Some(("typeof(value)", vec!["value"])),
        "sleep" => Some(("sleep(ms)", vec!["ms"])),
        "reject" => Some(("reject(status, message?)", vec!["status", "message?"])),
        "assert" => Some(("assert(expr)", vec!["expr"])),
        "assert_approx" => Some(("assert_approx(a, b, epsilon)", vec!["a", "b", "epsilon"])),
        "map" => Some(("map(fn)", vec!["fn"])),
        "filter" => Some(("filter(fn)", vec!["fn"])),
        "reduce" => Some(("reduce(fn, init)", vec!["fn", "init"])),
        "find" => Some(("find(fn)", vec!["fn"])),
        "each" => Some(("each(fn)", vec!["fn"])),
        "take" => Some(("take(n)", vec!["n"])),
        "slice" => Some(("slice(start, end?)", vec!["start", "end?"])),
        "push" => Some(("push(item)", vec!["item"])),
        "insert" => Some(("insert(index, item)", vec!["index", "item"])),
        "remove" => Some(("remove(index)", vec!["index"])),
        "split" => Some(("split(sep)", vec!["sep"])),
        "join" => Some(("join(sep)", vec!["sep"])),
        "replace" => Some(("replace(old, new)", vec!["old", "new"])),
        "starts_with" => Some(("starts_with(prefix)", vec!["prefix"])),
        "ends_with" => Some(("ends_with(suffix)", vec!["suffix"])),
        "contains" => Some(("contains(item)", vec!["item"])),
        "indexOf" => Some(("indexOf(item)", vec!["item"])),
        "append" => Some(("append(item)", vec!["item"])),
        _ => None,
    }
}
