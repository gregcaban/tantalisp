use std::collections::{HashMap, HashSet};
use crate::{ffi::{ffi_types::CType, native_libs::NativeLibs}, ir::{instructions::{BasicBlock, Function, GlobalBinding, Instruction, SsaInfo, Terminator}, ir_types::{BlockId, FunctionId, Rep, SpecAbi, SsaId, SymbolId, Type, TypeRep, TypedValue}}};
use anyhow::Result;
use libffi::middle::Cif;

pub struct CompilationState {
    pub functions: HashMap<FunctionId, Function>,
    // Ssa -> Type (and other metadata)
    pub ssa_types: HashMap<SsaId, SsaInfo>,

    // global env, SymbolId -> GlobalBinding
    pub globals: HashMap<SymbolId, GlobalBinding>,

    pub lambda_creator_lookup: HashMap<FunctionId, FunctionId>,

    /// Original function IDs that appear in MakeClosure — callable indirectly.
    /// These need env as first LLVM param even without LoadCapture.
    pub closure_targets: HashSet<FunctionId>,

    /// Maps cloned FunctionIds to their original FunctionId (persists across REPL lines)
    pub clone_origins: HashMap<FunctionId, FunctionId>,

    /// Type specialization cache: SpecKey → clone_id
    pub specialization_cache: HashMap<SpecKey, FunctionId>,

    /// Arity-keyed primop wrapper functions (`fn (Any…) -> Any { PrimOp }`),
    /// the compilable form of a `MethodBody::Intrinsic` row for the dynamic-
    /// dispatch tier (SP1 c2). Distinct from a protocol method's fallback
    /// STUB, whose body is a MethodCall — dispatching to the stub would
    /// recurse into dispatch forever.
    pub intrinsic_wrappers: HashMap<(crate::ir::ir_types::Operator, u8), FunctionId>,

    /// The element types of typed atoms. A typed cell's header carries
    /// `index + 1` into this table (zero is a dynamic cell), and a typed
    /// deref names the type it expects the same way.
    pub atom_types: Vec<Type>,

    pub next_function_id: u32,
    pub next_ssa_id: u32,  // Global SSA ID counter (unique across all functions)
    /// Debug dumps show only what the current form minted: the function and
    /// SSA ids this was set to when the form started lowering. `None` dumps
    /// the whole namespace (`--debug-full`).
    pub debug_scope: Option<(u32, u32)>,

    /// Bumped once per lower_program call; makes each line's entry-function
    /// NAME session-unique (`<toplevel>_{N}`). The entry keeps FunctionId(0) —
    /// only the LLVM symbol name varies, because a JITDylib (ORC migration)
    /// treats emitted names as permanent and rejects redefinition.
    pub eval_counter: u64,

    pub entry_fn_id: Option<FunctionId>,

    /// Functions the form just lowered declared for a global, in order. The
    /// form emitted no instruction for them; the driver stores a closure for
    /// each (`CodeGen::bind_declarations`) before anything else runs.
    pub pending_binds: Vec<(SymbolId, FunctionId)>,
    /// `def-arities`: for a global, the function a direct call with a given
    /// number of arguments goes to instead, as (argument count, namespace, name).
    pub arity_aliases: HashMap<SymbolId, Vec<(usize, String, String)>>,
    /// Record types that are sequences: each has its own row of core's
    /// `first`. A value of one is never falsy, and in condition position it
    /// gets the collection warning.
    pub seq_record_types: std::collections::HashSet<crate::ir::ir_types::TypeId>,
    /// The type id of `core/Reduced`, once core.tlsp has defined it.
    pub reduced_type_id: Option<crate::ir::ir_types::TypeId>,
    /// For a global defined at top level from a call: the type inference
    /// found for its value once the `def` had run (`promote_def_types`). Used
    /// to type reads of the global in TOP-LEVEL forms only: those are
    /// compiled anew for every form, so they always see the current entry,
    /// where a function compiled earlier would keep an old one.
    pub top_level_value_types: HashMap<SymbolId, Type>,
    /// Globals with a `def` inside a function body: such a `def` runs when
    /// the function does, so nothing recorded when a form is read says what
    /// the global holds, and it is never given a top-level value type.
    pub nested_def_syms: HashSet<SymbolId>,
    /// Set when the form only declared, so no entry function exists: what
    /// the form answers.
    pub declared_answer: Option<DeclaredAnswer>,

