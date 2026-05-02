//! Runtime trampoline functions called by JIT-compiled code.
//!
//! These are `extern "C"` functions that bridge between the native JIT
//! world (raw u64 NaN-boxed values) and the Rust runtime (Value types,
//! FunctionRegistry, etc.). They are registered as symbols in the
//! Cranelift JIT module so compiled code can call them directly.
//!
//! **Ownership convention**: JIT-compiled code has no Drop semantics —
//! NaN-boxed u64 values are just integers to the JIT.  Therefore:
//!  - Input Values reconstructed via `from_bits` are wrapped in
//!    `ManuallyDrop` so the trampoline never decrements the refcount
//!    (the JIT caller may still hold the raw bits).
//!  - Heap-allocated return Values are `std::mem::forget`-ed after
//!    `to_bits()` so the refcount stays at 1 and the JIT caller
//!    "owns" that logical reference.
//!
//! # Safety
//!
//! All `extern "C"` functions in this module are unsafe FFI entry points
//! called exclusively by JIT-compiled code. Callers must pass valid
//! NaN-boxed `u64` values and valid pointers as documented per function.
#![allow(clippy::missing_safety_doc)]
//!
//! This means intermediate heap values are leaked within a single JIT
//! invocation.  Because JIT functions are request-scoped, the leak is
//! bounded and acceptable.

use std::fmt::Write;
use std::mem::ManuallyDrop;

use cranelift_jit::JITBuilder;

use crate::runtime::protocol::WsSocketMethod;
use crate::runtime::value::{RyoMap, Value};

use super::JitContext;

// ── Thread-local caches for JIT string/key interning ────────────────────────

thread_local! {
    /// Cache for rt_make_string: (data_ptr, len) → NaN-boxed bits.
    /// JIT data section pointers are stable for the lifetime of the module,
    /// so we can safely cache by address.
    static STRING_CACHE: std::cell::RefCell<std::collections::HashMap<(usize, u32), u64>> =
        std::cell::RefCell::new(std::collections::HashMap::with_capacity(64));

    /// Cache for map key interning: (data_ptr, len) → Arc<str>.
    /// Avoids re-allocating the same Arc<str> for static key names.
    static KEY_CACHE: std::cell::RefCell<std::collections::HashMap<(usize, u32), std::sync::Arc<str>>> =
        std::cell::RefCell::new(std::collections::HashMap::with_capacity(64));
}

/// Register all runtime trampoline symbols with the JIT builder.
pub fn register_trampolines(builder: &mut JITBuilder) {
    builder.symbol("rt_value_add", rt_value_add as *const u8);
    builder.symbol("rt_value_eq", rt_value_eq as *const u8);
    builder.symbol("rt_make_string", rt_make_string as *const u8);
    builder.symbol("rt_make_list", rt_make_list as *const u8);
    builder.symbol("rt_make_map", rt_make_map as *const u8);
    builder.symbol("rt_get_member", rt_get_member as *const u8);
    builder.symbol("rt_get_index", rt_get_index as *const u8);
    builder.symbol("rt_call_builtin", rt_call_builtin as *const u8);
    builder.symbol("rt_call_method", rt_call_method as *const u8);
    builder.symbol("rt_concat_strings", rt_concat_strings as *const u8);
    builder.symbol("rt_iter_len", rt_iter_len as *const u8);
    builder.symbol("rt_iter_get", rt_iter_get as *const u8);
    builder.symbol("rt_struct_init", rt_struct_init as *const u8);
    builder.symbol("rt_field_assign", rt_field_assign as *const u8);
    builder.symbol("rt_index_assign", rt_index_assign as *const u8);
    builder.symbol("rt_set_header", rt_set_header as *const u8);
    builder.symbol("rt_set_cookie", rt_set_cookie as *const u8);
    builder.symbol("rt_throw", rt_throw as *const u8);
    builder.symbol("rt_check_thrown", rt_check_thrown as *const u8);
    builder.symbol("rt_clear_thrown", rt_clear_thrown as *const u8);
    builder.symbol("rt_match_eq", rt_match_eq as *const u8);
    builder.symbol("rt_lookup_injected", rt_lookup_injected as *const u8);
    builder.symbol("rt_call_memo", rt_call_memo as *const u8);
}

// ── Throw/error signaling helpers ──────────────────────────────────────

