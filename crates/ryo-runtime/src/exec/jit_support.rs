use std::collections::HashMap;
use std::sync::Arc;

use ryo_core::varref::VarRef;
use ryo_jit::{JitCache, ParallelTaskDescriptor};
use ryo_value::control::RuntimeControl;
use ryo_value::functions::FunctionRegistry;
use ryo_value::value::Value;

use super::Executor;

/// Tree-walk fallback used by JIT trampolines for user-function calls.
pub fn jit_user_fn_fallback(
    funcs: Arc<FunctionRegistry>,
    resolutions: Arc<[Option<VarRef>]>,
    call_resolutions: Arc<[Option<usize>]>,
    fn_idx: usize,
    args: Vec<Value>,
    jit_cache: Option<Arc<JitCache>>,
) -> Result<Value, RuntimeControl> {
    futures::executor::block_on(async move {
        let mut exec = Executor::new_fast(funcs, resolutions, call_resolutions);
        if let Some(cache) = jit_cache {
            exec.install_jit_arc(cache);
        }
        exec.execute_user_fn(fn_idx, &args).await
    })
}

/// Config service dispatch callback for JIT trampolines.
pub fn jit_config_dispatch(
    kind: &str,
    config_name: &str,
    method: &str,
    args: &[Value],
) -> Result<Value, RuntimeControl> {
    futures::executor::block_on(
        Executor::dispatch_config_method_standalone(kind, config_name, method, args),
    )
}

/// Parallel execution callback for JIT trampolines.
pub fn jit_parallel_exec(
    funcs: Arc<FunctionRegistry>,
    resolutions: Arc<[Option<VarRef>]>,
    call_resolutions: Arc<[Option<usize>]>,
    tasks: &[ParallelTaskDescriptor],
    local_names: &[String],
    local_values: &[Value],
    jit_cache: Option<Arc<JitCache>>,
) -> Result<Vec<Option<Value>>, RuntimeControl> {
    use ryo_compiler::ast::ParallelMode;

    let injected: HashMap<String, Value> = local_names
        .iter()
        .zip(local_values.iter())
        .map(|(n, v)| (n.clone(), v.clone()))
        .collect();

    let join_tasks: Vec<&ParallelTaskDescriptor> = tasks
        .iter()
        .filter(|t| t.mode != ParallelMode::Detach)
        .collect();
    let n = join_tasks.len();

    // Fire-and-forget detach tasks.
    for task in tasks.iter().filter(|t| t.mode == ParallelMode::Detach) {
        let funcs = funcs.clone();
        let res = resolutions.clone();
        let call_res = call_resolutions.clone();
        let injected = injected.clone();
        let expr = task.expr.clone();
        let jit_cache = jit_cache.clone();
        std::thread::spawn(move || {
            let mut child = Executor::new_fast(funcs, res, call_res);
            if let Some(cache) = jit_cache {
                child.install_jit_arc(cache);
            }
            for (name, val) in &injected {
                child.env.define(name.clone(), val.clone());
            }
            futures::executor::block_on(child.eval_expr(&expr))
        });
    }

    let mut results: Vec<Option<Value>> = vec![None; n];

    if n == 0 {
        return Ok(results);
    }

    if n == 1 {
        let task = join_tasks[0];
        let mut child = Executor::new_fast(funcs, resolutions, call_resolutions);
        if let Some(cache) = jit_cache {
            child.install_jit_arc(cache);
        }
        for (name, val) in &injected {
            child.env.define(name.clone(), val.clone());
        }
        let val = futures::executor::block_on(child.eval_expr(&task.expr))?;
        if task.mode == ParallelMode::JoinValue {
            results[0] = Some(val);
        }
        return Ok(results);
    }

    // Multi-task: use thread::scope.
    let ok_slots: Arc<std::sync::Mutex<Vec<Option<Value>>>> =
        Arc::new(std::sync::Mutex::new(vec![None; n]));
    let first_error: Arc<std::sync::Mutex<Option<RuntimeControl>>> =
        Arc::new(std::sync::Mutex::new(None));

    std::thread::scope(|s| {
        for (i, task) in join_tasks.iter().enumerate() {
            let funcs = funcs.clone();
            let res = resolutions.clone();
            let call_res = call_resolutions.clone();
            let injected = injected.clone();
            let ok_slots = ok_slots.clone();
            let first_error = first_error.clone();
            let expr = task.expr.clone();
            let mode = task.mode.clone();
            let jit_cache = jit_cache.clone();

            s.spawn(move || {
                let mut child = Executor::new_fast(funcs, res, call_res);
                if let Some(cache) = jit_cache {
                    child.install_jit_arc(cache);
                }
                for (name, val) in &injected {
                    child.env.define(name.clone(), val.clone());
                }
                match futures::executor::block_on(child.eval_expr(&expr)) {
                    Ok(val) => {
                        if mode == ParallelMode::JoinValue {
                            ok_slots.lock().unwrap()[i] = Some(val);
                        }
                    }
                    Err(e) => {
                        let mut guard = first_error.lock().unwrap();
                        if guard.is_none() {
                            *guard = Some(e);
                        }
                    }
                }
            });
        }
    });

    {
        let mut guard = first_error.lock().unwrap();
        if let Some(e) = guard.take() {
            return Err(e);
        }
    }

    let slots = Arc::try_unwrap(ok_slots).unwrap().into_inner().unwrap();
    Ok(slots)
}

/// Tree-walk fallback used by JIT trampolines for dynamic method dispatch.
pub fn jit_method_fallback(
    funcs: Arc<FunctionRegistry>,
    resolutions: Arc<[Option<VarRef>]>,
    call_resolutions: Arc<[Option<usize>]>,
    receiver: Value,
    method: String,
    args: Vec<Value>,
) -> Result<Value, RuntimeControl> {
    futures::executor::block_on(async move {
        let mut exec = Executor::new_fast(funcs, resolutions, call_resolutions);
        exec.dispatch_method_call(&receiver, &method, &args).await
    })
}