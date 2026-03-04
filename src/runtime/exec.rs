use super::builtins::call_builtin;
use super::control::RuntimeControl;
use super::env::Env;
use super::functions::FunctionRegistry;
use super::value::{LambdaDef, LazyOp, LazyStreamDef, StreamDef, Value};
use crate::compiler::ast::*;

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// A call frame: a window into `Executor::locals_slab`.
#[derive(Debug, Clone)]
struct CallFrame {
    /// Index of the first slot in the slab.
    base: usize,
}

#[derive(Clone, Copy, Debug)]
pub enum VarRef {
    Local(u16),
    // Global,
}

pub struct Executor {
    env: Env,
    funcs: Arc<FunctionRegistry>,

    /// Flat slab of locals shared across all active call frames.
    /// Push on entry, truncate on exit — zero heap allocation per call.
    locals_slab: Vec<Value>,
    frames: Vec<CallFrame>,

    /// Direct-indexed resolution tables (ExprId -> info).
    /// Indexed by `expr.id.0`; `None` means "not a local" or "not a known call".
    resolutions: Box<[Option<VarRef>]>,
    call_resolutions: Box<[Option<usize>]>,

    /// Per-function memoization cache: fn_index → (args → result).
    memo_cache: Vec<HashMap<Vec<Value>, Value>>,

    /// Path params extracted from the URL (e.g. `/users/{id}` → `{"id": "42"}`).
    /// Consumed lazily when the parser-injected `let id = null` statement executes.
    path_params: HashMap<String, String>,

    /// Pipeline ops for lazy stream materialization (used by execute_stream_stmt_piped).
    pipeline_ops: Vec<LazyOp>,
}

impl Executor {
    pub fn new(
        funcs: Arc<FunctionRegistry>,
        resolutions: HashMap<ExprId, VarRef>,
        call_resolutions: HashMap<ExprId, usize>,
    ) -> Self {
        // Build flat indexed arrays from the resolver HashMaps.
        // ExprId values are dense u32s starting from 0.
        let max_id = resolutions
            .keys()
            .chain(call_resolutions.keys())
            .map(|k| k.0)
            .max()
            .unwrap_or(0) as usize;

        let mut res_arr = vec![None; max_id + 1].into_boxed_slice();
        for (id, vr) in &resolutions {
            res_arr[id.0 as usize] = Some(*vr);
        }

        let mut call_arr = vec![None; max_id + 1].into_boxed_slice();
        for (id, idx) in &call_resolutions {
            call_arr[id.0 as usize] = Some(*idx);
        }

        // Build per-function memo cache (empty maps for memoized fns).
        let memo_cache = (0..funcs.funcs.len()).map(|_| HashMap::new()).collect();

        Self {
            env: Env::new(),
            funcs,
            locals_slab: Vec::with_capacity(64),
            frames: Vec::new(),
            resolutions: res_arr,
            call_resolutions: call_arr,
            memo_cache,
            path_params: HashMap::new(),
            pipeline_ops: Vec::new(),
        }
    }

    pub fn define_path_param(&mut self, name: &str, value: &str) {
        self.path_params.insert(name.to_string(), value.to_string());
    }
    pub fn define_param(
        &mut self,
        name: &str,
        method: &str,
        path: &str,
        query: HashMap<String, String>,
    ) {
        let mut req = HashMap::new();
        req.insert(Rc::<str>::from("method"), Value::str(method));
        req.insert(Rc::<str>::from("path"), Value::str(path));

        // req.query as a map of strings
        let mut qmap = HashMap::new();
        for (k, v) in query {
            qmap.insert(Rc::<str>::from(k.as_str()), Value::str(v));
        }
        req.insert(Rc::<str>::from("query"), Value::map(qmap));

        self.env.define(name.to_string(), Value::map(req));
    }

    pub fn execute_fn(&mut self, f: &FnExpr) -> Result<Value, String> {
        self.env.begin_scope();
        let result = self.execute_block(&f.body);
        self.env.end_scope();

        match result {
            Ok(_) => Ok(Value::null()),
            Err(RuntimeControl::Return(v)) => Ok(v),
            Err(RuntimeControl::Error(e)) => Err(e),
            Err(RuntimeControl::Break) => Err("Cannot use 'break' inside function".into()),
            Err(RuntimeControl::Continue) => Err("Cannot use 'continue' inside function".into()),
            Err(RuntimeControl::Emit(_)) => Err("Cannot use 'emit' outside of stream block".into()),
        }
    }

    fn execute_user_fn(&mut self, fn_idx: usize, args: &[Value]) -> Result<Value, RuntimeControl> {
        // ---- Memo cache check ----
        let is_memo = self.funcs.is_memo(fn_idx);
        if is_memo {
            if let Some(cached) = self.memo_cache[fn_idx].get(args) {
                return Ok(cached.clone());
            }
        }

        let f: *const FnDecl = self.funcs.get(fn_idx) as *const FnDecl;
        let (slot_count, param_count, params, body) = unsafe {
            let slot_count = ((*f).local_count as usize).max((*f).params.len());
            let param_count = (*f).params.len();
            let params = &(*f).params as *const Vec<crate::compiler::ast::Param>;
            let body = &(*f).body as *const Block;
            (slot_count, param_count, params, body)
        };

        let base = self.locals_slab.len();

        // Extend slab with Null — safe, cheap when capacity is sufficient.
        self.locals_slab.resize(base + slot_count, Value::null());

        // Write params into slots 0..param_count
        for i in 0..param_count {
            let arg = args.get(i).cloned().unwrap_or(Value::null());
            // Runtime type check if param has a type annotation
            unsafe {
                let params_ref = &(*params);
                if let Some(ref type_ann) = params_ref[i].type_ann {
                    if let Err(e) =
                        crate::runtime::value::check_type(&arg, type_ann, &params_ref[i].name)
                    {
                        return Err(RuntimeControl::Error(e));
                    }
                }
            }
            self.locals_slab[base + i] = arg;
        }

        self.frames.push(CallFrame { base });

        // SAFETY: body points into Arc<FunctionRegistry> which outlives this call.
        let result = unsafe { self.execute_block(&*body) };

        self.frames.pop();
        self.locals_slab.truncate(base);

        let value = match result {
            Ok(()) => Value::null(),
            Err(RuntimeControl::Return(v)) => v,
            Err(other) => return Err(other),
        };

        // ---- Memo: store result ----
        if is_memo {
            self.memo_cache[fn_idx].insert(args.to_vec(), value.clone());
        }

        Ok(value)
    }

