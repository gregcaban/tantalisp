use std::collections::HashMap;
use crate::ir::compilation_state::CompilationState;

use super::ir_types::{BlockId, Constant, FunctionId, Operator, Rep, SsaId, SymbolId, Type, TypeId, TypedValue};
use crate::ffi::layout::FieldSlot;



/// Which half of `(inferred-type e)`'s answer a placeholder stands for.
/// The form answers a map — `{:type "Int" :rep :Native}` — so the two leaves
/// are deferred separately and the map around them is built at lower time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InferredField {
    /// The inferred `Type`, rendered as a String (`"List<Int>"`). A String,
    /// not a keyword: static types are structured and a keyword cannot carry
    /// `List<Int>` or `(Int | Nil)`.
    Type,
    /// The `Rep`, as the keyword `:Native` or `:Boxed` — a closed two-value
    /// set, so a keyword is exactly right and is comparable with `=`.
    Rep,
}

#[derive(Debug, Clone)]
pub enum Instruction {
    // LOAD constant value 
    Const {
        dest: TypedValue,
        value: Constant
    },
    // Primitive (BuiltIn) operations (arithmetic, comparison)
    PrimOp {
        dest: TypedValue,
        op: Operator,
        args: Vec<SsaId>
    },
    // Call a statically known function (call direct, enables inlining)
    DirectCall {
        dest: TypedValue,
        func: FunctionId, // Statically known function ID
        args: Vec<SsaId>
    },
    // Call an arbitrary function (indirect, via pointer)
    Call {
        dest: TypedValue,
        func: SsaId,
        args: Vec<SsaId>,
        /// Args are in the callee's DECLARED shape. Set by emit_call's
        /// build-time variadic packing; consulted only for variadic callees —
        /// a raw-shape call must stay indirect (runtime packs), and guessing
        /// packedness from arity is ambiguous for rest-only fns.
        packed: bool
    },
    NativeCall { 
        dest: TypedValue,
        func: SymbolId, 
        args: Vec<SsaId>
    },
    // Load the C value in `slot` (a ctype at a byte offset) from the address
    // held by a TAG_PTR value. `guard` is the struct the pointer must be
    // stamped with — `Some` for a field access, `None` for `ptr-deref` —
    // and an unstamped pointer (a void* narrowed by declaration) passes.
    // A `Struct` slot does not load: it yields a stamped pointer INTO the
    // memory, C's array-decay reading of an embedded struct.
    PtrLoad { dest: TypedValue, ptr: SsaId, slot: FieldSlot, guard: Option<TypeId> },
    // Store `value` into `slot` at the address held by a TAG_PTR value; an
    // embedded `Struct` slot is memcpy'd from the value's memory.
    PtrStore { ptr: SsaId, slot: FieldSlot, value: SsaId, guard: Option<TypeId> },
    // A `defnativestruct` constructor body: zeroed C memory of `size`
    // bytes, each arg stored at its slot (scalars copied in, a pointer's
    // address copied, an embedded struct memcpy'd from the arg's memory),
    // boxed as a TAG_PTR stamped with `type_id`. Args are borrowed. The
    // memory is owned by nobody until step 19.
    MakeCStruct { dest: TypedValue, type_id: TypeId, size: u64, slots: Vec<FieldSlot>, args: Vec<SsaId> },
    // Make closure (create lambda) - captures environment
    MakeClosure {
        dest: TypedValue,
        func: FunctionId,
        captures: Vec<SsaId>,
    },
    // Create a vector literal 
    MakeVector {
        dest: TypedValue,
        elements: Vec<SsaId>
    },
    // Create a map literal {k1 v1 k2 v2 ...}
    MakeMap {
        dest: TypedValue,
        elements: Vec<SsaId>  // [k1, v1, k2, v2, ...]
    },
    // Create a set literal #{e1 e2 ...}
    MakeSet {
        dest: TypedValue,
        elements: Vec<SsaId>
    },
    // Make list
    MakeList {
        dest: TypedValue,
        elements: Vec<SsaId>
    },
    // Increment reference count 
    Retain {
        value: SsaId
    },
    // Decrement reference count (may free)
    Release {
        value: SsaId
    },
    // Runtime type assertion
    TypeAssert {
        dest:TypedValue,
        value: SsaId,
        expected_type: Type
    },
    // Occurrence narrowing (SP1): a branch-head def of the scrutinee of an
    // `(if s …)` truthiness test. Unlike TypeAssert it carries NO expected
    // type — at build time the scrutinee's type is usually unknown; inference
    // computes the dest type from the value's CURRENT type and the branch
    // polarity (`narrow_truthy`/`narrow_falsy`), and recomputes it in every
    // specialized clone. Lowered beside TypeAssert into Box/Unbox/elide;
    // never reaches codegen.
    Narrow {
        dest: TypedValue,
        value: SsaId,
        truthy: bool
    },
    // Numeric coercion 
    Coerce { 
        dest: TypedValue,
        value: SsaId,
        from: Type,
        to: Type
    }, 
    // Phi node
    Phi {
        dest: TypedValue,
        incoming: Vec<(SsaId, BlockId)>
    },
    // Boxing simple vals into BoxedLispVal
    Box {
        dest: TypedValue, // Type should always be BoxedLispVal
        value: SsaId      // value being boxed
    },
    Unbox {
        dest: TypedValue,
        value: SsaId, 
        expected_type: Type 
    },
    LoadGlobal {
        dest: TypedValue,
        sym_id: SymbolId,
        expected_type: Option<Type>,
        /// The read assumes nothing about the global: not its type, not
        /// which function it holds. Set inside a macro function, which is
        /// compiled once and must see whatever the global holds when the
        /// macro runs.
        late_bound: bool,
    },
    StoreGlobal {
        dest: TypedValue,
        sym_id: SymbolId,
        val_id: SsaId,
        expected_type: Option<Type>
    },
    LoadCapture {
        dest: TypedValue,
        index: u32
    },
    // Construct a `deftype` instance (user-defined-types §7.2). Args are the
    // positional fields, BORROWED — `runtime_record_new` acquires its own ref
    // per field, so MakeRecord is deliberately NOT in `consumes()` (contrast
    // MakeVector, whose runtime adopts).
    MakeRecord {
        dest: TypedValue,
        type_id: TypeId,
        args: Vec<SsaId>
    },
    // Typed field load on a receiver statically known to be Record(type_id).
    // field_index and the dest type come from `Namespaces::type_defs`, so the
    // transfer function is a table lookup. Returns a +1 ref (like `car`),
    // always boxed (record fields stay boxed until Phase X).
    RecordGet {
        dest: TypedValue,
        value: SsaId,
        type_id: TypeId,
        field_index: u32
    },
    // A call to a protocol method, resolved WHERE TYPES ARE KNOWN — the
    // abstract interpreter picks the impl (§8.4's lesson) and the applicator
    // rewrites: One(Function) → DirectCall to the impl's specialized clone,
    // One(Intrinsic) → PrimOp; Unresolved stays MethodCall and codegen emits
    // the dynamic-dispatch call (§9.3). Deliberately its own instruction, NOT
    // a Call to the fallback stub: method calls must never ride the
    // indirect-Call path that M2/M3 worked to get things off of.
    MethodCall {
        dest: TypedValue,
        method: SymbolId,
        args: Vec<SsaId>
    },
    // ---- Native arrays (native-arrays.md Phase A) ----
    // (make-array T n): zero-filled contiguous buffer. dest: Array(elem)^boxed.
    MakeArray {
        dest: TypedValue,
        elem_ty: Type,
        len: SsaId
    },
    // (array T v1 v2 …) / (array T coll): build from values or copy-convert
    // one collection (decided at runtime by the single arg's tag). Args
    // BORROWED (the runtime reads them; scalar payloads are copied out).
    MakeArrayFrom {
        dest: TypedValue,
        elem_ty: Type,
        args: Vec<SsaId>
    },
    // (aget a i). When `arr` is statically Array(T) the dest is T^NATIVE —
    // a raw GEP+load, the mechanism the whole structure exists for. On an
    // unknown receiver the dest is Any^boxed and codegen calls the generic
    // runtime helper (the escape hatch: correct, slow).
    ArrayGet {
        dest: TypedValue,
        arr: SsaId,
        idx: SsaId
    },
    // (aset! a i v) — element WRITE, the language's first mutation. No dest:
    // the builder yields the value SSA itself as the expression result.
    // Widening (Int into Array(Float)) coerces at the store; narrowing is a
    // type error (inference) or runtime error (generic path).
    ArraySet {
        arr: SsaId,
        idx: SsaId,
        value: SsaId
    },
    // (alength a). dest: Int^native on a static receiver.
    ArrayLen {
        dest: TypedValue,
        arr: SsaId
    },
    // (satisfies? P x) — the open-world protocol-membership probe (§9.4
    // consumer 1). Deliberately ALWAYS a runtime check, never constant-folded
    // from the static type: the registry grows with every `extend-type`, and
    // a folded answer baked into a cached specialization would go stale.
    Satisfies {
        dest: TypedValue,
        protocol: TypeId,
        value: SsaId
    },
    // One LEAF of `(inferred-type e)`'s answer — the inferred type of `value`
    // as a String, or its representation as a keyword. Carries no meaningful
    // value at build time (inference has not run yet); a late TypeApplicator
    // pass reads `value`'s finalized `(Type, Rep)` and replaces the whole
    // instruction with a `Const`, so it never reaches codegen — the same
    // shape as `TypeAssert`. BORROWS its value.
    //
    // Deliberately not folded at build time: the answer differs per
    // specialized clone, which is exactly what makes it an instrument.
    //
    // WHY a leaf rather than the whole answer: `(inferred-type e)` answers
    // DATA — `{:type "Int" :rep :Native}` — so that it is usable with `get`
    // rather than only printable, matching `(type x)`'s keyword and
    // `(fn-type f)`'s map. The map itself is built by the BUILDER, which
    // keeps this rewrite 1:1: replacing one instruction with a `Const` needs
    // no splicing into the block, and no freshly minted SSAs for a pass that
    // runs after `apply_types` has finished assigning them.
    InferredType {
        dest: TypedValue,
        value: SsaId,
        field: InferredField,
    },
    // The scrutinee's nominal type id as a native Int — `match`'s test key
    // (§11.2). Codegen calls `runtime_record_type_id`, which answers u32::MAX
    // for a non-record, so a non-record scrutinee falls through every variant
    // test to the catch-all / no-match arm. BORROWS its value.
    RecordTypeId {
        dest: TypedValue,
        value: SsaId
    },
    // `match`'s no-matching-variant fallthrough: report through the standard
    // runtime-error channel (the `*_error_handler` family) and yield nil.
    // The handler receives the scrutinee so the message can name what
    // actually arrived. BORROWS its value.
    MatchFail {
        dest: TypedValue,
        value: SsaId
    }
}