/// Signal a runtime error to the JIT context by setting `ctx.thrown` to a
/// `{ code: "RUNTIME_ERROR", message: "..." }` map (mirrors executor behavior).
///
/// # Safety
/// `ctx` must be a valid, non-null pointer to a live `JitContext`.
fn signal_error(ctx: *mut JitContext, msg: &str) {
    let mut map = std::collections::HashMap::new();
    map.insert(std::sync::Arc::<str>::from("code"), Value::str("RUNTIME_ERROR"));
    map.insert(std::sync::Arc::<str>::from("message"), Value::str(msg));
    let error_val = Value::map(map);
    let bits = error_val.to_bits();
    std::mem::forget(error_val);
    let ctx_ref = unsafe { &mut *ctx };
    ctx_ref.thrown = bits;
}

/// Signal a RuntimeControl result to the JIT context.
/// Throw → sets ctx.thrown to the thrown value bits.
/// Error → wraps in {code, message} map (matching executor `Catch` behavior).
/// Other variants (Return/Break/Continue/Emit) are not expected here but
/// treated as errors for safety.
///
/// # Safety
/// `ctx` must be a valid, non-null pointer to a live `JitContext`.
fn signal_control(ctx: *mut JitContext, ctrl: crate::runtime::control::RuntimeControl) {
    use crate::runtime::control::RuntimeControl;
    match ctrl {
        RuntimeControl::Throw(val) => {
            let bits = val.to_bits();
            std::mem::forget(val);
            let ctx_ref = unsafe { &mut *ctx };
            ctx_ref.thrown = bits;
        }
        RuntimeControl::Error(msg) => {
            signal_error(ctx, &msg);
        }
        _ => {
            signal_error(ctx, "unexpected control flow in JIT trampoline");
        }
    }
}

// ── Arithmetic trampolines ──────────────────────────────────────────

/// Add two NaN-boxed values. Handles number + number, string concat, etc.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_value_add(_ctx: *mut JitContext, a: u64, b: u64) -> u64 {
    let va = ManuallyDrop::new(Value::from_bits(a));
    let vb = ManuallyDrop::new(Value::from_bits(b));

    if va.is_number() && vb.is_number() {
        let result = unsafe { va.as_number_unchecked() + vb.as_number_unchecked() };
        return Value::number(result).to_bits();
    }

    // String concatenation fallback
    let result = format!("{}{}", va.stringify(), vb.stringify());
    let val = Value::str(&result);
    let bits = val.to_bits();
    std::mem::forget(val);
    bits
}

// ── Comparison trampolines ──────────────────────────────────────────

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_value_eq(_ctx: *mut JitContext, a: u64, b: u64) -> u64 {
    let va = ManuallyDrop::new(Value::from_bits(a));
    let vb = ManuallyDrop::new(Value::from_bits(b));
    Value::bool_(*va == *vb).to_bits()
}

// ── String trampolines ─────────────────────────────────────────────

/// Create a heap-allocated string Value from a pointer + length.
/// Uses a thread-local cache keyed by (ptr, len) to avoid re-allocating
/// the same string literal on every call. JIT data section pointers are
/// stable, so this is safe.
/// NOTE: Caching is skipped when arena is active because arena memory
/// is freed at request end, which would leave stale pointers in the cache.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_make_string(_ctx: *mut JitContext, ptr: *const u8, len: u32) -> u64 {
    let arena_on = crate::runtime::value::ARENA_ACTIVE.with(|a| a.get());
    if !arena_on {
        let key = (ptr as usize, len);
        // Fast path: check cache (only for non-arena allocations)
        if let Some(bits) = STRING_CACHE.with(|c| c.borrow().get(&key).copied()) {
            return bits;
        }
        let s = if len == 0 {
            ""
        } else {
            let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
            std::str::from_utf8(bytes).unwrap_or("<invalid utf8>")
        };
        let val = Value::str(s);
        let bits = val.to_bits();
        std::mem::forget(val);
        STRING_CACHE.with(|c| c.borrow_mut().insert(key, bits));
        return bits;
    }
    // Arena is active — allocate without caching
    let s = if len == 0 {
        ""
    } else {
        let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
        std::str::from_utf8(bytes).unwrap_or("<invalid utf8>")
    };
    let val = Value::str(s);
    let bits = val.to_bits();
    std::mem::forget(val);
    bits
}

// ── Collection trampolines ──────────────────────────────────────────

