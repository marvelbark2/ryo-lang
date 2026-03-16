use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use crate::core::span::Span;
use crate::runtime::builtins::call_builtin;
use crate::runtime::functions::FunctionRegistry;
use crate::runtime::value::{StructInstance, Value};

use super::chunk::Chunk;
use super::compiler::{compile_fn_decl, compile_fn_expr};
use super::error::VmError;
use super::opcode::OpCode;

#[cfg(feature = "vm-trace")]
use std::io::Write;

/// Raw chunk pointer marked `Send` — safe because the pointed-to `Chunk` is
/// owned by an `Arc<Chunk>` that stays alive for the entire duration of `Vm::run`.
#[derive(Copy, Clone)]
struct RawChunkPtr(*const Chunk);
unsafe impl Send for RawChunkPtr {}

/// A single activation record on the call stack.
///
/// Uses a raw `*const Chunk` instead of `Rc<Chunk>` to eliminate atomic
/// refcount increments/decrements on every call & return.  Safety: all
/// pointed-to chunks live in `Vm::fn_cache` (or the caller-held
/// `initial_chunk_rc`) for the entire duration of `Vm::run()`.
struct CallFrame {
    chunk_ptr: RawChunkPtr,
    ip: usize,
    base: usize,
    /// When this frame is a `memo` function call, stores `(fn_idx, args_key)`
    /// so that `Return` can insert the result into the memo cache.
    memo_key: Option<(usize, Vec<Value>)>,
}

/// Saved state for a `catch` expression — used to recover from runtime errors.
struct CatchFrame {
    handler_ip: usize,
    stack_depth: usize,
    base: usize,
    chunk_ptr: RawChunkPtr,
    frames_depth: usize,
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
    /// Current call-frame depth (live counter, kept in TraceState to avoid macro hygiene issues).
    call_depth: usize,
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
            call_depth: 0,
            log_file,
        }
    }
}

#[derive(Debug, Default)]
pub struct Vm {
    stack: Vec<Value>,
    globals: HashMap<String, Value>,
    injected_bindings: HashMap<String, Value>,
    /// O(1) function-index → compiled chunk lookup.
    fn_cache: Vec<Option<Arc<Chunk>>>,
    funcs: Option<Arc<FunctionRegistry>>,
    /// Per-function memo flags (indexed by fn_index).  `true` = memoized.
    memo_flags: Vec<bool>,
    /// Per-function memoization cache: fn_index → (args → result).
    memo_cache: Vec<HashMap<Vec<Value>, Value>>,
    /// Cache for route-handler chunks (keyed by FnExpr span start+end).
    /// Compiled once on first request, reused on subsequent requests.
    route_cache: HashMap<(usize, usize), Arc<Chunk>>,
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

    /// Create a VM pre-populated with a `CompiledCache` built at startup.
    /// Route and function chunks are already linked and optimised — no
    /// recompilation happens for the lifetime of this VM instance.
    pub fn with_precompiled(
        funcs: Arc<FunctionRegistry>,
        cache: &super::compiler::CompiledCache,
    ) -> Self {
        let cache_len = funcs.funcs.len();
        let memo_flags: Vec<bool> = (0..cache_len).map(|i| funcs.is_memo(i)).collect();
        let memo_cache: Vec<HashMap<Vec<Value>, Value>> =
            (0..cache_len).map(|_| HashMap::new()).collect();
        let mut vm = Self {
            funcs: Some(funcs),
            fn_cache: cache.fn_chunks.clone(),
            memo_flags,
            memo_cache,
            route_cache: cache.route_chunks.clone(),
            ..Self::default()
        };
        // Ensure fn_cache vec is at least as long as the registry.
        if vm.fn_cache.len() < cache_len {
            vm.fn_cache.resize(cache_len, None);
        }
        vm
    }

    pub fn define_global(&mut self, name: impl Into<String>, value: Value) {
        self.globals.insert(name.into(), value);
    }

    pub fn define_path_param(&mut self, name: &str, value: &str) {
        self.injected_bindings
            .insert(name.to_string(), Value::str(value));
    }

    pub fn define_query_param(&mut self, name: &str, value: &str) {
        self.injected_bindings
            .insert(name.to_string(), Value::str(value));
    }

    /// Reset per-request state while keeping compiled fn_cache and route_cache intact.
    /// This avoids recompilation on subsequent requests when the Vm is reused.
    pub fn reset_for_request(&mut self) {
        self.stack.clear();
        self.globals.clear();
        self.injected_bindings.clear();
        // fn_cache, route_cache, memo_flags, memo_cache are kept.
    }

    /// Look up or compile+cache a route handler chunk.
    fn get_or_compile_route(
        &mut self,
        f: &crate::compiler::ast::FnExpr,
    ) -> Result<Arc<Chunk>, VmError> {
        let key = (f.span.start, f.span.end);
        if let Some(cached) = self.route_cache.get(&key) {
            return Ok(cached.clone());
        }
        let mut chunk = compile_fn_expr(f).map_err(|e| VmError::new(e.message, e.span))?;
        if let Some(funcs) = &self.funcs {
            chunk.link(funcs);
        }
        chunk.optimize();
        let rc = Arc::new(chunk);
        self.route_cache.insert(key, rc.clone());
        Ok(rc)
    }

    pub async fn execute_fn_expr(
        &mut self,
        f: &crate::compiler::ast::FnExpr,
    ) -> Result<Value, VmError> {
        let chunk = self.get_or_compile_route(f)?;
        self.ensure_fn_cache();
        self.stack.clear();
        self.run(chunk, 0).await
    }

