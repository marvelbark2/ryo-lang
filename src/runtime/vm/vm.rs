use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use crate::runtime::builtins::call_builtin;
use crate::runtime::functions::FunctionRegistry;
use crate::runtime::value::Value;

use super::chunk::Chunk;
use super::compiler::{compile_fn_decl, compile_fn_expr};
use super::error::VmError;
use super::opcode::OpCode;

#[cfg(feature = "vm-trace")]
use std::io::Write;

/// A single activation record on the call stack.
///
/// Uses a raw `*const Chunk` instead of `Rc<Chunk>` to eliminate atomic
/// refcount increments/decrements on every call & return.  Safety: all
/// pointed-to chunks live in `Vm::fn_cache` (or the caller-held
/// `initial_chunk_rc`) for the entire duration of `Vm::run()`.
struct CallFrame {
    chunk_ptr: *const Chunk,
    ip: usize,
    base: usize,
    /// When this frame is a `memo` function call, stores `(fn_idx, args_key)`
    /// so that `Return` can insert the result into the memo cache.
    memo_key: Option<(usize, Vec<Value>)>,
}

#[cfg(feature = "vm-trace")]
struct TraceState {
    /// Per-function call counts (fn_index → count).
    call_counts: HashMap<usize, u64>,
    /// Unlinked (CallName) call counts.
    call_name_counts: HashMap<String, u64>,
    /// Total VM instructions executed.
    total_instructions: u64,
    /// Max call-frame depth reached.
    max_depth: usize,
    /// Optional file writer for per-call logging.
    log_file: Option<std::io::BufWriter<std::fs::File>>,
}

#[cfg(feature = "vm-trace")]
impl std::fmt::Debug for TraceState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TraceState")
            .field("total_instructions", &self.total_instructions)
            .field("max_depth", &self.max_depth)
            .finish()
    }
}

#[cfg(feature = "vm-trace")]
impl Default for TraceState {
    fn default() -> Self {
        let log_file = std::env::var("RYO_TRACE_FILE").ok().map(|path| {
            let file = std::fs::File::create(&path)
                .unwrap_or_else(|e| panic!("Cannot create trace file '{path}': {e}"));
            std::io::BufWriter::with_capacity(1 << 20, file) // 1 MB buffer
        });
        Self {
            call_counts: HashMap::new(),
            call_name_counts: HashMap::new(),
            total_instructions: 0,
            max_depth: 0,
            log_file,
        }
    }
}

#[derive(Debug, Default)]
pub struct Vm {
    stack: Vec<Value>,
    globals: HashMap<String, Value>,
    path_params: HashMap<String, String>,
    /// O(1) function-index → compiled chunk lookup.
    fn_cache: Vec<Option<Rc<Chunk>>>,
    funcs: Option<Arc<FunctionRegistry>>,
    /// Per-function memo flags (indexed by fn_index).  `true` = memoized.
    memo_flags: Vec<bool>,
    /// Per-function memoization cache: fn_index → (args → result).
    memo_cache: Vec<HashMap<Vec<Value>, Value>>,
    #[cfg(feature = "vm-trace")]
    trace: TraceState,
}

impl Vm {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_functions(funcs: Arc<FunctionRegistry>) -> Self {
        let cache_len = funcs.funcs.len();
        let memo_flags: Vec<bool> = (0..cache_len).map(|i| funcs.is_memo(i)).collect();
        let memo_cache: Vec<HashMap<Vec<Value>, Value>> =
            (0..cache_len).map(|_| HashMap::new()).collect();
        Self {
            funcs: Some(funcs),
            fn_cache: vec![None; cache_len],
            memo_flags,
            memo_cache,
            ..Self::default()
        }
    }

    pub fn define_global(&mut self, name: impl Into<String>, value: Value) {
        self.globals.insert(name.into(), value);
    }

    pub fn define_path_param(&mut self, name: &str, value: &str) {
        self.path_params.insert(name.to_string(), value.to_string());
    }