    fn execute_block(&mut self, block: &Block) -> Result<(), RuntimeControl> {
        for stmt in &block.stmts {
            self.execute_stmt(stmt)?;
        }
        Ok(())
    }

    fn execute_stmt(&mut self, stmt: &Stmt) -> Result<(), RuntimeControl> {
        match stmt {
            Stmt::Let { id, name, init, .. } => {
                // If this is a parser-injected path-param placeholder (`let id = null`),
                // use the real extracted value instead of evaluating the null init.
                let val = if let Some(pv) = self.path_params.remove(name.as_str()) {
                    Value::str(pv)
                } else {
                    self.eval_expr(init)?
                };
                // FAST PATH: write to local slot if resolved inside a call frame
                let sid = id.0 as usize;
                if sid < self.resolutions.len()
                    && let Some(VarRef::Local(slot)) = self.resolutions[sid]
                    && let Some(frame) = self.frames.last()
                {
                    self.locals_slab[frame.base + slot as usize] = val;
                    return Ok(());
                }
                // fallback: env (top-level or no frame)
                self.env.define(name.clone(), val);
                Ok(())
            }

            Stmt::Return { value, .. } => {
                let val = self.eval_expr(value)?;
                Err(RuntimeControl::Return(val))
            }

            Stmt::Break { .. } => Err(RuntimeControl::Break),
            Stmt::Continue { .. } => Err(RuntimeControl::Continue),

            Stmt::If {
                cond, then_, else_, ..
            } => {
                let c = self.eval_expr(cond)?;
                if truthy(&c) {
                    self.execute_block(then_)
                } else if let Some(e) = else_ {
                    self.execute_block(e)
                } else {
                    Ok(())
                }
            }

            Stmt::While { cond, body, .. } => {
                loop {
                    let c = self.eval_expr(cond)?;
                    if !truthy(&c) {
                        break;
                    }

                    // Run body in its own scope (recommended)
                    self.env.begin_scope();
                    let body_res = self.execute_block(body);
                    self.env.end_scope();

                    match body_res {
                        Ok(()) => {}

                        Err(RuntimeControl::Continue) => {
                            if let Some(last) = body.stmts.last()
                                && let Stmt::Expr { expr, .. } = last
                            {
                                let _ = self.eval_expr(expr)?;
                            }
                            continue;
                        }

                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
                Ok(())
            }

            Stmt::Expr { expr, .. } => {
                self.eval_expr(expr)?;
                Ok(())
            }

            Stmt::Block(b) => self.execute_block(b),

            Stmt::Emit { value, .. } => {
                let val = self.eval_expr(value)?;
                Err(RuntimeControl::Emit(val))
            }

            Stmt::EmitFrom { value, .. } => {
                let val = self.eval_expr(value)?;
                // emit from iterates over a list or stream and emits each item
                if let Some(items) = val.as_list() {
                    let items = items.clone();
                    for item in items {
                        // Propagate each item as an Emit
                        return Err(RuntimeControl::Emit(item));
                        // Note: This only emits the first item. The full emit-from
                        // is handled by collect_stream_items which re-executes.
                    }
                    Ok(())
                } else if val.as_stream().is_some() {
                    // For stream sources, we collect all items and emit them
                    let items = self.collect_stream_items(&val, None)?;
                    for item in items {
                        return Err(RuntimeControl::Emit(item));
                    }
                    Ok(())
                } else {
                    Err(RuntimeControl::Error(
                        "emit from expects a list or stream".into(),
                    ))
                }
            }

            Stmt::Loop { body, .. } => {
                loop {
                    self.env.begin_scope();
                    let body_res = self.execute_block(body);
                    self.env.end_scope();

                    match body_res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
                Ok(())
            }

            Stmt::ForIn {
                variable,
                iterable,
                body,
                ..
            } => self.execute_for_in(variable, iterable, body),
        }
    }

    fn execute_for_in(
        &mut self,
        variable: &Expr,
        iterable: &Expr,
        body: &Block,
    ) -> Result<(), RuntimeControl> {
        let name = match &variable.kind {
            ExprKind::Ident(name) => name.clone(),
            _ => {
                return Err(RuntimeControl::Error(
                    "For-in loop variable must be an identifier".into(),
                ));
            }
        };

        // Check if the resolver assigned this loop variable to a local slot.
        // The variable Expr carries the declaration's ExprId, same pattern as Stmt::Let.
        let var_slot: Option<u16> = {
            let vid = variable.id.0 as usize;
            if vid < self.resolutions.len() {
                if let Some(VarRef::Local(slot)) = self.resolutions[vid] {
                    Some(slot)
                } else {
                    None
                }
            } else {
                None
            }
        };

        let iter_val = self.eval_expr(iterable)?;

        // Support iterating over streams and lazy streams
        if iter_val.as_stream().is_some() || iter_val.as_lazy_stream().is_some() {
            let items = if iter_val.as_lazy_stream().is_some() {
                self.materialize_pipeline(&iter_val, &[], None)?
            } else {
                self.collect_stream_items(&iter_val, None)?
            };
            for item in items {
                if let (Some(slot), Some(frame)) = (var_slot, self.frames.last()) {
                    self.locals_slab[frame.base + slot as usize] = item;
                    let body_res = self.execute_block(body);
                    match body_res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                } else {
                    self.env.begin_scope();
                    self.env.define(name.clone(), item);
                    let body_res = self.execute_block(body);
                    self.env.end_scope();
                    match body_res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
            }
            return Ok(());
        }

        if let Some(items) = iter_val.as_list() {
            let items = items.clone();
            for item in items.iter().cloned() {
                // FAST PATH: write directly to the local slot (same as Stmt::Let).
                // This is what eval_expr → Ident reads from, so the value must land here.
                if let (Some(slot), Some(frame)) = (var_slot, self.frames.last()) {
                    self.locals_slab[frame.base + slot as usize] = item;
                    let body_res = self.execute_block(body);
                    match body_res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                } else {
                    // Fallback: env (top-level for-in, no active call frame).
                    self.env.begin_scope();
                    self.env.define(name.clone(), item);
                    let body_res = self.execute_block(body);
                    self.env.end_scope();
                    match body_res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
            }
            Ok(())
        } else {
            Err(RuntimeControl::Error(
                "For-in loop expects a list or stream to iterate over".into(),
            ))
        }
    }

    /// Collect all items from a stream by executing its body block.
    /// `emit` statements produce items; `break` or block completion ends the stream.
    /// If `limit` is Some(n), stop after collecting n items.
    fn collect_stream_items(
        &mut self,
        stream_val: &Value,
        limit: Option<usize>,
    ) -> Result<Vec<Value>, RuntimeControl> {
        let stream_def = stream_val
            .as_stream()
            .ok_or_else(|| RuntimeControl::Error("Expected stream value".into()))?;

        let body = stream_def.body.clone();
        let saved_env = stream_def.env_snapshot.clone();
        let captured_locals = stream_def.locals_snapshot.clone();

        // Save current env, replace with stream's captured env
        let prev_env = std::mem::replace(&mut self.env, saved_env);

        // Restore captured locals into a new call frame so the stream body
        // can access outer function params/lets via their resolved slots.
        let base = self.locals_slab.len();
        let prev_frames = self.frames.clone();
        self.locals_slab.extend(captured_locals);
        self.frames.push(CallFrame { base });

        let mut items = Vec::new();
        self.env.begin_scope();

        let result = self.execute_stream_block(&body, &mut items, limit);

        self.env.end_scope();

        // Restore frames and locals
        self.frames = prev_frames;
        self.locals_slab.truncate(base);

        // Restore previous env
        self.env = prev_env;

        match result {
            Ok(()) => Ok(items),
            Err(RuntimeControl::Break) => Ok(items),
            Err(RuntimeControl::Return(_)) => Ok(items),
            Err(RuntimeControl::Error(e)) => Err(RuntimeControl::Error(e)),
            Err(RuntimeControl::Emit(_)) => Ok(items), // shouldn't happen
            Err(RuntimeControl::Continue) => Ok(items),
        }
    }

    /// Call a lambda value with the given arguments.
    /// Restores the lambda's captured env, binds params → args, evaluates the body expression.
    fn call_lambda(&mut self, lambda: &LambdaDef, args: &[Value]) -> Result<Value, RuntimeControl> {
        // Save current env and frames
        let prev_env = std::mem::replace(&mut self.env, lambda.env_snapshot.clone());
        let base = self.locals_slab.len();
        let prev_frames = self.frames.clone();

        // Only push a call frame if there are captured locals.
        // Route handlers (FnExpr) don't use frames — their vars live in env.
        if !lambda.locals_snapshot.is_empty() {
            self.locals_slab.extend(lambda.locals_snapshot.clone());
            self.frames.push(CallFrame { base });
        }

        // Bind params to args in env scope
        self.env.begin_scope();
        for (i, param) in lambda.params.iter().enumerate() {
            let val = args.get(i).cloned().unwrap_or(Value::null());
            self.env.define(param.clone(), val);
        }

        let result = self.eval_expr(&lambda.body);

        self.env.end_scope();

        // Restore
        self.frames = prev_frames;
        self.locals_slab.truncate(base);
        self.env = prev_env;

        result
    }

    /// Materialize a lazy stream pipeline (with optional limit for early termination).
    /// Handles LazyStream, plain Stream, and List sources.
    fn materialize_pipeline(
        &mut self,
        source: &Value,
        ops: &[LazyOp],
        limit: Option<usize>,
    ) -> Result<Vec<Value>, RuntimeControl> {
        // Flatten nested LazyStreams
        if let Some(lazy) = source.as_lazy_stream() {
            let mut all_ops = lazy.ops.clone();
            all_ops.extend_from_slice(ops);
            return self.materialize_pipeline(&lazy.source, &all_ops, limit);
        }

        // Stream source: execute body with ops applied per-emit for true laziness
        if source.as_stream().is_some() {
            return self.collect_stream_with_ops(source, ops, limit);
        }

        // List source: iterate items, apply ops, collect with limit
        if let Some(items) = source.as_list() {
            let items = items.clone();
            return self.apply_ops_to_items(&items, ops, limit);
        }

        Err(RuntimeControl::Error(
            "Pipeline source must be a stream or list".into(),
        ))
    }

    /// Apply pipeline ops to a list of items, with optional early termination.
    fn apply_ops_to_items(
        &mut self,
        items: &[Value],
        ops: &[LazyOp],
        limit: Option<usize>,
    ) -> Result<Vec<Value>, RuntimeControl> {
        let mut result = Vec::new();
        'outer: for item in items {
            let mut current = item.clone();
            for op in ops {
                match op {
                    LazyOp::Map(lambda) => {
                        current = self.call_lambda(lambda, &[current])?;
                    }
                    LazyOp::Filter(lambda) => {
                        let test = self.call_lambda(lambda, &[current.clone()])?;
                        if !truthy(&test) {
                            continue 'outer;
                        }
                    }
                }
            }
            result.push(current);
            if let Some(max) = limit {
                if result.len() >= max {
                    break;
                }
            }
        }
        Ok(result)
    }

    /// Execute a stream body with pipeline ops applied to each emitted value.
    /// Truly lazy: stops executing the stream body as soon as `limit` items pass the pipeline.
    fn collect_stream_with_ops(
        &mut self,
        stream_val: &Value,
        ops: &[LazyOp],
        limit: Option<usize>,
    ) -> Result<Vec<Value>, RuntimeControl> {
        let stream_def = stream_val
            .as_stream()
            .ok_or_else(|| RuntimeControl::Error("Expected stream value".into()))?;

        let body = stream_def.body.clone();
        let saved_env = stream_def.env_snapshot.clone();
        let captured_locals = stream_def.locals_snapshot.clone();
        let ops = ops.to_vec();

        let prev_env = std::mem::replace(&mut self.env, saved_env);
        let base = self.locals_slab.len();
        let prev_frames = self.frames.clone();
        self.locals_slab.extend(captured_locals);
        self.frames.push(CallFrame { base });

        // Store ops on self so execute_stream_stmt_piped can access them
        let prev_pipeline_ops = std::mem::replace(&mut self.pipeline_ops, ops);

        let mut items = Vec::new();
        self.env.begin_scope();
        let exec_result = self.execute_stream_block_piped(&body, &mut items, limit);
        self.env.end_scope();

        self.pipeline_ops = prev_pipeline_ops;
        self.frames = prev_frames;
        self.locals_slab.truncate(base);
        self.env = prev_env;

        match exec_result {
            Ok(())
            | Err(RuntimeControl::Break)
            | Err(RuntimeControl::Return(_))
            | Err(RuntimeControl::Emit(_))
            | Err(RuntimeControl::Continue) => Ok(items),
            Err(RuntimeControl::Error(e)) => Err(RuntimeControl::Error(e)),
        }
    }

    /// Like execute_stream_block but applies self.pipeline_ops to each emitted item.
    fn execute_stream_block_piped(
        &mut self,
        block: &Block,
        items: &mut Vec<Value>,
        limit: Option<usize>,
    ) -> Result<(), RuntimeControl> {
        for stmt in &block.stmts {
            self.execute_stream_stmt_piped(stmt, items, limit)?;
            if let Some(max) = limit {
                if items.len() >= max {
                    return Err(RuntimeControl::Break);
                }
            }
        }
        Ok(())
    }

    /// Like execute_stream_stmt but applies pipeline ops to each emitted value.
    fn execute_stream_stmt_piped(
        &mut self,
        stmt: &Stmt,
        items: &mut Vec<Value>,
        limit: Option<usize>,
    ) -> Result<(), RuntimeControl> {
        match stmt {
            Stmt::Emit { value, .. } => {
                let val = self.eval_expr(value)?;
                // Apply pipeline ops
                let mut current = val;
                let mut pass = true;
                // Temporarily take ops to avoid borrow conflict with self
                let ops = std::mem::take(&mut self.pipeline_ops);
                for op in &ops {
                    match op {
                        LazyOp::Map(lambda) => {
                            current = self.call_lambda(lambda, &[current])?;
                        }
                        LazyOp::Filter(lambda) => {
                            let test = self.call_lambda(lambda, &[current.clone()])?;
                            if !truthy(&test) {
                                pass = false;
                                break;
                            }
                        }
                    }
                }
                self.pipeline_ops = ops;
                if pass {
                    items.push(current);
                    if let Some(max) = limit {
                        if items.len() >= max {
                            return Err(RuntimeControl::Break);
                        }
                    }
                }
                Ok(())
            }
            // Delegate all other statements to the non-piped version for control flow,
            // but use the piped block handler for nested blocks.
            Stmt::While { cond, body, .. } => {
                loop {
                    let c = self.eval_expr(cond)?;
                    if !truthy(&c) {
                        break;
                    }
                    self.env.begin_scope();
                    let res = self.execute_stream_block_piped(body, items, limit);
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                    if let Some(max) = limit {
                        if items.len() >= max {
                            return Err(RuntimeControl::Break);
                        }
                    }
                }
                Ok(())
            }
            Stmt::Loop { body, .. } => {
                loop {
                    self.env.begin_scope();
                    let res = self.execute_stream_block_piped(body, items, limit);
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                    if let Some(max) = limit {
                        if items.len() >= max {
                            return Err(RuntimeControl::Break);
                        }
                    }
                }
                Ok(())
            }
            Stmt::If {
                cond, then_, else_, ..
            } => {
                let c = self.eval_expr(cond)?;
                if truthy(&c) {
                    self.execute_stream_block_piped(then_, items, limit)
                } else if let Some(e) = else_ {
                    self.execute_stream_block_piped(e, items, limit)
                } else {
                    Ok(())
                }
            }
            Stmt::ForIn {
                variable,
                iterable,
                body,
                ..
            } => {
                let name = match &variable.kind {
                    ExprKind::Ident(name) => name.clone(),
                    _ => {
                        return Err(RuntimeControl::Error(
                            "For-in loop variable must be an identifier".into(),
                        ));
                    }
                };
                let iter_val = self.eval_expr(iterable)?;
                if let Some(list_items) = iter_val.as_list() {
                    let list_items = list_items.clone();
                    for item in list_items.iter().cloned() {
                        self.env.begin_scope();
                        self.env.define(name.clone(), item);
                        let body_res = self.execute_stream_block_piped(body, items, limit);
                        self.env.end_scope();
                        match body_res {
                            Ok(()) => {}
                            Err(RuntimeControl::Continue) => continue,
                            Err(RuntimeControl::Break) => break,
                            Err(other) => return Err(other),
                        }
                        if let Some(max) = limit {
                            if items.len() >= max {
                                return Err(RuntimeControl::Break);
                            }
                        }
                    }
                }
                Ok(())
            }
            // Let, Expr, Break, Continue, Return, Block, EmitFrom — delegate to normal handling
            other => self.execute_stream_stmt(other, items, limit),
        }
    }

    /// Execute a stream block, collecting emitted values into `items`.
    /// Handles `emit` by catching Emit control flow and continuing execution.
    fn execute_stream_block(
        &mut self,
        block: &Block,
        items: &mut Vec<Value>,
        limit: Option<usize>,
    ) -> Result<(), RuntimeControl> {
        for stmt in &block.stmts {
            self.execute_stream_stmt(stmt, items, limit)?;
            if let Some(max) = limit {
                if items.len() >= max {
                    return Err(RuntimeControl::Break);
                }
            }
        }
        Ok(())
    }

    /// Execute a single statement within a stream context.
    /// Intercepts Emit control flow and adds to items vec.
    fn execute_stream_stmt(
        &mut self,
        stmt: &Stmt,
        items: &mut Vec<Value>,
        limit: Option<usize>,
    ) -> Result<(), RuntimeControl> {
        match stmt {
            Stmt::Emit { value, .. } => {
                let val = self.eval_expr(value)?;
                items.push(val);
                if let Some(max) = limit {
                    if items.len() >= max {
                        return Err(RuntimeControl::Break);
                    }
                }
                Ok(())
            }

            Stmt::EmitFrom { value, .. } => {
                let val = self.eval_expr(value)?;
                if let Some(list) = val.as_list() {
                    let list = list.clone();
                    for item in list {
                        items.push(item);
                        if let Some(max) = limit {
                            if items.len() >= max {
                                return Err(RuntimeControl::Break);
                            }
                        }
                    }
                } else if val.as_stream().is_some() {
                    let sub_items =
                        self.collect_stream_items(&val, limit.map(|l| l - items.len()))?;
                    for item in sub_items {
                        items.push(item);
                        if let Some(max) = limit {
                            if items.len() >= max {
                                return Err(RuntimeControl::Break);
                            }
                        }
                    }
                } else {
                    return Err(RuntimeControl::Error(
                        "emit from expects a list or stream".into(),
                    ));
                }
                Ok(())
            }

            Stmt::While { cond, body, .. } => {
                loop {
                    let c = self.eval_expr(cond)?;
                    if !truthy(&c) {
                        break;
                    }
                    self.env.begin_scope();
                    let res = self.execute_stream_block(body, items, limit);
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                    if let Some(max) = limit {
                        if items.len() >= max {
                            return Err(RuntimeControl::Break);
                        }
                    }
                }
                Ok(())
            }

            Stmt::Loop { body, .. } => {
                loop {
                    self.env.begin_scope();
                    let res = self.execute_stream_block(body, items, limit);
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                    if let Some(max) = limit {
                        if items.len() >= max {
                            return Err(RuntimeControl::Break);
                        }
                    }
                }
                Ok(())
            }

            Stmt::If {
                cond, then_, else_, ..
            } => {
                let c = self.eval_expr(cond)?;
                if truthy(&c) {
                    self.execute_stream_block(then_, items, limit)
                } else if let Some(e) = else_ {
                    self.execute_stream_block(e, items, limit)
                } else {
                    Ok(())
                }
            }

            Stmt::ForIn {
                variable,
                iterable,
                body,
                ..
            } => {
                let name = match &variable.kind {
                    ExprKind::Ident(name) => name.clone(),
                    _ => {
                        return Err(RuntimeControl::Error(
                            "For-in loop variable must be an identifier".into(),
                        ));
                    }
                };

                // Check for resolved local slot (same as execute_for_in)
                let var_slot: Option<u16> = {
                    let vid = variable.id.0 as usize;
                    if vid < self.resolutions.len() {
                        if let Some(VarRef::Local(slot)) = self.resolutions[vid] {
                            Some(slot)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };

                let iter_val = self.eval_expr(iterable)?;
                let loop_items: Vec<Value> = if let Some(list) = iter_val.as_list() {
                    list.clone()
                } else if iter_val.as_stream().is_some() {
                    self.collect_stream_items(&iter_val, None)?
                } else {
                    return Err(RuntimeControl::Error(
                        "For-in expects list or stream".into(),
                    ));
                };
                for item in loop_items {
                    if let (Some(slot), Some(frame)) = (var_slot, self.frames.last()) {
                        self.locals_slab[frame.base + slot as usize] = item;
                        let res = self.execute_stream_block(body, items, limit);
                        match res {
                            Ok(()) => {}
                            Err(RuntimeControl::Continue) => continue,
                            Err(RuntimeControl::Break) => break,
                            Err(other) => return Err(other),
                        }
                    } else {
                        self.env.begin_scope();
                        self.env.define(name.clone(), item);
                        let res = self.execute_stream_block(body, items, limit);
                        self.env.end_scope();
                        match res {
                            Ok(()) => {}
                            Err(RuntimeControl::Continue) => continue,
                            Err(RuntimeControl::Break) => break,
                            Err(other) => return Err(other),
                        }
                    }
                    if let Some(max) = limit {
                        if items.len() >= max {
                            return Err(RuntimeControl::Break);
                        }
                    }
                }
                Ok(())
            }

            // All other statements: delegate to normal execution
            _ => self.execute_stmt(stmt),
        }
    }

    fn eval_expr(&mut self, expr: &Expr) -> Result<Value, RuntimeControl> {
        use ExprKind::*;

        match &expr.kind {
            Null => Ok(Value::null()),
            Bool(b) => Ok(Value::bool_(*b)),
            Number(n) => Ok(Value::number(*n)),
            Str(s) => Ok(Value::str(s.as_str())),

            InterpolatedStr(exprs) => {
                let mut result = String::new();
                for e in exprs {
                    match &e.kind {
                        ExprKind::Str(s) => result.push_str(s),
                        _ => {
                            let val: Value = self.eval_expr(e)?;
                            result.push_str(&val.stringify());
                        }
                    }
                }
                Ok(Value::str(result))
            }

            Ident(name) => {
                // 1) If the resolver mapped this expr to a local slot, read locals first.
                let id: usize = expr.id.0 as usize;
                if id < self.resolutions.len()
                    && let Some(VarRef::Local(slot)) = self.resolutions[id]
                    && let Some(frame) = self.frames.last()
                {
                    let val = &self.locals_slab[frame.base + slot as usize];
                    return Ok(val.clone()); // or your scalar fast-path
                }

                // 2) Otherwise, fallback to env (globals/top-level)
                self.env.get(name).ok_or(RuntimeControl::Error(format!(
                    "Undefined variable '{name}'"
                )))
            }

            Unary(op, rhs) => {
                let v = self.eval_expr(rhs)?;
                match op {
                    UnOp::Not => Ok(Value::bool_(!truthy(&v))),
                    UnOp::Neg => match v.as_number() {
                        Some(n) => Ok(Value::number(-n)),
                        None => Err(RuntimeControl::Error("Unary '-' expects number".into())),
                    },
                }
            }

            Binary(left, op, right) => {
                let l = self.eval_expr(left)?;
                let r = self.eval_expr(right)?;
                eval_binary(op, l, r)
            }

            Call(callee, args) => {
                // Eval args first.
                let arg_vals = args
                    .iter()
                    .map(|a| self.eval_expr(a))
                    .collect::<Result<Vec<_>, _>>()?;

                // FAST PATH: pre-resolved user function index (no string hash)
                let call_id = expr.id.0 as usize;
                if call_id < self.call_resolutions.len()
                    && let Some(fn_idx) = self.call_resolutions[call_id]
                {
                    return self.execute_user_fn(fn_idx, &arg_vals);
                }

                // declared function with builtin function
                if let ExprKind::Ident(name) = &callee.kind {
                    // Special handling for take() on streams/lazy/lists
                    if name == "take" && arg_vals.len() == 2 {
                        let n = arg_vals[1].as_number().ok_or_else(|| {
                            RuntimeControl::Error("take() second argument must be a number".into())
                        })? as usize;
                        if arg_vals[0].as_lazy_stream().is_some() {
                            let items = self.materialize_pipeline(&arg_vals[0], &[], Some(n))?;
                            return Ok(Value::list(items));
                        } else if arg_vals[0].as_stream().is_some() {
                            let items = self.collect_stream_items(&arg_vals[0], Some(n))?;
                            return Ok(Value::list(items));
                        } else if arg_vals[0].as_list().is_some() {
                            let list = arg_vals[0].as_list().unwrap().clone();
                            let taken: Vec<Value> = list.into_iter().take(n).collect();
                            return Ok(Value::list(taken));
                        }
                    }

                    // Handle pipeline builtins
                    if let Some(result) = self.handle_pipeline_builtin(name, &arg_vals)? {
                        return Ok(result);
                    }

                    // Fallback: builtin or unresolved call
                    if let Some(res) = call_builtin(name, &arg_vals) {
                        return res.map_err(RuntimeControl::Error);
                    }
                    // Last-resort: dynamic user fn lookup (shouldn't happen if resolver ran)
                    if let Some(fn_idx) = self.funcs.get_index(name) {
                        return self.execute_user_fn(fn_idx, &arg_vals);
                    }
                }

                // DataType functions (e.g. List, String, number literals) are not supported as builtins yet, so we can hit this for calls like List(...).
                // Member calls (e.g. obj.method()) also hit this because we don't resolve them at all — only direct idents.

                if let ExprKind::Member(obj, func_name) = &callee.kind {
                    return self.eval_bultin_methods(obj, func_name, &arg_vals);
                } else if let ExprKind::OptMember(obj, func_name) = &callee.kind {
                    // Optional chaining on builtins is not supported yet, but we can still try to call the method if the object is non-null.
                    let member = self.eval_expr(obj)?;
                    if member.is_null() {
                        return Ok(Value::null());
                    }
                    return self.eval_bultin_methods(obj, func_name, &arg_vals);
                }

                Err(RuntimeControl::Error(format!(
                    "Unsupported function call: {:?}",
                    callee.kind
                )))
            }

            Coalesce(left, right) => {
                let l = self.eval_expr(left)?;
                if l.is_null() {
                    self.eval_expr(right)
                } else {
                    Ok(l)
                }
            }

            Catch(inner, handler) => match self.eval_expr(inner) {
                Ok(v) => Ok(v),
                Err(RuntimeControl::Error(err)) => match handler {
                    CatchHandler::Block(param, b) => {
                        self.env.begin_scope();
                        if let Some(name) = param {
                            // Build error map with code and message
                            let mut error_map = HashMap::new();
                            error_map.insert(Rc::<str>::from("code"), Value::str("RUNTIME_ERROR"));
                            error_map
                                .insert(Rc::<str>::from("message"), Value::str(err.to_string()));
                            self.env.define(name.clone(), Value::map(error_map));
                        }
                        let r = self.execute_block(b);
                        self.env.end_scope();
                        match r {
                            Ok(_) => Ok(Value::null()),
                            Err(RuntimeControl::Return(v)) => Ok(v),
                            Err(e) => Err(e),
                        }
                    }
                    CatchHandler::Arrow(param, e) => {
                        if let Some(name) = param {
                            self.env.begin_scope();
                            let mut error_map = HashMap::new();
                            error_map.insert(Rc::<str>::from("code"), Value::str("RUNTIME_ERROR"));
                            error_map
                                .insert(Rc::<str>::from("message"), Value::str(err.to_string()));
                            self.env.define(name.clone(), Value::map(error_map));
                            let result = self.eval_expr(e);
                            self.env.end_scope();
                            result
                        } else {
                            self.eval_expr(e)
                        }
                    }
                },
                Err(other) => Err(other),
            },

            List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    out.push(self.eval_expr(it)?);
                }
                Ok(Value::list(out))
            }

            Map(entries) => {
                use std::collections::HashMap;
                let mut map = HashMap::new();
                for (k, vexpr) in entries {
                    let key = match k {
                        MapKey::Ident(s) => Rc::<str>::from(s.as_str()),
                        MapKey::Str(s) => Rc::<str>::from(s.as_str()),
                    };
                    let val = self.eval_expr(vexpr)?;
                    map.insert(key, val);
                }
                Ok(Value::map(map))
            }

            Member(obj, name) => {
                let base = self.eval_expr(obj)?;
                if let Some(m) = base.as_map() {
                    Ok(m.get(name.as_str()).cloned().unwrap_or(Value::null()))
                } else {
                    Err(RuntimeControl::Error(format!(
                        "(exec): Member access .{} is only supported on maps (for now), got {:?}",
                        name, base
                    )))
                }
            }

            OptMember(obj, name) => {
                let base = self.eval_expr(obj)?;
                if base.is_null() {
                    Ok(Value::null())
                } else if let Some(m) = base.as_map() {
                    Ok(m.get(name.as_str()).cloned().unwrap_or(Value::null()))
                } else {
                    Err(RuntimeControl::Error(format!(
                        "Optional member access ?.{name} is only supported on maps/null (for now)"
                    )))
                }
            }

            Index(obj, idx) => {
                let base = self.eval_expr(obj)?;
                let index = self.eval_expr(idx)?;
                if let (Some(list), Some(n)) = (base.as_list(), index.as_number()) {
                    let i = n as usize;
                    if i < list.len() {
                        Ok(list[i].clone())
                    } else {
                        Ok(Value::null())
                    }
                } else {
                    Err(RuntimeControl::Error(
                        "[Runtime control error] Invalid index operation".into(),
                    ))
                }
            }

            Assign(name, rhs) => {
                let val = self.eval_expr(rhs)?;

                // FAST PATH: locals by slot (direct array index)
                let id = expr.id.0 as usize;
                if id < self.resolutions.len()
                    && let Some(VarRef::Local(slot)) = self.resolutions[id]
                    && let Some(frame) = self.frames.last()
                {
                    self.locals_slab[frame.base + slot as usize] = val.clone();
                    return Ok(val);
                }
                // No frame: fall through to env assignment.

                // fallback: globals/env
                if self.env.assign(name, val.clone()) {
                    Ok(val)
                } else {
                    Err(RuntimeControl::Error(format!(
                        "Undefined variable '{name}' in assignment"
                    )))
                }
            }

            Match { value, arms } => {
                let val = self.eval_expr(value)?;

                let mut fallback_arm: Option<&Expr> = None;
                for (pat, arm_expr) in arms {
                    let pat_matches = match pat {
                        Pattern::Wildcard => false,
                        Pattern::Bool(x) => val.as_bool() == Some(*x),
                        Pattern::Number(n) => val.as_number() == Some(*n),
                        Pattern::Str(s) => val.as_str_val() == Some(s.as_str()),
                        Pattern::Null => val.is_null(),
                        Pattern::IStr(s) => val.as_str_val() == Some(s.as_str()),
                    };
                    if pat_matches {
                        return self.eval_expr(arm_expr);
                    } else if matches!(pat, Pattern::Wildcard) {
                        fallback_arm = Some(arm_expr);
                    }
                }

                if let Some(fallback) = fallback_arm {
                    return self.eval_expr(fallback);
                }

                Err(RuntimeControl::Error(
                    "No match found and no fallback arm".into(),
                ))
            }

            Stream(body) => {
                // Create a stream value capturing the block, current env, and locals
                let locals_snap = if let Some(frame) = self.frames.last() {
                    self.locals_slab[frame.base..].to_vec()
                } else {
                    vec![]
                };
                let def = StreamDef {
                    body: Arc::new(body.clone()),
                    env_snapshot: self.env.clone(),
                    locals_snapshot: locals_snap,
                };
                Ok(Value::stream(def))
            }

            Lambda(params, body) => {
                // Capture current env and locals into a LambdaDef
                let locals_snap = if let Some(frame) = self.frames.last() {
                    self.locals_slab[frame.base..].to_vec()
                } else {
                    vec![]
                };
                let def = LambdaDef {
                    params: params.clone(),
                    body: Arc::new(*body.clone()),
                    env_snapshot: self.env.clone(),
                    locals_snapshot: locals_snap,
                };
                Ok(Value::lambda(def))
            }

            Pipe(left, right) => {
                // Evaluate left side (should produce a stream, lazy stream, or list)
                let source = self.eval_expr(left)?;

                // Right side should be a function call expression.
                // We pass the source as the first argument.
                match &right.kind {
                    ExprKind::Call(callee, args) => {
                        // Eval existing args
                        let mut arg_vals = vec![source];
                        for a in args {
                            arg_vals.push(self.eval_expr(a)?);
                        }

                        if let ExprKind::Ident(name) = &callee.kind {
                            // take() with lazy/stream/list support
                            if name == "take" && arg_vals.len() == 2 {
                                let n = arg_vals[1].as_number().ok_or_else(|| {
                                    RuntimeControl::Error(
                                        "take() second argument must be a number".into(),
                                    )
                                })? as usize;
                                if arg_vals[0].as_lazy_stream().is_some() {
                                    let items =
                                        self.materialize_pipeline(&arg_vals[0], &[], Some(n))?;
                                    return Ok(Value::list(items));
                                } else if arg_vals[0].as_stream().is_some() {
                                    let items = self.collect_stream_items(&arg_vals[0], Some(n))?;
                                    return Ok(Value::list(items));
                                } else if arg_vals[0].as_list().is_some() {
                                    let list = arg_vals[0].as_list().unwrap().clone();
                                    let taken: Vec<Value> = list.into_iter().take(n).collect();
                                    return Ok(Value::list(taken));
                                }
                            }

                            // Pipeline builtins: map, filter, collect, reduce, sum, count
                            if let Some(result) = self.handle_pipeline_builtin(name, &arg_vals)? {
                                return Ok(result);
                            }
                        }

                        // Resolve the callee
                        let call_id = right.id.0 as usize;
                        if call_id < self.call_resolutions.len() {
                            if let Some(fn_idx) = self.call_resolutions[call_id] {
                                return self.execute_user_fn(fn_idx, &arg_vals);
                            }
                        }

                        if let ExprKind::Ident(name) = &callee.kind {
                            if let Some(res) = call_builtin(name, &arg_vals) {
                                return res.map_err(RuntimeControl::Error);
                            }
                            if let Some(fn_idx) = self.funcs.get_index(name) {
                                return self.execute_user_fn(fn_idx, &arg_vals);
                            }
                        }

                        Err(RuntimeControl::Error(format!(
                            "Pipe: cannot resolve function in pipe rhs: {:?}",
                            right.kind
                        )))
                    }
                    ExprKind::Ident(name) => {
                        // Simple ident on RHS: call as function with source as only arg
                        let arg_vals = vec![source];

                        // Pipeline builtins
                        if let Some(result) = self.handle_pipeline_builtin(name, &arg_vals)? {
                            return Ok(result);
                        }

                        if let Some(res) = call_builtin(name, &arg_vals) {
                            return res.map_err(RuntimeControl::Error);
                        }
                        if let Some(fn_idx) = self.funcs.get_index(name) {
                            return self.execute_user_fn(fn_idx, &arg_vals);
                        }

                        Err(RuntimeControl::Error(format!(
                            "Pipe: unknown function '{name}'"
                        )))
                    }
                    _ => Err(RuntimeControl::Error(
                        "Pipe operator |> expects a function call on the right side".into(),
                    )),
                }
            }
        }
    }

    /// Handle pipeline / functional builtins: map, filter, collect, reduce, sum, count.
    /// Returns Some(value) if handled, None if not a pipeline builtin.
    fn handle_pipeline_builtin(
        &mut self,
        name: &str,
        args: &[Value],
    ) -> Result<Option<Value>, RuntimeControl> {
        match name {
            "map" if args.len() == 2 => {
                let source = &args[0];
                let lambda = args[1]
                    .as_lambda()
                    .ok_or_else(|| {
                        RuntimeControl::Error("map() second argument must be a lambda".into())
                    })?
                    .clone();

                // If source is list and no existing lazy ops, stay eager for backwards compat
                // Actually, always create lazy stream for stream & lazy inputs
                if source.as_stream().is_some() || source.as_lazy_stream().is_some() {
                    // Append Map op to lazy pipeline
                    if let Some(existing) = source.as_lazy_stream() {
                        let mut ops = existing.ops.clone();
                        ops.push(LazyOp::Map(lambda));
                        Ok(Some(Value::lazy_stream(LazyStreamDef {
                            source: existing.source.clone(),
                            ops,
                        })))
                    } else {
                        Ok(Some(Value::lazy_stream(LazyStreamDef {
                            source: source.clone(),
                            ops: vec![LazyOp::Map(lambda)],
                        })))
                    }
                } else if source.as_list().is_some() {
                    // Eager map on lists
                    let items = source.as_list().unwrap().clone();
                    let mut result = Vec::with_capacity(items.len());
                    for item in items.iter() {
                        result.push(self.call_lambda(&lambda, &[item.clone()])?);
                    }
                    Ok(Some(Value::list(result)))
                } else {
                    Err(RuntimeControl::Error(
                        "map() first argument must be a list, stream, or lazy stream".into(),
                    ))
                }
            }

            "filter" if args.len() == 2 => {
                let source = &args[0];
                let lambda = args[1]
                    .as_lambda()
                    .ok_or_else(|| {
                        RuntimeControl::Error("filter() second argument must be a lambda".into())
                    })?
                    .clone();

                if source.as_stream().is_some() || source.as_lazy_stream().is_some() {
                    if let Some(existing) = source.as_lazy_stream() {
                        let mut ops = existing.ops.clone();
                        ops.push(LazyOp::Filter(lambda));
                        Ok(Some(Value::lazy_stream(LazyStreamDef {
                            source: existing.source.clone(),
                            ops,
                        })))
                    } else {
                        Ok(Some(Value::lazy_stream(LazyStreamDef {
                            source: source.clone(),
                            ops: vec![LazyOp::Filter(lambda)],
                        })))
                    }
                } else if source.as_list().is_some() {
                    // Eager filter on lists — but create lazy so take() can short-circuit
                    Ok(Some(Value::lazy_stream(LazyStreamDef {
                        source: source.clone(),
                        ops: vec![LazyOp::Filter(lambda)],
                    })))
                } else {
                    Err(RuntimeControl::Error(
                        "filter() first argument must be a list, stream, or lazy stream".into(),
                    ))
                }
            }

            "collect" if args.len() == 1 => {
                let source = &args[0];
                if source.as_lazy_stream().is_some() {
                    let items = self.materialize_pipeline(source, &[], None)?;
                    Ok(Some(Value::list(items)))
                } else if source.as_stream().is_some() {
                    let items = self.collect_stream_items(source, None)?;
                    Ok(Some(Value::list(items)))
                } else if source.as_list().is_some() {
                    Ok(Some(source.clone()))
                } else {
                    Err(RuntimeControl::Error(
                        "collect() expects a stream, lazy stream, or list".into(),
                    ))
                }
            }

            "reduce" if args.len() == 3 => {
                let source = &args[0];
                let lambda = args[1]
                    .as_lambda()
                    .ok_or_else(|| {
                        RuntimeControl::Error("reduce() second argument must be a lambda".into())
                    })?
                    .clone();
                let init = args[2].clone();

                // Materialize source
                let items = if source.as_lazy_stream().is_some() {
                    self.materialize_pipeline(source, &[], None)?
                } else if source.as_stream().is_some() {
                    self.collect_stream_items(source, None)?
                } else if let Some(list) = source.as_list() {
                    list.clone()
                } else {
                    return Err(RuntimeControl::Error(
                        "reduce() first argument must be a list or stream".into(),
                    ));
                };

                let mut acc = init;
                for item in items {
                    acc = self.call_lambda(&lambda, &[acc, item])?;
                }
                Ok(Some(acc))
            }

            "sum" if args.len() == 1 => {
                let source = &args[0];
                let items = if source.as_lazy_stream().is_some() {
                    self.materialize_pipeline(source, &[], None)?
                } else if source.as_stream().is_some() {
                    self.collect_stream_items(source, None)?
                } else if let Some(list) = source.as_list() {
                    list.clone()
                } else {
                    return Err(RuntimeControl::Error(
                        "sum() expects a list or stream".into(),
                    ));
                };

                let mut total = 0.0f64;
                for item in items {
                    let n = item.as_number().ok_or_else(|| {
                        RuntimeControl::Error("sum() expects all elements to be numbers".into())
                    })?;
                    total += n;
                }
                Ok(Some(Value::number(total)))
            }

            "count" if args.len() == 1 => {
                let source = &args[0];
                let items = if source.as_lazy_stream().is_some() {
                    self.materialize_pipeline(source, &[], None)?
                } else if source.as_stream().is_some() {
                    self.collect_stream_items(source, None)?
                } else if let Some(list) = source.as_list() {
                    list.clone()
                } else {
                    return Err(RuntimeControl::Error(
                        "count() expects a list or stream".into(),
                    ));
                };
                Ok(Some(Value::number(items.len() as f64)))
            }

            _ => Ok(None),
        }
    }

    fn eval_bultin_methods(
        &mut self,
        obj: &Expr,
        func_name: &str,
        arg_vals: &[Value],
    ) -> Result<Value, RuntimeControl> {
        let receiver = self.eval_expr(obj)?;
        crate::runtime::value_methods::call_method(&receiver, func_name, arg_vals)
            .map_err(RuntimeControl::Error)
    }
}

fn eval_binary(op: &BinOp, l: Value, r: Value) -> Result<Value, RuntimeControl> {
    use BinOp::*;
    match op {
        Add => {
            if let (Some(a), Some(b)) = (l.as_number(), r.as_number()) {
                Ok(Value::number(a + b))
            } else if let (Some(a), Some(b)) = (l.as_str_val(), r.as_str_val()) {
                Ok(Value::str(format!("{}{}", a, b)))
            } else {
                Err(RuntimeControl::Error("Invalid + operands".into()))
            }
        }

        Sub => num_bin(l, r, |a, b| a - b),
        Mul => num_bin(l, r, |a, b| a * b),
        Div => {
            if r.as_number() == Some(0.0) {
                return Err(RuntimeControl::Error("Division by zero".into()));
            }
            num_bin(l, r, |a, b| a / b)
        }
        Mod => num_bin(l, r, |a, b| a % b),

        Eq => Ok(Value::bool_(eq_val(&l, &r))),
        Ne => Ok(Value::bool_(!eq_val(&l, &r))),

        Lt => num_cmp(l, r, |a, b| a < b),
        Lte => num_cmp(l, r, |a, b| a <= b),
        Gt => num_cmp(l, r, |a, b| a > b),
        Gte => num_cmp(l, r, |a, b| a >= b),

        And => Ok(Value::bool_(truthy(&l) && truthy(&r))),
        Or => Ok(Value::bool_(truthy(&l) || truthy(&r))),
    }
}

fn num_bin(l: Value, r: Value, f: fn(f64, f64) -> f64) -> Result<Value, RuntimeControl> {
    match (l.as_number(), r.as_number()) {
        (Some(a), Some(b)) => Ok(Value::number(f(a, b))),
        _ => Err(RuntimeControl::Error(
            "Numeric operator expects numbers".into(),
        )),
    }
}

fn num_cmp(l: Value, r: Value, f: fn(f64, f64) -> bool) -> Result<Value, RuntimeControl> {
    match (l.as_number(), r.as_number()) {
        (Some(a), Some(b)) => Ok(Value::bool_(f(a, b))),
        _ => Err(RuntimeControl::Error("Comparison expects numbers".into())),
    }
}

fn eq_val(a: &Value, b: &Value) -> bool {
    a == b
}

fn truthy(v: &Value) -> bool {
    if v.is_null() {
        return false;
    }
    v.as_bool().unwrap_or(true)
}