impl Instruction {
    pub fn dest(&self) -> Option<&TypedValue> {
        match self {
            Instruction::Const { dest, .. } 
                    | Instruction::PrimOp { dest , ..} 
                    | Instruction::DirectCall { dest, ..} 
                    | Instruction::Call { dest, ..} 
                    | Instruction::MakeClosure { dest, ..}
                    | Instruction::MakeVector { dest, .. }
                    | Instruction::MakeMap { dest, .. }
                    | Instruction::MakeSet { dest, .. }
                    | Instruction::MakeList { dest, ..}
                    | Instruction::Phi { dest, ..} 
                    | Instruction::Box { dest,.. } 
                    | Instruction::Unbox { dest,.. } 
                    | Instruction::LoadGlobal { dest, .. }
                    | Instruction::StoreGlobal { dest, ..}
                    | Instruction::LoadCapture { dest, .. }
                    | Instruction::TypeAssert { dest, .. }
                    | Instruction::Narrow { dest, .. }
                    | Instruction::MakeRecord { dest, .. }
                    | Instruction::RecordGet { dest, .. }
                    | Instruction::MethodCall { dest, .. }
                    | Instruction::MakeArray { dest, .. }
                    | Instruction::MakeArrayFrom { dest, .. }
                    | Instruction::ArrayGet { dest, .. }
                    | Instruction::ArrayLen { dest, .. }
                    | Instruction::Satisfies { dest, .. }
                    | Instruction::InferredType { dest, .. }
                    | Instruction::RecordTypeId { dest, .. }
                    | Instruction::MatchFail { dest, .. }
                    | Instruction::Coerce { dest, ..  }
                    | Instruction::NativeCall { dest, ..}
                    | Instruction::PtrLoad { dest, .. }
                    | Instruction::MakeCStruct { dest, .. } => Some(dest),
            Instruction::Retain { .. } | Instruction::Release { .. }
                    | Instruction::ArraySet { .. }
                    | Instruction::PtrStore { .. } => None
        }
    }

    pub fn dest_mut(&mut self) -> Option<&mut TypedValue> {
        match self {
            Instruction::Const { dest, .. }
            | Instruction::PrimOp { dest , ..}
            | Instruction::DirectCall { dest, ..}
            | Instruction::Call { dest, ..}
            | Instruction::MakeClosure { dest, ..}
            | Instruction::MakeVector { dest, .. }
            | Instruction::MakeMap { dest, .. }
            | Instruction::MakeSet { dest, .. }
            | Instruction::MakeList { dest, ..}
            | Instruction::Phi { dest, ..}
            | Instruction::Box { dest,.. }
            | Instruction::Unbox { dest,.. }
            | Instruction::LoadGlobal { dest, ..}
            | Instruction::StoreGlobal { dest, .. }
            | Instruction::LoadCapture { dest, .. }
            | Instruction::TypeAssert { dest, .. }
            | Instruction::Narrow { dest, .. }
            | Instruction::MakeRecord { dest, .. }
            | Instruction::RecordGet { dest, .. }
            | Instruction::MethodCall { dest, .. }
            | Instruction::MakeArray { dest, .. }
            | Instruction::MakeArrayFrom { dest, .. }
            | Instruction::ArrayGet { dest, .. }
            | Instruction::ArrayLen { dest, .. }
            | Instruction::Satisfies { dest, .. }
            | Instruction::InferredType { dest, .. }
            | Instruction::RecordTypeId { dest, .. }
            | Instruction::MatchFail { dest, .. }
            | Instruction::Coerce { dest, ..  } 
            | Instruction::NativeCall { dest, .. }
            | Instruction::PtrLoad { dest, .. }
            | Instruction::MakeCStruct { dest, .. } => Some(dest),
            Instruction::Retain { .. } | Instruction::Release { .. }
            | Instruction::ArraySet { .. }
            | Instruction::PtrStore { .. } => None,
        }
    }

