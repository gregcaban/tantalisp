use anyhow::{anyhow, Result};
use crate::ir::compilation_state::CompilationState;
use crate::ir::ir_types::SpecAbi;
use crate::ir::namespaces::Namespaces;

use super::abstract_interpreter::AbstractInterpreter;
use super::constraint_solver::ConstraintSolver;
use super::instructions::{Instruction};
use super::ir_types::{FunctionId, Type};
use super::type_applicator::TypeApplicator;

/// Three-pass type inference orchestrator.
///
/// Pass 1: Forward analysis — recursive from entry function (via AbstractInterpreter)
/// Pass 2: Backward constraint solving — refine uncalled functions from operator usage
/// Pass 3: Apply types to IR — rewrite calls, insert Box/Unbox, remove redundant boxes
///
/// `nss` is read-only: the method table (§8.3's three inference sites) lives
/// there, and the pipeline consults it but never mutates it.
pub fn infer_namespace(cs: &mut CompilationState, nss: &Namespaces) -> Result<()> {
    // Pre-pass: track MakeClosure instructions for function identity propagation
    track_closures(cs)?;

    // Passes 1+2: Forward + backward analysis
    let spec_cache = {
        let mut ai = AbstractInterpreter::new(cs, nss);

        // Pass 1: Forward analysis (recursive from entry function)
        if let Some(entry_fn_id) = ai.cs.entry_fn_id {
            let entry = ai.cs.functions.get(&entry_fn_id).unwrap();
            let param_types: Vec<Type> = entry.params.iter().map(|p| p.ty.ty.clone()).collect();
            let param_fn_ids: Vec<Option<FunctionId>> = vec![None; param_types.len()];
            ai.analyze_function(entry_fn_id, &param_types, &param_fn_ids, SpecAbi::Canonical)?;
        }

        // Pass 2: Backward constraint solving
        backward_refine(&mut ai)?;

        // Note: all-Any clones for closure targets are no longer pre-compiled here.
        // They are compiled on demand by runtime_specialize_and_call during JIT execution.

        ai.take_spec_cache()
    }; // ai drops here, releasing &mut namespace

    // Pass 3: Apply types to IR
    TypeApplicator::apply_all(cs, nss, &spec_cache)?;

    Ok(())
}

fn track_closures(cs: &mut CompilationState) -> Result<()> {
    let func_ids: Vec<_> = cs.functions.keys().copied().collect();

    for func_id in &func_ids {
        let f = cs.functions.get(func_id)
            .ok_or(anyhow!("track_closures: FunctionId: {} not found!", func_id))?;

        let closures: Vec<_> = f.blocks.iter()
            .flat_map(|bb| bb.instructions.iter())
            .filter_map(|instr| {
                if let Instruction::MakeClosure { dest, func, .. } = instr {
                    Some((dest.id, dest.ty().clone(), *func))
                } else {
                    None
                }
            })
            .collect();
        let creator_id = f.id;

        for (dest_id, dest_ty, func) in closures {
            let func_type = cs.lookup_global_fn_id(func)
                .map(|b| b.ty.clone())
                .or_else(|| {
                    cs.functions.get(&func).map(|fn_def| fn_def.get_type())
                })
                .unwrap_or(dest_ty);

            cs.add_ssa_info(dest_id, func_type, Some(func));
            cs.add_lambda_creator(func, creator_id);
            cs.closure_targets.insert(func);
        }
    }
    Ok(())
}

/// Is this backward-inferred param type enough to analyze a clone against?
/// Concrete types are; so is a protocol bound, which determines the body's
/// method calls without determining a representation (§9.4).
fn is_determined_param(t: &Type) -> bool {
    t.is_concrete() || matches!(t, Type::Protocol(..))
}

