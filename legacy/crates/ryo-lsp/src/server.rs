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

use ryo_builtins::Builtin;
use ryo_compiler::token::TokenKind;
use ryo_compiler::{ast, fmt, lexer, parser, resolver};
use ryo_core::span::Span;
use ryo_value::method::{self, ListMethod, MapMethod, NumberMethod, StrMethod};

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
    /// Pre-computed line index for O(log n) offset↔position mapping.
    line_index: LineIndex,
    /// Raw source text, for context detection (e.g. fetch-block selections).
    source: String,
}

#[derive(Clone)]
struct SymInfo {
    name: String,
    kind: SymbolKind,
    detail: String,
    range: Range,
    selection_range: Range,
}

/// Info about a known field inside a map literal (for nested map / array-of-map inference).
#[derive(Clone, Debug)]
struct FieldInfo {
    name: String,
    type_hint: String,
    /// If this field is an array-of-maps, the element type (e.g. "map").
    elem_type: String,
    /// If this field is an array-of-maps, the map keys of the first element.
    elem_map_keys: Vec<String>,
}

/// A variable definition with scope information for go-to-definition & completions.
#[derive(Clone, Debug)]
struct VarDef {
    name: String,
    kind: VarKind,
    /// Known map keys when init expression is a map literal.
    map_keys: Vec<String>,
    /// If this var is an array-of-maps, the map keys of the first element.
    elem_map_keys: Vec<String>,
    /// Rich field information for nested completions (field name → sub-type + sub-keys).
    known_fields: Vec<FieldInfo>,
    /// Human-readable type hint (e.g. "string", "number", "array", etc.)
    type_hint: String,
    /// Location where the name is defined.
    def_range: Range,
    /// The enclosing block range — this var is valid within this range.
    scope_range: Range,
}

impl VarDef {
    /// Convenience constructor for simple parameter bindings (no map inference needed).
    fn param(
        name: impl Into<String>,
        type_hint: impl Into<String>,
        def_range: Range,
        scope_range: Range,
    ) -> Self {
        Self {
            name: name.into(),
            kind: VarKind::Param,
            map_keys: vec![],
            elem_map_keys: vec![],
            known_fields: vec![],
            type_hint: type_hint.into(),
            def_range,
            scope_range,
        }
    }
}

#[derive(Clone, Debug)]
enum VarKind {
    Let,
    LetMut,
    Param,
    ForVar,
}

// ─── Helpers: byte-offset → line/col ────────────────────────

/// Pre-computed line index for O(log n) offset↔position mapping.
struct LineIndex {
    /// Byte offset of the start of each line.
    line_starts: Vec<usize>,
    /// UTF-16 column offsets for each line (cumulative char widths).
    /// Each entry maps byte-offset-within-line → UTF-16 column.
    /// We store it lazily: just the line starts and compute UTF-16 on demand.
    src: String,
}

impl LineIndex {
    fn new(src: &str) -> Self {
        let mut line_starts = vec![0usize];
        for (i, b) in src.as_bytes().iter().enumerate() {
            if *b == b'\n' {
                line_starts.push(i + 1);
            }
        }
        Self {
            line_starts,
            src: src.to_string(),
        }
    }

    fn offset_to_position(&self, offset: usize) -> Position {
        let offset = offset.min(self.src.len());
        // Binary search for the line
        let line = match self.line_starts.binary_search(&offset) {
            Ok(l) => l,
            Err(l) => l - 1,
        };
        let line_start = self.line_starts[line];
        // Count UTF-16 columns from line_start to offset
        let col = self.src[line_start..offset]
            .chars()
            .map(|c| c.len_utf16() as u32)
            .sum::<u32>();
        Position::new(line as u32, col)
    }

    fn position_to_offset(&self, pos: Position) -> usize {
        let line = pos.line as usize;
        if line >= self.line_starts.len() {
            return self.src.len();
        }
        let line_start = self.line_starts[line];
        let line_end = if line + 1 < self.line_starts.len() {
            self.line_starts[line + 1]
        } else {
            self.src.len()
        };
        let line_text = &self.src[line_start..line_end];
        let mut col = 0u32;
        for (i, ch) in line_text.char_indices() {
            if col >= pos.character {
                return line_start + i;
            }
            col += ch.len_utf16() as u32;
        }
        line_end
    }

    fn span_to_range(&self, span: Span) -> Range {
        Range::new(
            self.offset_to_position(span.start),
            self.offset_to_position(span.end),
        )
    }

    fn word_at(&self, pos: Position) -> Option<String> {
        let off = self.position_to_offset(pos).min(self.src.len());
        let bytes = self.src.as_bytes();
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
        Some(self.src[start..end].to_string())
    }

    fn word_range_at(&self, pos: Position) -> Option<(Position, Position)> {
        let off = self.position_to_offset(pos).min(self.src.len());
        let bytes = self.src.as_bytes();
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
        Some((self.offset_to_position(start), self.offset_to_position(end)))
    }

    fn line_prefix_at(&self, pos: Position) -> Option<&str> {
        let off = self.position_to_offset(pos).min(self.src.len());
        let line_start = self.src[..off].rfind('\n').map(|i| i + 1).unwrap_or(0);
        Some(&self.src[line_start..off])
    }
}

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

#[cfg(test)]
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

#[cfg(test)]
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
        document_highlight_provider: Some(OneOf::Left(true)),
        semantic_tokens_provider: Some(SemanticTokensServerCapabilities::SemanticTokensOptions(
            SemanticTokensOptions {
                legend: SemanticTokensLegend {
                    token_types: SEMANTIC_TOKEN_TYPES.to_vec(),
                    token_modifiers: SEMANTIC_TOKEN_MODIFIERS.to_vec(),
                },
                full: Some(SemanticTokensFullOptions::Bool(true)),
                range: None,
                work_done_progress_options: Default::default(),
            },
        )),
        inlay_hint_provider: Some(OneOf::Left(true)),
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
                    // Only replace the analysis if parse succeeded.
                    // When the user is mid-edit (e.g. typing `user.`), the parse
                    // fails and we'd lose all variable info. Keep the previous
                    // successful analysis so completions still work.
                    if analysis.program.is_some() {
                        state.analyses.insert(uri, analysis);
                    } else if let Some(prev) = state.analyses.get_mut(&uri) {
                        // Merge: keep the old program/vars but update diagnostics
                        prev.diagnostics = analysis.diagnostics;
                    } else {
                        state.analyses.insert(uri, analysis);
                    }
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
    let payload = match serde_json::to_value(params) {
        Ok(v) => v,
        Err(err) => {
            eprintln!("[ryo-lsp] failed to serialize diagnostics: {err}");
            return;
        }
    };
    let notif = Notification::new(
        lsp_types::notification::PublishDiagnostics::METHOD.to_string(),
        payload,
    );
    let _ = conn.sender.send(Message::Notification(notif));
}

// ─── Request Router ──────────────────────────────────────────

fn decode_params<T: serde::de::DeserializeOwned>(
    conn: &Connection,
    id: &RequestId,
    method: &str,
    params: serde_json::Value,
) -> Option<T> {
    match serde_json::from_value(params) {
        Ok(v) => Some(v),
        Err(err) => {
            eprintln!("[ryo-lsp] invalid params for {method}: {err}");
            send_error_response(
                conn,
                id.clone(),
                lsp_server::ErrorCode::InvalidParams,
                format!("invalid params for {method}: {err}"),
            );
            None
        }
    }
}

fn handle_request(conn: &Connection, state: &LspState, req: Request) {
    let id = req.id.clone();
    eprintln!("[ryo-lsp] request: {} (id={})", req.method, id);

    match req.method.as_str() {
        Completion::METHOD => {
            let params: CompletionParams =
                match decode_params(conn, &id, Completion::METHOD, req.params) {
                    Some(p) => p,
                    None => return,
                };
            let result = on_completion(state, params);
            respond(conn, id, result);
        }
        HoverRequest::METHOD => {
            let params: HoverParams =
                match decode_params(conn, &id, HoverRequest::METHOD, req.params) {
                    Some(p) => p,
                    None => return,
                };
            let result = on_hover(state, params);
            respond(conn, id, result);
        }
        GotoDefinition::METHOD => {
            let params: GotoDefinitionParams =
                match decode_params(conn, &id, GotoDefinition::METHOD, req.params) {
                    Some(p) => p,
                    None => return,
                };
            let result = on_goto_definition(state, params);
            respond(conn, id, result);
        }
        References::METHOD => {
            let params: ReferenceParams =
                match decode_params(conn, &id, References::METHOD, req.params) {
                    Some(p) => p,
                    None => return,
                };
            let result = on_references(state, params);
            respond(conn, id, result);
        }
        DocumentSymbolRequest::METHOD => {
            let params: DocumentSymbolParams =
                match decode_params(conn, &id, DocumentSymbolRequest::METHOD, req.params) {
                    Some(p) => p,
                    None => return,
                };
            let result = on_document_symbols(state, params);
            respond(conn, id, result);
        }
        Formatting::METHOD => {
            let params: DocumentFormattingParams =
                match decode_params(conn, &id, Formatting::METHOD, req.params) {
                    Some(p) => p,
                    None => return,
                };
            let result = on_formatting(state, params);
            respond(conn, id, result);
        }
        SignatureHelpRequest::METHOD => {
            let params: SignatureHelpParams =
                match decode_params(conn, &id, SignatureHelpRequest::METHOD, req.params) {
                    Some(p) => p,
                    None => return,
                };
            let result = on_signature_help(state, params);
            respond(conn, id, result);
        }
        "textDocument/foldingRange" => {
            let params: FoldingRangeParams =
                match decode_params(conn, &id, "textDocument/foldingRange", req.params) {
                    Some(p) => p,
                    None => return,
                };
            let result = on_folding_range(state, params);
            respond(conn, id, result);
        }
        "textDocument/prepareRename" => {
            let params: TextDocumentPositionParams =
                match decode_params(conn, &id, "textDocument/prepareRename", req.params) {
                    Some(p) => p,
                    None => return,
                };
            let result = on_prepare_rename(state, params);
            respond(conn, id, result);
        }
        "textDocument/rename" => {
            let params: RenameParams =
                match decode_params(conn, &id, "textDocument/rename", req.params) {
                    Some(p) => p,
                    None => return,
                };
            let result = on_rename(state, params);
            respond(conn, id, result);
        }
        "textDocument/documentHighlight" => {
            let params: TextDocumentPositionParams =
                match decode_params(conn, &id, "textDocument/documentHighlight", req.params) {
                    Some(p) => p,
                    None => return,
                };
            let result = on_document_highlight(state, params);
            respond(conn, id, result);
        }
        "textDocument/semanticTokens/full" => {
            let params: SemanticTokensParams =
                match decode_params(conn, &id, "textDocument/semanticTokens/full", req.params) {
                    Some(p) => p,
                    None => return,
                };
            let result = on_semantic_tokens_full(state, params);
            respond(conn, id, result);
        }
        "textDocument/inlayHint" => {
            let params: InlayHintParams =
                match decode_params(conn, &id, "textDocument/inlayHint", req.params) {
                    Some(p) => p,
                    None => return,
                };
            let result = on_inlay_hint(state, params);
            respond(conn, id, result);
        }
        _ => {
            send_error_response(
                conn,
                id,
                lsp_server::ErrorCode::MethodNotFound,
                "method not found".into(),
            );
        }
    }
}

fn send_error_response(
    conn: &Connection,
    id: RequestId,
    code: lsp_server::ErrorCode,
    message: String,
) {
    let resp = Response::new_err(id, code as i32, message);
    let _ = conn.sender.send(Message::Response(resp));
}

fn respond<T: serde::Serialize>(conn: &Connection, id: RequestId, result: T) {
    match serde_json::to_value(result) {
        Ok(v) => {
            let resp = Response::new_ok(id, v);
            let _ = conn.sender.send(Message::Response(resp));
        }
        Err(err) => {
            eprintln!("[ryo-lsp] failed to serialize response: {err}");
            send_error_response(
                conn,
                id,
                lsp_server::ErrorCode::InternalError,
                format!("failed to serialize response: {err}"),
            );
        }
    }
}

// ─── Analysis (uses real Ryo lexer / parser / resolver) ──────