/// Build a list Value from an array of NaN-boxed values.
/// Signature: `fn(ctx, vals_ptr: *const u64, count: u32) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_make_list(_ctx: *mut JitContext, vals: *const u64, count: u32) -> u64 {
    let items: Vec<Value> = (0..count as usize)
        .map(|i| {
            let v = ManuallyDrop::new(Value::from_bits(unsafe { *vals.add(i) }));
            (*v).clone()
        })
        .collect();
    let val = Value::list(items);
    let bits = val.to_bits();
    std::mem::forget(val);
    bits
}

/// Build a map Value from parallel key/value arrays.
/// Keys are NaN-boxed string Values; values are NaN-boxed Values.
/// Uses pooled HashMap and interned Arc<str> keys to minimize allocations.
/// Signature: `fn(ctx, keys_ptr: *const u64, vals_ptr: *const u64, count: u32) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_make_map(
    _ctx: *mut JitContext,
    keys: *const u64,
    vals: *const u64,
    count: u32,
) -> u64 {
    let count = count as usize;
    let mut map = RyoMap::with_capacity(count);
    for i in 0..count {
        let key_val = ManuallyDrop::new(Value::from_bits(unsafe { *keys.add(i) }));
        let val_val = ManuallyDrop::new(Value::from_bits(unsafe { *vals.add(i) }));
        let key_str = intern_key_from_value(&key_val);
        map.insert(key_str, (*val_val).clone());
    }
    let val = Value::map(map);
    let bits = val.to_bits();
    std::mem::forget(val);
    bits
}

/// Intern an Arc<str> key from a NaN-boxed string Value.
/// If the string was created from a JIT data section (stable pointer),
/// we cache the Arc<str> to avoid repeated allocation.
#[inline]
fn intern_key_from_value(val: &Value) -> std::sync::Arc<str> {
    if let Some(s) = val.as_str_val() {
        // Use the string pointer + length as cache key
        let ptr = s.as_ptr() as usize;
        let len = s.len() as u32;
        let cache_key = (ptr, len);
        if let Some(arc) = KEY_CACHE.with(|c| c.borrow().get(&cache_key).cloned()) {
            return arc;
        }
        let arc: std::sync::Arc<str> = std::sync::Arc::from(s);
        KEY_CACHE.with(|c| c.borrow_mut().insert(cache_key, arc.clone()));
        arc
    } else {
        std::sync::Arc::from(val.stringify().as_str())
    }
}

// ── Member / Index trampolines ──────────────────────────────────────

/// Get a field from a map or struct: `obj.field`
/// Signature: `fn(ctx, obj: u64, name_ptr: *const u8, name_len: u32) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_get_member(
    _ctx: *mut JitContext,
    obj: u64,
    name_ptr: *const u8,
    name_len: u32,
) -> u64 {
    let base = ManuallyDrop::new(Value::from_bits(obj));
    let name = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(name_ptr, name_len as usize))
    };
    if let Some(m) = base.as_map() {
        let result = m.get(name).cloned().unwrap_or(Value::null());
        let bits = result.to_bits();
        std::mem::forget(result);
        return bits;
    }
    if let Some(inst) = base.as_struct_instance() {
        let fields = inst.fields.lock().unwrap();
        let result = fields.get(name).cloned().unwrap_or(Value::null());
        let bits = result.to_bits();
        std::mem::forget(result);
        return bits;
    }
    Value::null().to_bits()
}

/// Get an element by index: `list[idx]`
/// Signature: `fn(ctx, obj: u64, idx: u64) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_get_index(_ctx: *mut JitContext, obj: u64, idx: u64) -> u64 {
    let base = ManuallyDrop::new(Value::from_bits(obj));
    let index = ManuallyDrop::new(Value::from_bits(idx));
    if let (Some(list), Some(n)) = (base.as_list(), index.as_number()) {
        let i = n as usize;
        if i < list.len() {
            let result = list[i].clone();
            let bits = result.to_bits();
            std::mem::forget(result);
            return bits;
        }
    }
    Value::null().to_bits()
}

// ── Function call trampolines ───────────────────────────────────────

