use std::collections::{HashMap, HashSet, VecDeque};
use anyhow::{anyhow, bail, Result};
use crate::ir::ir_types::{SpecAbi, TypeRep};

use super::instructions::{BasicBlock, Function, Instruction, CompilationState, SsaInfo, Terminator};
use super::ir_types::{BlockId, FunctionId, Rep, SsaId, SpecKey, Type};

const MAX_ITERATIONS: usize = 1000;

pub(crate) struct AbstractInterpreter<'n> {
    pub(crate) cs: &'n mut CompilationState,
    pub(crate) spec_cache: HashMap<SpecKey, (FunctionId, Type)>,
    in_progress: HashSet<SpecKey>,
}

impl<'n> AbstractInterpreter<'n> {
    pub fn new(cs: &'n mut CompilationState) -> Self {
        Self {
            cs,
            spec_cache: HashMap::new(),
            in_progress: HashSet::new(),
        }
    }

    /// Transfer ownership of the spec_cache out when analysis is complete.
    pub fn take_spec_cache(self) -> HashMap<SpecKey, (FunctionId, Type)> {
        self.spec_cache
    }

    /// Recursively analyze a function with concrete argument types.
    /// Returns the inferred return type.
    ///
    /// For entry functions, analyzes directly. For others, creates/reuses
    /// a specialized clone. The spec_cache memoizes results; in_progress
    /// guards against infinite recursion (returns Bottom for cycles).
    pub fn analyze_function(
        &mut self,
        func_id: FunctionId,
        param_types: &[Type],
        param_fn_ids: &[Option<FunctionId>],
        abi: SpecAbi,
    ) -> Result<Type> {
        // Bottom as a param type is meaningless (no value inhabits Bottom).
        // It can appear when a recursion guard's return value flows into a callee's arg.
        // Replace with Any so the clone stays generic for that param.
        let param_types: Vec<Type> = param_types.iter()
            .map(|t| match t {
                Type::Bottom | Type::Numeric => Type::Any,
                t => t.clone()
            })
            .collect();
        let param_types = &param_types;

        let original_id = self.cs.clone_origins.get(&func_id).copied().unwrap_or(func_id);
        let spec_key = (original_id, param_types.to_vec(), param_fn_ids.to_vec(), abi);

        // Cache hit
        if let Some((_, ret_type)) = self.spec_cache.get(&spec_key) {
            return Ok(ret_type.clone());
        }

        // Recursion guard
        if self.in_progress.contains(&spec_key) {
            return Ok(Type::Bottom);
        }
        self.in_progress.insert(spec_key.clone());

        // Entry functions: analyze directly. Others: create/lookup clone.
        let is_entry = self.cs.functions.get(&func_id)
            .map(|f| f.is_entry_point()).unwrap_or(false);
        let analyze_id = if is_entry {
            func_id
        } else {
            self.get_or_create_clone(original_id, param_types, param_fn_ids, abi)?
        };

        let return_type = self.process_function(&analyze_id, abi)?;

        self.in_progress.remove(&spec_key);
        self.spec_cache.insert(spec_key, (analyze_id, return_type.clone()));

        Ok(return_type)
    }

