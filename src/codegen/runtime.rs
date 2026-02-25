use std::{alloc::{Layout, alloc, dealloc}, collections::HashMap, mem, ptr, sync::Mutex};
pub mod garbage_collector;

pub const TAG_INT: u8 = 0;
pub const TAG_BOOL: u8 = 1;
pub const TAG_STRING: u8 = 2;
pub const TAG_LIST: u8 = 3;
pub const TAG_NIL: u8 = 4;
pub const TAG_LAMBDA: u8 = 5;

// ┌─────────────────┐
// │ LispVal         │
// ├─────────────────┤
// │ tag: u8         │ ← Type discriminator (0=Int, 1=Bool, 2=String, 3=List, etc.)
// │ data: union {   │
// │   i32           │
// │   bool          │
// │   ptr (String)  │
// │   ptr (List)    │
// │ }               │
// └─────────────────┘

#[repr(C)]
pub struct LispValLayout {
    pub(crate) tag: u8,
    _padding: [u8; 7], // Explicit padding to align the next field to 8 bytes
    pub(crate) data: i64,
    pub refcount: i32,
}

#[repr(C)]
pub struct ConsCellLayout {
    pub(crate) head: *mut LispValLayout,
    pub(crate) tail: *mut LispValLayout, 
}

// LispVal { tag: 6, data: ptr → ClosureLayout, refcount: 1 }
//                               │
//                               ▼
//                     ┌──────────────┬───────────────┬─────────┬─────────┐
//                     │ function_id  │ capture_count │ cap[0]  │ cap[1]  │
//                     │ (u32)        │ (u32)         │ (*LV)   │ (*LV)   │
//                     └──────────────┴───────────────┴─────────┴─────────┘

#[repr(C)]
pub struct ClosureLayout {
    pub(crate) function_id: u32,
    captured_count: u32, // number of captured variables 
    captures: [*mut LispValLayout; 0] // closure env, captured variables 
}

// index of `captures: [*mut LispValLayout; 0]`` in ClosureLayout, 
// if you add more fields, make sure to update it or LLVM will generate bad loads
pub(crate) const CLOSURE_CAPTURES_FIELD_INDEX: u32 = 2;


static RUNTIME_ERROR: Mutex<Option<String>> = Mutex::new(None);

