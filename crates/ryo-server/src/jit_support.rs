use rustc_hash::FxHashMap;
use std::cell::RefCell;
use std::collections::HashSet;
use std::{collections::HashMap, sync::Arc};

use ryo_core::{runtime::RoomSizeFn, varref::VarRef};
use ryo_jit::{CompiledQuery, JitCache, JitContext, JitFnPtr, ParallelTaskGroup, YieldReason};
use ryo_runtime::exec::{
    jit_config_dispatch, jit_db_exec_compiled, jit_method_fallback, jit_parallel_exec,
    jit_user_fn_fallback,
};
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
        if let Some((k, arc)) = c.as_ref()
            && *k == key {
                return arc.clone();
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
        yield_reason: YieldReason::None,
        loop_fuel: 10_000, // Give it initial fuel!
        resume_stack: Vec::new(),
        spill_stack: Vec::new(),
    }
}

thread_local! {
    /// Per-worker pool of reusable `JitContext`s. Rebuilding one per request
    /// allocates `path_params`/`query_params` HashMaps + a `memo_cache` Vec; at
    /// >200k req/s that's the dominant dynamic-route overhead. Mirrors the
    /// `Executor` pool (`ryo-runtime/src/exec.rs` EXEC_POOL).
    static JIT_CTX_POOL: RefCell<Vec<JitContext>> = const { RefCell::new(Vec::new()) };
}

fn jit_cache_ptr_eq(a: &Option<Arc<JitCache>>, b: &Option<Arc<JitCache>>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => Arc::ptr_eq(x, y),
        (None, None) => true,
        _ => false,
    }
}

/// Acquire a `JitContext` from the per-worker pool (or build a fresh one on a
/// miss). Program-constant fields are taken by reference and only re-pointed
/// when the program changed (`Arc::ptr_eq` on `funcs` AND `jit_cache` — a
/// hot-reload can reuse the registry pointer while the compiled program
/// differs), so the steady-state cost is just clearing + re-filling the
/// retained request maps. MUST be returned via [`release_jit_context`] on the
/// SAME worker thread.
#[allow(clippy::too_many_arguments)]
pub(crate) fn acquire_jit_context<P, Q>(
    funcs: &Arc<FunctionRegistry>,
    resolutions: &Arc<[Option<VarRef>]>,
    call_resolutions: &Arc<[Option<usize>]>,
    path_params: P,
    query_params: Q,
    body: Value,
    state: Option<Arc<HashMap<String, Value>>>,
    has_memo_fns: bool,
    memo_fn_ptrs: &[Option<JitFnPtr>],
    room_size_fn: Option<RoomSizeFn>,
    parallel_task_groups: &Arc<Vec<ParallelTaskGroup>>,
    compiled_queries: &Arc<Vec<CompiledQuery>>,
    jit_cache: &Option<Arc<JitCache>>,
) -> JitContext
where
    P: IntoIterator<Item = (String, String)>,
    Q: IntoIterator<Item = (String, String)>,
{
    let pooled = JIT_CTX_POOL.with(|pool| pool.borrow_mut().pop());
    let Some(mut ctx) = pooled else {
        return build_jit_context(
            funcs.clone(),
            resolutions.clone(),
            call_resolutions.clone(),
            path_params,
            query_params,
            body,
            state,
            has_memo_fns,
            memo_fn_ptrs.to_vec(),
            room_size_fn,
            parallel_task_groups.clone(),
            compiled_queries.clone(),
            jit_cache.clone(),
        );
    };

    ctx.reset_request_state();

    // Per-call: `room_size_fn` is `None` for HTTP routes but `Some(...)` for WS
    // handlers, so a context that bounces between the two would otherwise carry
    // a stale value. Refcount bump is cheap; always overwrite.
    ctx.room_size_fn = room_size_fn;

    // Re-point program-constant fields only when the program changed.
    if !Arc::ptr_eq(&ctx.funcs, funcs) || !jit_cache_ptr_eq(&ctx.jit_cache, jit_cache) {
        ctx.funcs = funcs.clone();
        ctx.resolutions = resolutions.clone();
        ctx.call_resolutions = call_resolutions.clone();
        ctx.compiled_queries = compiled_queries.clone();
        ctx.parallel_task_groups = parallel_task_groups.clone();
        ctx.jit_cache = jit_cache.clone();
        ctx.memo_fn_ptrs = memo_fn_ptrs.to_vec();
        ctx.blocking_fns = blocking_fns_arc(funcs);
        if has_memo_fns {
            ctx.memo_cache
                .resize_with(funcs.funcs.len(), FxHashMap::default);
        } else {
            ctx.memo_cache.clear();
        }
    }

    // Fill request inputs into the retained (already-cleared) maps.
    ctx.path_params.extend(path_params);
    ctx.query_params.extend(query_params);
    ctx.body = body;
    ctx.state = state;
    ctx
}

/// Return a `JitContext` to the per-worker pool after a request. Scrubs request
/// state first so a parked context never pins prior-request `Value`s. Call ONLY
/// on the worker thread that acquired it (never from a `spawn_blocking` thread).
pub(crate) fn release_jit_context(mut ctx: JitContext) {
    const MAX_POOLED: usize = 8;
    ctx.reset_request_state();
    JIT_CTX_POOL.with(|pool| {
        let mut pool = pool.borrow_mut();
        if pool.len() < MAX_POOLED {
            pool.push(ctx);
        }
    });
}
