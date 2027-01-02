use std::{alloc::{Layout, alloc, dealloc}, cell::RefCell, collections::HashMap, mem, ptr};

use crate::{Tantalisp, codegen::codegen::lisp_val_to_sexpr, ir::{ir_types::{SymbolId, Type, TypeId}, namespaces::TypeDef}, parser::SExpr};
pub mod garbage_collector;
pub mod trap;
use trap::{Trapped, fail, fail_kind, protected, raise, trap, trap_kind};

pub const TAG_INT: u8 = 0;
pub const TAG_BOOL: u8 = 1;
pub const TAG_STRING: u8 = 2;
pub const TAG_LIST: u8 = 3;
pub const TAG_NIL: u8 = 4;
pub const TAG_LAMBDA: u8 = 5;
pub const TAG_VECTOR: u8 = 6;
pub const TAG_MAP: u8 = 7;
pub const TAG_SET: u8 = 8;
pub const TAG_SYMBOL: u8 =  9;
pub const TAG_KEYWORD: u8 =  10;
pub const TAG_FLOAT: u8 = 11;
pub const TAG_PTR: u8 = 12;
/// A mutable cell (`(atom v)`): `data` is the current value's
/// `*mut LispValLayout`, which the cell owns one reference to. `type_id` is
/// zero for a dynamic cell.
pub const TAG_ATOM: u8 = 13;
/// Native array (native-arrays.md): fixed-length contiguous MUTABLE buffer
/// of unboxed scalars — claims the slot ffi.md reserved for TAG_CARRAY
/// because they are the same object. Payload is `*mut ArrayLayout`.
pub const TAG_ARRAY: u8 = 14;
/// Two-level dispatch key for arrays, squeezed into the u8 tag byte the
/// function-spec cache keys on: `200 + elem_tag`. The element type is the
/// whole point — an `Array(Any)`-typed param defeats monomorphization for
/// exactly the code that asked for speed — and unlike a record's unbounded
/// `type_id`, the elem_tag has four values, so the composite fits a byte.
pub const TAG_ARRAY_DISPATCH_BASE: u8 = 200;
pub fn array_dispatch_tag(elem_tag: u8) -> u8 { TAG_ARRAY_DISPATCH_BASE + elem_tag }
/// ONE tag for all user record types (`deftype`); the per-type identity is
/// `RecordLayout.type_id`, the same way TAG_LAMBDA's payload carries
/// `function_id`. See user-defined-types §6.1.
pub const TAG_RECORD: u8 = 15;
pub const TAG_CHAR: u8 = 16;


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
    _pad: [u8; 3],
    /// For a TAG_PTR value: the `defnativestruct` it points at, stored as
    /// `tid + 1` so a zeroed header reads as untyped (a void*). This is the
    /// runtime half of `Type::CPtr(Some(tid))`, as `RecordLayout::type_id`
    /// is of `Type::Record`. Zero for every other tag.
    pub(crate) type_id: u32,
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

// LispVal { tag: 15, data: ptr → RecordLayout, refcount: 1 }
//                               │
//                               ▼
//                     ┌──────────────┬─────────────┬─────────┬─────────┐
//                     │ type_id      │ field_count │ f[0]    │ f[1]    │
//                     │ (u32)        │ (u32)       │ (*LV)   │ (*LV)   │
//                     └──────────────┴─────────────┴─────────┴─────────┘
/// A `deftype` instance — the `ClosureLayout` recipe with `type_id` where
/// `function_id` was. All fields boxed until Phase X (unboxed inline scalars).
#[repr(C)]
pub struct RecordLayout {
    pub(crate) type_id: u32,
    pub(crate) field_count: u32,
    fields: [*mut LispValLayout; 0],
}

// index of `fields` in RecordLayout — update on any field change or LLVM
// will generate bad loads (same discipline as CLOSURE_CAPTURES_FIELD_INDEX).
pub(crate) const RECORD_FIELDS_FIELD_INDEX: u32 = 2;

/// Owning handle to a heap `LispVal` stored inside a collection.
///
/// `Clone` increfs and `Drop` decrefs, so imbl's structural sharing drives
/// refcounting automatically: `imbl::clone()` shares Arc nodes WITHOUT cloning
/// elements (no incref); a persistent update copies only the O(log n) changed
/// path, cloning (increfing) just those elements; and dropping a collection
/// decrefs exactly the elements in its uniquely-owned nodes. This makes
/// structural sharing and refcounting compose correctly — see
/// docs/adr/0001-single-ownership-refcounting.md (Option B).
#[repr(transparent)]
pub struct RcLispVal(pub *mut LispValLayout);

impl RcLispVal {
    /// Adopt an already-owned reference WITHOUT increfing. Used by container
    /// CONSTRUCTORS (VectorNew/MapNew — in `consumes()`), where the optimizer
    /// already Retained the element (or it's a freshly-boxed scalar).
    #[inline]
    pub fn adopt(p: *mut LispValLayout) -> Self {
        RcLispVal(p)
    }
    /// Acquire a NEW owned reference to a borrowed pointer (increfs). Used by
    /// UPDATE ops (push/set/assoc/conj — NOT in `consumes()`, so their args are
    /// borrowed) when storing a borrowed element into the new collection.
    #[inline]
    pub fn acquire(p: *mut LispValLayout) -> Self {
        lisp_val_incref(p);
        RcLispVal(p)
    }
    /// Borrow the raw pointer (no refcount change).
    #[inline]
    pub fn ptr(&self) -> *mut LispValLayout {
        self.0
    }
    /// Hand a NEW owned reference out of the collection (increfs).
    #[inline]
    pub fn share_out(&self) -> *mut LispValLayout {
        lisp_val_incref(self.0);
        self.0
    }
}

impl Clone for RcLispVal {
    fn clone(&self) -> Self {
        lisp_val_incref(self.0);
        RcLispVal(self.0)
    }
}

impl Drop for RcLispVal {
    fn drop(&mut self) {
        lisp_val_decref(self.0);
    }
}

// Immutable collection wrappers (backed by imbl). Elements are RcLispVal so
// refcounting follows imbl's structural sharing (see RcLispVal).
pub struct TlVector(pub imbl::Vector<RcLispVal>);
pub struct TlMap(pub imbl::HashMap<MapKey, RcLispVal>);
pub struct TlSet(pub imbl::HashSet<MapKey>);

// Keys for maps and sets — must be hashable
#[derive(Clone, Hash, Eq, PartialEq, Debug)]
pub enum MapKey {
    Int(i64),
    Bool(bool),
    Char(char),
    String(String),
    Keyword(String),
    /// A symbol by its (possibly namespace-qualified) name: a key of its
    /// own, distinct from the string that spells it.
    Symbol(String),
}

// Safety: collection element pointers are managed by refcounting
unsafe impl Send for RcLispVal {}
unsafe impl Send for TlVector {}
unsafe impl Send for TlMap {}
unsafe impl Send for TlSet {}

// Per-thread runtime error slot. Static-global was a race in parallel tests:
// errors from one JIT instance leaked into another thread's `take_runtime_error`.
// Production REPL is single-threaded so behavior is unchanged.
thread_local! {
    static EXIT: RefCell<Option<Exit>> = const { RefCell::new(None) };
}

/// The non-local exit in progress: what was raised and has not yet reached
/// the frame that takes it.
pub(crate) enum Exit {
    /// A runtime error. `data` is owned, or null.
    Trap { kind: String, message: String, data: *mut LispValLayout },
    /// `(abort-to-prompt tag value)`. Both are owned.
    Abort { tag: *mut LispValLayout, value: *mut LispValLayout },
}

impl Exit {
    fn release(self) {
        match self {
            Exit::Trap { data, .. } => {
                if !data.is_null() {
                    lisp_val_decref(data);
                }
            }
            Exit::Abort { tag, value } => {
                lisp_val_decref(tag);
                lisp_val_decref(value);
            }
        }
    }
}

fn take_exit() -> Option<Exit> {
    EXIT.with(|slot| slot.borrow_mut().take())
}

fn set_exit(exit: Option<Exit>) {
    if let Some(old) = EXIT.with(|slot| slot.replace(exit)) {
        old.release();
    }
}

/// The message of the exit that reached the top level, which ends it.
pub fn take_runtime_error() -> Option<String> {
    let exit = take_exit()?;
    let message = match &exit {
        Exit::Trap { message, .. } => message.clone(),
        Exit::Abort { tag, .. } => format!("abort-to-prompt: no prompt for {} is open", lisp_val_to_display_string(*tag)),
    };
    exit.release();
    Some(message)
}

// The Tantalisp instance active during a JIT execution window, mirrored from
// `JitCompilerHandle.tantalisp_ptr` by `CompilerHandleScope` (set on entry,
// previous value restored on drop, so nested `require` compilation nests
// correctly). Lets runtime helpers that have NO handle parameter — record
// display needs `type_id → name/fields` — reach the def tables. Null outside
// an execution window; every reader must degrade gracefully then.
thread_local! {
    static ACTIVE_TANTALISP: std::cell::Cell<*mut std::ffi::c_void> =
        const { std::cell::Cell::new(std::ptr::null_mut()) };
}

/// Install the active Tantalisp for this thread, returning the previous value
/// so scopes can nest. Called by `CompilerHandleScope` only.
pub(crate) fn set_active_tantalisp(ptr: *mut std::ffi::c_void) -> *mut std::ffi::c_void {
    ACTIVE_TANTALISP.with(|slot| slot.replace(ptr))
}