    pub(crate) fn dest_rep(&self, ty: &Type) -> Rep {
        match self {
            Instruction::PrimOp {  op, .. } => op.dest_rep(ty),
            Instruction::Box { .. } => Rep::Boxed,
            Instruction::LoadCapture { .. } => Rep::Boxed,
            Instruction::LoadGlobal { .. } => Rep::Boxed,
            // A field load is a boxed LispVal even when the declared field
            // type is a native scalar (Int^boxed) — Phase X changes this.
            Instruction::RecordGet { .. } => Rep::Boxed,
            // The probe crosses a runtime-helper boundary like every other
            // `runtime_*` call: a boxed Bool comes back.
            Instruction::Satisfies { .. } => Rep::Boxed,
            // MethodCall falls through to canonical, like DirectCall: a
            // statically-resolved impl clone returns the type's native form.
            // The DYNAMIC path returns a boxed ptr, and its codegen (§9.3)
            // unboxes to the canonical rep after the call — same contract as
            // every other runtime helper boundary.
            _ => Rep::canonical(ty)
        }
    }

    /// Returns the SSA values that this instruction **consumes** (takes ownership of).
    ///
    /// # Ownership Semantics
    ///
    /// In the Tantalisp IR, instructions have two ways of using values:
    ///
    /// - **Borrow**: The instruction uses a value but doesn't take ownership.
    ///   The value must be released at its last use site by the ref-count optimizer.
    ///   Examples: arithmetic ops, comparisons, function calls, list/vector access.
    ///
    /// - **Consume**: The instruction takes ownership and transfers it elsewhere.
    ///   The value should NOT be released after this instruction - ownership has moved.
    ///   Instead, the optimizer inserts a `Retain` before the consuming instruction.
    ///   Examples: list construction, closure captures, storing to globals.
    ///
    /// # Reference Counting Integration
    ///
    /// The `RefCountOptimizer` uses this method to implement correct memory management:
    ///
    /// 1. For each consumed value: `Retain` is inserted **before** the consuming instruction
    /// 2. For each borrowed value: `Release` is inserted **after** the last use (if not consumed)
    ///
    /// This ensures:
    /// - Consumed values have their refcount incremented (ownership transfer)
    /// - Borrowed values are released when no longer needed
    /// - No use-after-free (values aren't released if consumed)
    /// - No double-free (consumed values aren't released at use site)
    ///
    /// # Examples
    ///
    /// ```ignore
    /// // ListNew consumes its elements
    /// %1 = const 1
    /// %2 = const 2
    /// %3 = ListNew(%1, %2)    // consumes %1 and %2
    /// // Optimizer inserts: retain %1, retain %2 before this instruction
    /// // No release of %1 or %2 after - ownership transferred to list
    ///
    /// // Add borrows its arguments
    /// %4 = const 3
    /// %5 = const 4
    /// %6 = Add(%4, %5)        // borrows %4 and %5
    /// // No retains inserted
    /// // Optimizer inserts: release %4, release %5 after last use
    ///
    /// // Function calls borrow arguments (caller retains ownership)
    /// %7 = const 5
    /// %8 = call @foo(%7)      // borrows %7
    /// // No retain of %7
    /// // %7 released at last use in caller
    /// ```
    pub fn consumes(&self) -> Vec<SsaId> {
        match self {
            // Containers take ownership of their elements — EXCEPT map keys
            // and set elements, which the runtime copies into a `MapKey` and
            // never adopts (a consumed key was retained by this pass and
            // released by nobody: one leaked key box per literal).
            Instruction::MakeList {  elements, .. } => elements.clone(),
            Instruction::MakeVector { elements , ..} => elements.clone(),
            Instruction::MakeMap { elements, .. } => elements.iter().skip(1).step_by(2).copied().collect(),
            Instruction::MakeClosure { captures, .. } => captures.clone(),

            // PrimOps that consume their arguments
            Instruction::PrimOp { op, args, .. } => match op {
                // List/Vector construction takes ownership of elements
                Operator::ListNew |
                Operator::ListCons |
                Operator::VectorNew => args.clone(),
                Operator::MapNew => args.iter().skip(1).step_by(2).copied().collect(),

                // These operations BORROW (don't consume):
                // - ListHead: returns a reference to the head, doesn't own the list
                // - Arithmetic/Comparisons: Pure operations, don't transfer ownership
                _ => vec![]
            }

            // StoreGlobal BORROWS its value: runtime_set_var takes the slot's
            // own reference (and returns another for the dest).

            // MakeRecord BORROWS its args (runtime_record_new increfs each
            // field itself), RecordGet borrows its receiver — both covered by
            // the catch-all, spelled out here because the asymmetry with
            // MakeVector (which consumes) is deliberate. See §7.2.

            // All other instructions borrow their inputs
            _ => vec![],
        }
    }

