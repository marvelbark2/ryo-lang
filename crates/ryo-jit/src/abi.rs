//! ABI definitions for the JIT ↔ runtime boundary.
//!
//! All JIT-compiled functions receive and return raw `u64` values
//! (NaN-boxed `Value` bits). The JitContext pointer is passed as the
//! first argument so trampolines can access the function registry,
//! globals, params, etc.

use cranelift_codegen::ir::{self, AbiParam, types};

/// The Cranelift calling convention signature for a JIT-compiled route handler:
///
///   `fn(ctx: *mut JitContext, args: *const u64, nargs: u32) -> u64`
///
/// - `ctx`:   pointer to the per-request JitContext
/// - `args`:  pointer to an array of NaN-boxed argument values
/// - `nargs`: number of arguments
/// - returns: NaN-boxed Value result
pub fn jit_fn_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx: *mut JitContext
    sig.params.push(AbiParam::new(pointer_type)); // args: *const u64
    sig.params.push(AbiParam::new(types::I32)); // nargs: u32
    sig.returns.push(AbiParam::new(types::I64)); // return: u64 (NaN-boxed Value)
    sig
}

/// Signature for runtime trampolines that take (ctx, a, b) → u64.
pub fn binary_op_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I64)); // lhs: u64
    sig.params.push(AbiParam::new(types::I64)); // rhs: u64
    sig.returns.push(AbiParam::new(types::I64)); // result: u64
    sig
}

/// Signature for runtime function calls:
///   `fn(ctx: *mut JitContext, fn_idx: u32, args: *const u64, nargs: u32) -> u64`
pub fn call_fn_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I32)); // fn_idx
    sig.params.push(AbiParam::new(pointer_type)); // args: *const u64
    sig.params.push(AbiParam::new(types::I32)); // nargs
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// Signature for method calls (string-based dispatch):
///   `fn(ctx: *mut JitContext, receiver: u64, method_name: *const u8, name_len: u32,
///       args: *const u64, nargs: u32) -> u64`
pub fn call_method_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I64)); // receiver
    sig.params.push(AbiParam::new(pointer_type)); // method_name: *const u8
    sig.params.push(AbiParam::new(types::I32)); // name_len
    sig.params.push(AbiParam::new(pointer_type)); // args: *const u64
    sig.params.push(AbiParam::new(types::I32)); // nargs
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// Signature for method calls (numeric MethodId dispatch):
///   `fn(ctx: *mut JitContext, receiver: u64, method_id: u32,
///       args: *const u64, nargs: u32) -> u64`
pub fn call_method_id_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I64)); // receiver
    sig.params.push(AbiParam::new(types::I32)); // method_id
    sig.params.push(AbiParam::new(pointer_type)); // args: *const u64
    sig.params.push(AbiParam::new(types::I32)); // nargs
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// Signature for rt_make_string:
///   `fn(ctx, ptr: *const u8, len: u32) -> u64`
pub fn make_string_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(pointer_type)); // ptr: *const u8
    sig.params.push(AbiParam::new(types::I32)); // len
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// Signature for rt_make_list:
///   `fn(ctx, vals_ptr: *const u64, count: u32) -> u64`
pub fn make_list_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(pointer_type)); // vals: *const u64
    sig.params.push(AbiParam::new(types::I32)); // count
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// Signature for rt_make_map:
///   `fn(ctx, keys_ptr: *const u64, vals_ptr: *const u64, count: u32) -> u64`
pub fn make_map_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(pointer_type)); // keys: *const u64
    sig.params.push(AbiParam::new(pointer_type)); // vals: *const u64
    sig.params.push(AbiParam::new(types::I32)); // count
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// Signature for rt_get_member:
///   `fn(ctx, obj: u64, name_ptr: *const u8, name_len: u32) -> u64`
pub fn get_member_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I64)); // obj
    sig.params.push(AbiParam::new(pointer_type)); // name_ptr
    sig.params.push(AbiParam::new(types::I32)); // name_len
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// Signature for rt_get_member_idx (positional field access on small maps):
///   `fn(ctx, obj: u64, field_idx: u32) -> u64`
pub fn get_member_idx_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I64)); // obj
    sig.params.push(AbiParam::new(types::I32)); // field_idx
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// Signature for rt_get_index:
///   `fn(ctx, obj: u64, idx: u64) -> u64`
pub fn get_index_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I64)); // obj
    sig.params.push(AbiParam::new(types::I64)); // idx
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// Signature for rt_call_builtin:
///   `fn(ctx, name_ptr: *const u8, name_len: u32, args_ptr: *const u64, nargs: u32) -> u64`
pub fn call_builtin_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(pointer_type)); // name_ptr
    sig.params.push(AbiParam::new(types::I32)); // name_len
    sig.params.push(AbiParam::new(pointer_type)); // args: *const u64
    sig.params.push(AbiParam::new(types::I32)); // nargs
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// Signature for rt_concat_strings:
///   `fn(ctx, parts_ptr: *const u64, count: u32) -> u64`
pub fn concat_strings_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(pointer_type)); // parts: *const u64
    sig.params.push(AbiParam::new(types::I32)); // count
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// Signature for rt_iter_len:
///   `fn(ctx, iterable: u64) -> i32`
pub fn iter_len_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I64)); // iterable
    sig.returns.push(AbiParam::new(types::I32)); // length
    sig
}

