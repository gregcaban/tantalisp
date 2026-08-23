use std::{
    collections::{HashMap, HashSet},
    ffi::{CStr, c_char},
};

use crate::{
    Backend, Tantalisp, codegen::{orc_jit::LLJit, runtime::{
        self, DispatchCache, JitCompilerHandle, TAG_FLOAT, TAG_KEYWORD, TAG_LIST, TAG_RECORD, TAG_SYMBOL, alloc_closure, alloc_cons_cell, alloc_lisp_val, alloc_string, lisp_val_decref, lisp_val_incref, lisp_val_print_refcount, runtime_equals, runtime_get_var, runtime_list_concat, runtime_lookup_fn, runtime_map_assoc, runtime_map_contains, runtime_map_dissoc, runtime_map_get, runtime_map_keys, runtime_map_len, runtime_map_merge, runtime_map_new, runtime_map_vals, runtime_nano_time, runtime_poly_assoc, runtime_poly_conj, runtime_poly_contains, runtime_poly_count, runtime_poly_empty_q, runtime_poly_first, runtime_poly_get, runtime_poly_get_default, runtime_poly_nth, runtime_poly_nth_default, runtime_poly_rest, runtime_poly_seq, runtime_println, runtime_register_fn, runtime_require, runtime_set_add, runtime_set_contains, runtime_set_difference, runtime_set_intersection, runtime_set_len, runtime_set_new, runtime_set_remove, runtime_set_union, runtime_set_var, runtime_specialize_and_call, runtime_str, runtime_type_keyword, runtime_vector_get, runtime_vector_len, runtime_vector_new, runtime_vector_push, runtime_vector_set, type_assert_error_handler, value_not_a_function_error_handler
    }}, ir::{
        abstract_interpreter::AbstractInterpreter, compilation_state::{CompilationState, SpecKey}, instructions::{self, Function, Instruction, Terminator}, ir_types::{BlockId, Constant, FunctionId, FunctionSpecializationInterner, Operator, Rep, SpecAbi, SpecializationKey, SsaId, SymbolId, Type, TypeId as IrTypeId, TypeRep, TypedValue}, lower_to_ir, ref_count_optimizer::RefCountOptimizer, type_applicator::{CoerceAction, TypeApplicator, coerce}
    }, parser::SExpr
};
use crate::ir::namespaces::Namespaces;
use anyhow::{Result, anyhow, bail};
use inkwell::{
    AddressSpace, FloatPredicate, IntPredicate, basic_block::BasicBlock, builder::Builder, context::Context, module::Module, passes::PassBuilderOptions, targets::{CodeModel, InitializationConfig, RelocMode, Target, TargetMachine}, types::{BasicMetadataTypeEnum, BasicTypeEnum, FunctionType, PointerType, StructType}, values::{BasicMetadataValueEnum, BasicValue, BasicValueEnum, FloatValue, FunctionValue, InstructionValue, IntValue, PhiValue, PointerValue}
};

#[cfg(target_pointer_width = "64")]
use super::runtime::ConsCellLayout;
use super::runtime::{LispValLayout, TAG_BOOL, TAG_CHAR, TAG_INT, TAG_LAMBDA, TAG_MAP, TAG_NIL, TAG_SET, TAG_STRING, TAG_VECTOR};
mod codegen_test;

/// FFI callback for runtime specialization. Cast compiler_ptr back to CodeGen and delegate.
fn specialize_trampoline(
    tantalisp_ptr: *mut std::ffi::c_void,
    function_id: u32,
    arg_tags_ptr: *const u8,
    arg_count: u32,
) -> *const u8 {
    if tantalisp_ptr.is_null() {
        return std::ptr::null();
    }
    unsafe {
        let t = &mut *(tantalisp_ptr as *mut Tantalisp);
        // Split borrow: the specialization pipeline mutates the backend while
        // reading the method table (inference sites 1–3) from namespaces.
        let Tantalisp { namespaces, backend, .. } = t;
        let Backend::Jit { codegen, cs, jit } = backend else {
            return std::ptr::null();
        };
        let arg_tags = std::slice::from_raw_parts(arg_tags_ptr, arg_count as usize);
        // A panic in the specialization pipeline would unwind into the
        // extern "C" runtime frame that called us and abort the process
        // (the `(+ Int Float)` get_int_operand panic class). Contain it:
        // record the panic as a runtime error and let the caller take the
        // graceful null path. Compiler state may be mid-flight after a
        // panic, but a degraded session beats no session — and the batch
        // emitter has already kept the LLVM module itself consistent.
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            codegen.runtime_specialize(jit, cs, namespaces, function_id, arg_tags)
        })).unwrap_or_else(|payload| {
            runtime::set_runtime_error(format!(
                "internal compiler panic during runtime specialization of function {}: {}",
                function_id, panic_message(&payload)));
            std::ptr::null()
        })
    }
}

/// Best-effort extraction of a panic payload's message.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "<non-string panic payload>".to_string()
    }
}

/// Snapshot of the JitCompilerHandle fields, captured by `setup_compiler_handle`
/// and restored on Drop, so nested compilation (a `require` loading a namespace
/// mid-eval) restores the outer context instead of nulling it. Drop-based restore
/// covers error and panic paths, not just success — an early `?` between setup
/// and execution can no longer leave a stale pointer installed.
///
/// Holds the raw handle pointer rather than borrowing CodeGen, so the guard
/// doesn't block `&mut self` use during the execution window.
struct CompilerHandleScope {
    handle: *mut JitCompilerHandle,
    saved_specialize_fn: Option<fn(*mut std::ffi::c_void, u32, *const u8, u32) -> *const u8>,
    saved_resolve_method_fn: Option<fn(*mut std::ffi::c_void, u32, *const u64, u32) -> *const u8>,
    saved_tantalisp_ptr: *mut std::ffi::c_void,
    /// Previous value of the thread-local mirror (`set_active_tantalisp`) —
    /// restored on drop so nested execution windows nest like the handle does.
    saved_active_tantalisp: *mut std::ffi::c_void,
}

impl Drop for CompilerHandleScope {
    fn drop(&mut self) {
        unsafe {
            (*self.handle).specialize_fn = self.saved_specialize_fn;
            (*self.handle).resolve_method_fn = self.saved_resolve_method_fn;
            (*self.handle).tantalisp_ptr = self.saved_tantalisp_ptr;
        }
        runtime::set_active_tantalisp(self.saved_active_tantalisp);
    }
}

/// §9.3's second trampoline, beside `specialize_trampoline`: resolve a
/// protocol method against RUNTIME type keys and compile the chosen impl.
fn method_resolve_trampoline(
    tantalisp_ptr: *mut std::ffi::c_void,
    method_id: u32,
    type_keys_ptr: *const u64,
    arg_count: u32,
) -> *const u8 {
    if tantalisp_ptr.is_null() {
        return std::ptr::null();
    }
    unsafe {
        let t = &mut *(tantalisp_ptr as *mut Tantalisp);
        let Tantalisp { namespaces, backend, .. } = t;
        let Backend::Jit { codegen, cs, jit } = backend else {
            return std::ptr::null();
        };
        let keys = std::slice::from_raw_parts(type_keys_ptr, arg_count as usize);
        // Same panic containment as specialize_trampoline — see there.
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            codegen.runtime_resolve_method(jit, cs, namespaces, method_id, keys)
        })).unwrap_or_else(|payload| {
            runtime::set_runtime_error(format!(
                "internal compiler panic during method dispatch of method {}: {}",
                method_id, panic_message(&payload)));
            std::ptr::null()
        })
    }
}

/// Declarations of runtime helper functions (alloc, refcount, collection FFI,
/// polymorphic dispatch, error handlers). Extracted from `CodeGen` so a future
/// ORC migration can re-declare these per-module (Phase B1) rather than once
/// per whole-session module. None of these fn types reference the context-level
/// opaque struct types (LispValLayout, ConsCellLayout, ClosureLayout,
/// RecordLayout, ArrayLayout) — those stay context-owned in `CodeGen::new`
/// because minting them twice produces a distinct "Name.0" type.
pub(crate) struct RuntimeFns<'ctx> {
    runtime_array_new_fn: FunctionValue<'ctx>,
    runtime_array_from_values_fn: FunctionValue<'ctx>,
    runtime_array_get_fn: FunctionValue<'ctx>,
    runtime_array_set_fn: FunctionValue<'ctx>,
    runtime_array_len_fn: FunctionValue<'ctx>,
    array_bounds_error_handler_fn: FunctionValue<'ctx>,
    runtime_record_new_fn: FunctionValue<'ctx>,
    runtime_record_get_dyn_fn: FunctionValue<'ctx>,
    record_type_error_handler_fn: FunctionValue<'ctx>,
    runtime_record_type_id_fn: FunctionValue<'ctx>,
    match_no_variant_error_handler_fn: FunctionValue<'ctx>,

    //necessary Runtime functions (alloc builtins, retain, release, lookups in global Env)
    alloc_lisp_val_fn: FunctionValue<'ctx>,
    alloc_cons_cell_fn: FunctionValue<'ctx>,
    alloc_closure_val_fn: FunctionValue<'ctx>,
    alloc_string_fn: FunctionValue<'ctx>,
    retain_fn: FunctionValue<'ctx>,
    release_fn: FunctionValue<'ctx>,
    print_refcount_fn: FunctionValue<'ctx>,
    runtime_get_var_fn: FunctionValue<'ctx>,
    runtime_set_var_fn: FunctionValue<'ctx>,
    runtime_register_function_fn: FunctionValue<'ctx>,
    runtime_lookup_function_fn: FunctionValue<'ctx>,
    runtime_specialize_and_call_fn: FunctionValue<'ctx>,
    value_not_a_function_error_handler_fn: FunctionValue<'ctx>,
    type_assert_error_handler_fn: FunctionValue<'ctx>,

    // I/O runtime FFI
    runtime_println_fn: FunctionValue<'ctx>,
    runtime_nano_time_fn: FunctionValue<'ctx>,

    // runtime equals
    runtime_equals_fn: FunctionValue<'ctx>,

    // runtime require
    runtime_require_fn: FunctionValue<'ctx>,
    // Collection runtime FFI
    runtime_list_concat_fn: FunctionValue<'ctx>,
    runtime_str_fn: FunctionValue<'ctx>,
    runtime_vector_new_fn: FunctionValue<'ctx>,
    runtime_vector_get_fn: FunctionValue<'ctx>,
    runtime_vector_set_fn: FunctionValue<'ctx>,
    runtime_vector_len_fn: FunctionValue<'ctx>,
    runtime_vector_push_fn: FunctionValue<'ctx>,
    runtime_map_new_fn: FunctionValue<'ctx>,
    runtime_map_get_fn: FunctionValue<'ctx>,
    runtime_map_assoc_fn: FunctionValue<'ctx>,
    runtime_map_dissoc_fn: FunctionValue<'ctx>,
    runtime_map_contains_fn: FunctionValue<'ctx>,
    runtime_map_len_fn: FunctionValue<'ctx>,
    runtime_map_keys_fn: FunctionValue<'ctx>,
    runtime_map_vals_fn: FunctionValue<'ctx>,
    runtime_map_merge_fn: FunctionValue<'ctx>,
    runtime_set_new_fn: FunctionValue<'ctx>,
    runtime_set_contains_fn: FunctionValue<'ctx>,
    runtime_set_add_fn: FunctionValue<'ctx>,
    runtime_set_remove_fn: FunctionValue<'ctx>,
    runtime_set_union_fn: FunctionValue<'ctx>,
    runtime_set_intersection_fn: FunctionValue<'ctx>,
    runtime_set_difference_fn: FunctionValue<'ctx>,
    runtime_set_len_fn: FunctionValue<'ctx>,
    // Polymorphic collection operations
    runtime_poly_count_fn: FunctionValue<'ctx>,
    runtime_poly_first_fn: FunctionValue<'ctx>,
    runtime_poly_rest_fn: FunctionValue<'ctx>,
    runtime_poly_seq_fn: FunctionValue<'ctx>,
    runtime_poly_get_fn: FunctionValue<'ctx>,
    runtime_poly_nth_fn: FunctionValue<'ctx>,
    runtime_char_at_fn: FunctionValue<'ctx>,
    runtime_char_int_fn: FunctionValue<'ctx>,
    runtime_type_keyword_fn: FunctionValue<'ctx>,
    runtime_empty_list_fn: FunctionValue<'ctx>,
    // Defaulted arities (§3.1's escape hatch): same walk, a miss yields the
    // trailing argument instead of a fresh nil.
    runtime_poly_nth_default_fn: FunctionValue<'ctx>,
    runtime_poly_get_default_fn: FunctionValue<'ctx>,
    runtime_char_at_default_fn: FunctionValue<'ctx>,
    runtime_satisfies_fn: FunctionValue<'ctx>,
    runtime_poly_conj_fn: FunctionValue<'ctx>,
    runtime_poly_assoc_fn: FunctionValue<'ctx>,
    runtime_poly_contains_fn: FunctionValue<'ctx>,
    runtime_poly_empty_q_fn: FunctionValue<'ctx>,

    memcpy_fn: FunctionValue<'ctx>,

    runtime_method_dispatch_fn: FunctionValue<'ctx>,
}

impl<'ctx> RuntimeFns<'ctx> {
    pub(crate) fn declare(
        ctx: &'ctx Context,
        module: &Module<'ctx>,
        ptr_type: PointerType<'ctx>,
    ) -> RuntimeFns<'ctx> {
        //Declare alloc_* fns for LispVal, ConsCell, string etc.
        let alloc_lisp_val_type = ptr_type.fn_type(&[], false);
        let alloc_lisp_val_fn = module.add_function("alloc_lisp_val", alloc_lisp_val_type, None);

        let calloc_cons_cell_type = ptr_type.fn_type(&[], false);
        let alloc_cons_cell_fn =
            module.add_function("alloc_cons_cell", calloc_cons_cell_type, None);

        let alloc_closure_val_type = ptr_type.fn_type(
            &[
                ctx.i32_type().into(),
                ctx.i32_type().into()], false);
        let alloc_closure_val_fn = module.add_function("alloc_closure", alloc_closure_val_type, None);

        // runtime_array_new(elem_tag: i8, len: i64) -> ptr
        let runtime_array_new_fn = module.add_function("runtime_array_new",
            ptr_type.fn_type(&[ctx.i8_type().into(), ctx.i64_type().into()], false), None);
        // runtime_array_from_values(elem_tag: i8, args: ptr, count: i64) -> ptr
        let runtime_array_from_values_fn = module.add_function("runtime_array_from_values",
            ptr_type.fn_type(&[ctx.i8_type().into(), ptr_type.into(), ctx.i64_type().into()], false), None);
        // Generic (boxed) escape paths for aget/aset!/alength on unknown receivers.
        let runtime_array_get_fn = module.add_function("runtime_array_get",
            ptr_type.fn_type(&[ptr_type.into(), ptr_type.into()], false), None);
        let runtime_array_set_fn = module.add_function("runtime_array_set",
            ptr_type.fn_type(&[ptr_type.into(), ptr_type.into(), ptr_type.into()], false), None);
        let runtime_array_len_fn = module.add_function("runtime_array_len",
            ctx.i64_type().fn_type(&[ptr_type.into()], false), None);
        // array_bounds_error_handler(idx: i64, len: i64) -> void
        let array_bounds_error_handler_fn = module.add_function("array_bounds_error_handler",
            ctx.void_type().fn_type(&[ctx.i64_type().into(), ctx.i64_type().into()], false), None);

        // runtime_record_new(type_id: i32, field_count: i32, fields: ptr) -> ptr
        let runtime_record_new_fn = module.add_function("runtime_record_new",
            ptr_type.fn_type(&[ctx.i32_type().into(), ctx.i32_type().into(), ptr_type.into()], false), None);
        // runtime_record_get_dyn(handle: ptr, rec: ptr, field_name: ptr) -> ptr
        let runtime_record_get_dyn_fn = module.add_function("runtime_record_get_dyn",
            ptr_type.fn_type(&[ptr_type.into(), ptr_type.into(), ptr_type.into()], false), None);
        // record_type_error_handler(actual_id: i32, expected_id: i32) -> void —
        // the nominal analogue of the tag trap
        let record_type_error_handler_fn = module.add_function("record_type_error_handler",
            ctx.void_type().fn_type(&[ctx.i32_type().into(), ctx.i32_type().into()], false), None);
        // runtime_record_type_id(rec: ptr) -> i32 — match's test key; u32::MAX
        // for a non-record, so it never equals a real variant id
        let runtime_record_type_id_fn = module.add_function("runtime_record_type_id",
            ctx.i32_type().fn_type(&[ptr_type.into()], false), None);
        // match_no_variant_error_handler(val: ptr) -> ptr — match's fallthrough:
        // set the runtime error (naming what arrived) and yield a nil box
        let match_no_variant_error_handler_fn = module.add_function("match_no_variant_error_handler",
            ptr_type.fn_type(&[ptr_type.into()], false), None);

        // runtime_method_dispatch(cache, handle, method_id, args, argc) -> ptr
        let runtime_method_dispatch_fn = module.add_function("runtime_method_dispatch",
            ptr_type.fn_type(&[
                ptr_type.into(),       // method dispatch cache
                ptr_type.into(),       // compiler handle
                ctx.i32_type().into(), // method_id (SymbolId)
                ptr_type.into(),       // args array
                ctx.i32_type().into(), // arg count
            ], false), None);

        let alloc_string_type = ptr_type.fn_type(&[ctx.i64_type().into()], false);
        let alloc_string_fn = module.add_function("alloc_string", alloc_string_type, None);

        // Declare memcpy: (i8* dest, i8* src, i64 size) -> i8*
        // void* memcpy(void* dest, const void* src, size_t n)
        let memcpy_fn_type = ptr_type.fn_type(
            &[ptr_type.into(), ptr_type.into(), ctx.i64_type().into()],
            false,
        );
        let memcpy = module.add_function("memcpy", memcpy_fn_type, None);

        let incref_type = ctx.void_type().fn_type(&[ptr_type.into()], false);
        let incref_fn = module.add_function("lisp_val_incref", incref_type, None);

        let decref_type = ctx.void_type().fn_type(&[ptr_type.into()], false);
        let decref_fn = module.add_function("lisp_val_decref", decref_type, None);

        let print_refcount_type = ctx.void_type().fn_type(&[ptr_type.into()], false);
        let print_refcount_fn =
            module.add_function("lisp_val_print_refcount", print_refcount_type, None);

        //declare fn: ptr runtime_get_var(ptr env, u64 symbol_id)
        let get_var_type = ptr_type.fn_type(&[ptr_type.into(), ctx.i64_type().into()], false);

        let runtime_get_var_fn = module.add_function("runtime_get_var", get_var_type, None);

        // declare: void runtime_set_var(ptr env, u64 symbol_id, ptr value)
        let set_var_type =
            ptr_type.fn_type(&[ptr_type.into(), ctx.i64_type().into(), ptr_type.into()], false);

        let runtime_set_var_fn = module.add_function("runtime_set_var", set_var_type, None);

        // declare fn: runtime_equals(ptr lisp_val, ptr lisp_val)
        let runtime_equals_fn_type = ptr_type.fn_type(&[ptr_type.into(), ptr_type.into()], false);
        let runtime_equals_fn = module.add_function("runtime_equals", runtime_equals_fn_type, None);

        //pub extern "C" fn runtime_register_fn(table_ptr: *mut std::ffi::c_void, function_id: u32, fn_ptr: *const u8)
        let runtime_register_function_type = ctx.void_type().fn_type(&[
            ptr_type.into(), //function_table_ptr
            ctx.i32_type().into(), // function_id
            ptr_type.into() // function_ptr
        ], false);
        let runtime_register_function_fn = module.add_function(
            "runtime_register_fn", runtime_register_function_type, None);

        //pub extern "C" fn runtime_lookup_fn(table_ptr: *mut std::ffi::c_void, function_id: u32) -> *const u8
        let runtime_lookup_function_type = ptr_type.fn_type(&[
            ptr_type.into(), //function_table_ptr
            ctx.i32_type().into() // function_id
        ], false);
        let runtime_lookup_function_fn = module.add_function(
            "runtime_lookup_fn", runtime_lookup_function_type, None);

        // runtime_specialize_and_call(dispatch_cache, fn_table, compiler_handle, closure_ptr,
        //                             function_id, args_ptr, arg_count) -> ptr
        let runtime_specialize_and_call_type = ptr_type.fn_type(&[
            ptr_type.into(),           // dispatch_cache_ptr
            ptr_type.into(),           // fn_table_ptr
            ptr_type.into(),           // compiler_handle_ptr
            ptr_type.into(),           // closure_ptr (env)
            ctx.i32_type().into(),     // function_id
            ptr_type.into(),           // args array (ptr to array of ptrs)
            ctx.i32_type().into(),     // arg_count
        ], false);
        let runtime_specialize_and_call_fn = module.add_function(
            "runtime_specialize_and_call", runtime_specialize_and_call_type, None);

        // value_not_a_function_error_handler(tag: i8) -> ptr  — indirect-call guard
        let value_not_a_function_error_handler_type =
            ptr_type.fn_type(&[ctx.i8_type().into()], false);
        let value_not_a_function_error_handler_fn = module.add_function(
            "value_not_a_function_error_handler", value_not_a_function_error_handler_type, None);

        // type_assert_error_handler(actual_tag: i8, expected_tag: i8) -> void — checked-unbox trap
        let type_assert_error_handler_type =
            ctx.void_type().fn_type(&[ctx.i8_type().into(), ctx.i8_type().into()], false);
        let type_assert_error_handler_fn = module.add_function(
            "type_assert_error_handler", type_assert_error_handler_type, None);

        // I/O FFI declarations
        let runtime_println_fn = module.add_function("runtime_println",
            ptr_type.fn_type(&[ptr_type.into()], false), None);

        // runtime_nano_time() -> i64 — monotonic clock for (nano-time)
        let runtime_nano_time_fn = module.add_function("runtime_nano_time",
            ctx.i64_type().fn_type(&[], false), None);

        // require function declaration
        let runtime_require_fn = module.add_function("runtime_require",
            ptr_type.fn_type(&[ptr_type.into(), ptr_type.into()], false), None);


        // Collection FFI declarations
        // List: runtime_list_concat(lists_ptr, count) -> ptr
        let runtime_list_concat_fn = module.add_function("runtime_list_concat",
            ptr_type.fn_type(&[ptr_type.into(), ctx.i64_type().into()], false), None);
        // Str: runtime_str(args_ptr, count) -> ptr (variadic display concat)
        let runtime_str_fn = module.add_function("runtime_str",
            ptr_type.fn_type(&[ptr_type.into(), ctx.i64_type().into()], false), None);
        // Vector: runtime_vector_new(elements_ptr, count) -> ptr
        let runtime_vector_new_fn = module.add_function("runtime_vector_new",
            ptr_type.fn_type(&[ptr_type.into(), ctx.i64_type().into()], false), None);
        // Vector: runtime_vector_get(vec_ptr, index) -> ptr
        let runtime_vector_get_fn = module.add_function("runtime_vector_get",
            ptr_type.fn_type(&[ptr_type.into(), ctx.i64_type().into()], false), None);
        // Vector: runtime_vector_set(vec_ptr, index, val) -> ptr
        let runtime_vector_set_fn = module.add_function("runtime_vector_set",
            ptr_type.fn_type(&[ptr_type.into(), ctx.i64_type().into(), ptr_type.into()], false), None);
        // Vector: runtime_vector_len(vec_ptr) -> i64
        let runtime_vector_len_fn = module.add_function("runtime_vector_len",
            ctx.i64_type().fn_type(&[ptr_type.into()], false), None);
        // Vector: runtime_vector_push(vec_ptr, val) -> ptr
        let runtime_vector_push_fn = module.add_function("runtime_vector_push",
            ptr_type.fn_type(&[ptr_type.into(), ptr_type.into()], false), None);
        // Map: runtime_map_new(keys_ptr, vals_ptr, count) -> ptr
        let runtime_map_new_fn = module.add_function("runtime_map_new",
            ptr_type.fn_type(&[ptr_type.into(), ptr_type.into(), ctx.i64_type().into()], false), None);
        let runtime_map_get_fn = module.add_function("runtime_map_get",
            ptr_type.fn_type(&[ptr_type.into(), ptr_type.into()], false), None);
        let runtime_map_assoc_fn = module.add_function("runtime_map_assoc",
            ptr_type.fn_type(&[ptr_type.into(), ptr_type.into(), ptr_type.into()], false), None);
        let runtime_map_dissoc_fn = module.add_function("runtime_map_dissoc",
            ptr_type.fn_type(&[ptr_type.into(), ptr_type.into()], false), None);
        let runtime_map_contains_fn = module.add_function("runtime_map_contains",
            ptr_type.fn_type(&[ptr_type.into(), ptr_type.into()], false), None);
        let runtime_map_len_fn = module.add_function("runtime_map_len",
            ctx.i64_type().fn_type(&[ptr_type.into()], false), None);
        let runtime_map_keys_fn = module.add_function("runtime_map_keys",
            ptr_type.fn_type(&[ptr_type.into()], false), None);
        let runtime_map_vals_fn = module.add_function("runtime_map_vals",
            ptr_type.fn_type(&[ptr_type.into()], false), None);
        let runtime_map_merge_fn = module.add_function("runtime_map_merge",
            ptr_type.fn_type(&[ptr_type.into(), ptr_type.into()], false), None);
        // Set FFI
        let runtime_set_new_fn = module.add_function("runtime_set_new",
            ptr_type.fn_type(&[ptr_type.into(), ctx.i64_type().into()], false), None);
        let runtime_set_contains_fn = module.add_function("runtime_set_contains",
            ptr_type.fn_type(&[ptr_type.into(), ptr_type.into()], false), None);
        let runtime_set_add_fn = module.add_function("runtime_set_add",
            ptr_type.fn_type(&[ptr_type.into(), ptr_type.into()], false), None);
        let runtime_set_remove_fn = module.add_function("runtime_set_remove",
            ptr_type.fn_type(&[ptr_type.into(), ptr_type.into()], false), None);
        let runtime_set_union_fn = module.add_function("runtime_set_union",
            ptr_type.fn_type(&[ptr_type.into(), ptr_type.into()], false), None);
        let runtime_set_intersection_fn = module.add_function("runtime_set_intersection",
            ptr_type.fn_type(&[ptr_type.into(), ptr_type.into()], false), None);
        let runtime_set_difference_fn = module.add_function("runtime_set_difference",
            ptr_type.fn_type(&[ptr_type.into(), ptr_type.into()], false), None);
        let runtime_set_len_fn = module.add_function("runtime_set_len",
            ctx.i64_type().fn_type(&[ptr_type.into()], false), None);

