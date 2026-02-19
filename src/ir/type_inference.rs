use anyhow::{anyhow, Result};
use super::abstract_interpreter::AbstractInterpreter;
use super::instructions::{Instruction, Namespace};
use super::ir_types::{FunctionId, Type};


pub struct TypeInference<'n> {
    ai: AbstractInterpreter<'n>,
}

impl<'n> TypeInference<'n> {
    pub fn new(namespace: &'n mut Namespace) -> Self {
        Self {
            ai: AbstractInterpreter::new(namespace),
        }
    }

    /// Returns true if this function should have type inference run on it.
    /// Only entry functions and clones get type inference.
    /// Originals stay generic (all Any params, BoxedLispVal intermediates, ptr ABI).
    fn should_infer(&self, func_id: &FunctionId) -> bool {
        let is_entry = self.ai.namespace.functions.get(func_id)
            .map(|f| f.is_entry_point()).unwrap_or(false);
        let is_clone = self.ai.namespace.clone_origins.contains_key(func_id);
        is_entry || is_clone
    }

    pub fn process(&mut self) -> Result<()> {
        let func_ids: Vec<_> = self.ai.namespace.functions.keys().copied().collect();

        for func_id in &func_ids {
            self.track_closures(func_id)?;
        }

        // Register originals (no inference, just SSA types + phi normalization)
        for func_id in &func_ids {
            if !self.should_infer(func_id) {
                self.register_and_normalize(func_id);
            }
        }

        // Analyze entry function (recursively analyzes all reachable callees)
        if let Some(entry_fn_id) = self.ai.namespace.entry_fn_id {
            let entry = self.ai.namespace.functions.get(&entry_fn_id).unwrap();
            let param_types: Vec<Type> = entry.params.iter().map(|p| p.ty.clone()).collect();
            let param_fn_ids: Vec<Option<FunctionId>> = vec![None; param_types.len()];
            self.ai.analyze_function(entry_fn_id, &param_types, &param_fn_ids)?;
        }

        Ok(())
    }

    fn track_closures(&mut self, func_id: &FunctionId) -> Result<()> {
        let f = self.ai.namespace.functions.get(func_id)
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
            let func_type = self.ai.namespace.lookup_global_fn_id(func)
                .map(|b| b.ty.clone())
                .or_else(|| {
                    self.ai.namespace.functions.get(&func).map(|fn_def| fn_def.get_type())
                })
                .unwrap_or(dest_ty);

            self.ai.namespace.add_ssa_info(dest_id, func_type, Some(func));
            self.ai.namespace.add_lambda_creator(func, creator_id);
        }
        Ok(())
    }

    /// Register all SSA types from a function's instruction dest types and
    /// normalize phi inputs. Used for originals that skip full type inference
    /// but still need consistent SSA types for codegen.
    fn register_and_normalize(&mut self, func_id: &FunctionId) {
        let f = match self.ai.namespace.functions.get(func_id) {
            Some(f) => f,
            None => return,
        };
        let types: Vec<_> = f.params.iter()
            .map(|p| (p.id, p.ty.clone()))
            .chain(f.blocks.iter()
                .flat_map(|bb| bb.instructions.iter())
                .filter_map(|i| i.dest().map(|d| (d.id, d.ty.clone()))))
            .collect();
        for (id, ty) in types {
            self.ai.namespace.set_ssa_type(id, ty);
        }

        let mut f = self.ai.namespace.functions.get(func_id).unwrap().clone();
        self.ai.normalize_phi_inputs(&mut f);
        self.ai.namespace.functions.insert(*func_id, f);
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

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Type inference failed");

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

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Type inference failed");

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

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Inference failed");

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

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Inference failed");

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

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Inference failed");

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

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Inference failed");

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
    fn test_no_backward_inference_from_operators() {
        let source = r#"
(def add (fn [a b] (+ a b)))"#;

        let mut ir = source_to_ir(source).expect("Failed");

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Inference failed");

        let add_fn = find_function_with_params(&ir, 2).expect("Couldn't find function");

        assert_eq!(add_fn.params[0].ty, Type::Any,
            "Parameters stay Any without call site");
        assert_eq!(add_fn.params[1].ty, Type::Any,
            "Parameters stay Any without call site");

        assert_eq!(add_fn.return_type, Type::BoxedLispVal,
            "Originals return BoxedLispVal for ptr ABI");
    }

    #[test]
    fn test_higher_order_functions_stay_generic() {
        let source = r#"
(def apply (fn [f x] (f x)))"#;

        let mut ir = source_to_ir(source).expect("Failed");

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Inference failed");

        let apply_fn = find_function_with_params(&ir, 2).expect("Couldn't find function");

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

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Inference failed");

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

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Inference failed");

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

        let mut type_inference = TypeInference::new(&mut ir);
        type_inference.process().expect("Inference failed");

        let fact_clone = find_specialized_function(&ir, 1, &[Type::Int])
            .expect("Couldn't find specialized factorial clone");

        assert_eq!(fact_clone.params[0].ty, Type::Int,
            "Specialized clone parameter should be Int from call site");
        assert_eq!(fact_clone.return_type, Type::Int,
            "Specialized clone return type should be Int");
    }

}