    /// Functions whose IR is final: each has been through type application
    /// and the refcount pass, and nothing reads its blocks again except
    /// emission. The entry point is never a member, because it keeps
    /// `FunctionId(0)` while its body is new on every form.
    pub finished_functions: HashSet<FunctionId>,

    /// Functions whose `MakeClosure` instructions `track_closures` has
    /// recorded. A function's closures are created when it is lowered or
    /// cloned and do not change, so each is recorded once. The entry point
    /// is never a member, for the reason above.
    pub closures_tracked: HashSet<FunctionId>,

    /// The backward solver's answer for each original, recorded once, on the
    /// form that defines it: the parameter types its body implies when every
    /// one of them is determined, `None` otherwise. Nothing is specialized
    /// from it until a call asks.
    pub backward_solutions: HashMap<FunctionId, Option<Vec<Type>>>,
    #[cfg(test)]
    pub backward_solver_runs: u32,
    #[cfg(test)]
    pub refcount_passes: HashMap<FunctionId, u32>,
    #[cfg(test)]
    pub type_applications: HashMap<FunctionId, u32>,

    pub native_libs: NativeLibs,
    pub native_functions: HashMap<SymbolId, NativeFunction>,
    /// Never freed: emitted code holds their addresses for the session.
    pub native_cifs: Vec<Box<Cif>>,
    pub native_wrappers: HashMap<SymbolId, FunctionId>,
    pub warnings: Vec<String>,
    /// The names `let` and `loop` gave to values, for diagnostics that name a
    /// local. A clone's values carry the names of the values they copy.
    pub local_names: HashMap<SsaId, String>,
    /// The name of the variable each `LoadCapture` in a closure body loads,
    /// for diagnostics that name a capture.
    pub capture_names: HashMap<SsaId, String>,
    /// Functions with an id below this were defined by the standard library
    /// (core.tlsp and the prelude); the sequence lints read only what was
    /// defined after it.
    pub library_fn_limit: u32,
    /// The sequence lints already reported for the form being evaluated.
    pub lints_reported: HashSet<String>,
    /// Values an `(inferred-type e)` form asked about. The form is lowered
    /// to a constant, so nothing in the IR reads them afterwards; they are
    /// not discarded results.
    pub inspected_values: HashSet<SsaId>,
}

impl CompilationState {

    /// The header word for an atom of `elem`, if it has one yet: zero for
    /// `Any`, `None` for a type `intern_atom_types` has not seen.
    pub(crate) fn atom_witness(&self, elem: &Type) -> Option<u32> {
        if *elem == Type::Any {
            return Some(0);
        }
        self.atom_types.iter().position(|t| t == elem).map(|i| i as u32 + 1)
    }

    pub(crate) fn atom_type(&self, witness: u32) -> Option<&Type> {
        self.atom_types.get(witness.checked_sub(1)? as usize)
    }

    /// Give every atom element type these functions mention a header word,
    /// so emission only has to look one up.
    pub(crate) fn intern_atom_types(&mut self, functions: &[FunctionId]) {
        let mut seen = Vec::new();
        for fid in functions {
            let Some(f) = self.functions.get(fid) else { continue };
            let dests = f.blocks.iter()
                .flat_map(|bb| bb.instructions.iter())
                .filter_map(|i| i.dest());
            for tv in f.params.iter().chain(dests) {
                if let Type::Atom(elem) = &tv.ty.ty {
                    seen.push((**elem).clone());
                }
            }
        }
        for elem in seen {
            if self.atom_witness(&elem).is_none() {
                self.atom_types.push(elem);
            }
        }
    }

