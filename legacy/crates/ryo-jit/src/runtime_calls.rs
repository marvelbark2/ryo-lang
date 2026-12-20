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

use ryo_core::runtime::WsAction;
use ryo_value::method::{MethodId, method_id_from_u32};

use ryo_value::protocol::WsSocketMethod;
use ryo_value::value::{RyoMap, Value, ValueKind};
use ryo_value::value_methods::to_fixed_decimal;

use super::JitContext;

// ── Thread-local caches for JIT string interning ────────────────────────────

thread_local! {
    /// Cache for rt_make_string: (data_ptr, len) → NaN-boxed bits.
    /// JIT data section pointers are stable for the lifetime of the module,
    /// so we can safely cache by address.
    static STRING_CACHE: std::cell::RefCell<std::collections::HashMap<(usize, u32), u64>> =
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
    builder.symbol("rt_call_method_id", rt_call_method_id as *const u8);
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
    builder.symbol("rt_bytes_index_of", rt_bytes_index_of as *const u8);
    builder.symbol("rt_bytes_slice", rt_bytes_slice as *const u8);
    builder.symbol(
        "rt_bytes_to_fixed_decimal",
        rt_bytes_to_fixed_decimal as *const u8,
    );
    builder.symbol("rt_bytes_ptr", rt_bytes_ptr as *const u8);
    builder.symbol("rt_bytes_len", rt_bytes_len as *const u8);
    builder.symbol("rt_make_bytes_copy", rt_make_bytes_copy as *const u8);
    builder.symbol("rt_pow10_mul", rt_pow10_mul as *const u8);
    // Typed method trampolines
    builder.symbol("rt_str_len", rt_str_len as *const u8);
    builder.symbol("rt_str_contains", rt_str_contains as *const u8);
    builder.symbol("rt_str_starts_with", rt_str_starts_with as *const u8);
    builder.symbol("rt_str_ends_with", rt_str_ends_with as *const u8);
    builder.symbol("rt_str_trim", rt_str_trim as *const u8);
    builder.symbol("rt_str_to_upper", rt_str_to_upper as *const u8);
    builder.symbol("rt_str_to_lower", rt_str_to_lower as *const u8);
    builder.symbol("rt_str_split", rt_str_split as *const u8);
    builder.symbol("rt_str_replace", rt_str_replace as *const u8);
    builder.symbol("rt_list_len", rt_list_len as *const u8);
    builder.symbol("rt_list_is_empty", rt_list_is_empty as *const u8);
    builder.symbol("rt_list_first", rt_list_first as *const u8);
    builder.symbol("rt_list_last", rt_list_last as *const u8);
    builder.symbol("rt_list_reverse", rt_list_reverse as *const u8);
    builder.symbol("rt_list_contains", rt_list_contains as *const u8);
    builder.symbol("rt_list_join", rt_list_join as *const u8);
    builder.symbol("rt_map_len", rt_map_len as *const u8);
    builder.symbol("rt_map_is_empty", rt_map_is_empty as *const u8);
    builder.symbol("rt_map_has", rt_map_has as *const u8);
    builder.symbol("rt_map_keys", rt_map_keys as *const u8);
    builder.symbol("rt_map_values", rt_map_values as *const u8);
    builder.symbol("rt_map_get_key", rt_map_get_key as *const u8);
    builder.symbol("rt_map_insert", rt_map_insert as *const u8);
    builder.symbol("rt_get_member_idx", rt_get_member_idx as *const u8);
    // State + config service + parallel dispatch
    builder.symbol("rt_get_state", rt_get_state as *const u8);
    builder.symbol("rt_config_dispatch", rt_config_dispatch as *const u8);
    builder.symbol("rt_make_config_ns", rt_make_config_ns as *const u8);
    builder.symbol("rt_parallel_exec", rt_parallel_exec as *const u8);
    builder.symbol("rt_drop_value", rt_drop_value as *const u8);
    builder.symbol("rt_clone_value", rt_clone_value as *const u8);
    builder.symbol("rt_db_exec_compiled", rt_db_exec_compiled as *const u8);
    builder.symbol("rt_suspend_for_db", rt_suspend_for_db as *const u8);
    builder.symbol("rt_get_resume_point", rt_get_resume_point as *const u8);
    builder.symbol("rt_load_db_result", rt_load_db_result as *const u8);
    builder.symbol("rt_spill_local", rt_spill_local as *const u8);
    builder.symbol("rt_restore_local", rt_restore_local as *const u8);
    builder.symbol("rt_push_resume", rt_push_resume as *const u8);
    builder.symbol("rt_pop_resume", rt_pop_resume as *const u8);
    builder.symbol("rt_spill_push", rt_spill_push as *const u8);
    builder.symbol("rt_spill_pop", rt_spill_pop as *const u8);
}

// ── Value lifecycle ─────────────────────────────────────────────────

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_drop_value(bits: u64) {
    let _ = Value::from_bits(bits);
}

/// Increment the refcount of an Arc-heap Value (no-op for numbers/arena) and
/// return the same bits. Lets inline struct slot loads/stores keep a value's
/// ownership balanced without a full member-access trampoline.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_clone_value(bits: u64) -> u64 {
    let v = ManuallyDrop::new(Value::from_bits(bits));
    std::mem::forget((*v).clone());
    bits
}

// ── Raw bytes extraction / construction trampolines ────────────────
// These expose RyoBytes internals as (ptr, len) so the JIT can operate
// directly on raw memory without round-tripping through Value.

/// `fn(ctx, receiver: u64) -> *const u8`
/// Extracts raw pointer from any RyoBytes variant.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_bytes_ptr(_ctx: *mut JitContext, receiver: u64) -> *const u8 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    let Some(bytes) = recv.as_bytes_buf() else {
        return std::ptr::null();
    };
    bytes.as_ptr()
}

/// `fn(ctx, receiver: u64) -> u64`
/// Extracts length from any RyoBytes variant.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_bytes_len(_ctx: *mut JitContext, receiver: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    let Some(bytes) = recv.as_bytes_buf() else {
        return 0;
    };
    bytes.len() as u64
}

/// Copy raw bytes into a new Value::bytes and return NaN-boxed bits.
/// The JIT emitted the bounds-checked (ptr, len) — this is purely the
/// allocation + Arc bump.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_make_bytes_copy(
    _ctx: *mut JitContext,
    ptr: *const u8,
    len: u64,
) -> u64 {
    let slice = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
    let v = Value::bytes_copy(slice);
    let bits = v.to_bits();
    std::mem::forget(v);
    bits
}

/// Multiply `val` by `POW10[scale]` with overflow sentinel (i64::MIN).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_pow10_mul(_ctx: *mut JitContext, val: i64, scale: i32) -> i64 {
    const POW10: [i64; 19] = [
        1,
        10,
        100,
        1000,
        10000,
        100000,
        1000000,
        10000000,
        100000000,
        1000000000,
        10000000000,
        100000000000,
        1000000000000,
        10000000000000,
        100000000000000,
        1000000000000000,
        10000000000000000,
        100000000000000000,
        1000000000000000000,
    ];
    if (scale as usize) >= POW10.len() {
        return i64::MIN;
    }
    val.checked_mul(POW10[scale as usize]).unwrap_or(i64::MIN)
}

