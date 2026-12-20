//! AST → Cranelift IR lowering.
//!
//! Translates a `FnExpr` into native code via Cranelift's `FunctionBuilder`.
//! Expressions that can't be compiled (streams, parallel, events, etc.)
//! cause the function to bail with `JitError::Unsupported`, signaling the
//! caller to fall back to the tree-walk executor for that route.

use std::collections::{HashMap, HashSet};

use cranelift_codegen::ir::{self, BlockArg, InstBuilder, MemFlags, types};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::JITModule;
use cranelift_module::{FuncId, Linkage, Module};

use ryo_compiler::ast::*;
use ryo_value::method::MethodId;
use ryo_value::value::Value;

/// Compile-time type tag for JIT variables. When a variable's type is known
/// statically (from a type annotation or expression inference), method calls
/// on it can be inlined directly into Cranelift IR — bypassing the
/// `rt_call_method_id` trampoline entirely.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VarType {
    Num,
    Str,
    Bool,
    List,
    Map,
    Bytes,
    Any,
}

impl VarType {
    /// Convert an AST type annotation to a JIT VarType.
    pub fn from_type_annotation(ann: &TypeAnnotation) -> Self {
        match ann {
            TypeAnnotation::Int | TypeAnnotation::Float | TypeAnnotation::Num => VarType::Num,
            TypeAnnotation::Str => VarType::Str,
            TypeAnnotation::Bool => VarType::Bool,
            TypeAnnotation::List | TypeAnnotation::Array(_) => VarType::List,
            TypeAnnotation::Map => VarType::Map,
            TypeAnnotation::Bytes => VarType::Bytes,
            _ => VarType::Any,
        }
    }
}

use super::JitFnPtr;
use super::abi;
use super::error::JitError;

/// FuncIds for all typed method trampolines, declared once per module.
struct TypedMethodIds {
    str_len: FuncId,
    str_contains: FuncId,
    str_starts_with: FuncId,
    str_ends_with: FuncId,
    str_trim: FuncId,
    str_to_upper: FuncId,
    str_to_lower: FuncId,
    str_split: FuncId,
    str_replace: FuncId,
    list_len: FuncId,
    list_is_empty: FuncId,
    list_first: FuncId,
    list_last: FuncId,
    list_reverse: FuncId,
    list_contains: FuncId,
    list_join: FuncId,
    map_len: FuncId,
    map_is_empty: FuncId,
    map_has: FuncId,
    map_keys: FuncId,
    map_values: FuncId,
    map_get_key: FuncId,
    map_insert: FuncId,
}

/// Resolved FuncRefs (per-function) for typed method trampolines.
struct TypedMethodRefs {
    str_len: ir::FuncRef,
    str_contains: ir::FuncRef,
    str_starts_with: ir::FuncRef,
    str_ends_with: ir::FuncRef,
    str_trim: ir::FuncRef,
    str_to_upper: ir::FuncRef,
    str_to_lower: ir::FuncRef,
    str_split: ir::FuncRef,
    str_replace: ir::FuncRef,
    list_len: ir::FuncRef,
    list_is_empty: ir::FuncRef,
    list_first: ir::FuncRef,
    list_last: ir::FuncRef,
    list_reverse: ir::FuncRef,
    list_contains: ir::FuncRef,
    list_join: ir::FuncRef,
    map_len: ir::FuncRef,
    map_is_empty: ir::FuncRef,
    map_has: ir::FuncRef,
    map_keys: ir::FuncRef,
    map_values: ir::FuncRef,
    map_get_key: ir::FuncRef,
    map_insert: ir::FuncRef,
}

fn declare_typed_method_trampolines(
    module: &mut impl Module,
    pointer_type: ir::Type,
) -> Result<TypedMethodIds, JitError> {
    let unary = abi::typed_method_unary_signature(pointer_type);
    let binary = abi::typed_method_binary_signature(pointer_type);
    let ternary = abi::typed_method_ternary_signature(pointer_type);
    Ok(TypedMethodIds {
        str_len: module.declare_function("rt_str_len", Linkage::Import, &unary)?,
        str_contains: module.declare_function("rt_str_contains", Linkage::Import, &binary)?,
        str_starts_with: module.declare_function("rt_str_starts_with", Linkage::Import, &binary)?,
        str_ends_with: module.declare_function("rt_str_ends_with", Linkage::Import, &binary)?,
        str_trim: module.declare_function("rt_str_trim", Linkage::Import, &unary)?,
        str_to_upper: module.declare_function("rt_str_to_upper", Linkage::Import, &unary)?,
        str_to_lower: module.declare_function("rt_str_to_lower", Linkage::Import, &unary)?,
        str_split: module.declare_function("rt_str_split", Linkage::Import, &binary)?,
        str_replace: module.declare_function("rt_str_replace", Linkage::Import, &ternary)?,
        list_len: module.declare_function("rt_list_len", Linkage::Import, &unary)?,
        list_is_empty: module.declare_function("rt_list_is_empty", Linkage::Import, &unary)?,
        list_first: module.declare_function("rt_list_first", Linkage::Import, &unary)?,
        list_last: module.declare_function("rt_list_last", Linkage::Import, &unary)?,
        list_reverse: module.declare_function("rt_list_reverse", Linkage::Import, &unary)?,
        list_contains: module.declare_function("rt_list_contains", Linkage::Import, &binary)?,
        list_join: module.declare_function("rt_list_join", Linkage::Import, &binary)?,
        map_len: module.declare_function("rt_map_len", Linkage::Import, &unary)?,
        map_is_empty: module.declare_function("rt_map_is_empty", Linkage::Import, &unary)?,
        map_has: module.declare_function("rt_map_has", Linkage::Import, &binary)?,
        map_keys: module.declare_function("rt_map_keys", Linkage::Import, &unary)?,
        map_values: module.declare_function("rt_map_values", Linkage::Import, &unary)?,
        map_get_key: module.declare_function("rt_map_get_key", Linkage::Import, &binary)?,
        map_insert: module.declare_function("rt_map_insert", Linkage::Import, &ternary)?,
    })
}

fn resolve_typed_method_refs(
    module: &mut impl Module,
    ids: &TypedMethodIds,
    func: &mut ir::Function,
) -> TypedMethodRefs {
    TypedMethodRefs {
        str_len: module.declare_func_in_func(ids.str_len, func),
        str_contains: module.declare_func_in_func(ids.str_contains, func),
        str_starts_with: module.declare_func_in_func(ids.str_starts_with, func),
        str_ends_with: module.declare_func_in_func(ids.str_ends_with, func),
        str_trim: module.declare_func_in_func(ids.str_trim, func),
        str_to_upper: module.declare_func_in_func(ids.str_to_upper, func),
        str_to_lower: module.declare_func_in_func(ids.str_to_lower, func),
        str_split: module.declare_func_in_func(ids.str_split, func),
        str_replace: module.declare_func_in_func(ids.str_replace, func),
        list_len: module.declare_func_in_func(ids.list_len, func),
        list_is_empty: module.declare_func_in_func(ids.list_is_empty, func),
        list_first: module.declare_func_in_func(ids.list_first, func),
        list_last: module.declare_func_in_func(ids.list_last, func),
        list_reverse: module.declare_func_in_func(ids.list_reverse, func),
        list_contains: module.declare_func_in_func(ids.list_contains, func),
        list_join: module.declare_func_in_func(ids.list_join, func),
        map_len: module.declare_func_in_func(ids.map_len, func),
        map_is_empty: module.declare_func_in_func(ids.map_is_empty, func),
        map_has: module.declare_func_in_func(ids.map_has, func),
        map_keys: module.declare_func_in_func(ids.map_keys, func),
        map_values: module.declare_func_in_func(ids.map_values, func),
        map_get_key: module.declare_func_in_func(ids.map_get_key, func),
        map_insert: module.declare_func_in_func(ids.map_insert, func),
    }
}

/// Compile a single FnExpr (route handler) to a native function pointer.
pub fn compile_fn_expr(module: &mut JITModule, fn_expr: &FnExpr) -> Result<JitFnPtr, JitError> {
    let pointer_type = module.target_config().pointer_type();
    let sig = abi::jit_fn_signature(pointer_type);

    let func_name = format!("route_{:x}_{:x}", fn_expr.span.start, fn_expr.span.end);
    let func_id = module.declare_function(&func_name, Linkage::Local, &sig)?;
    let rt_ids = declare_runtime_ids(module, pointer_type)?;

    let mut ctx = module.make_context();
    ctx.func.signature = sig;

    let mut fb_ctx = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);

    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);

    let ctx_ptr = builder.block_params(entry)[0];
    let args_ptr = builder.block_params(entry)[1];

    let mut locals: HashMap<String, Variable> = HashMap::new();
    for (i, param) in fn_expr.params.iter().enumerate() {
        let var = builder.declare_var(types::I64);
        let offset = (i * 8) as i32;
        let val = builder
            .ins()
            .load(types::I64, MemFlags::trusted(), args_ptr, offset);
        builder.def_var(var, val);
        locals.insert(param.name.clone(), var);
    }

    let rt_refs = resolve_runtime_refs(module, &rt_ids, builder.func);

    let empty_user_fns: HashMap<String, ir::FuncRef> = HashMap::new();
    let empty_user_fn_arities: HashMap<String, usize> = HashMap::new();
    let empty_memo_fns: HashMap<String, usize> = HashMap::new();
    let empty_inlinable: HashMap<String, (Vec<Param>, Block)> = HashMap::new();
    let empty_numeric_fns: HashSet<String> = HashSet::new();
    let empty_struct_field_order: HashMap<String, Vec<String>> = HashMap::new();
    let mut parallel_groups_scratch = Vec::new();
    let mut compiled_queries_scratch = Vec::new();
    let mut compiler = FnCompiler {
        builder: &mut builder,
        locals: &mut locals,
        ctx_ptr,
        rt: &rt_refs,
        pointer_type,
        user_fn_refs: &empty_user_fns,
        user_fn_arities: &empty_user_fn_arities,
        memo_fn_indices: &empty_memo_fns,
        inlinable_fns: &empty_inlinable,
        inline_depth: 0,
        numeric_fns: &empty_numeric_fns,
        break_block: None,
        continue_block: None,
        return_merge: None,
        local_types: HashMap::new(),
        f64_locals: HashSet::new(),
        throw_target: None,
        map_field_layouts: HashMap::new(),
        struct_field_order: &empty_struct_field_order,
        struct_locals: HashMap::new(),
        scalar_fields: HashMap::new(),
        sroa_return_fields: None,
        last_sroa_fields: None,
        parallel_groups: &mut parallel_groups_scratch,
        compiled_queries: &mut compiled_queries_scratch,
        query_registry: None,
        config_ns_origins: HashMap::new(),
        suspend_mode: false,
        resume_blocks: Vec::new(),
    };

    let result = compiler.compile_block(&fn_expr.body)?;
    compiler.builder.ins().return_(&[result]);
    builder.finalize();

    module
        .define_function(func_id, &mut ctx)
        .map_err(|e| JitError::Codegen(e.to_string()))?;

    module.clear_context(&mut ctx);
    module
        .finalize_definitions()
        .map_err(|e| JitError::Codegen(e.to_string()))?;

    let code_ptr = module.get_finalized_function(func_id);
    let fn_ptr: JitFnPtr = unsafe { std::mem::transmute(code_ptr) };

    Ok(fn_ptr)
}

/// FuncIds for all runtime trampolines, declared once per JIT module.
struct RuntimeIds {
    add: FuncId,
    eq: FuncId,
    call_memo: FuncId,
    make_string: FuncId,
    make_list: FuncId,
    make_map: FuncId,
    get_member: FuncId,
    get_member_idx: FuncId,
    get_index: FuncId,
    call_builtin: FuncId,
    call_method: FuncId,
    call_method_id: FuncId,
    concat_strings: FuncId,
    iter_len: FuncId,
    iter_get: FuncId,
    struct_init: FuncId,
    field_assign: FuncId,
    index_assign: FuncId,
    set_header: FuncId,
    set_cookie: FuncId,
    throw: FuncId,
    check_thrown: FuncId,
    clear_thrown: FuncId,
    match_eq: FuncId,
    lookup_injected: FuncId,
    bytes_to_fixed_decimal: FuncId,
    bytes_slice: FuncId,
    bytes_ptr: FuncId,
    bytes_len: FuncId,
    get_state: FuncId,
    config_dispatch: FuncId,
    make_config_ns: FuncId,
    suspend_for_db: FuncId,
    load_db_result: FuncId,
    spill_local: FuncId,
    restore_local: FuncId,
    pop_resume: FuncId,
    spill_push: FuncId,
    spill_pop: FuncId,
    parallel_exec: FuncId,
    drop_value: FuncId,
    clone_value: FuncId,
    typed_methods: TypedMethodIds,
}

fn declare_runtime_ids(
    module: &mut impl Module,
    pointer_type: ir::Type,
) -> Result<RuntimeIds, JitError> {
    let binop_sig = abi::binary_op_signature(pointer_type);
    Ok(RuntimeIds {
        add: module.declare_function("rt_value_add", Linkage::Import, &binop_sig)?,
        eq: module.declare_function("rt_value_eq", Linkage::Import, &binop_sig)?,
        call_memo: module.declare_function(
            "rt_call_memo",
            Linkage::Import,
            &abi::call_fn_signature(pointer_type),
        )?,
        make_string: module.declare_function(
            "rt_make_string",
            Linkage::Import,
            &abi::make_string_signature(pointer_type),
        )?,
        make_list: module.declare_function(
            "rt_make_list",
            Linkage::Import,
            &abi::make_list_signature(pointer_type),
        )?,
        make_map: module.declare_function(
            "rt_make_map",
            Linkage::Import,
            &abi::make_map_signature(pointer_type),
        )?,
        get_member: module.declare_function(
            "rt_get_member",
            Linkage::Import,
            &abi::get_member_signature(pointer_type),
        )?,
        get_member_idx: module.declare_function(
            "rt_get_member_idx",
            Linkage::Import,
            &abi::get_member_idx_signature(pointer_type),
        )?,
        get_index: module.declare_function(
            "rt_get_index",
            Linkage::Import,
            &abi::get_index_signature(pointer_type),
        )?,
        call_builtin: module.declare_function(
            "rt_call_builtin",
            Linkage::Import,
            &abi::call_builtin_signature(pointer_type),
        )?,
        call_method: module.declare_function(
            "rt_call_method",
            Linkage::Import,
            &abi::call_method_signature(pointer_type),
        )?,
        call_method_id: module.declare_function(
            "rt_call_method_id",
            Linkage::Import,
            &abi::call_method_id_signature(pointer_type),
        )?,
        concat_strings: module.declare_function(
            "rt_concat_strings",
            Linkage::Import,
            &abi::concat_strings_signature(pointer_type),
        )?,
        iter_len: module.declare_function(
            "rt_iter_len",
            Linkage::Import,
            &abi::iter_len_signature(pointer_type),
        )?,
        iter_get: module.declare_function(
            "rt_iter_get",
            Linkage::Import,
            &abi::iter_get_signature(pointer_type),
        )?,
        struct_init: module.declare_function(
            "rt_struct_init",
            Linkage::Import,
            &abi::struct_init_signature(pointer_type),
        )?,
        field_assign: module.declare_function(
            "rt_field_assign",
            Linkage::Import,
            &abi::field_assign_signature(pointer_type),
        )?,
        index_assign: module.declare_function(
            "rt_index_assign",
            Linkage::Import,
            &abi::index_assign_signature(pointer_type),
        )?,
        set_header: module.declare_function(
            "rt_set_header",
            Linkage::Import,
            &abi::set_header_signature(pointer_type),
        )?,
        set_cookie: module.declare_function(
            "rt_set_cookie",
            Linkage::Import,
            &abi::set_cookie_signature(pointer_type),
        )?,
        throw: module.declare_function(
            "rt_throw",
            Linkage::Import,
            &abi::throw_signature(pointer_type),
        )?,
        check_thrown: module.declare_function(
            "rt_check_thrown",
            Linkage::Import,
            &abi::check_thrown_signature(pointer_type),
        )?,
        clear_thrown: module.declare_function(
            "rt_clear_thrown",
            Linkage::Import,
            &abi::check_thrown_signature(pointer_type),
        )?,
        match_eq: module.declare_function(
            "rt_match_eq",
            Linkage::Import,
            &abi::match_eq_signature(pointer_type),
        )?,
        lookup_injected: module.declare_function(
            "rt_lookup_injected",
            Linkage::Import,
            &abi::lookup_injected_signature(pointer_type),
        )?,
        bytes_to_fixed_decimal: module.declare_function(
            "rt_bytes_to_fixed_decimal",
            Linkage::Import,
            &abi::bytes_to_fixed_decimal_signature(pointer_type),
        )?,
        bytes_slice: module.declare_function(
            "rt_bytes_slice",
            Linkage::Import,
            &abi::typed_method_ternary_signature(pointer_type),
        )?,
        bytes_ptr: module.declare_function(
            "rt_bytes_ptr",
            Linkage::Import,
            &abi::bytes_ptr_signature(pointer_type),
        )?,
        bytes_len: module.declare_function(
            "rt_bytes_len",
            Linkage::Import,
            &abi::bytes_len_signature(pointer_type),
        )?,
        get_state: module.declare_function(
            "rt_get_state",
            Linkage::Import,
            &abi::check_thrown_signature(pointer_type),
        )?,
        config_dispatch: module.declare_function(
            "rt_config_dispatch",
            Linkage::Import,
            &abi::config_dispatch_signature(pointer_type),
        )?,
        make_config_ns: module.declare_function(
            "rt_make_config_ns",
            Linkage::Import,
            &abi::make_string_signature(pointer_type),
        )?,
        suspend_for_db: module.declare_function(
            "rt_suspend_for_db",
            Linkage::Import,
            &abi::suspend_for_db_signature(pointer_type),
        )?,
        load_db_result: module.declare_function(
            "rt_load_db_result",
            Linkage::Import,
            &abi::ctx_to_u64_signature(pointer_type),
        )?,
        spill_local: module.declare_function(
            "rt_spill_local",
            Linkage::Import,
            &abi::spill_local_signature(pointer_type),
        )?,
        restore_local: module.declare_function(
            "rt_restore_local",
            Linkage::Import,
            &abi::restore_local_signature(pointer_type),
        )?,
        pop_resume: module.declare_function(
            "rt_pop_resume",
            Linkage::Import,
            &abi::ctx_to_u64_signature(pointer_type),
        )?,
        spill_push: module.declare_function(
            "rt_spill_push",
            Linkage::Import,
            &abi::spill_push_signature(pointer_type),
        )?,
        spill_pop: module.declare_function(
            "rt_spill_pop",
            Linkage::Import,
            &abi::ctx_to_u64_signature(pointer_type),
        )?,
        parallel_exec: module.declare_function(
            "rt_parallel_exec",
            Linkage::Import,
            &abi::parallel_exec_signature(pointer_type),
        )?,
        drop_value: module.declare_function(
            "rt_drop_value",
            Linkage::Import,
            &abi::drop_value_signature(),
        )?,
        clone_value: module.declare_function(
            "rt_clone_value",
            Linkage::Import,
            &abi::clone_value_signature(),
        )?,
        typed_methods: declare_typed_method_trampolines(module, pointer_type)?,
    })
}

/// Resolve all RuntimeIds into per-function FuncRefs.
fn resolve_runtime_refs(
    module: &mut impl Module,
    ids: &RuntimeIds,
    func: &mut ir::Function,
) -> RuntimeRefs {
    let typed = resolve_typed_method_refs(module, &ids.typed_methods, func);
    RuntimeRefs {
        add: module.declare_func_in_func(ids.add, func),
        eq: module.declare_func_in_func(ids.eq, func),
        call_memo: module.declare_func_in_func(ids.call_memo, func),
        make_string: module.declare_func_in_func(ids.make_string, func),
        make_list: module.declare_func_in_func(ids.make_list, func),
        make_map: module.declare_func_in_func(ids.make_map, func),
        get_member: module.declare_func_in_func(ids.get_member, func),
        get_member_idx: module.declare_func_in_func(ids.get_member_idx, func),
        get_index: module.declare_func_in_func(ids.get_index, func),
        call_builtin: module.declare_func_in_func(ids.call_builtin, func),
        call_method: module.declare_func_in_func(ids.call_method, func),
        call_method_id: module.declare_func_in_func(ids.call_method_id, func),
        concat_strings: module.declare_func_in_func(ids.concat_strings, func),
        iter_len: module.declare_func_in_func(ids.iter_len, func),
        iter_get: module.declare_func_in_func(ids.iter_get, func),
        struct_init: module.declare_func_in_func(ids.struct_init, func),
        field_assign: module.declare_func_in_func(ids.field_assign, func),
        index_assign: module.declare_func_in_func(ids.index_assign, func),
        set_header: module.declare_func_in_func(ids.set_header, func),
        set_cookie: module.declare_func_in_func(ids.set_cookie, func),
        throw: module.declare_func_in_func(ids.throw, func),
        check_thrown: module.declare_func_in_func(ids.check_thrown, func),
        clear_thrown: module.declare_func_in_func(ids.clear_thrown, func),
        match_eq: module.declare_func_in_func(ids.match_eq, func),
        lookup_injected: module.declare_func_in_func(ids.lookup_injected, func),
        bytes_to_fixed_decimal: module.declare_func_in_func(ids.bytes_to_fixed_decimal, func),
        bytes_slice: module.declare_func_in_func(ids.bytes_slice, func),
        bytes_ptr: module.declare_func_in_func(ids.bytes_ptr, func),
        bytes_len: module.declare_func_in_func(ids.bytes_len, func),
        get_state: module.declare_func_in_func(ids.get_state, func),
        config_dispatch: module.declare_func_in_func(ids.config_dispatch, func),
        make_config_ns: module.declare_func_in_func(ids.make_config_ns, func),
        suspend_for_db: module.declare_func_in_func(ids.suspend_for_db, func),
        load_db_result: module.declare_func_in_func(ids.load_db_result, func),
        spill_local: module.declare_func_in_func(ids.spill_local, func),
        restore_local: module.declare_func_in_func(ids.restore_local, func),
        pop_resume: module.declare_func_in_func(ids.pop_resume, func),
        spill_push: module.declare_func_in_func(ids.spill_push, func),
        spill_pop: module.declare_func_in_func(ids.spill_pop, func),
        parallel_exec: module.declare_func_in_func(ids.parallel_exec, func),
        drop_value: module.declare_func_in_func(ids.drop_value, func),
        clone_value: module.declare_func_in_func(ids.clone_value, func),
        str_len: typed.str_len,
        str_contains: typed.str_contains,
        str_starts_with: typed.str_starts_with,
        str_ends_with: typed.str_ends_with,
        str_trim: typed.str_trim,
        str_to_upper: typed.str_to_upper,
        str_to_lower: typed.str_to_lower,
        str_split: typed.str_split,
        str_replace: typed.str_replace,
        list_len: typed.list_len,
        list_is_empty: typed.list_is_empty,
        list_first: typed.list_first,
        list_last: typed.list_last,
        list_reverse: typed.list_reverse,
        list_contains: typed.list_contains,
        list_join: typed.list_join,
        map_len: typed.map_len,
        map_is_empty: typed.map_is_empty,
        map_has: typed.map_has,
        map_keys: typed.map_keys,
        map_values: typed.map_values,
        map_get_key: typed.map_get_key,
        map_insert: typed.map_insert,
    }
}

/// References to imported runtime trampoline functions (per-function scope).
struct RuntimeRefs {
    add: ir::FuncRef,
    eq: ir::FuncRef,
    call_memo: ir::FuncRef,
    make_string: ir::FuncRef,
    make_list: ir::FuncRef,
    make_map: ir::FuncRef,
    get_member: ir::FuncRef,
    get_member_idx: ir::FuncRef,
    get_index: ir::FuncRef,
    call_builtin: ir::FuncRef,
    call_method: ir::FuncRef,
    call_method_id: ir::FuncRef,
    concat_strings: ir::FuncRef,
    iter_len: ir::FuncRef,
    iter_get: ir::FuncRef,
    struct_init: ir::FuncRef,
    field_assign: ir::FuncRef,
    index_assign: ir::FuncRef,
    set_header: ir::FuncRef,
    set_cookie: ir::FuncRef,
    throw: ir::FuncRef,
    check_thrown: ir::FuncRef,
    clear_thrown: ir::FuncRef,
    match_eq: ir::FuncRef,
    lookup_injected: ir::FuncRef,
    bytes_to_fixed_decimal: ir::FuncRef,
    bytes_slice: ir::FuncRef,
    bytes_ptr: ir::FuncRef,
    bytes_len: ir::FuncRef,
    get_state: ir::FuncRef,
    config_dispatch: ir::FuncRef,
    make_config_ns: ir::FuncRef,
    suspend_for_db: ir::FuncRef,
    load_db_result: ir::FuncRef,
    spill_local: ir::FuncRef,
    restore_local: ir::FuncRef,
    pop_resume: ir::FuncRef,
    spill_push: ir::FuncRef,
    spill_pop: ir::FuncRef,
    parallel_exec: ir::FuncRef,
    drop_value: ir::FuncRef,
    clone_value: ir::FuncRef,
    // Typed method trampolines — bypass generic rt_call_method_id dispatch
    str_len: ir::FuncRef,
    str_contains: ir::FuncRef,
    str_starts_with: ir::FuncRef,
    str_ends_with: ir::FuncRef,
    str_trim: ir::FuncRef,
    str_to_upper: ir::FuncRef,
    str_to_lower: ir::FuncRef,
    str_split: ir::FuncRef,
    str_replace: ir::FuncRef,
    list_len: ir::FuncRef,
    list_is_empty: ir::FuncRef,
    list_first: ir::FuncRef,
    list_last: ir::FuncRef,
    list_reverse: ir::FuncRef,
    list_contains: ir::FuncRef,
    list_join: ir::FuncRef,
    map_len: ir::FuncRef,
    map_is_empty: ir::FuncRef,
    map_has: ir::FuncRef,
    map_keys: ir::FuncRef,
    map_values: ir::FuncRef,
    map_get_key: ir::FuncRef,
    map_insert: ir::FuncRef,
}

