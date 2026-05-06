//! AST → Cranelift IR lowering.
//!
//! Translates a `FnExpr` into native code via Cranelift's `FunctionBuilder`.
//! Expressions that can't be compiled (streams, parallel, events, etc.)
//! cause the function to bail with `JitError::Unsupported`, signaling the
//! caller to fall back to the tree-walk executor for that route.

use std::collections::{HashMap, HashSet};

use cranelift_codegen::ir::{self, BlockArg, InstBuilder, MemFlags, types};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::JITModule;
use cranelift_module::{FuncId, Linkage, Module};

use ryo_compiler::ast::*;
use ryo_value::functions::FunctionRegistry;
use ryo_value::value::Value;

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
    let rt_eq_id = module.declare_function("rt_value_eq", Linkage::Import, &binop_sig)?;
    let rt_call_memo_id = module.declare_function(
        "rt_call_memo",
        Linkage::Import,
        &abi::call_fn_signature(pointer_type),
    )?;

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
    let rt_iter_len_id = module.declare_function(
        "rt_iter_len",
        Linkage::Import,
        &abi::iter_len_signature(pointer_type),
    )?;
    let rt_iter_get_id = module.declare_function(
        "rt_iter_get",
        Linkage::Import,
        &abi::iter_get_signature(pointer_type),
    )?;
    let rt_struct_init_id = module.declare_function(
        "rt_struct_init",
        Linkage::Import,
        &abi::struct_init_signature(pointer_type),
    )?;
    let rt_field_assign_id = module.declare_function(
        "rt_field_assign",
        Linkage::Import,
        &abi::field_assign_signature(pointer_type),
    )?;
    let rt_index_assign_id = module.declare_function(
        "rt_index_assign",
        Linkage::Import,
        &abi::index_assign_signature(pointer_type),
    )?;
    let rt_set_header_id = module.declare_function(
        "rt_set_header",
        Linkage::Import,
        &abi::set_header_signature(pointer_type),
    )?;
    let rt_set_cookie_id = module.declare_function(
        "rt_set_cookie",
        Linkage::Import,
        &abi::set_cookie_signature(pointer_type),
    )?;
    let rt_throw_id = module.declare_function(
        "rt_throw",
        Linkage::Import,
        &abi::throw_signature(pointer_type),
    )?;
    let rt_check_thrown_id = module.declare_function(
        "rt_check_thrown",
        Linkage::Import,
        &abi::check_thrown_signature(pointer_type),
    )?;
    let rt_clear_thrown_id = module.declare_function(
        "rt_clear_thrown",
        Linkage::Import,
        &abi::check_thrown_signature(pointer_type),
    )?;
    let rt_match_eq_id = module.declare_function(
        "rt_match_eq",
        Linkage::Import,
        &abi::match_eq_signature(pointer_type),
    )?;
    let rt_lookup_injected_id = module.declare_function(
        "rt_lookup_injected",
        Linkage::Import,
        &abi::lookup_injected_signature(pointer_type),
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
    let rt_eq_ref = module.declare_func_in_func(rt_eq_id, builder.func);
    let rt_make_string_ref = module.declare_func_in_func(rt_make_string_id, builder.func);
    let rt_make_list_ref = module.declare_func_in_func(rt_make_list_id, builder.func);
    let rt_make_map_ref = module.declare_func_in_func(rt_make_map_id, builder.func);
    let rt_get_member_ref = module.declare_func_in_func(rt_get_member_id, builder.func);
    let rt_get_index_ref = module.declare_func_in_func(rt_get_index_id, builder.func);
    let rt_call_builtin_ref = module.declare_func_in_func(rt_call_builtin_id, builder.func);
    let rt_call_method_ref = module.declare_func_in_func(rt_call_method_id, builder.func);
    let rt_concat_strings_ref = module.declare_func_in_func(rt_concat_strings_id, builder.func);
    let rt_iter_len_ref = module.declare_func_in_func(rt_iter_len_id, builder.func);
    let rt_iter_get_ref = module.declare_func_in_func(rt_iter_get_id, builder.func);
    let rt_struct_init_ref = module.declare_func_in_func(rt_struct_init_id, builder.func);
    let rt_field_assign_ref = module.declare_func_in_func(rt_field_assign_id, builder.func);
    let rt_index_assign_ref = module.declare_func_in_func(rt_index_assign_id, builder.func);
    let rt_set_header_ref = module.declare_func_in_func(rt_set_header_id, builder.func);
    let rt_set_cookie_ref = module.declare_func_in_func(rt_set_cookie_id, builder.func);
    let rt_throw_ref = module.declare_func_in_func(rt_throw_id, builder.func);
    let rt_check_thrown_ref = module.declare_func_in_func(rt_check_thrown_id, builder.func);
    let rt_clear_thrown_ref = module.declare_func_in_func(rt_clear_thrown_id, builder.func);
    let rt_match_eq_ref = module.declare_func_in_func(rt_match_eq_id, builder.func);
    let rt_call_memo_ref = module.declare_func_in_func(rt_call_memo_id, builder.func);
    let rt_lookup_injected_ref = module.declare_func_in_func(rt_lookup_injected_id, builder.func);

    let rt_refs = RuntimeRefs {
        add: rt_add_ref,
        eq: rt_eq_ref,
        make_string: rt_make_string_ref,
        make_list: rt_make_list_ref,
        make_map: rt_make_map_ref,
        get_member: rt_get_member_ref,
        get_index: rt_get_index_ref,
        call_builtin: rt_call_builtin_ref,
        call_method: rt_call_method_ref,
        concat_strings: rt_concat_strings_ref,
        iter_len: rt_iter_len_ref,
        iter_get: rt_iter_get_ref,
        struct_init: rt_struct_init_ref,
        field_assign: rt_field_assign_ref,
        index_assign: rt_index_assign_ref,
        set_header: rt_set_header_ref,
        set_cookie: rt_set_cookie_ref,
        throw: rt_throw_ref,
        check_thrown: rt_check_thrown_ref,
        clear_thrown: rt_clear_thrown_ref,
        match_eq: rt_match_eq_ref,
        call_memo: rt_call_memo_ref,
        lookup_injected: rt_lookup_injected_ref,
    };

    let empty_user_fns: HashMap<String, ir::FuncRef> = HashMap::new();
    let empty_user_fn_arities: HashMap<String, usize> = HashMap::new();
    let empty_memo_fns: HashMap<String, usize> = HashMap::new();
    let empty_inlinable: HashMap<String, (Vec<Param>, Block)> = HashMap::new();
    let empty_numeric_fns: HashSet<String> = HashSet::new();
    let mut compiler = FnCompiler {
        builder: &mut builder,
        locals: &mut locals,
        ctx_ptr,
        rt: &rt_refs,
        pointer_type,
        user_fn_refs: &empty_user_fns,
        user_fn_arities: &empty_user_fn_arities,
        memo_fn_indices: &empty_memo_fns,
        inlinable_fns: &empty_inlinable,
        inline_depth: 0,
        numeric_fns: &empty_numeric_fns,
        break_block: None,
        continue_block: None,
        return_merge: None,
        numeric_locals: HashSet::new(),
        throw_target: None,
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
    eq: ir::FuncRef,
    make_string: ir::FuncRef,
    make_list: ir::FuncRef,
    make_map: ir::FuncRef,
    get_member: ir::FuncRef,
    get_index: ir::FuncRef,
    call_builtin: ir::FuncRef,
    call_method: ir::FuncRef,
    concat_strings: ir::FuncRef,
    iter_len: ir::FuncRef,
    iter_get: ir::FuncRef,
    struct_init: ir::FuncRef,
    field_assign: ir::FuncRef,
    index_assign: ir::FuncRef,
    set_header: ir::FuncRef,
    set_cookie: ir::FuncRef,
    throw: ir::FuncRef,
    check_thrown: ir::FuncRef,
    clear_thrown: ir::FuncRef,
    match_eq: ir::FuncRef,
    call_memo: ir::FuncRef,
    lookup_injected: ir::FuncRef,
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
    /// Non-memo user function name → arity (for direct-arg calling convention).
    user_fn_arities: &'a HashMap<String, usize>,
    /// Memo function name → fn_idx (calls routed through rt_call_memo).
    memo_fn_indices: &'a HashMap<String, usize>,
    /// Small user functions eligible for inlining: name → (params, body).
    inlinable_fns: &'a HashMap<String, (Vec<Param>, Block)>,
    /// Current inlining depth (prevents recursive blowup).
    inline_depth: u8,
    /// User functions proven to only return numeric values.
    numeric_fns: &'a HashSet<String>,
    /// Target block for `break` statements (exit of enclosing loop).
    break_block: Option<ir::Block>,
    /// Target block for `continue` statements (header of enclosing loop).
    continue_block: Option<ir::Block>,
    /// When inlining a function with `return` stmts, `return` jumps here
    /// instead of emitting a Cranelift `return` instruction.
    return_merge: Option<ir::Block>,
    /// Variables known to hold numeric values (for skipping Add type guards).
    numeric_locals: HashSet<String>,
    /// Target block when a throw is detected after a call.
    /// `None` → emit early return (propagate throw to caller).
    /// `Some(block)` → jump to catch handler block (inside a `catch` expr).
    throw_target: Option<ir::Block>,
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
                // If init is null, this may be a parser-injected placeholder for
                // query params, path params, headers, or cookies. Call the runtime
                // trampoline to look up the real injected value (returns null if
                // no injection exists for this name).
                let val = if matches!(init.kind, ExprKind::Null) {
                    let bytes = name.as_bytes();
                    let ptr_val = self.emit_static_bytes(bytes);
                    let len_val = self.builder.ins().iconst(types::I32, bytes.len() as i64);
                    let call = self
                        .builder
                        .ins()
                        .call(self.rt.lookup_injected, &[self.ctx_ptr, ptr_val, len_val]);
                    self.builder.inst_results(call)[0]
                } else {
                    // Track numeric status before compiling (for Add fast-path).
                    if self.is_provably_numeric(&init.kind) {
                        self.numeric_locals.insert(name.clone());
                    }
                    self.compile_expr(&init.kind)?
                };
                let var = self.builder.declare_var(types::I64);
                self.builder.def_var(var, val);
                self.locals.insert(name.clone(), var);
                Ok(val)
            }
            Stmt::Return { value, .. } => {
                let val = self.compile_expr(&value.kind)?;
                if let Some(merge) = self.return_merge {
                    self.builder.ins().jump(merge, &[BlockArg::Value(val)]);
                } else {
                    self.builder.ins().return_(&[val]);
                }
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
            Stmt::Break { .. } => {
                if let Some(exit) = self.break_block {
                    self.builder.ins().jump(exit, &[]);
                    let after = self.builder.create_block();
                    self.builder.switch_to_block(after);
                    self.builder.seal_block(after);
                    let null_bits = Value::null().to_bits();
                    Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
                } else {
                    Err(JitError::Unsupported("break outside loop".into()))
                }
            }
            Stmt::Continue { .. } => {
                if let Some(header) = self.continue_block {
                    self.builder.ins().jump(header, &[]);
                    let after = self.builder.create_block();
                    self.builder.switch_to_block(after);
                    self.builder.seal_block(after);
                    let null_bits = Value::null().to_bits();
                    Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
                } else {
                    Err(JitError::Unsupported("continue outside loop".into()))
                }
            }
            Stmt::ForIn {
                variable,
                iterable,
                body,
                ..
            } => self.compile_for_in(variable, iterable, body),
            Stmt::Loop { body, .. } => self.compile_loop(body),
            Stmt::Throw { value, .. } => {
                let val = self.compile_expr(&value.kind)?;
                let _call = self.builder.ins().call(self.rt.throw, &[self.ctx_ptr, val]);

                // Route the throw appropriately:
                if let Some(catch_block) = self.throw_target {
                    // Inside a catch — jump to the handler.
                    self.builder.ins().jump(catch_block, &[]);
                } else if let Some(merge) = self.return_merge {
                    // Inside an inlined function — jump to return merge.
                    let null_bits = Value::null().to_bits();
                    let null_val = self.builder.ins().iconst(types::I64, null_bits as i64);
                    self.builder.ins().jump(merge, &[BlockArg::Value(null_val)]);
                } else {
                    // Top-level — return from the function.
                    let null_bits = Value::null().to_bits();
                    let null_val = self.builder.ins().iconst(types::I64, null_bits as i64);
                    self.builder.ins().return_(&[null_val]);
                }

                let after = self.builder.create_block();
                self.builder.switch_to_block(after);
                self.builder.seal_block(after);
                let null_bits = Value::null().to_bits();
                Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
            }
            Stmt::SetHeaders { fields, .. } => self.compile_set_headers(fields),
            Stmt::SetCookies { entries, .. } => self.compile_set_cookies(entries),
            Stmt::Is { cond, .. } => {
                let cond_val = self.compile_expr(&cond.kind)?;
                // Runtime trampoline returns null for false, non-null for true.
                // Normalize to TAG_TRUE/TAG_FALSE boolean values.
                let tag_true = self
                    .builder
                    .ins()
                    .iconst(types::I64, Value::bool_(true).to_bits() as i64);
                let tag_false = self
                    .builder
                    .ins()
                    .iconst(types::I64, Value::bool_(false).to_bits() as i64);
                let cmp = self
                    .builder
                    .ins()
                    .icmp_imm(ir::condcodes::IntCC::NotEqual, cond_val, 0);
                Ok(self.builder.ins().select(cmp, tag_true, tag_false))
            }
            // Features that always fall back to executor
            Stmt::Emit { .. }
            | Stmt::EmitFrom { .. }
            | Stmt::EmitEvent { .. }
            | Stmt::Parallel { .. }
            | Stmt::Defer { .. }
            | Stmt::Assert { .. }
            | Stmt::AssertThrows { .. }
            | Stmt::AssertApprox { .. } => Err(JitError::Unsupported(format!(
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
            ExprKind::Duration(_nanos) => {
                // Duration values require heap allocation — not supported in JIT fast-path.
                Err(JitError::Unsupported(
                    "Duration literals not supported in JIT".into(),
                ))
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
                // Short-circuit AND/OR: defer RHS compilation.
                if *op == BinOp::And {
                    return self.compile_short_circuit_and(lhs, rhs);
                }
                if *op == BinOp::Or {
                    return self.compile_short_circuit_or(lhs, rhs);
                }
                let both_numeric =
                    self.is_provably_numeric(&lhs.kind) && self.is_provably_numeric(&rhs.kind);
                if both_numeric {
                    match op {
                        BinOp::Add => {
                            let l = self.compile_expr(&lhs.kind)?;
                            let r = self.compile_expr(&rhs.kind)?;
                            return Ok(self.inline_f64_arith(l, r, |b, a, c| b.ins().fadd(a, c)));
                        }
                        BinOp::Eq => {
                            let l = self.compile_expr(&lhs.kind)?;
                            let r = self.compile_expr(&rhs.kind)?;
                            return Ok(self.inline_f64_cmp(l, r, ir::condcodes::FloatCC::Equal));
                        }
                        BinOp::Ne => {
                            let l = self.compile_expr(&lhs.kind)?;
                            let r = self.compile_expr(&rhs.kind)?;
                            return Ok(self.inline_f64_cmp(l, r, ir::condcodes::FloatCC::NotEqual));
                        }
                        _ => {}
                    }
                }
                let l = self.compile_expr(&lhs.kind)?;
                let r = self.compile_expr(&rhs.kind)?;
                self.compile_binop(l, *op, r)
            }
            ExprKind::Unary(op, expr) => {
                let val = self.compile_expr(&expr.kind)?;
                self.compile_unaryop(*op, val)
            }
            ExprKind::Assign(name, expr) => {
                // Track numeric status for Add fast-path optimisation.
                if self.is_provably_numeric(&expr.kind) {
                    self.numeric_locals.insert(name.clone());
                } else {
                    self.numeric_locals.remove(name.as_str());
                }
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
            ExprKind::Match { value, arms } => self.compile_match(value, arms),
            ExprKind::StructInit(name, fields) => self.compile_struct_init(name, fields),
            ExprKind::FieldAssign(obj, field, val) => self.compile_field_assign(obj, field, val),
            ExprKind::IndexAssign(obj, idx, val) => self.compile_index_assign(obj, idx, val),
            ExprKind::Catch(inner, handler) => self.compile_catch(inner, handler),
            ExprKind::ForceThrow(_)
            | ExprKind::Pipe(_, _)
            | ExprKind::Stream(_)
            | ExprKind::Lambda(_, _)
            | ExprKind::ParallelStream { .. }
            | ExprKind::Html(_)
            | ExprKind::IsType(_, _)
            | ExprKind::TraceBlock { .. }
            | ExprKind::ShCmd { .. }
            | ExprKind::ShBlock { .. } => Err(JitError::Unsupported(format!(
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
        // ── Inline f64 arithmetic: bitcast NaN-boxed i64 → f64, operate, bitcast back ──
        // Since NaN-boxed numbers ARE raw f64 bits, bitcast is zero-cost.
        match op {
            BinOp::Sub => Ok(self.inline_f64_arith(l, r, |b, a, c| b.ins().fsub(a, c))),
            BinOp::Mul => Ok(self.inline_f64_arith(l, r, |b, a, c| b.ins().fmul(a, c))),
            BinOp::Div => Ok(self.inline_f64_arith(l, r, |b, a, c| b.ins().fdiv(a, c))),
            BinOp::Mod => {
                Ok(self.inline_f64_arith(l, r, |b, a, c| {
                    // fmod: a - trunc(a/b) * b
                    let div = b.ins().fdiv(a, c);
                    let trunc = b.ins().trunc(div);
                    let prod = b.ins().fmul(trunc, c);
                    b.ins().fsub(a, prod)
                }))
            }
            BinOp::Add => self.compile_add_inline(l, r),
            // Inline comparisons: single fcmp instead of trampoline calls
            BinOp::Lt => Ok(self.inline_f64_cmp(l, r, ir::condcodes::FloatCC::LessThan)),
            BinOp::Gt => Ok(self.inline_f64_cmp(l, r, ir::condcodes::FloatCC::GreaterThan)),
            BinOp::Lte => Ok(self.inline_f64_cmp(l, r, ir::condcodes::FloatCC::LessThanOrEqual)),
            BinOp::Gte => Ok(self.inline_f64_cmp(l, r, ir::condcodes::FloatCC::GreaterThanOrEqual)),
            BinOp::Eq => Ok(self.call_binary_rt(self.rt.eq, l, r)),
            BinOp::Ne => {
                let eq_result = self.call_binary_rt(self.rt.eq, l, r);
                self.compile_not(eq_result)
            }
            BinOp::And | BinOp::Or => {
                unreachable!("AND/OR handled at compile_expr level")
            }
        }
    }

    /// Inline f64 arithmetic: bitcast both operands i64→f64, apply op, bitcast back f64→i64.
    fn inline_f64_arith(
        &mut self,
        l: ir::Value,
        r: ir::Value,
        op: impl FnOnce(&mut FunctionBuilder, ir::Value, ir::Value) -> ir::Value,
    ) -> ir::Value {
        let a = self.builder.ins().bitcast(types::F64, MemFlags::new(), l);
        let b = self.builder.ins().bitcast(types::F64, MemFlags::new(), r);
        let result = op(self.builder, a, b);
        self.builder
            .ins()
            .bitcast(types::I64, MemFlags::new(), result)
    }

    /// Inline f64 comparison: bitcast both i64→f64, fcmp, select TAG_TRUE/TAG_FALSE.
    fn inline_f64_cmp(
        &mut self,
        l: ir::Value,
        r: ir::Value,
        cc: ir::condcodes::FloatCC,
    ) -> ir::Value {
        let a = self.builder.ins().bitcast(types::F64, MemFlags::new(), l);
        let b = self.builder.ins().bitcast(types::F64, MemFlags::new(), r);
        let cmp = self.builder.ins().fcmp(cc, a, b);
        let tag_true = self
            .builder
            .ins()
            .iconst(types::I64, Value::bool_(true).to_bits() as i64);
        let tag_false = self
            .builder
            .ins()
            .iconst(types::I64, Value::bool_(false).to_bits() as i64);
        self.builder.ins().select(cmp, tag_true, tag_false)
    }

    /// Inline add with guard: number+number → inline f64 add, otherwise → trampoline (string concat).
    fn compile_add_inline(&mut self, l: ir::Value, r: ir::Value) -> Result<ir::Value, JitError> {
        // QNAN = 0x7FFC_0000_0000_0000. A value is a number iff (bits & QNAN) != QNAN.
        let qnan = self
            .builder
            .ins()
            .iconst(types::I64, 0x7FFC_0000_0000_0000_i64);
        let a_tag = self.builder.ins().band(l, qnan);
        let a_is_num = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::NotEqual, a_tag, qnan);
        let b_tag = self.builder.ins().band(r, qnan);
        let b_is_num = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::NotEqual, b_tag, qnan);
        let both_num = self.builder.ins().band(a_is_num, b_is_num);

        let inline_block = self.builder.create_block();
        let fallback_block = self.builder.create_block();
        let merge_block = self.builder.create_block();
        self.builder.append_block_param(merge_block, types::I64);

        self.builder
            .ins()
            .brif(both_num, inline_block, &[], fallback_block, &[]);

        // Inline path: f64 add
        self.builder.switch_to_block(inline_block);
        self.builder.seal_block(inline_block);
        let a_f64 = self.builder.ins().bitcast(types::F64, MemFlags::new(), l);
        let b_f64 = self.builder.ins().bitcast(types::F64, MemFlags::new(), r);
        let sum_f64 = self.builder.ins().fadd(a_f64, b_f64);
        let inline_result = self
            .builder
            .ins()
            .bitcast(types::I64, MemFlags::new(), sum_f64);
        self.builder
            .ins()
            .jump(merge_block, &[BlockArg::Value(inline_result)]);

        // Fallback path: string concat via trampoline
        self.builder.switch_to_block(fallback_block);
        self.builder.seal_block(fallback_block);
        let fallback_result = self.call_binary_rt(self.rt.add, l, r);
        self.builder
            .ins()
            .jump(merge_block, &[BlockArg::Value(fallback_result)]);

        self.builder.switch_to_block(merge_block);
        self.builder.seal_block(merge_block);
        Ok(self.builder.block_params(merge_block)[0])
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

    /// Short-circuit AND: evaluate LHS; if falsy, skip RHS entirely.
    fn compile_short_circuit_and(&mut self, lhs: &Expr, rhs: &Expr) -> Result<ir::Value, JitError> {
        let a = self.compile_expr(&lhs.kind)?;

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

        let rhs_block = self.builder.create_block();
        let merge_block = self.builder.create_block();
        self.builder.append_block_param(merge_block, types::I64);

        self.builder
            .ins()
            .brif(is_falsy, merge_block, &[BlockArg::Value(a)], rhs_block, &[]);

        self.builder.switch_to_block(rhs_block);
        self.builder.seal_block(rhs_block);
        let b = self.compile_expr(&rhs.kind)?;
        self.builder.ins().jump(merge_block, &[BlockArg::Value(b)]);

        self.builder.switch_to_block(merge_block);
        self.builder.seal_block(merge_block);
        Ok(self.builder.block_params(merge_block)[0])
    }

    /// Short-circuit OR: evaluate LHS; if truthy, skip RHS entirely.
    fn compile_short_circuit_or(&mut self, lhs: &Expr, rhs: &Expr) -> Result<ir::Value, JitError> {
        let a = self.compile_expr(&lhs.kind)?;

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

        let rhs_block = self.builder.create_block();
        let merge_block = self.builder.create_block();
        self.builder.append_block_param(merge_block, types::I64);

        self.builder
            .ins()
            .brif(is_falsy, rhs_block, &[], merge_block, &[BlockArg::Value(a)]);

        self.builder.switch_to_block(rhs_block);
        self.builder.seal_block(rhs_block);
        let b = self.compile_expr(&rhs.kind)?;
        self.builder.ins().jump(merge_block, &[BlockArg::Value(b)]);

        self.builder.switch_to_block(merge_block);
        self.builder.seal_block(merge_block);
        Ok(self.builder.block_params(merge_block)[0])
    }

    fn compile_if(
        &mut self,
        cond: &Expr,
        then_: &Block,
        else_: Option<&Block>,
    ) -> Result<ir::Value, JitError> {
        let then_block = self.builder.create_block();
        let else_block = self.builder.create_block();
        let merge_block = self.builder.create_block();
        self.builder.append_block_param(merge_block, types::I64);

        // Fast path: when the condition is a comparison, branch directly on the
        // fcmp result instead of materializing a boolean tag and re-testing it.
        // Saves ~6 instructions per comparison-conditioned branch.
        if !self.try_compile_direct_branch(&cond.kind, then_block, else_block)? {
            // Fallback: compile condition to a value and test for truthiness.
            let cond_val = self.compile_expr(&cond.kind)?;
            let tag_false = self
                .builder
                .ins()
                .iconst(types::I64, Value::bool_(false).to_bits() as i64);
            let tag_null = self
                .builder
                .ins()
                .iconst(types::I64, Value::null().to_bits() as i64);

            let is_false =
                self.builder
                    .ins()
                    .icmp(ir::condcodes::IntCC::Equal, cond_val, tag_false);
            let is_null = self
                .builder
                .ins()
                .icmp(ir::condcodes::IntCC::Equal, cond_val, tag_null);
            let is_falsy = self.builder.ins().bor(is_false, is_null);

            self.builder
                .ins()
                .brif(is_falsy, else_block, &[], then_block, &[]);
        }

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

        // Save and set loop control targets.
        let prev_break = self.break_block.replace(exit_block);
        let prev_continue = self.continue_block.replace(header_block);

        self.builder.ins().jump(header_block, &[]);

        // Header: evaluate condition
        self.builder.switch_to_block(header_block);

        // Fast path: direct branch on comparison conditions.
        if !self.try_compile_direct_branch(&cond.kind, body_block, exit_block)? {
            let cond_val = self.compile_expr(&cond.kind)?;

            let tag_false = self
                .builder
                .ins()
                .iconst(types::I64, Value::bool_(false).to_bits() as i64);
            let tag_null = self
                .builder
                .ins()
                .iconst(types::I64, Value::null().to_bits() as i64);

            let is_false =
                self.builder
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
        }

        // Body
        self.builder.switch_to_block(body_block);
        self.builder.seal_block(body_block);
        let _ = self.compile_block(body)?;
        self.builder.ins().jump(header_block, &[]);

        // Seal header after both predecessors (entry jump + back-edge) are known
        self.builder.seal_block(header_block);

        // Restore loop control targets.
        self.break_block = prev_break;
        self.continue_block = prev_continue;

        // Exit
        self.builder.switch_to_block(exit_block);
        self.builder.seal_block(exit_block);
        let null_bits = Value::null().to_bits();
        Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
    }

    /// Try to compile a condition expression directly to a branch
    /// instruction, avoiding the intermediate boolean tag + truthiness test.
    /// Returns `true` if a branch was emitted, `false` if the caller must
    /// fall back to the generic truthiness path.
    fn try_compile_direct_branch(
        &mut self,
        cond: &ExprKind,
        true_block: ir::Block,
        false_block: ir::Block,
    ) -> Result<bool, JitError> {
        match cond {
            ExprKind::Binary(lhs, op, rhs) => {
                let cc = match op {
                    BinOp::Lt => ir::condcodes::FloatCC::LessThan,
                    BinOp::Gt => ir::condcodes::FloatCC::GreaterThan,
                    BinOp::Lte => ir::condcodes::FloatCC::LessThanOrEqual,
                    BinOp::Gte => ir::condcodes::FloatCC::GreaterThanOrEqual,
                    BinOp::Eq
                        if self.is_provably_numeric(&lhs.kind)
                            && self.is_provably_numeric(&rhs.kind) =>
                    {
                        ir::condcodes::FloatCC::Equal
                    }
                    BinOp::Ne
                        if self.is_provably_numeric(&lhs.kind)
                            && self.is_provably_numeric(&rhs.kind) =>
                    {
                        ir::condcodes::FloatCC::NotEqual
                    }
                    _ => return Ok(false),
                };
                let l = self.compile_expr(&lhs.kind)?;
                let r = self.compile_expr(&rhs.kind)?;
                let a = self.builder.ins().bitcast(types::F64, MemFlags::new(), l);
                let b = self.builder.ins().bitcast(types::F64, MemFlags::new(), r);
                let cmp = self.builder.ins().fcmp(cc, a, b);
                self.builder
                    .ins()
                    .brif(cmp, true_block, &[], false_block, &[]);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Check if an expression is guaranteed to produce a numeric (f64) value.
    /// Covers: number literals, arithmetic results, negation, calls to
    /// functions proven numeric by `compute_numeric_fns` analysis, variables
    /// known numeric via `numeric_locals`, and Add where both sides are numeric.
    fn is_provably_numeric(&self, kind: &ExprKind) -> bool {
        match kind {
            ExprKind::Number(_) => true,
            ExprKind::Binary(lhs, op, rhs) => match op {
                BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => true,
                BinOp::Add => {
                    self.is_provably_numeric(&lhs.kind) && self.is_provably_numeric(&rhs.kind)
                }
                _ => false,
            },
            ExprKind::Unary(UnOp::Neg, _) => true,
            ExprKind::Ident(name) => self.numeric_locals.contains(name.as_str()),
            ExprKind::Call(callee, _) => matches!(
                &callee.kind,
                ExprKind::Ident(name) if self.numeric_fns.contains(name.as_str())
            ),
            ExprKind::Coalesce(a, b) => {
                self.is_provably_numeric(&a.kind) && self.is_provably_numeric(&b.kind)
            }
            ExprKind::Match { arms, .. } => arms
                .iter()
                .all(|(_, body)| self.is_provably_numeric(&body.kind)),
            _ => false,
        }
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

    fn compile_call(&mut self, callee: &Expr, args: &[Arg]) -> Result<ir::Value, JitError> {
        // Reorder named args to positional order if needed
        let positional_exprs: Vec<&Expr> = if args.iter().any(|a| a.is_named()) {
            if let ExprKind::Ident(name) = &callee.kind {
                if let Some((fn_params, _)) = self
                    .inlinable_fns
                    .get(name.as_str())
                    .map(|(p, b)| (p.clone(), b.clone()))
                {
                    let params = fn_params;
                    let mut result: Vec<Option<&Expr>> = vec![None; params.len().max(args.len())];
                    let mut pos_idx = 0;
                    for arg in args {
                        if arg.name().is_none() {
                            result[pos_idx] = Some(arg.expr());
                            pos_idx += 1;
                        }
                    }
                    for arg in args {
                        if let Some(n) = arg.name() {
                            if let Some(idx) = params.iter().position(|p| p.name == n) {
                                result[idx] = Some(arg.expr());
                            }
                        }
                    }
                    result.iter().filter_map(|e| *e).collect()
                } else {
                    args.iter().map(|a| a.expr()).collect()
                }
            } else {
                args.iter().map(|a| a.expr()).collect()
            }
        } else {
            args.iter().map(|a| a.expr()).collect()
        };

        // Compile arguments into a stack array
        let mut arg_vals = Vec::with_capacity(positional_exprs.len());
        for expr in positional_exprs {
            arg_vals.push(self.compile_expr(&expr.kind)?);
        }

        match &callee.kind {
            ExprKind::Ident(name) => {
                // Memo function → route through rt_call_memo trampoline
                if let Some(&fn_idx) = self.memo_fn_indices.get(name.as_str()) {
                    let fn_idx_val = self.builder.ins().iconst(types::I32, fn_idx as i64);
                    let args_ptr = self.emit_stack_array(&arg_vals);
                    let nargs = self.builder.ins().iconst(types::I32, arg_vals.len() as i64);
                    let call = self.builder.ins().call(
                        self.rt.call_memo,
                        &[self.ctx_ptr, fn_idx_val, args_ptr, nargs],
                    );
                    let result = self.builder.inst_results(call)[0];
                    let checked = self.emit_throw_check(result);
                    return Ok(checked);
                }
                // Try inlining small functions (avoids call overhead + enables
                // Cranelift to optimise across call boundaries).
                // Uses return_merge to convert `return` stmts into jumps,
                // allowing inlining of functions with early returns.
                // Self-recursive calls are allowed up to the depth limit.
                if self.inline_depth < 3 {
                    if let Some((fn_params, fn_body)) = self.inlinable_fns.get(name.as_str()) {
                        if fn_body.stmts.len() <= 8 {
                            let fn_params = fn_params.clone();
                            let fn_body = fn_body.clone();
                            let has_return = body_has_return(&fn_body);

                            // Save any caller locals that the inlined params would shadow.
                            let mut saved: Vec<(String, Variable)> = Vec::new();
                            for (i, param) in fn_params.iter().enumerate() {
                                if let Some(&old_var) = self.locals.get(&param.name) {
                                    saved.push((param.name.clone(), old_var));
                                }
                                let var = self.builder.declare_var(types::I64);
                                let val = arg_vals.get(i).copied().unwrap_or_else(|| {
                                    let null_bits = Value::null().to_bits();
                                    self.builder.ins().iconst(types::I64, null_bits as i64)
                                });
                                self.builder.def_var(var, val);
                                self.locals.insert(param.name.clone(), var);
                            }

                            self.inline_depth += 1;

                            let result = if has_return {
                                let merge = self.builder.create_block();
                                self.builder.append_block_param(merge, types::I64);
                                let prev_merge = self.return_merge.replace(merge);

                                let body_val = self.compile_block(&fn_body)?;
                                self.builder.ins().jump(merge, &[BlockArg::Value(body_val)]);

                                self.return_merge = prev_merge;
                                self.builder.switch_to_block(merge);
                                self.builder.seal_block(merge);
                                self.builder.block_params(merge)[0]
                            } else {
                                self.compile_block(&fn_body)?
                            };

                            self.inline_depth -= 1;

                            // Restore shadowed locals.
                            for (n, v) in saved {
                                self.locals.insert(n, v);
                            }

                            return Ok(result);
                        }
                    }
                }
                if let Some(&fn_ref) = self.user_fn_refs.get(name.as_str()) {
                    // Direct-arg calling convention: pass args in registers
                    // instead of through a stack array.
                    if let Some(&arity) = self.user_fn_arities.get(name.as_str()) {
                        let mut call_args = vec![self.ctx_ptr];
                        for (i, val) in arg_vals.iter().enumerate() {
                            if i < arity {
                                call_args.push(*val);
                            }
                        }
                        // Pad missing args with null
                        let null_bits = Value::null().to_bits();
                        while call_args.len() < arity + 1 {
                            call_args.push(self.builder.ins().iconst(types::I64, null_bits as i64));
                        }
                        let call = self.builder.ins().call(fn_ref, &call_args);
                        let result = self.builder.inst_results(call)[0];
                        let checked = self.emit_throw_check(result);
                        return Ok(checked);
                    }
                    // Generic calling convention fallback (memo fns excluded
                    // from user_fn_refs, so this path is normally unreachable).
                    let args_ptr = self.emit_stack_array(&arg_vals);
                    let nargs = self.builder.ins().iconst(types::I32, arg_vals.len() as i64);
                    let call = self
                        .builder
                        .ins()
                        .call(fn_ref, &[self.ctx_ptr, args_ptr, nargs]);
                    let result = self.builder.inst_results(call)[0];
                    let checked = self.emit_throw_check(result);
                    return Ok(checked);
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
                let result = self.builder.inst_results(call)[0];
                let checked = self.emit_throw_check(result);
                Ok(checked)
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
                let result = self.builder.inst_results(call)[0];
                let checked = self.emit_throw_check(result);
                Ok(checked)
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

    // ── For-in loop ───────────────────────────────────────────────

    fn compile_for_in(
        &mut self,
        variable: &Expr,
        iterable: &Expr,
        body: &Block,
    ) -> Result<ir::Value, JitError> {
        // Extract the loop variable name from the Ident expression.
        let var_name = match &variable.kind {
            ExprKind::Ident(name) => name.clone(),
            _ => {
                return Err(JitError::Unsupported(
                    "for-in with non-ident variable".into(),
                ));
            }
        };

        // ── Range fast-path ─────────────────────────────────────────
        // Detect `for i in range(...)` and lower to a native counter
        // loop instead of materialising the entire list.
        if let ExprKind::Call(callee, args) = &iterable.kind {
            if let ExprKind::Ident(name) = &callee.kind {
                if name == "range" && (1..=3).contains(&args.len()) {
                    return self.compile_for_range(&var_name, args, body);
                }
            }
        }

        // ── General list iteration ──────────────────────────────────
        // Evaluate the iterable once.
        let iterable_val = self.compile_expr(&iterable.kind)?;

        // Get length: rt_iter_len(ctx, iterable) → i32
        let len_call = self
            .builder
            .ins()
            .call(self.rt.iter_len, &[self.ctx_ptr, iterable_val]);
        let len = self.builder.inst_results(len_call)[0]; // i32

        // Counter variable.
        let counter_var = self.builder.declare_var(types::I32);
        let zero = self.builder.ins().iconst(types::I32, 0);
        self.builder.def_var(counter_var, zero);

        // Loop variable.
        let loop_var = self.builder.declare_var(types::I64);
        let null_bits = Value::null().to_bits();
        let null_val = self.builder.ins().iconst(types::I64, null_bits as i64);
        self.builder.def_var(loop_var, null_val);
        self.locals.insert(var_name.clone(), loop_var);

        let header_block = self.builder.create_block();
        let body_block = self.builder.create_block();
        let exit_block = self.builder.create_block();

        let prev_break = self.break_block.replace(exit_block);
        let prev_continue = self.continue_block.replace(header_block);

        self.builder.ins().jump(header_block, &[]);

        // Header: check counter < len
        self.builder.switch_to_block(header_block);
        let i = self.builder.use_var(counter_var);
        let done = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::SignedGreaterThanOrEqual, i, len);
        self.builder
            .ins()
            .brif(done, exit_block, &[], body_block, &[]);

        // Body: get element, set loop var, compile body, increment counter
        self.builder.switch_to_block(body_block);
        self.builder.seal_block(body_block);
        let i_body = self.builder.use_var(counter_var);
        let elem_call = self
            .builder
            .ins()
            .call(self.rt.iter_get, &[self.ctx_ptr, iterable_val, i_body]);
        let elem = self.builder.inst_results(elem_call)[0];
        self.builder.def_var(loop_var, elem);
        let _ = self.compile_block(body)?;
        let i_after = self.builder.use_var(counter_var);
        let one = self.builder.ins().iconst(types::I32, 1);
        let next_i = self.builder.ins().iadd(i_after, one);
        self.builder.def_var(counter_var, next_i);
        self.builder.ins().jump(header_block, &[]);

        self.builder.seal_block(header_block);

        self.break_block = prev_break;
        self.continue_block = prev_continue;

        self.builder.switch_to_block(exit_block);
        self.builder.seal_block(exit_block);
        let null_bits2 = Value::null().to_bits();
        Ok(self.builder.ins().iconst(types::I64, null_bits2 as i64))
    }

    // ── Optimised range loop ────────────────────────────────────────

    /// Lower `for VAR in range(...)` to a native counter loop.
    ///
    /// Instead of materialising 50 M `Value`s and calling `rt_iter_get`
    /// per iteration, this emits:
    ///
    /// ```text
    ///   counter = start
    ///   loop:
    ///     if !(counter < end)  break      // or > for negative step
    ///     VAR = nan_box(counter)
    ///     <body>
    ///     counter += step
    /// ```
    fn compile_for_range(
        &mut self,
        var_name: &str,
        args: &[Arg],
        body: &Block,
    ) -> Result<ir::Value, JitError> {
        // Parse range args: range(end), range(start, end), range(start, end, step)
        let (start_f64, end_f64, step_f64, step_positive) = match args.len() {
            1 => {
                let end = self.compile_expr(&args[0].expr().kind)?;
                let end_f = self.builder.ins().bitcast(types::F64, MemFlags::new(), end);
                let start_f = self.builder.ins().f64const(0.0);
                let step_f = self.builder.ins().f64const(1.0);
                (start_f, end_f, step_f, Some(true))
            }
            2 => {
                let start = self.compile_expr(&args[0].expr().kind)?;
                let end = self.compile_expr(&args[1].expr().kind)?;
                let start_f = self
                    .builder
                    .ins()
                    .bitcast(types::F64, MemFlags::new(), start);
                let end_f = self.builder.ins().bitcast(types::F64, MemFlags::new(), end);
                let step_f = self.builder.ins().f64const(1.0);
                (start_f, end_f, step_f, Some(true))
            }
            3 => {
                let start = self.compile_expr(&args[0].expr().kind)?;
                let end = self.compile_expr(&args[1].expr().kind)?;
                let step = self.compile_expr(&args[2].expr().kind)?;
                let start_f = self
                    .builder
                    .ins()
                    .bitcast(types::F64, MemFlags::new(), start);
                let end_f = self.builder.ins().bitcast(types::F64, MemFlags::new(), end);
                let step_f = self
                    .builder
                    .ins()
                    .bitcast(types::F64, MemFlags::new(), step);
                let sign = Self::static_step_sign(args[2].expr());
                (start_f, end_f, step_f, sign)
            }
            _ => unreachable!(),
        };

        // Counter variable (raw f64).
        let counter_var = self.builder.declare_var(types::F64);
        self.builder.def_var(counter_var, start_f64);

        // Loop variable (NaN-boxed i64 for body code).
        let loop_var = self.builder.declare_var(types::I64);
        let start_boxed = self
            .builder
            .ins()
            .bitcast(types::I64, MemFlags::new(), start_f64);
        self.builder.def_var(loop_var, start_boxed);
        self.locals.insert(var_name.to_string(), loop_var);
        // Range counter is always numeric — enables Add fast-path in body.
        self.numeric_locals.insert(var_name.to_string());

        let header_block = self.builder.create_block();
        let body_block = self.builder.create_block();
        let latch_block = self.builder.create_block();
        let exit_block = self.builder.create_block();

        // `continue` goes to latch (increment) so the counter advances.
        let prev_break = self.break_block.replace(exit_block);
        let prev_continue = self.continue_block.replace(latch_block);

        self.builder.ins().jump(header_block, &[]);

        // ── Header: bounds check ────────────────────────────────────
        self.builder.switch_to_block(header_block);
        let counter = self.builder.use_var(counter_var);

        let should_continue = match step_positive {
            Some(true) => {
                self.builder
                    .ins()
                    .fcmp(ir::condcodes::FloatCC::LessThan, counter, end_f64)
            }
            Some(false) => {
                self.builder
                    .ins()
                    .fcmp(ir::condcodes::FloatCC::GreaterThan, counter, end_f64)
            }
            None => {
                // Dynamic step: (end - counter) * step > 0
                let diff = self.builder.ins().fsub(end_f64, counter);
                let product = self.builder.ins().fmul(diff, step_f64);
                let zero = self.builder.ins().f64const(0.0);
                self.builder
                    .ins()
                    .fcmp(ir::condcodes::FloatCC::GreaterThan, product, zero)
            }
        };

        self.builder
            .ins()
            .brif(should_continue, body_block, &[], exit_block, &[]);

        // ── Body ────────────────────────────────────────────────────
        self.builder.switch_to_block(body_block);
        self.builder.seal_block(body_block);

        // Set loop variable to NaN-boxed counter.
        let i_f64 = self.builder.use_var(counter_var);
        let i_boxed = self
            .builder
            .ins()
            .bitcast(types::I64, MemFlags::new(), i_f64);
        self.builder.def_var(loop_var, i_boxed);

        let _ = self.compile_block(body)?;
        self.builder.ins().jump(latch_block, &[]);

        // ── Latch: increment counter ────────────────────────────────
        self.builder.switch_to_block(latch_block);
        self.builder.seal_block(latch_block);
        let cur = self.builder.use_var(counter_var);
        let next = self.builder.ins().fadd(cur, step_f64);
        self.builder.def_var(counter_var, next);
        self.builder.ins().jump(header_block, &[]);

        // ── Finalize ────────────────────────────────────────────────
        self.builder.seal_block(header_block);

        self.break_block = prev_break;
        self.continue_block = prev_continue;

        self.builder.switch_to_block(exit_block);
        self.builder.seal_block(exit_block);
        let null_bits = Value::null().to_bits();
        Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
    }

    /// Determine the sign of a step expression at compile time.
    fn static_step_sign(expr: &Expr) -> Option<bool> {
        match &expr.kind {
            ExprKind::Number(n) => {
                if *n > 0.0 {
                    Some(true)
                } else if *n < 0.0 {
                    Some(false)
                } else {
                    None
                }
            }
            ExprKind::Unary(UnOp::Neg, inner) => match &inner.kind {
                ExprKind::Number(n) => {
                    if *n > 0.0 {
                        Some(false)
                    } else if *n < 0.0 {
                        Some(true)
                    } else {
                        None
                    }
                }
                _ => None,
            },
            _ => None,
        }
    }

    // ── Infinite loop ───────────────────────────────────────────────

    fn compile_loop(&mut self, body: &Block) -> Result<ir::Value, JitError> {
        let header_block = self.builder.create_block();
        let exit_block = self.builder.create_block();

        let prev_break = self.break_block.replace(exit_block);
        let prev_continue = self.continue_block.replace(header_block);

        self.builder.ins().jump(header_block, &[]);

        self.builder.switch_to_block(header_block);
        let _ = self.compile_block(body)?;
        self.builder.ins().jump(header_block, &[]);

        self.builder.seal_block(header_block);

        self.break_block = prev_break;
        self.continue_block = prev_continue;

        self.builder.switch_to_block(exit_block);
        self.builder.seal_block(exit_block);
        let null_bits = Value::null().to_bits();
        Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
    }

    // ── Match expression ────────────────────────────────────────────

    fn compile_match(
        &mut self,
        value: &Expr,
        arms: &[(Pattern, Expr)],
    ) -> Result<ir::Value, JitError> {
        let scrutinee = self.compile_expr(&value.kind)?;
        let merge_block = self.builder.create_block();
        self.builder.append_block_param(merge_block, types::I64);

        let mut has_wildcard = false;

        for (i, (pattern, body)) in arms.iter().enumerate() {
            let is_last = i == arms.len() - 1;

            match pattern {
                Pattern::Wildcard => {
                    // Wildcard always matches — compile body and jump to merge.
                    let val = self.compile_expr(&body.kind)?;
                    self.builder
                        .ins()
                        .jump(merge_block, &[BlockArg::Value(val)]);
                    has_wildcard = true;
                    break;
                }
                _ => {
                    let match_block = self.builder.create_block();
                    let next_block = self.builder.create_block();

                    // Null, Bool, and Number patterns can be compared inline
                    // (their NaN-boxed bit representations are unique), avoiding
                    // the rt_match_eq trampoline call.
                    match pattern {
                        Pattern::Null | Pattern::Bool(_) | Pattern::Number(_) => {
                            let pat_bits = match pattern {
                                Pattern::Null => Value::null().to_bits(),
                                Pattern::Bool(b) => Value::bool_(*b).to_bits(),
                                Pattern::Number(n) => Value::number(*n).to_bits(),
                                _ => unreachable!(),
                            };
                            let pat_val = self.builder.ins().iconst(types::I64, pat_bits as i64);
                            let is_match = self.builder.ins().icmp(
                                ir::condcodes::IntCC::Equal,
                                scrutinee,
                                pat_val,
                            );
                            self.builder
                                .ins()
                                .brif(is_match, match_block, &[], next_block, &[]);
                        }
                        Pattern::Str(s) | Pattern::IStr(s) => {
                            let pat_val = self.compile_str_literal(s)?;
                            let eq_call = self
                                .builder
                                .ins()
                                .call(self.rt.match_eq, &[self.ctx_ptr, scrutinee, pat_val]);
                            let eq_result = self.builder.inst_results(eq_call)[0];
                            let tag_true = self
                                .builder
                                .ins()
                                .iconst(types::I64, Value::bool_(true).to_bits() as i64);
                            let is_match = self.builder.ins().icmp(
                                ir::condcodes::IntCC::Equal,
                                eq_result,
                                tag_true,
                            );
                            self.builder
                                .ins()
                                .brif(is_match, match_block, &[], next_block, &[]);
                        }
                        Pattern::Wildcard => unreachable!(),
                        Pattern::Duration(_) => {
                            // Duration heap-comparison not supported in JIT fast-path.
                            return Err(JitError::Unsupported(
                                "Duration match patterns not supported in JIT".into(),
                            ));
                        }
                    }

                    // Match body.
                    self.builder.switch_to_block(match_block);
                    self.builder.seal_block(match_block);
                    let body_val = self.compile_expr(&body.kind)?;
                    self.builder
                        .ins()
                        .jump(merge_block, &[BlockArg::Value(body_val)]);

                    // Continue to next arm.
                    self.builder.switch_to_block(next_block);
                    self.builder.seal_block(next_block);

                    if is_last {
                        // Last non-wildcard arm missed — fall through with null.
                        let null_bits = Value::null().to_bits();
                        let null_val = self.builder.ins().iconst(types::I64, null_bits as i64);
                        self.builder
                            .ins()
                            .jump(merge_block, &[BlockArg::Value(null_val)]);
                    }
                }
            }
        }

        // If no arms at all, jump to merge with null.
        if arms.is_empty() || (!has_wildcard && arms.is_empty()) {
            let null_bits = Value::null().to_bits();
            let null_val = self.builder.ins().iconst(types::I64, null_bits as i64);
            self.builder
                .ins()
                .jump(merge_block, &[BlockArg::Value(null_val)]);
        }

        self.builder.switch_to_block(merge_block);
        self.builder.seal_block(merge_block);
        Ok(self.builder.block_params(merge_block)[0])
    }

    // ── Struct init ─────────────────────────────────────────────────

    fn compile_struct_init(
        &mut self,
        name: &str,
        fields: &[(String, Expr)],
    ) -> Result<ir::Value, JitError> {
        // Compile field names as string values and field values.
        let mut key_vals = Vec::with_capacity(fields.len());
        let mut val_vals = Vec::with_capacity(fields.len());
        for (key, expr) in fields {
            key_vals.push(self.compile_str_literal(key)?);
            val_vals.push(self.compile_expr(&expr.kind)?);
        }

        let name_bytes = name.as_bytes();
        let name_ptr = self.emit_static_bytes(name_bytes);
        let name_len = self
            .builder
            .ins()
            .iconst(types::I32, name_bytes.len() as i64);
        let keys_ptr = self.emit_stack_array(&key_vals);
        let vals_ptr = self.emit_stack_array(&val_vals);
        let count = self.builder.ins().iconst(types::I32, fields.len() as i64);

        let call = self.builder.ins().call(
            self.rt.struct_init,
            &[self.ctx_ptr, name_ptr, name_len, keys_ptr, vals_ptr, count],
        );
        Ok(self.builder.inst_results(call)[0])
    }

    // ── Field assign ────────────────────────────────────────────────

    fn compile_field_assign(
        &mut self,
        obj: &Expr,
        field: &str,
        val: &Expr,
    ) -> Result<ir::Value, JitError> {
        let obj_val = self.compile_expr(&obj.kind)?;
        let val_val = self.compile_expr(&val.kind)?;
        let field_bytes = field.as_bytes();
        let field_ptr = self.emit_static_bytes(field_bytes);
        let field_len = self
            .builder
            .ins()
            .iconst(types::I32, field_bytes.len() as i64);
        let call = self.builder.ins().call(
            self.rt.field_assign,
            &[self.ctx_ptr, obj_val, field_ptr, field_len, val_val],
        );
        Ok(self.builder.inst_results(call)[0])
    }

    // ── Index assign ────────────────────────────────────────────────

    fn compile_index_assign(
        &mut self,
        obj: &Expr,
        idx: &Expr,
        val: &Expr,
    ) -> Result<ir::Value, JitError> {
        let obj_val = self.compile_expr(&obj.kind)?;
        let idx_val = self.compile_expr(&idx.kind)?;
        let val_val = self.compile_expr(&val.kind)?;
        let call = self.builder.ins().call(
            self.rt.index_assign,
            &[self.ctx_ptr, obj_val, idx_val, val_val],
        );
        Ok(self.builder.inst_results(call)[0])
    }

    // ── Set headers ─────────────────────────────────────────────────

    fn compile_set_headers(&mut self, fields: &[(String, Expr)]) -> Result<ir::Value, JitError> {
        for (key, expr) in fields {
            let val = self.compile_expr(&expr.kind)?;
            let key_bytes = key.as_bytes();
            let key_ptr = self.emit_static_bytes(key_bytes);
            let key_len = self
                .builder
                .ins()
                .iconst(types::I32, key_bytes.len() as i64);
            let _call = self
                .builder
                .ins()
                .call(self.rt.set_header, &[self.ctx_ptr, key_ptr, key_len, val]);
        }
        let null_bits = Value::null().to_bits();
        Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
    }

    // ── Set cookies ─────────────────────────────────────────────────

    fn compile_set_cookies(&mut self, entries: &[CookieEntry]) -> Result<ir::Value, JitError> {
        for entry in entries {
            let val = self.compile_expr(&entry.value.kind)?;
            let name_bytes = entry.name.as_bytes();
            let name_ptr = self.emit_static_bytes(name_bytes);
            let name_len = self
                .builder
                .ins()
                .iconst(types::I32, name_bytes.len() as i64);
            let _call = self
                .builder
                .ins()
                .call(self.rt.set_cookie, &[self.ctx_ptr, name_ptr, name_len, val]);
        }
        let null_bits = Value::null().to_bits();
        Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
    }

    // ── Throw check after calls ──────────────────────────────────────

    /// Emit a throw-check after a call that may set `ctx.thrown`.
    /// If a throw is detected:
    ///   - With `throw_target` (inside catch): jumps to the catch handler.
    ///   - Without `throw_target`: returns immediately (propagates throw).
    /// Returns the call result value for the non-thrown continuation.
    fn emit_throw_check(&mut self, call_result: ir::Value) -> ir::Value {
        let check_call = self
            .builder
            .ins()
            .call(self.rt.check_thrown, &[self.ctx_ptr]);
        let thrown_bits = self.builder.inst_results(check_call)[0];

        let zero = self.builder.ins().iconst(types::I64, 0);
        let has_thrown = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::NotEqual, thrown_bits, zero);

        let continue_block = self.builder.create_block();

        if let Some(catch_block) = self.throw_target {
            // Inside a catch expression — route to the handler.
            self.builder
                .ins()
                .brif(has_thrown, catch_block, &[], continue_block, &[]);
        } else {
            // No catch — propagate by returning immediately.
            let throw_return_block = self.builder.create_block();
            self.builder
                .ins()
                .brif(has_thrown, throw_return_block, &[], continue_block, &[]);

            self.builder.switch_to_block(throw_return_block);
            self.builder.seal_block(throw_return_block);
            let null_bits = Value::null().to_bits();
            let null_val = self.builder.ins().iconst(types::I64, null_bits as i64);
            if let Some(merge) = self.return_merge {
                // Inside an inlined function — jump to return merge.
                self.builder.ins().jump(merge, &[BlockArg::Value(null_val)]);
            } else {
                self.builder.ins().return_(&[null_val]);
            }
        }

        self.builder.switch_to_block(continue_block);
        self.builder.seal_block(continue_block);
        call_result
    }

    // ── Catch expression ────────────────────────────────────────────

    fn compile_catch(
        &mut self,
        inner: &Expr,
        handler: &CatchHandler,
    ) -> Result<ir::Value, JitError> {
        let catch_block = self.builder.create_block();
        let merge_block = self.builder.create_block();
        self.builder.append_block_param(merge_block, types::I64);

        // Set throw_target so sub-calls route throws to catch_block.
        let prev_throw_target = self.throw_target.replace(catch_block);

        // Compile the inner expression. If any sub-call throws,
        // emit_throw_check will jump to catch_block.
        let inner_val = self.compile_expr(&inner.kind)?;

        // Restore previous throw_target.
        self.throw_target = prev_throw_target;

        // Inner completed without throw → jump to merge with inner value.
        self.builder
            .ins()
            .jump(merge_block, &[BlockArg::Value(inner_val)]);

        // Catch block: clear thrown, bind error var, compile handler body.
        self.builder.switch_to_block(catch_block);
        self.builder.seal_block(catch_block);

        // Read the thrown value before clearing.
        let check_call = self
            .builder
            .ins()
            .call(self.rt.check_thrown, &[self.ctx_ptr]);
        let thrown_bits = self.builder.inst_results(check_call)[0];

        // Clear the thrown state.
        let _clear_call = self
            .builder
            .ins()
            .call(self.rt.clear_thrown, &[self.ctx_ptr]);

        let handler_val = match handler {
            CatchHandler::Block(var_name, block) => {
                if let Some(name) = var_name {
                    let err_var = self.builder.declare_var(types::I64);
                    self.builder.def_var(err_var, thrown_bits);
                    self.locals.insert(name.clone(), err_var);
                }
                self.compile_block(block)?
            }
            CatchHandler::Arrow(var_name, expr) => {
                if let Some(name) = var_name {
                    let err_var = self.builder.declare_var(types::I64);
                    self.builder.def_var(err_var, thrown_bits);
                    self.locals.insert(name.clone(), err_var);
                }
                self.compile_expr(&expr.kind)?
            }
        };

        self.builder
            .ins()
            .jump(merge_block, &[BlockArg::Value(handler_val)]);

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

/// Bare identifiers that resolve to dynamic runtime namespaces (config
/// services, mail, upload). The JIT can't lower member calls into these
/// async dispatch paths, so we skip any function body that mentions them.
fn is_runtime_global_namespace(name: &str) -> bool {
    matches!(
        name,
        "database" | "cache" | "queue" | "storage" | "secrets" | "mail" | "upload"
    )
}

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
                && else_.as_ref().is_none_or(can_jit_block)
        }
        Stmt::While { cond, body, .. } => can_jit_expr(&cond.kind) && can_jit_block(body),
        Stmt::Block(block) => can_jit_block(block),
        Stmt::Break { .. } | Stmt::Continue { .. } => true,
        Stmt::ForIn {
            variable,
            iterable,
            body,
            ..
        } => {
            matches!(variable.kind, ExprKind::Ident(_))
                && can_jit_expr(&iterable.kind)
                && can_jit_block(body)
        }
        Stmt::Loop { body, .. } => can_jit_block(body),
        Stmt::Throw { value, .. } => can_jit_expr(&value.kind),
        Stmt::SetHeaders { fields, .. } => fields.iter().all(|(_, e)| can_jit_expr(&e.kind)),
        Stmt::SetCookies { entries, .. } => entries.iter().all(|e| can_jit_expr(&e.value.kind)),
        _ => false,
    }
}

/// Returns `true` if `body` calls any of the given parameter names as a function.
/// Functions that do this (e.g. `fn call_it(cb) { cb("hi") }`) cannot be
/// JIT-compiled because the JIT trampoline can't resolve local lambda values.
pub fn body_calls_any_param(body: &Block, params: &[Param]) -> bool {
    params.iter().any(|p| body_calls_fn(body, &p.name))
}

/// Returns `true` if `body` contains a direct call to `name` (simple recursion check).
fn body_calls_fn(body: &Block, name: &str) -> bool {
    for stmt in &body.stmts {
        if stmt_calls_fn(stmt, name) {
            return true;
        }
    }
    false
}

/// Returns `true` if `body` contains a `return` statement at any nesting depth.
/// Functions with returns can't be safely inlined because the Cranelift `return`
/// instruction would return from the *caller*, not just the inlined body.
fn body_has_return(body: &Block) -> bool {
    body.stmts.iter().any(|s| stmt_has_return(s))
}

fn stmt_has_return(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Return { .. } => true,
        Stmt::If { then_, else_, .. } => {
            then_.stmts.iter().any(|s| stmt_has_return(s))
                || else_
                    .as_ref()
                    .map_or(false, |b| b.stmts.iter().any(|s| stmt_has_return(s)))
        }
        Stmt::While { body, .. } | Stmt::ForIn { body, .. } => {
            body.stmts.iter().any(|s| stmt_has_return(s))
        }
        _ => false,
    }
}

fn stmt_calls_fn(stmt: &Stmt, name: &str) -> bool {
    match stmt {
        Stmt::Let { init, .. } => expr_calls_fn(&init.kind, name),
        Stmt::Return { value, .. } => expr_calls_fn(&value.kind, name),
        Stmt::Expr { expr, .. } => expr_calls_fn(&expr.kind, name),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_calls_fn(&cond.kind, name)
                || then_.stmts.iter().any(|s| stmt_calls_fn(s, name))
                || else_
                    .as_ref()
                    .map_or(false, |b| b.stmts.iter().any(|s| stmt_calls_fn(s, name)))
        }
        Stmt::While { cond, body, .. } => {
            expr_calls_fn(&cond.kind, name) || body.stmts.iter().any(|s| stmt_calls_fn(s, name))
        }
        Stmt::ForIn { iterable, body, .. } => {
            expr_calls_fn(&iterable.kind, name) || body.stmts.iter().any(|s| stmt_calls_fn(s, name))
        }
        _ => false,
    }
}

fn expr_calls_fn(kind: &ExprKind, name: &str) -> bool {
    match kind {
        ExprKind::Call(callee, args) => {
            if let ExprKind::Ident(n) = &callee.kind {
                if n == name {
                    return true;
                }
            }
            expr_calls_fn(&callee.kind, name)
                || args.iter().any(|a| expr_calls_fn(&a.expr().kind, name))
        }
        ExprKind::Binary(l, _, r) => expr_calls_fn(&l.kind, name) || expr_calls_fn(&r.kind, name),
        ExprKind::Unary(_, e) | ExprKind::Assign(_, e) => expr_calls_fn(&e.kind, name),
        ExprKind::List(elems) => elems.iter().any(|e| expr_calls_fn(&e.kind, name)),
        ExprKind::Map(entries) => entries.iter().any(|(_, v)| expr_calls_fn(&v.kind, name)),
        ExprKind::Member(obj, _) | ExprKind::OptMember(obj, _) => expr_calls_fn(&obj.kind, name),
        ExprKind::Index(obj, idx) => {
            expr_calls_fn(&obj.kind, name) || expr_calls_fn(&idx.kind, name)
        }
        ExprKind::InterpolatedStr(parts) => parts.iter().any(|p| expr_calls_fn(&p.kind, name)),
        ExprKind::Coalesce(l, r) | ExprKind::Pipe(l, r) => {
            expr_calls_fn(&l.kind, name) || expr_calls_fn(&r.kind, name)
        }
        _ => false,
    }
}

fn can_jit_expr(kind: &ExprKind) -> bool {
    match kind {
        ExprKind::Null | ExprKind::Bool(_) | ExprKind::Number(_) => true,
        // Idents are usually fine (they resolve to locals at lowering time),
        // but a handful of bare names resolve to dynamic runtime globals
        // (config-service namespaces, the `mail` / `upload` namespaces, etc.)
        // that the JIT can't lower. Reject them up-front so the route falls
        // back to the executor silently instead of producing a misleading
        // "unresolved variable" error during compilation.
        ExprKind::Ident(name) => !is_runtime_global_namespace(name),
        ExprKind::Binary(l, _, r) => can_jit_expr(&l.kind) && can_jit_expr(&r.kind),
        ExprKind::Unary(_, e) => can_jit_expr(&e.kind),
        ExprKind::Assign(_, e) => can_jit_expr(&e.kind),
        ExprKind::Str(_) => true,
        ExprKind::InterpolatedStr(parts) => parts.iter().all(|p| can_jit_expr(&p.kind)),
        ExprKind::Call(callee, args) => {
            can_jit_expr(&callee.kind) && args.iter().all(|a| can_jit_expr(&a.expr().kind))
        }
        ExprKind::Member(obj, _) | ExprKind::OptMember(obj, _) => can_jit_expr(&obj.kind),
        ExprKind::Index(obj, idx) => can_jit_expr(&obj.kind) && can_jit_expr(&idx.kind),
        ExprKind::List(items) => items.iter().all(|i| can_jit_expr(&i.kind)),
        ExprKind::Map(entries) => entries.iter().all(|(_, v)| can_jit_expr(&v.kind)),
        ExprKind::Coalesce(a, b) => can_jit_expr(&a.kind) && can_jit_expr(&b.kind),
        ExprKind::Match { value, arms } => {
            can_jit_expr(&value.kind) && arms.iter().all(|(_, body)| can_jit_expr(&body.kind))
        }
        ExprKind::StructInit(_, fields) => fields.iter().all(|(_, e)| can_jit_expr(&e.kind)),
        ExprKind::FieldAssign(obj, _, val) => can_jit_expr(&obj.kind) && can_jit_expr(&val.kind),
        ExprKind::IndexAssign(obj, idx, val) => {
            can_jit_expr(&obj.kind) && can_jit_expr(&idx.kind) && can_jit_expr(&val.kind)
        }
        ExprKind::Catch(inner, handler) => {
            can_jit_expr(&inner.kind)
                && match handler {
                    CatchHandler::Block(_, block) => can_jit_block(block),
                    CatchHandler::Arrow(_, expr) => can_jit_expr(&expr.kind),
                }
        }
        ExprKind::ForceThrow(_) => false,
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
    user_fn_arities: &HashMap<String, usize>,
    memo_fn_indices: &HashMap<String, usize>,
    inlinable_fns: &HashMap<String, (Vec<Param>, Block)>,
    direct_args: bool,
    numeric_fns: &HashSet<String>,
    seed_numeric_params: bool,
) -> Result<(), JitError> {
    let pointer_type = module.target_config().pointer_type();

    // Declare runtime trampoline imports.
    let binop_sig = abi::binary_op_signature(pointer_type);

    let rt_add_id = module.declare_function("rt_value_add", Linkage::Import, &binop_sig)?;
    let rt_eq_id = module.declare_function("rt_value_eq", Linkage::Import, &binop_sig)?;
    let rt_call_memo_id = module.declare_function(
        "rt_call_memo",
        Linkage::Import,
        &abi::call_fn_signature(pointer_type),
    )?;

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
    let rt_iter_len_id = module.declare_function(
        "rt_iter_len",
        Linkage::Import,
        &abi::iter_len_signature(pointer_type),
    )?;
    let rt_iter_get_id = module.declare_function(
        "rt_iter_get",
        Linkage::Import,
        &abi::iter_get_signature(pointer_type),
    )?;
    let rt_struct_init_id = module.declare_function(
        "rt_struct_init",
        Linkage::Import,
        &abi::struct_init_signature(pointer_type),
    )?;
    let rt_field_assign_id = module.declare_function(
        "rt_field_assign",
        Linkage::Import,
        &abi::field_assign_signature(pointer_type),
    )?;
    let rt_index_assign_id = module.declare_function(
        "rt_index_assign",
        Linkage::Import,
        &abi::index_assign_signature(pointer_type),
    )?;
    let rt_set_header_id = module.declare_function(
        "rt_set_header",
        Linkage::Import,
        &abi::set_header_signature(pointer_type),
    )?;
    let rt_set_cookie_id = module.declare_function(
        "rt_set_cookie",
        Linkage::Import,
        &abi::set_cookie_signature(pointer_type),
    )?;
    let rt_throw_id = module.declare_function(
        "rt_throw",
        Linkage::Import,
        &abi::throw_signature(pointer_type),
    )?;
    let rt_check_thrown_id = module.declare_function(
        "rt_check_thrown",
        Linkage::Import,
        &abi::check_thrown_signature(pointer_type),
    )?;
    let rt_clear_thrown_id = module.declare_function(
        "rt_clear_thrown",
        Linkage::Import,
        &abi::check_thrown_signature(pointer_type),
    )?;
    let rt_match_eq_id = module.declare_function(
        "rt_match_eq",
        Linkage::Import,
        &abi::match_eq_signature(pointer_type),
    )?;
    let rt_lookup_injected_id = module.declare_function(
        "rt_lookup_injected",
        Linkage::Import,
        &abi::lookup_injected_signature(pointer_type),
    )?;

    let mut ctx = module.make_context();
    if direct_args {
        ctx.func.signature = abi::direct_fn_signature(pointer_type, params.len());
    } else {
        ctx.func.signature = abi::jit_fn_signature(pointer_type);
    }

    let mut fb_ctx = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);

    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);

    let ctx_ptr = builder.block_params(entry)[0];

    // Set up local variables for function params.
    let mut locals: HashMap<String, Variable> = HashMap::new();
    if direct_args {
        // Direct-arg mode: params arrive as block params [1..=arity].
        for (i, param) in params.iter().enumerate() {
            let var = builder.declare_var(types::I64);
            let val = builder.block_params(entry)[i + 1];
            builder.def_var(var, val);
            locals.insert(param.name.clone(), var);
        }
    } else {
        // Generic mode: params loaded from args array pointer.
        let args_ptr = builder.block_params(entry)[1];
        let _nargs = builder.block_params(entry)[2];
        for (i, param) in params.iter().enumerate() {
            let var = builder.declare_var(types::I64);
            let offset = (i * 8) as i32;
            let val = builder
                .ins()
                .load(types::I64, MemFlags::trusted(), args_ptr, offset);
            builder.def_var(var, val);
            locals.insert(param.name.clone(), var);
        }
    }

    // Import runtime function references.
    let rt_add_ref = module.declare_func_in_func(rt_add_id, builder.func);
    let rt_eq_ref = module.declare_func_in_func(rt_eq_id, builder.func);
    let rt_make_string_ref = module.declare_func_in_func(rt_make_string_id, builder.func);
    let rt_make_list_ref = module.declare_func_in_func(rt_make_list_id, builder.func);
    let rt_make_map_ref = module.declare_func_in_func(rt_make_map_id, builder.func);
    let rt_get_member_ref = module.declare_func_in_func(rt_get_member_id, builder.func);
    let rt_get_index_ref = module.declare_func_in_func(rt_get_index_id, builder.func);
    let rt_call_builtin_ref = module.declare_func_in_func(rt_call_builtin_id, builder.func);
    let rt_call_method_ref = module.declare_func_in_func(rt_call_method_id, builder.func);
    let rt_concat_strings_ref = module.declare_func_in_func(rt_concat_strings_id, builder.func);
    let rt_iter_len_ref = module.declare_func_in_func(rt_iter_len_id, builder.func);
    let rt_iter_get_ref = module.declare_func_in_func(rt_iter_get_id, builder.func);
    let rt_struct_init_ref = module.declare_func_in_func(rt_struct_init_id, builder.func);
    let rt_field_assign_ref = module.declare_func_in_func(rt_field_assign_id, builder.func);
    let rt_index_assign_ref = module.declare_func_in_func(rt_index_assign_id, builder.func);
    let rt_set_header_ref = module.declare_func_in_func(rt_set_header_id, builder.func);
    let rt_set_cookie_ref = module.declare_func_in_func(rt_set_cookie_id, builder.func);
    let rt_throw_ref = module.declare_func_in_func(rt_throw_id, builder.func);
    let rt_check_thrown_ref = module.declare_func_in_func(rt_check_thrown_id, builder.func);
    let rt_clear_thrown_ref = module.declare_func_in_func(rt_clear_thrown_id, builder.func);
    let rt_match_eq_ref = module.declare_func_in_func(rt_match_eq_id, builder.func);
    let rt_call_memo_ref = module.declare_func_in_func(rt_call_memo_id, builder.func);
    let rt_lookup_injected_ref = module.declare_func_in_func(rt_lookup_injected_id, builder.func);

    let rt_refs = RuntimeRefs {
        add: rt_add_ref,
        eq: rt_eq_ref,
        make_string: rt_make_string_ref,
        make_list: rt_make_list_ref,
        make_map: rt_make_map_ref,
        get_member: rt_get_member_ref,
        get_index: rt_get_index_ref,
        call_builtin: rt_call_builtin_ref,
        call_method: rt_call_method_ref,
        concat_strings: rt_concat_strings_ref,
        iter_len: rt_iter_len_ref,
        iter_get: rt_iter_get_ref,
        struct_init: rt_struct_init_ref,
        field_assign: rt_field_assign_ref,
        index_assign: rt_index_assign_ref,
        set_header: rt_set_header_ref,
        set_cookie: rt_set_cookie_ref,
        throw: rt_throw_ref,
        check_thrown: rt_check_thrown_ref,
        clear_thrown: rt_clear_thrown_ref,
        match_eq: rt_match_eq_ref,
        call_memo: rt_call_memo_ref,
        lookup_injected: rt_lookup_injected_ref,
    };

    // Import user function references for direct calls (excluding memo fns).
    let mut user_fn_refs: HashMap<String, ir::FuncRef> = HashMap::new();
    for (name, &uid) in user_fn_ids {
        if !memo_fn_indices.contains_key(name) {
            let fref = module.declare_func_in_func(uid, builder.func);
            user_fn_refs.insert(name.clone(), fref);
        }
    }

    let mut initial_numeric_locals = HashSet::new();
    if seed_numeric_params {
        for p in params {
            initial_numeric_locals.insert(p.name.clone());
        }
    }

    let mut compiler = FnCompiler {
        builder: &mut builder,
        locals: &mut locals,
        ctx_ptr,
        rt: &rt_refs,
        pointer_type,
        user_fn_refs: &user_fn_refs,
        user_fn_arities,
        memo_fn_indices,
        inlinable_fns,
        inline_depth: 0,
        numeric_fns,
        break_block: None,
        continue_block: None,
        return_merge: None,
        numeric_locals: initial_numeric_locals,
        throw_target: None,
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

/// Generate a thin wrapper with the generic JitFnPtr signature that
/// loads args from the array pointer and tail-calls the direct-arg version.
/// This keeps exec.rs compatibility while JIT→JIT calls use the fast path.
pub fn define_generic_wrapper(
    module: &mut impl Module,
    wrapper_id: FuncId,
    direct_id: FuncId,
    arity: usize,
) -> Result<(), JitError> {
    let pointer_type = module.target_config().pointer_type();

    let mut ctx = module.make_context();
    ctx.func.signature = abi::jit_fn_signature(pointer_type);

    let mut fb_ctx = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);

    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);

    let ctx_ptr = builder.block_params(entry)[0];
    let args_ptr = builder.block_params(entry)[1];
    // _nargs ignored — arity is known at compile time.

    // Import the direct-arg function.
    let direct_ref = module.declare_func_in_func(direct_id, builder.func);

    // Load args from the array and forward to the direct-arg version.
    let mut call_args = vec![ctx_ptr];
    for i in 0..arity {
        let offset = (i * 8) as i32;
        let val = builder
            .ins()
            .load(types::I64, MemFlags::trusted(), args_ptr, offset);
        call_args.push(val);
    }

    let call = builder.ins().call(direct_ref, &call_args);
    let result = builder.inst_results(call)[0];
    builder.ins().return_(&[result]);

    builder.finalize();

    module
        .define_function(wrapper_id, &mut ctx)
        .map_err(|e| JitError::Codegen(e.to_string()))?;
    module.clear_context(&mut ctx);

    Ok(())
}

/// Analyze user function bodies and return the set of function names that
/// are proven to never return non-numeric values. A function qualifies if
/// its body contains no string literals, no list/map/struct constructors,
/// and only calls JIT-compiled user functions (not arbitrary builtins).
/// Self-recursive calls are assumed numeric (consistent by induction).
pub fn compute_numeric_fns(
    funcs: &ryo_value::functions::FunctionRegistry,
    user_fn_ids: &HashMap<String, cranelift_module::FuncId>,
) -> HashSet<String> {
    let mut result = HashSet::new();
    for fn_decl in &funcs.funcs {
        if user_fn_ids.contains_key(&fn_decl.name)
            && block_is_numeric_safe(&fn_decl.body, user_fn_ids)
        {
            result.insert(fn_decl.name.clone());
        }
    }
    result
}

fn block_is_numeric_safe(
    block: &Block,
    user_fns: &HashMap<String, cranelift_module::FuncId>,
) -> bool {
    block
        .stmts
        .iter()
        .all(|s| stmt_is_numeric_safe(s, user_fns))
}

fn stmt_is_numeric_safe(stmt: &Stmt, user_fns: &HashMap<String, cranelift_module::FuncId>) -> bool {
    match stmt {
        Stmt::Let { init, .. } => expr_is_numeric_safe(&init.kind, user_fns),
        Stmt::Return { value, .. } => expr_is_numeric_safe(&value.kind, user_fns),
        Stmt::Expr { expr, .. } => expr_is_numeric_safe(&expr.kind, user_fns),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_is_numeric_safe(&cond.kind, user_fns)
                && block_is_numeric_safe(then_, user_fns)
                && else_
                    .as_ref()
                    .map_or(true, |e| block_is_numeric_safe(e, user_fns))
        }
        Stmt::While { cond, body, .. } => {
            expr_is_numeric_safe(&cond.kind, user_fns) && block_is_numeric_safe(body, user_fns)
        }
        Stmt::Block(b) => block_is_numeric_safe(b, user_fns),
        Stmt::ForIn { iterable, body, .. } => {
            expr_is_numeric_safe(&iterable.kind, user_fns) && block_is_numeric_safe(body, user_fns)
        }
        Stmt::Loop { body, .. } => block_is_numeric_safe(body, user_fns),
        Stmt::Break { .. } | Stmt::Continue { .. } => true,
        _ => false,
    }
}

fn expr_is_numeric_safe(
    kind: &ExprKind,
    user_fns: &HashMap<String, cranelift_module::FuncId>,
) -> bool {
    match kind {
        ExprKind::Number(_) | ExprKind::Bool(_) | ExprKind::Null => true,
        ExprKind::Ident(_) => true, // variables — analysis is conservative elsewhere
        ExprKind::Binary(l, _, r) => {
            expr_is_numeric_safe(&l.kind, user_fns) && expr_is_numeric_safe(&r.kind, user_fns)
        }
        ExprKind::Unary(_, e) => expr_is_numeric_safe(&e.kind, user_fns),
        ExprKind::Assign(_, e) => expr_is_numeric_safe(&e.kind, user_fns),
        ExprKind::Call(callee, args) => {
            // Only calls to known JIT-compiled user functions are safe
            let callee_ok = matches!(&callee.kind, ExprKind::Ident(name)
                if user_fns.contains_key(name.as_str()));
            callee_ok
                && args
                    .iter()
                    .all(|a| expr_is_numeric_safe(&a.expr().kind, user_fns))
        }
        // These produce non-numeric values → function is NOT numeric-safe
        ExprKind::Str(_)
        | ExprKind::InterpolatedStr(_)
        | ExprKind::List(_)
        | ExprKind::Map(_)
        | ExprKind::StructInit(_, _)
        | ExprKind::Html(_) => false,
        // Member/index access might return non-numeric
        ExprKind::Member(_, _) | ExprKind::Index(_, _) => false,
        // For other patterns, be conservative
        ExprKind::Match { value, arms } => {
            expr_is_numeric_safe(&value.kind, user_fns)
                && arms
                    .iter()
                    .all(|arm| expr_is_numeric_safe(&arm.1.kind, user_fns))
        }
        ExprKind::Coalesce(a, b) => {
            expr_is_numeric_safe(&a.kind, user_fns) && expr_is_numeric_safe(&b.kind, user_fns)
        }
        ExprKind::Catch(inner, _) => expr_is_numeric_safe(&inner.kind, user_fns),
        ExprKind::ForceThrow(inner) => expr_is_numeric_safe(&inner.kind, user_fns),
        _ => false,
    }
}
