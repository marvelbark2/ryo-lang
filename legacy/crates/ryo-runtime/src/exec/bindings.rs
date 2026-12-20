use ryo_compiler::ast::StateVar;
use ryo_value::control::RuntimeControl;
use ryo_value::value::{ModuleDef, Value};
use std::collections::HashMap;
use std::sync::Arc;

use super::{Executor, PendingCookie};

impl Executor {
    pub fn define_path_param(&mut self, name: &str, value: &str) {
        self.injected_bindings
            .insert(name.to_string(), Value::str(value));
    }

    pub fn define_query_param(&mut self, name: &str, value: &str) {
        self.injected_bindings
            .insert(name.to_string(), Value::str(value));
    }

    pub fn define_body(&mut self, value: Value) {
        self.env.define("body".to_string(), value);
    }

    pub fn define_headers(&mut self, value: Value) {
        self.injected_bindings.insert("headers".to_string(), value);
    }

    pub fn define_cookies(&mut self, value: Value) {
        self.injected_bindings.insert("cookies".to_string(), value);
    }

    /// Inject an arbitrary named binding. When the executor encounters a
    /// parser-injected `let <name> = null` placeholder, it will use this
    /// value instead of evaluating the null init expression.
    pub fn inject_binding(&mut self, name: &str, value: Value) {
        self.injected_bindings.insert(name.to_string(), value);
    }

    pub fn take_response_headers(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.pending_response_headers)
    }

    pub fn take_response_cookies(&mut self) -> Vec<PendingCookie> {
        std::mem::take(&mut self.pending_response_cookies)
    }

    /// Inject pre-evaluated server state variables into the executor's environment.
    pub fn inject_state(&mut self, state: &HashMap<String, Value>) {
        let mut state_map = HashMap::new();
        for (name, value) in state {
            self.env.define(name.clone(), value.clone());
            state_map.insert(Arc::<str>::from(name.as_str()), value.clone());
        }
        self.env.define("state".to_string(), Value::map(state_map));
    }

    /// Fast version of inject_state: uses a pre-built state map Value
    /// to avoid re-constructing the HashMap/RyoMap on every request.
    pub fn inject_state_fast(
        &mut self,
        state: &HashMap<String, Value>,
        prebuilt_state_val: &Value,
    ) {
        for (name, value) in state {
            self.env.define(name.clone(), value.clone());
        }
        self.env
            .define("state".to_string(), prebuilt_state_val.clone());
    }

    /// Evaluate server state init expressions and return the resulting name→value map.
    pub async fn evaluate_state(
        &mut self,
        vars: &[StateVar],
    ) -> Result<HashMap<String, Value>, String> {
        let mut state = HashMap::new();
        for sv in vars {
            let val_err = self.eval_expr(&sv.init).await;
            let val = val_err.map_err(|e| match e {
                RuntimeControl::Error(msg) => msg,
                other => format!("State init error: {:?}", other),
            })?;
            self.env.define(sv.name.clone(), val.clone());
            state.insert(sv.name.clone(), val);
        }
        Ok(state)
    }

    /// Evaluate a single expression (publicly accessible for server startup, e.g. ORM DB URL).
    pub async fn eval_one_expr(&mut self, expr: &ryo_compiler::ast::Expr) -> Result<Value, String> {
        self.eval_expr(expr).await.map_err(|e| match e {
            RuntimeControl::Error(msg) => msg,
            other => format!("Eval error: {:?}", other),
        })
    }

    pub fn define_param(
        &mut self,
        name: &str,
        method: &str,
        path: &str,
        query: HashMap<String, String>,
        body: Value,
    ) {
        let mut req = HashMap::new();
        req.insert(Arc::<str>::from("method"), Value::str(method));
        req.insert(Arc::<str>::from("path"), Value::str(path));

        let mut qmap = HashMap::new();
        for (k, v) in query {
            qmap.insert(Arc::<str>::from(k.as_str()), Value::str(v));
        }
        req.insert(Arc::<str>::from("query"), Value::map(qmap));
        req.insert(Arc::<str>::from("body"), body);

        self.env.define(name.to_string(), Value::map(req));
    }

    /// Initialize module bindings from `import math from "std/math"`.
    /// Creates a `Value::Module` for each module binding and defines it in the env.
    pub fn define_module_bindings(&mut self, bindings: &[(String, Vec<String>)]) {
        for (alias, fn_names) in bindings {
            let mut members = HashMap::new();
            for fn_name in fn_names {
                if let Some(idx) = self.funcs.get_index(fn_name) {
                    members.insert(fn_name.clone(), idx);
                }
            }
            let module = Value::module(ModuleDef {
                name: alias.clone(),
                members,
            });
            self.env.define(alias.clone(), module);
        }
    }
}
