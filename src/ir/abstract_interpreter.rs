use std::collections::{HashMap, HashSet, VecDeque};
use anyhow::{anyhow, bail, Result};
use super::instructions::{BasicBlock, Function, Instruction, Namespace, SsaInfo, Terminator};
use super::ir_types::{BlockId, FunctionId, SsaId, Type, TypedValue};

const MAX_ITERATIONS: usize = 1000;

type SpecKey = (FunctionId, Vec<Type>, Vec<Option<FunctionId>>);

pub(crate) struct AbstractInterpreter<'n> {
    pub(crate) namespace: &'n mut Namespace,
    spec_cache: HashMap<SpecKey, (FunctionId, Type)>,
    in_progress: HashSet<SpecKey>,
}

impl<'n> AbstractInterpreter<'n> {
    pub fn new(namespace: &'n mut Namespace) -> Self {
        Self {
            namespace,
            spec_cache: HashMap::new(),
            in_progress: HashSet::new(),
        }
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
    ) -> Result<Type> {
        // Bottom as a param type is meaningless (no value inhabits Bottom).
        // It can appear when a recursion guard's return value flows into a callee's arg.
        // Replace with Any so the clone stays generic for that param.
        let param_types: Vec<Type> = param_types.iter()
            .map(|t| if *t == Type::Bottom { Type::Any } else { t.clone() })
            .collect();
        let param_types = &param_types;

        let original_id = self.namespace.clone_origins.get(&func_id).copied().unwrap_or(func_id);
        let spec_key = (original_id, param_types.to_vec(), param_fn_ids.to_vec());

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
        let is_entry = self.namespace.functions.get(&func_id)
            .map(|f| f.is_entry_point()).unwrap_or(false);
        let analyze_id = if is_entry {
            func_id
        } else {
            self.get_or_create_clone(original_id, param_types, param_fn_ids)?
        };

        self.process_function(&analyze_id)?;

        let return_type = self.namespace.functions.get(&analyze_id)
            .map(|f| f.return_type.clone()).unwrap_or(Type::Any);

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
    ) -> Result<FunctionId> {
        // Check cross-REPL specialization cache first
        let cache_key = (original_id, param_types.to_vec());
        if let Some(&clone_id) = self.namespace.specialization_cache.get(&cache_key) {
            return Ok(clone_id);
        }

        // Create new specialized clone
        let (mut cloned, ssa_remap) = self.namespace
            .clone_function(original_id)
            .ok_or(anyhow!(
                "get_or_create_clone: FunctionId {:?} not found", original_id
            ))?;

        let original_param_ssas: Vec<SsaId> = self.namespace.functions
            .get(&original_id)
            .map(|f| f.params.iter().map(|p| p.id).collect())
            .unwrap_or_default();

        for (i, param_ty) in param_types.iter().enumerate() {
            if i < cloned.params.len() {
                cloned.params[i].ty = param_ty.clone();
                if let Some(&orig_ssa) = original_param_ssas.get(i) {
                    let new_ssa = ssa_remap[&orig_ssa];
                    if let Some(fn_id) = param_fn_ids.get(i).copied().flatten() {
                        self.namespace.add_ssa_info(new_ssa, param_ty.clone(), Some(fn_id));
                    } else {
                        self.namespace.set_ssa_type(new_ssa, param_ty.clone());
                    }
                }
            }
        }

        // Copy SSA type info for all remapped SSAs from the original
        for (orig_ssa, new_ssa) in &ssa_remap {
            if let Some(info) = self.namespace.lookup_ssa_info(orig_ssa).cloned() {
                // Don't overwrite params we just set above
                if !self.namespace.ssa_types.contains_key(new_ssa) {
                    self.namespace.add_ssa_info(*new_ssa, info.ty, info.function_id);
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

        self.namespace.clone_origins.insert(clone_id, original_id);
        self.namespace.specialization_cache.insert(cache_key, clone_id);
        self.namespace.functions.insert(clone_id, cloned);

        Ok(clone_id)
    }

    pub fn process_function(&mut self, func_id: &FunctionId) -> Result<()> {
        let mut function = self.namespace.functions.get(func_id)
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

        self.rewrite_calls(&mut function);
        self.apply_types(&mut function);
        self.namespace.functions.insert(*func_id, function);
        Ok(())
    }

    fn initialize_types(&mut self, f: &Function) {
        for param in &f.params {
            self.namespace.set_ssa_type(param.id, param.ty.clone());
        }

        for bb in &f.blocks {
            bb.instructions
                .iter()
                .filter_map(|i| match i {
                    Instruction::Const { dest, value } =>
                        Some((dest.id, value.ty())),
                    _ => None
                }).for_each(|(id, ty)| {
                    self.namespace.set_ssa_type(id, ty);
                });
        }
    }

    /// Process a single basic block, returning whether any SSA types changed.
    fn process_block(&mut self, f: &Function, bb_id: BlockId) -> Result<bool> {
        let bb = f.find_bloc(bb_id)
                                .ok_or(anyhow!("Unknown blockId: {} in FunctionId: {:?}", bb_id, f.id))?;

        let mut type_changed = false;
        for i in &bb.instructions {
            let new_type = self.infer_instruction(i, bb)?;
            if let Some(dest) = i.dest() {
                let old_type = self.namespace.lookup_ssa_type(&dest.id);

                if old_type != Some(&new_type) {
                    self.namespace.set_ssa_type(dest.id, new_type);
                    type_changed = true;
                }
            }
        }

        Ok(type_changed)
    }

    fn infer_instruction(&mut self, i: &Instruction, _bb: &BasicBlock) -> Result<Type> {
        match i {
            Instruction::Const { value, .. } => Ok(value.ty()),
            Instruction::PrimOp { op, args , ..} => {
                let arg_types: Vec<_> = args
                                            .iter()
                                            .map(|a| self.namespace.lookup_ssa_type(a).unwrap_or(&Type::Any))
                                            .cloned()
                                            .collect();
                Ok(op.result_type(&arg_types))
            },
            Instruction::LoadGlobal { dest, sym_id, expected_type } => {
                if let Some(bnd) = self.namespace.lookup_global_binding(sym_id).cloned() {
                    self.namespace.add_ssa_info(dest.id, bnd.ty.clone(), bnd.function_id);
                    Ok(bnd.ty)
                } else {
                    Ok(expected_type.clone().unwrap_or(Type::Any))
                }
            },
            Instruction::StoreGlobal { .. } => {
                Ok(Type::BoxedLispVal)
            },
            Instruction::DirectCall { func, args, .. } => {
                let arg_types: Vec<_> = args.iter()
                    .map(|a| self.namespace.lookup_ssa_type(a).cloned().unwrap_or(Type::Any))
                    .collect();
                let arg_fn_ids: Vec<_> = args.iter()
                    .map(|a| self.namespace.lookup_ssa_info(a).and_then(|i| i.function_id))
                    .collect();
                self.analyze_function(*func, &arg_types, &arg_fn_ids)
            },
            Instruction::Call { func, args, .. } => {
                if let Some(SsaInfo { function_id: Some(f_id), .. }) = self.namespace.lookup_ssa_info(func).cloned() {
                    let arg_types: Vec<_> = args.iter()
                        .map(|a| self.namespace.lookup_ssa_type(a).cloned().unwrap_or(Type::Any))
                        .collect();
                    let arg_fn_ids: Vec<_> = args.iter()
                        .map(|a| self.namespace.lookup_ssa_info(a).and_then(|i| i.function_id))
                        .collect();
                    self.analyze_function(f_id, &arg_types, &arg_fn_ids)
                } else if let Some(Type::Function { return_type, .. }) = self.namespace.lookup_ssa_type(func) {
                    Ok((**return_type).clone())
                } else {
                    Ok(Type::Any)
                }
            },
            Instruction::MakeClosure { func, .. } => {
                // Try global binding first (for named functions)
                if let Some(fn_type) = self.namespace.lookup_global_fn_id(*func).map(|b| b.ty.clone()) {
                    Ok(fn_type.clone())
                } else if let Some(f) = self.namespace.functions.get(func) {
                    // For inline lambdas, construct type from function signature
                    Ok(Type::Function {
                        params: f.params.iter().map(|p| p.ty.clone()).collect(),
                        return_type: Box::new(f.return_type.clone())
                    })
                } else {
                    Ok(Type::Any)
                }
            },
            Instruction::MakeVector { .. } => Ok(Type::Vector),
            Instruction::MakeList { .. } => Ok(Type::List),
            Instruction::Retain { .. } | Instruction::Release { .. } => Ok(Type::Any),
            Instruction::Phi { incoming, .. } => {
                let joined_type = incoming
                    .iter()
                    .map(|(id, _)| self.namespace.lookup_ssa_type(id)
                                            .unwrap_or(&Type::Any))
                    .fold(Type::Bottom, |acc, ty| acc.join(ty));
                Ok(joined_type)
            },
            Instruction::Box { .. } => Ok(Type::BoxedLispVal),
            Instruction::Unbox { expected_type, .. } => Ok(expected_type.clone()),
        }
    }

    /// Rewrite Call → DirectCall using spec_cache, eliminate dead LoadGlobal SSAs,
    /// and normalize call args. Runs after the worklist loop in process_function.
    fn rewrite_calls(&mut self, f: &mut Function) {
        let self_original = self.namespace.clone_origins.get(&f.id).copied().unwrap_or(f.id);
        let mut dead_func_ssas: Vec<SsaId> = Vec::new();

        for bb in &mut f.blocks {
            for i in &mut bb.instructions {
                match i {
                    Instruction::Call { func, args, dest } => {
                        if let Some(SsaInfo { function_id: Some(f_id), .. }) =
                            self.namespace.lookup_ssa_info(func).cloned()
                        {
                            let original = self.namespace.clone_origins.get(&f_id).copied().unwrap_or(f_id);
                            let is_self_recursive = original == self_original;

                            if is_self_recursive {
                                // Self-recursive call: rewrite to DirectCall pointing to ourselves
                                let dead_ssa = *func;
                                *i = Instruction::DirectCall {
                                    dest: dest.clone(),
                                    func: f.id,
                                    args: args.clone(),
                                };
                                dead_func_ssas.push(dead_ssa);
                            } else {
                                let arg_types: Vec<Type> = args.iter()
                                    .map(|a| self.namespace.lookup_ssa_type(a).cloned().unwrap_or(Type::Any))
                                    .collect();
                                let arg_fn_ids: Vec<Option<FunctionId>> = args.iter()
                                    .map(|a| self.namespace.lookup_ssa_info(a).and_then(|i| i.function_id))
                                    .collect();
                                let spec_key = (original, arg_types, arg_fn_ids);
                                if let Some((clone_id, _)) = self.spec_cache.get(&spec_key) {
                                    let dead_ssa = *func;
                                    *i = Instruction::DirectCall {
                                        dest: dest.clone(),
                                        func: *clone_id,
                                        args: args.clone(),
                                    };
                                    dead_func_ssas.push(dead_ssa);
                                }
                            }
                        }
                    },
                    Instruction::DirectCall { func, args, .. } => {
                        let callee_original = self.namespace.clone_origins.get(func).copied().unwrap_or(*func);
                        if callee_original != self_original {
                            let arg_types: Vec<Type> = args.iter()
                                .map(|a| self.namespace.lookup_ssa_type(a).cloned().unwrap_or(Type::Any))
                                .collect();
                            let arg_fn_ids: Vec<Option<FunctionId>> = args.iter()
                                .map(|a| self.namespace.lookup_ssa_info(a).and_then(|i| i.function_id))
                                .collect();
                            let spec_key = (callee_original, arg_types, arg_fn_ids);
                            if let Some((clone_id, _)) = self.spec_cache.get(&spec_key) {
                                if *clone_id != *func {
                                    *func = *clone_id;
                                }
                            }
                        }
                    },
                    _ => {}
                }
            }
        }

        // Remove LoadGlobal instructions that produced now-dead func SSAs
        for dead_ssa in &dead_func_ssas {
            let still_used = f.blocks.iter().any(|bb| {
                bb.instructions.iter().any(|instr| instr.uses().contains(dead_ssa))
                    || matches!(&bb.terminator, Terminator::Return { value } if value == dead_ssa)
            });
            if !still_used {
                for bb in &mut f.blocks {
                    bb.instructions.retain(|instr| {
                        instr.dest().map(|d| d.id) != Some(*dead_ssa)
                    });
                }
            }
        }

        self.normalize_call_args(f);
    }

    /// Insert Box/Unbox instructions before DirectCall/Call sites where arg SSA types
    /// don't match the callee's param types.
    fn normalize_call_args(&mut self, f: &mut Function) {
        struct CallFixup {
            block_idx: usize,
            instr_idx: usize,
            coercions: Vec<Instruction>,
            new_args: Vec<SsaId>,
        }
        let mut fixups: Vec<CallFixup> = Vec::new();

        for (block_idx, bb) in f.blocks.iter().enumerate() {
            for (instr_idx, instr) in bb.instructions.iter().enumerate() {
                let (target_func_id, args) = match instr {
                    Instruction::DirectCall { func, args, .. } => (*func, args),
                    Instruction::Call { func, args, .. } => {
                        if let Some(SsaInfo { function_id: Some(f_id), .. }) =
                            self.namespace.lookup_ssa_info(func).cloned()
                        {
                            (f_id, args)
                        } else {
                            continue;
                        }
                    }
                    _ => continue,
                };

                let param_types: Vec<Type> = match self.namespace.functions.get(&target_func_id) {
                    Some(target_fn) => target_fn.params.iter().map(|p| p.ty.clone()).collect(),
                    None => continue,
                };

                let mut coercions = Vec::new();
                let mut new_args = args.clone();
                let mut changed = false;

                for (i, arg_ssa) in args.iter().enumerate() {
                    let Some(arg_type) = self.namespace.lookup_ssa_type(arg_ssa).cloned() else {
                        continue;
                    };
                    let Some(param_type) = param_types.get(i) else { continue };

                    if arg_type.needs_boxing() && !param_type.needs_boxing() {
                        // Arg is Int/Bool (unboxed), param expects ptr → insert Box
                        let boxed_id = SsaId(self.namespace.next_ssa_id);
                        self.namespace.next_ssa_id += 1;
                        self.namespace.set_ssa_type(boxed_id, Type::BoxedLispVal);
                        coercions.push(Instruction::Box {
                            dest: TypedValue { id: boxed_id, ty: Type::BoxedLispVal },
                            value: *arg_ssa,
                        });
                        new_args[i] = boxed_id;
                        changed = true;
                    } else if !arg_type.needs_boxing() && param_type.needs_boxing() {
                        // Arg is ptr (boxed), param expects Int/Bool → insert Unbox
                        let unboxed_id = SsaId(self.namespace.next_ssa_id);
                        self.namespace.next_ssa_id += 1;
                        self.namespace.set_ssa_type(unboxed_id, param_type.clone());
                        coercions.push(Instruction::Unbox {
                            dest: TypedValue { id: unboxed_id, ty: param_type.clone() },
                            value: *arg_ssa,
                            expected_type: param_type.clone(),
                        });
                        new_args[i] = unboxed_id;
                        changed = true;
                    }
                }

                if changed {
                    fixups.push(CallFixup { block_idx, instr_idx, coercions, new_args });
                }
            }
        }

        // Apply fixups in reverse order to preserve indices
        for fixup in fixups.into_iter().rev() {
            match &mut f.blocks[fixup.block_idx].instructions[fixup.instr_idx] {
                Instruction::DirectCall { args, .. } | Instruction::Call { args, .. } => {
                    *args = fixup.new_args;
                }
                _ => unreachable!(),
            }
            let insert_pos = fixup.instr_idx;
            for (offset, coercion) in fixup.coercions.into_iter().enumerate() {
                f.blocks[fixup.block_idx].instructions.insert(insert_pos + offset, coercion);
            }
        }
    }

    /// Insert Box instructions for phi incoming values that need boxing.
    pub fn normalize_phi_inputs(&mut self, f: &mut Function) {
        let mut fixups: Vec<(BlockId, usize, usize, SsaId, BlockId)> = Vec::new();

        for bb in &f.blocks {
            for (instr_idx, instr) in bb.instructions.iter().enumerate() {
                if let Instruction::Phi { dest, incoming } = instr {
                    let phi_type = self.namespace.lookup_ssa_type(&dest.id)
                        .cloned()
                        .unwrap_or(dest.ty.clone());

                    if phi_type.needs_boxing() {
                        continue;
                    }

                    for (inc_idx, (val_id, src_block_id)) in incoming.iter().enumerate() {
                        if let Some(ty) = self.namespace.lookup_ssa_type(val_id) {
                            if ty.needs_boxing() {
                                fixups.push((bb.id, instr_idx, inc_idx, *val_id, *src_block_id));
                            }
                        }
                    }
                }
            }
        }

        for (phi_block_id, phi_instr_idx, inc_idx, old_val_id, src_block_id) in fixups {
            let boxed_id = SsaId(self.namespace.next_ssa_id);
            self.namespace.next_ssa_id += 1;
            let boxed_dest = TypedValue { id: boxed_id, ty: Type::BoxedLispVal };

            self.namespace.set_ssa_type(boxed_id, Type::BoxedLispVal);

            if let Some(src_block) = f.blocks.iter_mut().find(|b| b.id == src_block_id) {
                src_block.instructions.push(Instruction::Box {
                    dest: boxed_dest,
                    value: old_val_id,
                });
            }

            if let Some(phi_block) = f.blocks.iter_mut().find(|b| b.id == phi_block_id) {
                if let Instruction::Phi { incoming, .. } = &mut phi_block.instructions[phi_instr_idx] {
                    incoming[inc_idx].0 = boxed_id;
                }
            }
        }
    }

    fn apply_types(&mut self, f: &mut Function)  {
        // First: normalize phi inputs (insert Box for unboxed incoming values)
        self.normalize_phi_inputs(f);

        for bb in &mut f.blocks {
            for i in &mut bb.instructions {
                if let Instruction::Call { dest, func, .. } = i {
                    if let Some(Type::Function { return_type, .. }) = self.namespace.lookup_ssa_type(func) {
                        dest.ty = (**return_type).clone();
                        self.namespace.set_ssa_type(dest.id, (**return_type).clone());
                    }
                } else if let Some(dest) = i.dest_mut() {
                    if let Some(ty) = self.namespace.lookup_ssa_type(&dest.id) {
                        dest.ty = ty.clone();
                    }
                }
            }
        }

        let has_any_params = f.params.iter().any(|p| p.ty == Type::Any);
        if !f.is_entry_point() && !has_any_params {
            for bb in &mut f.blocks {
                if let Terminator::Return { value: return_value } = &mut bb.terminator {
                    let box_instr = bb.instructions
                        .iter()
                        .enumerate()
                        .find_map(|(idx,i)| {
                            if let Instruction::Box { dest, value } = i {
                                if dest.id == *return_value {
                                    return Some((idx, *value));
                                }
                            }
                            None
                        });
                    if let Some((boxed_idx, unboxed_id)) = box_instr {
                        if let Some(ty) = self.namespace.lookup_ssa_type(&unboxed_id) {
                            if ty.needs_boxing() {
                                *return_value = unboxed_id;
                                bb.instructions.remove(boxed_idx);
                            }
                        }
                    }
                }
            }
        }

        // Compute return type from actual return values
        if !f.is_entry_point() {
            let mut return_type = Type::Bottom;
            for bb in &f.blocks {
                if let Terminator::Return { value } = &bb.terminator {
                    if let Some(ty) = self.namespace.lookup_ssa_type(value) {
                        return_type = return_type.join(ty);
                    }
                }
            }
            f.return_type = return_type.clone();

            // Fix up self-recursive call return types.
            // During inference, recursive calls return Bottom (recursion guard).
            // Now that we know the actual return type (after box removal),
            // propagate it to self-recursive call results.
            if return_type != Type::Bottom {
                for bb in &mut f.blocks {
                    for instr in &mut bb.instructions {
                        if let Instruction::DirectCall { func, dest, .. } = instr {
                            if *func == f.id {
                                self.namespace.set_ssa_type(dest.id, return_type.clone());
                                dest.ty = return_type.clone();
                            }
                        }
                    }
                }
            }
        }
    }
}