// ── Throw/error signaling helpers ──────────────────────────────────────

/// Signal a runtime error to the JIT context by setting `ctx.thrown` to a
/// `{ code: "RUNTIME_ERROR", message: "..." }` map (mirrors executor behavior).
///
/// # Safety
/// `ctx` must be a valid, non-null pointer to a live `JitContext`.
fn signal_error(ctx: *mut JitContext, msg: &str) {
    let mut map = std::collections::HashMap::new();
    map.insert(
        std::sync::Arc::<str>::from("code"),
        Value::str("RUNTIME_ERROR"),
    );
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
fn signal_control(ctx: *mut JitContext, ctrl: ryo_value::control::RuntimeControl) {
    use ryo_value::control::RuntimeControl;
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

/// Public helper used by the server's async DB resume loop: record a thrown
/// value / error onto `ctx.thrown` exactly as the in-JIT trampolines do, so a
/// failed async query propagates identically to the blocking path.
pub fn set_thrown_from_control(ctx: &mut JitContext, ctrl: ryo_value::control::RuntimeControl) {
    signal_control(ctx as *mut JitContext, ctrl);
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
///
/// Refcount discipline (the previous version had a use-after-free here):
/// the cache holds ONE strong reference (the initial `mem::forget(val)`
/// after the first allocation keeps the count at 1). Every cache HIT
/// must hand the caller a FRESH reference — i.e. bump the strong count
/// — because the caller materialises the bits via `Value::from_bits`,
/// uses the Value, and then drops it (Arc::from_raw + drop ⇒ −1). Without
/// the bump, two cache hits would drive the count to 0, free the Heap,
/// and leave the cache entry pointing at freed memory; subsequent hits
/// returned arbitrary bytes (observed live in ws_chat /reset: "ok" came
/// back as "RUNTIME_ERROR", "clients", "{"code":...", etc., depending
/// on what mimalloc handed to the next allocation).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_make_string(_ctx: *mut JitContext, ptr: *const u8, len: u32) -> u64 {
    let arena_on = ryo_value::value::ARENA_ACTIVE.with(|a| a.get());
    if !arena_on {
        let key = (ptr as usize, len);
        // Fast path: cache hit. Bump the strong count so the caller's
        // drop balances; the cache keeps its own +1 from the initial
        // `forget` below.
        if let Some(bits) = STRING_CACHE.with(|c| c.borrow().get(&key).copied()) {
            let borrowed = std::mem::ManuallyDrop::new(Value::from_bits(bits));
            std::mem::forget((*borrowed).clone());
            return bits;
        }
        let s = if len == 0 {
            ""
        } else {
            let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
            std::str::from_utf8(bytes).unwrap_or("<invalid utf8>")
        };
        // Cold path: allocate, then split ownership — one strong ref for
        // the cache (forget the original `val`) and one for the caller
        // (forget a fresh clone). Same +1/−1 balance as the hit path.
        let val = Value::str(s);
        let bits = val.to_bits();
        let caller_ref = val.clone();
        std::mem::forget(val);
        std::mem::forget(caller_ref);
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
/// Keys and values are NaN-boxed Values.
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
        map.insert_value((*key_val).clone(), (*val_val).clone());
    }
    let val = Value::map(map);
    let bits = val.to_bits();
    std::mem::forget(val);
    bits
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

/// Fast positional field access for small maps (e.g. map literals).
/// Locks the mutex once and reads entry at the given index.
/// Signature: `fn(ctx, obj: u64, field_idx: u32) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_get_member_idx(_ctx: *mut JitContext, obj: u64, field_idx: u32) -> u64 {
    let base = ManuallyDrop::new(Value::from_bits(obj));
    let idx = field_idx as usize;
    if let Some(m) = base.as_map() {
        match &*m {
            RyoMap::Small(v) if idx < v.len() => {
                let result = v[idx].1.clone();
                let bits = result.to_bits();
                std::mem::forget(result);
                return bits;
            }
            _ => {}
        }
    }
    // Declared (sealed) struct: the JIT resolved the field to its slot at compile
    // time. Sealing guarantees the instance is slot-backed with that layout, so
    // `get_slot` is a direct index. `None` only if a non-Slots store slips through
    // — then fall through to null rather than read the wrong field.
    if let Some(inst) = base.as_struct_instance()
        && let Some(v) = inst.fields.lock().unwrap().get_slot(idx)
    {
        let result = v.clone();
        let bits = result.to_bits();
        std::mem::forget(result);
        return bits;
    }
    Value::null().to_bits()
}

/// Get an element by index: `list[idx]` or `map[key]`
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
    if let Some(map) = base.as_map()
        && let Some(result) = map.get_value(&index).cloned()
    {
        let bits = result.to_bits();
        std::mem::forget(result);
        return bits;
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
    if let Some(b) = ryo_builtins::Builtin::from_name(name) {
        if let result @ Some(_) = ryo_builtins::core::call(b, &args) {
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
        if b == ryo_builtins::Builtin::Bytes
            && let Some(res) = ryo_builtins::bytes::cast(&args)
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
    }
    // Math builtins are also sync
    if name.starts_with("__math_")
        && let Some(res) = ryo_builtins::math::call(name, &args)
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
        && let Some(res) = ryo_builtins::time::call(name, &args)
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
        && let Some(res) = ryo_builtins::file::call(name, &args)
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
        && let Some(res) = ryo_builtins::telemetry::call(name, &args)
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
    // Bytes submodule builtins are sync.
    if name.starts_with("__bytes_")
        && let Some(res) = ryo_builtins::bytes::call(name, &args)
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
    let result = futures::executor::block_on(ryo_builtins::call_builtin(name, &args));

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
        let funcs = ctx_ref.funcs.clone();
        let resolutions = ctx_ref.resolutions.clone();
        let call_resolutions = ctx_ref.call_resolutions.clone();
        let jit_cache = ctx_ref.jit_cache.clone();
        let result = (ctx_ref.user_fn_fallback)(
            funcs,
            resolutions,
            call_resolutions,
            fn_idx,
            args,
            jit_cache,
        );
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
    // if let Some(map) = recv.as_map()
    //     && map.contains_key(&std::sync::Arc::<str>::from("id"))
    // {
    //     if let Some(ws_method) = WsSocketMethod::parse(method) {
    //         // room_size returns a value directly (not a fire-and-forget action)
    //         if ws_method == WsSocketMethod::RoomSize {
    //             let room = args.first().map(|v| v.stringify()).unwrap_or_default();
    //             let ctx_ref = unsafe { &*ctx };
    //             let count = ctx_ref.room_size_fn.as_ref().map(|f| f(&room)).unwrap_or(0);
    //             return Value::number(count as f64).to_bits();
    //         }
    //         if let Some(action) = dispatch_ws_method(ws_method, &args) {
    //             let ctx_ref = unsafe { &mut *ctx };
    //             ctx_ref.ws_actions.push(action);
    //             return Value::null().to_bits();
    //         }
    //     }
    // }

    // ── Fast path: call value_methods directly (no Executor needed) ──
    // This handles string/list/map/number methods like .push(), .len(),
    // .keys(), .split(), etc. without creating a throwaway Executor.
    match ryo_value::value_methods::call_method(&recv, method, &args) {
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
    let funcs = ctx_ref.funcs.clone();
    let resolutions = ctx_ref.resolutions.clone();
    let call_resolutions = ctx_ref.call_resolutions.clone();
    let recv_owned = (*recv).clone();
    let method_owned = method.to_string();

    let result = (ctx_ref.method_fallback)(
        funcs,
        resolutions,
        call_resolutions,
        recv_owned,
        method_owned,
        args,
    );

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
#[allow(dead_code)]
fn dispatch_ws_method(method: WsSocketMethod, args: &[Value]) -> Option<WsAction> {
    match method {
        WsSocketMethod::Send => {
            let text = args.first().map(|v| v.stringify()).unwrap_or_default();
            Some(WsAction::Send(text))
        }
        WsSocketMethod::SendJson => {
            let json_str = args
                .first()
                .map(|v| ryo_builtins::json::to_json(v).unwrap_or_else(|_| v.stringify()))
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

    let n = count as usize;

    // Fast path (matches the interpreter + Move 3): when the provided fields are
    // exactly the declared layout, build a slot-backed instance so JIT field
    // reads can use `get_slot` directly. Sealing guarantees declared structs
    // always hit this path.
    if let Some(layout) = ctx_ref.funcs.get_struct_layout(name)
        && n == layout.len()
    {
        let layout = layout.clone();
        let mut vals: Box<[Value]> = (0..n).map(|_| Value::null()).collect();
        let mut all_resolved = true;
        for i in 0..n {
            let key_val = ManuallyDrop::new(Value::from_bits(unsafe { *keys_ptr.add(i) }));
            let val_val = ManuallyDrop::new(Value::from_bits(unsafe { *vals_ptr.add(i) }));
            match key_val.as_str_val().and_then(|k| layout.slot_of(k)) {
                Some(slot) => vals[slot] = (*val_val).clone(),
                None => {
                    all_resolved = false;
                    break;
                }
            }
        }
        if all_resolved {
            let val = Value::struct_instance(ryo_value::value::StructInstance {
                type_name: name.into(),
                fields: ryo_value::value::GcCell::new(
                    ryo_value::value::FieldStore::from_slots(layout, vals),
                ),
            });
            let bits = val.to_bits();
            std::mem::forget(val);
            return bits;
        }
    } else if ctx_ref.funcs.get_struct_fields(name).is_none() {
        // Unknown struct (also covers event names, which aren't structs).
        return Value::null().to_bits();
    }

    // Fallback: map-backed (extra/unknown fields — sealing should prevent this
    // for declared structs, but keep name-keyed behavior for safety).
    let mut fields = ryo_value::value::RyoMap::with_capacity(n);
    for i in 0..n {
        let key_val = ManuallyDrop::new(Value::from_bits(unsafe { *keys_ptr.add(i) }));
        let val_val = ManuallyDrop::new(Value::from_bits(unsafe { *vals_ptr.add(i) }));
        let key_str: std::sync::Arc<str> = std::sync::Arc::from(key_val.stringify().as_str());
        fields.insert_new(key_str, (*val_val).clone());
    }

    let val = Value::struct_instance(ryo_value::value::StructInstance {
        type_name: name.into(),
        fields: ryo_value::value::GcCell::new(fields.into()),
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
                map.insert_value((*index).clone(), (*value).clone());
                if value.is_gc_container_value() {
                    drop(map);
                    base.gc_promote();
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
            let arg_vals: Vec<ryo_value::value::Value> = args
                .iter()
                .map(|&bits| ryo_value::value::Value::from_bits(bits))
                .collect();
            let funcs = ctx_ref.funcs.clone();
            let resolutions = ctx_ref.resolutions.clone();
            let call_resolutions = ctx_ref.call_resolutions.clone();
            let jit_cache = ctx_ref.jit_cache.clone();
            let res = (ctx_ref.user_fn_fallback)(
                funcs,
                resolutions,
                call_resolutions,
                fn_idx,
                arg_vals,
                jit_cache,
            );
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

/// Call a method on a receiver using a pre-resolved numeric MethodId.
/// Eliminates string parsing overhead and type-dispatch for JIT-compiled
/// call sites. Falls back to string-based `rt_call_method` for unhandled
/// method/receiver combinations.
///
/// Signature: `fn(ctx, receiver: u64, method_id: u32, args_ptr: *const u64, nargs: u32) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_call_method_id(
    ctx: *mut JitContext,
    receiver: u64,
    method_id: u32,
    args_ptr: *const u64,
    nargs: u32,
) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    let args: Vec<Value> = (0..nargs as usize)
        .map(|i| {
            let v = ManuallyDrop::new(Value::from_bits(unsafe { *args_ptr.add(i) }));
            (*v).clone()
        })
        .collect();

    match method_id_from_u32(method_id) {
        Some(MethodId::Len) => match recv.kind() {
            ValueKind::Str(s) | ValueKind::Html(s) => {
                return Value::number(s.chars().count() as f64).to_bits();
            }
            ValueKind::List(list) => {
                return Value::number(list.len() as f64).to_bits();
            }
            ValueKind::Map(map) => {
                return Value::number(map.len() as f64).to_bits();
            }
            ValueKind::Bytes(b) => {
                return Value::number(b.len() as f64).to_bits();
            }
            _ => {}
        },
        Some(MethodId::IsEmpty) => match recv.kind() {
            ValueKind::Str(s) | ValueKind::Html(s) => {
                return Value::bool_(s.is_empty()).to_bits();
            }
            ValueKind::List(list) => {
                return Value::bool_(list.is_empty()).to_bits();
            }
            ValueKind::Map(map) => {
                return Value::bool_(map.is_empty()).to_bits();
            }
            ValueKind::Bytes(b) => {
                return Value::bool_(b.is_empty()).to_bits();
            }
            _ => {}
        },
        Some(MethodId::Contains) => {
            if let Some(arg) = args.first() {
                match recv.kind() {
                    ValueKind::Str(s) | ValueKind::Html(s) => {
                        if let Some(sub) = arg.as_str_val() {
                            return Value::bool_(s.contains(sub)).to_bits();
                        }
                    }
                    ValueKind::List(list) => {
                        return Value::bool_(list.contains(arg)).to_bits();
                    }
                    _ => {}
                }
            }
        }
        // ═══════════════ First / Last ═══════════════
        Some(MethodId::First) => {
            if let ValueKind::List(list) = recv.kind() {
                let v = list.first().cloned().unwrap_or_else(Value::null);
                let bits = v.to_bits();
                std::mem::forget(v);
                return bits;
            }
        }
        Some(MethodId::Last) => {
            if let ValueKind::List(list) = recv.kind() {
                let v = list.last().cloned().unwrap_or_else(Value::null);
                let bits = v.to_bits();
                std::mem::forget(v);
                return bits;
            }
        }
        Some(MethodId::Reverse) => {
            if let ValueKind::List(list) = recv.kind() {
                let mut rev = list.clone();
                rev.reverse();
                let v = Value::list(rev);
                let bits = v.to_bits();
                std::mem::forget(v);
                return bits;
            }
        }
        Some(MethodId::Trim) => match recv.kind() {
            ValueKind::Str(s) | ValueKind::Html(s) => {
                return Value::str(s.trim()).to_bits();
            }
            _ => {}
        },
        Some(MethodId::ToUpper) => match recv.kind() {
            ValueKind::Str(s) | ValueKind::Html(s) => {
                return Value::str(s.to_uppercase()).to_bits();
            }
            _ => {}
        },
        Some(MethodId::ToLower) => match recv.kind() {
            ValueKind::Str(s) | ValueKind::Html(s) => {
                return Value::str(s.to_lowercase()).to_bits();
            }
            _ => {}
        },
        // ═══════════════ Number methods ═══════════════
        Some(MethodId::Abs) => {
            if let ValueKind::Number(n) = recv.kind() {
                return Value::number(n.abs()).to_bits();
            }
        }
        Some(MethodId::Floor) => {
            if let ValueKind::Number(n) = recv.kind() {
                return Value::number(n.floor()).to_bits();
            }
        }
        Some(MethodId::Ceil) => {
            if let ValueKind::Number(n) = recv.kind() {
                return Value::number(n.ceil()).to_bits();
            }
        }
        Some(MethodId::Round) => {
            if let ValueKind::Number(n) = recv.kind() {
                return Value::number(n.round()).to_bits();
            }
        }
        // ═══════════════ Map read-only ═══════════════
        Some(MethodId::Keys) => {
            if let ValueKind::Map(map) = recv.kind() {
                let keys: Vec<Value> = map.keys().cloned().collect();
                let v = Value::list(keys);
                let bits = v.to_bits();
                std::mem::forget(v);
                return bits;
            }
        }
        Some(MethodId::Values) => {
            if let ValueKind::Map(map) = recv.kind() {
                let vals: Vec<Value> = map.values().cloned().collect();
                let v = Value::list(vals);
                let bits = v.to_bits();
                std::mem::forget(v);
                return bits;
            }
        }
        Some(MethodId::Has) => {
            if let Some(arg) = args.first()
                && let ValueKind::Map(map) = recv.kind() {
                    return Value::bool_(map.contains_value_key(arg)).to_bits();
                }
        }
        Some(MethodId::GetKey) => {
            if let Some(arg0) = args.first()
                && let ValueKind::Map(map) = recv.kind() {
                    let v = map
                        .get_value(arg0)
                        .cloned()
                        .unwrap_or_else(|| args.get(1).cloned().unwrap_or_else(Value::null));
                    let bits = v.to_bits();
                    std::mem::forget(v);
                    return bits;
                }
        }
        Some(MethodId::Entries) => {
            if let ValueKind::Map(map) = recv.kind() {
                let entries: Vec<Value> = map
                    .iter()
                    .filter_map(|(k, v)| {
                        k.as_str_val()
                            .map(|s| Value::list(vec![Value::str(s), v.clone()]))
                    })
                    .collect();
                let v = Value::list(entries);
                let bits = v.to_bits();
                std::mem::forget(v);
                return bits;
            }
        }
        // ═══════════════ Split / SplitOnce / Replace ═══════════════
        Some(MethodId::Split) => {
            if let Some(arg) = args.first() {
                match recv.kind() {
                    ValueKind::Str(s) | ValueKind::Html(s) => {
                        if let Some(delim) = arg.as_str_val() {
                            let list: Vec<Value> = s.split(delim).map(Value::str).collect();
                            let v = Value::list(list);
                            let bits = v.to_bits();
                            std::mem::forget(v);
                            return bits;
                        }
                    }
                    ValueKind::Bytes(b) => {
                        if let Some(delim) = arg.as_number()
                            && delim.is_finite()
                                && delim.fract() == 0.0
                                && (0.0..=255.0).contains(&delim)
                            {
                                let owned = b.to_vec();
                                let mut result = Vec::new();
                                let mut start = 0;

                                while let Some(pos) = memchr::memchr(delim as u8, &owned[start..]) {
                                    let end = start + pos;
                                    result.push(Value::bytes_copy(&owned[start..end]));
                                    start = end + 1;
                                }

                                result.push(Value::bytes_copy(&owned[start..]));

                                let v = Value::list(result);
                                let bits = v.to_bits();
                                std::mem::forget(v);
                                return bits;
                            }
                    }
                    _ => {}
                }
            }
        }
        Some(MethodId::SplitOnce) => {
            if let Some(arg) = args.first()
                && let ValueKind::Str(s) | ValueKind::Html(s) = recv.kind()
                    && let Some(delim) = arg.as_str_val() {
                        let v = s
                            .split_once(delim)
                            .map(|(l, r)| Value::list(vec![Value::str(l), Value::str(r)]))
                            .unwrap_or_else(Value::null);
                        let bits = v.to_bits();
                        std::mem::forget(v);
                        return bits;
                    }
        }
        Some(MethodId::Replace) => {
            if let (Some(a0), Some(a1)) = (args.first(), args.get(1))
                && let ValueKind::Str(s) | ValueKind::Html(s) = recv.kind()
                    && let (Some(from), Some(to)) = (a0.as_str_val(), a1.as_str_val()) {
                        return Value::str(s.replace(from, to)).to_bits();
                    }
        }
        // ═══════════════ ToInt / ToFloat ═══════════════
        Some(MethodId::ToInt) => match recv.kind() {
            ValueKind::Str(s) | ValueKind::Html(s) => {
                if let Ok(n) = s.parse::<i64>() {
                    return Value::number(n as f64).to_bits();
                }
            }
            _ => {}
        },
        Some(MethodId::ToFloat) => match recv.kind() {
            ValueKind::Str(s) | ValueKind::Html(s) => {
                if let Ok(n) = s.parse::<f64>() {
                    return Value::number(n).to_bits();
                }
            }
            _ => {}
        },
        // ═══════════════ StartsWith / EndsWith ═══════════════
        Some(MethodId::StartsWith) => {
            if let Some(arg) = args.first() {
                match recv.kind() {
                    ValueKind::Str(s) | ValueKind::Html(s) => {
                        if let Some(prefix) = arg.as_str_val() {
                            return Value::bool_(s.starts_with(prefix)).to_bits();
                        }
                    }
                    _ => {}
                }
            }
        }
        Some(MethodId::EndsWith) => {
            if let Some(arg) = args.first() {
                match recv.kind() {
                    ValueKind::Str(s) | ValueKind::Html(s) => {
                        if let Some(suffix) = arg.as_str_val() {
                            return Value::bool_(s.ends_with(suffix)).to_bits();
                        }
                    }
                    _ => {}
                }
            }
        }
        Some(MethodId::ToStr) => {
            if let ValueKind::Number(n) = recv.kind() {
                return Value::str(n.to_string()).to_bits();
            }
        }
        // ═══════════════ Bytes methods ═══════════════
        Some(MethodId::IndexOf) => {
            if let ValueKind::Bytes(b) = recv.kind() {
                let start = args
                    .get(1)
                    .and_then(|v| v.as_number())
                    .map(|n| n as usize)
                    .unwrap_or(0)
                    .min(b.len());

                if let Some(arg0) = args.first() {
                    // Fast byte path
                    if let Some(byte) = arg0.as_number()
                        && byte.is_finite() && byte.fract() == 0.0 && (0.0..=255.0).contains(&byte)
                        {
                            match b.index_of_byte(byte as u8, start) {
                                Ok(Some(pos)) => return Value::number(pos as f64).to_bits(),
                                Ok(None) => return Value::null().to_bits(),
                                Err(_) => {} // fall through to fallback for error
                            }
                        }
                    // Bytes needle path
                    if let Some(needle) = arg0.as_bytes_buf() {
                        if needle.is_empty() {
                            return Value::number(start as f64).to_bits();
                        }
                        match b.index_of_bytes(needle.as_ref(), start) {
                            Ok(Some(pos)) => return Value::number(pos as f64).to_bits(),
                            Ok(None) => return Value::null().to_bits(),
                            Err(_) => {} // fall through to fallback for error
                        }
                    }
                }
            }
        }
        Some(MethodId::Slice) => {
            if let ValueKind::Bytes(b) = recv.kind() {
                let len = b.len() as isize;
                let start = args.first()
                    .and_then(|v| v.as_number())
                    .map(|n| n as isize)
                    .unwrap_or(0);
                let end = args
                    .get(1)
                    .and_then(|v| v.as_number())
                    .map(|n| n as isize)
                    .unwrap_or(len);

                let start = if start < 0 {
                    (len + start).max(0) as usize
                } else {
                    start as usize
                };
                let end = if end < 0 {
                    (len + end).max(0) as usize
                } else {
                    end as usize
                };
                let end = end.max(start).min(b.len());

                let sliced = b.slice(start..end);
                let v = Value::bytes(sliced);
                let bits = v.to_bits();
                std::mem::forget(v);
                return bits;
            }
        }
        Some(MethodId::ToFixedDecimal) => {
            if let ValueKind::Bytes(b) = recv.kind()
                && (args.len() == 1 || args.len() == 3) {
                    let (start, end, scale_arg) = if args.len() == 1 {
                        (0, b.len(), args.first())
                    } else {
                        let start = args.first()
                            .and_then(|v| v.as_number())
                            .map(|n| n as usize)
                            .unwrap_or(0)
                            .min(b.len());
                        let end = args
                            .get(1)
                            .and_then(|v| v.as_number())
                            .map(|n| n as usize)
                            .unwrap_or(0)
                            .min(b.len());
                        (start, end, args.get(2))
                    };

                    if start > end {
                        return Value::null().to_bits();
                    }

                    if let Some(scale_val) = scale_arg
                        && let Some(scale) = scale_val.as_number()
                            && scale.is_finite() && scale.fract() == 0.0 && scale > 0.0 {
                                let scale = scale as i64;
                                if let Some(value) =
                                    to_fixed_decimal(b.as_ref(), start, end, scale as u32)
                                {
                                    let result = value as f64 / 10_f64.powi(scale as i32);
                                    return Value::number(result).to_bits();
                                }
                                return Value::null().to_bits();
                            }
                }
                // Wrong arity or invalid args — fall through to string fallback for error
        }

        _ => {}
    }

    // Fallback: string-based method dispatch via value_methods.
    // Handles remaining methods: Slice, Join, Eq, Chars, IndexOf, Flat,
    // Stream, Push, Set, Clear, Insert, Remove, Pop, etc.
    let method_name = match method_id_from_u32(method_id) {
        Some(MethodId::Slice) => "slice",
        Some(MethodId::IndexOf) => "index_of",
        Some(MethodId::Join) => "join",
        Some(MethodId::Flat) => "flat",
        Some(MethodId::Stream) => "stream",
        Some(MethodId::Remove) => "remove",
        Some(MethodId::Pop) => "pop",
        Some(MethodId::Push) => "push",
        Some(MethodId::Set) => "set",
        Some(MethodId::Clear) => "clear",
        Some(MethodId::Chars) => "chars",
        Some(MethodId::Insert) => "insert",
        Some(MethodId::Lt) => "lt",
        Some(MethodId::Lte) => "lte",
        Some(MethodId::Gt) => "gt",
        Some(MethodId::Gte) => "gte",
        Some(MethodId::Eq) => "eq",
        Some(MethodId::At) => "at",
        Some(MethodId::IndexOfAny) => "index_of_any",
        Some(MethodId::FindByte) => "find_byte",
        Some(MethodId::ToFixedDecimal) => "to_fixed_decimal",
        Some(MethodId::CopyTo) => "copy_to",
        Some(MethodId::Concat) => "concat",
        Some(MethodId::EqWindow) => "eq_window",
        Some(MethodId::NextLine) => "next_line",
        Some(MethodId::NextField) => "next_field",
        Some(MethodId::SplitOffsets) => "split_offsets",
        Some(MethodId::NextByte) => "next_byte",
        Some(MethodId::ToHex) => "to_hex",
        Some(MethodId::ToB64) => "to_b64",
        Some(MethodId::ToB64Url) => "to_b64url",
        Some(MethodId::ToList) => "to_list",
        Some(MethodId::NextDelim) => "next_delim",
        Some(MethodId::Iter) => "iter",
        _ => "",
    };

    if !method_name.is_empty()
        && let Ok(v) = ryo_value::value_methods::call_method(&recv, method_name, &args)
    {
        let bits = v.to_bits();
        std::mem::forget(v);
        return bits;
    }

    // Final fallback: JIT method_fallback via throwaway Executor.
    let ctx_ref = unsafe { &*ctx };
    let funcs = ctx_ref.funcs.clone();
    let resolutions = ctx_ref.resolutions.clone();
    let call_resolutions = ctx_ref.call_resolutions.clone();
    let recv_owned = (*recv).clone();
    let method_owned = match method_id_from_u32(method_id) {
        Some(m) => m.name().to_string(),
        None => format!("MethodId({})", method_id),
    };

    let result = (ctx_ref.method_fallback)(
        funcs,
        resolutions,
        call_resolutions,
        recv_owned,
        method_owned,
        args,
    );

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

// ── Specialized bytes method trampolines ────────────────────────────
// These bypass the generic rt_call_method_id dispatch entirely.
// Called directly from JIT IR when the receiver is known to be bytes.

/// `bytes.index_of(needle, start)` — specialized trampoline.
/// needle: NaN-boxed number (byte 0-255) or bytes value.
/// start: NaN-boxed number (defaults to 0).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_bytes_index_of(
    _ctx: *mut JitContext,
    receiver: u64,
    needle: u64,
    start: u64,
) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    let needle_val = ManuallyDrop::new(Value::from_bits(needle));
    let start_val = ManuallyDrop::new(Value::from_bits(start));

    let Some(bytes) = recv.as_bytes_buf() else {
        return Value::null().to_bits();
    };

    let start_pos = start_val
        .as_number()
        .map(|n| n as usize)
        .unwrap_or(0)
        .min(bytes.len());

    // Fast path: needle is a single byte (number 0-255)
    if let Some(byte) = needle_val.as_number()
        && byte.is_finite() && byte.fract() == 0.0 && (0.0..=255.0).contains(&byte) {
            match bytes.index_of_byte(byte as u8, start_pos) {
                Ok(Some(pos)) => return Value::number(pos as f64).to_bits(),
                Ok(None) => return Value::null().to_bits(),
                Err(_) => return Value::null().to_bits(),
            }
        }

    // Bytes needle path
    if let Some(needle_bytes) = needle_val.as_bytes_buf() {
        if needle_bytes.is_empty() {
            return Value::number(start_pos as f64).to_bits();
        }
        match bytes.index_of_bytes(needle_bytes.as_ref(), start_pos) {
            Ok(Some(pos)) => return Value::number(pos as f64).to_bits(),
            Ok(None) => return Value::null().to_bits(),
            Err(_) => return Value::null().to_bits(),
        }
    }

    Value::null().to_bits()
}

/// `bytes.slice(start, end)` — specialized trampoline.
/// start/end: NaN-boxed numbers (null = default).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_bytes_slice(
    _ctx: *mut JitContext,
    receiver: u64,
    start: u64,
    end: u64,
) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));

    let Some(bytes) = recv.as_bytes_buf() else {
        return Value::null().to_bits();
    };

    let len = bytes.len() as isize;
    let start_pos = ManuallyDrop::new(Value::from_bits(start))
        .as_number()
        .map(|n| n as isize)
        .unwrap_or(0);
    let end_pos = ManuallyDrop::new(Value::from_bits(end))
        .as_number()
        .map(|n| n as isize)
        .unwrap_or(len);

    let start_usize = if start_pos < 0 {
        (len + start_pos).max(0) as usize
    } else {
        start_pos as usize
    };
    let end_usize = if end_pos < 0 {
        (len + end_pos).max(0) as usize
    } else {
        end_pos as usize
    };
    let end_usize = end_usize.max(start_usize).min(bytes.len());

    let sliced = bytes.slice(start_usize..end_usize);
    let v = Value::bytes(sliced);
    let bits = v.to_bits();
    std::mem::forget(v);
    bits
}

/// `bytes.to_fixed_decimal(start?, end?, scale)` — specialized trampoline.
/// start/end/scale: NaN-boxed numbers (start/end null = default to 0/len).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_bytes_to_fixed_decimal(
    _ctx: *mut JitContext,
    receiver: u64,
    start: u64,
    end: u64,
    scale: u64,
) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));

    let Some(bytes) = recv.as_bytes_buf() else {
        return Value::null().to_bits();
    };

    let start_pos = ManuallyDrop::new(Value::from_bits(start))
        .as_number()
        .map(|n| n as usize)
        .unwrap_or(0)
        .min(bytes.len());
    let end_pos = ManuallyDrop::new(Value::from_bits(end))
        .as_number()
        .map(|n| n as usize)
        .unwrap_or(0)
        .min(bytes.len());

    if start_pos > end_pos {
        return Value::null().to_bits();
    }

    let scale_val = ManuallyDrop::new(Value::from_bits(scale));
    let Some(scale_num) = scale_val.as_number() else {
        return Value::null().to_bits();
    };
    if !scale_num.is_finite() || scale_num.fract() != 0.0 || scale_num <= 0.0 {
        return Value::null().to_bits();
    }

    let scale = scale_num as u32;
    match bytes.with_window(start_pos..end_pos, |window| {
        to_fixed_decimal(window, 0, window.len(), scale)
    }) {
        Ok(Some(value)) => {
            let result = value as f64 / 10_f64.powi(scale as i32);
            Value::number(result).to_bits()
        }
        _ => Value::null().to_bits(),
    }
}

