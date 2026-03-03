use std::{collections::HashMap, sync::Arc};

use crate::compiler::ast::{FnDecl, Program};

/// Indexed function registry: O(1) lookup by either name (→ index) or index (→ FnDecl).
#[derive(Debug, Clone)]
pub struct FunctionRegistry {
    pub funcs: Vec<Arc<FnDecl>>,
    by_name: HashMap<String, usize>,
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
}

pub fn build_registry(program: &Program) -> Arc<FunctionRegistry> {
    let mut funcs = Vec::with_capacity(program.functions.len());
    let mut by_name = HashMap::with_capacity(program.functions.len());
    for (i, f) in program.functions.iter().enumerate() {
        by_name.insert(f.name.clone(), i);
        funcs.push(Arc::new(f.clone()));
    }
    Arc::new(FunctionRegistry { funcs, by_name })
}