/// Stateful compiler for a single function body.
struct FnCompiler<'a, 'b> {
    builder: &'a mut FunctionBuilder<'b>,
    locals: &'a mut HashMap<String, Variable>,
    ctx_ptr: ir::Value,
    rt: &'a RuntimeRefs,
    pointer_type: ir::Type,
    /// JIT-compiled user function refs for direct native calls.
    user_fn_refs: &'a HashMap<String, ir::FuncRef>,
    /// Non-memo user function name → arity (for direct-arg calling convention).
    user_fn_arities: &'a HashMap<String, usize>,
    /// Memo function name → fn_idx (calls routed through rt_call_memo).
    memo_fn_indices: &'a HashMap<String, usize>,
    /// Small user functions eligible for inlining: name → (params, body).
    inlinable_fns: &'a HashMap<String, (Vec<Param>, Block)>,
    /// Current inlining depth (prevents recursive blowup).
    inline_depth: u8,
    /// User functions proven to only return numeric values.
    numeric_fns: &'a HashSet<String>,
    /// Target block for `break` statements (exit of enclosing loop).
    break_block: Option<ir::Block>,
    /// Target block for `continue` statements (header of enclosing loop).
    continue_block: Option<ir::Block>,
    /// When inlining a function with `return` stmts, `return` jumps here
    /// instead of emitting a Cranelift `return` instruction.
    return_merge: Option<ir::Block>,
    /// Compile-time type of each local variable. `VarType::Num` enables the
    /// inline f64 Add fast-path; other concrete types enable inlining method
    /// calls directly into Cranelift IR (e.g. `.len()` on a known List skips
    /// the `rt_call_method_id` trampoline).
    local_types: HashMap<String, VarType>,
    /// Locals proven to hold only numbers, declared as native `F64` Cranelift
    /// `Variable`s instead of NaN-boxed `I64`. Keeps a counting loop's induction/
    /// accumulator vars in FP registers (fadd/fcmp chain directly) instead of
    /// bitcasting i64↔f64 (an `fmov` register-file crossing) every operation.
    /// Empty when `suspend_mode` is set (the spill path assumes I64 locals).
    f64_locals: HashSet<String>,
    /// Target block when a throw is detected after a call.
    /// `None` → emit early return (propagate throw to caller).
    /// `Some(block)` → jump to catch handler block (inside a `catch` expr).
    throw_target: Option<ir::Block>,
    /// Known map-literal field layouts: variable name → ordered list of field names.
    /// Enables positional field access (`rt_get_member_idx`) instead of string lookup.
    map_field_layouts: HashMap<String, Vec<String>>,
    /// Declared struct field order, by type name (from `funcs.struct_defs`). Lets
    /// the JIT resolve `obj.field` on a known struct local to a slot index.
    struct_field_order: &'a HashMap<String, Vec<String>>,
    /// Locals proven to hold a declared struct of a given type (`let p = Point{…}`
    /// or a `p: Point` param). Sealing (roadmap #3 Move 2) guarantees such a value
    /// is always slot-backed with that type's layout, so field reads lower to a
    /// direct slot index (`rt_get_member_idx`) instead of a name lookup.
    struct_locals: HashMap<String, String>,
    /// SROA: decomposed map-literal fields. variable name → (field name → Cranelift variable).
    /// When a variable has scalar fields, member access resolves to a direct variable read
    /// instead of a trampoline call — eliminating both map allocation and field lookup.
    scalar_fields: HashMap<String, HashMap<String, Variable>>,
    /// Set during inlining when the inlined function's return map literals should be
    /// decomposed into separate merge-block parameters (SROA).
    sroa_return_fields: Option<Vec<String>>,
    /// Populated after an SROA-enabled inline completes. `Stmt::Let` picks this up
    /// and stores it in `scalar_fields` under the let-binding's name.
    last_sroa_fields: Option<HashMap<String, Variable>>,
    /// Accumulates parallel task groups during compilation for storage in JitCache.
    parallel_groups: &'a mut Vec<super::ParallelTaskGroup>,
    /// Accumulates compiled database queries during compilation for storage in JitCache.
    compiled_queries: &'a mut Vec<super::CompiledQuery>,
    /// Phase 4 of the DB plan: optional handle to the program's compile-time
    /// SQL registry. When set, `try_compile_db_query` resolves each literal
    /// SQL call site to its global `query_id` and stores it on the JIT-local
    /// `CompiledQuery`, so the runtime trampoline can route to the Phase 2/3
    /// `_compiled` cache path. `None` means lookups return `None` and the
    /// runtime falls back to the generic dispatch — semantically equivalent.
    query_registry: Option<&'a ryo_compiler::query_registry::QueryRegistry>,
    /// Tracks locals known to hold config namespace resources (e.g. "db" → ("database", "default")).
    /// Propagated through inlining so `db.query_one("SQL", [...])` can bypass generic dispatch.
    config_ns_origins: HashMap<String, (String, String)>,
    /// When true, compiled DB calls emit an async suspend (spill locals,
    /// `rt_suspend_for_db`, return `JIT_SUSPENDED`) + a resume block, instead of
    /// the blocking `rt_db_exec_compiled` call. Only set for handlers the
    /// `classify_route_db` pre-pass proved suspend-safe (top-level statement
    /// position DB calls, no other calls, no control flow).
    suspend_mode: bool,
    /// Resume blocks created at each DB suspension, indexed by `resume_id - 1`.
    /// The entry dispatch routes `ctx.resume_point` to the matching block.
    resume_blocks: Vec<ir::Block>,
}

impl<'a, 'b> FnCompiler<'a, 'b> {
    /// Compile a block of statements. Returns the value of the last expression
    /// or the returned value. Falls back to null if the block is empty.
    fn compile_block(&mut self, block: &Block) -> Result<ir::Value, JitError> {
        let null_bits = Value::null().to_bits();
        let mut last = self.builder.ins().iconst(types::I64, null_bits as i64);

        for stmt in &block.stmts {
            last = self.compile_stmt(stmt)?;
        }

        Ok(last)
    }

    fn compile_stmt(&mut self, stmt: &Stmt) -> Result<ir::Value, JitError> {
        match stmt {
            Stmt::Let { name, init, .. } => {
                // Provably-numeric local → native F64 Variable (no per-op
                // bitcast). The pre-pass guarantees a numeric, non-null init.
                if self.is_f64_local(name) {
                    self.local_types.insert(name.clone(), VarType::Num);
                    let f = self.compile_f64(&init.kind)?;
                    let var = self.builder.declare_var(types::F64);
                    self.builder.def_var(var, f);
                    self.locals.insert(name.clone(), var);
                    return Ok(self.builder.ins().bitcast(types::I64, MemFlags::new(), f));
                }
                // If init is null, this may be a parser-injected placeholder for
                // query params, path params, headers, or cookies. Call the runtime
                // trampoline to look up the real injected value (returns null if
                // no injection exists for this name).
                let val = if matches!(init.kind, ExprKind::Null) {
                    let bytes = name.as_bytes();
                    let ptr_val = self.emit_static_bytes(bytes);
                    let len_val = self.builder.ins().iconst(types::I32, bytes.len() as i64);
                    let call = self
                        .builder
                        .ins()
                        .call(self.rt.lookup_injected, &[self.ctx_ptr, ptr_val, len_val]);
                    self.builder.inst_results(call)[0]
                } else {
                    // Infer type from expression.
                    let vtype = self.infer_expr_type(&init.kind);
                    if vtype != VarType::Any {
                        self.local_types.insert(name.clone(), vtype);
                    }
                    if let ExprKind::Map(entries) = &init.kind {
                        let fields: Vec<String> = entries
                            .iter()
                            .map(|(k, _)| match k {
                                MapKey::Ident(s) | MapKey::Str(s) => s.to_string(),
                            })
                            .collect();
                        self.map_field_layouts.insert(name.clone(), fields);
                    } else if let Some(layout) = self.infer_map_layout(&init.kind) {
                        self.map_field_layouts.insert(name.clone(), layout);
                    }
                    // Track declared-struct locals (`let p = Point { … }`) for the
                    // slot fast path; on any other init, clear stale typing so a
                    // shadowing rebind can't read the old layout.
                    match &init.kind {
                        ExprKind::StructInit(ty, _) if self.struct_field_order.contains_key(ty) => {
                            self.struct_locals.insert(name.clone(), ty.clone());
                        }
                        _ => {
                            self.struct_locals.remove(name);
                        }
                    }
                    self.compile_expr(&init.kind)?
                };
                let var = self.builder.declare_var(types::I64);
                self.builder.def_var(var, val);
                self.locals.insert(name.clone(), var);
                if let Some(field_vars) = self.last_sroa_fields.take() {
                    self.scalar_fields.insert(name.clone(), field_vars);
                }
                Ok(val)
            }
            Stmt::Return { value, .. } => {
                if let Some(ref sroa_fields) = self.sroa_return_fields.clone()
                    && let Some(merge) = self.return_merge {
                        let null_bits = Value::null().to_bits();
                        if matches!(value.kind, ExprKind::Null) {
                            let null_val = self.builder.ins().iconst(types::I64, null_bits as i64);
                            let mut args: Vec<BlockArg> = vec![BlockArg::Value(null_val)];
                            for _ in sroa_fields {
                                args.push(BlockArg::Value(null_val));
                            }
                            self.builder.ins().jump(merge, &args);
                        } else if let ExprKind::Map(ref entries) = value.kind {
                            let sentinel_bits = Value::bool_(true).to_bits();
                            let sentinel =
                                self.builder.ins().iconst(types::I64, sentinel_bits as i64);
                            let mut field_vals = Vec::with_capacity(sroa_fields.len());
                            for field_name in sroa_fields {
                                let val = entries
                                    .iter()
                                    .find(|(k, _)| match k {
                                        MapKey::Ident(s) | MapKey::Str(s) => {
                                            s.as_ref() == field_name
                                        }
                                    })
                                    .map(|(_, v)| self.compile_expr(&v.kind))
                                    .transpose()?
                                    .unwrap_or_else(|| {
                                        self.builder.ins().iconst(types::I64, null_bits as i64)
                                    });
                                field_vals.push(val);
                            }
                            let mut args: Vec<BlockArg> = vec![BlockArg::Value(sentinel)];
                            for v in &field_vals {
                                args.push(BlockArg::Value(*v));
                            }
                            self.builder.ins().jump(merge, &args);
                        } else {
                            let val = self.compile_expr(&value.kind)?;
                            let null_val = self.builder.ins().iconst(types::I64, null_bits as i64);
                            let mut args: Vec<BlockArg> = vec![BlockArg::Value(val)];
                            for _ in sroa_fields {
                                args.push(BlockArg::Value(null_val));
                            }
                            self.builder.ins().jump(merge, &args);
                        }
                        let after = self.builder.create_block();
                        self.builder.switch_to_block(after);
                        self.builder.seal_block(after);
                        return Ok(self.builder.ins().iconst(types::I64, null_bits as i64));
                    }
                let val = self.compile_expr(&value.kind)?;
                if let Some(merge) = self.return_merge {
                    self.builder.ins().jump(merge, &[BlockArg::Value(val)]);
                } else {
                    self.builder.ins().return_(&[val]);
                }
                let after = self.builder.create_block();
                self.builder.switch_to_block(after);
                self.builder.seal_block(after);
                let null_bits = Value::null().to_bits();
                Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
            }
            Stmt::Expr { expr, .. } => self.compile_expr(&expr.kind),
            Stmt::If {
                cond, then_, else_, ..
            } => self.compile_if(cond, then_, else_.as_ref()),
            Stmt::While { cond, body, .. } => self.compile_while(cond, body),
            Stmt::Block(block) => self.compile_block(block),
            Stmt::Break { .. } => {
                if let Some(exit) = self.break_block {
                    self.builder.ins().jump(exit, &[]);
                    let after = self.builder.create_block();
                    self.builder.switch_to_block(after);
                    self.builder.seal_block(after);
                    let null_bits = Value::null().to_bits();
                    Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
                } else {
                    Err(JitError::Unsupported("break outside loop".into()))
                }
            }
            Stmt::Continue { .. } => {
                if let Some(header) = self.continue_block {
                    self.builder.ins().jump(header, &[]);
                    let after = self.builder.create_block();
                    self.builder.switch_to_block(after);
                    self.builder.seal_block(after);
                    let null_bits = Value::null().to_bits();
                    Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
                } else {
                    Err(JitError::Unsupported("continue outside loop".into()))
                }
            }
            Stmt::ForIn {
                variable,
                iterable,
                body,
                ..
            } => self.compile_for_in(variable, iterable, body),
            Stmt::Loop { body, .. } => self.compile_loop(body),
            Stmt::Throw { value, .. } => {
                let val = self.compile_expr(&value.kind)?;
                let _call = self.builder.ins().call(self.rt.throw, &[self.ctx_ptr, val]);

                // Route the throw appropriately:
                if let Some(catch_block) = self.throw_target {
                    // Inside a catch — jump to the handler.
                    self.builder.ins().jump(catch_block, &[]);
                } else if let Some(merge) = self.return_merge {
                    // Inside an inlined function — jump to return merge.
                    let null_bits = Value::null().to_bits();
                    let null_val = self.builder.ins().iconst(types::I64, null_bits as i64);
                    self.builder.ins().jump(merge, &[BlockArg::Value(null_val)]);
                } else {
                    // Top-level — return from the function.
                    let null_bits = Value::null().to_bits();
                    let null_val = self.builder.ins().iconst(types::I64, null_bits as i64);
                    self.builder.ins().return_(&[null_val]);
                }

                let after = self.builder.create_block();
                self.builder.switch_to_block(after);
                self.builder.seal_block(after);
                let null_bits = Value::null().to_bits();
                Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
            }
            Stmt::SetHeaders { fields, .. } => self.compile_set_headers(fields),
            Stmt::SetCookies { entries, .. } => self.compile_set_cookies(entries),
            Stmt::Is { cond, .. } => {
                let cond_val = self.compile_expr(&cond.kind)?;
                // Runtime trampoline returns null for false, non-null for true.
                // Normalize to TAG_TRUE/TAG_FALSE boolean values.
                let tag_true = self
                    .builder
                    .ins()
                    .iconst(types::I64, Value::bool_(true).to_bits() as i64);
                let tag_false = self
                    .builder
                    .ins()
                    .iconst(types::I64, Value::bool_(false).to_bits() as i64);
                let cmp = self
                    .builder
                    .ins()
                    .icmp_imm(ir::condcodes::IntCC::NotEqual, cond_val, 0);
                Ok(self.builder.ins().select(cmp, tag_true, tag_false))
            }
            Stmt::Parallel { tasks, .. } => self.compile_parallel(tasks),
            // Features that always fall back to executor
            Stmt::Emit { .. }
            | Stmt::EmitFrom { .. }
            | Stmt::EmitEvent { .. }
            | Stmt::Defer { .. }
            | Stmt::Assert { .. }
            | Stmt::AssertThrows { .. }
            | Stmt::AssertApprox { .. } => Err(JitError::Unsupported(format!(
                "statement not supported in JIT: {:?}",
                std::mem::discriminant(stmt)
            ))),
        }
    }

