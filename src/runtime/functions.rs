use std::{collections::HashMap, sync::Arc};

use crate::compiler::ast::{EventHandler, FnDecl, Param, Program, TypeAnnotation};

/// Indexed function registry: O(1) lookup by either name (→ index) or index (→ FnDecl).
#[derive(Debug, Clone)]
pub struct FunctionRegistry {
    pub funcs: Vec<Arc<FnDecl>>,
    by_name: HashMap<String, usize>,
    /// struct_name → list of field names
    pub struct_defs: HashMap<String, Vec<String>>,
    /// (type_name, method_name) → fn index in `funcs`
    method_by_key: HashMap<(String, String), usize>,
    /// event_name → list of handlers
    pub event_handlers: HashMap<String, Vec<EventHandler>>,
    /// event_name → list of field names (for validation)
    pub event_fields: HashMap<String, Vec<String>>,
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

    /// Look up struct field names by struct name.
    pub fn get_struct_fields(&self, name: &str) -> Option<&Vec<String>> {
        self.struct_defs.get(name)
    }

    /// Look up a method by (struct type, method name) → fn index.
    pub fn get_method(&self, type_name: &str, method_name: &str) -> Option<usize> {
        self.method_by_key
            .get(&(type_name.to_string(), method_name.to_string()))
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
}

pub fn build_registry(program: &Program) -> Arc<FunctionRegistry> {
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
    let mut method_by_key = HashMap::new();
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
        method_by_key.insert((m.receiver_type.clone(), m.name.clone()), idx);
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

    Arc::new(FunctionRegistry {
        funcs,
        by_name,
        struct_defs,
        method_by_key,
        event_handlers,
        event_fields,
    })
}
 