    pub async fn execute_fn_expr_with_args(
        &mut self,
        f: &crate::compiler::ast::FnExpr,
        args: &[Value],
    ) -> Result<Value, VmError> {
        let chunk = self.get_or_compile_route(f)?;
        self.ensure_fn_cache();
        self.stack.clear();
        for a in args {
            self.stack.push(a.clone());
        }
        self.run(chunk, args.len()).await
    }

    pub async fn execute(&mut self, chunk: &Chunk) -> Result<Value, VmError> {
        self.stack.clear();
        let mut optimized = chunk.clone();
        optimized.optimize();
        self.run(Arc::new(optimized), 0).await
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
            if self.fn_cache[idx].is_none()
                && let Ok(mut compiled) = compile_fn_decl(funcs.get(idx))
            {
                compiled.link(&funcs);
                compiled.optimize();
                self.fn_cache[idx] = Some(Arc::new(compiled));
            }
        }
    }

    /// Core execution loop — locals on the VM stack, call frames on a side stack.
    ///
    /// `ip`, `base`, `chunk_ptr` are kept as local variables so the hot inner
    /// loop never touches the `frames` Vec.  Only call/return save/restore.
    /// `chunk_ptr` always points into a `Chunk` owned by either `initial_chunk_rc`
    /// or an entry in `self.fn_cache`, both of which stay alive for the entire
    /// duration of this call.
    async fn run(&mut self, initial_chunk: Arc<Chunk>, arg_count: usize) -> Result<Value, VmError> {
        let initial_base = self.stack.len() - arg_count;
        for _ in arg_count..initial_chunk.local_count {
            self.stack.push(Value::null());
        }

        // Pre-allocate stack capacity to avoid push/pop capacity checks.
        self.stack.reserve(4096);

        // Keep the initial chunk alive via Arc; derive a raw pointer for the hot loop.
        let initial_chunk_rc = initial_chunk; // moved — Arc keeps it alive
        let mut chunk_ptr = RawChunkPtr(&*initial_chunk_rc as *const Chunk);

        // Hot locals — LLVM will keep these in registers.
        let mut ip: usize = 0;
        let mut base: usize = initial_base;

        // Side frame stack — only touched on call / return.
        let mut frames: Vec<CallFrame> = Vec::with_capacity(64);

        // Catch-expression recovery stack.
        let mut catch_stack: Vec<CatchFrame> = Vec::new();

        /// Builds a `Value::map({ code: "RUNTIME_ERROR", message: <msg> })`.
        fn make_error_value(msg: &str) -> Value {
            let mut entries = HashMap::with_capacity(2);
            entries.insert(Arc::<str>::from("code"), Value::str("RUNTIME_ERROR"));
            entries.insert(Arc::<str>::from("message"), Value::str(msg));
            Value::map(entries)
        }

        macro_rules! vm_err {
            ($msg:expr) => {{
                let msg_val: String = $msg.into();
                if let Some(cf) = catch_stack.pop() {
                    self.stack.truncate(cf.stack_depth);
                    self.stack.push(make_error_value(&msg_val));
                    ip = cf.handler_ip;
                    base = cf.base;
                    chunk_ptr = cf.chunk_ptr;
                    frames.truncate(cf.frames_depth);
                    continue;
                }
                let err_chunk = unsafe { &*chunk_ptr.0 };
                let err_span = err_chunk.spans.get(ip).copied().flatten();
                break Err(VmError::new(msg_val, err_span));
            }};
        }

        macro_rules! do_return {
            ($result:expr) => {{
                let __rv = $result;
                self.stack.truncate(base);
                if frames.is_empty() {
                    break Ok(__rv);
                }
                self.stack.push(__rv.clone());
                let caller = frames.pop().unwrap();
                if let Some((fn_idx, args_key)) = caller.memo_key {
                    self.memo_cache[fn_idx].insert(args_key, __rv);
                }
                ip = caller.ip;
                base = caller.base;
                chunk_ptr = caller.chunk_ptr;
                #[cfg(feature = "vm-trace")]
                {
                    self.trace.call_depth = self.trace.call_depth.saturating_sub(1);
                    if let Some(ref mut f) = self.trace.log_file {
                        let _ = writeln!(f, "RET   (depth={})", self.trace.call_depth);
                    }
                }
                continue;
            }};
        }

        // Helper: perform a Call.  Shared by `Call` and `TailCall` (which
        // currently uses the same frame-push logic — true frame reuse is a
        // future optimisation).
        macro_rules! do_call {
            ($fn_idx:expr, $arity:expr) => {{
                let fn_idx = $fn_idx as usize;
                let arity = $arity as usize;
                let arg_start = self.stack.len() - arity;

                // ── Memo cache hit → skip call entirely ─────────────
                let is_memo = fn_idx < self.memo_flags.len()
                    && unsafe { *self.memo_flags.get_unchecked(fn_idx) };

                if is_memo {
                    let args_key: Vec<Value> = self.stack[arg_start..].to_vec();
                    if let Some(cached) = self.memo_cache[fn_idx].get(&args_key) {
                        let result = cached.clone();
                        self.stack.truncate(arg_start);
                        self.stack.push(result);
                        ip += 1;
                        continue;
                    }
                }

                // ── Trace ───────────────────────────────────────────
                #[cfg(feature = "vm-trace")]
                {
                    *self.trace.call_counts.entry(fn_idx).or_insert(0) += 1;
                    self.trace.call_depth += 1;
                    if self.trace.call_depth > self.trace.max_depth {
                        self.trace.max_depth = self.trace.call_depth;
                    }
                    if let Some(ref mut f) = self.trace.log_file {
                        let fn_name = self
                            .funcs
                            .as_ref()
                            .map(|r| r.get(fn_idx).name.as_str())
                            .unwrap_or("<unknown>");
                        let _ = writeln!(
                            f,
                            "CALL  {} (idx={}, arity={}, depth={})",
                            fn_name, fn_idx, arity, self.trace.call_depth
                        );
                    }
                }

                // Raw pointer — no Rc clone, no atomic ops.
                let callee_rc = match self.fn_cache[fn_idx].as_ref() {
                    Some(rc) => rc,
                    None => {
                        let fn_name = self
                            .funcs
                            .as_ref()
                            .map(|r| r.get(fn_idx).name.as_str())
                            .unwrap_or("<unknown>");
                        return Err(VmError::new(
                            format!(
                                "Function '{}' could not be compiled to bytecode \
                                 (it may use unsupported features like stream/emit/pipe)",
                                fn_name
                            ),
                            Some(Span { start: 0, end: 0 }),
                        ));
                    }
                };
                let callee_ptr: *const Chunk = callee_rc.as_ref() as *const Chunk;

                // Pad extra locals beyond args.
                let callee_locals = unsafe { (*callee_ptr).local_count };
                for _ in arity..callee_locals {
                    self.stack.push(Value::null());
                }

                // Runtime type check (only when annotations exist).
                if let Some(ref registry) = self.funcs {
                    let fn_decl = registry.get(fn_idx);
                    let type_err = fn_decl.params.iter().enumerate().find_map(|(i, param)| {
                        param.type_ann.as_ref().and_then(|type_ann| {
                            let arg = &self.stack[arg_start + i];
                            crate::runtime::value::check_type(arg, type_ann, &param.name).err()
                        })
                    });
                    if let Some(e) = type_err {
                        vm_err!(e);
                    }
                }

                // Build memo key.
                let memo_key = if is_memo {
                    Some((fn_idx, self.stack[arg_start..arg_start + arity].to_vec()))
                } else {
                    None
                };

                // Save caller frame.
                frames.push(CallFrame {
                    chunk_ptr,
                    ip: ip + 1,
                    base,
                    memo_key,
                });
                chunk_ptr = RawChunkPtr(callee_ptr);
                ip = 0;
                base = arg_start;
                continue;
            }};
        }

        macro_rules! binary_numeric_op {
            ($op:tt, $type_err:expr) => {{
                let len = self.stack.len();
                let ptr = self.stack.as_ptr();
                let lhs = unsafe { &*ptr.add(len - 2) };
                let rhs = unsafe { &*ptr.add(len - 1) };
                if lhs.is_number() && rhs.is_number() {
                    let r = unsafe { lhs.as_number_unchecked() $op rhs.as_number_unchecked() };
                    unsafe {
                        *self.stack.get_unchecked_mut(len - 2) = Value::number(r);
                        self.stack.set_len(len - 1);
                    }
                } else {
                    vm_err!($type_err);
                }
            }};
        }

        // Depth tracking — stored in self.trace.call_depth to avoid macro hygiene issues.
        #[cfg(feature = "vm-trace")]
        {
            self.trace.call_depth = 0;
        }

        let result = loop {
            // ── Async sleep fast-path ─────────────────────────────────────────
            // Extract the sleep duration BEFORE borrowing chunk_ref so the
            // .await runs without holding any reference into the chunk data.
            let sleep_ms: Option<u64> = {
                let tmp = unsafe { &*chunk_ptr.0 };
                if let Some(&OpCode::CallName(si, 1)) = tmp.code.get(ip) {
                    if tmp
                        .strings
                        .get(si as usize)
                        .is_some_and(|s| s.as_str() == "sleep")
                    {
                        self.stack
                            .pop()
                            .map(|v| v.as_number().unwrap_or(0.0).max(0.0) as u64)
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some(ms) = sleep_ms {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                self.stack.push(Value::null());
                ip += 1;
                continue;
            }

            // SAFETY: chunk_ptr always points to a live Chunk (see contract).
            let chunk_ref = unsafe { &*chunk_ptr.0 };
            let code = &chunk_ref.code;
            if ip >= code.len() {
                do_return!(Value::null());
            }

            // Copy the opcode — ≈ 8 bytes, no reference, no borrow on chunk_ref.
            let op = unsafe { *code.get_unchecked(ip) };

            // Per-instruction trace bookkeeping.
            #[cfg(feature = "vm-trace")]
            {
                self.trace.total_instructions += 1;
            }
            #[cfg(feature = "vm-trace")]
            println!(
                "TRACE: Executing {:?} at ip={} (stack={:?})",
                op, ip, self.stack
            );

            match op {
                OpCode::Constant(ci) => {
                    self.stack
                        .push(unsafe { chunk_ref.constants.get_unchecked(ci as usize) }.clone());
                }
                OpCode::Null => self.stack.push(Value::null()),
                OpCode::True => self.stack.push(Value::bool_(true)),
                OpCode::False => self.stack.push(Value::bool_(false)),
                OpCode::Nop => {}
                OpCode::Dup => {
                    let top = self.stack.last().unwrap().clone();
                    self.stack.push(top);
                }
                OpCode::Pop => {
                    self.stack.pop();
                }
                OpCode::GetLocal(slot) => {
                    let i = base + slot as usize;
                    self.stack
                        .push(unsafe { self.stack.get_unchecked(i) }.clone());
                }
                OpCode::SetLocal(slot) => {
                    let i = base + slot as usize;
                    let top = self.stack.last().unwrap().clone();
                    unsafe { *self.stack.get_unchecked_mut(i) = top };
                }
                OpCode::GetGlobal(si) => {
                    let name = unsafe { chunk_ref.strings.get_unchecked(si as usize) }.as_str();
                    match self.globals.get(name).cloned() {
                        Some(v) => self.stack.push(v),
                        None => vm_err!(format!("Undefined variable '{name}'")),
                    }
                }
                OpCode::DefineGlobal(si) => {
                    let name = unsafe { chunk_ref.strings.get_unchecked(si as usize) }.clone();
                    let value = self.stack.pop().unwrap();
                    self.globals.insert(name, value);
                }
                OpCode::SetGlobal(si) => {
                    let name = unsafe { chunk_ref.strings.get_unchecked(si as usize) };
                    if !self.globals.contains_key(name.as_str()) {
                        vm_err!(format!("Undefined variable '{}' in assignment", name));
                    }
                    let value = self.stack.last().unwrap().clone();
                    self.globals.insert(name.clone(), value);
                }
                OpCode::PathParamOrNull(si) => {
                    let name = unsafe { chunk_ref.strings.get_unchecked(si as usize) };
                    let value = if let Some(injected) = self.injected_bindings.remove(name.as_str())
                    {
                        injected
                    } else {
                        Value::null()
                    };
                    self.stack.push(value);
                }
                OpCode::MakeList(len) => {
                    let start = self.stack.len() - len as usize;
                    let items: Vec<Value> = self.stack.drain(start..).collect();
                    self.stack.push(Value::list(items));
                }
                OpCode::MakeMap(ki) => {
                    let keys = unsafe { chunk_ref.map_key_sets.get_unchecked(ki as usize) };
                    let start = self.stack.len() - keys.len();
                    let vals: Vec<Value> = self.stack.drain(start..).collect();
                    let mut entries = HashMap::with_capacity(keys.len());
                    for (k, v) in keys.iter().zip(vals) {
                        entries.insert(Arc::<str>::from(k.as_str()), v);
                    }
                    self.stack.push(Value::map(entries));
                }
                OpCode::MakeStruct(name_idx, ki) => {
                    let type_name =
                        unsafe { chunk_ref.strings.get_unchecked(name_idx as usize) }.clone();
                    let field_names = unsafe { chunk_ref.map_key_sets.get_unchecked(ki as usize) };
                    let start = self.stack.len() - field_names.len();
                    let vals: Vec<Value> = self.stack.drain(start..).collect();
                    let mut fields = HashMap::with_capacity(field_names.len());
                    for (k, v) in field_names.iter().zip(vals) {
                        fields.insert(Arc::<str>::from(k.as_str()), v);
                    }
                    // Validate against struct definition if registry is available.
                    if let Some(ref registry) = self.funcs {
                        let validation_err = match registry.get_struct_fields(&type_name) {
                            Some(def_fields) => def_fields
                                .iter()
                                .find(|req| !fields.contains_key(req.as_str()))
                                .map(|req| {
                                    format!(
                                        "Missing field '{}' in struct '{}' initialization",
                                        req, type_name
                                    )
                                }),
                            None => Some(format!("Unknown struct '{}'", type_name)),
                        };
                        if let Some(msg) = validation_err {
                            vm_err!(msg);
                        }
                    }
                    let inst = StructInstance {
                        type_name,
                        fields: std::sync::Mutex::new(fields),
                    };
                    self.stack.push(Value::struct_instance(inst));
                }
                OpCode::MakeLambda(ci, n_upvalues) => {
                    let closure_arc =
                        unsafe { chunk_ref.closures.get_unchecked(ci as usize).clone() };
                    let n = n_upvalues as usize;
                    let start = self.stack.len().saturating_sub(n);
                    let upvalues: Vec<Value> = self.stack.drain(start..).collect();
                    self.stack.push(Value::vm_closure(closure_arc, upvalues));
                }
                OpCode::CallVal(arity) => {
                    // Stack (top→bottom): closure | arg_{n-1} | ... | arg_0
                    let closure_val = self.stack.pop().unwrap();
                    let arity = arity as usize;
                    let arg_start = self.stack.len() - arity;

                    if let Some(closure) = closure_val.as_vm_closure() {
                        // Raw pointer is safe: the chunk lives in the enclosing fn's
                        // Chunk::closures vec, which is kept alive by fn_cache.
                        let closure_chunk_ptr: *const Chunk = &*closure.chunk as *const Chunk;
                        let n_upvalues = closure.upvalues.len();

                        // Splice captured values right after args.
                        // Slot layout: [arg0..arg_{n-1}, upval0..upval_{m-1}, padding..]
                        for uv in &closure.upvalues {
                            self.stack.push(uv.clone());
                        }

                        // Pad remaining slots.
                        let total_locals = unsafe { (*closure_chunk_ptr).local_count };
                        for _ in (arity + n_upvalues)..total_locals {
                            self.stack.push(Value::null());
                        }

                        frames.push(CallFrame {
                            chunk_ptr,
                            ip: ip + 1,
                            base,
                            memo_key: None,
                        });
                        chunk_ptr = RawChunkPtr(closure_chunk_ptr);
                        ip = 0;
                        base = arg_start;
                        continue;
                    } else {
                        vm_err!(format!(
                            "CallVal: expected a closure but got {}",
                            closure_val.type_name()
                        ));
                    }
                }
                OpCode::Member(si) => {
                    let name = unsafe { chunk_ref.strings.get_unchecked(si as usize) }.as_str();
                    let obj = self.stack.pop().unwrap();
                    if let Some(m) = obj.as_map() {
                        self.stack
                            .push(m.get(name).cloned().unwrap_or(Value::null()));
                    } else if let Some(inst) = obj.as_struct_instance() {
                        let v = inst
                            .fields
                            .lock()
                            .unwrap()
                            .get(name)
                            .cloned()
                            .unwrap_or(Value::null());
                        self.stack.push(v);
                    } else if let Some(res) = obj.as_resource() {
                        let v = res
                            .fields
                            .lock()
                            .unwrap()
                            .get(name)
                            .cloned()
                            .unwrap_or(Value::null());
                        self.stack.push(v);
                    } else if let Some(s) = obj.as_str_val() {
                        let span = chunk_ref.spans.get(ip).copied().flatten();
                        self.execute_str_member(name, s, span)?;
                    } else {
                        vm_err!(format!(
                            "Member access .{name} is only supported on maps, structs, and strings"
                        ));
                    }
                }
                OpCode::OptMember(si) => {
                    let name = unsafe { chunk_ref.strings.get_unchecked(si as usize) }.as_str();
                    let obj = self.stack.pop().unwrap();
                    if obj.is_null() {
                        self.stack.push(Value::null());
                    } else if let Some(m) = obj.as_map() {
                        self.stack
                            .push(m.get(name).cloned().unwrap_or(Value::null()));
                    } else if let Some(inst) = obj.as_struct_instance() {
                        let v = inst
                            .fields
                            .lock()
                            .unwrap()
                            .get(name)
                            .cloned()
                            .unwrap_or(Value::null());
                        self.stack.push(v);
                    } else {
                        vm_err!(format!(
                            "Optional member access ?.{name} is only supported on maps, structs, and null"
                        ));
                    }
                }
                OpCode::Index => {
                    let idx_val = self.stack.pop().unwrap();
                    let base_val = self.stack.pop().unwrap();
                    if let (Some(list), Some(n)) = (base_val.as_list(), idx_val.as_number()) {
                        let i = n as usize;
                        if i < list.len() {
                            self.stack.push(list[i].clone());
                        } else {
                            self.stack.push(Value::null());
                        }
                    } else {
                        vm_err!("Invalid index operation");
                    }
                }
                OpCode::Len => {
                    let val = self.stack.pop().unwrap();
                    if let Some(list) = val.as_list() {
                        self.stack.push(Value::number(list.len() as f64));
                    } else if let Some(s) = val.as_str_val() {
                        self.stack.push(Value::number(s.chars().count() as f64));
                    } else {
                        vm_err!("len expects list or string");
                    }
                }
                OpCode::ToString => {
                    let value = self.stack.pop().unwrap();
                    self.stack.push(Value::str(value.stringify()));
                }
                // ── Arithmetic (inlined, unsafe stack access) ───────
                OpCode::Add => {
                    let len = self.stack.len();
                    let ptr = self.stack.as_ptr();
                    let lhs = unsafe { &*ptr.add(len - 2) };
                    let rhs = unsafe { &*ptr.add(len - 1) };
                    if lhs.is_number() && rhs.is_number() {
                        let r = unsafe { lhs.as_number_unchecked() + rhs.as_number_unchecked() };
                        unsafe {
                            *self.stack.get_unchecked_mut(len - 2) = Value::number(r);
                            self.stack.set_len(len - 1);
                        }
                    } else {
                        let r = self.stack.pop().unwrap();
                        let l = self.stack.pop().unwrap();
                        if let (Some(a), Some(b)) = (l.as_str_val(), r.as_str_val()) {
                            self.stack.push(Value::str(format!("{}{}", a, b)));
                        } else {
                            vm_err!("Invalid + operands");
                        }
                    }
                }
                OpCode::Sub => binary_numeric_op!(-, "Numeric operator expects numbers"),
                OpCode::Mul => binary_numeric_op!(*, "Numeric operator expects numbers"),
                OpCode::Div => {
                    let len = self.stack.len();
                    let ptr = self.stack.as_ptr();
                    let lhs = unsafe { &*ptr.add(len - 2) };
                    let rhs = unsafe { &*ptr.add(len - 1) };
                    if lhs.is_number() && rhs.is_number() {
                        let a = unsafe { lhs.as_number_unchecked() };
                        let b = unsafe { rhs.as_number_unchecked() };
                        if b == 0.0 {
                            vm_err!("Division by zero");
                        }
                        unsafe {
                            *self.stack.get_unchecked_mut(len - 2) = Value::number(a / b);
                            self.stack.set_len(len - 1);
                        }
                    } else {
                        vm_err!("Numeric operator expects numbers");
                    }
                }
                OpCode::Mod => binary_numeric_op!(%, "Numeric operator expects numbers"),
                // ── Comparison ──────────────────────────────────────
                OpCode::Eq => {
                    let len = self.stack.len();
                    let ptr = self.stack.as_ptr();
                    let result = unsafe { eq_val(&*ptr.add(len - 2), &*ptr.add(len - 1)) };
                    unsafe {
                        *self.stack.get_unchecked_mut(len - 2) = Value::bool_(result);
                        self.stack.set_len(len - 1);
                    }
                }
                OpCode::Ne => {
                    let len = self.stack.len();
                    let ptr = self.stack.as_ptr();
                    let result = unsafe { !eq_val(&*ptr.add(len - 2), &*ptr.add(len - 1)) };
                    unsafe {
                        *self.stack.get_unchecked_mut(len - 2) = Value::bool_(result);
                        self.stack.set_len(len - 1);
                    }
                }
                OpCode::Lt => {
                    let len = self.stack.len();
                    let ptr = self.stack.as_ptr();
                    let lhs = unsafe { &*ptr.add(len - 2) };
                    let rhs = unsafe { &*ptr.add(len - 1) };
                    if lhs.is_number() && rhs.is_number() {
                        let r = unsafe { lhs.as_number_unchecked() < rhs.as_number_unchecked() };
                        unsafe {
                            *self.stack.get_unchecked_mut(len - 2) = Value::bool_(r);
                            self.stack.set_len(len - 1);
                        }
                    } else {
                        vm_err!("Comparison expects numbers");
                    }
                }
                OpCode::Lte => {
                    let len = self.stack.len();
                    let ptr = self.stack.as_ptr();
                    let lhs = unsafe { &*ptr.add(len - 2) };
                    let rhs = unsafe { &*ptr.add(len - 1) };
                    if lhs.is_number() && rhs.is_number() {
                        let r = unsafe { lhs.as_number_unchecked() <= rhs.as_number_unchecked() };
                        unsafe {
                            *self.stack.get_unchecked_mut(len - 2) = Value::bool_(r);
                            self.stack.set_len(len - 1);
                        }
                    } else {
                        vm_err!("Comparison expects numbers");
                    }
                }
                OpCode::Gt => {
                    let len = self.stack.len();
                    let ptr = self.stack.as_ptr();
                    let lhs = unsafe { &*ptr.add(len - 2) };
                    let rhs = unsafe { &*ptr.add(len - 1) };
                    if lhs.is_number() && rhs.is_number() {
                        let r = unsafe { lhs.as_number_unchecked() > rhs.as_number_unchecked() };
                        unsafe {
                            *self.stack.get_unchecked_mut(len - 2) = Value::bool_(r);
                            self.stack.set_len(len - 1);
                        }
                    } else {
                        vm_err!("Comparison expects numbers");
                    }
                }
                OpCode::Gte => {
                    let len = self.stack.len();
                    let ptr = self.stack.as_ptr();
                    let lhs = unsafe { &*ptr.add(len - 2) };
                    let rhs = unsafe { &*ptr.add(len - 1) };
                    if lhs.is_number() && rhs.is_number() {
                        let r = unsafe { lhs.as_number_unchecked() >= rhs.as_number_unchecked() };
                        unsafe {
                            *self.stack.get_unchecked_mut(len - 2) = Value::bool_(r);
                            self.stack.set_len(len - 1);
                        }
                    } else {
                        vm_err!("Comparison expects numbers");
                    }
                }
                OpCode::And => {
                    let len = self.stack.len();
                    let ptr = self.stack.as_ptr();
                    let result =
                        unsafe { truthy(&*ptr.add(len - 2)) && truthy(&*ptr.add(len - 1)) };
                    unsafe {
                        *self.stack.get_unchecked_mut(len - 2) = Value::bool_(result);
                        self.stack.set_len(len - 1);
                    }
                }
                OpCode::Or => {
                    let len = self.stack.len();
                    let ptr = self.stack.as_ptr();
                    let result =
                        unsafe { truthy(&*ptr.add(len - 2)) || truthy(&*ptr.add(len - 1)) };
                    unsafe {
                        *self.stack.get_unchecked_mut(len - 2) = Value::bool_(result);
                        self.stack.set_len(len - 1);
                    }
                }
                OpCode::Not => {
                    let len = self.stack.len();
                    let result = unsafe { !truthy(&*self.stack.as_ptr().add(len - 1)) };
                    unsafe { *self.stack.get_unchecked_mut(len - 1) = Value::bool_(result) };
                }
                OpCode::Neg => {
                    let len = self.stack.len();
                    let ptr = self.stack.as_ptr();
                    let v = unsafe { &*ptr.add(len - 1) };
                    if v.is_number() {
                        let n = unsafe { v.as_number_unchecked() };
                        unsafe { *self.stack.get_unchecked_mut(len - 1) = Value::number(-n) };
                    } else {
                        vm_err!("Unary '-' expects number");
                    }
                }
                // ── Control flow ────────────────────────────────────
                OpCode::JumpIfFalse(target) => {
                    if !truthy(self.stack.last().unwrap()) {
                        ip = target as usize;
                        continue;
                    }
                }
                OpCode::JumpIfTrue(target) => {
                    if truthy(self.stack.last().unwrap()) {
                        ip = target as usize;
                        continue;
                    }
                }
                OpCode::JumpIfNotNull(target) => {
                    if !self.stack.last().unwrap().is_null() {
                        ip = target as usize;
                        continue;
                    }
                }
                OpCode::Jump(target) => {
                    ip = target as usize;
                    continue;
                }
                // ── Function call (unlinked — string-based fallback) ─
                OpCode::CallName(si, arity) => {
                    let name = unsafe { chunk_ref.strings.get_unchecked(si as usize) }.as_str();
                    let arity = arity as usize;
                    let arg_start = self.stack.len() - arity;

                    // Trace.
                    #[cfg(feature = "vm-trace")]
                    {
                        *self
                            .trace
                            .call_name_counts
                            .entry(name.to_string())
                            .or_insert(0) += 1;
                        if let Some(ref mut f) = self.trace.log_file {
                            let _ = writeln!(f, "CALL  {} (unlinked, arity={})", name, arity);
                        }
                    }

                    let builtin_result = {
                        let args_slice = &self.stack[arg_start..];
                        call_builtin(name, args_slice)
                    };
                    if let Some(result) = builtin_result.await {
                        match result {
                            Ok(val) => {
                                self.stack.truncate(arg_start);
                                self.stack.push(val);
                                ip += 1;
                                continue;
                            }
                            Err(e) => {
                                vm_err!(e);
                            }
                        }
                    }

                    // ── VmClosure pipeline builtins ───────────────────────────────────
                    // Handles map / filter / each when the callback arg is a VM closure.
                    if arity == 2 && matches!(name, "map" | "filter" | "each") {
                        let source = self.stack[arg_start].clone();
                        let callback = self.stack[arg_start + 1].clone();
                        if let Some(closure) = callback.as_vm_closure() {
                            if let Some(guard) = source.as_list() {
                                let items: Vec<Value> = guard.clone();
                                drop(guard);
                                let closure_chunk = Arc::clone(&closure.chunk);
                                let upvalues: Vec<Value> = closure.upvalues.clone();
                                self.stack.truncate(arg_start);
                                match name {
                                    "map" => {
                                        let mut result = Vec::with_capacity(items.len());
                                        let mut call_err: Option<String> = None;
                                        for item in items.iter() {
                                            match self
                                                .call_vm_closure(
                                                    &closure_chunk,
                                                    &upvalues,
                                                    &[item.clone()],
                                                )
                                                .await
                                            {
                                                Ok(val) => result.push(val),
                                                Err(e) => {
                                                    call_err = Some(e.message.clone());
                                                    break;
                                                }
                                            }
                                        }
                                        if let Some(msg) = call_err {
                                            vm_err!(msg);
                                        }
                                        self.stack.push(Value::list(result));
                                    }
                                    "filter" => {
                                        let mut result = Vec::new();
                                        let mut call_err: Option<String> = None;
                                        for item in items.iter() {
                                            match self
                                                .call_vm_closure(
                                                    &closure_chunk,
                                                    &upvalues,
                                                    &[item.clone()],
                                                )
                                                .await
                                            {
                                                Ok(keep) => {
                                                    if truthy(&keep) {
                                                        result.push(item.clone());
                                                    }
                                                }
                                                Err(e) => {
                                                    call_err = Some(e.message.clone());
                                                    break;
                                                }
                                            }
                                        }
                                        if let Some(msg) = call_err {
                                            vm_err!(msg);
                                        }
                                        self.stack.push(Value::list(result));
                                    }
                                    "each" => {
                                        let mut call_err: Option<String> = None;
                                        for item in items.iter() {
                                            match self
                                                .call_vm_closure(
                                                    &closure_chunk,
                                                    &upvalues,
                                                    &[item.clone()],
                                                )
                                                .await
                                            {
                                                Ok(_) => {}
                                                Err(e) => {
                                                    call_err = Some(e.message.clone());
                                                    break;
                                                }
                                            }
                                        }
                                        if let Some(msg) = call_err {
                                            vm_err!(msg);
                                        }
                                        self.stack.push(Value::null());
                                    }
                                    _ => unreachable!(),
                                }
                                ip += 1;
                                continue;
                            }
                        }
                    }

                    vm_err!(format!("Undefined function '{name}'"));
                }
                // ── Function call (linked — direct index) ───────────
                OpCode::Call(fn_idx, arity) | OpCode::TailCall(fn_idx, arity) => {
                    do_call!(fn_idx, arity);
                }

                OpCode::PopCatch => {
                    catch_stack.pop();
                }
                OpCode::SetField(si) => {
                    let val = self.stack.pop().unwrap();
                    let receiver = self.stack.pop().unwrap();
                    let field = unsafe { chunk_ref.strings.get_unchecked(si as usize) }.as_str();
                    if let Some(inst) = receiver.as_struct_instance() {
                        inst.fields
                            .lock()
                            .unwrap()
                            .insert(Arc::<str>::from(field), val.clone());
                    } else if let Some(res) = receiver.as_resource() {
                        res.fields
                            .lock()
                            .unwrap()
                            .insert(Arc::<str>::from(field), val.clone());
                    } else if let Some(mut m) = receiver.as_map_mut() {
                        m.insert(Arc::<str>::from(field), val.clone());
                    } else {
                        vm_err!(format!(
                            "Field assignment .{field} is only supported on struct instances, resources, and maps"
                        ));
                    }
                    self.stack.push(val);
                }
                OpCode::SetIndex => {
                    let val = self.stack.pop().unwrap();
                    let idx_val = self.stack.pop().unwrap();
                    let receiver = self.stack.pop().unwrap();
                    if let Some(mut list) = receiver.as_list_mut() {
                        let n = match idx_val.as_number() {
                            Some(n) => n as usize,
                            None => vm_err!("List index must be a number"),
                        };
                        if n < list.len() {
                            list[n] = val.clone();
                        } else {
                            vm_err!(format!(
                                "Index {n} out of bounds for list of length {}",
                                list.len()
                            ));
                        }
                    } else if let Some(mut map) = receiver.as_map_mut() {
                        let key = match idx_val.as_str_val() {
                            Some(k) => Arc::from(k),
                            None => vm_err!("Map key must be a string"),
                        };
                        map.insert(key, val.clone());
                    } else {
                        vm_err!("Index assignment is only supported on lists and maps");
                    }
                    self.stack.push(val);
                }
                OpCode::Throw => {
                    let val = self.stack.pop().unwrap();
                    // Unlike runtime errors (which are wrapped in { code, message }),
                    // a throw propagates the raw value — mirroring exec semantics.
                    if let Some(cf) = catch_stack.pop() {
                        self.stack.truncate(cf.stack_depth);
                        self.stack.push(val);
                        ip = cf.handler_ip;
                        base = cf.base;
                        chunk_ptr = cf.chunk_ptr;
                        frames.truncate(cf.frames_depth);
                        continue;
                    }
                    let err_chunk = unsafe { &*chunk_ptr.0 };
                    let err_span = err_chunk.spans.get(ip).copied().flatten();
                    break Err(VmError::new(
                        format!("Uncaught throw: {}", val.stringify()),
                        err_span,
                    ));
                }
                OpCode::PushCatch(handler_ip) => {
                    catch_stack.push(CatchFrame {
                        handler_ip: handler_ip as usize,
                        stack_depth: self.stack.len(),
                        base,
                        chunk_ptr,
                        frames_depth: frames.len(),
                    });
                }

                OpCode::CallNative(si, arity) => {
                    let method_name =
                        unsafe { chunk_ref.strings.get_unchecked(si as usize) }.as_str();
                    let receiver = self.stack.pop().unwrap();
                    let arity = arity as usize;
                    let arg_start = self.stack.len() - arity;
                    let args_slice: Vec<Value> = self.stack.drain(arg_start..).collect();

                    match crate::runtime::value_methods::call_method(
                        &receiver,
                        method_name,
                        &args_slice,
                    ) {
                        Ok(val) => self.stack.push(val),
                        Err(e) => vm_err!(e),
                    }
                }
                // ── Return ──────────────────────────────────────────
                OpCode::Return => {
                    let result = self.stack.pop().unwrap();
                    do_return!(result);
                }

                // ═══════════════════════════════════════════════════
                // Superinstructions — fused sequences that halve
                // dispatch count on hot arithmetic/branch patterns.
                // ═══════════════════════════════════════════════════
                OpCode::GetLocalConstantLte(slot, ci) => {
                    let local = unsafe { self.stack.get_unchecked(base + slot as usize) };
                    let constant = unsafe { chunk_ref.constants.get_unchecked(ci as usize) };
                    if local.is_number() && constant.is_number() {
                        let r = unsafe {
                            local.as_number_unchecked() <= constant.as_number_unchecked()
                        };
                        self.stack.push(Value::bool_(r));
                    } else {
                        vm_err!("Comparison expects numbers");
                    }
                }
                OpCode::GetLocalConstantLt(slot, ci) => {
                    let local = unsafe { self.stack.get_unchecked(base + slot as usize) };
                    let constant = unsafe { chunk_ref.constants.get_unchecked(ci as usize) };
                    if local.is_number() && constant.is_number() {
                        let r =
                            unsafe { local.as_number_unchecked() < constant.as_number_unchecked() };
                        self.stack.push(Value::bool_(r));
                    } else {
                        vm_err!("Comparison expects numbers");
                    }
                }
                OpCode::GetLocalConstantSub(slot, ci) => {
                    let local = unsafe { self.stack.get_unchecked(base + slot as usize) };
                    let constant = unsafe { chunk_ref.constants.get_unchecked(ci as usize) };
                    if local.is_number() && constant.is_number() {
                        let r =
                            unsafe { local.as_number_unchecked() - constant.as_number_unchecked() };
                        self.stack.push(Value::number(r));
                    } else {
                        vm_err!("Numeric operator expects numbers");
                    }
                }
                OpCode::GetLocalConstantAdd(slot, ci) => {
                    let local = unsafe { self.stack.get_unchecked(base + slot as usize) };
                    let constant = unsafe { chunk_ref.constants.get_unchecked(ci as usize) };
                    if local.is_number() && constant.is_number() {
                        let r =
                            unsafe { local.as_number_unchecked() + constant.as_number_unchecked() };
                        self.stack.push(Value::number(r));
                    } else if let (Some(a), Some(b)) = (local.as_str_val(), constant.as_str_val()) {
                        self.stack.push(Value::str(format!("{}{}", a, b)));
                    } else {
                        vm_err!("Invalid + operands");
                    }
                }
                OpCode::JumpIfFalsePop(target) => {
                    let val = self.stack.pop().unwrap();
                    if !truthy(&val) {
                        ip = target as usize;
                        continue;
                    }
                }
                OpCode::ReturnLocal(slot) => {
                    let result = unsafe { self.stack.get_unchecked(base + slot as usize) }.clone();
                    do_return!(result);
                }
                OpCode::ReturnConstant(ci) => {
                    let result = unsafe { chunk_ref.constants.get_unchecked(ci as usize) }.clone();
                    do_return!(result);
                }
            }

            ip += 1;
        };

        // ---- Print trace summary after execution ----
        #[cfg(feature = "vm-trace")]
        self.print_trace_summary();

        result
    }

    /// Execute a [`VmClosure`] with the given arguments.
    ///
    /// Saves and restores the outer stack so the caller's stack frame is preserved.
    /// `upvalues` are spliced after `args` to match the slot layout produced by
    /// [`OpCode::CallVal`].
    ///
    /// Returns a boxed future to allow indirect recursion with `run`.
    fn call_vm_closure<'a>(
        &'a mut self,
        chunk: &'a Arc<super::chunk::Chunk>,
        upvalues: &'a [Value],
        args: &'a [Value],
    ) -> futures::future::LocalBoxFuture<'a, Result<Value, VmError>> {
        Box::pin(async move {
            let outer_stack = std::mem::take(&mut self.stack);
            let n_args = args.len();
            let n_upvals = upvalues.len();
            let local_count = chunk.local_count;

            for a in args {
                self.stack.push(a.clone());
            }
            for uv in upvalues {
                self.stack.push(uv.clone());
            }
            for _ in (n_args + n_upvals)..local_count {
                self.stack.push(Value::null());
            }

            // Pass `total` as arg_count so run() sets base = 0 and adds no extra padding.
            let total = self.stack.len();
            let result = self.run(Arc::clone(chunk), total).await;

            self.stack = outer_stack;
            result
        })
    }

    fn execute_str_member(
        &mut self,
        member: &str,
        s: &str,
        span: Option<Span>,
    ) -> Result<(), VmError> {
        match member {
            "len" => {
                let len = s.chars().count() as f64;
                self.stack.push(Value::number(len));
                Ok(())
            }
            _ => Err(VmError::new(format!("Undefined member '{}'", member), span)),
        }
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
    a == b
}

#[inline(always)]
fn truthy(v: &Value) -> bool {
    if v.is_null() {
        return false;
    }
    v.as_bool().unwrap_or(true)
}