    fn compile_expr(&mut self, kind: &ExprKind) -> Result<ir::Value, JitError> {
        match kind {
            ExprKind::Null => {
                let bits = Value::null().to_bits();
                Ok(self.builder.ins().iconst(types::I64, bits as i64))
            }
            ExprKind::Bool(b) => {
                let bits = Value::bool_(*b).to_bits();
                Ok(self.builder.ins().iconst(types::I64, bits as i64))
            }
            ExprKind::Number(n) => {
                let bits = Value::number(*n).to_bits();
                Ok(self.builder.ins().iconst(types::I64, bits as i64))
            }
            ExprKind::Duration(_nanos) => {
                // Duration values require heap allocation — not supported in JIT fast-path.
                Err(JitError::Unsupported(
                    "Duration literals not supported in JIT".into(),
                ))
            }
            ExprKind::Ident(name) => {
                if let Some(&var) = self.locals.get(name.as_str()) {
                    let v = self.builder.use_var(var);
                    if self.is_f64_local(name) {
                        // F64 Variable → box back to NaN-boxed I64 for the
                        // generic value contract (numeric ops read it unboxed
                        // via `compile_f64` instead and skip this).
                        Ok(self.builder.ins().bitcast(types::I64, MemFlags::new(), v))
                    } else {
                        Ok(v)
                    }
                } else if name == "state" {
                    let call = self.builder.ins().call(self.rt.get_state, &[self.ctx_ptr]);
                    Ok(self.builder.inst_results(call)[0])
                } else if is_runtime_global_namespace(name) {
                    let kind_ptr = self.emit_static_bytes(name.as_bytes());
                    let kind_len = self.builder.ins().iconst(types::I32, name.len() as i64);
                    let call = self
                        .builder
                        .ins()
                        .call(self.rt.make_config_ns, &[self.ctx_ptr, kind_ptr, kind_len]);
                    Ok(self.builder.inst_results(call)[0])
                } else {
                    Err(JitError::Unsupported(format!(
                        "unresolved variable: {name}"
                    )))
                }
            }
            ExprKind::Binary(lhs, op, rhs) => {
                // Short-circuit AND/OR: defer RHS compilation.
                if *op == BinOp::And {
                    return self.compile_short_circuit_and(lhs, rhs);
                }
                if *op == BinOp::Or {
                    return self.compile_short_circuit_or(lhs, rhs);
                }
                let both_numeric =
                    self.is_provably_numeric(&lhs.kind) && self.is_provably_numeric(&rhs.kind);
                if both_numeric {
                    match op {
                        BinOp::Add => {
                            // Read operands as native F64 (f64-locals stay in FP
                            // registers, no per-op bitcast); box the result once.
                            let a = self.compile_f64(&lhs.kind)?;
                            let b = self.compile_f64(&rhs.kind)?;
                            let s = self.builder.ins().fadd(a, b);
                            return Ok(self.builder.ins().bitcast(
                                types::I64,
                                MemFlags::new(),
                                s,
                            ));
                        }
                        BinOp::Eq => {
                            let a = self.compile_f64(&lhs.kind)?;
                            let b = self.compile_f64(&rhs.kind)?;
                            return Ok(self.inline_f64_cmp_vals(
                                a,
                                b,
                                ir::condcodes::FloatCC::Equal,
                            ));
                        }
                        BinOp::Ne => {
                            let a = self.compile_f64(&lhs.kind)?;
                            let b = self.compile_f64(&rhs.kind)?;
                            return Ok(self.inline_f64_cmp_vals(
                                a,
                                b,
                                ir::condcodes::FloatCC::NotEqual,
                            ));
                        }
                        BinOp::Lt | BinOp::Gt | BinOp::Lte | BinOp::Gte => {
                            let a = self.compile_f64(&lhs.kind)?;
                            let b = self.compile_f64(&rhs.kind)?;
                            let cc = match op {
                                BinOp::Lt => ir::condcodes::FloatCC::LessThan,
                                BinOp::Gt => ir::condcodes::FloatCC::GreaterThan,
                                BinOp::Lte => ir::condcodes::FloatCC::LessThanOrEqual,
                                _ => ir::condcodes::FloatCC::GreaterThanOrEqual,
                            };
                            return Ok(self.inline_f64_cmp_vals(a, b, cc));
                        }
                        _ => {}
                    }
                }
                // Inline null comparisons: x == null / null == x → icmp eq, TAG_NULL
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    let null_side = if matches!(rhs.kind, ExprKind::Null) {
                        Some(&lhs.kind)
                    } else if matches!(lhs.kind, ExprKind::Null) {
                        Some(&rhs.kind)
                    } else {
                        None
                    };
                    if let Some(other) = null_side {
                        let val = self.compile_expr(other)?;
                        return Ok(self.inline_null_cmp(val, *op == BinOp::Eq));
                    }
                }
                let l = self.compile_expr(&lhs.kind)?;
                let r = self.compile_expr(&rhs.kind)?;
                self.compile_binop(l, *op, r)
            }
            ExprKind::Unary(op, expr) => {
                let val = self.compile_expr(&expr.kind)?;
                self.compile_unaryop(*op, val)
            }
            ExprKind::Assign(name, expr) => {
                // f64-local: store native F64 directly (no NaN-box round-trip).
                if self.is_f64_local(name)
                    && let Some(&var) = self.locals.get(name.as_str()) {
                        let f = self.compile_f64(&expr.kind)?;
                        self.builder.def_var(var, f);
                        return Ok(self.builder.ins().bitcast(types::I64, MemFlags::new(), f));
                    }
                // Track type for Add fast-path and typed method dispatch.
                let vtype = self.infer_expr_type(&expr.kind);
                if vtype != VarType::Any {
                    self.local_types.insert(name.clone(), vtype);
                } else {
                    self.local_types.remove(name.as_str());
                }
                // Keep struct-local typing in sync on reassignment: a same-type
                // StructInit keeps the slot fast path; anything else clears it so
                // we never read a stale layout.
                match &expr.kind {
                    ExprKind::StructInit(ty, _) if self.struct_field_order.contains_key(ty) => {
                        self.struct_locals.insert(name.clone(), ty.clone());
                    }
                    _ => {
                        self.struct_locals.remove(name.as_str());
                    }
                }
                let val = self.compile_expr(&expr.kind)?;
                if let Some(&var) = self.locals.get(name.as_str()) {
                    self.builder.def_var(var, val);
                    Ok(val)
                } else {
                    Err(JitError::Unsupported(format!(
                        "assign to unresolved variable: {name}"
                    )))
                }
            }
            // Features that bail to executor
            ExprKind::Str(s) => self.compile_str_literal(s),
            ExprKind::InterpolatedStr(parts) => self.compile_interpolated_str(parts),
            ExprKind::Call(callee, args) => self.compile_call(callee, args),
            ExprKind::Member(obj, field) => self.compile_member(obj, field),
            ExprKind::Index(obj, idx) => self.compile_index(obj, idx),
            ExprKind::List(items) => self.compile_list(items),
            ExprKind::Map(entries) => self.compile_map(entries),
            ExprKind::Coalesce(a, b) => self.compile_coalesce(a, b),
            ExprKind::OptMember(obj, field) => {
                // Optional member: obj?.field — same as member but returns null on null obj
                self.compile_member(obj, field)
            }
            ExprKind::Match { value, arms } => self.compile_match(value, arms),
            ExprKind::StructInit(name, fields) => self.compile_struct_init(name, fields),
            ExprKind::FieldAssign(obj, field, val) => self.compile_field_assign(obj, field, val),
            ExprKind::IndexAssign(obj, idx, val) => self.compile_index_assign(obj, idx, val),
            ExprKind::Catch(inner, handler) => self.compile_catch(inner, handler),
            ExprKind::ForceThrow(inner) => {
                let result = self.compile_expr(&inner.kind)?;
                Ok(self.emit_throw_check(result))
            }
            ExprKind::Pipe(_, _)
            | ExprKind::Stream(_)
            | ExprKind::Lambda(_, _)
            | ExprKind::ParallelStream { .. }
            | ExprKind::Html(_)
            | ExprKind::IsType(_, _)
            | ExprKind::TraceBlock { .. }
            | ExprKind::Fetch { .. }
            | ExprKind::ShCmd { .. }
            | ExprKind::ShBlock { .. } => Err(JitError::Unsupported(format!(
                "expression not supported in JIT: {:?}",
                std::mem::discriminant(kind)
            ))),
        }
    }

    fn compile_binop(
        &mut self,
        l: ir::Value,
        op: BinOp,
        r: ir::Value,
    ) -> Result<ir::Value, JitError> {
        // ── Inline f64 arithmetic: bitcast NaN-boxed i64 → f64, operate, bitcast back ──
        // Since NaN-boxed numbers ARE raw f64 bits, bitcast is zero-cost.
        match op {
            BinOp::Sub => Ok(self.inline_f64_arith(l, r, |b, a, c| b.ins().fsub(a, c))),
            BinOp::Mul => Ok(self.inline_f64_arith(l, r, |b, a, c| b.ins().fmul(a, c))),
            BinOp::Div => Ok(self.inline_f64_arith(l, r, |b, a, c| b.ins().fdiv(a, c))),
            BinOp::Mod => {
                Ok(self.inline_f64_arith(l, r, |b, a, c| {
                    // fmod: a - trunc(a/b) * b
                    let div = b.ins().fdiv(a, c);
                    let trunc = b.ins().trunc(div);
                    let prod = b.ins().fmul(trunc, c);
                    b.ins().fsub(a, prod)
                }))
            }
            BinOp::Add => self.compile_add_inline(l, r),
            // Inline comparisons: single fcmp instead of trampoline calls
            BinOp::Lt => Ok(self.inline_f64_cmp(l, r, ir::condcodes::FloatCC::LessThan)),
            BinOp::Gt => Ok(self.inline_f64_cmp(l, r, ir::condcodes::FloatCC::GreaterThan)),
            BinOp::Lte => Ok(self.inline_f64_cmp(l, r, ir::condcodes::FloatCC::LessThanOrEqual)),
            BinOp::Gte => Ok(self.inline_f64_cmp(l, r, ir::condcodes::FloatCC::GreaterThanOrEqual)),
            BinOp::Eq => Ok(self.call_binary_rt(self.rt.eq, l, r)),
            BinOp::Ne => {
                let eq_result = self.call_binary_rt(self.rt.eq, l, r);
                self.compile_not(eq_result)
            }
            BinOp::And | BinOp::Or => {
                unreachable!("AND/OR handled at compile_expr level")
            }
        }
    }

    /// Whether `name` is an unboxed F64 local. Only honored at `inline_depth==0`:
    /// `f64_locals` is computed from the top-level body, so a same-named local
    /// introduced by an inlined function must NOT be treated as F64.
    #[inline]
    fn is_f64_local(&self, name: &str) -> bool {
        self.inline_depth == 0 && self.f64_locals.contains(name)
    }

    /// Compile a numeric expression directly to a native `F64` value, WITHOUT
    /// the NaN-box round-trip. Reads `f64_locals` straight from their F64
    /// Variable (no bitcast) and chains arithmetic in FP registers; falls back
    /// to compiling as a boxed I64 and bitcasting for anything non-numeric
    /// (which, for an `f64_locals` assignment RHS, is still a runtime number).
    fn compile_f64(&mut self, kind: &ExprKind) -> Result<ir::Value, JitError> {
        match kind {
            ExprKind::Number(n) => Ok(self.builder.ins().f64const(*n)),
            ExprKind::Ident(name) if self.is_f64_local(name) => {
                let var = *self.locals.get(name.as_str()).expect("f64 local declared");
                Ok(self.builder.use_var(var))
            }
            ExprKind::Binary(l, op, r)
                if matches!(
                    op,
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
                ) =>
            {
                let a = self.compile_f64(&l.kind)?;
                let b = self.compile_f64(&r.kind)?;
                Ok(match op {
                    BinOp::Add => self.builder.ins().fadd(a, b),
                    BinOp::Sub => self.builder.ins().fsub(a, b),
                    BinOp::Mul => self.builder.ins().fmul(a, b),
                    BinOp::Div => self.builder.ins().fdiv(a, b),
                    BinOp::Mod => {
                        let q = self.builder.ins().fdiv(a, b);
                        let t = self.builder.ins().trunc(q);
                        let p = self.builder.ins().fmul(t, b);
                        self.builder.ins().fsub(a, p)
                    }
                    _ => unreachable!(),
                })
            }
            ExprKind::Unary(UnOp::Neg, e) => {
                let v = self.compile_f64(&e.kind)?;
                Ok(self.builder.ins().fneg(v))
            }
            // Non-numeric shape: compile as boxed I64, then reinterpret the bits
            // as f64 (the NaN-boxed number IS its f64 bits).
            _ => {
                let v = self.compile_expr(kind)?;
                Ok(self.builder.ins().bitcast(types::F64, MemFlags::new(), v))
            }
        }
    }

    /// Inline f64 arithmetic: bitcast both operands i64→f64, apply op, bitcast back f64→i64.
    fn inline_f64_arith(
        &mut self,
        l: ir::Value,
        r: ir::Value,
        op: impl FnOnce(&mut FunctionBuilder, ir::Value, ir::Value) -> ir::Value,
    ) -> ir::Value {
        let a = self.builder.ins().bitcast(types::F64, MemFlags::new(), l);
        let b = self.builder.ins().bitcast(types::F64, MemFlags::new(), r);
        let result = op(self.builder, a, b);
        self.builder
            .ins()
            .bitcast(types::I64, MemFlags::new(), result)
    }

    /// Inline f64 comparison: bitcast both i64→f64, fcmp, select TAG_TRUE/TAG_FALSE.
    fn inline_f64_cmp(
        &mut self,
        l: ir::Value,
        r: ir::Value,
        cc: ir::condcodes::FloatCC,
    ) -> ir::Value {
        let a = self.builder.ins().bitcast(types::F64, MemFlags::new(), l);
        let b = self.builder.ins().bitcast(types::F64, MemFlags::new(), r);
        self.inline_f64_cmp_vals(a, b, cc)
    }

    /// fcmp on native F64 operands → NaN-boxed bool tag (no input bitcast).
    fn inline_f64_cmp_vals(
        &mut self,
        a: ir::Value,
        b: ir::Value,
        cc: ir::condcodes::FloatCC,
    ) -> ir::Value {
        let cmp = self.builder.ins().fcmp(cc, a, b);
        let tag_true = self
            .builder
            .ins()
            .iconst(types::I64, Value::bool_(true).to_bits() as i64);
        let tag_false = self
            .builder
            .ins()
            .iconst(types::I64, Value::bool_(false).to_bits() as i64);
        self.builder.ins().select(cmp, tag_true, tag_false)
    }

    /// Inline null comparison: icmp eq val, TAG_NULL → select TAG_TRUE/TAG_FALSE.
    fn inline_null_cmp(&mut self, val: ir::Value, is_eq: bool) -> ir::Value {
        let tag_null = self
            .builder
            .ins()
            .iconst(types::I64, Value::null().to_bits() as i64);
        let cmp = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::Equal, val, tag_null);
        let tag_true = self
            .builder
            .ins()
            .iconst(types::I64, Value::bool_(true).to_bits() as i64);
        let tag_false = self
            .builder
            .ins()
            .iconst(types::I64, Value::bool_(false).to_bits() as i64);
        if is_eq {
            self.builder.ins().select(cmp, tag_true, tag_false)
        } else {
            self.builder.ins().select(cmp, tag_false, tag_true)
        }
    }

    /// Inline a unary f64 operation on a NaN-boxed value.
    /// Bitcast i64→f64, apply op, bitcast back f64→i64.
    fn emit_number_unary(
        &mut self,
        val: ir::Value,
        op: impl FnOnce(&mut FunctionBuilder, ir::Value) -> ir::Value,
    ) -> Result<ir::Value, JitError> {
        let f = self.builder.ins().bitcast(types::F64, MemFlags::new(), val);
        let result = op(self.builder, f);
        Ok(self
            .builder
            .ins()
            .bitcast(types::I64, MemFlags::new(), result))
    }

    /// Inline add with guard: number+number → inline f64 add, otherwise → trampoline (string concat).
    fn compile_add_inline(&mut self, l: ir::Value, r: ir::Value) -> Result<ir::Value, JitError> {
        // QNAN = 0x7FFC_0000_0000_0000. A value is a number iff (bits & QNAN) != QNAN.
        let qnan = self
            .builder
            .ins()
            .iconst(types::I64, 0x7FFC_0000_0000_0000_i64);
        let a_tag = self.builder.ins().band(l, qnan);
        let a_is_num = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::NotEqual, a_tag, qnan);
        let b_tag = self.builder.ins().band(r, qnan);
        let b_is_num = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::NotEqual, b_tag, qnan);
        let both_num = self.builder.ins().band(a_is_num, b_is_num);

        let inline_block = self.builder.create_block();
        let fallback_block = self.builder.create_block();
        let merge_block = self.builder.create_block();
        self.builder.append_block_param(merge_block, types::I64);

        self.builder
            .ins()
            .brif(both_num, inline_block, &[], fallback_block, &[]);

        // Inline path: f64 add
        self.builder.switch_to_block(inline_block);
        self.builder.seal_block(inline_block);
        let a_f64 = self.builder.ins().bitcast(types::F64, MemFlags::new(), l);
        let b_f64 = self.builder.ins().bitcast(types::F64, MemFlags::new(), r);
        let sum_f64 = self.builder.ins().fadd(a_f64, b_f64);
        let inline_result = self
            .builder
            .ins()
            .bitcast(types::I64, MemFlags::new(), sum_f64);
        self.builder
            .ins()
            .jump(merge_block, &[BlockArg::Value(inline_result)]);

        // Fallback path: string concat via trampoline
        self.builder.switch_to_block(fallback_block);
        self.builder.seal_block(fallback_block);
        let fallback_result = self.call_binary_rt(self.rt.add, l, r);
        self.builder
            .ins()
            .jump(merge_block, &[BlockArg::Value(fallback_result)]);

        self.builder.switch_to_block(merge_block);
        self.builder.seal_block(merge_block);
        Ok(self.builder.block_params(merge_block)[0])
    }

    /// Call a binary runtime trampoline: fn(ctx, a, b) -> u64
    fn call_binary_rt(&mut self, func_ref: ir::FuncRef, a: ir::Value, b: ir::Value) -> ir::Value {
        let call = self.builder.ins().call(func_ref, &[self.ctx_ptr, a, b]);
        self.builder.inst_results(call)[0]
    }

    fn compile_unaryop(&mut self, op: UnOp, val: ir::Value) -> Result<ir::Value, JitError> {
        match op {
            UnOp::Neg => {
                // Negate a number: flip sign bit in IEEE-754
                let sign_bit = self.builder.ins().iconst(types::I64, 1i64 << 63);
                Ok(self.builder.ins().bxor(val, sign_bit))
            }
            UnOp::Not => self.compile_not(val),
        }
    }

    /// Logical NOT: if val == TAG_TRUE → TAG_FALSE, else TAG_TRUE.
    fn compile_not(&mut self, val: ir::Value) -> Result<ir::Value, JitError> {
        let tag_true = self
            .builder
            .ins()
            .iconst(types::I64, Value::bool_(true).to_bits() as i64);
        let tag_false = self
            .builder
            .ins()
            .iconst(types::I64, Value::bool_(false).to_bits() as i64);

        let is_true = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::Equal, val, tag_true);
        Ok(self.builder.ins().select(is_true, tag_false, tag_true))
    }

    /// Short-circuit AND: evaluate LHS; if falsy, skip RHS entirely.
    fn compile_short_circuit_and(&mut self, lhs: &Expr, rhs: &Expr) -> Result<ir::Value, JitError> {
        let a = self.compile_expr(&lhs.kind)?;

        let tag_false = self
            .builder
            .ins()
            .iconst(types::I64, Value::bool_(false).to_bits() as i64);
        let tag_null = self
            .builder
            .ins()
            .iconst(types::I64, Value::null().to_bits() as i64);

        let is_false = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::Equal, a, tag_false);
        let is_null = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::Equal, a, tag_null);
        let is_falsy = self.builder.ins().bor(is_false, is_null);

        let rhs_block = self.builder.create_block();
        let merge_block = self.builder.create_block();
        self.builder.append_block_param(merge_block, types::I64);

        self.builder
            .ins()
            .brif(is_falsy, merge_block, &[BlockArg::Value(a)], rhs_block, &[]);

        self.builder.switch_to_block(rhs_block);
        self.builder.seal_block(rhs_block);
        let b = self.compile_expr(&rhs.kind)?;
        self.builder.ins().jump(merge_block, &[BlockArg::Value(b)]);

        self.builder.switch_to_block(merge_block);
        self.builder.seal_block(merge_block);
        Ok(self.builder.block_params(merge_block)[0])
    }

    /// Short-circuit OR: evaluate LHS; if truthy, skip RHS entirely.
    fn compile_short_circuit_or(&mut self, lhs: &Expr, rhs: &Expr) -> Result<ir::Value, JitError> {
        let a = self.compile_expr(&lhs.kind)?;

        let tag_false = self
            .builder
            .ins()
            .iconst(types::I64, Value::bool_(false).to_bits() as i64);
        let tag_null = self
            .builder
            .ins()
            .iconst(types::I64, Value::null().to_bits() as i64);

        let is_false = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::Equal, a, tag_false);
        let is_null = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::Equal, a, tag_null);
        let is_falsy = self.builder.ins().bor(is_false, is_null);

        let rhs_block = self.builder.create_block();
        let merge_block = self.builder.create_block();
        self.builder.append_block_param(merge_block, types::I64);

        self.builder
            .ins()
            .brif(is_falsy, rhs_block, &[], merge_block, &[BlockArg::Value(a)]);

        self.builder.switch_to_block(rhs_block);
        self.builder.seal_block(rhs_block);
        let b = self.compile_expr(&rhs.kind)?;
        self.builder.ins().jump(merge_block, &[BlockArg::Value(b)]);

        self.builder.switch_to_block(merge_block);
        self.builder.seal_block(merge_block);
        Ok(self.builder.block_params(merge_block)[0])
    }

    fn compile_if(
        &mut self,
        cond: &Expr,
        then_: &Block,
        else_: Option<&Block>,
    ) -> Result<ir::Value, JitError> {
        let then_block = self.builder.create_block();
        let else_block = self.builder.create_block();
        let merge_block = self.builder.create_block();
        self.builder.append_block_param(merge_block, types::I64);

        // Fast path: when the condition is a comparison, branch directly on the
        // fcmp result instead of materializing a boolean tag and re-testing it.
        // Saves ~6 instructions per comparison-conditioned branch.
        if !self.try_compile_direct_branch(&cond.kind, then_block, else_block)? {
            // Fallback: compile condition to a value and test for truthiness.
            let cond_val = self.compile_expr(&cond.kind)?;
            let tag_false = self
                .builder
                .ins()
                .iconst(types::I64, Value::bool_(false).to_bits() as i64);
            let tag_null = self
                .builder
                .ins()
                .iconst(types::I64, Value::null().to_bits() as i64);

            let is_false =
                self.builder
                    .ins()
                    .icmp(ir::condcodes::IntCC::Equal, cond_val, tag_false);
            let is_null = self
                .builder
                .ins()
                .icmp(ir::condcodes::IntCC::Equal, cond_val, tag_null);
            let is_falsy = self.builder.ins().bor(is_false, is_null);

            self.builder
                .ins()
                .brif(is_falsy, else_block, &[], then_block, &[]);
        }

        // Then branch
        self.builder.switch_to_block(then_block);
        self.builder.seal_block(then_block);
        let then_val = self.compile_block(then_)?;
        self.builder
            .ins()
            .jump(merge_block, &[BlockArg::Value(then_val)]);

        // Else branch
        self.builder.switch_to_block(else_block);
        self.builder.seal_block(else_block);
        let else_val = if let Some(else_block_ast) = else_ {
            self.compile_block(else_block_ast)?
        } else {
            let null_bits = Value::null().to_bits();
            self.builder.ins().iconst(types::I64, null_bits as i64)
        };
        self.builder
            .ins()
            .jump(merge_block, &[BlockArg::Value(else_val)]);

        // Merge
        self.builder.switch_to_block(merge_block);
        self.builder.seal_block(merge_block);
        Ok(self.builder.block_params(merge_block)[0])
    }

    fn compile_while(&mut self, cond: &Expr, body: &Block) -> Result<ir::Value, JitError> {
        let header_block = self.builder.create_block();
        let body_block = self.builder.create_block();
        let exit_block = self.builder.create_block();

        // Save and set loop control targets.
        let prev_break = self.break_block.replace(exit_block);
        let prev_continue = self.continue_block.replace(header_block);

        self.builder.ins().jump(header_block, &[]);

        // ─── Header: Evaluate Condition ─────────────────────────────────
        self.builder.switch_to_block(header_block);

        // Fast path: direct branch on comparison conditions.
        if !self.try_compile_direct_branch(&cond.kind, body_block, exit_block)? {
            let cond_val = self.compile_expr(&cond.kind)?;

            let tag_false = self
                .builder
                .ins()
                .iconst(types::I64, Value::bool_(false).to_bits() as i64);
            let tag_null = self
                .builder
                .ins()
                .iconst(types::I64, Value::null().to_bits() as i64);

            let is_false =
                self.builder
                    .ins()
                    .icmp(ir::condcodes::IntCC::Equal, cond_val, tag_false);
            let is_null = self
                .builder
                .ins()
                .icmp(ir::condcodes::IntCC::Equal, cond_val, tag_null);
            let is_falsy = self.builder.ins().bor(is_false, is_null);

            self.builder
                .ins()
                .brif(is_falsy, exit_block, &[], body_block, &[]);
        }

        // ─── Body: Execute Loop contents ────────────────────────────────
        self.builder.switch_to_block(body_block);
        self.builder.seal_block(body_block);
        let locals_before = self.locals.clone();

        let _ = self.compile_block(body)?;
        self.emit_loop_drops(&locals_before);

        if self.suspend_mode {
            self.emit_loop_fuel_check(header_block)?;
        } else {
            // No cooperative yield needed: plain native back-edge. CPU-bound
            // loops run at full speed and are offloaded to a blocking thread by
            // the server so they can't monopolize an async worker.
            self.builder.ins().jump(header_block, &[]);
        }

        // Seal header after all predecessors (entry jump + back-edge[s]) are known.
        self.builder.seal_block(header_block);

        // Restore loop control targets.
        self.break_block = prev_break;
        self.continue_block = prev_continue;

        // Exit
        self.builder.switch_to_block(exit_block);
        self.builder.seal_block(exit_block);
        let null_bits = Value::null().to_bits();

        Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
    }

    /// Cooperative-yield back-edge for a suspendable loop ("fiber substrate").
    /// Only emitted when `self.suspend_mode` is set — i.e. the enclosing handler
    /// has the entry resume-dispatch wired up (see `define_fn_body`). Decrements
    /// `ctx.loop_fuel`; when it reaches 0 it spills live locals, records a resume
    /// point, and returns `JIT_SUSPENDED` so the async runner can yield to Tokio
    /// and re-enter. Must end with the back-edge `jump header_block`.
    fn emit_loop_fuel_check(&mut self, header_block: ir::Block) -> Result<(), JitError> {
        let fuel_offset = memoffset::offset_of!(super::JitContext, loop_fuel) as i32;
        let reason_offset = memoffset::offset_of!(super::JitContext, yield_reason) as i32;
        let resume_offset = memoffset::offset_of!(super::JitContext, resume_point) as i32;

        let fuel_val =
            self.builder
                .ins()
                .load(types::I32, ir::MemFlags::trusted(), self.ctx_ptr, fuel_offset);
        let one = self.builder.ins().iconst(types::I32, 1);
        let new_fuel = self.builder.ins().isub(fuel_val, one);
        self.builder
            .ins()
            .store(ir::MemFlags::trusted(), new_fuel, self.ctx_ptr, fuel_offset);
        let zero = self.builder.ins().iconst(types::I32, 0);
        let is_exhausted = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::Equal, new_fuel, zero);

        let yield_block = self.builder.create_block();
        self.builder
            .ins()
            .brif(is_exhausted, yield_block, &[], header_block, &[]);

        // ─── Yield: spill, record resume point, return JIT_SUSPENDED ────
        self.builder.switch_to_block(yield_block);
        self.builder.seal_block(yield_block);

        let reason_val = self
            .builder
            .ins()
            .iconst(types::I8, super::YieldReason::CpuFuelExhausted as i64);
        self.builder
            .ins()
            .store(ir::MemFlags::trusted(), reason_val, self.ctx_ptr, reason_offset);

        let mut spill: Vec<Variable> = Vec::with_capacity(self.locals.len());
        for (_, &var) in self.locals.iter() {
            spill.push(var);
        }
        for (_, fields) in self.scalar_fields.iter() {
            for (_, &var) in fields.iter() {
                spill.push(var);
            }
        }
        if spill.len() > 64 {
            return Err(JitError::Unsupported(
                "too many live locals across CPU suspension".into(),
            ));
        }
        for (slot, &var) in spill.iter().enumerate() {
            let v = self.builder.use_var(var);
            let slot_val = self.builder.ins().iconst(types::I32, slot as i64);
            self.builder
                .ins()
                .call(self.rt.spill_local, &[self.ctx_ptr, slot_val, v]);
        }

        let resume_id = (self.resume_blocks.len() + 1) as i32;
        let resume_val_i32 = self.builder.ins().iconst(types::I32, resume_id as i64);
        self.builder
            .ins()
            .store(ir::MemFlags::trusted(), resume_val_i32, self.ctx_ptr, resume_offset);

        let sentinel = self
            .builder
            .ins()
            .iconst(types::I64, super::JIT_SUSPENDED as i64);
        self.builder.ins().return_(&[sentinel]);

        // ─── Resume: restore locals, continue at header ────────────────
        // Sealed later by `define_fn_body`'s resume-dispatch fixup.
        let resume_block = self.builder.create_block();
        self.resume_blocks.push(resume_block);
        self.builder.switch_to_block(resume_block);
        for (slot, &var) in spill.iter().enumerate() {
            let slot_val = self.builder.ins().iconst(types::I32, slot as i64);
            let rc = self
                .builder
                .ins()
                .call(self.rt.restore_local, &[self.ctx_ptr, slot_val]);
            let restored = self.builder.inst_results(rc)[0];
            self.builder.def_var(var, restored);
        }
        self.builder.ins().jump(header_block, &[]);
        Ok(())
    }

    /// Try to compile a condition expression directly to a branch
    /// instruction, avoiding the intermediate boolean tag + truthiness test.
    /// Returns `true` if a branch was emitted, `false` if the caller must
    /// fall back to the generic truthiness path.
    fn try_compile_direct_branch(
        &mut self,
        cond: &ExprKind,
        true_block: ir::Block,
        false_block: ir::Block,
    ) -> Result<bool, JitError> {
        match cond {
            ExprKind::Binary(lhs, op, rhs) => {
                let cc = match op {
                    BinOp::Lt => ir::condcodes::FloatCC::LessThan,
                    BinOp::Gt => ir::condcodes::FloatCC::GreaterThan,
                    BinOp::Lte => ir::condcodes::FloatCC::LessThanOrEqual,
                    BinOp::Gte => ir::condcodes::FloatCC::GreaterThanOrEqual,
                    BinOp::Eq
                        if self.is_provably_numeric(&lhs.kind)
                            && self.is_provably_numeric(&rhs.kind) =>
                    {
                        ir::condcodes::FloatCC::Equal
                    }
                    BinOp::Ne
                        if self.is_provably_numeric(&lhs.kind)
                            && self.is_provably_numeric(&rhs.kind) =>
                    {
                        ir::condcodes::FloatCC::NotEqual
                    }
                    _ => return Ok(false),
                };
                // Read operands as native F64: f64-locals come straight from
                // their FP Variable (no per-iteration box round-trip); other
                // operands fall back to compile + bitcast (unchanged behavior).
                let a = self.compile_f64(&lhs.kind)?;
                let b = self.compile_f64(&rhs.kind)?;
                let cmp = self.builder.ins().fcmp(cc, a, b);
                self.builder
                    .ins()
                    .brif(cmp, true_block, &[], false_block, &[]);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Check if an expression is guaranteed to produce a numeric (f64) value.
    fn is_provably_numeric(&self, kind: &ExprKind) -> bool {
        self.infer_expr_type(kind) == VarType::Num
    }

    /// Infer the compile-time type of an expression. Returns `VarType::Any`
    /// when the type cannot be determined statically.
    fn infer_expr_type(&self, kind: &ExprKind) -> VarType {
        match kind {
            ExprKind::Number(_) => VarType::Num,
            ExprKind::Bool(_) => VarType::Bool,
            ExprKind::Str(_) | ExprKind::InterpolatedStr(_) => VarType::Str,
            ExprKind::List(_) => VarType::List,
            ExprKind::Map(_) => VarType::Map,
            ExprKind::Binary(lhs, op, rhs) => match op {
                BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => VarType::Num,
                BinOp::Add => {
                    let lt = self.infer_expr_type(&lhs.kind);
                    let rt = self.infer_expr_type(&rhs.kind);
                    if lt == VarType::Num && rt == VarType::Num {
                        VarType::Num
                    } else if lt == VarType::Str || rt == VarType::Str {
                        VarType::Str
                    } else {
                        VarType::Any
                    }
                }
                BinOp::Eq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Lte
                | BinOp::Gt
                | BinOp::Gte
                | BinOp::And
                | BinOp::Or => VarType::Bool,
            },
            ExprKind::Unary(UnOp::Neg, _) => VarType::Num,
            ExprKind::Unary(UnOp::Not, _) => VarType::Bool,
            ExprKind::Ident(name) => self
                .local_types
                .get(name.as_str())
                .copied()
                .unwrap_or(VarType::Any),
            ExprKind::Call(callee, _) => match &callee.kind {
                ExprKind::Ident(name) if self.numeric_fns.contains(name.as_str()) => VarType::Num,
                ExprKind::Member(recv, method) => self.infer_method_return_type(&recv.kind, method),
                _ => VarType::Any,
            },
            ExprKind::Coalesce(a, b) => {
                let ta = self.infer_expr_type(&a.kind);
                let tb = self.infer_expr_type(&b.kind);
                if ta == tb { ta } else { VarType::Any }
            }
            ExprKind::Match { arms, .. } => {
                if arms.is_empty() {
                    return VarType::Any;
                }
                let first = self.infer_expr_type(&arms[0].1.kind);
                if arms
                    .iter()
                    .all(|(_, body)| self.infer_expr_type(&body.kind) == first)
                {
                    first
                } else {
                    VarType::Any
                }
            }
            ExprKind::Member(recv, method) if method == "len" => {
                let rt = self.infer_expr_type(&recv.kind);
                if matches!(
                    rt,
                    VarType::Str | VarType::List | VarType::Map | VarType::Bytes
                ) {
                    VarType::Num
                } else {
                    VarType::Any
                }
            }
            _ => VarType::Any,
        }
    }

    /// Infer the return type of a method call on a receiver of known type.
    fn infer_method_return_type(&self, recv_kind: &ExprKind, method: &str) -> VarType {
        let recv_type = self.infer_expr_type(recv_kind);
        match (recv_type, method) {
            // Num methods
            (VarType::Num, "abs" | "floor" | "ceil" | "round") => VarType::Num,
            (VarType::Num, "to_str") => VarType::Str,
            // Str methods
            (VarType::Str, "len") => VarType::Num,
            (VarType::Str, "trim" | "to_upper" | "to_lower" | "replace") => VarType::Str,
            (VarType::Str, "contains" | "starts_with" | "ends_with" | "is_empty") => VarType::Bool,
            (VarType::Str, "split" | "chars") => VarType::List,
            (VarType::Str, "to_int" | "to_float") => VarType::Num,
            // List methods
            (VarType::List, "len") => VarType::Num,
            (VarType::List, "is_empty" | "contains") => VarType::Bool,
            (VarType::List, "reverse" | "slice" | "flat") => VarType::List,
            (VarType::List, "join") => VarType::Str,
            // Map methods
            (VarType::Map, "len") => VarType::Num,
            (VarType::Map, "is_empty" | "has") => VarType::Bool,
            (VarType::Map, "keys" | "values" | "entries") => VarType::List,
            // Bytes methods
            (VarType::Bytes, "len") => VarType::Num,
            (VarType::Bytes, "is_empty") => VarType::Bool,
            (VarType::Bytes, "slice") => VarType::Bytes,
            (VarType::Bytes, "index_of") => VarType::Num,
            _ => VarType::Any,
        }
    }

    /// Infer the map field layout from a call expression to an inlinable function.
    /// Returns `Some(field_names)` if all non-null return paths return map literals
    /// with the same field layout.
    fn infer_map_layout(&self, kind: &ExprKind) -> Option<Vec<String>> {
        if let ExprKind::Call(callee, _) = kind
            && let ExprKind::Ident(fn_name) = &callee.kind
                && let Some((_, fn_body)) = self.inlinable_fns.get(fn_name.as_str()) {
                    return extract_map_layout_from_block(fn_body);
                }
        None
    }

    // ── Typed method dispatch ──────────────────────────────────────

    /// Try to compile a method call using a type-specific trampoline.
    /// Returns `Ok(Some(result))` if the call was handled, `Ok(None)` to
    /// fall through to generic dispatch.
    fn try_typed_method_call(
        &mut self,
        recv_type: VarType,
        receiver: ir::Value,
        method: &str,
        arg_vals: &[ir::Value],
    ) -> Result<Option<ir::Value>, JitError> {
        let null_bits = Value::null().to_bits() as i64;

        let unary_ref: Option<ir::FuncRef> = match (recv_type, method) {
            // ── Str methods ──
            (VarType::Str, "len") => Some(self.rt.str_len),
            (VarType::Str, "trim") => Some(self.rt.str_trim),
            (VarType::Str, "to_upper") => Some(self.rt.str_to_upper),
            (VarType::Str, "to_lower") => Some(self.rt.str_to_lower),
            (VarType::Str, "is_empty") => {
                let call = self
                    .builder
                    .ins()
                    .call(self.rt.str_len, &[self.ctx_ptr, receiver]);
                let len_bits = self.builder.inst_results(call)[0];
                let zero = self
                    .builder
                    .ins()
                    .iconst(types::I64, Value::number(0.0).to_bits() as i64);
                let is_zero = self
                    .builder
                    .ins()
                    .icmp(ir::condcodes::IntCC::Equal, len_bits, zero);
                let true_bits = self
                    .builder
                    .ins()
                    .iconst(types::I64, Value::bool_(true).to_bits() as i64);
                let false_bits = self
                    .builder
                    .ins()
                    .iconst(types::I64, Value::bool_(false).to_bits() as i64);
                let result = self.builder.ins().select(is_zero, true_bits, false_bits);
                return Ok(Some(result));
            }
            (VarType::Str, "contains") => {
                let arg = arg_vals
                    .first()
                    .copied()
                    .unwrap_or_else(|| self.builder.ins().iconst(types::I64, null_bits));
                let call = self
                    .builder
                    .ins()
                    .call(self.rt.str_contains, &[self.ctx_ptr, receiver, arg]);
                return Ok(Some(self.builder.inst_results(call)[0]));
            }
            (VarType::Str, "starts_with") => {
                let arg = arg_vals
                    .first()
                    .copied()
                    .unwrap_or_else(|| self.builder.ins().iconst(types::I64, null_bits));
                let call = self
                    .builder
                    .ins()
                    .call(self.rt.str_starts_with, &[self.ctx_ptr, receiver, arg]);
                return Ok(Some(self.builder.inst_results(call)[0]));
            }
            (VarType::Str, "ends_with") => {
                let arg = arg_vals
                    .first()
                    .copied()
                    .unwrap_or_else(|| self.builder.ins().iconst(types::I64, null_bits));
                let call = self
                    .builder
                    .ins()
                    .call(self.rt.str_ends_with, &[self.ctx_ptr, receiver, arg]);
                return Ok(Some(self.builder.inst_results(call)[0]));
            }
            (VarType::Str, "split") => {
                let arg = arg_vals
                    .first()
                    .copied()
                    .unwrap_or_else(|| self.builder.ins().iconst(types::I64, null_bits));
                let call = self
                    .builder
                    .ins()
                    .call(self.rt.str_split, &[self.ctx_ptr, receiver, arg]);
                return Ok(Some(self.builder.inst_results(call)[0]));
            }
            (VarType::Str, "replace") => {
                let from = arg_vals
                    .first()
                    .copied()
                    .unwrap_or_else(|| self.builder.ins().iconst(types::I64, null_bits));
                let to = arg_vals
                    .get(1)
                    .copied()
                    .unwrap_or_else(|| self.builder.ins().iconst(types::I64, null_bits));
                let call = self
                    .builder
                    .ins()
                    .call(self.rt.str_replace, &[self.ctx_ptr, receiver, from, to]);
                return Ok(Some(self.builder.inst_results(call)[0]));
            }
            // ── List methods ──
            (VarType::List, "len") => Some(self.rt.list_len),
            (VarType::List, "is_empty") => Some(self.rt.list_is_empty),
            (VarType::List, "first") => Some(self.rt.list_first),
            (VarType::List, "last") => Some(self.rt.list_last),
            (VarType::List, "reverse") => Some(self.rt.list_reverse),
            (VarType::List, "contains") => {
                let arg = arg_vals
                    .first()
                    .copied()
                    .unwrap_or_else(|| self.builder.ins().iconst(types::I64, null_bits));
                let call = self
                    .builder
                    .ins()
                    .call(self.rt.list_contains, &[self.ctx_ptr, receiver, arg]);
                return Ok(Some(self.builder.inst_results(call)[0]));
            }
            (VarType::List, "join") => {
                let arg = arg_vals
                    .first()
                    .copied()
                    .unwrap_or_else(|| self.builder.ins().iconst(types::I64, null_bits));
                let call = self
                    .builder
                    .ins()
                    .call(self.rt.list_join, &[self.ctx_ptr, receiver, arg]);
                return Ok(Some(self.builder.inst_results(call)[0]));
            }
            // ── Map methods ──
            (VarType::Map, "len") => Some(self.rt.map_len),
            (VarType::Map, "is_empty") => Some(self.rt.map_is_empty),
            (VarType::Map, "has") => {
                let arg = arg_vals
                    .first()
                    .copied()
                    .unwrap_or_else(|| self.builder.ins().iconst(types::I64, null_bits));
                let call = self
                    .builder
                    .ins()
                    .call(self.rt.map_has, &[self.ctx_ptr, receiver, arg]);
                return Ok(Some(self.builder.inst_results(call)[0]));
            }
            (VarType::Map, "keys") => Some(self.rt.map_keys),
            (VarType::Map, "values") => Some(self.rt.map_values),
            (VarType::Map, "get_key") => {
                let arg = arg_vals
                    .first()
                    .copied()
                    .unwrap_or_else(|| self.builder.ins().iconst(types::I64, null_bits));
                let call = self
                    .builder
                    .ins()
                    .call(self.rt.map_get_key, &[self.ctx_ptr, receiver, arg]);
                return Ok(Some(self.builder.inst_results(call)[0]));
            }
            (VarType::Map, "insert") => {
                let key = arg_vals
                    .first()
                    .copied()
                    .unwrap_or_else(|| self.builder.ins().iconst(types::I64, null_bits));
                let val = arg_vals
                    .get(1)
                    .copied()
                    .unwrap_or_else(|| self.builder.ins().iconst(types::I64, null_bits));
                let call = self
                    .builder
                    .ins()
                    .call(self.rt.map_insert, &[self.ctx_ptr, receiver, key, val]);
                return Ok(Some(self.builder.inst_results(call)[0]));
            }
            // ── Num methods are already inlined as Cranelift IR above ──
            _ => None,
        };

        if let Some(func) = unary_ref {
            let call = self.builder.ins().call(func, &[self.ctx_ptr, receiver]);
            return Ok(Some(self.builder.inst_results(call)[0]));
        }

        Ok(None)
    }

    // ── String literal ──────────────────────────────────────────────

    fn compile_str_literal(&mut self, s: &str) -> Result<ir::Value, JitError> {
        // Store string bytes as a data section and call rt_make_string(ctx, ptr, len)
        let bytes = s.as_bytes();
        let ptr_val = self.emit_static_bytes(bytes);
        let len_val = self.builder.ins().iconst(types::I32, bytes.len() as i64);
        let call = self
            .builder
            .ins()
            .call(self.rt.make_string, &[self.ctx_ptr, ptr_val, len_val]);
        Ok(self.builder.inst_results(call)[0])
    }

    // ── Interpolated string ─────────────────────────────────────────

    fn compile_interpolated_str(&mut self, parts: &[Expr]) -> Result<ir::Value, JitError> {
        if parts.is_empty() {
            return self.compile_str_literal("");
        }
        if parts.len() == 1 {
            // Single part: just compile it; if it's already a string, great; otherwise concat will stringify
            let val = self.compile_expr(&parts[0].kind)?;
            // Still call concat_strings with 1 element to ensure stringify
            let slot = self.emit_stack_array(&[val]);
            let count = self.builder.ins().iconst(types::I32, 1);
            let call = self
                .builder
                .ins()
                .call(self.rt.concat_strings, &[self.ctx_ptr, slot, count]);
            return Ok(self.builder.inst_results(call)[0]);
        }

        // Compile all parts, store in a stack array, call rt_concat_strings
        let mut vals = Vec::with_capacity(parts.len());
        for part in parts {
            vals.push(self.compile_expr(&part.kind)?);
        }
        let arr_ptr = self.emit_stack_array(&vals);
        let count = self.builder.ins().iconst(types::I32, vals.len() as i64);
        let call = self
            .builder
            .ins()
            .call(self.rt.concat_strings, &[self.ctx_ptr, arr_ptr, count]);
        Ok(self.builder.inst_results(call)[0])
    }

    // ── Function calls ──────────────────────────────────────────────

    fn compile_call(&mut self, callee: &Expr, args: &[Arg]) -> Result<ir::Value, JitError> {
        // Reorder named args to positional order if needed
        let positional_exprs: Vec<&Expr> = if args.iter().any(|a| a.is_named()) {
            if let ExprKind::Ident(name) = &callee.kind {
                if let Some((fn_params, _)) = self
                    .inlinable_fns
                    .get(name.as_str())
                    .map(|(p, b)| (p.clone(), b.clone()))
                {
                    let params = fn_params;
                    let mut result: Vec<Option<&Expr>> = vec![None; params.len().max(args.len())];
                    let mut pos_idx = 0;
                    for arg in args {
                        if arg.name().is_none() {
                            result[pos_idx] = Some(arg.expr());
                            pos_idx += 1;
                        }
                    }
                    for arg in args {
                        if let Some(n) = arg.name()
                            && let Some(idx) = params.iter().position(|p| p.name == n) {
                                result[idx] = Some(arg.expr());
                            }
                    }
                    result.iter().filter_map(|e| *e).collect()
                } else {
                    args.iter().map(|a| a.expr()).collect()
                }
            } else {
                args.iter().map(|a| a.expr()).collect()
            }
        } else {
            args.iter().map(|a| a.expr()).collect()
        };

        // Fast path: compiled database query (skips generic config dispatch).
        // Must check BEFORE compiling args to avoid wasting work on the SQL string literal.
        if let Some(result) = self.try_compile_db_query(callee, &positional_exprs)? {
            return Ok(result);
        }

        // Compile arguments into a stack array
        let mut arg_vals = Vec::with_capacity(positional_exprs.len());
        for expr in &positional_exprs {
            arg_vals.push(self.compile_expr(&expr.kind)?);
        }

        // Config service call patterns: database.method(...), database.name.method(...)
        if let ExprKind::Member(obj, method) = &callee.kind {
            match &obj.kind {
                ExprKind::Ident(ns) if is_runtime_global_namespace(ns) => {
                    return self.compile_config_call(ns, "default", method, &arg_vals);
                }
                ExprKind::Member(inner, config_name) => {
                    if let ExprKind::Ident(ns) = &inner.kind
                        && is_runtime_global_namespace(ns) {
                            return self.compile_config_call(ns, config_name, method, &arg_vals);
                        }
                }
                _ => {}
            }
        }

        match &callee.kind {
            ExprKind::Ident(name) => {
                // Memo function → route through rt_call_memo trampoline
                if let Some(&fn_idx) = self.memo_fn_indices.get(name.as_str()) {
                    let fn_idx_val = self.builder.ins().iconst(types::I32, fn_idx as i64);
                    let args_ptr = self.emit_stack_array(&arg_vals);
                    let nargs = self.builder.ins().iconst(types::I32, arg_vals.len() as i64);
                    let call = self.builder.ins().call(
                        self.rt.call_memo,
                        &[self.ctx_ptr, fn_idx_val, args_ptr, nargs],
                    );
                    let result = self.builder.inst_results(call)[0];
                    let checked = self.emit_throw_check(result);
                    return Ok(checked);
                }
                // Try inlining small functions (avoids call overhead + enables
                // Cranelift to optimise across call boundaries).
                // Uses return_merge to convert `return` stmts into jumps,
                // allowing inlining of functions with early returns.
                // Self-recursive calls are allowed up to the depth limit.
                if self.inline_depth < 3
                    && let Some((fn_params, fn_body)) = self.inlinable_fns.get(name.as_str())
                        && fn_body.stmts.len() <= 8 {
                            let fn_params = fn_params.clone();
                            let fn_body = fn_body.clone();
                            let has_return = body_has_return(&fn_body);

                            let sroa_layout = if has_return {
                                extract_map_layout_from_block(&fn_body)
                                    .filter(|fields| !fields.is_empty())
                            } else {
                                None
                            };

                            // Save any caller locals that the inlined params would shadow.
                            let mut saved: Vec<(String, Variable)> = Vec::new();
                            let mut saved_types: Vec<(String, VarType)> = Vec::new();
                            let mut saved_scalar: Vec<(String, HashMap<String, Variable>)> =
                                Vec::new();
                            let mut saved_ns: Vec<(String, (String, String))> = Vec::new();
                            for (i, param) in fn_params.iter().enumerate() {
                                if let Some(&old_var) = self.locals.get(&param.name) {
                                    saved.push((param.name.clone(), old_var));
                                }
                                if let Some(&old_type) = self.local_types.get(&param.name) {
                                    saved_types.push((param.name.clone(), old_type));
                                }
                                if let Some(sf) = self.scalar_fields.remove(&param.name) {
                                    saved_scalar.push((param.name.clone(), sf));
                                }
                                if let Some(old_ns) = self.config_ns_origins.remove(&param.name) {
                                    saved_ns.push((param.name.clone(), old_ns));
                                }
                                let var = self.builder.declare_var(types::I64);
                                let val = arg_vals.get(i).copied().unwrap_or_else(|| {
                                    let null_bits = Value::null().to_bits();
                                    self.builder.ins().iconst(types::I64, null_bits as i64)
                                });
                                self.builder.def_var(var, val);
                                self.locals.insert(param.name.clone(), var);
                                if let Some(ref ann) = param.type_ann {
                                    let vtype = VarType::from_type_annotation(ann);
                                    if vtype != VarType::Any {
                                        self.local_types.insert(param.name.clone(), vtype);
                                    }
                                }
                                // Propagate config namespace origin through inlining.
                                if let Some(arg_expr) = positional_exprs.get(i)
                                    && let ExprKind::Ident(ns) = &arg_expr.kind {
                                        if let Some(origin) =
                                            self.config_ns_origins.get(ns.as_str()).cloned()
                                        {
                                            self.config_ns_origins
                                                .insert(param.name.clone(), origin);
                                        } else if is_runtime_global_namespace(ns) {
                                            self.config_ns_origins.insert(
                                                param.name.clone(),
                                                (ns.clone(), "default".to_string()),
                                            );
                                        }
                                    }
                            }

                            self.inline_depth += 1;

                            let result = if has_return {
                                let merge = self.builder.create_block();
                                self.builder.append_block_param(merge, types::I64);

                                if let Some(ref fields) = sroa_layout {
                                    for _ in fields {
                                        self.builder.append_block_param(merge, types::I64);
                                    }
                                    self.sroa_return_fields = Some(fields.clone());
                                }

                                let prev_merge = self.return_merge.replace(merge);

                                let body_val = self.compile_block(&fn_body)?;

                                if let Some(ref fields) = sroa_layout {
                                    let null_bits = Value::null().to_bits();
                                    let null_val =
                                        self.builder.ins().iconst(types::I64, null_bits as i64);
                                    let mut args: Vec<BlockArg> = vec![BlockArg::Value(body_val)];
                                    for _ in fields.iter() {
                                        args.push(BlockArg::Value(null_val));
                                    }
                                    self.builder.ins().jump(merge, &args);
                                } else {
                                    self.builder.ins().jump(merge, &[BlockArg::Value(body_val)]);
                                }

                                self.sroa_return_fields = None;
                                self.return_merge = prev_merge;
                                self.builder.switch_to_block(merge);
                                self.builder.seal_block(merge);

                                if let Some(ref fields) = sroa_layout {
                                    let mut field_vars = HashMap::new();
                                    for (i, field_name) in fields.iter().enumerate() {
                                        let var = self.builder.declare_var(types::I64);
                                        let val = self.builder.block_params(merge)[1 + i];
                                        self.builder.def_var(var, val);
                                        field_vars.insert(field_name.clone(), var);
                                    }
                                    self.last_sroa_fields = Some(field_vars);
                                }

                                self.builder.block_params(merge)[0]
                            } else {
                                self.compile_block(&fn_body)?
                            };

                            self.inline_depth -= 1;

                            // Restore shadowed locals, types, scalar fields, and config ns origins.
                            for (n, v) in saved {
                                self.locals.insert(n, v);
                            }
                            for (n, t) in saved_types {
                                self.local_types.insert(n, t);
                            }
                            for (n, sf) in saved_scalar {
                                self.scalar_fields.insert(n, sf);
                            }
                            for (n, origin) in saved_ns {
                                self.config_ns_origins.insert(n, origin);
                            }

                            return Ok(result);
                        }
                if let Some(&fn_ref) = self.user_fn_refs.get(name.as_str()) {
                    // Direct-arg calling convention: pass args in registers
                    // instead of through a stack array.
                    if let Some(&arity) = self.user_fn_arities.get(name.as_str()) {
                        let mut call_args = vec![self.ctx_ptr];
                        for (i, val) in arg_vals.iter().enumerate() {
                            if i < arity {
                                call_args.push(*val);
                            }
                        }
                        // Pad missing args with null
                        let null_bits = Value::null().to_bits();
                        while call_args.len() < arity + 1 {
                            call_args.push(self.builder.ins().iconst(types::I64, null_bits as i64));
                        }
                        let call = self.builder.ins().call(fn_ref, &call_args);
                        let result = self.builder.inst_results(call)[0];
                        let checked = self.emit_throw_check(result);
                        return Ok(checked);
                    }
                    // Generic calling convention fallback (memo fns excluded
                    // from user_fn_refs, so this path is normally unreachable).
                    let args_ptr = self.emit_stack_array(&arg_vals);
                    let nargs = self.builder.ins().iconst(types::I32, arg_vals.len() as i64);
                    let call = self
                        .builder
                        .ins()
                        .call(fn_ref, &[self.ctx_ptr, args_ptr, nargs]);
                    let result = self.builder.inst_results(call)[0];
                    let checked = self.emit_throw_check(result);
                    return Ok(checked);
                }
                // Fallback: call by name via rt_call_builtin(ctx, name_ptr, name_len, args_ptr, nargs)
                let name_bytes = name.as_bytes();
                let name_ptr = self.emit_static_bytes(name_bytes);
                let name_len = self
                    .builder
                    .ins()
                    .iconst(types::I32, name_bytes.len() as i64);
                let args_ptr = self.emit_stack_array(&arg_vals);
                let nargs = self.builder.ins().iconst(types::I32, arg_vals.len() as i64);
                let call = self.builder.ins().call(
                    self.rt.call_builtin,
                    &[self.ctx_ptr, name_ptr, name_len, args_ptr, nargs],
                );
                let result = self.builder.inst_results(call)[0];
                let checked = self.emit_throw_check(result);
                Ok(checked)
            }
            ExprKind::Member(obj, method) => {
                let receiver = self.compile_expr(&obj.kind)?;

                // ── Inline number methods (zero trampoline overhead) ──
                match method.as_str() {
                    "abs" => return self.emit_number_unary(receiver, |b, v| b.ins().fabs(v)),
                    "floor" => return self.emit_number_unary(receiver, |b, v| b.ins().floor(v)),
                    "ceil" => return self.emit_number_unary(receiver, |b, v| b.ins().ceil(v)),
                    "round" => return self.emit_number_unary(receiver, |b, v| b.ins().nearest(v)),
                    "to_str" => {
                        // number.to_str() → still needs heap allocation, use trampoline
                    }
                    _ => {}
                }

                // ── Bytes method dispatch ──
                // bytes methods on the hot parsing path use specialized trampolines.
                match method.as_str() {
                    "index_of" => {
                        let needle_arg = arg_vals.first().copied().unwrap_or_else(|| {
                            self.builder
                                .ins()
                                .iconst(types::I64, Value::null().to_bits() as i64)
                        });
                        let start_arg = arg_vals.get(1).copied().unwrap_or_else(|| {
                            self.builder
                                .ins()
                                .iconst(types::I64, Value::number(0.0).to_bits() as i64)
                        });

                        let b_ptr =
                            self.emit_runtime_call(self.rt.bytes_ptr, &[self.ctx_ptr, receiver]);
                        let b_len =
                            self.emit_runtime_call(self.rt.bytes_len, &[self.ctx_ptr, receiver]);
                        let ptr_i64 =
                            self.builder
                                .ins()
                                .bitcast(types::I64, MemFlags::new(), b_ptr);

                        // Convert needle NaN-boxed f64 → i8 byte value
                        let needle_f64 =
                            self.builder
                                .ins()
                                .bitcast(types::F64, MemFlags::new(), needle_arg);
                        let needle_i64 =
                            self.builder.ins().fcvt_to_sint_sat(types::I64, needle_f64);
                        let needle_byte = self.builder.ins().ireduce(types::I8, needle_i64);

                        // Convert start NaN-boxed f64 → i64 index, clamp to [0, len]
                        let start_f64 =
                            self.builder
                                .ins()
                                .bitcast(types::F64, MemFlags::new(), start_arg);
                        let start_i64 = self.builder.ins().fcvt_to_sint_sat(types::I64, start_f64);
                        let zero = self.builder.ins().iconst(types::I64, 0);
                        let is_neg = self.builder.ins().icmp(
                            ir::condcodes::IntCC::SignedLessThan,
                            start_i64,
                            zero,
                        );
                        let start_clamped_lo = self.builder.ins().select(is_neg, zero, start_i64);
                        let start_clamped = {
                            let ge_len = self.builder.ins().icmp(
                                ir::condcodes::IntCC::SignedGreaterThanOrEqual,
                                start_clamped_lo,
                                b_len,
                            );
                            self.builder.ins().select(ge_len, b_len, start_clamped_lo)
                        };

                        // Loop: scan from start to len
                        let loop_header = self.builder.create_block();
                        self.builder.append_block_param(loop_header, types::I64); // cursor
                        let found_block = self.builder.create_block();
                        let merge_block = self.builder.create_block();
                        self.builder.append_block_param(merge_block, types::I64); // result

                        let null_val = self
                            .builder
                            .ins()
                            .iconst(types::I64, Value::null().to_bits() as i64);

                        self.builder
                            .ins()
                            .jump(loop_header, &[BlockArg::Value(start_clamped)]);

                        // loop_header(cursor):
                        self.builder.switch_to_block(loop_header);
                        let cursor = self.builder.block_params(loop_header)[0];
                        let at_end = self.builder.ins().icmp(
                            ir::condcodes::IntCC::SignedGreaterThanOrEqual,
                            cursor,
                            b_len,
                        );
                        let body_block = self.builder.create_block();
                        self.builder.ins().brif(
                            at_end,
                            merge_block,
                            &[BlockArg::Value(null_val)],
                            body_block,
                            &[],
                        );

                        // body: load byte, compare
                        self.builder.switch_to_block(body_block);
                        self.builder.seal_block(body_block);
                        let addr = self.builder.ins().iadd(ptr_i64, cursor);
                        let addr_ptr =
                            self.builder
                                .ins()
                                .bitcast(self.pointer_type, MemFlags::new(), addr);
                        let byte = self
                            .builder
                            .ins()
                            .load(types::I8, MemFlags::new(), addr_ptr, 0);
                        let matches =
                            self.builder
                                .ins()
                                .icmp(ir::condcodes::IntCC::Equal, byte, needle_byte);
                        let one = self.builder.ins().iconst(types::I64, 1);
                        let next_cursor = self.builder.ins().iadd(cursor, one);
                        self.builder.ins().brif(
                            matches,
                            found_block,
                            &[],
                            loop_header,
                            &[BlockArg::Value(next_cursor)],
                        );

                        // found: NaN-box the position
                        self.builder.switch_to_block(found_block);
                        self.builder.seal_block(found_block);
                        let pos_f64 = self.builder.ins().fcvt_from_sint(types::F64, cursor);
                        let pos_boxed =
                            self.builder
                                .ins()
                                .bitcast(types::I64, MemFlags::new(), pos_f64);
                        self.builder
                            .ins()
                            .jump(merge_block, &[BlockArg::Value(pos_boxed)]);

                        // Seal loop header after all predecessors (entry + back-edge) are added
                        self.builder.seal_block(loop_header);
                        self.builder.switch_to_block(merge_block);
                        self.builder.seal_block(merge_block);

                        return Ok(self.builder.block_params(merge_block)[0]);
                    }
                    "slice" => {
                        let null_bits = Value::null().to_bits();
                        let null_val = self.builder.ins().iconst(types::I64, null_bits as i64);
                        let start_arg = arg_vals.first().copied().unwrap_or(null_val);
                        let end_arg = arg_vals.get(1).copied().unwrap_or(null_val);

                        let call = self.builder.ins().call(
                            self.rt.bytes_slice,
                            &[self.ctx_ptr, receiver, start_arg, end_arg],
                        );
                        let result = self.builder.inst_results(call)[0];
                        return Ok(result);
                    }
                    "at" => {
                        let idx_arg = arg_vals.first().copied().unwrap_or_else(|| {
                            let null_bits = Value::null().to_bits();
                            self.builder.ins().iconst(types::I64, null_bits as i64)
                        });

                        let b_ptr =
                            self.emit_runtime_call(self.rt.bytes_ptr, &[self.ctx_ptr, receiver]);
                        let b_len =
                            self.emit_runtime_call(self.rt.bytes_len, &[self.ctx_ptr, receiver]);

                        // NaN-boxed f64 → actual integer index
                        let idx_f64 =
                            self.builder
                                .ins()
                                .bitcast(types::F64, MemFlags::new(), idx_arg);
                        let idx_i64 = self.builder.ins().fcvt_to_sint_sat(types::I64, idx_f64);

                        let in_bounds = self.builder.ins().icmp(
                            ir::condcodes::IntCC::UnsignedLessThan,
                            idx_i64,
                            b_len,
                        );

                        let load_block = self.builder.create_block();
                        let merge_block = self.builder.create_block();
                        self.builder.append_block_param(merge_block, types::I64);

                        let null_val = self
                            .builder
                            .ins()
                            .iconst(types::I64, Value::null().to_bits() as i64);
                        self.builder.ins().brif(
                            in_bounds,
                            load_block,
                            &[],
                            merge_block,
                            &[ir::BlockArg::Value(null_val)],
                        );

                        self.builder.switch_to_block(load_block);
                        self.builder.seal_block(load_block);

                        let ptr_i64 =
                            self.builder
                                .ins()
                                .bitcast(types::I64, MemFlags::new(), b_ptr);
                        let addr = self.builder.ins().iadd(ptr_i64, idx_i64);
                        let addr_ptr =
                            self.builder
                                .ins()
                                .bitcast(self.pointer_type, MemFlags::new(), addr);
                        let byte = self
                            .builder
                            .ins()
                            .load(types::I8, MemFlags::new(), addr_ptr, 0);
                        let byte_u32 = self.builder.ins().uextend(types::I32, byte);
                        let byte_f64 = self.builder.ins().fcvt_from_uint(types::F64, byte_u32);
                        let result =
                            self.builder
                                .ins()
                                .bitcast(types::I64, MemFlags::new(), byte_f64);

                        self.builder
                            .ins()
                            .jump(merge_block, &[ir::BlockArg::Value(result)]);
                        self.builder.switch_to_block(merge_block);
                        self.builder.seal_block(merge_block);

                        return Ok(self.builder.block_params(merge_block)[0]);
                    }
                    "to_fixed_decimal" => {
                        let (start, end, scale) = if arg_vals.len() == 1 {
                            let null_bits = Value::null().to_bits() as i64;
                            let null_val = self.builder.ins().iconst(types::I64, null_bits);
                            (null_val, null_val, arg_vals[0])
                        } else {
                            let null_bits = Value::null().to_bits() as i64;
                            let null_val = self.builder.ins().iconst(types::I64, null_bits);
                            (
                                arg_vals.first().copied().unwrap_or(null_val),
                                arg_vals.get(1).copied().unwrap_or(null_val),
                                arg_vals.get(2).copied().unwrap_or(null_val),
                            )
                        };
                        let call = self.builder.ins().call(
                            self.rt.bytes_to_fixed_decimal,
                            &[self.ctx_ptr, receiver, start, end, scale],
                        );
                        let result = self.builder.inst_results(call)[0];
                        return Ok(result);
                    }
                    _ => {}
                }

                // ── VarType-based typed dispatch ──
                // When the receiver's type is known at compile time, call a
                // type-specific trampoline directly — skips the generic
                // rt_call_method_id type switch entirely.
                let recv_type = self.infer_expr_type(&obj.kind);
                if let Some(result) =
                    self.try_typed_method_call(recv_type, receiver, method, &arg_vals)?
                {
                    return Ok(result);
                }

                // ── Generic numeric MethodId dispatch (Any-typed fallback) ──
                let args_ptr = self.emit_stack_array(&arg_vals);
                let nargs = self.builder.ins().iconst(types::I32, arg_vals.len() as i64);

                if let Some(method_id) = MethodId::from_name(method) {
                    let id_val = self
                        .builder
                        .ins()
                        .iconst(types::I32, method_id as u32 as i64);
                    let call = self.builder.ins().call(
                        self.rt.call_method_id,
                        &[self.ctx_ptr, receiver, id_val, args_ptr, nargs],
                    );
                    let result = self.builder.inst_results(call)[0];
                    let checked = self.emit_throw_check(result);
                    Ok(checked)
                } else {
                    // Fallback: string-based dispatch
                    let method_bytes = method.as_bytes();
                    let method_ptr = self.emit_static_bytes(method_bytes);
                    let method_len = self
                        .builder
                        .ins()
                        .iconst(types::I32, method_bytes.len() as i64);
                    let call = self.builder.ins().call(
                        self.rt.call_method,
                        &[
                            self.ctx_ptr,
                            receiver,
                            method_ptr,
                            method_len,
                            args_ptr,
                            nargs,
                        ],
                    );
                    let result = self.builder.inst_results(call)[0];
                    let checked = self.emit_throw_check(result);
                    Ok(checked)
                }
            }
            _ => Err(JitError::Unsupported("dynamic callee".into())),
        }
    }

    // ── Member access ───────────────────────────────────────────────

    fn compile_member(&mut self, obj: &Expr, field: &str) -> Result<ir::Value, JitError> {
        // SROA fast path: field was decomposed into a Cranelift variable — zero overhead.
        if let ExprKind::Ident(ref var_name) = obj.kind
            && let Some(fields) = self.scalar_fields.get(var_name)
                && let Some(&var) = fields.get(field) {
                    return Ok(self.builder.use_var(var));
                }
        // Fast path: positional index access for variables with known map field layouts.
        if let ExprKind::Ident(ref var_name) = obj.kind
            && let Some(layout) = self.map_field_layouts.get(var_name)
                && let Some(idx) = layout.iter().position(|f| f == field) {
                    let obj_val = self.compile_expr(&obj.kind)?;
                    let idx_val = self.builder.ins().iconst(types::I32, idx as i64);
                    let call = self
                        .builder
                        .ins()
                        .call(self.rt.get_member_idx, &[self.ctx_ptr, obj_val, idx_val]);
                    return Ok(self.builder.inst_results(call)[0]);
                }
        // Sealed-struct fast path (roadmap #3, Move 3): a local proven to hold a
        // declared struct lowers `obj.field` to a direct slot read. Move 2 sealing
        // guarantees the instance is slot-backed with this layout, so the resolved
        // index is valid — no name lookup. Slot computed first so the layout
        // borrows end before `compile_expr` takes `&mut self`.
        let struct_slot: Option<usize> = if let ExprKind::Ident(ref var_name) = obj.kind {
            self.struct_locals
                .get(var_name)
                .and_then(|ty| self.struct_field_order.get(ty))
                .and_then(|fields| fields.iter().position(|f| f == field))
        } else {
            None
        };
        if let Some(slot) = struct_slot {
            let obj_val = self.compile_expr(&obj.kind)?;
            return Ok(self.compile_struct_slot_read(obj_val, slot));
        }
        let obj_val = self.compile_expr(&obj.kind)?;
        let field_bytes = field.as_bytes();
        let field_ptr = self.emit_static_bytes(field_bytes);
        let field_len = self
            .builder
            .ins()
            .iconst(types::I32, field_bytes.len() as i64);
        let call = self.builder.ins().call(
            self.rt.get_member,
            &[self.ctx_ptr, obj_val, field_ptr, field_len],
        );
        Ok(self.builder.inst_results(call)[0])
    }

    /// The probed `Heap`/`FieldStore` layout (Move 3b). Measured once from the
    /// real in-process layout, so the inlined offsets below are always exact.
    fn struct_abi(&self) -> &'static ryo_value::value::StructAbi {
        static ABI: std::sync::OnceLock<ryo_value::value::StructAbi> = std::sync::OnceLock::new();
        ABI.get_or_init(ryo_value::value::probe_struct_abi)
    }

    /// Increment `val`'s refcount iff it is a heap value (numbers/bools/null and
    /// arena values are skipped — `rt_clone_value` would no-op them, but the
    /// inline is-heap check keeps the numeric fast path call-free). Keeps slot
    /// reads/writes ownership-balanced with the runtime helpers.
    fn emit_incref_if_heap(&mut self, val: ir::Value) {
        use ir::condcodes::IntCC;
        let heap_bits_imm = self.struct_abi().heap_bits as i64;
        let heap_bits = self.builder.ins().iconst(types::I64, heap_bits_imm);
        let masked = self.builder.ins().band(val, heap_bits);
        let is_heap = self.builder.ins().icmp(IntCC::Equal, masked, heap_bits);
        let do_blk = self.builder.create_block();
        let cont = self.builder.create_block();
        self.builder.ins().brif(is_heap, do_blk, &[], cont, &[]);
        self.builder.switch_to_block(do_blk);
        self.builder.seal_block(do_blk);
        self.builder.ins().call(self.rt.clone_value, &[val]);
        self.builder.ins().jump(cont, &[]);
        self.builder.switch_to_block(cont);
        self.builder.seal_block(cont);
    }

    /// Decrement `val`'s refcount iff it is a heap value (drops it). Used to
    /// release the previous occupant of a slot before overwriting it.
    fn emit_drop_if_heap(&mut self, val: ir::Value) {
        use ir::condcodes::IntCC;
        let heap_bits_imm = self.struct_abi().heap_bits as i64;
        let heap_bits = self.builder.ins().iconst(types::I64, heap_bits_imm);
        let masked = self.builder.ins().band(val, heap_bits);
        let is_heap = self.builder.ins().icmp(IntCC::Equal, masked, heap_bits);
        let do_blk = self.builder.create_block();
        let cont = self.builder.create_block();
        self.builder.ins().brif(is_heap, do_blk, &[], cont, &[]);
        self.builder.switch_to_block(do_blk);
        self.builder.seal_block(do_blk);
        self.builder.ins().call(self.rt.drop_value, &[val]);
        self.builder.ins().jump(cont, &[]);
        self.builder.switch_to_block(cont);
        self.builder.seal_block(cont);
    }

    /// Inline a sealed-struct slot read (Move 3b): emit the
    /// `Value → Heap::StructInstance → FieldStore::Slots → values[slot]` pointer
    /// chase as native loads, guarded by an is-heap check plus the two
    /// discriminant checks. On any guard miss it falls back to the safe
    /// name/slot runtime helper `rt_get_member_idx`, so a wrong-typed value can
    /// never read out of bounds. Offsets/discriminants come from `struct_abi()`.
    fn compile_struct_slot_read(&mut self, obj_val: ir::Value, slot: usize) -> ir::Value {
        use ir::condcodes::IntCC;
        let abi = *self.struct_abi();

        let slow_block = self.builder.create_block();
        let merge_block = self.builder.create_block();
        self.builder.append_block_param(merge_block, types::I64);

        // Guard 1: is-heap — (obj & heap_bits) == heap_bits. Avoids derefing a
        // non-heap value (number/bool/null).
        let heap_bits = self.builder.ins().iconst(types::I64, abi.heap_bits as i64);
        let masked = self.builder.ins().band(obj_val, heap_bits);
        let is_heap = self.builder.ins().icmp(IntCC::Equal, masked, heap_bits);
        let after_g1 = self.builder.create_block();
        self.builder
            .ins()
            .brif(is_heap, after_g1, &[], slow_block, &[]);
        self.builder.switch_to_block(after_g1);
        self.builder.seal_block(after_g1);

        // heap_ptr = obj & ptr_mask  (the `*Heap` from Arc::into_raw).
        let ptr_mask = self.builder.ins().iconst(types::I64, abi.ptr_mask as i64);
        let heap_ptr = self.builder.ins().band(obj_val, ptr_mask);

        // Guard 2: Heap discriminant == StructInstance.
        let disc = self
            .builder
            .ins()
            .load(types::I8, MemFlags::trusted(), heap_ptr, 0);
        let want_disc = self
            .builder
            .ins()
            .iconst(types::I8, abi.heap_disc_struct_instance as i64);
        let disc_ok = self.builder.ins().icmp(IntCC::Equal, disc, want_disc);
        let after_g2 = self.builder.create_block();
        self.builder
            .ins()
            .brif(disc_ok, after_g2, &[], slow_block, &[]);
        self.builder.switch_to_block(after_g2);
        self.builder.seal_block(after_g2);

        // fs_ptr = heap_ptr + heap_to_fieldstore.
        let fs_ptr = self
            .builder
            .ins()
            .iadd_imm(heap_ptr, abi.heap_to_fieldstore as i64);

        // Guard 3: FieldStore discriminant == Slots.
        let fdisc = self
            .builder
            .ins()
            .load(types::I8, MemFlags::trusted(), fs_ptr, 0);
        let want_fdisc = self
            .builder
            .ins()
            .iconst(types::I8, abi.fieldstore_disc_slots as i64);
        let fdisc_ok = self.builder.ins().icmp(IntCC::Equal, fdisc, want_fdisc);
        let after_g3 = self.builder.create_block();
        self.builder
            .ins()
            .brif(fdisc_ok, after_g3, &[], slow_block, &[]);
        self.builder.switch_to_block(after_g3);
        self.builder.seal_block(after_g3);

        // base = *(fs_ptr + fieldstore_to_values)  (Box<[Value]> data pointer).
        let base = self.builder.ins().load(
            types::I64,
            MemFlags::trusted(),
            fs_ptr,
            abi.fieldstore_to_values as i32,
        );
        // val = *(base + slot * value_stride).
        let val = self.builder.ins().load(
            types::I64,
            MemFlags::trusted(),
            base,
            (slot * abi.value_stride) as i32,
        );
        // The slow path (`rt_get_member_idx`) returns an *owned* (cloned) value;
        // match that so downstream drops stay balanced (else a heap field read
        // dropped by `emit_loop_drops` would underflow the slot's refcount).
        self.emit_incref_if_heap(val);
        self.builder
            .ins()
            .jump(merge_block, &[BlockArg::Value(val)]);

        // Slow path: the safe runtime helper (handles non-Slots, wrong type, etc.).
        self.builder.switch_to_block(slow_block);
        self.builder.seal_block(slow_block);
        let idx_val = self.builder.ins().iconst(types::I32, slot as i64);
        let call = self
            .builder
            .ins()
            .call(self.rt.get_member_idx, &[self.ctx_ptr, obj_val, idx_val]);
        let slow_val = self.builder.inst_results(call)[0];
        self.builder
            .ins()
            .jump(merge_block, &[BlockArg::Value(slow_val)]);

        self.builder.switch_to_block(merge_block);
        self.builder.seal_block(merge_block);
        self.builder.block_params(merge_block)[0]
    }

    // ── Index access ────────────────────────────────────────────────

    fn compile_index(&mut self, obj: &Expr, idx: &Expr) -> Result<ir::Value, JitError> {
        let obj_val = self.compile_expr(&obj.kind)?;
        let idx_val = self.compile_expr(&idx.kind)?;
        let call = self
            .builder
            .ins()
            .call(self.rt.get_index, &[self.ctx_ptr, obj_val, idx_val]);
        Ok(self.builder.inst_results(call)[0])
    }

    // ── List literal ────────────────────────────────────────────────

    fn compile_list(&mut self, items: &[Expr]) -> Result<ir::Value, JitError> {
        let mut vals = Vec::with_capacity(items.len());
        for item in items {
            vals.push(self.compile_expr(&item.kind)?);
        }
        let arr_ptr = self.emit_stack_array(&vals);
        let count = self.builder.ins().iconst(types::I32, vals.len() as i64);
        let call = self
            .builder
            .ins()
            .call(self.rt.make_list, &[self.ctx_ptr, arr_ptr, count]);
        Ok(self.builder.inst_results(call)[0])
    }

    // ── Map literal ─────────────────────────────────────────────────

    fn compile_map(&mut self, entries: &[(MapKey, Expr)]) -> Result<ir::Value, JitError> {
        let mut key_vals = Vec::with_capacity(entries.len());
        let mut val_vals = Vec::with_capacity(entries.len());

        for (key, val_expr) in entries {
            // Convert key to a string Value
            let key_str = match key {
                MapKey::Ident(s) | MapKey::Str(s) => s.as_ref(),
            };
            let key_val = self.compile_str_literal(key_str)?;
            key_vals.push(key_val);
            val_vals.push(self.compile_expr(&val_expr.kind)?);
        }

        let keys_ptr = self.emit_stack_array(&key_vals);
        let vals_ptr = self.emit_stack_array(&val_vals);
        let count = self.builder.ins().iconst(types::I32, entries.len() as i64);
        let call = self
            .builder
            .ins()
            .call(self.rt.make_map, &[self.ctx_ptr, keys_ptr, vals_ptr, count]);
        Ok(self.builder.inst_results(call)[0])
    }

    // ── Coalesce ────────────────────────────────────────────────────

    fn compile_coalesce(&mut self, a: &Expr, b: &Expr) -> Result<ir::Value, JitError> {
        // a ?? b: if a is null, return b
        let a_val = self.compile_expr(&a.kind)?;
        let tag_null = self
            .builder
            .ins()
            .iconst(types::I64, Value::null().to_bits() as i64);
        let is_null = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::Equal, a_val, tag_null);

        let then_block = self.builder.create_block();
        let else_block = self.builder.create_block();
        let merge_block = self.builder.create_block();
        self.builder.append_block_param(merge_block, types::I64);

        self.builder
            .ins()
            .brif(is_null, then_block, &[], else_block, &[]);

        // a is null → evaluate b
        self.builder.switch_to_block(then_block);
        self.builder.seal_block(then_block);
        let b_val = self.compile_expr(&b.kind)?;
        self.builder
            .ins()
            .jump(merge_block, &[BlockArg::Value(b_val)]);

        // a is not null → use a
        self.builder.switch_to_block(else_block);
        self.builder.seal_block(else_block);
        self.builder
            .ins()
            .jump(merge_block, &[BlockArg::Value(a_val)]);

        self.builder.switch_to_block(merge_block);
        self.builder.seal_block(merge_block);
        Ok(self.builder.block_params(merge_block)[0])
    }

    // ── For-in loop ───────────────────────────────────────────────

    fn compile_for_in(
        &mut self,
        variable: &Expr,
        iterable: &Expr,
        body: &Block,
    ) -> Result<ir::Value, JitError> {
        // Extract the loop variable name from the Ident expression.
        let var_name = match &variable.kind {
            ExprKind::Ident(name) => name.clone(),
            _ => {
                return Err(JitError::Unsupported(
                    "for-in with non-ident variable".into(),
                ));
            }
        };

        // ── Range fast-path ─────────────────────────────────────────
        // Detect `for i in range(...)` and lower to a native counter
        // loop instead of materialising the entire list.
        if let ExprKind::Call(callee, args) = &iterable.kind
            && let ExprKind::Ident(name) = &callee.kind
                && name == "range" && (1..=3).contains(&args.len()) {
                    return self.compile_for_range(&var_name, args, body);
                }

        // ── General list iteration ──────────────────────────────────
        // Evaluate the iterable once.
        let iterable_val = self.compile_expr(&iterable.kind)?;

        // Get length: rt_iter_len(ctx, iterable) → i32
        let len_call = self
            .builder
            .ins()
            .call(self.rt.iter_len, &[self.ctx_ptr, iterable_val]);
        let len = self.builder.inst_results(len_call)[0]; // i32

        // Counter variable.
        let counter_var = self.builder.declare_var(types::I32);
        let zero = self.builder.ins().iconst(types::I32, 0);
        self.builder.def_var(counter_var, zero);

        // Loop variable.
        let loop_var = self.builder.declare_var(types::I64);
        let null_bits = Value::null().to_bits();
        let null_val = self.builder.ins().iconst(types::I64, null_bits as i64);
        self.builder.def_var(loop_var, null_val);
        self.locals.insert(var_name.clone(), loop_var);

        let header_block = self.builder.create_block();
        let body_block = self.builder.create_block();
        let exit_block = self.builder.create_block();

        let prev_break = self.break_block.replace(exit_block);
        let prev_continue = self.continue_block.replace(header_block);

        self.builder.ins().jump(header_block, &[]);

        // Header: check counter < len
        self.builder.switch_to_block(header_block);
        let counter = self.builder.use_var(counter_var);
        let done =
            self.builder
                .ins()
                .icmp(ir::condcodes::IntCC::SignedGreaterThanOrEqual, counter, len);
        self.builder
            .ins()
            .brif(done, exit_block, &[], body_block, &[]);

        // Body: get element, set loop var, compile body, increment counter
        self.builder.switch_to_block(body_block);
        self.builder.seal_block(body_block);
        let i_body = self.builder.use_var(counter_var);
        let elem_call = self
            .builder
            .ins()
            .call(self.rt.iter_get, &[self.ctx_ptr, iterable_val, i_body]);
        let elem = self.builder.inst_results(elem_call)[0];
        self.builder.def_var(loop_var, elem);
        let locals_before = self.locals.clone();
        let _ = self.compile_block(body)?;
        self.emit_loop_drops(&locals_before);
        let loop_val = self.builder.use_var(loop_var);
        self.builder.ins().call(self.rt.drop_value, &[loop_val]);
        let i_after = self.builder.use_var(counter_var);
        let one = self.builder.ins().iconst(types::I32, 1);
        let next_i = self.builder.ins().iadd(i_after, one);
        self.builder.def_var(counter_var, next_i);
        self.builder.ins().jump(header_block, &[]);

        self.builder.seal_block(header_block);

        self.break_block = prev_break;
        self.continue_block = prev_continue;

        self.builder.switch_to_block(exit_block);
        self.builder.seal_block(exit_block);
        let null_bits = Value::null().to_bits();
        Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
    }

    // ── Optimised range loop ────────────────────────────────────────

    /// Lower `for VAR in range(...)` to a native counter loop.
    ///
    /// Instead of materialising 50 M `Value`s and calling `rt_iter_get`
    /// per iteration, this emits:
    ///
    /// ```text
    ///   counter = start
    ///   loop:
    ///     if !(counter < end)  break      // or > for negative step
    ///     VAR = nan_box(counter)
    ///     <body>
    ///     counter += step
    /// ```
    fn compile_for_range(
        &mut self,
        var_name: &str,
        args: &[Arg],
        body: &Block,
    ) -> Result<ir::Value, JitError> {
        // Parse range args: range(end), range(start, end), range(start, end, step)
        let (start_f64, end_f64, step_f64, step_positive) = match args.len() {
            1 => {
                let end = self.compile_expr(&args[0].expr().kind)?;
                let end_f = self.builder.ins().bitcast(types::F64, MemFlags::new(), end);
                let start_f = self.builder.ins().f64const(0.0);
                let step_f = self.builder.ins().f64const(1.0);
                (start_f, end_f, step_f, Some(true))
            }
            2 => {
                let start = self.compile_expr(&args[0].expr().kind)?;
                let end = self.compile_expr(&args[1].expr().kind)?;
                let start_f = self
                    .builder
                    .ins()
                    .bitcast(types::F64, MemFlags::new(), start);
                let end_f = self.builder.ins().bitcast(types::F64, MemFlags::new(), end);
                let step_f = self.builder.ins().f64const(1.0);
                (start_f, end_f, step_f, Some(true))
            }
            3 => {
                let start = self.compile_expr(&args[0].expr().kind)?;
                let end = self.compile_expr(&args[1].expr().kind)?;
                let step = self.compile_expr(&args[2].expr().kind)?;
                let start_f = self
                    .builder
                    .ins()
                    .bitcast(types::F64, MemFlags::new(), start);
                let end_f = self.builder.ins().bitcast(types::F64, MemFlags::new(), end);
                let step_f = self
                    .builder
                    .ins()
                    .bitcast(types::F64, MemFlags::new(), step);
                let sign = Self::static_step_sign(args[2].expr());
                (start_f, end_f, step_f, sign)
            }
            _ => unreachable!(),
        };

        // Counter variable (raw f64).
        let counter_var = self.builder.declare_var(types::F64);
        self.builder.def_var(counter_var, start_f64);

        // Loop variable (NaN-boxed i64 for body code).
        let loop_var = self.builder.declare_var(types::I64);
        let start_boxed = self
            .builder
            .ins()
            .bitcast(types::I64, MemFlags::new(), start_f64);
        self.builder.def_var(loop_var, start_boxed);
        self.locals.insert(var_name.to_string(), loop_var);
        // Range counter is always numeric — enables Add fast-path in body.
        self.local_types.insert(var_name.to_string(), VarType::Num);

        let header_block = self.builder.create_block();
        let body_block = self.builder.create_block();
        let latch_block = self.builder.create_block();
        let exit_block = self.builder.create_block();

        // `continue` goes to latch (increment) so the counter advances.
        let prev_break = self.break_block.replace(exit_block);
        let prev_continue = self.continue_block.replace(latch_block);

        self.builder.ins().jump(header_block, &[]);

        // ── Header: bounds check ────────────────────────────────────
        self.builder.switch_to_block(header_block);
        let counter = self.builder.use_var(counter_var);

        let should_continue = match step_positive {
            Some(true) => {
                self.builder
                    .ins()
                    .fcmp(ir::condcodes::FloatCC::LessThan, counter, end_f64)
            }
            Some(false) => {
                self.builder
                    .ins()
                    .fcmp(ir::condcodes::FloatCC::GreaterThan, counter, end_f64)
            }
            None => {
                // Dynamic step: (end - counter) * step > 0
                let diff = self.builder.ins().fsub(end_f64, counter);
                let product = self.builder.ins().fmul(diff, step_f64);
                let zero = self.builder.ins().f64const(0.0);
                self.builder
                    .ins()
                    .fcmp(ir::condcodes::FloatCC::GreaterThan, product, zero)
            }
        };

        self.builder
            .ins()
            .brif(should_continue, body_block, &[], exit_block, &[]);

        // ── Body ────────────────────────────────────────────────────
        self.builder.switch_to_block(body_block);
        self.builder.seal_block(body_block);

        // Set loop variable to NaN-boxed counter.
        let i_f64 = self.builder.use_var(counter_var);
        let i_boxed = self
            .builder
            .ins()
            .bitcast(types::I64, MemFlags::new(), i_f64);
        self.builder.def_var(loop_var, i_boxed);

        let _ = self.compile_block(body)?;
        self.builder.ins().jump(latch_block, &[]);

        // ── Latch: increment counter ────────────────────────────────
        self.builder.switch_to_block(latch_block);
        self.builder.seal_block(latch_block);
        let cur = self.builder.use_var(counter_var);
        let next = self.builder.ins().fadd(cur, step_f64);
        self.builder.def_var(counter_var, next);
        self.builder.ins().jump(header_block, &[]);

        // ── Finalize ────────────────────────────────────────────────
        self.builder.seal_block(header_block);

        self.break_block = prev_break;
        self.continue_block = prev_continue;

        self.builder.switch_to_block(exit_block);
        self.builder.seal_block(exit_block);
        let null_bits = Value::null().to_bits();
        Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
    }

    /// Determine the sign of a step expression at compile time.
    fn static_step_sign(expr: &Expr) -> Option<bool> {
        match &expr.kind {
            ExprKind::Number(n) => {
                if *n > 0.0 {
                    Some(true)
                } else if *n < 0.0 {
                    Some(false)
                } else {
                    None
                }
            }
            ExprKind::Unary(UnOp::Neg, inner) => match &inner.kind {
                ExprKind::Number(n) => {
                    if *n > 0.0 {
                        Some(false)
                    } else if *n < 0.0 {
                        Some(true)
                    } else {
                        None
                    }
                }
                _ => None,
            },
            _ => None,
        }
    }

    // ── Infinite loop ───────────────────────────────────────────────

    fn compile_loop(&mut self, body: &Block) -> Result<ir::Value, JitError> {
        let header_block = self.builder.create_block();
        let exit_block = self.builder.create_block();

        let prev_break = self.break_block.replace(exit_block);
        let prev_continue = self.continue_block.replace(header_block);

        self.builder.ins().jump(header_block, &[]);

        self.builder.switch_to_block(header_block);
        let locals_before = self.locals.clone();
        let _ = self.compile_block(body)?;
        self.emit_loop_drops(&locals_before);
        self.builder.ins().jump(header_block, &[]);

        self.builder.seal_block(header_block);

        self.break_block = prev_break;
        self.continue_block = prev_continue;

        self.builder.switch_to_block(exit_block);
        self.builder.seal_block(exit_block);
        let null_bits = Value::null().to_bits();
        Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
    }

    // ── Match expression ────────────────────────────────────────────

    fn compile_match(
        &mut self,
        value: &Expr,
        arms: &[(Pattern, Expr)],
    ) -> Result<ir::Value, JitError> {
        let scrutinee = self.compile_expr(&value.kind)?;
        let merge_block = self.builder.create_block();
        self.builder.append_block_param(merge_block, types::I64);

        let mut has_wildcard = false;

        for (i, (pattern, body)) in arms.iter().enumerate() {
            let is_last = i == arms.len() - 1;

            match pattern {
                Pattern::Wildcard => {
                    // Wildcard always matches — compile body and jump to merge.
                    let val = self.compile_expr(&body.kind)?;
                    self.builder
                        .ins()
                        .jump(merge_block, &[BlockArg::Value(val)]);
                    has_wildcard = true;
                    break;
                }
                _ => {
                    let match_block = self.builder.create_block();
                    let next_block = self.builder.create_block();

                    // Null, Bool, and Number patterns can be compared inline
                    // (their NaN-boxed bit representations are unique), avoiding
                    // the rt_match_eq trampoline call.
                    match pattern {
                        Pattern::Null | Pattern::Bool(_) | Pattern::Number(_) => {
                            let pat_bits = match pattern {
                                Pattern::Null => Value::null().to_bits(),
                                Pattern::Bool(b) => Value::bool_(*b).to_bits(),
                                Pattern::Number(n) => Value::number(*n).to_bits(),
                                _ => unreachable!(),
                            };
                            let pat_val = self.builder.ins().iconst(types::I64, pat_bits as i64);
                            let is_match = self.builder.ins().icmp(
                                ir::condcodes::IntCC::Equal,
                                scrutinee,
                                pat_val,
                            );
                            self.builder
                                .ins()
                                .brif(is_match, match_block, &[], next_block, &[]);
                        }
                        Pattern::Str(s) | Pattern::IStr(s) => {
                            let pat_val = self.compile_str_literal(s)?;
                            let eq_call = self
                                .builder
                                .ins()
                                .call(self.rt.match_eq, &[self.ctx_ptr, scrutinee, pat_val]);
                            let eq_result = self.builder.inst_results(eq_call)[0];
                            let tag_true = self
                                .builder
                                .ins()
                                .iconst(types::I64, Value::bool_(true).to_bits() as i64);
                            let is_match = self.builder.ins().icmp(
                                ir::condcodes::IntCC::Equal,
                                eq_result,
                                tag_true,
                            );
                            self.builder
                                .ins()
                                .brif(is_match, match_block, &[], next_block, &[]);
                        }
                        Pattern::Wildcard => unreachable!(),
                        Pattern::Duration(_) => {
                            // Duration heap-comparison not supported in JIT fast-path.
                            return Err(JitError::Unsupported(
                                "Duration match patterns not supported in JIT".into(),
                            ));
                        }
                    }

                    // Match body.
                    self.builder.switch_to_block(match_block);
                    self.builder.seal_block(match_block);
                    let body_val = self.compile_expr(&body.kind)?;
                    self.builder
                        .ins()
                        .jump(merge_block, &[BlockArg::Value(body_val)]);

                    // Continue to next arm.
                    self.builder.switch_to_block(next_block);
                    self.builder.seal_block(next_block);

                    if is_last {
                        // Last non-wildcard arm missed — fall through with null.
                        let null_bits = Value::null().to_bits();
                        let null_val = self.builder.ins().iconst(types::I64, null_bits as i64);
                        self.builder
                            .ins()
                            .jump(merge_block, &[BlockArg::Value(null_val)]);
                    }
                }
            }
        }

        // If no arms at all, jump to merge with null.
        if arms.is_empty() || (!has_wildcard && arms.is_empty()) {
            let null_bits = Value::null().to_bits();
            let null_val = self.builder.ins().iconst(types::I64, null_bits as i64);
            self.builder
                .ins()
                .jump(merge_block, &[BlockArg::Value(null_val)]);
        }

        self.builder.switch_to_block(merge_block);
        self.builder.seal_block(merge_block);
        Ok(self.builder.block_params(merge_block)[0])
    }

    // ── Struct init ─────────────────────────────────────────────────

    fn compile_struct_init(
        &mut self,
        name: &str,
        fields: &[(String, Expr)],
    ) -> Result<ir::Value, JitError> {
        // Compile field names as string values and field values.
        let mut key_vals = Vec::with_capacity(fields.len());
        let mut val_vals = Vec::with_capacity(fields.len());
        for (key, expr) in fields {
            key_vals.push(self.compile_str_literal(key)?);
            val_vals.push(self.compile_expr(&expr.kind)?);
        }

        let name_bytes = name.as_bytes();
        let name_ptr = self.emit_static_bytes(name_bytes);
        let name_len = self
            .builder
            .ins()
            .iconst(types::I32, name_bytes.len() as i64);
        let keys_ptr = self.emit_stack_array(&key_vals);
        let vals_ptr = self.emit_stack_array(&val_vals);
        let count = self.builder.ins().iconst(types::I32, fields.len() as i64);

        let call = self.builder.ins().call(
            self.rt.struct_init,
            &[self.ctx_ptr, name_ptr, name_len, keys_ptr, vals_ptr, count],
        );
        Ok(self.builder.inst_results(call)[0])
    }

    // ── Field assign ────────────────────────────────────────────────

    fn compile_field_assign(
        &mut self,
        obj: &Expr,
        field: &str,
        val: &Expr,
    ) -> Result<ir::Value, JitError> {
        // Sealed-struct fast path (Move 3b): a write through a local proven to
        // hold a declared struct lowers to an inlined slot store. Resolve the
        // slot first so the layout borrows end before compiling sub-exprs.
        let struct_slot: Option<usize> = if let ExprKind::Ident(ref var_name) = obj.kind {
            self.struct_locals
                .get(var_name)
                .and_then(|ty| self.struct_field_order.get(ty))
                .and_then(|fields| fields.iter().position(|f| f == field))
        } else {
            None
        };
        if let Some(slot) = struct_slot {
            let obj_val = self.compile_expr(&obj.kind)?;
            let val_val = self.compile_expr(&val.kind)?;
            return Ok(self.compile_struct_slot_write(obj_val, slot, val_val, field));
        }

        let obj_val = self.compile_expr(&obj.kind)?;
        let val_val = self.compile_expr(&val.kind)?;
        let field_bytes = field.as_bytes();
        let field_ptr = self.emit_static_bytes(field_bytes);
        let field_len = self
            .builder
            .ins()
            .iconst(types::I32, field_bytes.len() as i64);
        let call = self.builder.ins().call(
            self.rt.field_assign,
            &[self.ctx_ptr, obj_val, field_ptr, field_len, val_val],
        );
        Ok(self.builder.inst_results(call)[0])
    }

    /// Inline a sealed-struct slot store (Move 3b): `obj.field = val`. Same
    /// guard chain as the read (is-heap + Heap-disc + Slots-disc) plus a
    /// **frozen** guard (immutability), then `incref new → store → drop old`
    /// (refcount-balanced; numeric fields skip both via `is-heap`). Any guard
    /// miss — non-struct, non-Slots, or frozen — falls back to the safe
    /// `rt_field_assign` (which also produces the frozen/immutability error).
    fn compile_struct_slot_write(
        &mut self,
        obj_val: ir::Value,
        slot: usize,
        val_val: ir::Value,
        field: &str,
    ) -> ir::Value {
        use ir::condcodes::IntCC;
        let abi = *self.struct_abi();

        let slow_block = self.builder.create_block();
        let merge_block = self.builder.create_block();
        self.builder.append_block_param(merge_block, types::I64);

        // Guard 1: is-heap(obj).
        let heap_bits = self.builder.ins().iconst(types::I64, abi.heap_bits as i64);
        let masked = self.builder.ins().band(obj_val, heap_bits);
        let is_heap = self.builder.ins().icmp(IntCC::Equal, masked, heap_bits);
        let after_g1 = self.builder.create_block();
        self.builder
            .ins()
            .brif(is_heap, after_g1, &[], slow_block, &[]);
        self.builder.switch_to_block(after_g1);
        self.builder.seal_block(after_g1);

        let ptr_mask = self.builder.ins().iconst(types::I64, abi.ptr_mask as i64);
        let heap_ptr = self.builder.ins().band(obj_val, ptr_mask);

        // Guard 2: Heap disc == StructInstance.
        let disc = self
            .builder
            .ins()
            .load(types::I8, MemFlags::trusted(), heap_ptr, 0);
        let want_disc = self
            .builder
            .ins()
            .iconst(types::I8, abi.heap_disc_struct_instance as i64);
        let disc_ok = self.builder.ins().icmp(IntCC::Equal, disc, want_disc);
        let after_g2 = self.builder.create_block();
        self.builder
            .ins()
            .brif(disc_ok, after_g2, &[], slow_block, &[]);
        self.builder.switch_to_block(after_g2);
        self.builder.seal_block(after_g2);

        let fs_ptr = self
            .builder
            .ins()
            .iadd_imm(heap_ptr, abi.heap_to_fieldstore as i64);

        // Guard 3: FieldStore disc == Slots.
        let fdisc = self
            .builder
            .ins()
            .load(types::I8, MemFlags::trusted(), fs_ptr, 0);
        let want_fdisc = self
            .builder
            .ins()
            .iconst(types::I8, abi.fieldstore_disc_slots as i64);
        let fdisc_ok = self.builder.ins().icmp(IntCC::Equal, fdisc, want_fdisc);
        let after_g3 = self.builder.create_block();
        self.builder
            .ins()
            .brif(fdisc_ok, after_g3, &[], slow_block, &[]);
        self.builder.switch_to_block(after_g3);
        self.builder.seal_block(after_g3);

        // Guard 4: not frozen (immutability). frozen flag is a byte: 0 = mutable.
        let frozen_addr = self
            .builder
            .ins()
            .iadd_imm(fs_ptr, abi.frozen_offset as i64);
        let frozen = self
            .builder
            .ins()
            .load(types::I8, MemFlags::trusted(), frozen_addr, 0);
        let zero8 = self.builder.ins().iconst(types::I8, 0);
        let not_frozen = self.builder.ins().icmp(IntCC::Equal, frozen, zero8);
        let after_g4 = self.builder.create_block();
        self.builder
            .ins()
            .brif(not_frozen, after_g4, &[], slow_block, &[]);
        self.builder.switch_to_block(after_g4);
        self.builder.seal_block(after_g4);

        // Fast store: base = Box data ptr; read old; incref new; store; drop old.
        let base = self.builder.ins().load(
            types::I64,
            MemFlags::trusted(),
            fs_ptr,
            abi.fieldstore_to_values as i32,
        );
        let off = (slot * abi.value_stride) as i32;
        let old = self
            .builder
            .ins()
            .load(types::I64, MemFlags::trusted(), base, off);
        self.emit_incref_if_heap(val_val);
        self.builder
            .ins()
            .store(MemFlags::trusted(), val_val, base, off);
        self.emit_drop_if_heap(old);
        self.builder
            .ins()
            .jump(merge_block, &[BlockArg::Value(val_val)]);

        // Slow path: safe runtime helper (handles non-Slots, wrong type, frozen).
        self.builder.switch_to_block(slow_block);
        self.builder.seal_block(slow_block);
        let field_bytes = field.as_bytes();
        let field_ptr = self.emit_static_bytes(field_bytes);
        let field_len = self
            .builder
            .ins()
            .iconst(types::I32, field_bytes.len() as i64);
        let call = self.builder.ins().call(
            self.rt.field_assign,
            &[self.ctx_ptr, obj_val, field_ptr, field_len, val_val],
        );
        let slow_val = self.builder.inst_results(call)[0];
        self.builder
            .ins()
            .jump(merge_block, &[BlockArg::Value(slow_val)]);

        self.builder.switch_to_block(merge_block);
        self.builder.seal_block(merge_block);
        self.builder.block_params(merge_block)[0]
    }

    // ── Index assign ────────────────────────────────────────────────

    fn compile_index_assign(
        &mut self,
        obj: &Expr,
        idx: &Expr,
        val: &Expr,
    ) -> Result<ir::Value, JitError> {
        let obj_val = self.compile_expr(&obj.kind)?;
        let idx_val = self.compile_expr(&idx.kind)?;
        let val_val = self.compile_expr(&val.kind)?;
        let call = self.builder.ins().call(
            self.rt.index_assign,
            &[self.ctx_ptr, obj_val, idx_val, val_val],
        );
        Ok(self.builder.inst_results(call)[0])
    }

    // ── Set headers ─────────────────────────────────────────────────

    fn compile_set_headers(&mut self, fields: &[(String, Expr)]) -> Result<ir::Value, JitError> {
        for (key, expr) in fields {
            let val = self.compile_expr(&expr.kind)?;
            let key_bytes = key.as_bytes();
            let key_ptr = self.emit_static_bytes(key_bytes);
            let key_len = self
                .builder
                .ins()
                .iconst(types::I32, key_bytes.len() as i64);
            let _call = self
                .builder
                .ins()
                .call(self.rt.set_header, &[self.ctx_ptr, key_ptr, key_len, val]);
        }
        let null_bits = Value::null().to_bits();
        Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
    }

    // ── Set cookies ─────────────────────────────────────────────────

    fn compile_set_cookies(&mut self, entries: &[CookieEntry]) -> Result<ir::Value, JitError> {
        for entry in entries {
            let val = self.compile_expr(&entry.value.kind)?;
            let name_bytes = entry.name.as_bytes();
            let name_ptr = self.emit_static_bytes(name_bytes);
            let name_len = self
                .builder
                .ins()
                .iconst(types::I32, name_bytes.len() as i64);
            let _call = self
                .builder
                .ins()
                .call(self.rt.set_cookie, &[self.ctx_ptr, name_ptr, name_len, val]);
        }
        let null_bits = Value::null().to_bits();
        Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
    }

    // ── Config service dispatch ─────────────────────────────────────

    fn try_compile_db_query(
        &mut self,
        callee: &Expr,
        positional_exprs: &[&Expr],
    ) -> Result<Option<ir::Value>, JitError> {
        let ExprKind::Member(obj, method) = &callee.kind else {
            return Ok(None);
        };
        let db_method = match method.as_str() {
            "query_one" => super::DbMethod::QueryOne,
            "query" => super::DbMethod::Query,
            "execute" | "exec" => super::DbMethod::Execute,
            _ => return Ok(None),
        };
        let sql = match positional_exprs.first() {
            Some(e) => match &e.kind {
                ExprKind::Str(s) => s.as_str(),
                _ => return Ok(None),
            },
            None => return Ok(None),
        };
        let (kind, config_name) = match &obj.kind {
            ExprKind::Ident(ns)
                if !self.locals.contains_key(ns.as_str()) && is_runtime_global_namespace(ns) =>
            {
                (ns.to_string(), "default".to_string())
            }
            ExprKind::Ident(name) => {
                if let Some(origin) = self.config_ns_origins.get(name.as_str()) {
                    origin.clone()
                } else {
                    return Ok(None);
                }
            }
            ExprKind::Member(inner, cfg_name) => {
                if let ExprKind::Ident(ns) = &inner.kind {
                    if is_runtime_global_namespace(ns) {
                        (ns.to_string(), cfg_name.to_string())
                    } else {
                        return Ok(None);
                    }
                } else {
                    return Ok(None);
                }
            }
            _ => return Ok(None),
        };
        let mut param_vals = Vec::new();
        if let Some(params_expr) = positional_exprs.get(1) {
            if let ExprKind::List(elements) = &params_expr.kind {
                for elem in elements {
                    param_vals.push(self.compile_expr(&elem.kind)?);
                }
            } else {
                return Ok(None);
            }
        }
        // A recognized, compilable DB call. The old blocking `rt_db_exec_compiled`
        // path used `block_on`, which serializes on the async runtime and
        // benchmarks ~3.7× slower than the executor's native `.await`. So we ONLY
        // compile the async suspend/resume path (eligible top-level routes); every
        // other DB call bails to the executor, which awaits it properly.
        if !self.suspend_mode {
            return Err(JitError::Unsupported(
                "db call not in async-suspend position; defer to executor".into(),
            ));
        }

        // Phase 4: resolve to the global registry query_id if we have one.
        // The lookup runs once per JIT-compiled call site at compile time;
        // the resulting `Option<u16>` is baked into the JIT context's
        // `CompiledQuery` and used by the runtime trampoline to pick the
        // compiled vs generic dispatch path.
        let registry_query_id = self.query_registry.and_then(|reg| {
            use ryo_compiler::query_registry::CompiledQueryMethod;
            let m = match db_method {
                super::DbMethod::Query => CompiledQueryMethod::Query,
                super::DbMethod::QueryOne => CompiledQueryMethod::QueryOne,
                super::DbMethod::Execute => CompiledQueryMethod::Execute,
            };
            reg.lookup_query_id(sql, m, &config_name)
        });

        let query_id = self.compiled_queries.len();
        self.compiled_queries.push(super::CompiledQuery {
            config_kind: kind,
            config_name,
            method: db_method,
            sql: sql.to_string(),
            registry_query_id,
        });
        let query_id_val = self.builder.ins().iconst(types::I32, query_id as i64);
        let params_ptr = self.emit_stack_array(&param_vals);
        let nparams = self
            .builder
            .ins()
            .iconst(types::I32, param_vals.len() as i64);

        // ── Async suspend/resume ────────────────────────────────────
        // Spill every live local (the entry prologue re-binds params, but user
        // locals would be lost across the return + re-entry), record the pending
        // query, and return JIT_SUSPENDED. The HTTP handler runs the query
        // asynchronously, writes the result, and re-enters; the entry dispatch
        // jumps to the resume block created below.
        let mut spill: Vec<Variable> = Vec::with_capacity(self.locals.len());
        for (_, &var) in self.locals.iter() {
            spill.push(var);
        }
        for (_, fields) in self.scalar_fields.iter() {
            for (_, &var) in fields.iter() {
                spill.push(var);
            }
        }
        if spill.len() > 64 {
            return Err(JitError::Unsupported(
                "too many live locals across DB suspension".into(),
            ));
        }
        for &var in spill.iter() {
            let v = self.builder.use_var(var);
            self.builder
                .ins()
                .call(self.rt.spill_push, &[self.ctx_ptr, v]);
        }
        let resume_id = (self.resume_blocks.len() + 1) as i64;
        let resume_val = self.builder.ins().iconst(types::I32, resume_id);
        let susp_call = self.builder.ins().call(
            self.rt.suspend_for_db,
            &[self.ctx_ptr, query_id_val, params_ptr, nparams, resume_val],
        );
        let sentinel = self.builder.inst_results(susp_call)[0];
        self.builder.ins().return_(&[sentinel]);

        // Resume block: restore locals (LIFO: pop in reverse of spill order),
        // load the query result, throw-check. Left unsealed here; the entry
        // dispatch fixup seals it once its (single) predecessor brif is emitted.
        let resume_block = self.builder.create_block();
        self.resume_blocks.push(resume_block);
        self.builder.switch_to_block(resume_block);
        for &var in spill.iter().rev() {
            let rc = self.builder.ins().call(self.rt.spill_pop, &[self.ctx_ptr]);
            let restored = self.builder.inst_results(rc)[0];
            self.builder.def_var(var, restored);
        }
        let load = self
            .builder
            .ins()
            .call(self.rt.load_db_result, &[self.ctx_ptr]);
        let result = self.builder.inst_results(load)[0];
        Ok(Some(self.emit_throw_check(result)))
    }

    fn compile_config_call(
        &mut self,
        kind: &str,
        config_name: &str,
        method: &str,
        arg_vals: &[ir::Value],
    ) -> Result<ir::Value, JitError> {
        let kind_ptr = self.emit_static_bytes(kind.as_bytes());
        let kind_len = self.builder.ins().iconst(types::I32, kind.len() as i64);
        let cfg_ptr = self.emit_static_bytes(config_name.as_bytes());
        let cfg_len = self
            .builder
            .ins()
            .iconst(types::I32, config_name.len() as i64);
        let method_ptr = self.emit_static_bytes(method.as_bytes());
        let method_len = self.builder.ins().iconst(types::I32, method.len() as i64);
        let args_ptr = self.emit_stack_array(arg_vals);
        let nargs = self.builder.ins().iconst(types::I32, arg_vals.len() as i64);

        let call = self.builder.ins().call(
            self.rt.config_dispatch,
            &[
                self.ctx_ptr,
                kind_ptr,
                kind_len,
                cfg_ptr,
                cfg_len,
                method_ptr,
                method_len,
                args_ptr,
                nargs,
            ],
        );
        let result = self.builder.inst_results(call)[0];
        Ok(self.emit_throw_check(result))
    }

    // ── Parallel block execution ──────────────────────────────────────

    fn compile_parallel(&mut self, tasks: &[ParallelTask]) -> Result<ir::Value, JitError> {
        let group_idx = self.parallel_groups.len();

        let task_descs: Vec<super::ParallelTaskDescriptor> = tasks
            .iter()
            .map(|t| super::ParallelTaskDescriptor {
                mode: t.mode.clone(),
                target: t.target.clone(),
                expr: t.expr.clone(),
            })
            .collect();

        let captured: Vec<(String, Variable)> = self
            .locals
            .iter()
            .map(|(name, &var)| (name.clone(), var))
            .collect();
        let captured_names: Vec<String> = captured.iter().map(|(n, _)| n.clone()).collect();

        self.parallel_groups.push(super::ParallelTaskGroup {
            tasks: task_descs,
            captured_names,
        });

        // Spill all current locals to a stack array.
        let spill_vals: Vec<ir::Value> = captured
            .iter()
            .map(|(_, var)| self.builder.use_var(*var))
            .collect();
        let spill_ptr = self.emit_stack_array(&spill_vals);
        let spill_count = self
            .builder
            .ins()
            .iconst(types::I32, spill_vals.len() as i64);

        // Count JoinValue tasks for results buffer.
        let join_value_count = tasks
            .iter()
            .filter(|t| t.mode == ParallelMode::JoinValue)
            .count();

        let results_buf = if join_value_count > 0 {
            let size = (join_value_count * 8) as u32;
            let slot = self.builder.create_sized_stack_slot(ir::StackSlotData::new(
                ir::StackSlotKind::ExplicitSlot,
                size,
                3,
            ));
            self.builder.ins().stack_addr(self.pointer_type, slot, 0)
        } else {
            self.builder.ins().iconst(self.pointer_type, 0)
        };

        let group_idx_val = self.builder.ins().iconst(types::I32, group_idx as i64);
        let call = self.builder.ins().call(
            self.rt.parallel_exec,
            &[
                self.ctx_ptr,
                group_idx_val,
                spill_ptr,
                spill_count,
                results_buf,
            ],
        );
        let status = self.builder.inst_results(call)[0];

        // Check for error.
        let zero = self.builder.ins().iconst(types::I64, 0);
        let has_error = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::NotEqual, status, zero);

        let ok_block = self.builder.create_block();
        if let Some(catch_block) = self.throw_target {
            self.builder
                .ins()
                .brif(has_error, catch_block, &[], ok_block, &[]);
        } else if let Some(merge) = self.return_merge {
            let err_block = self.builder.create_block();
            self.builder
                .ins()
                .brif(has_error, err_block, &[], ok_block, &[]);
            self.builder.switch_to_block(err_block);
            self.builder.seal_block(err_block);
            let null_bits = Value::null().to_bits();
            let null_val = self.builder.ins().iconst(types::I64, null_bits as i64);
            self.builder
                .ins()
                .jump(merge, &[ir::BlockArg::Value(null_val)]);
        } else {
            let err_block = self.builder.create_block();
            self.builder
                .ins()
                .brif(has_error, err_block, &[], ok_block, &[]);
            self.builder.switch_to_block(err_block);
            self.builder.seal_block(err_block);
            let null_bits = Value::null().to_bits();
            let null_val = self.builder.ins().iconst(types::I64, null_bits as i64);
            self.builder.ins().return_(&[null_val]);
        }

        self.builder.switch_to_block(ok_block);
        self.builder.seal_block(ok_block);

        // Load JoinValue results into new Cranelift variables.
        let mut result_idx = 0;
        for task in tasks {
            if task.mode == ParallelMode::JoinValue
                && let Some(ref target) = task.target {
                    let offset = result_idx * 8;
                    let val = self.builder.ins().load(
                        types::I64,
                        ir::MemFlags::trusted(),
                        results_buf,
                        offset,
                    );
                    let var = self.builder.declare_var(types::I64);
                    self.builder.def_var(var, val);
                    self.locals.insert(target.clone(), var);
                    result_idx += 1;
                }
        }

        let null_bits = Value::null().to_bits();
        Ok(self.builder.ins().iconst(types::I64, null_bits as i64))
    }

    // ── Throw check after calls ──────────────────────────────────────

    /// Emit a throw-check after a call that may set `ctx.thrown`.
    /// If a throw is detected:
    ///   - With `throw_target` (inside catch): jumps to the catch handler.
    ///   - Without `throw_target`: returns immediately (propagates throw).
    ///
    /// Returns the call result value for the non-thrown continuation.
    fn emit_throw_check(&mut self, call_result: ir::Value) -> ir::Value {
        let check_call = self
            .builder
            .ins()
            .call(self.rt.check_thrown, &[self.ctx_ptr]);
        let thrown_bits = self.builder.inst_results(check_call)[0];

        let zero = self.builder.ins().iconst(types::I64, 0);
        let has_thrown = self
            .builder
            .ins()
            .icmp(ir::condcodes::IntCC::NotEqual, thrown_bits, zero);

        let continue_block = self.builder.create_block();

        if let Some(catch_block) = self.throw_target {
            // Inside a catch expression — route to the handler.
            self.builder
                .ins()
                .brif(has_thrown, catch_block, &[], continue_block, &[]);
        } else {
            // No catch — propagate by returning immediately.
            let throw_return_block = self.builder.create_block();
            self.builder
                .ins()
                .brif(has_thrown, throw_return_block, &[], continue_block, &[]);

            self.builder.switch_to_block(throw_return_block);
            self.builder.seal_block(throw_return_block);
            let null_bits = Value::null().to_bits();
            let null_val = self.builder.ins().iconst(types::I64, null_bits as i64);
            if let Some(merge) = self.return_merge {
                // Inside an inlined function — jump to return merge.
                // If SROA is active, include null values for each decomposed field.
                let mut args: Vec<BlockArg> = vec![BlockArg::Value(null_val)];
                if let Some(ref sroa_fields) = self.sroa_return_fields {
                    for _ in sroa_fields {
                        args.push(BlockArg::Value(null_val));
                    }
                }
                self.builder.ins().jump(merge, &args);
            } else {
                self.builder.ins().return_(&[null_val]);
            }
        }

        self.builder.switch_to_block(continue_block);
        self.builder.seal_block(continue_block);
        call_result
    }

    // ── Catch expression ────────────────────────────────────────────

    fn compile_catch(
        &mut self,
        inner: &Expr,
        handler: &CatchHandler,
    ) -> Result<ir::Value, JitError> {
        let catch_block = self.builder.create_block();
        let merge_block = self.builder.create_block();
        self.builder.append_block_param(merge_block, types::I64);

        // Set throw_target so sub-calls route throws to catch_block.
        let prev_throw_target = self.throw_target.replace(catch_block);

        // Compile the inner expression. If any sub-call throws,
        // emit_throw_check will jump to catch_block.
        let inner_val = self.compile_expr(&inner.kind)?;

        // Restore previous throw_target.
        self.throw_target = prev_throw_target;

        // Inner completed without throw → jump to merge with inner value.
        self.builder
            .ins()
            .jump(merge_block, &[BlockArg::Value(inner_val)]);

        // Catch block: clear thrown, bind error var, compile handler body.
        self.builder.switch_to_block(catch_block);
        self.builder.seal_block(catch_block);

        // Read the thrown value before clearing.
        let check_call = self
            .builder
            .ins()
            .call(self.rt.check_thrown, &[self.ctx_ptr]);
        let thrown_bits = self.builder.inst_results(check_call)[0];

        // Clear the thrown state.
        let _clear_call = self
            .builder
            .ins()
            .call(self.rt.clear_thrown, &[self.ctx_ptr]);

        let handler_val = match handler {
            CatchHandler::Block(var_name, block) => {
                if let Some(name) = var_name {
                    let err_var = self.builder.declare_var(types::I64);
                    self.builder.def_var(err_var, thrown_bits);
                    self.locals.insert(name.clone(), err_var);
                }
                self.compile_block(block)?
            }
            CatchHandler::Arrow(var_name, expr) => {
                if let Some(name) = var_name {
                    let err_var = self.builder.declare_var(types::I64);
                    self.builder.def_var(err_var, thrown_bits);
                    self.locals.insert(name.clone(), err_var);
                }
                self.compile_expr(&expr.kind)?
            }
        };

        self.builder
            .ins()
            .jump(merge_block, &[BlockArg::Value(handler_val)]);

        self.builder.switch_to_block(merge_block);
        self.builder.seal_block(merge_block);
        Ok(self.builder.block_params(merge_block)[0])
    }

    // ── Helpers ─────────────────────────────────────────────────────

    fn emit_loop_drops(&mut self, locals_before: &HashMap<String, cranelift_frontend::Variable>) {
        let outer_vals: HashSet<ir::Value> = locals_before
            .values()
            .map(|&var| self.builder.use_var(var))
            .collect();
        let mut seen = HashSet::new();
        let to_drop: Vec<ir::Value> = self
            .locals
            .iter()
            .filter(|(name, _)| {
                !locals_before.contains_key(name.as_str())
                    && self.local_types.get(name.as_str()) != Some(&VarType::Num)
            })
            .map(|(_, &var)| self.builder.use_var(var))
            .filter(|val| !outer_vals.contains(val) && seen.insert(*val))
            .collect();
        for val in to_drop {
            self.builder.ins().call(self.rt.drop_value, &[val]);
        }
    }

    /// Emit a stack-allocated array of u64 values and return a pointer to it.
    fn emit_stack_array(&mut self, vals: &[ir::Value]) -> ir::Value {
        if vals.is_empty() {
            // Return a null pointer for empty arrays
            return self.builder.ins().iconst(self.pointer_type, 0);
        }
        let size = (vals.len() * 8) as u32;
        let slot = self.builder.create_sized_stack_slot(ir::StackSlotData::new(
            ir::StackSlotKind::ExplicitSlot,
            size,
            3, // align_shift=3 → 8-byte alignment for u64 elements
        ));
        let base = self.builder.ins().stack_addr(self.pointer_type, slot, 0);
        for (i, &val) in vals.iter().enumerate() {
            let offset = (i * 8) as i32;
            self.builder
                .ins()
                .store(MemFlags::trusted(), val, base, offset);
        }
        base
    }

    /// Emit static byte data and return a pointer to it.
    /// Uses a global data section for the bytes (leaked for now – they live as long as the JIT module).
    fn emit_static_bytes(&mut self, bytes: &[u8]) -> ir::Value {
        // For simplicity, materialize the string data as a sequence of iconst + store
        // into a stack slot. This avoids needing to create a data section.
        if bytes.is_empty() {
            return self.builder.ins().iconst(self.pointer_type, 0);
        }
        let size = bytes.len() as u32;
        let slot = self.builder.create_sized_stack_slot(ir::StackSlotData::new(
            ir::StackSlotKind::ExplicitSlot,
            size,
            0,
        ));
        let base = self.builder.ins().stack_addr(self.pointer_type, slot, 0);

        // Store bytes in 8-byte chunks for efficiency
        let mut offset = 0usize;
        while offset + 8 <= bytes.len() {
            let chunk = u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
            let v = self.builder.ins().iconst(types::I64, chunk as i64);
            self.builder
                .ins()
                .store(MemFlags::trusted(), v, base, offset as i32);
            offset += 8;
        }
        // Remaining bytes (< 8)
        for &b in &bytes[offset..] {
            let v = self.builder.ins().iconst(types::I8, b as i64);
            self.builder
                .ins()
                .store(MemFlags::trusted(), v, base, offset as i32);
            offset += 1;
        }
        base
    }

    // ── Bytes helpers for Cranelift IR ops ──────────────────────────

    /// Call a runtime trampoline and return the single result.
    fn emit_runtime_call(&mut self, func: ir::FuncRef, args: &[ir::Value]) -> ir::Value {
        let call = self.builder.ins().call(func, args);
        self.builder.inst_results(call)[0]
    }
}

