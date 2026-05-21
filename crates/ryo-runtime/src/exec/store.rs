use std::collections::HashMap;
use std::sync::Arc;

use ryo_compiler::ast::StoreDecl;
use ryo_value::value::{StoreHandle, StoreInner, Value};

use super::{CallFrame, Executor, RuntimeControl, deep_copy_value};

impl Executor {
    /// Instantiate a store: evaluate state var init expressions, build StoreHandle.
    pub(super) async fn instantiate_store(
        &mut self,
        decl: &Arc<StoreDecl>,
    ) -> Result<Value, RuntimeControl> {
        let mut state = HashMap::new();
        for sv in &decl.state_vars {
            let val = self.eval_expr(&sv.init).await?;
            state.insert(sv.name.clone(), val);
        }

        let handle = StoreHandle {
            inner: Arc::new(StoreInner {
                name: decl.name.clone(),
                op_lock: tokio::sync::RwLock::new(()),
                state: std::sync::Mutex::new(state),
                decl: Arc::clone(decl),
            }),
        };

        Ok(Value::store(handle))
    }

    /// Execute a store query or action method.
    /// Locks the store's Mutex, binds state vars + params, executes the body,
    /// writes back state vars if action, returns result.
    pub(super) async fn dispatch_store_method(
        &mut self,
        store: &StoreHandle,
        method_name: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        let decl = &store.inner.decl;

        let (method, is_action) = {
            if let Some(q) = decl.queries.iter().find(|q| q.name == method_name) {
                (q, false)
            } else if let Some(a) = decl.actions.iter().find(|a| a.name == method_name) {
                (a, true)
            } else {
                return Err(RuntimeControl::Error(format!(
                    "'{}' has no method '{}'",
                    store.inner.name, method_name
                )));
            }
        };

        let _read_guard;
        let _write_guard;
        if is_action {
            _write_guard = Some(store.inner.op_lock.write().await);
            _read_guard = None;
        } else {
            _read_guard = Some(store.inner.op_lock.read().await);
            _write_guard = None;
        }

        let was_arena = {
            let state_guard = store.inner.state.lock().map_err(|_| {
                RuntimeControl::Error(format!("Store '{}' mutex poisoned", store.inner.name))
            })?;

            let arena_prev = if is_action {
                let prev = ryo_value::value::ARENA_ACTIVE.with(|a| a.get());
                ryo_value::value::ARENA_ACTIVE.with(|a| a.set(false));
                prev
            } else {
                false
            };

            self.env.begin_scope();
            for (name, val) in state_guard.iter() {
                self.env.define(name.clone(), val.clone());
            }
            arena_prev
        };

        let copied_args: Vec<Value> = args.iter().map(|v| deep_copy_value(v)).collect();
        let store_inner = Arc::clone(&store.inner);

        let base = self.locals_slab.len();
        let slot_count = (method.local_count as usize).max(method.params.len());
        self.locals_slab.resize(base + slot_count, Value::null());

        for (i, p) in method.params.iter().enumerate() {
            let arg = copied_args.get(i).cloned().unwrap_or(Value::null());
            if let Some(ref type_ann) = p.type_ann {
                if let Err(e) = ryo_value::value::check_type(&arg, type_ann, &p.name) {
                    self.locals_slab.truncate(base);
                    self.env.end_scope();
                    return Err(RuntimeControl::Error(e));
                }
            }
            self.locals_slab[base + i] = arg;
        }

        self.frames.push(CallFrame { base });

        let result = self.execute_block_val(&method.body).await;

        self.frames.pop();
        self.locals_slab.truncate(base);

        if is_action {
            let mut state_guard = store_inner.state.lock().map_err(|_| {
                RuntimeControl::Error(format!("Store '{}' mutex poisoned", store_inner.name))
            })?;
            for sv in &decl.state_vars {
                if let Some(val) = self.env.get(&sv.name) {
                    state_guard.insert(sv.name.clone(), deep_copy_value(val));
                }
            }
            ryo_value::value::ARENA_ACTIVE.with(|a| a.set(was_arena));
        }

        self.env.end_scope();

        let value = match result {
            Ok(v) => v,
            Err(RuntimeControl::Return(v)) => v,
            Err(other) => return Err(other),
        };

        Ok(deep_copy_value(&value))
    }
}
