//! AST → Cranelift IR lowering.
//!
//! Translates a `FnExpr` into native code via Cranelift's `FunctionBuilder`.
//! Expressions that can't be compiled (streams, parallel, events, etc.)
//! cause the function to bail with `JitError::Unsupported`, signaling the
//! caller to fall back to the tree-walk executor for that route.

use std::collections::HashMap;

use cranelift_codegen::ir::{self, BlockArg, InstBuilder, MemFlags, types};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::JITModule;
use cranelift_module::{FuncId, Linkage, Module};

use crate::compiler::ast::*;
use crate::runtime::functions::FunctionRegistry;
use crate::runtime::value::Value;

use super::JitFnPtr;
use super::abi;
use super::error::JitError;

/// Compile a single FnExpr (route handler) to a native function pointer.
pub fn compile_fn_expr(
    module: &mut JITModule,
    fn_expr: &FnExpr,
    _funcs: &FunctionRegistry,
) -> Result<JitFnPtr, JitError> {
    let pointer_type = module.target_config().pointer_type();
    let sig = abi::jit_fn_signature(pointer_type);

    let func_name = format!("route_{:x}_{:x}", fn_expr.span.start, fn_expr.span.end);
    let func_id = module.declare_function(&func_name, Linkage::Local, &sig)?;

    // Declare runtime trampoline imports.
    let binop_sig = abi::binary_op_signature(pointer_type);

    let rt_add_id = module.declare_function("rt_value_add", Linkage::Import, &binop_sig)?;
    let rt_sub_id = module.declare_function("rt_value_sub", Linkage::Import, &binop_sig)?;
    let rt_mul_id = module.declare_function("rt_value_mul", Linkage::Import, &binop_sig)?;
    let rt_div_id = module.declare_function("rt_value_div", Linkage::Import, &binop_sig)?;
    let rt_mod_id = module.declare_function("rt_value_mod", Linkage::Import, &binop_sig)?;
    let rt_eq_id = module.declare_function("rt_value_eq", Linkage::Import, &binop_sig)?;
    let rt_lt_id = module.declare_function("rt_value_lt", Linkage::Import, &binop_sig)?;
    let rt_gt_id = module.declare_function("rt_value_gt", Linkage::Import, &binop_sig)?;

    let rt_make_string_id = module.declare_function(
        "rt_make_string",
        Linkage::Import,
        &abi::make_string_signature(pointer_type),
    )?;
    let rt_make_list_id = module.declare_function(
        "rt_make_list",
        Linkage::Import,
        &abi::make_list_signature(pointer_type),
    )?;
    let rt_make_map_id = module.declare_function(
        "rt_make_map",
        Linkage::Import,
        &abi::make_map_signature(pointer_type),
    )?;
    let rt_get_member_id = module.declare_function(
        "rt_get_member",
        Linkage::Import,
        &abi::get_member_signature(pointer_type),
    )?;
    let rt_get_index_id = module.declare_function(
        "rt_get_index",
        Linkage::Import,
        &abi::get_index_signature(pointer_type),
    )?;
    let rt_call_builtin_id = module.declare_function(
        "rt_call_builtin",
        Linkage::Import,
        &abi::call_builtin_signature(pointer_type),
    )?;
    let rt_call_method_id = module.declare_function(
        "rt_call_method",
        Linkage::Import,
        &abi::call_method_signature(pointer_type),
    )?;
    let rt_concat_strings_id = module.declare_function(
        "rt_concat_strings",
        Linkage::Import,
        &abi::concat_strings_signature(pointer_type),
    )?;

    let mut ctx = module.make_context();
    ctx.func.signature = sig;

    let mut fb_ctx = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);

    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);

    // Extract function parameters: ctx_ptr, args_ptr, nargs
    let ctx_ptr = builder.block_params(entry)[0]; // *mut JitContext
    let args_ptr = builder.block_params(entry)[1]; // *const u64
    let _nargs = builder.block_params(entry)[2]; // u32

    // Set up local variables for FnExpr params.
    // Route handler params are loaded from the args array.
    let mut locals: HashMap<String, Variable> = HashMap::new();

    for (i, param) in fn_expr.params.iter().enumerate() {
        let var = builder.declare_var(types::I64);

        // Load param from args array: args_ptr[i]
        let offset = (i * 8) as i32;
        let val = builder
            .ins()
            .load(types::I64, MemFlags::trusted(), args_ptr, offset);
        builder.def_var(var, val);

        locals.insert(param.name.clone(), var);
    }

    // Import runtime function references into this function.
    let rt_add_ref = module.declare_func_in_func(rt_add_id, builder.func);
    let rt_sub_ref = module.declare_func_in_func(rt_sub_id, builder.func);
    let rt_mul_ref = module.declare_func_in_func(rt_mul_id, builder.func);
    let rt_div_ref = module.declare_func_in_func(rt_div_id, builder.func);
    let rt_mod_ref = module.declare_func_in_func(rt_mod_id, builder.func);
    let rt_eq_ref = module.declare_func_in_func(rt_eq_id, builder.func);
    let rt_lt_ref = module.declare_func_in_func(rt_lt_id, builder.func);
    let rt_gt_ref = module.declare_func_in_func(rt_gt_id, builder.func);
    let rt_make_string_ref = module.declare_func_in_func(rt_make_string_id, builder.func);
    let rt_make_list_ref = module.declare_func_in_func(rt_make_list_id, builder.func);
    let rt_make_map_ref = module.declare_func_in_func(rt_make_map_id, builder.func);
    let rt_get_member_ref = module.declare_func_in_func(rt_get_member_id, builder.func);
    let rt_get_index_ref = module.declare_func_in_func(rt_get_index_id, builder.func);
    let rt_call_builtin_ref = module.declare_func_in_func(rt_call_builtin_id, builder.func);
    let rt_call_method_ref = module.declare_func_in_func(rt_call_method_id, builder.func);
    let rt_concat_strings_ref = module.declare_func_in_func(rt_concat_strings_id, builder.func);

    let rt_refs = RuntimeRefs {
        add: rt_add_ref,
        sub: rt_sub_ref,
        mul: rt_mul_ref,
        div: rt_div_ref,
        mod_: rt_mod_ref,
        eq: rt_eq_ref,
        lt: rt_lt_ref,
        gt: rt_gt_ref,
        make_string: rt_make_string_ref,
        make_list: rt_make_list_ref,
        make_map: rt_make_map_ref,
        get_member: rt_get_member_ref,
        get_index: rt_get_index_ref,
        call_builtin: rt_call_builtin_ref,
        call_method: rt_call_method_ref,
        concat_strings: rt_concat_strings_ref,
    };

    let empty_user_fns: HashMap<String, ir::FuncRef> = HashMap::new();
    let mut compiler = FnCompiler {
        builder: &mut builder,
        locals: &mut locals,
        ctx_ptr,
        rt: &rt_refs,
        pointer_type,
        user_fn_refs: &empty_user_fns,
    };

    // Compile the function body.
    let result = compiler.compile_block(&fn_expr.body)?;

    // Return the result.
    compiler.builder.ins().return_(&[result]);

    builder.finalize();

    module
        .define_function(func_id, &mut ctx)
        .map_err(|e| JitError::Codegen(e.to_string()))?;

    module.clear_context(&mut ctx);
    module
        .finalize_definitions()
        .map_err(|e| JitError::Codegen(e.to_string()))?;

    let code_ptr = module.get_finalized_function(func_id);
    let fn_ptr: JitFnPtr = unsafe { std::mem::transmute(code_ptr) };

    Ok(fn_ptr)
}