/// Call a builtin or user-defined function by name.
/// Signature: `fn(ctx, name_ptr: *const u8, name_len: u32, args_ptr: *const u64, nargs: u32) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_call_builtin(
    ctx: *mut JitContext,
    name_ptr: *const u8,
    name_len: u32,
    args_ptr: *const u64,
    nargs: u32,
) -> u64 {
    let name = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(name_ptr, name_len as usize))
    };
    // Clone each arg so the trampoline owns independent Values.
    // ManuallyDrop prevents decrementing the JIT caller's refcount.
    let args: Vec<Value> = (0..nargs as usize)
        .map(|i| {
            let v = ManuallyDrop::new(Value::from_bits(unsafe { *args_ptr.add(i) }));
            (*v).clone()
        })
        .collect();

    // Fast path: call sync builtins directly without block_on overhead.
    // core::call handles: print, json, text, range, clock, to_number, etc.
    if let Some(b) = crate::runtime::builtins::Builtin::from_name(name) {
        if let result @ Some(_) = crate::runtime::builtins::core::call(b, &args) {
            match result.unwrap() {
                Ok(v) => {
                    let bits = v.to_bits();
                    std::mem::forget(v);
                    return bits;
                }
                Err(e) => {
                    signal_error(ctx, &e);
                    return Value::null().to_bits();
                }
            }
        }
    }
    // Math builtins are also sync
    if name.starts_with("__math_")
        && let Some(res) = crate::runtime::builtins::math::call(name, &args)
    {
        match res {
            Ok(v) => {
                let bits = v.to_bits();
                std::mem::forget(v);
                return bits;
            }
            Err(e) => {
                signal_error(ctx, &e);
                return Value::null().to_bits();
            }
        }
    }
    // Time builtins are sync
    if name.starts_with("__time_")
        && let Some(res) = crate::runtime::builtins::time::call(name, &args)
    {
        match res {
            Ok(v) => {
                let bits = v.to_bits();
                std::mem::forget(v);
                return bits;
            }
            Err(e) => {
                signal_error(ctx, &e);
                return Value::null().to_bits();
            }
        }
    }
    // File builtins are sync
    if name.starts_with("__file_")
        && let Some(res) = crate::runtime::builtins::file::call(name, &args)
    {
        match res {
            Ok(v) => {
                let bits = v.to_bits();
                std::mem::forget(v);
                return bits;
            }
            Err(e) => {
                signal_error(ctx, &e);
                return Value::null().to_bits();
            }
        }
    }
    // Telemetry builtins are sync
    if name.starts_with("__telemetry_")
        && let Some(res) = crate::runtime::builtins::telemetry::call(name, &args)
    {
        match res {
            Ok(v) => {
                let bits = v.to_bits();
                std::mem::forget(v);
                return bits;
            }
            Err(e) => {
                signal_error(ctx, &e);
                return Value::null().to_bits();
            }
        }
    }

    // Async builtins (sqlite, orm, sleep) — need block_on
    let result = futures::executor::block_on(crate::runtime::builtins::call_builtin(name, &args));

    if let Some(res) = result {
        match res {
            Ok(v) => {
                let bits = v.to_bits();
                std::mem::forget(v);
                return bits;
            }
            Err(e) => {
                signal_error(ctx, &e);
                return Value::null().to_bits();
            }
        }
    }

    // Try user function from registry
    let ctx_ref = unsafe { &*ctx };
    if let Some(fn_idx) = ctx_ref.funcs.get_index(name) {
        let result = futures::executor::block_on(async {
            let mut exec = crate::runtime::exec::Executor::new_fast(
                ctx_ref.funcs.clone(),
                ctx_ref.resolutions.clone(),
                ctx_ref.call_resolutions.clone(),
            );
            exec.execute_user_fn(fn_idx, &args).await
        });
        match result {
            Ok(v) => {
                let bits = v.to_bits();
                std::mem::forget(v);
                return bits;
            }
            Err(ctrl) => {
                signal_control(ctx, ctrl);
                return Value::null().to_bits();
            }
        }
    }

    Value::null().to_bits()
}

