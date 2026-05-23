use rustc_hash::FxHashMap;
use std::{collections::HashMap, sync::Arc};

use ryo_core::{runtime::RoomSizeFn, varref::VarRef};
use ryo_jit::{JitCache, JitContext, JitFnPtr, ParallelTaskGroup};
use ryo_runtime::exec::{jit_config_dispatch, jit_method_fallback, jit_parallel_exec, jit_user_fn_fallback};
use ryo_value::{functions::FunctionRegistry, value::Value};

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
        blocking_fns: Arc::new(funcs.blocking.clone()),
        config_dispatch: jit_config_dispatch,
        parallel_exec: jit_parallel_exec,
        parallel_task_groups,
        jit_cache,
    }
}