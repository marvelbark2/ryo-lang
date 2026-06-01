use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use ryo_compiler::ast::{
    Block, EventHandler, FnDecl, Param, Program, Stmt, StoreDecl, TypeAnnotation,
};

use crate::value::StructLayout;

/// Indexed function registry: O(1) lookup by either name (→ index) or index (→ FnDecl).
#[derive(Debug, Clone)]
pub struct FunctionRegistry {
    pub funcs: Vec<Arc<FnDecl>>,
    by_name: HashMap<String, usize>,
    /// struct_name → list of field names
    pub struct_defs: HashMap<String, Vec<String>>,
    /// struct_name → shared slot layout (interned once; powers slot-indexed instances)
    pub struct_layouts: HashMap<String, Arc<StructLayout>>,
    /// type_name -> (method_name -> fn index in `funcs`)
    method_by_type: HashMap<String, HashMap<String, usize>>,
    /// event_name → list of handlers
    pub event_handlers: HashMap<String, Vec<EventHandler>>,
    /// event_name → list of field names (for validation)
    pub event_fields: HashMap<String, Vec<String>>,
    /// interface_name → set of required (abstract) method names
    pub interface_methods: HashMap<String, HashSet<String>>,
    /// struct_name → set of interface names it implements
    pub struct_interfaces: HashMap<String, HashSet<String>>,
    /// store_name → store AST declaration
    pub store_defs: HashMap<String, Arc<StoreDecl>>,
    /// fn indices that may block the event loop (recursive / I/O / heavy loops).
    pub blocking: HashSet<usize>,
    /// fn indices that must not be entered through the JIT fast path.
    pub jit_blocked: HashSet<usize>,
    /// `true` if any function in the registry is memoized — gates memo_cache alloc.
    pub has_memo_fns: bool,
    fn_return_types: Vec<Option<TypeAnnotation>>,
    /// Per-function: `true` if the function has any typed parameter annotations.
    /// Used to skip the type-check loop for common untyped functions.
    typed_params: Vec<bool>,
    /// Per-function: `true` if the function body contains any `defer` statement.
    /// When false, the executor skips defer_stack push/pop entirely.
    has_defer: Vec<bool>,
    /// Pre-computed: `true` if the function can be called via try_execute_user_fn_sync
    /// (i.e., !is_memo && !has_defer && !has_typed_params). Checked as a single lookup.
    sync_eligible: Vec<bool>,
    /// Pre-computed slot counts: `(local_count as usize).max(params.len())` per function.
    pub fn_slot_counts: Vec<u16>,
    /// Pre-computed param counts: `params.len()` per function.
    pub fn_param_counts: Vec<u16>,
    /// Pre-computed body pointers: `*const Block` stored as `usize` per function.
    /// SAFETY: Valid as long as `FunctionRegistry` (and thus `Arc<FnDecl>`) is live.
    pub fn_body_ptrs: Vec<usize>,
}

impl FunctionRegistry {
    pub fn get_index(&self, name: &str) -> Option<usize> {
        self.by_name.get(name).copied()
    }

    pub fn get(&self, idx: usize) -> &FnDecl {
        &self.funcs[idx]
    }

    /// Returns `true` if the function at `idx` was declared with `memo`.
    pub fn is_memo(&self, idx: usize) -> bool {
        self.funcs[idx].memo
    }

    /// Returns `true` if the function at `idx` may block the event loop.
    pub fn is_blocking(&self, idx: usize) -> bool {
        self.blocking.contains(&idx)
    }

    /// Returns `true` if the function at `idx` must skip the JIT fast path.
    pub fn is_jit_blocked(&self, idx: usize) -> bool {
        self.jit_blocked.contains(&idx)
    }

    /// Look up struct field names by struct name.
    pub fn get_struct_fields(&self, name: &str) -> Option<&Vec<String>> {
        self.struct_defs.get(name)
    }

    /// The shared slot layout for a struct type, for building slot-indexed instances.
    pub fn get_struct_layout(&self, name: &str) -> Option<&Arc<StructLayout>> {
        self.struct_layouts.get(name)
    }