/// Call a method on a receiver value.
/// Signature: `fn(ctx, receiver: u64, name_ptr: *const u8, name_len: u32, args_ptr: *const u64, nargs: u32) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_call_method(
    ctx: *mut JitContext,
    receiver: u64,
    name_ptr: *const u8,
    name_len: u32,
    args_ptr: *const u64,
    nargs: u32,
) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    let method = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(name_ptr, name_len as usize))
    };
    let args: Vec<Value> = (0..nargs as usize)
        .map(|i| {
            let v = ManuallyDrop::new(Value::from_bits(unsafe { *args_ptr.add(i) }));
            (*v).clone()
        })
        .collect();

    // Fast path: detect WS socket method calls (map with "id" key) and
    // push actions directly to JitContext.ws_actions instead of going
    // through a throwaway executor (whose actions would be lost).
    if let Some(map) = recv.as_map()
        && map.contains_key(&std::sync::Arc::<str>::from("id"))
    {
        if let Some(ws_method) = WsSocketMethod::parse(method) {
            // room_size returns a value directly (not a fire-and-forget action)
            if ws_method == WsSocketMethod::RoomSize {
                let room = args.first().map(|v| v.stringify()).unwrap_or_default();
                let ctx_ref = unsafe { &*ctx };
                let count = ctx_ref.room_size_fn.as_ref().map(|f| f(&room)).unwrap_or(0);
                return Value::number(count as f64).to_bits();
            }
            if let Some(action) = dispatch_ws_method(ws_method, &args) {
                let ctx_ref = unsafe { &mut *ctx };
                ctx_ref.ws_actions.push(action);
                return Value::null().to_bits();
            }
        }
    }

    // ── Fast path: call value_methods directly (no Executor needed) ──
    // This handles string/list/map/number methods like .push(), .len(),
    // .keys(), .split(), etc. without creating a throwaway Executor.
    match crate::runtime::value_methods::call_method(&recv, method, &args) {
        Ok(v) => {
            let bits = v.to_bits();
            std::mem::forget(v);
            return bits;
        }
        Err(_) => {
            // Fall through to executor for module/struct/ORM methods
        }
    }

    let ctx_ref = unsafe { &*ctx };

    let result = futures::executor::block_on(async {
        let mut exec = crate::runtime::exec::Executor::new_fast(
            ctx_ref.funcs.clone(),
            ctx_ref.resolutions.clone(),
            ctx_ref.call_resolutions.clone(),
        );
        exec.dispatch_method_call(&recv, method, &args).await
    });

    match result {
        Ok(v) => {
            let bits = v.to_bits();
            std::mem::forget(v);
            bits
        }
        Err(ctrl) => {
            signal_control(ctx, ctrl);
            Value::null().to_bits()
        }
    }
}

/// Dispatch a WebSocket socket method call directly, returning the action.
fn dispatch_ws_method(
    method: WsSocketMethod,
    args: &[Value],
) -> Option<crate::runtime::exec::WsAction> {
    use crate::runtime::exec::WsAction;
    match method {
        WsSocketMethod::Send => {
            let text = args.first().map(|v| v.stringify()).unwrap_or_default();
            Some(WsAction::Send(text))
        }
        WsSocketMethod::SendJson => {
            let json_str = args
                .first()
                .map(|v| {
                    crate::runtime::builtins::json::to_json(v).unwrap_or_else(|_| v.stringify())
                })
                .unwrap_or_default();
            Some(WsAction::SendJson(json_str))
        }
        WsSocketMethod::Close => {
            let code = args
                .first()
                .and_then(|v| v.as_number())
                .map(|n| n as u16)
                .unwrap_or(1000);
            let reason = args.get(1).map(|v| v.stringify()).unwrap_or_default();
            Some(WsAction::Close(code, reason))
        }
        WsSocketMethod::Join => {
            let room = args.first().map(|v| v.stringify())?;
            Some(WsAction::Join(room))
        }
        WsSocketMethod::Leave => {
            let room = args.first().map(|v| v.stringify())?;
            Some(WsAction::Leave(room))
        }
        WsSocketMethod::Broadcast => {
            let room = args.first().map(|v| v.stringify())?;
            let msg = args.get(1).map(|v| v.stringify()).unwrap_or_default();
            Some(WsAction::Broadcast(room, msg, false))
        }
        WsSocketMethod::BroadcastAll => {
            let room = args.first().map(|v| v.stringify())?;
            let msg = args.get(1).map(|v| v.stringify()).unwrap_or_default();
            Some(WsAction::Broadcast(room, msg, true))
        }
        WsSocketMethod::RoomSize => None,
    }
}

// ── String interpolation trampoline ─────────────────────────────────

