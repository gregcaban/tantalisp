use anyhow::{anyhow, Result};
use super::abstract_interpreter::AbstractInterpreter;
use super::constraint_solver::ConstraintSolver;
use super::instructions::{Instruction, Namespace};
use super::ir_types::{FunctionId, Type};
use super::type_applicator::TypeApplicator;

/// Three-pass type inference orchestrator.
///
/// Pass 1: Forward analysis — recursive from entry function (via AbstractInterpreter)
/// Pass 2: Backward constraint solving — refine uncalled functions from operator usage
/// Pass 3: Apply types to IR — rewrite calls, insert Box/Unbox, remove redundant boxes
pub fn infer_namespace(namespace: &mut Namespace) -> Result<()> {
    // Pre-pass: track MakeClosure instructions for function identity propagation
    track_closures(namespace)?;

    // Passes 1+2: Forward + backward analysis
    let spec_cache = {
        let mut ai = AbstractInterpreter::new(namespace);

        // Pass 1: Forward analysis (recursive from entry function)
        if let Some(entry_fn_id) = ai.namespace.entry_fn_id {
            let entry = ai.namespace.functions.get(&entry_fn_id).unwrap();
            let param_types: Vec<Type> = entry.params.iter().map(|p| p.ty.clone()).collect();
            let param_fn_ids: Vec<Option<FunctionId>> = vec![None; param_types.len()];
            ai.analyze_function(entry_fn_id, &param_types, &param_fn_ids)?;
        }

        // Pass 2: Backward constraint solving
        backward_refine(&mut ai)?;

        // Pass 2.5: Create all-Any dispatch clones for functions in MakeClosure.
        // Registered directly in function table for indirect calls.
        // Must run after backward_refine to avoid blocking backward inference.
        create_dispatch_clones(&mut ai)?;

        ai.take_spec_cache()
    }; // ai drops here, releasing &mut namespace

    // Pass 3: Apply types to IR
    TypeApplicator::apply_all(namespace, &spec_cache);

    Ok(())
}

/// Create all-Any dispatch clones for every function that appears in a MakeClosure.
/// These clones have proper Unbox/Box from apply_types and are registered directly
/// in the runtime function table for indirect calls (no trampoline stub needed).
/// Runs after backward_refine to avoid polluting spec_cache before backward inference.
fn create_dispatch_clones(ai: &mut AbstractInterpreter) -> Result<()> {
    // Collect all MakeClosure targets (originals only, skip clones)
    let closure_targets: Vec<FunctionId> = ai.namespace.functions.values()
        .flat_map(|f| f.blocks.iter().flat_map(|bb| bb.instructions.iter()))
        .filter_map(|instr| {
            if let Instruction::MakeClosure { func, .. } = instr {
                // Only originals (not clones)
                if !ai.namespace.clone_origins.contains_key(func) {
                    Some(*func)
                } else {
                    None
                }
            } else {
                None
            }
        })
        .collect();

    for func_id in closure_targets {
        if let Some(f) = ai.namespace.functions.get(&func_id) {
            let any_params: Vec<Type> = f.params.iter().map(|_| Type::Any).collect();
            let no_fn_ids: Vec<Option<FunctionId>> = f.params.iter().map(|_| None).collect();
            let _ = ai.analyze_function(func_id, &any_params, &no_fn_ids);

            // Mark the clone as a dispatch clone so codegen gives it env param
            let cache_key = (func_id, any_params, no_fn_ids);
            if let Some(&clone_id) = ai.namespace.specialization_cache.get(&cache_key) {
                if let Some(clone_f) = ai.namespace.functions.get_mut(&clone_id) {
                    clone_f.is_dispatch_clone = true;
                }
            }
        }
    }
    Ok(())
}

