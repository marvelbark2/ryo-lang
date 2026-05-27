use super::{
    Block, CallFrame, Executor, Expr, FnDecl, FnExpr, JitContext, RuntimeControl, Stmt,
    TypeAnnotation, Value,
};

enum UserFnArgs<'a> {
    Borrowed(&'a [Value]),
    Owned(Vec<Value>),
}

impl<'a> UserFnArgs<'a> {
    fn as_slice(&self) -> &[Value] {
        match self {
            Self::Borrowed(args) => args,
            Self::Owned(args) => args.as_slice(),
        }
    }

    fn get(&self, index: usize) -> Option<&Value> {
        self.as_slice().get(index)
    }

    fn take_or_clone(&mut self, index: usize) -> Value {
        match self {
            Self::Borrowed(args) => args.get(index).cloned().unwrap_or_else(Value::null),
            Self::Owned(args) => {
                if index < args.len() {
                    std::mem::replace(&mut args[index], Value::null())
                } else {
                    Value::null()
                }
            }
        }
    }
}

impl Executor {
    pub async fn execute_fn(&mut self, f: &FnExpr) -> Result<Value, String> {
        if f.params.is_empty()
            && !f.has_defer
            && self.cancel_flag.is_none()
            && self.injected_bindings.is_empty()
        {
            let stmts = &f.body.stmts;
            if stmts.is_empty() {
                return Ok(Value::null());
            }
            if stmts.len() == 1 {
                let value_ptr: Option<*const Expr> = match &stmts[0] {
                    Stmt::Return { value, .. } => Some(value as *const Expr),
                    Stmt::Expr { expr, .. } => Some(expr as *const Expr),
                    _ => None,
                };
                if let Some(vp) = value_ptr {
                    let value = unsafe { &*vp };
                    if let Some(v) = self.try_direct_call_map_sync(value) {
                        return Ok(v);
                    }
                    if let Some(Ok(v)) = self.try_direct_call_sync(value) {
                        return Ok(v);
                    }
                    if let Some(v) = self.eval_simple(value) {
                        return Ok(v);
                    }
                }
            }
        }
        self.execute_fn_with_args(f, &[]).await
    }

    pub async fn execute_fn_with_args(
        &mut self,
        f: &FnExpr,
        args: &[Value],
    ) -> Result<Value, String> {
        self.execute_fn_with_arg_source(f, UserFnArgs::Borrowed(args))
            .await
    }

    pub async fn execute_fn_with_owned_args(
        &mut self,
        f: &FnExpr,
        args: Vec<Value>,
    ) -> Result<Value, String> {
        self.execute_fn_with_arg_source(f, UserFnArgs::Owned(args))
            .await
    }

    async fn execute_fn_with_arg_source(
        &mut self,
        f: &FnExpr,
        mut args: UserFnArgs<'_>,
    ) -> Result<Value, String> {
        let _cancel_scope = self
            .cancel_flag
            .as_ref()
            .map(|f| ryo_builtins::enter_cancel_scope(Some(f.clone())));
        if let Err(RuntimeControl::Error(e)) = self.check_cancelled() {
            return Err(e);
        }

        let slot_count = (f.local_count as usize).max(f.params.len());
        let base = self.locals_slab.len();
        if slot_count > 0 {
            self.locals_slab.resize(base + slot_count, Value::null());
            for i in 0..f.params.len() {
                self.locals_slab[base + i] = args.take_or_clone(i);
            }
            self.frames.push(CallFrame { base });
        }

        let has_defer = f.has_defer;
        if has_defer {
            self.defer_stack
                .push(self.defer_pool.pop().unwrap_or_default());
        }
        let result = self.execute_block_val(&f.body).await;

        if has_defer {
            let mut defer_frame = self.defer_stack.pop().unwrap_or_default();
            if !defer_frame.is_empty() {
                let defer_addrs = std::mem::take(&mut defer_frame);
                self.run_deferred_blocks(defer_addrs).await;
            }
            self.defer_pool.push(defer_frame);
        }

        if slot_count > 0 {
            self.frames.pop();
            self.locals_slab.truncate(base);
        }

        match result {
            Ok(v) => Ok(v),
            Err(RuntimeControl::Return(v)) => Ok(v),
            Err(RuntimeControl::Error(e)) => Err(e),
            Err(RuntimeControl::Throw(v)) => Err(format!("Uncaught throw: {}", v.stringify())),
            Err(RuntimeControl::Break) => Err("Cannot use 'break' inside function".into()),
            Err(RuntimeControl::Continue) => Err("Cannot use 'continue' inside function".into()),
            Err(RuntimeControl::Emit(_)) => Err("Cannot use 'emit' outside of stream block".into()),
        }
    }