    /// Look up a method by (struct type, method name) → fn index.
    pub fn get_method(&self, type_name: &str, method_name: &str) -> Option<usize> {
        self.method_by_type
            .get(type_name)
            .and_then(|methods| methods.get(method_name))
            .copied()
    }

    /// Look up event handlers by event name.
    pub fn get_event_handlers(&self, event_name: &str) -> Option<&Vec<EventHandler>> {
        self.event_handlers.get(event_name)
    }

    /// Look up event field names by event name (for validation).
    pub fn get_event_fields(&self, event_name: &str) -> Option<&Vec<String>> {
        self.event_fields.get(event_name)
    }

    /// Return `true` if `name` is a known interface.
    pub fn is_interface(&self, name: &str) -> bool {
        self.interface_methods.contains_key(name)
    }

    /// Returns `true` if the function at `idx` has any typed parameter annotations.
    pub fn has_typed_params(&self, idx: usize) -> bool {
        self.typed_params.get(idx).copied().unwrap_or(false)
    }

    pub fn fn_return_type(&self, idx: usize) -> Option<&TypeAnnotation> {
        self.fn_return_types.get(idx).and_then(|rt| rt.as_ref())
    }

    /// Returns `true` if the function at `idx` contains any `defer` statement.
    #[inline(always)]
    pub fn has_defer(&self, idx: usize) -> bool {
        self.has_defer.get(idx).copied().unwrap_or(true)
    }

    /// Returns `true` if the function can be called via `try_execute_user_fn_sync`:
    /// not memoized, no defer, no typed params. Replaces three separate checks.
    #[inline(always)]
    pub fn is_sync_eligible(&self, idx: usize) -> bool {
        self.sync_eligible.get(idx).copied().unwrap_or(false)
    }

    /// Return `true` if `struct_type` implements the given interface.
    pub fn struct_implements(&self, struct_type: &str, iface_name: &str) -> bool {
        self.struct_interfaces
            .get(struct_type)
            .map(|set| set.contains(iface_name))
            .unwrap_or(false)
    }
}

pub fn build_registry(
    program: &Program,
    blocking_fn_names: &HashSet<String>,
) -> Arc<FunctionRegistry> {
    build_registry_with_jit_blocked(program, blocking_fn_names, blocking_fn_names)
}