pub fn take_runtime_error() -> Option<String> {
    RUNTIME_ERROR.lock().unwrap().take()
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_get_var(
    env_ptr: *mut std::ffi::c_void,
    symbol_id: u64,
) -> *mut LispValLayout {
    unsafe {
        let slots = &*(env_ptr as *mut Vec<*mut LispValLayout>);
      //  eprintln!("runtime_get_var looking up SymbolId: {:?}", symbol_id);
        if let Some(val) = slots.get(symbol_id as usize) {
            let result = *val;
            if result.is_null() {
                *RUNTIME_ERROR.lock().unwrap() = Some(
                    format!("Error: undefined variable, SymbolId: {}!", symbol_id));
                // return nil (default tag)
                return alloc_lisp_val();
            }
            // Increment refcount - caller owns this reference and will decref when done
            lisp_val_incref(result);
          //  eprintln!("  found: {:?}", result);
            result
        } else {
            *RUNTIME_ERROR.lock().unwrap() = Some(
                format!("Error: undefined variable, SymbolId: {}!", symbol_id));
            // return nil (default tag)
            alloc_lisp_val()
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_set_var(
    env_ptr: *mut std::ffi::c_void,
    symbol_id: u64,
    value_ptr: *mut LispValLayout,
) -> *mut LispValLayout {
    unsafe {
            let slots = &mut *(env_ptr as *mut Vec<*mut LispValLayout>); 
            let slot_index = symbol_id as usize;
            // eprintln!("runtime_set_var setting up SymbolId: {:?}, TAG: {}", slot_index, (*value_ptr).tag);            
            if slot_index >= slots.len() {
                slots.resize(slot_index+1, Default::default());
            }
            if let Some(old_val) = slots.get(slot_index) {
                // cleanup old value
                lisp_val_decref(*old_val);
            } 
            lisp_val_incref(value_ptr);
            slots.insert(slot_index, value_ptr);
            
            value_ptr
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_register_fn(table_ptr: *mut std::ffi::c_void, function_id: u32, fn_ptr: *const u8) {
    unsafe {
        let function_table = &mut *(table_ptr as *mut Vec<*const u8>);
        let id = function_id as usize;
        if id >= function_table.len() {
            function_table.resize((id+1)*2, ptr::null());
        }
        function_table[id] = fn_ptr;
    }
}

#[unsafe(no_mangle)] 
pub extern "C" fn runtime_lookup_fn(table_ptr: *mut std::ffi::c_void, function_id: u32) -> *const u8 {
    unsafe {
        let function_table = &mut *(table_ptr as *mut Vec<*const u8>);
        let id = function_id as usize;
        if id < function_table.len() {
            function_table[id]
        } else {
            ptr::null()
        }
    }
}

/// Dispatch cache: maps (function_id, arg_type_tags...) → specialized fn_ptr.
/// Used by runtime_specialize_and_call to cache JIT-compiled specializations.
pub struct DispatchCache {
    pub cache: HashMap<(u32, Vec<u8>), *const u8>,
}

impl DispatchCache {
    pub fn new() -> Self {
        Self { cache: HashMap::new() }
    }

    pub fn lookup(&self, function_id: u32, arg_tags: &[u8]) -> Option<*const u8> {
        self.cache.get(&(function_id, arg_tags.to_vec())).copied()
    }

    pub fn insert(&mut self, function_id: u32, arg_tags: Vec<u8>, fn_ptr: *const u8) {
        self.cache.insert((function_id, arg_tags), fn_ptr);
    }
}

/// Opaque handle to the JIT compiler, passed to runtime_specialize_and_call.
/// Contains raw pointers to compilation infrastructure.
/// Safety: only valid during JIT execution (set before call, cleared after).
pub struct JitCompilerHandle {
    /// Function that performs specialization. Called on dispatch cache miss.
    /// Args: (handle_ptr, function_id, arg_tags_ptr, arg_count) -> fn_ptr
    pub specialize_fn: Option<fn(*mut std::ffi::c_void, u32, *const u8, u32) -> *const u8>,
    /// Opaque pointer to compiler state (CodeGen)
    pub compiler_ptr: *mut std::ffi::c_void,
}

/// Runtime function called by JIT'd code for indirect calls.
/// Reads type tags from boxed args, checks dispatch cache, and either:
/// - Returns cached specialization (fast path)
/// - Compiles a new specialization via JitCompilerHandle (slow path)
/// - Falls back to all-Any function from function table (if no compiler handle)
///
/// Returns: result of calling the specialized function
#[unsafe(no_mangle)]
pub extern "C" fn runtime_specialize_and_call(
    dispatch_cache_ptr: *mut std::ffi::c_void,
    fn_table_ptr: *mut std::ffi::c_void,
    compiler_handle_ptr: *mut std::ffi::c_void,
    closure_ptr: *mut std::ffi::c_void, // ClosureLayout ptr (env for callee)
    function_id: u32,
    args: *const *mut LispValLayout,
    arg_count: u32,
) -> *mut LispValLayout {
    unsafe {
        let dispatch_cache = &mut *(dispatch_cache_ptr as *mut DispatchCache);
        let count = arg_count as usize;

        // Read type tags from boxed args
        let mut arg_tags = Vec::with_capacity(count);
        for i in 0..count {
            let arg = *args.add(i);
            arg_tags.push((*arg).tag);
        }

        // Check dispatch cache
        let fn_ptr = if let Some(cached) = dispatch_cache.lookup(function_id, &arg_tags) {
            cached
        } else {
            // Try to compile via JitCompilerHandle
            let handle = &*(compiler_handle_ptr as *const JitCompilerHandle);
            let new_fn_ptr = if let Some(specialize) = handle.specialize_fn {
                let ptr = specialize(
                    handle.compiler_ptr,
                    function_id,
                    arg_tags.as_ptr(),
                    arg_count,
                );
                if !ptr.is_null() { ptr } else {
                    runtime_lookup_fn(fn_table_ptr, function_id)
                }
            } else {
                // No compiler handle, fall back to all-Any from function table
                runtime_lookup_fn(fn_table_ptr, function_id)
            };
            // Cache the result for future calls with the same type signature
            if !new_fn_ptr.is_null() {
                dispatch_cache.insert(function_id, arg_tags, new_fn_ptr);
            }
            new_fn_ptr
        };

        if fn_ptr.is_null() {
            *RUNTIME_ERROR.lock().unwrap() = Some(
                format!("runtime_specialize_and_call: no function found for function_id={}", function_id));
            return alloc_lisp_val();
        }

        // Build arg array: [closure_ptr, arg0, arg1, ...]
        // The function expects (env, args...) with all-ptr ABI
        let total_args = 1 + count;
        let mut call_args: Vec<*mut LispValLayout> = Vec::with_capacity(total_args);
        call_args.push(closure_ptr as *mut LispValLayout); // env
        for i in 0..count {
            call_args.push(*args.add(i));
        }

        // Call the function pointer
        // The function has signature: fn(ptr, ptr, ...) -> ptr (all-Any ABI with env)
        // We use a trampoline approach based on arg count
        match count {
            0 => {
                let f: extern "C" fn(*mut LispValLayout) -> *mut LispValLayout =
                    mem::transmute(fn_ptr);
                f(call_args[0])
            }
            1 => {
                let f: extern "C" fn(*mut LispValLayout, *mut LispValLayout) -> *mut LispValLayout =
                    mem::transmute(fn_ptr);
                f(call_args[0], call_args[1])
            }
            2 => {
                let f: extern "C" fn(*mut LispValLayout, *mut LispValLayout, *mut LispValLayout) -> *mut LispValLayout =
                    mem::transmute(fn_ptr);
                f(call_args[0], call_args[1], call_args[2])
            }
            3 => {
                let f: extern "C" fn(*mut LispValLayout, *mut LispValLayout, *mut LispValLayout, *mut LispValLayout) -> *mut LispValLayout =
                    mem::transmute(fn_ptr);
                f(call_args[0], call_args[1], call_args[2], call_args[3])
            }
            4 => {
                let f: extern "C" fn(*mut LispValLayout, *mut LispValLayout, *mut LispValLayout, *mut LispValLayout, *mut LispValLayout) -> *mut LispValLayout =
                    mem::transmute(fn_ptr);
                f(call_args[0], call_args[1], call_args[2], call_args[3], call_args[4])
            }
            _ => {
                *RUNTIME_ERROR.lock().unwrap() = Some(
                    format!("runtime_specialize_and_call: unsupported arg_count={}", arg_count));
                alloc_lisp_val()
            }
        }
    }
}

// Increment reference count on a LispVal
#[unsafe(no_mangle)]
pub extern "C" fn lisp_val_incref(val: *mut LispValLayout) {
    if val.is_null() {
        return;
    }
    unsafe {
        (*val).refcount += 1;
    }
}

// Decrement reference count on LispVal
#[unsafe(no_mangle)]
pub extern "C" fn lisp_val_decref(val: *mut LispValLayout) {
    if val.is_null() {
        return;
    }

    unsafe {
        (*val).refcount -= 1;
        if (*val).refcount <= 0 {
            free_lisp_val(val); // let the val free it's resources
            drop(Box::from_raw(val)); // free the val itself
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn alloc_lisp_val() -> *mut LispValLayout {
    // use our GlobalAllocator
    Box::into_raw(Box::new(LispValLayout {
        tag: TAG_NIL,
        _padding: [0; 7],
        data: 0,
        refcount: 1,
    }))
}

#[unsafe(no_mangle)]
pub extern "C" fn alloc_cons_cell() -> *mut ConsCellLayout {
    Box::into_raw(Box::new(ConsCellLayout { head: ptr::null_mut(), tail: ptr::null_mut() }))
}

#[unsafe(no_mangle)]
pub extern "C" fn alloc_string(len: u64) -> *mut u8 {
    let size = len as usize;

    let mut vec = vec![0u8; size];     // 1. Allocate on heap
    let ptr = vec.as_mut_ptr();        // 2. Get raw pointer
    std::mem::forget(vec);                      // 3. Don't drop vec at the end of this function!
    ptr
}

#[unsafe(no_mangle)]
pub extern "C" fn alloc_closure(function_id: u32, captured_count: u32) -> *mut LispValLayout {
    let count = captured_count as usize;
    let obj_layout  = closure_layout(count);
    let obj_ptr = unsafe { alloc(obj_layout) as *mut ClosureLayout };

    unsafe {
        (*obj_ptr).function_id = function_id;
        (*obj_ptr).captured_count = captured_count;
        ptr::write_bytes((*obj_ptr).captures.as_mut_ptr(), 0, count); // zero out the flat the captures array memory
    }

    let lisp_val = alloc_lisp_val();
    unsafe {
        (*lisp_val).tag = TAG_LAMBDA;
        (*lisp_val).data = obj_ptr as i64;
    }

    lisp_val
}

fn closure_layout(count: usize) -> Layout {
    let size = mem::size_of::<ClosureLayout>() + count * mem::size_of::<*mut LispValLayout>();
    Layout::from_size_align(size, mem::align_of::<ClosureLayout>())
        .expect("runtime::closure_layout: Invalid layout for ClosureLayout")
}

fn free_lisp_val(val: *mut LispValLayout) {
    if val.is_null() {
        return;
    }

    let tag = unsafe { (*val).tag };
    match tag {
        TAG_STRING => {
            unsafe {
                let str_ptr =  (*val).data as *mut u8 ;
                if !str_ptr.is_null() {
                    let _ = std::ffi::CString::from_raw(str_ptr as *mut i8);
                }
                // Note: LispVal wrapper is freed by caller (lisp_val_decref)
            }
        }
        TAG_LIST => {
            unsafe {
                let cons_cell =  (*val).data as *mut ConsCellLayout ;
                if !cons_cell.is_null() {
                    // Decref head and tail (both are LispVals now)
                    let head = (*cons_cell).head;
                    let tail = (*cons_cell).tail;

                    lisp_val_decref(head);
                    lisp_val_decref(tail);  // Tail is now a LispVal, will recursively free if rc=0

                    // Free only this cons cell
                    drop(Box::from_raw(cons_cell));
                }
            }
            // Note: LispVal wrapper is freed by caller (lisp_val_decref)
        }
        TAG_LAMBDA => {
            unsafe {
                let closure =  (*val).data as *mut ClosureLayout ;
                let count =  (*closure).captured_count as usize ;
                for i in 0..count {
                    // walking the captures array, captured_ptr = captured_ptr + 1;
                    let captured_val = (*closure).captures.as_ptr().add(i); 
                    let captured_val = *captured_val ;
                    lisp_val_decref(captured_val);
                }
                dealloc(closure as *mut u8, closure_layout(count));
            }
        }
        TAG_INT | TAG_BOOL | TAG_NIL => {
            // No internal data to free
            // Note: LispVal wrapper is freed by caller (lisp_val_decref)
        }
        _ => {
            panic!("FATAL: Attempted to free LispVal with unknown tag {}", tag);
        }
    }
}


#[unsafe(no_mangle)]
pub extern "C" fn lisp_val_print_refcount(val: *const LispValLayout) {
    if val.is_null() {
        println!("NULL");
        return
    }

    unsafe {
        let v = &*val;
        match v.tag {
            TAG_NIL =>  println!("LispVal(tag={}, refcount={}, data=nil)", v.tag, v.refcount),
            TAG_INT | TAG_BOOL  =>  println!("LispVal(tag={}, refcount={}, data={})", v.tag, v.refcount, v.data),
            TAG_LAMBDA | TAG_LIST |  TAG_STRING =>  println!("LispVal(tag={}, refcount={}, data={:#x})", v.tag, v.refcount, v.data as usize),
            _ => {
                eprintln!("Warning: Unknown tag {} in lval_print_refcount", v.tag);
            }
        }

    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    #[test]
    fn test_alloc_lval() {
        // Test basic allocation
        let val = alloc_lisp_val();
        assert!(!val.is_null(), "alloc_lval should return non-null pointer");

        unsafe {
            assert_eq!((*val).tag, TAG_NIL, "default tag should be TAG_NIL");
            assert_eq!((*val).refcount, 1, "initial refcount should be 1");
            assert_eq!((*val).data, 0, "initial data should be 0");

            // Clean up
            drop(Box::from_raw(val));
        }
    }

    #[test]
    fn test_refcount_incref() {
        let val = alloc_lisp_val();

        unsafe {
            assert_eq!((*val).refcount, 1, "initial refcount should be 1");

            lisp_val_incref(val);
            assert_eq!((*val).refcount, 2, "refcount should be 2 after incref");

            lisp_val_incref(val);
            assert_eq!((*val).refcount, 3, "refcount should be 3 after second incref");

            // Clean up manually (don't use decref to test incref in isolation)
            drop(Box::from_raw(val));
        }
    }

    #[test]
    fn test_refcount_incref_null() {
        // Should not crash on null pointer
        lisp_val_incref(ptr::null_mut());
        // If we get here without crashing, test passes
    }

    #[test]
    fn test_refcount_decref() {
        let val = alloc_lisp_val();

        unsafe {
            (*val).refcount = 3;

            lisp_val_decref(val);
            assert_eq!((*val).refcount, 2, "refcount should be 2 after decref");

            lisp_val_decref(val);
            assert_eq!((*val).refcount, 1, "refcount should be 1 after second decref");

            // This final decref should free the value
            lisp_val_decref(val);
            // Can't test anything after this - val is freed
        }
    }

    #[test]
    fn test_refcount_decref_null() {
        // Should not crash on null pointer
        lisp_val_decref(ptr::null_mut());
        // If we get here without crashing, test passes
    }

    #[test]
    fn test_int_lifecycle() {
        let val = alloc_lisp_val();

        unsafe {
            (*val).tag = TAG_INT;
            (*val).data = 42;

            assert_eq!((*val).tag, TAG_INT);
            assert_eq!((*val).data, 42);
            assert_eq!((*val).refcount, 1);

            // Decref should free it
            lisp_val_decref(val);
        }
    }

    #[test]
    fn test_bool_lifecycle() {
        let val = alloc_lisp_val();

        unsafe {
            (*val).tag = TAG_BOOL;
            (*val).data = 1; // true

            assert_eq!((*val).tag, TAG_BOOL);
            assert_eq!((*val).data, 1);

            lisp_val_decref(val);
        }
    }

    #[test]
    fn test_nil_lifecycle() {
        let val = alloc_lisp_val();

        unsafe {
            (*val).tag = TAG_NIL;
            (*val).data = 0;

            assert_eq!((*val).tag, TAG_NIL);

            lisp_val_decref(val);
        }
    }

    #[test]
    fn test_alloc_cons_cell() {
        let cell = alloc_cons_cell();
        assert!(!cell.is_null(), "alloc_cons_cell should return non-null pointer");

        unsafe {
            assert!((*cell).head.is_null(), "head should be null initially");
            assert!((*cell).tail.is_null(), "tail should be null initially");

            // Clean up
            drop(Box::from_raw(cell));
        }
    }

    #[test]
    fn test_simple_list_lifecycle() {
        // Create a simple list: (42)
        let head_val = alloc_lisp_val();
        unsafe {
            (*head_val).tag = TAG_INT;
            (*head_val).data = 42;
        }

        let cell = alloc_cons_cell();
        unsafe {
            (*cell).head = head_val;
            (*cell).tail = ptr::null_mut();
        }

        let list_val = alloc_lisp_val();
        unsafe {
            (*list_val).tag = TAG_LIST;
            (*list_val).data = cell as i64;

            // Decref should recursively free the list
            lisp_val_decref(list_val);
        }
    }

    #[test]
    fn test_multi_element_list_lifecycle() {
        // Create a list: (1 2 3)

        // Element 1
        let val1 = alloc_lisp_val();
        unsafe {
            (*val1).tag = TAG_INT;
            (*val1).data = 1;
        }

        // Element 2
        let val2 = alloc_lisp_val();
        unsafe {
            (*val2).tag = TAG_INT;
            (*val2).data = 2;
        }

        // Element 3
        let val3 = alloc_lisp_val();
        unsafe {
            (*val3).tag = TAG_INT;
            (*val3).data = 3;
        }

        // Build cons cells from right to left: (1 2 3) = cons(1, cons(2, cons(3, nil)))

        // Create nil for the tail of cell3
        let nil_val = alloc_lisp_val();
        unsafe {
            (*nil_val).tag = TAG_NIL;
            (*nil_val).data = 0;
        }

        // Cell3 with nil tail
        let cell3 = alloc_cons_cell();
        unsafe {
            (*cell3).head = val3;
            (*cell3).tail = nil_val;  // Tail is now a LispVal
        }

        // Wrap cell3 in a LispVal for cell2's tail
        let cell3_lisp_val = alloc_lisp_val();
        unsafe {
            (*cell3_lisp_val).tag = TAG_LIST;
            (*cell3_lisp_val).data = cell3 as i64;
        }

        // Cell2 with cell3_lisp_val as tail
        let cell2 = alloc_cons_cell();
        unsafe {
            (*cell2).head = val2;
            (*cell2).tail = cell3_lisp_val;  // Tail is a LispVal
        }

        // Wrap cell2 in a LispVal for cell1's tail
        let cell2_lisp_val = alloc_lisp_val();
        unsafe {
            (*cell2_lisp_val).tag = TAG_LIST;
            (*cell2_lisp_val).data = cell2 as i64;
        }

        // Cell1 with cell2_lisp_val as tail
        let cell1 = alloc_cons_cell();
        unsafe {
            (*cell1).head = val1;
            (*cell1).tail = cell2_lisp_val;  // Tail is a LispVal
        }

        let list_val = alloc_lisp_val();
        unsafe {
            (*list_val).tag = TAG_LIST;
            (*list_val).data = cell1 as i64;

            // Single decref should clean up entire list
            lisp_val_decref(list_val);
        }
    }

    #[test]
    fn test_alloc_string() {
        let str_ptr = alloc_string(10);
        assert!(!str_ptr.is_null(), "alloc_string should return non-null pointer");

        unsafe {
            // Write some data to verify it works
            for i in 0..9 {
                *str_ptr.add(i) = b'a' + i as u8;
            }
            *str_ptr.add(9) = 0; // null terminator

            // Clean up
            let vec = Vec::from_raw_parts(str_ptr, 10, 10);
            drop(vec);
        }
    }

    #[test]
    fn test_string_lifecycle() {
        // Create a string value
        let c_str = CString::new("hello").unwrap();
        let str_ptr = c_str.into_raw() as *mut u8;

        let val = alloc_lisp_val();
        unsafe {
            (*val).tag = TAG_STRING;
            (*val).data = str_ptr as i64;

            // Decref should free both the LispVal and the string
            lisp_val_decref(val);
        }
    }

    #[test]
    fn test_runtime_get_set_var() {
        let mut env: Vec<*mut LispValLayout> = vec![];
        let env_ptr = &mut env as *mut Vec<*mut LispValLayout> as *mut std::ffi::c_void;

        // Create a value
        let val = alloc_lisp_val();
        unsafe {
            (*val).tag = TAG_INT;
            (*val).data = 42;
        }

        // Set variable
        let symbol_id = 0 as u64;
        runtime_set_var(env_ptr, symbol_id, val);

        // Get variable
        let retrieved = runtime_get_var(env_ptr, symbol_id);
        assert!(!retrieved.is_null(), "retrieved value should not be null");

        unsafe {
            assert_eq!((*retrieved).tag, TAG_INT);
            assert_eq!((*retrieved).data, 42);

            // Clean up
            lisp_val_decref(val);
        }
    }

    #[test]
    fn test_runtime_get_nonexistent_var() {
        let mut env: Vec<*mut LispValLayout> = vec![];
        let env_ptr = &mut env as *mut Vec<*mut LispValLayout> as *mut std::ffi::c_void;

        let symbol_id = 1771 as u64;
        let result = runtime_get_var(env_ptr, symbol_id);

        // Returns nil LispVal (not null) for undefined variables, and sets RUNTIME_ERROR
        assert!(!result.is_null(), "should return a valid nil LispVal, not null");
        unsafe {
            assert_eq!((*result).tag, TAG_NIL, "undefined variable should return nil");
        }
        let err = super::take_runtime_error();
        assert!(err.is_some(), "should set RUNTIME_ERROR for undefined variable");
        assert!(err.unwrap().contains("undefined variable"), "error message should mention undefined variable");

        // Clean up
        unsafe { lisp_val_decref(result); }
    }

    #[test]
    fn test_runtime_var_overwrite() {
        let mut env: Vec<*mut LispValLayout> = vec![];
        let env_ptr = &mut env as *mut Vec<*mut LispValLayout> as *mut std::ffi::c_void;

        // Set initial value
        let val1 = alloc_lisp_val();
        unsafe {
            (*val1).tag = TAG_INT;
            (*val1).data = 42;
        }

        let symbol_id = 17 as u64;
        runtime_set_var(env_ptr, symbol_id, val1);

        // Overwrite with new value
        let val2 = alloc_lisp_val();
        unsafe {
            (*val2).tag = TAG_INT;
            (*val2).data = 100;
        }

        runtime_set_var(env_ptr, symbol_id, val2);

        // Verify new value
        let retrieved = runtime_get_var(env_ptr, symbol_id);
        unsafe {
            assert_eq!((*retrieved).data, 100);

            // Clean up both values
            lisp_val_decref(val1);
            lisp_val_decref(val2);
        }
    }

    #[test]
    fn test_shared_ownership_with_incref() {
        // Simulate two references to the same value
        let val = alloc_lisp_val();
        unsafe {
            (*val).tag = TAG_INT;
            (*val).data = 42;
        }

        // First reference (already has refcount=1)
        // Add second reference
        lisp_val_incref(val);

        unsafe {
            assert_eq!((*val).refcount, 2, "refcount should be 2");
        }

        // First reference drops
        lisp_val_decref(val);

        unsafe {
            assert_eq!((*val).refcount, 1, "refcount should be 1 after first decref");

            // Second reference drops (this should free)
            lisp_val_decref(val);
        }
    }

    #[test]
    fn test_nested_list_with_shared_elements() {
        // Create a shared value
        let shared_val = alloc_lisp_val();
        unsafe {
            (*shared_val).tag = TAG_INT;
            (*shared_val).data = 42;
        }

        // Increase refcount since it will be in two lists
        lisp_val_incref(shared_val);

        // Create first list: (42)
        let cell1 = alloc_cons_cell();
        unsafe {
            (*cell1).head = shared_val;
            (*cell1).tail = ptr::null_mut();
        }

        let list1 = alloc_lisp_val();
        unsafe {
            (*list1).tag = TAG_LIST;
            (*list1).data = cell1 as i64;
        }

        // Create second list: (42)
        let cell2 = alloc_cons_cell();
        unsafe {
            (*cell2).head = shared_val;
            (*cell2).tail = ptr::null_mut();
        }

        let list2 = alloc_lisp_val();
        unsafe {
            (*list2).tag = TAG_LIST;
            (*list2).data = cell2 as i64;
        }

        // Free first list (should decref shared_val but not free it)
        lisp_val_decref(list1);

        // Free second list (should decref and free shared_val)
        lisp_val_decref(list2);
    }

    #[test]
    fn test_lval_print_refcount() {
        // Test that print doesn't crash on various types
        let int_val = alloc_lisp_val();
        unsafe {
            (*int_val).tag = TAG_INT;
            (*int_val).data = 42;
        }
        lisp_val_print_refcount(int_val);
        lisp_val_decref(int_val);

        // Test null
        lisp_val_print_refcount(ptr::null());

        // Test nil
        let nil_val = alloc_lisp_val();
        unsafe {
            (*nil_val).tag = TAG_NIL;
        }
        lisp_val_print_refcount(nil_val);
        lisp_val_decref(nil_val);
    }
}
