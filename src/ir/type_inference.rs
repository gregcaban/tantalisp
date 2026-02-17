use std::collections::{HashMap, HashSet, VecDeque};
use anyhow::{anyhow, bail, Result};
use crate::ir::instructions::{BasicBlock, GlobalBinding, SsaInfo};
use super::{instructions::{Function, Instruction, Namespace, Terminator}, ir_types::{BlockId, FunctionId, SsaId, Type, TypedValue}};


pub struct TypeInference<'n> {
    // worklist of Blocks to process
    worklist: VecDeque<BlockId>,
    // Track which blocks have been visited to ensure all reachable blocks are processed
    visited: HashSet<BlockId>,
    dirty_functions: HashSet<FunctionId>,
    namespace: &'n mut Namespace,
    iterations_done: usize,
    /// Memoization: (original_fn_id, concrete callee FunctionIds per param)
    ///           → cloned FunctionId
    /// Prevents re-cloning on repeated type inference iterations.
    monomorphization_cache: HashMap<(FunctionId, Vec<Option<FunctionId>>), FunctionId>,
}

const MAX_ITERATIONS: usize = 1000;

impl<'n> TypeInference<'n> {
    pub fn new(namespace: &'n mut Namespace) -> Self {
        Self {
            worklist: VecDeque::new(),
            visited: HashSet::new(),
            namespace,
            dirty_functions: HashSet::new(),
            iterations_done: 0,
            monomorphization_cache: HashMap::new(),
        }
    }

    pub fn process(&mut self) -> Result<()> {
        // println!("Names: {:?}", self.ns_symbol_names);
        // println!("Symbols: {:?}", self.ns_symbol_type_lookup);
        // println!("SsaId: {:?}", self.ns_symbol_lookup);
        let func_ids: Vec<_> = self.namespace.functions.keys().copied().collect();
        for func_id in &func_ids {
            self.track_closures(func_id)?;
        }

        // Collect function IDs to avoid borrow checker issues

        for func_id in func_ids {
            self.worklist.clear(); // should really be emptied by a previous function, but just to be sure
            self.iterations_done = 0;
            self.process_function(&func_id)?;
        }

        let mut refinement_iterations = 0;
        loop {
            // self.dirty_functions.clear();
            let function_ids: Vec<_> = self.namespace.functions.keys().copied().collect();
            for func_id in function_ids {
                self.check_call_sites(func_id)?;
            }

            if self.dirty_functions.is_empty() {
                break;
            }
            let mut current_dirty_batch:HashSet<FunctionId> = HashSet::new();  // self.dirty_functions.iter().cloned().collect();
            std::mem::swap(&mut self.dirty_functions,&mut  current_dirty_batch);

            for func_id in current_dirty_batch {
                let mut new_type_to_update = None;
                let fn_binding = self.namespace
                    .lookup_global_binding_by_fn_id(func_id)
                    .map(|(id, b)| (id.clone(), b.clone()));

                if let Some((sym_id, GlobalBinding{ty: fn_type,  name, ..}) )
                            = fn_binding {

                    // This is still needed because recursive fns are removed from self.namespace.functions
                    // while they're being processed (borrow checker!) and they can get out of sync wiht globals
                    self.namespace.update_function_type(func_id, &fn_type);

                    // Store old return type for comparison
                    let old_fn_type = fn_type.clone();

                    self.process_function(&func_id)?;

                    // Check if return type changed during process_function
                    if let Some(f) = self.namespace.functions.get(&func_id) {
                        let new_type = f.get_type();    
                        if old_fn_type != new_type {
                            // Return type changed, update the global binding
                            new_type_to_update = Some((sym_id, name, new_type.clone()));

                            self.dirty_functions.insert(func_id);

                            // Mark all functions that LOAD this symbol as dirty
                            let old_sym_type = self.namespace.lookup_global(&sym_id).cloned();
                            if old_sym_type.as_ref() != Some(&new_type) {
                                self.namespace
                                    .all_fns_using_symbol(&sym_id)                            
                                    .for_each(|other_func_id| {
                                        self.dirty_functions.insert(other_func_id);
                                    });
                            }
                        }
                    }
                } else {
                    // Inline lambda (no global binding) - just reprocess to propagate refined params
                    // Params were already updated by check_call_sites
                    self.process_function(&func_id)?;
                }
                if let Some((sym_id, name, new_type)) = new_type_to_update {
                        self.namespace.add_fn_def(sym_id, &name, &new_type, func_id);
                        self.namespace.update_ssa_info(func_id, new_type.clone());
                }

            }
            refinement_iterations += 1;
            if refinement_iterations > 10 {
                bail!("Inter-procedural refinement did not converge");
            }
        }

        Ok(())
    }