/// Signature for rt_iter_get:
///   `fn(ctx, iterable: u64, index: i32) -> u64`
pub fn iter_get_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I64)); // iterable
    sig.params.push(AbiParam::new(types::I32)); // index
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// Signature for rt_struct_init:
///   `fn(ctx, name_ptr, name_len, keys_ptr, vals_ptr, count) -> u64`
pub fn struct_init_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(pointer_type)); // name_ptr
    sig.params.push(AbiParam::new(types::I32)); // name_len
    sig.params.push(AbiParam::new(pointer_type)); // keys_ptr
    sig.params.push(AbiParam::new(pointer_type)); // vals_ptr
    sig.params.push(AbiParam::new(types::I32)); // count
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// Signature for rt_field_assign:
///   `fn(ctx, obj: u64, field_ptr, field_len, val: u64) -> u64`
pub fn field_assign_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I64)); // obj
    sig.params.push(AbiParam::new(pointer_type)); // field_ptr
    sig.params.push(AbiParam::new(types::I32)); // field_len
    sig.params.push(AbiParam::new(types::I64)); // val
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// Signature for rt_index_assign:
///   `fn(ctx, obj: u64, idx: u64, val: u64) -> u64`
pub fn index_assign_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I64)); // obj
    sig.params.push(AbiParam::new(types::I64)); // idx
    sig.params.push(AbiParam::new(types::I64)); // val
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// Signature for rt_set_header:
///   `fn(ctx, key_ptr, key_len, val: u64) -> u64`
pub fn set_header_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(pointer_type)); // key_ptr
    sig.params.push(AbiParam::new(types::I32)); // key_len
    sig.params.push(AbiParam::new(types::I64)); // val
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// Signature for rt_set_cookie:
///   `fn(ctx, name_ptr, name_len, val: u64) -> u64`
pub fn set_cookie_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(pointer_type)); // name_ptr
    sig.params.push(AbiParam::new(types::I32)); // name_len
    sig.params.push(AbiParam::new(types::I64)); // val
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// Signature for rt_throw:
///   `fn(ctx, val: u64) -> u64`
pub fn throw_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I64)); // val
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// Signature for rt_check_thrown / rt_clear_thrown:
///   `fn(ctx) -> u64`
pub fn check_thrown_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.returns.push(AbiParam::new(types::I64)); // thrown bits (0 = none)
    sig
}

/// Signature for rt_match_eq (same as binary_op):
///   `fn(ctx, a: u64, b: u64) -> u64`
pub fn match_eq_signature(pointer_type: ir::Type) -> ir::Signature {
    binary_op_signature(pointer_type)
}