fn analyze(src: &str) -> Analysis {
    let idx = LineIndex::new(src);
    let mut diagnostics = Vec::new();
    let mut symbols = Vec::new();

    // 1) Lex
    let tokens = match lexer::lex_all(src) {
        Ok(t) => t,
        Err(e) => {
            diagnostics.push(Diagnostic {
                range: idx.span_to_range(e.span),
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
                line_index: idx,
                source: src.to_string(),
            };
        }
    };

    // 2) Parse
    let mut p = parser::Parser::new(tokens);
    let mut program = match p.parse_program() {
        Ok(prog) => prog,
        Err(e) => {
            diagnostics.push(Diagnostic {
                range: idx.span_to_range(e.span),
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
                line_index: idx,
                source: src.to_string(),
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
                            return_type: None,
                            has_defer: false,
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
            range: idx.span_to_range(e.span),
            severity: Some(DiagnosticSeverity::ERROR),
            source: Some("ryo".into()),
            message: e.message,
            ..Default::default()
        });
    }

    // 4) Collect symbols from the AST
    collect_symbols(&idx, &program, &mut symbols);

    // 5) Collect all variable definitions with scope info
    let vars = collect_all_vars(&idx, &program);

    // 6) Lenient fetch-selection field check (E-RCACHE-021, informational).
    validate_fetches(&idx, &program, &mut diagnostics);

    Analysis {
        program: Some(program),
        symbols,
        diagnostics,
        vars,
        line_index: idx,
        source: src.to_string(),
    }
}

fn collect_symbols(idx: &LineIndex, prog: &ast::Program, out: &mut Vec<SymInfo>) {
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
            range: idx.span_to_range(imp.span),
            selection_range: idx.span_to_range(imp.span),
        });
    }

    // Types
    for ty in &prog.types {
        out.push(SymInfo {
            name: ty.name.clone(),
            kind: SymbolKind::INTERFACE,
            detail: format!("type ({} fields)", ty.fields.len()),
            range: idx.span_to_range(ty.span),
            selection_range: idx.span_to_range(ty.span),
        });
    }

    // Structs
    for st in &prog.structs {
        out.push(SymInfo {
            name: st.name.clone(),
            kind: SymbolKind::STRUCT,
            detail: format!("struct ({} fields)", st.fields.len()),
            range: idx.span_to_range(st.span),
            selection_range: idx.span_to_range(st.span),
        });
    }

    // Functions
    for f in &prog.functions {
        let params: Vec<_> = f.params.iter().map(|p| p.name.clone()).collect();
        out.push(SymInfo {
            name: f.name.clone(),
            kind: SymbolKind::FUNCTION,
            detail: format!("fn({})", params.join(", ")),
            range: idx.span_to_range(f.span),
            selection_range: idx.span_to_range(f.span),
        });
    }

    // Events
    for ev in &prog.events {
        out.push(SymInfo {
            name: ev.name.clone(),
            kind: SymbolKind::EVENT,
            detail: format!("event ({} fields)", ev.fields.len()),
            range: idx.span_to_range(ev.span),
            selection_range: idx.span_to_range(ev.span),
        });
    }

    // Middleware
    for mw in &prog.middleware_decls {
        out.push(SymInfo {
            name: mw.name.clone(),
            kind: SymbolKind::CLASS,
            detail: "middleware".into(),
            range: idx.span_to_range(mw.span),
            selection_range: idx.span_to_range(mw.span),
        });
    }

    // Providers
    for prov in &prog.providers {
        out.push(SymInfo {
            name: prov.name.clone(),
            kind: SymbolKind::CLASS,
            detail: "provider".into(),
            range: idx.span_to_range(prov.span),
            selection_range: idx.span_to_range(prov.span),
        });
    }

    // Interfaces
    for iface in &prog.interfaces {
        out.push(SymInfo {
            name: iface.name.clone(),
            kind: SymbolKind::INTERFACE,
            detail: format!("interface ({} methods)", iface.methods.len()),
            range: idx.span_to_range(iface.span),
            selection_range: idx.span_to_range(iface.span),
        });
    }

    // Clients
    for cl in &prog.clients {
        out.push(SymInfo {
            name: cl.name.clone(),
            kind: SymbolKind::MODULE,
            detail: "client".into(),
            range: idx.span_to_range(cl.span),
            selection_range: idx.span_to_range(cl.span),
        });
    }

    // Server routes
    for route in &prog.server.routes {
        let method = format!("{:?}", route.method).to_uppercase();
        out.push(SymInfo {
            name: format!("{} {}", method, route.path),
            kind: SymbolKind::FIELD,
            detail: "route".into(),
            range: idx.span_to_range(route.span),
            selection_range: idx.span_to_range(route.span),
        });
    }

    // WebSocket routes
    for ws in &prog.server.ws_routes {
        out.push(SymInfo {
            name: format!("ws {}", ws.path),
            kind: SymbolKind::FIELD,
            detail: "websocket".into(),
            range: idx.span_to_range(ws.span),
            selection_range: idx.span_to_range(ws.span),
        });
    }

    // Tests
    for t in &prog.tests {
        out.push(SymInfo {
            name: t.name.clone(),
            kind: SymbolKind::METHOD,
            detail: "test".into(),
            range: idx.span_to_range(t.span),
            selection_range: idx.span_to_range(t.span),
        });
    }

    // Fixtures
    for f in &prog.fixtures {
        out.push(SymInfo {
            name: f.name.clone(),
            kind: SymbolKind::CONSTRUCTOR,
            detail: "fixture".into(),
            range: idx.span_to_range(f.span),
            selection_range: idx.span_to_range(f.span),
        });
    }

    // Methods
    for m in &prog.methods {
        let params: Vec<_> = m.params.iter().map(|p| p.name.clone()).collect();
        out.push(SymInfo {
            name: format!("{}.{}", m.receiver_name, m.name),
            kind: SymbolKind::METHOD,
            detail: format!("method({})", params.join(", ")),
            range: idx.span_to_range(m.span),
            selection_range: idx.span_to_range(m.span),
        });
    }

    // Stores
    for store in &prog.stores {
        out.push(SymInfo {
            name: store.name.clone(),
            kind: SymbolKind::CLASS,
            detail: format!(
                "store ({} queries, {} actions)",
                store.queries.len(),
                store.actions.len()
            ),
            range: idx.span_to_range(store.span),
            selection_range: idx.span_to_range(store.span),
        });
        for q in &store.queries {
            let params: Vec<_> = q.params.iter().map(|p| p.name.clone()).collect();
            out.push(SymInfo {
                name: format!("{}.{}", store.name, q.name),
                kind: SymbolKind::METHOD,
                detail: format!("query({})", params.join(", ")),
                range: idx.span_to_range(q.span),
                selection_range: idx.span_to_range(q.span),
            });
        }
        for a in &store.actions {
            let params: Vec<_> = a.params.iter().map(|p| p.name.clone()).collect();
            out.push(SymInfo {
                name: format!("{}.{}", store.name, a.name),
                kind: SymbolKind::METHOD,
                detail: format!("action({})", params.join(", ")),
                range: idx.span_to_range(a.span),
                selection_range: idx.span_to_range(a.span),
            });
        }
    }

    // Schedule
    if let Some(sched) = &prog.schedule {
        out.push(SymInfo {
            name: "schedule".into(),
            kind: SymbolKind::NAMESPACE,
            detail: format!("{} tasks", sched.tasks.len()),
            range: idx.span_to_range(sched.span),
            selection_range: idx.span_to_range(sched.span),
        });
    }

    // Server state (if server has a span)
    if prog.server.span.end > prog.server.span.start {
        out.push(SymInfo {
            name: "server".into(),
            kind: SymbolKind::MODULE,
            detail: format!("{} routes", prog.server.routes.len()),
            range: idx.span_to_range(prog.server.span),
            selection_range: idx.span_to_range(prog.server.span),
        });
    }
}

// ─── Variable Collection (locals, params, for-vars) ──────────

fn collect_all_vars(idx: &LineIndex, prog: &ast::Program) -> Vec<VarDef> {
    let mut vars = Vec::new();

    // Function params + body
    for f in &prog.functions {
        let scope = idx.span_to_range(f.span);
        for p in &f.params {
            let type_hint = p.type_ann.as_ref().map_or("any".into(), type_ann_str);
            vars.push(VarDef::param(
                p.name.clone(),
                type_hint,
                idx.span_to_range(f.span),
                scope,
            ));
        }
        collect_vars_block(idx, &f.body, scope, &mut vars);
    }

    // Method params + body
    for m in &prog.methods {
        let scope = idx.span_to_range(m.span);
        vars.push(VarDef::param(
            "self",
            m.receiver_name.clone(),
            idx.span_to_range(m.span),
            scope,
        ));
        for p in &m.params {
            let type_hint = p.type_ann.as_ref().map_or("any".into(), type_ann_str);
            vars.push(VarDef::param(
                p.name.clone(),
                type_hint,
                idx.span_to_range(m.span),
                scope,
            ));
        }
        collect_vars_block(idx, &m.body, scope, &mut vars);
    }

    // Test bodies
    for t in &prog.tests {
        let scope = idx.span_to_range(t.span);
        for p in &t.params {
            let type_hint = p.type_ann.as_ref().map_or("any".into(), type_ann_str);
            vars.push(VarDef::param(
                p.name.clone(),
                type_hint,
                idx.span_to_range(t.span),
                scope,
            ));
        }
        collect_vars_block(idx, &t.body, scope, &mut vars);
    }

    // Fixture bodies
    for f in &prog.fixtures {
        let scope = idx.span_to_range(f.span);
        for p in &f.params {
            let type_hint = p.type_ann.as_ref().map_or("any".into(), type_ann_str);
            vars.push(VarDef::param(
                p.name.clone(),
                type_hint,
                idx.span_to_range(f.span),
                scope,
            ));
        }
        collect_vars_block(idx, &f.body, scope, &mut vars);
    }

    // Middleware bodies
    for mw in &prog.middleware_decls {
        let scope = idx.span_to_range(mw.span);
        // Middleware parameters (from `middleware Name(req, param1, param2) { }`)
        // Skip `req` and `next` — added after collect_vars_block so they win in reverse lookup.
        for p in &mw.params {
            if p.name == "req" || p.name == "next" {
                continue;
            }
            let type_hint = p.type_ann.as_ref().map_or("any".into(), type_ann_str);
            vars.push(VarDef::param(
                p.name.clone(),
                type_hint,
                idx.span_to_range(mw.span),
                scope,
            ));
        }
        collect_vars_block(idx, &mw.body, scope, &mut vars);
        // Add req/next AFTER body vars so they appear last and win in reverse-order hover/goto lookup.
        vars.push(VarDef::param(
            "next",
            "fn()",
            idx.span_to_range(mw.span),
            scope,
        ));
        vars.push(VarDef::param(
            "req",
            "Request",
            idx.span_to_range(mw.span),
            scope,
        ));
    }

    // Provider bodies
    for prov in &prog.providers {
        let scope = idx.span_to_range(prov.span);
        collect_vars_block(idx, &prov.body, scope, &mut vars);
        // Add req AFTER body vars so it wins in reverse-order hover/goto lookup.
        vars.push(VarDef::param(
            "req",
            "Request",
            idx.span_to_range(prov.span),
            scope,
        ));
    }

    // Route handler bodies
    for route in &prog.server.routes {
        let scope = idx.span_to_range(route.span);
        vars.push(VarDef::param(
            "req",
            "Request",
            idx.span_to_range(route.span),
            scope,
        ));
        for param in &route.path_params {
            vars.push(VarDef::param(
                param.clone(),
                "string",
                idx.span_to_range(route.span),
                scope,
            ));
        }
        for seg in route.path.split('/') {
            if let Some(param) = seg.strip_prefix(':')
                && !route.path_params.contains(&param.to_string()) {
                    vars.push(VarDef::param(
                        param,
                        "string",
                        idx.span_to_range(route.span),
                        scope,
                    ));
                }
        }
        for qp in &route.query_params {
            vars.push(VarDef::param(
                qp.clone(),
                "string",
                idx.span_to_range(route.span),
                scope,
            ));
        }
        for prov in &route.providers {
            vars.push(VarDef::param(
                prov.binding.clone(),
                "any",
                idx.span_to_range(route.span),
                scope,
            ));
        }
        if let Some(body_type) = &route.body_type {
            vars.push(VarDef::param(
                "body",
                body_type.clone(),
                idx.span_to_range(route.span),
                scope,
            ));
        }
        collect_vars_block(idx, &route.handler.body, scope, &mut vars);
    }

    // WebSocket handler bodies
    for ws in &prog.server.ws_routes {
        let scope = idx.span_to_range(ws.span);
        vars.push(VarDef::param(
            "socket",
            "WebSocket",
            idx.span_to_range(ws.span),
            scope,
        ));
        vars.push(VarDef::param(
            "req",
            "Request",
            idx.span_to_range(ws.span),
            scope,
        ));
        if let Some(ctx) = &ws.ctx_param {
            vars.push(VarDef::param(
                ctx.clone(),
                "any",
                idx.span_to_range(ws.span),
                scope,
            ));
        }
        for param in &ws.path_params {
            vars.push(VarDef::param(
                param.clone(),
                "string",
                idx.span_to_range(ws.span),
                scope,
            ));
        }
        for qp in &ws.query_params {
            vars.push(VarDef::param(
                qp.clone(),
                "string",
                idx.span_to_range(ws.span),
                scope,
            ));
        }
        for wh in &ws.handlers {
            if let Some(param) = &wh.param {
                let type_hint: String = match &wh.event {
                    ast::WsEventKind::Json => "any".into(),
                    ast::WsEventKind::Text | ast::WsEventKind::Message => "string".into(),
                    ast::WsEventKind::Binary => "bytes".into(),
                    ast::WsEventKind::Close => "any".into(),
                    ast::WsEventKind::Error => "any".into(),
                    ast::WsEventKind::Subscribe(ev_name) => ev_name.clone(),
                    _ => "any".into(),
                };
                vars.push(VarDef::param(
                    param.clone(),
                    type_hint,
                    idx.span_to_range(wh.span),
                    idx.span_to_range(wh.span),
                ));
            }
            collect_vars_block(idx, &wh.body, scope, &mut vars);
        }
        if let Some(upgrade) = &ws.upgrade {
            collect_vars_block(idx, &upgrade.body, scope, &mut vars);
        }
        if let Some(cleanup) = &ws.cleanup {
            collect_vars_block(idx, cleanup, scope, &mut vars);
        }
    }

    // Event handler bodies
    for ev in &prog.events {
        for handler in &ev.handlers {
            match handler {
                ast::EventHandler::Block {
                    span, param, body, ..
                } => {
                    let scope = idx.span_to_range(*span);
                    vars.push(VarDef::param(
                        param.clone(),
                        ev.name.clone(),
                        idx.span_to_range(*span),
                        scope,
                    ));
                    collect_vars_block(idx, body, scope, &mut vars);
                }
                ast::EventHandler::Pipeline { span, param, .. } => {
                    let scope = idx.span_to_range(*span);
                    vars.push(VarDef::param(
                        param.clone(),
                        ev.name.clone(),
                        idx.span_to_range(*span),
                        scope,
                    ));
                }
            }
        }
    }

    // Server state vars
    for sv in &prog.server.state {
        let scope = idx.span_to_range(prog.server.span);
        let init_expr = &sv.init;
        vars.push(VarDef {
            name: sv.name.clone(),
            kind: VarKind::Let,
            map_keys: extract_map_keys(init_expr),
            elem_map_keys: extract_elem_map_keys(init_expr),
            known_fields: extract_known_fields(init_expr),
            type_hint: infer_expr_type(init_expr),
            def_range: idx.span_to_range(sv.init.span),
            scope_range: scope,
        });
    }

    // Store declarations: state vars, query params, action params
    for store in &prog.stores {
        let store_scope = idx.span_to_range(store.span);

        // Store state vars (accessible within queries and actions)
        for sv in &store.state_vars {
            vars.push(VarDef {
                name: sv.name.clone(),
                kind: VarKind::Let,
                map_keys: extract_map_keys(&sv.init),
                elem_map_keys: extract_elem_map_keys(&sv.init),
                known_fields: extract_known_fields(&sv.init),
                type_hint: infer_expr_type(&sv.init),
                def_range: idx.span_to_range(sv.init.span),
                scope_range: store_scope,
            });
        }

        // Query params + bodies
        for q in &store.queries {
            let q_scope = idx.span_to_range(q.span);
            for p in &q.params {
                let type_hint = p.type_ann.as_ref().map_or("any".into(), type_ann_str);
                vars.push(VarDef::param(p.name.clone(), type_hint, q_scope, q_scope));
            }
            collect_vars_block(idx, &q.body, q_scope, &mut vars);
        }

        // Action params + bodies
        for a in &store.actions {
            let a_scope = idx.span_to_range(a.span);
            for p in &a.params {
                let type_hint = p.type_ann.as_ref().map_or("any".into(), type_ann_str);
                vars.push(VarDef::param(p.name.clone(), type_hint, a_scope, a_scope));
            }
            collect_vars_block(idx, &a.body, a_scope, &mut vars);
        }
    }

    vars
}

fn collect_vars_block(idx: &LineIndex, block: &ast::Block, scope: Range, out: &mut Vec<VarDef>) {
    let block_range = idx.span_to_range(block.span);
    // Use the wider of scope or block range
    let effective_scope = if range_contains(&scope, &block_range) {
        scope
    } else {
        block_range
    };
    for stmt in &block.stmts {
        collect_vars_stmt(idx, stmt, effective_scope, out);
    }
}

fn collect_vars_stmt(idx: &LineIndex, stmt: &ast::Stmt, scope: Range, out: &mut Vec<VarDef>) {
    match stmt {
        ast::Stmt::Let {
            span,
            mutable,
            name,
            init,
            ..
        } => {
            let def_range = idx.span_to_range(*span);
            let type_hint = infer_expr_type(init);
            let map_keys = extract_map_keys(init);
            let known_fields = extract_known_fields(init);
            let elem_map_keys = extract_elem_map_keys(init);
            out.push(VarDef {
                name: name.clone(),
                kind: if *mutable {
                    VarKind::LetMut
                } else {
                    VarKind::Let
                },
                map_keys,
                elem_map_keys,
                known_fields,
                type_hint,
                def_range,
                scope_range: scope,
            });
            // Walk init expression for nested lambdas, etc.
            collect_vars_expr(idx, init, scope, out);
        }
        ast::Stmt::ForIn {
            span,
            variable,
            index_variable,
            iterable,
            body,
            ..
        } => {
            let for_scope = idx.span_to_range(*span);
            if let ast::ExprKind::Ident(name) = &variable.kind {
                // Infer element type + keys from iterable expression.
                let (elem_type, elem_keys) = infer_element_type_and_keys(iterable, out);
                out.push(VarDef {
                    name: name.clone(),
                    kind: VarKind::ForVar,
                    map_keys: elem_keys,
                    elem_map_keys: vec![],
                    known_fields: vec![],
                    type_hint: elem_type,
                    def_range: idx.span_to_range(variable.span),
                    scope_range: for_scope,
                });
            }
            if let Some(index_variable) = index_variable
                && let ast::ExprKind::Ident(name) = &index_variable.kind
            {
                out.push(VarDef {
                    name: name.clone(),
                    kind: VarKind::ForVar,
                    map_keys: vec![],
                    elem_map_keys: vec![],
                    known_fields: vec![],
                    type_hint: "number".into(),
                    def_range: idx.span_to_range(index_variable.span),
                    scope_range: for_scope,
                });
            }
            collect_vars_block(idx, body, for_scope, out);
        }
        ast::Stmt::If {
            then_, else_, cond, ..
        } => {
            collect_vars_expr(idx, cond, scope, out);
            collect_vars_block(idx, then_, scope, out);
            if let Some(else_block) = else_ {
                collect_vars_block(idx, else_block, scope, out);
            }
        }
        ast::Stmt::While { body, cond, .. } => {
            collect_vars_expr(idx, cond, scope, out);
            collect_vars_block(idx, body, scope, out);
        }
        ast::Stmt::Loop { body, .. } => {
            collect_vars_block(idx, body, scope, out);
        }
        ast::Stmt::Block(block) => {
            collect_vars_block(idx, block, scope, out);
        }
        ast::Stmt::Defer { body, .. } => {
            collect_vars_block(idx, body, scope, out);
        }
        ast::Stmt::Expr { expr, .. } => {
            collect_vars_expr(idx, expr, scope, out);
        }
        ast::Stmt::Return { value, .. } => {
            collect_vars_expr(idx, value, scope, out);
        }
        ast::Stmt::Parallel { tasks, .. } => {
            for task in tasks {
                collect_vars_expr(idx, &task.expr, scope, out);
            }
        }
        _ => {}
    }
}