// ── Typed method trampolines ──────────────────────────────────────────
// Called directly from JIT IR when the receiver's VarType is known at
// compile time. Each skips the type switch in rt_call_method_id.

/// `str.contains(substr)` — returns bool.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_str_contains(_ctx: *mut JitContext, receiver: u64, arg: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    let arg_val = ManuallyDrop::new(Value::from_bits(arg));
    if let (Some(s), Some(sub)) = (recv.as_str_val(), arg_val.as_str_val()) {
        return Value::bool_(s.contains(sub)).to_bits();
    }
    Value::null().to_bits()
}

/// `str.starts_with(prefix)` — returns bool.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_str_starts_with(_ctx: *mut JitContext, receiver: u64, arg: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    let arg_val = ManuallyDrop::new(Value::from_bits(arg));
    if let (Some(s), Some(prefix)) = (recv.as_str_val(), arg_val.as_str_val()) {
        return Value::bool_(s.starts_with(prefix)).to_bits();
    }
    Value::null().to_bits()
}

/// `str.ends_with(suffix)` — returns bool.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_str_ends_with(_ctx: *mut JitContext, receiver: u64, arg: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    let arg_val = ManuallyDrop::new(Value::from_bits(arg));
    if let (Some(s), Some(suffix)) = (recv.as_str_val(), arg_val.as_str_val()) {
        return Value::bool_(s.ends_with(suffix)).to_bits();
    }
    Value::null().to_bits()
}