fn track_closures(namespace: &mut Namespace) -> Result<()> {
    let func_ids: Vec<_> = namespace.functions.keys().copied().collect();

    for func_id in &func_ids {
        let f = namespace.functions.get(func_id)
            .ok_or(anyhow!("track_closures: FunctionId: {} not found!", func_id))?;

        let closures: Vec<_> = f.blocks.iter()
            .flat_map(|bb| bb.instructions.iter())
            .filter_map(|instr| {
                if let Instruction::MakeClosure { dest, func, .. } = instr {
                    Some((dest.id, dest.ty.clone(), *func))
                } else {
                    None
                }
            })
            .collect();
        let creator_id = f.id;

        for (dest_id, dest_ty, func) in closures {
            let func_type = namespace.lookup_global_fn_id(func)
                .map(|b| b.ty.clone())
                .or_else(|| {
                    namespace.functions.get(&func).map(|fn_def| fn_def.get_type())
                })
                .unwrap_or(dest_ty);

            namespace.add_ssa_info(dest_id, func_type, Some(func));
            namespace.add_lambda_creator(func, creator_id);
        }
    }
    Ok(())
}

/// Use operator constraints to backward-infer parameter types for uncalled
/// original functions. If `(+ a b)` appears in a function body, we know
/// `a` and `b` must be `Int` — even without a call site.
fn backward_refine(ai: &mut AbstractInterpreter) -> Result<()> {
    let refinements: Vec<(FunctionId, Vec<Type>)> = ai.namespace.functions
        .iter()
        .filter(|(id, _)| {
            let is_entry = ai.namespace.functions.get(id)
                .map(|f| f.is_entry_point()).unwrap_or(false);
            let is_clone = ai.namespace.clone_origins.contains_key(id);
            !(is_entry || is_clone)
        })
        .filter(|(id, _)| {
            // Skip functions that were already forward-analyzed via a call site
            !ai.namespace.specialization_cache.keys().any(|(orig, _, _)| orig == *id)
        })
        .filter_map(|(id, f)| {
            ConstraintSolver::solve_function(f).map(|params| (*id, params))
        })
        // Only specialize when ALL params are concrete — partial specializations
        // (with Any remaining) can create bad clones for HOFs with recursion
        .filter(|(_, params)| params.iter().all(|t| t.is_concrete()))
        .collect();

    for (orig_id, refined_params) in refinements {
        let param_fn_ids = vec![None; refined_params.len()];
        ai.analyze_function(orig_id, &refined_params, &param_fn_ids)?;
    }

    Ok(())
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
    fn find_function_with_params(ns: &Namespace, param_count: usize) -> Option<&super::super::instructions::Function> {
        ns.functions.values()
            .find(|f| f.params.len() == param_count && !f.blocks.is_empty() && !f.is_entry_point())
    }

    // Helper to find the specialized clone with given param count and specific param types
    fn find_specialized_function<'a>(ns: &'a Namespace, param_count: usize, param_types: &[Type]) -> Option<&'a super::super::instructions::Function> {
        ns.functions.values()
            .find(|f| {
                f.params.len() == param_count
                    && !f.blocks.is_empty()
                    && !f.is_entry_point()
                    && f.params.iter().zip(param_types).all(|(p, t)| p.ty == *t)
            })
    }

    // ========================================================================
    // SUCCESS CASES - Where type inference works
    // ========================================================================

    #[test]
    fn test_direct_call_refines_parameters() {
        let source = r#"
(def max (fn [a b]
  (if (> a b) a b)))
(max 2 4)"#;

        let mut ir = source_to_ir(source).expect("Failed to get IR");
        println!("\nBEFORE type inference:\n{}", ir);

        infer_namespace(&mut ir).expect("Type inference failed");

        println!("\nAFTER type inference:\n{}", ir);

        let max_clone = find_specialized_function(&ir, 2, &[Type::Int, Type::Int])
            .expect("Couldn't find specialized max clone");

        assert_eq!(max_clone.params[0].ty, Type::Int,
            "Clone first parameter should be Int from call site");
        assert_eq!(max_clone.params[1].ty, Type::Int,
            "Clone second parameter should be Int from call site");
        assert_eq!(max_clone.return_type, Type::Int,
            "Clone return type should be Int");

        let _max_orig = find_specialized_function(&ir, 2, &[Type::Any, Type::Any])
            .expect("Couldn't find original max with Any params");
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

        infer_namespace(&mut ir).expect("Type inference failed");

        println!("\nAFTER:\n{}", ir);

        let formula_clone = find_specialized_function(&ir, 2, &[Type::Int, Type::Int])
            .expect("Couldn't find specialized formula clone");

        assert_eq!(formula_clone.params[0].ty, Type::Int);
        assert_eq!(formula_clone.params[1].ty, Type::Int);
        assert_eq!(formula_clone.return_type, Type::Int);
    }

    #[test]
    fn test_comparison_returns_bool() {
        let source = r#"
(def is_greater (fn [x y]
  (> x y)))
(is_greater 5 3)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir).expect("Inference failed");

        let clone = find_specialized_function(&ir, 2, &[Type::Int, Type::Int])
            .expect("Couldn't find specialized clone");

        assert_eq!(clone.params[0].ty, Type::Int);
        assert_eq!(clone.params[1].ty, Type::Int);
        assert_eq!(clone.return_type, Type::Bool,
            "Comparison operators should return Bool");

        let original = ir.functions.values()
            .find(|f| f.params.len() == 2 && !f.is_entry_point() && !ir.clone_origins.contains_key(&f.id))
            .expect("Couldn't find original");
        assert_eq!(original.params[0].ty, Type::Any);
        assert_eq!(original.params[1].ty, Type::Any);
    }

    #[test]
    fn test_constant_folding_and_types() {
        // 0-param function: recursive analysis creates a clone and infers return type.
        // The original keeps BoxedLispVal (never type-inferred).
        let source = r#"
(def compute (fn []
  (+ (* 2 3) 4)))
(compute)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir).expect("Inference failed");

        // With recursive analysis, a clone is created even for 0-param functions
        let clone = ir.functions.values()
            .find(|f| f.params.is_empty() && !f.is_entry_point() && ir.clone_origins.contains_key(&f.id))
            .expect("Couldn't find specialized compute clone");
        assert_eq!(clone.return_type, Type::Int,
            "Clone should infer Int return from arithmetic");

        // Original keeps BoxedLispVal
        let orig = ir.functions.values()
            .find(|f| f.params.is_empty() && !f.is_entry_point() && !ir.clone_origins.contains_key(&f.id))
            .expect("Couldn't find original compute");
        assert_eq!(orig.return_type, Type::BoxedLispVal,
            "Originals return BoxedLispVal for ptr ABI");
    }

    #[test]
    fn test_if_expression_joins_branch_types() {
        let source = r#"
(def conditional (fn [flag]
  (if flag
      42
      99)))
(conditional :true)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir).expect("Inference failed");

        let clone = find_specialized_function(&ir, 1, &[Type::Bool])
            .expect("Couldn't find specialized clone");

        assert_eq!(clone.return_type, Type::Int,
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

        infer_namespace(&mut ir).expect("Inference failed");

        println!("\nAFTER:\n{}", ir);

        let double_clone = find_specialized_function(&ir, 1, &[Type::Int])
            .expect("Couldn't find specialized double clone");

        let add_clone = find_specialized_function(&ir, 2, &[Type::Int, Type::Int])
            .expect("Couldn't find specialized add clone");

        assert_eq!(double_clone.params[0].ty, Type::Int);
        assert_eq!(double_clone.return_type, Type::Int);

        assert_eq!(add_clone.params[0].ty, Type::Int);
        assert_eq!(add_clone.params[1].ty, Type::Int);
        assert_eq!(add_clone.return_type, Type::Int);

        let double_orig = ir.functions.values()
            .find(|f| f.params.len() == 1 && !f.blocks.is_empty() && !f.is_entry_point()
                && f.params[0].ty == Type::Any);
        assert!(double_orig.is_some(), "Original double should keep Any params");
    }

    // ========================================================================
    // FAILURE CASES - Documenting current limitations
    // ========================================================================

    #[test]
    fn test_backward_inference_from_operators() {
        let source = r#"
(def add (fn [a b] (+ a b)))"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir).expect("Inference failed");

        println!("\nAFTER backward inference:\n{}", ir);

        // Original still has Any params (architecture invariant: originals are immutable)
        let original = ir.functions.values()
            .find(|f| f.params.len() == 2 && !f.is_entry_point()
                && !ir.clone_origins.contains_key(&f.id))
            .expect("Couldn't find original add");

        assert_eq!(original.params[0].ty, Type::Any,
            "Original params stay Any");
        assert_eq!(original.params[1].ty, Type::Any,
            "Original params stay Any");
        assert_eq!(original.return_type, Type::BoxedLispVal,
            "Originals return BoxedLispVal for ptr ABI");

        // A specialized clone now exists with [Int, Int] params from backward inference
        let clone = find_specialized_function(&ir, 2, &[Type::Int, Type::Int])
            .expect("Backward inference should have created a clone with [Int, Int] params");

        assert_eq!(clone.return_type, Type::Int,
            "Clone return type should be Int from arithmetic");
    }

    #[test]
    fn test_higher_order_functions_stay_generic() {
        let source = r#"
(def apply (fn [f x] (f x)))"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir).expect("Inference failed");

        // Find the original (not a clone)
        let apply_fn = ir.functions.values()
            .find(|f| f.params.len() == 2 && !f.is_entry_point() && !ir.clone_origins.contains_key(&f.id))
            .expect("Couldn't find original apply function");

        assert_eq!(apply_fn.params[0].ty, Type::Any,
            "Function parameter type unknown without usage");
        assert_eq!(apply_fn.params[1].ty, Type::Any,
            "Argument type unknown without usage");

        assert_eq!(apply_fn.return_type, Type::BoxedLispVal,
            "Return type is BoxedLispVal due to conservative boxing");
    }

    #[ignore = "Current limitation, functions don't generalise properly"]
    #[test]
    fn test_polymorphic_usage_generalizes() {
        let source = r#"
(def identity (fn [x] x))
(identity 5)
(identity "hello")"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir).expect("Inference failed");

        let identity_fn = find_function_with_params(&ir, 1).expect("Couldn't find function");

        let param_type = &identity_fn.params[0].ty;

        let is_general = matches!(param_type, Type::Any) ||
                         matches!(param_type, Type::Union(_));

        assert!(is_general,
            "LIMITATION: Polymorphic usage generalizes type (got {:?})", param_type);
    }

    #[test]
    fn test_indirect_call_without_closure_tracking() {
        let source = r#"
(def make_adder (fn [n]
  (fn [x] (+ x n))))
(def add5 (make_adder 5))
(add5 10)"#;

        let mut ir = source_to_ir(source).expect("Failed");
        println!("\nBEFORE:\n{}", ir);

        infer_namespace(&mut ir).expect("Inference failed");

        println!("\nAFTER:\n{}", ir);

        let inner_fn = ir.functions.values()
            .filter(|f| f.params.len() == 1 && !f.blocks.is_empty())
            .find(|f| {
                f.blocks.iter().any(|bb|
                    bb.instructions.iter().any(|i|
                        matches!(i, Instruction::PrimOp { op: super::super::ir_types::Operator::Add, .. })
                    )
                )
            })
            .expect("Couldn't find inner closure");

        println!("Inner closure param type: {:?}", inner_fn.params[0].ty);

        let is_inferred = inner_fn.params[0].ty == Type::Int;
        if !is_inferred {
            println!("LIMITATION: Indirect call through closure didn't refine parameter");
        }
    }

    #[test]
    fn test_recursive_function_inference() {
        let source = r#"
(def factorial (fn [n]
  (if (<= n 1)
      1
      (* n (factorial (- n 1))))))
(factorial 5)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir).expect("Inference failed");

        let fact_clone = find_specialized_function(&ir, 1, &[Type::Int])
            .expect("Couldn't find specialized factorial clone");

        assert_eq!(fact_clone.params[0].ty, Type::Int,
            "Specialized clone parameter should be Int from call site");
        assert_eq!(fact_clone.return_type, Type::Int,
            "Specialized clone return type should be Int");
    }

    // ========================================================================
    // STEP 0: clone_function — SSA remapping, clone_origins tracking
    // ========================================================================

    #[test]
    fn test_clone_has_fresh_ssa_ids() {
        // Cloned function must have entirely fresh SSA IDs — no overlap with original
        let source = r#"
(def add (fn [a b] (+ a b)))
(add 1 2)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir).expect("Inference failed");

        let original = ir.functions.values()
            .find(|f| f.params.len() == 2 && !f.is_entry_point()
                && !ir.clone_origins.contains_key(&f.id))
            .expect("Couldn't find original");

        let clone = find_specialized_function(&ir, 2, &[Type::Int, Type::Int])
            .expect("Couldn't find clone");

        // Collect all SSA IDs from both
        let orig_ssas: std::collections::HashSet<_> = original.params.iter().map(|p| p.id)
            .chain(original.blocks.iter()
                .flat_map(|bb| bb.instructions.iter())
                .filter_map(|i| i.dest().map(|d| d.id)))
            .collect();

        let clone_ssas: std::collections::HashSet<_> = clone.params.iter().map(|p| p.id)
            .chain(clone.blocks.iter()
                .flat_map(|bb| bb.instructions.iter())
                .filter_map(|i| i.dest().map(|d| d.id)))
            .collect();

        let overlap: Vec<_> = orig_ssas.intersection(&clone_ssas).collect();
        assert!(overlap.is_empty(),
            "Clone SSA IDs must not overlap with original. Shared: {:?}", overlap);
    }

    #[test]
    fn test_clone_origins_tracks_original() {
        let source = r#"
(def inc (fn [x] (+ x 1)))
(inc 5)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir).expect("Inference failed");

        let original = ir.functions.values()
            .find(|f| f.params.len() == 1 && !f.is_entry_point()
                && !ir.clone_origins.contains_key(&f.id))
            .expect("Couldn't find original");

        let clone = find_specialized_function(&ir, 1, &[Type::Int])
            .expect("Couldn't find clone");

        assert_eq!(ir.clone_origins.get(&clone.id), Some(&original.id),
            "clone_origins must map clone → original");
        assert!(!ir.clone_origins.contains_key(&original.id),
            "Original should NOT be in clone_origins");
    }

    #[test]
    fn test_self_recursive_call_rewritten_to_direct_call_in_clone() {
        // In a self-recursive clone, Call(self) must become DirectCall(clone_id)
        let source = r#"
(def factorial (fn [n]
  (if (<= n 1)
      1
      (* n (factorial (- n 1))))))
(factorial 5)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir).expect("Inference failed");

        let clone = find_specialized_function(&ir, 1, &[Type::Int])
            .expect("Couldn't find factorial clone");

        // The clone should have a DirectCall to itself (not to the original)
        let has_self_direct_call = clone.blocks.iter().any(|bb|
            bb.instructions.iter().any(|i|
                matches!(i, Instruction::DirectCall { func, .. } if *func == clone.id)
            )
        );
        assert!(has_self_direct_call,
            "Self-recursive clone must have DirectCall to its own id ({})", clone.id);

        // No indirect Call instructions should remain for the self-call
        let has_indirect_self_call = clone.blocks.iter().any(|bb|
            bb.instructions.iter().any(|i| matches!(i, Instruction::Call { .. }))
        );
        assert!(!has_indirect_self_call,
            "Self-recursive Call should have been rewritten to DirectCall");
    }

    // ========================================================================
    // STEP 1: AbstractInterpreter — spec cache, recursion guard
    // ========================================================================

    #[test]
    fn test_spec_cache_deduplicates_same_call_types() {
        // Two call sites with identical arg types should produce exactly one clone
        let source = r#"
(def add (fn [a b] (+ a b)))
(add 1 2)
(add 3 4)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir).expect("Inference failed");

        let int_int_clones: Vec<_> = ir.functions.values()
            .filter(|f| f.params.len() == 2 && !f.is_entry_point()
                && ir.clone_origins.contains_key(&f.id)
                && f.params[0].ty == Type::Int && f.params[1].ty == Type::Int)
            .collect();

        assert_eq!(int_int_clones.len(), 1,
            "Two calls with same types should reuse one clone, got {}", int_int_clones.len());
    }

    #[test]
    fn test_recursion_guard_does_not_produce_bottom_return() {
        // After type inference, the recursive function's clone should have
        // a concrete return type (Int), not Bottom from the recursion guard
        let source = r#"
(def sum-to (fn [n]
  (if (<= n 0)
      0
      (+ n (sum-to (- n 1))))))
(sum-to 10)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir).expect("Inference failed");

        let clone = find_specialized_function(&ir, 1, &[Type::Int])
            .expect("Couldn't find sum-to clone");

        assert_eq!(clone.return_type, Type::Int,
            "Recursion guard Bottom must be fixed up to actual return type");
        assert_ne!(clone.return_type, Type::Bottom,
            "Return type should never be Bottom after fixup");
    }

    // ========================================================================
    // STEP 2: analyze_function — nested calls, return type propagation
    // ========================================================================

    #[test]
    fn test_multi_level_call_chain_propagates_types() {
        // A → B → C: types should propagate through the entire chain
        let source = r#"
(def square (fn [x] (* x x)))
(def double-square (fn [x] (square (+ x x))))
(def apply-ds (fn [x] (double-square x)))
(apply-ds 3)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir).expect("Inference failed");

        // All three should have Int specializations
        let square_clone = find_specialized_function(&ir, 1, &[Type::Int]);
        let ds_clone = find_specialized_function(&ir, 1, &[Type::Int]);

        assert!(square_clone.is_some(), "square should have an [Int] clone");
        assert!(ds_clone.is_some(), "double-square should have an [Int] clone");

        // All clones should return Int
        assert_eq!(square_clone.unwrap().return_type, Type::Int);
        // double-square could match square's clone, so just check at least one exists with Int return
        let all_int_1param_clones: Vec<_> = ir.functions.values()
            .filter(|f| f.params.len() == 1 && ir.clone_origins.contains_key(&f.id)
                && f.params[0].ty == Type::Int && f.return_type == Type::Int)
            .collect();
        assert!(all_int_1param_clones.len() >= 2,
            "At least square and double-square should have Int→Int clones, got {}", all_int_1param_clones.len());
    }

    #[test]
    fn test_self_recursive_return_type_fixup_after_box_removal() {
        // The recursive call's result type should match the function's actual
        // return type, NOT Bottom from the recursion guard
        let source = r#"
(def countdown (fn [n]
  (if (<= n 0)
      0
      (countdown (- n 1)))))
(countdown 5)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir).expect("Inference failed");

        let clone = find_specialized_function(&ir, 1, &[Type::Int])
            .expect("Couldn't find countdown clone");

        // Check that the DirectCall dest type matches the function's return type
        for bb in &clone.blocks {
            for instr in &bb.instructions {
                if let Instruction::DirectCall { func, dest, .. } = instr {
                    if *func == clone.id {
                        assert_eq!(dest.ty, clone.return_type,
                            "Self-recursive DirectCall dest type ({}) must match function return type ({})",
                            dest.ty, clone.return_type);
                    }
                }
            }
        }
    }

    #[test]
    fn test_no_bottom_types_anywhere_after_inference() {
        // General invariant: after type inference, no SSA type in the
        // namespace should be Bottom (codegen can't handle it)
        let source = r#"
(def fib (fn [n]
  (if (<= n 1)
      1
      (+ (fib (- n 1)) (fib (- n 2))))))
(fib 10)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir).expect("Inference failed");

        // Check all function params
        for (id, f) in &ir.functions {
            for (i, p) in f.params.iter().enumerate() {
                assert_ne!(p.ty, Type::Bottom,
                    "Function {} param {} is Bottom", id, i);
            }
        }

        // Check all instruction dest types in clones and entry
        for (id, f) in &ir.functions {
            if f.is_entry_point() || ir.clone_origins.contains_key(id) {
                for bb in &f.blocks {
                    for instr in &bb.instructions {
                        if let Some(dest) = instr.dest() {
                            assert_ne!(dest.ty, Type::Bottom,
                                "Function {} instruction %{} has Bottom dest type", id, dest.id);
                        }
                    }
                }
            }
        }
    }

    // ========================================================================
    // BACKWARD INFERENCE EDGE CASES
    // ========================================================================

    #[test]
    fn test_backward_inference_skips_hof_with_unconstrained_params() {
        // map's first param (f) is used in a Call, not a PrimOp —
        // backward inference can't constrain it, so no clone should be created
        let source = r#"
(def my-map (fn [f lst]
  (if lst
      (cons (f (car lst)) (my-map f (cdr lst)))
      '())))"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir).expect("Inference failed");

        // Backward inference should NOT create a clone (partial specialization guard).
        // However, create_dispatch_clones triggers analyze_function with all-Any params,
        // which may create additional clones from recursive self-calls (e.g. [Any, BoxedLispVal]).
        // We only check that no clone has Int/Bool/etc. refined params from backward inference.
        let backward_refined_clone = ir.functions.values()
            .find(|f| !f.is_entry_point() && ir.clone_origins.contains_key(&f.id)
                && f.params.iter().any(|p| matches!(p.ty, Type::Int | Type::Bool)));
        assert!(backward_refined_clone.is_none(),
            "HOF with unconstrained param should NOT get backward-specialized with concrete types");

        // Original stays generic
        let original = ir.functions.values()
            .find(|f| f.params.len() == 2 && !f.is_entry_point() && !ir.clone_origins.contains_key(&f.id))
            .expect("Couldn't find original function");
        assert_eq!(original.params[0].ty, Type::Any);
    }

    #[test]
    fn test_backward_inference_skips_already_forward_analyzed() {
        // add is both defined AND called — forward analysis handles it,
        // backward inference should not create a second clone
        let source = r#"
(def add (fn [a b] (+ a b)))
(add 1 2)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir).expect("Inference failed");

        // Exactly one [Int, Int] clone from forward analysis
        let clones: Vec<_> = ir.functions.values()
            .filter(|f| f.params.len() == 2 && !f.is_entry_point()
                && ir.clone_origins.contains_key(&f.id)
                && f.params[0].ty == Type::Int && f.params[1].ty == Type::Int)
            .collect();

        assert_eq!(clones.len(), 1,
            "Should have exactly 1 clone (from forward analysis), not duplicates");
    }

    #[test]
    fn test_backward_inference_no_bottom_params_in_clones() {
        // A recursive function defined without a call site.
        // Backward inference should create a clone, and no function in the
        // namespace should ever have Bottom as a parameter type.
        let source = r#"
(def sum-helper (fn [lst acc]
  (if lst
      (sum-helper (cdr lst) (+ acc (car lst)))
      acc)))"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir).expect("Inference failed");

        // No function should have Bottom params
        for (id, f) in &ir.functions {
            for (i, p) in f.params.iter().enumerate() {
                assert_ne!(p.ty, Type::Bottom,
                    "Function {} param {} has Bottom type — should never happen", id, i);
            }
        }
    }

}