pub fn build_registry_with_jit_blocked(
    program: &Program,
    blocking_fn_names: &HashSet<String>,
    jit_blocked_fn_names: &HashSet<String>,
) -> Arc<FunctionRegistry> {
    let mut funcs = Vec::with_capacity(program.functions.len() + program.methods.len());
    let mut by_name = HashMap::with_capacity(program.functions.len());

    for (i, f) in program.functions.iter().enumerate() {
        by_name.insert(f.name.clone(), i);
        funcs.push(Arc::new(f.clone()));
    }

    // Struct definitions
    let mut struct_defs: HashMap<String, Vec<String>> = HashMap::new();
    for s in &program.structs {
        struct_defs.insert(
            s.name.clone(),
            s.fields.iter().map(|f| f.name.clone()).collect(),
        );
    }

    // Slot layouts (#3): one shared StructLayout per type, reused by every
    // instance so per-instance storage carries only values.
    let struct_layouts: HashMap<String, Arc<StructLayout>> = struct_defs
        .iter()
        .map(|(name, fields)| {
            let layout = StructLayout::new(
                Arc::from(name.as_str()),
                fields.iter().map(|f| Arc::from(f.as_str())),
            );
            (name.clone(), layout)
        })
        .collect();

    // Methods → desugared into FnDecls with mangled names
    let mut method_by_type: HashMap<String, HashMap<String, usize>> = HashMap::new();
    for m in &program.methods {
        let idx = funcs.len();
        let mangled = format!("{}::{}", m.receiver_type, m.name);

        // Build param list: receiver first, then method params
        let mut params = vec![Param {
            name: m.receiver_name.clone(),
            type_ann: Some(TypeAnnotation::Struct(m.receiver_type.clone())),
        }];
        params.extend(m.params.iter().cloned());

        let fn_decl = FnDecl {
            span: m.span,
            name: mangled.clone(),
            params,
            return_type: None,
            has_defer: ryo_compiler::ast::block_has_defer(&m.body),
            body: m.body.clone(),
            local_count: m.local_count,
            memo: false,
        };

        by_name.insert(mangled, idx);
        funcs.push(Arc::new(fn_decl));
        method_by_type
            .entry(m.receiver_type.clone())
            .or_default()
            .insert(m.name.clone(), idx);
    }

    // Event declarations → handlers + field lists
    let mut event_handlers = HashMap::new();
    let mut event_fields = HashMap::new();
    for ev in &program.events {
        event_handlers.insert(ev.name.clone(), ev.handlers.clone());
        event_fields.insert(
            ev.name.clone(),
            ev.fields.iter().map(|f| f.name.clone()).collect(),
        );
    }

    // Interface declarations
    let mut interface_methods: HashMap<String, HashSet<String>> = HashMap::new();
    for iface in &program.interfaces {
        let required: HashSet<String> = iface
            .methods
            .iter()
            .filter(|m| m.default_body.is_none())
            .map(|m| m.name.clone())
            .collect();
        interface_methods.insert(iface.name.clone(), required);
    }

    // Struct → interfaces mapping
    let mut struct_interfaces: HashMap<String, HashSet<String>> = HashMap::new();
    for s in &program.structs {
        if !s.implements.is_empty() {
            struct_interfaces.insert(s.name.clone(), s.implements.iter().cloned().collect());
        }
    }

    // Store declarations
    let mut store_defs = HashMap::new();
    for s in &program.stores {
        store_defs.insert(s.name.clone(), Arc::new(s.clone()));
    }

    // Translate blocking function names → indices using the just-built by_name map.
    let blocking: HashSet<usize> = blocking_fn_names
        .iter()
        .filter_map(|name| by_name.get(name).copied())
        .collect();

    let jit_blocked: HashSet<usize> = jit_blocked_fn_names
        .iter()
        .filter_map(|name| by_name.get(name).copied())
        .collect();

    let has_memo_fns = funcs.iter().any(|f| f.memo);

    let fn_return_types: Vec<Option<TypeAnnotation>> =
        funcs.iter().map(|f| f.return_type.clone()).collect();

    let typed_params: Vec<bool> = funcs
        .iter()
        .map(|f| f.params.iter().any(|p| p.type_ann.is_some()))
        .collect();

    let has_defer: Vec<bool> = funcs.iter().map(|f| f.has_defer).collect();

    let sync_eligible: Vec<bool> = funcs
        .iter()
        .zip(typed_params.iter())
        .zip(has_defer.iter())
        .map(|((f, &tp), &hd)| !f.memo && !hd && !tp)
        .collect();

    let fn_slot_counts: Vec<u16> = funcs
        .iter()
        .map(|f| (f.local_count as usize).max(f.params.len()) as u16)
        .collect();

    let fn_param_counts: Vec<u16> = funcs.iter().map(|f| f.params.len() as u16).collect();

    // SAFETY: funcs are Arc-pinned; Block data lives as long as the Arc does.
    let fn_body_ptrs: Vec<usize> = funcs
        .iter()
        .map(|f| &f.body as *const Block as usize)
        .collect();

    Arc::new(FunctionRegistry {
        funcs,
        by_name,
        struct_defs,
        struct_layouts,
        method_by_type,
        event_handlers,
        event_fields,
        interface_methods,
        struct_interfaces,
        store_defs,
        blocking,
        jit_blocked,
        has_memo_fns,
        fn_return_types,
        typed_params,
        has_defer,
        sync_eligible,
        fn_slot_counts,
        fn_param_counts,
        fn_body_ptrs,
    })
}

/// Recursively checks if a block contains any `defer` statement.
pub fn block_has_defer(block: &Block) -> bool {
    block.stmts.iter().any(stmt_has_defer)
}

fn stmt_has_defer(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Defer { .. } => true,
        Stmt::If { then_, else_, .. } => {
            block_has_defer(then_) || else_.as_ref().is_some_and(block_has_defer)
        }
        Stmt::While { body, .. } => block_has_defer(body),
        Stmt::ForIn { body, .. } => block_has_defer(body),
        Stmt::Loop { body, .. } => block_has_defer(body),
        Stmt::Block(b) => block_has_defer(b),
        _ => false,
    }
}
