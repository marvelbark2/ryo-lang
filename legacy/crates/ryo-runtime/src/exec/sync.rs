use std::sync::Arc;

use ryo_compiler::ast::{Block, Expr, ExprKind, MapKey, Stmt};

use super::{CallFrame, Executor, RuntimeControl, RyoMap, Value, VarRef};
use ryo_value::value::check_type;

impl Executor {
    /// sync builtin (Range, Json, Math, etc.) and all arguments are "simple".
    ///
    /// Returns `Some(Ok(v))` if handled, `Some(Err(e))` on error, `None` if
    /// the caller must fall back to `eval_expr`.
    ///
    /// This is a plain `fn` (NOT async), so it adds **zero** future state-
    /// machine overhead to `execute_block_val`.  Calling the async
    /// `call_builtin` instead would embed its large state (Sleep, HTTP, etc.)
    /// into every caller's future — causing a 20 %+ regression in unrelated
    /// paths.  The sync `call_builtin_sync` avoids this entirely.
    pub(super) fn try_direct_call_sync(
        &mut self,
        expr: &Expr,
    ) -> Option<Result<Value, RuntimeControl>> {
        let ExprKind::Call(dc_callee, dc_args) = &expr.kind else {
            return None;
        };
        let n = dc_args.len();
        if n > 8 || dc_args.iter().any(|a| a.is_named()) {
            return None;
        }
        let mut buf: [std::mem::MaybeUninit<Value>; 8] =
            unsafe { std::mem::MaybeUninit::uninit().assume_init() };
        for (i, ca) in dc_args.iter().enumerate() {
            match self.eval_simple(ca.expr()) {
                Some(v) => buf[i].write(v),
                None => return None,
            };
        }
        if let ExprKind::Ident(name) = &dc_callee.kind {
            let args =
                unsafe { &*(&buf[..n] as *const [std::mem::MaybeUninit<Value>] as *const [Value]) };
            if let Some(res) = ryo_builtins::call_builtin_sync(name, args) {
                #[cfg(feature = "trace")]
                eprintln!("[TRACE][BSYNC ] {name}(arity={n})");
                return Some(res.map_err(RuntimeControl::Error));
            }
        }
        None
    }

    /// Synchronous fast path for simple user-function calls.
    ///
    /// Attempts to execute the function body without any `await` or heap-
    /// allocated `BoxFuture`.  Returns `Some(value)` on success, `None` if
    /// the body contains async operations or complex control flow (the caller
    /// must then fall back to `execute_user_fn`).
    ///
    /// Saves the ~20 ns BoxFuture heap allocation per call for the common case
    /// of simple leaf functions (e.g. `fn add(a,b) { return a + b }`).
    ///
    /// Excluded: memo functions, deferred functions, typed-param functions,
    /// JIT-compiled functions, functions whose body requires async evaluation.
    pub(super) fn try_execute_user_fn_sync(&mut self, fn_idx: usize, args: &[Value]) -> Option<Value> {
        if !self.funcs.is_sync_eligible(fn_idx) {
            return None;
        }
        if let Some(Some(_)) = self.jit_fn_ptrs.get(fn_idx) {
            return None;
        }
        #[cfg(feature = "trace")]
        {
            let fn_name = self.funcs.get(fn_idx).name.as_str();
            eprintln!(
                "[TRACE][SFNSYN] {} (idx={}, arity={})",
                fn_name,
                fn_idx,
                args.len()
            );
        }

        let slot_count = self.funcs.fn_slot_counts[fn_idx] as usize;
        let param_count = self.funcs.fn_param_counts[fn_idx] as usize;
        let body: *const Block = self.funcs.fn_body_ptrs[fn_idx] as *const Block;

        let base = self.locals_slab.len();
        let provided = args.len().min(param_count);
        if provided == slot_count {
            for a in args.iter().take(provided) {
                self.locals_slab.push(a.clone());
            }
        } else {
            self.locals_slab.resize(base + slot_count, Value::null());
            for i in 0..provided {
                self.locals_slab[base + i] = args[i].clone();
            }
        }
        self.frames.push(CallFrame { base });

        let result = unsafe { self.try_execute_block_sync(&*body) };

        self.frames.pop();
        self.locals_slab.truncate(base);
        result
    }

