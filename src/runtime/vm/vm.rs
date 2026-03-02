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

#[derive(Debug, Default)]
pub struct Vm {
    stack: Vec<Value>,
    globals: HashMap<String, Value>,
    path_params: HashMap<String, String>,
    compiled_fn_cache: HashMap<usize, Chunk>,
    funcs: Option<Arc<FunctionRegistry>>,
}

impl Vm {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_functions(funcs: Arc<FunctionRegistry>) -> Self {
        Self {
            funcs: Some(funcs),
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
        let chunk = compile_fn_expr(f).map_err(|e| VmError::new(e.message, e.span))?;
        self.stack.clear();
        self.execute_chunk_with_args(&chunk, &[])
    }

    pub fn execute_fn_expr_with_args(
        &mut self,
        f: &crate::compiler::ast::FnExpr,
        args: &[Value],
    ) -> Result<Value, VmError> {
        let chunk = compile_fn_expr(f).map_err(|e| VmError::new(e.message, e.span))?;
        self.stack.clear();
        self.execute_chunk_with_args(&chunk, args)
    }

    pub fn execute(&mut self, chunk: &Chunk) -> Result<Value, VmError> {
        self.stack.clear();
        self.execute_chunk_with_args(chunk, &[])
    }

    fn execute_chunk_with_args(&mut self, chunk: &Chunk, args: &[Value]) -> Result<Value, VmError> {
        let stack_base = self.stack.len();

        let mut locals = vec![Value::Null; chunk.local_count.max(args.len())];
        for (i, arg) in args.iter().enumerate() {
            locals[i] = arg.clone();
        }

        let mut ip = 0usize;
        while ip < chunk.code.len() {
            let ins = &chunk.code[ip];

            match &ins.opcode {
                OpCode::Constant(idx) => {
                    let value = chunk.constants.get(*idx).cloned().ok_or_else(|| {
                        VmError::new(format!("Invalid constant index: {idx}"), ins.span)
                    })?;
                    self.stack.push(value);
                }
                OpCode::Null => self.stack.push(Value::Null),
                OpCode::True => self.stack.push(Value::Bool(true)),
                OpCode::False => self.stack.push(Value::Bool(false)),
                OpCode::Pop => {
                    self.pop_value(ins.span)?;
                }
                OpCode::GetLocal(slot) => {
                    let value = locals
                        .get(*slot as usize)
                        .cloned()
                        .ok_or_else(|| VmError::new("Invalid local slot", ins.span))?;
                    self.stack.push(value);
                }
                OpCode::SetLocal(slot) => {
                    let top = self.peek_value(ins.span)?.clone();
                    let local = locals
                        .get_mut(*slot as usize)
                        .ok_or_else(|| VmError::new("Invalid local slot", ins.span))?;
                    *local = top;
                }
                OpCode::GetGlobal(name) => {
                    let value = self.globals.get(name).cloned().ok_or_else(|| {
                        VmError::new(format!("Undefined variable '{name}'"), ins.span)
                    })?;
                    self.stack.push(value);
                }
                OpCode::DefineGlobal(name) => {
                    let value = self.pop_value(ins.span)?;
                    self.globals.insert(name.clone(), value);
                }
                OpCode::SetGlobal(name) => {
                    if !self.globals.contains_key(name) {
                        return Err(VmError::new(
                            format!("Undefined variable '{name}' in assignment"),
                            ins.span,
                        ));
                    }
                    let value = self.peek_value(ins.span)?.clone();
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
                    if self.stack.len() < *len {
                        return Err(VmError::new("VM stack underflow", ins.span));
                    }
                    let mut items = Vec::with_capacity(*len);
                    for _ in 0..*len {
                        items.push(self.pop_value(ins.span)?);
                    }
                    items.reverse();
                    self.stack.push(Value::list(items));
                }
                OpCode::MakeMap(keys) => {
                    if self.stack.len() < keys.len() {
                        return Err(VmError::new("VM stack underflow", ins.span));
                    }
                    let mut entries = std::collections::HashMap::new();
                    for key in keys.iter().rev() {
                        let value = self.pop_value(ins.span)?;
                        entries.insert(Rc::<str>::from(key.as_str()), value);
                    }
                    self.stack.push(Value::map(entries));
                }
                OpCode::Member(name) => {
                    let base = self.pop_value(ins.span)?;
                    match base {
                        Value::Map(m) => {
                            self.stack
                                .push(m.get(name.as_str()).cloned().unwrap_or(Value::Null));
                        }
                        _ => {
                            return Err(VmError::new(
                                format!(
                                    "Member access .{} is only supported on maps (for now), got {:?}",
                                    name, base
                                ),
                                ins.span,
                            ));
                        }
                    }
                }
                OpCode::OptMember(name) => {
                    let base = self.pop_value(ins.span)?;
                    match base {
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
                                ins.span,
                            ));
                        }
                    }
                }
                OpCode::Index => {
                    let idx = self.pop_value(ins.span)?;
                    let base = self.pop_value(ins.span)?;
                    match (base, idx) {
                        (Value::List(list), Value::Number(n)) => {
                            let i = n as usize;
                            if i < list.len() {
                                self.stack.push(list[i].clone());
                            } else {
                                return Err(VmError::new("Index out of bounds", ins.span));
                            }
                        }
                        _ => {
                            return Err(VmError::new("Invalid index operation", ins.span));
                        }
                    }
                }
                OpCode::Len => {
                    let base = self.pop_value(ins.span)?;
                    match base {
                        Value::List(list) => self.stack.push(Value::Number(list.len() as f64)),
                        Value::Str(s) => self.stack.push(Value::Number(s.chars().count() as f64)),
                        _ => {
                            return Err(VmError::new("len expects list or string", ins.span));
                        }
                    }
                }
                OpCode::ToString => {
                    let value = self.pop_value(ins.span)?;
                    self.stack.push(Value::str(value.stringify()));
                }
                OpCode::Add => {
                    let (l, r) = self.pop_binary(ins.span)?;
                    match (l, r) {
                        (Value::Number(a), Value::Number(b)) => {
                            self.stack.push(Value::Number(a + b))
                        }
                        (Value::Str(a), Value::Str(b)) => {
                            self.stack.push(Value::str(format!("{}{}", a, b)))
                        }
                        _ => {
                            return Err(VmError::new("Invalid + operands", ins.span));
                        }
                    }
                }
                OpCode::Sub => self.push_num_binary(ins.span, |a, b| a - b)?,
                OpCode::Mul => self.push_num_binary(ins.span, |a, b| a * b)?,
                OpCode::Div => {
                    let (l, r) = self.pop_binary(ins.span)?;
                    match (l, r) {
                        (Value::Number(_), Value::Number(0.0)) => {
                            return Err(VmError::new("Division by zero", ins.span));
                        }
                        (Value::Number(a), Value::Number(b)) => {
                            self.stack.push(Value::Number(a / b))
                        }
                        _ => {
                            return Err(VmError::new("Numeric operator expects numbers", ins.span));
                        }
                    }
                }
                OpCode::Mod => self.push_num_binary(ins.span, |a, b| a % b)?,
                OpCode::Eq => {
                    let (l, r) = self.pop_binary(ins.span)?;
                    self.stack.push(Value::Bool(eq_val(&l, &r)));
                }
                OpCode::Ne => {
                    let (l, r) = self.pop_binary(ins.span)?;
                    self.stack.push(Value::Bool(!eq_val(&l, &r)));
                }
                OpCode::Lt => self.push_num_cmp(ins.span, |a, b| a < b)?,
                OpCode::Lte => self.push_num_cmp(ins.span, |a, b| a <= b)?,
                OpCode::Gt => self.push_num_cmp(ins.span, |a, b| a > b)?,
                OpCode::Gte => self.push_num_cmp(ins.span, |a, b| a >= b)?,
                OpCode::And => {
                    let (l, r) = self.pop_binary(ins.span)?;
                    self.stack.push(Value::Bool(truthy(&l) && truthy(&r)));
                }
                OpCode::Or => {
                    let (l, r) = self.pop_binary(ins.span)?;
                    self.stack.push(Value::Bool(truthy(&l) || truthy(&r)));
                }
                OpCode::Not => {
                    let v = self.pop_value(ins.span)?;
                    self.stack.push(Value::Bool(!truthy(&v)));
                }
                OpCode::Neg => {
                    let v = self.pop_value(ins.span)?;
                    match v {
                        Value::Number(n) => self.stack.push(Value::Number(-n)),
                        _ => return Err(VmError::new("Unary '-' expects number", ins.span)),
                    }
                }
                OpCode::JumpIfFalse(target) => {
                    let cond = self.peek_value(ins.span)?;
                    if !truthy(cond) {
                        ip = *target;
                        continue;
                    }
                }
                OpCode::JumpIfNotNull(target) => {
                    let value = self.peek_value(ins.span)?;
                    if !matches!(value, Value::Null) {
                        ip = *target;
                        continue;
                    }
                }
                OpCode::Jump(target) => {
                    ip = *target;
                    continue;
                }
                OpCode::CallName(name, arity) => {
                    let mut args = Vec::with_capacity(*arity);
                    for _ in 0..*arity {
                        args.push(self.pop_value(ins.span)?);
                    }
                    args.reverse();

                    if let Some(result) = call_builtin(name, &args) {
                        let val = result.map_err(|e| VmError::new(e, ins.span))?;
                        self.stack.push(val);
                        ip += 1;
                        continue;
                    }

                    let funcs = self.funcs.as_ref().ok_or_else(|| {
                        VmError::new(format!("Undefined function '{name}'"), ins.span)
                    })?;

                    let fn_idx = funcs.get_index(name).ok_or_else(|| {
                        VmError::new(format!("Undefined function '{name}'"), ins.span)
                    })?;

                    let callee_chunk = if let Some(cached) = self.compiled_fn_cache.get(&fn_idx) {
                        cached.clone()
                    } else {
                        let decl = funcs.get(fn_idx);
                        let compiled =
                            compile_fn_decl(decl).map_err(|e| VmError::new(e.message, e.span))?;
                        self.compiled_fn_cache.insert(fn_idx, compiled.clone());
                        compiled
                    };

                    let result = self.execute_chunk_with_args(&callee_chunk, &args)?;
                    self.stack.push(result);
                }
                OpCode::Return => {
                    let ret = self.pop_value(ins.span)?;
                    self.stack.truncate(stack_base);
                    return Ok(ret);
                }
            }

