use std::sync::Arc;

use ryo_core::varref::VarRef;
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
) -> Result<Value, RuntimeControl> {
    futures::executor::block_on(async move {
        let mut exec = Executor::new_fast(funcs, resolutions, call_resolutions);
        exec.execute_user_fn(fn_idx, &args).await
    })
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