        // Polymorphic collection operations — all take/return ptr
        let poly_1_fn_type = ptr_type.fn_type(&[ptr_type.into()], false);
        let poly_2_fn_type = ptr_type.fn_type(&[ptr_type.into(), ptr_type.into()], false);
        let poly_3_fn_type = ptr_type.fn_type(&[ptr_type.into(), ptr_type.into(), ptr_type.into()], false);
        let runtime_poly_count_fn = module.add_function("runtime_poly_count", poly_1_fn_type, None);
        let runtime_poly_first_fn = module.add_function("runtime_poly_first", poly_1_fn_type, None);
        let runtime_poly_rest_fn = module.add_function("runtime_poly_rest", poly_1_fn_type, None);
        let runtime_poly_seq_fn = module.add_function("runtime_poly_seq", poly_1_fn_type, None);
        let runtime_poly_get_fn = module.add_function("runtime_poly_get", poly_2_fn_type, None);
        let runtime_poly_nth_fn = module.add_function("runtime_poly_nth", poly_2_fn_type, None);
        // (char-at s i) -> boxed Char|nil; (char-int c) -> raw i64 codepoint
        let runtime_char_at_fn = module.add_function("runtime_char_at", poly_2_fn_type, None);
        let runtime_char_int_fn = module.add_function("runtime_char_int",
            ctx.i64_type().fn_type(&[ptr_type.into()], false), None);
        // (type x) -> boxed Keyword
        let runtime_type_keyword_fn = module.add_function("runtime_type_keyword", poly_1_fn_type, None);
        // () — the immortal empty-list singleton (phase 2)
        let runtime_empty_list_fn = module.add_function("runtime_empty_list",
            ptr_type.fn_type(&[], false), None);
        let runtime_poly_nth_default_fn =
            module.add_function("runtime_poly_nth_default", poly_3_fn_type, None);
        let runtime_poly_get_default_fn =
            module.add_function("runtime_poly_get_default", poly_3_fn_type, None);
        let runtime_char_at_default_fn =
            module.add_function("runtime_char_at_default", poly_3_fn_type, None);
        // (satisfies? P x) -> boxed Bool; P is a protocol TypeId, not a value
        let runtime_satisfies_fn = module.add_function("runtime_satisfies",
            ptr_type.fn_type(&[ctx.i32_type().into(), ptr_type.into()], false), None);
        let runtime_poly_conj_fn = module.add_function("runtime_poly_conj", poly_2_fn_type, None);
        let runtime_poly_assoc_fn = module.add_function("runtime_poly_assoc", poly_3_fn_type, None);
        let runtime_poly_contains_fn = module.add_function("runtime_poly_contains", poly_2_fn_type, None);
        // (empty? c) -> raw i64 0/1, NOT a boxed Bool: it is the guard of every
        // seq walk, so the dest is Bool^Native and a box would be an
        // allocation per iteration.
        let runtime_poly_empty_q_fn = module.add_function("runtime_poly_empty_q",
            ctx.i64_type().fn_type(&[ptr_type.into()], false), None);

        RuntimeFns {
            runtime_array_new_fn,
            runtime_array_from_values_fn,
            runtime_array_get_fn,
            runtime_array_set_fn,
            runtime_array_len_fn,
            array_bounds_error_handler_fn,
            runtime_record_new_fn,
            runtime_record_get_dyn_fn,
            record_type_error_handler_fn,
            runtime_record_type_id_fn,
            match_no_variant_error_handler_fn,
            runtime_method_dispatch_fn,
            alloc_lisp_val_fn,
            alloc_cons_cell_fn,
            alloc_closure_val_fn,
            alloc_string_fn,
            retain_fn: incref_fn,
            release_fn: decref_fn,
            print_refcount_fn,
            memcpy_fn: memcpy,
            runtime_get_var_fn,
            runtime_set_var_fn,
            runtime_register_function_fn,
            runtime_lookup_function_fn,
            runtime_specialize_and_call_fn,
            value_not_a_function_error_handler_fn,
            type_assert_error_handler_fn,
            runtime_println_fn,
            runtime_nano_time_fn,
            runtime_equals_fn,
            runtime_require_fn,
            runtime_list_concat_fn,
            runtime_str_fn,
            runtime_vector_new_fn,
            runtime_vector_get_fn,
            runtime_vector_set_fn,
            runtime_vector_len_fn,
            runtime_vector_push_fn,
            runtime_map_new_fn,
            runtime_map_get_fn,
            runtime_map_assoc_fn,
            runtime_map_dissoc_fn,
            runtime_map_contains_fn,
            runtime_map_len_fn,
            runtime_map_keys_fn,
            runtime_map_vals_fn,
            runtime_map_merge_fn,
            runtime_set_new_fn,
            runtime_set_contains_fn,
            runtime_set_add_fn,
            runtime_set_remove_fn,
            runtime_set_union_fn,
            runtime_set_intersection_fn,
            runtime_set_difference_fn,
            runtime_set_len_fn,
            runtime_poly_count_fn,
            runtime_poly_first_fn,
            runtime_poly_rest_fn,
            runtime_poly_seq_fn,
            runtime_poly_get_fn,
            runtime_poly_nth_fn,
            runtime_char_at_fn,
            runtime_char_int_fn,
            runtime_type_keyword_fn,
            runtime_empty_list_fn,
            runtime_poly_nth_default_fn,
            runtime_poly_get_default_fn,
            runtime_char_at_default_fn,
            runtime_satisfies_fn,
            runtime_poly_conj_fn,
            runtime_poly_assoc_fn,
            runtime_poly_contains_fn,
            runtime_poly_empty_q_fn,
        }
    }
}