/// References to imported runtime trampoline functions.
struct RuntimeRefs {
    add: ir::FuncRef,
    sub: ir::FuncRef,
    mul: ir::FuncRef,
    div: ir::FuncRef,
    mod_: ir::FuncRef,
    eq: ir::FuncRef,
    lt: ir::FuncRef,
    gt: ir::FuncRef,
    make_string: ir::FuncRef,
    make_list: ir::FuncRef,
    make_map: ir::FuncRef,
    get_member: ir::FuncRef,
    get_index: ir::FuncRef,
    call_builtin: ir::FuncRef,
    call_method: ir::FuncRef,
    concat_strings: ir::FuncRef,
}

/// Stateful compiler for a single function body.
struct FnCompiler<'a, 'b> {
    builder: &'a mut FunctionBuilder<'b>,
    locals: &'a mut HashMap<String, Variable>,
    ctx_ptr: ir::Value,
    rt: &'a RuntimeRefs,
    pointer_type: ir::Type,
    /// JIT-compiled user function refs for direct native calls.
    user_fn_refs: &'a HashMap<String, ir::FuncRef>,
}

impl<'a, 'b> FnCompiler<'a, 'b> {
    /// Compile a block of statements. Returns the value of the last expression
    /// or the returned value. Falls back to null if the block is empty.
    fn compile_block(&mut self, block: &Block) -> Result<ir::Value, JitError> {
        let null_bits = Value::null().to_bits();
        let mut last = self.builder.ins().iconst(types::I64, null_bits as i64);

        for stmt in &block.stmts {
            last = self.compile_stmt(stmt)?;
        }

        Ok(last)
    }

    fn compile_stmt(&mut self, stmt: &Stmt) -> Result<ir::Value, JitError> {
        match stmt {
            Stmt::Let { name, init, .. } => {
                let val = self.compile_expr(&init.kind)?;
                let var = self.builder.declare_var(types::I64);
                self.builder.def_var(var, val);
                self.locals.insert(name.clone(), var);
                Ok(val)
            }
            Stmt::Return { value, .. } => {
                let val = self.compile_expr(&value.kind)?;
                self.builder.ins().return_(&[val]);
                // Create an unreachable block for any statements after return.
                let after = self.builder.create_block();
                self.builder.switch_to_block(after);
                self.builder.seal_block(after);
                let null_bits = Value::null().to_bits();
                Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
            }
            Stmt::Expr { expr, .. } => self.compile_expr(&expr.kind),
            Stmt::If {
                cond, then_, else_, ..
            } => self.compile_if(cond, then_, else_.as_ref()),
            Stmt::While { cond, body, .. } => self.compile_while(cond, body),
            Stmt::Block(block) => self.compile_block(block),
            Stmt::Break { .. } | Stmt::Continue { .. } => {
                // TODO: implement break/continue with block params
                Err(JitError::Unsupported("break/continue".into()))
            }
            // Features that always fall back to executor
            Stmt::Emit { .. }
            | Stmt::EmitFrom { .. }
            | Stmt::EmitEvent { .. }
            | Stmt::Parallel { .. }
            | Stmt::Defer { .. }
            | Stmt::Throw { .. }
            | Stmt::ForIn { .. }
            | Stmt::Loop { .. }
            | Stmt::SetHeaders { .. }
            | Stmt::SetCookies { .. } => Err(JitError::Unsupported(format!(
                "statement not supported in JIT: {:?}",
                std::mem::discriminant(stmt)
            ))),
        }
    }

