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

    fn expect_ident(&mut self) -> Result<(Span, String), ParseError> {
        let t = self.next();
        match t.kind {
            TokenKind::Ident(s) => Ok((t.span, s)),
            _ => Err(ParseError {
                span: t.span,
                message: "Expected identifier".into(),
            }),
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

        // Parse 0..N top-level named functions
        while matches!(self.peek().kind, TokenKind::KwFn) {
            functions.push(self.parse_fn_decl()?);
            self.consume_opt_semi();
        }

        // Then exactly one server { ... }
        let server = self.parse_server_decl()?;

        self.expect(&TokenKind::Eof, "Expected end of file")?;
        Ok(Program { functions, server })
    }

    fn parse_fn_decl(&mut self) -> Result<FnDecl, ParseError> {
        let start = self.expect(&TokenKind::KwFn, "Expected 'fn'")?.span;
        let (_, name) = self.expect_ident()?;

        self.expect(&TokenKind::LParen, "Expected '(' after function name")?;

        let mut params = Vec::new();
        if !self.check(&TokenKind::RParen) {
            loop {
                let (_, p) = self.expect_ident()?;
                params.push(p);
                if self.match_kind(&TokenKind::Comma) {
                    continue;
                }
                break;
            }
        }
        self.expect(&TokenKind::RParen, "Expected ')' after parameters")?;

        let body = self.parse_block()?;
        let span = Span::join(start, body.span);

        Ok(FnDecl {
            span,
            name,
            params,
            body,
            local_count: 0,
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

        let handler = self.parse_route_handler_expr()?;
        let span = Span::join(mspan, handler.span);
        Ok(RouteDecl {
            span: Span::join(span, pspan),
            method,
            path,
            handler,
        })
    }

    fn parse_route_handler_expr(&mut self) -> Result<FnExpr, ParseError> {
        let start = self.peek().span;
        let (params, body) = if self.check(&TokenKind::LParen) {
            self.next(); // consume '('
            let mut params = Vec::new();
            if !self.check(&TokenKind::RParen) {
                loop {
                    let (_, p) = self.expect_ident()?;
                    params.push(p);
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

        let else_ = if self.match_kind(&TokenKind::KwElse) && self.check(&TokenKind::KwIf) {
            let nested_if = self.parse_if_stmt()?;
            let span = match &nested_if {
                Stmt::If { span, .. } => *span,
                _ => unreachable!(),
            };
            Some(Block {
                span,
                stmts: vec![nested_if],
            })
        } else if self.match_kind(&TokenKind::KwElse) {
            Some(self.parse_block()?) // also expects '{' internally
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
                let handler = if self.match_kind(&TokenKind::Arrow) {
                    let e = self.parse_expr(rbp)?;
                    CatchHandler::Arrow(Box::new(e))
                } else {
                    let b = self.parse_block()?;
                    CatchHandler::Block(b)
                };
                let end = match &handler {
                    CatchHandler::Block(b) => b.span,
                    CatchHandler::Arrow(e) => span_of(e),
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

    fn parse_prefix(&mut self) -> Result<Expr, ParseError> {
        let t: Token = self.next();
        match t.kind {
            TokenKind::KwNull => Ok(self.mk_expr(t.span, ExprKind::Null)),
            TokenKind::KwTrue => Ok(self.mk_expr(t.span, ExprKind::Bool(true))),
            TokenKind::KwFalse => Ok(self.mk_expr(t.span, ExprKind::Bool(false))),
            TokenKind::Number(n) => Ok(self.mk_expr(t.span, ExprKind::Number(n))),
            TokenKind::Str(s) => Ok(self.mk_expr(t.span, ExprKind::Str(s))),
            TokenKind::Ident(s) => Ok(self.mk_expr(t.span, ExprKind::Ident(s))),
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

        // catch (weakest)
        TokenKind::KwCatch => Some((10, 11)),

        TokenKind::Eq => Some((5, 4)), // (left_bp, right_bp)

        _ => None,
    }
}