pub struct CodeGen<'ctx> {
    ctx: &'ctx Context,
    module: Module<'ctx>,
    batch_counter: u64,
    builder: Builder<'ctx>,
    // Middle-end pass target — LLVM runs no IR passes without one (the engine's
    // OptimizationLevel only tunes backend codegen).
    target_machine: TargetMachine,

    //the boxed type LispVal
    lisp_val_type: StructType<'ctx>,

    //Cons cell type for constructing lisp lists
    cons_cell_type: StructType<'ctx>,

    //Closure type
    closure_val_type: StructType<'ctx>,

    //Record type (deftype instances) — {type_id, field_count, fields[]}
    record_val_type: StructType<'ctx>,
    array_val_type: StructType<'ctx>,

    //handle to ptr_type, because it's used all over the place
    ptr_type: PointerType<'ctx>,

    // Declarations of runtime helper functions — see RuntimeFns.
    rt: RuntimeFns<'ctx>,

    //track function parameters during lambda compilation
    current_function: Option<FunctionValue<'ctx>>,
    // IR block currently being emitted. Splitters (lisp_val_check_tag's tag trap,
    // the indirect-call guard) re-point `basic_blocks[current_block_id]` to their
    // terminal sub-block so successor Phis resolve to the block that actually
    // branches out and where the value is defined.
    current_block_id: Option<BlockId>,
    // print debug info like LLVM IR
    debug: bool,

    // Runtime symbol table - use raw pointer for stable address
    runtime_env: *mut Vec<*mut LispValLayout>,
    // Runtime Function table (FunctionId -> FunctionPointer) lookup
    function_table: *mut Vec<*const u8>,
    // Dispatch cache for runtime specialization
    dispatch_cache: *mut DispatchCache,
    // Dynamic protocol dispatch cache (§9.3) — two-level type keys
    method_dispatch_cache: *mut runtime::MethodDispatchCache,
    // Compiler handle for runtime specialization callbacks
    compiler_handle: *mut JitCompilerHandle,
    
    // Mapping IR Ids to LLVM values
    ssa_values: HashMap<SsaId, (TypeRep, BasicValueEnum<'ctx>)>,
    basic_blocks: HashMap<BlockId, BasicBlock<'ctx>>,
    functions: HashMap<SpecializationKey, FunctionValue<'ctx>>,
    // Track which FunctionIds have been emitted to LLVM (for incremental compilation)
    emitted_functions: HashSet<FunctionId>,
    pending_phis: Vec<(PhiValue<'ctx>, Vec<(SsaId, BlockId)>)>,
    function_interner: FunctionSpecializationInterner,
}

/// Binary arithmetic op over two same-typed operands. `$get` is the operand
/// accessor (`get_int_operand` / `get_float_operand`) that selects the int vs
/// float path; `$llvm_op` is the matching builder method (`build_int_add`,
/// `build_float_add`, …).
macro_rules! emit_binop {
    ($self:expr, $get:ident, $arg0:expr, $arg1:expr, $llvm_op:ident, $label:expr) => {{
        let lhs = $self.$get($arg0)?;
        let rhs = $self.$get($arg1)?;
        Ok($self.builder.$llvm_op(lhs, rhs, $label)?.into())
    }};
}

/// Comparison binop. `$get` selects the path, `$cmp` is the builder method
/// (`build_int_compare` / `build_float_compare`), `$pred` its predicate — use an
/// ordered `FloatPredicate::O*` for floats so a NaN operand yields false (IEEE).
macro_rules! emit_cmp_binop {
    ($self:expr, $get:ident, $arg0:expr, $arg1:expr, $cmp:ident, $pred:expr, $label:expr) => {{
        let lhs = $self.$get($arg0)?;
        let rhs = $self.$get($arg1)?;
        Ok($self.builder.$cmp($pred, lhs, rhs, $label)?.into())
    }};
}

/// Compile-time dispatch table for numeric binops. Each row maps an `Operator`
/// to its int and float implementations; the macro expands every row into the
/// unboxed-int and unboxed-float arms (float selected by `prim_op_is_float`).
/// This is the single source of the operator→impl mapping — the seed of the
/// Julia-style numeric method table. Add a numeric type by adding a column here.
///   `arith` rows: (int builder, float builder, label base) — label gets `_int`/`_float`.
///   `cmp`   rows: (IntPredicate, ordered FloatPredicate, label).
macro_rules! numeric_binop {
    ($self:expr, $op:expr, $args:expr,
        arith { $($aop:ident => ($iop:ident, $fop:ident, $lbl:literal)),* $(,)? }
        cmp   { $($cop:ident => ($ipred:expr, $fpred:expr, $clbl:literal)),* $(,)? }
    ) => {
        match $op {
            $(
                Operator::$aop if $self.prim_op_is_float($args)? =>
                    emit_binop!($self, get_float_operand, $args[0], $args[1], $fop, concat!($lbl, "_float")),
                Operator::$aop =>
                    emit_binop!($self, get_int_operand, $args[0], $args[1], $iop, concat!($lbl, "_int")),
            )*
            $(
                Operator::$cop if $self.prim_op_is_float($args)? =>
                    emit_cmp_binop!($self, get_float_operand, $args[0], $args[1], build_float_compare, $fpred, $clbl),
                Operator::$cop =>
                    emit_cmp_binop!($self, get_int_operand, $args[0], $args[1], build_int_compare, $ipred, $clbl),
            )*
            other => unreachable!("emit_numeric_binop reached with non-numeric operator {other:?}"),
        }
    };
}


impl<'ctx> CodeGen<'ctx> {
    pub fn repl_compile(&mut self, jit: &mut LLJit, cs: &mut CompilationState, tantalisp_ptr: *mut std::ffi::c_void) -> Result<String> {

        // A new eval line may define globals a previously-failed runtime
        // specialization was missing — give those tag tuples a fresh attempt.
        unsafe { (*self.dispatch_cache).purge_failures(); }
        // Method dispatch is invalidated wholesale: an extend-type on this
        // line can change what ANY cached (method, type-key) resolves to.
        // Coarse but correct; refine to per-method purging if profiles care.
        unsafe { (*self.method_dispatch_cache).clear(); }

        if let Some(entry_fn) = cs.get_entry_fn() {
            self.emitted_functions.remove(&entry_fn.id);
        }

        if self.debug {
            println!("-------- SSA IR ----------");
            println!("{}", cs.to_string());
            println!("--------------------------\n");
        }

        let entry_fn_name = self.emit_ns(jit, cs)?;

        unsafe {
            type MainFunc = unsafe extern "C" fn() -> *mut LispValLayout;
            let addr:u64 = jit.lookup(&entry_fn_name)?;
            let main_fn: MainFunc = std::mem::transmute(addr as usize) ;

            // Guard restores the previous handle on drop (success, `?`, or panic).
            let _handle_scope = self.setup_compiler_handle(tantalisp_ptr);
            let lisp_val_ptr = main_fn();

            if let Some(err) = runtime::take_runtime_error() {
                bail!(err);
            }
            if lisp_val_ptr.is_null() {
                bail!("JIT returned null pointer");
            }
            // TODO - how to print things if we can't depend on result always being a LispVal ?
            lisp_val_to_string(lisp_val_ptr)
            // Ok("TODO - Learn how to print results".to_string())
            // let res = lisp_val_ptr ;
            // Ok(format!("{}", res))
        }
    }

    pub fn eval_to_sexpr(&mut self, jit: &mut LLJit, cs: &mut CompilationState, ns: &mut Namespaces, expr: &SExpr, tantalisp_ptr: *mut std::ffi::c_void) -> Result<SExpr> {

        lower_to_ir(
                cs,
                ns,
            &[expr.clone()],
            self.debug
        )?;      

        if let Some(entry_fn) = cs.get_entry_fn() {
            self.emitted_functions.remove(&entry_fn.id);
        }

        if self.debug {
            println!("-------- SSA IR ----------");
            println!("{}", cs.to_string());
            println!("--------------------------\n");
        }

        let entry_fn_name = self.emit_ns(jit, cs)?;

        unsafe {
            type MainFunc = unsafe extern "C" fn() -> *mut LispValLayout;
            let addr: u64 = jit.lookup(&entry_fn_name)?;
            let main_fn: MainFunc = std::mem::transmute(addr as usize);

            // Guard restores the previous handle on drop (success, `?`, or panic).
            let _handle_scope = self.setup_compiler_handle(tantalisp_ptr);
            let lisp_val_ptr = main_fn();

            if let Some(err) = runtime::take_runtime_error() {
                bail!(err);
            }
            if lisp_val_ptr.is_null() {
                bail!("JIT returned null pointer");
            }
            lisp_val_to_sexpr(lisp_val_ptr)
        }
    }

    fn lisp_val_tag_to_type(tag: u8) -> Result<Type> {
        match tag {
            TAG_INT => Ok(Type::Int),
            TAG_FLOAT => Ok(Type::Float),
            TAG_CHAR => Ok(Type::Char),
            TAG_BOOL => Ok(Type::Bool),
            TAG_STRING => Ok(Type::String),
            TAG_NIL => Ok(Type::Nil),
            TAG_LAMBDA => Ok(Type::Any),  //Ok(Type::Function { params: (), return_type: () }), Would be ideal, but how can we get function signature here?
            TAG_LIST => Ok(Type::list_of_any()),
            TAG_VECTOR => Ok(Type::vector_of_any()),
            TAG_MAP => Ok(Type::map_of_any()),
            TAG_SET => Ok(Type::set_of_any()),
            // The tag byte alone cannot name a specific Record(tid) — the id
            // lives in the payload. `Any` is correct-but-unspecialized for the
            // function-dispatch cache; the method-dispatch cache (Phase P)
            // uses a two-level (tag, type_id) key instead.
            TAG_RECORD => Ok(Type::Any),
            // Arrays DON'T settle for Any: the composite dispatch byte
            // (200 + elem_tag) carries the element, which is the whole point.
            t if t >= runtime::TAG_ARRAY_DISPATCH_BASE => {
                Self::array_elem_tag_to_type(t - runtime::TAG_ARRAY_DISPATCH_BASE)
                    .map(|e| Type::Array(Box::new(e)))
            }
            _ => Ok(Type::Any),
        }
    }

    fn array_elem_tag_to_type(elem_tag: u8) -> Result<Type> {
        match elem_tag {
            TAG_INT => Ok(Type::Int),
            TAG_FLOAT => Ok(Type::Float),
            TAG_CHAR => Ok(Type::Char),
            TAG_BOOL => Ok(Type::Bool),
            other => bail!("invalid array element tag {other}"),
        }
    }

    fn runtime_specialize_inner(&mut self,jit: &mut LLJit,  cs: &mut CompilationState, nss: &Namespaces, function_id: u32, arg_tags: &[u8]) -> Result<usize> {
        // Tag-typed specialization: the runtime tags become the clone's param
        // types, with the AllBoxed ABI (every param (T, Boxed), boxed return)
        // required by the universal indirect call site.
        let param_types: Vec<Type> = arg_tags.iter()
            .map(|&tag| CodeGen::lisp_val_tag_to_type(tag))
            .collect::<Result<Vec<Type>>>()?;
        self.specialize_for_types(jit, cs, nss, FunctionId(function_id), param_types)
    }

    /// The type-driven core of runtime specialization, shared by the
    /// tag-keyed function path above and method dispatch (§9.3), whose keys
    /// carry MORE than a tag — a record's nominal identity — so its param
    /// types can be precise `Record(tid)`s rather than tag-erased `Any`s.
    fn specialize_for_types(&mut self, jit: &mut LLJit, cs: &mut CompilationState, nss: &Namespaces, func_id: FunctionId, param_types: Vec<Type>) -> Result<usize> {
        let no_fn_ids: Vec<Option<FunctionId>> = vec![None; param_types.len()];

        // Create specialized clone and analyze
        let mut ai = AbstractInterpreter::new(cs, nss);
        ai.analyze_function(func_id, &param_types, &no_fn_ids, SpecAbi::AllBoxed)?;


        let spec_cache = ai.take_spec_cache();

        // Find the clone that was created for the requested (fn, tags)
        let cache_key = SpecKey::all_boxed(func_id, &param_types);
        let &clone_id = spec_cache.get(&cache_key).ok_or(anyhow!("runtime_specialise: Empty spec_cache for {:?}", cache_key))?;

        // The analysis may create more clones than the requested one (callees
        // reached from the body get their own Canonical clones, DirectCalled
        // by rewrite_calls) — every clone not yet through codegen must be
        // compiled here, or its callers fail LLVM lookup. Each clone's abi
        // comes from its spec-cache key.
        let mut to_compile: Vec<(FunctionId, SpecAbi)> = Vec::new();
        let mut seen: HashSet<FunctionId> = HashSet::new();
        for (key, id) in &spec_cache {
            if self.emitted_functions.contains(id) || !seen.insert(*id) {
                continue;
            }
            // The entry function is memoized by analysis too but is never
            // (re)compiled from the runtime path.
            if cs.functions.get(id).map(|f| f.is_entry_point()).unwrap_or(true) {
                continue;
            }
            to_compile.push((*id, key.abi()));
        }

        // Pass pipeline per clone, same order as apply_all. Must run for ALL
        // clones before any signature is declared — apply_types finalizes the
        // return type the signature uses.
        for (id, abi) in &to_compile {
            let mut clone_fn = cs.functions.get(id)
                .ok_or(anyhow!("runtime_specialise: Function not found for clone_id: {id}"))?
                .clone();
            TypeApplicator::rewrite_calls(cs, nss, &mut clone_fn, &spec_cache);
            TypeApplicator::apply_types(cs, &mut clone_fn, *abi);
            // Same reason as lower_type_asserts below: a `(typeof e)` inside
            // a lambda that only ever reaches codegen through runtime
            // specialization would hit TypeOf's unreachable! arm. apply_all
            // order — right after apply_types, which finalizes the types it
            // reports.
            TypeApplicator::lower_typeof(cs, nss, &mut clone_fn);
            if *abi == SpecAbi::AllBoxed {
                // The indirect-call ABI needs a boxed return even when the
                // body now computes a native scalar (see normalize_boxed_return).
                TypeApplicator::normalize_boxed_return(cs, &mut clone_fn);
            }
            TypeApplicator::insert_numeric_coercions(cs, nss, &mut clone_fn);
            TypeApplicator::normalize_call_args(cs, &mut clone_fn)?;
            // Was MISSING from this path until SP1 commit 1: a TypeAssert (an
            // annotated param) or Narrow (occurrence narrowing — present in
            // every `(if s …)` body a HOF pulls through here) surviving into
            // codegen hits its unreachable! arm. apply_all order.
            TypeApplicator::lower_type_asserts(cs, &mut clone_fn)?;
            RefCountOptimizer::run(&mut clone_fn)?;
            cs.functions.insert(*id, clone_fn);
        }

        // Two-pass via the guarded batch emitter: declare ALL signatures first
        // (a clone body may DirectCall a sibling from this batch), then emit.
        let batch: Vec<FunctionId> = to_compile.iter().map(|(id, _)| *id).collect();
        self.emit_function_batch(jit, cs, &batch)?;

        let fn_name = cs.functions.get(&clone_id)
            .map(|f| f.name.clone())
            .ok_or(anyhow!("runtime_specialise: requested clone {clone_id} missing after emission"))?;

        // The clone's module is already in the JITDylib (emit_function_batch
        // added it); lookup triggers materialization on first use.
        jit.lookup(&fn_name).map(|addr| addr as usize)
    }

    /// §9.3's resolve-and-compile: map runtime type keys back to `Type`s
    /// (records by nominal id — `record_type` keeps the sum invariant),
    /// resolve the method entry, and compile the chosen impl with the
    /// AllBoxed ABI the dispatch call site uses. Null (cached as a negative
    /// entry by the caller) on any miss, with the specific error recorded.
    /// A runtime dispatch key (`method_type_key`) back to the `Type` it
    /// stands for — records by nominal id (`record_type` keeps the sum
    /// invariant), arrays by element tag, everything else by tag. Shared with
    /// `runtime_satisfies`, which asks the same question of one value.
    pub(crate) fn type_from_method_key(nss: &Namespaces, key: u64) -> Result<Type> {
        let tag = (key & 0xff) as u8;
        if tag == TAG_RECORD {
            Ok(nss.record_type(IrTypeId((key >> 8) as u32)))
        } else if tag == runtime::TAG_ARRAY {
            CodeGen::array_elem_tag_to_type((key >> 8) as u8)
                .map(|e| Type::Array(Box::new(e)))
        } else {
            CodeGen::lisp_val_tag_to_type(tag)
        }
    }

    fn runtime_resolve_method(&mut self, jit: &mut LLJit, cs: &mut CompilationState, nss: &Namespaces, method_id: u32, type_keys: &[u64]) -> *const u8 {
        use crate::ir::method_table::{MethodBody, Resolution};
        let mid = SymbolId(method_id);
        let method_name = nss.symbol_name(mid).unwrap_or("?").to_string();

        let arg_types: Result<Vec<Type>> = type_keys.iter()
            .map(|&key| CodeGen::type_from_method_key(nss, key))
            .collect();
        let arg_types = match arg_types {
            Ok(t) => t,
            Err(e) => {
                runtime::set_runtime_error(format!("method dispatch: {e}"));
                return std::ptr::null();
            }
        };

        let Some(entry) = nss.method_entry(mid) else {
            runtime::set_runtime_error(format!("method dispatch: unknown method '{method_name}'"));
            return std::ptr::null();
        };
        let impl_fid = match entry.resolve(&arg_types) {
            Resolution::One(mi) => match &mi.body {
                MethodBody::Function(fid) => *fid,
                // An Intrinsic row's compilable form is the cached arity-N
                // primop wrapper (SP1 c2) — specializing it for the concrete
                // arg types collapses the wrapper to the operator's own
                // codegen. NOT the method's fallback stub: that body is a
                // MethodCall, and dispatching to it would recurse forever.
                MethodBody::Intrinsic(op) => {
                    crate::ir::ir_builder::intrinsic_wrapper(cs, op, arg_types.len())
                }
            },
            // Top-type impl (`extend-type Any …`): a miss with a registered
            // fallback compiles the fallback for THESE arg types — the
            // seq-walk's Map clone is a Map-typed clone. Unresolved counts
            // as a miss HERE (unlike the static sites): runtime keys are as
            // concrete as they will ever get — a lambda arg keys as Any
            // permanently, so no more information is coming.
            Resolution::NoMethod | Resolution::Unresolved if entry.fallback.is_some() =>
                entry.fallback.unwrap(),
            // Phase O: the seeded rows of an adopted operator are narrower
            // than the operator itself — nothing matches `(+ 1 2.5)`, and
            // answering "no method '+' for (Int, Float)" would be a lie. The
            // wrapper collapses to the operator's own codegen, mixed-numeric
            // coercion and all. Only the WIDENED reading rescues a miss here:
            // runtime keys are concrete, so a miss the coercion cannot reach
            // is a genuine "no method" and must be reported as one rather than
            // compiled into a PrimOp that dies on the operand's tag.
            _ => match entry.intrinsic_fallback(&arg_types) {
                Some(op) => crate::ir::ir_builder::intrinsic_wrapper(cs, &op, arg_types.len()),
                None => {
                    runtime::set_runtime_error(format!(
                        "no method '{}' for ({})",
                        method_name,
                        arg_types.iter().map(|t| nss.display_type(t)).collect::<Vec<_>>().join(", ")));
                    return std::ptr::null();
                }
            },
        };

        match self.specialize_for_types(jit, cs, nss, impl_fid, arg_types) {
            Ok(addr) => addr as *const u8,
            Err(e) => {
                runtime::set_runtime_error(format!(
                    "method dispatch: failed to compile impl of '{method_name}': {e}"));
                std::ptr::null()
            }
        }
    }

    /// Runtime specialization: compile a new version of a function for specific arg types.
    /// Called from the JitCompilerHandle callback during JIT execution.
    /// Returns the function pointer for the new specialization, or null on failure.
    fn runtime_specialize(&mut self, jit: &mut LLJit, cs: &mut CompilationState, nss: &Namespaces, function_id: u32, arg_tags: &[u8]) -> *const u8 {
        match self.runtime_specialize_inner(jit, cs, nss, function_id, arg_tags) {
            Ok(addr) => addr as *const u8,
            Err(e) => {
                // Null tells the caller to fall back to the all-Any function-table
                // entry; the error itself would otherwise vanish, so surface it.
                eprintln!("runtime_specialize failed for function_id={}: {}", function_id, e);
                std::ptr::null()
            },
        }
    }

    /// Set up the compiler handle for runtime specialization.
    /// Must be called before JIT execution and cleared after.
    /// Install this CodeGen as the active compiler handle, returning the
    /// PREVIOUS handle state so it can be restored. A `require` triggers nested
    /// compilation of the required namespace (eval_source → eval_to_sexpr),
    /// which sets up its own handle; on exit it must RESTORE the outer handle,
    /// not null it — otherwise a second `require` in the same compiled form
    /// (e.g. multi-spec `(:require [a] [b])`) sees a cleared context.
    #[must_use = "the guard restores the previous handle on drop — binding it to _ restores immediately"]
    fn setup_compiler_handle(&mut self, tantalisp_ptr: *mut std::ffi::c_void) -> CompilerHandleScope {
        unsafe {
            let scope = CompilerHandleScope {
                handle: self.compiler_handle,
                saved_specialize_fn: (*self.compiler_handle).specialize_fn,
                saved_resolve_method_fn: (*self.compiler_handle).resolve_method_fn,
                saved_tantalisp_ptr: (*self.compiler_handle).tantalisp_ptr,
                saved_active_tantalisp: runtime::set_active_tantalisp(tantalisp_ptr),
            };
            (*self.compiler_handle).specialize_fn = Some(specialize_trampoline);
            (*self.compiler_handle).resolve_method_fn = Some(method_resolve_trampoline);
            (*self.compiler_handle).tantalisp_ptr = tantalisp_ptr;
            scope
        }
    }

    pub fn new(ctx: &'ctx Context, debug_mode: bool) -> Self {
        let module = ctx.create_module("batch_0");
        let builder = ctx.create_builder();

        // TargetMachine for the middle-end pass pipeline (run_passes needs one).
        // Failure here means the JIT couldn't work at all, so expect() is fine.
        Target::initialize_native(&InitializationConfig::default())
            .expect("failed to initialize native LLVM target");
        let triple = TargetMachine::get_default_triple();
        let target_machine = Target::from_triple(&triple)
            .expect("failed to resolve native target triple")
            .create_target_machine(
                &triple,
                &TargetMachine::get_host_cpu_name().to_string(),
                &TargetMachine::get_host_cpu_features().to_string(),
                inkwell::OptimizationLevel::Aggressive,
                RelocMode::Default,
                CodeModel::JITDefault,
            )
            .expect("failed to create native target machine");

        // Ptr type
        let ptr_type = ctx.ptr_type(AddressSpace::default());

        let lisp_val_type = ctx.opaque_struct_type("LispValLayout");
        lisp_val_type.set_body(
            &[
                ctx.i8_type().into(),  // tag
                ctx.i64_type().into(), // union { i32, bool, ptr(String), ptr(List)}
                ctx.i32_type().into(), // reference count
            ],
            false,
        );

        let cons_cell_type = ctx.opaque_struct_type("ConsCellLayout");
        cons_cell_type.set_body(&[ptr_type.into(), ptr_type.into()], false);

        let closure_val_type = ctx.opaque_struct_type("ClosureLayout");
        closure_val_type.set_body(&[
            ctx.i32_type().into(), // FunctionId
            ctx.i32_type().into(), // captured_count
            ptr_type.array_type(0).into() // captures - flat list of captured *LispVals, will allocated here
        ], false);

        let record_val_type = ctx.opaque_struct_type("RecordLayout");
        record_val_type.set_body(&[
            ctx.i32_type().into(), // type_id
            ctx.i32_type().into(), // field_count
            ptr_type.array_type(0).into() // fields — flat array of boxed *LispVals
        ], false);

        // ArrayLayout { elem_tag: u8, _pad: [u8;7], len: u64, data: *mut u8 }
        // — offsets 0 / 8 / 16, matching the repr(C) struct in runtime.rs.
        let array_val_type = ctx.opaque_struct_type("ArrayLayout");
        array_val_type.set_body(&[
            ctx.i8_type().into(),                    // elem_tag
            ctx.i8_type().array_type(7).into(),      // padding
            ctx.i64_type().into(),                   // len
            ptr_type.into(),                         // data
        ], false);

        let rt = RuntimeFns::declare(ctx, &module, ptr_type);

        Self {
            ctx,
            module,
            batch_counter: 0,
            builder,
            ptr_type,
            lisp_val_type,
            cons_cell_type,
            closure_val_type,
            record_val_type,
            array_val_type,
            rt,
            target_machine,
            current_function: None,
            current_block_id: None,
            runtime_env: Box::into_raw(Box::new(Vec::new())),
            function_table: Box::into_raw(Box::new(Vec::new())),
            dispatch_cache: Box::into_raw(Box::new(DispatchCache::new())),
            compiler_handle: Box::into_raw(Box::new(JitCompilerHandle {
                specialize_fn: None,
                resolve_method_fn: None,
                tantalisp_ptr: std::ptr::null_mut(),
            })),
            method_dispatch_cache: Box::into_raw(Box::new(runtime::MethodDispatchCache::new())),
            debug: debug_mode,
            ssa_values: HashMap::new(),
            basic_blocks: HashMap::new(),
            functions: HashMap::new(),
            emitted_functions: HashSet::new(),
            function_interner: FunctionSpecializationInterner::new(),
            pending_phis: Vec::new()
        }
    }

    /// Middle-end IR pass pipeline, run per batch module before the JIT
    /// handoff. Without this NOTHING optimizes our IR — the backend's codegen
    /// opt level (Aggressive, set in LLJit::new's TargetMachine) is
    /// backend-only. Order matters: simplifycfg first, because our
    /// if-emission always merges through a phi block, so calls are never in
    /// literal tail position until the CFG is normalized; tailcallelim then
    /// turns direct recursive tail calls (the div2/sum shape) into loops —
    /// dropping it silently reintroduces the div2 stack overflow.
    /// TANTALISP_LLVM_PASSES overrides the pipeline (new-PM syntax, e.g.
    /// "default<O1>") for benchmarking pass configurations without a rebuild.
    /// The default is the measured sweet spot; see
    /// proposals/benchmark-driven-optimization.md.
    fn llvm_opto_passes() -> String {
        match std::env::var("TANTALISP_LLVM_PASSES") {
            Ok(p) if !p.trim().is_empty() => p,
            _ => "function(simplifycfg,instcombine,tailcallelim)".to_string(),
        }
    }

    /// The runtime ABI as data: every (LLVM symbol name, Rust fn address) pair
    /// JIT'd code may reference. Single source of truth — consumed by the
    /// per-engine add_global_mapping replay today, and by
    /// `LLJit::define_absolute_symbols` (one batch, once per session) at the
    /// ORC flip. Names must match the `module.add_function` declarations in
    /// `CodeGen::new`; a name/declaration mismatch surfaces as a loud
    /// "Symbols not found" at first materialization of a referencing module.
    pub(crate) fn runtime_symbol_table() -> Vec<(&'static str, usize)> {
        macro_rules! sym {
            ($f:ident) => { (stringify!($f), $f as *const () as usize) };
            ($name:ident, $f:path) => { (stringify!($name), $f as *const () as usize) };
        }
        vec![
            sym!(runtime_get_var),
            sym!(runtime_set_var),
            sym!(lisp_val_incref),
            sym!(lisp_val_decref),
            sym!(alloc_lisp_val),
            sym!(alloc_cons_cell),
            sym!(alloc_string),
            sym!(alloc_closure),
            sym!(lisp_val_print_refcount),
            sym!(runtime_lookup_fn),
            sym!(runtime_register_fn),
            sym!(runtime_specialize_and_call),
            sym!(value_not_a_function_error_handler),
            sym!(type_assert_error_handler),
            sym!(runtime_record_new, runtime::runtime_record_new),
            sym!(runtime_record_get_dyn, runtime::runtime_record_get_dyn),
            sym!(record_type_error_handler, runtime::record_type_error_handler),
            sym!(runtime_record_type_id, runtime::runtime_record_type_id),
            sym!(match_no_variant_error_handler, runtime::match_no_variant_error_handler),
            sym!(runtime_array_new, runtime::runtime_array_new),
            sym!(runtime_array_from_values, runtime::runtime_array_from_values),
            sym!(runtime_array_get, runtime::runtime_array_get),
            sym!(runtime_array_set, runtime::runtime_array_set),
            sym!(runtime_array_len, runtime::runtime_array_len),
            sym!(array_bounds_error_handler, runtime::array_bounds_error_handler),
            sym!(runtime_method_dispatch, runtime::runtime_method_dispatch),
            sym!(runtime_println),
            sym!(runtime_nano_time),
            sym!(runtime_equals),
            sym!(runtime_require),
            sym!(runtime_list_concat),
            sym!(runtime_str),
            sym!(runtime_vector_new),
            sym!(runtime_vector_get),
            sym!(runtime_vector_set),
            sym!(runtime_vector_len),
            sym!(runtime_vector_push),
            sym!(runtime_map_new),
            sym!(runtime_map_get),
            sym!(runtime_map_assoc),
            sym!(runtime_map_dissoc),
            sym!(runtime_map_contains),
            sym!(runtime_map_len),
            sym!(runtime_map_keys),
            sym!(runtime_map_vals),
            sym!(runtime_map_merge),
            sym!(runtime_set_new),
            sym!(runtime_set_contains),
            sym!(runtime_set_add),
            sym!(runtime_set_remove),
            sym!(runtime_set_union),
            sym!(runtime_set_intersection),
            sym!(runtime_set_difference),
            sym!(runtime_set_len),
            sym!(runtime_poly_count),
            sym!(runtime_poly_first),
            sym!(runtime_poly_rest),
            sym!(runtime_poly_seq),
            sym!(runtime_poly_get),
            sym!(runtime_poly_nth),
            sym!(runtime_char_at, runtime::runtime_char_at),
            sym!(runtime_char_int, runtime::runtime_char_int),
            sym!(runtime_type_keyword),
            sym!(runtime_empty_list, runtime::runtime_empty_list),
            sym!(runtime_poly_nth_default),
            sym!(runtime_poly_get_default),
            sym!(runtime_char_at_default, runtime::runtime_char_at_default),
            sym!(runtime_satisfies, runtime::runtime_satisfies),
            sym!(runtime_poly_conj),
            sym!(runtime_poly_assoc),
            sym!(runtime_poly_contains),
            sym!(runtime_poly_empty_q),
        ]
    }

    fn emit_ns(&mut self, jit: &mut LLJit, ns: &mut CompilationState) -> Result<String> {
        // Incremental compilation: only compile functions not already emitted
        let new_functions: Vec<FunctionId> = ns.functions.keys()
            .filter(|fid| !self.emitted_functions.contains(fid))
            .cloned()
            .collect();

        if self.debug {
            eprintln!("Pass 1: Registering {} new functions ({} total in namespace)",
                new_functions.len(), ns.functions.len());
        }

        // Register variadic ORIGINALS in the runtime vararg table so
        // runtime_specialize_and_call packs rest args for indirect calls
        // (the fid a closure carries is always the original's). Idempotent —
        // originals stay un-emitted, so they reappear in new_functions on
        // every line.
        for fid in &new_functions {
            let f = &ns.functions[fid];
            if f.variadic && !ns.clone_origins.contains_key(fid) {
                unsafe {
                    (*self.dispatch_cache).register_vararg(
                        fid.0, f.params.len().saturating_sub(1) as u32);
                }
            }
        }

        // Declare-then-emit through the guarded batch emitter (originals are
        // skipped — they're IR templates only).
        let batch: Vec<FunctionId> = new_functions.iter()
            .filter(|fid| {
                let f = &ns.functions[fid];
                f.is_entry_point() || ns.clone_origins.contains_key(fid)
            })
            .cloned()
            .collect();
        self.emit_function_batch(jit, ns, &batch)?;

        let entry_fn = ns
            .get_entry_fn()
            .ok_or(anyhow!("Ns without entry_fn set"))?;

        let entry_fn_name = entry_fn.name.clone();

        Ok(entry_fn_name)
    }

    /// Declare + emit a batch of functions with a poisoned-module guard,
    /// shared by both compilation paths. Two layers:
    ///
    /// 1. An `Err` from declare/emit deletes every batch function from the
    ///    LLVM module before propagating — a half-built body (unterminated
    ///    block) makes the whole module invalid, and inkwell's `Module::clone`
    ///    PANICS non-unwinding (process abort) on an invalid module. The
    ///    boyer/Nil crash (2026-08-07) rode exactly that: `runtime_specialize`
    ///    errored gracefully, but the next engine creation aborted.
    /// 2. After emission each batch function runs LLVM verification, so
    ///    invalid-but-successfully-emitted IR (the bug-#16 phi-mismatch
    ///    class, where no step ever returned `Err`) becomes a recoverable
    ///    error at its source instead of a later abort.
    ///
    /// Deleting the WHOLE batch on failure is sound: nothing emitted before
    /// this batch can reference a batch function (older bodies were emitted
    /// when these didn't exist), and intra-batch references die together.
    fn emit_function_batch(&mut self, jit: &mut LLJit, cs: &mut CompilationState, batch: &[FunctionId]) -> Result<()> {
        self.begin_batch_module();

        let result = (|| -> Result<()> {
            for fid in batch {
                self.declare_function(cs, *fid)?;
            }
            for fid in batch {
                let f = &cs.functions[fid];
                self.emit_fn_body(f, cs)?;
            }
            for fid in batch {
                let f = &cs.functions[fid];
                if let Some(llvm_f) = self.module.get_function(&f.name) {
                    if !llvm_f.verify(false) {
                        bail!("emitted IR for '{}' failed LLVM verification — a compiler bug; \
the function batch was discarded and the session continues", f.name);
                    }
                }
            }
            Ok(())
        })().and_then(|()| {
            // Batch is valid: optimize, then hand it to the JITDylib.
            // add_module CONSUMES the batch module — every FunctionValue
            // pointing into it dangles, which is why begin_batch_module
            // clears self.functions each batch. Cross-batch calls were
            // emitted against declarations; the dylib joins them to
            // definitions by name at materialization.
            let batch_module = std::mem::replace(&mut self.module, self.ctx.create_module("batch_done"));
            if self.debug {
                println!("-------- LLVM IR (batch) ---------");
                batch_module.print_to_stderr();
                println!("----------------------------------");
            }
            let opto_pipeline = Self::llvm_opto_passes();
            batch_module.run_passes(&opto_pipeline, &self.target_machine, PassBuilderOptions::create())?;
            jit.add_module(batch_module)?;
            Ok(())
        });

        if let Err(e) = result {
            // Containment is wholesale now: drop the batch module (whichever of
            // batch/placeholder self.module currently holds). The session module
            // was never touched, so no per-function LLVM deletion is needed.
            self.module = self.ctx.create_module("batch_discarded");
            for fid in batch {
                if let Some(f) = cs.functions.get(fid) {
                    let param_types: Vec<Type> = f.params.iter().map(|p| p.ty().clone()).collect();
                    let key = self.function_key(*fid, &param_types);
                    self.functions.remove(&key);
                }
                self.emitted_functions.remove(fid);
                // The failed clones are junk at the IR level too: left in
                // cs.functions unemitted, emit_ns would retry — and re-fail —
                // them on EVERY subsequent line (a sticky session-wide error).
                // Evict them and their spec-cache entries, so only an explicit
                // re-request re-attempts (and re-reports) the failure.
                cs.functions.remove(fid);
                cs.specialization_cache.retain(|_, cid| cid != fid);
                cs.clone_origins.remove(fid);
            }
            return Err(e);
        }
        Ok(())
    }

    /// Start a fresh per-batch emission module. Runtime declarations are
    /// re-made against it and the callee FunctionValue cache is cleared —
    /// values cached from previous batches died when their module was consumed
    /// by `jit.add_module`.
    fn begin_batch_module(&mut self) {
        self.batch_counter += 1;
        let m = self.ctx.create_module(&format!("batch_{}", self.batch_counter));
        // Stamp the real triple + datalayout BEFORE any passes run. Without a
        // datalayout, any pass that computes type layouts (instcombine's
        // GEP→byte-offset canonicalization, notably) uses default struct
        // rules — LispValLayout's i64 data field lands at offset 4 instead of
        // the ABI-correct 8, disagreeing with the #[repr(C)] structs in
        // runtime.rs → miscompile/segfault (bug #13). MCJIT used to stamp
        // this implicitly at engine creation — too late for the pass
        // pipeline, and gone entirely since the ORC flip; this is now the
        // ONLY place the invariant is enforced.
        m.set_triple(&self.target_machine.get_triple());
        m.set_data_layout(&self.target_machine.get_target_data().get_data_layout());
        self.rt = RuntimeFns::declare(self.ctx, &m, self.ptr_type);
        self.module = m;
        self.functions.clear();
        self.current_function = None;
    }

    /// Declare a function's LLVM signature from its IR params/return and
    /// register it for lookup. Shared by both compilation paths (`emit_ns`
    /// pass 1 and `runtime_specialize_inner`) so their ABI logic can't drift.
    fn declare_function(&mut self, ns: &CompilationState, fid: FunctionId) -> Result<()> {
        let f = ns.functions.get(&fid)
            .ok_or(anyhow!("declare_function: FunctionId {fid} not found"))?;
        let has_captures = f.blocks.iter()
            .flat_map(|bb| bb.instructions.iter())
            .any(|i| matches!(i, Instruction::LoadCapture { .. }));
        let param_types: Vec<Type> = f.params.iter().map(|p| p.ty().clone()).collect();
        let param_reps: Vec<TypeRep> = f.params.iter().map(|p| p.ty.clone()).collect();
        // Functions with captures need env as first LLVM param for LoadCapture.
        // Clones of closure targets also need it for uniform indirect call ABI.
        let is_closure_target_clone = ns.clone_origins.get(&fid)
            .map(|orig| ns.closure_targets.contains(orig))
            .unwrap_or(false);
        let needs_env = has_captures || is_closure_target_clone;
        let llvm_param_types = if needs_env {
            let mut with_env = vec![TypeRep::boxed(Type::Any)]; // env ptr
            with_env.extend(param_reps.iter().cloned());
            with_env
        } else {
            param_reps
        };
        if self.debug {
            eprintln!("  Registering: f.id={:?}, f.name={}, params={:?}, llvm_params={:?}", f.id, f.name, param_types, llvm_param_types);
        }
        let fn_type = self.compute_fn_signature(&llvm_param_types, &f.return_type)?;
        let fn_val = self.module.add_function(&f.name, fn_type, None);
        self.add_function(fid, &param_types, fn_val);
        Ok(())
    }

    fn emit_fn_body(&mut self, f: &Function, ns: &CompilationState) -> Result<()> {
        // Function already declared and registered in pass 1, just get it
        let arg_types: Vec<Type> = f.params.iter().map(|p| p.ty().clone()).collect();
        let fn_val = self.lookup_function(ns, f.id, &arg_types)?;

        self.current_function = Some(fn_val);

        // Functions with captures or closure targets have env as first LLVM param (see Pass 1).
        // IR params start at LLVM param offset 1.
        let has_captures = f.blocks.iter()
            .flat_map(|bb| bb.instructions.iter())
            .any(|i| matches!(i, Instruction::LoadCapture { .. }));
        let is_closure_target_clone = ns.clone_origins.get(&f.id)
            .map(|orig| ns.closure_targets.contains(orig))
            .unwrap_or(false);
        let param_offset: u32 = if has_captures || is_closure_target_clone { 1 } else { 0 };

        // Register function parameters in SSA map
        for (i, param) in f.params.iter().enumerate() {
            let llvm_param = fn_val.get_nth_param(i as u32 + param_offset)
                .ok_or(anyhow!("Parameter {} not found in LLVM function", i))?;
            self.bind_ssa(param, llvm_param);
        }
        
        self.pending_phis.clear();
        // First pass, pre-register all basic blocks so they're available for block_id lookup, like for brach and Phi nodes
        for bb in &f.blocks {
            let llvm_bb = self.ctx.append_basic_block(fn_val, &bb.id.to_string());
            self.basic_blocks.insert(bb.id, llvm_bb);  // Register block for phi node lookups
        }

        for bb in &f.blocks {
            self.emit_basic_block(&f, bb, ns)?;
        }
        self.complete_pending_phis()?;

        if !fn_val.verify(true) {
            bail!("Function verification failed: {}", f.name);
        }

        Ok(())
    }

    fn compute_fn_signature(&self, params: &[TypeRep], return_type: &Type) -> Result<FunctionType<'ctx>> {
        let param_types: Result<Vec<_>> = params
            .iter()
            .map(|tr| self.metadata_type(tr))
            .collect();
        let param_types = param_types?;

        // Return rep is the type's canonical rep for now (a rep field on
        // Function returns arrives with the M2 boxed-return clone shape).
        Ok(match (Rep::canonical(return_type), return_type) {
            // Char joins Int on i64: `metadata_type`/`type_to_basic_type`
            // have always said so; this table missed it only because no
            // function could RETURN a native Char until `char-at` shed its
            // `(? Char)` (§3.1) and `(first "s")` became `Char`.
            (Rep::Native, Type::Int | Type::Char) => self.ctx.i64_type().fn_type(&param_types, false),
            (Rep::Native, Type::Float) => self.ctx.f64_type().fn_type(&param_types, false),
            (Rep::Native, Type::Bool) => self.ctx.bool_type().fn_type(&param_types, false),
            (_, Type::Bottom) | (Rep::Native, _) =>
                bail!("Cannot compute_fn_signature returning abstract {return_type} type"),
            (Rep::Boxed, _) => self.ptr_type.fn_type(&param_types, false),
        })
    }

    fn emit_basic_block(&mut self, f: &Function, bb: &instructions::BasicBlock, ns: &CompilationState) -> Result<()> {
        self.current_block_id = Some(bb.id);
        let llvm_bb = self.lookup_block_id(&bb.id)?;
        self.builder.position_at_end(*llvm_bb);

        for i in &bb.instructions {
            self.emit_instruction(bb, i, ns)?;
        }

        // A trapping instruction (checked tag/type_id/bounds: RecordGet,
        // ArrayGet/Set/Len) splits the block — the terminator below is then
        // emitted in the LAST split (e.g. bounds_ok), not the block
        // registered at pre-pass. Re-register so the deferred phi resolution
        // (complete_pending_phis, which runs after ALL blocks) cites the
        // ACTUAL predecessor of the merge block; the stale mapping made LLVM
        // reject any trapping instruction inside an if branch ("PHINode
        // entry != predecessor" — latent since Phase R for records, loud the
        // moment array loops existed). Safe for BRANCH targets (which need
        // the ENTRY block) because this IR has no back-edges: blocks emit in
        // RPO and every branch targets a later block, so targets are always
        // resolved before their block is re-registered here.
        if let Some(cur) = self.builder.get_insert_block() {
            if *self.lookup_block_id(&bb.id)? != cur {
                self.basic_blocks.insert(bb.id, cur);
            }
        }

        self.emit_terminator(bb, f.is_entry_point())?;
        Ok(())
    }
      
    fn emit_instruction(&mut self, bb: &instructions::BasicBlock, i: &instructions::Instruction, ns: &CompilationState) -> Result<()> {
        match i {
            Instruction::Const { dest, value } => {
                        let val = self.emit_constant(value)?;
                        self.bind_ssa(dest, val);
                        Ok(())
                    },
            Instruction::PrimOp { dest, op, args } => { 
                        let val = self.emit_prim_op(op, args, dest)?;
                        self.bind_ssa(dest, val);
                        Ok(())
                    },
            Instruction::LoadGlobal { dest, sym_id, expected_type } => self.emit_load_global(dest, sym_id, expected_type),
            Instruction::LoadCapture { dest, index } => self.emit_load_capture(dest, *index),
            Instruction::StoreGlobal { dest, sym_id, val_id, expected_type } => self.emit_store_global(dest, sym_id, val_id, expected_type),
    
            Instruction::DirectCall { dest, func, args } => self.emit_direct_call(ns, dest, *func, args),
            Instruction::Call { dest, func, args, .. } => self.emit_call(bb.id, ns, dest, func, args),
            Instruction::MakeClosure { dest, func, captures } => self.emit_lambda(ns, dest, *func, captures),
            Instruction::MakeVector { dest, elements } => {
                // Allocate a stack array of element pointers, call runtime_vector_new
                let count = elements.len();
                let count_val = self.ctx.i64_type().const_int(count as u64, false);
                let arr_alloca = if count == 0 {
                    // Empty vector: pass null pointer, count=0
                    self.ptr_type.const_null()
                } else {
                    let arr_type = self.ptr_type.array_type(count as u32);
                    let alloca = self.builder.build_alloca(arr_type, "vec_elems")?;
                    for (i, elem_ssa) in elements.iter().enumerate() {
                        let (TypeRep { ty: elem_ty, rep: elem_rep }, elem_val) = self.lookup_ssa_id_with_type(elem_ssa)?;
                        let (elem_ty, elem_rep, elem_val) = (elem_ty.clone(), *elem_rep, *elem_val);
                        let elem_ptr = self.box_value_by_type(&elem_ty, elem_rep, elem_val)?;
                        let gep = unsafe {
                            self.builder.build_gep(arr_type, alloca, &[
                                self.ctx.i64_type().const_zero(),
                                self.ctx.i64_type().const_int(i as u64, false),
                            ], &format!("vec_elem_{}", i))?
                        };
                        self.builder.build_store(gep, elem_ptr)?;
                    }
                    alloca
                };
                let result = self.builder.build_call(
                    self.rt.runtime_vector_new_fn, &[arr_alloca.into(), count_val.into()], "vec_new"
                )?.try_as_basic_value().basic().ok_or(anyhow!("runtime_vector_new returned void"))?;
                self.bind_ssa(dest, result);
                Ok(())
            },
            Instruction::MakeMap { dest, elements } => {
                // elements is [k1, v1, k2, v2, ...]
                let count = elements.len() / 2;
                let count_val = self.ctx.i64_type().const_int(count as u64, false);
                let keys_arr_type = self.ptr_type.array_type(count as u32);
                let vals_arr_type = self.ptr_type.array_type(count as u32);
                let keys_alloca = self.builder.build_alloca(keys_arr_type, "map_keys")?;
                let vals_alloca = self.builder.build_alloca(vals_arr_type, "map_vals")?;
                for i in 0..count {
                    // Representation-driven boxing (the MakeVector recipe) —
                    // the old is-pointer-else-box_int fallback minted an Int
                    // box from ANY native value (a native \a key became 97).
                    let (TypeRep { ty: k_ty, rep: k_rep }, k_val) = self.lookup_ssa_id_with_type(&elements[i * 2])?;
                    let (k_ty, k_rep, k_val) = (k_ty.clone(), *k_rep, *k_val);
                    let k_ptr = self.box_value_by_type(&k_ty, k_rep, k_val)?;
                    let (TypeRep { ty: v_ty, rep: v_rep }, v_val) = self.lookup_ssa_id_with_type(&elements[i * 2 + 1])?;
                    let (v_ty, v_rep, v_val) = (v_ty.clone(), *v_rep, *v_val);
                    let v_ptr = self.box_value_by_type(&v_ty, v_rep, v_val)?;
                    let k_gep = unsafe { self.builder.build_gep(keys_arr_type, keys_alloca, &[self.ctx.i64_type().const_zero(), self.ctx.i64_type().const_int(i as u64, false)], &format!("mk_{}", i))? };
                    let v_gep = unsafe { self.builder.build_gep(vals_arr_type, vals_alloca, &[self.ctx.i64_type().const_zero(), self.ctx.i64_type().const_int(i as u64, false)], &format!("mv_{}", i))? };
                    self.builder.build_store(k_gep, k_ptr)?;
                    self.builder.build_store(v_gep, v_ptr)?;
                }
                let result = self.builder.build_call(self.rt.runtime_map_new_fn, &[keys_alloca.into(), vals_alloca.into(), count_val.into()], "map_new")?
                    .try_as_basic_value().basic().ok_or(anyhow!("runtime_map_new returned void"))?;
                self.bind_ssa(dest, result);
                Ok(())
            },
            Instruction::MakeSet { dest, elements } => {
                let count = elements.len();
                let count_val = self.ctx.i64_type().const_int(count as u64, false);
                let arr_type = self.ptr_type.array_type(count as u32);
                let arr_alloca = self.builder.build_alloca(arr_type, "set_elems")?;
                for (i, elem_ssa) in elements.iter().enumerate() {
                    let (TypeRep { ty: elem_ty, rep: elem_rep }, elem_val) = self.lookup_ssa_id_with_type(elem_ssa)?;
                    let (elem_ty, elem_rep, elem_val) = (elem_ty.clone(), *elem_rep, *elem_val);
                    let elem_ptr = self.box_value_by_type(&elem_ty, elem_rep, elem_val)?;
                    let gep = unsafe { self.builder.build_gep(arr_type, arr_alloca, &[self.ctx.i64_type().const_zero(), self.ctx.i64_type().const_int(i as u64, false)], &format!("se_{}", i))? };
                    self.builder.build_store(gep, elem_ptr)?;
                }
                let result = self.builder.build_call(self.rt.runtime_set_new_fn, &[arr_alloca.into(), count_val.into()], "set_new")?
                    .try_as_basic_value().basic().ok_or(anyhow!("runtime_set_new returned void"))?;
                self.bind_ssa(dest, result);
                Ok(())
            },
            Instruction::MakeList { dest, elements } => {
                let list_val = self.emit_prim_op(&Operator::ListNew, &elements, dest)?;
                self.bind_ssa(dest, list_val);
                Ok(())
            },
            Instruction::Retain { value } => self.emit_retain(value),
            Instruction::Release { value } => self.emit_release(value),
            Instruction::Phi { dest, incoming } => self.emit_phi(dest, incoming),
            Instruction::Box { dest, value } => self.emit_box(dest, value),
            Instruction::Unbox { dest, value, expected_type } => self.emit_unbox(dest, value, expected_type),
            Instruction::TypeAssert { .. } =>
                unreachable!("TypeAssert must be lowered to Box/Unbox/elide by TypeApplicator::lower_type_asserts before codegen"),
            Instruction::Narrow { .. } =>
                unreachable!("Narrow must be lowered to Box/Unbox/elide by TypeApplicator::lower_type_asserts before codegen"),
            Instruction::Coerce { dest, value, from, to } => {
                match (from, to) {
                    (Type::Int, Type::Float) => {
                        self.emit_int_to_float(dest, value)
                    }
                    (from, to) => bail!("Instruction::Coerce {from} -> {to} reached codegen with no valid emit path.")
                }
            },
            // A MethodCall that reached codegen is the dynamic-dispatch
            // boundary (§9.3): static resolution rewrote the rest. Box the
            // args into an array, call runtime_method_dispatch, and coerce
            // the boxed result to the dest's rep (the standard runtime-helper
            // boundary contract).
            Instruction::MethodCall { dest, method, args } => {
                let arg_count = args.len();
                let args_array = self.builder.build_array_alloca(
                    self.ptr_type,
                    self.ctx.i32_type().const_int(arg_count as u64, false),
                    "method_args_array")?;
                for (i, a) in args.iter().enumerate() {
                    let (TypeRep { ty, rep }, val) = self.lookup_ssa_id_with_type(a)?;
                    let (ty, rep, val) = (ty.clone(), *rep, *val);
                    let boxed = self.box_value_by_type(&ty, rep, val)?;
                    let slot = unsafe {
                        self.builder.build_gep(self.ptr_type, args_array, &[
                            self.ctx.i32_type().const_int(i as u64, false)
                        ], &format!("method_arg_{}", i))?
                    };
                    self.builder.build_store(slot, boxed)?;
                }

                let cache_ptr = self.method_dispatch_cache_as_ptr()?;
                let handle_ptr = self.compiler_handle_as_ptr()?;
                let result = self.builder.build_call(
                    self.rt.runtime_method_dispatch_fn,
                    &[
                        cache_ptr.into(),
                        handle_ptr.into(),
                        self.ctx.i32_type().const_int(method.0 as u64, false).into(),
                        args_array.into(),
                        self.ctx.i32_type().const_int(arg_count as u64, false).into(),
                    ],
                    "method_dispatch",
                )?.try_as_basic_value().basic()
                    .ok_or(anyhow!("runtime_method_dispatch returned void"))?;

                // Boxed ptr out of the runtime; unbox if the dest is native.
                let bound: BasicValueEnum = if dest.rep() == Rep::Native {
                    let ptr = result.into_pointer_value();
                    match &dest.ty.ty {
                        Type::Int => self.unbox_int(ptr)?.into(),
                        Type::Float => self.unbox_float(ptr)?.into(),
                        Type::Char => self.unbox_char(ptr)?.into(),
                        Type::Bool => self.unbox_bool(ptr)?.into(),
                        other => bail!("MethodCall dest {other} has no native form"),
                    }
                } else {
                    result
                };
                self.bind_ssa(dest, bound);
                Ok(())
            },
            Instruction::MakeRecord { dest, type_id, args } => {
                // The MakeVector arg-array recipe: alloca an array of boxed
                // pointers, hand it to the runtime constructor. Args are
                // borrowed — runtime_record_new acquires its own field refs.
                let count = args.len();
                let tid_val = self.ctx.i32_type().const_int(type_id.0 as u64, false);
                let count_val = self.ctx.i32_type().const_int(count as u64, false);
                let arr_alloca = if count == 0 {
                    self.ptr_type.const_null()
                } else {
                    let arr_type = self.ptr_type.array_type(count as u32);
                    let alloca = self.builder.build_alloca(arr_type, "record_fields")?;
                    for (i, arg_ssa) in args.iter().enumerate() {
                        let (TypeRep { ty, rep }, val) = self.lookup_ssa_id_with_type(arg_ssa)?;
                        let (ty, rep, val) = (ty.clone(), *rep, *val);
                        let field_ptr = self.box_value_by_type(&ty, rep, val)?;
                        let gep = unsafe {
                            self.builder.build_gep(arr_type, alloca, &[
                                self.ctx.i64_type().const_zero(),
                                self.ctx.i64_type().const_int(i as u64, false),
                            ], &format!("record_field_{}", i))?
                        };
                        self.builder.build_store(gep, field_ptr)?;
                    }
                    alloca
                };
                let result = self.builder.build_call(
                    self.rt.runtime_record_new_fn,
                    &[tid_val.into(), count_val.into(), arr_alloca.into()],
                    "record_new",
                )?.try_as_basic_value().basic().ok_or(anyhow!("runtime_record_new returned void"))?;
                self.bind_ssa(dest, result);
                Ok(())
            },
            Instruction::RecordGet { dest, value, type_id, field_index } =>
                self.emit_record_get(dest, value, *type_id, *field_index),
            Instruction::MakeArray { dest, elem_ty, len } =>
                self.emit_make_array(dest, elem_ty, len),
            Instruction::MakeArrayFrom { dest, elem_ty, args } =>
                self.emit_make_array_from(dest, elem_ty, args),
            Instruction::ArrayGet { dest, arr, idx } =>
                self.emit_array_get(dest, arr, idx),
            Instruction::ArraySet { arr, idx, value } =>
                self.emit_array_set(arr, idx, value),
            Instruction::ArrayLen { dest, arr } =>
                self.emit_array_len(dest, arr),
            Instruction::Satisfies { dest, protocol, value } =>
                self.emit_satisfies(dest, *protocol, value),
            Instruction::RecordTypeId { dest, value } =>
                self.emit_record_type_id(dest, value),
            Instruction::MatchFail { dest, value } =>
                self.emit_match_fail(dest, value),
            Instruction::TypeOf { .. } =>
                unreachable!("TypeOf must be lowered to a Const by TypeApplicator::lower_typeof before codegen"),
        }
    }

    /// The scrutinee's nominal id as an i64 — `match`'s test key. The runtime
    /// helper answers u32::MAX for a non-record, which equals no variant id,
    /// so every test in the chain fails and control reaches the fallthrough.
    fn emit_record_type_id(&mut self, dest: &TypedValue, value: &SsaId) -> Result<()> {
        let val = self.lookup_ssa_id(value)?;
        if !val.is_pointer_value() {
            // A statically-native scrutinee (the builder normally shortcuts
            // this case): no record can live in a native scalar register.
            let sentinel = self.ctx.i64_type().const_int(u32::MAX as u64, false);
            self.bind_ssa(dest, sentinel.as_basic_value_enum());
            return Ok(());
        }
        let id32 = self.builder.build_call(self.rt.runtime_record_type_id_fn,
            &[val.into_pointer_value().into()], "record_type_id")?
            .try_as_basic_value().basic()
            .ok_or(anyhow!("runtime_record_type_id returned void"))?
            .into_int_value();
        let id64 = self.builder.build_int_z_extend(id32, self.ctx.i64_type(), "record_type_id_i64")?;
        self.bind_ssa(dest, id64.as_basic_value_enum());
        Ok(())
    }

    /// `match`'s no-matching-variant fallthrough: the handler records the
    /// runtime error (naming the value that arrived) and returns a nil box,
    /// which becomes the arm's value — the standard graceful-error channel.
    fn emit_match_fail(&mut self, dest: &TypedValue, value: &SsaId) -> Result<()> {
        let val = self.lookup_ssa_id(value)?;
        let arg = if val.is_pointer_value() {
            val.into_pointer_value()
        } else {
            // Native scrutinee: no value worth describing; hand the handler
            // a null so it reports the generic message.
            self.ptr_type.const_null()
        };
        let nil = self.builder.build_call(self.rt.match_no_variant_error_handler_fn,
            &[arg.into()], "match_fail")?
            .try_as_basic_value().basic()
            .ok_or(anyhow!("match_no_variant_error_handler returned void"))?;
        self.bind_ssa(dest, nil);
        Ok(())
    }

    fn scalar_elem_tag(elem_ty: &Type) -> Result<u8> {
        Ok(match elem_ty {
            Type::Int => TAG_INT,
            Type::Float => TAG_FLOAT,
            Type::Char => TAG_CHAR,
            Type::Bool => TAG_BOOL,
            other => bail!("array element type must be an unboxed scalar, found {other}"),
        })
    }

    fn emit_make_array(&mut self, dest: &TypedValue, elem_ty: &Type, len: &SsaId) -> Result<()> {
        let tag = Self::scalar_elem_tag(elem_ty)?;
        let tag_val = self.ctx.i8_type().const_int(tag as u64, false);
        let len_val = self.get_int_operand(*len)?;
        let arr = self.builder.build_call(self.rt.runtime_array_new_fn,
            &[tag_val.into(), len_val.into()], "make_array")?
            .try_as_basic_value().basic().ok_or(anyhow!("runtime_array_new returned void"))?;
        self.bind_ssa(dest, arr);
        Ok(())
    }

    fn emit_make_array_from(&mut self, dest: &TypedValue, elem_ty: &Type, args: &[SsaId]) -> Result<()> {
        let tag = Self::scalar_elem_tag(elem_ty)?;
        let tag_val = self.ctx.i8_type().const_int(tag as u64, false);
        // Boxed arg array on the stack, the runtime_str/VectorNew recipe —
        // boxed BY REPRESENTATION (a native Float must not mint an Int box).
        let count = args.len();
        let arr_type = self.ptr_type.array_type(count.max(1) as u32);
        let arr_alloca = self.builder.build_alloca(arr_type, "array_from_args")?;
        for (i, arg_ssa) in args.iter().enumerate() {
            let boxed = self.ensure_boxed(arg_ssa)?;
            let gep = unsafe {
                self.builder.build_gep(arr_type, arr_alloca, &[
                    self.ctx.i64_type().const_zero(),
                    self.ctx.i64_type().const_int(i as u64, false),
                ], &format!("array_from_elem_{i}"))?
            };
            self.builder.build_store(gep, boxed)?;
        }
        let count_val = self.ctx.i64_type().const_int(count as u64, false);
        let arr = self.builder.build_call(self.rt.runtime_array_from_values_fn,
            &[tag_val.into(), arr_alloca.into(), count_val.into()], "array_from")?
            .try_as_basic_value().basic().ok_or(anyhow!("runtime_array_from_values returned void"))?;
        self.bind_ssa(dest, arr);
        Ok(())
    }

    /// `(satisfies? P x)` — hand the protocol's id and the boxed receiver to
    /// the runtime, which consults the `implements` registry (§9.4). Always a
    /// call, never a folded constant: see the instruction's comment.
    fn emit_satisfies(&mut self, dest: &TypedValue, protocol: IrTypeId, value: &SsaId) -> Result<()> {
        let pid = self.ctx.i32_type().const_int(protocol.0 as u64, false);
        let val = self.ensure_boxed(value)?;
        let result = self.builder.build_call(self.rt.runtime_satisfies_fn,
            &[pid.into(), val.into()], "satisfies")?
            .try_as_basic_value().basic().ok_or(anyhow!("runtime_satisfies returned void"))?;
        self.bind_ssa(dest, result);
        Ok(())
    }

    /// (payload ptr, len) of a statically-array receiver, tag-checked.
    fn array_payload_and_len(&mut self, arr_ptr: PointerValue<'ctx>) -> Result<(PointerValue<'ctx>, IntValue<'ctx>)> {
        self.lisp_val_check_tag(arr_ptr, runtime::TAG_ARRAY)?;
        let payload = self.lisp_val_data_as_ptr(arr_ptr)?;
        let len_ptr = self.builder.build_struct_gep(self.array_val_type, payload, 2, "array_len_ptr")?;
        let len = self.builder.build_load(self.ctx.i64_type(), len_ptr, "array_len")?.into_int_value();
        Ok((payload, len))
    }

    /// Split-block bounds check: idx in [0, len) or trap (record error, bail
    /// out of the current function) — the check_record_type_id contract.
    fn check_array_bounds(&mut self, idx: IntValue<'ctx>, len: IntValue<'ctx>) -> Result<()> {
        let zero = self.ctx.i64_type().const_zero();
        let ge0 = self.builder.build_int_compare(IntPredicate::SGE, idx, zero, "idx_ge_0")?;
        let lt_len = self.builder.build_int_compare(IntPredicate::SLT, idx, len, "idx_lt_len")?;
        let in_bounds = self.builder.build_and(ge0, lt_len, "idx_in_bounds")?;
        let current_fn = self.current_function
            .ok_or(anyhow!("check_array_bounds without current_function"))?;
        let ok_bb = self.ctx.append_basic_block(current_fn, "bounds_ok");
        let trap_bb = self.ctx.append_basic_block(current_fn, "bounds_trap");
        self.builder.build_conditional_branch(in_bounds, ok_bb, trap_bb)?;

        self.builder.position_at_end(trap_bb);
        self.builder.build_call(self.rt.array_bounds_error_handler_fn,
            &[idx.into(), len.into()], "bounds_fail")?;
        match current_fn.get_type().get_return_type() {
            Some(t) if t.is_pointer_type() => {
                let nil = self.box_nil()?;
                self.builder.build_return(Some(&nil))?;
            }
            Some(t) if t.is_int_type() => {
                self.builder.build_return(Some(&self.ctx.i64_type().const_zero()))?;
            }
            Some(t) if t.is_float_type() => {
                self.builder.build_return(Some(&self.ctx.f64_type().const_zero()))?;
            }
            _ => { self.builder.build_return(None)?; }
        }
        self.builder.position_at_end(ok_bb);
        Ok(())
    }

    /// Address of element `idx` in the buffer, as an i64/f64 slot pointer.
    fn array_elem_slot(&mut self, payload: PointerValue<'ctx>, idx: IntValue<'ctx>) -> Result<PointerValue<'ctx>> {
        let data_ptr_ptr = self.builder.build_struct_gep(self.array_val_type, payload, 3, "array_data_ptr")?;
        let data = self.builder.build_load(self.ptr_type, data_ptr_ptr, "array_data")?.into_pointer_value();
        Ok(unsafe {
            self.builder.build_gep(self.ctx.i64_type(), data, &[idx], "array_elem_slot")?
        })
    }

    fn emit_array_get(&mut self, dest: &TypedValue, arr: &SsaId, idx: &SsaId) -> Result<()> {
        let arr_ty = self.lookup_ssa_id_with_type(arr).ok().map(|(tr, _)| tr.ty.clone());
        if let Some(Type::Array(elem)) = arr_ty {
            // THE fast path: tag check, bounds check, GEP + native load. No
            // allocation, no boxing — dest is elem^Native.
            let arr_ptr = self.lookup_ssa_id(arr)?.into_pointer_value();
            let idx_val = self.get_int_operand(*idx)?;
            let (payload, len) = self.array_payload_and_len(arr_ptr)?;
            self.check_array_bounds(idx_val, len)?;
            let slot = self.array_elem_slot(payload, idx_val)?;
            let loaded: BasicValueEnum = match elem.as_ref() {
                Type::Float => self.builder.build_load(self.ctx.f64_type(), slot, "aget_f64")?,
                Type::Bool => {
                    let raw = self.builder.build_load(self.ctx.i64_type(), slot, "aget_raw")?.into_int_value();
                    self.builder.build_int_compare(
                        IntPredicate::NE, raw, self.ctx.i64_type().const_zero(), "aget_bool")?.into()
                }
                _ => self.builder.build_load(self.ctx.i64_type(), slot, "aget_i64")?,
            };
            self.bind_ssa(dest, loaded);
        } else {
            // Generic escape: boxed runtime call (correct, slow).
            let a = self.ensure_boxed(arr)?;
            let i = self.ensure_boxed(idx)?;
            let out = self.builder.build_call(self.rt.runtime_array_get_fn,
                &[a.into(), i.into()], "aget_generic")?
                .try_as_basic_value().basic().ok_or(anyhow!("runtime_array_get returned void"))?;
            self.bind_ssa(dest, out);
        }
        Ok(())
    }

    fn emit_array_set(&mut self, arr: &SsaId, idx: &SsaId, value: &SsaId) -> Result<()> {
        let arr_ty = self.lookup_ssa_id_with_type(arr).ok().map(|(tr, _)| tr.ty.clone());
        let val_ty = self.lookup_ssa_id_with_type(value).ok().map(|(tr, _)| tr.ty.clone()).unwrap_or(Type::Any);
        if let Some(Type::Array(elem)) = arr_ty {
            // Static store only when the value's type is statically storable
            // (elem, or the Int→Float widening); an Any-typed value falls to
            // the generic call, whose runtime tag check enforces the rule.
            let storable = val_ty == *elem
                || matches!((&val_ty, elem.as_ref()), (Type::Int, Type::Float));
            if storable {
                let arr_ptr = self.lookup_ssa_id(arr)?.into_pointer_value();
                let idx_val = self.get_int_operand(*idx)?;
                let (payload, len) = self.array_payload_and_len(arr_ptr)?;
                self.check_array_bounds(idx_val, len)?;
                let slot = self.array_elem_slot(payload, idx_val)?;
                match elem.as_ref() {
                    Type::Float => {
                        let (tr, v) = self.lookup_ssa_id_with_type(value)?;
                        let (tr, v) = (tr.clone(), *v);
                        let f = if tr.rep == Rep::Native && tr.ty == Type::Int {
                            // The Int→Float widening the numeric tower allows.
                            self.builder.build_signed_int_to_float(
                                v.into_int_value(), self.ctx.f64_type(), "aset_widen")?
                        } else {
                            self.get_float_operand(*value)?
                        };
                        self.builder.build_store(slot, f)?;
                    }
                    Type::Bool => {
                        let (tr, v) = self.lookup_ssa_id_with_type(value)?;
                        let raw = if tr.rep == Rep::Native {
                            let b = v.into_int_value();
                            self.builder.build_int_z_extend(b, self.ctx.i64_type(), "aset_bool_zext")?
                        } else {
                            self.lisp_val_data(v.into_pointer_value())?
                        };
                        self.builder.build_store(slot, raw)?;
                    }
                    _ => {
                        let i = self.get_int_or_char_operand(*value)?;
                        self.builder.build_store(slot, i)?;
                    }
                }
                return Ok(());
            }
        }
        // Generic escape path — also the not-statically-array case.
        let a = self.ensure_boxed(arr)?;
        let i = self.ensure_boxed(idx)?;
        let v = self.ensure_boxed(value)?;
        let out = self.builder.build_call(self.rt.runtime_array_set_fn,
            &[a.into(), i.into(), v.into()], "aset_generic")?
            .try_as_basic_value().basic().ok_or(anyhow!("runtime_array_set returned void"))?;
        // The runtime returns the stored value +1; nothing binds it — release.
        self.builder.build_call(self.rt.release_fn, &[out.into()], "")?;
        Ok(())
    }

    /// get_int_operand, widened to accept Char (same i64 payload) — array
    /// stores of Char elements land here.
    fn get_int_or_char_operand(&mut self, op_id: SsaId) -> Result<IntValue<'ctx>> {
        let (TypeRep { ty, rep }, op_val) = self.lookup_ssa_id_with_type(&op_id)?;
        match (rep, ty) {
            (Rep::Native, Type::Int | Type::Char) => Ok(op_val.into_int_value()),
            (Rep::Boxed, _) => {
                let v = *op_val;
                self.lisp_val_data(v.into_pointer_value())
            }
            _ => bail!("cannot produce an i64 payload from {ty}{rep}"),
        }
    }

    fn emit_array_len(&mut self, dest: &TypedValue, arr: &SsaId) -> Result<()> {
        let arr_ty = self.lookup_ssa_id_with_type(arr).ok().map(|(tr, _)| tr.ty.clone());
        if let Some(Type::Array(_)) = arr_ty {
            let arr_ptr = self.lookup_ssa_id(arr)?.into_pointer_value();
            let (_, len) = self.array_payload_and_len(arr_ptr)?;
            self.bind_ssa(dest, len);
        } else {
            let a = self.ensure_boxed(arr)?;
            let len = self.builder.build_call(self.rt.runtime_array_len_fn,
                &[a.into()], "alength_generic")?
                .try_as_basic_value().basic().ok_or(anyhow!("runtime_array_len returned void"))?;
            self.bind_ssa(dest, len);
        }
        Ok(())
    }

    /// Typed field access: tag check (graceful trap), nominal type_id check
    /// (its analogue), then a raw GEP + load + incref — no dynamic lookup.
    fn emit_record_get(&mut self, dest: &TypedValue, value: &SsaId, type_id: IrTypeId, field_index: u32) -> Result<()> {
        let rec_val = self.lookup_ssa_id(value)?;
        if !rec_val.is_pointer_value() {
            // Statically dead path: a match arm inside a specialization whose
            // scrutinee monomorphized to a native scalar. The arm is only
            // reachable through a nominal-id test that cannot pass (a native
            // value reads the never-matching sentinel), but its block still
            // gets emitted — bind a null so the function verifies.
            self.bind_ssa(dest, self.ptr_type.const_null().as_basic_value_enum());
            return Ok(());
        }
        let rec_ptr = rec_val.into_pointer_value();
        self.lisp_val_check_tag(rec_ptr, TAG_RECORD)?;
        let payload = self.lisp_val_data_as_ptr(rec_ptr)?;
        self.check_record_type_id(payload, type_id)?;

        let fields_base = self.builder.build_struct_gep(
            self.record_val_type, payload,
            runtime::RECORD_FIELDS_FIELD_INDEX, "record_fields_base")?;
        let slot = unsafe {
            self.builder.build_gep(
                self.ptr_type, fields_base,
                &[self.ctx.i32_type().const_int(field_index as u64, false)],
                "record_field_ptr")?
        };
        let field = self.builder.build_load(self.ptr_type, slot, "record_field_load")?;
        // +1 ref out, like `car` — the receiver keeps its own field refs.
        self.builder.build_call(self.rt.retain_fn, &[field.into()], "")?;
        self.bind_ssa(dest, field);
        Ok(())
    }

    /// The nominal half of RecordGet's guard, mirroring `lisp_val_check_tag`'s
    /// split-block trap: on a type_id mismatch record the error and bail out
    /// of the current function with its nil/zero.
    fn check_record_type_id(&mut self, record_obj: PointerValue<'ctx>, expected: IrTypeId) -> Result<()> {
        let id_ptr = self.builder.build_struct_gep(
            self.record_val_type, record_obj, 0, "record_type_id_ptr")?;
        let actual = self.builder.build_load(self.ctx.i32_type(), id_ptr, "record_type_id")?
            .into_int_value();
        let expected_val = self.ctx.i32_type().const_int(expected.0 as u64, false);
        let is_ok = self.builder.build_int_compare(IntPredicate::EQ, actual, expected_val, "is_correct_record_type")?;
        let current_fn = self.current_function
            .ok_or(anyhow!("check_record_type_id called without current_function set"))?;

        let ok_bb = self.ctx.append_basic_block(current_fn, "record_type_ok");
        let trap_bb = self.ctx.append_basic_block(current_fn, "record_type_trap");
        self.builder.build_conditional_branch(is_ok, ok_bb, trap_bb)?;

        self.builder.position_at_end(trap_bb);
        self.builder.build_call(self.rt.record_type_error_handler_fn,
            &[actual.into(), expected_val.into()],
            "record_type_fail")?;
        match current_fn.get_type().get_return_type() {
            Some(t) if t.is_pointer_type() => {
                let nil = self.box_nil()?;
                self.builder.build_return(Some(&nil))?;
            }
            Some(t) if t.is_int_type() => {
                let zero = t.into_int_type().const_zero();
                self.builder.build_return(Some(&zero))?;
            }
            Some(t) if t.is_float_type() => {
                let zero = t.into_float_type().const_zero();
                self.builder.build_return(Some(&zero))?;
            }
            other => bail!("unexpected return type for record-type trap: {other:?}"),
        }

        self.builder.position_at_end(ok_bb);
        // Same block-split bookkeeping as lisp_val_check_tag: successor Phis
        // naming this IR block must resolve to the block that defines `dest`.
        if let Some(bid) = self.current_block_id {
            self.basic_blocks.insert(bid, ok_bb);
        }
        Ok(())
    }

    fn emit_int_to_float(&mut self, dest: &TypedValue, value: &SsaId) -> Result<()> {
        let v = self.get_int_operand(*value)?;
        let f = self.builder.build_signed_int_to_float(v, self.ctx.f64_type(), "i64 to f64 coercion")?;
        self.bind_ssa(dest, f.as_basic_value_enum());
        Ok(())
    }
    
    fn emit_load_capture(&mut self, dest: &TypedValue, index: u32) -> Result<()> {
        // Captures are always boxed (*mut LispValLayout): a LoadCapture dest is
        // (Any, Boxed) — the IR builder creates it that way, the abstract
        // interpreter hardcodes it, and backward refinement only narrows
        // parameters (a capture dest is never a param). Consumers unbox as
        // needed (get_int_operand for arithmetic, normalize_call_args for call
        // args), so no Unbox is needed here.
        // calling convention is that captured_env ptr is always the first parameter
        let captured_env = self.current_function
                            .map(|f| f.get_first_param())
                            .ok_or(anyhow!("emit_load_capture without current_function!"))?;
        let captured_env = captured_env
                            .ok_or(anyhow!("emit_load_capture on current_function with 0 parameters! at least single parameter (captured env) is required!"))?;

        let capture_slot_gep = self.closure_slot_ptr(captured_env.into_pointer_value(), index)?;

        let capture_val = 
            self.builder.build_load(self.ptr_type, capture_slot_gep, "capture_val")?;
        
        self.bind_ssa(dest, capture_val);


        Ok(())
    }

    fn emit_load_global(&mut self, dest: &TypedValue, sym_id: &SymbolId, _expected_type: &Option<Type>) -> Result<()> {
        let func_val = self.rt.runtime_get_var_fn;
        // get SymbolId int and use it a index into the slot array
        let SymbolId(slot_index) = *sym_id;
        let symbol_index_val = self.ctx.i64_type().const_int(slot_index as u64, false);
        // runtime_env pointer
        let env_addr = self.runtime_env as u64;
        let env_ptr = self.builder.build_int_to_ptr(
            self.ctx.i64_type().const_int(env_addr, false), 
            self.ptr_type,
                "env_ptr")?;

        let call_val = self.builder.build_call(func_val, &[
            env_ptr.into(),
            symbol_index_val.into()
        ], "load_global")?;
        let call_result = call_val.try_as_basic_value().basic().ok_or(anyhow!("Failed to get call result as basic value"))?;

        self.bind_ssa(dest, call_result);

        Ok(())
    }

    fn emit_store_global(&mut self, dest: &TypedValue, sym_id: &SymbolId, val_id: &SsaId, _expected_type: &Option<Type>) -> Result<()> {
        let func_val = self.rt.runtime_set_var_fn;

        // get SymbolId int and use it a index into the slot array
        let SymbolId(slot_index) = *sym_id;
        let symbol_index_val = self.ctx.i64_type().const_int(slot_index as u64, false);

        let arg_val = *self.lookup_ssa_id(val_id)?;


        // pointer to runtime_env 
        let env_addr = self.runtime_env as u64;
        let env_ptr = self.builder.build_int_to_ptr(
            self.ctx.i64_type().const_int(env_addr, false), 
            self.ptr_type,
                "env_ptr")?;

        let call_val = self.builder.build_call(func_val, &[
            env_ptr.into(),
            symbol_index_val.into(),
            arg_val.into()
        ], "store_global")?;
        let call_result = call_val
                .try_as_basic_value()
                .basic()
                .ok_or(anyhow!("Failed to get call result as basic value"))?;

        self.bind_ssa(dest, call_result);


        Ok(())
    }

    fn function_table_as_ptr(&mut self) -> Result<PointerValue<'ctx>>{
        let fn_table_addr = self.function_table as u64;
        let fn_table_ptr = self.builder.build_int_to_ptr(
            self.ctx.i64_type().const_int(fn_table_addr, false),
            self.ptr_type,
            "fn_table_ptr"
        )?;
        Ok(fn_table_ptr)
    }

    /// Raw dispatch-machinery pointers for runtime helpers reached without
    /// handle parameters (record display through a Show impl). Valid for this
    /// CodeGen's lifetime, but only useful inside an execution window — the
    /// handle's resolve_method_fn is installed by CompilerHandleScope.
    pub(crate) fn method_dispatch_raw_parts(&self) -> (*mut runtime::MethodDispatchCache, *mut JitCompilerHandle) {
        (self.method_dispatch_cache, self.compiler_handle)
    }

    fn method_dispatch_cache_as_ptr(&mut self) -> Result<PointerValue<'ctx>> {
        let addr = self.method_dispatch_cache as u64;
        Ok(self.builder.build_int_to_ptr(
            self.ctx.i64_type().const_int(addr, false),
            self.ptr_type,
            "method_dispatch_cache_ptr"
        )?)
    }

    fn dispatch_cache_as_ptr(&mut self) -> Result<PointerValue<'ctx>> {
        let addr = self.dispatch_cache as u64;
        Ok(self.builder.build_int_to_ptr(
            self.ctx.i64_type().const_int(addr, false),
            self.ptr_type,
            "dispatch_cache_ptr"
        )?)
    }

    fn compiler_handle_as_ptr(&mut self) -> Result<PointerValue<'ctx>> {
        let addr = self.compiler_handle as u64;
        Ok(self.builder.build_int_to_ptr(
            self.ctx.i64_type().const_int(addr, false),
            self.ptr_type,
            "compiler_handle_ptr"
        )?)
    }

    fn emit_call(&mut self, block_id: BlockId, ns: &CompilationState, dest: &TypedValue, func: &SsaId, args: &Vec<SsaId>) -> Result<()> {
        let (TypeRep { ty: lambda_type, .. }, _) = self.lookup_ssa_id_with_type(func)?;
        let lambda_type = lambda_type.clone();

        // Try to resolve to a direct call if we know the function identity
        let known_func_id = ns.lookup_ssa_info(func).and_then(|i| i.function_id.clone());

        // Check if the target function has captures — if so, must go through
        // indirect call to pass the closure object as env.
        let target_has_captures = known_func_id.and_then(|fid| {
            let orig = ns.clone_origins.get(&fid).copied().unwrap_or(fid);
            ns.functions.get(&orig)
        }).map(|f| f.blocks.iter()
            .flat_map(|bb| bb.instructions.iter())
            .any(|i| matches!(i, Instruction::LoadCapture { .. })))
            .unwrap_or(false);

        // Originals are not compiled — filter them out of the known-identity path
        let is_original = known_func_id.map(|fid| {
            !ns.clone_origins.contains_key(&fid)
            && ns.functions.get(&fid).map(|f| !f.is_entry_point()).unwrap_or(false)
        }).unwrap_or(false);

        match (&lambda_type, known_func_id) {
            // Known function identity without captures → direct call (skip originals)
            (Type::Function { .. } | Type::Any, Some(func_id)) if !target_has_captures && !is_original => {
                let f = ns.lookup_function(func_id).ok_or(anyhow!("emit_call: FunctionId {:?} not in namespace", func_id))?;
                let param_types: Vec<Type> = f.params.iter().map(|p| p.ty().clone()).collect();
                let func_val = self.lookup_function(ns, func_id, &param_types)?;
                let mut arg_vals: Vec<BasicMetadataValueEnum> = Vec::new();
                let user_args: Vec<BasicMetadataValueEnum> = args.iter()
                    .map(|a| Ok((*self.lookup_ssa_id(a)?).into()))
                    .collect::<Result<_>>()?;
                arg_vals.extend(user_args);
                let call_val = self.builder.build_call(func_val, &arg_vals, "direct_function_call")?;
                let call_result = call_val.try_as_basic_value().basic().ok_or(anyhow!("Failed to get call result as basic value"))?;
                self.bind_ssa(dest, call_result);
                Ok(())
            }

            // Indirect call: either unknown identity, or known closure with captures.
            // Uses runtime_specialize_and_call for dispatch with caching.
            (Type::Function { .. } | Type::Any | Type::Union(_), _) => {
                let func_val = *self.lookup_ssa_id(func)?;
                let lisp_val_ptr = func_val.into_pointer_value();

                // Guard the callee's tag before treating it as a closure. An
                // indirect call whose value resolved to a non-function — e.g. an
                // undefined global (`runtime_get_var` returns nil) or a misused
                // scalar — must NOT be dereferenced as a ClosureLayout: that reads
                // `function_id` off a bogus pointer and segfaults. Branch on the
                // tag: a lambda dispatches normally; anything else lands in
                // `value_not_a_function_error_handler`, which records a clean error
                // and yields nil, so this function returns normally and the REPL
                // reports the error via `take_runtime_error`.
                let fn_val = self.current_function
                    .ok_or(anyhow!("emit_call: indirect call without current_function"))?;
                let tag = self.lisp_val_tag(lisp_val_ptr)?;
                let is_lambda = self.builder.build_int_compare(
                    IntPredicate::EQ, tag,
                    self.ctx.i8_type().const_int(TAG_LAMBDA as u64, false),
                    "callee_is_lambda")?;
                let call_bb = self.ctx.append_basic_block(fn_val, "indirect_call");
                let not_fn_bb = self.ctx.append_basic_block(fn_val, "not_a_function");
                let merge_bb = self.ctx.append_basic_block(fn_val, "call_merge");
                self.builder.build_conditional_branch(is_lambda, call_bb, not_fn_bb)?;

                // --- callee is a lambda: dispatch ---
                self.builder.position_at_end(call_bb);
                let closure_val_ptr = self.unbox_closure(lisp_val_ptr)?;
                let function_id_ptr = self.builder.build_struct_gep(
                    self.closure_val_type,
                    closure_val_ptr,
                    0, "closure_function_id")?;
                let function_id = self.builder.build_load(self.ctx.i32_type(),
                    function_id_ptr, "load_function_id")?;

                // Box all args and store in a stack-allocated array
                let arg_count = args.len();
                let args_array = self.builder.build_array_alloca(
                    self.ptr_type,
                    self.ctx.i32_type().const_int(arg_count as u64, false),
                    "args_array"
                )?;

                for (i, a) in args.iter().enumerate() {
                    // Box from the SSA's DECLARED (Type, Rep), never from the
                    // LLVM value kind: native Char and native Int are both
                    // i64, so sniffing boxes a Char as TAG_INT — `(map f "ab")`
                    // handed its lambda a boxed 97, which then keyed
                    // `runtime_specialize_and_call` on TAG_INT and specialized
                    // the lambda for the wrong type. Latent since Char existed;
                    // reachable once `char-at` shed its `(? Char)` (§3.1) and a
                    // native Char could reach a HOF. Same rule
                    // `emit_type_pred` already spells out.
                    //
                    // NOT `ensure_boxed`: this array borrows its pointer args
                    // (no retain), and that is the existing contract here.
                    let (tr, val) = self.lookup_ssa_id_with_type(a)?;
                    let (ty, rep, val) = (tr.ty.clone(), tr.rep, *val);
                    let boxed = self.box_value_by_type(&ty, rep, val)?;
                    let slot = unsafe {
                        self.builder.build_gep(self.ptr_type, args_array, &[
                            self.ctx.i32_type().const_int(i as u64, false)
                        ], &format!("arg_slot_{}", i))?
                    };
                    self.builder.build_store(slot, boxed)?;
                }

                let dispatch_cache_ptr = self.dispatch_cache_as_ptr()?;
                let fn_table_ptr = self.function_table_as_ptr()?;
                let compiler_handle_ptr = self.compiler_handle_as_ptr()?;

                let call_val = self.builder.build_call(
                    self.rt.runtime_specialize_and_call_fn,
                    &[
                        dispatch_cache_ptr.into(),
                        fn_table_ptr.into(),
                        compiler_handle_ptr.into(),
                        closure_val_ptr.into(),
                        function_id.into(),
                        args_array.into(),
                        self.ctx.i32_type().const_int(arg_count as u64, false).into(),
                    ],
                    "specialize_and_call"
                )?;
                let call_result = call_val.try_as_basic_value().basic()
                    .ok_or(anyhow!("Failed to get call result as basic value"))?;
                self.builder.build_unconditional_branch(merge_bb)?;
                let call_bb_end = self.builder.get_insert_block()
                    .ok_or(anyhow!("no insert block after indirect call"))?;

                // --- callee is not a function: clean error, yield nil ---
                self.builder.position_at_end(not_fn_bb);
                let err_val = self.builder.build_call(
                    self.rt.value_not_a_function_error_handler_fn,
                    &[tag.into()],
                    "not_a_function")?
                    .try_as_basic_value()
                    .basic()
                    .ok_or(anyhow!("value_not_a_function_error_handler returned void"))?;
                self.builder.build_unconditional_branch(merge_bb)?;
                let not_fn_bb_end = self.builder.get_insert_block()
                    .ok_or(anyhow!("no insert block after not-a-function handler"))?;

                // --- merge both paths ---
                self.builder.position_at_end(merge_bb);
                let phi = self.builder.build_phi(self.ptr_type, "call_result")?;
                phi.add_incoming(&[(&call_result, call_bb_end), (&err_val, not_fn_bb_end)]);
                // The trampoline ABI returns a boxed ptr, but when the callee's
                // function type is statically known, `apply_types` records this
                // dest at the return type's CANONICAL rep — honor it, same
                // boundary contract as MethodCall's dynamic path. (Found via a
                // `match` arm calling an immediately-invoked lambda: the raw
                // ptr flowed into a native-int phi and failed verification.)
                let bound: BasicValueEnum = if dest.rep() == Rep::Native {
                    let ptr = phi.as_basic_value().into_pointer_value();
                    match &dest.ty.ty {
                        Type::Int => self.unbox_int(ptr)?.into(),
                        Type::Float => self.unbox_float(ptr)?.into(),
                        Type::Char => self.unbox_char(ptr)?.into(),
                        Type::Bool => self.unbox_bool(ptr)?.into(),
                        other => bail!("indirect-call dest {other} has no native form"),
                    }
                } else {
                    phi.as_basic_value()
                };
                self.bind_ssa(dest, bound);

                // This IR block split into multiple LLVM blocks; `merge_bb` is now
                // its exit. Re-point the block map so the IR-block terminator emits
                // here and any successor Phi that names this block resolves to the
                // block that actually branches to it (and where `dest` is defined).
                self.basic_blocks.insert(block_id, merge_bb);
                Ok(())
            }

            _ => bail!("Invalid type for SsaId: {}, only Type::Function allowed in call position, found: {}", func, lambda_type)
        }
    }
    
    fn emit_direct_call(&mut self, ns: &CompilationState, dest: &TypedValue, func: FunctionId, args: &Vec<SsaId>) -> Result<()> {
        let f = ns.lookup_function(func).ok_or(anyhow!("emit_direct_call: FunctionId {:?} not in namespace", func))?;
        let param_types: Vec<Type> = f.params.iter().map(|p| p.ty().clone()).collect();

        let func_val = self.lookup_function(ns, func, &param_types)?;
        let has_captures = f.blocks.iter()
            .flat_map(|bb| bb.instructions.iter())
            .any(|i| matches!(i, Instruction::LoadCapture { .. }));
        let is_closure_target_clone = ns.clone_origins.get(&func)
            .map(|orig| ns.closure_targets.contains(orig))
            .unwrap_or(false);
        let needs_env = has_captures || is_closure_target_clone;
        let mut arg_vals: Vec<BasicMetadataValueEnum> = Vec::new();
        if needs_env {
            // Forward env from the current function's first param if available,
            // otherwise pass null (e.g., entry function calling a closure target directly).
            let env = self.current_function.unwrap().get_first_param()
                .filter(|p| p.is_pointer_value());
            match env {
                Some(env) => arg_vals.push(env.into()),
                None => arg_vals.push(self.ptr_type.const_null().into()),
            }
        }
        let user_args: Vec<BasicMetadataValueEnum> = args.iter()
            .map(|a| Ok((*self.lookup_ssa_id(a)?).into()))
            .collect::<Result<_>>()?;
        arg_vals.extend(user_args);
        let call_val = self.builder.build_call(func_val, &arg_vals, "direct_function_call")?;
        let call_result = call_val.try_as_basic_value().basic().ok_or(anyhow!("Failed to get call result as basic value"))?;
        self.bind_ssa(dest, call_result);
        Ok(())
    }

    fn closure_slot_ptr(&mut self, closure_obj: PointerValue<'ctx>, index: u32) -> Result<PointerValue<'ctx>> {
        // grab a GEP into the flat closure (captures array on ClosureLayout struct)
        let captures_base = self
            .builder
            .build_struct_gep(self.closure_val_type, 
                closure_obj, 
                    runtime::CLOSURE_CAPTURES_FIELD_INDEX, "closure_captures_base")?; // ClosureLayout keeps captures array at index 2

        // get a GEP to correct offset in captures index
        let capture_val_ptr = 
            unsafe {
                self.builder.build_gep(
                    self.ptr_type, 
                    captures_base, 
                    &[self.ctx.i32_type().const_int(index as u64, false)],
                    "capture_val_ptr")?
            };
        Ok(capture_val_ptr)
    }
    
    fn emit_lambda(&mut self, _ns: &CompilationState, dest: &TypedValue, f_id: FunctionId, captures: &Vec<SsaId>) -> Result<()> {
        // need to box it so it can be returned as value
        let boxed_lambda = self.box_lambda(f_id.0, captures.len())?;
        let closure_obj = self.lisp_val_data_as_ptr(boxed_lambda)?;

        //closure owns captured variables, so we neet incref each 
        for (i, captured) in captures.iter().enumerate() {
            self.emit_retain(captured)?;

            let captured_val = self.lookup_ssa_id(captured)?;
            let captured_val = captured_val.clone();

            let capture_val_ptr = self.closure_slot_ptr(closure_obj, i as u32)?;
            let (TypeRep { ty: cap_ty, rep: cap_rep }, _) = self.lookup_ssa_id_with_type(captured)?;
            let cap_tr = cap_ty.clone().with_rep(*cap_rep);
            let storable = match coerce(&cap_tr, &TypeRep::boxed(Type::Any))?
            {
                CoerceAction::Box => self.box_value(captured_val, &cap_tr.ty, Rep::Native)?.into(),
                _ => captured_val,
            };
            self.builder.build_store(capture_val_ptr, storable.into_pointer_value())?;
        }

        // No function table registration needed — runtime_specialize_and_call
        // compiles the all-Any version lazily on first indirect call.

        self.bind_ssa(dest, boxed_lambda);
        Ok(())
    }

    fn function_key(&mut self, id: FunctionId, arg_types: &[Type]) -> SpecializationKey {
        self.function_interner.intern(id, arg_types)
    }

    fn add_function(&mut self, id: FunctionId, arg_types: &[Type], fn_val: FunctionValue<'ctx>) {
        let fn_spec_key = self.function_key(id, &arg_types);
        self.functions.insert(fn_spec_key, fn_val);
        self.emitted_functions.insert(id);
    }

    fn lookup_function(&mut self, ns: &CompilationState, id: FunctionId, arg_types: &[Type]) -> Result<FunctionValue<'ctx>> {
        let fn_spec_key = self.function_key(id, arg_types);
        if let Some(f) = self.functions.get(&fn_spec_key) {
            return Ok(*f);
        }
        // Cross-batch reference: the callee was emitted in an earlier batch,
        // whose module is already linked into the session. Declare it in the
        // CURRENT batch module — the linker joins declaration to definition
        // by name when this batch is linked in.
        if self.emitted_functions.contains(&id) {
            self.declare_function(ns, id)?;
            return self.functions.get(&fn_spec_key).copied()
                .ok_or(anyhow!("re-declared {:?} but key not registered (arg-type mismatch? {:?})", id, arg_types));
        }
        Err(anyhow!("Function: {:?} not found with types {:?}", id, arg_types))
    }
    
    fn emit_unbox(&mut self, dest: &TypedValue, value: &SsaId, expected_type: &Type) -> Result<()> {
        let lisp_val_ptr = self.lookup_ssa_id(value)?.into_pointer_value();
        let unboxed = match expected_type {
            Type::Int => self.unbox_int(lisp_val_ptr)?.into(),
            Type::Float => self.unbox_float(lisp_val_ptr)?.into(),
            Type::Char => self.unbox_char(lisp_val_ptr)?.into(),
            Type::Bool => self.unbox_bool(lisp_val_ptr)?.into(),
            Type::String => self.unbox_string(lisp_val_ptr)?.into(),
            _ => bail!("Cannot unbox to type: {}", expected_type)
        };
        // An unbox result is in the type's canonical rep (native for scalars).
        self.ssa_values.insert(dest.id, (TypeRep::of(expected_type.clone()), unboxed));
        Ok(())
    }
    
    /// Ensure an SSA value is a boxed pointer (for passing to runtime functions)
    fn ensure_boxed(&mut self, ssa: &SsaId) -> Result<PointerValue<'ctx>> {
        let (TypeRep { ty, .. }, val) = self.lookup_ssa_id_with_type(ssa)?;
        let ty = ty.clone();
        let val = *val;
        if val.is_pointer_value() {
            self.call_retain(val)?;
            Ok(val.into_pointer_value())
        } else {
            self.box_value(val, &ty, Rep::Native)
        }
    }

    fn emit_box(&mut self, dest: &TypedValue, value: &SsaId) -> Result<()> {
        let (TypeRep { ty, rep }, val) = self.lookup_ssa_id_with_type(value)?;
        let (ty, rep, val) = (ty.clone(), *rep, *val);
        let boxed = self.box_value(val, &ty, rep)?;
        self.bind_ssa(dest, boxed);
        Ok(())
    }

    /// Materialize a value as a boxed LispVal ptr, retaining pass-through
    /// pointers. Representation-driven: an already-Boxed value passes through
    /// (whatever its semantic type — including Unions); a Native scalar gets a
    /// fresh box by type.
    fn box_value(&mut self, val: BasicValueEnum<'ctx>, ty: &Type, rep: Rep) -> Result<PointerValue<'ctx>> {
        match rep {
            Rep::Boxed => {
                self.call_retain(val)?;
                Ok(val.into_pointer_value())
            }
            Rep::Native => match ty {
                Type::Int => self.box_int(val.into_int_value()),
                Type::Float => self.box_float(val.into_float_value()),
                Type::Char => self.box_char(val.into_int_value()),
                Type::Bool => self.box_bool(val.into_int_value()),
                _ => bail!("Cannot box native value of type {} — no native form exists for it", ty),
            }
        }
    }
    
    fn emit_phi(&mut self, dest: &TypedValue, incoming: &Vec<(SsaId, BlockId)>) -> Result<()> {
        let phi_node_type = self.type_to_basic_type(&dest.ty)?;
        let phi_node = self.builder.build_phi(phi_node_type, "phi_node")?;
     
        let cond_result = phi_node.as_basic_value();
        self.bind_ssa(dest, cond_result);
        self.pending_phis.push((phi_node, incoming.clone()));
        Ok(())
    }

    fn complete_pending_phis(&mut self) -> Result<()> {
        for (phi_node, incoming ) in std::mem::take(&mut self.pending_phis) {
            let incoming_pairs: Vec<(&BasicValueEnum<'ctx>, BasicBlock<'ctx>)> = incoming.iter().map(|(ssa_id, block_id)| {
                let incoming_val = self.lookup_ssa_id(ssa_id)?;
                let bb = self.lookup_block_id(block_id)?;
                Ok((incoming_val, *bb))
            }).collect::<Result<Vec<_>>>()?;
            // Now build the trait object slice for add_incoming
            let incoming_trait_objects: Vec<(&dyn BasicValue<'ctx>, BasicBlock<'ctx>)> =
                incoming_pairs
                .iter()
                .map(|(val, bb)| (*val as &dyn BasicValue<'ctx>, *bb))
                .collect();
            phi_node.add_incoming(&incoming_trait_objects);
        }
        Ok(())
    }

    fn get_int_operand(&mut self, op_id: SsaId) -> Result<IntValue<'ctx>> {
        let (TypeRep { ty, rep }, op_val) = self.lookup_ssa_id_with_type(&op_id)?;
        match (rep, ty) {
            (Rep::Native, Type::Int) => Ok(op_val.into_int_value()),
            // A boxed value that could hold an Int: checked unbox (tag trap).
            // Nil is here for DEAD branches, not because nil holds an i64: the
            // truthy arm of `(if x …)` on a Nil-typed scrutinee is unreachable
            // but still code-generated (occurrence narrowing types it Nil), and
            // a compile-time bail on it would fail the whole specialization —
            // the c907b58 ListCons/Nil trap, int-flavored. The unbox traps
            // gracefully at runtime in the impossible case it ever executes.
            (Rep::Boxed, Type::Int | Type::Any | Type::Union(_) | Type::Nil) => {
                self.unbox_int(op_val.into_pointer_value())
            },
            _ => bail!("Unexpected value {}{} in get_int_operand — cannot produce an i64 from it", ty, rep)
        }
    }

    fn get_float_operand(&mut self, op_id: SsaId) -> Result<FloatValue<'ctx>> {
        let (TypeRep { ty, rep }, op_val) = self.lookup_ssa_id_with_type(&op_id)?;
        match (rep, ty) {
            (Rep::Native, Type::Float) => Ok(op_val.into_float_value()),
            // Nil: dead-branch operand, same rationale as get_int_operand.
            (Rep::Boxed, Type::Float | Type::Any | Type::Union(_) | Type::Nil) => {
                self.unbox_float(op_val.into_pointer_value())
            },
            _ => bail!("Unexpected value {}{} in get_float_operand — cannot produce an f64 from it", ty, rep)
        }
    }
    
    fn is_binop(&self, op:&Operator) -> bool {
        matches!(op, Operator::Add | Operator::Sub | Operator::Mul | Operator::Div | Operator::Mod
            | Operator::Lt | Operator::Gt | Operator::Eq | Operator::Le | Operator::Ge | Operator::Ne
            | Operator::And | Operator::Or)
    }

    /// After Step 5's coercion pass a numeric binop's operands are homogeneous,
    /// so `args[0]`'s resolved type selects the int vs float codegen path.
    /// (Comparisons can't key off `dest.ty` — that's always `Bool`.)
    fn prim_op_is_float(&mut self, args: &[SsaId]) -> Result<bool> {
        // Any Float operand selects the float flavor (mirrors result_type's
        // promotion rule): boxed operands are unboxed by get_float_operand with
        // a tag check. Checking only args[0] would pick the int flavor for
        // (Boxed, Float) against a Float-typed dest.
        for a in args {
            let (TypeRep { ty, .. }, _) = self.lookup_ssa_id_with_type(a)?;
            if *ty == Type::Float {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Type predicates (symbol?, number?, ...): true iff the value's runtime
    /// tag is one of `tags`. A natively-repped value's type is static, so the
    /// answer is a compile-time constant — decided from the SSA's declared
    /// Type, NOT the LLVM value kind (native Char and Int are both i64, so
    /// value-kind sniffing cannot tell them apart). Boxed values get a tag
    /// load + compare (or-chain for multi-tag predicates like number?).
    fn emit_type_pred(&mut self, ssa: &SsaId, tags: &[u8]) -> Result<BasicValueEnum<'ctx>> {
        let (TypeRep { ty, rep }, val) = self.lookup_ssa_id_with_type(ssa)?;
        let (ty, rep, val) = (ty.clone(), *rep, *val);
        let bool_ty = self.ctx.bool_type();

        if rep == Rep::Native {
            let native_tag = match ty {
                Type::Int => TAG_INT,
                Type::Float => TAG_FLOAT,
                Type::Char => TAG_CHAR,
                Type::Bool => TAG_BOOL,
                other => bail!("native value of type {other} in a type predicate — no native form exists for it"),
            };
            return Ok(bool_ty.const_int(tags.contains(&native_tag) as u64, false).into());
        }

        let ptr = val.into_pointer_value();
        let tag = self.lisp_val_tag(ptr)?;
        let mut acc = self.builder.build_int_compare(
            IntPredicate::EQ,
            tag,
            self.ctx.i8_type().const_int(tags[0] as u64, false),
            "tag_pred",
        )?;
        for t in &tags[1..] {
            let cmp = self.builder.build_int_compare(
                IntPredicate::EQ,
                tag,
                self.ctx.i8_type().const_int(*t as u64, false),
                "tag_pred_alt",
            )?;
            acc = self.builder.build_or(acc, cmp, "tag_pred_or")?;
        }
        Ok(acc.into())
    }

    fn emit_equals(&mut self, args: &[SsaId], negate: bool) -> Result<BasicValueEnum<'ctx>> {
        let (TypeRep { ty: ty0, .. }, _) = self.lookup_ssa_id_with_type(&args[0])?;
        let (TypeRep { ty: ty1, .. }, _) = self.lookup_ssa_id_with_type(&args[1])?;
        if ty0 == &Type::Int && ty1 == &Type::Int {
            if negate {
                emit_cmp_binop!(self, get_int_operand, args[0], args[1], build_int_compare, IntPredicate::NE, "ne")
            } else {
                emit_cmp_binop!(self, get_int_operand, args[0], args[1], build_int_compare, IntPredicate::EQ, "eq")
            }
            
        } else {
            let a0 = self.ensure_boxed(&args[0])?;
            let a1 = self.ensure_boxed(&args[1])?;

            let result = self.builder.build_call(self.rt.runtime_equals_fn, 
                &[
                    a0.into(),
                    a1.into()
                ], "runtime_equals")?
                .try_as_basic_value()
                .basic()
                .ok_or(anyhow!("runtime_equals error"))?; 
            let boolean_result = self.unbox_bool(result.into_pointer_value())?;
            if negate {
                let res = self.builder.build_not(boolean_result, "not")?;
                Ok(res.into())
            } else {
                Ok(boolean_result.into())
            }
            
            
        }       
    }

    /// Dispatch a numeric arithmetic/comparison binop to its int or float
    /// implementation via the `numeric_binop!` compile-time table.
    fn emit_numeric_binop(&mut self, op: &Operator, args: &[SsaId]) -> Result<BasicValueEnum<'ctx>> {
        numeric_binop! { self, op, args,
            arith {
                Add => (build_int_add,        build_float_add, "add"),
                Sub => (build_int_sub,        build_float_sub, "sub"),
                Mul => (build_int_mul,        build_float_mul, "mul"),
                Div => (build_int_signed_div, build_float_div, "div"),
                Mod => (build_int_signed_rem, build_float_rem, "mod"),
            }
            cmp {
                Lt => (IntPredicate::SLT, FloatPredicate::OLT, "lt"),
                Gt => (IntPredicate::SGT, FloatPredicate::OGT, "gt"),
                Le => (IntPredicate::SLE, FloatPredicate::OLE, "le"),
                Ge => (IntPredicate::SGE, FloatPredicate::OGE, "ge"),
            }
        }
    }

    fn emit_prim_op(&mut self, op: &Operator, args: &[SsaId], dest: &TypedValue) -> Result<BasicValueEnum<'ctx>> {
        if self.is_binop(op) && args.len() != 2 {
            bail!("{:?} required exactly 2 arguments, got: {}", op, args.len());
        }
        match op {
            Operator::Add | Operator::Sub | Operator::Mul | Operator::Div | Operator::Mod
            | Operator::Lt | Operator::Gt | Operator::Le | Operator::Ge
                => self.emit_numeric_binop(op, args),
            Operator::Eq => self.emit_equals(args, false),
            Operator::Ne => self.emit_equals(args, true),
            Operator::And => emit_binop!(self, get_int_operand, args[0], args[1], build_and, "and"),
            Operator::Or => emit_binop!(self, get_int_operand, args[0], args[1], build_or, "or"),
            Operator::Not => {
                let arg_val = self.lookup_ssa_id(&args[0])?;
                let val = arg_val.into_int_value();
                let res = self.builder.build_not(val, "not")?;
                Ok(res.into())
            },
            Operator::ListNew => {
                // ListNew is in consumes(): the RefCountOptimizer Retains each
                // rc-typed arg before this instruction, so box_value_by_type just
                // stores the optimizer's ref for heap types (no ad-hoc retain —
                // that would double-count/leak, as it did only for List).
                let ptr_vals: Result<Vec<PointerValue>> =  args.iter().map(|ssa_id| {
                    let (TypeRep { ty, rep }, v) = self.lookup_ssa_id_with_type(ssa_id)?;
                    let (ty, rep, v) = (ty.clone(), *rep, *v);
                    self.box_value_by_type(&ty, rep, v)
                }
                ).collect();
                let ptr_vals = ptr_vals?;
                let list_ptr =   self.box_list(&ptr_vals)?;
                Ok(list_ptr.as_basic_value_enum())
            },
            Operator::ListConcat => {
                let count = args.len();
                let count_val = self.ctx.i64_type().const_int(count as u64, false);
                let arr_alloca = if count == 0 {
                    self.ptr_type.const_null()
                } else {
                    let arr_type = self.ptr_type.array_type(count as u32);
                    let alloca = self.builder.build_alloca(arr_type, "concat_lists")?;
                    for (i, elem_ssa) in args.iter().enumerate() {
                        let elem_val = *self.lookup_ssa_id(elem_ssa)?;
                        let elem_ptr = elem_val.into_pointer_value();
                        let gep = unsafe {
                            self.builder.build_gep(arr_type, alloca, &[
                                self.ctx.i64_type().const_zero(),
                                self.ctx.i64_type().const_int(i as u64, false),
                            ], &format!("concat_elem_{}", i))?
                        };
                        self.builder.build_store(gep, elem_ptr)?;
                    }
                    alloca
                };
                let result = self.builder.build_call(self.rt.runtime_list_concat_fn, &[arr_alloca.into(), count_val.into()], "list_concat")?
                    .try_as_basic_value().basic().ok_or(anyhow!("runtime_list_concat returned void"))?;
                Ok(result)
            },
            Operator::Str => {
                // Box every operand by REPRESENTATION (the SP0 boxed_operand
                // sweep — a native Int/Float/Char/Bool must not be minted as
                // an Int box or reinterpreted), then hand the array to
                // runtime_str.
                let count = args.len();
                let count_val = self.ctx.i64_type().const_int(count as u64, false);
                let arr_alloca = if count == 0 {
                    self.ptr_type.const_null()
                } else {
                    let arr_type = self.ptr_type.array_type(count as u32);
                    let alloca = self.builder.build_alloca(arr_type, "str_args")?;
                    for (i, elem_ssa) in args.iter().enumerate() {
                        let elem_ptr = self.boxed_operand(elem_ssa)?;
                        let gep = unsafe {
                            self.builder.build_gep(arr_type, alloca, &[
                                self.ctx.i64_type().const_zero(),
                                self.ctx.i64_type().const_int(i as u64, false),
                            ], &format!("str_arg_{}", i))?
                        };
                        self.builder.build_store(gep, elem_ptr)?;
                    }
                    alloca
                };
                let result = self.builder.build_call(self.rt.runtime_str_fn, &[arr_alloca.into(), count_val.into()], "str_concat")?
                    .try_as_basic_value().basic().ok_or(anyhow!("runtime_str returned void"))?;
                Ok(result)
            },
            Operator::Println => {
                match args {
                    [val_ssa] => {
                        let (TypeRep { ty, rep}, val) = self.lookup_ssa_id_with_type(val_ssa)?;
      
                        let (ty, rep, val) = (ty.clone(), *rep, *val);

                        let val_ptr = match rep {
                            Rep::Boxed => val.into_pointer_value(),
                            Rep::Native => self.box_value(val, &ty, rep)?
                        };
                        let result = self.builder.build_call(self.rt.runtime_println_fn, &[val_ptr.into()], "println")?
                            .try_as_basic_value().basic().ok_or(anyhow!("runtime_println returned void"))?;
                        Ok(result)
                    }
                    _ => bail!("println expects 1 argument"),
                }
            },
            Operator::IsSymbol => self.emit_type_pred(&args[0], &[TAG_SYMBOL]),
            Operator::IsKeyword => self.emit_type_pred(&args[0], &[TAG_KEYWORD]),
            Operator::IsString => self.emit_type_pred(&args[0], &[TAG_STRING]),
            Operator::IsList => self.emit_type_pred(&args[0], &[TAG_LIST]),
            Operator::IsNil => self.emit_type_pred(&args[0], &[TAG_NIL]),
            Operator::IsNumber => self.emit_type_pred(&args[0], &[TAG_INT, TAG_FLOAT]),
            Operator::IsInt => self.emit_type_pred(&args[0], &[TAG_INT]),
            Operator::IsFloat => self.emit_type_pred(&args[0], &[TAG_FLOAT]),
            Operator::IsChar => self.emit_type_pred(&args[0], &[TAG_CHAR]),
            Operator::IsBool => self.emit_type_pred(&args[0], &[TAG_BOOL]),
            Operator::IsFn => self.emit_type_pred(&args[0], &[TAG_LAMBDA]),
            Operator::IsMap => self.emit_type_pred(&args[0], &[TAG_MAP]),
            Operator::IsVector => self.emit_type_pred(&args[0], &[TAG_VECTOR]),
            Operator::IsSet => self.emit_type_pred(&args[0], &[TAG_SET]),
            Operator::NanoTime => {
                if !args.is_empty() { bail!("nano-time expects no arguments"); }
                Ok(self.builder.build_call(self.rt.runtime_nano_time_fn, &[], "nano_time")?
                    .try_as_basic_value().basic().ok_or(anyhow!("runtime_nano_time returned void"))?)
            },
            Operator::Require => {
                match args {
                    [val_ssa] => {
                        let val = self.lookup_ssa_id(val_ssa)?.clone();
                        if val.is_pointer_value() {
                            let tantalisp_handle = self.compiler_handle_as_ptr()?;
                            let val_ptr =    val.into_pointer_value();
                            let result = self.builder
                                .build_call(self.rt.runtime_require_fn, 
                                    &[ tantalisp_handle.into(),  val_ptr.into()], 
                                    "require")?
                            .try_as_basic_value()
                            .basic()
                            .ok_or(anyhow!("runtime_require returned void"))?;

                            Ok(result)
                        } else {
                            bail!("Require on primitive value, ssa_id: {}", val_ssa)
                        }
                    }
                    _ => bail!("require expects 1 argument"),
                }
            },
            Operator::RecordGetDyn => {
                match args {
                    [recv_ssa, name_ssa] => {
                        // Receiver may be a native scalar in a specialized
                        // clone — box defensively; the runtime reports the
                        // non-record gracefully.
                        let (TypeRep { ty: recv_ty, rep: recv_rep }, recv_val) = self.lookup_ssa_id_with_type(recv_ssa)?;
                        let (recv_ty, recv_rep, recv_val) = (recv_ty.clone(), *recv_rep, *recv_val);
                        let recv_ptr = self.box_value_by_type(&recv_ty, recv_rep, recv_val)?;
                        let name_ptr = self.lookup_ssa_id(name_ssa)?.into_pointer_value();
                        let handle = self.compiler_handle_as_ptr()?;
                        let result = self.builder.build_call(
                            self.rt.runtime_record_get_dyn_fn,
                            &[handle.into(), recv_ptr.into(), name_ptr.into()],
                            "record_get_dyn",
                        )?.try_as_basic_value().basic()
                            .ok_or(anyhow!("runtime_record_get_dyn returned void"))?;
                        Ok(result)
                    }
                    _ => bail!("RecordGetDyn expects (receiver, field-name)"),
                }
            },
            Operator::ListHead => {
                match args {
                    [xs_ssa_id] => {
                        let (TypeRep { ty, .. }, val) = self.lookup_ssa_id_with_type(xs_ssa_id)?;
                        match ty {
                            Type::List(..) | Type::Nil | Type::Any | Type::Union(_) => {
                                let lst_ptr = self.unbox_list(val.into_pointer_value())?;
                                let head_elem_ptr = self.emit_list_car(lst_ptr)?;
                                self.call_retain(head_elem_ptr.as_basic_value_enum())?;
                                if dest.rep() == Rep::Native {
                                    let unboxed_head = self.unbox_list(head_elem_ptr)?;
                                    Ok(unboxed_head.as_basic_value_enum())
                                } else {
                                    Ok(head_elem_ptr.as_basic_value_enum())
                                }

                            },
                            _ => bail!("Operator::ListHead expects argument of type List!")
                        }
                        
                    },
                    _ => bail!("ListHead expects exactly one input argument")
                }
                
            },
            Operator::ListCons => {
                match args {
                    [new_elem_id, lst_id] => {
                        let (TypeRep { ty: new_elem_ty, rep: new_elem_rep }, new_elem_val) = self.lookup_ssa_id_with_type(new_elem_id)?;
                        let (TypeRep { ty: lst_ty, rep: lst_rep }, lst_val) = self.lookup_ssa_id_with_type(lst_id)?;
                        let lst_rep = *lst_rep;
                        // release those borrowed values above by derefing / cloning, so that we can borrow mut self again below
                        let new_elem_val = *new_elem_val;
                        let new_elem_rep = *new_elem_rep;
                        let new_elem_ty = new_elem_ty.clone();

                        let lst_val = *lst_val;
                        let lst_ty = lst_ty.clone();
                            match lst_ty {
                                Type::List(..) | Type::Nil | Type::Any | Type::Union(_) => {
                                    // box_value checks if it needs to box or not
                                    let new_elem_ptr = self.box_value(new_elem_val, &new_elem_ty, new_elem_rep)?;

                                    // emit_cons returns a fresh rc-1 LispVal — already owned,
                                    // like ListNew's result. The RefCountOptimizer owns this
                                    // SSA's lifetime (Retain if consumed, Release at last use),
                                    // so no ad-hoc retain here (that would leak). The latent
                                    // double-free this previously masked was fixed at its root:
                                    // runtime-specialized clones now run the RefCountOptimizer.
                                    let new_lst_ptr = self.emit_cons(new_elem_ptr, lst_val.into_pointer_value())?;
                                    if dest.rep() == Rep::Native {
                                        let unboxed_new_list = self.unbox_list(new_lst_ptr)?;
                                        Ok(unboxed_new_list.as_basic_value_enum())
                                    } else {
                                        Ok(new_lst_ptr.as_basic_value_enum())
                                    }

                                },
                                // An IMPROPER tail. The runtime cons cell holds
                                // a plain boxed LispVal and has never required
                                // a list, so `(cons a b)` with a non-list `b`
                                // already worked whenever the tail's type was
                                // Any — rejecting it only when inference
                                // happened to produce a CONCRETE type was an
                                // inconsistency, not a safety property, and it
                                // made improper pairs unwritable as literals
                                // while remaining reachable dynamically. Box
                                // the tail exactly as the head is boxed.
                                _ => {
                                    let new_elem_ptr = self.box_value(new_elem_val, &new_elem_ty, new_elem_rep)?;
                                    let tail_ptr = self.box_value(lst_val, &lst_ty, lst_rep)?;
                                    let new_lst_ptr = self.emit_cons(new_elem_ptr, tail_ptr)?;
                                    if dest.rep() == Rep::Native {
                                        Ok(self.unbox_list(new_lst_ptr)?.as_basic_value_enum())
                                    } else {
                                        Ok(new_lst_ptr.as_basic_value_enum())
                                    }
                                }
                            }
                        
                    },
                    _ => bail!("ListCons expects exactly one input argument")
                }                
            },
            Operator::ListTail => {
                match args {
                    [xs_ssa_id] => {
                        let (TypeRep { ty, .. }, val) = self.lookup_ssa_id_with_type(xs_ssa_id)?;
                        match ty {
                            Type::List(..) | Type::Nil | Type::Any | Type::Union(_) => {
                                let lst_ptr = self.unbox_list(val.into_pointer_value())?;
                                let lst_tail_ptr = self.emit_list_cdr(lst_ptr)?;
                                self.call_retain(lst_tail_ptr.as_basic_value_enum())?;
                                if dest.rep() == Rep::Native {
                                    let unboxed_head = self.unbox_list(lst_tail_ptr)?;
                                    Ok(unboxed_head.as_basic_value_enum())
                                } else {
                                    Ok(lst_tail_ptr.as_basic_value_enum())
                                }

                            },
                            _ => bail!("Operator::ListTail expects argument of type List!")
                        }
                        
                    },
                    _ => bail!("ListTail expects exactly one input argument")
                }
                
            },
            Operator::ListLen => todo!(),
            Operator::VectorNew => {
                // (vec e1 e2 ...) — same as MakeVector but as operator
                let count = args.len();
                let count_val = self.ctx.i64_type().const_int(count as u64, false);
                let arr_type = self.ptr_type.array_type(count as u32);
                let arr_alloca = self.builder.build_alloca(arr_type, "vec_elems")?;
                for (i, arg_ssa) in args.iter().enumerate() {
                    let (TypeRep { ty: arg_ty, rep: arg_rep }, arg_val) = self.lookup_ssa_id_with_type(arg_ssa)?;
                    let (arg_ty, arg_rep, arg_val) = (arg_ty.clone(), *arg_rep, *arg_val);
                    let arg_ptr = self.box_value_by_type(&arg_ty, arg_rep, arg_val)?;
                    let gep = unsafe {
                        self.builder.build_gep(arr_type, arr_alloca, &[
                            self.ctx.i64_type().const_zero(),
                            self.ctx.i64_type().const_int(i as u64, false),
                        ], &format!("vecnew_elem_{}", i))?
                    };
                    self.builder.build_store(gep, arg_ptr)?;
                }
                Ok(self.builder.build_call(
                    self.rt.runtime_vector_new_fn, &[arr_alloca.into(), count_val.into()], "vec_new"
                )?.try_as_basic_value().basic().ok_or(anyhow!("runtime_vector_new returned void"))?)
            },
            Operator::VectorGet => {
                // (nth vec idx) -> element
                if args.len() != 2 { bail!("VectorGet expects 2 args (vec, index)"); }
                let vec_val = *self.lookup_ssa_id(&args[0])?;
                let idx_val = *self.lookup_ssa_id(&args[1])?;
                let idx_i64 = if idx_val.is_int_value() {
                    idx_val.into_int_value()
                } else {
                    self.unbox_int(idx_val.into_pointer_value())?
                };
                Ok(self.builder.build_call(
                    self.rt.runtime_vector_get_fn, &[vec_val.into(), idx_i64.into()], "vec_get"
                )?.try_as_basic_value().basic().ok_or(anyhow!("runtime_vector_get returned void"))?)
            },
            Operator::VectorSet => {
                // (assoc vec idx val) -> new vec
                if args.len() != 3 { bail!("VectorSet expects 3 args (vec, index, value)"); }
                let vec_val = *self.lookup_ssa_id(&args[0])?;
                let idx_val = *self.lookup_ssa_id(&args[1])?;
                let new_val = *self.lookup_ssa_id(&args[2])?;
                let idx_i64 = if idx_val.is_int_value() {
                    idx_val.into_int_value()
                } else {
                    self.unbox_int(idx_val.into_pointer_value())?
                };
                let new_ptr = if new_val.is_pointer_value() {
                    new_val.into_pointer_value()
                } else {
                    self.box_int(new_val.into_int_value())?
                };
                Ok(self.builder.build_call(
                    self.rt.runtime_vector_set_fn, &[vec_val.into(), idx_i64.into(), new_ptr.into()], "vec_set"
                )?.try_as_basic_value().basic().ok_or(anyhow!("runtime_vector_set returned void"))?)
            },
            Operator::VectorLen => {
                // (count vec) -> int
                if args.len() != 1 { bail!("VectorLen expects 1 arg (vec)"); }
                let vec_val = *self.lookup_ssa_id(&args[0])?;
                Ok(self.builder.build_call(
                    self.rt.runtime_vector_len_fn, &[vec_val.into()], "vec_len"
                )?.try_as_basic_value().basic().ok_or(anyhow!("runtime_vector_len returned void"))?)
            },
            Operator::VectorPush => {
                if args.len() != 2 { bail!("VectorPush expects 2 args (vec, val)"); }
                let vec_val = *self.lookup_ssa_id(&args[0])?;
                let elem_ptr = self.boxed_operand(&args[1])?;
                Ok(self.builder.build_call(self.rt.runtime_vector_push_fn, &[vec_val.into(), elem_ptr.into()], "vec_push")?
                    .try_as_basic_value().basic().ok_or(anyhow!("vec_push void"))?)
            },
            Operator::MapNew => {
                let count = args.len() / 2;
                let count_val = self.ctx.i64_type().const_int(count as u64, false);
                let keys_arr_type = self.ptr_type.array_type(count as u32);
                let vals_arr_type = self.ptr_type.array_type(count as u32);
                let keys_alloca = self.builder.build_alloca(keys_arr_type, "map_keys")?;
                let vals_alloca = self.builder.build_alloca(vals_arr_type, "map_vals")?;
                for i in 0..count {
                    let k_ptr = self.boxed_operand(&args[i * 2])?;
                    let v_ptr = self.boxed_operand(&args[i * 2 + 1])?;
                    let k_gep = unsafe { self.builder.build_gep(keys_arr_type, keys_alloca, &[self.ctx.i64_type().const_zero(), self.ctx.i64_type().const_int(i as u64, false)], &format!("map_k_{}", i))? };
                    let v_gep = unsafe { self.builder.build_gep(vals_arr_type, vals_alloca, &[self.ctx.i64_type().const_zero(), self.ctx.i64_type().const_int(i as u64, false)], &format!("map_v_{}", i))? };
                    self.builder.build_store(k_gep, k_ptr)?;
                    self.builder.build_store(v_gep, v_ptr)?;
                }
                Ok(self.builder.build_call(self.rt.runtime_map_new_fn, &[keys_alloca.into(), vals_alloca.into(), count_val.into()], "map_new")?
                    .try_as_basic_value().basic().ok_or(anyhow!("map_new void"))?)
            },
            Operator::MapGet => {
                if args.len() != 2 { bail!("MapGet expects 2 args (map, key)"); }
                let map_val = *self.lookup_ssa_id(&args[0])?;
                let key_ptr = self.boxed_operand(&args[1])?;
                Ok(self.builder.build_call(self.rt.runtime_map_get_fn, &[map_val.into(), key_ptr.into()], "map_get")?
                    .try_as_basic_value().basic().ok_or(anyhow!("map_get void"))?)
            },
            Operator::MapAssoc => {
                if args.len() != 3 { bail!("MapAssoc expects 3 args (map, key, val)"); }
                let map_val = *self.lookup_ssa_id(&args[0])?;
                let key_ptr = self.boxed_operand(&args[1])?;
                let val_ptr = self.boxed_operand(&args[2])?;
                Ok(self.builder.build_call(self.rt.runtime_map_assoc_fn, &[map_val.into(), key_ptr.into(), val_ptr.into()], "map_assoc")?
                    .try_as_basic_value().basic().ok_or(anyhow!("map_assoc void"))?)
            },
            Operator::MapDissoc => {
                if args.len() != 2 { bail!("MapDissoc expects 2 args (map, key)"); }
                let map_val = *self.lookup_ssa_id(&args[0])?;
                let key_ptr = self.boxed_operand(&args[1])?;
                Ok(self.builder.build_call(self.rt.runtime_map_dissoc_fn, &[map_val.into(), key_ptr.into()], "map_dissoc")?
                    .try_as_basic_value().basic().ok_or(anyhow!("map_dissoc void"))?)
            },
            Operator::MapContains => {
                if args.len() != 2 { bail!("MapContains expects 2 args (map, key)"); }
                let map_val = *self.lookup_ssa_id(&args[0])?;
                let key_ptr = self.boxed_operand(&args[1])?;
                Ok(self.builder.build_call(self.rt.runtime_map_contains_fn, &[map_val.into(), key_ptr.into()], "map_contains")?
                    .try_as_basic_value().basic().ok_or(anyhow!("map_contains void"))?)
            },
            Operator::MapKeys => {
                if args.len() != 1 { bail!("MapKeys expects 1 arg (map)"); }
                let map_val = *self.lookup_ssa_id(&args[0])?;
                Ok(self.builder.build_call(self.rt.runtime_map_keys_fn, &[map_val.into()], "map_keys")?
                    .try_as_basic_value().basic().ok_or(anyhow!("map_keys void"))?)
            },
            Operator::MapVals => {
                if args.len() != 1 { bail!("MapVals expects 1 arg (map)"); }
                let map_val = *self.lookup_ssa_id(&args[0])?;
                Ok(self.builder.build_call(self.rt.runtime_map_vals_fn, &[map_val.into()], "map_vals")?
                    .try_as_basic_value().basic().ok_or(anyhow!("map_vals void"))?)
            },
            Operator::MapLen => {
                if args.len() != 1 { bail!("MapLen expects 1 arg (map)"); }
                let map_val = *self.lookup_ssa_id(&args[0])?;
                Ok(self.builder.build_call(self.rt.runtime_map_len_fn, &[map_val.into()], "map_len")?
                    .try_as_basic_value().basic().ok_or(anyhow!("map_len void"))?)
            },
            Operator::MapMerge => {
                if args.len() != 2 { bail!("MapMerge expects 2 args (map1, map2)"); }
                let m1 = *self.lookup_ssa_id(&args[0])?;
                let m2 = *self.lookup_ssa_id(&args[1])?;
                Ok(self.builder.build_call(self.rt.runtime_map_merge_fn, &[m1.into(), m2.into()], "map_merge")?
                    .try_as_basic_value().basic().ok_or(anyhow!("map_merge void"))?)
            },
            Operator::SetNew => {
                let count = args.len();
                let count_val = self.ctx.i64_type().const_int(count as u64, false);
                let arr_type = self.ptr_type.array_type(count as u32);
                let arr_alloca = self.builder.build_alloca(arr_type, "set_elems")?;
                for (i, arg_ssa) in args.iter().enumerate() {
                    let arg_ptr = self.boxed_operand(arg_ssa)?;
                    let gep = unsafe { self.builder.build_gep(arr_type, arr_alloca, &[self.ctx.i64_type().const_zero(), self.ctx.i64_type().const_int(i as u64, false)], &format!("set_elem_{}", i))? };
                    self.builder.build_store(gep, arg_ptr)?;
                }
                Ok(self.builder.build_call(self.rt.runtime_set_new_fn, &[arr_alloca.into(), count_val.into()], "set_new")?
                    .try_as_basic_value().basic().ok_or(anyhow!("set_new void"))?)
            },
            Operator::SetContains => {
                if args.len() != 2 { bail!("SetContains expects 2 args (set, elem)"); }
                let set_val = *self.lookup_ssa_id(&args[0])?;
                let elem_ptr = self.boxed_operand(&args[1])?;
                Ok(self.builder.build_call(self.rt.runtime_set_contains_fn, &[set_val.into(), elem_ptr.into()], "set_contains")?
                    .try_as_basic_value().basic().ok_or(anyhow!("set_contains void"))?)
            },
            Operator::SetAdd => {
                if args.len() != 2 { bail!("SetAdd expects 2 args (set, elem)"); }
                let set_val = *self.lookup_ssa_id(&args[0])?;
                let elem_ptr = self.boxed_operand(&args[1])?;
                Ok(self.builder.build_call(self.rt.runtime_set_add_fn, &[set_val.into(), elem_ptr.into()], "set_add")?
                    .try_as_basic_value().basic().ok_or(anyhow!("set_add void"))?)
            },
            Operator::SetRemove => {
                if args.len() != 2 { bail!("SetRemove expects 2 args (set, elem)"); }
                let set_val = *self.lookup_ssa_id(&args[0])?;
                let elem_ptr = self.boxed_operand(&args[1])?;
                Ok(self.builder.build_call(self.rt.runtime_set_remove_fn, &[set_val.into(), elem_ptr.into()], "set_remove")?
                    .try_as_basic_value().basic().ok_or(anyhow!("set_remove void"))?)
            },
            Operator::SetUnion => {
                if args.len() != 2 { bail!("SetUnion expects 2 args"); }
                let s1 = *self.lookup_ssa_id(&args[0])?;
                let s2 = *self.lookup_ssa_id(&args[1])?;
                Ok(self.builder.build_call(self.rt.runtime_set_union_fn, &[s1.into(), s2.into()], "set_union")?
                    .try_as_basic_value().basic().ok_or(anyhow!("set_union void"))?)
            },
            Operator::SetIntersection => {
                if args.len() != 2 { bail!("SetIntersection expects 2 args"); }
                let s1 = *self.lookup_ssa_id(&args[0])?;
                let s2 = *self.lookup_ssa_id(&args[1])?;
                Ok(self.builder.build_call(self.rt.runtime_set_intersection_fn, &[s1.into(), s2.into()], "set_intersection")?
                    .try_as_basic_value().basic().ok_or(anyhow!("set_intersection void"))?)
            },
            Operator::SetDifference => {
                if args.len() != 2 { bail!("SetDifference expects 2 args"); }
                let s1 = *self.lookup_ssa_id(&args[0])?;
                let s2 = *self.lookup_ssa_id(&args[1])?;
                Ok(self.builder.build_call(self.rt.runtime_set_difference_fn, &[s1.into(), s2.into()], "set_difference")?
                    .try_as_basic_value().basic().ok_or(anyhow!("set_difference void"))?)
            },
            Operator::SetLen => {
                if args.len() != 1 { bail!("SetLen expects 1 arg (set)"); }
                let set_val = *self.lookup_ssa_id(&args[0])?;
                Ok(self.builder.build_call(self.rt.runtime_set_len_fn, &[set_val.into()], "set_len")?
                    .try_as_basic_value().basic().ok_or(anyhow!("set_len void"))?)
            },
            Operator::StringConcat => todo!(),
            Operator::StringLen => todo!(),

            // Polymorphic collection operations — all go through runtime dispatch
            // The defaulted arities (§3.1). Placed BEFORE the bare arms so
            // the arity, not the operator, picks the runtime entry point.
            Operator::Nth | Operator::Get | Operator::CharAt if args.len() == 3 => {
                let a0 = self.ensure_boxed(&args[0])?;
                let a1 = self.ensure_boxed(&args[1])?;
                let dflt = self.ensure_boxed(&args[2])?;
                let (func, name) = match op {
                    Operator::Nth => (self.rt.runtime_poly_nth_default_fn, "nth_default"),
                    Operator::Get => (self.rt.runtime_poly_get_default_fn, "get_default"),
                    Operator::CharAt => (self.rt.runtime_char_at_default_fn, "char_at_default"),
                    _ => unreachable!(),
                };
                Ok(self.builder.build_call(func, &[a0.into(), a1.into(), dflt.into()], name)?
                    .try_as_basic_value().basic()
                    .ok_or(anyhow!("{name} returned void"))?)
            }
            Operator::EmptyQ => {
                if args.len() != 1 { bail!("empty? expects 1 argument"); }
                let coll = self.ensure_boxed(&args[0])?;
                let raw = self.builder
                    .build_call(self.rt.runtime_poly_empty_q_fn, &[coll.into()], "empty_q")?
                    .try_as_basic_value().basic()
                    .ok_or(anyhow!("runtime_poly_empty_q returned void"))?;
                let bit = self.builder.build_int_compare(
                    IntPredicate::NE,
                    raw.into_int_value(),
                    self.ctx.i64_type().const_zero(),
                    "empty_q_bit")?;
                Ok(self.box_bool(bit)?.into())
            }
            Operator::Count | Operator::First | Operator::Rest | Operator::Seq => {
                let coll = self.ensure_boxed(&args[0])?;
                let func = match op {
                    Operator::Count => self.rt.runtime_poly_count_fn,
                    Operator::First => self.rt.runtime_poly_first_fn,
                    Operator::Rest => self.rt.runtime_poly_rest_fn,
                    Operator::Seq => self.rt.runtime_poly_seq_fn,
                    _ => unreachable!(),
                };
                let name = match op {
                    Operator::Count => "count",
                    Operator::First => "first",
                    Operator::Rest => "rest",
                    Operator::Seq => "seq",
                    _ => unreachable!(),
                };
                Ok(self.builder.build_call(func, &[coll.into()], name)?
                    .try_as_basic_value().basic().ok_or(anyhow!("{} returned void", name))?)
            }
            Operator::TypeName => {
                if args.len() != 1 { bail!("type expects 1 argument"); }
                let v = self.ensure_boxed(&args[0])?;
                Ok(self.builder.build_call(self.rt.runtime_type_keyword_fn, &[v.into()], "type_kw")?
                    .try_as_basic_value().basic().ok_or(anyhow!("runtime_type_keyword returned void"))?)
            }
            Operator::CharInt => {
                if args.len() != 1 { bail!("char-int expects 1 argument"); }
                let c = self.ensure_boxed(&args[0])?;
                Ok(self.builder.build_call(self.rt.runtime_char_int_fn, &[c.into()], "char_int")?
                    .try_as_basic_value().basic().ok_or(anyhow!("runtime_char_int returned void"))?)
            }
            Operator::Get | Operator::Nth | Operator::Conj | Operator::ContainsQ
            | Operator::CharAt => {
                let a0 = self.ensure_boxed(&args[0])?;
                let a1 = self.ensure_boxed(&args[1])?;
                let func = match op {
                    Operator::Get => self.rt.runtime_poly_get_fn,
                    Operator::Nth => self.rt.runtime_poly_nth_fn,
                    Operator::Conj => self.rt.runtime_poly_conj_fn,
                    Operator::ContainsQ => self.rt.runtime_poly_contains_fn,
                    Operator::CharAt => self.rt.runtime_char_at_fn,
                    _ => unreachable!(),
                };
                let name = match op {
                    Operator::Get => "get",
                    Operator::Nth => "nth",
                    Operator::Conj => "conj",
                    Operator::CharAt => "char_at",
                    Operator::ContainsQ => "contains_q",
                    _ => unreachable!(),
                };
                Ok(self.builder.build_call(func, &[a0.into(), a1.into()], name)?
                    .try_as_basic_value().basic().ok_or(anyhow!("{} returned void", name))?)
            }
            Operator::Assoc => {
                let coll = self.ensure_boxed(&args[0])?;
                let key = self.ensure_boxed(&args[1])?;
                let val = self.ensure_boxed(&args[2])?;
                Ok(self.builder.build_call(self.rt.runtime_poly_assoc_fn, &[coll.into(), key.into(), val.into()], "assoc")?
                    .try_as_basic_value().basic().ok_or(anyhow!("assoc returned void"))?)
            }

        }
    }

    fn emit_constant(&mut self, c: &Constant ) -> Result<BasicValueEnum<'ctx>> {
        match c {
            Constant::Int(i) => Ok(self.ctx.i64_type().const_int(*i as u64, true).into()),
            Constant::Float(f) => Ok(self.ctx.f64_type().const_float(*f).into()),
            Constant::Char(c) => Ok(self.ctx.i64_type().const_int(*c as u64, false).into()),
            Constant::Bool(b) => Ok(self.ctx.bool_type().const_int(*b as u64, false).into()),
            Constant::String(str) =>  self.box_string(str).map(|r| r.into()),
            Constant::Unit => self.box_nil().map(|p| p.into()), // Could use a null pointer, but really hate the idea and unsure we really have unit types
            Constant::Nil => self.box_nil().map(|p| p.into()),
            Constant::EmptyList => Ok(self.builder
                .build_call(self.rt.runtime_empty_list_fn, &[], "empty_list")?
                .try_as_basic_value().basic()
                .ok_or(anyhow!("runtime_empty_list returned void"))?),
            Constant::Symbol(str) => self.box_symbol(str).map(|r| r.into()),
            Constant::Keyword(str) => self.box_keyword(str).map(|r| r.into()),
        }
    }

    fn emit_string_value(&mut self, str: &str) -> Result<PointerValue<'ctx>>{
        //allocate space for the string itself (null-terminated )
        let str_len = str.len() + 1; //+1 for null
        let str_size = self.ctx.i64_type().const_int(str_len as u64, false);

        let str_ptr = self.alloc_string(str_size)?;

        // Create a global constant for the source string, as it will come from literal values in source code (list "a" )
        // This creates a read-only string in the data section
        let src_str = self.builder.build_global_string_ptr(str, "str_literal")?;

        //Copy the string data using memcpy
        //memcpy(dest, src, size)
        self.builder.build_call(self.rt.memcpy_fn, 
            &[
            str_ptr.into(),
            src_str.as_pointer_value().into(),
            str_size.into() 
        ], "memcpy_call")?;

        Ok(str_ptr)
    }


    fn emit_retain(&mut self, id: &SsaId) -> Result<()> {
        let (TypeRep { rep, .. }, val) = self.lookup_ssa_id_with_type(id)?;
        // Only boxed values are refcounted — native scalars live in registers.
        if *rep == Rep::Native {
            return Ok(());
        }
        self.call_retain(*val)?;
        Ok(())
    }

    fn call_retain(&mut self, val: BasicValueEnum<'ctx>) -> Result<()>{
        self.builder.build_call(self.rt.retain_fn, &[val.into()], "retain_call")?;
        Ok(())
    }

    fn emit_release(&mut self, id: &SsaId) -> Result<()> {
        let (TypeRep { rep, .. }, val) = self.lookup_ssa_id_with_type(id)?;
        // Only boxed values are refcounted — native scalars live in registers.
        if *rep == Rep::Native {
            return Ok(());
        }
        self.call_release(*val)
    }

    // Helper to release a BasicValueEnum directly (for call cleanup)
    fn call_release(&mut self, val: BasicValueEnum<'ctx>) -> Result<()> {
        self.builder.build_call(self.rt.release_fn, &[val.into()], "release_call")?;
        Ok(())
    }

    fn box_lambda(&mut self, function_id: u32, captured_vals_count: usize) -> Result<PointerValue<'ctx>> {
        let closure_val_ptr = self.alloc_closure(function_id, 
            captured_vals_count as u32)?;
        
        Ok(closure_val_ptr)
    }



    /// Like `box_value` but without the retain — used where the
    /// RefCountOptimizer already owns the element's lifetime (collection
    /// construction). Boxed values pass through; native scalars get boxed.
    /// Fetch an operand as a boxed LispVal ptr, boxing a native value BY ITS
    /// STATIC TYPE. Replaces the pre-Rep-split "if not pointer, box_int" relic
    /// that minted an Int box from any native operand (a native \a key became
    /// 97; a native Bool/Float would corrupt the same way). No retain — the
    /// runtime helpers these feed borrow their arguments.
    fn boxed_operand(&mut self, ssa: &SsaId) -> Result<PointerValue<'ctx>> {
        let (TypeRep { ty, rep }, val) = self.lookup_ssa_id_with_type(ssa)?;
        let (ty, rep, val) = (ty.clone(), *rep, *val);
        self.box_value_by_type(&ty, rep, val)
    }

    fn box_value_by_type(&mut self, ty: &Type, rep: Rep, v: BasicValueEnum<'ctx>) -> Result<PointerValue<'ctx>> {
        match rep {
            Rep::Boxed => Ok(v.into_pointer_value()),
            Rep::Native => match ty {
                Type::Int => self.box_int(v.into_int_value()),
                Type::Float => self.box_float(v.into_float_value()),
                Type::Char => self.box_char(v.into_int_value()),
                Type::Bool => self.box_bool(v.into_int_value()),
                _ => bail!("cannot box native value of type {ty} — no native form exists for it"),
            }
        }
    }

    fn box_float(&mut self, value: FloatValue<'ctx>) -> Result<PointerValue<'ctx>> {
        let new_lisp_val_ptr = self.alloc_lisp_val()?;
        self.lisp_val_set_tag(new_lisp_val_ptr, TAG_FLOAT)?;
        // bit cast float64 to int64
        let bits = self.builder
            .build_bit_cast(value, self.ctx.i64_type(), "f64 bit cast to i64")?;
        self.lisp_val_set_int_data(new_lisp_val_ptr, bits.into_int_value())?;
        Ok(new_lisp_val_ptr)
    }

    fn box_char(&mut self, value: IntValue<'ctx>) -> Result<PointerValue<'ctx>> {
        let new_lisp_val_ptr = self.alloc_lisp_val()?;
        self.lisp_val_set_tag(new_lisp_val_ptr, TAG_CHAR)?;
        // native char is an i64 unicode scalar — store directly
        self.lisp_val_set_int_data(new_lisp_val_ptr, value)?;
        Ok(new_lisp_val_ptr)
    }

    fn box_int(&mut self, value: IntValue<'ctx>) -> Result<PointerValue<'ctx>> {
        let new_lisp_val_ptr = self.alloc_lisp_val()?;
        self.lisp_val_set_tag(new_lisp_val_ptr, TAG_INT)?;
        // value is already i64 — store directly into the i64 data field
        self.lisp_val_set_int_data(new_lisp_val_ptr, value)?;
        Ok(new_lisp_val_ptr)
    }

    fn box_bool(&mut self, value: IntValue<'ctx>) -> Result<PointerValue<'ctx>> {
        // allocate new value on the heap
        let new_lisp_val_ptr = self.alloc_lisp_val()?;
        // set BOOL tag
        self.lisp_val_set_tag(new_lisp_val_ptr, TAG_BOOL)?;

        //same for box_int
        //but first need to extend i32 to i64, as that's the type of data field 
        // build_int_z_extend:        Extends by filling the new high-order bits with zeros. This is for unsigned integers.
        let i64_value = self.builder.build_int_z_extend(value, self.ctx.i64_type(), "extend")?;
        self.lisp_val_set_int_data(new_lisp_val_ptr, i64_value)?;


        Ok(new_lisp_val_ptr)
    }


    fn emit_string(&mut self, value: &str) -> Result<PointerValue<'ctx>> {
        let str_len = value.len() + 1; //+1 for null
        let str_size = self.ctx.i64_type().const_int(str_len as u64, false);

        let str_ptr = self.alloc_string(str_size)?;

        // Create a global constant for the source string, as it will come from literal values in source code (list "a" )
        // This creates a read-only string in the data section
        let src_str = self.builder.build_global_string_ptr(value, "str_literal")?;

        //Copy the string data using memcpy
        //memcpy(dest, src, size)
        self.builder.build_call(self.rt.memcpy_fn, 
            &[
            str_ptr.into(),
            src_str.as_pointer_value().into(),
            str_size.into() 
        ], "memcpy_call")?;
        Ok(src_str.as_pointer_value())
    }

    fn box_string(&mut self, value: &str) -> Result<PointerValue<'ctx>> {
        let new_lisp_val_ptr = self.alloc_lisp_val()?;

        // write STRING_TAG 
        self.lisp_val_set_tag(new_lisp_val_ptr, TAG_STRING)?;


        //allocate space for the string itself (null-terminated )
        let str_len = value.len() + 1; //+1 for null
        let str_size = self.ctx.i64_type().const_int(str_len as u64, false);

        let str_ptr = self.alloc_string(str_size)?;

        // Create a global constant for the source string, as it will come from literal values in source code (list "a" )
        // This creates a read-only string in the data section
        let src_str = self.builder.build_global_string_ptr(value, "str_literal")?;

        //Copy the string data using memcpy
        //memcpy(dest, src, size)
        self.builder.build_call(self.rt.memcpy_fn, 
            &[
            str_ptr.into(),
            src_str.as_pointer_value().into(),
            str_size.into() 
        ], "memcpy_call")?;
        

        // set actual data
        self.lisp_val_set_ptr_data(new_lisp_val_ptr, str_ptr)?;

        Ok(new_lisp_val_ptr)

    }

    fn box_symbol(&mut self, value: &str) -> Result<PointerValue<'ctx>> {
        let new_lisp_val_ptr = self.alloc_lisp_val()?;

        // write STRING_TAG 
        self.lisp_val_set_tag(new_lisp_val_ptr, TAG_SYMBOL)?;


        //allocate space for the string itself (null-terminated )
        let str_len = value.len() + 1; //+1 for null
        let str_size = self.ctx.i64_type().const_int(str_len as u64, false);

        let str_ptr = self.alloc_string(str_size)?;

        // Create a global constant for the source string, as it will come from literal values in source code (list "a" )
        // This creates a read-only string in the data section
        let src_str = self.builder.build_global_string_ptr(value, "str_literal")?;

        //Copy the string data using memcpy
        //memcpy(dest, src, size)
        self.builder.build_call(self.rt.memcpy_fn, 
            &[
            str_ptr.into(),
            src_str.as_pointer_value().into(),
            str_size.into() 
        ], "memcpy_call")?;
        

        // set actual data
        self.lisp_val_set_ptr_data(new_lisp_val_ptr, str_ptr)?;

        Ok(new_lisp_val_ptr)

    }

    fn box_keyword(&mut self, value: &str) -> Result<PointerValue<'ctx>> {
        let new_lisp_val_ptr = self.alloc_lisp_val()?;

        // write STRING_TAG 
        self.lisp_val_set_tag(new_lisp_val_ptr, TAG_KEYWORD)?;


        //allocate space for the string itself (null-terminated )
        let str_len = value.len() + 1; //+1 for null
        let str_size = self.ctx.i64_type().const_int(str_len as u64, false);

        let str_ptr = self.alloc_string(str_size)?;

        // Create a global constant for the source string, as it will come from literal values in source code (list "a" )
        // This creates a read-only string in the data section
        let src_str = self.builder.build_global_string_ptr(value, "str_literal")?;

        //Copy the string data using memcpy
        //memcpy(dest, src, size)
        self.builder.build_call(self.rt.memcpy_fn, 
            &[
            str_ptr.into(),
            src_str.as_pointer_value().into(),
            str_size.into() 
        ], "memcpy_call")?;
        

        // set actual data
        self.lisp_val_set_ptr_data(new_lisp_val_ptr, str_ptr)?;

        Ok(new_lisp_val_ptr)

    }

    fn box_nil(&mut self) -> Result<PointerValue<'ctx>> {
        let new_lisp_val_ptr = self.alloc_lisp_val()?;
        // write NIL_TAG 
        self.lisp_val_set_tag(new_lisp_val_ptr, TAG_NIL)?;

        Ok(new_lisp_val_ptr)
    }

     fn box_list(&mut self, exprs: &[PointerValue<'ctx>]) -> Result<PointerValue<'ctx>> {
        // Build list from right to left so tails can be LispVals:
        // (1 2 3) = cons(1, cons(2, cons(3, ()))).
        //
        // `()` rather than nil, for both roles — it is the answer for `(list)`,
        // which must be the same VALUE as `'()`, and it is the chain
        // terminator, which costs no allocation because the singleton is
        // immortal. Chains built before phase 2 end in a nil LispVal and still
        // compare equal: `is_list_end` is the one definition of the end.
        let mut tail = self.builder
            .build_call(self.rt.runtime_empty_list_fn, &[], "empty_list")?
            .try_as_basic_value().basic()
            .ok_or(anyhow!("runtime_empty_list returned void"))?
            .into_pointer_value();

        // Iterate backwards through elements
        for e in exprs.iter().rev() {
            let cons_cell = self.alloc_cons_cell()?;
            self.cons_set_head(cons_cell, *e)?;
            self.cons_set_tail(cons_cell, tail)?;  // tail is a LispVal

            // Wrap this cons cell in a LispVal for the next iteration
            tail = self.cons_into_lisp_val(cons_cell)?;
        }

        Ok(tail)  // The final tail is the complete list
    }

    fn unbox_int(&mut self, lisp_val_ptr: PointerValue<'ctx>) -> Result<IntValue<'ctx>>  {
        self.lisp_val_check_tag(lisp_val_ptr, TAG_INT)?;
        let int_val = self.lisp_val_data(lisp_val_ptr)?;
        // data field is i64, which is our native int size — no truncation needed
        Ok(int_val)
    }

    fn unbox_char(&mut self, lisp_val_ptr: PointerValue<'ctx>) -> Result<IntValue<'ctx>>  {
        self.lisp_val_check_tag(lisp_val_ptr, TAG_CHAR)?;
        let int_val = self.lisp_val_data(lisp_val_ptr)?;
        Ok(int_val)
    }

    fn unbox_float(&mut self, lisp_val_ptr: PointerValue<'ctx>) -> Result<FloatValue<'ctx>> {
        self.lisp_val_check_tag(lisp_val_ptr, TAG_FLOAT)?;
        let bits = self.lisp_val_data(lisp_val_ptr)?;
        let float_val = self.builder
            .build_bit_cast(bits, self.ctx.f64_type(), "i64 bits to f64")?;
        Ok(float_val.into_float_value())
    }


    fn unbox_bool(&mut self, lisp_val_ptr: PointerValue<'ctx>) -> Result<IntValue<'ctx>>  {
        self.lisp_val_check_tag(lisp_val_ptr, TAG_BOOL)?;
        let int_val = self.lisp_val_data(lisp_val_ptr)?;

        // we still need to truncate i64 to i32
        let value = self.builder.build_int_truncate(int_val, self.ctx.bool_type(), "trunc_i64_i8")?;

        Ok(value)
    }

    fn unbox_string(&mut self, lisp_val_ptr: PointerValue<'ctx>) -> Result<PointerValue<'ctx>> {
        self.lisp_val_check_tag(lisp_val_ptr, TAG_STRING)?;

        let value_ptr = self.lisp_val_data_as_ptr(lisp_val_ptr)?;
        Ok(value_ptr)
    }

    fn unbox_list(&mut self, lisp_val_ptr: PointerValue<'ctx>) -> Result<PointerValue<'ctx>> {
        self.lisp_val_check_tag(lisp_val_ptr, TAG_LIST)?;
        let value_ptr = self.lisp_val_data_as_ptr(lisp_val_ptr)?;
        Ok(value_ptr)

    }

    fn unbox_closure(&mut self, lisp_val_ptr: PointerValue<'ctx>) -> Result<PointerValue<'ctx>> {
        self.lisp_val_check_tag(lisp_val_ptr, TAG_LAMBDA)?;

        let value_ptr = self.lisp_val_data_as_ptr(lisp_val_ptr)?;

        Ok(value_ptr)
    }

    /// Convert an IR `(Type, Rep)` pair to an Inkwell BasicMetadataTypeEnum.
    /// Boxed values are always LispVal ptrs; only Native scalars have a
    /// register form the type selects.
    fn metadata_type(&self, tr: &TypeRep) -> Result<BasicMetadataTypeEnum<'ctx>> {
        Ok(match (tr.rep, &tr.ty) {
            (Rep::Boxed, _) => BasicMetadataTypeEnum::PointerType(self.ptr_type),
            (Rep::Native, Type::Int | Type::Char) => BasicMetadataTypeEnum::IntType(self.ctx.i64_type()),
            (Rep::Native, Type::Float) => BasicMetadataTypeEnum::FloatType(self.ctx.f64_type()),
            (Rep::Native, Type::Bool) => BasicMetadataTypeEnum::IntType(self.ctx.bool_type()),
            (Rep::Native, ty) => {
                bail!("Cannot convert native {} to an LLVM type — no native form exists for it", ty)
            }
        })
    }

    /// Convert an IR `TypeRep` to an Inkwell BasicTypeEnum (for phis, locals).
    fn type_to_basic_type(&self, tr: &TypeRep) -> Result<BasicTypeEnum<'ctx>> {
        Ok(match (tr.rep, &tr.ty) {
            (Rep::Boxed, _) => BasicTypeEnum::PointerType(self.ptr_type),
            (Rep::Native, Type::Int | Type::Char) => BasicTypeEnum::IntType(self.ctx.i64_type()),
            (Rep::Native, Type::Float) => BasicTypeEnum::FloatType(self.ctx.f64_type()),
            (Rep::Native, Type::Bool) => BasicTypeEnum::IntType(self.ctx.bool_type()),
            (Rep::Native, ty) => {
                bail!("Cannot convert native {} to an LLVM type — no native form exists for it", ty)
            }
        })
    }
    
    fn emit_terminator(&mut self, bb: &instructions::BasicBlock, needs_return_boxing: bool) -> Result<InstructionValue<'ctx>> {
        match bb.terminator  {
            Terminator::Return { value } =>   {
                let (TypeRep { ty, rep }, ret_val) = self.lookup_ssa_id_with_type(&value)?;
                let (ty, rep, ret_val) = (ty.clone(), *rep, *ret_val);

                // Box return value if needed:
                // - Entry point functions must return BoxedLispVal per runtime contract
                // - Functions with Any params must return ptr for indirect call ABI compatibility
                let final_ret_val = if needs_return_boxing {
                    self.box_value(ret_val, &ty, rep)?.into()
                } else {
                    ret_val
                };
                // let final_ret_val = ret_val;

                let intr_value = self.builder.build_return(Some(&final_ret_val))?;
                Ok(intr_value)
            },
            Terminator::Jump { target } => {
                let target_bb = self.lookup_block_id(&target)?;
                let instr_value = self.builder.build_unconditional_branch(*target_bb)?;
                Ok(instr_value)
            },
            Terminator::Branch { condition, truthy_block, falsy_block } => {
               let pred_val_int = self.to_truthy(&condition)?;
                let truthy_bb = self.lookup_block_id(&truthy_block)?;
                let falsy_bb = self.lookup_block_id(&falsy_block)?;


                let instr_val = self.builder
                        .build_conditional_branch(pred_val_int, *truthy_bb, *falsy_bb)?;    
                Ok(instr_val)
            },
            Terminator::Unreachable => {  
                let instr_val = self.builder.build_unreachable()?; 
                Ok(instr_val)
            } ,
        }
    }

    fn to_truthy(&mut self, id: &SsaId) -> Result<IntValue<'ctx>> {
          let (TypeRep { ty, rep }, pred_val) = self.lookup_ssa_id_with_type(id)?;
          let rep = *rep;
          match ty {
            // Statically truthy types — regardless of rep (a boxed Int is
            // still an Int, still truthy; a record is never nil/false).
            Type::Int | Type::Float | Type::Char | Type::String | Type::Function { .. }
            // A SumT value is some record variant — records are never
            // nil/false, so a sum-typed value is statically truthy too.
            | Type::Record { .. } | Type::SumT(_) | Type::Array(_) =>
                Ok(self.ctx.bool_type().const_int(1, false)),
            Type::Bool if rep == Rep::Native => Ok(pred_val.into_int_value()),
            // Statically falsy: nil is the one always-false value.
            Type::Nil => Ok(self.ctx.bool_type().const_int(0, false)),
            // Everything boxed with a possibly-falsy runtime value (nil, false):
            // …a protocol-BOUNDED value included. The bound says which methods
            // resolve, never which tag arrived, and nil-punning means a
            // `(Seq T)` may well be nil — so the test is the runtime one.
            // (Reachable since Phase B c3 gives a bounded generic clone real
            // Protocol-typed SSAs; `(if s …)` in such a body lands here.)
            Type::Bool | Type::List(..) | Type::Vector(..) | Type::Map(..) | Type::Set(..)
            | Type::Any | Type::Union(..) | Type::Protocol(..) =>
                self.lisp_val_to_truthy(pred_val.into_pointer_value()),
            Type::Bottom | Type::Numeric | Type::Var(_) => unreachable!(),
        }
    }


    /// Convert any LispVal to a boolean for use in conditionals
    /// Falsy values: nil (tag 4) and false (tag 1 with data=0)
    /// Truthy values: everything else (ints, non-empty strings, lists, lambdas, true)
    fn lisp_val_to_truthy(&mut self, lisp_val_ptr: PointerValue<'ctx>) -> Result<IntValue<'ctx>> {
        let tag = self.lisp_val_tag(lisp_val_ptr)?;

        // Check if tag == TAG_NIL (4)
        let is_nil = self.builder.build_int_compare(
            IntPredicate::EQ,
            tag,
            self.ctx.i8_type().const_int(TAG_NIL as u64, false),
            "is_nil"
        )?;

        // Check if tag == TAG_BOOL (1) AND data == 0
        let is_bool = self.builder.build_int_compare(
            IntPredicate::EQ,
            tag,
            self.ctx.i8_type().const_int(TAG_BOOL as u64, false),
            "is_bool_tag"
        )?;

        let data = self.lisp_val_data(lisp_val_ptr)?;
        let is_zero = self.builder.build_int_compare(
            IntPredicate::EQ,
            data,
            self.ctx.i64_type().const_int(0, false),
            "is_zero_data"
        )?;

        let is_false_bool = self.builder.build_and(is_bool, is_zero, "is_false_bool")?;

        // Falsy if: is_nil OR is_false_bool
        let is_falsy = self.builder.build_or(is_nil, is_false_bool, "is_falsy")?;

        // Truthy is the opposite of falsy
        let is_truthy = self.builder.build_not(is_falsy, "is_truthy")?;

        Ok(is_truthy)
    }

    /// The emitted LLVM value alone — the common case.
    fn lookup_ssa_id(&self, ssa_id: &SsaId) -> Result<&BasicValueEnum<'ctx>> {
        self.ssa_values.get(ssa_id).map(|(_, v)| v).ok_or(anyhow!("Expected SsaId: {} not found!", ssa_id))
    }

    /// The value together with the `(Type, Rep)` it was bound with — the
    /// read side of `bind_ssa`. Only for the ops that must branch on the
    /// representation (boxing, unboxing, ABI reconciliation).
    fn lookup_ssa_id_with_type(&self, ssa_id: &SsaId) -> Result<&(TypeRep, BasicValueEnum<'ctx>)> {
        self.ssa_values.get(ssa_id).ok_or(anyhow!("Expected SsaId: {} not found!", ssa_id))
    }

    /// Bind an emitted LLVM value to its SSA slot, carrying the dest's declared
    /// `(Type, Rep)` across verbatim. Always take the rep from the `TypedValue`
    /// — never re-derive it with `Rep::canonical`, or an `Int^boxed` (what
    /// `count`/`first` return) is recorded as an unboxed i64 and the next
    /// `get_int_operand` panics.
    fn bind_ssa(&mut self, dest: &TypedValue, val: impl Into<BasicValueEnum<'ctx>>) {
        self.ssa_values.insert(dest.id, (dest.ty.clone(), val.into()));
    }


    fn lookup_block_id(&self, block_id: &BlockId) -> Result<&BasicBlock<'ctx>> {
        self.basic_blocks.get(block_id).ok_or(anyhow!("Expected BlockId: {} not found!", block_id))
    }


    fn emit_list_car(&mut self, cons_cell_ptr: PointerValue<'ctx>) -> Result<PointerValue<'ctx>> {
        let ptr_type = self.ctx.ptr_type(AddressSpace::default());
        let head_ptr = self.builder.build_struct_gep(self.cons_cell_type, cons_cell_ptr, 0, "cons_cell_head_ptr")?;
        let head_load = self.builder.build_load(ptr_type, 
        head_ptr, "cons_cell_load_head")?;

        Ok(head_load.into_pointer_value())
    }

    fn emit_list_cdr(&mut self, cons_cell_ptr: PointerValue<'ctx>) -> Result<PointerValue<'ctx>> {
        let ptr_type = self.ctx.ptr_type(AddressSpace::default());

        // Tail is now a LispVal (either another list or nil), just load and return it!
        let tail_ptr = self.builder
            .build_struct_gep(self.cons_cell_type, cons_cell_ptr, 1, "cons_cell_tail_ptr")?;
        let tail_lisp_val = self.builder.build_load(ptr_type,
            tail_ptr, "cons_cell_load_tail")?;

        Ok(tail_lisp_val.into_pointer_value())
    }
    
    fn emit_cons(&mut self,new_elem_expr: PointerValue<'ctx>, tail_expr:PointerValue<'ctx>) -> Result<PointerValue<'ctx>> {
        // Since tail is now a LispVal, we can just use tail_expr directly (nil or list)
        let new_cons = self.alloc_cons_cell()?;
        self.cons_set_head(new_cons, new_elem_expr)?;
        self.cons_set_tail(new_cons, tail_expr)?;  // tail_expr is a LispVal (nil or list)

        let result = self.cons_into_lisp_val(new_cons)?;

        // Cons cell now owns references to both new_elem_expr and tail_expr
        // Don't decref them - they're now owned by the cons cell

        Ok(result)
    }

    fn call_alloc_fn(&self, alloc_fn: FunctionValue<'ctx>, args: &[BasicMetadataValueEnum<'ctx>]) -> Result<PointerValue<'ctx>> {
        let ptr = self.builder
            .build_call(alloc_fn,  args, "call_alloc_fn")?.try_as_basic_value()
            .basic()
            .ok_or(anyhow!("Failed to call call_alloc_fn" ))?;
    
        let val_ptr = self.builder
            .build_pointer_cast(ptr.into_pointer_value(), 
                self.ptr_type, 
                "cast_to_ptr")?;
    
         Ok(val_ptr)   
    }
    
    //Allocate a LispVal on the heap and return a pointer to it
    fn alloc_lisp_val(&self) -> Result<PointerValue<'ctx>> {
        let val_ptr = self.call_alloc_fn(self.rt.alloc_lisp_val_fn, &[])?;
    
         Ok(val_ptr)   
    }

    fn alloc_cons_cell(&self) -> Result<PointerValue<'ctx>>  { 
        let val_ptr = self.call_alloc_fn(self.rt.alloc_cons_cell_fn, &[])?;
    
        Ok(val_ptr)   
    }

    fn alloc_closure(&self, function_id: u32, captured_count: u32) -> Result<PointerValue<'ctx>> {
        let function_id = self.ctx.i32_type().const_int(function_id as u64, false);
        let captured_count = self.ctx.i32_type().const_int(captured_count as u64, false);
        let val_ptr = self.call_alloc_fn(self.rt.alloc_closure_val_fn, &[
            function_id.into(),
            captured_count.into()
        ])?;
        Ok(val_ptr)
    }

    fn alloc_string(&self, size: IntValue<'ctx>) -> Result<PointerValue<'ctx>>  { 
        let val_ptr = self.call_alloc_fn(self.rt.alloc_string_fn, &[size.into()])?;
    
        Ok(val_ptr)   
    }



    /// --- Candidates for a separate type (struct) for LispValue related operations, but need access &mut self
    fn lisp_val_tag(&mut self, lisp_val_ptr: PointerValue<'ctx>) -> Result<IntValue<'ctx>> {
        let tag_ptr = self.builder.build_struct_gep(
            self.lisp_val_type,
            lisp_val_ptr,
            0,
            "tag_ptr"
        )?;

        let tag = self.builder.build_load(
            self.ctx.i8_type(),
            tag_ptr, "load_tag")?;


        Ok(tag.into_int_value())
    }

    fn lisp_val_data(&mut self, lisp_val_ptr: PointerValue<'ctx>) -> Result<IntValue<'ctx>> {
        let int_ptr = self.builder.build_struct_gep(self.lisp_val_type, lisp_val_ptr, 1, "data_ptr")?;
        let data = self.builder.build_load(self.ctx.i64_type(), int_ptr, "load_data_ptr_as_int")?
        .into_int_value();
        Ok(data)
    }

    fn lisp_val_data_as_ptr(&mut self, lisp_val_ptr: PointerValue<'ctx>) -> Result<PointerValue<'ctx>> {
        let data = self.lisp_val_data(lisp_val_ptr)?;
        // need to cast that int to pointer for complex types (String, ConsCell etc)
        let data_ptr = self.builder.build_int_to_ptr(data, self.ctx.ptr_type(AddressSpace::default()), "int_data_to_ptr")?;
        Ok(data_ptr)
    }

    fn lisp_val_check_tag(&mut self, lisp_val_ptr: PointerValue<'ctx>, expected_tag: u8) -> Result<()> {
        let tag = self.lisp_val_tag(lisp_val_ptr)?;
        let expected_tag = self.ctx.i8_type().const_int(expected_tag as u64, false);
        let is_ok = self.builder.build_int_compare(IntPredicate::EQ, tag, expected_tag, "is_correct_tag")?;
        let current_fn = self.current_function
            .ok_or(anyhow!("lisp_val_check_tag called without current_function set"))?;

        let ok_bb = self.ctx.append_basic_block(current_fn, "tag_ok");
        let trap_bb = self.ctx.append_basic_block(current_fn, "tag_trap");
        self.builder.build_conditional_branch(is_ok, ok_bb, trap_bb)?;

        // on failed check, record the error, then bail out of current_fn
        self.builder.position_at_end(trap_bb);
        self.builder.build_call(self.rt.type_assert_error_handler_fn, 
            &[tag.into(), expected_tag.into()], 
            "type_assert_fail")?;
        match current_fn.get_type().get_return_type() {
            Some(t) if t.is_pointer_type() => {
                let nil = self.box_nil()?;
                self.builder.build_return(Some(&nil))?;
            }
            Some(t) if t.is_int_type() =>  {
                let zero = t.into_int_type().const_zero();
                self.builder.build_return(Some(&zero))?;
            }
            Some(t) if t.is_float_type() =>  {
                let zero = t.into_float_type().const_zero();
                self.builder.build_return(Some(&zero))?;
            }
            other => bail!("unexpected return type for tag-trap: {other:?}"),
        }

        self.builder.position_at_end(ok_bb);
        // The current IR block split; `ok_bb` is now its exit. Re-point the block
        // map so successor Phis that name this IR block resolve to `ok_bb` (where
        // the unboxed value is defined), not the original pre-split LLVM block.
        if let Some(bid) = self.current_block_id {
            self.basic_blocks.insert(bid, ok_bb);
        }
        Ok(())
    }

    fn lisp_val_set_tag(&mut self, lisp_val_ptr: PointerValue<'ctx>, tag: u8) -> Result<()> {
        // get element pointer (GEP) to the first field of the LispVal struct, i.e. the tag in tagged union
        // build_struct_gep computes the address of the tag field.
        let tag_ptr = self.builder.build_struct_gep(self.lisp_val_type, 
            lisp_val_ptr, 0, "tag_ptr")?;
        // tag value    
        let tag = self.ctx.i8_type().const_int(tag as u64, false);
        // write set tag to 0 on new_lisp_val
        self.builder.build_store(tag_ptr, tag)?;
        Ok(())
    }

    fn lisp_val_set_int_data(&mut self, lisp_val: PointerValue<'ctx>, int_val: IntValue<'ctx>) -> Result<()> {
        //same for actual int value
        let data_ptr = self.builder
            .build_struct_gep(self.lisp_val_type, lisp_val, 1, "data_ptr")?;

        self.builder.build_store(data_ptr, int_val)?;

        Ok(())
    }

    fn lisp_val_set_ptr_data(&mut self, lisp_val: PointerValue<'ctx>, value_ptr: PointerValue<'ctx>) -> Result<()> {
        let data_ptr = self.builder.build_struct_gep(
            self.lisp_val_type,
            lisp_val, 1   , "data_ptr")?;

        // cast our value_ptr to i64 so it can be stored in second field
        let ptr_as_int = self
            .builder
            .build_ptr_to_int(value_ptr, self.ctx.i64_type(), "ptr_to_int")?;
        
        self.builder.build_store(data_ptr, ptr_as_int)?;
        Ok(())
    }

    fn cons_set_head(&mut self, cons_cell: PointerValue<'ctx>, value: PointerValue<'ctx> ) -> Result<()> {
        let head_ptr = self.builder
            .build_struct_gep(self.cons_cell_type, cons_cell, 0, "cons_head_ptr")?;
        self.builder.build_store(head_ptr, value)?;

        Ok(())
    }

    fn cons_set_tail(&mut self, cons_cell: PointerValue<'ctx>, value: PointerValue<'ctx>) -> Result<()> {
        let head_ptr = self.builder
        .build_struct_gep(self.cons_cell_type, cons_cell, 1, "cons_head_ptr")?;
        self.builder.build_store(head_ptr, value)?;

        Ok(())
    }


    fn cons_into_lisp_val(&mut self, value: PointerValue<'ctx>) -> Result<PointerValue<'ctx>> {
        let lisp_val = self.alloc_lisp_val()?;
        // write LIST_TAG 
        self.lisp_val_set_tag(lisp_val, TAG_LIST)?;

        let data_ptr = self.builder
            .build_struct_gep(self.lisp_val_type, lisp_val, 1, "data_ptr")?;
        self.builder.build_store(data_ptr, value)?;

        Ok(lisp_val)
    }
    // ^^ Candidates for a separate type (struct) for LispValue related operations, but need access &mut self

}

#[cfg(target_pointer_width = "64")]
fn cons_cell_ptr_from_data_ptr(addr: i64) -> *const ConsCellLayout {
    use super::runtime::ConsCellLayout;

    let addr: usize = addr as u64 as usize;
    addr as *const ConsCellLayout
}

fn list_val_data_to_str<'a>(addr: i64) -> Option<&'a str> {
    let addr: usize = addr as u64 as usize;
    let data_ptr = addr as *const c_char;
    if data_ptr.is_null() {
        None
    } else {
        let str = unsafe { CStr::from_ptr(data_ptr).to_str().ok()? };
        Some(str)
    }
}

fn lisp_val_to_string(lisp_val_ptr: *mut LispValLayout) -> Result<String> {
    let lisp_val = unsafe { &*lisp_val_ptr };
    match lisp_val.tag {
        TAG_INT => Ok(format!("{}", lisp_val.data)), // Int (i64)
        // {:?} keeps the float distinguishable from Int: 4.0 prints "4.0", not "4"
        TAG_FLOAT => Ok(format!("{:?}", f64::from_bits(lisp_val.data as u64))),
        TAG_CHAR => Ok(crate::parser::char_display(
            char::from_u32(lisp_val.data as u32).unwrap_or('\u{FFFD}'))),
        TAG_BOOL => {
            // Bool - display as true or false
            if lisp_val.data != 0 {
                Ok("true".to_string())
            } else {
                Ok("false".to_string())
            }
        }
        TAG_STRING | TAG_SYMBOL => {
            let str_ptr = list_val_data_to_str(lisp_val.data)
                .ok_or(anyhow!("Failed to read String out of lisp_val"))?;
            Ok(str_ptr.to_string())
        }
        TAG_KEYWORD => {
            let str_ptr = list_val_data_to_str(lisp_val.data)
                .ok_or(anyhow!("Failed to read String out of lisp_val"))?;
            Ok(format!(":{}", str_ptr))
        }
        TAG_LIST => {
            // TODO write a Rust Iterator impl for this !!
            let cons_cell = cons_cell_ptr_from_data_ptr(lisp_val.data);
            let mut cons_cell_maybe = unsafe { cons_cell.as_ref() };
            let mut list_contents = vec![];
            // Mirrors `runtime::lisp_val_to_display_string`: an improper tail
            // prints in dotted notation instead of being silently dropped.
            let mut improper_tail: Option<*mut LispValLayout> = None;
            while let Some(cons_cell_ref) = cons_cell_maybe {
                let current_str = lisp_val_to_string(cons_cell_ref.head)?;
                list_contents.push(current_str);

                // Tail is now a LispVal, check if it's another list or nil
                let tail_lisp_val = unsafe { cons_cell_ref.tail.as_ref() };
                if let Some(tail_val) = tail_lisp_val {
                    if tail_val.tag == TAG_LIST {
                        // Extract the cons cell from the tail LispVal
                        let next_cons_cell = cons_cell_ptr_from_data_ptr(tail_val.data);
                        cons_cell_maybe = unsafe { next_cons_cell.as_ref() };
                    } else {
                        if tail_val.tag != TAG_NIL {
                            improper_tail = Some(cons_cell_ref.tail);
                        }
                        cons_cell_maybe = None;
                    }
                } else {
                    cons_cell_maybe = None;
                }
            }

            match improper_tail {
                Some(tail) => Ok(format!("({} . {})", list_contents.join(" "),
                                         lisp_val_to_string(tail)?)),
                None => Ok(format!("({})", list_contents.join(" "))),
            }
        }
        TAG_NIL => Ok("nil".to_string()),
        TAG_LAMBDA => Ok("#<lambda>".to_string()), // Lambda
        TAG_VECTOR => {
            let vec = unsafe { &*(lisp_val.data as *const runtime::TlVector) };
            let elems: Result<Vec<String>> = vec.0.iter().map(|e| lisp_val_to_string(e.ptr())).collect();
            Ok(format!("[{}]", elems?.join(" ")))
        }
        TAG_MAP => {
            let map = unsafe { &*(lisp_val.data as *const runtime::TlMap) };
            let pairs: Result<Vec<String>> = map.0.iter().map(|(k, v)| {
                let key_str = match k {
                    runtime::MapKey::Int(i) => format!("{}", i),
                    runtime::MapKey::Bool(b) => if *b { "true".to_string() } else { "false".to_string() },
                    runtime::MapKey::Char(c) => crate::parser::char_display(*c),
                    runtime::MapKey::String(s) => format!("\"{}\"", s),
                    runtime::MapKey::Keyword(s) => format!(":{}", s),
                };
                let val_str = lisp_val_to_string(v.ptr())?;
                Ok(format!("{} {}", key_str, val_str))
            }).collect();
            Ok(format!("{{{}}}", pairs?.join(" ")))
        }
        TAG_SET => {
            let set = unsafe { &*(lisp_val.data as *const runtime::TlSet) };
            let elems: Vec<String> = set.0.iter().map(|k| match k {
                runtime::MapKey::Int(i) => format!("{}", i),
                runtime::MapKey::Bool(b) => if *b { "true".to_string() } else { "false".to_string() },
                runtime::MapKey::Char(c) => crate::parser::char_display(*c),
                runtime::MapKey::String(s) => format!("\"{}\"", s),
                runtime::MapKey::Keyword(s) => format!(":{}", s),
            }).collect();
            Ok(format!("#{{{}}}", elems.join(" ")))
        }
        // Records print through the shared display fn — #Point{:x 1 :y 2}
        // when the def table is reachable (the REPL always runs inside an
        // execution window), positional otherwise.
        TAG_RECORD => Ok(runtime::lisp_val_to_display_string(lisp_val_ptr)),
        runtime::TAG_ARRAY => Ok(runtime::lisp_val_to_display_string(lisp_val_ptr)),
        _ => bail!(
            "Returning other LispVal types not implemented yet, found: {}",
            lisp_val.tag
        ),
    }
}

/// Convert a runtime LispValLayout back to an SExpr.
/// Used by macro expansion to get the expansion result as an AST node.
pub fn lisp_val_to_sexpr(lisp_val_ptr: *mut LispValLayout) -> Result<SExpr> {
    let lisp_val = unsafe { &*lisp_val_ptr };
    match lisp_val.tag {
        TAG_INT => Ok(SExpr::Int(lisp_val.data)),
        TAG_FLOAT => Ok(SExpr::Float(f64::from_bits(lisp_val.data as u64))),
        TAG_CHAR => Ok(SExpr::Char(char::from_u32(lisp_val.data as u32).unwrap_or('\u{FFFD}'))),
        TAG_BOOL => Ok(SExpr::Bool(lisp_val.data != 0)),
        TAG_STRING => {
            let str_val = list_val_data_to_str(lisp_val.data)
                .ok_or(anyhow!("Failed to read String out of lisp_val"))?;
            Ok(SExpr::String(str_val.to_string()))
        }
        TAG_SYMBOL => {
            let str_val = list_val_data_to_str(lisp_val.data)
                .ok_or(anyhow!("Failed to read String out of lisp_val"))?;
            // Same guard as Parser::consume_symbol: `/` is a namespace
            // separator only when both sides are non-empty. Without it the
            // bare division operator — which every macro that expands to
            // arithmetic hands back through here — split into ("", "") and
            // interned as the empty-named symbol `core/`, so `(defn q [a b]
            // (/ a b))` compiled to a call on an undefined variable while
            // the unexpanded `(def q (fn [a b] (/ a b)))` worked.
            match str_val.split_once('/') {
                Some((ns, sym)) if !ns.is_empty() && !sym.is_empty() =>
                    Ok(SExpr::qualified_symbol(ns, sym)),
                _ => Ok(SExpr::symbol(str_val)),
            }
        }
        TAG_KEYWORD => {
            let str_val = list_val_data_to_str(lisp_val.data)
                .ok_or(anyhow!("Failed to read String out of lisp_val"))?;
            match str_val.split_once('/') {
                Some((ns, sym)) if !ns.is_empty() && !sym.is_empty() =>
                    Ok(SExpr::qualified_keyword(ns, sym)),
                _ => Ok(SExpr::keyword(str_val)),
            }
        }
        TAG_LIST => {
            let cons_cell = cons_cell_ptr_from_data_ptr(lisp_val.data);
            let mut cons_cell_maybe = unsafe { cons_cell.as_ref() };
            let mut items = vec![];
            while let Some(cons_cell_ref) = cons_cell_maybe {
                items.push(lisp_val_to_sexpr(cons_cell_ref.head)?);
                let tail_lisp_val = unsafe { cons_cell_ref.tail.as_ref() };
                if let Some(tail_val) = tail_lisp_val {
                    if tail_val.tag == TAG_LIST {
                        let next_cons_cell = cons_cell_ptr_from_data_ptr(tail_val.data);
                        cons_cell_maybe = unsafe { next_cons_cell.as_ref() };
                    } else {
                        // `SExpr` has no dotted-pair form, so an improper list
                        // cannot be represented as source. Say so instead of
                        // silently dropping the tail — the truncated form would
                        // expand into subtly wrong code. Improper lists became
                        // writable on 2026-08-11, so this is now reachable from
                        // an ordinary `(cons a b)` in macro output.
                        if tail_val.tag != TAG_NIL {
                            bail!("cannot convert an improper list to source: \
                                   its tail is a {}, and dotted pairs have no \
                                   reader syntax", runtime::tag_name(tail_val.tag));
                        }
                        cons_cell_maybe = None;
                    }
                } else {
                    cons_cell_maybe = None;
                }
            }
            Ok(SExpr::List(items))
        }
        // The `nil` SYMBOL, not an empty list. `SExpr` has no nil variant, and
        // an empty list used to BE nil so this round-tripped harmlessly —
        // phase 2 separated them, and a macro returning nil (`(cond)`, `(or)`,
        // `comment`) was silently yielding `()` instead. `nil` is a special
        // form, so it lowers straight back to `Constant::Nil`.
        TAG_NIL => Ok(SExpr::symbol("nil")),
        TAG_LAMBDA => Ok(SExpr::symbol("#<lambda>")),
        // Records have no syntax; mirror the lambda posture (an opaque symbol)
        // rather than erroring, so a macro that merely passes one through
        // still works. Every tag MUST have an arm here — a missing one broke
        // macros silently when Float landed (fixed 2026-07-29).
        TAG_RECORD => Ok(SExpr::symbol(&format!(
            "#<record:{}>", runtime::runtime_record_type_id(lisp_val_ptr)))),
        runtime::TAG_ARRAY => Ok(SExpr::symbol("#<array>")),
        TAG_VECTOR => {
            let tl_vec = unsafe { &*(lisp_val.data as *const runtime::TlVector) };
            let mut items = vec![];
            for elem in tl_vec.0.iter() {
                items.push(lisp_val_to_sexpr(elem.ptr())?);
            }
            Ok(SExpr::Vector(items))
        }
        TAG_MAP => {
            let tl_map = unsafe { &*(lisp_val.data as *const runtime::TlMap) };
            let mut pairs = vec![];
            for (k, v) in tl_map.0.iter() {
                pairs.push((runtime::map_key_to_sexpr(k), lisp_val_to_sexpr(v.ptr())?));
            }
            Ok(SExpr::Map(pairs))
        }
        TAG_SET => {
            let tl_set = unsafe { &*(lisp_val.data as *const runtime::TlSet) };
            let elems = tl_set.0.iter().map(runtime::map_key_to_sexpr).collect();
            Ok(SExpr::Set(elems))
        }
        _ => bail!("lisp_val_to_sexpr: unsupported tag {}", lisp_val.tag),
    }
}

impl<'ctx> Drop for CodeGen<'ctx> {
    fn drop(&mut self) {
        //Clean up the leaked runtime_env
        unsafe {
            let _ = Box::from_raw(self.runtime_env);
        }
    }
}