    /// Clone this instruction with remapped SSA IDs and Block IDs.
    /// FunctionIds (DirectCall targets, MakeClosure func) are NOT remapped —
    /// they reference other functions, not local SSAs.
    pub fn remap(
        &self,
        ssa: &HashMap<SsaId, SsaId>,
        blocks: &HashMap<BlockId, BlockId>,
    ) -> Instruction {
        let remap_ssa = |id: &SsaId| -> SsaId { ssa.get(id).copied().unwrap_or(*id) };
        let remap_tv = |tv: &TypedValue| -> TypedValue {
            TypedValue { id: remap_ssa(&tv.id), ty: tv.ty.clone() }
        };

        match self {
            Instruction::Const { dest, value } =>
                Instruction::Const { dest: remap_tv(dest), value: value.clone() },

            Instruction::PrimOp { dest, op, args } =>
                Instruction::PrimOp {
                    dest: remap_tv(dest),
                    op: op.clone(),
                    args: args.iter().map(&remap_ssa).collect(),
                },

            Instruction::DirectCall { dest, func, args } =>
                Instruction::DirectCall {
                    dest: remap_tv(dest),
                    func: *func,
                    args: args.iter().map(&remap_ssa).collect(),
                },
            Instruction::NativeCall { dest, func, args } =>
                Instruction::NativeCall {
                    dest: remap_tv(dest),
                    func: *func,
                    args: args.iter().map(&remap_ssa).collect(),
                },
            Instruction::PtrLoad { dest, ptr, slot, guard } =>
                Instruction::PtrLoad { dest: remap_tv(dest), ptr: remap_ssa(ptr), slot: slot.clone(), guard: *guard },
            Instruction::PtrStore { ptr, slot, value, guard } =>
                Instruction::PtrStore { ptr: remap_ssa(ptr), slot: slot.clone(), value: remap_ssa(value), guard: *guard },
            Instruction::MakeCStruct { dest, type_id, size, slots, args } =>
                Instruction::MakeCStruct {
                    dest: remap_tv(dest), type_id: *type_id, size: *size, slots: slots.clone(),
                    args: args.iter().map(&remap_ssa).collect(),
                },
            Instruction::Call { dest, func, args, packed } =>
                Instruction::Call {
                    packed: *packed,
                    dest: remap_tv(dest),
                    func: remap_ssa(func),
                    args: args.iter().map(&remap_ssa).collect(),
                },

            Instruction::MakeClosure { dest, func, captures } =>
                Instruction::MakeClosure {
                    dest: remap_tv(dest),
                    func: *func,
                    captures: captures.iter().map(&remap_ssa).collect(),
                },

            Instruction::MakeVector { dest, elements } =>
                Instruction::MakeVector {
                    dest: remap_tv(dest),
                    elements: elements.iter().map(&remap_ssa).collect(),
                },

            Instruction::MakeMap { dest, elements } =>
                Instruction::MakeMap {
                    dest: remap_tv(dest),
                    elements: elements.iter().map(&remap_ssa).collect(),
                },

            Instruction::MakeSet { dest, elements } =>
                Instruction::MakeSet {
                    dest: remap_tv(dest),
                    elements: elements.iter().map(&remap_ssa).collect(),
                },

            Instruction::MakeList { dest, elements } =>
                Instruction::MakeList {
                    dest: remap_tv(dest),
                    elements: elements.iter().map(&remap_ssa).collect(),
                },

            Instruction::Retain { value } =>
                Instruction::Retain { value: remap_ssa(value) },

            Instruction::Release { value } =>
                Instruction::Release { value: remap_ssa(value) },
            Instruction::TypeAssert { dest, value, expected_type } =>
                Instruction::TypeAssert { dest: remap_tv(dest),  value: remap_ssa(value), expected_type: expected_type.clone() },
            Instruction::Narrow { dest, value, truthy } =>
                Instruction::Narrow { dest: remap_tv(dest), value: remap_ssa(value), truthy: *truthy },
            Instruction::Coerce { dest, value, from, to } =>
                Instruction::Coerce { dest: remap_tv(dest), value: remap_ssa(value), from: from.clone(), to: to.clone() },
                
            Instruction::Phi { dest, incoming } =>
                Instruction::Phi {
                    dest: remap_tv(dest),
                    incoming: incoming.iter().map(|(id, blk)| {
                        (remap_ssa(id), blocks.get(blk).copied().unwrap_or(*blk))
                    }).collect(),
                },

            Instruction::Box { dest, value } =>
                Instruction::Box { dest: remap_tv(dest), value: remap_ssa(value) },

            Instruction::Unbox { dest, value, expected_type } =>
                Instruction::Unbox {
                    dest: remap_tv(dest),
                    value: remap_ssa(value),
                    expected_type: expected_type.clone(),
                },

            Instruction::LoadGlobal { dest, sym_id, expected_type, late_bound } =>
                Instruction::LoadGlobal {
                    dest: remap_tv(dest),
                    sym_id: *sym_id,
                    expected_type: expected_type.clone(),
                    late_bound: *late_bound,
                },

            Instruction::StoreGlobal { dest, sym_id, val_id, expected_type } =>
                Instruction::StoreGlobal {
                    dest: remap_tv(dest),
                    sym_id: *sym_id,
                    val_id: remap_ssa(val_id),
                    expected_type: expected_type.clone(),
                },

            Instruction::LoadCapture { dest, index } =>
                Instruction::LoadCapture {
                    dest: remap_tv(dest),
                    index: *index,
                },

            Instruction::MakeRecord { dest, type_id, args } =>
                Instruction::MakeRecord {
                    dest: remap_tv(dest),
                    type_id: *type_id,
                    args: args.iter().map(&remap_ssa).collect(),
                },

            Instruction::RecordGet { dest, value, type_id, field_index } =>
                Instruction::RecordGet {
                    dest: remap_tv(dest),
                    value: remap_ssa(value),
                    type_id: *type_id,
                    field_index: *field_index,
                },

            Instruction::MethodCall { dest, method, args } =>
                Instruction::MethodCall {
                    dest: remap_tv(dest),
                    method: *method,
                    args: args.iter().map(&remap_ssa).collect(),
                },

            Instruction::MakeArray { dest, elem_ty, len } =>
                Instruction::MakeArray {
                    dest: remap_tv(dest),
                    elem_ty: elem_ty.clone(),
                    len: remap_ssa(len),
                },
            Instruction::MakeArrayFrom { dest, elem_ty, args } =>
                Instruction::MakeArrayFrom {
                    dest: remap_tv(dest),
                    elem_ty: elem_ty.clone(),
                    args: args.iter().map(&remap_ssa).collect(),
                },
            Instruction::ArrayGet { dest, arr, idx } =>
                Instruction::ArrayGet {
                    dest: remap_tv(dest),
                    arr: remap_ssa(arr),
                    idx: remap_ssa(idx),
                },
            Instruction::ArraySet { arr, idx, value } =>
                Instruction::ArraySet {
                    arr: remap_ssa(arr),
                    idx: remap_ssa(idx),
                    value: remap_ssa(value),
                },
            Instruction::ArrayLen { dest, arr } =>
                Instruction::ArrayLen {
                    dest: remap_tv(dest),
                    arr: remap_ssa(arr),
                },
            Instruction::Satisfies { dest, protocol, value } =>
                Instruction::Satisfies {
                    dest: remap_tv(dest),
                    protocol: *protocol,
                    value: remap_ssa(value),
                },
            Instruction::InferredType { dest, value, field } =>
                Instruction::InferredType {
                    dest: remap_tv(dest),
                    value: remap_ssa(value),
                    field: *field,
                },
            Instruction::RecordTypeId { dest, value } =>
                Instruction::RecordTypeId {
                    dest: remap_tv(dest),
                    value: remap_ssa(value),
                },
            Instruction::MatchFail { dest, value } =>
                Instruction::MatchFail {
                    dest: remap_tv(dest),
                    value: remap_ssa(value),
                },
        }
    }