    pub(crate) fn new() -> Self {
        Self {
            functions: HashMap::new(),
            ssa_types: HashMap::new(),
            globals: HashMap::new(),
            lambda_creator_lookup: HashMap::new(),
            closure_targets: HashSet::new(),
            clone_origins: HashMap::new(),
            specialization_cache: HashMap::new(),
            intrinsic_wrappers: HashMap::new(),
            next_function_id: 0,
            next_ssa_id: 0,
            debug_scope: None,
            atom_types: Vec::new(),
            eval_counter: 0,
            entry_fn_id: None,
            pending_binds: Vec::new(),
            arity_aliases: HashMap::new(),
            seq_record_types: std::collections::HashSet::new(),
            reduced_type_id: None,
            local_names: HashMap::new(),
            capture_names: HashMap::new(),
            library_fn_limit: 0,
            lints_reported: HashSet::new(),
            inspected_values: HashSet::new(),
            top_level_value_types: HashMap::new(),
            nested_def_syms: HashSet::new(),
            declared_answer: None,
            finished_functions: HashSet::new(),
            closures_tracked: HashSet::new(),
            backward_solutions: HashMap::new(),
            #[cfg(test)]
            backward_solver_runs: 0,
            #[cfg(test)]
            refcount_passes: HashMap::new(),
            #[cfg(test)]
            type_applications: HashMap::new(),
            native_libs: NativeLibs::new(),
            native_functions: HashMap::new(),
            native_cifs: Vec::new(),
            native_wrappers: HashMap::new(),
            warnings: Vec::new(),
        }
    }

    /// After a top-level `def` has run: a global whose type was not known
    /// when the form was read (the value of a call) is given the type
    /// inference found for the stored value, in `top_level_value_types`.
    /// A function binding and a binding that already has a type are left
    /// alone.
    pub(crate) fn promote_def_types(&mut self) {
        fn mentions_bottom(t: &Type) -> bool {
            match t {
                Type::Bottom => true,
                Type::List(e) | Type::Vector(e) | Type::Set(e) => mentions_bottom(e),
                Type::Map(k, v) => mentions_bottom(k) || mentions_bottom(v),
                _ => false,
            }
        }
        let Some(entry) = self.get_entry_fn() else { return };
        let stored: Vec<(SymbolId, SsaId)> = entry.blocks.iter()
            .flat_map(|bb| bb.instructions.iter())
            .filter_map(|i| match i {
                Instruction::StoreGlobal { sym_id, val_id, .. } => Some((*sym_id, *val_id)),
                _ => None,
            })
            .collect();
        for (sym_id, val_id) in stored {
            let Some(ty) = self.lookup_ssa_type(&val_id).cloned() else { continue };
            let ty = ty.widen_consts();
            let promotable = matches!(ty,
                Type::Int | Type::Float | Type::Char | Type::Bool | Type::String
                | Type::List(_) | Type::Vector(_) | Type::Map(..) | Type::Set(_) | Type::Record { .. })
                && ty.is_concrete()
                && !mentions_bottom(&ty);
            if !promotable {
                continue;
            }
            if self.nested_def_syms.contains(&sym_id) {
                continue;
            }
            let untyped = self.globals.get(&sym_id)
                .is_some_and(|binding| binding.function_id.is_none() && binding.ty == Type::Any);
            if untyped {
                self.top_level_value_types.insert(sym_id, ty);
            }
        }
    }

    pub(crate) fn warn(&mut self, msg: String) {
        eprintln!("warning: {msg}");
        self.warnings.push(msg);
    }

    /// A diagnostic one level below a warning: correct code whose cost the
    /// author may not have meant.
    pub(crate) fn hint(&mut self, msg: String) {
        eprintln!("hint: {msg}");
        self.warnings.push(msg);
    }

    pub(crate) fn add_function(&mut self, f: Function) -> FunctionId {
        let id = f.id;
        self.functions.insert(id, f);
        id
    }
    
    /// Remove a function whose batch failed to emit, with everything that
    /// names it.
    pub(crate) fn evict_function(&mut self, id: FunctionId) {
        self.functions.remove(&id);
        self.specialization_cache.retain(|_, clone_id| *clone_id != id);
        self.clone_origins.remove(&id);
        self.finished_functions.remove(&id);
        self.closures_tracked.remove(&id);
    }

    pub(crate) fn lookup_function(&self, f_id: FunctionId) -> Option<&Function> {
        self.functions.get(&f_id)
    }

