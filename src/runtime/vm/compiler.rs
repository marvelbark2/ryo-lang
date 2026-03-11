use std::collections::HashMap;
use std::sync::Arc;

use crate::compiler::ast::{
    BinOp, Block, CatchHandler, Expr, ExprKind, FnDecl, FnExpr, Pattern, RouteDecl, Stmt, UnOp,
};
use crate::runtime::functions::FunctionRegistry;
use crate::runtime::value::Value;

use super::chunk::Chunk;
use super::error::VmCompileError;
use super::opcode::OpCode;

/// Helper: check if the last emitted opcode is a Return.
fn ends_with_return(chunk: &Chunk) -> bool {
    matches!(chunk.code.last(), Some(OpCode::Return))
}

pub fn compile_fn_expr(f: &FnExpr) -> Result<Chunk, VmCompileError> {
    let param_names: Vec<String> = f.params.iter().map(|p| p.name.clone()).collect();
    let mut compiler = Compiler::new(param_names);
    compiler.compile_block(&f.body)?;

    if !ends_with_return(&compiler.chunk) {
        compiler.chunk.write(OpCode::Null, Some(f.span));
        compiler.chunk.write(OpCode::Return, Some(f.span));
    }

    compiler.chunk.local_count = compiler.next_local;
    Ok(compiler.chunk)
}

pub fn compile_fn_decl(f: &FnDecl) -> Result<Chunk, VmCompileError> {
    let param_names: Vec<String> = f.params.iter().map(|p| p.name.clone()).collect();
    let mut compiler = Compiler::new(param_names);
    compiler.compile_block(&f.body)?;

    if !ends_with_return(&compiler.chunk) {
        compiler.chunk.write(OpCode::Null, Some(f.span));
        compiler.chunk.write(OpCode::Return, Some(f.span));
    }

    compiler.chunk.local_count = compiler.next_local;
    Ok(compiler.chunk)
}

/// Pre-compiled, linked, optimised chunks for all routes and registered
/// functions — compiled **once** at startup and shared (via `Arc`) with
/// every thread-local `Vm`.
pub struct CompiledCache {
    /// Route handler chunks keyed by `(span.start, span.end)` — same key
    /// used by `Vm::route_cache`.
    pub route_chunks: HashMap<(usize, usize), Arc<Chunk>>,
    /// Per-function chunks, indexed by position in `FunctionRegistry::funcs`.
    pub fn_chunks: Vec<Option<Arc<Chunk>>>,
}

/// Compile all routes + registered functions in **one pass** and return a
/// pre-linked `CompiledCache` ready to inject into any `Vm`.
/// Returns `None` if any compilation fails (VM path not feasible).
pub fn compile_fn_expr_all_routes(
    routes: &[RouteDecl],
    funcs: &Arc<FunctionRegistry>,
) -> Option<CompiledCache> {
    let mut route_chunks = HashMap::new();

    for r in routes {
        match compile_fn_expr(&r.handler) {
            Ok(mut chunk) => {
                chunk.link(funcs);
                chunk.optimize();
                let key = (r.handler.span.start, r.handler.span.end);
                route_chunks.insert(key, Arc::new(chunk));
            }
            Err(_) => return None,
        }
    }

    let mut fn_chunks = vec![None; funcs.funcs.len()];
    for (idx, f) in funcs.funcs.iter().enumerate() {
        match compile_fn_decl(f) {
            Ok(mut chunk) => {
                chunk.link(funcs);
                chunk.optimize();
                fn_chunks[idx] = Some(Arc::new(chunk));
            }
            Err(_) => return None,
        }
    }

    Some(CompiledCache {
        route_chunks,
        fn_chunks,
    })
}

struct LoopContext {
    cond_ip: usize,
    break_jumps: Vec<usize>,
    continue_jumps: Vec<usize>,
}

struct Compiler {
    chunk: Chunk,
    scopes: Vec<HashMap<String, u16>>,
    next_local: usize,
    loops: Vec<LoopContext>,
}

impl Compiler {
    fn new(params: Vec<String>) -> Self {
        let mut scope = HashMap::new();
        for (i, p) in params.into_iter().enumerate() {
            scope.insert(p, i as u16);
        }

        Self {
            chunk: Chunk::new(),
            scopes: vec![scope],
            next_local: 0,
            loops: Vec::new(),
        }
        .initialize_next_local_from_scope()
    }

    fn initialize_next_local_from_scope(mut self) -> Self {
        self.next_local = self.scopes.first().map(|s| s.len()).unwrap_or(0);
        self
    }