/// Use operator constraints to backward-infer parameter types for uncalled
/// original functions. If `(+ a b)` appears in a function body, we know
/// `a` and `b` must be `Int` — even without a call site.
fn backward_refine(ai: &mut AbstractInterpreter) -> Result<()> {
    let refinements: Vec<(FunctionId, Vec<Type>)> = ai.cs.functions
        .iter()
        .filter(|(id, _)| {
            let is_entry = ai.cs.functions.get(id)
                .map(|f| f.is_entry_point()).unwrap_or(false);
            let is_clone = ai.cs.clone_origins.contains_key(id);
            !(is_entry || is_clone)
        })
        .filter(|(id, _)| {
            // Skip functions that were already forward-analyzed via a call site
            !ai.cs.has_specialization_of(**id)
        })
        .filter_map(|(id, f)| {
            let declared: Vec<Type> = f.params.iter().map(|p| p.ty().clone()).collect();
            ConstraintSolver::solve_function(f, ai.nss, ai.cs)
                // A protocol-bounded signature needs no NARROWING to be worth
                // analyzing — the bound is already on the param, so the solver
                // reports "nothing changed", and yet the body can now be typed
                // against the protocol's declared method sigs (§9.4 consumer
                // 3). Without this arm the rule below would have no site to
                // fire at: every other clone is keyed on concrete types, where
                // dispatch resolves statically instead.
                .or_else(|| declared.iter()
                    .any(|t| matches!(t, Type::Protocol(..)))
                    .then_some(declared))
                .map(|params| (*id, params))
        })
        // Only specialize when every param is fully determined — partial
        // specializations (with Any remaining) can create bad clones for HOFs
        // with recursion. A PROTOCOL bound counts as determined even though it
        // is not concrete (§9.4 consumer 3): it names exactly the methods the
        // body may call, which is what the analysis needs, and the resulting
        // clone is the GENERIC version — Julia's model, where bounds serve the
        // generic version and monomorphization serves the hot one. The key
        // sanitizes the bound to `Any`, so this clone is also the one an
        // abstract-argument call site reuses.
        .filter(|(_, params)| params.iter().all(is_determined_param))
        .collect();

    for (orig_id, refined_params) in refinements {
        let param_fn_ids = vec![None; refined_params.len()];
        ai.analyze_function(orig_id, &refined_params, &param_fn_ids, SpecAbi::Canonical)?;
    }

    Ok(())
}



#[cfg(test)]
mod type_inference_tests {
    use crate::{ir::{namespaces::Namespaces, ir_builder::IrLoweringContext,
        ir_types::{Rep, TypeRep}}, lexer::tokenize, parser::parse};

    use super::*;

    /// Every instruction dest `(Type, Rep)` produced by lowering + inferring
    /// `source`. Element production is a property of what the passes PRODUCE,
    /// so these assertions look for a shape rather than naming an SSA id —
    /// which keeps them stable when unrelated lowering changes renumber things.
    fn inferred_dests(source: &str) -> Vec<TypeRep> {
        let mut ir = source_to_ir(source).expect("lowering failed");
        infer_namespace(&mut ir, &Namespaces::new_default()).expect("inference failed");

        ir.functions.values()
            .flat_map(|f| f.blocks.iter())
            .flat_map(|bb| bb.instructions.iter())
            .filter_map(|i| i.dest().map(|d| d.ty.clone()))
            .collect()
    }

    /// `source` produces a value of exactly this type somewhere.
    fn assert_produces(source: &str, expected: Type) {
        let produced = inferred_dests(source);
        assert!(produced.iter().any(|tr| tr.ty == expected),
            "`{source}` should produce {expected}, got {:?}",
            produced.iter().map(|tr| tr.ty.to_string()).collect::<Vec<_>>());
    }

    /// Same, but pins the representation too — `First` on a typed collection is
    /// the case where type and rep deliberately disagree (`Int^boxed`).
    fn assert_produces_rep(source: &str, expected: Type, rep: Rep) {
        let produced = inferred_dests(source);
        assert!(produced.iter().any(|tr| tr.ty == expected && tr.rep == rep),
            "`{source}` should produce {expected} as {rep:?}, got {:?}",
            produced.iter().map(|tr| format!("{}/{:?}", tr.ty, tr.rep)).collect::<Vec<_>>());
    }

    fn source_to_ir(source: &str) -> Result<CompilationState> {
        let mut cs = CompilationState::new();
        let tokens = tokenize(source)?;

        let mut ns = Namespaces::new_default();
        let ast = parse(&tokens[..], &ns)?;
        let ir_ctx = IrLoweringContext::new(&mut cs, &mut ns);
        ir_ctx.lower_program(&ast)?;
        Ok(cs)
    }

    // Helper to find a function by parameter count (to identify lambdas)
    fn find_function_with_params(ns: &CompilationState, param_count: usize) -> Option<&super::super::instructions::Function> {
        ns.functions.values()
            .find(|f| f.params.len() == param_count && !f.blocks.is_empty() && !f.is_entry_point())
    }