// ── Return analysis for inlining ────────────────────────────

/// Returns `true` if `body` contains a `return` statement at any nesting depth.
/// Extract map field layout from a function body by scanning return statements.
/// Returns `Some(fields)` if at least one return has a map literal, and all map-literal
/// returns share the same field layout. `return null` is ignored (common early-exit pattern).
fn extract_map_layout_from_block(body: &Block) -> Option<Vec<String>> {
    let mut layout: Option<Vec<String>> = None;
    collect_return_map_layouts(body, &mut layout);
    layout
}

fn collect_return_map_layouts(body: &Block, layout: &mut Option<Vec<String>>) {
    for stmt in &body.stmts {
        match stmt {
            Stmt::Return { value, .. } => {
                if let ExprKind::Map(entries) = &value.kind {
                    let fields: Vec<String> = entries
                        .iter()
                        .map(|(k, _)| match k {
                            MapKey::Ident(s) | MapKey::Str(s) => s.to_string(),
                        })
                        .collect();
                    match layout {
                        None => *layout = Some(fields),
                        Some(existing) => {
                            if *existing != fields {
                                *layout = Some(vec![]);
                            }
                        }
                    }
                }
                // return null / return <non-map> is ignored
            }
            Stmt::If { then_, else_, .. } => {
                collect_return_map_layouts(then_, layout);
                if let Some(e) = else_ {
                    collect_return_map_layouts(e, layout);
                }
            }
            Stmt::While { body, .. } | Stmt::ForIn { body, .. } => {
                collect_return_map_layouts(body, layout);
            }
            _ => {}
        }
    }
}

