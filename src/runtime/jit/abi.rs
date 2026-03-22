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

/// Signature for method calls:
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