    /// Add a global variable definition
    pub(crate) fn add_def(&mut self, sym_id: SymbolId, name: &str, ssa_id: SsaId, val_type: Type) {
        self.top_level_value_types.remove(&sym_id);
        self.ssa_types.insert(ssa_id, SsaInfo { rep: Rep::canonical(&val_type), ty: val_type.clone(), function_id: None });
        self.globals.insert(sym_id, GlobalBinding { 
                name: name.to_string(), 
                ty: val_type, 
                function_id: None });
    }

    pub(crate) fn add_fn_def(&mut self, sym_id: SymbolId, name: &str, ty: &Type,  fn_id: FunctionId)  {
        self.top_level_value_types.remove(&sym_id);
        self.globals.insert(sym_id, GlobalBinding { 
            name: name.to_string(), 
            ty: ty.clone(), function_id: Some(fn_id) });
    }

    pub(crate) fn add_native_function(&mut self, 
            sym_id: SymbolId,
            name: &str, 
            param_ctypes: Vec<(String, CType)>, 
            return_ctype: CType, 
            lib: Option<&str>,
            cif: Option<Cif>) -> Result<()> {
        let native_sym_addr = self.native_libs.symbol(lib, name)?;
        let mut sig = NativeFunction::new(name, lib, param_ctypes, return_ctype, native_sym_addr);
        // Redeclaration is a REPL fact of life (`(import-native "x")` twice,
        // a `:refer [a]` then `:refer :all`): identical is a no-op, different
        // is last-wins with a warning — the policy `defnative` already has
        // against protocol methods.
        if let Some(previous) = self.native_functions.get(&sym_id) {
            if previous.params == sig.params && previous.return_type == sig.return_type && previous.lib == sig.lib {
                return Ok(());
            }
            self.warn(format!("defnative {name} redeclared with a different signature"));
        }
        sig.cif = cif.map(|cif| {
            self.native_cifs.push(Box::new(cif));
            self.native_cifs.len() - 1
        });
        self.native_functions.insert(sym_id, sig);
        Ok(())

    }

    pub(crate) fn add_ssa_info(&mut self, id: SsaId, ty: Type, function_id: Option<FunctionId>) {
        self.ssa_types.insert(id, SsaInfo { rep: Rep::canonical(&ty), ty, function_id });
    }

    /// Like `add_ssa_info`, but with an explicit (possibly non-canonical) rep —
    /// e.g. an AllBoxed clone's `(Int, Boxed)` param.
    pub(crate) fn add_ssa_info_with_rep(&mut self, id: SsaId, ty: Type, rep: Rep, function_id: Option<FunctionId>) {
        self.ssa_types.insert(id, SsaInfo { rep, ty, function_id });
    }

    /// Like `set_ssa_type`, but with an explicit rep instead of the type's
    /// canonical one. Preserves any existing `function_id` (same contract as
    /// `set_ssa_type`).
    pub(crate) fn set_ssa_type_and_rep(&mut self, id: SsaId, ty: TypeRep) {
        self.ssa_types
            .entry(id)
            .and_modify(|e| {
                e.rep = ty.rep;
                e.ty = ty.ty.clone();
            })
            .or_insert_with(|| SsaInfo { rep: ty.rep, ty: ty.ty, function_id: None });
    }

    /// The function a value is statically known to BE (what lets a call
    /// through it become a `DirectCall`); `None` withdraws a previous answer.
    pub(crate) fn set_ssa_function_id(&mut self, id: SsaId, function_id: Option<FunctionId>) {
        if let Some(info) = self.ssa_types.get_mut(&id) {
            info.function_id = function_id;
        }
    }

    pub(crate) fn set_ssa_type(&mut self, id: SsaId, ty: Type) {
        self.ssa_types
            .entry(id)
            .and_modify(|e| {
                e.rep = Rep::canonical(&ty);
                e.ty = ty.clone();
            })
            .or_insert_with(|| SsaInfo { rep: Rep::canonical(&ty), ty, function_id: None });
    }

    pub(crate) fn add_lambda_creator(&mut self, lambda_id: FunctionId, creator_id: FunctionId) {
        self.lambda_creator_lookup.insert(lambda_id, creator_id);
    }