fn body_has_return(body: &Block) -> bool {
    body.stmts.iter().any(stmt_has_return)
}

fn stmt_has_return(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Return { .. } => true,
        Stmt::If { then_, else_, .. } => {
            then_.stmts.iter().any(stmt_has_return)
                || else_
                    .as_ref()
                    .is_some_and(|b| b.stmts.iter().any(stmt_has_return))
        }
        Stmt::While { body, .. } | Stmt::ForIn { body, .. } => {
            body.stmts.iter().any(stmt_has_return)
        }
        _ => false,
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Pre-check: can a function body be JIT-compiled?
// ═══════════════════════════════════════════════════════════════════════════

/// Bare identifiers that resolve to dynamic runtime namespaces (config
/// services, mail, upload). The JIT can't lower member calls into these
/// async dispatch paths, so we skip any function body that mentions them.
fn is_runtime_global_namespace(name: &str) -> bool {
    matches!(
        name,
        "database" | "cache" | "queue" | "storage" | "secrets" | "mail" | "upload"
    )
}

// ═══════════════════════════════════════════════════════════════════════════
// Async DB suspend/resume eligibility
// ═══════════════════════════════════════════════════════════════════════════

/// Decide whether a route handler is safe to compile for the async DB
/// suspend/resume path. Eligible iff the body is a flat sequence where every
/// statement is either:
///   - a top-level statement-position DB call (`let x = database.query(...)` or
///     a bare `database.execute(...)`) with a static SQL string and simple
///     params, or
///   - a "simple" statement (no calls at all — only literals, identifiers,
///     member/index access, arithmetic, list/map literals, returns of those).
///
/// …and there is at least one DB call.
///
/// This is a deliberately conservative *positive* check. Synchronous segments
/// between suspensions must be provably `block_on`-free (only literals, value
/// ops, and known-pure builtins) or they'd stall the await-on-worker resume
/// loop. It is **inline-aware**: a top-level call to a small inlinable helper is
/// analyzed as if inlined, so a route that delegates its DB work to helpers
/// (e.g. `return get_random_world(database, …)`) is recognized. Namespace flow
/// is tracked across the inline boundary the same way `config_ns_origins` does
/// at codegen time, so `db.query_one(...)` where `db` is a param bound to the
/// `database` namespace counts as a compiled query.
pub fn is_async_db_eligible(
    body: &Block,
    inlinable: &HashMap<String, (Vec<Param>, Block)>,
) -> bool {
    let db_ns = HashSet::new();
    matches!(analyze_db_block(body, inlinable, &db_ns, 0), Some(true))
}

/// Analyze a (possibly inlined) block. Returns `Some(has_db)` when every
/// statement is eligible, `None` when anything is not provably safe.
fn analyze_db_block(
    block: &Block,
    inlinable: &HashMap<String, (Vec<Param>, Block)>,
    db_ns: &HashSet<String>,
    depth: u8,
) -> Option<bool> {
    let mut has_db = false;
    let mut db_ns = db_ns.clone();
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { name, init, .. } => {
                // A let that shadows a runtime namespace name with a non-namespace
                // value would break literal db-call resolution — bail.
                if is_runtime_global_namespace(name) && db_namespace_of(init, &db_ns).is_none() {
                    return None;
                }
                if analyze_db_value(init, inlinable, &db_ns, depth)? {
                    has_db = true;
                }
                // Track `let x = database` so later `x.query(...)` is recognized.
                if db_namespace_of(init, &db_ns).is_some() {
                    db_ns.insert(name.clone());
                }
            }
            Stmt::Return { value, .. } => {
                if analyze_db_value(value, inlinable, &db_ns, depth)? {
                    has_db = true;
                }
            }
            Stmt::Expr { expr, .. } => {
                if analyze_db_value(expr, inlinable, &db_ns, depth)? {
                    has_db = true;
                }
            }
            // Response headers/cookies are pure side effects on the context — safe
            // as long as their values are simple.
            Stmt::SetHeaders { fields, .. } => {
                if !fields.iter().all(|(_, e)| is_simple_expr(e, &db_ns)) {
                    return None;
                }
            }
            Stmt::SetCookies { entries, .. } => {
                if !entries.iter().all(|e| is_simple_expr(&e.value, &db_ns)) {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some(has_db)
}

/// Classify an expression in statement position. `Some(true)` = a compiled DB
/// call, `Some(false)` = block_on-free value/builtin, `None` = ineligible.
fn analyze_db_value(
    e: &Expr,
    inlinable: &HashMap<String, (Vec<Param>, Block)>,
    db_ns: &HashSet<String>,
    depth: u8,
) -> Option<bool> {
    if is_compilable_db_call(e, db_ns) {
        return Some(true);
    }
    // Pure value ops + known-pure builtin calls (e.g. `random_int(...)`) are
    // block_on-free. Checked BEFORE the inlinable recursion so a builtin that
    // also happens to have a registered body isn't recursed into.
    if is_simple_expr(e, db_ns) {
        return Some(false);
    }
    // A call to a small inlinable user helper: analyze its body as if inlined,
    // propagating which params carry a DB namespace (mirrors codegen inlining).
    if depth < 3 {
        let inner = match &e.kind {
            ExprKind::ForceThrow(x) => x.as_ref(),
            _ => e,
        };
        if let ExprKind::Call(callee, args) = &inner.kind
            && let ExprKind::Ident(fname) = &callee.kind
                && let Some((params, fbody)) = inlinable.get(fname.as_str())
                    && !args.iter().any(|a| a.is_named())
                        && args.iter().all(|a| is_simple_expr(a.expr(), db_ns))
                    {
                        let mut child_ns = HashSet::new();
                        for (i, param) in params.iter().enumerate() {
                            if let Some(arg) = args.get(i)
                                && db_namespace_of(arg.expr(), db_ns).is_some() {
                                    child_ns.insert(param.name.clone());
                                }
                        }
                        return analyze_db_block(fbody, inlinable, &child_ns, depth + 1);
                    }
    }
    None
}

/// True if `e` names a DB namespace: a runtime global (`database`) or a local
/// param/binding already known to hold one.
fn db_namespace_of(e: &Expr, db_ns: &HashSet<String>) -> Option<()> {
    match &e.kind {
        ExprKind::Ident(ns) if is_runtime_global_namespace(ns) || db_ns.contains(ns.as_str()) => {
            Some(())
        }
        _ => None,
    }
}

/// Known-pure, non-blocking builtins that are safe in a synchronous segment of
/// an async-DB handler (no `block_on`, no IO).
fn is_pure_builtin(name: &str) -> bool {
    matches!(
        name,
        "random_int"
            | "random"
            | "min"
            | "max"
            | "abs"
            | "floor"
            | "ceil"
            | "round"
            | "sqrt"
            | "pow"
            | "to_number"
            | "to_string"
            | "len"
    )
}

/// True if `e` is a DB method call `try_compile_db_query` will compile to a
/// suspend: `<ns>[.<name>].query|query_one|execute("static sql"[, [simple,…]])`
/// where `<ns>` is a runtime global namespace or a binding in `db_ns`.
fn is_compilable_db_call(e: &Expr, db_ns: &HashSet<String>) -> bool {
    let e = match &e.kind {
        ExprKind::ForceThrow(inner) => inner.as_ref(),
        _ => e,
    };
    let ExprKind::Call(callee, args) = &e.kind else {
        return false;
    };
    let ExprKind::Member(obj, method) = &callee.kind else {
        return false;
    };
    if !matches!(method.as_str(), "query" | "query_one" | "execute" | "exec") {
        return false;
    }
    let ns_ok = match &obj.kind {
        ExprKind::Ident(ns) => is_runtime_global_namespace(ns) || db_ns.contains(ns.as_str()),
        ExprKind::Member(inner, _) => {
            matches!(&inner.kind, ExprKind::Ident(ns) if is_runtime_global_namespace(ns))
        }
        _ => false,
    };
    if !ns_ok {
        return false;
    }
    if args.iter().any(|a| a.is_named()) {
        return false;
    }
    let mut it = args.iter().map(|a| a.expr());
    let Some(first) = it.next() else {
        return false;
    };
    if !matches!(first.kind, ExprKind::Str(_)) {
        return false;
    }
    match it.next() {
        None => true,
        Some(params) => {
            if it.next().is_some() {
                return false;
            }
            match &params.kind {
                ExprKind::List(elems) => elems.iter().all(|el| is_simple_expr(el, db_ns)),
                _ => false,
            }
        }
    }
}

/// True if `e` is `block_on`-free: value ops, plus known-pure builtin calls and
/// identifiers (including DB-namespace bindings, which are inert until queried).
#[allow(clippy::only_used_in_recursion)]
fn is_simple_expr(e: &Expr, db_ns: &HashSet<String>) -> bool {
    match &e.kind {
        ExprKind::Null
        | ExprKind::Bool(_)
        | ExprKind::Number(_)
        | ExprKind::Duration(_)
        | ExprKind::Str(_)
        | ExprKind::Ident(_) => true,
        ExprKind::Index(a, b) => is_simple_expr(a, db_ns) && is_simple_expr(b, db_ns),
        ExprKind::Member(o, _) | ExprKind::OptMember(o, _) => is_simple_expr(o, db_ns),
        ExprKind::Unary(_, x) | ExprKind::ForceThrow(x) => is_simple_expr(x, db_ns),
        ExprKind::Binary(a, _, b) => is_simple_expr(a, db_ns) && is_simple_expr(b, db_ns),
        ExprKind::Coalesce(a, b) => is_simple_expr(a, db_ns) && is_simple_expr(b, db_ns),
        ExprKind::List(xs) => xs.iter().all(|x| is_simple_expr(x, db_ns)),
        ExprKind::Map(kvs) => kvs.iter().all(|(_, v)| is_simple_expr(v, db_ns)),
        ExprKind::Call(callee, args) => {
            matches!(&callee.kind, ExprKind::Ident(n) if is_pure_builtin(n))
                && args.iter().all(|a| is_simple_expr(a.expr(), db_ns))
        }
        _ => false,
    }
}

/// Recognise the ORM-dispatched method names that the runtime auto-routes
/// into `__orm_*` builtins. See
/// `crates/ryo-runtime/src/exec/service.rs:67-119` for the dispatch.
/// Class methods come from `Model.X`, instance methods from `inst.X`.
fn is_orm_method_name(method: &str) -> bool {
    matches!(
        method,
        "save"
            | "save_many"
            | "saveMany"
            | "reload"
            | "delete"
            | "find"
            | "all"
            | "exists"
            | "query"
    )
}

fn is_config_call_pattern(kind: &ExprKind) -> bool {
    match kind {
        ExprKind::Member(obj, _) => match &obj.kind {
            ExprKind::Ident(ns) => is_runtime_global_namespace(ns),
            ExprKind::Member(inner, _) => {
                matches!(&inner.kind, ExprKind::Ident(ns) if is_runtime_global_namespace(ns))
            }
            _ => false,
        },
        _ => false,
    }
}

/// Returns true if every node in the block is JIT-supported.
pub fn can_jit_block(block: &Block) -> bool {
    block.stmts.iter().all(can_jit_stmt)
}

fn can_jit_stmt(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Let { init, .. } => can_jit_expr(&init.kind),
        Stmt::Return { value, .. } => can_jit_expr(&value.kind),
        Stmt::Expr { expr, .. } => can_jit_expr(&expr.kind),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            can_jit_expr(&cond.kind)
                && can_jit_block(then_)
                && else_.as_ref().is_none_or(can_jit_block)
        }
        Stmt::While { cond, body, .. } => can_jit_expr(&cond.kind) && can_jit_block(body),
        Stmt::Block(block) => can_jit_block(block),
        Stmt::Break { .. } | Stmt::Continue { .. } => true,
        Stmt::ForIn {
            variable,
            index_variable: None,
            iterable,
            body,
            ..
        } => {
            matches!(variable.kind, ExprKind::Ident(_))
                && can_jit_expr(&iterable.kind)
                && can_jit_block(body)
        }
        Stmt::Loop { body, .. } => can_jit_block(body),
        Stmt::Throw { value, .. } => can_jit_expr(&value.kind),
        Stmt::SetHeaders { fields, .. } => fields.iter().all(|(_, e)| can_jit_expr(&e.kind)),
        Stmt::SetCookies { entries, .. } => entries.iter().all(|e| can_jit_expr(&e.value.kind)),
        Stmt::Parallel { .. } => true,
        _ => false,
    }
}

fn can_jit_expr(kind: &ExprKind) -> bool {
    match kind {
        ExprKind::Null | ExprKind::Bool(_) | ExprKind::Number(_) => true,
        ExprKind::Ident(_) => true,
        ExprKind::Binary(l, _, r) => can_jit_expr(&l.kind) && can_jit_expr(&r.kind),
        ExprKind::Unary(_, e) => can_jit_expr(&e.kind),
        ExprKind::Assign(_, e) => can_jit_expr(&e.kind),
        ExprKind::Str(_) => true,
        ExprKind::InterpolatedStr(parts) => parts.iter().all(|p| can_jit_expr(&p.kind)),
        ExprKind::Call(callee, args) => {
            // Reject ORM auto-dispatched class/instance methods
            // (`Order.find`, `u.save`, …). The runtime routes those to
            // async `__orm_*` builtins; the JIT trampoline can't drive
            // them without `block_on`, which deadlocks on the
            // current-thread runtime (see `[[project_jit_db_blockon]]`).
            // The same method names on the runtime namespaces
            // (`database.query`, `database.execute`, …) are handled by
            // the existing config-call / async-DB compile paths, so we
            // only bail when the receiver isn't one of those.
            if let ExprKind::Member(receiver, method) | ExprKind::OptMember(receiver, method) =
                &callee.kind
            {
                let on_runtime_ns = match &receiver.kind {
                    ExprKind::Ident(ns) => is_runtime_global_namespace(ns),
                    ExprKind::Member(inner, _) => {
                        matches!(&inner.kind, ExprKind::Ident(ns) if is_runtime_global_namespace(ns))
                    }
                    _ => false,
                };
                if !on_runtime_ns && is_orm_method_name(method) {
                    return false;
                }
            }
            let callee_ok = if is_config_call_pattern(&callee.kind) {
                true
            } else {
                can_jit_expr(&callee.kind)
            };
            callee_ok && args.iter().all(|a| can_jit_expr(&a.expr().kind))
        }
        ExprKind::Member(obj, _) | ExprKind::OptMember(obj, _) => can_jit_expr(&obj.kind),
        ExprKind::Index(obj, idx) => can_jit_expr(&obj.kind) && can_jit_expr(&idx.kind),
        ExprKind::List(items) => items.iter().all(|i| can_jit_expr(&i.kind)),
        ExprKind::Map(entries) => entries.iter().all(|(_, v)| can_jit_expr(&v.kind)),
        ExprKind::Coalesce(a, b) => can_jit_expr(&a.kind) && can_jit_expr(&b.kind),
        ExprKind::Match { value, arms } => {
            can_jit_expr(&value.kind) && arms.iter().all(|(_, body)| can_jit_expr(&body.kind))
        }
        ExprKind::StructInit(_, fields) => fields.iter().all(|(_, e)| can_jit_expr(&e.kind)),
        ExprKind::FieldAssign(obj, _, val) => can_jit_expr(&obj.kind) && can_jit_expr(&val.kind),
        ExprKind::IndexAssign(obj, idx, val) => {
            can_jit_expr(&obj.kind) && can_jit_expr(&idx.kind) && can_jit_expr(&val.kind)
        }
        ExprKind::Catch(inner, handler) => {
            can_jit_expr(&inner.kind)
                && match handler {
                    CatchHandler::Block(_, block) => can_jit_block(block),
                    CatchHandler::Arrow(_, expr) => can_jit_expr(&expr.kind),
                }
        }
        ExprKind::ForceThrow(inner) => can_jit_expr(&inner.kind),
        _ => false,
    }
}

/// Returns `true` if `body` calls any of the given parameter names as a function.
pub fn body_calls_any_param(body: &Block, params: &[Param]) -> bool {
    params.iter().any(|p| body_calls_fn(body, &p.name))
}

pub fn body_calls_fn(body: &Block, name: &str) -> bool {
    body.stmts.iter().any(|s| stmt_calls_fn(s, name))
}

/// True if the block contains a config-service DB method call
/// (`*.query / query_one / execute / exec`) anywhere. Such calls `block_on` in
/// JIT-compiled code — benchmarked ~3.7× slower than running the query on the
/// async executor — so DB-touching handlers/functions are kept off the JIT path
/// unless a route qualifies for the async suspend/resume path
/// ([`is_async_db_eligible`]).
/// True if the block contains (or recurses into) a loop construct
/// (`while` / `for` / `loop`). Combined with the transitive call graph, this
/// flags CPU-heavy routes: a long *synchronous* loop on an async worker has no
/// yield point and head-of-line-blocks every other connection pinned to that
/// worker. Such (non-DB) handlers are routed through `spawn_blocking` so the
/// worker stays free for fast routes.
/// Pre-pass: non-param locals that provably hold only numbers, so they can be
/// declared as native `F64` Cranelift `Variable`s (keeping a counting loop's
/// vars in FP registers instead of bitcasting i64↔f64 every op). Conservative
/// fixpoint: a local is eligible iff every value assigned to it (its `let` init
/// + all `=` assignments) is statically numeric given the other eligible locals.
fn collect_f64_locals(params: &[Param], body: &Block) -> HashSet<String> {
    let param_names: HashSet<&str> = params.iter().map(|p| p.name.as_str()).collect();
    let mut rhs_by_name: HashMap<String, Vec<&ExprKind>> = HashMap::new();
    collect_assigns_block(body, &mut rhs_by_name);
    let mut candidates: HashSet<String> = rhs_by_name
        .keys()
        .filter(|n| !param_names.contains(n.as_str()))
        .cloned()
        .collect();
    loop {
        let before = candidates.len();
        let snap = candidates.clone();
        candidates.retain(|name| {
            rhs_by_name
                .get(name)
                .is_some_and(|v| v.iter().all(|e| static_numeric(e, &snap)))
        });
        if candidates.len() == before {
            break;
        }
    }
    candidates
}

fn collect_assigns_block<'a>(block: &'a Block, out: &mut HashMap<String, Vec<&'a ExprKind>>) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { name, init, .. } => {
                out.entry(name.clone()).or_default().push(&init.kind);
                collect_assigns_expr(&init.kind, out);
            }
            Stmt::Expr { expr, .. } => collect_assigns_expr(&expr.kind, out),
            Stmt::Return { value, .. } => collect_assigns_expr(&value.kind, out),
            Stmt::If {
                cond, then_, else_, ..
            } => {
                collect_assigns_expr(&cond.kind, out);
                collect_assigns_block(then_, out);
                if let Some(e) = else_ {
                    collect_assigns_block(e, out);
                }
            }
            Stmt::While { cond, body, .. } => {
                collect_assigns_expr(&cond.kind, out);
                collect_assigns_block(body, out);
            }
            Stmt::Loop { body, .. } => collect_assigns_block(body, out),
            Stmt::ForIn { body, .. } => collect_assigns_block(body, out),
            Stmt::Block(b) => collect_assigns_block(b, out),
            _ => {}
        }
    }
}