    /// Create or reuse a specialized clone of `original_id` with the given param types.
    /// Checks namespace.specialization_cache for cross-REPL persistence first.
    fn get_or_create_clone(
        &mut self,
        original_id: FunctionId,
        param_types: &[Type],
        param_fn_ids: &[Option<FunctionId>],
        abi: SpecAbi
    ) -> Result<FunctionId> {
        // Check cross-REPL specialization cache first
        let cache_key = (original_id, param_types.to_vec(), param_fn_ids.to_vec(), abi);
        if let Some(&clone_id) = self.cs.specialization_cache.get(&cache_key) {
            return Ok(clone_id);
        }

        // Create new specialized clone
        let (mut cloned, ssa_remap) = self.cs
            .clone_function(original_id)
            .ok_or(anyhow!(
                "get_or_create_clone: FunctionId {:?} not found", original_id
            ))?;

        let original_param_ssas: Vec<SsaId> = self.cs.functions
            .get(&original_id)
            .map(|f| f.params.iter().map(|p| p.id).collect())
            .unwrap_or_default();

        for (i, param_ty) in param_types.iter().enumerate() {
            if i < cloned.params.len() {
                let declared_ty = self.cs.functions[&original_id].params[i].ty().clone();
                let clone_ty = declared_ty.meet(param_ty); //
                if clone_ty == Type::Bottom { 
                    // if arg type and declared type are not compatible
                    bail!("TypeError: FunctionId: {original_id} with param types: {param_types:?} cannot be called with {param_ty} as {i} argument");
                }
                let param_rep = match abi {
                    SpecAbi::Canonical => Rep::canonical(&clone_ty),
                    SpecAbi::AllBoxed => Rep::Boxed
                };
                cloned.params[i].ty = TypeRep { ty: clone_ty.clone(), rep: param_rep };
                // SsaInfo must carry the same rep as the param — passes that
                // read stored reps (normalize_call_args) depend on it.
                if let Some(&orig_ssa) = original_param_ssas.get(i) {
                    let new_ssa = ssa_remap[&orig_ssa];
                    if let Some(fn_id) = param_fn_ids.get(i).copied().flatten() {
                        self.cs.add_ssa_info_with_rep(new_ssa, param_ty.clone(), param_rep, Some(fn_id));
                    } else {
                        self.cs.set_ssa_type_and_rep(new_ssa, param_ty.clone().with_rep(param_rep));
                    }
                }
            }
        }

        // Copy SSA type info for all remapped SSAs from the original
        for (orig_ssa, new_ssa) in &ssa_remap {
            if let Some(info) = self.cs.lookup_ssa_info(orig_ssa).cloned() {
                // Don't overwrite params we just set above.
                // Carries the rep, not just the type: `add_ssa_info` would
                // stamp the canonical rep and silently demote the original's
                // `Int^boxed` (a `count`/`first` dest) to native Int.
                if !self.cs.ssa_types.contains_key(new_ssa) {
                    self.cs.add_ssa_info_with_rep(*new_ssa, info.ty, info.rep, info.function_id);
                }
            }
        }

        let clone_id = cloned.id;

        // Always rewrite self-recursive DirectCalls to point to clone
        for bb in &mut cloned.blocks {
            for instr in &mut bb.instructions {
                if let Instruction::DirectCall { func, .. } = instr {
                    if *func == original_id {
                        *func = clone_id;
                    }
                }
            }
        }

        self.cs.clone_origins.insert(clone_id, original_id);
        self.cs.specialization_cache.insert(cache_key, clone_id);
        self.cs.functions.insert(clone_id, cloned);

        Ok(clone_id)
    }

    /// Run worklist-based type inference on a single function (analysis only).
    /// Returns the predicted return type without mutating the function's IR.
    pub fn process_function(&mut self, func_id: &FunctionId, abi: SpecAbi) -> Result<Type> {
        let mut function = self.cs.functions.get(func_id)
            .ok_or(anyhow!("process_function: FunctionId: {} not found!", func_id))?
            .clone();

        function.compute_predecessors();
        self.initialize_types(&function);

        let mut worklist = VecDeque::new();
        let mut visited = HashSet::new();
        let mut iterations = 0;
        worklist.push_back(function.entry_block);

        while let Some(bb_id) = worklist.pop_front() {
            visited.insert(bb_id);
            let type_changed = self.process_block(&function, bb_id)?;

            if let Some(bb) = function.find_bloc(bb_id) {
                for successor_id in bb.terminator.successors() {
                    if !visited.contains(&successor_id) || type_changed {
                        worklist.push_back(successor_id);
                    }
                }
            }

            iterations += 1;
            if iterations > MAX_ITERATIONS {
                bail!("Type inference pass did not converge in {} iterations", MAX_ITERATIONS);
            }
        }

        Ok(self.compute_return_type(&function, abi))
    }

