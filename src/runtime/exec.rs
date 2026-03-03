use super::builtins::call_builtin;
use super::control::RuntimeControl;
use super::env::Env;
use super::functions::FunctionRegistry;
use super::value::Value;
use crate::compiler::ast::*;

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// A call frame: a window into `Executor::locals_slab`.
#[derive(Debug)]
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
            Ok(_) => Ok(Value::Null),
            Err(RuntimeControl::Return(v)) => Ok(v),
            Err(RuntimeControl::Error(e)) => Err(e),
            Err(RuntimeControl::Break) => Err("Cannot use 'break' inside function".into()),
            Err(RuntimeControl::Continue) => Err("Cannot use 'continue' inside function".into()),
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
        let (slot_count, param_count, body) = unsafe {
            let slot_count = ((*f).local_count as usize).max((*f).params.len());
            let param_count = (*f).params.len();
            let body = &(*f).body as *const Block;
            (slot_count, param_count, body)
        };

        let base = self.locals_slab.len();

        // Extend slab with Null — safe, cheap when capacity is sufficient.
        self.locals_slab.resize(base + slot_count, Value::Null);

        // Write params into slots 0..param_count
        for i in 0..param_count {
            self.locals_slab[base + i] = args.get(i).cloned().unwrap_or(Value::Null);
        }

        self.frames.push(CallFrame { base });

        // SAFETY: body points into Arc<FunctionRegistry> which outlives this call.
        let result = unsafe { self.execute_block(&*body) };

        self.frames.pop();
        self.locals_slab.truncate(base);

        let value = match result {
            Ok(()) => Value::Null,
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
        match iter_val {
            Value::List(items) => {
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
            }
            _ => Err(RuntimeControl::Error(
                "For-in loop expects a list to iterate over".into(),
            )),
        }
    }

    fn eval_expr(&mut self, expr: &Expr) -> Result<Value, RuntimeControl> {
        use ExprKind::*;

        match &expr.kind {
            Null => Ok(Value::Null),
            Bool(b) => Ok(Value::Bool(*b)),
            Number(n) => Ok(Value::Number(*n)),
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
                let id = expr.id.0 as usize;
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
                    UnOp::Not => Ok(Value::Bool(!truthy(&v))),
                    UnOp::Neg => match v {
                        Value::Number(n) => Ok(Value::Number(-n)),
                        _ => Err(RuntimeControl::Error("Unary '-' expects number".into())),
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
                    if matches!(member, Value::Null) {
                        return Ok(Value::Null);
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
                if matches!(l, Value::Null) {
                    self.eval_expr(right)
                } else {
                    Ok(l)
                }
            }

            Catch(inner, handler) => match self.eval_expr(inner) {
                Ok(v) => Ok(v),
                Err(RuntimeControl::Error(_)) => match handler {
                    CatchHandler::Block(b) => {
                        // If you're still using env scopes for catch blocks, keep this.
                        // If locals are slots-only and block scopes are compile-time, you can remove begin/end.
                        self.env.begin_scope();
                        let r = self.execute_block(b);
                        self.env.end_scope();
                        match r {
                            Ok(_) => Ok(Value::Null),
                            Err(RuntimeControl::Return(v)) => Ok(v),
                            Err(e) => Err(e),
                        }
                    }
                    CatchHandler::Arrow(e) => self.eval_expr(e),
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
                match base {
                    Value::Map(m) => Ok(m.get(name.as_str()).cloned().unwrap_or(Value::Null)),
                    _ => Err(RuntimeControl::Error(format!(
                        "Member access .{} is only supported on maps (for now), got {:?}",
                        name, base
                    ))),
                }
            }

            OptMember(obj, name) => {
                let base = self.eval_expr(obj)?;
                match base {
                    Value::Null => Ok(Value::Null),
                    Value::Map(m) => Ok(m.get(name.as_str()).cloned().unwrap_or(Value::Null)),
                    _ => Err(RuntimeControl::Error(format!(
                        "Optional member access ?.{name} is only supported on maps/null (for now)"
                    ))),
                }
            }

            Index(obj, idx) => {
                let base = self.eval_expr(obj)?;
                let index = self.eval_expr(idx)?;
                match (base, index) {
                    (Value::List(list), Value::Number(n)) => {
                        let i = n as usize;
                        if i < list.len() {
                            Ok(list[i].clone())
                        } else {
                            Err(RuntimeControl::Error("Index out of bounds".into()))
                        }
                    }
                    _ => Err(RuntimeControl::Error("Invalid index operation".into())),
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
                        Pattern::Bool(x) => matches!(val, Value::Bool(v) if v == *x),
                        Pattern::Number(n) => matches!(val, Value::Number(v) if v == *n),
                        Pattern::Str(s) => {
                            matches!(val, Value::Str(ref v) if v.as_ref() == s.as_str())
                        }
                        Pattern::Null => matches!(val, Value::Null),
                        Pattern::IStr(s) => {
                            matches!(val, Value::Str(ref v) if v.as_ref() == s.as_str())
                        }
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
        }
    }

    fn eval_bultin_methods(
        &mut self,
        obj: &Expr,
        func_name: &str,
        arg_vals: &[Value],
    ) -> Result<Value, RuntimeControl> {
        let member = self.eval_expr(obj)?;
        if let Value::Str(s) = member {
            if let Some(res) = self.eval_bultin_str_methods(&s, func_name, arg_vals) {
                return res;
            }
        }
        Err(RuntimeControl::Error(format!(
            "No builtin method '{func_name}' for {:?}",
            obj.kind
        )))
    }

    fn eval_bultin_str_methods(
        &mut self,
        string: &str,
        func_name: &str,
        args: &[Value],
    ) -> Option<Result<Value, RuntimeControl>> {
        match func_name {
            "len" => {
                if args.is_empty() {
                    Some(Ok(Value::Number(string.chars().count() as f64)))
                } else {
                    Some(Err(RuntimeControl::Error(
                        "String.len() takes no arguments".into(),
                    )))
                }
            }
            "to_int" => {
                if args.is_empty() {
                    match string.parse::<i64>() {
                        Ok(n) => Some(Ok(Value::Number(n as f64))),
                        Err(_) => Some(Err(RuntimeControl::Error(
                            "Cannot convert string to number".into(),
                        ))),
                    }
                } else {
                    Some(Err(RuntimeControl::Error(
                        "String.to_int() takes no arguments".into(),
                    )))
                }
            }
            "to_float" => {
                if args.is_empty() {
                    match string.parse::<f64>() {
                        Ok(n) => Some(Ok(Value::Number(n))),
                        Err(_) => Some(Err(RuntimeControl::Error(
                            "Cannot convert string to number".into(),
                        ))),
                    }
                } else {
                    Some(Err(RuntimeControl::Error(
                        "String.to_float() takes no arguments".into(),
                    )))
                }
            }
            _ => None,
        }
    }
}

fn eval_binary(op: &BinOp, l: Value, r: Value) -> Result<Value, RuntimeControl> {
    use BinOp::*;
    match op {
        Add => match (l, r) {
            (Value::Number(a), Value::Number(b)) => Ok(Value::Number(a + b)),
            (Value::Str(a), Value::Str(b)) => Ok(Value::str(format!("{}{}", a, b))),
            _ => Err(RuntimeControl::Error("Invalid + operands".into())),
        },

        Sub => num_bin(l, r, |a, b| a - b),
        Mul => num_bin(l, r, |a, b| a * b),
        Div => {
            if let Value::Number(0.0) = r {
                return Err(RuntimeControl::Error("Division by zero".into()));
            }
            num_bin(l, r, |a, b| a / b)
        }
        Mod => num_bin(l, r, |a, b| a % b),

        Eq => Ok(Value::Bool(eq_val(&l, &r))),
        Ne => Ok(Value::Bool(!eq_val(&l, &r))),

        Lt => num_cmp(l, r, |a, b| a < b),
        Lte => num_cmp(l, r, |a, b| a <= b),
        Gt => num_cmp(l, r, |a, b| a > b),
        Gte => num_cmp(l, r, |a, b| a >= b),

        And => Ok(Value::Bool(truthy(&l) && truthy(&r))),
        Or => Ok(Value::Bool(truthy(&l) || truthy(&r))),
    }
}

fn num_bin(l: Value, r: Value, f: fn(f64, f64) -> f64) -> Result<Value, RuntimeControl> {
    match (l, r) {
        (Value::Number(a), Value::Number(b)) => Ok(Value::Number(f(a, b))),
        _ => Err(RuntimeControl::Error(
            "Numeric operator expects numbers".into(),
        )),
    }
}

fn num_cmp(l: Value, r: Value, f: fn(f64, f64) -> bool) -> Result<Value, RuntimeControl> {
    match (l, r) {
        (Value::Number(a), Value::Number(b)) => Ok(Value::Bool(f(a, b))),
        _ => Err(RuntimeControl::Error("Comparison expects numbers".into())),
    }
}

fn eq_val(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        _ => false,
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        _ => true,
    }
}