    pub fn execute_fn_expr(&mut self, f: &crate::compiler::ast::FnExpr) -> Result<Value, VmError> {
        let mut chunk = compile_fn_expr(f).map_err(|e| VmError::new(e.message, e.span))?;
        if let Some(funcs) = &self.funcs {
            chunk.link(funcs);
        }
        self.ensure_fn_cache();
        self.stack.clear();
        self.run(Rc::new(chunk), 0)
    }

    pub fn execute_fn_expr_with_args(
        &mut self,
        f: &crate::compiler::ast::FnExpr,
        args: &[Value],
    ) -> Result<Value, VmError> {
        let mut chunk = compile_fn_expr(f).map_err(|e| VmError::new(e.message, e.span))?;
        if let Some(funcs) = &self.funcs {
            chunk.link(funcs);
        }
        self.ensure_fn_cache();
        self.stack.clear();
        for a in args {
            self.stack.push(a.clone());
        }
        self.run(Rc::new(chunk), args.len())
    }

    pub fn execute(&mut self, chunk: &Chunk) -> Result<Value, VmError> {
        self.stack.clear();
        self.run(Rc::new(chunk.clone()), 0)
    }

    /// Eagerly compile and link all registered functions into fn_cache.
    fn ensure_fn_cache(&mut self) {
        let funcs = match &self.funcs {
            Some(f) => Arc::clone(f),
            None => return,
        };
        if self.fn_cache.len() < funcs.funcs.len() {
            self.fn_cache.resize(funcs.funcs.len(), None);
        }
        for idx in 0..funcs.funcs.len() {
            if self.fn_cache[idx].is_none() {
                if let Ok(mut compiled) = compile_fn_decl(funcs.get(idx)) {
                    compiled.link(&funcs);
                    self.fn_cache[idx] = Some(Rc::new(compiled));
                }
            }
        }
    }

