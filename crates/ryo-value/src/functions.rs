use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use ryo_compiler::ast::{EventHandler, FnDecl, Param, Program, StoreDecl, TypeAnnotation};

/// Indexed function registry: O(1) lookup by either name (→ index) or index (→ FnDecl).
#[derive(Debug, Clone)]
pub struct FunctionRegistry {
    pub funcs: Vec<Arc<FnDecl>>,
    by_name: HashMap<String, usize>,
    /// struct_name → list of field names
    pub struct_defs: HashMap<String, Vec<String>>,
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

    /// Look up struct field names by struct name.
    pub fn get_struct_fields(&self, name: &str) -> Option<&Vec<String>> {
        self.struct_defs.get(name)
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
    let mut funcs = Vec::with_capacity(program.functions.len() + program.methods.len());
    let mut by_name = HashMap::with_capacity(program.functions.len());

    for (i, f) in program.functions.iter().enumerate() {
        by_name.insert(f.name.clone(), i);
        funcs.push(Arc::new(f.clone()));
    }

    // Struct definitions
    let mut struct_defs = HashMap::new();
    for s in &program.structs {
        struct_defs.insert(
            s.name.clone(),
            s.fields.iter().map(|f| f.name.clone()).collect(),
        );
    }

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

    Arc::new(FunctionRegistry {
        funcs,
        by_name,
        struct_defs,
        method_by_type,
        event_handlers,
        event_fields,
        interface_methods,
        struct_interfaces,
        store_defs,
        blocking,
    })
}