/// Signature for rt_lookup_injected (same as make_string):
///   `fn(ctx, name_ptr: *const u8, name_len: u32) -> u64`
pub fn lookup_injected_signature(pointer_type: ir::Type) -> ir::Signature {
    make_string_signature(pointer_type)
}

/// Direct-argument signature for user functions (JIT→JIT calls only):
///   `fn(ctx: *mut JitContext, arg0: i64, arg1: i64, ...) -> i64`
///
/// Avoids the indirection of passing arguments through a stack array,
/// keeping values in registers across calls.  Used for non-memo user
/// functions; a thin generic wrapper is generated separately for
/// calls from the tree-walk executor.
pub fn direct_fn_signature(pointer_type: ir::Type, arity: usize) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx: *mut JitContext
    for _ in 0..arity {
        sig.params.push(AbiParam::new(types::I64)); // direct arg
    }
    sig.returns.push(AbiParam::new(types::I64)); // return: u64 (NaN-boxed Value)
    sig
}

// ── Specialized bytes method trampolines ────────────────────────────
// These bypass the generic rt_call_method_id dispatch entirely,
// eliminating the MethodId→ValueKind match overhead for hot bytes ops.

/// `fn(ctx, receiver: u64, start: u64, end: u64, scale: u64) -> u64`
/// start/end/scale = NaN-boxed numbers (start/end null = default).
pub fn bytes_to_fixed_decimal_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I64)); // receiver
    sig.params.push(AbiParam::new(types::I64)); // start
    sig.params.push(AbiParam::new(types::I64)); // end
    sig.params.push(AbiParam::new(types::I64)); // scale
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

// ── Raw bytes extraction / construction trampolines ────────────────

/// `fn(ctx, receiver: u64) -> *const u8`
/// Extracts raw pointer from any RyoBytes variant.
pub fn bytes_ptr_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I64)); // receiver
    sig.returns.push(AbiParam::new(pointer_type)); // ptr: *const u8
    sig
}

/// `fn(ctx, receiver: u64) -> u64`
/// Extracts byte length from any RyoBytes variant.
pub fn bytes_len_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I64)); // receiver
    sig.returns.push(AbiParam::new(types::I64)); // len as u64
    sig
}

/// `fn(ctx, ptr: *const u8, len: u64) -> u64`
/// Copies bytes from (ptr, len) into a new Value::bytes.
pub fn make_bytes_copy_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(pointer_type)); // ptr
    sig.params.push(AbiParam::new(types::I64)); // len
    sig.returns.push(AbiParam::new(types::I64)); // result bits
    sig
}

// ── Typed method trampoline signatures ─────────────────────────────

/// Unary typed method: `fn(ctx, receiver: u64) -> u64`
/// Used by: str.len, str.trim, str.to_upper, str.to_lower,
///          list.len, list.is_empty, list.first, list.last, list.reverse,
///          map.len, map.is_empty, map.keys, map.values
pub fn typed_method_unary_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I64)); // receiver
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// Binary typed method: `fn(ctx, receiver: u64, arg: u64) -> u64`
/// Used by: str.contains, str.starts_with, str.ends_with, str.split,
///          list.contains, list.join, map.has
pub fn typed_method_binary_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I64)); // receiver
    sig.params.push(AbiParam::new(types::I64)); // arg
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// Ternary typed method: `fn(ctx, receiver: u64, arg1: u64, arg2: u64) -> u64`
/// Used by: str.replace
pub fn typed_method_ternary_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I64)); // receiver
    sig.params.push(AbiParam::new(types::I64)); // arg1
    sig.params.push(AbiParam::new(types::I64)); // arg2
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

// ── Config service dispatch trampoline ────────────────────────────────

/// `fn(ctx, kind_ptr, kind_len, config_name_ptr, config_name_len,
///     method_ptr, method_len, args_ptr, nargs) -> u64`
pub fn config_dispatch_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(pointer_type)); // kind_ptr
    sig.params.push(AbiParam::new(types::I32)); // kind_len
    sig.params.push(AbiParam::new(pointer_type)); // config_name_ptr
    sig.params.push(AbiParam::new(types::I32)); // config_name_len
    sig.params.push(AbiParam::new(pointer_type)); // method_ptr
    sig.params.push(AbiParam::new(types::I32)); // method_len
    sig.params.push(AbiParam::new(pointer_type)); // args_ptr: *const u64
    sig.params.push(AbiParam::new(types::I32)); // nargs
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