/// Concatenate N NaN-boxed Values into a single string Value.
/// Inline-stringifies each part directly into the buffer to avoid
/// intermediate String allocations from stringify().
/// Signature: `fn(ctx, parts_ptr: *const u64, count: u32) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_concat_strings(
    _ctx: *mut JitContext,
    parts: *const u64,
    count: u32,
) -> u64 {
    let mut result = String::with_capacity(64);
    for i in 0..count as usize {
        let val = ManuallyDrop::new(Value::from_bits(unsafe { *parts.add(i) }));
        // Inline stringify for hot types to avoid intermediate allocations
        if val.is_number() {
            let _ = write!(result, "{}", unsafe { val.as_number_unchecked() });
        } else if val.is_null() {
            result.push_str("null");
        } else if let Some(b) = val.as_bool() {
            result.push_str(if b { "true" } else { "false" });
        } else if let Some(s) = val.as_str_val() {
            result.push_str(s);
        } else {
            // Fallback for complex types (list, map, etc.)
            result.push_str(&val.stringify());
        }
    }
    let val = Value::str(&result);
    let bits = val.to_bits();
    std::mem::forget(val);
    bits
}

// ── For-in iteration trampolines ────────────────────────────────────

/// Get the length of an iterable (list/array) for for-in loop lowering.
/// Returns raw i32 count (not NaN-boxed).
/// Signature: `fn(ctx, iterable: u64) -> i32`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_iter_len(_ctx: *mut JitContext, iterable: u64) -> i32 {
    let val = ManuallyDrop::new(Value::from_bits(iterable));
    if let Some(list) = val.as_list() {
        return list.len() as i32;
    }
    if let Some(s) = val.as_str_val() {
        return s.len() as i32;
    }
    0
}

/// Get an element from an iterable by raw index for for-in loop lowering.
/// Signature: `fn(ctx, iterable: u64, index: i32) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_iter_get(_ctx: *mut JitContext, iterable: u64, index: i32) -> u64 {
    let val = ManuallyDrop::new(Value::from_bits(iterable));
    let i = index as usize;
    if let Some(list) = val.as_list()
        && i < list.len()
    {
        let result = list[i].clone();
        let bits = result.to_bits();
        std::mem::forget(result);
        return bits;
    }
    Value::null().to_bits()
}

// ── Struct trampolines ──────────────────────────────────────────────

/// Initialize a struct instance by name with field keys and values.
/// Signature: `fn(ctx, name_ptr, name_len, keys_ptr, vals_ptr, count) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_struct_init(
    ctx: *mut JitContext,
    name_ptr: *const u8,
    name_len: u32,
    keys_ptr: *const u64,
    vals_ptr: *const u64,
    count: u32,
) -> u64 {
    let name = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(name_ptr, name_len as usize))
    };

    let ctx_ref = unsafe { &*ctx };

    // Verify struct exists in the registry.
    if ctx_ref.funcs.get_struct_fields(name).is_none() {
        return Value::null().to_bits();
    }

    let mut fields = std::collections::HashMap::new();
    for i in 0..count as usize {
        let key_val = ManuallyDrop::new(Value::from_bits(unsafe { *keys_ptr.add(i) }));
        let val_val = ManuallyDrop::new(Value::from_bits(unsafe { *vals_ptr.add(i) }));
        let key_str: std::sync::Arc<str> = std::sync::Arc::from(key_val.stringify().as_str());
        fields.insert(key_str, (*val_val).clone());
    }

    let val = Value::struct_instance(crate::runtime::value::StructInstance {
        type_name: name.to_string(),
        fields: crate::runtime::value::GcCell::new(fields),
    });
    let bits = val.to_bits();
    std::mem::forget(val);
    bits
}

/// Assign a value to a struct/map field: `obj.field = val`
/// Signature: `fn(ctx, obj: u64, field_ptr, field_len, val: u64) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_field_assign(
    ctx: *mut JitContext,
    obj: u64,
    field_ptr: *const u8,
    field_len: u32,
    val: u64,
) -> u64 {
    let base = ManuallyDrop::new(Value::from_bits(obj));
    let field = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(field_ptr, field_len as usize))
    };
    let value = ManuallyDrop::new(Value::from_bits(val));

    if let Some(inst) = base.as_struct_instance() {
        match Value::struct_fields_mut_checked(inst) {
            Ok(mut fields) => {
                fields.insert(std::sync::Arc::from(field), (*value).clone());
                if value.is_gc_container_value() {
                    drop(fields);
                    base.gc_promote();
                }
                return val;
            }
            Err(_) => {
                let msg = format!(
                    "Cannot assign to '.{}': value belongs to immutable server state. Use a Store for mutable shared data",
                    field
                );
                let ctx_ref = unsafe { &mut *ctx };
                ctx_ref.thrown = Value::str(&msg).to_bits();
                return Value::null().to_bits();
            }
        }
    }
    if let Some(check) = base.as_map_mut_checked() {
        match check {
            Ok(mut map) => {
                map.insert(std::sync::Arc::from(field), (*value).clone());
                if value.is_gc_container_value() {
                    drop(map);
                    base.gc_promote();
                }
                return val;
            }
            Err(_) => {
                let msg = format!(
                    "Cannot assign to '.{}': value belongs to immutable server state. Use a Store for mutable shared data",
                    field
                );
                let ctx_ref = unsafe { &mut *ctx };
                ctx_ref.thrown = Value::str(&msg).to_bits();
                return Value::null().to_bits();
            }
        }
    }
    val
}