    /// Look up a global variable's type info
    pub(crate) fn lookup_global(&self, sym_id: &SymbolId) -> Option<&Type> {
        self.globals.get(sym_id).map(|b| &b.ty)
    }

    pub(crate) fn lookup_global_binding(&self, sym_id: &SymbolId) -> Option<&GlobalBinding> {
        self.globals.get(sym_id)
    }


    pub(crate) fn lookup_global_fn_id(&self, f_id: FunctionId) -> Option<&GlobalBinding> {
        self.globals.iter().find_map(|(_, b)| if let Some(fun_id) = b.function_id {
            if fun_id == f_id {
                Some(b)
            } else {
                None
            }
        } else { None})
    }

    pub(crate) fn decided_branch(&self, bb: &BasicBlock) -> Option<BlockId> {
        let Terminator::Branch { condition, truthy_block, falsy_block } = &bb.terminator else { return None };
        match self.lookup_ssa_type(condition)? {
            Type::BoolConst(true) => Some(*truthy_block),
            Type::BoolConst(false) => Some(*falsy_block),
            _ => None,
        }
    }

    pub(crate) fn live_successors(&self, bb: &BasicBlock) -> Vec<BlockId> {
        match self.decided_branch(bb) {
            Some(target) => vec![target],
            None => bb.terminator.successors(),
        }
    }

    pub(crate) fn live_blocks(&self, f: &Function) -> HashSet<BlockId> {
        let mut live = HashSet::from([f.entry_block]);
        let mut stack = vec![f.entry_block];
        while let Some(id) = stack.pop() {
            let Some(bb) = f.find_bloc(id) else { continue };
            for succ in self.live_successors(bb) {
                if live.insert(succ) {
                    stack.push(succ);
                }
            }
        }
        live
    }

    pub(crate) fn lookup_ssa_info(&self, id: &SsaId) -> Option<&SsaInfo> {
        self.ssa_types.get(id)
    }

    pub(crate) fn lookup_ssa_type(&self, id: &SsaId) -> Option<&Type> {
        self.ssa_types.get(id).map(|i| &i.ty)
    }
    
    /// The original a clone came from (identity for a non-clone). Specializations
    /// are always keyed on the original, never on another clone.
    pub(crate) fn original_of(&self, id: FunctionId) -> FunctionId {
        self.clone_origins.get(&id).copied().unwrap_or(id)
    }

    pub(crate) fn set_entry_fn(&mut self, fn_id: FunctionId)  {
        self.entry_fn_id = Some(fn_id);
    }

    pub(crate) fn get_entry_fn(&self) -> Option<&Function> {
        self.entry_fn_id.map(|id| self.functions.get(&id)).flatten()
    }
    
    
    /// Invalidate compile-time specializations whose bodies still contain an
    /// unresolved `MethodCall` — an `extend-type` can change what those
    /// resolve to, and the cache otherwise hands back a stale clone whose
    /// EMITTED LLVM body (frozen) no longer matches a re-analysis of its IR.
    /// Evicted clones stay in `functions` (already-emitted callers remain
    /// self-consistent); the next line simply mints a fresh clone under the
    /// same key against the updated table.
    pub(crate) fn purge_method_call_specializations(&mut self) {
        let dynamic_clones: std::collections::HashSet<FunctionId> = self.functions.iter()
            .filter(|(_, f)| f.blocks.iter()
                .flat_map(|bb| bb.instructions.iter())
                .any(|i| matches!(i, Instruction::MethodCall { .. })))
            .map(|(id, _)| *id)
            .collect();
        self.specialization_cache.retain(|_, clone_id| !dynamic_clones.contains(clone_id));
    }

    /// Arg types and function identities for a call site's SSA args.
    fn call_arg_info(&self, args: &[SsaId]) -> (Vec<Type>, Vec<Option<FunctionId>>) {
        let arg_types = args.iter()
            .map(|a| self.lookup_ssa_type(a).cloned().unwrap_or(Type::Any))
            .collect();
        let arg_fn_ids = args.iter()
            .map(|a| self.lookup_ssa_info(a).and_then(|i| i.function_id))
            .collect();
        (arg_types, arg_fn_ids)
    }