fn collect_assigns_expr<'a>(kind: &'a ExprKind, out: &mut HashMap<String, Vec<&'a ExprKind>>) {
    match kind {
        ExprKind::Assign(name, e) => {
            out.entry(name.clone()).or_default().push(&e.kind);
            collect_assigns_expr(&e.kind, out);
        }
        ExprKind::Binary(l, _, r) => {
            collect_assigns_expr(&l.kind, out);
            collect_assigns_expr(&r.kind, out);
        }
        ExprKind::Unary(_, e) | ExprKind::ForceThrow(e) => collect_assigns_expr(&e.kind, out),
        _ => {}
    }
}

/// True if `kind` is statically a number: a literal, an eligible numeric local,
/// or arithmetic over such. Conservative — calls, members, params, for-loop
/// variables, etc. are treated as non-numeric (the local then stays boxed I64).
fn static_numeric(kind: &ExprKind, candidates: &HashSet<String>) -> bool {
    match kind {
        ExprKind::Number(_) => true,
        ExprKind::Ident(name) => candidates.contains(name.as_str()),
        ExprKind::Binary(l, op, r) => {
            matches!(
                op,
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
            ) && static_numeric(&l.kind, candidates)
                && static_numeric(&r.kind, candidates)
        }
        ExprKind::Unary(UnOp::Neg, e) => static_numeric(&e.kind, candidates),
        _ => false,
    }
}