    fn compile_block(&mut self, block: &Block) -> Result<(), VmCompileError> {
        self.scopes.push(HashMap::new());
        for stmt in &block.stmts {
            self.compile_stmt(stmt)?;
        }
        self.scopes.pop();
        Ok(())
    }

    fn compile_stmt(&mut self, stmt: &Stmt) -> Result<(), VmCompileError> {
        match stmt {
            Stmt::Let {
                name, init, span, ..
            } => {
                if matches!(init.kind, ExprKind::Null) {
                    let si = self.chunk.intern_string(name);
                    self.chunk
                        .write(OpCode::PathParamOrNull(si), Some(init.span));
                } else {
                    self.compile_expr(init)?;
                }

                if let Some(slot) = self.declare_local(name) {
                    self.chunk.write(OpCode::SetLocal(slot), Some(*span));
                    self.chunk.write(OpCode::Pop, Some(*span));
                } else {
                    let si = self.chunk.intern_string(name);
                    self.chunk.write(OpCode::DefineGlobal(si), Some(*span));
                }
                Ok(())
            }
            Stmt::Return { value, span } => {
                self.compile_expr(value)?;
                self.chunk.write(OpCode::Return, Some(*span));
                Ok(())
            }
            Stmt::Expr { expr, span } => {
                self.compile_expr(expr)?;
                self.chunk.write(OpCode::Pop, Some(*span));
                Ok(())
            }
            Stmt::Block(b) => self.compile_block(b),
            Stmt::If {
                cond,
                then_,
                else_,
                span,
            } => {
                self.compile_expr(cond)?;
                let j_false = self.chunk.write_jump_if_false(Some(*span));
                self.chunk.write(OpCode::Pop, Some(*span));

                self.compile_block(then_)?;

                if let Some(else_block) = else_ {
                    let j_end = self.chunk.write_jump(Some(*span));
                    let else_start = self.chunk.code.len();
                    self.chunk.patch_jump(j_false, else_start);
                    self.chunk.write(OpCode::Pop, Some(*span));
                    self.compile_block(else_block)?;
                    let end = self.chunk.code.len();
                    self.chunk.patch_jump(j_end, end);
                } else {
                    let j_end = self.chunk.write_jump(Some(*span));
                    let false_start = self.chunk.code.len();
                    self.chunk.patch_jump(j_false, false_start);
                    self.chunk.write(OpCode::Pop, Some(*span));
                    let end = self.chunk.code.len();
                    self.chunk.patch_jump(j_end, end);
                }
                Ok(())
            }
            Stmt::While { cond, body, span } => {
                let cond_ip = self.chunk.code.len();
                self.compile_expr(cond)?;
                let exit_jump = self.chunk.write_jump_if_false(Some(*span));
                self.chunk.write(OpCode::Pop, Some(*span));

                self.loops.push(LoopContext {
                    cond_ip,
                    break_jumps: Vec::new(),
                    continue_jumps: Vec::new(),
                });

                self.compile_block(body)?;
                self.chunk.write(OpCode::Jump(cond_ip as u32), Some(*span));

                let loop_exit = self.chunk.code.len();
                self.chunk.patch_jump(exit_jump, loop_exit);
                self.chunk.write(OpCode::Pop, Some(*span));
                let after_loop = self.chunk.code.len();

                let ctx = self.loops.pop().expect("loop stack underflow");
                for j in ctx.break_jumps {
                    self.chunk.patch_jump(j, after_loop);
                }
                for j in ctx.continue_jumps {
                    self.chunk.patch_jump(j, ctx.cond_ip);
                }
                Ok(())
            }
            Stmt::Break { span } => {
                if self.loops.is_empty() {
                    return Err(VmCompileError::new("'break' outside loop", Some(*span)));
                }
                let j = self.chunk.write_jump(Some(*span));
                self.loops
                    .last_mut()
                    .expect("loop stack underflow")
                    .break_jumps
                    .push(j);
                Ok(())
            }
            Stmt::Continue { span } => {
                if self.loops.is_empty() {
                    return Err(VmCompileError::new("'continue' outside loop", Some(*span)));
                }
                let j = self.chunk.write_jump(Some(*span));
                self.loops
                    .last_mut()
                    .expect("loop stack underflow")
                    .continue_jumps
                    .push(j);
                Ok(())
            }
            Stmt::ForIn {
                span,
                variable,
                iterable,
                body,
            } => {
                let var_name = match &variable.kind {
                    ExprKind::Ident(name) => name.clone(),
                    _ => {
                        return Err(VmCompileError::new(
                            "For-in loop variable must be an identifier",
                            Some(*span),
                        ));
                    }
                };

                self.compile_expr(iterable)?;
                let iter_slot = self.declare_temp_local();
                self.chunk.write(OpCode::SetLocal(iter_slot), Some(*span));
                self.chunk.write(OpCode::Pop, Some(*span));

                let idx_slot = self.declare_temp_local();
                let zero = self.chunk.add_constant(Value::number(0.0));
                self.chunk.write(OpCode::Constant(zero), Some(*span));
                self.chunk.write(OpCode::SetLocal(idx_slot), Some(*span));
                self.chunk.write(OpCode::Pop, Some(*span));

                let loop_var_slot = self.declare_local(&var_name).ok_or_else(|| {
                    VmCompileError::new("Invalid for-in local scope", Some(*span))
                })?;

                let cond_ip = self.chunk.code.len();
                self.chunk.write(OpCode::GetLocal(idx_slot), Some(*span));
                self.chunk.write(OpCode::GetLocal(iter_slot), Some(*span));
                self.chunk.write(OpCode::Len, Some(*span));
                self.chunk.write(OpCode::Lt, Some(*span));
                let exit_jump = self.chunk.write_jump_if_false(Some(*span));
                self.chunk.write(OpCode::Pop, Some(*span));

                self.chunk.write(OpCode::GetLocal(iter_slot), Some(*span));
                self.chunk.write(OpCode::GetLocal(idx_slot), Some(*span));
                self.chunk.write(OpCode::Index, Some(*span));
                self.chunk
                    .write(OpCode::SetLocal(loop_var_slot), Some(*span));
                self.chunk.write(OpCode::Pop, Some(*span));

                self.loops.push(LoopContext {
                    cond_ip,
                    break_jumps: Vec::new(),
                    continue_jumps: Vec::new(),
                });

                self.compile_block(body)?;

                let continue_ip = self.chunk.code.len();
                self.chunk.write(OpCode::GetLocal(idx_slot), Some(*span));
                let one = self.chunk.add_constant(Value::number(1.0));
                self.chunk.write(OpCode::Constant(one), Some(*span));
                self.chunk.write(OpCode::Add, Some(*span));
                self.chunk.write(OpCode::SetLocal(idx_slot), Some(*span));
                self.chunk.write(OpCode::Pop, Some(*span));
                self.chunk.write(OpCode::Jump(cond_ip as u32), Some(*span));

                let loop_exit = self.chunk.code.len();
                self.chunk.patch_jump(exit_jump, loop_exit);
                self.chunk.write(OpCode::Pop, Some(*span));
                let after_loop = self.chunk.code.len();

                let ctx = self.loops.pop().expect("loop stack underflow");
                for j in ctx.break_jumps {
                    self.chunk.patch_jump(j, after_loop);
                }
                for j in ctx.continue_jumps {
                    self.chunk.patch_jump(j, continue_ip);
                }

                Ok(())
            }

            Stmt::Emit { span, .. } => Err(VmCompileError::new(
                "VM does not support 'emit' yet",
                Some(*span),
            )),
            Stmt::EmitFrom { span, .. } => Err(VmCompileError::new(
                "VM does not support 'emit from' yet",
                Some(*span),
            )),
            Stmt::Loop { span, body } => {
                let loop_start = self.chunk.code.len();

                self.loops.push(LoopContext {
                    cond_ip: loop_start,
                    break_jumps: Vec::new(),
                    continue_jumps: Vec::new(),
                });

                self.compile_block(body)?;
                self.chunk
                    .write(OpCode::Jump(loop_start as u32), Some(*span));

                let after_loop = self.chunk.code.len();
                let ctx = self.loops.pop().expect("loop stack underflow");
                for j in ctx.break_jumps {
                    self.chunk.patch_jump(j, after_loop);
                }
                for j in ctx.continue_jumps {
                    self.chunk.patch_jump(j, loop_start);
                }
                Ok(())
            }

            Stmt::EmitEvent { span, .. } => Err(VmCompileError::new(
                "EmitEvent not supported in VM — use tree-walk executor",
                Some(*span),
            )),

            Stmt::Defer { span, .. } => Err(VmCompileError::new(
                "VM does not support 'defer' yet",
                Some(*span),
            )),

            Stmt::Throw { span, .. } => Err(VmCompileError::new(
                "VM does not support 'throw' yet",
                Some(*span),
            )),

            Stmt::Parallel { span, .. } => Err(VmCompileError::new(
                "VM does not support 'parallel' yet",
                Some(*span),
            )),
        }
    }