    /// Clone a function with fresh SSA IDs but same Block IDs.
    /// Returns the clone (not yet inserted into self.functions)
    /// and the SSA remap table so the caller can propagate type info.
    pub fn clone_function(
        &mut self,
        original_id: FunctionId,
    ) -> Option<(Function, HashMap<SsaId, SsaId>)> {
        let original = self.functions.get(&original_id)?.clone();

        let new_fn_id = FunctionId(self.next_function_id);
        self.next_function_id += 1;

        // Clone from lowered_ir (pristine pre-apply_types blocks) when available,
        // falling back to current blocks for functions that haven't been through apply_types yet.
        let source_blocks = original.lowered_ir.as_ref().unwrap_or(&original.blocks);

        // Build SSA remap table
        let mut ssa_remap: HashMap<SsaId, SsaId> = HashMap::new();
        let empty_block_remap: HashMap<BlockId, BlockId> = HashMap::new();

        // Allocate fresh SSA IDs for params
        for p in &original.params {
            let new_ssa = SsaId(self.next_ssa_id);
            self.next_ssa_id += 1;
            ssa_remap.insert(p.id, new_ssa);
        }

        // Allocate fresh SSA IDs for instruction dests
        for bb in source_blocks {
            for instr in &bb.instructions {
                if let Some(dest) = instr.dest() {
                    let new_ssa = SsaId(self.next_ssa_id);
                    self.next_ssa_id += 1;
                    ssa_remap.insert(dest.id, new_ssa);
                }
            }
        }

        let names: Vec<(SsaId, String)> = ssa_remap.iter()
            .filter_map(|(old, new)| self.local_names.get(old).map(|n| (*new, n.clone())))
            .collect();
        self.local_names.extend(names);

        // Build cloned function with remapped SSA IDs, same Block IDs
        let new_params: Vec<TypedValue> = original.params.iter().map(|p| {
            TypedValue { id: ssa_remap[&p.id], ty: p.ty.clone() }
        }).collect();

        let new_blocks: Vec<BasicBlock> = source_blocks.iter().map(|bb| {
            BasicBlock {
                id: bb.id,
                instructions: bb.instructions.iter()
                    .map(|i| i.remap(&ssa_remap, &empty_block_remap))
                    .collect(),
                terminator: bb.terminator.remap(&ssa_remap, &empty_block_remap),
                predecessors: bb.predecessors.clone(),
            }
        }).collect();

        let cloned = Function {
            id: new_fn_id,
            name: format!("{}_{}", original.name, new_fn_id.0),
            params: new_params,
            return_type: original.return_type.clone(),
            blocks: new_blocks,
            entry_block: original.entry_block,
            entry_point: false,
            lowered_ir: None,
            variadic: original.variadic,
        };

        Some((cloned, ssa_remap))
    }

}


/// What a form that only declared answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclaredAnswer {
    /// The function it bound last (`def` of a `fn`, `deftype`, `defsum`).
    LastBound,
    Nil,
}

/// Identity of one specialization: which ORIGINAL function, specialized on
/// which param types, with which function identities flowing in as args, at
/// which ABI.
///
/// Fields are private on purpose: every key must come from a constructor here,
/// because they sanitize the param types (`Type::sanitize_abstract`). A key
/// built from raw types looks up an entry analysis never created — the miss is
/// silent, and the call just stays indirect instead of becoming a `DirectCall`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SpecKey {
    func: FunctionId,
    param_types: Vec<Type>,
    param_fn_ids: Vec<Option<FunctionId>>,
    abi: SpecAbi,
}

impl SpecKey {
    pub fn new(
        func: FunctionId,
        param_types: &[Type],
        param_fn_ids: &[Option<FunctionId>],
        abi: SpecAbi,
    ) -> Self {
        Self {
            func,
            param_types: param_types.iter().map(Self::key_type).collect(),
            param_fn_ids: param_fn_ids.to_vec(),
            abi,
        }
    }