pub fn block_has_loop(block: &Block) -> bool {
    block.stmts.iter().any(stmt_has_loop)
}

fn stmt_has_loop(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::While { .. } | Stmt::ForIn { .. } | Stmt::Loop { .. } => true,
        Stmt::If { then_, else_, .. } => {
            block_has_loop(then_) || else_.as_ref().is_some_and(block_has_loop)
        }
        Stmt::Block(b) => block_has_loop(b),
        Stmt::Let { init, .. } => expr_has_loop(&init.kind),
        Stmt::Return { value, .. } => expr_has_loop(&value.kind),
        Stmt::Expr { expr, .. } => expr_has_loop(&expr.kind),
        _ => false,
    }
}

fn expr_has_loop(kind: &ExprKind) -> bool {
    match kind {
        ExprKind::ParallelStream { body, .. }
        | ExprKind::Stream(body)
        | ExprKind::TraceBlock { body, .. } => block_has_loop(body),
        ExprKind::Match { arms, .. } => arms.iter().any(|(_, e)| expr_has_loop(&e.kind)),
        ExprKind::Lambda(_, e) | ExprKind::ForceThrow(e) => expr_has_loop(&e.kind),
        ExprKind::Catch(inner, _) => expr_has_loop(&inner.kind),
        _ => false,
    }
}

