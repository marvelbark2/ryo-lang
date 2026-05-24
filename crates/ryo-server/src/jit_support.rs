use rustc_hash::FxHashMap;
use std::cell::RefCell;
use std::collections::HashSet;
use std::{collections::HashMap, sync::Arc};

use ryo_core::{runtime::RoomSizeFn, varref::VarRef};
use ryo_jit::{CompiledQuery, JitCache, JitContext, JitFnPtr, ParallelTaskGroup};
use ryo_runtime::exec::{jit_config_dispatch, jit_db_exec_compiled, jit_method_fallback, jit_parallel_exec, jit_user_fn_fallback};
use ryo_value::{functions::FunctionRegistry, value::Value};

/// The set of blocking fn indices is identical for every request of a given
/// program, but `JitContext` needs it as an `Arc`. Cloning the `HashSet` and
/// re-wrapping it in a fresh `Arc` per request is a guaranteed per-request heap
/// allocation (hot at >200k req/s). Cache the `Arc` per worker thread, keyed by
/// the registry pointer, so steady-state cost is a cheap refcount bump.
fn blocking_fns_arc(funcs: &Arc<FunctionRegistry>) -> Arc<HashSet<usize>> {
    thread_local! {
        static CACHE: RefCell<Option<(usize, Arc<HashSet<usize>>)>> =
            const { RefCell::new(None) };
    }
    let key = Arc::as_ptr(funcs) as usize;
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if let Some((k, arc)) = c.as_ref() {
            if *k == key {
                return arc.clone();
            }
        }
        let arc = Arc::new(funcs.blocking.clone());
        *c = Some((key, arc.clone()));
        arc
    })
}

pub(crate) fn build_jit_context<P, Q>(
    funcs: Arc<FunctionRegistry>,
    resolutions: Arc<[Option<VarRef>]>,
    call_resolutions: Arc<[Option<usize>]>,
    path_params: P,
    query_params: Q,
    body: Value,
    state: Option<Arc<HashMap<String, Value>>>,
    has_memo_fns: bool,
    memo_fn_ptrs: Vec<Option<JitFnPtr>>,
    room_size_fn: Option<RoomSizeFn>,
    parallel_task_groups: Arc<Vec<ParallelTaskGroup>>,
    compiled_queries: Arc<Vec<CompiledQuery>>,
    jit_cache: Option<Arc<JitCache>>,
) -> JitContext
where
    P: IntoIterator<Item = (String, String)>,
    Q: IntoIterator<Item = (String, String)>,
{
    JitContext {
        funcs: funcs.clone(),
        resolutions,
        call_resolutions,
        globals: FxHashMap::default(),
        path_params: path_params.into_iter().collect(),
        query_params: query_params.into_iter().collect(),
        body,
        state,
        pending_headers: Vec::new(),
        pending_cookies: Vec::new(),
        thrown: 0,
        memo_cache: if has_memo_fns {
            vec![FxHashMap::default(); funcs.funcs.len()]
        } else {
            Vec::new()
        },
        memo_fn_ptrs,
        ws_actions: Vec::new(),
        room_size_fn,
        user_fn_fallback: jit_user_fn_fallback,
        method_fallback: jit_method_fallback,
        blocking_fns: blocking_fns_arc(&funcs),
        config_dispatch: jit_config_dispatch,
        db_exec_compiled: jit_db_exec_compiled,
        compiled_queries,
        parallel_exec: jit_parallel_exec,
        parallel_task_groups,
        jit_cache,
        resume_point: 0,
        pending_query_id: 0,
        pending_params: [0; 16],
        pending_nparams: 0,
        db_result: 0,
        spill_slots: [0; 64],
    }
}