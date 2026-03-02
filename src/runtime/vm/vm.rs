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

/// A single activation record on the call stack.
struct CallFrame {
    chunk: Rc<Chunk>,
    ip: usize,
    base: usize,
}

#[derive(Debug, Default)]
pub struct Vm {
    stack: Vec<Value>,
    globals: HashMap<String, Value>,
    path_params: HashMap<String, String>,
    /// O(1) function-index → compiled chunk lookup.
    fn_cache: Vec<Option<Rc<Chunk>>>,
    funcs: Option<Arc<FunctionRegistry>>,
}

impl Vm {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_functions(funcs: Arc<FunctionRegistry>) -> Self {
        let cache_len = funcs.funcs.len();
        Self {
            funcs: Some(funcs),
            fn_cache: vec![None; cache_len],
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
    /// `ip`, `base`, `chunk` are kept as local variables so the hot inner loop
    /// never touches the `frames` Vec.  Only call/return need frame save/restore.
    fn run(&mut self, initial_chunk: Rc<Chunk>, arg_count: usize) -> Result<Value, VmError> {
        let initial_base = self.stack.len() - arg_count;
        for _ in arg_count..initial_chunk.local_count {
            self.stack.push(Value::Null);
        }

        // Pre-allocate stack capacity to avoid push/pop capacity checks.
        self.stack.reserve(4096);

        // Hot locals — LLVM will keep these in registers.
        let mut ip: usize = 0;
        let mut base: usize = initial_base;
        let mut chunk: Rc<Chunk> = initial_chunk;

        // Side frame stack — only touched on call / return.
        let mut frames: Vec<CallFrame> = Vec::with_capacity(64);

        loop {
            // Fetch instruction — one pointer chase into the Rc<Chunk>.
            let code = &chunk.code;
            if ip >= code.len() {
                self.stack.truncate(base);
                if frames.is_empty() {
                    return Ok(Value::Null);
                }
                self.stack.push(Value::Null);
                let f = frames.last().unwrap();
                ip = f.ip;
                base = f.base;
                chunk = Rc::clone(&f.chunk);
                frames.pop();
                continue;
            }

            let ins = unsafe { code.get_unchecked(ip) };
            let span = ins.span;

            match &ins.opcode {
                OpCode::Constant(ci) => {
                    self.stack
                        .push(unsafe { chunk.constants.get_unchecked(*ci) }.clone());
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

                    let callee_chunk = Rc::clone(
                        self.fn_cache[*fn_idx]
                            .as_ref()
                            .expect("fn_cache miss on linked Call"),
                    );

                    // Pad stack for extra locals beyond args.
                    for _ in *arity..callee_chunk.local_count {
                        self.stack.push(Value::Null);
                    }

                    // Save caller, switch to callee.
                    let old_chunk = std::mem::replace(&mut chunk, callee_chunk);
                    frames.push(CallFrame {
                        chunk: old_chunk,
                        ip: ip + 1,
                        base,
                    });
                    ip = 0;
                    base = arg_start;
                    continue;
                }
                // ---- Return ----
                OpCode::Return => {
                    let result = self.stack.pop().unwrap();
                    self.stack.truncate(base);
                    if frames.is_empty() {
                        return Ok(result);
                    }
                    self.stack.push(result);
                    // Restore caller frame — one Rc move (no clone needed).
                    let caller = frames.pop().unwrap();
                    ip = caller.ip;
                    base = caller.base;
                    chunk = caller.chunk;
                    continue;
                }
            }

            ip += 1;
        }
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
