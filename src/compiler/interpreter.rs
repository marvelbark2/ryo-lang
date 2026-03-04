use crate::{compiler::ast::*, core::span::Span};
pub trait AstPass {
    type Err;

    // lifecycle
    fn on_program_start(&mut self, _p: &Program) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_program_end(&mut self, _p: &Program) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_server_start(&mut self, _s: &ServerDecl) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_server_end(&mut self, _s: &ServerDecl) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_route_start(&mut self, _r: &RouteDecl) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_route_end(&mut self, _r: &RouteDecl) -> Result<(), Self::Err> {
        Ok(())
    }

    fn on_fn_decl_start(&mut self, _f: &mut FnDecl) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_fn_decl_end(&mut self, _f: &mut FnDecl) -> Result<(), Self::Err> {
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

    fn on_block_start(&mut self, _b: &Block) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_block_end(&mut self, _b: &Block) -> Result<(), Self::Err> {
        Ok(())
    }

    // statements
    fn on_let_decl(
        &mut self,
        _id: ExprId,
        _span: crate::core::span::Span,
        _name: &str,
        _mutable: bool,
    ) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_return_stmt(&mut self, _span: crate::core::span::Span) -> Result<(), Self::Err> {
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

    fn on_lambda_start(&mut self, _span: Span, _params: &[String]) -> Result<(), Self::Err> {
        Ok(())
    }
    fn on_lambda_end(&mut self, _span: Span) -> Result<(), Self::Err> {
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
        for f in &mut p.functions {
            self.walk_fn_decl(f)?;
        }
        self.walk_server(&mut p.server)?;
        self.pass.on_program_end(p)?;
        Ok(())
    }

    fn walk_server(&mut self, s: &mut ServerDecl) -> Result<(), P::Err> {
        self.pass.on_server_start(s)?;
        for r in &mut s.routes {
            self.walk_route(r)?;
        }
        self.pass.on_server_end(s)?;
        Ok(())
    }

    fn walk_route(&mut self, r: &mut RouteDecl) -> Result<(), P::Err> {
        self.pass.on_route_start(r)?;
        self.walk_fn(&mut r.handler)?;
        self.pass.on_route_end(r)?;
        Ok(())
    }

    fn walk_fn_decl(&mut self, f: &mut FnDecl) -> Result<(), P::Err> {
        self.pass.on_fn_decl_start(f)?;
        self.walk_block(&f.body)?;
        self.pass.on_fn_decl_end(f)?;
        Ok(())
    }

    fn walk_fn(&mut self, f: &mut FnExpr) -> Result<(), P::Err> {
        self.pass.on_fn_start(f)?;
        self.walk_block(&f.body)?;
        self.pass.on_fn_end(f)?;
        Ok(())
    }

    fn walk_block(&mut self, b: &Block) -> Result<(), P::Err> {
        self.pass.on_block_start(b)?;
        for st in &b.stmts {
            self.walk_stmt(st)?;
        }
        self.pass.on_block_end(b)?;
        Ok(())
    }

    fn walk_stmt(&mut self, s: &Stmt) -> Result<(), P::Err> {
        match s {
            Stmt::Let {
                id,
                span,
                mutable,
                name,
                init,
            } => {
                // initializer expression first (so `let x = x + 1` fails if you want)
                self.walk_expr(init)?;
                self.pass.on_let_decl(*id, *span, name, *mutable)?;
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
            Stmt::Expr { expr, .. } => self.walk_expr(expr),

            Stmt::Block(b) => {
                self.pass.on_block_start(b)?;
                for s in &b.stmts {
                    self.walk_stmt(s)?;
                }
                self.pass.on_block_end(b)
            }
            Stmt::Break { span } => {
                self.pass.on_block_start(&Block {
                    span: *span,
                    stmts: vec![],
                })?;
                self.pass.on_block_end(&Block {
                    span: *span,
                    stmts: vec![],
                })
            }
            Stmt::Continue { span } => {
                self.pass.on_block_start(&Block {
                    span: *span,
                    stmts: vec![],
                })?;
                self.pass.on_block_end(&Block {
                    span: *span,
                    stmts: vec![],
                })
            }

            Stmt::ForIn {
                span,
                variable,
                iterable,
                body,
                ..
            } => {
                self.walk_expr(iterable)?;
                self.pass.on_block_start(&Block {
                    span: *span,
                    stmts: vec![],
                })?;
                // We can treat the loop variable as an implicit let decl in the block scope of the loop body.
                if let ExprKind::Ident(name) = &variable.kind {
                    self.pass
                        .on_let_decl(variable.id, variable.span, name, false)?;
                }
                self.walk_block(body)?;
                self.pass.on_block_end(&Block {
                    span: *span,
                    stmts: vec![],
                })
            }

            Stmt::Emit { value, .. } => self.walk_expr(value),

            Stmt::EmitFrom { value, .. } => self.walk_expr(value),

            Stmt::Loop { body, .. } => self.walk_block(body),
        }
    }

    fn walk_expr(&mut self, e: &Expr) -> Result<(), P::Err> {
        use ExprKind::*;

        match &e.kind {
            Null | Bool(_) | Number(_) | Str(_) => Ok(()),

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
                    self.walk_expr(it)?;
                }
                Ok(())
            }

            Map(entries) => {
                for (_k, v) in entries {
                    self.walk_expr(v)?;
                }
                Ok(())
            }

            Unary(_op, rhs) => self.walk_expr(rhs),

            Binary(left, _op, right) => {
                self.walk_expr(left)?;
                self.walk_expr(right)
            }

            Member(obj, _name) | OptMember(obj, _name) => self.walk_expr(obj),

            Call(callee, args) => {
                // Fire on_call_ident so the resolver can pre-resolve this call.
                if let ExprKind::Ident(name) = &callee.kind {
                    self.pass.on_call_ident(e.id, e.span, name)?;
                }
                self.walk_expr(callee)?;
                for a in args {
                    self.walk_expr(a)?;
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
                    CatchHandler::Block(_, b) => self.walk_block(b),
                    CatchHandler::Arrow(_, ex) => self.walk_expr(ex),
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

            Lambda(params, body) => {
                self.pass.on_lambda_start(e.span, params)?;
                self.walk_expr(body)?;
                self.pass.on_lambda_end(e.span)?;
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
        }
    }
}

// Optional: helper to run a pass easily.
pub fn run_pass<P: AstPass>(p: &mut Program, pass: &mut P) -> Result<(), P::Err> {
    Interpreter::new(pass).walk_program(p)
}