/// `str.trim()` — returns str.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_str_trim(_ctx: *mut JitContext, receiver: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    if let Some(s) = recv.as_str_val() {
        return Value::str(s.trim()).to_bits();
    }
    receiver
}

/// `str.to_upper()` — returns str.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_str_to_upper(_ctx: *mut JitContext, receiver: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    if let Some(s) = recv.as_str_val() {
        return Value::str(s.to_uppercase()).to_bits();
    }
    receiver
}

/// `str.to_lower()` — returns str.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_str_to_lower(_ctx: *mut JitContext, receiver: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    if let Some(s) = recv.as_str_val() {
        return Value::str(s.to_lowercase()).to_bits();
    }
    receiver
}

/// `str.len()` — returns number.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_str_len(_ctx: *mut JitContext, receiver: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    if let Some(s) = recv.as_str_val() {
        return Value::number(s.chars().count() as f64).to_bits();
    }
    Value::null().to_bits()
}

/// `str.split(delim)` — returns list.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_str_split(_ctx: *mut JitContext, receiver: u64, arg: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    let arg_val = ManuallyDrop::new(Value::from_bits(arg));
    if let (Some(s), Some(delim)) = (recv.as_str_val(), arg_val.as_str_val()) {
        let list: Vec<Value> = s.split(delim).map(Value::str).collect();
        let v = Value::list(list);
        let bits = v.to_bits();
        std::mem::forget(v);
        return bits;
    }
    Value::null().to_bits()
}