    pub async fn execute_user_fn(
        &mut self,
        fn_idx: usize,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        self.execute_user_fn_inner(fn_idx, UserFnArgs::Borrowed(args))
            .await
    }

    pub(super) async fn execute_user_fn_owned(
        &mut self,
        fn_idx: usize,
        args: Vec<Value>,
    ) -> Result<Value, RuntimeControl> {
        self.execute_user_fn_inner(fn_idx, UserFnArgs::Owned(args))
            .await
    }

    async fn execute_user_fn_inner(
        &mut self,
        fn_idx: usize,
        mut args: UserFnArgs<'_>,
    ) -> Result<Value, RuntimeControl> {
        let _cancel_scope = self
            .cancel_flag
            .as_ref()
            .map(|f| ryo_builtins::enter_cancel_scope(Some(f.clone())));
        self.check_cancelled()?;
        #[cfg(feature = "trace")]
        {
            self.exec_trace_depth += 1;
            let fn_name = self.funcs.get(fn_idx).name.as_str();
            eprintln!(
                "[TRACE][CALL  ] {} (idx={}, arity={}, depth={})",
                fn_name,
                fn_idx,
                args.as_slice().len(),
                self.exec_trace_depth
            );
        }

        let is_memo = self.funcs.is_memo(fn_idx);
        if is_memo && let Some(cached) = self.memo_cache[fn_idx].get(args.as_slice()) {
            #[cfg(feature = "trace")]
            {
                let fn_name = self.funcs.get(fn_idx).name.as_str();
                eprintln!(
                    "[TRACE][MEMO  ] {} (idx={}, depth={})",
                    fn_name, fn_idx, self.exec_trace_depth
                );
                self.exec_trace_depth = self.exec_trace_depth.saturating_sub(1);
            }
            return Ok(cached.clone());
        }

        #[cfg(feature = "trace")]
        {
            let fn_name = self.funcs.get(fn_idx).name.as_str();
            let has_jit_ptr = self
                .jit_fn_ptrs
                .get(fn_idx)
                .is_some_and(|slot| slot.is_some());
            let is_blocking = self.funcs.blocking.contains(&fn_idx);
            let is_jit_blocked = self.funcs.jit_blocked.contains(&fn_idx);

            eprintln!(
                "[TRACE][JIT?  ] {} (idx={}, compiled={}, memo={}, blocking={}, jit_blocked={}, depth={})",
                fn_name,
                fn_idx,
                has_jit_ptr,
                is_memo,
                is_blocking,
                is_jit_blocked,
                self.exec_trace_depth
            );
        }

        if !is_memo
            && let Some(Some(fn_ptr)) = self.jit_fn_ptrs.get(fn_idx)
            && !self.funcs.jit_blocked.contains(&fn_idx)
        {
            let fn_ptr = *fn_ptr;
            if let Some(ref mut jit_ctx) = self.jit_ctx {
                let mut stack_buf = [0u64; 16];
                let heap_buf;
                let arg_slice = args.as_slice();
                let nan_args: &[u64] = if arg_slice.len() <= 16 {
                    for (i, a) in arg_slice.iter().enumerate() {
                        stack_buf[i] = a.to_bits();
                    }
                    &stack_buf[..arg_slice.len()]
                } else {
                    heap_buf = arg_slice.iter().map(|v| v.to_bits()).collect::<Vec<u64>>();
                    heap_buf.as_slice()
                };
                jit_ctx.thrown = 0;
                let raw = unsafe {
                    fn_ptr(
                        jit_ctx.as_mut() as *mut JitContext,
                        nan_args.as_ptr(),
                        nan_args.len() as u32,
                    )
                };
                if jit_ctx.thrown != 0 {
                    let thrown_val = Value::from_bits(jit_ctx.thrown);
                    jit_ctx.thrown = 0;
                    return Err(RuntimeControl::Throw(thrown_val));
                }
                #[cfg(feature = "trace")]
                {
                    let fn_name = self.funcs.get(fn_idx).name.as_str();
                    eprintln!(
                        "[TRACE][JIT   ] {} (idx={}, depth={})",
                        fn_name, fn_idx, self.exec_trace_depth
                    );
                    self.exec_trace_depth = self.exec_trace_depth.saturating_sub(1);
                }
                let value = Value::from_bits(raw);
                if let Some(return_type) = self.funcs.fn_return_type(fn_idx)
                    && let Err(e) = ryo_value::value::check_type(&value, return_type, "return")
                {
                    return Err(RuntimeControl::Error(e));
                }
                return Ok(value);
            }
        }

        let f: *const FnDecl = self.funcs.get(fn_idx) as *const FnDecl;
        let (slot_count, param_count, params, body) = unsafe {
            let slot_count = ((*f).local_count as usize).max((*f).params.len());
            let param_count = (*f).params.len();
            let params = &(*f).params as *const Vec<ryo_compiler::ast::Param>;
            let body = &(*f).body as *const Block;
            (slot_count, param_count, params, body)
        };

        if self.funcs.has_typed_params(fn_idx) {
            for i in 0..param_count {
                let null_arg;
                let arg = if let Some(arg) = args.get(i) {
                    arg
                } else {
                    null_arg = Value::null();
                    &null_arg
                };
                unsafe {
                    let params_ref = &(*params);
                    if let Some(ref type_ann) = params_ref[i].type_ann {
                        if let TypeAnnotation::Struct(type_name) = type_ann
                            && self.funcs.is_interface(type_name)
                        {
                            if !arg.is_null() {
                                if let Some(inst) = arg.as_struct_instance() {
                                    if !self.funcs.struct_implements(&inst.type_name, type_name) {
                                        return Err(RuntimeControl::Error(format!(
                                            "Type error: parameter '{}' expects a value implementing interface '{}', but '{}' does not implement it",
                                            params_ref[i].name, type_name, inst.type_name
                                        )));
                                    }
                                } else {
                                    return Err(RuntimeControl::Error(format!(
                                        "Type error: parameter '{}' expects interface '{}', got {}",
                                        params_ref[i].name,
                                        type_name,
                                        arg.type_name()
                                    )));
                                }
                            }
                        } else if let Err(e) =
                            ryo_value::value::check_type(arg, type_ann, &params_ref[i].name)
                        {
                            return Err(RuntimeControl::Error(e));
                        }
                    }
                }
            }
        }

        let memo_key = if is_memo {
            Some(args.as_slice().to_vec())
        } else {
            None
        };

        let base = self.locals_slab.len();
        self.locals_slab.resize(base + slot_count, Value::null());

        for i in 0..param_count {
            self.locals_slab[base + i] = args.take_or_clone(i);
        }

        self.frames.push(CallFrame { base });
        let has_defer = self.funcs.has_defer(fn_idx);
        if has_defer {
            self.defer_stack
                .push(self.defer_pool.pop().unwrap_or_default());
        }

        if !has_defer {
            if let Some(v) = unsafe { self.try_execute_block_sync(&*body) } {
                #[cfg(feature = "trace")]
                {
                    let fn_name = self.funcs.get(fn_idx).name.as_str();
                    eprintln!(
                        "[TRACE][SYNC  ] {} (idx={}, depth={})",
                        fn_name, fn_idx, self.exec_trace_depth
                    );
                    self.exec_trace_depth = self.exec_trace_depth.saturating_sub(1);
                }
                self.frames.pop();
                self.locals_slab.truncate(base);
                if let Some(return_type) = self.funcs.fn_return_type(fn_idx)
                    && let Err(e) = ryo_value::value::check_type(&v, return_type, "return")
                {
                    return Err(RuntimeControl::Error(e));
                }
                return Ok(v);
            }
        }

        #[cfg(feature = "trace")]
        {
            let fn_name = self.funcs.get(fn_idx).name.as_str();
            eprintln!(
                "[TRACE][INTERP] {} (idx={}, depth={})",
                fn_name, fn_idx, self.exec_trace_depth
            );
        }
        let result = unsafe { self.execute_block_val(&*body).await };

        if has_defer {
            let mut defer_frame = self.defer_stack.pop().unwrap_or_default();
            if !defer_frame.is_empty() {
                let defer_addrs = std::mem::take(&mut defer_frame);
                self.run_deferred_blocks(defer_addrs).await;
            }
            self.defer_pool.push(defer_frame);
        }

        self.frames.pop();
        self.locals_slab.truncate(base);

        let value = match result {
            Ok(v) => v,
            Err(RuntimeControl::Return(v)) => v,
            Err(other) => return Err(other),
        };

        if let Some(return_type) = self.funcs.fn_return_type(fn_idx)
            && let Err(e) = ryo_value::value::check_type(&value, return_type, "return")
        {
            return Err(RuntimeControl::Error(e));
        }

        if is_memo {
            self.memo_cache[fn_idx].insert(memo_key.unwrap(), value.clone());
        }

        #[cfg(feature = "trace")]
        {
            self.exec_trace_depth = self.exec_trace_depth.saturating_sub(1);
            eprintln!("[TRACE][RET   ] depth={}", self.exec_trace_depth);
        }

        Ok(value)
    }
}