/// Assign a value by index: `list[idx] = val` or `map[key] = val`
/// Signature: `fn(ctx, obj: u64, idx: u64, val: u64) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_index_assign(
    ctx: *mut JitContext,
    obj: u64,
    idx: u64,
    val: u64,
) -> u64 {
    let base = ManuallyDrop::new(Value::from_bits(obj));
    let index = ManuallyDrop::new(Value::from_bits(idx));
    let value = ManuallyDrop::new(Value::from_bits(val));

    if let Some(check) = base.as_list_mut_checked() {
        match check {
            Ok(mut list) => {
                if let Some(n) = index.as_number() {
                    let i = n as usize;
                    if i < list.len() {
                        list[i] = (*value).clone();
                        if value.is_gc_container_value() {
                            drop(list);
                            base.gc_promote();
                        }
                    }
                }
                return val;
            }
            Err(_) => {
                let ctx_ref = unsafe { &mut *ctx };
                ctx_ref.thrown = Value::str("Cannot index-assign: value belongs to immutable server state. Use a Store for mutable shared data").to_bits();
                return Value::null().to_bits();
            }
        }
    }
    if let Some(check) = base.as_map_mut_checked() {
        match check {
            Ok(mut map) => {
                if let Some(key) = index.as_str_val() {
                    map.insert(std::sync::Arc::from(key), (*value).clone());
                    if value.is_gc_container_value() {
                        drop(map);
                        base.gc_promote();
                    }
                }
                return val;
            }
            Err(_) => {
                let ctx_ref = unsafe { &mut *ctx };
                ctx_ref.thrown = Value::str("Cannot index-assign: value belongs to immutable server state. Use a Store for mutable shared data").to_bits();
                return Value::null().to_bits();
            }
        }
    }
    val
}

// ── Header/Cookie trampolines ───────────────────────────────────────

/// Store a response header in JitContext.
/// Signature: `fn(ctx, key_ptr, key_len, val: u64) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_set_header(
    ctx: *mut JitContext,
    key_ptr: *const u8,
    key_len: u32,
    val: u64,
) -> u64 {
    let key = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(key_ptr, key_len as usize))
    };
    let value = ManuallyDrop::new(Value::from_bits(val));
    let ctx_ref = unsafe { &mut *ctx };
    ctx_ref
        .pending_headers
        .push((key.to_string(), value.stringify()));
    Value::null().to_bits()
}

/// Store a response cookie in JitContext.
/// Signature: `fn(ctx, name_ptr, name_len, val: u64) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_set_cookie(
    ctx: *mut JitContext,
    name_ptr: *const u8,
    name_len: u32,
    val: u64,
) -> u64 {
    let name = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(name_ptr, name_len as usize))
    };
    let value = ManuallyDrop::new(Value::from_bits(val));
    let ctx_ref = unsafe { &mut *ctx };
    ctx_ref
        .pending_cookies
        .push((name.to_string(), value.stringify()));
    Value::null().to_bits()
}

// ── Throw trampoline ────────────────────────────────────────────────

/// Store a thrown value in JitContext and return a sentinel.
/// The caller (JIT-compiled code) will return immediately after this.
/// Signature: `fn(ctx, val: u64) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_throw(ctx: *mut JitContext, val: u64) -> u64 {
    let ctx_ref = unsafe { &mut *ctx };
    ctx_ref.thrown = val;
    Value::null().to_bits()
}