    fn compile_expr(&mut self, kind: &ExprKind) -> Result<ir::Value, JitError> {
        match kind {
            ExprKind::Null => {
                let bits = Value::null().to_bits();
                Ok(self.builder.ins().iconst(types::I64, bits as i64))
            }
            ExprKind::Bool(b) => {
                let bits = Value::bool_(*b).to_bits();
                Ok(self.builder.ins().iconst(types::I64, bits as i64))
            }
            ExprKind::Number(n) => {
                let bits = Value::number(*n).to_bits();
                Ok(self.builder.ins().iconst(types::I64, bits as i64))
            }
            ExprKind::Ident(name) => {
                if let Some(&var) = self.locals.get(name.as_str()) {
                    Ok(self.builder.use_var(var))
                } else {
                    Err(JitError::Unsupported(format!(
                        "unresolved variable: {name}"
                    )))
                }
            }
            ExprKind::Binary(lhs, op, rhs) => {
                let l = self.compile_expr(&lhs.kind)?;
                let r = self.compile_expr(&rhs.kind)?;
                self.compile_binop(l, *op, r)
            }
            ExprKind::Unary(op, expr) => {
                let val = self.compile_expr(&expr.kind)?;
                self.compile_unaryop(*op, val)
            }
            ExprKind::Assign(name, expr) => {
                let val = self.compile_expr(&expr.kind)?;
                if let Some(&var) = self.locals.get(name.as_str()) {
                    self.builder.def_var(var, val);
                    Ok(val)
                } else {
                    Err(JitError::Unsupported(format!(
                        "assign to unresolved variable: {name}"
                    )))
                }
            }
            // Features that bail to executor
            ExprKind::Str(s) => self.compile_str_literal(s),
            ExprKind::InterpolatedStr(parts) => self.compile_interpolated_str(parts),
            ExprKind::Call(callee, args) => self.compile_call(callee, args),
            ExprKind::Member(obj, field) => self.compile_member(obj, field),
            ExprKind::Index(obj, idx) => self.compile_index(obj, idx),
            ExprKind::List(items) => self.compile_list(items),
            ExprKind::Map(entries) => self.compile_map(entries),
            ExprKind::Coalesce(a, b) => self.compile_coalesce(a, b),
            ExprKind::OptMember(obj, field) => {
                // Optional member: obj?.field — same as member but returns null on null obj
                self.compile_member(obj, field)
            }
            ExprKind::Catch(_, _)
            | ExprKind::Pipe(_, _)
            | ExprKind::Stream(_)
            | ExprKind::Lambda(_, _)
            | ExprKind::ParallelStream { .. }
            | ExprKind::Match { .. }
            | ExprKind::StructInit(_, _)
            | ExprKind::FieldAssign(_, _, _)
            | ExprKind::IndexAssign(_, _, _)
            | ExprKind::Html(_) => Err(JitError::Unsupported(format!(
                "expression not supported in JIT: {:?}",
                std::mem::discriminant(kind)
            ))),
        }
    }

    fn compile_binop(
        &mut self,
        l: ir::Value,
        op: BinOp,
        r: ir::Value,
    ) -> Result<ir::Value, JitError> {
        let func_ref = match op {
            BinOp::Add => self.rt.add,
            BinOp::Sub => self.rt.sub,
            BinOp::Mul => self.rt.mul,
            BinOp::Div => self.rt.div,
            BinOp::Eq => self.rt.eq,
            BinOp::Lt => self.rt.lt,
            BinOp::Gt => self.rt.gt,
            // Ne, Lte, Gte, And, Or — use combinations of base ops
            BinOp::Ne => {
                let eq_result = self.call_binary_rt(self.rt.eq, l, r);
                // Negate: if eq_result == TAG_TRUE → TAG_FALSE and vice versa
                return self.compile_not(eq_result);
            }
            BinOp::Lte => {
                // a <= b  ≡  a < b || a == b
                let lt = self.call_binary_rt(self.rt.lt, l, r);
                let eq = self.call_binary_rt(self.rt.eq, l, r);
                return self.compile_or(lt, eq);
            }
            BinOp::Gte => {
                // a >= b  ≡  a > b || a == b
                let gt = self.call_binary_rt(self.rt.gt, l, r);
                let eq = self.call_binary_rt(self.rt.eq, l, r);
                return self.compile_or(gt, eq);
            }
            BinOp::And => {
                // Short-circuit: if !truthy(l) → l, else → r
                // For now, use simple non-short-circuit version
                return self.compile_and(l, r);
            }
            BinOp::Or => {
                return self.compile_or(l, r);
            }
            BinOp::Mod => {
                return Ok(self.call_binary_rt(self.rt.mod_, l, r));
            }
        };

        Ok(self.call_binary_rt(func_ref, l, r))
    }