fn collect_vars_expr(idx: &LineIndex, expr: &ast::Expr, scope: Range, out: &mut Vec<VarDef>) {
    match &expr.kind {
        ast::ExprKind::Lambda(params, body) => {
            let lambda_scope = idx.span_to_range(expr.span);
            for p in params {
                out.push(VarDef {
                    name: p.clone(),
                    kind: VarKind::Param,
                    map_keys: vec![],
                    elem_map_keys: vec![],
                    known_fields: vec![],
                    type_hint: "any".into(),
                    def_range: idx.span_to_range(expr.span),
                    scope_range: lambda_scope,
                });
            }
            collect_vars_expr(idx, body, lambda_scope, out);
        }
        ast::ExprKind::Call(callee, args) => {
            collect_vars_expr(idx, callee, scope, out);
            for a in args {
                collect_vars_expr(idx, a.expr(), scope, out);
            }
        }
        ast::ExprKind::Binary(l, _, r) => {
            collect_vars_expr(idx, l, scope, out);
            collect_vars_expr(idx, r, scope, out);
        }
        ast::ExprKind::Unary(_, e) => {
            collect_vars_expr(idx, e, scope, out);
        }
        ast::ExprKind::Member(e, _) | ast::ExprKind::OptMember(e, _) => {
            collect_vars_expr(idx, e, scope, out);
        }
        ast::ExprKind::Index(e, i) => {
            collect_vars_expr(idx, e, scope, out);
            collect_vars_expr(idx, i, scope, out);
        }
        ast::ExprKind::Pipe(l, r) | ast::ExprKind::Coalesce(l, r) => {
            collect_vars_expr(idx, l, scope, out);
            collect_vars_expr(idx, r, scope, out);
        }
        ast::ExprKind::Stream(block) => {
            collect_vars_block(idx, block, scope, out);
        }
        ast::ExprKind::ParallelStream { body, param, .. } => {
            let ps_scope = idx.span_to_range(expr.span);
            out.push(VarDef {
                name: param.clone(),
                kind: VarKind::Param,
                map_keys: vec![],
                elem_map_keys: vec![],
                known_fields: vec![],
                type_hint: "any".into(),
                def_range: idx.span_to_range(expr.span),
                scope_range: ps_scope,
            });
            collect_vars_block(idx, body, ps_scope, out);
        }
        ast::ExprKind::Match { value, arms } => {
            collect_vars_expr(idx, value, scope, out);
            for (_, arm_expr) in arms {
                collect_vars_expr(idx, arm_expr, scope, out);
            }
        }
        ast::ExprKind::List(items) => {
            for item in items {
                collect_vars_expr(idx, item, scope, out);
            }
        }
        ast::ExprKind::Map(entries) => {
            for (_, v) in entries {
                collect_vars_expr(idx, v, scope, out);
            }
        }
        ast::ExprKind::StructInit(_, fields) => {
            for (_, v) in fields {
                collect_vars_expr(idx, v, scope, out);
            }
        }
        ast::ExprKind::Catch(e, _) => {
            collect_vars_expr(idx, e, scope, out);
        }
        ast::ExprKind::FieldAssign(obj, _, val) => {
            collect_vars_expr(idx, obj, scope, out);
            collect_vars_expr(idx, val, scope, out);
        }
        ast::ExprKind::IndexAssign(obj, i, val) => {
            collect_vars_expr(idx, obj, scope, out);
            collect_vars_expr(idx, i, scope, out);
            collect_vars_expr(idx, val, scope, out);
        }
        ast::ExprKind::Html(nodes) => {
            collect_vars_html_nodes(idx, nodes, scope, out);
        }
        _ => {}
    }
}

/// Walk HTML nodes collecting variables from for-in loops and interpolations.
fn collect_vars_html_nodes(
    idx: &LineIndex,
    nodes: &[ast::HtmlNode],
    scope: Range,
    out: &mut Vec<VarDef>,
) {
    for node in nodes {
        match node {
            ast::HtmlNode::Interpolation(expr) => {
                collect_vars_expr(idx, expr, scope, out);
            }
            ast::HtmlNode::Element {
                attrs, children, ..
            } => {
                for attr in attrs {
                    if let ast::HtmlAttr::Dynamic { value, .. } = attr {
                        collect_vars_expr(idx, value, scope, out);
                    }
                }
                collect_vars_html_nodes(idx, children, scope, out);
            }
            ast::HtmlNode::Component {
                attrs, children, ..
            } => {
                for attr in attrs {
                    if let ast::HtmlAttr::Dynamic { value, .. } = attr {
                        collect_vars_expr(idx, value, scope, out);
                    }
                }
                collect_vars_html_nodes(idx, children, scope, out);
            }
            ast::HtmlNode::If { cond, then_, else_ } => {
                collect_vars_expr(idx, cond, scope, out);
                collect_vars_html_nodes(idx, then_, scope, out);
                collect_vars_html_nodes(idx, else_, scope, out);
            }
            ast::HtmlNode::ForIn {
                variable,
                iterable,
                body,
                fallback,
                ..
            } => {
                let for_scope = scope; // scope is the enclosing html block
                // Infer element type from iterable
                let (elem_type, elem_keys) = infer_element_type_and_keys(iterable, out);
                out.push(VarDef {
                    name: variable.clone(),
                    kind: VarKind::ForVar,
                    map_keys: elem_keys,
                    elem_map_keys: vec![],
                    known_fields: vec![],
                    type_hint: elem_type,
                    def_range: idx.span_to_range(iterable.span),
                    scope_range: for_scope,
                });
                collect_vars_expr(idx, iterable, scope, out);
                collect_vars_html_nodes(idx, body, scope, out);
                collect_vars_html_nodes(idx, fallback, scope, out);
            }
            ast::HtmlNode::Text(_) => {}
        }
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

// ─── Map key / element type extraction ──────────────────────────────────────

/// Extract top-level keys from a map literal expression.
fn extract_map_keys(expr: &ast::Expr) -> Vec<String> {
    if let ast::ExprKind::Map(entries) = &expr.kind {
        entries
            .iter()
            .map(|(k, _)| match k {
                ast::MapKey::Ident(s) | ast::MapKey::Str(s) => s.to_string(),
            })
            .collect()
    } else {
        vec![]
    }
}

/// Extract map keys from a nested map literal, following member access + index chains.
fn extract_map_keys_from_expr(expr: &ast::Expr) -> Vec<String> {
    match &expr.kind {
        ast::ExprKind::Map(entries) => entries
            .iter()
            .map(|(k, _)| match k {
                ast::MapKey::Ident(s) | ast::MapKey::Str(s) => s.to_string(),
            })
            .collect(),
        _ => vec![],
    }
}

/// Build rich field info for a map literal. For each field, record its type
/// and, if it's an array-of-maps, the element map keys.
fn extract_known_fields(expr: &ast::Expr) -> Vec<FieldInfo> {
    if let ast::ExprKind::Map(entries) = &expr.kind {
        entries
            .iter()
            .map(|(key, val)| {
                let name = match key {
                    ast::MapKey::Ident(s) | ast::MapKey::Str(s) => s.to_string(),
                };
                let type_hint = infer_expr_type(val);
                let (elem_type, elem_map_keys) = if let ast::ExprKind::List(items) = &val.kind {
                    if let Some(first) = items.first() {
                        (infer_expr_type(first), extract_map_keys_from_expr(first))
                    } else {
                        ("any".into(), vec![])
                    }
                } else {
                    ("any".into(), vec![])
                };
                FieldInfo {
                    name,
                    type_hint,
                    elem_type,
                    elem_map_keys,
                }
            })
            .collect()
    } else {
        vec![]
    }
}

/// If `expr` is a list literal, return the map keys of the first element.
fn extract_elem_map_keys(expr: &ast::Expr) -> Vec<String> {
    if let ast::ExprKind::List(items) = &expr.kind
        && let Some(first) = items.first() {
            return extract_map_keys_from_expr(first);
        }
    vec![]
}

/// Given an iterable expression (like `orders` or `data.users`), try to figure out
/// the element type and map keys of items in the array.
fn infer_element_type_and_keys(iterable: &ast::Expr, vars: &[VarDef]) -> (String, Vec<String>) {
    match &iterable.kind {
        // Direct list literal: `for x in [{ a: 1 }, { b: 2 }]`
        ast::ExprKind::List(items) => {
            if let Some(first) = items.first() {
                let t = infer_expr_type(first);
                let keys = extract_map_keys_from_expr(first);
                return (t, keys);
            }
        }
        // Identifier referencing a previously declared variable: `for order in orders`
        ast::ExprKind::Ident(name) => {
            for var in vars.iter().rev() {
                if var.name == *name {
                    if !var.elem_map_keys.is_empty() {
                        return ("map".into(), var.elem_map_keys.clone());
                    }
                    // Type is array but no element key info — return "any"
                    return ("any".into(), vec![]);
                }
            }
        }
        // Member access: `for user in data.users` — resolve through chain
        ast::ExprKind::Member(obj, field) => {
            if let ast::ExprKind::Ident(root_name) = &obj.kind {
                for var in vars.iter().rev() {
                    if var.name == *root_name {
                        // Find the field value in the var's known_fields
                        if let Some(field_info) = var.known_fields.iter().find(|f| f.name == *field)
                            && field_info.elem_type != "any" {
                                return (
                                    field_info.elem_type.clone(),
                                    field_info.elem_map_keys.clone(),
                                );
                            }
                        break;
                    }
                }
            }
        }
        _ => {}
    }
    ("any".into(), vec![])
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
                "now" | "utc" | "date" | "from_epoch" => "DateTime".into(),
                "stat" => "FileStat".into(),
                other => {
                    // Check builtin enum for return type
                    if let Some(b) = Builtin::from_name(other) {
                        b.return_type().into()
                    } else {
                        "any".into()
                    }
                }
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
        ast::TypeAnnotation::Bytes => "bytes".into(),
        ast::TypeAnnotation::Array(inner) => format!("{}[]", type_ann_str(inner)),
        ast::TypeAnnotation::List => "list".into(),
        ast::TypeAnnotation::Map => "map".into(),
        ast::TypeAnnotation::Any => "any".into(),
        ast::TypeAnnotation::Type(name) | ast::TypeAnnotation::Struct(name) => name.clone(),
        ast::TypeAnnotation::Upload => "upload".into(),
    }
}

// ─── Fetch-block selection completion (#5) ───────────────────
//
// Inside a GraphQL-style fetch selection — `Model.find(id) { █ }` or a nested
// `relation { █ }` — offer the backing model's scalar fields and relations.
// Detection scans the source backward from the cursor: find the innermost
// enclosing `{`, then identify what precedes it. `Model.verb(...)` yields that
// model; a bare `relation`/`relation(...)` resolves the parent selection's model
// (recursively) and then the relation's target type. It only returns a model
// when the pattern truly matches, so it never fires inside code blocks, maps, or
// struct literals.

fn lsp_struct<'a>(prog: &'a ast::Program, name: &str) -> Option<&'a ast::StructDecl> {
    prog.structs.iter().find(|s| s.name == name)
}

fn lsp_is_model(prog: &ast::Program, name: &str) -> bool {
    lsp_struct(prog, name).is_some_and(|s| s.model.is_some())
}

fn relation_target(prog: &ast::Program, model: &str, field: &str) -> Option<String> {
    let mb = lsp_struct(prog, model)?.model.as_ref()?;
    let r = mb.relations.iter().find(|r| r.field == field)?;
    Some(match &r.kind {
        ast::RelationKind::HasMany { target, .. }
        | ast::RelationKind::BelongsTo { target, .. }
        | ast::RelationKind::HasOne { target, .. } => target.clone(),
    })
}