pub fn block_has_db_call(block: &Block) -> bool {
    block.stmts.iter().any(stmt_has_db_call)
}

fn stmt_has_db_call(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Let { init, .. } => expr_has_db_call(&init.kind),
        Stmt::Return { value, .. } => expr_has_db_call(&value.kind),
        Stmt::Expr { expr, .. } => expr_has_db_call(&expr.kind),
        Stmt::Throw { value, .. } => expr_has_db_call(&value.kind),
        Stmt::Emit { value, .. } | Stmt::EmitFrom { value, .. } => expr_has_db_call(&value.kind),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_has_db_call(&cond.kind)
                || block_has_db_call(then_)
                || else_.as_ref().is_some_and(block_has_db_call)
        }
        Stmt::While { cond, body, .. } => expr_has_db_call(&cond.kind) || block_has_db_call(body),
        Stmt::ForIn { iterable, body, .. } => {
            expr_has_db_call(&iterable.kind) || block_has_db_call(body)
        }
        Stmt::Loop { body, .. } => block_has_db_call(body),
        Stmt::Block(b) => block_has_db_call(b),
        Stmt::SetHeaders { fields, .. } => fields.iter().any(|(_, e)| expr_has_db_call(&e.kind)),
        Stmt::SetCookies { entries, .. } => entries.iter().any(|e| expr_has_db_call(&e.value.kind)),
        _ => false,
    }
}

fn expr_has_db_call(kind: &ExprKind) -> bool {
    match kind {
        ExprKind::Call(callee, args) => {
            let is_db = matches!(
                &callee.kind,
                ExprKind::Member(_, m)
                    if matches!(m.as_str(), "query" | "query_one" | "execute" | "exec")
            );
            is_db
                || expr_has_db_call(&callee.kind)
                || args.iter().any(|a| expr_has_db_call(&a.expr().kind))
        }
        ExprKind::Binary(l, _, r) | ExprKind::Coalesce(l, r) | ExprKind::Pipe(l, r) => {
            expr_has_db_call(&l.kind) || expr_has_db_call(&r.kind)
        }
        ExprKind::Unary(_, e) | ExprKind::Assign(_, e) | ExprKind::ForceThrow(e) => {
            expr_has_db_call(&e.kind)
        }
        ExprKind::Member(o, _) | ExprKind::OptMember(o, _) => expr_has_db_call(&o.kind),
        ExprKind::Index(o, i) => expr_has_db_call(&o.kind) || expr_has_db_call(&i.kind),
        ExprKind::List(xs) => xs.iter().any(|e| expr_has_db_call(&e.kind)),
        ExprKind::Map(kvs) => kvs.iter().any(|(_, v)| expr_has_db_call(&v.kind)),
        ExprKind::InterpolatedStr(parts) => parts.iter().any(|p| expr_has_db_call(&p.kind)),
        ExprKind::Catch(inner, _) => expr_has_db_call(&inner.kind),
        _ => false,
    }
}

fn stmt_calls_fn(stmt: &Stmt, name: &str) -> bool {
    match stmt {
        Stmt::Let { init, .. } => expr_calls_fn(&init.kind, name),
        Stmt::Return { value, .. } => expr_calls_fn(&value.kind, name),
        Stmt::Expr { expr, .. } => expr_calls_fn(&expr.kind, name),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_calls_fn(&cond.kind, name)
                || then_.stmts.iter().any(|s| stmt_calls_fn(s, name))
                || else_
                    .as_ref()
                    .is_some_and(|b| b.stmts.iter().any(|s| stmt_calls_fn(s, name)))
        }
        Stmt::While { cond, body, .. } => {
            expr_calls_fn(&cond.kind, name) || body.stmts.iter().any(|s| stmt_calls_fn(s, name))
        }
        Stmt::ForIn { iterable, body, .. } => {
            expr_calls_fn(&iterable.kind, name) || body.stmts.iter().any(|s| stmt_calls_fn(s, name))
        }
        Stmt::Loop { body, .. } | Stmt::Block(body) => {
            body.stmts.iter().any(|s| stmt_calls_fn(s, name))
        }
        Stmt::Throw { value, .. } | Stmt::Emit { value, .. } | Stmt::EmitFrom { value, .. } => {
            expr_calls_fn(&value.kind, name)
        }
        Stmt::SetHeaders { fields, .. } => fields.iter().any(|(_, e)| expr_calls_fn(&e.kind, name)),
        Stmt::SetCookies { entries, .. } => {
            entries.iter().any(|e| expr_calls_fn(&e.value.kind, name))
        }
        _ => false,
    }
}

fn expr_calls_fn(kind: &ExprKind, name: &str) -> bool {
    match kind {
        ExprKind::Call(callee, args) => {
            if let ExprKind::Ident(n) = &callee.kind
                && n == name {
                    return true;
                }
            expr_calls_fn(&callee.kind, name)
                || args.iter().any(|a| expr_calls_fn(&a.expr().kind, name))
        }
        ExprKind::Binary(l, _, r) => expr_calls_fn(&l.kind, name) || expr_calls_fn(&r.kind, name),
        ExprKind::Unary(_, e) | ExprKind::Assign(_, e) => expr_calls_fn(&e.kind, name),
        ExprKind::List(elems) => elems.iter().any(|e| expr_calls_fn(&e.kind, name)),
        ExprKind::Map(entries) => entries.iter().any(|(_, v)| expr_calls_fn(&v.kind, name)),
        ExprKind::Member(obj, _) | ExprKind::OptMember(obj, _) => expr_calls_fn(&obj.kind, name),
        ExprKind::Index(obj, idx) => {
            expr_calls_fn(&obj.kind, name) || expr_calls_fn(&idx.kind, name)
        }
        ExprKind::InterpolatedStr(parts) => parts.iter().any(|p| expr_calls_fn(&p.kind, name)),
        ExprKind::Coalesce(l, r) | ExprKind::Pipe(l, r) => {
            expr_calls_fn(&l.kind, name) || expr_calls_fn(&r.kind, name)
        }
        // Sub-expression-bearing variants — needed so the call graph (and thus
        // DB-touching detection) sees calls wrapped in `!`, `catch`, parallel
        // blocks, lambdas, etc.
        ExprKind::ForceThrow(e) | ExprKind::IsType(e, _) | ExprKind::Lambda(_, e) => {
            expr_calls_fn(&e.kind, name)
        }
        ExprKind::Catch(inner, _) => expr_calls_fn(&inner.kind, name),
        ExprKind::Match { value, arms } => {
            expr_calls_fn(&value.kind, name)
                || arms.iter().any(|(_, e)| expr_calls_fn(&e.kind, name))
        }
        ExprKind::ParallelStream { source, body, .. } => {
            expr_calls_fn(&source.kind, name) || body.stmts.iter().any(|s| stmt_calls_fn(s, name))
        }
        ExprKind::Stream(block) | ExprKind::TraceBlock { body: block, .. } => {
            block.stmts.iter().any(|s| stmt_calls_fn(s, name))
        }
        ExprKind::StructInit(_, fields) => fields.iter().any(|(_, e)| expr_calls_fn(&e.kind, name)),
        ExprKind::FieldAssign(o, _, v) => {
            expr_calls_fn(&o.kind, name) || expr_calls_fn(&v.kind, name)
        }
        ExprKind::IndexAssign(o, i, v) => {
            expr_calls_fn(&o.kind, name)
                || expr_calls_fn(&i.kind, name)
                || expr_calls_fn(&v.kind, name)
        }
        _ => false,
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Define a function body in the module (shared by route handlers & user fns)
// ═══════════════════════════════════════════════════════════════════════════

/// Define a function body (route handler or user function) in the module.
pub fn define_fn_body(
    module: &mut impl Module,
    func_id: FuncId,
    params: &[Param],
    body: &Block,
    user_fn_ids: &HashMap<String, FuncId>,
    user_fn_arities: &HashMap<String, usize>,
    memo_fn_indices: &HashMap<String, usize>,
    inlinable_fns: &HashMap<String, (Vec<Param>, Block)>,
    direct_args: bool,
    numeric_fns: &HashSet<String>,
    seed_numeric_params: bool,
    parallel_groups: &mut Vec<super::ParallelTaskGroup>,
    compiled_queries: &mut Vec<super::CompiledQuery>,
    async_db: bool,
    struct_field_order: &HashMap<String, Vec<String>>,
    query_registry: Option<&ryo_compiler::query_registry::QueryRegistry>,
) -> Result<(), JitError> {
    let pointer_type = module.target_config().pointer_type();
    let rt_ids = declare_runtime_ids(module, pointer_type)?;

    let mut ctx = module.make_context();
    if direct_args {
        ctx.func.signature = abi::direct_fn_signature(pointer_type, params.len());
    } else {
        ctx.func.signature = abi::jit_fn_signature(pointer_type);
    }

    let mut fb_ctx = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);

    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);

    let ctx_ptr = builder.block_params(entry)[0];
    let mut locals: HashMap<String, Variable> = HashMap::new();
    if direct_args {
        for (i, param) in params.iter().enumerate() {
            let var = builder.declare_var(types::I64);
            let val = builder.block_params(entry)[i + 1];
            builder.def_var(var, val);
            locals.insert(param.name.clone(), var);
        }
    } else {
        let args_ptr = builder.block_params(entry)[1];
        for (i, param) in params.iter().enumerate() {
            let var = builder.declare_var(types::I64);
            let offset = (i * 8) as i32;
            let val = builder
                .ins()
                .load(types::I64, MemFlags::trusted(), args_ptr, offset);
            builder.def_var(var, val);
            locals.insert(param.name.clone(), var);
        }
    }

    let rt_refs = resolve_runtime_refs(module, &rt_ids, builder.func);

    let mut user_fn_refs: HashMap<String, ir::FuncRef> = HashMap::new();
    for (name, &uid) in user_fn_ids {
        if !memo_fn_indices.contains_key(name) {
            let fref = module.declare_func_in_func(uid, builder.func);
            user_fn_refs.insert(name.clone(), fref);
        }
    }

    let mut initial_local_types = HashMap::new();
    for p in params {
        if seed_numeric_params {
            initial_local_types.insert(p.name.clone(), VarType::Num);
        } else if let Some(ref ann) = p.type_ann {
            let vtype = VarType::from_type_annotation(ann);
            if vtype != VarType::Any {
                initial_local_types.insert(p.name.clone(), vtype);
            }
        }
    }

    // ── Async DB suspension: entry resume dispatch ──────────────────
    // On re-entry after a suspension, this frame pops its resume id off the
    // cross-frame resume stack; if non-zero, route to the matching resume block
    // (filled in after the body is compiled) instead of re-running from the top.
    // The param-binding prologue above always runs and re-binds args
    // idempotently, so params survive re-entry for free; only user locals are
    // spilled/restored explicitly. Popping (vs. reading) is what makes nesting
    // work: each frame in the suspended call chain consumes exactly its own id.
    let resume_dispatch = if async_db {
        let rp_call = builder.ins().call(rt_refs.pop_resume, &[ctx_ptr]);
        let rp = builder.inst_results(rp_call)[0];
        let dispatch = builder.create_block();
        let body_block = builder.create_block();
        let zero = builder.ins().iconst(types::I64, 0);
        let is_resume = builder.ins().icmp(ir::condcodes::IntCC::NotEqual, rp, zero);
        builder
            .ins()
            .brif(is_resume, dispatch, &[], body_block, &[]);
        builder.seal_block(body_block);
        builder.switch_to_block(body_block);
        Some((dispatch, rp))
    } else {
        None
    };

    // Provably-numeric locals get native F64 Variables (no per-op i64↔f64
    // bitcast/`fmov`). Disabled under `async_db`: the suspend spill path reads
    // locals as I64, so keep them boxed there.
    let f64_locals = if async_db {
        HashSet::new()
    } else {
        collect_f64_locals(params, body)
    };

    let mut compiler = FnCompiler {
        builder: &mut builder,
        locals: &mut locals,
        ctx_ptr,
        rt: &rt_refs,
        pointer_type,
        user_fn_refs: &user_fn_refs,
        user_fn_arities,
        memo_fn_indices,
        inlinable_fns,
        inline_depth: 0,
        numeric_fns,
        break_block: None,
        continue_block: None,
        return_merge: None,
        local_types: initial_local_types,
        f64_locals,
        throw_target: None,
        map_field_layouts: HashMap::new(),
        struct_field_order,
        struct_locals: HashMap::new(),
        scalar_fields: HashMap::new(),
        sroa_return_fields: None,
        last_sroa_fields: None,
        parallel_groups,
        compiled_queries,
        query_registry,
        config_ns_origins: HashMap::new(),
        suspend_mode: async_db,
        resume_blocks: Vec::new(),
    };

    // Seed struct-typed params (`fn (self: Point) …`, `fn f(p: Point) …`) so
    // direct field reads through them lower to slot indices.
    for param in params {
        if let Some(TypeAnnotation::Struct(type_name)) = &param.type_ann
            && compiler.struct_field_order.contains_key(type_name)
        {
            compiler
                .struct_locals
                .insert(param.name.clone(), type_name.clone());
        }
    }

    let result = compiler.compile_block(body)?;
    compiler.builder.ins().return_(&[result]);

    // ── Fill in the resume dispatch ─────────────────────────────────
    // Each suspension created a resume block; route `resume_point == k` to the
    // k-th one. The chain of compares is fine since handlers have very few DB
    // calls; each resume block has exactly one predecessor (its compare's brif).
    if let Some((dispatch, rp)) = resume_dispatch {
        let resume_blocks = std::mem::take(&mut compiler.resume_blocks);
        compiler.builder.switch_to_block(dispatch);
        compiler.builder.seal_block(dispatch);
        for (i, &rb) in resume_blocks.iter().enumerate() {
            let kval = compiler.builder.ins().iconst(types::I64, (i as i64) + 1);
            let is_k = compiler
                .builder
                .ins()
                .icmp(ir::condcodes::IntCC::Equal, rp, kval);
            let next = compiler.builder.create_block();
            compiler.builder.ins().brif(is_k, rb, &[], next, &[]);
            compiler.builder.seal_block(rb);
            compiler.builder.seal_block(next);
            compiler.builder.switch_to_block(next);
        }
        // Unreachable in practice (resume_point always matches a known block).
        let null = compiler
            .builder
            .ins()
            .iconst(types::I64, Value::null().to_bits() as i64);
        compiler.builder.ins().return_(&[null]);
    }

    builder.finalize();
    module
        .define_function(func_id, &mut ctx)
        .map_err(|e| JitError::Codegen(e.to_string()))?;
    module.clear_context(&mut ctx);
    Ok(())
}

/// Generate a thin wrapper with the generic JitFnPtr signature.
pub fn define_generic_wrapper(
    module: &mut impl Module,
    wrapper_id: FuncId,
    direct_id: FuncId,
    arity: usize,
) -> Result<(), JitError> {
    let pointer_type = module.target_config().pointer_type();
    let mut ctx = module.make_context();
    ctx.func.signature = abi::jit_fn_signature(pointer_type);
    let mut fb_ctx = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);
    let ctx_ptr = builder.block_params(entry)[0];
    let args_ptr = builder.block_params(entry)[1];
    let direct_ref = module.declare_func_in_func(direct_id, builder.func);
    let mut call_args = vec![ctx_ptr];
    for i in 0..arity {
        let offset = (i * 8) as i32;
        let val = builder
            .ins()
            .load(types::I64, MemFlags::trusted(), args_ptr, offset);
        call_args.push(val);
    }
    let call = builder.ins().call(direct_ref, &call_args);
    let result = builder.inst_results(call)[0];
    builder.ins().return_(&[result]);
    builder.finalize();
    module
        .define_function(wrapper_id, &mut ctx)
        .map_err(|e| JitError::Codegen(e.to_string()))?;
    module.clear_context(&mut ctx);
    Ok(())
}

/// Analyze user function bodies for numeric safety.
pub fn compute_numeric_fns(
    funcs: &ryo_value::functions::FunctionRegistry,
    user_fn_ids: &HashMap<String, FuncId>,
) -> HashSet<String> {
    let mut result = HashSet::new();
    for fn_decl in &funcs.funcs {
        if user_fn_ids.contains_key(&fn_decl.name)
            && block_is_numeric_safe(&fn_decl.body, user_fn_ids)
        {
            result.insert(fn_decl.name.clone());
        }
    }
    result
}

fn block_is_numeric_safe(block: &Block, user_fns: &HashMap<String, FuncId>) -> bool {
    block
        .stmts
        .iter()
        .all(|s| stmt_is_numeric_safe(s, user_fns))
}

fn stmt_is_numeric_safe(stmt: &Stmt, user_fns: &HashMap<String, FuncId>) -> bool {
    match stmt {
        Stmt::Let { init, .. } => expr_is_numeric_safe(&init.kind, user_fns),
        Stmt::Return { value, .. } => expr_is_numeric_safe(&value.kind, user_fns),
        Stmt::Expr { expr, .. } => expr_is_numeric_safe(&expr.kind, user_fns),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_is_numeric_safe(&cond.kind, user_fns)
                && block_is_numeric_safe(then_, user_fns)
                && else_
                    .as_ref()
                    .is_none_or(|e| block_is_numeric_safe(e, user_fns))
        }
        Stmt::While { cond, body, .. } => {
            expr_is_numeric_safe(&cond.kind, user_fns) && block_is_numeric_safe(body, user_fns)
        }
        Stmt::Block(b) => block_is_numeric_safe(b, user_fns),
        Stmt::ForIn { iterable, body, .. } => {
            expr_is_numeric_safe(&iterable.kind, user_fns) && block_is_numeric_safe(body, user_fns)
        }
        Stmt::Loop { body, .. } => block_is_numeric_safe(body, user_fns),
        Stmt::Break { .. } | Stmt::Continue { .. } => true,
        _ => false,
    }
}

fn expr_is_numeric_safe(kind: &ExprKind, user_fns: &HashMap<String, FuncId>) -> bool {
    match kind {
        ExprKind::Number(_) | ExprKind::Bool(_) | ExprKind::Null => true,
        ExprKind::Ident(_) => true,
        ExprKind::Binary(l, _, r) => {
            expr_is_numeric_safe(&l.kind, user_fns) && expr_is_numeric_safe(&r.kind, user_fns)
        }
        ExprKind::Unary(_, e) => expr_is_numeric_safe(&e.kind, user_fns),
        ExprKind::Assign(_, e) => expr_is_numeric_safe(&e.kind, user_fns),
        ExprKind::Call(callee, args) => {
            let callee_ok = matches!(&callee.kind, ExprKind::Ident(name) if user_fns.contains_key(name.as_str()));
            callee_ok
                && args
                    .iter()
                    .all(|a| expr_is_numeric_safe(&a.expr().kind, user_fns))
        }
        ExprKind::Str(_)
        | ExprKind::InterpolatedStr(_)
        | ExprKind::List(_)
        | ExprKind::Map(_)
        | ExprKind::StructInit(_, _)
        | ExprKind::Html(_) => false,
        ExprKind::Member(_, _) | ExprKind::Index(_, _) => false,
        ExprKind::Match { value, arms } => {
            expr_is_numeric_safe(&value.kind, user_fns)
                && arms
                    .iter()
                    .all(|arm| expr_is_numeric_safe(&arm.1.kind, user_fns))
        }
        ExprKind::Coalesce(a, b) => {
            expr_is_numeric_safe(&a.kind, user_fns) && expr_is_numeric_safe(&b.kind, user_fns)
        }
        ExprKind::Catch(inner, _) => expr_is_numeric_safe(&inner.kind, user_fns),
        ExprKind::ForceThrow(inner) => expr_is_numeric_safe(&inner.kind, user_fns),
        _ => false,
    }
}
