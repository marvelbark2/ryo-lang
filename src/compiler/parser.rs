use crate::compiler::ast::*;
use crate::compiler::token::{Token, TokenKind};
use crate::core::error::ParseError;
use crate::core::span::Span;

pub struct Parser {
    tokens: Vec<Token>,
    i: usize,
    next_expr_id: u32,
}

impl Parser {
    pub fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            i: 0,
            next_expr_id: 0,
        }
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
        match t.kind {
            TokenKind::Ident(s) => Ok((t.span, s)),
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
        let mut functions = Vec::new();

        // Parse 0..N top-level named functions (optionally preceded by `memo` or `stream`)
        while matches!(
            self.peek().kind,
            TokenKind::KwFn | TokenKind::KwMemo | TokenKind::KwStream
        ) {
            functions.push(self.parse_fn_decl()?);
            self.consume_opt_semi();
        }

        // Then exactly one server { ... }
        let server = self.parse_server_decl()?;

        self.expect(&TokenKind::Eof, "Expected end of file")?;
        Ok(Program { functions, server })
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

    /// Parse a type annotation keyword: str | int | float | num | bool | list | map | any
    fn parse_type_annotation(&mut self) -> Result<TypeAnnotation, ParseError> {
        let (_, ident) = self.expect_ident()?;
        match ident.as_str() {
            "str" => Ok(TypeAnnotation::Str),
            "int" => Ok(TypeAnnotation::Int),
            "float" => Ok(TypeAnnotation::Float),
            "num" => Ok(TypeAnnotation::Num),
            "bool" => Ok(TypeAnnotation::Bool),
            "list" => Ok(TypeAnnotation::List),
            "map" => Ok(TypeAnnotation::Map),
            "any" => Ok(TypeAnnotation::Any),
            other => Err(self.error(&format!(
                "Unknown type '{}'. Expected: str, int, float, num, bool, list, map, any",
                other
            ))),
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
            body,
            local_count: 0,
            memo,
        })
    }

    fn parse_server_decl(&mut self) -> Result<ServerDecl, ParseError> {
        let start = self.expect(&TokenKind::KwServer, "Expected 'server'")?.span;
        self.expect(&TokenKind::LBrace, "Expected '{' after server")?;

        let mut routes = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            if self.peek().kind.is_route_method() {
                routes.push(self.parse_route_decl()?);
                self.consume_opt_semi();
            } else if self.match_kind(&TokenKind::Semi) {
                continue;
            } else {
                return Err(ParseError {
                    span: self.peek().span,
                    message: "Expected route declaration inside server block".into(),
                });
            }
        }

        let end = self
            .expect(&TokenKind::RBrace, "Expected '}' to close server")?
            .span;
        Ok(ServerDecl {
            span: Span::join(start, end),
            routes,
        })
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
        let (pspan, path) = self.expect_string()?;

        let params = self.parse_path_param(&path)?;
        let handler = self.parse_route_handler_expr(params.clone())?;
        let span = Span::join(mspan, handler.span);
        Ok(RouteDecl {
            span: Span::join(span, pspan),
            method,
            path,
            handler,
            path_params: params,
        })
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
                init: self.mk_expr(body.span, ExprKind::Null),
            };
            body.stmts.insert(0, stmt);
        }
    }
    fn parse_route_handler_expr(&mut self, path_params: Vec<String>) -> Result<FnExpr, ParseError> {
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

        self.inject_path_params_into_body(&mut body, &path_params);
        let span = Span::join(start, body.span);
        Ok(FnExpr {
            span,
            params,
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
            TokenKind::KwEmit => self.parse_emit_stmt(),
            TokenKind::LBrace => {
                let block = self.parse_block()?;
                Ok(Stmt::Block(block))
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
        self.expect(&TokenKind::Eq, "Expected '=' in mut")?;
        let init = self.parse_expr(0)?;
        self.consume_opt_semi();
        Ok(Stmt::Let {
            id: self.fresh_expr_id(),
            span: Span::join(start, self.prev().span),
            mutable: true,
            name,
            init,
        })
    }
    fn parse_decl(&mut self) -> Result<Stmt, ParseError> {
        let start = self.next().span;
        let (_, name) = self.expect_ident()?;
        self.expect(&TokenKind::Eq, "Expected '=' in let")?;
        let init = self.parse_expr(0)?;
        self.consume_opt_semi();
        Ok(Stmt::Let {
            id: self.fresh_expr_id(),
            span: Span::join(start, self.prev().span),
            mutable: false,
            name,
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
            self.parse_expr(0)?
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

    fn parse_emit_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start = self.next().span; // consume 'emit'
        if self.match_kind(&TokenKind::KwFrom) {
            let value = self.parse_expr(0)?;
            self.consume_opt_semi();
            Ok(Stmt::EmitFrom {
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
        self.expect(&TokenKind::KwIn, "Expected 'in' in for loop")?;
        let iterable = self.parse_expr(0)?;
        let body = self.parse_block()?;

        let ident_expr = self.mk_expr(span, ExprKind::Ident(variable.clone()));

        Ok(Stmt::ForIn {
            span: Span::join(start, body.span),
            variable: ident_expr,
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
            self.parse_expr(0)?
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
                    } else {
                        return Err(ParseError {
                            span: op_tok.span,
                            message: "Invalid assignment target; only simple variables allowed"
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
        let value = self.parse_expr(0)?;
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
        let maybe_token = crate::compiler::lexer::lex(src, 0);
        match maybe_token {
            Ok(tokens) => {
                // Create a new parser instance for the embedded expression.}
                let mut sub_parser = Parser::new(tokens);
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
            TokenKind::Str(s) => self.parse_str_expr(t.span, s),
            TokenKind::IStr(s) => self.parse_interp_str_expr(t.span, s),
            TokenKind::Ident(s) => {
                // Check for single-param lambda: `x => expr`
                if self.check(&TokenKind::Arrow) {
                    self.next(); // consume '=>'
                    let body = self.parse_expr(0)?;
                    let span = Span::join(t.span, span_of(&body));
                    return Ok(self.mk_expr(span, ExprKind::Lambda(vec![s], Box::new(body))));
                }
                Ok(self.mk_expr(t.span, ExprKind::Ident(s)))
            }
            TokenKind::KwMatch => self.parse_match_expr(t.span),
            TokenKind::KwStream => {
                let body = self.parse_block()?;
                let span = Span::join(t.span, body.span);
                Ok(self.mk_expr(span, ExprKind::Stream(body)))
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
                        let key = match key_tok.kind {
                            TokenKind::Ident(s) => MapKey::Ident(s),
                            TokenKind::Str(s) => MapKey::Str(s),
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

            other => Err(ParseError {
                span: t.span,
                message: format!("Unexpected token in expression: {:?}", other),
            }),
        }
    }

    fn parse_arg_list(&mut self, terminator: TokenKind) -> Result<Vec<Expr>, ParseError> {
        let mut args = Vec::new();
        if !self.check(&terminator) {
            loop {
                args.push(self.parse_expr(0)?);
                if self.match_kind(&TokenKind::Comma) {
                    continue;
                }
                break;
            }
        }
        Ok(args)
    }

    fn postfix_bp(&self) -> Option<(u8, u8, PostfixKind)> {
        let current = self.peek();
        match current.kind {
            TokenKind::LParen => Some((90, 91, PostfixKind::Call)),
            TokenKind::Dot => Some((90, 91, PostfixKind::Member)),
            TokenKind::QDot => Some((90, 91, PostfixKind::OptMember)),
            TokenKind::LBracket => Some((90, 91, PostfixKind::Index)),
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
            // Expect ident
            if j >= len || !matches!(tokens[j].kind, TokenKind::Ident(_)) {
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