    /// Call a binary runtime trampoline: fn(ctx, a, b) -> u64
    fn call_binary_rt(&mut self, func_ref: ir::FuncRef, a: ir::Value, b: ir::Value) -> ir::Value {
        let call = self.builder.ins().call(func_ref, &[self.ctx_ptr, a, b]);
        self.builder.inst_results(call)[0]
    }

    fn compile_unaryop(&mut self, op: UnOp, val: ir::Value) -> Result<ir::Value, JitError> {
        match op {
            UnOp::Neg => {
                // Negate a number: flip sign bit in IEEE-754
                let sign_bit = self.builder.ins().iconst(types::I64, 1i64 << 63);
                Ok(self.builder.ins().bxor(val, sign_bit))
            }
            UnOp::Not => self.compile_not(val),
        }
    }

    /// Logical NOT: if val == TAG_TRUE → TAG_FALSE, else TAG_TRUE.
    fn compile_not(&mut self, val: ir::Value) -> Result<ir::Value, JitError> {
        let tag_true = self
            .builder
            .ins()
            .iconst(types::I64, Value::bool_(true).to_bits() as i64);
        let tag_false = self
            .builder
            .ins()
            .iconst(types::I64, Value::bool_(false).to_bits() as i64);

        let is_true = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::Equal, val, tag_true);
        Ok(self.builder.ins().select(is_true, tag_false, tag_true))
    }

    /// Logical AND (non-short-circuit for now): truthy(a) && truthy(b)
    fn compile_and(&mut self, a: ir::Value, b: ir::Value) -> Result<ir::Value, JitError> {
        // Simplified: if a is falsy return a, else return b
        let tag_false = self
            .builder
            .ins()
            .iconst(types::I64, Value::bool_(false).to_bits() as i64);
        let tag_null = self
            .builder
            .ins()
            .iconst(types::I64, Value::null().to_bits() as i64);

        let is_false = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::Equal, a, tag_false);
        let is_null = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::Equal, a, tag_null);
        let is_falsy = self.builder.ins().bor(is_false, is_null);
        Ok(self.builder.ins().select(is_falsy, a, b))
    }

    /// Logical OR (non-short-circuit for now): truthy(a) || truthy(b)
    fn compile_or(&mut self, a: ir::Value, b: ir::Value) -> Result<ir::Value, JitError> {
        // Simplified: if a is truthy return a, else return b
        let tag_false = self
            .builder
            .ins()
            .iconst(types::I64, Value::bool_(false).to_bits() as i64);
        let tag_null = self
            .builder
            .ins()
            .iconst(types::I64, Value::null().to_bits() as i64);

        let is_false = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::Equal, a, tag_false);
        let is_null = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::Equal, a, tag_null);
        let is_falsy = self.builder.ins().bor(is_false, is_null);
        Ok(self.builder.ins().select(is_falsy, b, a))
    }

    fn compile_if(
        &mut self,
        cond: &Expr,
        then_: &Block,
        else_: Option<&Block>,
    ) -> Result<ir::Value, JitError> {
        let cond_val = self.compile_expr(&cond.kind)?;

        // Check if cond is truthy (not null and not false)
        let tag_false = self
            .builder
            .ins()
            .iconst(types::I64, Value::bool_(false).to_bits() as i64);
        let tag_null = self
            .builder
            .ins()
            .iconst(types::I64, Value::null().to_bits() as i64);

        let is_false = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::Equal, cond_val, tag_false);
        let is_null = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::Equal, cond_val, tag_null);
        let is_falsy = self.builder.ins().bor(is_false, is_null);

        let then_block = self.builder.create_block();
        let else_block = self.builder.create_block();
        let merge_block = self.builder.create_block();
        self.builder.append_block_param(merge_block, types::I64);

        self.builder
            .ins()
            .brif(is_falsy, else_block, &[], then_block, &[]);

        // Then branch
        self.builder.switch_to_block(then_block);
        self.builder.seal_block(then_block);
        let then_val = self.compile_block(then_)?;
        self.builder
            .ins()
            .jump(merge_block, &[BlockArg::Value(then_val)]);

        // Else branch
        self.builder.switch_to_block(else_block);
        self.builder.seal_block(else_block);
        let else_val = if let Some(else_block_ast) = else_ {
            self.compile_block(else_block_ast)?
        } else {
            let null_bits = Value::null().to_bits();
            self.builder.ins().iconst(types::I64, null_bits as i64)
        };
        self.builder
            .ins()
            .jump(merge_block, &[BlockArg::Value(else_val)]);

        // Merge
        self.builder.switch_to_block(merge_block);
        self.builder.seal_block(merge_block);
        Ok(self.builder.block_params(merge_block)[0])
    }

    fn compile_while(&mut self, cond: &Expr, body: &Block) -> Result<ir::Value, JitError> {
        let header_block = self.builder.create_block();
        let body_block = self.builder.create_block();
        let exit_block = self.builder.create_block();

        self.builder.ins().jump(header_block, &[]);

        // Header: evaluate condition
        self.builder.switch_to_block(header_block);
        let cond_val = self.compile_expr(&cond.kind)?;

        let tag_false = self
            .builder
            .ins()
            .iconst(types::I64, Value::bool_(false).to_bits() as i64);
        let tag_null = self
            .builder
            .ins()
            .iconst(types::I64, Value::null().to_bits() as i64);

        let is_false = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::Equal, cond_val, tag_false);
        let is_null = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::Equal, cond_val, tag_null);
        let is_falsy = self.builder.ins().bor(is_false, is_null);

        self.builder
            .ins()
            .brif(is_falsy, exit_block, &[], body_block, &[]);

        // Body
        self.builder.switch_to_block(body_block);
        self.builder.seal_block(body_block);
        let _ = self.compile_block(body)?;
        self.builder.ins().jump(header_block, &[]);

        // Seal header after both predecessors (entry jump + back-edge) are known
        self.builder.seal_block(header_block);

        // Exit
        self.builder.switch_to_block(exit_block);
        self.builder.seal_block(exit_block);
        let null_bits = Value::null().to_bits();
        Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
    }

    // ── String literal ──────────────────────────────────────────────

    fn compile_str_literal(&mut self, s: &str) -> Result<ir::Value, JitError> {
        // Store string bytes as a data section and call rt_make_string(ctx, ptr, len)
        let bytes = s.as_bytes();
        let ptr_val = self.emit_static_bytes(bytes);
        let len_val = self.builder.ins().iconst(types::I32, bytes.len() as i64);
        let call = self
            .builder
            .ins()
            .call(self.rt.make_string, &[self.ctx_ptr, ptr_val, len_val]);
        Ok(self.builder.inst_results(call)[0])
    }

    // ── Interpolated string ─────────────────────────────────────────

    fn compile_interpolated_str(&mut self, parts: &[Expr]) -> Result<ir::Value, JitError> {
        if parts.is_empty() {
            return self.compile_str_literal("");
        }
        if parts.len() == 1 {
            // Single part: just compile it; if it's already a string, great; otherwise concat will stringify
            let val = self.compile_expr(&parts[0].kind)?;
            // Still call concat_strings with 1 element to ensure stringify
            let slot = self.emit_stack_array(&[val]);
            let count = self.builder.ins().iconst(types::I32, 1);
            let call = self
                .builder
                .ins()
                .call(self.rt.concat_strings, &[self.ctx_ptr, slot, count]);
            return Ok(self.builder.inst_results(call)[0]);
        }

        // Compile all parts, store in a stack array, call rt_concat_strings
        let mut vals = Vec::with_capacity(parts.len());
        for part in parts {
            vals.push(self.compile_expr(&part.kind)?);
        }
        let arr_ptr = self.emit_stack_array(&vals);
        let count = self.builder.ins().iconst(types::I32, vals.len() as i64);
        let call = self
            .builder
            .ins()
            .call(self.rt.concat_strings, &[self.ctx_ptr, arr_ptr, count]);
        Ok(self.builder.inst_results(call)[0])
    }

    // ── Function calls ──────────────────────────────────────────────

    fn compile_call(&mut self, callee: &Expr, args: &[Expr]) -> Result<ir::Value, JitError> {
        // Compile arguments into a stack array
        let mut arg_vals = Vec::with_capacity(args.len());
        for arg in args {
            arg_vals.push(self.compile_expr(&arg.kind)?);
        }

        match &callee.kind {
            ExprKind::Ident(name) => {
                // Check if this is a JIT-compiled user function → direct native call
                if let Some(&fn_ref) = self.user_fn_refs.get(name.as_str()) {
                    let args_ptr = self.emit_stack_array(&arg_vals);
                    let nargs = self.builder.ins().iconst(types::I32, arg_vals.len() as i64);
                    let call = self
                        .builder
                        .ins()
                        .call(fn_ref, &[self.ctx_ptr, args_ptr, nargs]);
                    return Ok(self.builder.inst_results(call)[0]);
                }
                // Fallback: call by name via rt_call_builtin(ctx, name_ptr, name_len, args_ptr, nargs)
                let name_bytes = name.as_bytes();
                let name_ptr = self.emit_static_bytes(name_bytes);
                let name_len = self
                    .builder
                    .ins()
                    .iconst(types::I32, name_bytes.len() as i64);
                let args_ptr = self.emit_stack_array(&arg_vals);
                let nargs = self.builder.ins().iconst(types::I32, arg_vals.len() as i64);
                let call = self.builder.ins().call(
                    self.rt.call_builtin,
                    &[self.ctx_ptr, name_ptr, name_len, args_ptr, nargs],
                );
                Ok(self.builder.inst_results(call)[0])
            }
            ExprKind::Member(obj, method) => {
                // Method call: rt_call_method(ctx, receiver, name_ptr, name_len, args_ptr, nargs)
                let receiver = self.compile_expr(&obj.kind)?;
                let method_bytes = method.as_bytes();
                let method_ptr = self.emit_static_bytes(method_bytes);
                let method_len = self
                    .builder
                    .ins()
                    .iconst(types::I32, method_bytes.len() as i64);
                let args_ptr = self.emit_stack_array(&arg_vals);
                let nargs = self.builder.ins().iconst(types::I32, arg_vals.len() as i64);
                let call = self.builder.ins().call(
                    self.rt.call_method,
                    &[
                        self.ctx_ptr,
                        receiver,
                        method_ptr,
                        method_len,
                        args_ptr,
                        nargs,
                    ],
                );
                Ok(self.builder.inst_results(call)[0])
            }
            _ => Err(JitError::Unsupported("dynamic callee".into())),
        }
    }

    // ── Member access ───────────────────────────────────────────────

    fn compile_member(&mut self, obj: &Expr, field: &str) -> Result<ir::Value, JitError> {
        let obj_val = self.compile_expr(&obj.kind)?;
        let field_bytes = field.as_bytes();
        let field_ptr = self.emit_static_bytes(field_bytes);
        let field_len = self
            .builder
            .ins()
            .iconst(types::I32, field_bytes.len() as i64);
        let call = self.builder.ins().call(
            self.rt.get_member,
            &[self.ctx_ptr, obj_val, field_ptr, field_len],
        );
        Ok(self.builder.inst_results(call)[0])
    }

    // ── Index access ────────────────────────────────────────────────

    fn compile_index(&mut self, obj: &Expr, idx: &Expr) -> Result<ir::Value, JitError> {
        let obj_val = self.compile_expr(&obj.kind)?;
        let idx_val = self.compile_expr(&idx.kind)?;
        let call = self
            .builder
            .ins()
            .call(self.rt.get_index, &[self.ctx_ptr, obj_val, idx_val]);
        Ok(self.builder.inst_results(call)[0])
    }

    // ── List literal ────────────────────────────────────────────────

    fn compile_list(&mut self, items: &[Expr]) -> Result<ir::Value, JitError> {
        let mut vals = Vec::with_capacity(items.len());
        for item in items {
            vals.push(self.compile_expr(&item.kind)?);
        }
        let arr_ptr = self.emit_stack_array(&vals);
        let count = self.builder.ins().iconst(types::I32, vals.len() as i64);
        let call = self
            .builder
            .ins()
            .call(self.rt.make_list, &[self.ctx_ptr, arr_ptr, count]);
        Ok(self.builder.inst_results(call)[0])
    }

    // ── Map literal ─────────────────────────────────────────────────

    fn compile_map(&mut self, entries: &[(MapKey, Expr)]) -> Result<ir::Value, JitError> {
        let mut key_vals = Vec::with_capacity(entries.len());
        let mut val_vals = Vec::with_capacity(entries.len());

        for (key, val_expr) in entries {
            // Convert key to a string Value
            let key_str = match key {
                MapKey::Ident(s) | MapKey::Str(s) => s.as_str(),
            };
            let key_val = self.compile_str_literal(key_str)?;
            key_vals.push(key_val);
            val_vals.push(self.compile_expr(&val_expr.kind)?);
        }

        let keys_ptr = self.emit_stack_array(&key_vals);
        let vals_ptr = self.emit_stack_array(&val_vals);
        let count = self.builder.ins().iconst(types::I32, entries.len() as i64);
        let call = self
            .builder
            .ins()
            .call(self.rt.make_map, &[self.ctx_ptr, keys_ptr, vals_ptr, count]);
        Ok(self.builder.inst_results(call)[0])
    }

    // ── Coalesce ────────────────────────────────────────────────────

    fn compile_coalesce(&mut self, a: &Expr, b: &Expr) -> Result<ir::Value, JitError> {
        // a ?? b: if a is null, return b
        let a_val = self.compile_expr(&a.kind)?;
        let tag_null = self
            .builder
            .ins()
            .iconst(types::I64, Value::null().to_bits() as i64);
        let is_null = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::Equal, a_val, tag_null);

        let then_block = self.builder.create_block();
        let else_block = self.builder.create_block();
        let merge_block = self.builder.create_block();
        self.builder.append_block_param(merge_block, types::I64);

        self.builder
            .ins()
            .brif(is_null, then_block, &[], else_block, &[]);

        // a is null → evaluate b
        self.builder.switch_to_block(then_block);
        self.builder.seal_block(then_block);
        let b_val = self.compile_expr(&b.kind)?;
        self.builder
            .ins()
            .jump(merge_block, &[BlockArg::Value(b_val)]);

        // a is not null → use a
        self.builder.switch_to_block(else_block);
        self.builder.seal_block(else_block);
        self.builder
            .ins()
            .jump(merge_block, &[BlockArg::Value(a_val)]);

        self.builder.switch_to_block(merge_block);
        self.builder.seal_block(merge_block);
        Ok(self.builder.block_params(merge_block)[0])
    }

    // ── Helpers ─────────────────────────────────────────────────────

    /// Emit a stack-allocated array of u64 values and return a pointer to it.
    fn emit_stack_array(&mut self, vals: &[ir::Value]) -> ir::Value {
        if vals.is_empty() {
            // Return a null pointer for empty arrays
            return self.builder.ins().iconst(self.pointer_type, 0);
        }
        let size = (vals.len() * 8) as u32;
        let slot = self.builder.create_sized_stack_slot(ir::StackSlotData::new(
            ir::StackSlotKind::ExplicitSlot,
            size,
            3, // align_shift=3 → 8-byte alignment for u64 elements
        ));
        let base = self.builder.ins().stack_addr(self.pointer_type, slot, 0);
        for (i, &val) in vals.iter().enumerate() {
            let offset = (i * 8) as i32;
            self.builder
                .ins()
                .store(MemFlags::trusted(), val, base, offset);
        }
        base
    }

    /// Emit static byte data and return a pointer to it.
    /// Uses a global data section for the bytes (leaked for now – they live as long as the JIT module).
    fn emit_static_bytes(&mut self, bytes: &[u8]) -> ir::Value {
        // For simplicity, materialize the string data as a sequence of iconst + store
        // into a stack slot. This avoids needing to create a data section.
        if bytes.is_empty() {
            return self.builder.ins().iconst(self.pointer_type, 0);
        }
        let size = bytes.len() as u32;
        let slot = self.builder.create_sized_stack_slot(ir::StackSlotData::new(
            ir::StackSlotKind::ExplicitSlot,
            size,
            0,
        ));
        let base = self.builder.ins().stack_addr(self.pointer_type, slot, 0);

        // Store bytes in 8-byte chunks for efficiency
        let mut offset = 0usize;
        while offset + 8 <= bytes.len() {
            let chunk = u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
            let v = self.builder.ins().iconst(types::I64, chunk as i64);
            self.builder
                .ins()
                .store(MemFlags::trusted(), v, base, offset as i32);
            offset += 8;
        }
        // Remaining bytes (< 8)
        for &b in &bytes[offset..] {
            let v = self.builder.ins().iconst(types::I8, b as i64);
            self.builder
                .ins()
                .store(MemFlags::trusted(), v, base, offset as i32);
            offset += 1;
        }
        base
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Pre-check: can a function body be JIT-compiled?
// ═══════════════════════════════════════════════════════════════════════════

/// Returns true if every node in the block is JIT-supported.
pub fn can_jit_block(block: &Block) -> bool {
    block.stmts.iter().all(can_jit_stmt)
}

fn can_jit_stmt(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Let { init, .. } => can_jit_expr(&init.kind),
        Stmt::Return { value, .. } => can_jit_expr(&value.kind),
        Stmt::Expr { expr, .. } => can_jit_expr(&expr.kind),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            can_jit_expr(&cond.kind)
                && can_jit_block(then_)
                && else_.as_ref().map_or(true, |b| can_jit_block(b))
        }
        Stmt::While { cond, body, .. } => can_jit_expr(&cond.kind) && can_jit_block(body),
        Stmt::Block(block) => can_jit_block(block),
        _ => false,
    }
}