// ── Parallel execution trampoline ─────────────────────────────────────

/// `fn(bits: u64)` — drop a NaN-boxed Value (decrement refcount if heap).
pub fn drop_value_signature() -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(types::I64)); // bits
    sig
}

/// `fn(bits: u64) -> u64` — clone a NaN-boxed Value (increment refcount if
/// Arc-heap; no-op for numbers/arena), returning the same bits. Used by inline
/// struct slot reads/writes to keep ownership balanced.
pub fn clone_value_signature() -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(types::I64)); // bits
    sig.returns.push(AbiParam::new(types::I64)); // same bits
    sig
}

/// `fn(ctx, query_id: u32, params_ptr: *const u64, nparams: u32) -> u64`
/// Direct compiled-query execution — bypasses generic config dispatch.
pub fn db_exec_compiled_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I32)); // query_id
    sig.params.push(AbiParam::new(pointer_type)); // params_ptr: *const u64
    sig.params.push(AbiParam::new(types::I32)); // nparams
    sig.returns.push(AbiParam::new(types::I64)); // result
    sig
}

/// `fn(ctx, query_id: u32, params_ptr: *const u64, nparams: u32, resume_id: u32) -> u64`
/// Records the pending DB query + resume point, returns the JIT_SUSPENDED sentinel.
pub fn suspend_for_db_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I32)); // query_id
    sig.params.push(AbiParam::new(pointer_type)); // params_ptr: *const u64
    sig.params.push(AbiParam::new(types::I32)); // nparams
    sig.params.push(AbiParam::new(types::I32)); // resume_id
    sig.returns.push(AbiParam::new(types::I64)); // sentinel
    sig
}

/// `fn(ctx) -> u64` — reads ctx.resume_point (used by entry dispatch + result load).
pub fn ctx_to_u64_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.returns.push(AbiParam::new(types::I64));
    sig
}

/// `fn(ctx, slot_idx: u32, value: u64) -> u64` — spill one local to ctx.spill_slots.
pub fn spill_local_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I32)); // slot_idx
    sig.params.push(AbiParam::new(types::I64)); // value
    sig.returns.push(AbiParam::new(types::I64));
    sig
}

/// `fn(ctx, slot_idx: u32) -> u64` — restore one local from ctx.spill_slots.
pub fn restore_local_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I32)); // slot_idx
    sig.returns.push(AbiParam::new(types::I64));
    sig
}

/// `fn(ctx, resume_id: u32) -> u64` — push a caller frame's resume id onto the
/// cross-frame resume stack; returns the JIT_SUSPENDED sentinel.
pub fn push_resume_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I32)); // resume_id
    sig.returns.push(AbiParam::new(types::I64)); // sentinel
    sig
}

/// `fn(ctx, value: u64) -> u64` — push one spilled local onto the spill stack.
pub fn spill_push_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I64)); // value
    sig.returns.push(AbiParam::new(types::I64));
    sig
}

/// `fn(ctx, group_idx, spill_ptr, spill_count, results_ptr) -> u64`
pub fn parallel_exec_signature(pointer_type: ir::Type) -> ir::Signature {
    let mut sig = ir::Signature::new(cranelift_codegen::isa::CallConv::SystemV);
    sig.params.push(AbiParam::new(pointer_type)); // ctx
    sig.params.push(AbiParam::new(types::I32)); // group_idx
    sig.params.push(AbiParam::new(pointer_type)); // spill_ptr: *const u64
    sig.params.push(AbiParam::new(types::I32)); // spill_count
    sig.params.push(AbiParam::new(pointer_type)); // results_ptr: *mut u64
    sig.returns.push(AbiParam::new(types::I64)); // 0 = ok, nonzero = thrown
    sig
}
