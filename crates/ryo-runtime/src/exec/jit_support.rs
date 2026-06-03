use std::collections::HashMap;
use std::sync::Arc;

use ryo_core::varref::VarRef;
use ryo_jit::{DbMethod, JitCache, ParallelTaskDescriptor};
use ryo_value::control::RuntimeControl;
use ryo_value::functions::FunctionRegistry;
use ryo_value::value::Value;

use super::Executor;

fn runtime_block_on<F: std::future::Future>(f: F) -> F::Output {
    futures::executor::block_on(f)
}

/// Tree-walk fallback used by JIT trampolines for user-function calls.
pub fn jit_user_fn_fallback(
    funcs: Arc<FunctionRegistry>,
    resolutions: Arc<[Option<VarRef>]>,
    call_resolutions: Arc<[Option<usize>]>,
    fn_idx: usize,
    args: Vec<Value>,
    jit_cache: Option<Arc<JitCache>>,
) -> Result<Value, RuntimeControl> {
    runtime_block_on(async move {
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
    runtime_block_on(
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

/// Direct compiled-query execution — bypasses generic config dispatch chain.
///
/// When `registry_query_id` is `Some(qid)` and the driver is Postgres, this
/// routes to the Phase 2/3 `_compiled` variants (query_id-indexed prepared
/// cache + typed row parser). For sqlite/mysql, dynamic SQL, or anything
/// not pre-registered, falls back to the generic per-call path — wire
/// behaviour is byte-identical, so callers never have to special-case.
pub fn jit_db_exec_compiled(
    kind: &str,
    config_name: &str,
    method: DbMethod,
    sql: &str,
    params: &[Value],
    registry_query_id: Option<u16>,
) -> Result<Value, RuntimeControl> {
    let svc = ryo_value::config_registry::get(kind, config_name).ok_or_else(|| {
        RuntimeControl::Error(format!(
            "No config '{kind}' with name '{config_name}' registered"
        ))
    })?;
    let driver = svc.driver().unwrap_or("sqlite");
    runtime_block_on(async {
        match driver {
            "postgres" => match (method, registry_query_id) {
                (DbMethod::QueryOne, Some(qid)) => {
                    ryo_db::postgres::config_query_one_compiled(&svc, qid, sql, params)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                (DbMethod::Query, Some(qid)) => {
                    ryo_db::postgres::config_query_compiled(&svc, qid, sql, params)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                (DbMethod::Execute, Some(qid)) => {
                    ryo_db::postgres::config_execute_compiled(&svc, qid, sql, params)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                (DbMethod::QueryOne, None) => {
                    ryo_db::postgres::config_query_one(&svc, sql, params)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                (DbMethod::Query, None) => ryo_db::postgres::config_query(&svc, sql, params)
                    .await
                    .map_err(RuntimeControl::Error),
                (DbMethod::Execute, None) => ryo_db::postgres::config_execute(&svc, sql, params)
                    .await
                    .map_err(RuntimeControl::Error),
            },
            "mysql" => match method {
                DbMethod::QueryOne => ryo_db::mysql::config_query_one(&svc, sql, params)
                    .await
                    .map_err(RuntimeControl::Error),
                DbMethod::Query => ryo_db::mysql::config_query(&svc, sql, params)
                    .await
                    .map_err(RuntimeControl::Error),
                DbMethod::Execute => ryo_db::mysql::config_execute(&svc, sql, params)
                    .await
                    .map_err(RuntimeControl::Error),
            },
            "sqlite" | _ => {
                let db_path = svc
                    .get_str("path")
                    .or_else(|| svc.get_str("url"))
                    .unwrap_or(":memory:");
                let query_timeout_ms = svc.get_num("query_timeout_ms");
                match method {
                    DbMethod::QueryOne => {
                        let rows = ryo_db::sqlite::config_query(
                            config_name,
                            db_path,
                            sql,
                            params,
                            query_timeout_ms,
                        )
                        .await
                        .map_err(RuntimeControl::Error)?;
                        if let Some(list) = rows.as_list() {
                            Ok(list.first().cloned().unwrap_or_else(Value::null))
                        } else {
                            Ok(Value::null())
                        }
                    }
                    DbMethod::Query => ryo_db::sqlite::config_query(
                        config_name,
                        db_path,
                        sql,
                        params,
                        query_timeout_ms,
                    )
                    .await
                    .map_err(RuntimeControl::Error),
                    DbMethod::Execute => ryo_db::sqlite::config_execute(
                        config_name,
                        db_path,
                        sql,
                        params,
                        query_timeout_ms,
                    )
                    .await
                    .map_err(RuntimeControl::Error),
                }
            }
        }
    })
}

/// Async sibling of [`jit_db_exec_compiled`] used by the server's DB resume
/// loop. Identical dispatch, but awaits the driver call directly instead of
/// `block_on`-ing it — so a suspended JIT route's query runs concurrently on the
/// worker's runtime without holding a thread.
///
/// `registry_query_id` behaves the same as in the sync sibling: `Some(qid)` +
/// Postgres opts into the Phase 2/3 cache + typed parser; anything else
/// falls back to the generic path.
pub async fn jit_db_exec_compiled_async(
    kind: &str,
    config_name: &str,
    method: DbMethod,
    sql: &str,
    params: &[Value],
    registry_query_id: Option<u16>,
) -> Result<Value, RuntimeControl> {
    let svc = ryo_value::config_registry::get(kind, config_name).ok_or_else(|| {
        RuntimeControl::Error(format!(
            "No config '{kind}' with name '{config_name}' registered"
        ))
    })?;
    let driver = svc.driver().unwrap_or("sqlite");
    match driver {
        "postgres" => match (method, registry_query_id) {
            (DbMethod::QueryOne, Some(qid)) => {
                ryo_db::postgres::config_query_one_compiled(&svc, qid, sql, params)
                    .await
                    .map_err(RuntimeControl::Error)
            }
            (DbMethod::Query, Some(qid)) => {
                ryo_db::postgres::config_query_compiled(&svc, qid, sql, params)
                    .await
                    .map_err(RuntimeControl::Error)
            }
            (DbMethod::Execute, Some(qid)) => {
                ryo_db::postgres::config_execute_compiled(&svc, qid, sql, params)
                    .await
                    .map_err(RuntimeControl::Error)
            }
            (DbMethod::QueryOne, None) => ryo_db::postgres::config_query_one(&svc, sql, params)
                .await
                .map_err(RuntimeControl::Error),
            (DbMethod::Query, None) => ryo_db::postgres::config_query(&svc, sql, params)
                .await
                .map_err(RuntimeControl::Error),
            (DbMethod::Execute, None) => ryo_db::postgres::config_execute(&svc, sql, params)
                .await
                .map_err(RuntimeControl::Error),
        },
        "mysql" => match method {
            DbMethod::QueryOne => ryo_db::mysql::config_query_one(&svc, sql, params)
                .await
                .map_err(RuntimeControl::Error),
            DbMethod::Query => ryo_db::mysql::config_query(&svc, sql, params)
                .await
                .map_err(RuntimeControl::Error),
            DbMethod::Execute => ryo_db::mysql::config_execute(&svc, sql, params)
                .await
                .map_err(RuntimeControl::Error),
        },
        "sqlite" | _ => {
            let db_path = svc
                .get_str("path")
                .or_else(|| svc.get_str("url"))
                .unwrap_or(":memory:");
            let query_timeout_ms = svc.get_num("query_timeout_ms");
            match method {
                DbMethod::QueryOne => {
                    let rows = ryo_db::sqlite::config_query(
                        config_name,
                        db_path,
                        sql,
                        params,
                        query_timeout_ms,
                    )
                    .await
                    .map_err(RuntimeControl::Error)?;
                    if let Some(list) = rows.as_list() {
                        Ok(list.first().cloned().unwrap_or_else(Value::null))
                    } else {
                        Ok(Value::null())
                    }
                }
                DbMethod::Query => ryo_db::sqlite::config_query(
                    config_name,
                    db_path,
                    sql,
                    params,
                    query_timeout_ms,
                )
                .await
                .map_err(RuntimeControl::Error),
                DbMethod::Execute => ryo_db::sqlite::config_execute(
                    config_name,
                    db_path,
                    sql,
                    params,
                    query_timeout_ms,
                )
                .await
                .map_err(RuntimeControl::Error),
            }
        }
    }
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
    runtime_block_on(async move {
        let mut exec = Executor::new_fast(funcs, resolutions, call_resolutions);
        exec.dispatch_method_call(&receiver, &method, &args).await
    })
}