    /// Predict the return type after box removal, without mutating IR.
    /// This mirrors what apply_types would compute.
    fn compute_return_type(&self, f: &Function, abi: SpecAbi) -> Type {
        if f.is_entry_point() {
            // Entry functions return from JIT boundary — always boxed
            return f.blocks.iter()
                .find_map(|bb| match &bb.terminator {
                    Terminator::Return { value } => Some(value),
                    _ => None,
                })
                .and_then(|v| self.cs.lookup_ssa_type(v).cloned())
                .unwrap_or(Type::Any);
        }

        let has_any_params = f.params.iter().any(|p| *p.ty() == Type::Any);
        let mut return_type = Type::Bottom;

        for bb in &f.blocks {
            if let Terminator::Return { value: return_value } = &bb.terminator {
                let mut effective_type = self.cs.lookup_ssa_type(return_value)
                    .cloned().unwrap_or(Type::Any);

                // Predict box removal: if the return value is a Box whose input
                // is a concrete scalar (Int/Bool), apply_types will remove the box
                if !has_any_params && abi == SpecAbi::Canonical {
                    if let Some(Instruction::Box { value: unboxed_id, .. }) =
                        bb.instructions.iter().find(|i| {
                            matches!(i, Instruction::Box { dest, .. } if dest.id == *return_value)
                        })
                    {
                        if let Some(ty) = self.cs.lookup_ssa_type(unboxed_id) {
                            if Rep::canonical(ty) == Rep::Native {
                                effective_type = ty.clone();
                            }
                        }
                    }
                }

                return_type = return_type.join(&effective_type);
            }
        }

        return_type
    }

    fn initialize_types(&mut self, f: &Function) {
        for param in &f.params {
            // Preserve the param's declared rep — set_ssa_type would stamp the
            // canonical one, wiping an AllBoxed clone's (T, Boxed) params.
            self.cs.set_ssa_type_and_rep(param.id, param.ty.clone());
        }

        for bb in &f.blocks {
            bb.instructions
                .iter()
                .filter_map(|i| match i {
                    Instruction::Const { dest, value } =>
                        Some((dest.id, value.ty())),
                    _ => None
                }).for_each(|(id, ty)| {
                    self.cs.set_ssa_type(id, ty);
                });
        }
    }

    /// Process a single basic block, returning whether any SSA types changed.
    fn process_block(&mut self, f: &Function, bb_id: BlockId) -> Result<bool> {
        let bb = f.find_bloc(bb_id)
                                .ok_or(anyhow!("Unknown blockId: {} in FunctionId: {:?}", bb_id, f.id))?;

        let mut type_changed = false;
        for i in &bb.instructions {
            let new_tr = self.infer_instruction(i, bb)?;
            if let Some(dest) = i.dest() {
                // Compare the PAIR, not just the type. A dest seeded with the
                // canonical rep (a clone's copied SSA info) whose inferred type
                // is unchanged would otherwise keep the wrong rep forever —
                // `Count` re-infers to `Int` either way, and the `Int^boxed`
                // never lands.
                let old_tr = self.cs.lookup_ssa_info(&dest.id)
                    .map(|i| (i.ty.clone(), i.rep));

                if old_tr.as_ref() != Some(&(new_tr.ty.clone(), new_tr.rep)) {
                    self.cs.set_ssa_type_and_rep(dest.id, new_tr);
                    type_changed = true;
                }
            }
        }

        Ok(type_changed)
    }

    fn infer_instruction(&mut self, i: &Instruction, _bb: &BasicBlock) -> Result<TypeRep> {
        let ty = self.infer_instruction_type(i, _bb)?;
        let rep = i.forced_rep(&ty);
        Ok(TypeRep {ty, rep})
    }