    /// Gett all SSA variables used by this instruction
    /// very useful for variable lifetime tracking, like during reference counting
    pub fn uses(&self) -> Vec<SsaId> {
        match self {
            Instruction::Const { .. } => vec![],
            Instruction::PrimOp { args, .. } => args.clone(),
            Instruction::DirectCall { args, .. } => args.clone(),
            Instruction::NativeCall { args, .. } => args.clone(),
            Instruction::PtrLoad { ptr, .. } => vec![*ptr],
            Instruction::PtrStore { ptr, value, .. } => vec![*ptr, *value],
            Instruction::MakeCStruct { args, .. } => args.clone(),
            Instruction::Call { func, args, .. } => {
                        let mut uses = args.clone();
                        uses.push(*func);
                        uses
                    } ,
            Instruction::MakeClosure { captures, ..} => captures.clone(),
            Instruction::MakeVector { elements, .. } => elements.clone(),
            Instruction::MakeMap { elements, .. } => elements.clone(),
            Instruction::MakeSet { elements, .. } => elements.clone(),
            Instruction::MakeList { elements, .. } => elements.clone(),
            Instruction::Retain { value } => vec![*value],
            Instruction::Release { value } => vec![*value],
            Instruction::Phi { incoming, .. } => incoming
                                                                                    .iter()
                                                                                    .map(|(val, _)| *val)
                                                                                    .collect(),
            Instruction::Box { value, .. } => vec![*value],
            Instruction::Unbox { value, ..} => vec![*value],
            Instruction::LoadGlobal { .. } => vec![],
            Instruction::StoreGlobal { val_id, .. } => vec![val_id.clone()],
            Instruction::LoadCapture { .. } => vec![],
            Instruction::TypeAssert { value, .. } => vec![*value],
            Instruction::Narrow { value, .. } => vec![*value],
            Instruction::Coerce { value, .. } => vec![*value],
            Instruction::MakeRecord { args, .. } => args.clone(),
            Instruction::RecordGet { value, .. } => vec![*value],
            Instruction::MethodCall { args, .. } => args.clone(),
            Instruction::MakeArray { len, .. } => vec![*len],
            Instruction::MakeArrayFrom { args, .. } => args.clone(),
            Instruction::ArrayGet { arr, idx, .. } => vec![*arr, *idx],
            Instruction::ArraySet { arr, idx, value } => vec![*arr, *idx, *value],
            Instruction::ArrayLen { arr, .. } => vec![*arr],
            Instruction::Satisfies { value, .. } => vec![*value],
            Instruction::InferredType { value, .. } => vec![*value],
            Instruction::RecordTypeId { value, .. } => vec![*value],
            Instruction::MatchFail { value, .. } => vec![*value],
        }
    }
}

/// Terminator instructions (ones that end each Basic Block)
#[derive(Debug, Clone)]
pub enum Terminator {
    /// Function return
    Return {
        value: SsaId,
    },
    /// Unconditional jump
    Jump {
        target: BlockId
    },
    /// Conditional jump
    Branch {
        condition: SsaId,
        truthy_block: BlockId,
        falsy_block: BlockId,
    },
    /// Unreachable code (panic, infinite loop ets)
    Unreachable
}

impl Terminator {
    /// Clone this terminator with remapped SSA IDs and Block IDs.
    pub fn remap(
        &self,
        ssa: &HashMap<SsaId, SsaId>,
        blocks: &HashMap<BlockId, BlockId>,
    ) -> Terminator {
        let remap_ssa = |id: &SsaId| -> SsaId { ssa.get(id).copied().unwrap_or(*id) };
        let remap_blk = |id: &BlockId| -> BlockId { blocks.get(id).copied().unwrap_or(*id) };

        match self {
            Terminator::Return { value } =>
                Terminator::Return { value: remap_ssa(value) },
            Terminator::Jump { target } =>
                Terminator::Jump { target: remap_blk(target) },
            Terminator::Branch { condition, truthy_block, falsy_block } =>
                Terminator::Branch {
                    condition: remap_ssa(condition),
                    truthy_block: remap_blk(truthy_block),
                    falsy_block: remap_blk(falsy_block),
                },
            Terminator::Unreachable => Terminator::Unreachable,
        }
    }

    /// Successor blocks
    pub fn successors(&self) -> Vec<BlockId> {
        match self {
            Terminator::Jump { target } => vec![*target],
            Terminator::Branch { truthy_block,  falsy_block, .. } => vec![*truthy_block, *falsy_block],
            Terminator::Unreachable | Terminator::Return { .. } => vec![]
        }
    }    
}


/// Basic Block 
#[derive(Debug, Clone)]
pub struct BasicBlock {
    pub id: BlockId,
    pub instructions: Vec<Instruction>,
    pub terminator: Terminator,
    /// for caching predecessor blocks, so they don't need to be repeatedly recallculated for various CFG algorithms
    pub predecessors: Vec<BlockId>
}

impl BasicBlock {
    pub fn emit(&mut self, i: Instruction) {
        self.instructions.push(i);
    }

    pub fn terminate(&mut self, t: Terminator) {
        self.terminator = t;
    }
}

/// Function in IR 
#[derive(Debug, Clone)]
pub struct Function {
    pub id: FunctionId,
    pub name: String,
    pub params: Vec<TypedValue>,  // TypedValue contains (SsId, Type) - perfect for Param
    pub return_type: Type,
    pub blocks: Vec<BasicBlock>,
    pub entry_block: BlockId,
    pub entry_point: bool,  // True if this is the top-level entry function
    /// Pristine copy of blocks before apply_types mutates them.
    /// Used by clone_function to produce clean clones for runtime specialization.
    pub lowered_ir: Option<Vec<BasicBlock>>,
    /// `(fn [x & xs] …)` — the LAST param is the rest-list. The compiled body
    /// always sees the packed shape; packing happens at the call boundary
    /// (build-time for known callees in `emit_call`, runtime in
    /// `runtime_specialize_and_call` via the DispatchCache vararg table).
    pub variadic: bool,
}

impl Function {
    pub fn is_entry_point(&self) -> bool {
        self.entry_point
    }

    pub fn get_type(&self) -> Type {
        Type::Function {
            params: self.params.iter().map(|p| p.ty().clone()).collect(),
            return_type: Box::new(self.return_type.clone())
        }
    }

    pub fn find_bloc(&self, id: BlockId) -> Option<&BasicBlock> {
        self.blocks.iter().find(|bb| bb.id == id)
    }

    pub fn find_block_mut(&mut self, id: BlockId) -> Option<&mut BasicBlock> {
        self.blocks.iter_mut().find(|bb| bb.id == id)
    }

    pub fn find_instruction(&self, id: SsaId) -> Option<&Instruction> {
        for bb in &self.blocks {
            for i in &bb.instructions {
                if i.dest().map(|tv| tv.id) == Some(id) {
                    return Some(i);
                }
            }
        }
        None
    }

    pub fn find_instruction_mut(&mut self, id: SsaId) -> Option<&mut Instruction> {
        for bb in &mut self.blocks {
            for i in &mut bb.instructions {
                if i.dest().map(|tv| tv.id) == Some(id) {
                    return Some(i);
                }
            }
        }
        None
    }

    /// Populate predecessors for each Basic Block in the function
    pub fn compute_predecessors(&mut self) {
        // Clear existing 
        for bb in &mut self.blocks {
            bb.predecessors.clear();
        }

        let block_ids: Vec<_> = self.blocks.iter().map(|bb| bb.id).collect();
        for id in block_ids {
            let current_bb = self.find_bloc(id).unwrap(); 
            let successors = current_bb.terminator.successors();
            for succ_id in successors {
                if let Some(succ_bb) = self.find_block_mut(succ_id) {
                    succ_bb.predecessors.push(id);
                }
            }
        }
    }
}


pub fn find_instruction<'a>(blocks: &'a [BasicBlock], id: SsaId) -> Option<&'a Instruction> {
    for bb in blocks {
        for i in &bb.instructions {
            if i.dest().map(|tv| tv.id) == Some(id) {
                return Some(i);
            }
        }
    }
    None
}

pub fn find_instruction_mut<'a>(blocks: &'a mut [BasicBlock], id: SsaId) -> Option<&'a mut Instruction> {
    for bb in blocks {
        for i in &mut bb.instructions {
            if i.dest().map(|tv| tv.id) == Some(id) {
                return Some(i);
            }
        }
    }
    None
}