    fn key_type(ty: &Type) -> Type {
        match ty {
            Type::BoolConst(_) => ty.clone(),
            // The empty vector literal. Keyed as it is, so a callee that
            // builds on its argument (`into`, `(reduce conj [] xs)`) types
            // the result by what it adds.
            Type::Vector(elem) if **elem == Type::Bottom => ty.clone(),
            _ => ty.sanitize_abstract(),
        }
    }

    /// Compile-time `DirectCall` clone: params in their canonical reps.
    pub fn canonical(
        func: FunctionId,
        param_types: &[Type],
        param_fn_ids: &[Option<FunctionId>],
    ) -> Self {
        Self::new(func, param_types, param_fn_ids, SpecAbi::Canonical)
    }

    /// Runtime tag-typed clone: every param `(T, Boxed)`, boxed return. Function
    /// identity is exactly what the indirect call site lost, so fn_ids are all
    /// `None` by construction.
    pub fn all_boxed(func: FunctionId, param_types: &[Type]) -> Self {
        Self::new(func, param_types, &vec![None; param_types.len()], SpecAbi::AllBoxed)
    }

    pub fn func(&self) -> FunctionId { self.func }
    pub fn abi(&self) -> SpecAbi { self.abi }

    /// The SANITIZED param types — what a clone's params must be built from.
    /// Never re-derive them from the caller's raw types.
    pub fn param_types(&self) -> &[Type] { &self.param_types }
    pub fn param_fn_ids(&self) -> &[Option<FunctionId>] { &self.param_fn_ids }
}

/// Struct containing all functions and other metadata in current compilation unit
impl SpecKey {
    /// Key for a call site whose args are SSA values: types read from `cs`
    /// (unknown → `Any`), callee resolved to its original.
    pub(crate) fn for_call(
        cs: &CompilationState,
        func: FunctionId,
        args: &[SsaId],
        abi: SpecAbi,
    ) -> SpecKey {
        let (arg_types, arg_fn_ids) = cs.call_arg_info(args);
        SpecKey::new(cs.original_of(func), &arg_types, &arg_fn_ids, abi)
    }

    /// Same, but `None` unless EVERY arg type is concrete — the M3
    /// monomorphization gate. Analysis and `rewrite_calls` must BOTH go through
    /// this one: if their gates drift, the rewrite looks up a key analysis never
    /// created and the call silently stays indirect.
    ///
    /// One kind of argument passes without being concrete: one bound for a
    /// parameter the callee declares with a protocol, when the backward
    /// solver determined every parameter of the callee. The key then carries
    /// the bound, which names the generic clone.
    pub(crate) fn for_concrete_call(
        cs: &CompilationState,
        func: FunctionId,
        args: &[SsaId],
        abi: SpecAbi,
    ) -> Option<SpecKey> {
        let (mut arg_types, arg_fn_ids) = cs.call_arg_info(args);
        let original = cs.original_of(func);
        let callee = cs.functions.get(&original);
        if callee.is_some_and(|f| f.params.len() != args.len()) {
            return None;
        }
        let solved = cs.backward_solutions.get(&original).and_then(|s| s.as_ref());
        for (i, ty) in arg_types.iter_mut().enumerate() {
            if ty.is_concrete() {
                continue;
            }
            let declared = callee.map(|f| f.params[i].ty());
            match (solved.and_then(|s| s.get(i)), declared) {
                (Some(bound @ Type::Protocol(..)), Some(Type::Protocol(..))) => *ty = bound.clone(),
                _ => return None,
            }
        }
        Some(SpecKey::new(original, &arg_types, &arg_fn_ids, abi))
    }
}

pub struct NativeFunction {
    pub name: String,
    pub lib: Option<String>, // :lib spec, RTLD_DEFAULT if None
    pub params: Vec<(String, CType)>, 
    pub return_type: CType,
    pub addr: u64,
    pub cif: Option<usize>,
}

impl NativeFunction {
    pub fn new(name: &str, lib: Option<&str>, params: Vec<(String, CType)>, return_type: CType, addr: u64) -> Self {
        Self {
            name: name.to_string(),
            lib: lib.map(|l| l.to_string()),
            params,
            return_type,
            addr,
            cif: None,
        }
    }

    pub fn native_symbol(&self) -> String {
        format!("tl.native.{}", self.name)
    }
}