    fn compile_expr(&mut self, expr: &Expr) -> Result<(), VmCompileError> {
        match &expr.kind {
            ExprKind::Null => self.chunk.write(OpCode::Null, Some(expr.span)),
            ExprKind::Bool(true) => self.chunk.write(OpCode::True, Some(expr.span)),
            ExprKind::Bool(false) => self.chunk.write(OpCode::False, Some(expr.span)),
            ExprKind::Number(n) => {
                let idx = self.chunk.add_constant(Value::number(*n));
                self.chunk.write(OpCode::Constant(idx), Some(expr.span));
            }
            ExprKind::Str(s) => {
                let idx = self.chunk.add_constant(Value::str(s.as_str()));
                self.chunk.write(OpCode::Constant(idx), Some(expr.span));
            }
            ExprKind::InterpolatedStr(parts) => {
                let empty = self.chunk.add_constant(Value::str(""));
                self.chunk.write(OpCode::Constant(empty), Some(expr.span));
                for p in parts {
                    self.compile_expr(p)?;
                    self.chunk.write(OpCode::ToString, Some(p.span));
                    self.chunk.write(OpCode::Add, Some(expr.span));
                }
            }
            ExprKind::Ident(name) => {
                if let Some(slot) = self.resolve_local(name) {
                    self.chunk.write(OpCode::GetLocal(slot), Some(expr.span));
                } else {
                    let si = self.chunk.intern_string(name);
                    self.chunk.write(OpCode::GetGlobal(si), Some(expr.span));
                }
            }
            ExprKind::Unary(op, rhs) => {
                self.compile_expr(rhs)?;
                let opcode = match op {
                    UnOp::Not => OpCode::Not,
                    UnOp::Neg => OpCode::Neg,
                };
                self.chunk.write(opcode, Some(expr.span));
            }
            ExprKind::Binary(left, op, right) => {
                match op {
                    BinOp::And => {
                        // Short-circuit: if left is falsy, skip right
                        self.compile_expr(left)?;
                        let jump = self.chunk.write_jump_if_false(Some(expr.span));
                        // Left was truthy — pop it, evaluate right
                        self.chunk.write(OpCode::Pop, Some(expr.span));
                        self.compile_expr(right)?;
                        let end = self.chunk.code.len();
                        self.chunk.patch_jump(jump, end);
                    }
                    BinOp::Or => {
                        // Short-circuit: if left is truthy, skip right
                        self.compile_expr(left)?;
                        let jump = self.chunk.write_jump_if_true(Some(expr.span));
                        // Left was falsy — pop it, evaluate right
                        self.chunk.write(OpCode::Pop, Some(expr.span));
                        self.compile_expr(right)?;
                        let end = self.chunk.code.len();
                        self.chunk.patch_jump(jump, end);
                    }
                    _ => {
                        self.compile_expr(left)?;
                        self.compile_expr(right)?;
                        let opcode = match op {
                            BinOp::Add => OpCode::Add,
                            BinOp::Sub => OpCode::Sub,
                            BinOp::Mul => OpCode::Mul,
                            BinOp::Div => OpCode::Div,
                            BinOp::Mod => OpCode::Mod,
                            BinOp::Eq => OpCode::Eq,
                            BinOp::Ne => OpCode::Ne,
                            BinOp::Lt => OpCode::Lt,
                            BinOp::Lte => OpCode::Lte,
                            BinOp::Gt => OpCode::Gt,
                            BinOp::Gte => OpCode::Gte,
                            BinOp::And | BinOp::Or => unreachable!(),
                        };
                        self.chunk.write(opcode, Some(expr.span));
                    }
                }
            }
            ExprKind::Assign(name, rhs) => {
                self.compile_expr(rhs)?;
                if let Some(slot) = self.resolve_local(name) {
                    self.chunk.write(OpCode::SetLocal(slot), Some(expr.span));
                } else {
                    let si = self.chunk.intern_string(name);
                    self.chunk.write(OpCode::SetGlobal(si), Some(expr.span));
                }
            }
            ExprKind::Call(callee, args) => {
                for arg in args {
                    self.compile_expr(arg)?;
                }
                if let ExprKind::Ident(name) = &callee.kind {
                    let si = self.chunk.intern_string(name);
                    self.chunk
                        .write(OpCode::CallName(si, args.len() as u8), Some(expr.span));
                } else if let ExprKind::Member(recv_expr, method) = &callee.kind {
                    self.compile_expr(recv_expr)?;
                    let si = self.chunk.intern_string(method);
                    self.chunk.write(
                        OpCode::CallNative(si, args.len() as u8),
                        Some(recv_expr.span),
                    );
                } else {
                    println!(
                        "Unsupported callee expression in VM compiler: {:?}",
                        callee.kind
                    );
                    return Err(VmCompileError::new(
                        "Only direct identifier or member calls are supported by VM compiler",
                        Some(expr.span),
                    ));
                }
            }
            ExprKind::List(items) => {
                for item in items {
                    self.compile_expr(item)?;
                }
                self.chunk
                    .write(OpCode::MakeList(items.len() as u16), Some(expr.span));
            }
            ExprKind::Map(entries) => {
                let mut keys = Vec::with_capacity(entries.len());
                for (key, val_expr) in entries {
                    keys.push(match key {
                        crate::compiler::ast::MapKey::Ident(s) => s.clone(),
                        crate::compiler::ast::MapKey::Str(s) => s.clone(),
                    });
                    self.compile_expr(val_expr)?;
                }
                let ki = self.chunk.add_map_keys(keys);
                self.chunk.write(OpCode::MakeMap(ki), Some(expr.span));
            }
            ExprKind::Member(obj, name) => {
                self.compile_expr(obj)?;
                let si = self.chunk.intern_string(name);
                self.chunk.write(OpCode::Member(si), Some(expr.span));
            }
            ExprKind::OptMember(obj, name) => {
                self.compile_expr(obj)?;
                let si = self.chunk.intern_string(name);
                self.chunk.write(OpCode::OptMember(si), Some(expr.span));
            }
            ExprKind::Index(obj, idx) => {
                self.compile_expr(obj)?;
                self.compile_expr(idx)?;
                self.chunk.write(OpCode::Index, Some(expr.span));
            }
            ExprKind::Coalesce(left, right) => {
                self.compile_expr(left)?;
                let j_not_null = self.chunk.write_jump_if_not_null(Some(expr.span));
                self.chunk.write(OpCode::Pop, Some(expr.span));
                self.compile_expr(right)?;
                let end = self.chunk.code.len();
                self.chunk.patch_jump(j_not_null, end);
            }
            ExprKind::Match { value, arms } => {
                self.compile_expr(value)?;
                let match_slot = self.declare_temp_local();
                self.chunk
                    .write(OpCode::SetLocal(match_slot), Some(expr.span));
                self.chunk.write(OpCode::Pop, Some(expr.span));

                let mut end_jumps = Vec::new();
                let mut wildcard_arm: Option<&Expr> = None;

                for (pat, arm_expr) in arms {
                    if matches!(pat, Pattern::Wildcard) {
                        wildcard_arm = Some(arm_expr);
                        continue;
                    }

                    self.chunk
                        .write(OpCode::GetLocal(match_slot), Some(expr.span));
                    self.compile_pattern_value(pat, expr.span)?;
                    self.chunk.write(OpCode::Eq, Some(expr.span));
                    let j_next = self.chunk.write_jump_if_false(Some(expr.span));
                    self.chunk.write(OpCode::Pop, Some(expr.span));

                    self.compile_expr(arm_expr)?;
                    let j_end = self.chunk.write_jump(Some(expr.span));
                    end_jumps.push(j_end);

                    let next_ip = self.chunk.code.len();
                    self.chunk.patch_jump(j_next, next_ip);
                    self.chunk.write(OpCode::Pop, Some(expr.span));
                }

                if let Some(arm_expr) = wildcard_arm {
                    self.compile_expr(arm_expr)?;
                } else {
                    return Err(VmCompileError::new(
                        "No match found and no fallback arm",
                        Some(expr.span),
                    ));
                }

                let end = self.chunk.code.len();
                for j in end_jumps {
                    self.chunk.patch_jump(j, end);
                }
            }

            ExprKind::Catch(try_expr, handler) => {
                // PushCatch(handler_ip) — register recovery point
                let push_catch = self.chunk.write_push_catch(Some(expr.span));

                // Compile the "try" expression
                self.compile_expr(try_expr)?;

                // No error → remove catch frame, skip handler
                self.chunk.write(OpCode::PopCatch, Some(expr.span));
                let jump_end = self.chunk.write_jump(Some(expr.span));

                // Handler entry: error map { code, message } is on top of stack
                let handler_ip = self.chunk.code.len();
                self.chunk.patch_jump(push_catch, handler_ip);

                match handler {
                    CatchHandler::Arrow(param, fallback) => {
                        if let Some(name) = param {
                            // Bind the error map to a local so the fallback
                            // can reference e.code / e.message
                            let slot = self
                                .declare_local(name)
                                .unwrap_or_else(|| self.declare_temp_local());
                            self.chunk.write(OpCode::SetLocal(slot), Some(expr.span));
                            self.chunk.write(OpCode::Pop, Some(expr.span));
                        } else {
                            // No binding — discard the error value
                            self.chunk.write(OpCode::Pop, Some(expr.span));
                        }
                        self.compile_expr(fallback)?;
                    }
                    CatchHandler::Block(param, block) => {
                        if let Some(name) = param {
                            let slot = self
                                .declare_local(name)
                                .unwrap_or_else(|| self.declare_temp_local());
                            self.chunk.write(OpCode::SetLocal(slot), Some(expr.span));
                            self.chunk.write(OpCode::Pop, Some(expr.span));
                        } else {
                            self.chunk.write(OpCode::Pop, Some(expr.span));
                        }
                        self.compile_block(block)?;
                        // Block doesn't leave a value — push null
                        self.chunk.write(OpCode::Null, Some(expr.span));
                    }
                }

                let end_ip = self.chunk.code.len();
                self.chunk.patch_jump(jump_end, end_ip);
            }
            ExprKind::Pipe(_, _) => {
                return Err(VmCompileError::new(
                    "VM does not support pipe operator yet",
                    Some(expr.span),
                ));
            }
            ExprKind::Stream(_) => {
                return Err(VmCompileError::new(
                    "VM does not support stream expressions yet",
                    Some(expr.span),
                ));
            }
            ExprKind::Lambda(_, _) => {
                return Err(VmCompileError::new(
                    "VM does not support lambda expressions yet",
                    Some(expr.span),
                ));
            }
            ExprKind::StructInit(_, _) => {
                return Err(VmCompileError::new(
                    "VM does not support struct init yet",
                    Some(expr.span),
                ));
            }
            ExprKind::FieldAssign(_, _, _) => {
                return Err(VmCompileError::new(
                    "VM does not support field assignment yet",
                    Some(expr.span),
                ));
            }
            ExprKind::IndexAssign(_, _, _) => {
                return Err(VmCompileError::new(
                    "VM does not support index assignment yet",
                    Some(expr.span),
                ));
            }
            ExprKind::Html(_) => {
                return Err(VmCompileError::new(
                    "VM does not support html yet",
                    Some(expr.span),
                ));
            }
        }

        Ok(())
    }