/// `str.replace(from, to)` — returns str.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_str_replace(
    _ctx: *mut JitContext,
    receiver: u64,
    from: u64,
    to: u64,
) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    let from_val = ManuallyDrop::new(Value::from_bits(from));
    let to_val = ManuallyDrop::new(Value::from_bits(to));
    if let (Some(s), Some(f), Some(t)) = (
        recv.as_str_val(),
        from_val.as_str_val(),
        to_val.as_str_val(),
    ) {
        return Value::str(s.replace(f, t)).to_bits();
    }
    receiver
}

/// `list.len()` — returns number.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_list_len(_ctx: *mut JitContext, receiver: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    if let Some(list) = recv.as_list() {
        return Value::number(list.len() as f64).to_bits();
    }
    Value::null().to_bits()
}

/// `list.is_empty()` — returns bool.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_list_is_empty(_ctx: *mut JitContext, receiver: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    if let Some(list) = recv.as_list() {
        return Value::bool_(list.is_empty()).to_bits();
    }
    Value::bool_(true).to_bits()
}

/// `list.first()` — returns value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_list_first(_ctx: *mut JitContext, receiver: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    if let Some(list) = recv.as_list() {
        let v = list.first().cloned().unwrap_or_else(Value::null);
        let bits = v.to_bits();
        std::mem::forget(v);
        return bits;
    }
    Value::null().to_bits()
}