    /// Attempt to evaluate a block synchronously (no async, no AR boxing).
    ///
    /// Returns `Some(value)` if every statement could be evaluated via
    /// `eval_simple` / `try_direct_call_sync`.  Returns `None` if any step
    /// requires async — the caller must fall back to the full async path.
    pub(super) fn try_execute_block_sync(&mut self, block: &Block) -> Option<Value> {
        let stmts = &block.stmts;
        if stmts.is_empty() {
            return Some(Value::null());
        }
        let (init, last) = (&stmts[..stmts.len() - 1], &stmts[stmts.len() - 1]);

        for s in init {
            match s {
                Stmt::Let {
                    id,
                    name,
                    type_ann,
                    init,
                    ..
                } if self.injected_bindings.is_empty() => {
                    let val = self.eval_simple(init)?;
                    if let Some(type_ann) = type_ann
                        && check_type(&val, type_ann, name).is_err()
                    {
                        return None;
                    }
                    let sid = id.0 as usize;
                    if sid < self.resolutions.len()
                        && let Some(VarRef::Local(slot)) = self.resolutions[sid]
                        && let Some(frame) = self.frames.last()
                    {
                        self.locals_slab[frame.base + slot as usize] = val;
                    } else {
                        return None;
                    }
                }
                _ => return None,
            }
        }

        match last {
            Stmt::Expr { expr, .. } | Stmt::Return { value: expr, .. } => {
                if let Some(v) = self.eval_simple(expr) {
                    return Some(v);
                }
                if let Some(Ok(v)) = self.try_direct_call_sync(expr) {
                    return Some(v);
                }
                None
            }
            _ => None,
        }
    }

    /// Synchronous fast path for `Call(sync_builtin, [Map{ entries }])`.
    ///
    /// Builds the Map literal inline (resolving values via `eval_simple` /
    /// `try_execute_user_fn_sync`), then dispatches via `call_builtin_sync`.
    /// Returns `Some(value)` if fully handled, `None` to fall back to `eval_expr`.
    pub(super) fn try_direct_call_map_sync(&mut self, expr: &Expr) -> Option<Value> {
        let ExprKind::Call(dc_callee, dc_args) = &expr.kind else {
            return None;
        };
        if dc_args.len() != 1 || dc_args[0].is_named() {
            return None;
        }
        let arg_expr = dc_args[0].expr();
        let ExprKind::Map(entries) = &arg_expr.kind else {
            return None;
        };
        let ExprKind::Ident(name) = &dc_callee.kind else {
            return None;
        };

        let mut map = RyoMap::with_capacity(entries.len());
        for (k, vexpr) in entries {
            let key: Arc<str> = match k {
                MapKey::Ident(s) => s.clone(),
                MapKey::Str(s) => s.clone(),
            };
            let val = if let Some(v) = self.eval_simple(vexpr) {
                v
            } else if let ExprKind::Call(_, inner_args) = &vexpr.kind
                && inner_args.len() <= 8
                && inner_args.iter().all(|a| !a.is_named())
            {
                let cid = vexpr.id.0 as usize;
                if let Some(fn_idx) = self.call_resolutions.get(cid).copied().flatten() {
                    let ExprKind::Call(_, ref ia) = vexpr.kind else {
                        unreachable!()
                    };
                    let mut cbuf = [
                        Value::null(),
                        Value::null(),
                        Value::null(),
                        Value::null(),
                        Value::null(),
                        Value::null(),
                        Value::null(),
                        Value::null(),
                    ];
                    let cn = ia.len();
                    for (j, ca) in ia.iter().enumerate() {
                        cbuf[j] = self.eval_simple(ca.expr())?;
                    }
                    self.try_execute_user_fn_sync(fn_idx, &cbuf[..cn])?
                } else if let Some(Ok(v)) = self.try_direct_call_sync(vexpr) {
                    v
                } else {
                    return None;
                }
            } else {
                return None;
            };
            map.insert_new(key, val);
        }

        if name.as_str() == "json" {
            let body = ryo_builtins::json::to_json_from_map(&map)
                .unwrap_or_else(|e| format!(r#"{{"error": "{e}"}}"#));
            let resp = ryo_value::value::Response::json_owned(body);
            return Some(Value::response(resp));
        }
        let map_val = Value::map_no_gc(map);
        if let Some(Ok(v)) = ryo_builtins::call_builtin_sync(name, &[map_val]) {
            Some(v)
        } else {
            None
        }
    }
}