    fn declare_local(&mut self, name: &str) -> Option<u16> {
        if self.scopes.len() == 1 {
            return None;
        }

        let slot = self.next_local as u16;
        self.next_local += 1;
        self.scopes
            .last_mut()
            .expect("scope stack underflow")
            .insert(name.to_string(), slot);
        Some(slot)
    }

    fn declare_temp_local(&mut self) -> u16 {
        let slot = self.next_local as u16;
        self.next_local += 1;
        slot
    }

    fn resolve_local(&self, name: &str) -> Option<u16> {
        for scope in self.scopes.iter().rev() {
            if let Some(slot) = scope.get(name) {
                return Some(*slot);
            }
        }
        None
    }

    fn compile_pattern_value(
        &mut self,
        pat: &Pattern,
        span: crate::core::span::Span,
    ) -> Result<(), VmCompileError> {
        match pat {
            Pattern::Null => self.chunk.write(OpCode::Null, Some(span)),
            Pattern::Bool(true) => self.chunk.write(OpCode::True, Some(span)),
            Pattern::Bool(false) => self.chunk.write(OpCode::False, Some(span)),
            Pattern::Number(n) => {
                let idx = self.chunk.add_constant(Value::number(*n));
                self.chunk.write(OpCode::Constant(idx), Some(span));
            }
            Pattern::Str(s) | Pattern::IStr(s) => {
                let idx = self.chunk.add_constant(Value::str(s.as_str()));
                self.chunk.write(OpCode::Constant(idx), Some(span));
            }
            Pattern::Wildcard => {
                return Err(VmCompileError::new(
                    "Wildcard pattern should be handled separately",
                    Some(span),
                ));
            }
        }
        Ok(())
    }
}

// ends_with_return is now defined at the top of the file.