    fn track_closures(&mut self, func_id: &FunctionId) -> Result<()> {
        let f= self.namespace.functions.remove(func_id).ok_or(anyhow!("process_function: FunctionId: {} not found!", func_id))?;
         
        for bb in &f.blocks {
            for instr in &bb.instructions {
                match instr {
                    Instruction::MakeClosure { dest, func, .. } => {
                        // Get the function type (either from global binding or from function definition)
                        let func_type = self.namespace.lookup_global_fn_id(*func)
                            .map(|b| b.ty.clone())
                            .or_else(|| {
                                // For inline lambdas, construct type from function signature
                                self.namespace.functions.get(func).map(|fn_def| fn_def.get_type())                               
                            })
                            .unwrap_or(dest.ty.clone());

                        // Forward mapping: closure SSA ID -> function ID
                        self.namespace.add_ssa_info(dest.id, func_type, Some(*func));

                        // Reverse mapping: function ID -> set of creator function IDs
                        self.namespace.add_lambda_creator(*func, f.id);
                    },
                    _ => {}
                }
            }
        }
        self.namespace.functions.insert(*func_id, f);
        Ok(())
    }

    /// If any args to a DirectCall are functions with known FunctionIds,
    /// clone the callee specialized for those concrete callees.
    /// Returns Some(clone_id) if monomorphization happened, None otherwise.
    fn maybe_monomorphize(
        &mut self,
        caller_id: FunctionId,
        callee_id: FunctionId,
        args: &[SsaId],
    ) -> Result<Option<FunctionId>> {
        // Normalize to original FunctionId so clones reuse the same cache entry
        let original_callee = self.namespace.clone_origins.get(&callee_id).copied().unwrap_or(callee_id);
        let original_caller = self.namespace.clone_origins.get(&caller_id).copied().unwrap_or(caller_id);

        // Don't monomorphize recursive self-calls (even across clones of the same function)
        if original_callee == original_caller {
            return Ok(None);
        }

        // Collect function_id for each argument (None if not a function)
        let callee_ids: Vec<Option<FunctionId>> = args.iter().map(|arg_ssa| {
            self.namespace
                .lookup_ssa_info(arg_ssa)
                .and_then(|info| info.function_id)
        }).collect();

        // If no argument carries a concrete function_id, nothing to monomorphize
        if callee_ids.iter().all(|id| id.is_none()) {
            return Ok(None);
        }

        // Check memoization cache — always keyed on original FunctionId
        let cache_key = (original_callee, callee_ids.clone());
        if let Some(&clone_id) = self.monomorphization_cache.get(&cache_key) {
            return Ok(Some(clone_id));
        }

        // Always clone from the original function, not from a previous clone
        let (mut cloned_fn, ssa_remap) = self.namespace
            .clone_function(original_callee)
            .ok_or(anyhow!(
                "monomorphize: FunctionId {:?} not found", original_callee
            ))?;

        let clone_id = cloned_fn.id;

        // Collect original param SSA IDs before mutating namespace
        let original_param_ssas: Vec<SsaId> = self.namespace.functions
            .get(&original_callee)
            .map(|f| f.params.iter().map(|p| p.id).collect())
            .unwrap_or_default();

        // Propagate concrete function_ids to cloned params
        for (i, concrete_fn_id) in callee_ids.iter().enumerate() {
            if let Some(fn_id) = concrete_fn_id {
                if i < original_param_ssas.len() {
                    let cloned_param_ssa = ssa_remap[&original_param_ssas[i]];

                    // Copy the arg's type info to the cloned param
                    let arg_type = self.namespace
                        .lookup_ssa_type(&args[i])
                        .cloned()
                        .unwrap_or(cloned_fn.params[i].ty.clone());

                    cloned_fn.params[i].ty = arg_type.clone();
                    self.namespace.add_ssa_info(
                        cloned_param_ssa, arg_type, Some(*fn_id)
                    );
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

        // Insert clone into namespace
        self.namespace.functions.insert(clone_id, cloned_fn);

        // Don't dirty the clone here — the DirectCall refinement in check_call_sites
        // will add it to dirty_functions when it processes the rewritten call target.

        // Track clone origin for future normalization
        self.namespace.clone_origins.insert(clone_id, original_callee);

        // Dirty the clone so it gets type-inferred
        self.dirty_functions.insert(clone_id);

        // Cache the result
        self.monomorphization_cache.insert(cache_key, clone_id);

        Ok(Some(clone_id))
    }

    fn check_call_sites(&mut self, func_id: FunctionId) -> Result<()> {
        let mut f = self.namespace.functions.remove(&func_id).ok_or(anyhow!("process_function: FunctionId: {} not found!", func_id))?;

        // SSA IDs of func values that become dead after Call → DirectCall rewrite
        let mut dead_func_ssas: Vec<SsaId> = Vec::new();

        // Don't refine callee global types from inside a monomorphized clone
        let is_clone = self.namespace.clone_origins.contains_key(&func_id);

        for bb in &mut f.blocks {
            for i in &mut bb.instructions {
                match i {
                    Instruction::Call { func, args, dest } => {
                        let ssa_info = self.namespace.lookup_ssa_info(func).cloned();

                        if let Some(SsaInfo { ty, function_id: Some(f_id) }) = ssa_info {
                            // Don't refine callee's global type from inside a clone
                            if !is_clone {
                                let (changed, new_type) = self.refine_function_type(Some(ty.clone()), args)?;
                                if changed {
                                    self.namespace.add_ssa_info(*func, new_type.clone() , Some(f_id));
                                    self.namespace.update_function_type(f_id, &new_type);
                                    self.namespace.update_global_fn_type(f_id, new_type);

                                    // Mark for reprocessing
                                    self.dirty_functions.insert(f_id);

                                    if let Some(creator_id) = self.namespace.lookup_lambda_creator(&f_id) {
                                        self.dirty_functions.insert(*creator_id);
                                    }
                                }
                            }

                            // Monomorphize if any arg is a concrete function
                            if let Some(clone_id) = self.maybe_monomorphize(func_id, f_id, args)? {
                                let dead_ssa = *func;
                                // Rewrite Call → DirectCall targeting the monomorphized clone
                                *i = Instruction::DirectCall {
                                    dest: dest.clone(),
                                    func: clone_id,
                                    args: args.clone(),
                                };
                                dead_func_ssas.push(dead_ssa);
                            }
                        }

                    },
                    Instruction::LoadGlobal { dest, sym_id,.. } => {
                        if let Some(bnd) = self.namespace.lookup_global_binding(sym_id) {
                            self.namespace.add_ssa_info(dest.id, bnd.ty.clone(), bnd.function_id);
                        }
                    },
                    Instruction::DirectCall { func, args, ..} => {
                        if !is_clone {
                            let bnd = self.namespace.lookup_global_binding_by_fn_id(*func);
                            let bnd = bnd.map(|b| (b.0.clone(), b.1.clone()));
                            let bnd_type = bnd.clone().map(|b|b.1.ty.clone());
                            if let (true, new_type) = self.refine_function_type(bnd_type, args)? {
                                if let Some((sym_id, global_bnd)) = bnd {
                                    self.namespace.add_fn_def(sym_id, &global_bnd.name, &new_type, *func);
                                    self.namespace.update_function_type(*func, &new_type);

                                    self.dirty_functions.insert(*func);
                                }

                                if let Some(creator_id) = self.namespace.lookup_lambda_creator(func) {
                                    self.dirty_functions.insert(*creator_id);
                                }
                            }
                        }

                        // Monomorphize if any arg is a concrete function
                        if let Some(clone_id) = self.maybe_monomorphize(func_id, *func, args)? {
                            *func = clone_id;
                        }
                    },
                    _ => {}
                }
            }
        }

        // Remove LoadGlobal instructions that produced now-dead func SSAs
        // (only if nothing else in the function still uses them)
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

        self.namespace.functions.insert(func_id, f);
        Ok(())
    }

    fn refine_function_type(&mut self, current_fn_type: Option<Type>, args: &[SsaId]) -> Result<(bool, Type)> {
        if let Some(Type::Function { params, return_type }) = current_fn_type {
            let mut type_changed = false;
            let mut new_params = params.clone();
            for (i, arg) in args.iter().enumerate() {
                if let Some(arg_type) = self.namespace.lookup_ssa_type(arg) {
                    if i < new_params.len() {
                        let refined_param = new_params[i].meet(arg_type);

                        if matches!(refined_param, Type::Bottom) {
                            // Type error! Inconsistent constraints
                            bail!("Type error: parameter {} incompatible types", i);
                        } else if refined_param != new_params[i] {
                            new_params[i] = refined_param;
                            type_changed = true;
                        }
                    }
                }
            }
            
            if type_changed {
                // if function signature has changed, we need to update it in the module
                let new_fn_type = Type::Function { params: new_params, return_type: return_type.clone() };
                return Ok((type_changed, new_fn_type));
            }
        }
        Ok((false, Type::Any))
        
    }

    fn process_function(&mut self, func_id: &FunctionId) -> Result<()> {
        let mut function= self.namespace.functions.remove(func_id).ok_or(anyhow!("process_function: FunctionId: {} not found!", func_id))?;
                           
        let f = &mut function;                           
        // calculate basic block predecessors for each BB
        f.compute_predecessors();

        self.initalize_types(f);

        // Clear visited set for this function
        self.visited.clear();

        // init worklist with the entry BB id
        self.worklist.push_back(f.entry_block);

        // Iterate over worklist Blocks until fixed point or max iterations is reached
        while let Some(bb_id) = self.worklist.pop_front() {
            // Mark this block as visited
            self.visited.insert(bb_id);

            self.process_block(f, bb_id)?;

            self.iterations_done += 1;
            if self.iterations_done > MAX_ITERATIONS {
                bail!("Type inference pass did not converge in {} iterations", MAX_ITERATIONS);
            }
        }

        self.apply_types(f);
        self.namespace.functions.insert(*func_id, function);
        Ok(())
    }

    fn initalize_types(&mut self, f: &Function) {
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

    fn process_block(&mut self, f: &Function, bb_id: BlockId) -> Result<()> {
        let bb = f.find_bloc(bb_id)
                                .ok_or(anyhow!("Unknown blockId: {} in FunctionId: {:?}", bb_id, f.id))?;

        let mut type_changed = false;
        for i in &bb.instructions {
            let new_type = self.infer_instruction(i, bb)?;
            if let Some(dest) = i.dest() {
                // lookup current type we have to this SSA_ID
                let old_type = self.namespace.lookup_ssa_type(&dest.id);

                if old_type != Some(&new_type) {
                    // overwrite the old type
                    self.namespace.set_ssa_type(dest.id, new_type); 
                    type_changed = true;

                }
            }
        }

        // Add successors to worklist if:
        // 1. They haven't been visited yet (ensures all reachable blocks are processed)
        // 2. OR types changed (ensures convergence for dataflow analysis)
        for successor_id in &bb.terminator.successors() {
            if !self.visited.contains(successor_id) || type_changed {
                self.worklist.push_back(*successor_id);
            }
        }

        Ok(())
    }
    
    fn infer_instruction(&mut self, i: &Instruction,  _bb: &BasicBlock) -> Result<Type> {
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
                if let Some(ty) = self.namespace.lookup_global(sym_id).cloned() {
                    self.namespace.set_ssa_type(dest.id, ty.clone());
                    Ok(ty)
                } else {
                    Ok(expected_type.clone().unwrap_or(Type::Any))
                }
            },
            Instruction::StoreGlobal { .. } => {
                Ok(Type::BoxedLispVal)
            },
            Instruction::DirectCall { func, .. } => {
                // Default: use the function's return type
                if let Some(Type::Function { return_type, .. }) = self.namespace.lookup_global_fn_id(*func).map(|b| b.ty.clone()) {
                    Ok((*return_type).clone())
                } else {
                    Ok(Type::Any)
                }
            },
            Instruction::Call { func, args, .. } => {
                // try to infer based on lambda type
                let _arg_types:Vec<_> = args.iter().filter_map(|a| self.namespace.lookup_ssa_type(a)).cloned().collect();

                if let Some(Type::Function {  return_type, .. }) = self.namespace.lookup_ssa_type(func) {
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
    
    /// Insert Box instructions for phi incoming values that need boxing.
    ///
    /// After type inference collapses mixed Unions to BoxedLispVal, phi nodes may
    /// have type BoxedLispVal but incoming values that are Bool or Int. Since LLVM
    /// phi nodes require uniform types (can't mix i1/i32 with ptr), this pass inserts
    /// Box instructions in the source blocks to ensure all incoming values are pointers.
    fn normalize_phi_inputs(&mut self, f: &mut Function) {
        // Collect fixups: (phi_block_id, phi_instr_index, incoming_index, old_val_id, source_block_id)
        let mut fixups: Vec<(BlockId, usize, usize, SsaId, BlockId)> = Vec::new();

        for bb in &f.blocks {
            for (instr_idx, instr) in bb.instructions.iter().enumerate() {
                if let Instruction::Phi { dest, incoming } = instr {
                    // Use the INFERRED type, not dest.ty (which is still Type::Any before apply_types)
                    let phi_type = self.namespace.lookup_ssa_type(&dest.id)
                        .cloned()
                        .unwrap_or(dest.ty.clone());

                    // Only fix phi nodes whose inferred type is a pointer type
                    if phi_type.needs_boxing() {
                        continue; // dest is Int/Bool, no fixup needed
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

        // Apply fixups
        for (phi_block_id, phi_instr_idx, inc_idx, old_val_id, src_block_id) in fixups {
            // Create fresh SSA ID for the boxed value
            let boxed_id = SsaId(self.namespace.next_ssa_id);
            self.namespace.next_ssa_id += 1;
            let boxed_dest = TypedValue { id: boxed_id, ty: Type::BoxedLispVal };

            // Register the type
            self.namespace.set_ssa_type(boxed_id, Type::BoxedLispVal);

            // Insert Box instruction at end of source block (before terminator, which is separate)
            if let Some(src_block) = f.blocks.iter_mut().find(|b| b.id == src_block_id) {
                src_block.instructions.push(Instruction::Box {
                    dest: boxed_dest,
                    value: old_val_id,
                });
            }

            // Update phi incoming to reference boxed value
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
                // For Call instructions, derive dest type from the function's return type
                // This handles cases where the function's type was refined after the Call was processed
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

        if !f.is_entry_point() {
            // entry point function needs to always return LispVal, so we need to skip this pass
            for bb in &mut f.blocks {
                if let Terminator::Return { value: return_value } = &mut bb.terminator {
                    let box_instr = bb.instructions
                        .iter()
                        .enumerate()
                        .find_map(|(idx,i)| {
                            //find Box instruction return Op is using 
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
                                // update Terminator::Return to use unboxed_id instead
                                *return_value = unboxed_id;
                                // remove boxed instruction from the block
                                bb.instructions.remove(boxed_idx);
                            }
                        }
                    }    
                }
            }

        

        let mut return_type = Type::Bottom; 
        for bb in &f.blocks {
            if let Terminator::Return { value } = &bb.terminator {
                if let Some(ty) = self.namespace.lookup_ssa_type(value) {
                    return_type = return_type.join(ty); // join all return types from all blocks
                }
            }
        }
        f.return_type = return_type;
        }
    }

}


#[cfg(test)] 
mod type_inference_tests {
    use crate::{ir::ir_builder::IrLoweringContext, lexer::tokenize, parser::parse};

    use super::*;

    fn source_to_ir(source: &str) -> Result<Namespace> {
        let mut ns = Namespace::new();
        let tokens = tokenize(source)?;
        let ast = parse(&tokens[..])?;
        let ir_ctx = IrLoweringContext::new(&mut ns);
        ir_ctx.lower_program(&ast)?;
        Ok(ns)
    }

    // Helper to find a function by parameter count (to identify lambdas)
    fn find_function_with_params(ns: &Namespace, param_count: usize) -> Option<&Function> {
        ns.functions.values()
            .find(|f| f.params.len() == param_count && !f.blocks.is_empty() && !f.is_entry_point())
    }

    // ========================================================================
    // SUCCESS CASES - Where type inference works
    // ========================================================================

    #[test]
    fn test_direct_call_refines_parameters() {
        // Call site has concrete Int arguments, should refine function params
        let source = r#"
(def max (fn [a b]
  (if (> a b) a b)))
(max 2 4)"#;

        let mut ir = source_to_ir(source).expect("Failed to get IR");
        println!("\nBEFORE type inference:\n{}", ir);

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Type inference failed");

        println!("\nAFTER type inference:\n{}", ir);

        // Find the max function (has 2 parameters)
        let max_fn = find_function_with_params(&ir, 2).expect("Couldn't find max function");

        // Should refine both parameters to Int from call site (max 2 4)
        assert_eq!(max_fn.params[0].ty, Type::Int,
            "First parameter should be refined to Int from call site");
        assert_eq!(max_fn.params[1].ty, Type::Int,
            "Second parameter should be refined to Int from call site");

        // Return type should be Int (from if expression joining both Int branches)
        assert_eq!(max_fn.return_type, Type::Int,
            "Return type should be Int");
    }

    #[test]
    fn test_arithmetic_operations_infer_int() {
        let source = r#"
(def formula (fn [a b]
  (if (> a b)
      (+ a (* b 10))
      (* a b))))
(formula 6 24)"#;

        let mut ir = source_to_ir(source).expect("Failed to get IR");
        println!("\nBEFORE:\n{}", ir);

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Type inference failed");

        println!("\nAFTER:\n{}", ir);

        let formula_fn = find_function_with_params(&ir, 2).expect("Couldn't find formula function");

        // Parameters refined from call site
        assert_eq!(formula_fn.params[0].ty, Type::Int);
        assert_eq!(formula_fn.params[1].ty, Type::Int);

        // Return type is Int (both branches return Int)
        assert_eq!(formula_fn.return_type, Type::Int);
    }

    #[test]
    fn test_comparison_returns_bool() {
        let source = r#"
(def is_greater (fn [x y]
  (> x y)))
(is_greater 5 3)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Inference failed");

        let func = find_function_with_params(&ir, 2).expect("Couldn't find function");

        // Parameters should be Int (from call site)
        assert_eq!(func.params[0].ty, Type::Int);
        assert_eq!(func.params[1].ty, Type::Int);

        // Return type should be Bool (comparison operator)
        assert_eq!(func.return_type, Type::Bool,
            "Comparison operators should return Bool");
    }

    #[test]
    fn test_constant_folding_and_types() {
        let source = r#"
(def compute (fn []
  (+ (* 2 3) 4)))"#;

        let mut ir = source_to_ir(source).expect("Failed");

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Inference failed");

        let func = find_function_with_params(&ir, 0).expect("Couldn't find function");

        // Return type should be Int (all arithmetic with Int constants)
        assert_eq!(func.return_type, Type::Int,
            "Arithmetic with Int constants should return Int");
    }

    #[test]
    fn test_if_expression_joins_branch_types() {
        let source = r#"
(def conditional (fn [flag]
  (if flag
      42
      99)))"#;

        let mut ir = source_to_ir(source).expect("Failed");

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Inference failed");

        let func = find_function_with_params(&ir, 1).expect("Couldn't find function");

        // Return type should be Int (both branches are Int)
        assert_eq!(func.return_type, Type::Int,
            "If with Int branches should return Int");
    }

    #[test]
    fn test_nested_calls_propagate_types() {
        let source = r#"
(def add (fn [a b] (+ a b)))
(def double (fn [x] (add x x)))
(double 5)"#;

        let mut ir = source_to_ir(source).expect("Failed");
        println!("\nBEFORE:\n{}", ir);

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Inference failed");

        println!("\nAFTER:\n{}", ir);

        // Find both functions
        let double_fn = ir.functions.values()
            .find(|f| f.params.len() == 1 && !f.blocks.is_empty())
            .expect("Couldn't find double function");

        let add_fn = ir.functions.values()
            .find(|f| f.params.len() == 2 && !f.blocks.is_empty())
            .expect("Couldn't find add function");

        // double parameter should be Int from call site (double 5)
        assert_eq!(double_fn.params[0].ty, Type::Int);
        assert_eq!(double_fn.return_type, Type::Int);

        // add parameters should be Int (called with x, x where x is Int)
        assert_eq!(add_fn.params[0].ty, Type::Int);
        assert_eq!(add_fn.params[1].ty, Type::Int);
        assert_eq!(add_fn.return_type, Type::Int);
    }

    // ========================================================================
    // FAILURE CASES - Documenting current limitations
    // ========================================================================

    #[test]
    fn test_no_backward_inference_from_operators() {
        // Without a call site, parameters stay Any, but return type is inferred
        // from the operator's result type (+ always returns Int)
        let source = r#"
(def add (fn [a b] (+ a b)))"#;

        let mut ir = source_to_ir(source).expect("Failed");

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Inference failed");

        let add_fn = find_function_with_params(&ir, 2).expect("Couldn't find function");

        // Parameters remain Any without call site to refine them
        assert_eq!(add_fn.params[0].ty, Type::Any,
            "Parameters stay Any without call site");
        assert_eq!(add_fn.params[1].ty, Type::Any,
            "Parameters stay Any without call site");

        // Return type IS inferred from operator - Add always returns Int
        assert_eq!(add_fn.return_type, Type::Int,
            "Return type inferred from + operator");
    }

    #[test]
    fn test_higher_order_functions_stay_generic() {
        // Higher-order functions without concrete instantiation
        let source = r#"
(def apply (fn [f x] (f x)))"#;

        let mut ir = source_to_ir(source).expect("Failed");

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Inference failed");

        let apply_fn = find_function_with_params(&ir, 2).expect("Couldn't find function");

        // Parameters stay Any without usage
        assert_eq!(apply_fn.params[0].ty, Type::Any,
            "Function parameter type unknown without usage");
        assert_eq!(apply_fn.params[1].ty, Type::Any,
            "Argument type unknown without usage");

        // Return type is BoxedLispVal because we box the result of calling
        // an unknown function (conservative boxing for Any return)
        assert_eq!(apply_fn.return_type, Type::BoxedLispVal,
            "Return type is BoxedLispVal due to conservative boxing");
    }

    #[ignore = "Current limitation, functions don't generalise properly"]
    #[test]
    fn test_polymorphic_usage_generalizes() {
        // LIMITATION: Function used with different types gets generalized
        let source = r#"
(def identity (fn [x] x))
(identity 5)
(identity "hello")"#;

        let mut ir = source_to_ir(source).expect("Failed");

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Inference failed");

        let identity_fn = find_function_with_params(&ir, 1).expect("Couldn't find function");

        // With join-based refinement, Int.join(String) = Union or Any
        // Current implementation should use join, so type gets generalized
        // NOTE: This depends on implementation - it might end up as Union(Int, String)
        let param_type = &identity_fn.params[0].ty;

        // Either Any or a Union - not a concrete type
        let is_general = matches!(param_type, Type::Any) ||
                         matches!(param_type, Type::Union(_));

        assert!(is_general,
            "LIMITATION: Polymorphic usage generalizes type (got {:?})", param_type);
    }

    #[test]
    fn test_indirect_call_without_closure_tracking() {
        // LIMITATION: Indirect calls through closure values
        let source = r#"
(def make_adder (fn [n]
  (fn [x] (+ x n))))
(def add5 (make_adder 5))
(add5 10)"#;

        let mut ir = source_to_ir(source).expect("Failed");
        println!("\nBEFORE:\n{}", ir);

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Inference failed");

        println!("\nAFTER:\n{}", ir);

        // Find the inner closure (1 parameter: x)
        let inner_fn = ir.functions.values()
            .filter(|f| f.params.len() == 1 && !f.blocks.is_empty())
            .find(|f| {
                // Distinguish from other 1-param functions by checking for PrimOp Add
                f.blocks.iter().any(|bb|
                    bb.instructions.iter().any(|i|
                        matches!(i, Instruction::PrimOp { op: super::super::ir_types::Operator::Add, .. })
                    )
                )
            })
            .expect("Couldn't find inner closure");

        // EXPECTED LIMITATION: Without closure-to-function tracking,
        // the indirect call (add5 10) may not propagate types back
        // The parameter might stay Any or get refined depending on implementation
        println!("Inner closure param type: {:?}", inner_fn.params[0].ty);

        // This is a known limitation - document it
        // Depending on your implementation, this might be Any or Int
        let is_inferred = inner_fn.params[0].ty == Type::Int;
        if !is_inferred {
            println!("LIMITATION: Indirect call through closure didn't refine parameter");
        }
    }

    #[test]
    fn test_recursive_function_inference() {
        // SUCCESS CASE: Recursion with concrete call site
        let source = r#"
(def factorial (fn [n]
  (if (<= n 1)
      1
      (* n (factorial (- n 1))))))
(factorial 5)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Inference failed");

        let fact_fn = find_function_with_params(&ir, 1).expect("Couldn't find factorial");

        // Should infer Int from call site and usage
        assert_eq!(fact_fn.params[0].ty, Type::Int,
            "Recursive function parameter should be Int from call site");
        assert_eq!(fact_fn.return_type, Type::Int,
            "Factorial return type should be Int");
    }

}