    // Helper to find the specialized clone with given param count and specific param types
    fn find_specialized_function<'a>(ns: &'a CompilationState, param_count: usize, param_types: &[Type]) -> Option<&'a super::super::instructions::Function> {
        ns.functions.values()
            .find(|f| {
                f.params.len() == param_count
                    && !f.blocks.is_empty()
                    && !f.is_entry_point()
                    && f.params.iter().zip(param_types).all(|(p, t)| p.ty() == t)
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

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Type inference failed");

        println!("\nAFTER type inference:\n{}", ir);

        let max_clone = find_specialized_function(&ir, 2, &[Type::Int, Type::Int])
            .expect("Couldn't find specialized max clone");

        assert_eq!(max_clone.params[0].ty(), &Type::Int,
            "Clone first parameter should be Int from call site");
        assert_eq!(max_clone.params[1].ty(), &Type::Int,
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

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Type inference failed");

        println!("\nAFTER:\n{}", ir);

        let formula_clone = find_specialized_function(&ir, 2, &[Type::Int, Type::Int])
            .expect("Couldn't find specialized formula clone");

        assert_eq!(formula_clone.params[0].ty(), &Type::Int);
        assert_eq!(formula_clone.params[1].ty(), &Type::Int);
        assert_eq!(formula_clone.return_type, Type::Int);
    }

    #[test]
    fn test_comparison_returns_bool() {
        let source = r#"
(def is_greater (fn [x y]
  (> x y)))
(is_greater 5 3)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

        let clone = find_specialized_function(&ir, 2, &[Type::Int, Type::Int])
            .expect("Couldn't find specialized clone");

        assert_eq!(clone.params[0].ty(), &Type::Int);
        assert_eq!(clone.params[1].ty(), &Type::Int);
        assert_eq!(clone.return_type, Type::Bool,
            "Comparison operators should return Bool");

        let original = ir.functions.values()
            .find(|f| f.params.len() == 2 && !f.is_entry_point() && !ir.clone_origins.contains_key(&f.id))
            .expect("Couldn't find original");
        assert_eq!(original.params[0].ty(), &Type::Any);
        assert_eq!(original.params[1].ty(), &Type::Any);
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

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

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
        assert_eq!(orig.return_type, Type::Any,
            "Originals return BoxedLispVal for ptr ABI");
    }

    #[test]
    fn test_if_expression_joins_branch_types() {
        let source = r#"
(def conditional (fn [flag]
  (if flag
      42
      99)))
(conditional true)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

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

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

        println!("\nAFTER:\n{}", ir);

        let double_clone = find_specialized_function(&ir, 1, &[Type::Int])
            .expect("Couldn't find specialized double clone");

        let add_clone = find_specialized_function(&ir, 2, &[Type::Int, Type::Int])
            .expect("Couldn't find specialized add clone");

        assert_eq!(double_clone.params[0].ty(), &Type::Int);
        assert_eq!(double_clone.return_type, Type::Int);

        assert_eq!(add_clone.params[0].ty(), &Type::Int);
        assert_eq!(add_clone.params[1].ty(), &Type::Int);
        assert_eq!(add_clone.return_type, Type::Int);

        let double_orig = ir.functions.values()
            .find(|f| f.params.len() == 1 && !f.blocks.is_empty() && !f.is_entry_point()
                && f.params[0].ty() == &Type::Any);
        assert!(double_orig.is_some(), "Original double should keep Any params");
    }

    // ========================================================================
    // FAILURE CASES - Documenting current limitations
    // ========================================================================

    #[test]
    fn test_backward_inference_from_operators() {
        // Post-numeric-tower contract (Step 4): arithmetic constrains params to
        // the abstract `Numeric` (Int | Float), not Int — `(+ a b)` genuinely
        // admits Float args. Numeric is not concrete, so backward inference must
        // NOT mint a speculative [Int, Int] clone for an uncalled def; the def
        // compiles via the generic path and specializes at the first call site.
        let source = r#"
(def add (fn [a b] (+ a b)))"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

        println!("\nAFTER backward inference:\n{}", ir);

        // Original still has Any params (architecture invariant: originals are immutable)
        let original = ir.functions.values()
            .find(|f| f.params.len() == 2 && !f.is_entry_point()
                && !ir.clone_origins.contains_key(&f.id))
            .expect("Couldn't find original add");

        assert_eq!(original.params[0].ty(), &Type::Any,
            "Original params stay Any");
        assert_eq!(original.params[1].ty(), &Type::Any,
            "Original params stay Any");
        assert_eq!(original.return_type, Type::Any,
            "Originals return BoxedLispVal for ptr ABI");

        // No speculative concrete clone: params solve to Numeric (abstract).
        assert!(find_specialized_function(&ir, 2, &[Type::Int, Type::Int]).is_none(),
            "Uncalled arithmetic def must not get a speculative [Int, Int] clone \
             (params solve to the abstract Numeric)");

        // And no Numeric may survive into any function's signature or return type.
        for f in ir.functions.values() {
            assert!(f.params.iter().all(|p| p.ty() != &Type::Numeric),
                "Numeric param leaked into {}", f.name);
            assert_ne!(f.return_type, Type::Numeric,
                "Numeric return type leaked into {}", f.name);
        }
    }

    #[test]
    fn test_higher_order_functions_stay_generic() {
        let source = r#"
(def apply (fn [f x] (f x)))"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

        // Find the original (not a clone)
        let apply_fn = ir.functions.values()
            .find(|f| f.params.len() == 2 && !f.is_entry_point() && !ir.clone_origins.contains_key(&f.id))
            .expect("Couldn't find original apply function");

        assert_eq!(apply_fn.params[0].ty(), &Type::Any,
            "Function parameter type unknown without usage");
        assert_eq!(apply_fn.params[1].ty(), &Type::Any,
            "Argument type unknown without usage");

        assert_eq!(apply_fn.return_type, Type::Any,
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

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

        let identity_fn = find_function_with_params(&ir, 1).expect("Couldn't find function");

        let param_type = identity_fn.params[0].ty();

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

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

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

        let is_inferred = inner_fn.params[0].ty() == &Type::Int;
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

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

        let fact_clone = find_specialized_function(&ir, 1, &[Type::Int])
            .expect("Couldn't find specialized factorial clone");

        assert_eq!(fact_clone.params[0].ty(), &Type::Int,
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

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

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

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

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

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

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

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

        let int_int_clones: Vec<_> = ir.functions.values()
            .filter(|f| f.params.len() == 2 && !f.is_entry_point()
                && ir.clone_origins.contains_key(&f.id)
                && f.params[0].ty() == &Type::Int && f.params[1].ty() == &Type::Int)
            .collect();

        assert_eq!(int_int_clones.len(), 1,
            "Two calls with same types should reuse one clone, got {}", int_int_clones.len());
    }

    // ========================================================================
    // Element production (M4). Everything below was verified by reading IR
    // dumps by hand while the feature was built — which is exactly why it
    // needs to be pinned: none of it survives a refactor otherwise.
    // ========================================================================

    #[test]
    fn test_literals_produce_their_element_type() {
        assert_produces("(list 1 2 3)", Type::list(Type::Int));
        assert_produces("[1 2 3]", Type::vector(Type::Int));
        assert_produces("#{1 2}", Type::set(Type::Int));
        assert_produces(r#"(list "a" "b")"#, Type::list(Type::String));
        assert_produces("[1.5 2.5]", Type::vector(Type::Float));
        // Quoted literals go down a different lowering path (MakeList, not the
        // ListNew primop) and must agree.
        assert_produces("'(1 2 3)", Type::list(Type::Int));
    }

    #[test]
    fn test_map_literal_types_keys_and_values_separately() {
        assert_produces(r#"{"a" 1}"#, Type::map(Type::String, Type::Int));
        assert_produces(r#"{"a" 1 "b" 2.5}"#,
            Type::map(Type::String, Type::Union(vec![Type::Int, Type::Float])));
    }

    #[test]
    fn test_mixed_elements_join_rather_than_erase() {
        // The join is the honest answer — a union, not `Any`. `Any` would throw
        // away everything a downstream `first` could still narrow.
        assert_produces(r#"(list 1 "s")"#,
            Type::list(Type::Union(vec![Type::Int, Type::String])));
        assert_produces(r#"[1 "s"]"#,
            Type::vector(Type::Union(vec![Type::Int, Type::String])));
    }

    #[test]
    fn test_empty_literal_has_bottom_element() {
        // Bottom is join's identity, which is what lets an empty collection
        // absorb into a typed one instead of poisoning it to `Any`.
        assert_produces("(list)", Type::list(Type::Bottom));
        assert_produces("'()", Type::list(Type::Bottom));
    }

    #[test]
    fn test_cons_head_widens_the_element() {
        assert_produces("(cons 1 (list 2 3))", Type::list(Type::Int));
        assert_produces(r#"(cons "s" (list 1))"#,
            Type::list(Type::Union(vec![Type::Int, Type::String])));
        // Consing onto the empty list is where Bottom-as-identity pays off.
        assert_produces("(cons 1 '())", Type::list(Type::Int));
    }

    #[test]
    fn test_conj_and_assoc_widen_from_the_added_value() {
        assert_produces("(conj [1 2] 3)", Type::vector(Type::Int));
        assert_produces(r#"(conj [1 2] "s")"#,
            Type::vector(Type::Union(vec![Type::Int, Type::String])));
        assert_produces(r#"(assoc {"a" 1} "b" 2)"#, Type::map(Type::String, Type::Int));
        assert_produces(r#"(assoc {"a" 1} "b" 2.5)"#,
            Type::map(Type::String, Type::Union(vec![Type::Int, Type::Float])));
    }

    #[test]
    fn test_concat_folds_every_argument_not_just_the_first_two() {
        // n-ary: a fold that stopped at arity 2 would silently drop `Bool`.
        assert_produces(r#"(concat (list 1) (list "s") (list true))"#,
            Type::list(Type::Union(vec![Type::Int, Type::Bool, Type::String])));
    }

    #[test]
    fn test_rest_preserves_the_container_and_its_element() {
        // Contract, not an optimization: it is what lets a specialized loop
        // keep its element type across iterations.
        assert_produces("(rest (list 1 2 3))", Type::list(Type::Int));
        assert_produces("(rest [1 2 3])", Type::vector(Type::Int));
    }

    #[test]
    fn test_element_read_is_the_element_type_but_boxed() {
        // The Stage 4 split in one assertion: `first` of a `List<Int>` is an
        // `Int` the runtime hands back as a `*mut LispValLayout`. Claiming
        // native here is what used to panic codegen in `get_int_operand`.
        assert_produces_rep("(first (list 1 2 3))", Type::Int, Rep::Boxed);
        assert_produces_rep("(first [1.5])", Type::Float, Rep::Boxed);
        // `count` is an Int the same way — boxed, but honestly typed.
        assert_produces_rep("(count (list 1 2 3))", Type::Int, Rep::Boxed);
        // A nested read yields the inner container, still boxed.
        assert_produces_rep("(first [[1.5 2.5]])", Type::vector(Type::Float), Rep::Boxed);
    }

    #[test]
    fn test_nesting_is_preserved_to_the_cap_and_widened_past_it() {
        // A matrix is the deepest shape real code needs, and it survives intact.
        assert_produces("[[1.5 2.5] [3.5 4.5]]", Type::vector(Type::vector(Type::Float)));
        // Deeper widens rather than minting unbounded SpecKey variety.
        assert_produces("[[[1]]]", Type::vector(Type::vector(Type::Any)));
    }

    #[test]
    fn test_recursive_builder_fixpoints_to_a_typed_element() {
        // The engine of M4. A cons-shaped recursion cannot type its element in
        // one pass: the self-call is answered `Bottom` by the recursion guard,
        // so round one only learns `List<Bottom>` from the nil branch. Round two
        // feeds that back and `ListCons(Int, List<Bottom>)` closes it to
        // `List<Int>`. Without the iteration this returns `List<Any>` and every
        // consumer downstream of `range` stays erased.
        let source = r#"
(def build (fn [i n]
  (if (>= i n)
      '()
      (cons i (build (+ i 1) n)))))
(build 0 5)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

        let clone_returns: Vec<_> = ir.functions.values()
            .filter(|f| ir.clone_origins.contains_key(&f.id))
            .map(|f| f.return_type.clone())
            .collect();

        assert!(clone_returns.contains(&Type::list(Type::Int)),
            "recursive builder should fixpoint to List<Int>, got {clone_returns:?}");
    }

    #[test]
    fn test_mutually_recursive_builder_fixpoints_to_a_typed_element() {
        // Stage 7. Same cons-shaped recursion as above, but the cycle runs
        // through a second function. The inner `a` is answered `Bottom` by the
        // recursion guard, `b` completes on that provisional answer — and the
        // iteration re-seeds only `a`, so unless `b`'s cache entry is evicted
        // per round it keeps its first-round `List<Bottom>` and the cycle
        // settles one level short, silently erasing the element.
        let source = r#"
(def a (fn [n]
  (if (<= n 0)
      '()
      (cons n (b (- n 1))))))
(def b (fn [n] (a n)))
(a 5)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

        let clone_returns: Vec<_> = ir.functions.values()
            .filter(|f| ir.clone_origins.contains_key(&f.id))
            .map(|f| f.return_type.clone())
            .collect();

        assert!(clone_returns.contains(&Type::list(Type::Int)),
            "mutually recursive builder should fixpoint to List<Int>, got {clone_returns:?}");
    }

    #[test]
    fn test_mutual_recursion_cycle_is_rewritten_to_direct_calls() {
        // The other half of Stage 7. Eviction drops a provisional entry from the
        // spec cache wholesale, and `rewrite_calls` reads that same cache to turn
        // `Call` into `DirectCall`. So a cycle member that is evicted in the final
        // round and never re-derived loses its rewrite silently: the types stay
        // right, the call just degrades to an indirect one. Nothing else in the
        // suite notices that.
        let source = r#"
(def a (fn [n]
  (if (<= n 0)
      '()
      (cons n (b (- n 1))))))
(def b (fn [n] (a n)))
(a 5)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

        let clone_ids: Vec<_> = ir.functions.values()
            .filter(|f| ir.clone_origins.contains_key(&f.id))
            .map(|f| f.id)
            .collect();
        assert!(clone_ids.len() >= 2,
            "each cycle member should get a clone, got {clone_ids:?}");

        for id in &clone_ids {
            let f = &ir.functions[id];

            let kept_indirect = f.blocks.iter()
                .flat_map(|bb| &bb.instructions)
                .any(|i| matches!(i, Instruction::Call { .. }));
            assert!(!kept_indirect,
                "clone {id} kept an indirect Call — its callee's spec-cache entry \
                 was evicted and never re-derived");

            // Every DirectCall that leaves this clone must land on another clone,
            // never on an unspecialized original.
            let outgoing: Vec<_> = f.blocks.iter()
                .flat_map(|bb| &bb.instructions)
                .filter_map(|i| match i {
                    Instruction::DirectCall { func, .. } => Some(*func),
                    _ => None,
                })
                .filter(|t| t != id)
                .collect();
            assert!(!outgoing.is_empty(),
                "clone {id} lost its cross-call to the other cycle member");
            assert!(outgoing.iter().all(|t| ir.clone_origins.contains_key(t)),
                "clone {id} calls unspecialized originals: {outgoing:?}");
        }
    }

    #[test]
    fn test_recursion_fixpoint_terminates_on_unbounded_nesting() {
        // The chain ascends, but parametric nesting makes the lattice's height
        // unbounded until the depth cap lands: each round wraps another List
        // around the last. MAX_FIXPOINT_ROUNDS must stop it and degrade to a
        // sound answer instead of looping or blowing the stack.
        let source = r#"
(def nest (fn [n]
  (if (<= n 0)
      '()
      (cons (nest (- n 1)) '()))))
(nest 3)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference should terminate, not diverge");

        // And it degrades to an erased element rather than shipping whatever
        // depth the last round happened to reach.
        let deepest = ir.functions.values()
            .filter(|f| ir.clone_origins.contains_key(&f.id))
            .map(|f| nesting_depth(&f.return_type))
            .max().unwrap_or(0);

        assert!(deepest <= 2,
            "unsettled recursion must not ship a deeply nested type, got depth {deepest}");
    }

    /// How many parametric wrappers deep a type goes: `List<List<Int>>` is 2.
    fn nesting_depth(ty: &Type) -> usize {
        match ty.elem() {
            Some(inner) => 1 + nesting_depth(inner),
            None => 0,
        }
    }

    #[test]
    fn test_empty_collection_arg_never_keys_a_bottom_element_clone() {
        // Since M4 an empty literal is `List(Bottom)` / `Vector(Bottom)` — Bottom
        // is the element-join identity. But `List(Bottom).is_concrete()` is true,
        // so nothing else stops it from keying a clone whose param element type
        // is uninhabited; `SpecKey` sanitizes it to `List(Any)` instead. Both
        // sides of the call (analysis and rewrite_calls) key the same way.
        let source = r#"
(def len (fn [xs] (count xs)))
(len '())
(len [])"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

        let bottom_element_params: Vec<_> = ir.functions.values()
            .flat_map(|f| f.params.iter().map(move |p| (f.id, p.ty().clone())))
            .filter(|(_, ty)| matches!(ty.elem(), Some(Type::Bottom))
                || matches!(ty.map_key(), Some(Type::Bottom))
                || matches!(ty.map_value(), Some(Type::Bottom)))
            .collect();

        assert!(bottom_element_params.is_empty(),
            "no clone may be specialized on an uninhabited element, got {bottom_element_params:?}");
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

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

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

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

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
                && f.params[0].ty() == &Type::Int && f.return_type == Type::Int)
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

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

        let clone = find_specialized_function(&ir, 1, &[Type::Int])
            .expect("Couldn't find countdown clone");

        // Check that the DirectCall dest type matches the function's return type
        for bb in &clone.blocks {
            for instr in &bb.instructions {
                if let Instruction::DirectCall { func, dest, .. } = instr {
                    if *func == clone.id {
                        assert_eq!(dest.ty(), &clone.return_type,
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

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

        // Check all function params
        for (id, f) in &ir.functions {
            for (i, p) in f.params.iter().enumerate() {
                assert_ne!(p.ty(), &Type::Bottom,
                    "Function {} param {} is Bottom", id, i);
            }
        }

        // Check all instruction dest types in clones and entry
        for (id, f) in &ir.functions {
            if f.is_entry_point() || ir.clone_origins.contains_key(id) {
                for bb in &f.blocks {
                    for instr in &bb.instructions {
                        if let Some(dest) = instr.dest() {
                            assert_ne!(dest.ty(), &Type::Bottom,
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

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

        // Backward inference should NOT create a clone (partial specialization guard).
        // However, create_dispatch_clones triggers analyze_function with all-Any params,
        // which may create additional clones from recursive self-calls (e.g. [Any, BoxedLispVal]).
        // We only check that no clone has Int/Bool/etc. refined params from backward inference.
        let backward_refined_clone = ir.functions.values()
            .find(|f| !f.is_entry_point() && ir.clone_origins.contains_key(&f.id)
                && f.params.iter().any(|p| matches!(p.ty(), Type::Int | Type::Bool)));
        assert!(backward_refined_clone.is_none(),
            "HOF with unconstrained param should NOT get backward-specialized with concrete types");

        // Original stays generic
        let original = ir.functions.values()
            .find(|f| f.params.len() == 2 && !f.is_entry_point() && !ir.clone_origins.contains_key(&f.id))
            .expect("Couldn't find original function");
        assert_eq!(original.params[0].ty(), &Type::Any);
    }

    #[test]
    fn test_backward_inference_skips_already_forward_analyzed() {
        // add is both defined AND called — forward analysis handles it,
        // backward inference should not create a second clone
        let source = r#"
(def add (fn [a b] (+ a b)))
(add 1 2)"#;

        let mut ir = source_to_ir(source).expect("Failed");

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

        // Exactly one [Int, Int] clone from forward analysis
        let clones: Vec<_> = ir.functions.values()
            .filter(|f| f.params.len() == 2 && !f.is_entry_point()
                && ir.clone_origins.contains_key(&f.id)
                && f.params[0].ty() == &Type::Int && f.params[1].ty() == &Type::Int)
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

        infer_namespace(&mut ir, &Namespaces::new_default()).expect("Inference failed");

        // No function should have Bottom params
        for (id, f) in &ir.functions {
            for (i, p) in f.params.iter().enumerate() {
                assert_ne!(p.ty(), &Type::Bottom,
                    "Function {} param {} has Bottom type — should never happen", id, i);
            }
        }
    }

    // ========================================================================
    // Phase M acceptance gate (§8.5): arithmetic IR must be unchanged by the
    // method-table funnel. Structural snapshot: one native PrimOp, no global
    // load, no call, no coercion — for both the Int and the Float flavor.
    // ========================================================================

    /// Lower + infer with the SAME Namespaces instance, as `lower_to_ir` does.
    fn full_pipeline(source: &str) -> CompilationState {
        let mut cs = CompilationState::new();
        let tokens = tokenize(source).expect("tokenize failed");
        let mut ns = Namespaces::new_default();
        let ast = parse(&tokens[..], &ns).expect("parse failed");
        IrLoweringContext::new(&mut cs, &mut ns).lower_program(&ast).expect("lowering failed");
        infer_namespace(&mut cs, &ns).expect("inference failed");
        cs
    }

    fn entry_instrs(cs: &CompilationState) -> Vec<&Instruction> {
        cs.functions.values()
            .find(|f| f.is_entry_point())
            .expect("entry function must exist")
            .blocks.iter()
            .flat_map(|bb| bb.instructions.iter())
            .collect()
    }

    #[test]
    fn acceptance_homogeneous_arithmetic_is_one_native_primop() {
        for (src, want_ty) in [("(+ 1 2)", Type::Int), ("(+ 1.5 2.5)", Type::Float)] {
            let cs = full_pipeline(src);
            let instrs = entry_instrs(&cs);

            let prim_dests: Vec<_> = instrs.iter()
                .filter_map(|i| match i {
                    Instruction::PrimOp { dest, op, .. } => Some((*op, dest.ty.clone())),
                    _ => None,
                })
                .collect();
            assert_eq!(prim_dests.len(), 1, "`{src}` must emit exactly one PrimOp");
            assert_eq!(prim_dests[0].0, crate::ir::ir_types::Operator::Add);
            assert_eq!(prim_dests[0].1, TypeRep::new(want_ty.clone(), Rep::Native),
                "`{src}` result must stay a native scalar");

            assert!(!instrs.iter().any(|i| matches!(i,
                Instruction::LoadGlobal { .. } | Instruction::Call { .. } | Instruction::Coerce { .. })),
                "`{src}` must not load, call, or coerce — got {instrs:?}");
        }
    }

    // --- Phase R2: typed field access must SURVIVE inference -----------------

    fn all_instrs(cs: &CompilationState) -> Vec<&Instruction> {
        cs.functions.values()
            .flat_map(|f| f.blocks.iter())
            .flat_map(|bb| bb.instructions.iter())
            .collect()
    }

    #[test]
    fn typed_field_access_stays_a_record_get_through_apply_all() {
        // The R2 claim: `(.x p)` on a Record-typed param is a raw typed load
        // end-to-end — apply_all must not degrade it, and the declared field
        // type must survive as Int^boxed on the dest.
        let cs = full_pipeline(
            "(deftype Point [x@Int y@Int]) (def f (fn [p@Point] (.x p))) (f (Point 1 2))");
        let instrs = all_instrs(&cs);

        let gets: Vec<_> = instrs.iter().filter_map(|i| match i {
            Instruction::RecordGet { dest, .. } => Some(dest.ty.clone()),
            _ => None,
        }).collect();
        assert!(!gets.is_empty(), "the typed RecordGet must survive inference");
        assert!(gets.iter().any(|tr| tr.ty == Type::Int && tr.rep == Rep::Boxed),
            "the declared field type must survive as Int^boxed, got {gets:?}");

        assert!(!instrs.iter().any(|i| matches!(i,
            Instruction::PrimOp { op: crate::ir::ir_types::Operator::RecordGetDyn, .. })),
            "the typed path must never fall back to the dynamic accessor");
    }

    #[test]
    fn constructor_call_specializes_and_keeps_make_record() {
        // (Point 1 2) with static Int args becomes a DirectCall to a clone
        // whose body is still one MakeRecord with a Record-typed dest.
        let cs = full_pipeline("(deftype Point [x@Int y@Int]) (Point 1 2)");
        let instrs = all_instrs(&cs);

        let makes: Vec<_> = instrs.iter().filter_map(|i| match i {
            Instruction::MakeRecord { dest, .. } => Some(dest.ty.ty.clone()),
            _ => None,
        }).collect();
        assert!(makes.iter().all(|t| matches!(t, Type::Record { .. })),
            "MakeRecord dests must stay Record-typed, got {makes:?}");
        assert!(instrs.iter().any(|i| matches!(i, Instruction::DirectCall { .. })),
            "the statically-typed constructor call must monomorphize to a DirectCall");
    }

    #[test]
    fn acceptance_mixed_arithmetic_coerces_exactly_the_int_operand() {
        let cs = full_pipeline("(+ 1 2.5)");
        let instrs = entry_instrs(&cs);

        let coercions: Vec<_> = instrs.iter()
            .filter_map(|i| match i {
                Instruction::Coerce { from, to, .. } => Some((from.clone(), to.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(coercions, vec![(Type::Int, Type::Float)],
            "the Int operand alone must widen to Float");

        let prim_dest = instrs.iter()
            .find_map(|i| match i {
                Instruction::PrimOp { dest, .. } => Some(dest.ty.clone()),
                _ => None,
            })
            .expect("mixed add must stay a PrimOp");
        assert_eq!(prim_dest, TypeRep::new(Type::Float, Rep::Native));
        assert!(!instrs.iter().any(|i| matches!(i,
            Instruction::LoadGlobal { .. } | Instruction::Call { .. })));
    }
}