    /// Core execution loop — locals on the VM stack, call frames on a side stack.
    ///
    /// `ip`, `base`, `chunk_ptr` are kept as local variables so the hot inner
    /// loop never touches the `frames` Vec.  Only call/return save/restore.
    ///
    /// # Safety contract
    /// `chunk_ptr` always points into a `Chunk` owned by either `initial_chunk_rc`
    /// or an entry in `self.fn_cache`, both of which stay alive for the entire
    /// duration of this call.
    fn run(&mut self, initial_chunk: Rc<Chunk>, arg_count: usize) -> Result<Value, VmError> {
        let initial_base = self.stack.len() - arg_count;
        for _ in arg_count..initial_chunk.local_count {
            self.stack.push(Value::Null);
        }

        // Pre-allocate stack capacity to avoid push/pop capacity checks.
        self.stack.reserve(4096);

        // Keep the initial chunk alive via Rc; derive a raw pointer for the hot loop.
        let initial_chunk_rc = initial_chunk; // moved — Rc keeps it alive
        let mut chunk_ptr: *const Chunk = &*initial_chunk_rc;

        // Hot locals — LLVM will keep these in registers.
        let mut ip: usize = 0;
        let mut base: usize = initial_base;

        // Side frame stack — only touched on call / return.
        let mut frames: Vec<CallFrame> = Vec::with_capacity(64);

        // Depth tracking (feature-gated, zero-cost otherwise).
        #[cfg(feature = "vm-trace")]
        let mut _depth: usize = 0;

        let result = loop {
            // SAFETY: chunk_ptr always points to a live Chunk (see contract above).
            let chunk_ref = unsafe { &*chunk_ptr };
            let code = &chunk_ref.code;
            if ip >= code.len() {
                self.stack.truncate(base);
                if frames.is_empty() {
                    break Ok(Value::Null);
                }
                self.stack.push(Value::Null);
                let f = frames.pop().unwrap();
                ip = f.ip;
                base = f.base;
                chunk_ptr = f.chunk_ptr;
                continue;
            }

            let ins = unsafe { code.get_unchecked(ip) };
            let span = ins.span;

            // ---- Per-instruction trace bookkeeping ----
            #[cfg(feature = "vm-trace")]
            {
                self.trace.total_instructions += 1;
            }

            match &ins.opcode {
                OpCode::Constant(ci) => {
                    self.stack
                        .push(unsafe { chunk_ref.constants.get_unchecked(*ci) }.clone());
                }
                OpCode::Null => self.stack.push(Value::Null),
                OpCode::True => self.stack.push(Value::Bool(true)),
                OpCode::False => self.stack.push(Value::Bool(false)),
                OpCode::Pop => {
                    self.stack.pop();
                }
                OpCode::GetLocal(slot) => {
                    let i = base + *slot as usize;
                    self.stack
                        .push(unsafe { self.stack.get_unchecked(i) }.clone());
                }
                OpCode::SetLocal(slot) => {
                    let i = base + *slot as usize;
                    let top = self.stack.last().unwrap().clone();
                    unsafe { *self.stack.get_unchecked_mut(i) = top };
                }
                OpCode::GetGlobal(name) => {
                    let value = self.globals.get(name).cloned().ok_or_else(|| {
                        VmError::new(format!("Undefined variable '{name}'"), span)
                    })?;
                    self.stack.push(value);
                }
                OpCode::DefineGlobal(name) => {
                    let value = self.stack.pop().unwrap();
                    self.globals.insert(name.clone(), value);
                }
                OpCode::SetGlobal(name) => {
                    if !self.globals.contains_key(name) {
                        return Err(VmError::new(
                            format!("Undefined variable '{name}' in assignment"),
                            span,
                        ));
                    }
                    let value = self.stack.last().unwrap().clone();
                    self.globals.insert(name.clone(), value);
                }
                OpCode::PathParamOrNull(name) => {
                    let value = if let Some(path_val) = self.path_params.remove(name) {
                        Value::str(path_val)
                    } else {
                        Value::Null
                    };
                    self.stack.push(value);
                }
                OpCode::MakeList(len) => {
                    let start = self.stack.len() - *len;
                    let items: Vec<Value> = self.stack.drain(start..).collect();
                    self.stack.push(Value::list(items));
                }
                OpCode::MakeMap(keys) => {
                    let start = self.stack.len() - keys.len();
                    let vals: Vec<Value> = self.stack.drain(start..).collect();
                    let mut entries = HashMap::with_capacity(keys.len());
                    for (k, v) in keys.iter().zip(vals) {
                        entries.insert(Rc::<str>::from(k.as_str()), v);
                    }
                    self.stack.push(Value::map(entries));
                }
                OpCode::Member(name) => {
                    let obj = self.stack.pop().unwrap();
                    match obj {
                        Value::Map(m) => {
                            self.stack
                                .push(m.get(name.as_str()).cloned().unwrap_or(Value::Null));
                        }
                        _ => {
                            return Err(VmError::new(
                                format!(
                                    "Member access .{} is only supported on maps (for now), got {:?}",
                                    name, obj
                                ),
                                span,
                            ));
                        }
                    }
                }
                OpCode::OptMember(name) => {
                    let obj = self.stack.pop().unwrap();
                    match obj {
                        Value::Null => self.stack.push(Value::Null),
                        Value::Map(m) => {
                            self.stack
                                .push(m.get(name.as_str()).cloned().unwrap_or(Value::Null));
                        }
                        _ => {
                            return Err(VmError::new(
                                format!(
                                    "Optional member access ?.{name} is only supported on maps/null (for now)"
                                ),
                                span,
                            ));
                        }
                    }
                }
                OpCode::Index => {
                    let idx_val = self.stack.pop().unwrap();
                    let base_val = self.stack.pop().unwrap();
                    match (base_val, idx_val) {
                        (Value::List(list), Value::Number(n)) => {
                            let i = n as usize;
                            if i < list.len() {
                                self.stack.push(list[i].clone());
                            } else {
                                return Err(VmError::new("Index out of bounds", span));
                            }
                        }
                        _ => {
                            return Err(VmError::new("Invalid index operation", span));
                        }
                    }
                }
                OpCode::Len => {
                    let val = self.stack.pop().unwrap();
                    match val {
                        Value::List(list) => self.stack.push(Value::Number(list.len() as f64)),
                        Value::Str(s) => self.stack.push(Value::Number(s.chars().count() as f64)),
                        _ => {
                            return Err(VmError::new("len expects list or string", span));
                        }
                    }
                }
                OpCode::ToString => {
                    let value = self.stack.pop().unwrap();
                    self.stack.push(Value::str(value.stringify()));
                }
                // ---- Arithmetic (inlined, unsafe stack access) ----
                //
                // For binary ops consuming 2 values and producing 1, we:
                //   1. Read operands via raw pointer (no borrow on self.stack)
                //   2. Extract Copy data (f64 / bool)
                //   3. Overwrite slot [len-2] via get_unchecked_mut (drops old Value)
                //   4. Shrink via set_len (skips drop on [len-1] — safe for Number/Bool)
                //
                OpCode::Add => {
                    let len = self.stack.len();
                    let ptr = self.stack.as_ptr();
                    let num_result = unsafe {
                        match (&*ptr.add(len - 2), &*ptr.add(len - 1)) {
                            (Value::Number(a), Value::Number(b)) => Some(*a + *b),
                            _ => None,
                        }
                    };
                    if let Some(r) = num_result {
                        unsafe {
                            *self.stack.get_unchecked_mut(len - 2) = Value::Number(r);
                            self.stack.set_len(len - 1);
                        }
                    } else {
                        // Slow path: handles Str concat
                        let r = self.stack.pop().unwrap();
                        let l = self.stack.pop().unwrap();
                        match (l, r) {
                            (Value::Str(a), Value::Str(b)) => {
                                self.stack.push(Value::str(format!("{}{}", a, b)));
                            }
                            _ => return Err(VmError::new("Invalid + operands", span)),
                        }
                    }
                }
                OpCode::Sub => {
                    let len = self.stack.len();
                    let (a, b) = {
                        let ptr = self.stack.as_ptr();
                        unsafe {
                            match (&*ptr.add(len - 2), &*ptr.add(len - 1)) {
                                (Value::Number(a), Value::Number(b)) => (*a, *b),
                                _ => {
                                    return Err(VmError::new(
                                        "Numeric operator expects numbers",
                                        span,
                                    ));
                                }
                            }
                        }
                    };
                    unsafe {
                        *self.stack.get_unchecked_mut(len - 2) = Value::Number(a - b);
                        self.stack.set_len(len - 1);
                    }
                }
                OpCode::Mul => {
                    let len = self.stack.len();
                    let (a, b) = {
                        let ptr = self.stack.as_ptr();
                        unsafe {
                            match (&*ptr.add(len - 2), &*ptr.add(len - 1)) {
                                (Value::Number(a), Value::Number(b)) => (*a, *b),
                                _ => {
                                    return Err(VmError::new(
                                        "Numeric operator expects numbers",
                                        span,
                                    ));
                                }
                            }
                        }
                    };
                    unsafe {
                        *self.stack.get_unchecked_mut(len - 2) = Value::Number(a * b);
                        self.stack.set_len(len - 1);
                    }
                }
                OpCode::Div => {
                    let len = self.stack.len();
                    let (a, b) = {
                        let ptr = self.stack.as_ptr();
                        unsafe {
                            match (&*ptr.add(len - 2), &*ptr.add(len - 1)) {
                                (Value::Number(a), Value::Number(b)) => (*a, *b),
                                _ => {
                                    return Err(VmError::new(
                                        "Numeric operator expects numbers",
                                        span,
                                    ));
                                }
                            }
                        }
                    };
                    if b == 0.0 {
                        return Err(VmError::new("Division by zero", span));
                    }
                    unsafe {
                        *self.stack.get_unchecked_mut(len - 2) = Value::Number(a / b);
                        self.stack.set_len(len - 1);
                    }
                }
                OpCode::Mod => {
                    let len = self.stack.len();
                    let (a, b) = {
                        let ptr = self.stack.as_ptr();
                        unsafe {
                            match (&*ptr.add(len - 2), &*ptr.add(len - 1)) {
                                (Value::Number(a), Value::Number(b)) => (*a, *b),
                                _ => {
                                    return Err(VmError::new(
                                        "Numeric operator expects numbers",
                                        span,
                                    ));
                                }
                            }
                        }
                    };
                    unsafe {
                        *self.stack.get_unchecked_mut(len - 2) = Value::Number(a % b);
                        self.stack.set_len(len - 1);
                    }
                }
                // ---- Comparison (inlined, unsafe stack access) ----
                OpCode::Eq => {
                    let len = self.stack.len();
                    let ptr = self.stack.as_ptr();
                    let result = unsafe { eq_val(&*ptr.add(len - 2), &*ptr.add(len - 1)) };
                    unsafe {
                        *self.stack.get_unchecked_mut(len - 2) = Value::Bool(result);
                        self.stack.set_len(len - 1);
                    }
                }
                OpCode::Ne => {
                    let len = self.stack.len();
                    let ptr = self.stack.as_ptr();
                    let result = unsafe { !eq_val(&*ptr.add(len - 2), &*ptr.add(len - 1)) };
                    unsafe {
                        *self.stack.get_unchecked_mut(len - 2) = Value::Bool(result);
                        self.stack.set_len(len - 1);
                    }
                }
                OpCode::Lt => {
                    let len = self.stack.len();
                    let (a, b) = {
                        let ptr = self.stack.as_ptr();
                        unsafe {
                            match (&*ptr.add(len - 2), &*ptr.add(len - 1)) {
                                (Value::Number(a), Value::Number(b)) => (*a, *b),
                                _ => return Err(VmError::new("Comparison expects numbers", span)),
                            }
                        }
                    };
                    unsafe {
                        *self.stack.get_unchecked_mut(len - 2) = Value::Bool(a < b);
                        self.stack.set_len(len - 1);
                    }
                }
                OpCode::Lte => {
                    let len = self.stack.len();
                    let (a, b) = {
                        let ptr = self.stack.as_ptr();
                        unsafe {
                            match (&*ptr.add(len - 2), &*ptr.add(len - 1)) {
                                (Value::Number(a), Value::Number(b)) => (*a, *b),
                                _ => return Err(VmError::new("Comparison expects numbers", span)),
                            }
                        }
                    };
                    unsafe {
                        *self.stack.get_unchecked_mut(len - 2) = Value::Bool(a <= b);
                        self.stack.set_len(len - 1);
                    }
                }
                OpCode::Gt => {
                    let len = self.stack.len();
                    let (a, b) = {
                        let ptr = self.stack.as_ptr();
                        unsafe {
                            match (&*ptr.add(len - 2), &*ptr.add(len - 1)) {
                                (Value::Number(a), Value::Number(b)) => (*a, *b),
                                _ => return Err(VmError::new("Comparison expects numbers", span)),
                            }
                        }
                    };
                    unsafe {
                        *self.stack.get_unchecked_mut(len - 2) = Value::Bool(a > b);
                        self.stack.set_len(len - 1);
                    }
                }
                OpCode::Gte => {
                    let len = self.stack.len();
                    let (a, b) = {
                        let ptr = self.stack.as_ptr();
                        unsafe {
                            match (&*ptr.add(len - 2), &*ptr.add(len - 1)) {
                                (Value::Number(a), Value::Number(b)) => (*a, *b),
                                _ => return Err(VmError::new("Comparison expects numbers", span)),
                            }
                        }
                    };
                    unsafe {
                        *self.stack.get_unchecked_mut(len - 2) = Value::Bool(a >= b);
                        self.stack.set_len(len - 1);
                    }
                }
                OpCode::And => {
                    let len = self.stack.len();
                    let ptr = self.stack.as_ptr();
                    let result =
                        unsafe { truthy(&*ptr.add(len - 2)) && truthy(&*ptr.add(len - 1)) };
                    unsafe {
                        *self.stack.get_unchecked_mut(len - 2) = Value::Bool(result);
                        self.stack.set_len(len - 1);
                    }
                }
                OpCode::Or => {
                    let len = self.stack.len();
                    let ptr = self.stack.as_ptr();
                    let result =
                        unsafe { truthy(&*ptr.add(len - 2)) || truthy(&*ptr.add(len - 1)) };
                    unsafe {
                        *self.stack.get_unchecked_mut(len - 2) = Value::Bool(result);
                        self.stack.set_len(len - 1);
                    }
                }
                OpCode::Not => {
                    let len = self.stack.len();
                    let result = unsafe { !truthy(&*self.stack.as_ptr().add(len - 1)) };
                    unsafe { *self.stack.get_unchecked_mut(len - 1) = Value::Bool(result) };
                }
                OpCode::Neg => {
                    let len = self.stack.len();
                    let n = {
                        let ptr = self.stack.as_ptr();
                        unsafe {
                            match &*ptr.add(len - 1) {
                                Value::Number(n) => *n,
                                _ => return Err(VmError::new("Unary '-' expects number", span)),
                            }
                        }
                    };
                    unsafe { *self.stack.get_unchecked_mut(len - 1) = Value::Number(-n) };
                }
                // ---- Control flow ----
                OpCode::JumpIfFalse(target) => {
                    if !truthy(self.stack.last().unwrap()) {
                        ip = *target;
                        continue;
                    }
                }
                OpCode::JumpIfNotNull(target) => {
                    if !matches!(self.stack.last().unwrap(), Value::Null) {
                        ip = *target;
                        continue;
                    }
                }
                OpCode::Jump(target) => {
                    ip = *target;
                    continue;
                }
                // ---- Function call (unlinked — string-based fallback) ----
                OpCode::CallName(name, arity) => {
                    let arg_start = self.stack.len() - *arity;

                    // ---- Trace: count CallName ----
                    #[cfg(feature = "vm-trace")]
                    {
                        *self.trace.call_name_counts.entry(name.clone()).or_insert(0) += 1;
                        if let Some(ref mut f) = self.trace.log_file {
                            let _ = writeln!(f, "CALL  {} (unlinked, arity={})", name, arity);
                        }
                    }

                    // Builtin check.
                    let builtin_result = {
                        let args_slice = &self.stack[arg_start..];
                        call_builtin(name, args_slice)
                    };
                    if let Some(result) = builtin_result {
                        let val = result.map_err(|e| VmError::new(e, span))?;
                        self.stack.truncate(arg_start);
                        self.stack.push(val);
                        ip += 1;
                        continue;
                    }

                    return Err(VmError::new(format!("Undefined function '{name}'"), span));
                }
                // ---- Function call (linked — direct index, zero string lookup) ----
                OpCode::Call(fn_idx, arity) => {
                    let arg_start = self.stack.len() - *arity;

                    // ---- Memo cache check ----
                    let is_memo = *fn_idx < self.memo_flags.len()
                        && unsafe { *self.memo_flags.get_unchecked(*fn_idx) };

                    if is_memo {
                        let args_key: Vec<Value> = self.stack[arg_start..].to_vec();
                        if let Some(cached) = self.memo_cache[*fn_idx].get(&args_key) {
                            let result = cached.clone();
                            self.stack.truncate(arg_start);
                            self.stack.push(result);
                            ip += 1;
                            continue;
                        }
                    }

                    // ---- Trace: count Call ----
                    #[cfg(feature = "vm-trace")]
                    {
                        *self.trace.call_counts.entry(*fn_idx).or_insert(0) += 1;
                        _depth += 1;
                        if _depth > self.trace.max_depth {
                            self.trace.max_depth = _depth;
                        }
                        if let Some(ref mut f) = self.trace.log_file {
                            let fn_name = self
                                .funcs
                                .as_ref()
                                .map(|r| r.get(*fn_idx).name.as_str())
                                .unwrap_or("<unknown>");
                            let _ = writeln!(
                                f,
                                "CALL  {} (idx={}, arity={}, depth={})",
                                fn_name, fn_idx, arity, _depth
                            );
                        }
                    }

                    // Raw pointer — no Rc clone, no atomic ops.
                    let callee_ptr: *const Chunk = self.fn_cache[*fn_idx]
                        .as_ref()
                        .expect("fn_cache miss on linked Call")
                        .as_ref()
                        as *const Chunk;

                    // Pad stack for extra locals beyond args.
                    let callee_locals = unsafe { (*callee_ptr).local_count };
                    for _ in *arity..callee_locals {
                        self.stack.push(Value::Null);
                    }

                    // Build memo key for the frame (if memoized).
                    let memo_key = if is_memo {
                        Some((*fn_idx, self.stack[arg_start..arg_start + *arity].to_vec()))
                    } else {
                        None
                    };

                    // Save caller frame (raw pointer — zero refcount cost).
                    frames.push(CallFrame {
                        chunk_ptr,
                        ip: ip + 1,
                        base,
                        memo_key,
                    });
                    chunk_ptr = callee_ptr;
                    ip = 0;
                    base = arg_start;
                    continue;
                }
                // ---- Return ----
                OpCode::Return => {
                    let result = self.stack.pop().unwrap();
                    self.stack.truncate(base);
                    if frames.is_empty() {
                        break Ok(result);
                    }
                    self.stack.push(result.clone());
                    // Restore caller frame — raw pointer, zero cost.
                    let caller = frames.pop().unwrap();

                    // ---- Memo: store result for memoized calls ----
                    if let Some((fn_idx, args_key)) = caller.memo_key {
                        self.memo_cache[fn_idx].insert(args_key, result);
                    }

                    ip = caller.ip;
                    base = caller.base;
                    chunk_ptr = caller.chunk_ptr;

                    #[cfg(feature = "vm-trace")]
                    {
                        _depth = _depth.saturating_sub(1);
                        if let Some(ref mut f) = self.trace.log_file {
                            let _ = writeln!(f, "RET   (depth={})", _depth);
                        }
                    }
                    continue;
                }
            }

            ip += 1;
        };

        // ---- Print trace summary after execution ----
        #[cfg(feature = "vm-trace")]
        self.print_trace_summary();

        result
    }