#[derive(Clone, Debug)]
pub struct GlobalBinding {
    pub name: String,
    pub ty: Type,
    pub function_id: Option<FunctionId>
}


#[derive(Clone, Debug)]
pub struct SsaInfo {
    pub ty: Type,
    pub rep: Rep,
    pub function_id: Option<FunctionId>
}

// ============================================================================
// Pretty Printing (LLVM-style IR formatting)
// ============================================================================

use std::fmt;

fn fn_id_to_string(function_id: Option<FunctionId>) -> String {
    if let Some(f_id) = function_id { f_id.to_string() } else { "".to_string() }
}

impl fmt::Display for GlobalBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {} {}", self.name, self.ty, fn_id_to_string(self.function_id))
    }
}

impl fmt::Display for SsaInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, ":{} {}", self.ty, fn_id_to_string(self.function_id))
    }
}

impl fmt::Display for FunctionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "@f{}", self.0) 
    }
}

impl fmt::Display for Instruction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Instruction::Const { dest, value } => {
                write!(f, "  {} = const ", dest)?;
                match value {
                    Constant::Int(i) => write!(f, "{}", i),
                    Constant::Float(v) => write!(f, "{}", v),
                    Constant::Char(c) => write!(f, "{}", crate::parser::char_display(*c)),
                    Constant::Bool(b) => write!(f, "{}", b),
                    Constant::String(s) => write!(f, "\"{}\"", s.escape_debug()),
                    Constant::Unit => write!(f, "unit"),
                    Constant::Nil => write!(f, "nil"),
                    Constant::NullPtr => write!(f, "NULL"),
                    Constant::EmptyList => write!(f, "()"),
                    Constant::Symbol(s) => write!(f, "{}", s.escape_debug()),
                    Constant::Keyword(s) => write!(f, "{}", s.escape_debug()),
                }
            }
            Instruction::PrimOp { dest, op, args } => {
                write!(f, "  {} = {:?}(", dest, op)?;
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", arg)?;
                }
                write!(f, ")")
            }
            Instruction::DirectCall { dest, func, args } => {
                write!(f, "  {} = directcall @f{}(", dest, func.0)?;
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", arg)?;
                }
                write!(f, ")")
            }
            Instruction::NativeCall { dest, func, args } => {
                write!(f, "  {} = nativecall @f{}(", dest, func.0)?;
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", arg)?;
                }
                write!(f, ")")
            },
            Instruction::PtrLoad { dest, ptr, slot, .. } =>
                write!(f, "  {} = ptrload {} @{} {}", dest, slot.ctype, slot.offset, ptr),
            Instruction::PtrStore { ptr, slot, value, .. } =>
                write!(f, "  ptrstore {} @{} {} <- {}", slot.ctype, slot.offset, ptr, value),
            Instruction::MakeCStruct { dest, type_id, args, .. } => {
                write!(f, "  {} = makecstruct #{}(", dest, type_id.0)?;
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", arg)?;
                }
                write!(f, ")")
            }
            Instruction::Call { dest, func, args, .. } => {
                write!(f, "  {} = call {}(", dest, func)?;
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", arg)?;
                }
                write!(f, ")")
            }
            Instruction::MakeClosure { dest, func, captures } => {
                write!(f, "  {} = makeclosure @f{}[", dest, func.0)?;
                for (i, cap) in captures.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", cap)?;
                }
                write!(f, "]")
            }
            Instruction::MakeVector { dest, elements } => {
                write!(f, "  {} = makevector [", dest)?;
                for (i, elem) in elements.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", elem)?;
                }
                write!(f, "]")
            }
            Instruction::MakeMap { dest, elements } => {
                write!(f, "  {} = makemap {{", dest)?;
                for (i, elem) in elements.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", elem)?;
                }
                write!(f, "}}")
            }
            Instruction::MakeSet { dest, elements } => {
                write!(f, "  {} = makeset #{{", dest)?;
                for (i, elem) in elements.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", elem)?;
                }
                write!(f, "}}")
            }
            Instruction::MakeList { dest, elements } => {
                write!(f, "  {} = makelist (", dest)?;
                for (i, elem) in elements.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", elem)?;
                }
                write!(f, ")")
            }
            Instruction::Retain { value } => {
                write!(f, "  retain {}", value)
            }
            Instruction::Release { value } => {
                write!(f, "  release {}", value)
            }
            Instruction::Phi { dest, incoming } => {
                write!(f, "  {} = phi [", dest)?;
                for (i, (val, block)) in incoming.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "({}, {})", val, block)?;
                }
                write!(f, "]")
            }
            Instruction::Box { dest, value } => {
                write!(f, "  {} = box {}", dest, value)
            }
            Instruction::Unbox { dest, value, expected_type } => {
                write!(f, "  {} = unbox {} as {}", dest, value, expected_type)
            }
            Instruction::LoadGlobal { dest, sym_id: id, expected_type, late_bound } =>
                 write!(f, "  {} = load_global {}{}{}", dest, *id,
                    if let Some(ty) = expected_type { format!(" as {}", ty)} else {"".to_string()},
                    if *late_bound { " late" } else { "" }),
            Instruction::StoreGlobal { dest, sym_id: id, val_id: val, expected_type } =>
                write!(f, "  {} = store_global {}, {} {}", dest, *id, val,
                    if let Some(ty) = expected_type { format!(" as {}", ty)} else {"".to_string()}),
            Instruction::LoadCapture { dest, index } =>
                write!(f, "  {} = load_capture {}", dest, index),
            Instruction::TypeAssert { dest, value, expected_type } =>
                 write!(f, "{} =  type_assert {}: {}", dest, value, expected_type),
            Instruction::Narrow { dest, value, truthy } =>
                 write!(f, "  {} = narrow[{}] {}", dest,
                    if *truthy { "truthy" } else { "falsy" }, value),
            Instruction::Coerce { dest, value, from, to } =>
                 write!(f, "  {} = coerce {} ({} -> {})", dest, value, from, to),
            Instruction::MakeRecord { dest, type_id, args } => {
                write!(f, "  {} = makerecord #{}(", dest, type_id.0)?;
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", arg)?;
                }
                write!(f, ")")
            }
            Instruction::RecordGet { dest, value, type_id, field_index } =>
                write!(f, "  {} = recordget {}.#{}[{}]", dest, value, type_id.0, field_index),
            Instruction::MakeArray { dest, elem_ty, len } =>
                write!(f, "  {} = makearray<{}>(len={})", dest, elem_ty, len),
            Instruction::MakeArrayFrom { dest, elem_ty, args } => {
                write!(f, "  {} = makearrayfrom<{}>(", dest, elem_ty)?;
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", arg)?;
                }
                write!(f, ")")
            }
            Instruction::ArrayGet { dest, arr, idx } =>
                write!(f, "  {} = arrayget {}[{}]", dest, arr, idx),
            Instruction::ArraySet { arr, idx, value } =>
                write!(f, "  arrayset {}[{}] = {}", arr, idx, value),
            Instruction::ArrayLen { dest, arr } =>
                write!(f, "  {} = arraylen {}", dest, arr),
            Instruction::Satisfies { dest, protocol, value } =>
                write!(f, "  {} = satisfies? #{} {}", dest, protocol.0, value),
            Instruction::InferredType { dest, value, field } =>
                write!(f, "  {} = inferred-type/{} {}", dest,
                    match field { InferredField::Type => "type", InferredField::Rep => "rep" },
                    value),
            Instruction::RecordTypeId { dest, value } =>
                write!(f, "  {} = recordtypeid {}", dest, value),
            Instruction::MatchFail { dest, value } =>
                write!(f, "  {} = matchfail {}", dest, value),
            Instruction::MethodCall { dest, method, args } => {
                write!(f, "  {} = methodcall {}(", dest, method)?;
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", arg)?;
                }
                write!(f, ")")
            }
        }
    }
}

