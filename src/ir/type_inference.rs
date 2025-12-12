use std::collections::{HashMap, HashSet, VecDeque};
use anyhow::{anyhow, bail, Result};
use crate::ir::instructions::{BasicBlock, GlobalBinding, SsaInfo};
use super::{instructions::{Function, Instruction, Namespace, Terminator}, ir_types::{BlockId, FunctionId, SsaId, SymbolId, Type, TypedValue}};


pub struct TypeInference<'n> {
    // worklist of Blocks to process
    worklist: VecDeque<BlockId>,
    // Track which blocks have been visited to ensure all reachable blocks are processed
    visited: HashSet<BlockId>,
    dirty_functions: HashSet<FunctionId>,
    namespace: &'n mut Namespace,
    iterations_done: usize
}

const MAX_ITERATIONS: usize = 1000;

impl<'n> TypeInference<'n> {
    pub fn new(namespace: &'n mut Namespace) -> Self {
        Self {
            worklist: VecDeque::new(),
            visited: HashSet::new(),
            namespace,
            dirty_functions: HashSet::new(),
            iterations_done: 0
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
                if let Some((sym_id, GlobalBinding{ty: Type::Function {
                            return_type:
                            current_return_type,
                            params: current_params },  name, ..}) )
                            = fn_binding {

                    // FIRST: Update function params from the global binding (refined by check_call_sites)
                    // This ensures process_function uses the refined param types
                    if let Some(f) = self.namespace.functions.get_mut(&func_id) {
                        for (i, param_ty) in current_params.iter().enumerate() {
                            if i < f.params.len() {
                                f.params[i].ty = param_ty.clone();
                            }
                        }
                    }

                    // Store old return type for comparison
                    let old_return_type = current_return_type.clone();

                    self.process_function(&func_id)?;

                    // Check if return type changed during process_function
                    if let Some(f) = self.namespace.functions.get(&func_id) {
                        if *old_return_type != f.return_type {
                            // Return type changed, update the global binding
                            let new_type = Type::Function {
                                params: current_params.clone(),
                                return_type: Box::new(f.return_type.clone())
                            };
                            new_type_to_update = Some((sym_id, name, new_type.clone()));

                            self.dirty_functions.insert(func_id);

                            // Mark all functions that LOAD this symbol as dirty
                            let old_sym_type = self.namespace.lookup_global(&sym_id).cloned();
                            if old_sym_type.as_ref() != Some(&new_type) {
                                for (other_func_id, other_f) in &self.namespace.functions {
                                    if other_f.blocks.iter().any(|bb| {
                                        bb.instructions.iter().any(|instr| {
                                            matches!(instr, Instruction::LoadGlobal { sym_id: s, .. } if s == &sym_id)
                                        })
                                    }) {
                                        self.dirty_functions.insert(*other_func_id);
                                    }
                                }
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
                                self.namespace.functions.get(func).map(|fn_def| {
                                    Type::Function {
                                        params: fn_def.params.iter().map(|p| p.ty.clone()).collect(),
                                        return_type: Box::new(fn_def.return_type.clone())
                                    }
                                })
                            })
                            .unwrap_or(dest.ty.clone());

                        // Forward mapping: closure SSA ID -> function ID
                        self.namespace.add_ssa_info(dest.id, func_type, Some(*func));

                        // Reverse mapping: function ID -> set of creator function IDs
                        self.namespace.add_function_to_maker_mapping(*func, f.id);
                    }, 
                    Instruction::LoadGlobal { dest, sym_id, expected_type } => {
                        // Check if dest is a Function Type, so if this function returns a function like runtime_get_var
                        if let Some(Type::Function { .. }) = expected_type {
                            if let Some(lambda_from_global_env) = self.namespace.lookup_global_fn(*sym_id) {
                                self.namespace.add_ssa_info(dest.id, dest.ty.clone(), Some(lambda_from_global_env));
                                // Reverse mapping: function ID -> set of creator function IDs
                                self.namespace.add_function_to_maker_mapping(lambda_from_global_env, f.id);
                            }
                        }
                    },
                    _ => {}
                }
            }
        }
        self.namespace.functions.insert(*func_id, f);
        Ok(())
    }

    fn check_call_sites(&mut self, func_id: FunctionId) -> Result<()> {
        let f= self.namespace.functions.remove(&func_id).ok_or(anyhow!("process_function: FunctionId: {} not found!", func_id))?;

        for bb in &f.blocks {
            for i in &bb.instructions {
                match i {
                    Instruction::Call {  func, args, .. } => {
                        let ssa_info = self.namespace.lookup_ssa_info(func).cloned();

                        if let Some(SsaInfo { ty, function_id: Some(f_id) }) = ssa_info {
                            let (changed, new_type) = self.refine_function_type(Some(ty.clone()), args)?;
                            if changed {
                                self.namespace.add_ssa_info(*func, new_type.clone() , Some(f_id));

                                //check if global binding type needs updating
                                if let Some((_, global_bnd))
                                    = self.namespace.lookup_global_binding_by_fn_id_mut(f_id) {
                                    if new_type != global_bnd.ty {
                                        global_bnd.ty = new_type.clone();
                                        self.dirty_functions.insert(f_id);
                                    }
                                } else {
                                    // Inline lambda (no global binding) - directly update function params
                                    if let Type::Function { params, .. } = &new_type {
                                        if let Some(fn_def) = self.namespace.functions.get_mut(&f_id) {
                                            for (i, param_ty) in params.iter().enumerate() {
                                                if i < fn_def.params.len() {
                                                    fn_def.params[i].ty = param_ty.clone();
                                                }
                                            }
                                            // Mark for reprocessing
                                            self.dirty_functions.insert(f_id);
                                        }
                                    }
                                }


                                if let Some(creators) = self.namespace.function_to_maker_function.get(&f_id) {
                                    for creator_id in creators {
                                        self.dirty_functions.insert(*creator_id);
                                    }
                                } 
                            }
                        }
                       
                    },
                    Instruction::LoadGlobal { dest, sym_id,.. } => {
                        if let Some(bnd) = self.namespace.lookup_global_binding(sym_id) {
                            self.namespace.add_ssa_info(dest.id, bnd.ty.clone(), bnd.function_id);
                        }
                    },
                    Instruction::DirectCall {  func, args, ..} => {
                        let bnd = self.namespace.lookup_global_binding_by_fn_id(*func);
                        let bnd = bnd.map(|b| (b.0.clone(), b.1.clone()));
                        let bnd_type = bnd.clone().map(|b|b.1.ty.clone());
                        if let (true, new_type) = self.refine_function_type(bnd_type, args)? {
                            if let Some((sym_id, global_bnd)) = bnd {
                                self.namespace.add_fn_def(sym_id, &global_bnd.name, &new_type, *func);
                                self.dirty_functions.insert(*func);
                            }
            

   
                            if let Some(creators) = self.namespace.function_to_maker_function.get(&func) {
                                for creator_id in creators {
                                    self.dirty_functions.insert(*creator_id);
                                }
                            }
                        }
                    },
                    _ => {}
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
    
    fn apply_types(&mut self, f: &mut Function)  {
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