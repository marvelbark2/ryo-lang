use rustc_hash::FxHashMap;

use crate::value::Value;

#[derive(Debug, Clone)]
pub struct Env {
    scopes: Vec<FxHashMap<String, Value>>,
    /// Pool of cleared-but-capacity-preserved scope HashMaps for reuse.
    scope_pool: Vec<FxHashMap<String, Value>>,
}

impl Default for Env {
    fn default() -> Self {
        Self::new()
    }
}

impl Env {
    pub fn new() -> Self {
        Self {
            scopes: vec![FxHashMap::default()],
            scope_pool: Vec::new(),
        }
    }

    pub fn begin_scope(&mut self) {
        // Reuse a pooled allocation if available, otherwise allocate fresh.
        let scope = self.scope_pool.pop().unwrap_or_default();
        self.scopes.push(scope);
    }

    pub fn end_scope(&mut self) {
        if let Some(mut scope) = self.scopes.pop() {
            scope.clear();
            self.scope_pool.push(scope);
        }
    }

    pub fn define(&mut self, name: String, val: Value) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name, val);
        }
    }

    pub fn assign(&mut self, name: &str, val: Value) -> bool {
        for scope in self.scopes.iter_mut().rev() {
            if let Some(slot) = scope.get_mut(name) {
                *slot = val;
                return true;
            }
        }
        false
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        for scope in self.scopes.iter().rev() {
            if let Some(v) = scope.get(name) {
                return Some(v);
            }
        }
        None
    }

    /// Reset for reuse: keep the outermost scope's allocated HashMap but clear it.
    pub fn reset(&mut self) {
        // Return all inner scopes to the pool
        while self.scopes.len() > 1 {
            if let Some(mut s) = self.scopes.pop() {
                s.clear();
                self.scope_pool.push(s);
            }
        }
        // Clear the root scope but keep its allocated capacity
        if let Some(root) = self.scopes.first_mut() {
            root.clear();
        } else {
            self.scopes.push(FxHashMap::default());
        }
    }
}