/// `list.last()` — returns value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_list_last(_ctx: *mut JitContext, receiver: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    if let Some(list) = recv.as_list() {
        let v = list.last().cloned().unwrap_or_else(Value::null);
        let bits = v.to_bits();
        std::mem::forget(v);
        return bits;
    }
    Value::null().to_bits()
}

/// `list.reverse()` — returns list.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_list_reverse(_ctx: *mut JitContext, receiver: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    if let Some(list) = recv.as_list() {
        let mut rev = list.clone();
        rev.reverse();
        let v = Value::list(rev);
        let bits = v.to_bits();
        std::mem::forget(v);
        return bits;
    }
    Value::null().to_bits()
}

/// `list.contains(item)` — returns bool.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_list_contains(_ctx: *mut JitContext, receiver: u64, arg: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    let arg_val = ManuallyDrop::new(Value::from_bits(arg));
    if let Some(list) = recv.as_list() {
        return Value::bool_(list.contains(&*arg_val)).to_bits();
    }
    Value::bool_(false).to_bits()
}

/// `list.join(delim)` — returns str.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_list_join(_ctx: *mut JitContext, receiver: u64, arg: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    let arg_val = ManuallyDrop::new(Value::from_bits(arg));
    if let Some(list) = recv.as_list() {
        let delim = arg_val.as_str_val().unwrap_or("");
        let mut buf = String::new();
        for (i, item) in list.iter().enumerate() {
            if i > 0 {
                buf.push_str(delim);
            }
            if let Some(s) = item.as_str_val() {
                buf.push_str(s);
            } else if let Some(n) = item.as_number() {
                write!(buf, "{n}").ok();
            } else {
                buf.push_str("null");
            }
        }
        return Value::str(buf).to_bits();
    }
    Value::null().to_bits()
}