impl fmt::Display for Terminator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Terminator::Return { value } => {
                write!(f, "  return {}", value)
            }
            Terminator::Jump { target } => {
                write!(f, "  jump {}", target)
            }
            Terminator::Branch { condition, truthy_block, falsy_block } => {
                write!(f, "  branch {}, {}, {}", condition, truthy_block, falsy_block)
            }
            Terminator::Unreachable => {
                write!(f, "  unreachable")
            }
        }
    }
}

impl fmt::Display for BasicBlock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{}:", self.id)?;
        for instr in &self.instructions {
            writeln!(f, "{}", instr)?;
        }
        writeln!(f, "{}", self.terminator)
    }
}

impl fmt::Display for Function {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Function signature
        write!(f, "function @f{}(", self.id.0)?;
        for (i, param) in self.params.iter().enumerate() {
            if i > 0 { write!(f, ", ")?; }
            write!(f, "{}", param)?;
        }
        writeln!(f, ") -> {} {{", self.return_type)?;

        // Body
        if self.blocks.is_empty() {
            writeln!(f, "  ; runtime stub")?;
        } else {
            for block in &self.blocks {
                write!(f, "{}", block)?;
            }
        }

        writeln!(f, "}}")
    }
}

impl fmt::Display for CompilationState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A scoped dump (the CLI's `--debug`) shows only what the current form
        // minted; the whole namespace, globals included, is `--debug-full`.
        let (first_fn, first_ssa) = self.debug_scope.unwrap_or((0, 0));
        writeln!(f, "; Namespace IR")?;
        writeln!(f, "; {} functions, {} globals\n",
            self.functions.len(),
            self.globals.len())?;

        // Print global environment
        if !self.globals.is_empty() && self.debug_scope.is_none() {
            writeln!(f, "; Global Environment:")?;
            for bnd in self.globals.values() {
                writeln!(f, ";   {}", bnd)?;
            }
            writeln!(f)?;
        }

        // Print SSA type info
        if !self.ssa_types.is_empty() {
            writeln!(f, "; SSA Types:")?;
            let mut ssa_ids: Vec<_> = self.ssa_types.keys().copied()
                .filter(|id| id.0 >= first_ssa).collect();
            ssa_ids.sort_by_key(|id| id.0);
            for ssa_id in ssa_ids {
                let info = &self.ssa_types[&ssa_id];
                if let Some(fn_id) = info.function_id {
                    writeln!(f, ";   %{}: {} (fn @f{})", ssa_id.0, info.ty, fn_id.0)?;
                } else {
                    writeln!(f, ";   %{}: {}", ssa_id.0, info.ty)?;
                }
            }
            writeln!(f)?;
        }

        // Print functions in order; the entry function (id 0) is re-lowered
        // by every form, so it is always in scope.
        let mut func_ids: Vec<_> = self.functions.keys().copied()
            .filter(|id| id.0 == 0 || id.0 >= first_fn).collect();
        func_ids.sort_by_key(|id| id.0);

        for func_id in func_ids {
            let func = &self.functions[&func_id];
            writeln!(f, "{}", func)?;
        }

        Ok(())
    }
}


#[cfg(test)]
mod record_instruction_tests {
    use super::*;

    fn make_record(args: Vec<SsaId>) -> Instruction {
        Instruction::MakeRecord {
            dest: TypedValue::new(SsaId(9), Type::Record { tid: TypeId(0), sum: None }),
            type_id: TypeId(0),
            args,
        }
    }

    fn record_get(value: SsaId) -> Instruction {
        Instruction::RecordGet {
            dest: TypedValue::new(SsaId(9), Type::Int),
            value,
            type_id: TypeId(0),
            field_index: 1,
        }
    }

    #[test]
    fn make_record_borrows_its_args() {
        // The deliberate asymmetry with MakeVector: runtime_record_new
        // acquires its own field refs, so the optimizer must NOT retain args
        // (that would leak one ref per field per construction).
        let i = make_record(vec![SsaId(1), SsaId(2)]);
        assert_eq!(i.uses(), vec![SsaId(1), SsaId(2)]);
        assert!(i.consumes().is_empty(), "MakeRecord must borrow, not consume");
    }

    #[test]
    fn record_get_borrows_its_receiver_and_dest_is_boxed() {
        let i = record_get(SsaId(3));
        assert_eq!(i.uses(), vec![SsaId(3)]);
        assert!(i.consumes().is_empty());
        // A declared-Int field is an honest Int^boxed until Phase X.
        assert_eq!(i.dest_rep(&Type::Int), Rep::Boxed);
    }

    #[test]
    fn record_instructions_remap_their_ssas_but_not_the_type_id() {
        let ssa_map: HashMap<SsaId, SsaId> =
            [(SsaId(1), SsaId(11)), (SsaId(2), SsaId(12)), (SsaId(3), SsaId(13)), (SsaId(9), SsaId(19))].into();
        let blocks = HashMap::new();

        match make_record(vec![SsaId(1), SsaId(2)]).remap(&ssa_map, &blocks) {
            Instruction::MakeRecord { dest, type_id, args } => {
                assert_eq!(dest.id, SsaId(19));
                assert_eq!(type_id, TypeId(0), "type identity must survive cloning");
                assert_eq!(args, vec![SsaId(11), SsaId(12)]);
            }
            _ => panic!("remap must preserve the variant"),
        }
        match record_get(SsaId(3)).remap(&ssa_map, &blocks) {
            Instruction::RecordGet { value, field_index, .. } => {
                assert_eq!(value, SsaId(13));
                assert_eq!(field_index, 1);
            }
            _ => panic!("remap must preserve the variant"),
        }
    }
}

#[cfg(test)]
mod instructions_tests {
    use crate::ir::namespaces::Namespaces;

use super::*;
    use Instruction::*;


    fn int_val(id: SsaId) -> TypedValue {
        TypedValue::new(id, Type::Int)
    }