fn skip_ws_back(b: &[u8], mut i: usize) -> usize {
    while i > 0 && b[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    i
}

/// Given `i` just past a `)`, return the index of the matching `(`.
fn match_paren_back(b: &[u8], mut i: usize) -> Option<usize> {
    let mut depth = 0i32;
    while i > 0 {
        i -= 1;
        match b[i] {
            b')' => depth += 1,
            b'(' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Read an identifier ending at `i` (exclusive). Returns (ident, start index).
fn read_ident_back(b: &[u8], i: usize) -> Option<(String, usize)> {
    let mut j = i;
    while j > 0 && (b[j - 1].is_ascii_alphanumeric() || b[j - 1] == b'_') {
        j -= 1;
    }
    if j == i {
        return None;
    }
    Some((String::from_utf8_lossy(&b[j..i]).into_owned(), j))
}

/// The model whose fields apply to the fetch selection enclosing `offset`.
fn fetch_selection_model(src: &str, offset: usize, prog: &ast::Program) -> Option<String> {
    let b = src.as_bytes();
    let mut i = offset.min(b.len());
    let mut depth = 0i32;
    while i > 0 {
        i -= 1;
        match b[i] {
            b'}' => depth += 1,
            b'{' => {
                if depth == 0 {
                    return model_before_brace(src, i, prog);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

fn model_before_brace(src: &str, brace_idx: usize, prog: &ast::Program) -> Option<String> {
    let b = src.as_bytes();
    let mut i = skip_ws_back(b, brace_idx);
    // Optional argument list immediately before the brace.
    if i > 0 && b[i - 1] == b')' {
        i = match_paren_back(b, i)?;
        i = skip_ws_back(b, i);
    }
    let (name, before) = read_ident_back(b, i)?;
    let j = skip_ws_back(b, before);
    if j > 0 && b[j - 1] == b'.' {
        // `Model.verb(...) {` — receiver is the model; verb must read the model.
        let k = skip_ws_back(b, j - 1);
        let (recv, _) = read_ident_back(b, k)?;
        if matches!(name.as_str(), "find" | "all" | "first" | "get") && lsp_is_model(prog, &recv)
        {
            return Some(recv);
        }
        return None;
    }
    // Bare `relation {` / `relation(...) {` — nested: resolve the parent
    // selection's model, then this relation's target type.
    let parent = fetch_selection_model(src, brace_idx, prog)?;
    relation_target(prog, &parent, &name)
}

/// Completion items for a fetch selection on `model`: scalar fields, plus
/// relations (offered with a `{ }` nesting snippet and their target type).
fn fetch_field_completions(prog: &ast::Program, model: &str) -> Vec<CompletionItem> {
    let mut items = Vec::new();
    let Some(s) = lsp_struct(prog, model) else {
        return items;
    };
    for f in &s.fields {
        items.push(CompletionItem {
            label: f.name.clone(),
            kind: Some(CompletionItemKind::FIELD),
            detail: f.type_ann.as_ref().map(|t| format!("{}", t)),
            ..Default::default()
        });
    }
    if let Some(mb) = &s.model {
        for r in &mb.relations {
            let (target, rkind) = match &r.kind {
                ast::RelationKind::HasMany { target, .. } => (target, "has_many"),
                ast::RelationKind::BelongsTo { target, .. } => (target, "belongs_to"),
                ast::RelationKind::HasOne { target, .. } => (target, "has_one"),
            };
            items.push(CompletionItem {
                label: r.field.clone(),
                kind: Some(CompletionItemKind::REFERENCE),
                detail: Some(format!("→ {target} ({rkind})")),
                insert_text: Some(format!("{} {{ $0 }}", r.field)),
                insert_text_format: Some(InsertTextFormat::SNIPPET),
                ..Default::default()
            });
        }
    }
    items
}

/// The innermost bracket (`(` or `{`) enclosing `offset`, with its byte index.
fn enclosing_bracket(src: &str, offset: usize) -> Option<(u8, usize)> {
    let b = src.as_bytes();
    let mut i = offset.min(b.len());
    let (mut paren, mut brace) = (0i32, 0i32);
    while i > 0 {
        i -= 1;
        match b[i] {
            b')' => paren += 1,
            b'}' => brace += 1,
            b'(' => {
                if paren == 0 {
                    return Some((b'(', i));
                }
                paren -= 1;
            }
            b'{' => {
                if brace == 0 {
                    return Some((b'{', i));
                }
                brace -= 1;
            }
            _ => {}
        }
    }
    None
}

/// The model whose fields are valid args inside a `(…)`: `Model.verb(█)` → that
/// model; a relation's `rel(█)` → the relation's target type.
fn model_before_paren(src: &str, paren_idx: usize, prog: &ast::Program) -> Option<String> {
    let b = src.as_bytes();
    let i = skip_ws_back(b, paren_idx);
    let (name, before) = read_ident_back(b, i)?;
    let j = skip_ws_back(b, before);
    if j > 0 && b[j - 1] == b'.' {
        let k = skip_ws_back(b, j - 1);
        let (recv, _) = read_ident_back(b, k)?;
        if matches!(name.as_str(), "find" | "all" | "first" | "get") && lsp_is_model(prog, &recv)
        {
            return Some(recv);
        }
        return None;
    }
    let parent = fetch_selection_model(src, paren_idx, prog)?;
    relation_target(prog, &parent, &name)
}

enum FetchCtx {
    Selection(String),
    Args(String),
}

/// Classify the fetch context at the cursor by the innermost enclosing bracket:
/// a `{` selection set, or a `(` argument list.
fn fetch_context(src: &str, offset: usize, prog: &ast::Program) -> Option<FetchCtx> {
    match enclosing_bracket(src, offset)? {
        (b'{', idx) => model_before_brace(src, idx, prog).map(FetchCtx::Selection),
        (b'(', idx) => model_before_paren(src, idx, prog).map(FetchCtx::Args),
        _ => None,
    }
}

/// Argument completions inside a fetch `(…)`: the universal paging/sort/ttl args
/// plus the model's scalar fields as equality / `IN` filters.
fn fetch_arg_completions(prog: &ast::Program, model: &str) -> Vec<CompletionItem> {
    let mut items = Vec::new();
    let universal: &[(&str, &str, &str)] = &[
        ("sort", "sort: \"$0\"", "order by a column (prefix - for descending)"),
        ("first", "first: $0", "limit the number of rows"),
        ("limit", "limit: $0", "limit the number of rows"),
        ("offset", "offset: $0", "skip rows"),
        ("ttl", "ttl: $0", "per-call cache TTL (e.g. 30s)"),
    ];
    for (i, &(name, snip, detail)) in universal.iter().enumerate() {
        items.push(CompletionItem {
            label: name.into(),
            kind: Some(CompletionItemKind::KEYWORD),
            detail: Some(detail.into()),
            insert_text: Some(snip.into()),
            insert_text_format: Some(InsertTextFormat::SNIPPET),
            sort_text: Some(format!("0_{i}_{name}")),
            ..Default::default()
        });
    }
    if let Some(s) = lsp_struct(prog, model) {
        for f in &s.fields {
            let ty = f.type_ann.as_ref().map(|t| format!("{t}")).unwrap_or_default();
            items.push(CompletionItem {
                label: f.name.clone(),
                kind: Some(CompletionItemKind::FIELD),
                detail: Some(format!("filter by {} {ty}", f.name).trim_end().to_string()),
                insert_text: Some(format!("{}: $0", f.name)),
                insert_text_format: Some(InsertTextFormat::SNIPPET),
                sort_text: Some(format!("1_{}", f.name)),
                ..Default::default()
            });
        }
    }
    items
}

/// Hover markdown for a selected field/relation `word` on `model`: its type (or
/// relation target + kind), plus the model's cache status.
fn fetch_field_hover(prog: &ast::Program, model: &str, word: &str) -> Option<String> {
    let s = lsp_struct(prog, model)?;
    let cache_note = s
        .model
        .as_ref()
        .and_then(|mb| mb.cache.as_ref())
        .map(|cb| match cb.ttl_ms {
            Some(ms) => format!("\n\n*cached · ttl {ms}ms*"),
            None => "\n\n*cached*".to_string(),
        })
        .unwrap_or_default();
    if let Some(f) = s.fields.iter().find(|f| f.name == word) {
        let ty = f
            .type_ann
            .as_ref()
            .map(|t| format!("{t}"))
            .unwrap_or_else(|| "any".into());
        return Some(format!("```ryo\n{model}.{}: {ty}\n```{cache_note}", f.name));
    }
    if let Some(mb) = &s.model
        && let Some(r) = mb.relations.iter().find(|r| r.field == word)
    {
        let (target, kind) = match &r.kind {
            ast::RelationKind::HasMany { target, .. } => (target, "has_many"),
            ast::RelationKind::BelongsTo { target, .. } => (target, "belongs_to"),
            ast::RelationKind::HasOne { target, .. } => (target, "has_one"),
        };
        return Some(format!(
            "```ryo\n{model}.{}: {target}\n```\n*relation · {kind}*{cache_note}",
            r.field
        ));
    }
    None
}

// ─── Fetch-selection validation (E-RCACHE-021, informational) ─
//
// Ryo projection is lenient: a selected field not declared on the model resolves
// to `null`. So an unknown field is surfaced as INFORMATION (a likely typo), not
// an error. Ranges point at the whole fetch expression (`FieldSel` has no span).

fn fetch_base_model(base: &ast::Expr) -> Option<String> {
    if let ast::ExprKind::Call(callee, _) = &base.kind
        && let ast::ExprKind::Member(recv, _) = &callee.kind
        && let ast::ExprKind::Ident(m) = &recv.kind
    {
        return Some(m.clone());
    }
    None
}

fn validate_selection(
    prog: &ast::Program,
    model: &str,
    selection: &[ast::FieldSel],
    range: Range,
    out: &mut Vec<Diagnostic>,
) {
    let Some(s) = lsp_struct(prog, model) else {
        return;
    };
    for fs in selection {
        let is_scalar = s.fields.iter().any(|f| f.name == fs.name);
        let target = relation_target(prog, model, &fs.name);
        match (is_scalar, target) {
            (_, Some(t)) => validate_selection(prog, &t, &fs.selection, range, out),
            (false, None) => out.push(Diagnostic {
                range,
                severity: Some(DiagnosticSeverity::INFORMATION),
                source: Some("ryo".into()),
                message: format!(
                    "E-RCACHE-021: '{}' is not a declared field or relation on {model} (projects null)",
                    fs.name
                ),
                ..Default::default()
            }),
            _ => {}
        }
    }
}

fn vf_expr(idx: &LineIndex, prog: &ast::Program, e: &ast::Expr, out: &mut Vec<Diagnostic>) {
    match &e.kind {
        ast::ExprKind::Fetch { base, selection } => {
            vf_expr(idx, prog, base, out);
            if let Some(model) = fetch_base_model(base)
                && lsp_is_model(prog, &model)
            {
                validate_selection(prog, &model, selection, idx.span_to_range(e.span), out);
            }
        }
        ast::ExprKind::Call(callee, args) => {
            vf_expr(idx, prog, callee, out);
            for a in args {
                vf_expr(idx, prog, a.expr(), out);
            }
        }
        ast::ExprKind::Member(x, _)
        | ast::ExprKind::OptMember(x, _)
        | ast::ExprKind::Unary(_, x)
        | ast::ExprKind::Assign(_, x) => vf_expr(idx, prog, x, out),
        ast::ExprKind::Index(x, y)
        | ast::ExprKind::Binary(x, _, y)
        | ast::ExprKind::Pipe(x, y)
        | ast::ExprKind::Coalesce(x, y) => {
            vf_expr(idx, prog, x, out);
            vf_expr(idx, prog, y, out);
        }
        ast::ExprKind::Lambda(_, body) => vf_expr(idx, prog, body, out),
        ast::ExprKind::Stream(block) => vf_block(idx, prog, block, out),
        _ => {}
    }
}

fn vf_block(idx: &LineIndex, prog: &ast::Program, b: &ast::Block, out: &mut Vec<Diagnostic>) {
    for s in &b.stmts {
        match s {
            ast::Stmt::Let { init, .. } => vf_expr(idx, prog, init, out),
            ast::Stmt::Return { value, .. }
            | ast::Stmt::Emit { value, .. }
            | ast::Stmt::EmitFrom { value, .. }
            | ast::Stmt::Is { cond: value, .. } => vf_expr(idx, prog, value, out),
            ast::Stmt::Expr { expr, .. } => vf_expr(idx, prog, expr, out),
            ast::Stmt::If {
                cond, then_, else_, ..
            } => {
                vf_expr(idx, prog, cond, out);
                vf_block(idx, prog, then_, out);
                if let Some(b) = else_ {
                    vf_block(idx, prog, b, out);
                }
            }
            ast::Stmt::While { cond, body, .. } => {
                vf_expr(idx, prog, cond, out);
                vf_block(idx, prog, body, out);
            }
            ast::Stmt::ForIn { iterable, body, .. } => {
                vf_expr(idx, prog, iterable, out);
                vf_block(idx, prog, body, out);
            }
            _ => {}
        }
    }
}

/// Walk function, method, and route-handler bodies, flagging unknown fields in
/// fetch-block selections.
fn validate_fetches(idx: &LineIndex, prog: &ast::Program, out: &mut Vec<Diagnostic>) {
    for f in &prog.functions {
        vf_block(idx, prog, &f.body, out);
    }
    for m in &prog.methods {
        vf_block(idx, prog, &m.body, out);
    }
    for r in &prog.server.routes {
        vf_block(idx, prog, &r.handler.body, out);
    }
}

// ─── Completion ──────────────────────────────────────────────

fn on_completion(state: &LspState, params: CompletionParams) -> Option<CompletionResponse> {
    let uri = &params.text_document_position.text_document.uri;
    let pos = params.text_document_position.position;
    let analysis = state.analyses.get(uri)?;

    let prefix = analysis.line_index.line_prefix_at(pos)?;

    let mut items = Vec::new();

    // ── Dot completion ──
    if prefix.trim_end().ends_with('.') {
        let chain = extract_dot_chain(prefix);
        // Try chained resolution first (e.g. "user.addresses[0].")
        if chain.contains('.') || chain.contains('[') {
            let chain_items = resolve_chain_completions(&chain, analysis, &pos);
            if !chain_items.is_empty() {
                return Some(CompletionResponse::Array(chain_items));
            }
        }
        // Fall back to simple root-based resolution
        let root = extract_dot_root(prefix);
        items.extend(dot_completions(&root, analysis, &pos));
        // Always return here in dot context — never fall through to globals
        return Some(CompletionResponse::Array(items));
    }

    // ── Inside a GraphQL fetch block → selection fields, or relation args ──
    if let Some(prog) = &analysis.program {
        let offset = analysis.line_index.position_to_offset(pos);
        match fetch_context(&analysis.source, offset, prog) {
            Some(FetchCtx::Selection(model)) => {
                let fitems = fetch_field_completions(prog, &model);
                if !fitems.is_empty() {
                    return Some(CompletionResponse::Array(fitems));
                }
            }
            Some(FetchCtx::Args(model)) => {
                return Some(CompletionResponse::Array(fetch_arg_completions(prog, &model)));
            }
            None => {}
        }
    }

    // ── Pipeline: after `|>` → prioritize pipeline-compatible functions ──
    if prefix.trim_end().ends_with("|>") || prefix.trim_end().ends_with("|> ") {
        let pipeline_fns: &[(&str, &str, &str)] = &[
            ("take", "take(n)", "Take first n items → [T]"),
            ("map", "map(fn)", "Transform each element → [T]"),
            ("filter", "filter(fn)", "Keep matching elements → [T]"),
            ("async", "async(fn, limit?)", "Concurrent transform → [T]"),
            ("collect", "collect()", "Materialize stream → [T]"),
            ("each", "each(fn)", "Side-effect per element → null"),
            ("reduce", "reduce(init, fn)", "Fold into value → T"),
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
        for m in discover_stdlib_modules() {
            items.push(CompletionItem {
                label: m,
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
    for (name, sig) in builtin_completions() {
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

/// Extract the full dot-chain expression before the trailing dot.
/// E.g. "  user." → "user", "  user.addresses[0]." → "user.addresses[0]"
fn extract_dot_chain(prefix: &str) -> String {
    let trimmed = prefix.trim_end().strip_suffix('.').unwrap_or(prefix);
    // Walk backwards allowing alphanumeric, _, ., [, ], and digits for indexing
    let bytes = trimmed.as_bytes();
    let mut i = bytes.len();
    let mut bracket_depth = 0i32;
    while i > 0 {
        let ch = bytes[i - 1] as char;
        if ch == ']' {
            bracket_depth += 1;
            i -= 1;
        } else if ch == '[' {
            bracket_depth -= 1;
            i -= 1;
        } else if bracket_depth > 0 {
            // Inside brackets, allow anything
            i -= 1;
        } else if ch.is_alphanumeric() || ch == '_' || ch == '.' {
            i -= 1;
        } else {
            break;
        }
    }
    trimmed[i..].to_string()
}

fn extract_dot_root(prefix: &str) -> String {
    let chain = extract_dot_chain(prefix);
    // For simple resolution, just return the first segment
    if let Some(dot_pos) = chain.find('.') {
        chain[..dot_pos].to_string()
    } else {
        chain
    }
}

fn dot_completions(root: &str, analysis: &Analysis, pos: &Position) -> Vec<CompletionItem> {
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
        if let ast::ImportKind::Module(alias) = &imp.kind
            && alias == root {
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

    // ── 5c. Store access (Counter., TodoStore., etc.) ──
    for store in &prog.stores {
        if store.name == root {
            for q in &store.queries {
                let params: Vec<_> = q.params.iter().map(|p| p.name.as_str()).collect();
                items.push(CompletionItem {
                    label: q.name.clone(),
                    kind: Some(CompletionItemKind::METHOD),
                    detail: Some(format!("query({})", params.join(", "))),
                    insert_text: Some(if params.is_empty() {
                        format!("{}()", q.name)
                    } else {
                        format!("{}(${{1}})", q.name)
                    }),
                    insert_text_format: Some(InsertTextFormat::SNIPPET),
                    ..Default::default()
                });
            }
            for a in &store.actions {
                let params: Vec<_> = a.params.iter().map(|p| p.name.as_str()).collect();
                items.push(CompletionItem {
                    label: a.name.clone(),
                    kind: Some(CompletionItemKind::METHOD),
                    detail: Some(format!("action({})", params.join(", "))),
                    insert_text: Some(if params.is_empty() {
                        format!("{}()", a.name)
                    } else {
                        format!("{}(${{1}})", a.name)
                    }),
                    insert_text_format: Some(InsertTextFormat::SNIPPET),
                    ..Default::default()
                });
            }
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
        "map" => {
            // Add map keys from the variable's known map_keys
            for var in analysis.vars.iter().rev() {
                if var.name == root && position_in_range(pos, &var.scope_range) {
                    for (i, key) in var.map_keys.iter().enumerate() {
                        // Look up the field's type from known_fields if available
                        let detail = var
                            .known_fields
                            .iter()
                            .find(|f| f.name == *key)
                            .map(|f| f.type_hint.clone())
                            .unwrap_or_else(|| "any".into());
                        items.push(CompletionItem {
                            label: key.clone(),
                            kind: Some(CompletionItemKind::FIELD),
                            detail: Some(detail),
                            sort_text: Some(format!("0_{:04}", i)),
                            ..Default::default()
                        });
                    }
                    break;
                }
            }
            add_map_methods(&mut items);
        }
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
            // If type is "any" or no match, check if the var has map_keys (e.g. from for-in)
            if !found {
                let mut has_keys = false;
                for var in analysis.vars.iter().rev() {
                    if var.name == root && position_in_range(pos, &var.scope_range) {
                        if !var.map_keys.is_empty() {
                            for (i, key) in var.map_keys.iter().enumerate() {
                                items.push(CompletionItem {
                                    label: key.clone(),
                                    kind: Some(CompletionItemKind::FIELD),
                                    detail: Some("field".into()),
                                    sort_text: Some(format!("0_{:04}", i)),
                                    ..Default::default()
                                });
                            }
                            add_map_methods(&mut items);
                            has_keys = true;
                        }
                        break;
                    }
                }
                if !has_keys {
                    add_all_common_methods(&mut items);
                }
            }
        }
    }

    items
}

/// Resolve completions for a chained expression like "user.addresses[0]."
/// Walks the chain segment by segment, resolving types at each step.
fn resolve_chain_completions(
    chain: &str,
    analysis: &Analysis,
    pos: &Position,
) -> Vec<CompletionItem> {
    let mut items = Vec::new();

    // Parse chain into segments: "user.addresses[0]" → ["user", "addresses", "[0]"]
    let mut segments: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut chars = chain.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '.' => {
                if !current.is_empty() {
                    segments.push(std::mem::take(&mut current));
                }
            }
            '[' => {
                if !current.is_empty() {
                    segments.push(std::mem::take(&mut current));
                }
                // Consume until ']'
                let mut idx = String::from("[");
                for c in chars.by_ref() {
                    idx.push(c);
                    if c == ']' {
                        break;
                    }
                }
                segments.push(idx);
            }
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        segments.push(current);
    }

    if segments.is_empty() {
        return items;
    }

    // Find the root variable
    let root = &segments[0];
    let var = analysis
        .vars
        .iter()
        .rev()
        .find(|v| v.name == *root && position_in_range(pos, &v.scope_range));
    let var = match var {
        Some(v) => v,
        None => return items,
    };

    // Walk through the remaining segments, resolving step by step
    let mut current_map_keys: &[String] = &var.map_keys;
    let mut current_fields: &[FieldInfo] = &var.known_fields;
    let mut current_type = var.type_hint.as_str();
    let mut current_elem_keys: &[String] = &var.elem_map_keys;

    // Temporary owned storage for field navigation
    let mut owned_map_keys: Vec<String>;
    let mut owned_fields: Vec<FieldInfo>;
    let mut owned_elem_keys: Vec<String>;
    let mut owned_type: String;

    for seg in &segments[1..] {
        if seg.starts_with('[') {
            // Array indexing: resolve to element type
            if current_type == "array" || current_type == "list" {
                // After indexing, element type from elem_map_keys
                if !current_elem_keys.is_empty() {
                    owned_map_keys = current_elem_keys.to_vec();
                    current_map_keys = &owned_map_keys;
                    owned_fields = vec![];
                    current_fields = &owned_fields;
                    owned_elem_keys = vec![];
                    current_elem_keys = &owned_elem_keys;
                    owned_type = "map".to_string();
                    current_type = &owned_type;
                } else {
                    return items; // Can't infer element type
                }
            } else {
                return items; // Not an array
            }
        } else {
            // Field access: look up field in current_fields
            if let Some(field) = current_fields.iter().find(|f| f.name == *seg) {
                owned_type = field.type_hint.clone();
                current_type = &owned_type;
                owned_elem_keys = field.elem_map_keys.clone();
                current_elem_keys = &owned_elem_keys;
                owned_fields = vec![];
                current_fields = &owned_fields;
                owned_map_keys = vec![];
                current_map_keys = &owned_map_keys;
            } else if let Some(idx) = current_map_keys.iter().position(|k| k == seg) {
                // We know the key exists but don't have rich field info
                // Still need to find the field info from known_fields
                let _ = idx;
                return items; // Can't resolve further without field info
            } else {
                return items; // Unknown field
            }
        }
    }

    // Generate completions based on final resolved type
    match current_type {
        "map" => {
            for (i, key) in current_map_keys.iter().enumerate() {
                items.push(CompletionItem {
                    label: key.clone(),
                    kind: Some(CompletionItemKind::FIELD),
                    detail: Some("field".into()),
                    sort_text: Some(format!("0_{:04}", i)),
                    ..Default::default()
                });
            }
            add_map_methods(&mut items);
        }
        "string" | "str" => add_string_methods(&mut items),
        "array" | "list" => add_array_methods(&mut items),
        "int" | "float" | "number" | "num" => add_number_methods(&mut items),
        _ => {
            // If we have map keys despite unknown type, show them
            if !current_map_keys.is_empty() {
                for (i, key) in current_map_keys.iter().enumerate() {
                    items.push(CompletionItem {
                        label: key.clone(),
                        kind: Some(CompletionItemKind::FIELD),
                        detail: Some("field".into()),
                        sort_text: Some(format!("0_{:04}", i)),
                        ..Default::default()
                    });
                }
                add_map_methods(&mut items);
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
    for m in StrMethod::ALL {
        items.push(CompletionItem {
            label: m.name().into(),
            kind: Some(CompletionItemKind::METHOD),
            detail: Some(m.doc().into()),
            ..Default::default()
        });
    }
}

fn add_array_methods(items: &mut Vec<CompletionItem>) {
    for m in ListMethod::ALL {
        items.push(CompletionItem {
            label: m.name().into(),
            kind: Some(CompletionItemKind::METHOD),
            detail: Some(m.doc().into()),
            ..Default::default()
        });
    }
    // Pipeline builtins available on arrays
    for &(name, doc) in &[
        ("map", "Transform each → [T]"),
        ("filter", "Keep matching → [T]"),
        ("async", "Concurrent transform → [T]"),
        ("reduce", "Fold → value"),
        ("find", "First match → T | null"),
        ("sort", "Sort → [T]"),
        ("each", "Side-effect per item → null"),
        ("count", "Count elements → number"),
        ("sum", "Sum numbers → number"),
        ("take", "First n items → [T]"),
        ("collect", "Materialize stream → [T]"),
        ("unique", "Deduplicate → [T]"),
        ("group_by", "Group by fn → map"),
        ("zip", "Zip with other array → [[a, b]]"),
        ("flat_map", "Map then flatten → [T]"),
    ] {
        items.push(CompletionItem {
            label: name.into(),
            kind: Some(CompletionItemKind::METHOD),
            detail: Some(doc.into()),
            ..Default::default()
        });
    }
}

fn add_map_methods(items: &mut Vec<CompletionItem>) {
    for m in MapMethod::ALL {
        items.push(CompletionItem {
            label: m.name().into(),
            kind: Some(CompletionItemKind::METHOD),
            detail: Some(m.doc().into()),
            ..Default::default()
        });
    }
}

fn add_number_methods(items: &mut Vec<CompletionItem>) {
    for m in NumberMethod::ALL {
        items.push(CompletionItem {
            label: m.name().into(),
            kind: Some(CompletionItemKind::METHOD),
            detail: Some(m.doc().into()),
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
    {
        let &(f, d) = &("connected", "bool");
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
    let mut seen = std::collections::HashSet::new();
    let mut add = |name: &'static str, doc: &'static str| {
        if seen.insert(name) {
            items.push(CompletionItem {
                label: name.into(),
                kind: Some(CompletionItemKind::METHOD),
                detail: Some(doc.into()),
                ..Default::default()
            });
        }
    };

    // All value methods from enums (single source of truth)
    for m in StrMethod::ALL {
        add(m.name(), m.doc());
    }
    for m in ListMethod::ALL {
        add(m.name(), m.doc());
    }
    for m in MapMethod::ALL {
        add(m.name(), m.doc());
    }
    for m in NumberMethod::ALL {
        add(m.name(), m.doc());
    }

    // Pipeline builtins + domain methods (not in value enums)
    let extras: &[(&str, &str)] = &[
        ("map", "Transform each → [T]"),
        ("filter", "Keep matching → [T]"),
        ("async", "Concurrent transform → [T]"),
        ("reduce", "Fold → value"),
        ("find", "First match → T | null"),
        ("each", "Side-effect per item"),
        ("count", "Count elements → number"),
        ("sum", "Sum numbers → number"),
        ("take", "First n items"),
        ("collect", "Materialize stream → [T]"),
        ("sort", "Sort"),
        ("to_json", "Serialize to JSON → string"),
        ("to_string", "Convert to string → string"),
        ("save", "INSERT or UPDATE record"),
        ("reload", "Re-read from database"),
        ("delete", "Delete record"),
        ("send", "Send data"),
        ("close", "Close connection"),
        ("fetch", "HTTP request → Response"),
    ];
    for &(name, doc) in extras {
        add(name, doc);
    }
}

/// Return known exported function names for a standard library module path.
/// Dynamically extract top-level function/constant names from a stdlib `.ryo` file.
/// Falls back to a hardcoded table if the file cannot be read or parsed.
fn stdlib_exports(path: &str) -> Vec<String> {
    if let Some(root) = find_stdlib_root_lsp() {
        let module_name = path.strip_prefix("std/").unwrap_or(path);
        let mut target = root.join(module_name);
        if target.extension().is_none() {
            target.set_extension("ryo");
        }
        if let Ok(src) = std::fs::read_to_string(&target) {
            return extract_ryo_exports(&src);
        }
    }
    // Fallback: hardcoded table for when stdlib is not on disk
    stdlib_exports_fallback(path)
}

/// Extract top-level `fn name(` declarations from a `.ryo` source string.
/// Skips method declarations (those starting with `fn (self: ...)`).
fn extract_ryo_exports(src: &str) -> Vec<String> {
    let mut exports = Vec::new();
    for line in src.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("fn ") {
            let rest = rest.trim_start();
            // Skip methods: `fn (self: Type) ...`
            if rest.starts_with('(') {
                continue;
            }
            // Extract function name: everything up to '('
            if let Some(paren) = rest.find('(') {
                let name = rest[..paren].trim();
                if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    exports.push(name.to_string());
                }
            }
        } else if let Some(rest) = trimmed.strip_prefix("let ") {
            // Top-level constants: `let NAME = ...`
            if let Some(eq) = rest.find('=') {
                let name = rest[..eq].trim();
                if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    exports.push(name.to_string());
                }
            }
        }
    }
    exports
}

/// Locate the stdlib root directory (same logic as the loader).
fn find_stdlib_root_lsp() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;

    if let Ok(path) = std::env::var("RYO_STDLIB") {
        let p = PathBuf::from(path);
        if p.is_dir() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let dir = exe
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join("std");
        if dir.is_dir() {
            return Some(dir);
        }
    }
    let cwd_std = PathBuf::from("std");
    if cwd_std.is_dir() {
        return Some(cwd_std);
    }
    None
}

/// Discover available stdlib module paths by walking the stdlib directory.
fn discover_stdlib_modules() -> Vec<String> {
    let root = match find_stdlib_root_lsp() {
        Some(r) => r,
        None => return stdlib_modules_fallback(),
    };
    let mut modules = Vec::new();
    collect_ryo_modules(&root, &root, &mut modules);
    modules.sort();
    modules
}

fn collect_ryo_modules(base: &std::path::Path, dir: &std::path::Path, out: &mut Vec<String>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_ryo_modules(base, &path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("ryo")
            && let Ok(rel) = path.strip_prefix(base) {
                let module_path = format!(
                    "std/{}",
                    rel.with_extension("").to_string_lossy().replace('\\', "/")
                );
                out.push(module_path);
            }
    }
}

fn stdlib_modules_fallback() -> Vec<String> {
    vec![
        "std/db/sqlite",
        "std/db/postgres",
        "std/math",
        "std/time",
        "std/file",
        "std/csv",
        "std/net/tcp",
        "std/orm",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

fn stdlib_exports_fallback(path: &str) -> Vec<String> {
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
        "std/csv" => vec![
            "options",
            "dialect",
            "comma",
            "semicolon",
            "tsv",
            "with_headers",
            "without_headers",
            "schema",
            "column",
            "str_col",
            "bytes_col",
            "int_col",
            "float_col",
            "bool_col",
            "parser",
            "file",
            "parse",
            "parse_text",
            "rows",
            "row_objects",
            "rows_stream",
            "stream_text",
            "record_ranges",
            "split_record",
            "split_fields",
            "split_quoted_fields",
            "cast_field",
            "parse_error",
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
    let analysis = state.analyses.get(uri)?;

    let word = analysis.line_index.word_at(pos)?;

    // Fetch-block selection: hovering a selected field/relation shows its type
    // (or relation target) and the backing model's cache status.
    if let Some(prog) = &analysis.program {
        let offset = analysis.line_index.position_to_offset(pos);
        if let Some(FetchCtx::Selection(model)) = fetch_context(&analysis.source, offset, prog)
            && let Some(md) = fetch_field_hover(prog, &model, &word)
        {
            return Some(Hover {
                contents: HoverContents::Markup(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: md,
                }),
                range: None,
            });
        }
    }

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
    let analysis = state.analyses.get(uri)?;

    let word = analysis.line_index.word_at(pos)?;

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
    //    Resolve receiver type first, then look up field in that type only.
    if let Some(prog) = &analysis.program {
        // Try to determine the receiver type from the line context
        let prefix = analysis.line_index.line_prefix_at(pos).unwrap_or("");
        let receiver_type = resolve_field_receiver_type(prefix, analysis, prog, &pos);

        if let Some(ref rtype) = receiver_type {
            // Look for field in the resolved receiver type only
            for ty in &prog.types {
                if ty.name == *rtype {
                    for f in &ty.fields {
                        if f.name == word {
                            return Some(GotoDefinitionResponse::Scalar(Location::new(
                                uri.clone(),
                                analysis.line_index.span_to_range(ty.span),
                            )));
                        }
                    }
                }
            }
            for st in &prog.structs {
                if st.name == *rtype {
                    for f in &st.fields {
                        if f.name == word {
                            return Some(GotoDefinitionResponse::Scalar(Location::new(
                                uri.clone(),
                                analysis.line_index.span_to_range(st.span),
                            )));
                        }
                    }
                }
            }
            // Check methods on the receiver type
            for m in &prog.methods {
                if m.receiver_type == *rtype && m.name == word {
                    return Some(GotoDefinitionResponse::Scalar(Location::new(
                        uri.clone(),
                        analysis.line_index.span_to_range(m.span),
                    )));
                }
            }
        }

        // Fallback: check all struct/type fields (for unresolved receivers)
        for ty in &prog.types {
            for f in &ty.fields {
                if f.name == word {
                    return Some(GotoDefinitionResponse::Scalar(Location::new(
                        uri.clone(),
                        analysis.line_index.span_to_range(ty.span),
                    )));
                }
            }
        }
        for st in &prog.structs {
            for f in &st.fields {
                if f.name == word {
                    return Some(GotoDefinitionResponse::Scalar(Location::new(
                        uri.clone(),
                        analysis.line_index.span_to_range(st.span),
                    )));
                }
            }
        }

        // Check store queries and actions
        for store in &prog.stores {
            for q in &store.queries {
                if q.name == word {
                    return Some(GotoDefinitionResponse::Scalar(Location::new(
                        uri.clone(),
                        analysis.line_index.span_to_range(q.span),
                    )));
                }
            }
            for a in &store.actions {
                if a.name == word {
                    return Some(GotoDefinitionResponse::Scalar(Location::new(
                        uri.clone(),
                        analysis.line_index.span_to_range(a.span),
                    )));
                }
            }
            // Store name itself
            if store.name == word {
                return Some(GotoDefinitionResponse::Scalar(Location::new(
                    uri.clone(),
                    analysis.line_index.span_to_range(store.span),
                )));
            }
        }

        // Check middleware declarations
        for mw in &prog.middleware_decls {
            if mw.name == word {
                return Some(GotoDefinitionResponse::Scalar(Location::new(
                    uri.clone(),
                    analysis.line_index.span_to_range(mw.span),
                )));
            }
        }

        // Check provider declarations
        for prov in &prog.providers {
            if prov.name == word {
                return Some(GotoDefinitionResponse::Scalar(Location::new(
                    uri.clone(),
                    analysis.line_index.span_to_range(prov.span),
                )));
            }
        }
    }

    None
}

/// Resolve the type of the receiver in a "receiver.field" expression
/// by looking at the text before the cursor word.
fn resolve_field_receiver_type(
    prefix: &str,
    analysis: &Analysis,
    prog: &ast::Program,
    pos: &Position,
) -> Option<String> {
    // Extract "foo." from prefix to get receiver name
    let trimmed = prefix.trim_end();
    // Find the last '.' before the field name
    let dot_idx = trimmed.rfind('.')?;
    let before_dot = trimmed[..dot_idx].trim_end();
    // Extract the receiver identifier
    let recv_start = before_dot
        .rfind(|c: char| !c.is_alphanumeric() && c != '_')
        .map(|i| i + 1)
        .unwrap_or(0);
    let recv_name = &before_dot[recv_start..];
    if recv_name.is_empty() {
        return None;
    }

    let type_hint = resolve_dot_type(recv_name, analysis, prog, pos);
    if type_hint != "any" {
        Some(type_hint)
    } else {
        None
    }
}

// ─── References ──────────────────────────────────────────────

fn on_references(state: &LspState, params: ReferenceParams) -> Option<Vec<Location>> {
    let uri = &params.text_document_position.text_document.uri;
    let pos = params.text_document_position.position;
    let src = state.docs.get(uri)?;
    let analysis = state.analyses.get(uri)?;

    let word = analysis.line_index.word_at(pos)?;

    // Determine whether this is a scoped variable or a top-level symbol.
    let is_var = analysis
        .vars
        .iter()
        .any(|v| v.name == word && position_in_range(&pos, &v.scope_range));

    if is_var {
        // For scoped variables, find the narrowest scope that contains the cursor
        // and collect references only within that scope via AST-aware token scan.
        let scope_range = analysis
            .vars
            .iter()
            .rev()
            .find(|v| v.name == word && position_in_range(&pos, &v.scope_range))
            .map(|v| v.scope_range)?;

        return Some(collect_word_refs_in_range(src, &word, &scope_range, uri));
    }

    // For top-level symbols (functions, types, structs, routes, etc.), scan the
    // entire document but skip occurrences inside string literals and comments.
    Some(collect_word_refs_in_range_skip_strings(src, &word, uri))
}

/// Collect all word-boundary matches of `word` within `range`, skipping string/comment occurrences.
fn collect_word_refs_in_range(src: &str, word: &str, range: &Range, uri: &Uri) -> Vec<Location> {
    let lines: Vec<&str> = src.lines().collect();
    let mut refs = Vec::new();

    let start_line = range.start.line as usize;
    let end_line = (range.end.line as usize).min(lines.len().saturating_sub(1));

    for i in start_line..=end_line {
        let line = lines[i];
        collect_word_in_line(line, word, i as u32, uri, &mut refs);
    }
    refs
}

/// Collect all word-boundary matches of `word` across the entire document,
/// skipping occurrences inside string literals and single-line comments.
fn collect_word_refs_in_range_skip_strings(src: &str, word: &str, uri: &Uri) -> Vec<Location> {
    let lines: Vec<&str> = src.lines().collect();
    let mut refs = Vec::new();

    for (i, line) in lines.iter().enumerate() {
        // Strip single-line comments
        let effective = if let Some(comment_idx) = find_comment_start(line) {
            &line[..comment_idx]
        } else {
            line
        };
        collect_word_in_line(effective, word, i as u32, uri, &mut refs);
    }
    refs
}

/// Find the start of a `//` comment that is not inside a string literal.
fn find_comment_start(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut in_str = false;
    let mut in_dbl = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && (in_str || in_dbl) {
            i += 2; // skip escaped char
            continue;
        }
        if b == b'\'' && !in_dbl {
            in_str = !in_str;
        } else if b == b'"' && !in_str {
            in_dbl = !in_dbl;
        } else if b == b'/' && !in_str && !in_dbl && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn collect_word_in_line(line: &str, word: &str, line_no: u32, uri: &Uri, refs: &mut Vec<Location>) {
    let mut start = 0;
    while let Some(idx) = line[start..].find(word) {
        let abs = start + idx;
        let before_ok = abs == 0
            || !line.as_bytes()[abs - 1].is_ascii_alphanumeric()
                && line.as_bytes()[abs - 1] != b'_';
        let after_pos = abs + word.len();
        let after_ok = after_pos >= line.len()
            || (!line.as_bytes()[after_pos].is_ascii_alphanumeric()
                && line.as_bytes()[after_pos] != b'_');
        if before_ok && after_ok {
            refs.push(Location::new(
                uri.clone(),
                Range::new(
                    Position::new(line_no, abs as u32),
                    Position::new(line_no, (abs + word.len()) as u32),
                ),
            ));
        }
        start = abs + word.len();
    }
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
    let uri = &params.text_document.uri;
    let src = state.docs.get(uri)?;
    let formatted = fmt::format_source(src);
    // Use LineIndex for correct UTF-16 column at end-of-document
    let end_pos = if let Some(a) = state.analyses.get(uri) {
        a.line_index.offset_to_position(src.len())
    } else {
        offset_to_position(src, src.len())
    };

    Some(vec![TextEdit {
        range: Range::new(Position::new(0, 0), end_pos),
        new_text: formatted,
    }])
}

// ─── Signature Help ──────────────────────────────────────────

fn on_signature_help(state: &LspState, params: SignatureHelpParams) -> Option<SignatureHelp> {
    let uri = &params.text_document_position_params.text_document.uri;
    let pos = params.text_document_position_params.position;
    let src = state.docs.get(uri)?;
    let analysis = state.analyses.get(uri)?;

    // For multiline support, gather text from the current line back to the
    // innermost open paren. We use a simple backward scan.
    let offset = analysis.line_index.position_to_offset(pos);
    let before = &src[..offset.min(src.len())];

    // Walk backward to find the matching open paren, respecting nesting
    let (fn_name, active) = find_enclosing_call(before)?;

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

        // Check store queries and actions
        for store in &prog.stores {
            for q in &store.queries {
                if q.name == fn_name {
                    return Some(make_sig_help(
                        &format!("{}.{}", store.name, q.name),
                        &q.params,
                        active,
                    ));
                }
            }
            for a in &store.actions {
                if a.name == fn_name {
                    return Some(make_sig_help(
                        &format!("{}.{}", store.name, a.name),
                        &a.params,
                        active,
                    ));
                }
            }
        }
    }

    // Check builtins
    if let Some((sig_label, param_names)) = builtin_signature(&fn_name) {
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
                documentation: builtin_doc(&fn_name).map(|d| {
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

/// Walk backward from cursor to find the enclosing function call and active parameter index.
/// Returns (function_name, active_param_index).
fn find_enclosing_call(before: &str) -> Option<(String, u32)> {
    let bytes = before.as_bytes();
    let mut depth = 0i32;
    let mut commas = 0u32;
    let mut i = bytes.len();

    while i > 0 {
        i -= 1;
        let b = bytes[i];
        match b {
            b')' | b']' => depth += 1,
            b'(' => {
                if depth == 0 {
                    // Found the enclosing open paren
                    let before_paren = &before[..i];
                    let trimmed = before_paren.trim_end();
                    let fn_start = trimmed
                        .rfind(|c: char| !c.is_alphanumeric() && c != '_' && c != '.')
                        .map(|p| p + 1)
                        .unwrap_or(0);
                    let mut fn_name = &trimmed[fn_start..];
                    // If it's a method call like "store.method", take just the method name
                    if let Some(dot_idx) = fn_name.rfind('.') {
                        fn_name = &fn_name[dot_idx + 1..];
                    }
                    if fn_name.is_empty() {
                        return None;
                    }
                    return Some((fn_name.to_string(), commas));
                }
                depth -= 1;
            }
            b'[' => {
                if depth > 0 {
                    depth -= 1;
                }
            }
            b',' if depth == 0 => commas += 1,
            _ => {}
        }
    }
    None
}

fn make_sig_help(name: &str, params: &[ast::Param], active: u32) -> SignatureHelp {
    let param_infos: Vec<_> = params
        .iter()
        .map(|p| ParameterInformation {
            label: ParameterLabel::Simple(p.name.clone()),
            documentation: None,
        })
        .collect();
    let label = format!(
        "{}({})",
        name,
        params
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    SignatureHelp {
        signatures: vec![SignatureInformation {
            label,
            documentation: None,
            parameters: Some(param_infos),
            active_parameter: Some(active),
        }],
        active_signature: Some(0),
        active_parameter: Some(active),
    }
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
            if let Some(start) = comment_start
                && i - start > 1 {
                    ranges.push(FoldingRange {
                        start_line: start,
                        start_character: None,
                        end_line: i - 1,
                        end_character: None,
                        kind: Some(FoldingRangeKind::Comment),
                        collapsed_text: None,
                    });
                }
            comment_start = None;
        }

        // Track braces but skip those inside string literals and comments
        let mut in_str = false;
        let mut in_dbl = false;
        let bytes = line.as_bytes();
        let mut j = 0;
        while j < bytes.len() {
            let b = bytes[j];
            if b == b'\\' && (in_str || in_dbl) {
                j += 2; // skip escaped char
                continue;
            }
            if b == b'/' && !in_str && !in_dbl && j + 1 < bytes.len() && bytes[j + 1] == b'/' {
                break; // rest of line is a comment
            }
            if b == b'\'' && !in_dbl {
                in_str = !in_str;
            } else if b == b'"' && !in_str {
                in_dbl = !in_dbl;
            } else if !in_str && !in_dbl {
                if b == b'{' {
                    stack.push(i);
                } else if b == b'}'
                    && let Some(start) = stack.pop()
                        && i > start {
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
            j += 1;
        }
    }

    Some(ranges)
}

// ─── Rename ──────────────────────────────────────────────────

fn on_prepare_rename(
    state: &LspState,
    params: TextDocumentPositionParams,
) -> Option<PrepareRenameResponse> {
    let analysis = state.analyses.get(&params.text_document.uri)?;
    let word = analysis.line_index.word_at(params.position)?;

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

    let (start, end) = analysis.line_index.word_range_at(params.position)?;
    Some(PrepareRenameResponse::Range(Range::new(start, end)))
}

fn on_rename(state: &LspState, params: RenameParams) -> Option<WorkspaceEdit> {
    let uri = &params.text_document_position.text_document.uri;
    let pos = params.text_document_position.position;
    let analysis = state.analyses.get(uri)?;

    let _word = analysis.line_index.word_at(pos)?;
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

// ─── Document Highlight ──────────────────────────────────────

fn on_document_highlight(
    state: &LspState,
    params: TextDocumentPositionParams,
) -> Option<Vec<DocumentHighlight>> {
    let uri = &params.text_document.uri;
    let pos = params.position;
    let src = state.docs.get(uri)?;
    let analysis = state.analyses.get(uri)?;

    let word = analysis.line_index.word_at(pos)?;

    // Determine scope: if it's a scoped variable, highlight only within scope
    let scope_range = analysis
        .vars
        .iter()
        .rev()
        .find(|v| v.name == word && position_in_range(&pos, &v.scope_range))
        .map(|v| v.scope_range);

    let locs = if let Some(ref scope) = scope_range {
        collect_word_refs_in_range(src, &word, scope, uri)
    } else {
        collect_word_refs_in_range_skip_strings(src, &word, uri)
    };

    let highlights: Vec<DocumentHighlight> = locs
        .into_iter()
        .map(|loc| {
            // Mark the definition site as Write, others as Read
            let is_def = analysis
                .vars
                .iter()
                .any(|v| v.name == word && v.def_range == loc.range);
            DocumentHighlight {
                range: loc.range,
                kind: Some(if is_def {
                    DocumentHighlightKind::WRITE
                } else {
                    DocumentHighlightKind::READ
                }),
            }
        })
        .collect();

    if highlights.is_empty() {
        None
    } else {
        Some(highlights)
    }
}

// ─── Semantic Tokens ─────────────────────────────────────────

const SEMANTIC_TOKEN_TYPES: &[SemanticTokenType] = &[
    SemanticTokenType::KEYWORD,     // 0
    SemanticTokenType::FUNCTION,    // 1
    SemanticTokenType::VARIABLE,    // 2
    SemanticTokenType::STRING,      // 3
    SemanticTokenType::NUMBER,      // 4
    SemanticTokenType::COMMENT,     // 5
    SemanticTokenType::STRUCT,      // 6
    SemanticTokenType::PARAMETER,   // 7
    SemanticTokenType::PROPERTY,    // 8
    SemanticTokenType::OPERATOR,    // 9
    SemanticTokenType::NAMESPACE,   // 10
    SemanticTokenType::ENUM_MEMBER, // 11 — used for routes/HTTP methods
    SemanticTokenType::DECORATOR,   // 12 — used for store/middleware/provider
    SemanticTokenType::TYPE,        // 13
];

const SEMANTIC_TOKEN_MODIFIERS: &[SemanticTokenModifier] = &[
    SemanticTokenModifier::DECLARATION,     // 0
    SemanticTokenModifier::DEFINITION,      // 1
    SemanticTokenModifier::READONLY,        // 2
    SemanticTokenModifier::STATIC,          // 3
    SemanticTokenModifier::DEFAULT_LIBRARY, // 4
];

fn semantic_token_type_index(ty: &SemanticTokenType) -> u32 {
    SEMANTIC_TOKEN_TYPES
        .iter()
        .position(|t| t == ty)
        .unwrap_or(0) as u32
}

/// Push a single-line semantic token, advancing the delta cursor in place.
#[allow(clippy::too_many_arguments)]
fn push_semantic_token(
    data: &mut Vec<SemanticToken>,
    prev_line: &mut u32,
    prev_start: &mut u32,
    line: u32,
    character: u32,
    length: u32,
    token_type: u32,
    token_modifiers_bitset: u32,
) {
    let delta_line = line - *prev_line;
    let delta_start = if delta_line == 0 {
        character - *prev_start
    } else {
        character
    };
    data.push(SemanticToken {
        delta_line,
        delta_start,
        length,
        token_type,
        token_modifiers_bitset,
    });
    *prev_line = line;
    *prev_start = character;
}

fn on_semantic_tokens_full(
    state: &LspState,
    params: SemanticTokensParams,
) -> Option<SemanticTokensResult> {
    let uri = &params.text_document.uri;
    let src = state.docs.get(uri)?;
    let line_idx = state.analyses.get(uri).map(|a| &a.line_index);

    // Lex the source to produce tokens
    let tokens = match lexer::lex(src, 0) {
        Ok(t) => t,
        Err(_) => return None,
    };

    let mut data: Vec<SemanticToken> = Vec::new();
    let mut prev_line = 0u32;
    let mut prev_start = 0u32;

    for tok in &tokens {
        let (token_type, modifiers) = match &tok.kind {
            // Keywords
            TokenKind::KwServer
            | TokenKind::KwFn
            | TokenKind::KwLet
            | TokenKind::KwMut
            | TokenKind::KwReturn
            | TokenKind::KwIf
            | TokenKind::KwElse
            | TokenKind::KwFor
            | TokenKind::KwIn
            | TokenKind::KwWhile
            | TokenKind::KwLoop
            | TokenKind::KwMatch
            | TokenKind::KwBreak
            | TokenKind::KwContinue
            | TokenKind::KwImport
            | TokenKind::KwFrom
            | TokenKind::KwStream
            | TokenKind::KwEmit
            | TokenKind::KwDefer
            | TokenKind::KwThrow
            | TokenKind::KwCatch
            | TokenKind::KwParallel
            | TokenKind::KwInterface
            | TokenKind::KwMemo
            | TokenKind::KwUse
            | TokenKind::KwWith
            | TokenKind::KwWithout => (SemanticTokenType::KEYWORD, 0u32),

            // HTML keyword
            TokenKind::KwHtml => (SemanticTokenType::KEYWORD, 0),

            // Struct/Type keywords
            TokenKind::KwStruct | TokenKind::KwType => (SemanticTokenType::KEYWORD, 0),

            // Store/middleware/provider/schedule — decorators
            TokenKind::KwStore
            | TokenKind::KwMiddleware
            | TokenKind::KwProvide
            | TokenKind::KwSchedule
            | TokenKind::KwEvery
            | TokenKind::KwCron => (SemanticTokenType::DECORATOR, 0),

            // HTTP methods — enum members
            TokenKind::KwGet
            | TokenKind::KwPost
            | TokenKind::KwPut
            | TokenKind::KwPatch
            | TokenKind::KwDelete
            | TokenKind::KwHead
            | TokenKind::KwOptions => (SemanticTokenType::ENUM_MEMBER, 0),

            // State/event/config — properties
            TokenKind::KwState
            | TokenKind::KwEvent
            | TokenKind::KwConfig
            | TokenKind::KwHeaders
            | TokenKind::KwCookies => (SemanticTokenType::PROPERTY, 0),

            // WebSocket keywords
            TokenKind::KwWs
            | TokenKind::KwUpgrade
            | TokenKind::KwCleanup
            | TokenKind::KwOn
            | TokenKind::KwReject
            | TokenKind::KwProtocol => (SemanticTokenType::KEYWORD, 0),

            // Test/assert
            TokenKind::KwTest
            | TokenKind::KwFixture
            | TokenKind::KwAssert
            | TokenKind::KwAssertApprox => (SemanticTokenType::KEYWORD, 0),

            // Client
            TokenKind::KwClient => (SemanticTokenType::KEYWORD, 0),
            // Group/static
            TokenKind::KwGroup | TokenKind::KwStatic => (SemanticTokenType::KEYWORD, 0),
            // Where
            TokenKind::KwWhere => (SemanticTokenType::KEYWORD, 0),

            // Booleans and null
            TokenKind::KwTrue | TokenKind::KwFalse | TokenKind::KwNull => {
                (SemanticTokenType::KEYWORD, 1 << 2) // readonly
            }

            // Literals
            TokenKind::Number(_) | TokenKind::Duration(_, _) => (SemanticTokenType::NUMBER, 0),
            TokenKind::Str(_) | TokenKind::IStr(_) => (SemanticTokenType::STRING, 0),

            // Identifiers — intentionally NOT tokenized.
            //
            // Semantic tokens override TextMate scopes for every region they cover.
            // Marking every `Ident` as VARIABLE collapses function calls, type names,
            // route handlers, builtin calls, HTML tags, etc. into a single uniform
            // color — losing all the richer distinctions provided by the TextMate
            // grammar. Without AST context here we cannot reliably distinguish a
            // function from a variable from a type, so we let TextMate handle it.
            TokenKind::Ident(_) => continue,

            // Skip all punctuation/operators
            _ => continue,
        };

        // Compute start position and length. Per the LSP semantic-tokens spec,
        // a single token MUST NOT span line boundaries. Multi-line tokens (e.g.
        // multi-line string literals) are split into one token per line.
        let start_pos = if let Some(idx) = line_idx {
            idx.offset_to_position(tok.span.start)
        } else {
            offset_to_position(src, tok.span.start)
        };
        let end_pos = if let Some(idx) = line_idx {
            idx.offset_to_position(tok.span.end)
        } else {
            offset_to_position(src, tok.span.end)
        };

        if start_pos.line == end_pos.line {
            let length = end_pos.character - start_pos.character;
            push_semantic_token(
                &mut data,
                &mut prev_line,
                &mut prev_start,
                start_pos.line,
                start_pos.character,
                length,
                semantic_token_type_index(&token_type),
                modifiers,
            );
        } else {
            // Split across line boundaries. We need per-line widths from the source.
            let bytes = src.as_bytes();
            let mut cur_offset = tok.span.start;
            let end_offset = tok.span.end.min(bytes.len());
            let mut cur_pos = start_pos;
            while cur_offset < end_offset {
                // Find end-of-line offset (exclusive of '\n').
                let mut eol = cur_offset;
                while eol < end_offset && bytes[eol] != b'\n' {
                    eol += 1;
                }
                let segment_bytes = &bytes[cur_offset..eol];
                // Approximate UTF-16 length by chars (semantic tokens use UTF-16 units;
                // for ASCII source — the typical Ryo case — chars and UTF-16 units match).
                let length = std::str::from_utf8(segment_bytes)
                    .map(|s| s.chars().map(|c| c.len_utf16() as u32).sum::<u32>())
                    .unwrap_or(segment_bytes.len() as u32);
                if length > 0 {
                    push_semantic_token(
                        &mut data,
                        &mut prev_line,
                        &mut prev_start,
                        cur_pos.line,
                        cur_pos.character,
                        length,
                        semantic_token_type_index(&token_type),
                        modifiers,
                    );
                }
                // Advance past the newline.
                if eol < end_offset {
                    cur_offset = eol + 1;
                    cur_pos = Position::new(cur_pos.line + 1, 0);
                } else {
                    break;
                }
            }
        }
    }

    Some(SemanticTokensResult::Tokens(SemanticTokens {
        result_id: None,
        data,
    }))
}

// ─── Inlay Hints ─────────────────────────────────────────────

fn on_inlay_hint(state: &LspState, params: InlayHintParams) -> Option<Vec<InlayHint>> {
    let uri = &params.text_document.uri;
    let src = state.docs.get(uri)?;
    let analysis = state.analyses.get(uri)?;
    let prog = analysis.program.as_ref()?;

    let mut hints = Vec::new();

    // 1. Function parameter name hints at call sites
    for line_idx in 0..src.lines().count() {
        let line = match src.lines().nth(line_idx) {
            Some(l) => l,
            None => continue,
        };
        // Quick scan: only process lines with function calls
        if !line.contains('(') {
            continue;
        }
        // Find function calls and add parameter name hints
        collect_call_param_hints(line, line_idx as u32, prog, &mut hints);
    }

    // 2. Variable type hints for `let` bindings at definition sites
    for var in &analysis.vars {
        if !var.type_hint.is_empty() && var.type_hint != "any" {
            let pos = var.def_range.end;
            hints.push(InlayHint {
                position: pos,
                label: InlayHintLabel::String(format!(": {}", var.type_hint)),
                kind: Some(InlayHintKind::TYPE),
                text_edits: None,
                tooltip: None,
                padding_left: Some(false),
                padding_right: Some(true),
                data: None,
            });
        }
    }

    if hints.is_empty() { None } else { Some(hints) }
}

fn collect_call_param_hints(
    line: &str,
    line_num: u32,
    prog: &ast::Program,
    hints: &mut Vec<InlayHint>,
) {
    // Find simple function calls: `funcname(` on this line
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'(' && i > 0 {
            // Walk back to find function name
            let name_end = i;
            let mut name_start = i;
            while name_start > 0
                && (bytes[name_start - 1].is_ascii_alphanumeric() || bytes[name_start - 1] == b'_')
            {
                name_start -= 1;
            }
            let fn_name = &line[name_start..name_end];

            if !fn_name.is_empty() {
                // Find matching function definition
                if let Some(func) = prog.functions.iter().find(|f| f.name == fn_name)
                    && func.params.len() >= 2 {
                        // Parse arguments to find their positions
                        if let Some(args) = parse_call_args(line, i) {
                            for (arg_idx, (arg_start, _arg_end)) in args.iter().enumerate() {
                                if arg_idx < func.params.len() {
                                    let param = &func.params[arg_idx];
                                    hints.push(InlayHint {
                                        position: Position::new(line_num, *arg_start as u32),
                                        label: InlayHintLabel::String(format!("{}:", param.name)),
                                        kind: Some(InlayHintKind::PARAMETER),
                                        text_edits: None,
                                        tooltip: None,
                                        padding_left: Some(false),
                                        padding_right: Some(true),
                                        data: None,
                                    });
                                }
                            }
                        }
                    }
            }
        }
        i += 1;
    }
}

/// Parse function call arguments, returning (start_col, end_col) pairs.
/// `open_idx` is the position of the opening paren in the line.
fn parse_call_args(line: &str, open_idx: usize) -> Option<Vec<(usize, usize)>> {
    let bytes = line.as_bytes();
    let mut args = Vec::new();
    let mut depth = 1i32;
    let mut arg_start = open_idx + 1;
    let mut i = open_idx + 1;

    // Skip whitespace at start
    while arg_start < bytes.len() && bytes[arg_start] == b' ' {
        arg_start += 1;
    }

    while i < bytes.len() && depth > 0 {
        match bytes[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => {
                depth -= 1;
                if depth == 0 {
                    // End of call
                    let arg_end = i;
                    let trimmed_start = skip_ws(bytes, arg_start);
                    if trimmed_start < arg_end {
                        args.push((trimmed_start, arg_end));
                    }
                }
            }
            b',' if depth == 1 => {
                let arg_end = i;
                let trimmed_start = skip_ws(bytes, arg_start);
                if trimmed_start < arg_end {
                    args.push((trimmed_start, arg_end));
                }
                arg_start = i + 1;
            }
            b'"' => {
                // Skip string
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }

    if args.is_empty() { None } else { Some(args) }
}

fn skip_ws(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < bytes.len() && bytes[i] == b' ' {
        i += 1;
    }
    i
}

// ─── Word Extraction ─────────────────────────────────────────

#[cfg(test)]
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
    "store",
    "query",
    "action",
];

// Built-in function completions — derived from method/builtin enums at compile time.
// Value methods come from method.rs; builtin functions from builtins/mod.rs (Builtin enum).

fn builtin_completions() -> Vec<(&'static str, &'static str)> {
    let mut items: Vec<(&'static str, &'static str)> = Vec::new();
    // Value methods
    for m in method::StrMethod::ALL {
        items.push((m.name(), m.signature()));
    }
    for m in method::ListMethod::ALL {
        // Skip duplicates (e.g. len, is_empty, contains already added from StrMethod)
        if !items.iter().any(|(n, _)| *n == m.name()) {
            items.push((m.name(), m.signature()));
        }
    }
    for m in method::MapMethod::ALL {
        if !items.iter().any(|(n, _)| *n == m.name()) {
            items.push((m.name(), m.signature()));
        }
    }
    for m in method::NumberMethod::ALL {
        if !items.iter().any(|(n, _)| *n == m.name()) {
            items.push((m.name(), m.signature()));
        }
    }
    // Builtin functions
    for b in Builtin::ALL {
        if !items.iter().any(|(n, _)| *n == b.name()) {
            items.push((b.name(), b.signature()));
        }
    }
    items
}

fn snippets() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        (
            "server",
            "import { open } from \"std/db/sqlite\"\n\nserver {\n  state {\n    ${1:db} = ${2:open(\":memory:\")}\n  }\n\n  get \"${3:/}\" {\n    return ${4:text(\"hello\")}\n  }\n}",
            "server block",
        ),
        (
            "middleware",
            "middleware ${1:Name}(req) {\n  ${2}\n  next()\n}",
            "middleware declaration",
        ),
        (
            "provide",
            "provide ${1:Name}(req) {\n  let ${2:val} = ${3:req.headers[\"authorization\"]} ?? reject(401)\n  return ${4:val}\n}",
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
        (
            "store",
            "store ${1:Name} {\n  let ${2:value} = ${3:0}\n\n  query ${4:get_value}() {\n    return ${2:value}\n  }\n\n  action ${5:set_value}(${6:new_val}) {\n    ${2:value} = ${6:new_val}\n  }\n}",
            "store declaration",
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
            "**middleware** — Declare request middleware. `req` and `next` are always in scope; list them explicitly as params for clarity.\n\n```ryo\nmiddleware AuthGate(req) {\n  let token = req.headers[\"authorization\"] ?? reject(401)\n  next()\n}\n\nmiddleware RateLimit(req, max_requests) {\n  // req and extra params available\n  next()\n}\n```",
        ),
        "provide" => Some(
            "**provide** — Declare a value provider. `req` is always in scope; list it as a param for clarity.\n\n```ryo\nprovide CurrentUser(req) {\n  let token = req.headers[\"authorization\"] ?? reject(401)\n  return find_user(token)\n}\n```",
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
        "store" => Some(
            "**store** — Reactive store declaration.\n\n```ryo\nstore Counter {\n  let count = 0\n  query get_count() { return count }\n  action increment() { count += 1 }\n}\n```",
        ),
        "query" => Some(
            "**query** — Read-only function inside a store. Cannot perform I/O or call other stores.",
        ),
        "action" => Some("**action** — Mutating function inside a store. Can modify store state."),
        _ => None,
    }
}

fn builtin_doc(word: &str) -> Option<&'static str> {
    // Check value method enums first (single source of truth)
    if let Some(doc) = method::lookup_doc(word) {
        return Some(doc);
    }
    // Check builtin enum (single source of truth)
    if let Some(b) = Builtin::from_name(word) {
        return Some(b.doc());
    }
    None
}

fn builtin_signature(name: &str) -> Option<(&'static str, Vec<&'static str>)> {
    // Check value method enums first (single source of truth)
    if let Some(sig) = method::lookup_signature(name) {
        // Parse parameter names from signature string "name(a, b, c?)"
        let params: Vec<&'static str> = if let Some(start) = sig.find('(') {
            let inner = &sig[start + 1..sig.len() - 1];
            if inner.is_empty() {
                vec![]
            } else {
                inner.split(", ").collect()
            }
        } else {
            vec![]
        };
        return Some((sig, params));
    }
    // Check builtin enum (single source of truth)
    if let Some(b) = Builtin::from_name(name) {
        let sig = b.signature();
        let params: Vec<&'static str> = if let Some(start) = sig.find('(') {
            let inner = &sig[start + 1..sig.len() - 1];
            if inner.is_empty() {
                vec![]
            } else {
                inner.split(", ").collect()
            }
        } else {
            vec![]
        };
        return Some((sig, params));
    }
    None
}

// ─── Tests ───────────────────────────────────────────────────
#[cfg(test)]
mod tests {
    use super::*;

    // ── LineIndex tests ──────────────────────────────

    #[test]
    fn line_index_single_line() {
        let idx = LineIndex::new("hello");
        assert_eq!(idx.offset_to_position(0), Position::new(0, 0));
        assert_eq!(idx.offset_to_position(3), Position::new(0, 3));
        assert_eq!(idx.offset_to_position(5), Position::new(0, 5));
    }

    #[test]
    fn line_index_multi_line() {
        let src = "abc\ndef\nghi";
        let idx = LineIndex::new(src);
        assert_eq!(idx.offset_to_position(0), Position::new(0, 0));
        assert_eq!(idx.offset_to_position(3), Position::new(0, 3)); // newline char
        assert_eq!(idx.offset_to_position(4), Position::new(1, 0)); // 'd'
        assert_eq!(idx.offset_to_position(7), Position::new(1, 3));
        assert_eq!(idx.offset_to_position(8), Position::new(2, 0)); // 'g'
    }

    #[test]
    fn line_index_position_roundtrip() {
        let src = "let x = 10\nlet y = 20\nlet z = 30";
        let idx = LineIndex::new(src);
        for pos in [
            Position::new(0, 0),
            Position::new(0, 4),
            Position::new(1, 0),
            Position::new(2, 6),
        ] {
            let offset = idx.position_to_offset(pos);
            let back = idx.offset_to_position(offset);
            assert_eq!(back, pos, "roundtrip failed for {:?}", pos);
        }
    }

    #[test]
    fn line_index_utf16() {
        // 'é' is 2 bytes in UTF-8 but 1 UTF-16 code unit
        let src = "café";
        let idx = LineIndex::new(src);
        // 'c'=offset 0, 'a'=1, 'f'=2, 'é'=3 (2 bytes), total 5 bytes
        assert_eq!(idx.offset_to_position(0), Position::new(0, 0));
        assert_eq!(idx.offset_to_position(3), Position::new(0, 3));
        // After 'é' (2 bytes), offset=5, column should be 4
        assert_eq!(idx.offset_to_position(5), Position::new(0, 4));
    }

    #[test]
    fn line_index_span_to_range() {
        let src = "abc\ndef";
        let idx = LineIndex::new(src);
        let range = idx.span_to_range(Span { start: 4, end: 7 });
        assert_eq!(range.start, Position::new(1, 0));
        assert_eq!(range.end, Position::new(1, 3));
    }

    // ── offset_to_position / position_to_offset (legacy) ────

    #[test]
    fn offset_to_position_basic() {
        let src = "abc\ndef";
        assert_eq!(offset_to_position(src, 0), Position::new(0, 0));
        assert_eq!(offset_to_position(src, 4), Position::new(1, 0));
        assert_eq!(offset_to_position(src, 7), Position::new(1, 3));
    }

    #[test]
    fn position_to_offset_basic() {
        let src = "abc\ndef\nghi";
        assert_eq!(position_to_offset(src, Position::new(0, 0)), 0);
        assert_eq!(position_to_offset(src, Position::new(1, 0)), 4);
        assert_eq!(position_to_offset(src, Position::new(2, 2)), 10);
    }

    // ── word_at ─────────────────────────────────────

    #[test]
    fn word_at_finds_identifier() {
        let src = "let foo = 42";
        assert_eq!(word_at(src, Position::new(0, 5)), Some("foo".into()));
    }

    #[test]
    fn word_at_at_start() {
        assert_eq!(
            word_at("hello world", Position::new(0, 2)),
            Some("hello".into())
        );
    }

    #[test]
    fn word_at_no_word() {
        assert_eq!(word_at("  = ", Position::new(0, 2)), None);
    }

    // ── find_enclosing_call ─────────────────────────

    #[test]
    fn find_enclosing_call_simple() {
        let before = "foo(1, 2, ";
        let (name, active) = find_enclosing_call(before).unwrap();
        assert_eq!(name, "foo");
        assert_eq!(active, 2); // third argument
    }

    #[test]
    fn find_enclosing_call_nested() {
        let before = "foo(bar(1, 2), ";
        let (name, active) = find_enclosing_call(before).unwrap();
        assert_eq!(name, "foo");
        assert_eq!(active, 1); // second argument of foo
    }

    #[test]
    fn find_enclosing_call_no_paren() {
        assert!(find_enclosing_call("let x = 10").is_none());
    }

    // ── extract_ryo_exports ─────────────────────────

    #[test]
    fn extract_exports_functions() {
        let src = "fn sqrt(n) { return n }\nfn pow(a, b) { a }\n";
        let exports = extract_ryo_exports(src);
        assert_eq!(exports, vec!["sqrt", "pow"]);
    }

    #[test]
    fn extract_exports_skips_methods() {
        let src = "fn (self: File) read() { }\nfn open(path) { }\n";
        let exports = extract_ryo_exports(src);
        assert_eq!(exports, vec!["open"]);
    }

    #[test]
    fn extract_exports_constants() {
        let src = "let PI = 3.14\nfn calc() { }\n";
        let exports = extract_ryo_exports(src);
        assert_eq!(exports, vec!["PI", "calc"]);
    }

    // ── line_prefix_at ──────────────────────────────

    #[test]
    fn line_prefix_at_basic() {
        let src = "let x = 10\nlet y = 20";
        let prefix = line_prefix_at(src, Position::new(1, 5));
        assert_eq!(prefix, Some("let y".into()));
    }

    // ── extract_dot_root ────────────────────────────

    #[test]
    fn extract_dot_root_simple() {
        assert_eq!(extract_dot_root("  state."), "state");
    }

    #[test]
    fn extract_dot_root_chain() {
        assert_eq!(extract_dot_root("  req.params."), "req");
    }

    // ── parse_call_args ─────────────────────────────

    #[test]
    fn parse_call_args_simple() {
        let line = "  foo(a, b, c)";
        let idx = line.find('(').unwrap();
        let args = parse_call_args(line, idx).unwrap();
        assert_eq!(args.len(), 3);
    }

    #[test]
    fn parse_call_args_nested() {
        let line = "  foo(bar(1), c)";
        let idx = line.find('(').unwrap();
        let args = parse_call_args(line, idx).unwrap();
        assert_eq!(args.len(), 2);
    }

    #[test]
    fn parse_call_args_single() {
        let line = "  foo(x)";
        let idx = line.find('(').unwrap();
        let args = parse_call_args(line, idx).unwrap();
        assert_eq!(args.len(), 1);
    }

    // ── Analysis pipeline (integration) ─────────────

    fn make_analysis(src: &str) -> Analysis {
        analyze(src)
    }

    #[test]
    fn fetch_selection_completes_model_fields_and_nested_relations() {
        let src = r#"struct User {
  id: num, name: str
  model {
    table "users"
    id => primary_key auto_increment
    orders => has_many(Order, "user_id")
  }
}
struct Order {
  id: num, total: num, user_id: num
  model { table "orders"  id => primary_key auto_increment }
}
server {
  get "/u/{id}" {
    let u = User.find(to_number(id)) {
      orders {
      }
    }
    return json(u)
  }
}
"#;
        let a = make_analysis(src);
        let prog = a.program.as_ref().expect("parses");

        // Cursor just inside the top-level `User.find(...) {` selection.
        let top = src.find("User.find(to_number(id)) {").unwrap()
            + "User.find(to_number(id)) {".len();
        let model = fetch_selection_model(src, top, prog).expect("detects User");
        assert_eq!(model, "User");
        let labels: Vec<String> = fetch_field_completions(prog, &model)
            .iter()
            .map(|i| i.label.clone())
            .collect();
        assert!(labels.iter().any(|l| l == "id"), "scalars: {labels:?}");
        assert!(labels.iter().any(|l| l == "name"), "scalars: {labels:?}");
        assert!(labels.iter().any(|l| l == "orders"), "relation: {labels:?}");

        // Cursor inside the nested `orders {` → resolves to the relation target.
        let nested = src.find("orders {").unwrap() + "orders {".len();
        let nmodel = fetch_selection_model(src, nested, prog).expect("detects Order");
        assert_eq!(nmodel, "Order");
        let nlabels: Vec<String> = fetch_field_completions(prog, &nmodel)
            .iter()
            .map(|i| i.label.clone())
            .collect();
        assert!(nlabels.iter().any(|l| l == "total"), "Order fields: {nlabels:?}");

        // Must NOT fire inside an ordinary code block / map literal.
        let body = src.find("return json(u)").unwrap();
        assert!(
            fetch_selection_model(src, body, prog).is_none(),
            "should not treat a route body as a fetch selection"
        );
    }

    #[test]
    fn fetch_arg_completion_offers_filters_and_paging() {
        let src = r#"struct User {
  id: num, name: str
  model { table "users"  id => primary_key auto_increment  orders => has_many(Order, "user_id") }
}
struct Order {
  id: num, total: num, status: str, user_id: num
  model { table "orders"  id => primary_key auto_increment }
}
server {
  get "/u/{id}" {
    let u = User.find(to_number(id)) {
      orders() {
        total
      }
    }
    return json(u)
  }
}
"#;
        let a = make_analysis(src);
        let prog = a.program.as_ref().expect("parses");

        // Cursor inside the relation's argument list `orders(█)`.
        let p = src.find("orders(").unwrap() + "orders(".len();
        let model = match fetch_context(src, p, prog) {
            Some(FetchCtx::Args(m)) => m,
            _ => panic!("expected Args context inside orders(...)"),
        };
        assert_eq!(model, "Order");
        let labels: Vec<String> = fetch_arg_completions(prog, &model)
            .iter()
            .map(|i| i.label.clone())
            .collect();
        // universal paging/sort/ttl args
        for arg in ["sort", "first", "limit", "offset", "ttl"] {
            assert!(labels.iter().any(|l| l == arg), "missing {arg}: {labels:?}");
        }
        // the relation target's columns as filters
        assert!(labels.iter().any(|l| l == "status"), "filter field: {labels:?}");
        assert!(labels.iter().any(|l| l == "total"), "filter field: {labels:?}");

        // And the selection inside `orders { … }` is still field completion (Order).
        let sel = src.find("orders() {").unwrap() + "orders() {".len();
        assert!(
            matches!(fetch_context(src, sel, prog), Some(FetchCtx::Selection(ref m)) if m == "Order"),
            "selection inside orders {{ }} should resolve to Order"
        );
    }

    #[test]
    fn fetch_field_hover_shows_type_relation_and_cache() {
        let src = r#"struct User {
  id: num, name: str
  model { table "users"  id => primary_key auto_increment  orders => has_many(Order, "user_id")  cache { ttl 1h } }
}
struct Order { id: num, total: num  model { table "orders"  id => primary_key auto_increment } }
server {
  get "/" { return json(User.find(1) { name }) }
}
"#;
        let a = make_analysis(src);
        let prog = a.program.as_ref().expect("parses");

        let scalar = fetch_field_hover(prog, "User", "name").expect("scalar field hover");
        assert!(scalar.contains("name: str"), "type: {scalar}");
        assert!(scalar.contains("cached"), "cache note: {scalar}");

        let rel = fetch_field_hover(prog, "User", "orders").expect("relation hover");
        assert!(rel.contains("Order") && rel.contains("has_many"), "relation: {rel}");

        assert!(fetch_field_hover(prog, "User", "nope").is_none());
    }

    #[test]
    fn fetch_unknown_selection_field_flagged_as_information() {
        let src = r#"struct User {
  id: num, name: str
  model { table "users"  id => primary_key auto_increment  orders => has_many(Order, "user_id") }
}
struct Order { id: num, total: num  model { table "orders"  id => primary_key auto_increment } }
server {
  get "/" {
    return json(User.find(1) {
      name
      emial
      orders { total bogus }
    })
  }
}
"#;
        let a = make_analysis(src);
        let msgs: Vec<String> = a.diagnostics.iter().map(|d| d.message.clone()).collect();

        // Typo'd scalar on the root model is flagged.
        assert!(
            msgs.iter().any(|m| m.contains("E-RCACHE-021") && m.contains("emial")),
            "should flag typo'd User field: {msgs:?}"
        );
        // Unknown field inside the nested relation selection is flagged too.
        assert!(
            msgs.iter().any(|m| m.contains("E-RCACHE-021") && m.contains("bogus")),
            "should flag unknown nested Order field: {msgs:?}"
        );
        // Valid scalar and relation are NOT flagged.
        assert!(!msgs.iter().any(|m| m.contains("'name'")), "name valid: {msgs:?}");
        assert!(!msgs.iter().any(|m| m.contains("'orders'")), "orders valid: {msgs:?}");
        // It's an informational hint, never an error (lenient projection).
        let d = a
            .diagnostics
            .iter()
            .find(|d| d.message.contains("emial"))
            .unwrap();
        assert_eq!(d.severity, Some(DiagnosticSeverity::INFORMATION));
    }

    fn make_state(src: &str) -> (LspState, Uri) {
        let uri: Uri = "file:///test.ryo".parse().unwrap();
        let analysis = analyze(src);
        let mut state = LspState {
            docs: HashMap::new(),
            analyses: HashMap::new(),
        };
        state.docs.insert(uri.clone(), src.to_string());
        state.analyses.insert(uri.clone(), analysis);
        (state, uri)
    }

    #[test]
    fn analysis_simple_program() {
        let a = make_analysis("fn main() {\n  let x = 42\n}");
        assert!(a.diagnostics.is_empty(), "diagnostics: {:?}", a.diagnostics);
        assert!(!a.vars.is_empty(), "expected at least one var");
        assert!(a.vars.iter().any(|v| v.name == "x"), "expected var x");
    }

    #[test]
    fn analysis_function_symbol() {
        let a = make_analysis("fn hello(name) {\n  return name\n}");
        assert!(a.diagnostics.is_empty());
        let fn_sym = a.symbols.iter().find(|s| s.name == "hello");
        assert!(fn_sym.is_some(), "expected hello in symbols");
        assert_eq!(fn_sym.unwrap().kind, SymbolKind::FUNCTION);
    }

    #[test]
    fn analysis_store_symbols() {
        let src = r#"store Counter {
  let count = 0
  query get_count() { return count }
  action increment() { count = count + 1 }
}"#;
        let a = make_analysis(src);
        assert!(a.diagnostics.is_empty(), "diagnostics: {:?}", a.diagnostics);
        let store_sym = a.symbols.iter().find(|s| s.name == "Counter");
        assert!(
            store_sym.is_some(),
            "expected Counter in symbols, got: {:?}",
            a.symbols.iter().map(|s| &s.name).collect::<Vec<_>>()
        );

        let query_sym = a.symbols.iter().find(|s| s.name == "Counter.get_count");
        assert!(query_sym.is_some(), "expected Counter.get_count in symbols");

        let action_sym = a.symbols.iter().find(|s| s.name == "Counter.increment");
        assert!(
            action_sym.is_some(),
            "expected Counter.increment in symbols"
        );
    }

    #[test]
    fn analysis_struct_symbol() {
        let src = "struct Point { x, y }";
        let a = make_analysis(src);
        let sym = a.symbols.iter().find(|s| s.name == "Point");
        assert!(sym.is_some());
        assert_eq!(sym.unwrap().kind, SymbolKind::STRUCT);
    }

    #[test]
    fn analysis_invalid_syntax_produces_diagnostic() {
        let a = make_analysis("let = ");
        assert!(
            !a.diagnostics.is_empty(),
            "expected diagnostic for invalid syntax"
        );
    }

    // ── Semantic tokens ─────────────────────────────

    #[test]
    fn semantic_tokens_produces_tokens() {
        let (state, uri) = make_state("let x = 42");
        let params = SemanticTokensParams {
            text_document: TextDocumentIdentifier { uri },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        };
        let result = on_semantic_tokens_full(&state, params);
        assert!(result.is_some());
        match result.unwrap() {
            SemanticTokensResult::Tokens(tokens) => {
                assert!(!tokens.data.is_empty(), "expected some semantic tokens");
            }
            _ => panic!("expected full tokens"),
        }
    }

    // ── Keyword/builtin helpers ─────────────────────

    #[test]
    fn keyword_doc_known() {
        assert!(keyword_doc("fn").is_some());
        assert!(keyword_doc("let").is_some());
        assert!(keyword_doc("store").is_some());
    }

    #[test]
    fn keyword_doc_unknown() {
        assert!(keyword_doc("notakeyword").is_none());
    }

    #[test]
    fn builtin_doc_known() {
        assert!(builtin_doc("print").is_some());
        assert!(builtin_doc("len").is_some());
    }

    // ── stdlib_exports ──────────────────────────────

    #[test]
    fn stdlib_exports_math() {
        let exports = stdlib_exports("std/math");
        assert!(exports.contains(&"sqrt".to_string()));
        assert!(exports.contains(&"PI".to_string()));
    }

    #[test]
    fn stdlib_exports_unknown_module() {
        let exports = stdlib_exports("std/nonexistent");
        assert!(exports.is_empty());
    }

    // ── Folding range ───────────────────────────────

    #[test]
    fn folding_range_basic() {
        let src = "fn test() {\n  let x = 1\n}";
        let (state, uri) = make_state(src);
        let params = FoldingRangeParams {
            text_document: TextDocumentIdentifier { uri },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        };
        let result = on_folding_range(&state, params);
        assert!(result.is_some());
        let ranges = result.unwrap();
        assert!(!ranges.is_empty(), "expected at least one folding range");
    }

    // ── Document highlight ──────────────────────────

    #[test]
    fn document_highlight_finds_occurrences() {
        let src = "let x = 10\nlet y = x + 1";
        let (state, uri) = make_state(src);
        let params = TextDocumentPositionParams {
            text_document: TextDocumentIdentifier { uri },
            position: Position::new(0, 4), // on 'x'
        };
        let result = on_document_highlight(&state, params);
        assert!(result.is_some());
        let highlights = result.unwrap();
        assert!(
            highlights.len() >= 2,
            "expected at least 2 highlights for 'x'"
        );
    }
}