    /// Resolve a function index to its name (for trace output).
    #[cfg(feature = "vm-trace")]
    fn fn_name(&self, idx: usize) -> &str {
        self.funcs
            .as_ref()
            .map(|r| r.get(idx).name.as_str())
            .unwrap_or("<unknown>")
    }

    /// Print a summary of all traced call counts to stderr.
    #[cfg(feature = "vm-trace")]
    fn print_trace_summary(&mut self) {
        let t = &mut self.trace;
        // Flush the log file if present.
        if let Some(ref mut f) = t.log_file {
            let _ = f.flush();
        }

        eprintln!("\n╔══════════════════════════════════════════╗");
        eprintln!("║          VM TRACE SUMMARY                ║");
        eprintln!("╠══════════════════════════════════════════╣");
        eprintln!(
            "║ Total instructions executed: {:>12} ║",
            t.total_instructions
        );
        eprintln!("║ Max call depth:             {:>12} ║", t.max_depth);
        eprintln!("╠══════════════════════════════════════════╣");
        eprintln!("║ Function call counts:                    ║");

        // Collect indexed calls with names.
        let mut entries: Vec<(String, u64)> = t
            .call_counts
            .iter()
            .map(|(idx, count)| {
                let name = self
                    .funcs
                    .as_ref()
                    .map(|r| r.get(*idx).name.clone())
                    .unwrap_or_else(|| format!("fn#{idx}"));
                (name, *count)
            })
            .collect();
        // Add unlinked CallName counts.
        for (name, count) in &t.call_name_counts {
            entries.push((name.clone(), *count));
        }
        entries.sort_by(|a, b| b.1.cmp(&a.1));

        for (name, count) in &entries {
            eprintln!("║   {:<28} {:>9} ║", name, count);
        }

        let total_calls: u64 = entries.iter().map(|(_, c)| c).sum();
        eprintln!("╠══════════════════════════════════════════╣");
        eprintln!("║ Total function calls:       {:>12} ║", total_calls);
        eprintln!("╚══════════════════════════════════════════╝\n");
    }
}

#[inline(always)]
fn eq_val(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        _ => false,
    }
}

#[inline(always)]
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        _ => true,
    }
}
