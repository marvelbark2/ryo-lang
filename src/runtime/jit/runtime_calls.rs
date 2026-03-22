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
//! This means intermediate heap values are leaked within a single JIT
//! invocation.  Because JIT functions are request-scoped, the leak is
//! bounded and acceptable.

use std::mem::ManuallyDrop;

use cranelift_jit::JITBuilder;

use crate::runtime::value::Value;

use super::JitContext;

/// Register all runtime trampoline symbols with the JIT builder.
pub fn register_trampolines(builder: &mut JITBuilder) {
    builder.symbol("rt_value_add", rt_value_add as *const u8);
    builder.symbol("rt_value_sub", rt_value_sub as *const u8);
    builder.symbol("rt_value_mul", rt_value_mul as *const u8);
    builder.symbol("rt_value_div", rt_value_div as *const u8);
    builder.symbol("rt_value_mod", rt_value_mod as *const u8);
    builder.symbol("rt_value_eq", rt_value_eq as *const u8);
    builder.symbol("rt_value_lt", rt_value_lt as *const u8);
    builder.symbol("rt_value_gt", rt_value_gt as *const u8);
    builder.symbol("rt_make_string", rt_make_string as *const u8);
    builder.symbol("rt_make_list", rt_make_list as *const u8);
    builder.symbol("rt_make_map", rt_make_map as *const u8);
    builder.symbol("rt_get_member", rt_get_member as *const u8);
    builder.symbol("rt_get_index", rt_get_index as *const u8);
    builder.symbol("rt_call_builtin", rt_call_builtin as *const u8);
    builder.symbol("rt_call_method", rt_call_method as *const u8);
    builder.symbol("rt_concat_strings", rt_concat_strings as *const u8);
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

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_value_sub(_ctx: *mut JitContext, a: u64, b: u64) -> u64 {
    let va = ManuallyDrop::new(Value::from_bits(a));
    let vb = ManuallyDrop::new(Value::from_bits(b));
    if va.is_number() && vb.is_number() {
        let result = unsafe { va.as_number_unchecked() - vb.as_number_unchecked() };
        return Value::number(result).to_bits();
    }
    Value::number(f64::NAN).to_bits()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_value_mul(_ctx: *mut JitContext, a: u64, b: u64) -> u64 {
    let va = ManuallyDrop::new(Value::from_bits(a));
    let vb = ManuallyDrop::new(Value::from_bits(b));
    if va.is_number() && vb.is_number() {
        let result = unsafe { va.as_number_unchecked() * vb.as_number_unchecked() };
        return Value::number(result).to_bits();
    }
    Value::number(f64::NAN).to_bits()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_value_div(_ctx: *mut JitContext, a: u64, b: u64) -> u64 {
    let va = ManuallyDrop::new(Value::from_bits(a));
    let vb = ManuallyDrop::new(Value::from_bits(b));
    if va.is_number() && vb.is_number() {
        let result = unsafe { va.as_number_unchecked() / vb.as_number_unchecked() };
        return Value::number(result).to_bits();
    }
    Value::number(f64::NAN).to_bits()
}

// ── Comparison trampolines ──────────────────────────────────────────

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_value_eq(_ctx: *mut JitContext, a: u64, b: u64) -> u64 {
    let va = ManuallyDrop::new(Value::from_bits(a));
    let vb = ManuallyDrop::new(Value::from_bits(b));
    Value::bool_(*va == *vb).to_bits()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_value_lt(_ctx: *mut JitContext, a: u64, b: u64) -> u64 {
    let va = ManuallyDrop::new(Value::from_bits(a));
    let vb = ManuallyDrop::new(Value::from_bits(b));
    if va.is_number() && vb.is_number() {
        let result = unsafe { va.as_number_unchecked() < vb.as_number_unchecked() };
        return Value::bool_(result).to_bits();
    }
    Value::bool_(false).to_bits()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_value_gt(_ctx: *mut JitContext, a: u64, b: u64) -> u64 {
    let va = ManuallyDrop::new(Value::from_bits(a));
    let vb = ManuallyDrop::new(Value::from_bits(b));
    if va.is_number() && vb.is_number() {
        let result = unsafe { va.as_number_unchecked() > vb.as_number_unchecked() };
        return Value::bool_(result).to_bits();
    }
    Value::bool_(false).to_bits()
}

// ── String trampolines ─────────────────────────────────────────────

/// Create a heap-allocated string Value from a pointer + length.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_make_string(_ctx: *mut JitContext, ptr: *const u8, len: u32) -> u64 {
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

// ── Modulo trampoline ───────────────────────────────────────────────

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_value_mod(_ctx: *mut JitContext, a: u64, b: u64) -> u64 {
    let va = ManuallyDrop::new(Value::from_bits(a));
    let vb = ManuallyDrop::new(Value::from_bits(b));
    if va.is_number() && vb.is_number() {
        let result = unsafe { va.as_number_unchecked() % vb.as_number_unchecked() };
        return Value::number(result).to_bits();
    }
    Value::number(f64::NAN).to_bits()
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
/// Signature: `fn(ctx, keys_ptr: *const u64, vals_ptr: *const u64, count: u32) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_make_map(
    _ctx: *mut JitContext,
    keys: *const u64,
    vals: *const u64,
    count: u32,
) -> u64 {
    use std::sync::Arc;
    let mut map = std::collections::HashMap::new();
    for i in 0..count as usize {
        let key_val = ManuallyDrop::new(Value::from_bits(unsafe { *keys.add(i) }));
        let val_val = ManuallyDrop::new(Value::from_bits(unsafe { *vals.add(i) }));
        let key_str: Arc<str> = Arc::from(key_val.stringify().as_str());
        map.insert(key_str, (*val_val).clone());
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

    // Try sync builtins first (json, text, print, etc.)
    let result = futures::executor::block_on(crate::runtime::builtins::call_builtin(name, &args));

    if let Some(res) = result {
        match res {
            Ok(v) => {
                let bits = v.to_bits();
                std::mem::forget(v);
                return bits;
            }
            Err(_e) => return Value::null().to_bits(),
        }
    }

    // Try user function from registry
    let ctx_ref = unsafe { &*ctx };
    if let Some(fn_idx) = ctx_ref.funcs.get_index(name) {
        let result = futures::executor::block_on(async {
            let mut exec = crate::runtime::exec::Executor::new_fast(
                std::sync::Arc::new(ctx_ref.funcs.clone()),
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
            Err(_) => return Value::null().to_bits(),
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

    let ctx_ref = unsafe { &*ctx };

    let result = futures::executor::block_on(async {
        let mut exec = crate::runtime::exec::Executor::new_fast(
            std::sync::Arc::new(ctx_ref.funcs.clone()),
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
        Err(_) => Value::null().to_bits(),
    }
}

// ── String interpolation trampoline ─────────────────────────────────

/// Concatenate N NaN-boxed Values into a single string Value.
/// Each part is stringify()'d and appended.
/// Signature: `fn(ctx, parts_ptr: *const u64, count: u32) -> u64`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_concat_strings(
    _ctx: *mut JitContext,
    parts: *const u64,
    count: u32,
) -> u64 {
    let mut result = String::new();
    for i in 0..count as usize {
        let val = ManuallyDrop::new(Value::from_bits(unsafe { *parts.add(i) }));
        result.push_str(&val.stringify());
    }
    let val = Value::str(&result);
    let bits = val.to_bits();
    std::mem::forget(val);
    bits
}