/// Check if a throw has been raised (for catch support).
/// Returns the thrown bits (0 = no throw).
/// Signature: `fn(ctx) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_check_thrown(ctx: *mut JitContext) -> u64 {
    let ctx_ref = unsafe { &*ctx };
    ctx_ref.thrown
}

/// Clear the thrown state (used by catch handlers).
/// Signature: `fn(ctx) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_clear_thrown(ctx: *mut JitContext) -> u64 {
    let ctx_ref = unsafe { &mut *ctx };
    ctx_ref.thrown = 0;
    Value::null().to_bits()
}

// ── Match trampoline ────────────────────────────────────────────────

/// Compare a value against a pattern value for match expressions.
/// For strings, does string comparison. For numbers/bools/null, uses eq.
/// Signature: same as binary_op: `fn(ctx, a: u64, b: u64) -> u64`
#[unsafe(no_mangle)]
/// Look up an injected binding (query param, path param, header, cookie)
/// by name. Returns NaN-boxed Value::str if found, or Value::null bits.
pub unsafe extern "C" fn rt_lookup_injected(
    ctx: *mut JitContext,
    name_ptr: *const u8,
    name_len: u32,
) -> u64 {
    let name = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(name_ptr, name_len as usize))
    };
    let ctx = unsafe { &*ctx };
    // Check query params first, then path params.
    if let Some(value) = ctx.query_params.get(name) {
        let v = Value::str(value);
        let bits = v.to_bits();
        std::mem::forget(v);
        return bits;
    }
    if let Some(value) = ctx.path_params.get(name) {
        let v = Value::str(value);
        let bits = v.to_bits();
        std::mem::forget(v);
        return bits;
    }
    Value::null().to_bits()
}

pub unsafe extern "C" fn rt_match_eq(_ctx: *mut JitContext, a: u64, b: u64) -> u64 {
    let va = ManuallyDrop::new(Value::from_bits(a));
    let vb = ManuallyDrop::new(Value::from_bits(b));
    Value::bool_(*va == *vb).to_bits()
}

// ── Memo trampoline ─────────────────────────────────────────────────

/// Call a memo function through a cache stored on JitContext.
/// On cache hit returns the cached result.  On miss, calls the JIT-compiled
/// function, caches the result, and returns it.
/// Signature: `fn(ctx, fn_idx: i32, args_ptr: *const u64, nargs: i32) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_call_memo(
    ctx: *mut JitContext,
    fn_idx: i32,
    args_ptr: *const u64,
    nargs: i32,
) -> u64 {
    let fn_idx = fn_idx as usize;
    let nargs = nargs as usize;

    // Build args key (Vec<u64>)
    let args: Vec<u64> = (0..nargs).map(|i| unsafe { *args_ptr.add(i) }).collect();

    // Check memo cache (immutable borrow, dropped before mutable use)
    {
        let ctx_ref = unsafe { &*ctx };
        if let Some(cached) = ctx_ref.memo_cache.get(fn_idx).and_then(|m| m.get(&args)) {
            return *cached;
        }
    }

    // Cache miss — call the JIT-compiled function (or fall back to executor)
    let result = {
        let ctx_ref = unsafe { &*ctx };
        if let Some(fn_ptr) = ctx_ref.memo_fn_ptrs.get(fn_idx).copied().flatten() {
            unsafe { fn_ptr(ctx, args_ptr, nargs as u32) }
        } else {
            // Fallback: call through the tree-walk executor
            let arg_vals: Vec<crate::runtime::value::Value> = args
                .iter()
                .map(|&bits| crate::runtime::value::Value::from_bits(bits))
                .collect();
            let res = futures::executor::block_on(async {
                let mut exec = crate::runtime::exec::Executor::new_fast(
                    ctx_ref.funcs.clone(),
                    ctx_ref.resolutions.clone(),
                    ctx_ref.call_resolutions.clone(),
                );
                exec.execute_user_fn(fn_idx, &arg_vals).await
            });
            match res {
                Ok(v) => {
                    let bits = v.to_bits();
                    std::mem::forget(v);
                    bits
                }
                Err(ctrl) => {
                    signal_control(ctx, ctrl);
                    Value::null().to_bits()
                }
            }
        }
    };

    // Only cache if the call did not throw (avoid poisoning the cache).
    let ctx_ref = unsafe { &mut *ctx };
    if ctx_ref.thrown == 0 {
        ctx_ref.memo_cache[fn_idx].insert(args, result);
    }

    result
}