/// `map.len()` — returns number.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_map_len(_ctx: *mut JitContext, receiver: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    if let Some(map) = recv.as_map() {
        return Value::number(map.len() as f64).to_bits();
    }
    Value::null().to_bits()
}

/// `map.is_empty()` — returns bool.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_map_is_empty(_ctx: *mut JitContext, receiver: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    if let Some(map) = recv.as_map() {
        return Value::bool_(map.is_empty()).to_bits();
    }
    Value::bool_(true).to_bits()
}

/// `map.has(key)` — returns bool.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_map_has(_ctx: *mut JitContext, receiver: u64, arg: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    let arg_val = ManuallyDrop::new(Value::from_bits(arg));
    if let Some(map) = recv.as_map() {
        return Value::bool_(map.contains_value_key(&arg_val)).to_bits();
    }
    Value::bool_(false).to_bits()
}

/// `map.keys()` — returns list.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_map_keys(_ctx: *mut JitContext, receiver: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    if let Some(map) = recv.as_map() {
        let keys: Vec<Value> = map.keys().cloned().collect();
        let v = Value::list(keys);
        let bits = v.to_bits();
        std::mem::forget(v);
        return bits;
    }
    Value::null().to_bits()
}

/// `map.values()` — returns list.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_map_values(_ctx: *mut JitContext, receiver: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    if let Some(map) = recv.as_map() {
        let vals: Vec<Value> = map.values().cloned().collect();
        let v = Value::list(vals);
        let bits = v.to_bits();
        std::mem::forget(v);
        return bits;
    }
    Value::null().to_bits()
}

/// `map.get_key(key)` — returns the value or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_map_get_key(_ctx: *mut JitContext, receiver: u64, key: u64) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    let key_val = ManuallyDrop::new(Value::from_bits(key));
    if let Some(map) = recv.as_map() {
        let v = map
            .get_value(&key_val)
            .cloned()
            .unwrap_or_else(Value::null);
        let bits = v.to_bits();
        std::mem::forget(v);
        return bits;
    }
    Value::null().to_bits()
}

/// `map.insert(key, value)` — mutates the map, returns null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_map_insert(
    _ctx: *mut JitContext,
    receiver: u64,
    key: u64,
    val: u64,
) -> u64 {
    let recv = ManuallyDrop::new(Value::from_bits(receiver));
    let key_val = ManuallyDrop::new(Value::from_bits(key));
    let val_val = ManuallyDrop::new(Value::from_bits(val));
    if let Some(mut map) = recv.as_map_mut() {
        let needs_promote = val_val.is_gc_container_value();
        map.insert_value((*key_val).clone(), (*val_val).clone());
        if needs_promote {
            drop(map);
            recv.gc_promote();
        }
    }
    Value::null().to_bits()
}

// ── Server state resolution ─────────────────────────────────────────

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_get_state(ctx: *mut JitContext) -> u64 {
    let ctx_ref = unsafe { &*ctx };
    if let Some(ref state) = ctx_ref.state {
        let map: std::collections::HashMap<std::sync::Arc<str>, Value> = state
            .iter()
            .map(|(k, v)| (std::sync::Arc::<str>::from(k.as_str()), v.clone()))
            .collect();
        let val = Value::map(map);
        let bits = val.to_bits();
        std::mem::forget(val);
        bits
    } else {
        Value::null().to_bits()
    }
}