    #[test]
    fn test_compute_predecessors() {
        let entry_block_id = BlockId(0);
        let truthy_block_id = BlockId(1);
        let falsy_block_id = BlockId(2);
        let merge_block_id = BlockId(3);

        let arg_0 =  SsaId(0);
        let var_x  = SsaId(1); 
        let var_cmp =  SsaId(2);
        let var_t =  SsaId(3);
        let var_f =  SsaId(4);
        let ret_var = SsaId(5);

        let merge_bb = BasicBlock {
            id: merge_block_id,
            instructions: vec![ 
                Phi { dest: int_val(ret_var), incoming: vec![
                    (var_t, truthy_block_id),
                    (var_f, falsy_block_id)
                ] }
            ],
            terminator: Terminator::Return { value: ret_var },
            predecessors: vec![]
        };

        let truthy_bb = BasicBlock { 
                id: truthy_block_id, 
                instructions: vec![
                    Instruction::Const { dest: int_val(var_t), value: Constant::Int(42) }
                ], 
                terminator: Terminator::Jump { target: merge_block_id }, 
                predecessors: vec![] };

        let falsy_bb = BasicBlock { 
            id: falsy_block_id, 
            instructions: vec![
                Instruction::Const { dest: int_val(var_t), value: Constant::Int(-177) }
            ], 
            terminator: Terminator::Jump { target: merge_block_id }, 
            predecessors: vec![] };
    

        let entry_bb = BasicBlock{
            id: entry_block_id,
            instructions: vec![
                Instruction::Const { dest: int_val(var_x), value: Constant::Int(10) },
                Instruction::PrimOp { dest: int_val(var_cmp), op: Operator::Eq, args: vec![arg_0, var_x] }
            ],
            terminator: Terminator::Branch { condition: var_cmp, truthy_block: truthy_block_id, falsy_block: falsy_block_id },
            predecessors: vec![],
        };

        let mut f1 = Function {
            blocks: vec![entry_bb, truthy_bb, falsy_bb, merge_bb],
            id: FunctionId(0),
            name: "f".to_string(),
            params: vec![ int_val(arg_0) ],
            return_type: Type::Int,
            entry_block: entry_block_id,
            entry_point: false,
            lowered_ir: None,
            variadic: false,
        };

        f1.compute_predecessors();


        let entry_bb =  f1.find_bloc(entry_block_id).unwrap();
        assert_eq!(vec![truthy_block_id, falsy_block_id], 
            entry_bb.terminator.successors());

        assert!(entry_bb.predecessors.is_empty());

        let truthy_bb = f1.find_bloc(truthy_block_id).unwrap();
        assert_eq!(vec![merge_block_id], truthy_bb.terminator.successors());
        assert_eq!(vec![entry_block_id], truthy_bb.predecessors);

        let falsy_bb = f1.find_bloc(falsy_block_id).unwrap();
        assert_eq!(vec![merge_block_id], falsy_bb.terminator.successors());
        assert_eq!(vec![entry_block_id], falsy_bb.predecessors);

        let merge_bb = f1.find_bloc(merge_block_id).unwrap();
        assert!(merge_bb.terminator.successors().is_empty()); // function returns here
        assert_eq!(vec![truthy_block_id, falsy_block_id], merge_bb.predecessors);


    }

    // --- Namespace resolution tests (lazy refer) ---------------------------

    fn make_macro(name: &str, ns: &str) -> crate::macro_expander::MacroDef {
        crate::macro_expander::MacroDef {
            name: name.to_string(),
            params: vec![],
            rest_param: None,
            ns: ns.to_string(),
            body: crate::parser::SExpr::Int(0),
            function: None,
        }
    }

    #[test]
    fn late_bound_def_via_core_resolves_from_user() {
        // Headline test: this is the whole point of lazy refer.
        // Create user (which inherits core), THEN add `inc` to core,
        // THEN resolve `inc` from user — should succeed.
        let mut nss = Namespaces::new("user");
        nss.define_qualified_symbol("core", "inc", SymbolId(42));
        assert_eq!(nss.resolve_fqs("user", "inc"), Some(SymbolId(42)));
    }

    #[test]
    fn local_def_wins_over_core_refer() {
        let mut nss = Namespaces::new("user");
        nss.define_qualified_symbol("core", "+", SymbolId(1));
        nss.define_qualified_symbol("user", "+", SymbolId(99));
        assert_eq!(nss.resolve_fqs("user", "+"), Some(SymbolId(99)));
    }

    #[test]
    fn selective_refer_beats_inherits() {
        // user has referred_syms["map"] = "lib_a" AND inherits "lib_b".
        // Both lib_a and lib_b define `map`. The explicit :refer wins.
        let mut nss = Namespaces::new("user");
        nss.create_namespace("lib_a");
        nss.create_namespace("lib_b");
        nss.define_qualified_symbol("lib_a", "map", SymbolId(10));
        nss.define_qualified_symbol("lib_b", "map", SymbolId(20));

        nss.refer_into("user", "lib_b");
        nss.namespaces.get_mut("user").unwrap()
            .referred_syms.insert("map".to_string(), "lib_a".to_string());

        assert_eq!(nss.resolve_fqs("user", "map"), Some(SymbolId(10)));
    }

    #[test]
    fn last_refer_wins_among_inherits() {
        let mut nss = Namespaces::new("user");
        nss.create_namespace("lib_a");
        nss.create_namespace("lib_b");
        nss.define_qualified_symbol("lib_a", "foo", SymbolId(1));
        nss.define_qualified_symbol("lib_b", "foo", SymbolId(2));

        nss.refer_into("user", "lib_a");
        nss.refer_into("user", "lib_b"); // pushed last → wins

        assert_eq!(nss.resolve_fqs("user", "foo"), Some(SymbolId(2)));
    }

    #[test]
    fn no_collision_resolves_through_chain() {
        let mut nss = Namespaces::new("user");
        nss.create_namespace("lib_a");
        nss.create_namespace("lib_b");
        nss.define_qualified_symbol("lib_a", "foo", SymbolId(1));
        nss.define_qualified_symbol("lib_b", "bar", SymbolId(2));

        nss.refer_into("user", "lib_a");
        nss.refer_into("user", "lib_b");

        assert_eq!(nss.resolve_fqs("user", "foo"), Some(SymbolId(1)));
        assert_eq!(nss.resolve_fqs("user", "bar"), Some(SymbolId(2)));
        assert_eq!(nss.resolve_fqs("user", "baz"), None);
    }

    #[test]
    fn refer_into_dedups() {
        let mut nss = Namespaces::new("user");
        nss.create_namespace("lib_a");
        nss.refer_into("user", "lib_a");
        nss.refer_into("user", "lib_a"); // second call should be a no-op

        let count = nss.namespaces.get("user").unwrap()
            .referred_nss.iter().filter(|n| *n == "lib_a").count();
        assert_eq!(count, 1);
    }

    #[test]
    fn late_bound_macro_via_core_resolves_from_user() {
        let mut nss = Namespaces::new("user");
        nss.define_qualified_macro("core", "when", make_macro("when", "core"));
        assert!(nss.resolve_macro_fqs("user", "when").is_some());
    }

    #[test]
    fn last_refer_wins_for_macros() {
        let mut nss = Namespaces::new("user");
        nss.create_namespace("lib_a");
        nss.create_namespace("lib_b");
        nss.define_qualified_macro("lib_a", "m", make_macro("m", "lib_a"));
        nss.define_qualified_macro("lib_b", "m", make_macro("m", "lib_b"));

        nss.refer_into("user", "lib_a");
        nss.refer_into("user", "lib_b");

        let m = nss.resolve_macro_fqs("user", "m").unwrap();
        assert_eq!(m.ns, "lib_b");
    }
}