/// `(name, field names)` of a record type, if a Tantalisp is active and the
/// id is registered. The graceful-degrade read used by display.
fn record_def_info(type_id: u32) -> Option<(String, Vec<String>)> {
    let ptr = ACTIVE_TANTALISP.with(|slot| slot.get());
    if ptr.is_null() {
        return None;
    }
    let tantalisp = unsafe { &*(ptr as *const Tantalisp<'_>) };
    match tantalisp.namespaces.type_def(TypeId(type_id))? {
        TypeDef::Record { name, fields, .. } => Some((
            name.clone(),
            fields.iter().map(|(n, _)| n.clone()).collect(),
        )),
        _ => None,
    }
}

/// The declared type of field `index` of a record type.
fn record_field_type(type_id: u32, index: usize) -> Option<Type> {
    let ptr = ACTIVE_TANTALISP.with(|slot| slot.get());
    if ptr.is_null() {
        return None;
    }
    let tantalisp = unsafe { &*(ptr as *const Tantalisp<'_>) };
    match tantalisp.namespaces.type_def(TypeId(type_id))? {
        TypeDef::Record { fields, .. } => fields.get(index).map(|(_, ty)| ty.clone()),
        _ => None,
    }
}

/// Whether a boxed value is an inhabitant of `ty`, judged by its runtime tag
/// (and record type id). Types with no runtime witness accept anything.
unsafe fn value_fits_type(val: *mut LispValLayout, ty: &Type) -> bool {
    if val.is_null() {
        return true;
    }
    let tag = unsafe { (*val).tag };
    match ty {
        Type::Int => tag == TAG_INT,
        Type::Float => tag == TAG_FLOAT,
        Type::Numeric => tag == TAG_INT || tag == TAG_FLOAT,
        Type::Char => tag == TAG_CHAR,
        Type::Bool => tag == TAG_BOOL,
        Type::String => tag == TAG_STRING,
        Type::Nil => tag == TAG_NIL,
        Type::List(_) => tag == TAG_LIST,
        Type::Vector(_) => tag == TAG_VECTOR,
        Type::Map(_, _) => tag == TAG_MAP,
        Type::Set(_) => tag == TAG_SET,
        Type::Function { .. } => tag == TAG_LAMBDA,
        Type::Atom(_) => tag == TAG_ATOM,
        Type::Array(elem) => tag == TAG_ARRAY && {
            let elem_tag = unsafe { (*((*val).data as *const ArrayLayout)).elem_tag };
            match elem.as_ref() {
                Type::Int => elem_tag == TAG_INT,
                Type::Float => elem_tag == TAG_FLOAT,
                Type::Char => elem_tag == TAG_CHAR,
                Type::Bool => elem_tag == TAG_BOOL,
                _ => true,
            }
        },
        Type::Record { tid, .. } => tag == TAG_RECORD
            && unsafe { (*((*val).data as *const RecordLayout)).type_id } == tid.0,
        Type::Union(members) => members.iter().any(|m| unsafe { value_fits_type(val, m) }),
        _ => true,
    }
}

fn with_article(name: &str) -> String {
    let article = if name.starts_with(['A', 'E', 'I', 'O', 'U']) { "an" } else { "a" };
    format!("{article} {name}")
}

/// A type as an error message names it: a record by its `deftype` name.
fn type_display_name(ty: &Type) -> String {
    match ty {
        Type::Record { tid, .. } => type_def_name(*tid).unwrap_or_else(|| ty.to_string()),
        Type::Atom(elem) => format!("(Atom {})", type_display_name(elem)),
        _ => ty.to_string(),
    }
}

/// What a value is, for an error message: its record name or runtime tag.
unsafe fn value_type_name(val: *mut LispValLayout) -> String {
    if val.is_null() {
        return "Nil".to_string();
    }
    match unsafe { (*val).tag } {
        TAG_RECORD => record_type_name(val).unwrap_or_else(|| "Record".to_string()),
        TAG_ARRAY => format!("Array<{}>", tag_name(unsafe { (*((*val).data as *const ArrayLayout)).elem_tag })),
        tag => tag_name(tag).to_string(),
    }
}

/// The element type a typed atom's header word stands for. `None` for a
/// dynamic cell, and outside an execution window.
fn atom_witness_type(witness: u32) -> Option<Type> {
    if witness == 0 {
        return None;
    }
    let ptr = ACTIVE_TANTALISP.with(|slot| slot.get());
    if ptr.is_null() {
        return None;
    }
    let tantalisp = unsafe { &*(ptr as *const Tantalisp<'_>) };
    tantalisp.atom_type(witness)
}

unsafe fn assoc_field_type_error(type_id: u32, key: *mut LispValLayout, val: *mut LispValLayout, declared: &Type) -> String {
    let key_str = lisp_val_to_display_string(key);
    let type_name = record_def_info(type_id)
        .map(|(n, _)| n)
        .unwrap_or_else(|| format!("#<record:{type_id}>"));
    let declared = match declared {
        Type::Record { tid, .. } => type_def_name(*tid).unwrap_or_else(|| declared.to_string()),
        _ => declared.to_string(),
    };
    let actual = match unsafe { (*val).tag } {
        TAG_RECORD => record_type_name(val).unwrap_or_else(|| "Record".to_string()),
        TAG_ARRAY => format!("Array<{}>", tag_name(unsafe { (*((*val).data as *const ArrayLayout)).elem_tag })),
        tag => tag_name(tag).to_string(),
    };
    format!("cannot assoc {key_str} on {type_name} — the field is declared {declared}, got {actual}")
}

/// The `ns/name` a SymbolId interns as, if a Tantalisp is active. `None`
/// outside an execution window, and the message falls back to the number.
fn symbol_display_name(symbol_id: u64) -> Option<String> {
    let ptr = ACTIVE_TANTALISP.with(|slot| slot.get());
    if ptr.is_null() {
        return None;
    }
    let tantalisp = unsafe { &*(ptr as *const Tantalisp<'_>) };
    tantalisp.namespaces
        .symbol_name(SymbolId(symbol_id as u32))
        .map(str::to_string)
}

// Values currently inside their own `show` call. A show impl that prints or
// strs its own receiver (directly, or through a cycle) would re-enter this
// hook forever; inside a value's own show, that value displays through the
// Rust default form instead. A stack rather than a bool so nested DIFFERENT
// records inside one show impl still display through their own impls.
thread_local! {
    static SHOW_IN_FLIGHT: RefCell<Vec<*mut LispValLayout>> = const { RefCell::new(Vec::new()) };
}

/// Display a record through its user `show` impl (core's Show protocol), if
/// one exists. `None` ⇒ the caller uses the default `#Name{…}` form: outside
/// an execution window, no impl registered for the type, re-entrant call, or
/// the impl failed (logged; a pre-existing pending runtime error survives).
fn record_show_string(val: *mut LispValLayout) -> Option<String> {
    use crate::ir::method_table::{MethodBody, Resolution};

    let ptr = ACTIVE_TANTALISP.with(|slot| slot.get());
    if ptr.is_null() {
        return None;
    }
    if SHOW_IN_FLIGHT.with(|s| s.borrow().contains(&val)) {
        return None;
    }
    let type_id = unsafe {
        let layout = (*val).data as *const RecordLayout;
        if layout.is_null() {
            return None;
        }
        (*layout).type_id
    };

    let (mid, cache_ptr, handle_ptr) = {
        let t = unsafe { &mut *(ptr as *mut Tantalisp) };
        let mid = t.namespaces.resolve_or_intern("core", "show")?;
        let entry = t.namespaces.method_entry(mid)?;
        let rec_type = t.namespaces.record_type(TypeId(type_id));
        // Only a registered Function row counts — no impl means the default
        // form, silently (Show has no catch-all row by design).
        // A record with no row of its own that is a sequence (it has its
        // own `first`) displays as its elements, through `core/seq-show`.
        let mid = match entry.resolve(&[rec_type]) {
            Resolution::One(mi) if matches!(mi.body, MethodBody::Function(_)) => mid,
            _ if is_seq_record(val) => t.namespaces.resolve_or_intern("core", "seq-show")
                .filter(|m| t.namespaces.method_entry(*m).is_some())?,
            _ => return None,
        };
        let crate::Backend::Jit { codegen, .. } = &t.backend else {
            return None;
        };
        let (cache, handle) = codegen.method_dispatch_raw_parts();
        (mid, cache, handle)
    };

    // Guard installed BEFORE the dispatch — the impl body may print/str its
    // receiver. Drop-based pop survives panics unwinding through the call.
    struct InFlight;
    impl Drop for InFlight {
        fn drop(&mut self) {
            SHOW_IN_FLIGHT.with(|s| {
                s.borrow_mut().pop();
            });
        }
    }
    SHOW_IN_FLIGHT.with(|s| s.borrow_mut().push(val));
    let _guard = InFlight;

    // A failure inside show must neither clobber an error already pending in
    // this execution nor leave its own error to poison the NEXT eval's check.
    let prior_exit = take_exit();
    let args = [val];
    let result = unsafe {
        method_dispatch(
            cache_ptr as *mut std::ffi::c_void,
            handle_ptr as *mut std::ffi::c_void,
            mid.0,
            args.as_ptr(),
            1,
        )
    }
    .unwrap_or(std::ptr::null_mut());
    let show_error = take_runtime_error();
    if prior_exit.is_some() {
        set_exit(prior_exit);
    }
    if let Some(e) = show_error {
        eprintln!("show impl for record type {type_id} failed: {e}");
    }

    let shown = unsafe {
        if !result.is_null() && (*result).tag == TAG_STRING {
            let s = (*result).data as *const i8;
            Some(if s.is_null() {
                String::new()
            } else {
                std::ffi::CStr::from_ptr(s).to_string_lossy().into_owned()
            })
        } else {
            None
        }
    };
    if !result.is_null() {
        lisp_val_decref(result);
    }
    shown
}

/// `(satisfies? P x)` — §9.4's open-world membership probe. Answers from the
/// `implements` registry, which records SPECIFIC impls only: a Top-type
/// `(extend-type Any …)` fallback does not make every value satisfy the
/// protocol (Clojure's extend-Object wart, deliberately not reproduced).
/// Nil DOES satisfy the collection protocols — nil-punning gives it real
/// dispatch rows, so the probe agrees with what a call would do.
///
/// Reached through `ACTIVE_TANTALISP` like the record-display hook: no handle
/// parameter, and outside an execution window it degrades to `:false`.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_satisfies(protocol_id: u32, value: *mut LispValLayout) -> *mut LispValLayout {
    let ptr = ACTIVE_TANTALISP.with(|slot| slot.get());
    if ptr.is_null() || value.is_null() {
        return alloc_bool_lisp_val(false);
    }
    let tantalisp = unsafe { &*(ptr as *const Tantalisp<'_>) };
    let nss = &tantalisp.namespaces;
    let answer = match crate::codegen::CodeGen::type_from_method_key(nss, method_type_key(value)) {
        Ok(ty) => nss.implements(&ty, TypeId(protocol_id)).is_some(),
        Err(_) => false,
    };
    alloc_bool_lisp_val(answer)
}


/// Set a runtime error only if none is pending. Used by guards downstream of the
/// original fault so the first, most specific message survives — e.g. calling an
/// undefined function: `runtime_get_var` already set "undefined variable …", and
/// the not-callable guard shouldn't clobber it with a vaguer message.
pub(crate) fn set_runtime_error_if_unset(msg: String) {
    set_trap_if_unset("runtime", msg);
}

pub(crate) fn set_trap_if_unset(kind: &str, message: String) {
    EXIT.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            *slot = Some(Exit::Trap { kind: kind.to_string(), message, data: std::ptr::null_mut() });
        }
    });
}

/// Guard for the indirect-call path: the callee value's tag was not a lambda, so
/// it isn't callable. Record a clean error (without clobbering a more specific
/// pending one) and return nil, so the JIT function returns normally instead of
/// dereferencing a non-closure pointer and segfaulting. The caller surfaces the
/// error via `take_runtime_error` once control returns to the REPL.
#[unsafe(no_mangle)]
pub extern "C" fn value_not_a_function_error_handler(tag: u8) -> *mut LispValLayout {
    trap_kind("not-callable", format!("Error: cannot call a value of type {} — it is not a function", tag_name(tag)));
    alloc_lisp_val()
}

/// The nominal analogue of `type_assert_error_handler`: a RecordGet's
/// receiver was a record of the WRONG type. Same graceful-trap contract —
/// record the error, codegen bails out of the current function.
#[unsafe(no_mangle)]
pub extern "C" fn record_type_error_handler(actual_id: u32, expected_id: u32) {
    let name = |id: u32| record_def_info(id)
        .map(|(n, _)| n)
        .unwrap_or_else(|| format!("#<record:{id}>"));
    let msg = format!(
        "Runtime type error: expected record {}, found {}",
        name(expected_id), name(actual_id));
    trap_kind("type", msg);
}

/// `match`'s fallthrough when no variant arm (and no `_`) matched the
/// scrutinee at runtime. Same graceful contract as the other handlers:
/// record the error — naming what actually arrived when we can — and return
/// a nil box for the match's value slot.
#[unsafe(no_mangle)]
pub extern "C" fn match_no_variant_error_handler(val: *mut LispValLayout) -> *mut LispValLayout {
    let msg = format!("match: no matching variant for {}", match_scrutinee_description(val));
    trap_kind("no-match", msg);
    alloc_nil()
}

fn match_scrutinee_description(val: *mut LispValLayout) -> String {
    if val.is_null() {
        return "a non-record value".to_string();
    }
    let tag = unsafe { (*val).tag };
    if tag == TAG_RECORD {
        let id = runtime_record_type_id(val);
        record_def_info(id)
            .map(|(n, _)| format!("a {n}"))
            .unwrap_or_else(|| format!("#<record:{id}>"))
    } else {
        format!("a non-record value (tag {tag})")
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn type_assert_error_handler(actual_tag: u8, expected_tag: u8) {
    trap_kind("type", format!("Error: type assertion failed — value has tag {actual_tag}, expected tag {expected_tag}"));
}

/// Tag guard for the map-only and set-only primops (core-stdlib.md §9.2h).
/// These helpers cast the receiver's `data` straight to `TlMap`/`TlSet`, so a
/// wrong receiver — `(keys [1 2])`, a record, a lambda — was an immediate
/// SIGSEGV with no message. Same graceful-trap contract as the handlers above:
/// record the error and have the op return nil (0 for the len helpers).
fn receiver_tag_ok(op: &str, ptr: *mut LispValLayout, expected: u8) -> bool {
    let actual = if ptr.is_null() { None } else { Some(unsafe { (*ptr).tag }) };
    if actual == Some(expected) {
        return true;
    }
    let found = actual.map_or("null", tag_name);
    // No "Error: " prefix — the REPL adds one, and `68dccda` shipped these
    // reading "Error: Error: keys: …".
    trap_kind("type", format!("{op}: expected {}, found {found}", with_article(tag_name(expected))));
    false
}

/// An ACCESS operator missed: `(first '())`, `(nth xs 99)`, `(char-at s 99)`.
///
/// Partiality lives in the divergence dimension rather than the value
/// dimension (partial-operations-and-optional-types.md §2), which is what
/// lets `first`/`nth`/`char-at` declare the ELEMENT type honestly instead of
/// `(? T)`. The QUERY operators — `get`, `seq`, `contains?` — keep answering
/// nil, and every one of these has a defaulted arity that opts back out.
///
/// Same graceful contract as `receiver_tag_ok` and `array_bounds_error_handler`
/// (which `aget` has always used): record the error, return nil, and let the
/// REPL surface it after the call returns. Not a process abort — a nil
/// flowing into a concrete dest may trip the checked unbox first, but the
/// FIRST error recorded is this one, and that is what gets reported.
fn access_miss(kind: &str, msg: String) -> *mut LispValLayout {
    trap_kind(kind, msg);
    alloc_lisp_val()
}

/// How many elements a receiver has, for an out-of-range message. O(n) on a
/// list — this is the error path, and a message that names the length is
/// worth a walk that only happens once. The boxed count is dropped again
/// immediately, so it owns nothing by the time the message is built.
fn receiver_len(coll: *mut LispValLayout) -> i64 {
    if coll.is_null() {
        return 0;
    }
    let boxed = runtime_poly_count(coll);
    let n = if boxed.is_null() { 0 } else { unsafe { (*boxed).data } };
    lisp_val_decref(boxed);
    n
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
                trap_kind("undefined", undefined_variable_message(symbol_id));
                // return nil (default tag)
                return alloc_lisp_val();
            }
            // Increment refcount - caller owns this reference and will decref when done
            lisp_val_incref(result);
          //  eprintln!("  found: {:?}", result);
            result
        } else {
            trap_kind("undefined", undefined_variable_message(symbol_id));
            // return nil (default tag)
            alloc_lisp_val()
        }
    }
}

/// Whether `val` is a record of the type `type_id`: 1 or 0.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_is_record_of(val: *mut LispValLayout, type_id: u64) -> u64 {
    unsafe {
        (!val.is_null()
            && (*val).tag == TAG_RECORD
            && (*((*val).data as *const RecordLayout)).type_id as u64 == type_id) as u64
    }
}

/// `runtime_get_var` for a read that was typed from what a top-level `def`
/// was found to hold. Such a read is compiled anew for every form, so the
/// value has that type unless something outside a top-level `def` replaced
/// it; then the read is an error instead of a misread. `expected_type_id` is a record's type id, and
/// `u64::MAX` for anything that is not a record.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_get_var_checked(
    env_ptr: *mut std::ffi::c_void,
    symbol_id: u64,
    expected_tag: u64,
    expected_type_id: u64,
) -> *mut LispValLayout {
    let val = runtime_get_var(env_ptr, symbol_id);
    unsafe {
        let tag = (*val).tag;
        let same = tag as u64 == expected_tag
            && (tag != TAG_RECORD
                || (*((*val).data as *const RecordLayout)).type_id as u64 == expected_type_id);
        if !same {
            let name = symbol_display_name(symbol_id).unwrap_or_else(|| format!("SymbolId {symbol_id}"));
            let now = match tag {
                TAG_RECORD => record_type_name(val).unwrap_or_else(|| "Record".to_string()),
                tag => tag_name(tag).to_string(),
            };
            lisp_val_decref(val);
            trap_kind("type", format!(
                "{name} now holds a value of type {now}, and this code was compiled when it held another type of value. \
                 Redefine the functions that read {name} after redefining it"));
            return alloc_lisp_val();
        }
    }
    val
}

fn undefined_variable_message(symbol_id: u64) -> String {
    match symbol_display_name(symbol_id) {
        Some(name) => format!("Error: undefined variable: {name}!"),
        None => format!("Error: undefined variable, SymbolId: {symbol_id}!"),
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
            // One reference for the slot (the argument is borrowed), and one
            // for the caller: the StoreGlobal dest is an owned value like any
            // other, so a `(def x …)` result can be released by whoever ends
            // up holding it — the REPL after display, or the pass when a `def`
            // inside a `do` goes unused.
            lisp_val_incref(value_ptr);
            slots[slot_index] = value_ptr;
            lisp_val_incref(value_ptr);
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
    /// ORIGINAL function_id → fixed arity, for variadic functions
    /// (`(fn [x & xs] …)`). Consulted by `runtime_specialize_and_call`
    /// BEFORE tag collection: rest args are packed into one list arg, so
    /// callee ABI, dispatch keys, and specialization all see the packed
    /// shape. Per-instance (lives beside the cache) — function ids are
    /// per-CompilationState, so a process-global table would go stale
    /// across Tantalisp instances (every test constructs its own).
    pub vararg_fixed: HashMap<u32, u32>,
    pub fixed_arity: HashMap<u32, u32>,
}

impl DispatchCache {
    pub fn new() -> Self {
        Self { cache: HashMap::new(), vararg_fixed: HashMap::new(), fixed_arity: HashMap::new() }
    }

    pub fn register_vararg(&mut self, function_id: u32, fixed_arity: u32) {
        self.vararg_fixed.insert(function_id, fixed_arity);
    }

    pub fn register_arity(&mut self, function_id: u32, arity: u32) {
        self.fixed_arity.insert(function_id, arity);
    }

    pub fn arity(&self, function_id: u32) -> Option<u32> {
        self.fixed_arity.get(&function_id).copied()
    }

    pub fn vararg_fixed_arity(&self, function_id: u32) -> Option<u32> {
        self.vararg_fixed.get(&function_id).copied()
    }

    pub fn lookup(&self, function_id: u32, arg_tags: &[u8]) -> Option<*const u8> {
        self.cache.get(&(function_id, arg_tags.to_vec())).copied()
    }

    pub fn insert(&mut self, function_id: u32, arg_tags: Vec<u8>, fn_ptr: *const u8) {
        self.cache.insert((function_id, arg_tags), fn_ptr);
    }

    /// Drop negative entries (null fn_ptrs cached after a failed
    /// specialization) so the next eval line gets a fresh attempt — e.g. a
    /// failure caused by a not-yet-defined global stops being permanent once
    /// the user defines it.
    pub fn purge_failures(&mut self) {
        self.cache.retain(|_, fn_ptr| !fn_ptr.is_null());
    }
}

/// Opaque handle to the JIT compiler, passed to runtime_specialize_and_call.
/// Contains raw pointers to compilation infrastructure.
/// Safety: only valid during JIT execution (set before call, cleared after).
pub struct JitCompilerHandle {
    /// Function that performs specialization. Called on dispatch cache miss.
    /// Args: (handle_ptr, function_id, arg_tags_ptr, arg_count) -> fn_ptr
    pub specialize_fn: Option<fn(*mut std::ffi::c_void, u32, *const u8, u32) -> *const u8>,
    /// Method resolution + compile-on-miss for dynamic protocol dispatch
    /// (§9.3). Args: (tantalisp_ptr, method_id, type_keys_ptr, arg_count).
    pub resolve_method_fn: Option<fn(*mut std::ffi::c_void, u32, *const u64, u32) -> *const u8>,
    /// Opaque pointer to Tantalisp; the callbacks and runtime_require reach
    /// the compiler/namespaces through it
    pub tantalisp_ptr: *mut std::ffi::c_void,
}

/// The dynamic-dispatch cache for protocol methods (§9.3) — the
/// `DispatchCache` pattern with a TWO-LEVEL key: per-arg `type_key` is the
/// tag byte, except records dispatch by nominal identity
/// (`TAG_RECORD | type_id << 8`). Negative (null) entries cache resolution
/// failures; the whole cache is cleared per REPL line (an `extend-type` can
/// change what any key resolves to — coarse but correct, refine when
/// profiles complain).
pub struct MethodDispatchCache {
    cache: HashMap<(u32, Vec<u64>), *const u8>,
}

impl MethodDispatchCache {
    pub fn new() -> Self {
        Self { cache: HashMap::new() }
    }
    pub fn lookup(&self, method_id: u32, keys: &[u64]) -> Option<*const u8> {
        self.cache.get(&(method_id, keys.to_vec())).copied()
    }
    pub fn insert(&mut self, method_id: u32, keys: Vec<u64>, fn_ptr: *const u8) {
        self.cache.insert((method_id, keys), fn_ptr);
    }
    pub fn clear(&mut self) {
        self.cache.clear();
    }
}

/// The runtime half of a dispatch key: tag byte, or nominal record identity.
fn method_type_key(arg: *mut LispValLayout) -> u64 {
    unsafe {
        let tag = (*arg).tag;
        if tag == TAG_RECORD {
            let layout = (*arg).data as *const RecordLayout;
            (tag as u64) | (((*layout).type_id as u64) << 8)
        } else if tag == TAG_PTR {
            // The header's `tid + 1` encoding goes through unchanged, so a
            // void* keys as the bare tag and `(extend-type Point …)` sees
            // its own struct pointers.
            (tag as u64) | (((*arg).type_id as u64) << 8)
        } else if tag == TAG_ARRAY {
            // Same two-level shape as records: the payload half is the
            // element tag (bounded — four values).
            let layout = (*arg).data as *const ArrayLayout;
            (tag as u64) | (((*layout).elem_tag as u64) << 8)
        } else {
            tag as u64
        }
    }
}

/// Dynamic protocol dispatch (§9.3): key on `(method_id, per-arg type keys)`,
/// compile-on-miss through `handle.resolve_method_fn`, cache, call. The
/// resolved impl uses the same `(env, args…) -> ptr` all-boxed ABI as
/// `runtime_specialize_and_call`'s clones; env is null (impls that capture
/// enclosing locals are not supported through the dynamic path).
#[unsafe(no_mangle)]
pub extern "C" fn runtime_method_dispatch(
    cache_ptr: *mut std::ffi::c_void,
    compiler_handle_ptr: *mut std::ffi::c_void,
    method_id: u32,
    args: *const *mut LispValLayout,
    arg_count: u32,
) -> *mut LispValLayout {
    or_raise(unsafe { method_dispatch(cache_ptr, compiler_handle_ptr, method_id, args, arg_count) })
}

unsafe fn method_dispatch(
    cache_ptr: *mut std::ffi::c_void,
    compiler_handle_ptr: *mut std::ffi::c_void,
    method_id: u32,
    args: *const *mut LispValLayout,
    arg_count: u32,
) -> Result<*mut LispValLayout, Trapped> {
    trap::check_stack_depth()?;
    unsafe {
        let cache = &mut *(cache_ptr as *mut MethodDispatchCache);
        let count = arg_count as usize;

        let keys: Vec<u64> = (0..count).map(|i| method_type_key(*args.add(i))).collect();

        let fn_ptr = if let Some(cached) = cache.lookup(method_id, &keys) {
            cached
        } else {
            let handle = &*(compiler_handle_ptr as *const JitCompilerHandle);
            let new_ptr = match handle.resolve_method_fn {
                Some(resolve) => resolve(handle.tantalisp_ptr, method_id, keys.as_ptr(), arg_count),
                None => std::ptr::null(),
            };
            cache.insert(method_id, keys, new_ptr);
            new_ptr
        };

        if fn_ptr.is_null() {
            return fail_kind("no-method", format!("no method (id {method_id}) for the runtime argument types"));
        }
        if count > 4 {
            return fail(format!("dynamic method dispatch supports up to 4 arguments, got {count}"));
        }

        // (env, args…) all-ptr ABI — the specialize_and_call transmute ladder.
        let mut call_args: Vec<*mut LispValLayout> = Vec::with_capacity(1 + count);
        call_args.push(std::ptr::null_mut()); // env
        for i in 0..count {
            call_args.push(*args.add(i));
        }
        protected(|| call_all_ptr(fn_ptr, &call_args, None))
    }
}

unsafe fn call_all_ptr(
    fn_ptr: *const u8,
    call_args: &[*mut LispValLayout],
    ffi: Option<&(libffi::middle::Cif, Vec<libffi::middle::Arg<'_>>)>,
) -> *mut LispValLayout {
    unsafe {
        match call_args.len() {
            1 => {
                let f: extern "C" fn(*mut LispValLayout) -> *mut LispValLayout = mem::transmute(fn_ptr);
                f(call_args[0])
            }
            2 => {
                let f: extern "C" fn(*mut LispValLayout, *mut LispValLayout) -> *mut LispValLayout = mem::transmute(fn_ptr);
                f(call_args[0], call_args[1])
            }
            3 => {
                let f: extern "C" fn(*mut LispValLayout, *mut LispValLayout, *mut LispValLayout) -> *mut LispValLayout = mem::transmute(fn_ptr);
                f(call_args[0], call_args[1], call_args[2])
            }
            4 => {
                let f: extern "C" fn(*mut LispValLayout, *mut LispValLayout, *mut LispValLayout, *mut LispValLayout) -> *mut LispValLayout = mem::transmute(fn_ptr);
                f(call_args[0], call_args[1], call_args[2], call_args[3])
            }
            5 => {
                let f: extern "C" fn(*mut LispValLayout, *mut LispValLayout, *mut LispValLayout, *mut LispValLayout, *mut LispValLayout) -> *mut LispValLayout = mem::transmute(fn_ptr);
                f(call_args[0], call_args[1], call_args[2], call_args[3], call_args[4])
            }
            _ => {
                let (cif, ffi_args) = ffi.expect("a cif is required past four arguments");
                cif.call::<*mut LispValLayout>(libffi::middle::CodePtr::from_ptr(fn_ptr as *const std::ffi::c_void), ffi_args)
            }
        }
    }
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
    or_raise(unsafe {
        specialize_and_call(dispatch_cache_ptr, fn_table_ptr, compiler_handle_ptr, closure_ptr, function_id, args, arg_count)
    })
}

unsafe fn specialize_and_call(
    dispatch_cache_ptr: *mut std::ffi::c_void,
    fn_table_ptr: *mut std::ffi::c_void,
    compiler_handle_ptr: *mut std::ffi::c_void,
    closure_ptr: *mut std::ffi::c_void,
    function_id: u32,
    args: *const *mut LispValLayout,
    arg_count: u32,
) -> Result<*mut LispValLayout, Trapped> {
    trap::check_stack_depth()?;
    unsafe {
        let dispatch_cache = &mut *(dispatch_cache_ptr as *mut DispatchCache);
        let raw_count = arg_count as usize;

        // Variadic callee: pack rest args into ONE list arg before anything
        // else — tag collection, dispatch keys, specialization, and the call
        // itself all see the packed shape (fixed…, rest-list). The packed
        // list is a fresh +1 value owned by THIS frame (elements incref'd
        // in); the callee borrows it like any arg, and it is decref'd after
        // the call, releasing the elements back to their prior counts.
        let mut packed: Vec<*mut LispValLayout>;
        let mut packed_rest: *mut LispValLayout = std::ptr::null_mut();
        let (argv, count): (*const *mut LispValLayout, usize) =
            match dispatch_cache.vararg_fixed_arity(function_id) {
                Some(fixed) => {
                    let fixed = fixed as usize;
                    if raw_count < fixed {
                        return fail_kind("arity", format!(
                            "variadic function (id {function_id}) takes at least {fixed} argument(s), got {raw_count}"));
                    }
                    // Build the rest list right-to-left. Empty rest ⇒ `()`,
                    // matching the build-time packing in `IrBuilder::emit_call`
                    // — the rest param is declared `List<Any>` and since phase 2
                    // nil is not a list, so it must actually BE one.
                    let mut tail = runtime_empty_list();
                    for i in (fixed..raw_count).rev() {
                        let elem = *args.add(i);
                        lisp_val_incref(elem);
                        let cons = alloc_cons_cell();
                        (*cons).head = elem;
                        (*cons).tail = tail;
                        let node = alloc_lisp_val();
                        (*node).tag = TAG_LIST;
                        (*node).data = cons as i64;
                        tail = node;
                    }
                    packed_rest = tail;
                    packed = Vec::with_capacity(fixed + 1);
                    for i in 0..fixed {
                        packed.push(*args.add(i));
                    }
                    packed.push(packed_rest);
                    (packed.as_ptr(), fixed + 1)
                }
                None => (args, raw_count),
            };
        let args = argv;

        // Read type tags from boxed args. Arrays key on the two-level
        // composite (TAG_ARRAY, elem_tag) so a `(sum-arr a)` over an
        // Array<Float> specializes element-typed through the HOF path.
        let mut arg_tags = Vec::with_capacity(count);
        for i in 0..count {
            let arg = *args.add(i);
            let tag = (*arg).tag;
            arg_tags.push(if tag == TAG_ARRAY {
                array_dispatch_tag((*((*arg).data as *const ArrayLayout)).elem_tag)
            } else {
                tag
            });
        }

        // Check dispatch cache
        let fn_ptr = if let Some(cached) = dispatch_cache.lookup(function_id, &arg_tags) {
            cached
        } else {
            if let Some(arity) = dispatch_cache.arity(function_id) {
                if arity as usize != raw_count {
                    return fail_kind("arity", format!(
                        "function (id {function_id}) takes {arity} argument(s), got {raw_count}"));
                }
            }
            // Try to compile via JitCompilerHandle
            let handle = &*(compiler_handle_ptr as *const JitCompilerHandle);
            let new_fn_ptr = if let Some(specialize) = handle.specialize_fn {
                let ptr = specialize(
                    handle.tantalisp_ptr,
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
            // Cache the result for future calls with the same type signature —
            // including a null (failure): without the negative entry, a hot
            // loop re-runs the entire specialization pipeline on every call.
            // Negative entries are purged at the start of each REPL eval.
            dispatch_cache.insert(function_id, arg_tags, new_fn_ptr);
            new_fn_ptr
        };

        if fn_ptr.is_null() {
            if !packed_rest.is_null() {
                lisp_val_decref(packed_rest);
            }
            return fail(format!("runtime_specialize_and_call: no function found for function_id={}", function_id));
        }

        // The function expects (env, args...) with all-ptr ABI
        let result = call_boxed(fn_ptr, closure_ptr as *mut LispValLayout, std::slice::from_raw_parts(args, count));
        if !packed_rest.is_null() {
            lisp_val_decref(packed_rest);
        }
        result
    }
}

// Increment reference count on a LispVal
#[unsafe(no_mangle)]
pub extern "C" fn lisp_val_incref(val: *mut LispValLayout) {
    if val.is_null() {
        return;
    }
    unsafe {
        if (*val).refcount == IMMORTAL_RC {
            return;
        }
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
        if (*val).refcount == IMMORTAL_RC {
            return;
        }
        (*val).refcount -= 1;
        if (*val).refcount <= 0 {
            // A value that holds no other value is freed on the spot.
            if matches!((*val).tag, TAG_INT | TAG_BOOL | TAG_NIL | TAG_FLOAT | TAG_CHAR | TAG_STRING | TAG_SYMBOL | TAG_KEYWORD) {
                free_lisp_val(val);
                drop(Box::from_raw(val));
                return;
            }
            // Freeing a value releases what it holds, which may free in
            // turn. That nests a bounded number of frames; past the bound a
            // value is queued, and the outermost call frees the queue in a
            // loop, so a chain of any length is released in constant stack.
            let state = FREE_STATE.with(|s| s.get());
            if (*state).depth >= FREE_NESTING_LIMIT {
                (*state).pending.push(val);
                return;
            }
            (*state).depth += 1;
            free_lisp_val(val); // let the val free it's resources
            drop(Box::from_raw(val)); // free the val itself
            if (*state).depth == 1 {
                while let Some(v) = (*state).pending.pop() {
                    free_lisp_val(v);
                    drop(Box::from_raw(v));
                }
            }
            (*state).depth -= 1;
        }
    }
}

const FREE_NESTING_LIMIT: u32 = 32;

struct FreeState {
    depth: u32,
    pending: Vec<*mut LispValLayout>,
}

thread_local! {
    static FREE_STATE: std::cell::UnsafeCell<FreeState> =
        const { std::cell::UnsafeCell::new(FreeState { depth: 0, pending: Vec::new() }) };
}

#[unsafe(no_mangle)]
pub extern "C" fn alloc_lisp_val() -> *mut LispValLayout {
    // use our GlobalAllocator
    Box::into_raw(Box::new(LispValLayout {
        tag: TAG_NIL,
        _pad: [0; 3],
        type_id: 0,
        data: 0,
        refcount: 1,
    }))
}

/// Sentinel refcount meaning **this value is not refcounted at all**.
///
/// Not a large count that is unlikely to run out — an actual marker, checked
/// by `lisp_val_incref`/`lisp_val_decref`, which return without touching the
/// value. So an immortal is never written to, cannot drift, needs no second
/// defence, and costs one already-loaded compare on each path.
///
/// `-1` is unreachable for a live value: `lisp_val_decref` frees at `<= 0`,
/// so a real count can never be observed negative.
pub(crate) const IMMORTAL_RC: i32 = -1;

/// `()` — the empty list, as ONE immortal `TAG_LIST` value with a null cons
/// pointer.
///
/// No new tag on purpose: `list?`, protocol dispatch, `to_truthy` and the
/// seq protocol all key on TAG_LIST and need no new arm. A singleton, also
/// on purpose: every loop that runs off the end of a sequence produces one,
/// and allocating per termination is the cost `rest` returning nil was
/// avoiding. See partial-operations-and-optional-types.md §3.2.
///
/// The null `data` is what every cons walk must now check for — a TAG_LIST
/// no longer implies a cons cell.
fn empty_list_singleton() -> *mut LispValLayout {
    static CELL: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CELL.get_or_init(|| {
        Box::into_raw(Box::new(LispValLayout {
            tag: TAG_LIST,
            _pad: [0; 3],
            type_id: 0,
            data: 0, // no cons cell: this is what "empty" MEANS here
            refcount: IMMORTAL_RC, // never freed, never written
        })) as usize
    }) as *mut LispValLayout
}

/// `()` as a value. No incref: it is `IMMORTAL_RC`, so every retain and
/// release a caller performs on it is a no-op and the counts cannot drift.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_empty_list() -> *mut LispValLayout {
    empty_list_singleton()
}

/// Whether `val` is an empty list — the singleton, or any TAG_LIST that lost
/// its cons cell. Written as a payload test rather than a pointer test so a
/// hand-built empty list (the unit tests do this) reads the same.
pub(crate) fn is_empty_list(val: *mut LispValLayout) -> bool {
    !val.is_null() && unsafe { (*val).tag == TAG_LIST && (*val).data == 0 }
}

/// Whether `val` terminates a cons chain — THE definition of "no more
/// elements", in one place.
///
/// Three spellings reach here and all mean the same thing: a null tail (a
/// cell built by hand), a nil `LispVal` tail (every chain built before phase
/// 2, and `(cons 1 nil)` today), and `()` (what the builders produce now).
/// Equality has to accept all three or `(= (list 1) (cons 1 nil))` comes out
/// false over a difference no program can observe any other way.
pub(crate) fn is_list_end(val: *mut LispValLayout) -> bool {
    val.is_null() || unsafe { (*val).tag == TAG_NIL } || is_empty_list(val)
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

// ============================================================================
// Record runtime FFI (user-defined-types §6.2)
// ============================================================================

/// Construct a `deftype` instance. `fields` are BORROWED from the caller —
/// the record acquires its own reference to each (mirrors the update-op
/// convention, not the constructor-adopt one: `MakeRecord` is deliberately
/// not in the RefCountOptimizer's `consumes()` set, see §7.2).
#[unsafe(no_mangle)]
pub extern "C" fn runtime_record_new(
    type_id: u32,
    field_count: u32,
    fields: *const *mut LispValLayout,
) -> *mut LispValLayout {
    let count = field_count as usize;
    let obj_layout = record_layout(count);
    let obj_ptr = unsafe { alloc(obj_layout) as *mut RecordLayout };

    unsafe {
        (*obj_ptr).type_id = type_id;
        (*obj_ptr).field_count = field_count;
        let dst = (*obj_ptr).fields.as_mut_ptr();
        for i in 0..count {
            let field = *fields.add(i);
            lisp_val_incref(field);
            *dst.add(i) = field;
        }
    }

    let lisp_val = alloc_lisp_val();
    unsafe {
        (*lisp_val).tag = TAG_RECORD;
        (*lisp_val).data = obj_ptr as i64;
    }
    lisp_val
}

/// `cons` onto a tail whose static type is not a list. A record, vector or
/// string tail is a sequence, so the answer is a `core/Cons` record and a
/// list cell's tail stays a list; any other tail builds the list cell
/// (`(cons 1 2)` is the dotted pair). Owns the reference the caller holds on
/// `head` and on `tail`, as the inline cell does.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_cons_onto(head: *mut LispValLayout, tail: *mut LispValLayout) -> *mut LispValLayout {
    let seq_tail = !tail.is_null()
        && matches!(unsafe { (*tail).tag }, TAG_RECORD | TAG_VECTOR | TAG_STRING | TAG_MAP | TAG_SET);
    if seq_tail {
        if let Some(tid) = cons_record_type_id() {
            let fields = [head, tail];
            let rec = runtime_record_new(tid, 2, fields.as_ptr());
            lisp_val_decref(head);
            lisp_val_decref(tail);
            return rec;
        }
    }
    let cell = alloc_cons_cell();
    let val = alloc_lisp_val();
    unsafe {
        (*cell).head = head;
        (*cell).tail = tail;
        (*val).tag = TAG_LIST;
        (*val).data = cell as i64;
    }
    val
}

/// `concat` with a seq record among its arguments: nothing is walked, the
/// answer is a chain of `core/ConcatView` records over the arguments.
fn lazy_concat(args: &[*mut LispValLayout], view_tid: u32) -> *mut LispValLayout {
    let mut acc: *mut LispValLayout = ptr::null_mut();
    for &arg in args.iter().rev() {
        if unsafe { (*arg).tag } == TAG_NIL {
            continue;
        }
        if acc.is_null() {
            lisp_val_incref(arg);
            acc = arg;
        } else {
            let fields = [arg, acc];
            let view = runtime_record_new(view_tid, 2, fields.as_ptr());
            lisp_val_decref(acc);
            acc = view;
        }
    }
    if acc.is_null() { runtime_empty_list() } else { acc }
}

fn cons_record_type_id() -> Option<u32> {
    core_record_type_id("Cons")
}

fn core_record_type_id(name: &str) -> Option<u32> {
    let ptr = ACTIVE_TANTALISP.with(|slot| slot.get());
    if ptr.is_null() {
        return None;
    }
    let t = unsafe { &*(ptr as *const Tantalisp) };
    match t.namespaces.resolve_type_fqn("core", name) {
        Some(Type::Record { tid, .. }) => Some(tid.0),
        _ => None,
    }
}

/// The nominal identity, for `match` and dynamic dispatch. `u32::MAX` on a
/// non-record — callers that can receive one must tag-check first.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_record_type_id(rec: *mut LispValLayout) -> u32 {
    unsafe {
        if rec.is_null() || (*rec).tag != TAG_RECORD {
            return u32::MAX;
        }
        (*((*rec).data as *const RecordLayout)).type_id
    }
}

/// Dynamic `.x` on an `Any` receiver. Field-name→index resolution lives in
/// `Namespaces::type_defs`, reached through the compiler handle (the
/// `runtime_require` pattern). The field name arrives as a boxed String
/// LispVal (codegen lowers it as a `Const`, so no bespoke C-string plumbing).
/// Unknown field / non-record: `set_runtime_error` + nil — the established
/// graceful-trap shape, no new error machinery.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_record_get_dyn(
    handle: *mut JitCompilerHandle,
    rec: *mut LispValLayout,
    field_name: *mut LispValLayout,
) -> *mut LispValLayout {
    or_raise(unsafe { record_get_dyn(handle, rec, field_name) })
}

unsafe fn record_get_dyn(
    handle: *mut JitCompilerHandle,
    rec: *mut LispValLayout,
    field_name: *mut LispValLayout,
) -> Result<*mut LispValLayout, Trapped> {
    unsafe {
        let name = if field_name.is_null() {
            String::new()
        } else {
            lisp_val_data_as_string(field_name).unwrap_or_default()
        };

        if rec.is_null() || (*rec).tag != TAG_RECORD {
            return fail_kind("type", format!("field access .{name} on a non-record value"));
        }

        let layout = (*rec).data as *const RecordLayout;
        let type_id = (*layout).type_id;

        let tantalisp_ptr = if handle.is_null() { std::ptr::null_mut() } else { (*handle).tantalisp_ptr };
        if tantalisp_ptr.is_null() {
            return fail("field access without Tantalisp context".into());
        }
        let tantalisp = &*(tantalisp_ptr as *const Tantalisp<'_>);

        let index = tantalisp.namespaces
            .type_def(TypeId(type_id))
            .and_then(|def| match def {
                TypeDef::Record { fields, .. } =>
                    fields.iter().position(|(n, _)| n == &name),
                _ => None,
            });

        match index {
            Some(i) if (i as u32) < (*layout).field_count => {
                let field = *(*layout).fields.as_ptr().add(i);
                lisp_val_incref(field);
                Ok(field)
            }
            _ => {
                let type_name = tantalisp.namespaces
                    .type_def(TypeId(type_id))
                    .map(|d| d.name().to_string())
                    .unwrap_or_else(|| format!("#<record:{type_id}>"));
                fail_kind("type", format!("no field :{name} on {type_name}"))
            }
        }
    }
}

/// A `(get p :x)`-style key names a record field when it has a string payload
/// (keyword / string / symbol) matching a declared field. Resolution needs the
/// def table (`ACTIVE_TANTALISP`); `None` outside an execution window or for
/// non-name keys — callers fall through to their miss behavior.
unsafe fn record_field_index_by_key(rec: *mut LispValLayout, key: *mut LispValLayout) -> Option<usize> {
    unsafe {
        let layout = (*rec).data as *const RecordLayout;
        let key_name = match (*key).tag {
            TAG_KEYWORD | TAG_STRING | TAG_SYMBOL => lisp_val_data_as_string(key)?,
            _ => return None,
        };
        let (_, fields) = record_def_info((*layout).type_id)?;
        fields.iter().position(|n| n == &key_name)
    }
}

// ============================================================================
// Vector runtime FFI
// ============================================================================

#[unsafe(no_mangle)]
pub extern "C" fn runtime_vector_new(elements: *const *mut LispValLayout, count: u64) -> *mut LispValLayout {
    let mut vec = imbl::Vector::new();
    // Clojure-parity special case: (vec arr) on a single native-array
    // argument CONVERTS — boxes and copies every element into a persistent
    // vector (the explicit Array → collection escape). (vec x y z) with
    // anything else stays the element constructor it always was.
    if count == 1 {
        let only = unsafe { *elements };
        if !only.is_null() && unsafe { (*only).tag } == TAG_ARRAY {
            let layout = unsafe { (*only).data as *const ArrayLayout };
            for i in 0..unsafe { (*layout).len } as usize {
                vec.push_back(RcLispVal::adopt(unsafe { array_elem_boxed(layout, i) }));
            }
            lisp_val_decref(only); // the adopted ref we didn't take
            let tl_vec = Box::new(TlVector(vec));
            let lisp_val = alloc_lisp_val();
            unsafe {
                (*lisp_val).tag = TAG_VECTOR;
                (*lisp_val).data = Box::into_raw(tl_vec) as i64;
            }
            return lisp_val;
        }
    }
    for i in 0..count as usize {
        let elem = unsafe { *elements.add(i) };
        // adopt the caller's ref (the optimizer Retained rc elements; scalars
        // are freshly boxed at rc 1) — no extra incref.
        vec.push_back(RcLispVal::adopt(elem));
    }
    let tl_vec = Box::new(TlVector(vec));
    let lisp_val = alloc_lisp_val();
    unsafe {
        (*lisp_val).tag = TAG_VECTOR;
        (*lisp_val).data = Box::into_raw(tl_vec) as i64;
    }
    lisp_val
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_list_concat(lists: *const *mut LispValLayout, count: u64) -> *mut LispValLayout {
    or_raise(list_concat(lists, count))
}

fn list_concat(lists: *const *mut LispValLayout, count: u64) -> Result<*mut LispValLayout, Trapped> {
    let args: Vec<*mut LispValLayout> = (0..count as usize).map(|i| unsafe { *lists.add(i) }).collect();
    // Lazy when any argument is: nothing is walked.
    if args.iter().any(|a| is_lazy_seq_record(*a)) {
        if let Some(tid) = core_record_type_id("Concat") {
            return Ok(lazy_concat(&args, tid));
        }
    }
    // Collect all elements from all lists into a flat vec, then build a single list
    let mut elements: Vec<*mut LispValLayout> = Vec::new();
    for i in 0..count as usize {
        let mut current = unsafe { *lists.add(i) };
        loop {
            let tag = unsafe { (*current).tag };
            if tag == TAG_NIL {
                break;
            }
            if tag == TAG_VECTOR {
                let tl_vec = unsafe { &*((*current).data as *const TlVector) };
                elements.extend(tl_vec.0.iter().map(|rc| rc.share_out()));
                break;
            }
            // A seq record that is not lazy (a vector's or a string's seq,
            // a user seq type) is walked like the collection it stands for.
            if tag == TAG_RECORD && is_seq_record(current) {
                let mut cursor = SeqCursor::of(current)?;
                while let SeqStep::Elem(x) = cursor.step()? {
                    elements.push(x);
                }
                break;
            }
            // A map, a set or a string contributes the elements of its seq
            // (entries, elements, chars), as it does to every other sequence
            // function.
            if matches!(tag, TAG_MAP | TAG_SET | TAG_STRING) {
                let seq = call_core_method("seq", current)?;
                let walked = (|| -> Result<(), Trapped> {
                    let mut cursor = SeqCursor::of(seq)?;
                    while let SeqStep::Elem(x) = cursor.step()? {
                        elements.push(x);
                    }
                    Ok(())
                })();
                lisp_val_decref(seq);
                walked?;
                break;
            }
            if tag != TAG_LIST {
                return fail_kind("type", format!("concat: expected a collection or a sequence, found {}", tag_name(tag)));
            }
            let cons = unsafe { (*current).data as *mut ConsCellLayout };
            if cons.is_null() {
                break; // `()` — an empty list contributes no elements
            }
            let head = unsafe { (*cons).head };
            lisp_val_incref(head);
            elements.push(head);
            current = unsafe { (*cons).tail };
        }
    }
    // Build list right-to-left. `()` terminates the chain, and IS the answer
    // when every input was empty — `(concat)` and `'()` must be one value.
    let mut tail = runtime_empty_list();
    for elem in elements.into_iter().rev() {
        let cons = alloc_cons_cell();
        unsafe {
            (*cons).head = elem;
            (*cons).tail = tail;
        }
        let node = alloc_lisp_val();
        unsafe {
            (*node).tag = TAG_LIST;
            (*node).data = cons as i64;
        }
        tail = node;
    }
    Ok(tail)
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_vector_get(vec_ptr: *mut LispValLayout, index: i64) -> *mut LispValLayout {
    unsafe {
        let tl_vec = &*((*vec_ptr).data as *const TlVector);
        match tl_vec.0.get(index as usize) {
            Some(rc) => rc.share_out(),
            None => alloc_lisp_val() // nil for out of bounds
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_vector_set(vec_ptr: *mut LispValLayout, index: i64, val: *mut LispValLayout) -> *mut LispValLayout {
    unsafe {
        let tl_vec = &*((*vec_ptr).data as *const TlVector);
        let mut new_vec = tl_vec.0.clone();
        let idx = index as usize;
        if idx < new_vec.len() {
            // Overwriting drops the replaced RcLispVal (decref); val is borrowed
            // (vector_set is not a consuming op) so acquire our own ref.
            new_vec[idx] = RcLispVal::acquire(val);
        }
        let result = Box::new(TlVector(new_vec));
        let lisp_val = alloc_lisp_val();
        (*lisp_val).tag = TAG_VECTOR;
        (*lisp_val).data = Box::into_raw(result) as i64;
        lisp_val
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_vector_len(vec_ptr: *mut LispValLayout) -> i64 {
    unsafe {
        let tl_vec = &*((*vec_ptr).data as *const TlVector);
        tl_vec.0.len() as i64
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_vector_push(vec_ptr: *mut LispValLayout, val: *mut LispValLayout) -> *mut LispValLayout {
    unsafe {
        let tl_vec = &*((*vec_ptr).data as *const TlVector);
        // clone() shares Arc nodes (no element incref); push_back copies only
        // the changed path, increfing just those elements via RcLispVal::clone.
        // val is borrowed (push is not a consuming op) → acquire our own ref.
        let mut new_vec = tl_vec.0.clone();
        new_vec.push_back(RcLispVal::acquire(val));
        let result = Box::new(TlVector(new_vec));
        let lisp_val = alloc_lisp_val();
        (*lisp_val).tag = TAG_VECTOR;
        (*lisp_val).data = Box::into_raw(result) as i64;
        lisp_val
    }
}

// ============================================================================
// Map runtime FFI
// ============================================================================

/// Guard for every operation that puts a key into a map or an element into
/// a set: a value `MapKey` cannot hold faithfully is an error, not a silent
/// loss. Call it before the operation owns anything, so the trap skips no
/// destructor. Lookups do not call it: a key that cannot be present is a
/// miss.
fn key_ok(op: &str, role: &str, val: *mut LispValLayout) -> bool {
    let tag = if val.is_null() { None } else { Some(unsafe { (*val).tag }) };
    if matches!(tag, Some(TAG_INT | TAG_BOOL | TAG_CHAR | TAG_STRING | TAG_KEYWORD | TAG_SYMBOL)) {
        return true;
    }
    trap_kind("type", format!("{op}: {} cannot be a {role}", with_article(tag.map_or("null", tag_name))));
    false
}

/// Extract a MapKey from a LispVal. Returns None for unhashable types (lambdas, lists, etc).
fn lisp_val_to_map_key(val: *mut LispValLayout) -> Option<MapKey> {
    unsafe {
        match (*val).tag {
            TAG_INT => Some(MapKey::Int((*val).data)),
            TAG_BOOL => Some(MapKey::Bool((*val).data != 0)),
            TAG_CHAR => char::from_u32((*val).data as u32).map(MapKey::Char),
            TAG_STRING => {
                lisp_val_data_as_string(val).map(|s| MapKey::String(s))
            }
            TAG_SYMBOL => {
                lisp_val_data_as_string(val).map(|s| MapKey::Symbol(s))
            }
            TAG_KEYWORD  => {
                lisp_val_data_as_string(val).map(|s| MapKey::Keyword(s))
            }
            _ => None
        }
    }
}

/// Convert a MapKey back to an SExpr (used when reflecting a runtime map/set
/// back into an AST, e.g. macro expansion).
pub fn map_key_to_sexpr(key: &MapKey) -> SExpr {
    match key {
        MapKey::Int(i) => SExpr::Int(*i),
        MapKey::Bool(b) => SExpr::Bool(*b),
        MapKey::Char(c) => SExpr::Char(*c),
        MapKey::String(s) => SExpr::String(s.clone()),
        MapKey::Keyword(k) => match k.split_once('/') {
                Some((ns, sym)) if !ns.is_empty() && !sym.is_empty() =>
                    SExpr::qualified_keyword(ns, sym),
                _ => SExpr::keyword(k),
            }
        MapKey::Symbol(name) => match name.split_once('/') {
                Some((ns, sym)) if !ns.is_empty() && !sym.is_empty() =>
                    SExpr::qualified_symbol(ns, sym),
                _ => SExpr::symbol(name),
            }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_map_new(keys: *const *mut LispValLayout, vals: *const *mut LispValLayout, count: u64) -> *mut LispValLayout {
    for i in 0..count as usize {
        if !key_ok("map", "map key", unsafe { *keys.add(i) }) { return alloc_lisp_val(); }
    }
    let mut map = imbl::HashMap::new();
    for i in 0..count as usize {
        unsafe {
            let key_val = *keys.add(i);
            let val = *vals.add(i);
            if let Some(key) = lisp_val_to_map_key(key_val) {
                map.insert(key, RcLispVal::adopt(val));
            }
        }
    }
    let tl_map = Box::new(TlMap(map));
    let lisp_val = alloc_lisp_val();
    unsafe {
        (*lisp_val).tag = TAG_MAP;
        (*lisp_val).data = Box::into_raw(tl_map) as i64;
    }
    lisp_val
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_map_get(map_ptr: *mut LispValLayout, key_ptr: *mut LispValLayout) -> *mut LispValLayout {
    if !receiver_tag_ok("get", map_ptr, TAG_MAP) { return alloc_lisp_val(); }
    unsafe {
        let tl_map = &*((*map_ptr).data as *const TlMap);
        if let Some(key) = lisp_val_to_map_key(key_ptr) {
            match tl_map.0.get(&key) {
                Some(rc) => rc.share_out(),
                None => alloc_lisp_val() // nil
            }
        } else {
            alloc_lisp_val() // nil for unhashable keys
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_map_assoc(map_ptr: *mut LispValLayout, key_ptr: *mut LispValLayout, val: *mut LispValLayout) -> *mut LispValLayout {
    if !receiver_tag_ok("assoc", map_ptr, TAG_MAP) { return alloc_lisp_val(); }
    if !key_ok("assoc", "map key", key_ptr) { return alloc_lisp_val(); }
    unsafe {
        let tl_map = &*((*map_ptr).data as *const TlMap);
        let mut new_map = tl_map.0.clone();
        if let Some(key) = lisp_val_to_map_key(key_ptr) {
            // insert returns the replaced RcLispVal (if any), which drops here
            // → decref of the old value. val is borrowed (assoc is not a
            // consuming op) → acquire our own ref.
            new_map.insert(key, RcLispVal::acquire(val));
        }
        let result = Box::new(TlMap(new_map));
        let lisp_val = alloc_lisp_val();
        (*lisp_val).tag = TAG_MAP;
        (*lisp_val).data = Box::into_raw(result) as i64;
        lisp_val
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_map_dissoc(map_ptr: *mut LispValLayout, key_ptr: *mut LispValLayout) -> *mut LispValLayout {
    if !receiver_tag_ok("dissoc", map_ptr, TAG_MAP) { return alloc_lisp_val(); }
    unsafe {
        let tl_map = &*((*map_ptr).data as *const TlMap);
        let mut new_map = tl_map.0.clone();
        if let Some(key) = lisp_val_to_map_key(key_ptr) {
            // remove returns the RcLispVal, which drops here → decref.
            new_map.remove(&key);
        }
        let result = Box::new(TlMap(new_map));
        let lisp_val = alloc_lisp_val();
        (*lisp_val).tag = TAG_MAP;
        (*lisp_val).data = Box::into_raw(result) as i64;
        lisp_val
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_map_contains(map_ptr: *mut LispValLayout, key_ptr: *mut LispValLayout) -> *mut LispValLayout {
    if !receiver_tag_ok("contains?", map_ptr, TAG_MAP) { return alloc_lisp_val(); }
    unsafe {
        let tl_map = &*((*map_ptr).data as *const TlMap);
        let contains = if let Some(key) = lisp_val_to_map_key(key_ptr) {
            tl_map.0.contains_key(&key)
        } else {
            false
        };
        let lisp_val = alloc_lisp_val();
        (*lisp_val).tag = TAG_BOOL;
        (*lisp_val).data = contains as i64;
        lisp_val
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_map_len(map_ptr: *mut LispValLayout) -> i64 {
    if !receiver_tag_ok("count", map_ptr, TAG_MAP) { return 0; }
    unsafe {
        let tl_map = &*((*map_ptr).data as *const TlMap);
        tl_map.0.len() as i64
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_map_keys(map_ptr: *mut LispValLayout) -> *mut LispValLayout {
    if !receiver_tag_ok("keys", map_ptr, TAG_MAP) { return alloc_lisp_val(); }
    unsafe {
        let tl_map = &*((*map_ptr).data as *const TlMap);
        // Build a list of keys
        let key_vals: Vec<*mut LispValLayout> = tl_map.0.keys().map(|k| map_key_to_lisp_val(k)).collect();
        build_list_from_elements(&key_vals)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_map_vals(map_ptr: *mut LispValLayout) -> *mut LispValLayout {
    if !receiver_tag_ok("vals", map_ptr, TAG_MAP) { return alloc_lisp_val(); }
    unsafe {
        let tl_map = &*((*map_ptr).data as *const TlMap);
        let val_ptrs: Vec<*mut LispValLayout> = tl_map.0.values().map(|rc| rc.share_out()).collect();
        build_list_from_elements(&val_ptrs)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_map_merge(map1_ptr: *mut LispValLayout, map2_ptr: *mut LispValLayout) -> *mut LispValLayout {
    if !receiver_tag_ok("merge", map1_ptr, TAG_MAP)
        || !receiver_tag_ok("merge", map2_ptr, TAG_MAP) { return alloc_lisp_val(); }
    unsafe {
        let tl_map1 = &*((*map1_ptr).data as *const TlMap);
        let tl_map2 = &*((*map2_ptr).data as *const TlMap);
        let mut merged = tl_map1.0.clone();
        for (k, v) in tl_map2.0.iter() {
            // merged co-owns map2's value → clone (incref). insert returns the
            // replaced RcLispVal, which drops here → decref of the old value.
            merged.insert(k.clone(), v.clone());
        }
        let result = Box::new(TlMap(merged));
        let lisp_val = alloc_lisp_val();
        (*lisp_val).tag = TAG_MAP;
        (*lisp_val).data = Box::into_raw(result) as i64;
        lisp_val
    }
}

// ============================================================================
// Set runtime FFI
// ============================================================================

#[unsafe(no_mangle)]
pub extern "C" fn runtime_set_new(elements: *const *mut LispValLayout, count: u64) -> *mut LispValLayout {
    for i in 0..count as usize {
        if !key_ok("set", "set element", unsafe { *elements.add(i) }) { return alloc_lisp_val(); }
    }
    let mut set = imbl::HashSet::new();
    for i in 0..count as usize {
        let elem = unsafe { *elements.add(i) };
        if let Some(key) = lisp_val_to_map_key(elem) {
            set.insert(key);
        }
    }
    let tl_set = Box::new(TlSet(set));
    let lisp_val = alloc_lisp_val();
    unsafe {
        (*lisp_val).tag = TAG_SET;
        (*lisp_val).data = Box::into_raw(tl_set) as i64;
    }
    lisp_val
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_set_contains(set_ptr: *mut LispValLayout, key_ptr: *mut LispValLayout) -> *mut LispValLayout {
    if !receiver_tag_ok("contains?", set_ptr, TAG_SET) { return alloc_lisp_val(); }
    unsafe {
        let tl_set = &*((*set_ptr).data as *const TlSet);
        let contains = if let Some(key) = lisp_val_to_map_key(key_ptr) {
            tl_set.0.contains(&key)
        } else {
            false
        };
        let lisp_val = alloc_lisp_val();
        (*lisp_val).tag = TAG_BOOL;
        (*lisp_val).data = contains as i64;
        lisp_val
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_set_add(set_ptr: *mut LispValLayout, val: *mut LispValLayout) -> *mut LispValLayout {
    if !receiver_tag_ok("conj", set_ptr, TAG_SET) { return alloc_lisp_val(); }
    if !key_ok("conj", "set element", val) { return alloc_lisp_val(); }
    unsafe {
        let tl_set = &*((*set_ptr).data as *const TlSet);
        let mut new_set = tl_set.0.clone();
        if let Some(key) = lisp_val_to_map_key(val) {
            new_set.insert(key);
        }
        let result = Box::new(TlSet(new_set));
        let lisp_val = alloc_lisp_val();
        (*lisp_val).tag = TAG_SET;
        (*lisp_val).data = Box::into_raw(result) as i64;
        lisp_val
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_set_remove(set_ptr: *mut LispValLayout, val: *mut LispValLayout) -> *mut LispValLayout {
    if !receiver_tag_ok("disj", set_ptr, TAG_SET) { return alloc_lisp_val(); }
    unsafe {
        let tl_set = &*((*set_ptr).data as *const TlSet);
        let mut new_set = tl_set.0.clone();
        if let Some(key) = lisp_val_to_map_key(val) {
            new_set.remove(&key);
        }
        let result = Box::new(TlSet(new_set));
        let lisp_val = alloc_lisp_val();
        (*lisp_val).tag = TAG_SET;
        (*lisp_val).data = Box::into_raw(result) as i64;
        lisp_val
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_set_union(set1_ptr: *mut LispValLayout, set2_ptr: *mut LispValLayout) -> *mut LispValLayout {
    if !receiver_tag_ok("union", set1_ptr, TAG_SET)
        || !receiver_tag_ok("union", set2_ptr, TAG_SET) { return alloc_lisp_val(); }
    unsafe {
        let tl_set1 = &*((*set1_ptr).data as *const TlSet);
        let tl_set2 = &*((*set2_ptr).data as *const TlSet);
        let result = Box::new(TlSet(tl_set1.0.clone().union(tl_set2.0.clone())));
        let lisp_val = alloc_lisp_val();
        (*lisp_val).tag = TAG_SET;
        (*lisp_val).data = Box::into_raw(result) as i64;
        lisp_val
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_set_intersection(set1_ptr: *mut LispValLayout, set2_ptr: *mut LispValLayout) -> *mut LispValLayout {
    if !receiver_tag_ok("intersection", set1_ptr, TAG_SET)
        || !receiver_tag_ok("intersection", set2_ptr, TAG_SET) { return alloc_lisp_val(); }
    unsafe {
        let tl_set1 = &*((*set1_ptr).data as *const TlSet);
        let tl_set2 = &*((*set2_ptr).data as *const TlSet);
        let result = Box::new(TlSet(tl_set1.0.clone().intersection(tl_set2.0.clone())));
        let lisp_val = alloc_lisp_val();
        (*lisp_val).tag = TAG_SET;
        (*lisp_val).data = Box::into_raw(result) as i64;
        lisp_val
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_set_difference(set1_ptr: *mut LispValLayout, set2_ptr: *mut LispValLayout) -> *mut LispValLayout {
    if !receiver_tag_ok("difference", set1_ptr, TAG_SET)
        || !receiver_tag_ok("difference", set2_ptr, TAG_SET) { return alloc_lisp_val(); }
    unsafe {
        let tl_set1 = &*((*set1_ptr).data as *const TlSet);
        let tl_set2 = &*((*set2_ptr).data as *const TlSet);
        let result = Box::new(TlSet(tl_set1.0.clone().relative_complement(tl_set2.0.clone())));
        let lisp_val = alloc_lisp_val();
        (*lisp_val).tag = TAG_SET;
        (*lisp_val).data = Box::into_raw(result) as i64;
        lisp_val
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_set_len(set_ptr: *mut LispValLayout) -> i64 {
    if !receiver_tag_ok("count", set_ptr, TAG_SET) { return 0; }
    unsafe {
        let tl_set = &*((*set_ptr).data as *const TlSet);
        tl_set.0.len() as i64
    }
}

// ============================================================================
// Polymorphic collection operations (runtime tag dispatch)
// ============================================================================

fn lisp_val_data_as_string(v: *mut LispValLayout) -> Option<String> {
    let str_ptr =  unsafe { (*v).data as *const i8 };
    if str_ptr.is_null() { return None; }
    let c_str =  unsafe { std::ffi::CStr::from_ptr(str_ptr) };
    Some(c_str.to_string_lossy().into_owned())
}


fn alloc_bool_lisp_val(v: bool) -> *mut LispValLayout {
    let lisp_val = alloc_lisp_val();

    unsafe {
        (*lisp_val).tag = TAG_BOOL;
        (*lisp_val).data = if v { 1 } else { 0 };
    }

    lisp_val
}

/// The function a record's own row of the one-argument method `core/<name>`
/// runs, when it has one: an `extend-type` row for the record itself, not
/// the `Any` row and not a builtin.
fn own_core_row(val: *mut LispValLayout, name: &str) -> Option<crate::ir::ir_types::FunctionId> {
    use crate::ir::method_table::{MethodBody, Resolution};

    if val.is_null() || unsafe { (*val).tag } != TAG_RECORD {
        return None;
    }
    let ptr = ACTIVE_TANTALISP.with(|slot| slot.get());
    if ptr.is_null() {
        return None;
    }
    let type_id = unsafe { (*((*val).data as *const RecordLayout)).type_id };
    let t = unsafe { &mut *(ptr as *mut Tantalisp) };
    let mid = t.namespaces.resolve_or_intern("core", name)?;
    let entry = t.namespaces.method_entry(mid)?;
    let rec_type = t.namespaces.record_type(TypeId(type_id));
    match entry.resolve(&[rec_type]) {
        Resolution::One(mi) => match mi.body {
            MethodBody::Function(f) => Some(f),
            _ => None,
        },
        _ => None,
    }
}

/// A record that is a sequence: its type has its own `first` row.
fn is_seq_record(val: *mut LispValLayout) -> bool {
    own_core_row(val, "first").is_some()
}

/// A record whose type says it is lazy: it has its own `lazy?` row.
pub fn is_lazy_seq_record(val: *mut LispValLayout) -> bool {
    own_core_row(val, "lazy?").is_some()
}

/// Call the one-argument method `core/<name>` on `val` through runtime
/// dispatch. The caller owns the result.
fn call_core_method(name: &str, val: *mut LispValLayout) -> Result<*mut LispValLayout, Trapped> {
    let ptr = ACTIVE_TANTALISP.with(|slot| slot.get());
    if ptr.is_null() {
        return fail(format!("{name}: no active session"));
    }
    let (mid, cache_ptr, handle_ptr) = {
        let t = unsafe { &mut *(ptr as *mut Tantalisp) };
        let Some(mid) = t.namespaces.resolve_or_intern("core", name) else {
            return fail(format!("no method core/{name}"));
        };
        let crate::Backend::Jit { codegen, .. } = &t.backend else {
            return fail(format!("{name}: not available in interpreter mode"));
        };
        let (cache, handle) = codegen.method_dispatch_raw_parts();
        (mid, cache, handle)
    };
    let args = [val];
    let result = unsafe {
        method_dispatch(
            cache_ptr as *mut std::ffi::c_void,
            handle_ptr as *mut std::ffi::c_void,
            mid.0,
            args.as_ptr(),
            1,
        )
    }?;
    if result.is_null() {
        return fail(format!("core/{name} answered nothing"));
    }
    Ok(result)
}

/// A lazy seq as the REPL echoes it: its first hundred elements, through
/// `core/repl-show`.
pub fn repl_show_lazy(val: *mut LispValLayout) -> Option<*mut LispValLayout> {
    call_core_method("repl-show", val).ok()
}

/// A position in a sequential value. A list and a vector are walked in
/// place; a seq record is stepped through its own `empty?`/`first`/`rest`.
enum SeqCursor {
    List(*mut LispValLayout),
    Vector(*const TlVector, usize),
    /// Owned.
    Record(*mut LispValLayout),
}

enum SeqStep {
    /// Owned.
    Elem(*mut LispValLayout),
    End,
    /// A list cell whose tail is not a list.
    Improper,
}

impl SeqCursor {
    fn of(val: *mut LispValLayout) -> Result<SeqCursor, Trapped> {
        unsafe {
            match (*val).tag {
                TAG_VECTOR => Ok(SeqCursor::Vector((*val).data as *const TlVector, 0)),
                TAG_RECORD => Ok(SeqCursor::Record(call_core_method("seq", val)?)),
                _ => Ok(SeqCursor::List(val)),
            }
        }
    }

    fn step(&mut self) -> Result<SeqStep, Trapped> {
        unsafe {
            match self {
                SeqCursor::List(cur) => {
                    if is_list_end(*cur) {
                        return Ok(SeqStep::End);
                    }
                    if (**cur).tag != TAG_LIST {
                        return Ok(SeqStep::Improper);
                    }
                    let cell = (**cur).data as *mut ConsCellLayout;
                    let head = (*cell).head;
                    lisp_val_incref(head);
                    *cur = (*cell).tail;
                    Ok(SeqStep::Elem(head))
                }
                SeqCursor::Vector(vec, idx) => match (**vec).0.get(*idx) {
                    Some(elem) => {
                        *idx += 1;
                        lisp_val_incref(elem.ptr());
                        Ok(SeqStep::Elem(elem.ptr()))
                    }
                    None => Ok(SeqStep::End),
                },
                SeqCursor::Record(cur) => {
                    let empty = call_core_method("empty?", *cur)?;
                    let is_empty = (*empty).tag != TAG_BOOL || (*empty).data != 0;
                    lisp_val_decref(empty);
                    if is_empty {
                        return Ok(SeqStep::End);
                    }
                    let head = call_core_method("first", *cur)?;
                    let next = match call_core_method("rest", *cur) {
                        Ok(next) => next,
                        Err(t) => {
                            lisp_val_decref(head);
                            return Err(t);
                        }
                    };
                    lisp_val_decref(*cur);
                    *cur = next;
                    Ok(SeqStep::Elem(head))
                }
            }
        }
    }
}

impl Drop for SeqCursor {
    fn drop(&mut self) {
        if let SeqCursor::Record(cur) = self {
            lisp_val_decref(*cur);
        }
    }
}

/// Two sequential values compared element by element, stopping at the first
/// difference, so a finite sequence against an infinite one answers. A trap
/// in a seq record's own code is raised from here.
fn seq_equal(a: *mut LispValLayout, b: *mut LispValLayout) -> bool {
    match seq_equal_stepwise(a, b) {
        Ok(equal) => equal,
        Err(Trapped) => {
            raise();
            false
        }
    }
}

fn seq_equal_stepwise(a: *mut LispValLayout, b: *mut LispValLayout) -> Result<bool, Trapped> {
    let mut ca = SeqCursor::of(a)?;
    let mut cb = SeqCursor::of(b)?;
    loop {
        match (ca.step()?, cb.step()) {
            (SeqStep::Elem(x), Ok(SeqStep::Elem(y))) => {
                let equal = lisp_val_equal(x, y);
                lisp_val_decref(x);
                lisp_val_decref(y);
                if !equal {
                    return Ok(false);
                }
            }
            (SeqStep::End, Ok(SeqStep::End)) => return Ok(true),
            (SeqStep::Elem(x), Ok(_)) => {
                lisp_val_decref(x);
                return Ok(false);
            }
            (_, Ok(SeqStep::Elem(y))) => {
                lisp_val_decref(y);
                return Ok(false);
            }
            (SeqStep::Elem(x), Err(t)) => {
                lisp_val_decref(x);
                return Err(t);
            }
            (_, Err(t)) => return Err(t),
            (_, Ok(_)) => return Ok(false),
        }
    }
}

/// Structural list equality, over every spelling of a cons chain.
///
/// The END test comes FIRST, before anything looks at tags or cells: three
/// representations terminate a chain (null, a nil `LispVal`, `()` — see
/// `is_list_end`) and none of them is observable to a program any other way,
/// so `(= (list 1) (cons 1 nil))` must be true. Testing tags first is what
/// made it false: `()` IS a TAG_LIST, so the walk re-entered and then
/// rejected the other side's nil terminator.
fn list_equal(a: *mut LispValLayout, b: *mut LispValLayout) -> bool {
    let mut current_a = a;
    let mut current_b = b;

    unsafe {
        loop {
            let a_end = is_list_end(current_a);
            let b_end = is_list_end(current_b);
            if a_end || b_end {
                // One ended: equal only if both did (same length).
                return a_end && b_end;
            }
            // Neither ended. A non-list here is an IMPROPER tail — `(cons 1 2)`
            // — which compares as an ordinary value.
            if (*current_a).tag != TAG_LIST || (*current_b).tag != TAG_LIST {
                return lisp_val_equal(current_a, current_b);
            }
            // `is_list_end` already excluded null cells on both sides.
            let cons_cell_a = (*current_a).data as *mut ConsCellLayout;
            let cons_cell_b = (*current_b).data as *mut ConsCellLayout;
            if !lisp_val_equal((*cons_cell_a).head, (*cons_cell_b).head) {
                return false;
            }
            current_a = (*cons_cell_a).tail;
            current_b = (*cons_cell_b).tail;
        }
    }
}

fn lisp_val_equal(a: *mut LispValLayout, b: *mut LispValLayout) -> bool {
    if a.is_null() && b.is_null() {
        return true;
    }

    if a.is_null() || b.is_null() {
        return false;
    }

    unsafe {
        match ((*a).tag, (*b).tag)  {
            (TAG_NIL, TAG_NIL) => true,
            (TAG_INT, TAG_INT) => (*a).data == (*b).data,
            (TAG_BOOL, TAG_BOOL) => (*a).data == (*b).data,
            // Value comparison via from_bits, NOT raw bits: IEEE gives
            // NaN != NaN and 0.0 == -0.0, which bit equality would invert.
            (TAG_FLOAT, TAG_FLOAT) => f64::from_bits((*a).data as u64) == f64::from_bits((*b).data as u64),
            (TAG_CHAR, TAG_CHAR) => (*a).data == (*b).data,
            // IDENTITY, not structural: structural equality on a mutable
            // value breaks on the next write (Clojure's arrays agree).
            // Elementwise compare explicitly via (= (vec a) (vec b)).
            (TAG_ARRAY, TAG_ARRAY) => (*a).data == (*b).data,
            (TAG_ATOM, TAG_ATOM) => a == b,
            (TAG_PTR, TAG_PTR) => (*a).data == (*b).data,
            (TAG_SYMBOL, TAG_SYMBOL) =>  lisp_val_data_as_string(a) == lisp_val_data_as_string(b),
            (TAG_KEYWORD, TAG_KEYWORD) =>  lisp_val_data_as_string(a) == lisp_val_data_as_string(b),
            (TAG_STRING, TAG_STRING) =>  lisp_val_data_as_string(a) == lisp_val_data_as_string(b),
            (TAG_LIST, TAG_LIST) => list_equal(a, b),
            (TAG_VECTOR, TAG_VECTOR) => {
                let vec_a = &*((*a).data as *const TlVector);
                let vec_b = &*((*b).data as *const TlVector);
                vec_a.0.len() == vec_b.0.len()
                    && vec_a.0.iter()
                        .zip(vec_b.0.iter())
                        .all(|(a, b)| lisp_val_equal(a.ptr(), b.ptr()))
            },
            (TAG_SET, TAG_SET) => {
                let set_a = &*((*a).data as *const TlSet);
                let set_b = &*((*b).data as *const TlSet);
                //just compare the underlying HashSets, since contents are MapKey vals and can be compared using ==
                set_a.0 == set_b.0
            },
            (TAG_MAP, TAG_MAP) => {
                let map_a = &*((*a).data as *const TlMap);
                let map_b = &*((*b).data as *const TlMap);
                map_a.0.len() == map_b.0.len()
                    && map_a.0.iter()
                        .all(|(k, va)| map_b.0.get(k)
                            .map_or(false, |vb|
                                lisp_val_equal(va.ptr(), vb.ptr())))
            },
            (TAG_LAMBDA, TAG_LAMBDA) => (*a).data == (*b).data, // lambdas are equal if data pointer refers to the same object
            // Sequential equality: a list, a vector and a seq record are
            // equal when their elements are, pairwise and in order.
            (TAG_LIST, TAG_VECTOR) | (TAG_VECTOR, TAG_LIST) => seq_equal(a, b),
            (TAG_RECORD, TAG_LIST | TAG_VECTOR) if is_seq_record(a) => seq_equal(a, b),
            (TAG_LIST | TAG_VECTOR, TAG_RECORD) if is_seq_record(b) => seq_equal(a, b),
            (TAG_RECORD, TAG_RECORD) if is_seq_record(a) || is_seq_record(b) =>
                is_seq_record(a) && is_seq_record(b) && seq_equal(a, b),
            // Nominal-then-structural: same type_id, then fields pairwise.
            // (= (Point 1 2) (Pair 1 2)) is false even with identical fields.
            (TAG_RECORD, TAG_RECORD) => {
                let ra = &*((*a).data as *const RecordLayout);
                let rb = &*((*b).data as *const RecordLayout);
                ra.type_id == rb.type_id
                    && ra.field_count == rb.field_count
                    && (0..ra.field_count as usize).all(|i| lisp_val_equal(
                        *ra.fields.as_ptr().add(i),
                        *rb.fields.as_ptr().add(i)))
            }
            _ => false,

        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_equals(a: *mut LispValLayout, b: *mut LispValLayout) -> *mut LispValLayout {
    // a and b are borrowed: released by the RefCountOptimizer at last use.
    let comp_result = lisp_val_equal(a, b);
    alloc_bool_lisp_val(comp_result)
}


/// count: returns element count for any collection or string
#[unsafe(no_mangle)]
pub extern "C" fn runtime_poly_count(coll: *mut LispValLayout) -> *mut LispValLayout {
    let len = unsafe {
        match (*coll).tag {
            TAG_NIL => 0i64,
            TAG_LIST => {
                let mut count = 0i64;
                let mut cur = coll;
                // A TAG_LIST with a null payload is `()` — the end of the
                // walk, not a cell to read.
                while !cur.is_null() && (*cur).tag == TAG_LIST {
                    let cell = (*cur).data as *mut ConsCellLayout;
                    if cell.is_null() { break; }
                    count += 1;
                    cur = (*cell).tail;
                }
                count
            }
            TAG_VECTOR => {
                let tl_vec = &*((*coll).data as *const TlVector);
                tl_vec.0.len() as i64
            }
            TAG_MAP => {
                let tl_map = &*((*coll).data as *const TlMap);
                tl_map.0.len() as i64
            }
            TAG_SET => {
                let tl_set = &*((*coll).data as *const TlSet);
                tl_set.0.len() as i64
            }
            TAG_STRING => {
                // CHARS, not bytes — count must agree with what (seq s)
                // yields ("héllo" is 5, not 6). SP2 fix; was a byte strlen.
                let cstr = (*coll).data as *const i8;
                if cstr.is_null() { 0 } else {
                    std::ffi::CStr::from_ptr(cstr).to_string_lossy().chars().count() as i64
                }
            }
            TAG_ARRAY => (*((*coll).data as *const ArrayLayout)).len as i64,
            // A record that is a sequence counts its elements, by walking
            // (`core/seq-count`); any other record counts its fields.
            TAG_RECORD if is_seq_record(coll) => return or_raise(call_core_method("seq-count", coll)),
            TAG_RECORD => (*((*coll).data as *const RecordLayout)).field_count as i64,
            _ => 0,
        }
    };
    // coll is borrowed: released by the RefCountOptimizer at last use.
    let result = alloc_lisp_val();
    unsafe {
        (*result).tag = TAG_INT;
        (*result).data = len;
    }
    result
}

/// The body of `first`, with a MISS as `None` rather than a fresh nil.
///
/// Split out so the bare and defaulted arities share one walk and differ only
/// in what a miss means — which is also the single place phase 3b turns a
/// miss into a trap. Every arm that used to `alloc_lisp_val()` is a miss.
///
/// `coll` is borrowed: the RefCountOptimizer releases it at its last use, and
/// runtime ops must not touch input refcounts (single-ownership model). A hit
/// is therefore returned already owned (increfed / shared out).
fn poly_first_opt(coll: *mut LispValLayout) -> Option<*mut LispValLayout> {
    unsafe {
        if coll.is_null() { return None; }
        match (*coll).tag {
            TAG_NIL => None,
            TAG_LIST => {
                let cell = (*coll).data as *mut ConsCellLayout;
                if cell.is_null() { return None; }
                let head = (*cell).head;
                lisp_val_incref(head);
                Some(head)
            }
            TAG_VECTOR => {
                let tl_vec = &*((*coll).data as *const TlVector);
                tl_vec.0.get(0).map(|rc| rc.share_out())
            }
            TAG_MAP => {
                let tl_map = &*((*coll).data as *const TlMap);
                tl_map.0.iter().next().map(|(k, v)| map_entry_vector(k, v))
            }
            TAG_SET => {
                let tl_set = &*((*coll).data as *const TlSet);
                tl_set.0.iter().next().map(map_key_to_lisp_val)
            }
            TAG_RECORD if is_seq_record(coll) => seq_record_nth(coll, 0),
            _ => None,
        }
    }
}

/// `first`: the first element — an ACCESS, so an empty collection TRAPS
/// rather than answering nil (§3.1). `(first xs d)` is the way to ask for a
/// default; it desugars to `(if (seq xs) (first xs) d)`, so the guarded call
/// can never be the one that trips this.
///
/// This includes `(first nil)`, which Clojure answers nil for. The
/// nil-punning that survives is the punning on TOTAL operators — `(count nil)`
/// is still 0, `(conj nil x)` is still `(x)` — because their answers are not
/// lies about a missing element.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_poly_first(coll: *mut LispValLayout) -> *mut LispValLayout {
    poly_first_opt(coll).unwrap_or_else(|| {
        let what = if coll.is_null() { "null" } else { tag_name(unsafe { (*coll).tag }) };
        access_miss("empty", format!("first: empty collection ({what}) has no first element"))
    })
}

/// A borrowed default handed back as an owned result. Null (an absent value
/// at the ABI boundary) becomes a fresh nil rather than a null deref.
fn share_default(default: *mut LispValLayout) -> *mut LispValLayout {
    if default.is_null() {
        alloc_lisp_val()
    } else {
        lisp_val_incref(default);
        default
    }
}

/// `rest`: the remaining elements — TOTAL since phase 2
/// (partial-operations-and-optional-types.md §3.2).
///
/// It is the one member of the family trapping cannot fix: `(rest '())` is a
/// bug, but `(rest '(1))` is a LEGITIMATE answer and the loop terminator.
/// Removing its union therefore needed a value meaning "empty sequence"
/// inside `List(T)` — which is what `()` is. Every arm that used to answer
/// nil now answers the receiver's own empty value; each container keeps its
/// type, so the result stays concrete, and `()` is only needed for lists.
///
/// Emptiness is now asked with `(seq xs)`, never by testing `rest` — every
/// one of those guards was migrated in phase 4.
///
/// `coll` is borrowed: released by the RefCountOptimizer at last use.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_poly_rest(coll: *mut LispValLayout) -> *mut LispValLayout {
    unsafe {
        if coll.is_null() {
            return runtime_empty_list();
        }
        match (*coll).tag {
            // (rest nil) is () — Clojure's answer, and nil-punning on a TOTAL
            // operator, which is the kind that survives.
            TAG_NIL => runtime_empty_list(),
            TAG_LIST => {
                let cell = (*coll).data as *mut ConsCellLayout;
                if cell.is_null() {
                    return runtime_empty_list(); // (rest '()) is ()
                }
                let tail = (*cell).tail;
                if tail.is_null() || (*tail).tag == TAG_NIL {
                    // A cons chain still ends in a nil LispVal; the SEQ view
                    // of that end is `()`. Normalizing here rather than at
                    // every cons site keeps the cell layout untouched.
                    return runtime_empty_list();
                }
                lisp_val_incref(tail);
                tail
            }
            TAG_VECTOR => {
                let tl_vec = &*((*coll).data as *const TlVector);
                let mut rest_vec = tl_vec.0.clone();
                if !rest_vec.is_empty() {
                    rest_vec.pop_front();
                }
                // An EMPTY VECTOR, not nil — `[]` already exists and is
                // already truthy, so a vector never needed a new value.
                let rest = Box::new(TlVector(rest_vec));
                let lisp_val = alloc_lisp_val();
                (*lisp_val).tag = TAG_VECTOR;
                (*lisp_val).data = Box::into_raw(rest) as i64;
                lisp_val
            }
            TAG_MAP => {
                let tl_map = &*((*coll).data as *const TlMap);
                let mut rest = tl_map.0.clone();
                if let Some((k, _)) = rest.iter().next().map(|(k, v)| (k.clone(), v)) {
                    rest.remove(&k);
                }
                let boxed = Box::new(TlMap(rest));
                let lisp_val = alloc_lisp_val();
                (*lisp_val).tag = TAG_MAP;
                (*lisp_val).data = Box::into_raw(boxed) as i64;
                lisp_val
            }
            TAG_SET => {
                let tl_set = &*((*coll).data as *const TlSet);
                let mut rest = tl_set.0.clone();
                if let Some(k) = rest.iter().next().cloned() {
                    rest.remove(&k);
                }
                let boxed = Box::new(TlSet(rest));
                let lisp_val = alloc_lisp_val();
                (*lisp_val).tag = TAG_SET;
                (*lisp_val).data = Box::into_raw(boxed) as i64;
                lisp_val
            }
            // Not a collection at all: still an empty sequence rather than a
            // trap — `rest` is total, and a wrong receiver is `seq`'s
            // question, not this one's.
            _ => runtime_empty_list(),
        }
    }
}

/// seq: convert collection to list, or nil if empty
#[unsafe(no_mangle)]
pub extern "C" fn runtime_poly_seq(coll: *mut LispValLayout) -> *mut LispValLayout {
    unsafe {
        if coll.is_null() {
            return runtime_empty_list();
        }
        match (*coll).tag {
            // (seq nil) is `()` — nil-punning on a TOTAL operator, the kind
            // that survives, exactly like (rest nil) and (count nil).
            TAG_NIL => runtime_empty_list(),
            TAG_LIST => {
                // A list IS a seq, empty or not. TOTAL: `()` comes back as
                // `()`, never as nil — emptiness is `empty?`'s question.
                lisp_val_incref(coll);
                coll
            }
            TAG_VECTOR => {
                let tl_vec = &*((*coll).data as *const TlVector);
                let elems: Vec<*mut LispValLayout> = tl_vec.0.iter()
                    .map(|rc| rc.share_out())
                    .collect();
                // An empty vector yields `()`, which build_list_from_elements
                // already answers for an empty slice.
                build_list_from_elements(&elems)
            }
            TAG_MAP => {
                let tl_map = &*((*coll).data as *const TlMap);
                let entries: Vec<*mut LispValLayout> = tl_map.0.iter()
                    .map(|(k, v)| map_entry_vector(k, v))
                    .collect();
                build_list_from_elements(&entries)
            }
            TAG_SET => {
                let tl_set = &*((*coll).data as *const TlSet);
                let elems: Vec<*mut LispValLayout> = tl_set.0.iter()
                    .map(map_key_to_lisp_val)
                    .collect();
                build_list_from_elements(&elems)
            }
            // Not seqable: the empty seq rather than nil. `seq` is total, and
            // a wrong receiver is a dispatch question, not this one's.
            _ => runtime_empty_list(),
        }
    }
}

/// The body of `get`, with a MISS as `None` (see `poly_first_opt`).
fn poly_get_opt(coll: *mut LispValLayout, key: *mut LispValLayout)
    -> Option<*mut LispValLayout> {
    unsafe {
        if coll.is_null() || key.is_null() { return None; }
        match (*coll).tag {
            TAG_VECTOR => {
                if (*key).tag == TAG_INT {
                    let idx = (*key).data;
                    if idx < 0 { return None; }
                    let tl_vec = &*((*coll).data as *const TlVector);
                    tl_vec.0.get(idx as usize).map(|rc| rc.share_out())
                } else {
                    None
                }
            }
            TAG_MAP => {
                let map_key = lisp_val_to_map_key(key)?;
                let tl_map = &*((*coll).data as *const TlMap);
                tl_map.0.get(&map_key).map(|rc| rc.share_out())
            }
            TAG_SET => {
                let map_key = lisp_val_to_map_key(key)?;
                let tl_set = &*((*coll).data as *const TlSet);
                // Return the element itself (like Clojure)
                tl_set.0.contains(&map_key).then(|| map_key_to_lisp_val(&map_key))
            }
            // (get p :x) — field by name; a miss on a non-field key, like maps.
            TAG_RECORD => {
                let i = record_field_index_by_key(coll, key)?;
                let layout = (*coll).data as *const RecordLayout;
                let field = *(*layout).fields.as_ptr().add(i);
                lisp_val_incref(field);
                Some(field)
            }
            _ => None,
        }
    }
}

/// get: retrieve by key/index, nil if not found. `get` is a QUERY operator —
/// a miss is a normal outcome, so this one keeps returning nil where `first`
/// and `nth` trap (§2's access/query split).
#[unsafe(no_mangle)]
pub extern "C" fn runtime_poly_get(coll: *mut LispValLayout, key: *mut LispValLayout) -> *mut LispValLayout {
    poly_get_opt(coll, key).unwrap_or_else(|| alloc_lisp_val())
}

/// `(get m k d)` — the defaulted arity. Unlike `first`/`nth` this one is not
/// an escape hatch from a trap; it is how you tell "absent" from "present and
/// nil", and it makes the result type `V ⊔ typeof(d)` instead of `(? V)`.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_poly_get_default(
    coll: *mut LispValLayout, key: *mut LispValLayout,
    default: *mut LispValLayout) -> *mut LispValLayout {
    poly_get_opt(coll, key).unwrap_or_else(|| share_default(default))
}

/// The body of `nth`, with an out-of-range index (or a non-indexable
/// receiver) as `None` (see `poly_first_opt`).
fn poly_nth_opt(coll: *mut LispValLayout, index: *mut LispValLayout)
    -> Option<*mut LispValLayout> {
    unsafe {
        if coll.is_null() || index.is_null() { return None; }
        let raw = (*index).data;
        // A negative index is out of range, not a huge unsigned one.
        if raw < 0 { return None; }
        let idx = raw as usize;
        match (*coll).tag {
            TAG_STRING => {
                // CHAR index (agrees with count/seq), not byte index.
                let cstr = (*coll).data as *const i8;
                if cstr.is_null() { return None; }
                let c = std::ffi::CStr::from_ptr(cstr).to_string_lossy().chars().nth(idx)?;
                let v = alloc_lisp_val();
                (*v).tag = TAG_CHAR;
                (*v).data = c as i64;
                Some(v)
            }
            TAG_VECTOR => {
                let tl_vec = &*((*coll).data as *const TlVector);
                tl_vec.0.get(idx).map(|rc| rc.share_out())
            }
            TAG_LIST => {
                let mut cur = coll;
                for _ in 0..idx {
                    if (*cur).tag != TAG_LIST { return None; }
                    let cell = (*cur).data as *mut ConsCellLayout;
                    if cell.is_null() { return None; }
                    cur = (*cell).tail;
                    if cur.is_null() { return None; }
                }
                if (*cur).tag != TAG_LIST { return None; }
                let cell = (*cur).data as *mut ConsCellLayout;
                if cell.is_null() { return None; }
                let head = (*cell).head;
                lisp_val_incref(head);
                Some(head)
            }
            TAG_RECORD if is_seq_record(coll) => seq_record_nth(coll, idx),
            _ => None,
        }
    }
}

/// Element `idx` of a seq record, by stepping it; `None` when it ends first.
/// A trap in the record's own code is raised from here.
fn seq_record_nth(coll: *mut LispValLayout, idx: usize) -> Option<*mut LispValLayout> {
    let walk = || -> Result<Option<*mut LispValLayout>, Trapped> {
        let mut cursor = SeqCursor::of(coll)?;
        let mut left = idx;
        loop {
            match cursor.step()? {
                SeqStep::Elem(x) if left == 0 => return Ok(Some(x)),
                SeqStep::Elem(x) => {
                    lisp_val_decref(x);
                    left -= 1;
                }
                _ => return Ok(None),
            }
        }
    };
    match walk() {
        Ok(found) => found,
        Err(Trapped) => {
            raise();
            None
        }
    }
}

/// nth: retrieve by numeric index (list + vector + string)
///
/// `coll` and `index` are borrowed: released by the RefCountOptimizer at
/// last use.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_poly_nth(coll: *mut LispValLayout, index: *mut LispValLayout) -> *mut LispValLayout {
    poly_nth_opt(coll, index).unwrap_or_else(|| {
        let idx = if index.is_null() { 0 } else { unsafe { (*index).data } };
        let what = if coll.is_null() { "null" } else { tag_name(unsafe { (*coll).tag }) };
        access_miss("index", format!(
            "nth: index {idx} out of range for {what} of length {}", receiver_len(coll)))
    })
}

/// `nth` with an index the caller holds unboxed.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_nth_int(coll: *mut LispValLayout, index: i64) -> *mut LispValLayout {
    unsafe {
        if !coll.is_null() && (*coll).tag == TAG_VECTOR && index >= 0 {
            let tl_vec = &*((*coll).data as *const TlVector);
            if let Some(rc) = tl_vec.0.get(index as usize) {
                return rc.share_out();
            }
        }
        let boxed = alloc_lisp_val();
        (*boxed).tag = TAG_INT;
        (*boxed).data = index;
        let result = runtime_poly_nth(coll, boxed);
        lisp_val_decref(boxed);
        result
    }
}

/// `(nth xs i d)` — the defaulted arity (§3.1's escape hatch).
#[unsafe(no_mangle)]
pub extern "C" fn runtime_poly_nth_default(
    coll: *mut LispValLayout, index: *mut LispValLayout,
    default: *mut LispValLayout) -> *mut LispValLayout {
    poly_nth_opt(coll, index).unwrap_or_else(|| share_default(default))
}

/// conj: type-aware add — prepend for lists, append for vectors, add for sets, assoc pair for maps
#[unsafe(no_mangle)]
pub extern "C" fn runtime_poly_conj(coll: *mut LispValLayout, elem: *mut LispValLayout) -> *mut LispValLayout {
    let result = unsafe {
        match (*coll).tag {
            TAG_NIL => {
                // (conj nil x) → (x) — single element list
                let cell = alloc_cons_cell();
                lisp_val_incref(elem);
                (*cell).head = elem;
                (*cell).tail = alloc_lisp_val(); // nil
                let result = alloc_lisp_val();
                (*result).tag = TAG_LIST;
                (*result).data = cell as i64;
                result
            }
            TAG_LIST => {
                // Prepend
                let cell = alloc_cons_cell();
                lisp_val_incref(elem);
                (*cell).head = elem;
                lisp_val_incref(coll);
                (*cell).tail = coll;
                let result = alloc_lisp_val();
                (*result).tag = TAG_LIST;
                (*result).data = cell as i64;
                result
            }
            TAG_VECTOR => {
                // Append
                let tl_vec = &*((*coll).data as *const TlVector);
                let mut new_vec = tl_vec.0.clone();
                new_vec.push_back(RcLispVal::acquire(elem));
                let tl = Box::new(TlVector(new_vec));
                let result = alloc_lisp_val();
                (*result).tag = TAG_VECTOR;
                (*result).data = Box::into_raw(tl) as i64;
                result
            }
            TAG_SET => {
                if !key_ok("conj", "set element", elem) { return alloc_lisp_val(); }
                if let Some(map_key) = lisp_val_to_map_key(elem) {
                    let tl_set = &*((*coll).data as *const TlSet);
                    let mut new_set = tl_set.0.clone();
                    new_set.insert(map_key);
                    let tl = Box::new(TlSet(new_set));
                    let result = alloc_lisp_val();
                    (*result).tag = TAG_SET;
                    (*result).data = Box::into_raw(tl) as i64;
                    result
                } else {
                    lisp_val_incref(coll);
                    coll
                }
            }
            TAG_MAP => {
                // elem should be a [key value] vector
                if (*elem).tag == TAG_VECTOR {
                    let pair_vec = &*((*elem).data as *const TlVector);
                    if pair_vec.0.len() == 2 {
                        let k = pair_vec.0.get(0).unwrap().ptr();
                        let v = pair_vec.0.get(1).unwrap().ptr();
                        if !key_ok("conj", "map key", k) { return alloc_lisp_val(); }
                        if let Some(map_key) = lisp_val_to_map_key(k) {
                            let tl_map = &*((*coll).data as *const TlMap);
                            let mut new_map = tl_map.0.clone();
                            new_map.insert(map_key, RcLispVal::acquire(v));
                            let tl = Box::new(TlMap(new_map));
                            let result = alloc_lisp_val();
                            (*result).tag = TAG_MAP;
                            (*result).data = Box::into_raw(tl) as i64;
                            result
                        } else {
                            lisp_val_incref(coll);
                            coll
                        }
                    } else {
                        lisp_val_incref(coll);
                        coll
                    }
                } else {
                    lisp_val_incref(coll);
                    coll
                }
            }
            _ => alloc_lisp_val(),
        }
    };
    // coll and elem are borrowed: released by the RefCountOptimizer at last use.
    result
}

/// `conj` for a collection the caller hands over: a vector nobody else holds
/// is appended to in place.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_conj_owned(coll: *mut LispValLayout, elem: *mut LispValLayout) -> *mut LispValLayout {
    unsafe {
        if (*coll).tag == TAG_VECTOR && (*coll).refcount == 1 {
            let tl_vec = &mut *((*coll).data as *mut TlVector);
            tl_vec.0.push_back(RcLispVal::acquire(elem));
            return coll;
        }
    }
    let result = runtime_poly_conj(coll, elem);
    lisp_val_decref(coll);
    result
}

/// assoc: set by key/index → returns same collection type
#[unsafe(no_mangle)]
pub extern "C" fn runtime_poly_assoc(coll: *mut LispValLayout, key: *mut LispValLayout, val: *mut LispValLayout) -> *mut LispValLayout {
    let result = unsafe {
        match (*coll).tag {
            TAG_VECTOR => {
                if (*key).tag == TAG_INT {
                    let idx = (*key).data as usize;
                    let tl_vec = &*((*coll).data as *const TlVector);
                    if idx < tl_vec.0.len() {
                        let mut new_vec = tl_vec.0.clone();
                        // overwrite drops the replaced RcLispVal (decref); val
                        // is borrowed → acquire our own ref.
                        new_vec[idx] = RcLispVal::acquire(val);
                        let tl = Box::new(TlVector(new_vec));
                        let result = alloc_lisp_val();
                        (*result).tag = TAG_VECTOR;
                        (*result).data = Box::into_raw(tl) as i64;
                        result
                    } else {
                        lisp_val_incref(coll);
                        coll // index out of bounds, return unchanged
                    }
                } else {
                    lisp_val_incref(coll);
                    coll
                }
            }
            TAG_MAP => {
                if !key_ok("assoc", "map key", key) { return alloc_lisp_val(); }
                if let Some(map_key) = lisp_val_to_map_key(key) {
                    let tl_map = &*((*coll).data as *const TlMap);
                    let mut new_map = tl_map.0.clone();
                    new_map.insert(map_key, RcLispVal::acquire(val));
                    let tl = Box::new(TlMap(new_map));
                    let result = alloc_lisp_val();
                    (*result).tag = TAG_MAP;
                    (*result).data = Box::into_raw(tl) as i64;
                    result
                } else {
                    lisp_val_incref(coll);
                    coll
                }
            }
            // (assoc p :x 10) — persistent update of a known field. Records
            // are CLOSED: a key that isn't a declared field is a runtime
            // error, not an insertion (the deftype/defrecord distinction
            // collapsed into one construct, choosing closedness — §7.4).
            TAG_RECORD => {
                match record_field_index_by_key(coll, key) {
                    Some(i) => {
                        let layout = (*coll).data as *const RecordLayout;
                        let count = (*layout).field_count as usize;
                        if let Some(declared) = record_field_type((*layout).type_id, i)
                            .filter(|ty| !value_fits_type(val, ty))
                        {
                            let msg = assoc_field_type_error((*layout).type_id, key, val, &declared);
                            trap(msg);
                            return alloc_nil();
                        }
                        // Copy all fields (acquiring), replace index i with val.
                        let fields: Vec<*mut LispValLayout> = (0..count)
                            .map(|j| if j == i { val } else { *(*layout).fields.as_ptr().add(j) })
                            .collect();
                        runtime_record_new((*layout).type_id, count as u32, fields.as_ptr())
                    }
                    None => {
                        let msg = {
                            let key_str = lisp_val_to_display_string(key);
                            let type_id = (*((*coll).data as *const RecordLayout)).type_id;
                            let type_name = record_def_info(type_id).map(|(n, _)| n)
                                .unwrap_or_else(|| format!("#<record:{type_id}>"));
                            format!("cannot assoc {key_str} — records are closed, no such field on {type_name}")
                        };
                        trap(msg);
                        alloc_nil()
                    }
                }
            }
            _ => {
                lisp_val_incref(coll);
                coll // unsupported, return unchanged
            }
        }
    };
    // coll, key, val are borrowed: released by the RefCountOptimizer at last use.
    result
}

/// contains?: membership/key check → returns boxed bool
#[unsafe(no_mangle)]
pub extern "C" fn runtime_poly_contains(coll: *mut LispValLayout, key: *mut LispValLayout) -> *mut LispValLayout {
    let found = unsafe {
        match (*coll).tag {
            TAG_VECTOR => {
                if (*key).tag == TAG_INT {
                    let idx = (*key).data as usize;
                    let tl_vec = &*((*coll).data as *const TlVector);
                    idx < tl_vec.0.len()
                } else {
                    false
                }
            }
            TAG_MAP => {
                if let Some(map_key) = lisp_val_to_map_key(key) {
                    let tl_map = &*((*coll).data as *const TlMap);
                    tl_map.0.contains_key(&map_key)
                } else {
                    false
                }
            }
            TAG_SET => {
                if let Some(map_key) = lisp_val_to_map_key(key) {
                    let tl_set = &*((*coll).data as *const TlSet);
                    tl_set.0.contains(&map_key)
                } else {
                    false
                }
            }
            TAG_RECORD => record_field_index_by_key(coll, key).is_some(),
            _ => false,
        }
    };
    // coll and key are borrowed: released by the RefCountOptimizer at last use.
    let result = alloc_lisp_val();
    unsafe {
        (*result).tag = TAG_BOOL;
        (*result).data = if found { 1 } else { 0 };
    }
    result
}

/// empty?: is collection empty → returns a RAW i64 0/1 (see below)
#[unsafe(no_mangle)]
pub extern "C" fn runtime_poly_empty_q(coll: *mut LispValLayout) -> i64 {
    // A RAW i64 (0/1), not a boxed Bool. `empty?` is the guard of every seq
    // walk now, so a boxed answer would be an allocation per iteration; the
    // dest is `Bool^Native` and codegen compares this against zero. Same
    // shape as `runtime_char_int`/`runtime_nano_time`.
    //
    // `coll` is borrowed: released by the RefCountOptimizer at last use.
    let empty = unsafe {
        if coll.is_null() {
            true
        } else {
            match (*coll).tag {
                TAG_NIL => true,
                // `()` is a TAG_LIST with no cons cell.
                TAG_LIST => is_empty_list(coll),
                TAG_VECTOR => (&*((*coll).data as *const TlVector)).0.is_empty(),
                TAG_MAP => (&*((*coll).data as *const TlMap)).0.is_empty(),
                TAG_SET => (&*((*coll).data as *const TlSet)).0.is_empty(),
                TAG_STRING => {
                    let cstr = (*coll).data as *const i8;
                    cstr.is_null() || *cstr == 0
                }
                // NOT `true`. A record is not an empty collection — that arm
                // made `(empty? (seq [1]))` answer true for every seq cursor.
                // `empty?` is a Seq protocol method now, so a record receiver
                // dispatches to its own impl and never reaches this builtin.
                TAG_RECORD => false,
                _ => true,
            }
        }
    };
    empty as i64
}

// ============================================================================
// Helpers
// ============================================================================

fn map_key_to_lisp_val(key: &MapKey) -> *mut LispValLayout {
    let lisp_val = alloc_lisp_val();
    unsafe {
        match key {
            MapKey::Int(i) => {
                (*lisp_val).tag = TAG_INT;
                (*lisp_val).data = *i;
            }
            MapKey::Bool(b) => {
                (*lisp_val).tag = TAG_BOOL;
                (*lisp_val).data = *b as i64;
            }
            MapKey::Char(c) => {
                (*lisp_val).tag = TAG_CHAR;
                (*lisp_val).data = *c as i64;
            }
            MapKey::String(s) => {
                (*lisp_val).tag = TAG_STRING;
                let c_str = std::ffi::CString::new(s.as_str()).unwrap();
                (*lisp_val).data = c_str.into_raw() as i64;
            }
            MapKey::Keyword(k) => {
                (*lisp_val).tag = TAG_KEYWORD;
                let c_str = std::ffi::CString::new(k.as_str()).unwrap();
                (*lisp_val).data = c_str.into_raw() as i64;
            },
            MapKey::Symbol(name) => {
                (*lisp_val).tag = TAG_SYMBOL;
                let c_str = std::ffi::CString::new(name.as_str()).unwrap();
                (*lisp_val).data = c_str.into_raw() as i64;
            },
        }
    }
    lisp_val
}

/// Build a fresh `[key value]` 2-element vector LispVal from a map entry.
/// The key is materialized fresh (owned, rc 1 → adopt); the value is shared
/// out of the map, so the new vector co-owns it (clone → incref).
fn map_entry_vector(k: &MapKey, v: &RcLispVal) -> *mut LispValLayout {
    let mut vec = imbl::Vector::new();
    vec.push_back(RcLispVal::adopt(map_key_to_lisp_val(k)));
    vec.push_back(v.clone());
    let tl_vec = Box::new(TlVector(vec));
    let result = alloc_lisp_val();
    unsafe {
        (*result).tag = TAG_VECTOR;
        (*result).data = Box::into_raw(tl_vec) as i64;
    }
    result
}

/// Build a cons-cell list from a slice of LispVal pointers.
/// Elements are already incref'd by the caller.
fn build_list_from_elements(elements: &[*mut LispValLayout]) -> *mut LispValLayout {
    // `()` both as the answer for no elements — so `(list)` and `'()` are the
    // same value — and as the chain terminator, which costs no allocation
    // because the singleton is immortal.
    let mut tail = runtime_empty_list();

    for elem in elements.iter().rev() {
        let cons = alloc_cons_cell();
        unsafe {
            (*cons).head = *elem;
            (*cons).tail = tail;
        }
        let new_list = alloc_lisp_val();
        unsafe {
            (*new_list).tag = TAG_LIST;
            (*new_list).data = cons as i64;
        }
        tail = new_list;
    }
    tail
}

/// Monotonic nanoseconds since the first call in this process. Backs the
/// `(nano-time)` primitive — only differences between two readings are
/// meaningful. Shared by both backends (JIT via FFI, evaluator directly).
#[unsafe(no_mangle)]
pub extern "C" fn runtime_nano_time() -> i64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_nanos() as i64
}

/// `(str a b …)` — Clojure semantics: concatenate display forms, with the
/// str-specific overrides (nil contributes "", a Char is its raw character —
/// not the `\a` reader form; strings are already unquoted in display form).
/// The Show-protocol groundwork: show impls build their output with this.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_str(args: *const *mut LispValLayout, count: u64) -> *mut LispValLayout {
    let mut out = String::new();
    for i in 0..count as usize {
        let v = unsafe { *args.add(i) };
        if v.is_null() { continue; }
        unsafe {
            match (*v).tag {
                TAG_NIL => {}
                TAG_CHAR => {
                    if let Some(c) = char::from_u32((*v).data as u32) { out.push(c); }
                }
                _ => out.push_str(&lisp_val_to_display_string(v)),
            }
        }
    }
    let result = alloc_lisp_val();
    unsafe {
        (*result).tag = TAG_STRING;
        let c_str = std::ffi::CString::new(out).unwrap_or_default();
        (*result).data = c_str.into_raw() as i64;
    }
    result
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_string_from_cstr(s: *const i8) -> *mut LispValLayout {
    if s.is_null() {
        return alloc_nil();
    }
    let result = alloc_lisp_val();
    unsafe {
        (*result).tag = TAG_STRING;
        (*result).data = std::ffi::CStr::from_ptr(s).to_owned().into_raw() as i64;
    }
    result
}

/// `(char-at s i)` — the char starting at BYTE offset `i` of a UTF-8
/// string. THE low-level primitive StrSeq steps on (byte offsets keep
/// stepping O(1); the byte width derives from the codepoint in userland).
///
/// An ACCESS: past the end, on a non-boundary offset, or on a non-string
/// receiver it TRAPS. `core.tlsp` uses it BOTH ways and says which is which
/// — `(char-at s i)` where a char must be there (the `first` impls),
/// `(char-at s i nil)` where the question is whether one is (`seq`, `rest`,
/// `strseq-count`). String emptiness is the latter.
fn char_at_opt(s: *mut LispValLayout, index: *mut LispValLayout) -> Option<char> {
    unsafe {
        if s.is_null() || (*s).tag != TAG_STRING || index.is_null() {
            return None;
        }
        let cstr = (*s).data as *const i8;
        if cstr.is_null() { return None; }
        let bytes = std::ffi::CStr::from_ptr(cstr).to_bytes();
        let idx = (*index).data;
        if idx < 0 || idx as usize >= bytes.len() {
            return None;
        }
        std::str::from_utf8(&bytes[idx as usize..])
            .ok()
            .and_then(|rest| rest.chars().next())
    }
}

fn boxed_char(c: char) -> *mut LispValLayout {
    let v = alloc_lisp_val();
    unsafe {
        (*v).tag = TAG_CHAR;
        (*v).data = c as i64;
    }
    v
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_char_at(s: *mut LispValLayout, index: *mut LispValLayout) -> *mut LispValLayout {
    char_at_opt(s, index).map(boxed_char).unwrap_or_else(|| {
        let idx = if index.is_null() { 0 } else { unsafe { (*index).data } };
        access_miss("index", format!(
            "char-at: byte offset {idx} is past the end of the string, or not a char boundary"))
    })
}

/// `(char-at s i d)` — the defaulted arity. This is the form `core.tlsp`'s
/// string seq is written against: `(seq s)` for a String is literally
/// `(if (char-at s 0 nil) s nil)`, i.e. string emptiness IS char-at's miss.
/// The bare arity is the ACCESS (it feeds `first`); this one is the QUERY.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_char_at_default(
    s: *mut LispValLayout, index: *mut LispValLayout,
    default: *mut LispValLayout) -> *mut LispValLayout {
    char_at_opt(s, index).map(boxed_char).unwrap_or_else(|| share_default(default))
}

/// `(char-int c)` — the Unicode codepoint of a Char, as a raw i64
/// (native Int dest, the NanoTime shape). 0 for a non-char receiver —
/// required_arg_types gates the static paths.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_char_int(c: *mut LispValLayout) -> i64 {
    unsafe {
        if !c.is_null() && (*c).tag == TAG_CHAR { (*c).data } else { 0 }
    }
}

// ===== Native arrays (native-arrays.md Phase A) =============================
// Fixed-length contiguous mutable buffers of unboxed scalars. Phase A stores
// every element as 8 bytes (i64 for Int/Char/Bool, f64 bits for Float);
// narrower widths arrive in Phase B. The HANDLE is a normal refcounted
// LispVal; the buffer is owned by the handle and elements own nothing —
// free is buffer + layout, never per-element decrefs.

#[repr(C)]
pub struct ArrayLayout {
    pub elem_tag: u8, // TAG_INT | TAG_FLOAT | TAG_CHAR | TAG_BOOL
    _padding: [u8; 7],
    pub len: u64,
    pub data: *mut u8, // one flat allocation, len * 8 bytes
}

fn array_buffer_layout(len: usize) -> Layout {
    Layout::from_size_align(len.max(1) * 8, 8)
        .expect("runtime::array_buffer_layout: invalid layout")
}

/// Allocate a zero-filled array value. `len < 0` is a runtime error (nil).
#[unsafe(no_mangle)]
pub extern "C" fn runtime_array_new(elem_tag: u8, len: i64) -> *mut LispValLayout {
    if len < 0 {
        trap(format!("make-array: negative length {len}"));
        return alloc_lisp_val();
    }
    let n = len as usize;
    let buf = unsafe { alloc(array_buffer_layout(n)) };
    unsafe { std::ptr::write_bytes(buf, 0, n.max(1) * 8); }
    let layout = Box::into_raw(Box::new(ArrayLayout {
        elem_tag,
        _padding: [0; 7],
        len: len as u64,
        data: buf,
    }));
    let val = alloc_lisp_val();
    unsafe {
        (*val).tag = TAG_ARRAY;
        (*val).data = layout as i64;
    }
    val
}

/// Bounds-check trap for aget/aset! — same graceful contract as
/// `record_type_error_handler`: record the error; the emitted code returns
/// a dummy value and the REPL surfaces the error after the call.
#[unsafe(no_mangle)]
pub extern "C" fn array_bounds_error_handler(idx: i64, len: i64) {
    trap_kind("index", format!("array index out of bounds: index {idx}, length {len}"));
}

pub extern "C" fn null_pointer_error_handler(op: *const std::os::raw::c_char) {
    let msg = format!("{}: NULL pointer", unsafe { std::ffi::CStr::from_ptr(op) }.to_string_lossy());
    trap_kind("null-pointer", msg);
}

// ---- the import-native primitives (proposals/ffi-import-native.md) ----

fn text_of(v: *mut LispValLayout) -> Option<String> {
    unsafe {
        if v.is_null() || (*v).tag != TAG_STRING || (*v).data == 0 { return None; }
        Some(std::ffi::CStr::from_ptr((*v).data as *const std::os::raw::c_char).to_string_lossy().into_owned())
    }
}

fn lisp_int(i: i64) -> *mut LispValLayout {
    let v = alloc_lisp_val();
    unsafe { (*v).tag = TAG_INT; (*v).data = i; }
    v
}

fn lisp_float(f: f64) -> *mut LispValLayout {
    let v = alloc_lisp_val();
    unsafe { (*v).tag = TAG_FLOAT; (*v).data = f.to_bits() as i64; }
    v
}

fn strings_of(v: *mut LispValLayout) -> Option<Vec<String>> {
    unsafe {
        if v.is_null() || (*v).tag == TAG_NIL { return Some(Vec::new()); }
        if (*v).tag != TAG_VECTOR { return None; }
        let vec = &*((*v).data as *const TlVector);
        vec.0.iter().map(|rc| text_of(rc.0)).collect()
    }
}

fn lisp_text(tag: u8, s: &str) -> *mut LispValLayout {
    let v = alloc_lisp_val();
    unsafe {
        (*v).tag = tag;
        (*v).data = std::ffi::CString::new(s).unwrap_or_default().into_raw() as i64;
    }
    v
}

/// A map from keyword names to OWNED values (adopted by the map).
fn lisp_map(pairs: &[(&str, *mut LispValLayout)]) -> *mut LispValLayout {
    let keys: Vec<_> = pairs.iter().map(|(k, _)| lisp_text(TAG_KEYWORD, k)).collect();
    let vals: Vec<_> = pairs.iter().map(|(_, v)| *v).collect();
    let map = runtime_map_new(keys.as_ptr(), vals.as_ptr(), keys.len() as u64);
    for k in keys { lisp_val_decref(k); }
    map
}

/// `(native-decls "lib" "header.h")` — load the library, read the header
/// through libclang, and answer one map per declaration:
/// `{:kind :function :name sym :params [(@ name CType) …] :return CType}` or
/// `{:kind :skipped :name sym :reason "…"}`. Names and types are SYMBOLS so a
/// macro can splice them into `defnative` unchanged. A function the loaded
/// library does not export is `:skipped` too — `:refer :all` must never fail
/// two hundred bindings over one.
pub extern "C" fn runtime_native_decls(handle: *mut JitCompilerHandle, lib: *mut LispValLayout, header: *mut LispValLayout, include_paths: *mut LispValLayout) -> *mut LispValLayout {
    or_raise(native_decls(handle, lib, header, include_paths))
}

fn native_decls(handle: *mut JitCompilerHandle, lib: *mut LispValLayout, header: *mut LispValLayout, include_paths: *mut LispValLayout) -> Result<*mut LispValLayout, Trapped> {
    let tantalisp_ptr = unsafe { (*handle).tantalisp_ptr };
    if tantalisp_ptr.is_null() {
        return fail("native-decls called without Tantalisp context".into());
    }
    let tantalisp = unsafe { &mut *(tantalisp_ptr as *mut Tantalisp<'_>) };
    let (Some(lib), Some(header), Some(include_paths)) = (text_of(lib), text_of(header), strings_of(include_paths)) else {
        return fail("native-decls: expected (native-decls \"lib\" \"header.h\" [\"include-dir\" …])".into());
    };
    let Some(libs) = tantalisp.native_libs_mut() else {
        return fail("native-decls is JIT-only".into());
    };
    if let Err(e) = libs.load(&lib) {
        return fail(e.to_string());
    }
    let decls = match crate::ffi::header_decls::header_decls(&header, &include_paths) {
        Ok(d) => d,
        Err(e) => return fail(e.to_string()),
    };
    use crate::ffi::header_decls::{Decl, struct_deps};
    let skipped = |name: &str, reason: &str| lisp_map(&[
        ("kind", lisp_text(TAG_KEYWORD, "skipped")),
        ("name", lisp_text(TAG_SYMBOL, name)),
        ("reason", lisp_text(TAG_STRING, reason)),
    ]);
    let deps: Vec<Vec<String>> = decls.iter().map(|d| struct_deps(&decls, d)).collect();
    let items: Vec<*mut LispValLayout> = decls.into_iter().zip(deps).map(|(d, deps)| match d {
        Decl::Skipped { name, reason } => skipped(&name, &reason),
        Decl::Constant { name, value } => lisp_map(&[
            ("kind", lisp_text(TAG_KEYWORD, "constant")),
            ("name", lisp_text(TAG_SYMBOL, &name)),
            ("value", const_value(&value)),
            ("structs", symbol_vector(&deps)),
        ]),
        Decl::Struct { name, fields } => lisp_map(&[
            ("kind", lisp_text(TAG_KEYWORD, "struct")),
            ("name", lisp_text(TAG_SYMBOL, &name)),
            ("fields", bindings_vector(&fields)),
            ("structs", symbol_vector(&deps)),
        ]),
        Decl::Function { name, params, ret } => {
            if libs.symbol(Some(&lib), &name).is_err() {
                return skipped(&name, &format!("not exported by {lib}"));
            }
            lisp_map(&[
                ("kind", lisp_text(TAG_KEYWORD, "function")),
                ("name", lisp_text(TAG_SYMBOL, &name)),
                ("params", bindings_vector(&params)),
                ("return", decl_type(&ret)),
                ("structs", symbol_vector(&deps)),
            ])
        }
    }).collect();
    Ok(build_list_from_elements(&items))
}

fn decl_type(t: &crate::ffi::header_decls::DeclType) -> *mut LispValLayout {
    use crate::ffi::header_decls::DeclType;
    match t {
        DeclType::C(ct) => lisp_text(TAG_SYMBOL, &ct.to_string()),
        DeclType::Struct(name) => lisp_text(TAG_SYMBOL, name),
        DeclType::StructPtr(name) => build_list_from_elements(&[lisp_text(TAG_SYMBOL, "Ptr"), lisp_text(TAG_SYMBOL, name)]),
        DeclType::Array(elem, n) => build_list_from_elements(&[lisp_text(TAG_SYMBOL, "Array"), decl_type(elem), lisp_int(*n as i64)]),
    }
}

fn const_value(v: &crate::ffi::header_decls::ConstValue) -> *mut LispValLayout {
    use crate::ffi::header_decls::ConstValue;
    match v {
        ConstValue::Int(i) => lisp_int(*i),
        ConstValue::Float(f) => lisp_float(*f),
        ConstValue::Struct { name, values } => {
            let mut items = vec![lisp_text(TAG_SYMBOL, "new"), lisp_text(TAG_SYMBOL, name)];
            items.extend(values.iter().map(const_value));
            build_list_from_elements(&items)
        }
    }
}

fn bindings_vector(bindings: &[(String, crate::ffi::header_decls::DeclType)]) -> *mut LispValLayout {
    let items: Vec<_> = bindings.iter().map(|(name, t)| build_list_from_elements(&[
        lisp_text(TAG_SYMBOL, "@"),
        lisp_text(TAG_SYMBOL, name),
        decl_type(t),
    ])).collect();
    runtime_vector_new(items.as_ptr(), items.len() as u64)
}

fn symbol_vector(names: &[String]) -> *mut LispValLayout {
    let items: Vec<_> = names.iter().map(|n| lisp_text(TAG_SYMBOL, n)).collect();
    runtime_vector_new(items.as_ptr(), items.len() as u64)
}

/// `(error msg)` — abandon the form with a runtime error.
pub extern "C" fn runtime_error(msg: *mut LispValLayout) -> *mut LispValLayout {
    trap_kind("error", text_of(msg).unwrap_or_else(|| lisp_val_to_display_string(msg)));
    alloc_nil()
}

/// `(error msg data)` — `data` rides in the trap.
pub extern "C" fn runtime_error_with_data(msg: *mut LispValLayout, data: *mut LispValLayout) -> *mut LispValLayout {
    lisp_val_incref(data);
    set_exit(Some(Exit::Trap {
        kind: "error".to_string(),
        message: text_of(msg).unwrap_or_else(|| lisp_val_to_display_string(msg)),
        data,
    }));
    raise();
    alloc_nil()
}

const TRAP_TAG: &str = "core/trap";

fn is_trap_tag(tag: *mut LispValLayout) -> bool {
    !tag.is_null()
        && unsafe { (*tag).tag } == TAG_KEYWORD
        && lisp_val_data_as_string(tag).as_deref() == Some(TRAP_TAG)
}

fn trap_record_type_id() -> Option<u32> {
    let ptr = ACTIVE_TANTALISP.with(|slot| slot.get());
    if ptr.is_null() {
        return None;
    }
    let tantalisp = unsafe { &*(ptr as *const Tantalisp<'_>) };
    match tantalisp.namespaces.resolve_type_fqn(crate::ir::namespaces::CORE_NAMESPACE_NAME, "Trap") {
        Some(Type::Record { tid, .. }) => Some(tid.0),
        _ => None,
    }
}

/// A trap as the value a `:core/trap` handler receives: a `core/Trap`
/// record. Owned by the caller. Takes over `data`.
fn trap_record(kind: &str, message: &str, data: *mut LispValLayout) -> *mut LispValLayout {
    let data = if data.is_null() { alloc_nil() } else { data };
    let fields = [lisp_text(TAG_KEYWORD, kind), lisp_text(TAG_STRING, message), data];
    let record = match trap_record_type_id() {
        Some(tid) => runtime_record_new(tid, 3, fields.as_ptr()),
        None => runtime_vector_new(fields.as_ptr(), 3),
    };
    for f in fields {
        lisp_val_decref(f);
    }
    record
}

/// The exit a `core/Trap` record stands for, when it is raised again.
fn exit_of_thrown(value: *mut LispValLayout) -> Exit {
    unsafe {
        if (*value).tag == TAG_RECORD && Some(runtime_record_type_id(value)) == trap_record_type_id() {
            let rec = (*value).data as *const RecordLayout;
            let fields = (*rec).fields.as_ptr();
            let (kind, message, data) = (*fields, *fields.add(1), *fields.add(2));
            let data = if (*data).tag == TAG_NIL {
                std::ptr::null_mut()
            } else {
                lisp_val_incref(data);
                data
            };
            return Exit::Trap {
                kind: lisp_val_data_as_string(kind).unwrap_or_else(|| "runtime".to_string()),
                message: text_of(message).unwrap_or_else(|| lisp_val_to_display_string(message)),
                data,
            };
        }
    }
    lisp_val_incref(value);
    Exit::Trap { kind: "thrown".to_string(), message: lisp_val_to_display_string(value), data: value }
}

/// What the prompt for `tag` receives from the exit in progress, if that
/// exit is its own. Owned by the caller; the exit is over.
fn take_exit_for(tag: *mut LispValLayout) -> Option<*mut LispValLayout> {
    let exit = take_exit();
    match exit {
        Some(Exit::Abort { tag: target, value }) if lisp_val_equal(target, tag) => {
            lisp_val_decref(target);
            Some(value)
        }
        Some(Exit::Trap { kind, message, data }) if is_trap_tag(tag) => Some(trap_record(&kind, &message, data)),
        None if is_trap_tag(tag) =>
            Some(trap_record("runtime", "runtime trap without a recorded error", std::ptr::null_mut())),
        other => {
            set_exit(other);
            None
        }
    }
}

/// Call a function value with boxed arguments, as an indirect call does.
unsafe fn call_function_value(
    dispatch_cache_ptr: *mut std::ffi::c_void,
    fn_table_ptr: *mut std::ffi::c_void,
    compiler_handle_ptr: *mut std::ffi::c_void,
    f: *mut LispValLayout,
    args: &[*mut LispValLayout],
) -> Result<*mut LispValLayout, Trapped> {
    unsafe {
        if f.is_null() || (*f).tag != TAG_LAMBDA {
            let tag = if f.is_null() { TAG_NIL } else { (*f).tag };
            return fail_kind("not-callable",
                format!("Error: cannot call a value of type {} — it is not a function", tag_name(tag)));
        }
        let closure = (*f).data as *mut ClosureLayout;
        specialize_and_call(dispatch_cache_ptr, fn_table_ptr, compiler_handle_ptr,
            closure as *mut std::ffi::c_void, (*closure).function_id, args.as_ptr(), args.len() as u32)
    }
}

/// `(call-with-prompt tag thunk handler)`.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_call_with_prompt(
    dispatch_cache_ptr: *mut std::ffi::c_void,
    fn_table_ptr: *mut std::ffi::c_void,
    compiler_handle_ptr: *mut std::ffi::c_void,
    tag: *mut LispValLayout,
    thunk: *mut LispValLayout,
    handler: *mut LispValLayout,
) -> *mut LispValLayout {
    or_raise(unsafe {
        let depth = trap::push_prompt(tag);
        let returned = call_function_value(dispatch_cache_ptr, fn_table_ptr, compiler_handle_ptr, thunk, &[]);
        trap::truncate_prompts(depth);
        match returned {
            Ok(value) => Ok(value),
            Err(Trapped) => match take_exit_for(tag) {
                Some(value) => {
                    let handled = call_function_value(
                        dispatch_cache_ptr, fn_table_ptr, compiler_handle_ptr, handler, &[value]);
                    lisp_val_decref(value);
                    handled
                }
                None => Err(Trapped),
            },
        }
    })
}

/// `(abort-to-prompt tag value)`.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_abort_to_prompt(tag: *mut LispValLayout, value: *mut LispValLayout) -> *mut LispValLayout {
    if trap::has_prompt(tag) {
        lisp_val_incref(tag);
        lisp_val_incref(value);
        set_exit(Some(Exit::Abort { tag, value }));
    } else if is_trap_tag(tag) {
        set_exit(Some(exit_of_thrown(value)));
    } else {
        set_exit(Some(Exit::Trap {
            kind: "no-prompt".to_string(),
            message: format!("abort-to-prompt: no prompt for {} is open", lisp_val_to_display_string(tag)),
            data: std::ptr::null_mut(),
        }));
    }
    raise();
    alloc_nil()
}

/// `(unwind-protect thunk cleanup)`.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_unwind_protect(
    dispatch_cache_ptr: *mut std::ffi::c_void,
    fn_table_ptr: *mut std::ffi::c_void,
    compiler_handle_ptr: *mut std::ffi::c_void,
    thunk: *mut LispValLayout,
    cleanup: *mut LispValLayout,
) -> *mut LispValLayout {
    or_raise(unsafe {
        let returned = call_function_value(dispatch_cache_ptr, fn_table_ptr, compiler_handle_ptr, thunk, &[]);
        let pending = if returned.is_err() { take_exit() } else { None };
        let cleaned = call_function_value(dispatch_cache_ptr, fn_table_ptr, compiler_handle_ptr, cleanup, &[]);
        match (returned, cleaned) {
            (Ok(value), Ok(ignored)) => {
                lisp_val_decref(ignored);
                Ok(value)
            }
            (Ok(value), Err(Trapped)) => {
                lisp_val_decref(value);
                Err(Trapped)
            }
            (Err(Trapped), Ok(ignored)) => {
                lisp_val_decref(ignored);
                set_exit(pending);
                Err(Trapped)
            }
            (Err(Trapped), Err(Trapped)) => {
                if let Some(replaced) = pending {
                    replaced.release();
                }
                Err(Trapped)
            }
        }
    })
}

static GENSYM_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A symbol name no reader can produce twice: `prefix__N`, with `N` drawn
/// from one process-wide counter.
pub(crate) fn next_gensym(prefix: &str) -> String {
    let n = GENSYM_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    format!("{prefix}__{n}")
}

/// `(gensym "t")` — a fresh symbol named `t__N`.
pub extern "C" fn runtime_gensym(prefix: *mut LispValLayout) -> *mut LispValLayout {
    match text_of(prefix) {
        Some(prefix) => lisp_text(TAG_SYMBOL, &next_gensym(&prefix)),
        None => {
            trap("gensym: expected a string prefix, as in (gensym \"t\")".to_string());
            alloc_nil()
        }
    }
}

/// A form as the runtime value a macro function receives for it: the inverse
/// of `lisp_val_to_sexpr`, and the same value a `quote` of the form builds.
/// Atoms become boxed scalars, strings, symbols and keywords; a list becomes
/// a chain of cons cells; a vector, map or set becomes the runtime
/// collection. The result is owned by the caller.
///
/// A map or set whose key or element a runtime map cannot hold faithfully is
/// refused, before anything is allocated for it: the error names the type
/// and the key.
pub(crate) fn sexpr_to_lisp_val(form: &SExpr) -> Result<*mut LispValLayout, String> {
    check_form_keys(form)?;
    Ok(form_to_lisp_val(form))
}

fn check_form_keys(form: &SExpr) -> Result<(), String> {
    let hashable = |e: &SExpr| matches!(e,
        SExpr::Int(_) | SExpr::Bool(_) | SExpr::Char(_) | SExpr::String(_) | SExpr::Keyword(..) | SExpr::Symbol(..));
    let kind = |e: &SExpr| match e {
        SExpr::List(_) => "a List",
        SExpr::Vector(_) => "a Vector",
        SExpr::Map(_) => "a Map",
        SExpr::Set(_) => "a Set",
        SExpr::Float(_) => "a Float",
        _ => "this value",
    };
    match form {
        SExpr::List(xs) | SExpr::Vector(xs) => xs.iter().try_for_each(check_form_keys),
        SExpr::Map(pairs) => pairs.iter().try_for_each(|(k, v)| {
            if !hashable(k) {
                return Err(format!("{} cannot be a map key: {k}", kind(k)));
            }
            check_form_keys(v)
        }),
        SExpr::Set(xs) => xs.iter().try_for_each(|x| {
            if !hashable(x) {
                return Err(format!("{} cannot be a set element: {x}", kind(x)));
            }
            Ok(())
        }),
        SExpr::BuiltinFn(..) | SExpr::Atom(_) => Err(format!("{form} is not a form the reader can produce")),
        _ => Ok(()),
    }
}

fn form_to_lisp_val(form: &SExpr) -> *mut LispValLayout {
    let scalar = |tag: u8, data: i64| {
        let v = alloc_lisp_val();
        unsafe { (*v).tag = tag; (*v).data = data; }
        v
    };
    let qualified = |ns: &str, name: &str| if ns.is_empty() { name.to_string() } else { format!("{ns}/{name}") };
    match form {
        SExpr::Int(i) => scalar(TAG_INT, *i),
        SExpr::Float(f) => scalar(TAG_FLOAT, f.to_bits() as i64),
        SExpr::Char(c) => scalar(TAG_CHAR, *c as i64),
        SExpr::Bool(b) => scalar(TAG_BOOL, *b as i64),
        SExpr::String(s) => lisp_text(TAG_STRING, s),
        // A special form or an operator keeps its bare name whatever
        // namespace the reader stamped on it, as `quote` lowers it.
        SExpr::Symbol(ns, name) if crate::ir::special_forms::is_special_form(name)
            || crate::ir::special_forms::is_prim_op(ns, name) => lisp_text(TAG_SYMBOL, name),
        SExpr::Symbol(ns, name) => lisp_text(TAG_SYMBOL, &qualified(ns, name)),
        SExpr::Keyword(ns, name) => lisp_text(TAG_KEYWORD, &qualified(ns, name)),
        SExpr::List(xs) => {
            let mut tail = runtime_empty_list();
            for x in xs.iter().rev() {
                let cell = alloc_cons_cell();
                unsafe {
                    (*cell).head = form_to_lisp_val(x);
                    (*cell).tail = tail;
                }
                tail = scalar(TAG_LIST, cell as i64);
            }
            tail
        }
        SExpr::Vector(xs) => {
            let elems: Vec<*mut LispValLayout> = xs.iter().map(form_to_lisp_val).collect();
            runtime_vector_new(elems.as_ptr(), elems.len() as u64)
        }
        SExpr::Map(pairs) => {
            let keys: Vec<*mut LispValLayout> = pairs.iter().map(|(k, _)| form_to_lisp_val(k)).collect();
            let vals: Vec<*mut LispValLayout> = pairs.iter().map(|(_, v)| form_to_lisp_val(v)).collect();
            let map = runtime_map_new(keys.as_ptr(), vals.as_ptr(), keys.len() as u64);
            for k in keys { lisp_val_decref(k); }
            map
        }
        SExpr::Set(xs) => {
            let elems: Vec<*mut LispValLayout> = xs.iter().map(form_to_lisp_val).collect();
            let set = runtime_set_new(elems.as_ptr(), elems.len() as u64);
            for e in elems { lisp_val_decref(e); }
            set
        }
        SExpr::BuiltinFn(..) | SExpr::Atom(_) => alloc_nil(),
    }
}

/// Call compiled code that has the all-boxed ABI `(env, args…) -> ptr`.
pub(crate) fn call_boxed(fn_ptr: *const u8, env: *mut LispValLayout, args: &[*mut LispValLayout]) -> Result<*mut LispValLayout, Trapped> {
    let mut call_args: Vec<*mut LispValLayout> = Vec::with_capacity(1 + args.len());
    call_args.push(env);
    call_args.extend_from_slice(args);

    let ffi = (args.len() > 4).then(|| {
        use libffi::middle::{Arg, Cif, Type};
        let cif = Cif::new((0..call_args.len()).map(|_| Type::pointer()), Type::pointer());
        let ffi_args: Vec<Arg> = call_args.iter().map(Arg::new).collect();
        (cif, ffi_args)
    });
    protected(|| unsafe { call_all_ptr(fn_ptr, &call_args, ffi.as_ref()) })
}

/// `(spit path content)` — write a file, overwriting.
pub extern "C" fn runtime_spit(path: *mut LispValLayout, content: *mut LispValLayout) -> *mut LispValLayout {
    let msg = match (text_of(path), text_of(content)) {
        (Some(path), Some(content)) => match std::fs::write(&path, content) {
            Ok(()) => return alloc_nil(),
            Err(e) => format!("spit: cannot write {path}: {e}"),
        },
        _ => "spit: expected (spit \"path\" \"content\")".into(),
    };
    trap(msg);
    alloc_nil()
}

/// Box one element read from an array buffer (the generic/boxed access path
/// and display both use this).
unsafe fn array_elem_boxed(layout: *const ArrayLayout, i: usize) -> *mut LispValLayout {
    let raw = unsafe { *((*layout).data as *const i64).add(i) };
    let v = alloc_lisp_val();
    unsafe {
        (*v).tag = (*layout).elem_tag;
        (*v).data = raw;
    }
    v
}

/// Generic-path element read: `(aget arr i)` where the array's static type
/// was not known. Boxes the element — correct, slow, exactly the escape
/// hatch the design promises. Errors (nil) on non-array/oob.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_array_get(arr: *mut LispValLayout, idx: *mut LispValLayout) -> *mut LispValLayout {
    unsafe {
        if arr.is_null() || (*arr).tag != TAG_ARRAY {
            trap_kind("type", "aget: not an array".to_string());
            return alloc_lisp_val();
        }
        let layout = (*arr).data as *const ArrayLayout;
        let i = (*idx).data;
        if i < 0 || i as u64 >= (*layout).len {
            array_bounds_error_handler(i, (*layout).len as i64);
            return alloc_lisp_val();
        }
        array_elem_boxed(layout, i as usize)
    }
}

/// Widen-only coercion of a boxed value into an array's element slot.
/// Int→Float widens (numeric-tower rule); Float→Int and every other
/// mismatch is an error (None).
unsafe fn array_store_value(layout: *mut ArrayLayout, i: usize, val: *mut LispValLayout) -> Option<()> {
    unsafe {
        let slot = ((*layout).data as *mut i64).add(i);
        match ((*val).tag, (*layout).elem_tag) {
            (t, e) if t == e => { *slot = (*val).data; Some(()) }
            (TAG_INT, TAG_FLOAT) => {
                *slot = ((*val).data as f64).to_bits() as i64;
                Some(())
            }
            _ => None,
        }
    }
}

/// Generic-path element write. Returns the stored value (Clojure's aset).
#[unsafe(no_mangle)]
pub extern "C" fn runtime_array_set(arr: *mut LispValLayout, idx: *mut LispValLayout, val: *mut LispValLayout) -> *mut LispValLayout {
    unsafe {
        if arr.is_null() || (*arr).tag != TAG_ARRAY {
            trap_kind("type", "aset!: not an array".to_string());
            return alloc_lisp_val();
        }
        let layout = (*arr).data as *mut ArrayLayout;
        let i = (*idx).data;
        if i < 0 || i as u64 >= (*layout).len {
            array_bounds_error_handler(i, (*layout).len as i64);
            return alloc_lisp_val();
        }
        if array_store_value(layout, i as usize, val).is_none() {
            trap(format!(
                "aset!: cannot store {} into an array of {}",
                tag_name((*val).tag), tag_name((*layout).elem_tag)));
            return alloc_lisp_val();
        }
        lisp_val_incref(val);
        val
    }
}

/// Generic-path length. -1 signals not-an-array (with the error slot set).
#[unsafe(no_mangle)]
pub extern "C" fn runtime_array_len(arr: *mut LispValLayout) -> i64 {
    unsafe {
        if arr.is_null() || (*arr).tag != TAG_ARRAY {
            trap_kind("type", "alength: not an array".to_string());
            return 0;
        }
        (*((*arr).data as *const ArrayLayout)).len as i64
    }
}

pub(crate) fn tag_name(tag: u8) -> &'static str {
    match tag {
        TAG_INT => "Int",
        TAG_FLOAT => "Float",
        TAG_CHAR => "Char",
        TAG_BOOL => "Bool",
        TAG_STRING => "String",
        TAG_LIST => "List",
        TAG_VECTOR => "Vector",
        TAG_MAP => "Map",
        TAG_SET => "Set",
        TAG_NIL => "Nil",
        TAG_ARRAY => "Array",
        TAG_ATOM => "Atom",
        TAG_PTR => "Ptr",
        TAG_RECORD => "Record",
        TAG_LAMBDA => "Function",
        TAG_SYMBOL => "Symbol",
        TAG_KEYWORD => "Keyword",
        _ => "?",
    }
}

/// An absent value at the ABI boundary is nil; a cell always holds a box.
fn atom_value(val: *mut LispValLayout) -> *mut LispValLayout {
    if val.is_null() {
        alloc_lisp_val()
    } else {
        lisp_val_incref(val);
        val
    }
}

/// `(atom v)`: a new cell holding `v`. Borrows `v`; the result is owned.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_atom_new(val: *mut LispValLayout, witness: u32) -> *mut LispValLayout {
    if let Some(elem) = atom_witness_type(witness) {
        if !unsafe { value_fits_type(val, &elem) } {
            trap_kind("type", format!("atom: cannot create an (Atom {}) holding {}",
                type_display_name(&elem), with_article(&unsafe { value_type_name(val) })));
            return alloc_lisp_val();
        }
    }
    let cell = alloc_lisp_val();
    unsafe {
        (*cell).tag = TAG_ATOM;
        (*cell).type_id = witness;
        (*cell).data = atom_value(val) as i64;
    }
    cell
}

/// `(deref a)`: the current value, as an owned reference — a later `reset!`
/// may drop the cell's own reference while the caller still holds this one.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_atom_deref(atom: *mut LispValLayout) -> *mut LispValLayout {
    if !receiver_tag_ok("deref", atom, TAG_ATOM) { return alloc_lisp_val(); }
    let val = unsafe { (*atom).data } as *mut LispValLayout;
    lisp_val_incref(val);
    val
}

/// `(deref a)` through an `(Atom T)` view: the code that follows was compiled
/// for a `T`, so the value is checked before it is handed over. The cell's own
/// type is not consulted — a dynamic cell holding a `T` is as good as a typed
/// one.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_atom_deref_as(atom: *mut LispValLayout, witness: u32) -> *mut LispValLayout {
    if !receiver_tag_ok("deref", atom, TAG_ATOM) { return alloc_lisp_val(); }
    let val = unsafe { (*atom).data } as *mut LispValLayout;
    if let Some(elem) = atom_witness_type(witness) {
        if !unsafe { value_fits_type(val, &elem) } {
            trap_kind("type", format!("deref: this code reads the atom as an (Atom {}), but it holds {}",
                type_display_name(&elem), with_article(&unsafe { value_type_name(val) })));
            return alloc_lisp_val();
        }
    }
    lisp_val_incref(val);
    val
}

/// `(reset! a v)`: store `v` and answer it. Borrows both; the result is owned.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_atom_reset(atom: *mut LispValLayout, val: *mut LispValLayout) -> *mut LispValLayout {
    if !receiver_tag_ok("reset!", atom, TAG_ATOM) { return alloc_lisp_val(); }
    if let Some(elem) = atom_witness_type(unsafe { (*atom).type_id }) {
        if !unsafe { value_fits_type(val, &elem) } {
            trap_kind("type", format!("cannot reset! an (Atom {}) to {}",
                type_display_name(&elem), with_article(&unsafe { value_type_name(val) })));
            return alloc_lisp_val();
        }
    }
    let stored = atom_value(val);
    unsafe {
        let old = (*atom).data as *mut LispValLayout;
        (*atom).data = stored as i64;
        lisp_val_decref(old);
    }
    lisp_val_incref(stored);
    stored
}

/// `(type x)` — the RUNTIME tag of a value, as a keyword (`:Int`, `:List`,
/// `:Nil`). A record answers with its own type NAME (`:Point`), not `:Record`
/// — the tag is one for every `deftype`, and the name is what the caller
/// means by "what is this"; it falls back to `:Record` outside an execution
/// window, where the def table is unreachable.
///
/// Deliberately tag-level: it cannot see the static type, the representation
/// or which specialization ran — `(type 5)` is `:Int` whether the value lived
/// natively in a register or boxed on the heap. `(inferred-type e)` is the static
/// half of the pair (partial-operations-and-optional-types.md §3.3).
#[unsafe(no_mangle)]
pub extern "C" fn runtime_type_keyword(val: *mut LispValLayout) -> *mut LispValLayout {
    // A null pointer is the absent value, same reading as everywhere else.
    let name = if val.is_null() {
        "Nil".to_string()
    } else {
        match unsafe { (*val).tag } {
            TAG_RECORD => record_type_name(val).unwrap_or_else(|| "Record".to_string()),
            TAG_PTR => lisp_val_type_id(val).and_then(type_def_name).unwrap_or_else(|| "Ptr".to_string()),
            tag => tag_name(tag).to_string(),
        }
    };
    let result = alloc_lisp_val();
    unsafe {
        (*result).tag = TAG_KEYWORD;
        let c_str = std::ffi::CString::new(name).unwrap_or_default();
        (*result).data = c_str.into_raw() as i64;
    }
    result
}

/// The `deftype` name behind a TAG_RECORD value, via the same
/// `ACTIVE_TANTALISP` hook `record_show_string` uses. `None` outside an
/// execution window or for an unregistered `type_id`.
fn record_type_name(val: *mut LispValLayout) -> Option<String> {
    let type_id = unsafe {
        let layout = (*val).data as *const RecordLayout;
        if layout.is_null() {
            return None;
        }
        (*layout).type_id
    };
    type_def_name(TypeId(type_id))
}

/// The def-table name of a `TypeId`, through `ACTIVE_TANTALISP`; `None`
/// outside an execution window or for an unregistered id.
fn type_def_name(tid: TypeId) -> Option<String> {
    let ptr = ACTIVE_TANTALISP.with(|slot| slot.get());
    if ptr.is_null() {
        return None;
    }
    let t = unsafe { &*(ptr as *const Tantalisp) };
    t.namespaces.type_def(tid).map(|d| d.name().to_string())
}

/// The nominal guard on a struct field access found a pointer stamped with
/// a DIFFERENT struct. Ids arrive as the header stores them (`tid + 1`).
#[unsafe(no_mangle)]
pub extern "C" fn cstruct_type_error_handler(actual: u32, expected: u32) {
    let name = |raw: u32| raw.checked_sub(1)
        .and_then(|t| type_def_name(TypeId(t)))
        .unwrap_or_else(|| format!("#<struct:{raw}>"));
    let msg = format!("Runtime type error: expected a {}, found a {}", name(expected), name(actual));
    trap_kind("type", msg);
}

pub(crate) fn header_type_id(tid: TypeId) -> u32 {
    tid.0 + 1
}

/// The struct a TAG_PTR value was stamped with, if any (see `LispValLayout::type_id`).
pub(crate) fn lisp_val_type_id(val: *mut LispValLayout) -> Option<TypeId> {
    unsafe { (*val).type_id.checked_sub(1).map(TypeId) }
}

unsafe extern "C" {
    fn calloc(count: usize, size: usize) -> *mut std::ffi::c_void;
}

/// A C-owned copy of a Lisp string's bytes, for storing a `CStr` INTO C
/// memory: the Lisp buffer belongs to a refcounted box that may be gone by
/// the time C reads the field. Leaked until step 19 like the struct itself.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_cstr_dup(s: *const std::os::raw::c_char) -> *mut std::os::raw::c_char {
    unsafe {
        let bytes = std::ffi::CStr::from_ptr(s).to_bytes_with_nul();
        let copy = calloc(1, bytes.len()) as *mut u8;
        ptr::copy_nonoverlapping(bytes.as_ptr(), copy, bytes.len());
        copy as *mut std::os::raw::c_char
    }
}

/// Zeroed C memory for a `defnativestruct` constructor. `calloc`, not the
/// Rust allocator, so a `(free p)` through libc matches it. Owned by nobody
/// until `:owned` lands (ffi-implementation step 19).
#[unsafe(no_mangle)]
pub extern "C" fn runtime_cstruct_alloc(size: u64) -> *mut u8 {
    unsafe { calloc(1, size.max(1) as usize) as *mut u8 }
}

/// `(array T v1 v2 …)` / `(array T coll)` — build from values, or copy from
/// a single list/vector argument. Elements coerce widen-only.
#[unsafe(no_mangle)]
pub extern "C" fn runtime_array_from_values(elem_tag: u8, args: *const *mut LispValLayout, count: u64) -> *mut LispValLayout {
    or_raise(unsafe { array_from_values(elem_tag, args, count) })
}

unsafe fn array_from_values(elem_tag: u8, args: *const *mut LispValLayout, count: u64) -> Result<*mut LispValLayout, Trapped> {
    unsafe {
        // Single collection argument ⇒ copy-convert (Clojure's into-array).
        if count == 1 {
            let only = *args;
            if !only.is_null() && matches!((*only).tag, TAG_LIST | TAG_VECTOR | TAG_NIL) {
                let mut elems: Vec<*mut LispValLayout> = Vec::new();
                match (*only).tag {
                    TAG_VECTOR => {
                        let tl_vec = &*((*only).data as *const TlVector);
                        elems.extend(tl_vec.0.iter().map(|rc| rc.ptr()));
                    }
                    TAG_LIST => {
                        let mut cur = only;
                        while !cur.is_null() && (*cur).tag == TAG_LIST {
                            let cell = (*cur).data as *mut ConsCellLayout;
                            if cell.is_null() { break; }
                            elems.push((*cell).head);
                            cur = (*cell).tail;
                        }
                    }
                    _ => {} // nil ⇒ empty array
                }
                let arr = runtime_array_new(elem_tag, elems.len() as i64);
                if (*arr).tag != TAG_ARRAY { return Ok(arr); }
                let layout = (*arr).data as *mut ArrayLayout;
                for (i, e) in elems.iter().enumerate() {
                    if array_store_value(layout, i, *e).is_none() {
                        lisp_val_decref(arr);
                        return fail(format!(
                            "array: element {i} is {}, expected {}",
                            tag_name((**e).tag), tag_name(elem_tag)));
                    }
                }
                return Ok(arr);
            }
        }
        // Literal values.
        let arr = runtime_array_new(elem_tag, count as i64);
        if (*arr).tag != TAG_ARRAY { return Ok(arr); }
        let layout = (*arr).data as *mut ArrayLayout;
        for i in 0..count as usize {
            let v = *args.add(i);
            if array_store_value(layout, i, v).is_none() {
                lisp_val_decref(arr);
                return fail(format!(
                    "array: element {i} is {}, expected {}",
                    tag_name((*v).tag), tag_name(elem_tag)));
            }
        }
        Ok(arr)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runtime_println(val: *mut LispValLayout) -> *mut LispValLayout {
    let s = lisp_val_to_display_string(val);
    println!("{}", s);
    let nil = alloc_lisp_val();
    unsafe { (*nil).tag = TAG_NIL; }
    nil
}


pub extern "C" fn runtime_require(handle: *mut JitCompilerHandle, spec: *mut LispValLayout) -> *mut LispValLayout {
    or_raise(require(handle, spec))
}

fn require(handle: *mut JitCompilerHandle, spec: *mut LispValLayout) -> Result<*mut LispValLayout, Trapped> {
    let tantalisp_ptr = unsafe { (*handle).tantalisp_ptr };
    if tantalisp_ptr.is_null() {
        return fail("require called without Tantalisp context".into());
    }
    let tantalisp = unsafe { &mut *(tantalisp_ptr as *mut Tantalisp<'_>) };
    let Ok(spec) = lisp_val_to_sexpr(spec) else {
        return fail("invalid require spec expr".into());
    };
    match tantalisp.process_require(spec) {
        Ok(_) => Ok(alloc_nil()),
        Err(e) => fail(format!("require failed {e}")),
    }
}

fn alloc_nil() -> *mut LispValLayout {
    let nil = alloc_lisp_val();
    unsafe { (*nil).tag = TAG_NIL; }
    nil
}

fn or_raise(result: Result<*mut LispValLayout, Trapped>) -> *mut LispValLayout {
    match result {
        Ok(v) => v,
        Err(Trapped) => {
            raise();
            alloc_nil()
        }
    }
}

pub fn lisp_val_to_display_string(val: *mut LispValLayout) -> String {
    if val.is_null() { return "nil".to_string(); }
    unsafe {
        match (*val).tag {
            TAG_INT => format!("{}", (*val).data),
            TAG_FLOAT => format!("{:?}", f64::from_bits((*val).data as u64)),
            TAG_CHAR => crate::parser::char_display(
                char::from_u32((*val).data as u32).unwrap_or('\u{FFFD}')),
            TAG_BOOL => if (*val).data != 0 { "true".to_string() } else { "false".to_string() },
            TAG_STRING => {
                let str_ptr = (*val).data as *const i8;
                if str_ptr.is_null() { return "\"\"".to_string(); }
                let c_str = std::ffi::CStr::from_ptr(str_ptr);
                c_str.to_string_lossy().into_owned()
            }
            TAG_SYMBOL => {
                let str_ptr = (*val).data as *const i8;
                if str_ptr.is_null() { return "".to_string(); }
                std::ffi::CStr::from_ptr(str_ptr).to_string_lossy().into_owned()
            }
            TAG_KEYWORD => {
                let str_ptr = (*val).data as *const i8;
                if str_ptr.is_null() { return ":".to_string(); }
                format!(":{}", std::ffi::CStr::from_ptr(str_ptr).to_string_lossy())
            }
            TAG_NIL => "nil".to_string(),
            TAG_LAMBDA => "#<lambda>".to_string(),
            TAG_LIST => {
                // An IMPROPER list — one whose final tail is neither the end
                // of the chain nor nil — prints in dotted notation. Dropping
                // the tail silently made `(cons "a" "b")` render as `("a")`,
                // indistinguishable from the proper one-element list it is
                // not, so a CORRECT relational answer like `(_.0 . _.1)`
                // looked wrong. `improper_tail` is only ever set to a
                // non-TAG_LIST value, so the recursion below cannot loop.
                let mut parts = Vec::new();
                let mut cur = val;
                let mut improper_tail: *mut LispValLayout = std::ptr::null_mut();
                while !cur.is_null() {
                    if (*cur).tag != TAG_LIST {
                        if (*cur).tag != TAG_NIL { improper_tail = cur; }
                        break;
                    }
                    let cell = (*cur).data as *mut ConsCellLayout;
                    if cell.is_null() { break; }
                    parts.push(lisp_val_to_display_string((*cell).head));
                    cur = (*cell).tail;
                }
                if improper_tail.is_null() {
                    format!("({})", parts.join(" "))
                } else {
                    format!("({} . {})", parts.join(" "),
                            lisp_val_to_display_string(improper_tail))
                }
            }
            TAG_VECTOR => {
                let tl_vec = &*((*val).data as *const TlVector);
                let contents: Vec<String> = tl_vec.0.iter().map(|e| lisp_val_to_display_string(e.ptr())).collect();
                format!("[{}]", contents.join(" "))
            }
            TAG_MAP => {
                let tl_map = &*((*val).data as *const TlMap);
                let entries: Vec<String> = tl_map.0.iter().map(|(k, v)| {
                    let key_str = match k {
                        MapKey::Int(i) => format!("{}", i),
                        MapKey::Bool(b) => if *b { "true".to_string() } else { "false".to_string() },
                        MapKey::Char(c) => crate::parser::char_display(*c),
                        MapKey::String(s) => format!("\"{}\"", s),
                        MapKey::Keyword(k) => format!(":{}", k),
                        MapKey::Symbol(name) => name.clone(),
                    };
                    format!("{} {}", key_str, lisp_val_to_display_string(v.ptr()))
                }).collect();
                format!("{{{}}}", entries.join(", "))
            }
            TAG_SET => {
                let tl_set = &*((*val).data as *const TlSet);
                let contents: Vec<String> = tl_set.0.iter().map(|k| {
                    match k {
                        MapKey::Int(i) => format!("{}", i),
                        MapKey::Bool(b) => if *b { "true".to_string() } else { "false".to_string() },
                        MapKey::Char(c) => crate::parser::char_display(*c),
                        MapKey::String(s) => format!("\"{}\"", s),
                        MapKey::Keyword(k) => format!(":{}", k),
                        MapKey::Symbol(name) => name.clone(),
                    }
                }).collect();
                format!("#{{{}}}", contents.join(" "))
            }
            TAG_ARRAY => {
                // Element type, a bounded prefix, and the length — never
                // dump a million elements to the REPL.
                let layout = (*val).data as *const ArrayLayout;
                if layout.is_null() { return "#array".to_string(); }
                let len = (*layout).len as usize;
                let shown = len.min(8);
                let elems: Vec<String> = (0..shown).map(|i| {
                    let e = array_elem_boxed(layout, i);
                    let s = lisp_val_to_display_string(e);
                    lisp_val_decref(e);
                    s
                }).collect();
                let ellipsis = if len > shown { " …" } else { "" };
                format!("#array<{}>[{}{} : {}]",
                    tag_name((*layout).elem_tag), elems.join(" "), ellipsis, len)
            }
            TAG_ATOM => format!("#<atom {}>",
                lisp_val_to_display_string((*val).data as *mut LispValLayout)),
            TAG_PTR => match lisp_val_type_id(val).and_then(type_def_name) {
                Some(name) => format!("#<{name} {:#x}>", (*val).data),
                None => format!("#<ptr {:#x}>", (*val).data),
            },
            TAG_RECORD => {
                // A user Show impl wins over the default form (Show c2) —
                // this covers every display site at once: REPL results,
                // println, str, and records nested inside collections.
                if let Some(s) = record_show_string(val) { return s; }
                let record = (*val).data as *const RecordLayout;
                if record.is_null() { return "#<record>".to_string(); }
                let type_id = (*record).type_id;
                let count = (*record).field_count as usize;
                let vals: Vec<String> = (0..count)
                    .map(|i| lisp_val_to_display_string(*(*record).fields.as_ptr().add(i)))
                    .collect();
                // #Point{:x 1 :y 2} when the def table is reachable;
                // positional fallback outside an execution window.
                match record_def_info(type_id) {
                    Some((name, field_names)) if field_names.len() == count => {
                        let body = field_names.iter().zip(&vals)
                            .map(|(n, v)| format!(":{n} {v}"))
                            .collect::<Vec<_>>().join(" ");
                        format!("#{name}{{{body}}}")
                    }
                    _ => format!("#<record:{type_id}>{{{}}}", vals.join(" ")),
                }
            }
            _ => format!("<unknown tag={}>", (*val).tag),
        }
    }
}

fn closure_layout(count: usize) -> Layout {
    let size = mem::size_of::<ClosureLayout>() + count * mem::size_of::<*mut LispValLayout>();
    Layout::from_size_align(size, mem::align_of::<ClosureLayout>())
        .expect("runtime::closure_layout: Invalid layout for ClosureLayout")
}

fn record_layout(count: usize) -> Layout {
    let size = mem::size_of::<RecordLayout>() + count * mem::size_of::<*mut LispValLayout>();
    Layout::from_size_align(size, mem::align_of::<RecordLayout>())
        .expect("runtime::record_layout: Invalid layout for RecordLayout")
}

fn free_lisp_val(val: *mut LispValLayout) {
    if val.is_null() {
        return;
    }

    let tag = unsafe { (*val).tag };
    match tag {
        TAG_STRING | TAG_SYMBOL | TAG_KEYWORD => {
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
        TAG_VECTOR => {
            unsafe {
                // Dropping the Box drops the imbl::Vector, which drops each
                // RcLispVal in its uniquely-owned nodes → decref. Shared (Arc)
                // nodes are only dropped when the last referencing collection
                // dies, so shared elements are decref'd exactly once.
                drop(Box::from_raw((*val).data as *mut TlVector));
            }
        }
        TAG_MAP => {
            unsafe {
                drop(Box::from_raw((*val).data as *mut TlMap));
            }
        }
        TAG_SET => {
            unsafe {
                // TlSet stores MapKeys (no LispVal pointers); just drop the box.
                drop(Box::from_raw((*val).data as *mut TlSet));
            }
        }
        TAG_RECORD => {
            unsafe {
                let record = (*val).data as *mut RecordLayout;
                let count = (*record).field_count as usize;
                for i in 0..count {
                    lisp_val_decref(*(*record).fields.as_ptr().add(i));
                }
                dealloc(record as *mut u8, record_layout(count));
            }
        }
        TAG_ARRAY => {
            // Buffer then layout — NEVER per-element decrefs (scalar
            // elements own nothing; that's the whole refcount contract).
            unsafe {
                let layout = (*val).data as *mut ArrayLayout;
                if !(*layout).data.is_null() {
                    dealloc((*layout).data, array_buffer_layout((*layout).len as usize));
                }
                drop(Box::from_raw(layout));
            }
        }
        TAG_ATOM => lisp_val_decref(unsafe { (*val).data } as *mut LispValLayout),
        TAG_INT | TAG_FLOAT | TAG_CHAR | TAG_BOOL | TAG_NIL => {
            // No internal data to free
            // Note: LispVal wrapper is freed by caller (lisp_val_decref)
        }
        TAG_PTR => {
            // The pointee is C's (no :owned/:free yet) — only the shell goes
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
            TAG_INT | TAG_BOOL | TAG_CHAR  =>  println!("LispVal(tag={}, refcount={}, data={})", v.tag, v.refcount, v.data),
            TAG_LAMBDA | TAG_LIST | TAG_STRING | TAG_SYMBOL | TAG_VECTOR | TAG_MAP | TAG_SET | TAG_RECORD =>  println!("LispVal(tag={}, refcount={}, data={:#x})", v.tag, v.refcount, v.data as usize),
            _ => {
                eprintln!("Warning: Unknown tag {} in lval_print_refcount", v.tag);
            }
        }

    }
}

#[cfg(test)]
mod record_tests {
    use super::*;

    fn int_val(n: i64) -> *mut LispValLayout {
        let v = alloc_lisp_val();
        unsafe { (*v).tag = TAG_INT; (*v).data = n; }
        v
    }

    fn make_record(type_id: u32, fields: &[*mut LispValLayout]) -> *mut LispValLayout {
        runtime_record_new(type_id, fields.len() as u32, fields.as_ptr())
    }

    #[test]
    fn record_new_acquires_fields_and_free_releases_them() {
        // Fields are BORROWED by runtime_record_new: caller's rc-1 refs must
        // become rc-2 (record's own ref), then drop back to 1 when the record
        // dies — the caller's ref must survive the record's whole lifetime.
        let a = int_val(1);
        let b = int_val(2);
        let rec = make_record(7, &[a, b]);

        unsafe {
            assert_eq!((*rec).tag, TAG_RECORD);
            assert_eq!((*a).refcount, 2, "record must acquire its own field ref");
            assert_eq!((*b).refcount, 2);
        }
        assert_eq!(runtime_record_type_id(rec), 7);

        lisp_val_decref(rec);
        unsafe {
            assert_eq!((*a).refcount, 1, "record death must release exactly its own ref");
            assert_eq!((*b).refcount, 1);
        }
        lisp_val_decref(a);
        lisp_val_decref(b);
    }

    #[test]
    fn record_type_id_of_a_non_record_is_the_sentinel() {
        let n = int_val(3);
        assert_eq!(runtime_record_type_id(n), u32::MAX);
        assert_eq!(runtime_record_type_id(std::ptr::null_mut()), u32::MAX);
        lisp_val_decref(n);
    }

    #[test]
    fn record_equality_is_nominal_then_structural() {
        let mk = |tid: u32, x: i64, y: i64| {
            let a = int_val(x);
            let b = int_val(y);
            let r = make_record(tid, &[a, b]);
            lisp_val_decref(a);
            lisp_val_decref(b);
            r
        };
        let p1 = mk(1, 10, 20);
        let p2 = mk(1, 10, 20);
        let p3 = mk(1, 10, 99);
        let q = mk(2, 10, 20); // same fields, different nominal type

        assert!(lisp_val_equal(p1, p2), "same type, same fields");
        assert!(!lisp_val_equal(p1, p3), "same type, different fields");
        assert!(!lisp_val_equal(p1, q), "identical fields must not cross nominal types");

        for r in [p1, p2, p3, q] { lisp_val_decref(r); }
    }

    fn str_val(s: &str) -> *mut LispValLayout {
        let v = alloc_lisp_val();
        let c = std::ffi::CString::new(s).unwrap();
        unsafe { (*v).tag = TAG_STRING; (*v).data = c.into_raw() as i64; }
        v
    }

    fn nil_val() -> *mut LispValLayout {
        let v = alloc_lisp_val();
        unsafe { (*v).tag = TAG_NIL; }
        v
    }

    /// `(cons head tail)` at the runtime layer — the tail is a plain LispVal,
    /// which is exactly why an improper tail is representable at all.
    fn cons_val(head: *mut LispValLayout, tail: *mut LispValLayout) -> *mut LispValLayout {
        let cell = alloc_cons_cell();
        unsafe {
            (*cell).head = head;
            (*cell).tail = tail;
            let v = alloc_lisp_val();
            (*v).tag = TAG_LIST;
            (*v).data = cell as i64;
            v
        }
    }

    #[test]
    fn improper_list_prints_in_dotted_notation() {
        // Until 2026-08-11 the display walk stopped at a non-list tail and
        // DISCARDED it, so `(cons 1 "a")` printed as `(1)` — identical to the
        // proper one-element list it is not. That made a correct miniKanren
        // answer `(_.0 . _.1)` look wrong; found porting microKanren.
        // Strings render unquoted here — this is the `display` path, not `pr`.
        let improper = cons_val(int_val(1), str_val("a"));
        assert_eq!(lisp_val_to_display_string(improper), "(1 . a)");

        let proper = cons_val(int_val(1), nil_val());
        assert_eq!(lisp_val_to_display_string(proper), "(1)");

        // A longer chain reports only the final tail as dotted.
        let long = cons_val(int_val(1), cons_val(int_val(2), int_val(3)));
        assert_eq!(lisp_val_to_display_string(long), "(1 2 . 3)");

        // A null tail is the other spelling of "end of list".
        let null_tail = cons_val(int_val(9), std::ptr::null_mut());
        assert_eq!(lisp_val_to_display_string(null_tail), "(9)");

        for v in [improper, proper, long, null_tail] { lisp_val_decref(v); }
    }

    #[test]
    fn record_display_without_context_is_positional() {
        // No ACTIVE_TANTALISP in unit tests — the graceful fallback shape.
        let a = int_val(1);
        let b = int_val(2);
        let rec = make_record(9, &[a, b]);
        assert_eq!(lisp_val_to_display_string(rec), "#<record:9>{1 2}");
        lisp_val_decref(rec);
        lisp_val_decref(a);
        lisp_val_decref(b);
    }

    #[test]
    fn record_get_dyn_without_context_errors_gracefully() {
        let a = int_val(1);
        let rec = make_record(3, &[a]);
        // The field name is a boxed String LispVal (how codegen passes it).
        let name = alloc_lisp_val();
        unsafe {
            (*name).tag = TAG_STRING;
            (*name).data = std::ffi::CString::new("x").unwrap().into_raw() as i64;
        }

        let out = runtime_record_get_dyn(std::ptr::null_mut(), rec, name);
        unsafe { assert_eq!((*out).tag, TAG_NIL, "no context → nil, not a crash"); }
        assert!(take_runtime_error().expect("an error must be recorded").contains("context"));

        // And a non-record receiver reports the field, not a crash.
        let n = int_val(5);
        let out2 = runtime_record_get_dyn(std::ptr::null_mut(), n, name);
        unsafe { assert_eq!((*out2).tag, TAG_NIL); }
        assert!(take_runtime_error().expect("error").contains(".x"));

        for v in [out, out2, rec, a, n, name] { lisp_val_decref(v); }
    }

    #[test]
    fn records_nest_structurally_in_equality_and_display() {
        // A record holding a record just recurses (the §6.3 composition claim).
        let inner_a = int_val(1);
        let inner1 = make_record(1, &[inner_a]);
        let inner_b = int_val(1);
        let inner2 = make_record(1, &[inner_b]);
        let outer1 = make_record(2, &[inner1]);
        let outer2 = make_record(2, &[inner2]);

        assert!(lisp_val_equal(outer1, outer2));
        assert_eq!(lisp_val_to_display_string(outer1), "#<record:2>{#<record:1>{1}}");

        for v in [outer1, outer2, inner1, inner2, inner_a, inner_b] { lisp_val_decref(v); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    #[test]
    fn empty_list_is_one_immortal_value() {
        // It is a SINGLETON: every loop that runs off the end of a sequence
        // gets this same pointer, which is the allocation `rest` returning
        // nil used to avoid.
        let a = runtime_empty_list();
        let b = runtime_empty_list();
        assert_eq!(a, b, "() must be one value, not one per call");
        assert!(is_empty_list(a));
        unsafe {
            assert_eq!((*a).tag, TAG_LIST, "() is a LIST, not nil — no new tag");
            assert_eq!((*a).data, 0, "…with no cons cell, which is what empty MEANS");
        }
    }

    #[test]
    fn an_immortal_is_never_written_to_and_never_freed() {
        // The point of the IMMORTAL_RC sentinel over a large starting count:
        // there is no program size at which this stops holding, because the
        // refcount is not a count and is never touched. A "big enough" number
        // would be a guess about how much churn a program can do — freeing
        // the shared `()` on the guess being wrong, with no reproducer.
        let e = runtime_empty_list();
        unsafe { assert_eq!((*e).refcount, IMMORTAL_RC); }

        for _ in 0..100_000 {
            lisp_val_incref(e);
        }
        unsafe {
            assert_eq!((*e).refcount, IMMORTAL_RC, "incref must not touch an immortal");
        }
        // Far more releases than acquires — the exact imbalance that would
        // free a refcounted value, and the one a starting count only survives
        // until the program is big enough.
        for _ in 0..1_000_000 {
            lisp_val_decref(e);
        }
        unsafe {
            assert_eq!((*e).refcount, IMMORTAL_RC, "decref must not touch an immortal");
            assert_eq!((*e).tag, TAG_LIST, "…and the value is still intact");
            assert_eq!((*e).data, 0);
        }
        assert_eq!(runtime_empty_list(), e, "still the same singleton afterwards");
    }

    #[test]
    fn ordinary_values_are_unaffected_by_the_immortal_check() {
        // -1 is unreachable for a live value (decref frees at <= 0), so the
        // sentinel cannot collide with a real count.
        let v = alloc_lisp_val();
        unsafe { assert_eq!((*v).refcount, 1); }
        lisp_val_incref(v);
        unsafe { assert_eq!((*v).refcount, 2); }
        lisp_val_decref(v);
        unsafe { assert_eq!((*v).refcount, 1); }
        lisp_val_decref(v); // frees
    }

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
        lisp_val_decref(result);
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

    // ----- equality (lisp_val_equal / runtime_eq) ------------------------------

    fn mk_int(n: i64) -> *mut LispValLayout {
        let v = alloc_lisp_val();
        unsafe { (*v).tag = TAG_INT; (*v).data = n; }
        v
    }

    fn mk_tagged_str(tag: u8, s: &str) -> *mut LispValLayout {
        let v = alloc_lisp_val();
        let p = CString::new(s).unwrap().into_raw();
        unsafe { (*v).tag = tag; (*v).data = p as i64; }
        v
    }

    #[test]
    fn test_eq_scalars() {
        // ints
        let (a, b, c) = (mk_int(5), mk_int(5), mk_int(6));
        assert!(lisp_val_equal(a, b), "5 == 5");
        assert!(!lisp_val_equal(a, c), "5 != 6");
        // keywords — the motivating case (= :a :a)
        let (ka, ka2, kb) = (
            mk_tagged_str(TAG_KEYWORD, "a"),
            mk_tagged_str(TAG_KEYWORD, "a"),
            mk_tagged_str(TAG_KEYWORD, "b"),
        );
        assert!(lisp_val_equal(ka, ka2), ":a == :a");
        assert!(!lisp_val_equal(ka, kb), ":a != :b");

        for v in [a, b, c, ka, ka2, kb] { lisp_val_decref(v); }
    }

    #[test]
    fn test_eq_distinguishes_tags() {
        // symbol "a" and string "a" must NOT be equal (no scalar collision)
        let sym = mk_tagged_str(TAG_SYMBOL, "a");
        let string = mk_tagged_str(TAG_STRING, "a");
        assert!(!lisp_val_equal(sym, string), "'a != \"a\"");
        // cross-tag: int vs keyword
        let i = mk_int(1);
        let kw = mk_tagged_str(TAG_KEYWORD, "a");
        assert!(!lisp_val_equal(i, kw), "1 != :a");

        for v in [sym, string, i, kw] { lisp_val_decref(v); }
    }

    #[test]
    fn test_eq_nulls() {
        assert!(lisp_val_equal(ptr::null_mut(), ptr::null_mut()), "null == null");
        let v = mk_int(1);
        assert!(!lisp_val_equal(v, ptr::null_mut()), "val != null");
        assert!(!lisp_val_equal(ptr::null_mut(), v), "null != val");
        lisp_val_decref(v);
    }

    #[test]
    fn test_eq_lists() {
        let a = build_list_from_elements(&[mk_int(1), mk_int(2), mk_int(3)]);
        let b = build_list_from_elements(&[mk_int(1), mk_int(2), mk_int(3)]);
        let prefix = build_list_from_elements(&[mk_int(1), mk_int(2)]);
        let diff = build_list_from_elements(&[mk_int(1), mk_int(9), mk_int(3)]);

        assert!(lisp_val_equal(a, b), "(1 2 3) == (1 2 3)");
        assert!(!lisp_val_equal(a, prefix), "(1 2 3) != (1 2) — prefix is not equal");
        assert!(!lisp_val_equal(prefix, a), "(1 2) != (1 2 3) — other direction");
        assert!(!lisp_val_equal(a, diff), "(1 2 3) != (1 9 3)");

        for v in [a, b, prefix, diff] { lisp_val_decref(v); }
    }

    #[test]
    fn test_eq_vectors() {
        let mk = |xs: &[i64]| {
            let elems: Vec<_> = xs.iter().map(|&n| mk_int(n)).collect();
            runtime_vector_new(elems.as_ptr(), elems.len() as u64)
        };
        let a = mk(&[1, 2, 3]);
        let b = mk(&[1, 2, 3]);
        let shorter = mk(&[1, 2]);
        let diff = mk(&[1, 2, 4]);

        assert!(lisp_val_equal(a, b), "[1 2 3] == [1 2 3]");
        assert!(!lisp_val_equal(a, shorter), "[1 2 3] != [1 2] — length differs");
        assert!(!lisp_val_equal(a, diff), "[1 2 3] != [1 2 4]");

        for v in [a, b, shorter, diff] { lisp_val_decref(v); }
    }

    #[test]
    fn test_eq_sets() {
        let mk = |xs: &[i64]| {
            let elems: Vec<_> = xs.iter().map(|&n| mk_int(n)).collect();
            runtime_set_new(elems.as_ptr(), elems.len() as u64)
        };
        // same members, different insertion order -> still equal
        let a = mk(&[1, 2, 3]);
        let b = mk(&[3, 1, 2]);
        let diff = mk(&[1, 2, 4]);

        assert!(lisp_val_equal(a, b), "set 1,2,3 == set 3,1,2 (order-independent)");
        assert!(!lisp_val_equal(a, diff), "set 1,2,3 != set 1,2,4");

        for v in [a, b, diff] { lisp_val_decref(v); }
    }

    #[test]
    fn test_eq_maps() {
        let mk = |pairs: &[(i64, i64)]| {
            let keys: Vec<_> = pairs.iter().map(|&(k, _)| mk_int(k)).collect();
            let vals: Vec<_> = pairs.iter().map(|&(_, v)| mk_int(v)).collect();
            runtime_map_new(keys.as_ptr(), vals.as_ptr(), pairs.len() as u64)
        };
        let a = mk(&[(1, 10), (2, 20)]);
        let b = mk(&[(2, 20), (1, 10)]); // same entries, different order
        let diff_val = mk(&[(1, 10), (2, 99)]);
        let diff_size = mk(&[(1, 10)]);

        assert!(lisp_val_equal(a, b), "map 1->10,2->20 == same entries reordered");
        assert!(!lisp_val_equal(a, diff_val), "differing value -> not equal");
        assert!(!lisp_val_equal(a, diff_size), "differing size -> not equal");

        for v in [a, b, diff_val, diff_size] { lisp_val_decref(v); }
    }

    #[test]
    fn test_eq_lambda_identity() {
        // lambdas compare by data pointer identity
        let a = alloc_lisp_val();
        let b = alloc_lisp_val();
        let c = alloc_lisp_val();
        unsafe {
            (*a).tag = TAG_LAMBDA; (*a).data = 0xBEEF;
            (*b).tag = TAG_LAMBDA; (*b).data = 0xBEEF; // same identity
            (*c).tag = TAG_LAMBDA; (*c).data = 0xCAFE; // different
            assert!(lisp_val_equal(a, b), "same closure ptr -> equal");
            assert!(!lisp_val_equal(a, c), "different closure ptr -> not equal");
            // free only the LispVal boxes (data is a fake ptr, not a real closure)
            drop(Box::from_raw(a));
            drop(Box::from_raw(b));
            drop(Box::from_raw(c));
        }
    }

    #[test]
    fn test_runtime_eq_boxes_and_borrows_args() {
        let a = mk_int(7);
        let b = mk_int(7);
        unsafe { (*a).refcount = 2; (*b).refcount = 2; }

        let res = runtime_equals(a, b);
        unsafe {
            assert_eq!((*res).tag, TAG_BOOL, "result is a boxed bool");
            assert_eq!((*res).data, 1, "7 == 7 -> true");
            // Single-ownership model: operands are borrowed, NOT consumed.
            // The RefCountOptimizer releases them at last use, so runtime_equals
            // must leave their refcounts untouched.
            assert_eq!((*a).refcount, 2, "runtime_equals borrows operand a (no decref)");
            assert_eq!((*b).refcount, 2, "runtime_equals borrows operand b (no decref)");
        }
        lisp_val_decref(res);
        unsafe { (*a).refcount = 1; (*b).refcount = 1; }
        lisp_val_decref(a);
        lisp_val_decref(b);
    }

    // ----- structural-sharing refcounting (RcLispVal / Option B) ---------------
    //
    // A persistent update shares most elements with its source via imbl's Arc
    // nodes. Both collections must co-own a shared rc-typed element, so freeing
    // BOTH must decref it exactly as many times as it was increfed — no double-
    // free, no leak. These are deterministic (no heap-nondeterminism), and they
    // FAIL on the pre-RcLispVal code where `clone()` shared element pointers
    // without increfing while `free_lisp_val` decref'd each one.

    #[test]
    fn test_vector_push_shares_element_no_double_free() {
        let l = mk_int(42);
        // keep-alive: the test holds one ref independent of any collection, so
        // we can read l's refcount AFTER both collections are freed.
        lisp_val_incref(l);
        unsafe { assert_eq!((*l).refcount, 2); }

        let elems = [l];
        let v1 = runtime_vector_new(elems.as_ptr(), 1); // adopt: v1 owns 1 of l's refs
        let x = mk_int(9);
        let v2 = runtime_vector_push(v1, x); // v2 co-owns l (shared via imbl)

        // free both collections
        lisp_val_decref(v1);
        lisp_val_decref(v2);

        // l must be back to exactly the keep-alive ref: freed once per owner,
        // never twice. (Buggy code decref'd it to 0 here → use-after-free.)
        unsafe {
            assert_eq!((*l).refcount, 1, "shared element double-freed or leaked");
        }
        lisp_val_decref(l); // cleanup keep-alive
        lisp_val_decref(x); // mk(1) + acquire(2) - v2 free(1) = 1 remaining
    }

    #[test]
    fn test_map_assoc_shares_value_no_double_free() {
        let l = mk_int(7); // shared map value (rc-typed stand-in)
        lisp_val_incref(l); // keep-alive
        unsafe { assert_eq!((*l).refcount, 2); }

        let key_a = mk_tagged_str(TAG_KEYWORD, "a");
        let keys = [key_a];
        let vals = [l];
        let m1 = runtime_map_new(keys.as_ptr(), vals.as_ptr(), 1); // adopt l

        // assoc a NEW key → m2 shares :a's value (l) with m1
        let key_b = mk_tagged_str(TAG_KEYWORD, "b");
        let x = mk_int(2);
        let m2 = runtime_map_assoc(m1, key_b, x);

        lisp_val_decref(m1);
        lisp_val_decref(m2);

        unsafe {
            assert_eq!((*l).refcount, 1, "shared map value double-freed or leaked");
        }
        lisp_val_decref(l);
        // keys/x are borrowed by the FFI ops (map_new adopts the value, not the
        // key; assoc acquires its own ref to x) — clean up the test's refs.
        lisp_val_decref(key_a);
        lisp_val_decref(key_b);
        lisp_val_decref(x);
    }
}