// ── Config service namespace resolution ──────────────────────────────

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_make_config_ns(
    _ctx: *mut JitContext,
    kind_ptr: *const u8,
    kind_len: u32,
) -> u64 {
    let kind = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(kind_ptr, kind_len as usize))
    };
    let mut fields = std::collections::HashMap::new();
    fields.insert(std::sync::Arc::<str>::from("kind"), Value::str(kind));
    let val = Value::resource(ryo_value::value::ResourceDef {
        kind: ryo_value::value::ResourceKind::ConfigServiceNs,
        fields: ryo_value::value::GcCell::new(fields),
        handle: std::sync::Arc::new(std::sync::Mutex::new(None)),
    });
    let bits = val.to_bits();
    std::mem::forget(val);
    bits
}

// ── Config service dispatch trampoline ────────────────────────────────

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_config_dispatch(
    ctx: *mut JitContext,
    kind_ptr: *const u8,
    kind_len: u32,
    config_name_ptr: *const u8,
    config_name_len: u32,
    method_ptr: *const u8,
    method_len: u32,
    args_ptr: *const u64,
    nargs: u32,
) -> u64 {
    let kind = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(kind_ptr, kind_len as usize))
    };
    let config_name = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(
            config_name_ptr,
            config_name_len as usize,
        ))
    };
    let method = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(method_ptr, method_len as usize))
    };
    let args: Vec<Value> = (0..nargs as usize)
        .map(|i| {
            let v = ManuallyDrop::new(Value::from_bits(unsafe { *args_ptr.add(i) }));
            (*v).clone()
        })
        .collect();

    let ctx_ref = unsafe { &*ctx };
    let result = (ctx_ref.config_dispatch)(kind, config_name, method, &args);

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

// ── Compiled database query trampoline ────────────────────────────────

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_db_exec_compiled(
    ctx: *mut JitContext,
    query_id: u32,
    params_ptr: *const u64,
    nparams: u32,
) -> u64 {
    let ctx_ref = unsafe { &*ctx };
    let query = &ctx_ref.compiled_queries[query_id as usize];

    let params: Vec<Value> = (0..nparams as usize)
        .map(|i| {
            let v = ManuallyDrop::new(Value::from_bits(unsafe { *params_ptr.add(i) }));
            (*v).clone()
        })
        .collect();

    let result = (ctx_ref.db_exec_compiled)(
        &query.config_kind,
        &query.config_name,
        query.method,
        &query.sql,
        &params,
        query.registry_query_id,
    );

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

// ── Parallel execution trampoline ─────────────────────────────────────

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_parallel_exec(
    ctx: *mut JitContext,
    group_idx: u32,
    spill_ptr: *const u64,
    spill_count: u32,
    results_ptr: *mut u64,
) -> u64 {
    let ctx_ref = unsafe { &*ctx };
    let group = &ctx_ref.parallel_task_groups[group_idx as usize];

    let local_values: Vec<Value> = (0..spill_count as usize)
        .map(|i| {
            let v = ManuallyDrop::new(Value::from_bits(unsafe { *spill_ptr.add(i) }));
            (*v).clone()
        })
        .collect();

    let result = (ctx_ref.parallel_exec)(
        ctx_ref.funcs.clone(),
        ctx_ref.resolutions.clone(),
        ctx_ref.call_resolutions.clone(),
        &group.tasks,
        &group.captured_names,
        &local_values,
        ctx_ref.jit_cache.clone(),
    );

    match result {
        Ok(join_results) => {
            for (idx, val) in join_results.iter().flatten().enumerate() {
                let bits = val.to_bits();
                std::mem::forget(val.clone());
                unsafe { *results_ptr.add(idx) = bits };
            }
            0
        }
        Err(ctrl) => {
            signal_control(ctx, ctrl);
            1
        }
    }
}

// ── Async DB suspension trampolines ────────────────────────────────

/// Write pending DB query info and push this frame's resume id onto the
/// resume stack, then signal suspension. Called by JIT at a compiled DB call.
/// Signature: `fn(ctx, query_id: u32, params_ptr: *const u64, nparams: u32, resume_id: u32) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_suspend_for_db(
    ctx: *mut JitContext,
    query_id: u32,
    params_ptr: *const u64,
    nparams: u32,
    resume_id: u32,
) -> u64 {
    let ctx_ref = unsafe { &mut *ctx };
    ctx_ref.pending_query_id = query_id;
    ctx_ref.pending_nparams = nparams;
    for i in 0..nparams.min(16) as usize {
        ctx_ref.pending_params[i] = unsafe { *params_ptr.add(i) };
    }
    ctx_ref.resume_stack.push(resume_id);
    super::JIT_SUSPENDED
}

/// Push a caller frame's resume id (for a call-site suspension propagated up
/// from a suspended callee). Returns JIT_SUSPENDED so the caller can `return`
/// the result directly. Signature: `fn(ctx, resume_id: u32) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_push_resume(ctx: *mut JitContext, resume_id: u32) -> u64 {
    let ctx_ref = unsafe { &mut *ctx };
    ctx_ref.resume_stack.push(resume_id);
    super::JIT_SUSPENDED
}

/// Pop this frame's resume id at function entry. 0 = fresh call (run from top),
/// >0 = resume at that point. Signature: `fn(ctx) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_pop_resume(ctx: *mut JitContext) -> u64 {
    let ctx_ref = unsafe { &mut *ctx };
    ctx_ref.resume_stack.pop().unwrap_or(0) as u64
}

/// Push one spilled local onto the frame-nesting spill stack.
/// Signature: `fn(ctx, value: u64) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_spill_push(ctx: *mut JitContext, value: u64) -> u64 {
    let ctx_ref = unsafe { &mut *ctx };
    ctx_ref.spill_stack.push(value);
    Value::null().to_bits()
}

/// Pop one spilled local from the spill stack (LIFO — restore in reverse of
/// spill order). Signature: `fn(ctx) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_spill_pop(ctx: *mut JitContext) -> u64 {
    let ctx_ref = unsafe { &mut *ctx };
    ctx_ref.spill_stack.pop().unwrap_or(0)
}

/// Read resume_point (0 = normal entry, >0 = resume at that point).
/// Signature: `fn(ctx) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_get_resume_point(ctx: *mut JitContext) -> u64 {
    let ctx_ref = unsafe { &*ctx };
    ctx_ref.resume_point as u64
}

/// Load the DB result written by the HTTP handler after an async query.
/// Signature: `fn(ctx) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_load_db_result(ctx: *mut JitContext) -> u64 {
    let ctx_ref = unsafe { &*ctx };
    ctx_ref.db_result
}

/// Spill one local to ctx.spill_slots[slot_idx].
/// Signature: `fn(ctx, slot_idx: u32, value: u64) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_spill_local(ctx: *mut JitContext, slot_idx: u32, value: u64) -> u64 {
    let ctx_ref = unsafe { &mut *ctx };
    ctx_ref.spill_slots[slot_idx as usize] = value;
    Value::null().to_bits()
}

/// Restore one local from ctx.spill_slots[slot_idx].
/// Signature: `fn(ctx, slot_idx: u32) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_restore_local(ctx: *mut JitContext, slot_idx: u32) -> u64 {
    let ctx_ref = unsafe { &*ctx };
    ctx_ref.spill_slots[slot_idx as usize]
}