fn can_jit_expr(kind: &ExprKind) -> bool {
    match kind {
        ExprKind::Null | ExprKind::Bool(_) | ExprKind::Number(_) | ExprKind::Ident(_) => true,
        ExprKind::Binary(l, _, r) => can_jit_expr(&l.kind) && can_jit_expr(&r.kind),
        ExprKind::Unary(_, e) => can_jit_expr(&e.kind),
        ExprKind::Assign(_, e) => can_jit_expr(&e.kind),
        ExprKind::Str(_) => true,
        ExprKind::InterpolatedStr(parts) => parts.iter().all(|p| can_jit_expr(&p.kind)),
        ExprKind::Call(callee, args) => {
            can_jit_expr(&callee.kind) && args.iter().all(|a| can_jit_expr(&a.kind))
        }
        ExprKind::Member(obj, _) | ExprKind::OptMember(obj, _) => can_jit_expr(&obj.kind),
        ExprKind::Index(obj, idx) => can_jit_expr(&obj.kind) && can_jit_expr(&idx.kind),
        ExprKind::List(items) => items.iter().all(|i| can_jit_expr(&i.kind)),
        ExprKind::Map(entries) => entries.iter().all(|(_, v)| can_jit_expr(&v.kind)),
        ExprKind::Coalesce(a, b) => can_jit_expr(&a.kind) && can_jit_expr(&b.kind),
        _ => false,
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Define a function body in the module (shared by route handlers & user fns)
// ═══════════════════════════════════════════════════════════════════════════

/// Define a function body (route handler or user function) in the module.
/// The function must have been previously declared via `module.declare_function`.
/// Does NOT call `finalize_definitions` — caller is responsible for that.
pub fn define_fn_body(
    module: &mut impl Module,
    func_id: FuncId,
    params: &[Param],
    body: &Block,
    user_fn_ids: &HashMap<String, FuncId>,
) -> Result<(), JitError> {
    let pointer_type = module.target_config().pointer_type();
    let sig = abi::jit_fn_signature(pointer_type);

    // Declare runtime trampoline imports.
    let binop_sig = abi::binary_op_signature(pointer_type);

    let rt_add_id = module.declare_function("rt_value_add", Linkage::Import, &binop_sig)?;
    let rt_sub_id = module.declare_function("rt_value_sub", Linkage::Import, &binop_sig)?;
    let rt_mul_id = module.declare_function("rt_value_mul", Linkage::Import, &binop_sig)?;
    let rt_div_id = module.declare_function("rt_value_div", Linkage::Import, &binop_sig)?;
    let rt_mod_id = module.declare_function("rt_value_mod", Linkage::Import, &binop_sig)?;
    let rt_eq_id = module.declare_function("rt_value_eq", Linkage::Import, &binop_sig)?;
    let rt_lt_id = module.declare_function("rt_value_lt", Linkage::Import, &binop_sig)?;
    let rt_gt_id = module.declare_function("rt_value_gt", Linkage::Import, &binop_sig)?;

    let rt_make_string_id = module.declare_function(
        "rt_make_string",
        Linkage::Import,
        &abi::make_string_signature(pointer_type),
    )?;
    let rt_make_list_id = module.declare_function(
        "rt_make_list",
        Linkage::Import,
        &abi::make_list_signature(pointer_type),
    )?;
    let rt_make_map_id = module.declare_function(
        "rt_make_map",
        Linkage::Import,
        &abi::make_map_signature(pointer_type),
    )?;
    let rt_get_member_id = module.declare_function(
        "rt_get_member",
        Linkage::Import,
        &abi::get_member_signature(pointer_type),
    )?;
    let rt_get_index_id = module.declare_function(
        "rt_get_index",
        Linkage::Import,
        &abi::get_index_signature(pointer_type),
    )?;
    let rt_call_builtin_id = module.declare_function(
        "rt_call_builtin",
        Linkage::Import,
        &abi::call_builtin_signature(pointer_type),
    )?;
    let rt_call_method_id = module.declare_function(
        "rt_call_method",
        Linkage::Import,
        &abi::call_method_signature(pointer_type),
    )?;
    let rt_concat_strings_id = module.declare_function(
        "rt_concat_strings",
        Linkage::Import,
        &abi::concat_strings_signature(pointer_type),
    )?;

    let mut ctx = module.make_context();
    ctx.func.signature = sig;

    let mut fb_ctx = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);

    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);

    let ctx_ptr = builder.block_params(entry)[0];
    let args_ptr = builder.block_params(entry)[1];
    let _nargs = builder.block_params(entry)[2];

    // Set up local variables for function params (loaded from args array).
    let mut locals: HashMap<String, Variable> = HashMap::new();
    for (i, param) in params.iter().enumerate() {
        let var = builder.declare_var(types::I64);
        let offset = (i * 8) as i32;
        let val = builder
            .ins()
            .load(types::I64, MemFlags::trusted(), args_ptr, offset);
        builder.def_var(var, val);
        locals.insert(param.name.clone(), var);
    }

    // Import runtime function references.
    let rt_add_ref = module.declare_func_in_func(rt_add_id, builder.func);
    let rt_sub_ref = module.declare_func_in_func(rt_sub_id, builder.func);
    let rt_mul_ref = module.declare_func_in_func(rt_mul_id, builder.func);
    let rt_div_ref = module.declare_func_in_func(rt_div_id, builder.func);
    let rt_mod_ref = module.declare_func_in_func(rt_mod_id, builder.func);
    let rt_eq_ref = module.declare_func_in_func(rt_eq_id, builder.func);
    let rt_lt_ref = module.declare_func_in_func(rt_lt_id, builder.func);
    let rt_gt_ref = module.declare_func_in_func(rt_gt_id, builder.func);
    let rt_make_string_ref = module.declare_func_in_func(rt_make_string_id, builder.func);
    let rt_make_list_ref = module.declare_func_in_func(rt_make_list_id, builder.func);
    let rt_make_map_ref = module.declare_func_in_func(rt_make_map_id, builder.func);
    let rt_get_member_ref = module.declare_func_in_func(rt_get_member_id, builder.func);
    let rt_get_index_ref = module.declare_func_in_func(rt_get_index_id, builder.func);
    let rt_call_builtin_ref = module.declare_func_in_func(rt_call_builtin_id, builder.func);
    let rt_call_method_ref = module.declare_func_in_func(rt_call_method_id, builder.func);
    let rt_concat_strings_ref = module.declare_func_in_func(rt_concat_strings_id, builder.func);

    let rt_refs = RuntimeRefs {
        add: rt_add_ref,
        sub: rt_sub_ref,
        mul: rt_mul_ref,
        div: rt_div_ref,
        mod_: rt_mod_ref,
        eq: rt_eq_ref,
        lt: rt_lt_ref,
        gt: rt_gt_ref,
        make_string: rt_make_string_ref,
        make_list: rt_make_list_ref,
        make_map: rt_make_map_ref,
        get_member: rt_get_member_ref,
        get_index: rt_get_index_ref,
        call_builtin: rt_call_builtin_ref,
        call_method: rt_call_method_ref,
        concat_strings: rt_concat_strings_ref,
    };

    // Import user function references for direct calls.
    let mut user_fn_refs: HashMap<String, ir::FuncRef> = HashMap::new();
    for (name, &uid) in user_fn_ids {
        let fref = module.declare_func_in_func(uid, builder.func);
        user_fn_refs.insert(name.clone(), fref);
    }

    let mut compiler = FnCompiler {
        builder: &mut builder,
        locals: &mut locals,
        ctx_ptr,
        rt: &rt_refs,
        pointer_type,
        user_fn_refs: &user_fn_refs,
    };

    let result = compiler.compile_block(body)?;
    compiler.builder.ins().return_(&[result]);
    builder.finalize();

    module
        .define_function(func_id, &mut ctx)
        .map_err(|e| JitError::Codegen(e.to_string()))?;
    module.clear_context(&mut ctx);

    Ok(())
}