            ip += 1;
        }

        self.stack.truncate(stack_base);
        Ok(Value::Null)
    }

    fn pop_value(&mut self, span: Option<crate::core::span::Span>) -> Result<Value, VmError> {
        self.stack
            .pop()
            .ok_or_else(|| VmError::new("VM stack underflow", span))
    }

    fn peek_value(&self, span: Option<crate::core::span::Span>) -> Result<&Value, VmError> {
        self.stack
            .last()
            .ok_or_else(|| VmError::new("VM stack underflow", span))
    }

    fn pop_binary(
        &mut self,
        span: Option<crate::core::span::Span>,
    ) -> Result<(Value, Value), VmError> {
        let right = self.pop_value(span)?;
        let left = self.pop_value(span)?;
        Ok((left, right))
    }

    fn push_num_binary(
        &mut self,
        span: Option<crate::core::span::Span>,
        f: fn(f64, f64) -> f64,
    ) -> Result<(), VmError> {
        let (l, r) = self.pop_binary(span)?;
        match (l, r) {
            (Value::Number(a), Value::Number(b)) => {
                self.stack.push(Value::Number(f(a, b)));
                Ok(())
            }
            _ => Err(VmError::new("Numeric operator expects numbers", span)),
        }
    }

    fn push_num_cmp(
        &mut self,
        span: Option<crate::core::span::Span>,
        f: fn(f64, f64) -> bool,
    ) -> Result<(), VmError> {
        let (l, r) = self.pop_binary(span)?;
        match (l, r) {
            (Value::Number(a), Value::Number(b)) => {
                self.stack.push(Value::Bool(f(a, b)));
                Ok(())
            }
            _ => Err(VmError::new("Comparison expects numbers", span)),
        }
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