    fn infer_instruction_type(&mut self, i: &Instruction, _bb: &BasicBlock) -> Result<Type> {
        match i {
            Instruction::Const { value, .. } => Ok(value.ty()),
            Instruction::PrimOp { op, args , ..} => {
                let arg_types: Vec<_> = args
                                            .iter()
                                            .map(|a| self.cs.lookup_ssa_type(a).unwrap_or(&Type::Any))
                                            .cloned()
                                            .collect();
                Ok(op.result_type(&arg_types))
            },
            Instruction::LoadGlobal { dest, sym_id, expected_type } => {
                if let Some(bnd) = self.cs.lookup_global_binding(sym_id).cloned() {
                    self.cs.add_ssa_info(dest.id, bnd.ty.clone(), bnd.function_id);
                    Ok(bnd.ty)
                } else {
                    Ok(expected_type.clone().unwrap_or(Type::Any))
                }
            },
            // Captured vals are always boxed at runtime: (Any, Boxed).
            // type_applicator will inject Unbox if downstream usage needs a refined type
            Instruction::LoadCapture { .. } => Ok(Type::Any),
            Instruction::StoreGlobal { .. } => {
                Ok(Type::Any)
            },
            Instruction::DirectCall { func, args, .. } => {
                let arg_types: Vec<_> = args.iter()
                    .map(|a| self.cs.lookup_ssa_type(a).cloned().unwrap_or(Type::Any))
                    .collect();
                let arg_fn_ids: Vec<_> = args.iter()
                    .map(|a| self.cs.lookup_ssa_info(a).and_then(|i| i.function_id))
                    .collect();
                self.analyze_function(*func, &arg_types, &arg_fn_ids, SpecAbi::Canonical)
            },
            Instruction::Call { func, args, .. } => {
                if let Some(SsaInfo { function_id: Some(f_id), .. }) = self.cs.lookup_ssa_info(func).cloned() {
                    let arg_types: Vec<Type> = args.iter()
                        .map(|a| self.cs.lookup_ssa_type(a).cloned().unwrap_or(Type::Any))
                        .collect();
                    // Monomorphize only when EVERY arg type is concrete;
                    // abstract-arg sites stay indirect and get tag-typed at
                    // runtime. Must mirror rewrite_calls' gate exactly, or the
                    // rewrite looks up spec-cache keys analysis never created.
                    if arg_types.iter().all(|t| t.is_concrete()) {
                        let arg_fn_ids: Vec<_> = args.iter()
                            .map(|a| self.cs.lookup_ssa_info(a).and_then(|i| i.function_id))
                            .collect();
                        self.analyze_function(f_id, &arg_types, &arg_fn_ids, SpecAbi::Canonical)
                    } else {
                        // Unknown/abstract call: boxed unknown result, like the
                        // no-identity case below.
                        Ok(Type::Any)
                    }
                } else if let Some(Type::Function { return_type, .. }) = self.cs.lookup_ssa_type(func) {
                    Ok((**return_type).clone())
                } else {
                    Ok(Type::Any)
                }
            },
            Instruction::MakeClosure { func, .. } => {
                // Try global binding first (for named functions)
                if let Some(fn_type) = self.cs.lookup_global_fn_id(*func).map(|b| b.ty.clone()) {
                    Ok(fn_type.clone())
                } else if let Some(f) = self.cs.functions.get(func) {
                    // For inline lambdas, construct type from function signature
                    Ok(Type::Function {
                        params: f.params.iter().map(|p| p.ty().clone()).collect(),
                        return_type: Box::new(f.return_type.clone())
                    })
                } else {
                    Ok(Type::Any)
                }
            },
            Instruction::MakeVector { .. } => Ok(Type::vector_of_any()),
            Instruction::MakeMap { .. } => Ok(Type::map_of_any()),
            Instruction::MakeSet { .. } => Ok(Type::set_of_any()),
            Instruction::MakeList { .. } => Ok(Type::list_of_any()),
            Instruction::Retain { .. } | Instruction::Release { .. } => Ok(Type::Any),
            Instruction::Phi { incoming, .. } => {
                let joined_type = incoming
                    .iter()
                    .map(|(id, _)| self.cs.lookup_ssa_type(id)
                                            .unwrap_or(&Type::Any))
                    .fold(Type::Bottom, |acc, ty| acc.join(ty));
                Ok(joined_type)
            },
            Instruction::Box { .. } => Ok(Type::Any),
            Instruction::Unbox { expected_type, .. } => Ok(expected_type.clone()),
            Instruction::Coerce { to, ..} => Ok(to.clone()),
            Instruction::TypeAssert { value, expected_type, .. } => { 
                let current = self.cs.lookup_ssa_type(value).cloned().unwrap_or(Type::Any);
                if current.coerces_to(expected_type) {
                    return Ok(expected_type.clone())
                }
                let narrowed_ty = current.meet(expected_type);
                if narrowed_ty == Type::Bottom  {
                      bail!("Type assertion conflict: value has type {current}, asserted {expected_type}");
                }
                Ok(narrowed_ty)
            },
        }
    }
}
