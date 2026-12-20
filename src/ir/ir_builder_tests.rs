use crate::ir::compilation_state::CompilationState;
use crate::parser::SExpr;
use crate::ir::ir_builder::IrLoweringContext;
use crate::ir::instructions::{Function, Instruction, Terminator};
use crate::ir::namespaces::Namespaces;
use crate::ir::ir_types::{FunctionId, Type, Operator, Constant};
use anyhow::Result;

/// Helper to lower a single expression and get the resulting compilation state
fn lower_expr_to_namespace(expr: &SExpr) -> Result<CompilationState> {
    lower_exprs_to_namespace(&[expr.clone()])
}

/// Helper for tests that also need the interner/defs state
fn lower_exprs_full(exprs: &[SExpr]) -> Result<(CompilationState, Namespaces)> {
    let mut cs = CompilationState::new();
    let mut ns = Namespaces::new_default();
    let ctx = IrLoweringContext::new(&mut cs, &mut ns);
    ctx.lower_program(exprs)?;
    Ok((cs, ns))
}

/// Helper to lower multiple expressions and get the resulting namespace
fn lower_exprs_to_namespace(exprs: &[SExpr]) -> Result<CompilationState> {
    let mut cs = CompilationState::new();
    let mut ns = Namespaces::new_default();
    let ctx = IrLoweringContext::new(&mut cs, &mut ns);
    ctx.lower_program(exprs)?;
    Ok(cs)
}

/// Helper to find the toplevel function in a namespace
fn get_toplevel_function(ns: &CompilationState) -> Option<&Function> {
    // The toplevel function is added after runtime functions
    // Runtime functions are IDs 0 and 1, so toplevel should be ID 2
    ns.functions.get(&FunctionId(0))
}

/// Helper to count instructions of a specific type in a function
fn count_instructions<F>(func: &Function, predicate: F) -> usize
where
    F: Fn(&Instruction) -> bool
{
    func.blocks.iter()
        .flat_map(|bb| &bb.instructions)
        .filter(|inst| predicate(inst))
        .count()
}


// TODO - refactor all those hardcoded assert(Function(1) exists) 
#[cfg(test)]
mod ir_lowering_tests {
    use super::*;

    #[test]
    fn test_lower_int_constant() {
        let expr = SExpr::Int(42);
        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");

        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");
        assert!(toplevel.name.starts_with("<toplevel>_"), "entry names are session-unique, got: {}", toplevel.name);
        assert!(toplevel.params.is_empty());

        // Should have at least one const instruction
        let const_count = count_instructions(toplevel, |inst| {
            matches!(inst, Instruction::Const { value: Constant::Int(42), .. })
        });
        assert_eq!(const_count, 1, "Should have exactly one Const(42) instruction");
    }

    #[test]
    fn test_lower_bool_constants() {
        // Test true
        let expr_true = SExpr::Bool(true);
        let ns = lower_expr_to_namespace(&expr_true).expect("Failed to lower true");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        let true_count = count_instructions(toplevel, |inst| {
            matches!(inst, Instruction::Const { value: Constant::Bool(true), .. })
        });
        assert_eq!(true_count, 1);

        // Test false
        let expr_false = SExpr::Bool(false);
        let ns = lower_expr_to_namespace(&expr_false).expect("Failed to lower false");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        let false_count = count_instructions(toplevel, |inst| {
            matches!(inst, Instruction::Const { value: Constant::Bool(false), .. })
        });
        assert_eq!(false_count, 1);
    }

    #[test]
    fn test_lower_string_constant() {
        let expr = SExpr::String("hello".to_string());
        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        let string_count = count_instructions(toplevel, |inst| {
            matches!(inst,
                Instruction::Const { value: Constant::String(s), .. }
                if s == "hello"
            )
        });
        assert_eq!(string_count, 1);
    }

    #[test]
    fn test_lower_addition() {
        // (+ 40 2)
        let expr = SExpr::List(vec![
            SExpr::symbol("+"),
            SExpr::Int(40),
            SExpr::Int(2),
        ]);

        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        // Should have PrimOp Add instruction
        let add_count = count_instructions(toplevel, |inst| {
            matches!(inst, Instruction::PrimOp { op: Operator::Add, .. })
        });
        assert_eq!(add_count, 1);

        // Should have two Const Int instructions (40 and 2)
        let const_count = count_instructions(toplevel, |inst| {
            matches!(inst, Instruction::Const { value: Constant::Int(_), .. })
        });
        assert_eq!(const_count, 2);
    }

    #[test]
    fn test_lower_arithmetic_operations() {
        let ops = vec![
            ("+", Operator::Add),
            ("-", Operator::Sub),
            ("*", Operator::Mul),
            ("/", Operator::Div),
        ];

        for (op_str, expected_op) in ops {
            let expr = SExpr::List(vec![
                SExpr::symbol(op_str),
                SExpr::Int(10),
                SExpr::Int(5),
            ]);

            let ns = lower_expr_to_namespace(&expr)
                .expect(&format!("Failed to lower {}", op_str));
            let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

            let op_count = count_instructions(toplevel, |inst| {
                matches!(inst, Instruction::PrimOp { op, .. } if op == &expected_op)
            });
            assert_eq!(op_count, 1, "Should have exactly one {} operation", op_str);
        }
    }

    #[test]
    fn test_lower_comparison_operations() {
        let ops = vec![
            ("=", Operator::Eq),
            ("!=", Operator::Ne),
            ("<", Operator::Lt),
            (">", Operator::Gt),
            ("<=", Operator::Le),
            (">=", Operator::Ge),
        ];

        for (op_str, expected_op) in ops {
            let expr = SExpr::List(vec![
                SExpr::symbol(op_str),
                SExpr::Int(1),
                SExpr::Int(2),
            ]);

            let ns = lower_expr_to_namespace(&expr)
                .expect(&format!("Failed to lower {}", op_str));
            let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

            let op_count = count_instructions(toplevel, |inst| {
                matches!(inst, Instruction::PrimOp { op, .. } if op == &expected_op)
            });
            assert_eq!(op_count, 1, "Should have exactly one {} operation", op_str);
        }
    }

    #[test]
    fn test_lower_if_expression() {
        // (if (= 1 1) 42 99)
        // (if (= 1 1) 42 99)
        let expr = SExpr::list_of(&[
            SExpr::symbol("if"),
            SExpr::list_of(&[SExpr::symbol("="), SExpr::Int(1), SExpr::Int(1)]),
            SExpr::Int(42),
            SExpr::Int(99),
        ]);

        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        // Should have at least 4 blocks: entry, then, else, merge
        assert!(toplevel.blocks.len() >= 4, "Expected at least 4 basic blocks");

        // Should have a Branch terminator
        let has_branch = toplevel.blocks.iter().any(|bb| {
            matches!(bb.terminator, Terminator::Branch { .. })
        });
        assert!(has_branch, "Should have a Branch terminator");

        // Should have a Phi instruction in merge block
        let phi_count = count_instructions(toplevel, |inst| {
            matches!(inst, Instruction::Phi { .. })
        });
        assert_eq!(phi_count, 1, "Should have exactly one Phi instruction");
    }

    #[test]
    fn test_lower_def_expression() {
        // (def x 42)
        // (def x 42)
        let expr = SExpr::list_of(&[
            SExpr::symbol("def"),
            SExpr::symbol("x"),
            SExpr::Int(42),
        ]);

        let (cs, nss) = lower_exprs_full(&[expr]).expect("Failed to lower");

        // Check that symbol was interned (qualified to current ns "user")
        let x_sym_id = nss.resolve_fqs("user", "x").expect("Symbol 'user/x' should be interned");

        // Check that global_env has the entry, with the right type
        let x_type = cs.lookup_global(&x_sym_id).expect("global_env should have entry for 'x'");
        assert_eq!(x_type, &Type::Int, "Variable 'x' should have type Int");

        let toplevel = get_toplevel_function(&cs).expect("No toplevel function");

        // Should have DirectCall to runtime_set_var
        let set_var_count = count_instructions(toplevel, |inst| {
            matches!(inst,
                Instruction::StoreGlobal {  .. }
            )
        });
        assert_eq!(set_var_count, 1, "Should have one StoreGlobal call");
    }

    #[test]
    fn test_lower_global_variable_lookup() {
        // Two expressions: (def x 42) and then x
        let exprs = vec![
            SExpr::list_of(&[SExpr::symbol("def"), SExpr::symbol("x"), SExpr::Int(42)]),
            SExpr::symbol("x"),
        ];

        let ns = lower_exprs_to_namespace(&exprs).expect("Failed to lower");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        // Should have DirectCall to runtime_get_var
        let get_var_count = count_instructions(toplevel, |inst| {
            matches!(inst,
                Instruction::LoadGlobal {  .. }
            )
        });
        assert_eq!(get_var_count, 1, "Should have one runtime_get_var call");
    }

    #[test]
    fn test_lower_lambda_expression() {
        // (fn [x y] (+ x y))
        // (fn [x y] (+ x y))
        let expr = SExpr::list_of(&[
            SExpr::symbol("fn"),
            SExpr::vector_of(&[SExpr::symbol("x"), SExpr::symbol("y")]),
            SExpr::list_of(&[SExpr::symbol("+"), SExpr::symbol("x"), SExpr::symbol("y")]),
        ]);

        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");

        // Should have at least 3 functions: toplevel, lambda
        assert!(ns.functions.len() >= 2, "Should have at least 4 functions");

        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        // Should have MakeClosure instruction
        let closure_count = count_instructions(toplevel, |inst| {
            matches!(inst, Instruction::MakeClosure { .. })
        });
        assert_eq!(closure_count, 1, "Should have one MakeClosure instruction");

        // Find the lambda function (should be FunctionId(3) - after runtime funcs and toplevel)
        let lambda_func = ns.functions.get(&FunctionId(1))
            .expect("Lambda function should exist");

        // Check parameters
        assert_eq!(lambda_func.params.len(), 2, "Lambda should have 2 parameters");

        // Lambda should have PrimOp Add
        let add_count = count_instructions(lambda_func, |inst| {
            matches!(inst, Instruction::PrimOp { op: Operator::Add, .. })
        });
        assert_eq!(add_count, 1, "Lambda should have one Add operation");
    }

    #[test]
    fn test_lower_lambda_call() {
        // ((fn [x] (* x 2)) 21)
        // ((fn [x] (* x 2)) 21)
        let expr = SExpr::list_of(&[
            SExpr::list_of(&[
                SExpr::symbol("fn"),
                SExpr::vector_of(&[SExpr::symbol("x")]),
                SExpr::list_of(&[SExpr::symbol("*"), SExpr::symbol("x"), SExpr::Int(2)]),
            ]),
            SExpr::Int(21),
        ]);

        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        // Should have Call instruction (indirect call via closure)
        let call_count = count_instructions(toplevel, |inst| {
            matches!(inst, Instruction::Call { .. })
        });
        assert_eq!(call_count, 1, "Should have one Call instruction");

        // Should have MakeClosure instruction
        let closure_count = count_instructions(toplevel, |inst| {
            matches!(inst, Instruction::MakeClosure { .. })
        });
        assert_eq!(closure_count, 1, "Should have one MakeClosure instruction");
    }

    #[test]
    fn test_lower_nested_expressions() {
        // (+ (* 2 3) (- 10 4))
        let expr = SExpr::List(vec![
            SExpr::symbol("+"),
            SExpr::List(vec![
                SExpr::symbol("*"),
                SExpr::Int(2),
                SExpr::Int(3),
            ]),
            SExpr::List(vec![
                SExpr::symbol("-"),
                SExpr::Int(10),
                SExpr::Int(4),
            ]),
        ]);

        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        // Should have Add, Mul, and Sub operations
        let add_count = count_instructions(toplevel, |inst| {
            matches!(inst, Instruction::PrimOp { op: Operator::Add, .. })
        });
        let mul_count = count_instructions(toplevel, |inst| {
            matches!(inst, Instruction::PrimOp { op: Operator::Mul, .. })
        });
        let sub_count = count_instructions(toplevel, |inst| {
            matches!(inst, Instruction::PrimOp { op: Operator::Sub, .. })
        });

        assert_eq!(add_count, 1, "Should have one Add");
        assert_eq!(mul_count, 1, "Should have one Mul");
        assert_eq!(sub_count, 1, "Should have one Sub");
    }

    #[test]
    fn test_lower_lambda_with_closure() {
        // (def x 10)
        // (fn [y] (+ x y))  -- captures x
        let exprs = vec![
            SExpr::list_of(&[SExpr::symbol("def"), SExpr::symbol("x"), SExpr::Int(10)]),
            SExpr::list_of(&[
                SExpr::symbol("fn"),
                SExpr::vector_of(&[SExpr::symbol("y")]),
                SExpr::list_of(&[SExpr::symbol("+"), SExpr::symbol("x"), SExpr::symbol("y")]),
            ]),
        ];

        let ns = lower_exprs_to_namespace(&exprs).expect("Failed to lower");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        // Find MakeClosure instruction
        let mut closure_captures = None;
        for bb in &toplevel.blocks {
            for inst in &bb.instructions {
                if let Instruction::MakeClosure { captures, .. } = inst {
                    closure_captures = Some(captures.clone());
                    break;
                }
            }
        }

        let captures = closure_captures.expect("Should have MakeClosure instruction");

        // x is global, so it won't be captured (it's accessed via runtime_get_var)
        // Only local variables are captured
        // So in this case, captures should be empty
        assert_eq!(captures.len(), 0, "Global variable 'x' should not be captured");

        // The lambda function should have a runtime_get_var call for x
        let lambda_func = ns.functions.get(&FunctionId(1))
            .expect("Lambda function should exist");

        let get_var_count = count_instructions(lambda_func, |inst| {
            matches!(inst,
                Instruction::LoadGlobal { .. }
            )
        });
        assert_eq!(get_var_count, 1, "Lambda should call runtime_get_var for 'x'");
    }

    #[test]
    fn test_lower_lambda_with_local_capture() {
        // ((fn [x] (fn [y] (+ x y))) 10)
        // Inner lambda should capture x (a local parameter)
        // ((fn [x] (fn [y] (+ x y))) 10)
        let expr = SExpr::list_of(&[
            SExpr::list_of(&[
                SExpr::symbol("fn"),
                SExpr::vector_of(&[SExpr::symbol("x")]),
                SExpr::list_of(&[
                    SExpr::symbol("fn"),
                    SExpr::vector_of(&[SExpr::symbol("y")]),
                    SExpr::list_of(&[SExpr::symbol("+"), SExpr::symbol("x"), SExpr::symbol("y")]),
                ]),
            ]),
            SExpr::Int(10),
        ]);

        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");

        // Should have multiple functions: runtime funcs, toplevel, outer lambda, inner lambda
        assert!(ns.functions.len() >= 3, "Should have at least 5 functions");

        // Find the inner lambda (FunctionId 4)
        let inner_lambda = ns.functions.get(&FunctionId(2))
            .expect("Inner lambda should exist");

        // Inner lambda should have 1 parameter (y)
        assert_eq!(inner_lambda.params.len(), 1, "Inner lambda should have 1 param");

        // Find the MakeClosure for inner lambda in outer lambda
        let outer_lambda = ns.functions.get(&FunctionId(1))
            .expect("Outer lambda should exist");

        let mut inner_closure_captures = None;
        for bb in &outer_lambda.blocks {
            for inst in &bb.instructions {
                if let Instruction::MakeClosure { captures, .. } = inst {
                    inner_closure_captures = Some(captures.clone());
                    break;
                }
            }
        }

        let captures = inner_closure_captures.expect("Should have MakeClosure in outer lambda");

        // Inner lambda should capture x (the parameter of outer lambda)
        assert_eq!(captures.len(), 1, "Inner lambda should capture 'x' from outer lambda");
    }

    #[ignore="Proper quoted expressions not implemented yet"]
    #[test]
    fn test_lower_quoted_list() {
        // '(1 2 3)
        let expr = SExpr::quoted(SExpr::List(vec![
            SExpr::Int(1),
            SExpr::Int(2),
            SExpr::Int(3),
        ]));

        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        // Should have MakeList instruction
        let list_count = count_instructions(toplevel, |inst| {
            matches!(inst, Instruction::MakeList { .. })
        });
        assert_eq!(list_count, 1, "Should have one MakeList instruction");
    }

    #[test]
    fn test_lower_quoted_empty_list() {
        // '()
        let expr = SExpr::quoted(SExpr::List(vec![]));

        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        // `'()` lowers to the EmptyList constant, not to nil — phase 2 gave
        // the empty list its own value, reversing the early `'()`-is-nil call.
        let empty_count = count_instructions(toplevel, |inst| {
            matches!(inst, Instruction::Const { value: Constant::EmptyList, .. })
        });
        assert_eq!(empty_count, 1, "'() should lower to Constant::EmptyList");
        let nil_count = count_instructions(toplevel, |inst| {
            matches!(inst, Instruction::Const { value: Constant::Nil, .. })
        });
        assert_eq!(nil_count, 0, "…and NOT to nil");
    }

    #[test]
    fn test_lower_vector() {
        // [1 2 3]
        let expr = SExpr::Vector(vec![
            SExpr::Int(1),
            SExpr::Int(2),
            SExpr::Int(3),
        ]);

        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        // Should have MakeVector instruction
        let vec_count = count_instructions(toplevel, |inst| {
            matches!(inst, Instruction::MakeVector { .. })
        });
        assert_eq!(vec_count, 1, "Should have one MakeVector instruction");
    }

    // ============================================================================
    // Type Checking Tests
    // ============================================================================

    #[test]
    fn test_types_int_constant() {
        let expr = SExpr::Int(42);
        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        // Find the Const instruction and check its type
        for bb in &toplevel.blocks {
            for inst in &bb.instructions {
                if let Instruction::Const { dest, value: Constant::Int(_) } = inst {
                    assert_eq!(dest.ty(), &Type::Int, "Int constant should have Type::Int");
                }
            }
        }
    }

    #[test]
    fn test_types_bool_constant() {
        let expr = SExpr::Bool(true);
        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        for bb in &toplevel.blocks {
            for inst in &bb.instructions {
                if let Instruction::Const { dest, value: Constant::Bool(_) } = inst {
                    assert_eq!(dest.ty(), &Type::Bool, "Bool constant should have Type::Bool");
                }
            }
        }
    }

    #[test]
    fn test_types_string_constant() {
        let expr = SExpr::String("test".to_string());
        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        for bb in &toplevel.blocks {
            for inst in &bb.instructions {
                if let Instruction::Const { dest, value: Constant::String(_) } = inst {
                    assert_eq!(dest.ty(), &Type::String, "String constant should have Type::String");
                }
            }
        }
    }

    #[test]
    fn test_types_arithmetic_inference() {
        // (+ 1 2) should infer Type::Int
        let expr = SExpr::List(vec![
            SExpr::symbol("+"),
            SExpr::Int(1),
            SExpr::Int(2),
        ]);

        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        // Find PrimOp Add and check result type
        for bb in &toplevel.blocks {
            for inst in &bb.instructions {
                if let Instruction::PrimOp { dest, op: Operator::Add, .. } = inst {
                    assert_eq!(dest.ty(), &Type::Int, "Add with Int args should produce Type::Int");
                }
            }
        }
    }

    #[test]
    fn test_types_comparison_inference() {
        // (= 42 99) should infer Type::Bool
        let expr = SExpr::List(vec![
            SExpr::symbol("="),
            SExpr::Int(42),
            SExpr::Int(99),
        ]);

        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        // Find PrimOp Eq and check result type
        for bb in &toplevel.blocks {
            for inst in &bb.instructions {
                if let Instruction::PrimOp { dest, op: Operator::Eq, .. } = inst {
                    assert_eq!(dest.ty(), &Type::Bool, "Eq should always produce Type::Bool");
                }
            }
        }
    }

    #[test]
    fn test_types_nested_arithmetic_inference() {
        // (+ (* 2 3) (- 10 4))
        // All operations should infer Int
        let expr = SExpr::List(vec![
            SExpr::symbol("+"),
            SExpr::List(vec![
                SExpr::symbol("*"),
                SExpr::Int(2),
                SExpr::Int(3),
            ]),
            SExpr::List(vec![
                SExpr::symbol("-"),
                SExpr::Int(10),
                SExpr::Int(4),
            ]),
        ]);

        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        // All arithmetic ops should be Type::Int
        for bb in &toplevel.blocks {
            for inst in &bb.instructions {
                if let Instruction::PrimOp { dest, op, .. } = inst {
                    match op {
                        Operator::Add | Operator::Mul | Operator::Sub => {
                            assert_eq!(dest.ty(), &Type::Int, "{:?} should produce Type::Int", op);
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    #[test]
    fn test_types_all_comparisons_return_bool() {
        let ops = vec![
            ("=", Operator::Eq),
            ("!=", Operator::Ne),
            ("<", Operator::Lt),
            (">", Operator::Gt),
            ("<=", Operator::Le),
            (">=", Operator::Ge),
        ];

        for (op_str, expected_op) in ops {
            let expr = SExpr::List(vec![
                SExpr::symbol(op_str),
                SExpr::Int(1),
                SExpr::Int(2),
            ]);

            let ns = lower_expr_to_namespace(&expr)
                .expect(&format!("Failed to lower {}", op_str));
            let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

            // Find the comparison op
            for bb in &toplevel.blocks {
                for inst in &bb.instructions {
                    if let Instruction::PrimOp { dest, op, .. } = inst {
                        if op == &expected_op {
                            assert_eq!(
                                dest.ty(),
                                &Type::Bool,
                                "{} should always produce Type::Bool",
                                op_str
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn test_types_all_arithmetic_ops_infer_int() {
        let ops = vec![
            ("+", Operator::Add),
            ("-", Operator::Sub),
            ("*", Operator::Mul),
            ("/", Operator::Div),
        ];

        for (op_str, expected_op) in ops {
            let expr = SExpr::List(vec![
                SExpr::symbol(op_str),
                SExpr::Int(10),
                SExpr::Int(5),
            ]);

            let ns = lower_expr_to_namespace(&expr)
                .expect(&format!("Failed to lower {}", op_str));
            let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

            // Find the arithmetic op
            for bb in &toplevel.blocks {
                for inst in &bb.instructions {
                    if let Instruction::PrimOp { dest, op, .. } = inst {
                        if op == &expected_op {
                            assert_eq!(
                                dest.ty(),
                                &Type::Int,
                                "{} with Int args should produce Type::Int",
                                op_str
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn test_types_global_var_tracking() {
        let exprs = vec![
            SExpr::list_of(&[SExpr::symbol("def"), SExpr::symbol("x"), SExpr::Int(42)]),
            SExpr::list_of(&[SExpr::symbol("def"), SExpr::symbol("y"), SExpr::Bool(true)]),
        ];

        let (cs, nss) = lower_exprs_full(&exprs).expect("Failed to lower");

        // Check global_env has correct types (symbols qualified to current ns "user")
        let x_sym = nss.resolve_fqs("user", "x").expect("user/x should be interned");
        let y_sym = nss.resolve_fqs("user", "y").expect("user/y should be interned");

        let x_type = &cs.lookup_global(&x_sym).expect("x should be in global_env");
        let y_type = &cs.lookup_global(&y_sym).expect("y should be in global_env");

        assert_eq!(*x_type, &Type::Int, "x should have Type::Int");
        assert_eq!(*y_type, &Type::Bool, "y should have Type::Bool");
    }

    // ============================================================================
    // SSA Validity Tests
    // ============================================================================

    #[test]
    fn test_ssa_single_assignment() {
        // Each SSA ID should be assigned exactly once
        let expr = SExpr::List(vec![
            SExpr::symbol("+"),
            SExpr::List(vec![
                SExpr::symbol("*"),
                SExpr::Int(2),
                SExpr::Int(3),
            ]),
            SExpr::Int(4),
        ]);

        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        use std::collections::HashSet;
        let mut assigned_ids = HashSet::new();

        for bb in &toplevel.blocks {
            for inst in &bb.instructions {
                if let Some(dest) = inst.dest() {
                    let ssa_id = dest.id;
                    assert!(
                        !assigned_ids.contains(&ssa_id),
                        "SSA ID {:?} assigned multiple times!",
                        ssa_id
                    );
                    assigned_ids.insert(ssa_id);
                }
            }
        }
    }

    #[test]
    fn test_ssa_phi_node_has_correct_predecessors() {
        // (if (= 1 1) 42 99)
        // (if (= 1 1) 42 99)
        let expr = SExpr::list_of(&[
            SExpr::symbol("if"),
            SExpr::list_of(&[SExpr::symbol("="), SExpr::Int(1), SExpr::Int(1)]),
            SExpr::Int(42),
            SExpr::Int(99),
        ]);

        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");
        let mut func = get_toplevel_function(&ns).expect("No toplevel function").clone();

        // Compute predecessors
        func.compute_predecessors();

        // Find the phi node
        for bb in &func.blocks {
            for inst in &bb.instructions {
                if let Instruction::Phi { incoming, .. } = inst {
                    // Phi should have exactly 2 incoming values (then and else branches)
                    assert_eq!(incoming.len(), 2, "Phi should have 2 incoming values");

                    // The block IDs in incoming should be in the predecessor list
                    let pred_blocks: Vec<_> = incoming.iter().map(|(_, blk)| *blk).collect();

                    for pred in &pred_blocks {
                        assert!(
                            bb.predecessors.contains(pred),
                            "Phi incoming block {:?} should be in predecessors {:?}",
                            pred,
                            bb.predecessors
                        );
                    }
                }
            }
        }
    }

    // ============================================================================
    // Edge Case Tests
    // ============================================================================

    #[test]
    fn test_empty_program() {
        let ns = lower_exprs_to_namespace(&[]).expect("Failed to lower empty program");

        // Should still have runtime functions + toplevel
        assert!(ns.functions.len() == 1);

        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        // Should return Nil (empty list)
        let nil_count = count_instructions(toplevel, |inst| {
            matches!(inst, Instruction::Const { value: Constant::Nil, .. })
        });
        assert_eq!(nil_count, 1, "Empty program should return Nil");
    }

    #[test]
    fn test_deeply_nested_arithmetic() {
        // ((+ 1 2) + (3 + (4 + 5)))
        let expr = SExpr::List(vec![
            SExpr::symbol("+"),
            SExpr::List(vec![
                SExpr::symbol("+"),
                SExpr::Int(1),
                SExpr::Int(2),
            ]),
            SExpr::List(vec![
                SExpr::symbol("+"),
                SExpr::Int(3),
                SExpr::List(vec![
                    SExpr::symbol("+"),
                    SExpr::Int(4),
                    SExpr::Int(5),
                ]),
            ]),
        ]);

        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        // Should have 4 Add operations
        let add_count = count_instructions(toplevel, |inst| {
            matches!(inst, Instruction::PrimOp { op: Operator::Add, .. })
        });
        assert_eq!(add_count, 4, "Should have 4 Add operations");
    }

    #[test]
    fn test_forward_ref_then_def_share_symbol_id() {
        // (def f g) references g before it exists — the forward ref interns
        // user/g; the later (def g 1) must reuse that same SymbolId, so f's
        // LoadGlobal and g's global binding stay connected.
        let exprs = vec![
            SExpr::list_of(&[SExpr::symbol("def"), SExpr::symbol("f"), SExpr::symbol("g")]),
            SExpr::list_of(&[SExpr::symbol("def"), SExpr::symbol("g"), SExpr::Int(1)]),
        ];

        let (cs, nss) = lower_exprs_full(&exprs).expect("Failed to lower");

        let g_sym = nss.resolve_fqs("user", "g").expect("user/g should be interned");
        assert!(cs.lookup_global(&g_sym).is_some(), "g's global binding must be keyed by the forward-ref id");

        // The LoadGlobal emitted for the forward reference must use the same id
        let toplevel = get_toplevel_function(&cs).expect("No toplevel function");
        let loads: Vec<_> = toplevel.blocks.iter()
            .flat_map(|bb| &bb.instructions)
            .filter_map(|inst| match inst {
                Instruction::LoadGlobal { sym_id, .. } => Some(*sym_id),
                _ => None,
            })
            .collect();
        assert!(loads.contains(&g_sym), "forward-ref LoadGlobal must reference the same SymbolId as g's def");
    }

    #[test]
    fn test_multiple_defs_and_lookups() {
        let exprs = vec![
            SExpr::list_of(&[SExpr::symbol("def"), SExpr::symbol("a"), SExpr::Int(1)]),
            SExpr::list_of(&[SExpr::symbol("def"), SExpr::symbol("b"), SExpr::Int(2)]),
            SExpr::list_of(&[SExpr::symbol("def"), SExpr::symbol("c"), SExpr::Int(3)]),
            SExpr::List(vec![
                SExpr::symbol("+"),
                SExpr::symbol("a"),
                SExpr::List(vec![
                    SExpr::symbol("+"),
                    SExpr::symbol("b"),
                    SExpr::symbol("c"),
                ]),
            ]),
        ];

        let (cs, nss) = lower_exprs_full(&exprs).expect("Failed to lower");

        // All three variables should be interned with distinct ids (qualified to current ns "user")
        let a_sym = nss.resolve_fqs("user", "a").expect("user/a should be interned");
        let b_sym = nss.resolve_fqs("user", "b").expect("user/b should be interned");
        let c_sym = nss.resolve_fqs("user", "c").expect("user/c should be interned");
        assert_ne!(a_sym, b_sym);
        assert_ne!(b_sym, c_sym);
        assert_ne!(a_sym, c_sym);

        let toplevel = get_toplevel_function(&cs).expect("No toplevel function");

        // Should have 3 runtime_set_var calls
        let set_count = count_instructions(toplevel, |inst| {
            matches!(inst,
                Instruction::StoreGlobal { .. }
            )
        });
        assert_eq!(set_count, 3, "Should have 3 runtime_set_var calls");

        // Should have 3 runtime_get_var calls (for a, b, c lookups)
        let get_count = count_instructions(toplevel, |inst| {
            matches!(inst,
                Instruction::LoadGlobal {  .. }
            )
        });
        assert_eq!(get_count, 3, "Should have 3 runtime_get_var calls");
    }

    #[test]
    fn test_lambda_with_multiple_params() {
        // (fn [a b c] (+ a (+ b c)))
        // (fn [a b c] (+ a (+ b c)))
        let expr = SExpr::list_of(&[
            SExpr::symbol("fn"),
            SExpr::vector_of(&[SExpr::symbol("a"), SExpr::symbol("b"), SExpr::symbol("c")]),
            SExpr::list_of(&[
                SExpr::symbol("+"),
                SExpr::symbol("a"),
                SExpr::list_of(&[SExpr::symbol("+"), SExpr::symbol("b"), SExpr::symbol("c")]),
            ]),
        ]);

        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");
        let lambda_func = ns.functions.get(&FunctionId(1))
            .expect("Lambda function should exist");

        // Check that lambda has 3 parameters
        assert_eq!(lambda_func.params.len(), 3, "Lambda should have 3 parameters");

        // All params should initially be Type::Any
        for param in &lambda_func.params {
            assert_eq!(param.ty(), &Type::Any, "Parameters should have Type::Any initially");
        }
    }

    #[test]
    fn test_nested_if_expressions() {
        // (if cond1 (if cond2 1 2) 3)
        // (if (= 1 1) (if (= 1 2) 1 2) 3)
        let expr = SExpr::list_of(&[
            SExpr::symbol("if"),
            SExpr::list_of(&[SExpr::symbol("="), SExpr::Int(1), SExpr::Int(1)]),
            SExpr::list_of(&[
                SExpr::symbol("if"),
                SExpr::list_of(&[SExpr::symbol("="), SExpr::Int(1), SExpr::Int(2)]),
                SExpr::Int(1),
                SExpr::Int(2),
            ]),
            SExpr::Int(3),
        ]);

        let ns = lower_expr_to_namespace(&expr).expect("Failed to lower");
        let toplevel = get_toplevel_function(&ns).expect("No toplevel function");

        // Should have 2 Phi instructions (one for each if)
        let phi_count = count_instructions(toplevel, |inst| {
            matches!(inst, Instruction::Phi { .. })
        });
        assert_eq!(phi_count, 2, "Should have 2 Phi instructions for nested ifs");

        // Should have 2 Branch terminators
        let branch_count = toplevel.blocks.iter().filter(|bb| {
            matches!(bb.terminator, Terminator::Branch { .. })
        }).count();
        assert_eq!(branch_count, 2, "Should have 2 Branch terminators");
    }

    #[test]
    fn test_pretty_print_ir() {
        // This test demonstrates the LLVM-style pretty printing
        // (def factorial (fn [n] (if (<= n 1) 1 (* n (factorial (- n 1))))))
        let expr = SExpr::list_of(&[
            SExpr::symbol("def"),
            SExpr::symbol("factorial"),
            SExpr::list_of(&[
                SExpr::symbol("fn"),
                SExpr::vector_of(&[SExpr::symbol("n")]),
                SExpr::list_of(&[
                    SExpr::symbol("if"),
                    SExpr::list_of(&[SExpr::symbol("<="), SExpr::symbol("n"), SExpr::Int(1)]),
                    SExpr::Int(1),
                    SExpr::list_of(&[
                        SExpr::symbol("*"),
                        SExpr::symbol("n"),
                        SExpr::list_of(&[
                            SExpr::symbol("factorial"),
                            SExpr::list_of(&[SExpr::symbol("-"), SExpr::symbol("n"), SExpr::Int(1)]),
                        ]),
                    ]),
                ]),
            ]),
        ]);

        let (ns, nss) = lower_exprs_full(&[expr]).unwrap();

        // Print to stdout for manual inspection (only when running with --nocapture)
        println!("\n====== Pretty Printed IR ======");
        println!("{}", ns);
        println!("==============================\n");

        // A `def` of a `fn` is a declaration: one pending bind, no entry function.
        assert!(ns.entry_fn_id.is_none());
        assert!(get_toplevel_function(&ns).is_none());
        let sym = nss.resolve("factorial").expect("factorial is interned");
        let [(bound_sym, factorial_id)] = ns.pending_binds[..] else {
            panic!("expected one pending bind, found {:?}", ns.pending_binds);
        };
        assert_eq!(bound_sym, sym);
        assert_eq!(ns.lookup_global_binding(&sym).and_then(|b| b.function_id), Some(factorial_id));
        assert!(ns.closure_targets.contains(&factorial_id));

        let factorial_fn = &ns.functions[&factorial_id];
        assert_eq!(factorial_fn.params.len(), 1);
        // Should have multiple basic blocks (if-then-else structure)
        assert!(factorial_fn.blocks.len() >= 3);
    }
}

/// A top-level form that only declares builds no entry function and emits no
/// instruction; what it binds waits in `pending_binds` for the driver.
#[cfg(test)]
mod declaration_tests {
    use super::*;
    use crate::ir::compilation_state::DeclaredAnswer;

    fn lower(src: &str) -> (CompilationState, Namespaces) {
        let tokens = crate::lexer::tokenize(src).expect("tokenize");
        let mut cs = CompilationState::new();
        let mut nss = Namespaces::new_default();
        let ast = crate::parser::parse(&tokens[..], &nss).expect("parse");
        IrLoweringContext::new(&mut cs, &mut nss).lower_program(&ast).expect("lowering failed");
        (cs, nss)
    }

    fn makes_closure(f: &Function) -> bool {
        f.blocks.iter().flat_map(|bb| &bb.instructions)
            .any(|i| matches!(i, Instruction::MakeClosure { .. } | Instruction::StoreGlobal { .. }))
    }

    #[test]
    fn a_def_of_a_fn_declares() {
        let (cs, nss) = lower("(def f (fn [x & more] x))");
        assert!(cs.entry_fn_id.is_none());
        assert_eq!(cs.declared_answer, Some(DeclaredAnswer::LastBound));
        let [(sym, fid)] = cs.pending_binds[..] else { panic!("one bind expected") };
        assert_eq!(Some(sym), nss.resolve("f"));
        assert!(cs.functions[&fid].variadic);
        assert!(cs.closure_targets.contains(&fid));
        assert!(!cs.functions.values().any(makes_closure));
    }

    #[test]
    fn a_deftype_declares_its_constructor() {
        let (cs, nss) = lower("(deftype P [x@Int y@Int])");
        assert!(cs.entry_fn_id.is_none());
        assert_eq!(cs.declared_answer, Some(DeclaredAnswer::LastBound));
        let [(sym, fid)] = cs.pending_binds[..] else { panic!("one bind expected") };
        assert_eq!(Some(sym), nss.resolve("P"));
        assert_eq!(cs.functions[&fid].params.len(), 2);
    }

    #[test]
    fn a_defsum_declares_every_variant() {
        let (cs, _) = lower("(defsum Shape (Circle [r@Float]) (Rect [w@Float h@Float]))");
        assert!(cs.entry_fn_id.is_none());
        assert_eq!(cs.pending_binds.len(), 2);
        assert_eq!(cs.declared_answer, Some(DeclaredAnswer::LastBound));
    }

    #[test]
    fn a_defprotocol_declares_its_method_stubs_and_answers_nil() {
        let (cs, nss) = lower("(defprotocol Len (len [x]) (width [x y]))");
        assert!(cs.entry_fn_id.is_none());
        assert_eq!(cs.declared_answer, Some(DeclaredAnswer::Nil));
        let names: Vec<_> = cs.pending_binds.iter().map(|(sym, _)| nss.symbol_name(*sym).unwrap().to_string()).collect();
        assert_eq!(names.len(), 2);
        assert!(names[0].ends_with("len") && names[1].ends_with("width"), "{names:?}");
    }

    #[test]
    fn an_extend_type_binds_nothing_and_marks_its_impls_as_closure_targets() {
        let (cs, _) = lower("(defprotocol Len (len [x])) (extend-type String Len (len [s] 1))");
        assert!(cs.entry_fn_id.is_none());
        assert_eq!(cs.declared_answer, Some(DeclaredAnswer::Nil));
        assert_eq!(cs.pending_binds.len(), 1, "only the protocol's stub is bound");
        let impl_fn = cs.functions.values()
            .find(|f| f.name.starts_with("lambda_"))
            .expect("the impl was lowered to a function");
        assert!(cs.closure_targets.contains(&impl_fn.id));
        assert!(!cs.functions.values().any(makes_closure));
    }

    #[test]
    fn an_in_ns_answers_nil_without_an_entry_function() {
        let (cs, nss) = lower("(in-ns other)");
        assert!(cs.entry_fn_id.is_none());
        assert_eq!(cs.declared_answer, Some(DeclaredAnswer::Nil));
        assert!(cs.pending_binds.is_empty());
        assert_eq!(nss.current_name, "other");
    }

    #[test]
    fn a_form_that_computes_keeps_its_entry_function() {
        for src in [
            "(def x 5)",
            "(def g (let [n 1] (fn [x] (+ x n))))",
            "(do (def f (fn [x] x)))",
            "(fn [x] x)",
            "'()",
            "5",
        ] {
            let (cs, _) = lower(src);
            assert!(cs.entry_fn_id.is_some(), "`{src}` must build an entry function");
            assert!(cs.pending_binds.is_empty(), "`{src}` must not leave a pending bind");
            assert_eq!(cs.declared_answer, None);
        }
    }

    #[test]
    fn a_definition_nested_in_a_definition_is_not_a_declaration() {
        let (cs, _) = lower("(def outer (fn [] (def inner (fn [] 1))))");
        let [(_, outer)] = cs.pending_binds[..] else { panic!("only `outer` is declared") };
        assert!(makes_closure(&cs.functions[&outer]), "`inner` is bound by instructions in `outer`");
    }

    #[test]
    fn a_definition_after_a_computation_emits_its_instructions() {
        // Binds are applied before the entry function runs, so a definition
        // that follows a computation in the same program must stay in order.
        let (cs, _) = lower("(def x 5) (def f (fn [y] y))");
        assert!(cs.pending_binds.is_empty());
        assert!(makes_closure(get_toplevel_function(&cs).expect("entry function")));
    }

    #[test]
    fn declarations_before_a_computation_stay_pending() {
        let (cs, _) = lower("(def f (fn [y] y)) (f 1)");
        assert_eq!(cs.pending_binds.len(), 1);
        assert_eq!(cs.declared_answer, None);
        assert!(!makes_closure(get_toplevel_function(&cs).expect("entry function")));
    }

    #[test]
    fn each_program_starts_with_no_pending_bind() {
        let mut cs = CompilationState::new();
        let mut nss = Namespaces::new_default();
        for src in ["(def f (fn [y] y))", "(+ 1 2)"] {
            let tokens = crate::lexer::tokenize(src).expect("tokenize");
            let ast = crate::parser::parse(&tokens[..], &nss).expect("parse");
            IrLoweringContext::new(&mut cs, &mut nss).lower_program(&ast).expect("lowering failed");
        }
        assert!(cs.pending_binds.is_empty());
        assert!(cs.entry_fn_id.is_some());
    }
}

/// The method-table funnel: every call to a symbol that names a method — and
/// every reference to one as a *value* — routes through `Namespaces::resolve_method`
/// instead of the old ad-hoc `Operator::parse_primop` check.
///
/// The invariant these tests protect: a method entry alone decides *that* a call
/// is a primop. Impl selection only refines the result type, so a dispatch miss
/// (unrefined `Any` args, variadic arity, mixed numerics) must still lower to a
/// PrimOp — never fall through to a global load + indirect call.
#[cfg(test)]
mod method_table_funnel_tests {
    use super::*;
    use crate::ir::ir_types::{Rep, TypeRep};
    use crate::ir::instructions::Function;

    fn primops(f: &Function) -> Vec<Operator> {
        f.blocks.iter()
            .flat_map(|bb| &bb.instructions)
            .filter_map(|i| match i {
                Instruction::PrimOp { op, .. } => Some(*op),
                _ => None,
            })
            .collect()
    }

    fn primop_dest_type(f: &Function, want: Operator) -> Option<crate::ir::ir_types::TypeRep> {
        f.blocks.iter()
            .flat_map(|bb| &bb.instructions)
            .find_map(|i| match i {
                Instruction::PrimOp { dest, op, .. } if *op == want => Some(dest.ty.clone()),
                _ => None,
            })
    }

    fn lambda_body(cs: &CompilationState) -> &Function {
        cs.functions.get(&FunctionId(1)).expect("lambda function should exist")
    }

    fn has_global_load(f: &Function) -> bool {
        f.blocks.iter().flat_map(|bb| &bb.instructions)
            .any(|i| matches!(i, Instruction::LoadGlobal { .. }))
    }

    fn has_indirect_call(f: &Function) -> bool {
        f.blocks.iter().flat_map(|bb| &bb.instructions)
            .any(|i| matches!(i, Instruction::Call { .. }))
    }

    // --- calls with a matching impl --------------------------------------

    #[test]
    fn int_args_select_the_int_impl_return_rep() {
        // (+ 1 2)
        let expr = SExpr::list_of(&[SExpr::symbol("+"), SExpr::Int(1), SExpr::Int(2)]);
        let cs = lower_expr_to_namespace(&expr).expect("failed to lower");
        let top = get_toplevel_function(&cs).expect("no toplevel");

        assert_eq!(primops(top), vec![Operator::Add]);
        assert_eq!(primop_dest_type(top, Operator::Add), Some(TypeRep::new(Type::Int, Rep::Native)));
    }

    #[test]
    fn float_args_select_the_float_impl_return_rep() {
        // (+ 1.5 2.5) — a different impl of the same entry, not a different entry.
        let expr = SExpr::list_of(&[SExpr::symbol("+"), SExpr::Float(1.5), SExpr::Float(2.5)]);
        let cs = lower_expr_to_namespace(&expr).expect("failed to lower");
        let top = get_toplevel_function(&cs).expect("no toplevel");

        assert_eq!(primops(top), vec![Operator::Add]);
        assert_eq!(primop_dest_type(top, Operator::Add), Some(TypeRep::new(Type::Float, Rep::Native)));
    }

    #[test]
    fn comparison_lowers_to_a_bool_primop() {
        // (< 1 2)
        let expr = SExpr::list_of(&[SExpr::symbol("<"), SExpr::Int(1), SExpr::Int(2)]);
        let cs = lower_expr_to_namespace(&expr).expect("failed to lower");
        let top = get_toplevel_function(&cs).expect("no toplevel");

        assert_eq!(primops(top), vec![Operator::Lt]);
        assert_eq!(primop_dest_type(top, Operator::Lt).map(|t| t.ty), Some(Type::Bool));
    }

    // --- calls with NO matching impl (the regression) --------------------

    #[test]
    fn unrefined_param_still_lowers_to_a_primop() {
        // (fn [x] (+ x 1)) — `x` is `Any` at lowering time, so no impl matches.
        // Regression: dispatching on the impl alone made this fall through to a
        // LoadGlobal of `+` plus an indirect call, which JITs to a garbage
        // function pointer (misaligned pointer dereference at runtime).
        let expr = SExpr::list_of(&[
            SExpr::symbol("fn"),
            SExpr::vector_of(&[SExpr::symbol("x")]),
            SExpr::list_of(&[SExpr::symbol("+"), SExpr::symbol("x"), SExpr::Int(1)]),
        ]);
        let cs = lower_expr_to_namespace(&expr).expect("failed to lower");
        let body = lambda_body(&cs);

        assert_eq!(primops(body), vec![Operator::Add], "unrefined `+` must still be a PrimOp");
        assert!(!has_global_load(body), "`+` must not be loaded as a global");
        assert!(!has_indirect_call(body), "`+` must not become an indirect call");
    }

    #[test]
    fn mixed_numeric_args_still_lower_to_a_primop() {
        // (+ 1 2.5) — matches neither the Int/Int nor the Float/Float impl.
        let expr = SExpr::list_of(&[SExpr::symbol("+"), SExpr::Int(1), SExpr::Float(2.5)]);
        let cs = lower_expr_to_namespace(&expr).expect("failed to lower");
        let top = get_toplevel_function(&cs).expect("no toplevel");

        assert_eq!(primops(top), vec![Operator::Add]);
        assert!(!has_indirect_call(top));
        // Falls back to the operator's own widening rule.
        assert_eq!(primop_dest_type(top, Operator::Add).map(|t| t.ty), Some(Type::Float));
    }

    #[test]
    fn variadic_call_still_lowers_to_a_primop() {
        // (list 1 2 3) — the only impl is 0-arity, so arity never matches.
        let expr = SExpr::list_of(&[SExpr::symbol("list"), SExpr::Int(1), SExpr::Int(2), SExpr::Int(3)]);
        let cs = lower_expr_to_namespace(&expr).expect("failed to lower");
        let top = get_toplevel_function(&cs).expect("no toplevel");

        assert_eq!(primops(top), vec![Operator::ListNew]);
        assert!(!has_indirect_call(top), "`list` must not become an indirect call");
    }

    #[test]
    fn nary_arithmetic_folds_left_into_binary_primops() {
        // (+ 1 2 3) ≡ (+ (+ 1 2) 3) — everything downstream (emit_prim_op,
        // the coercion pass, backward inference) speaks binary.
        let expr = SExpr::list_of(&[SExpr::symbol("+"), SExpr::Int(1), SExpr::Int(2), SExpr::Int(3)]);
        let cs = lower_expr_to_namespace(&expr).expect("failed to lower");
        let top = get_toplevel_function(&cs).expect("no toplevel");

        assert_eq!(primops(top), vec![Operator::Add, Operator::Add]);
        assert!(!has_indirect_call(top));
    }

    #[test]
    fn arguments_are_lowered_exactly_once_on_the_fallback_path() {
        // The funnel lowers args *before* consulting the method table; a
        // fallback must reuse those SSA values, not re-lower the arguments.
        let expr = SExpr::list_of(&[
            SExpr::symbol("+"),
            SExpr::list_of(&[SExpr::symbol("*"), SExpr::Int(2), SExpr::Int(3)]),
            SExpr::Float(1.5),
        ]);
        let cs = lower_expr_to_namespace(&expr).expect("failed to lower");
        let top = get_toplevel_function(&cs).expect("no toplevel");

        assert_eq!(primops(top), vec![Operator::Mul, Operator::Add], "each operand lowered once, in order");
    }

    // --- local bindings shadow the method table --------------------------

    #[test]
    fn a_let_binding_shadows_an_operator_in_call_position() {
        // (let [+ (fn [a b] 7)] (+ 1 2)) — the local `+` wins; no Add PrimOp.
        let expr = SExpr::list_of(&[
            SExpr::symbol("let"),
            SExpr::vector_of(&[
                SExpr::symbol("+"),
                SExpr::list_of(&[
                    SExpr::symbol("fn"),
                    SExpr::vector_of(&[SExpr::symbol("a"), SExpr::symbol("b")]),
                    SExpr::Int(7),
                ]),
            ]),
            SExpr::list_of(&[SExpr::symbol("+"), SExpr::Int(1), SExpr::Int(2)]),
        ]);
        let cs = lower_expr_to_namespace(&expr).expect("failed to lower");
        let top = get_toplevel_function(&cs).expect("no toplevel");

        assert!(!primops(top).contains(&Operator::Add), "a local binding must shadow the method table");
        assert!(has_indirect_call(top), "the shadowing local must be called instead");
    }

    #[test]
    fn a_fn_parameter_shadows_an_operator_in_call_position() {
        // (fn [+] (+ 1 2)) — same rule, at a param binding.
        let expr = SExpr::list_of(&[
            SExpr::symbol("fn"),
            SExpr::vector_of(&[SExpr::symbol("+")]),
            SExpr::list_of(&[SExpr::symbol("+"), SExpr::Int(1), SExpr::Int(2)]),
        ]);
        let cs = lower_expr_to_namespace(&expr).expect("failed to lower");
        let body = lambda_body(&cs);

        assert!(!primops(body).contains(&Operator::Add), "a param must shadow the method table");
        assert!(has_indirect_call(body), "the shadowing param must be called instead");
    }

    // --- operators referenced as values ----------------------------------

    #[test]
    fn a_binary_operator_as_a_value_becomes_a_cached_wrapper_closure() {
        // (def f +) — eta-expands into a real wrapper function, and the entry
        // remembers its FunctionId so a second reference reuses it.
        let exprs = vec![
            SExpr::list_of(&[SExpr::symbol("def"), SExpr::symbol("f"), SExpr::symbol("+")]),
            SExpr::list_of(&[SExpr::symbol("def"), SExpr::symbol("g"), SExpr::symbol("+")]),
        ];
        let (cs, nss) = lower_exprs_full(&exprs).expect("failed to lower");
        let top = get_toplevel_function(&cs).expect("no toplevel");

        let closures: Vec<_> = top.blocks.iter().flat_map(|bb| &bb.instructions)
            .filter_map(|i| match i {
                Instruction::MakeClosure { func, .. } => Some(*func),
                _ => None,
            })
            .collect();
        assert_eq!(closures.len(), 2, "both references must produce a closure");
        assert_eq!(closures[0], closures[1], "the wrapper must be created once and cached");

        // The cache lives on the method entry's `eta` slot, in the flat table —
        // NOT `fallback`, which is reserved for a Top-type `extend-type Any`
        // impl. An eta wrapper implements nothing.
        let (_, me) = nss.resolve_method("", "+").expect("+ must resolve");
        assert_eq!(me.eta, Some(closures[0]), "entry must record the wrapper it handed out");
        assert_eq!(me.fallback, None, "an eta wrapper is not a Top-type impl");

        // And the wrapper is a real binary function containing the PrimOp.
        let wrapper = cs.functions.get(&closures[0]).expect("wrapper function must exist");
        assert_eq!(wrapper.params.len(), 2, "the eta-expanded wrapper is binary");
        assert_eq!(primops(wrapper), vec![Operator::Add]);
    }

    #[test]
    fn distinct_operators_get_distinct_wrappers() {
        let exprs = vec![
            SExpr::list_of(&[SExpr::symbol("def"), SExpr::symbol("f"), SExpr::symbol("+")]),
            SExpr::list_of(&[SExpr::symbol("def"), SExpr::symbol("g"), SExpr::symbol("*")]),
        ];
        let (cs, _) = lower_exprs_full(&exprs).expect("failed to lower");
        let top = get_toplevel_function(&cs).expect("no toplevel");

        let closures: Vec<_> = top.blocks.iter().flat_map(|bb| &bb.instructions)
            .filter_map(|i| match i {
                Instruction::MakeClosure { func, .. } => Some(*func),
                _ => None,
            })
            .collect();
        assert_eq!(closures.len(), 2);
        assert_ne!(closures[0], closures[1], "`+` and `*` must not share a wrapper");
    }

    #[test]
    fn a_local_shadowing_an_operator_is_not_eta_expanded() {
        // (fn [+] +) — the value position must read the param, not build a wrapper.
        let expr = SExpr::list_of(&[
            SExpr::symbol("fn"),
            SExpr::vector_of(&[SExpr::symbol("+")]),
            SExpr::symbol("+"),
        ]);
        let cs = lower_expr_to_namespace(&expr).expect("failed to lower");
        let body = lambda_body(&cs);

        assert!(
            !body.blocks.iter().flat_map(|bb| &bb.instructions)
                .any(|i| matches!(i, Instruction::MakeClosure { .. })),
            "a shadowed operator must not be eta-expanded"
        );
    }

    #[test]
    fn a_unary_operator_as_a_value_gets_a_unary_wrapper() {
        let expr = SExpr::list_of(&[SExpr::symbol("def"), SExpr::symbol("p"), SExpr::symbol("println")]);
        let cs = lower_expr_to_namespace(&expr).expect("failed to lower");
        let top = get_toplevel_function(&cs).expect("no toplevel");

        let wrapper = top.blocks.iter().flat_map(|bb| &bb.instructions)
            .find_map(|i| match i {
                Instruction::MakeClosure { func, .. } => Some(*func),
                _ => None,
            })
            .expect("a unary operator as a value must be eta-expanded");
        assert_eq!(cs.functions[&wrapper].params.len(), 1);
    }

    #[test]
    fn an_operator_with_no_fixed_arity_as_a_value_is_not_eta_expanded() {
        let expr = SExpr::list_of(&[SExpr::symbol("def"), SExpr::symbol("p"), SExpr::symbol("str")]);
        let cs = lower_expr_to_namespace(&expr).expect("failed to lower");
        let top = get_toplevel_function(&cs).expect("no toplevel");

        assert!(
            !top.blocks.iter().flat_map(|bb| &bb.instructions)
                .any(|i| matches!(i, Instruction::MakeClosure { .. })),
            "an n-ary operator must not get a fixed-arity wrapper"
        );
        assert!(has_global_load(top));
    }
}

/// Phase R1 structural guards: the STATIC field-access path must emit the
/// typed RecordGet (a value test cannot tell it apart from the dynamic
/// accessor returning the same number — the funnel lesson).
#[cfg(test)]
mod record_lowering_tests {
    use super::*;
    use crate::ir::instructions::Function;

    fn lower_source(src: &str) -> (CompilationState, crate::ir::namespaces::Namespaces) {
        let tokens = crate::lexer::tokenize(src).expect("tokenize");
        let mut cs = CompilationState::new();
        let mut nss = crate::ir::namespaces::Namespaces::new_default();
        let ast = crate::parser::parse(&tokens[..], &nss).expect("parse");
        crate::ir::ir_builder::IrLoweringContext::new(&mut cs, &mut nss)
            .lower_program(&ast).expect("lowering failed");
        (cs, nss)
    }

    fn instrs_of<'a>(f: &'a Function) -> impl Iterator<Item = &'a Instruction> {
        f.blocks.iter().flat_map(|bb| bb.instructions.iter())
    }

    fn any_fn_has(cs: &CompilationState, pred: impl Fn(&Instruction) -> bool) -> bool {
        cs.functions.values().flat_map(instrs_of).any(pred)
    }

    #[test]
    fn annotated_receiver_lowers_to_typed_record_get() {
        let (cs, _) = lower_source("(deftype Point [x@Int y@Int]) (def f (fn [p@Point] (.x p)))");
        assert!(any_fn_has(&cs, |i| matches!(i, Instruction::RecordGet { field_index: 0, .. })),
            "annotated receiver must emit the typed RecordGet");
        assert!(!any_fn_has(&cs, |i| matches!(i,
            Instruction::PrimOp { op: Operator::RecordGetDyn, .. })),
            "the typed path must not fall back to the dynamic accessor");
    }

    #[test]
    fn unannotated_receiver_lowers_to_the_dynamic_accessor() {
        let (cs, _) = lower_source("(deftype Point [x@Int y@Int]) (def f (fn [p] (.x p)))");
        assert!(any_fn_has(&cs, |i| matches!(i,
            Instruction::PrimOp { op: Operator::RecordGetDyn, .. })),
            "an Any receiver must go through RecordGetDyn");
        assert!(!any_fn_has(&cs, |i| matches!(i, Instruction::RecordGet { .. })));
    }

    #[test]
    fn constructor_is_a_declared_signature_function_with_one_make_record() {
        let (cs, nss) = lower_source("(deftype Point [x@Int y@Int])");
        let ctor = cs.functions.values().find(|f| f.name == "Point")
            .expect("constructor function named after the type");
        assert_eq!(ctor.params.len(), 2);
        assert_eq!(ctor.params[0].ty(), &Type::Int, "declared field types are the param types");
        let makes: Vec<_> = instrs_of(ctor)
            .filter(|i| matches!(i, Instruction::MakeRecord { .. })).collect();
        assert_eq!(makes.len(), 1, "one-instruction body");
        assert!(matches!(ctor.return_type, Type::Record { .. }));
        // And the type name resolves in type position.
        assert!(matches!(nss.resolve_type("Point"), Some(Type::Record { .. })));
    }
}

/// Phase S commit 2: defsum registration.
#[cfg(test)]
mod defsum_tests {
    use super::*;
    use crate::ir::namespaces::TypeDef;

    fn lower_source(src: &str) -> (CompilationState, crate::ir::namespaces::Namespaces) {
        let tokens = crate::lexer::tokenize(src).expect("tokenize");
        let mut cs = CompilationState::new();
        let mut nss = crate::ir::namespaces::Namespaces::new_default();
        let ast = crate::parser::parse(&tokens[..], &nss).expect("parse");
        crate::ir::ir_builder::IrLoweringContext::new(&mut cs, &mut nss)
            .lower_program(&ast).expect("lowering failed");
        (cs, nss)
    }

    fn lower_err(src: &str) -> String {
        let tokens = crate::lexer::tokenize(src).expect("tokenize");
        let mut cs = CompilationState::new();
        let mut nss = crate::ir::namespaces::Namespaces::new_default();
        let ast = crate::parser::parse(&tokens[..], &nss).expect("parse");
        crate::ir::ir_builder::IrLoweringContext::new(&mut cs, &mut nss)
            .lower_program(&ast).expect_err("expected a lowering error").to_string()
    }

    const SHAPE: &str = "(defsum Shape (Circle [r@Int]) (Rect [w@Int h@Int]))";

    #[test]
    fn defsum_registers_the_sum_and_its_variants() {
        let (_, nss) = lower_source(SHAPE);
        // The sum name is SumT in type position…
        let Some(Type::SumT(sum_tid)) = nss.resolve_type("Shape") else {
            panic!("Shape must resolve to SumT");
        };
        // …its def lists both variants, in declaration order…
        let Some(TypeDef::Sum { variants, .. }) = nss.type_def(sum_tid) else {
            panic!("sum def missing");
        };
        assert_eq!(variants.len(), 2);
        assert_eq!(nss.type_def(variants[0]).unwrap().name(), "Circle");
        assert_eq!(nss.type_def(variants[1]).unwrap().name(), "Rect");
        // …and each variant is a Record born with sum membership.
        let circle = nss.resolve_type("Circle").expect("Circle resolves");
        assert_eq!(circle, Type::Record { tid: variants[0], sum: Some(sum_tid) });
        assert!(circle.is_subtype_of(&Type::SumT(sum_tid)));
        assert_eq!(nss.display_type(&Type::SumT(sum_tid)), "Shape");
    }

    #[test]
    fn each_variant_gets_a_constructor_function() {
        let (cs, _) = lower_source(SHAPE);
        let circle = cs.functions.values().find(|f| f.name == "Circle")
            .expect("Circle constructor");
        assert_eq!(circle.params.len(), 1);
        let rect = cs.functions.values().find(|f| f.name == "Rect")
            .expect("Rect constructor");
        assert_eq!(rect.params.len(), 2);
        // The constructor returns the VARIANT type (sum membership included),
        // not the sum — construction is always concrete.
        assert!(matches!(&circle.return_type, Type::Record { sum: Some(_), .. }));
        // There is no constructor for the sum itself.
        assert!(cs.functions.values().all(|f| f.name != "Shape"));
    }

    #[test]
    fn recursive_sum_variant_fields_can_name_the_sum() {
        let (_, nss) = lower_source(
            "(defsum Tree (Leaf [v@Int]) (Node [l@Tree r@Tree]))");
        let Some(Type::SumT(sum_tid)) = nss.resolve_type("Tree") else {
            panic!("Tree must resolve to SumT");
        };
        let Some(TypeDef::Sum { variants, .. }) = nss.type_def(sum_tid) else {
            panic!("sum def missing");
        };
        let Some(TypeDef::Record { fields, .. }) = nss.type_def(variants[1]) else {
            panic!("Node def missing");
        };
        assert_eq!(fields[0].1, Type::SumT(sum_tid), "a Node's child is a Tree");
    }

    #[test]
    fn defsum_error_paths() {
        assert!(lower_err("(defsum Shape)").contains("at least one variant"));
        assert!(lower_err("(defsum Shape (Circle [r]) (Circle [x]))")
            .contains("duplicate variant"));
        assert!(lower_err("(defsum Shape [r@Int])").contains("malformed variant"));
        assert!(lower_err("(defsum Shape (Circle [r@Int] extra))")
            .contains("malformed variant"));
    }
}

/// Phase S commit 3: match lowering shape.
#[cfg(test)]
mod match_lowering_tests {
    use super::*;
    use crate::ir::instructions::Function;

    const SHAPE: &str = "(defsum Shape (Circle [r@Int]) (Rect [w@Int h@Int]))";

    fn lower_source(src: &str) -> (CompilationState, crate::ir::namespaces::Namespaces) {
        let tokens = crate::lexer::tokenize(src).expect("tokenize");
        let mut cs = CompilationState::new();
        let mut nss = crate::ir::namespaces::Namespaces::new_default();
        let ast = crate::parser::parse(&tokens[..], &nss).expect("parse");
        crate::ir::ir_builder::IrLoweringContext::new(&mut cs, &mut nss)
            .lower_program(&ast).expect("lowering failed");
        (cs, nss)
    }

    fn instrs_of<'a>(f: &'a Function) -> impl Iterator<Item = &'a Instruction> {
        f.blocks.iter().flat_map(|bb| bb.instructions.iter())
    }

    fn count_in_fns(cs: &CompilationState, pred: impl Fn(&Instruction) -> bool) -> usize {
        cs.functions.values().flat_map(instrs_of).filter(|i| pred(i)).count()
    }

    #[test]
    fn match_lowers_to_a_type_id_test_chain_with_typed_binds() {
        let (cs, _) = lower_source(&format!("{SHAPE}\n\
            (def area (fn [s@Shape] (match s (Circle [r] r) (Rect [w h] w))))"));
        assert_eq!(count_in_fns(&cs, |i| matches!(i, Instruction::RecordTypeId { .. })), 1,
            "one nominal-id read per match");
        // Binds are TYPED RecordGets, not the dynamic accessor.
        assert!(count_in_fns(&cs, |i| matches!(i, Instruction::RecordGet { .. })) >= 2);
        assert_eq!(count_in_fns(&cs, |i| matches!(i,
            Instruction::PrimOp { op: Operator::RecordGetDyn, .. })), 0);
        // N-ary phi at the merge (both arms).
        assert!(cs.functions.values().flat_map(instrs_of).any(|i| matches!(i,
            Instruction::Phi { incoming, .. } if incoming.len() == 2)));
    }

    #[test]
    fn statically_exhaustive_match_emits_no_matchfail() {
        let (cs, _) = lower_source(&format!("{SHAPE}\n\
            (def area (fn [s@Shape] (match s (Circle [r] r) (Rect [w h] w))))"));
        assert_eq!(count_in_fns(&cs, |i| matches!(i, Instruction::MatchFail { .. })), 0,
            "coverage was proven at compile time — no runtime fallthrough");
        // And only ONE Eq test: the last arm is unconditional.
        assert_eq!(count_in_fns(&cs, |i| matches!(i,
            Instruction::PrimOp { op: Operator::Eq, .. })), 1);
    }

    #[test]
    fn untyped_scrutinee_match_emits_the_runtime_fallthrough() {
        let (cs, _) = lower_source(&format!("{SHAPE}\n\
            (def f (fn [s] (match s (Circle [r] r))))"));
        assert_eq!(count_in_fns(&cs, |i| matches!(i, Instruction::MatchFail { .. })), 1);
    }

    #[test]
    fn catch_all_suppresses_the_fallthrough_error() {
        let (cs, _) = lower_source(&format!("{SHAPE}\n\
            (def f (fn [s] (match s (Circle [r] r) (_ 0))))"));
        assert_eq!(count_in_fns(&cs, |i| matches!(i, Instruction::MatchFail { .. })), 0);
    }
}

/// Phase P commit 1: defprotocol registration.
#[cfg(test)]
mod defprotocol_tests {
    use super::*;
    use crate::ir::method_table::MethodKind;

    fn lower_source(src: &str) -> Result<(CompilationState, Namespaces)> {
        let tokens = crate::lexer::tokenize(src)?;
        let mut cs = CompilationState::new();
        let mut nss = Namespaces::new_default();
        let ast = crate::parser::parse(&tokens[..], &nss)?;
        IrLoweringContext::new(&mut cs, &mut nss).lower_program(&ast)?;
        Ok((cs, nss))
    }

    #[test]
    fn defprotocol_registers_the_type_and_its_method_entries() {
        let (_, nss) = lower_source(
            "(defprotocol Show (show [x] String) (describe [x y@Int]))").unwrap();

        // Type position: Show resolves to a Protocol type.
        let ty = nss.resolve_type("Show").expect("Show must resolve as a type");
        assert!(matches!(ty, Type::Protocol(..)));

        // Each declared method has an entry with the declared signature.
        let (_, show) = nss.resolve_method("", "show").expect("show must have a method entry");
        assert!(matches!(show.kind, MethodKind::Protocol(_)));
        assert_eq!(show.sig.params, vec![Type::Any]);
        assert_eq!(show.sig.return_type, Type::String);
        assert!(show.impls.is_empty(), "no impls until extend-type");
        assert_eq!(show.fallback, None, "no stub until Phase P commit 4");

        let (_, describe) = nss.resolve_method("", "describe").expect("describe entry");
        assert_eq!(describe.sig.params, vec![Type::Any, Type::Int], "param annotations are read");
        assert_eq!(describe.sig.return_type, Type::Any, "omitted return type is Any");
    }

    #[test]
    fn duplicate_method_declaration_in_one_namespace_errors() {
        // Two protocols declaring `area` in the same namespace: the sig is
        // single-valued, the second must fail loudly (§14.3).
        let err = lower_source(
            "(defprotocol A (area [x])) (defprotocol B (area [x]))")
            .err().expect("must fail").to_string();
        assert!(err.contains("already declared"), "got: {err}");
        assert!(err.contains("another protocol"), "got: {err}");
    }

    #[test]
    fn protocol_method_shadowing_a_builtin_operator_errors() {
        // `+` has a core operator entry; declaring it as a protocol method in
        // user is a defs-level insertion under a DIFFERENT SymbolId (user/+),
        // so it must NOT collide — but declaring the same method twice in the
        // same ns does. Pin both directions.
        let ok = lower_source("(defprotocol Arith2 (plus [a b]))");
        assert!(ok.is_ok());
        // Same name twice within one protocol is the same-ns collision.
        let err = lower_source("(defprotocol P (m [x]) (m [y]))").err().expect("must fail").to_string();
        assert!(err.contains("already declared"), "got: {err}");
    }

    #[test]
    fn protocol_methods_are_namespace_scoped_symbols() {
        // a/area and b/area are distinct entries by construction (MethodId =
        // SymbolId): declaring in two namespaces does not collide.
        let (_, nss) = lower_source(
            "(in-ns a) (defprotocol P (area [x])) (in-ns b) (defprotocol Q (area [x]))").unwrap();
        assert!(nss.resolve_method("a", "area").is_some());
        assert!(nss.resolve_method("b", "area").is_some());
        let (ida, _) = nss.resolve_method("a", "area").unwrap();
        let (idb, _) = nss.resolve_method("b", "area").unwrap();
        assert_ne!(ida, idb);
    }
}

/// Phase P commit 5: parametric protocols — type variables in declared sigs,
/// bound at extend-type.
#[cfg(test)]
mod parametric_protocol_tests {
    use super::*;
    use crate::ir::namespaces::TypeDef;

    fn lower_source(src: &str) -> Result<(CompilationState, Namespaces)> {
        let tokens = crate::lexer::tokenize(src)?;
        let mut cs = CompilationState::new();
        let mut nss = Namespaces::new_default();
        let ast = crate::parser::parse(&tokens[..], &nss)?;
        IrLoweringContext::new(&mut cs, &mut nss).lower_program(&ast)?;
        Ok((cs, nss))
    }

    const SEQ: &str = "(defprotocol (Seq2 T) (first2 [s] (? T)) (rest2 [s] (Seq2 T)))";

    #[test]
    fn parametric_defprotocol_registers_params_and_var_sigs() {
        let (_, nss) = lower_source(SEQ).unwrap();
        let Some(Type::Protocol(tid, args)) = nss.resolve_type("Seq2") else {
            panic!("Seq2 must resolve to a protocol type");
        };
        assert!(args.is_empty(), "a bare reference carries no args");
        let Some(TypeDef::Protocol { params, .. }) = nss.type_def(tid) else {
            panic!("type def must be a protocol");
        };
        assert_eq!(params, &["T".to_string()]);

        // The declared sigs keep the type variable — substitution is
        // extend-type's job, per impl.
        let (_, first2) = nss.resolve_method("", "first2").unwrap();
        assert_eq!(first2.sig.return_type,
            Type::Union(vec![Type::Nil, Type::Var("T".into())]),
            "(? T) must stay a raw union holding the var, not join to Any");
        let (_, rest2) = nss.resolve_method("", "rest2").unwrap();
        assert_eq!(rest2.sig.return_type, Type::Protocol(tid, vec![Type::Var("T".into())]));
    }

    #[test]
    fn type_vars_scope_only_over_the_declaration() {
        let err = lower_source(&format!("{SEQ} (def f (fn [x@T] x))"))
            .err().expect("T must not leak past the defprotocol").to_string();
        assert!(err.contains("T not found"), "got: {err}");
    }

    #[test]
    fn parametric_name_form_is_validated() {
        let err = lower_source("(defprotocol (P T T) (m [x]))").err().unwrap().to_string();
        assert!(err.contains("duplicate type parameter"), "got: {err}");
        let err = lower_source("(defprotocol (P) (m [x]))").err().unwrap().to_string();
        assert!(err.contains("at least one type variable"), "got: {err}");
    }

    #[test]
    fn extend_type_binds_vars_and_registers_ground_sigs() {
        let src = format!("(deftype Cnt [n@Int]) {SEQ} \
            (extend-type Cnt (Seq2 Int) (first2 [c] (.n c)) (rest2 [c] (Cnt (- (.n c) 1))))");
        let (_, nss) = lower_source(&src).unwrap();
        let Some(Type::Protocol(tid, _)) = nss.resolve_type("Seq2") else { panic!() };

        let (_, first2) = nss.resolve_method("", "first2").unwrap();
        assert_eq!(first2.impls.len(), 1);
        let mi = &first2.impls[0];
        assert!(matches!(mi.dispatch[0], Type::Record { .. }));
        assert_eq!(mi.return_type.ty, Type::Union(vec![Type::Int, Type::Nil]),
            "(? T) with T ↦ Int must register as Int | Nil");

        let (_, rest2) = nss.resolve_method("", "rest2").unwrap();
        assert_eq!(rest2.impls[0].return_type.ty, Type::Protocol(tid, vec![Type::Int]),
            "(Seq2 T) with T ↦ Int must register as (Seq2 Int)");
    }

    #[test]
    fn extend_type_arity_checks_protocol_type_args() {
        let base = format!("(deftype Cnt [n@Int]) {SEQ} (defprotocol Show2 (show2 [x]))");
        // Bare parametric protocol: nothing to bind T against.
        let err = lower_source(&format!("{base} (extend-type Cnt Seq2 (first2 [c] 1))"))
            .err().unwrap().to_string();
        assert!(err.contains("takes 1 type argument"), "bare parametric: {err}");
        // Over-applied.
        let err = lower_source(&format!("{base} (extend-type Cnt (Seq2 Int Int) (first2 [c] 1))"))
            .err().unwrap().to_string();
        assert!(err.contains("takes 1 type argument"), "over-applied: {err}");
        // Args on a non-parametric protocol.
        let err = lower_source(&format!("{base} (extend-type Cnt (Show2 Int) (show2 [c] 1))"))
            .err().unwrap().to_string();
        assert!(err.contains("takes 0 type argument"), "non-parametric with args: {err}");
    }

    #[test]
    fn parametric_head_ends_the_previous_impl_group() {
        // group_is_impl must hand control back at the SECOND protocol head —
        // both heads and impls are lists now.
        let src = format!("(deftype Cnt [n@Int]) {SEQ} (defprotocol Show2 (show2 [x])) \
            (extend-type Cnt (Seq2 Int) (first2 [c] (.n c)) (rest2 [c] c) Show2 (show2 [c] \"c\"))");
        let (_, nss) = lower_source(&src).unwrap();
        assert_eq!(nss.resolve_method("", "first2").unwrap().1.impls.len(), 1);
        assert_eq!(nss.resolve_method("", "show2").unwrap().1.impls.len(), 1);
    }
}

/// Phase P commit 2: extend-type impl registration.
#[cfg(test)]
mod extend_type_tests {
    use super::*;
    use crate::ir::method_table::MethodBody;

    fn lower_source(src: &str) -> Result<(CompilationState, Namespaces)> {
        let tokens = crate::lexer::tokenize(src)?;
        let mut cs = CompilationState::new();
        let mut nss = Namespaces::new_default();
        let ast = crate::parser::parse(&tokens[..], &nss)?;
        IrLoweringContext::new(&mut cs, &mut nss).lower_program(&ast)?;
        Ok((cs, nss))
    }

    const SETUP: &str = "(deftype Point [x@Int y@Int]) (defprotocol Show (show [s] String))";

    #[test]
    fn extend_type_registers_a_function_impl_with_the_right_dispatch() {
        let (cs, nss) = lower_source(&format!("{SETUP} (extend-type Point Show (show [p] \"pt\"))")).unwrap();
        let (_, entry) = nss.resolve_method("", "show").unwrap();
        assert_eq!(entry.impls.len(), 1);
        let mi = &entry.impls[0];
        assert!(matches!(mi.dispatch[0], Type::Record { .. }), "dispatch[0] is the impl type");
        let MethodBody::Function(fid) = mi.body else { panic!("impl body must be Function") };
        // The impl lambda exists and its first param is typed with the impl type
        // (via the synthesized annotation) — what makes bodies fully typed.
        let f = cs.functions.get(&fid).expect("impl function must exist");
        assert!(matches!(f.params[0].ty(), Type::Record { .. }),
            "impl receiver must be typed as the implementing record");
    }

    #[test]
    fn extend_type_resolution_picks_the_registered_impl() {
        let (_, nss) = lower_source(&format!("{SETUP} (extend-type Point Show (show [p] \"pt\"))")).unwrap();
        let (_, entry) = nss.resolve_method("", "show").unwrap();
        let point_ty = nss.resolve_type("Point").unwrap();
        assert!(entry.find_impl(&[point_ty]).is_some(), "concrete receiver must resolve");
        assert!(entry.find_impl(&[Type::Int]).is_none(), "unimplemented type must not");
        assert!(entry.find_impl(&[Type::Any]).is_none(), "abstract receiver stays unresolved");
    }

    #[test]
    fn extend_type_re_registration_replaces_last_wins() {
        let (_, nss) = lower_source(&format!(
            "{SETUP} (extend-type Point Show (show [p] \"one\")) (extend-type Point Show (show [p] \"two\"))")).unwrap();
        let (_, entry) = nss.resolve_method("", "show").unwrap();
        assert_eq!(entry.impls.len(), 1, "override must replace, not accumulate");
    }

    #[test]
    fn extend_type_error_paths() {
        let e = lower_source(&format!("{SETUP} (extend-type Point Show (describe [p] 1))"))
            .err().expect("undeclared method must fail").to_string();
        assert!(e.contains("does not declare"), "got: {e}");

        let e = lower_source(&format!("{SETUP} (extend-type Point Show (show [p q] 1))"))
            .err().expect("arity must fail").to_string();
        assert!(e.contains("takes 1 parameters"), "got: {e}");

        let e = lower_source(&format!("{SETUP} (extend-type Nope Show (show [p] 1))"))
            .err().expect("unknown type must fail").to_string();
        assert!(e.contains("unknown type"), "got: {e}");

        let e = lower_source(&format!("{SETUP} (extend-type Point Point (show [p] 1))"))
            .err().expect("non-protocol must fail").to_string();
        assert!(e.contains("not a protocol"), "got: {e}");
    }

    #[test]
    fn extend_type_over_a_ground_type_registers() {
        // Open extension covers builtin types too (the seq-protocol road).
        let (_, nss) = lower_source(
            "(defprotocol Show (show [s] String)) (extend-type Int Show (show [n] \"int\"))").unwrap();
        let (_, entry) = nss.resolve_method("", "show").unwrap();
        assert!(entry.find_impl(&[Type::Int]).is_some());
    }
}

/// SP1 commit 1: occurrence narrowing — a bare-symbol scrutinee of `(if s …)`
/// gets a branch-head `Narrow` def per branch, and branch-body uses resolve to
/// the narrowed SSA through the builder env (new SSA defs, no flow-sensitive
/// inference architecture).
#[cfg(test)]
mod occurrence_narrowing_tests {
    use super::*;
    use crate::ir::abstract_interpreter::AbstractInterpreter;
    use crate::ir::ir_types::{SpecAbi, SsaId};

    fn lower_source(src: &str) -> Result<(CompilationState, Namespaces)> {
        let tokens = crate::lexer::tokenize(src)?;
        let mut cs = CompilationState::new();
        let mut nss = Namespaces::new_default();
        let ast = crate::parser::parse(&tokens[..], &nss)?;
        IrLoweringContext::new(&mut cs, &mut nss).lower_program(&ast)?;
        Ok((cs, nss))
    }

    /// (truthy, dest, value) of every Narrow in the function.
    fn narrows(f: &Function) -> Vec<(bool, SsaId, SsaId)> {
        f.blocks.iter()
            .flat_map(|bb| &bb.instructions)
            .filter_map(|i| match i {
                Instruction::Narrow { dest, value, truthy } =>
                    Some((*truthy, dest.id, *value)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn if_on_a_local_symbol_narrows_both_branches() {
        let (cs, _) = lower_source("(let [s (list 1 2)] (if s (car s) 0))").unwrap();
        let top = cs.functions.get(&FunctionId(0)).unwrap();

        let ns = narrows(top);
        assert_eq!(ns.len(), 2, "one Narrow per branch, got:\n{top}");
        let truthy = ns.iter().find(|(t, ..)| *t).expect("truthy-branch Narrow");
        let falsy = ns.iter().find(|(t, ..)| !*t).expect("falsy-branch Narrow");
        assert_eq!(truthy.2, falsy.2, "both narrow the same scrutinee SSA");

        // The branch body's use is REBOUND: car reads the truthy narrow's
        // dest, not the raw scrutinee.
        let car_arg = top.blocks.iter()
            .flat_map(|bb| &bb.instructions)
            .find_map(|i| match i {
                Instruction::PrimOp { op: Operator::First, args, .. } => Some(args[0]),
                _ => None,
            })
            .expect("car must lower to a First PrimOp");
        assert_eq!(car_arg, truthy.1, "branch-body use must resolve to the narrowed def");
    }

    #[test]
    fn narrowing_does_not_leak_past_the_branch() {
        // The use AFTER the if reads the original binding again.
        let (cs, _) = lower_source("(let [s (list 1 2)] (if s 1 0) (car s))").unwrap();
        let top = cs.functions.get(&FunctionId(0)).unwrap();
        let narrow_dests: Vec<SsaId> = narrows(top).iter().map(|(_, d, _)| *d).collect();
        let car_arg = top.blocks.iter()
            .flat_map(|bb| &bb.instructions)
            .find_map(|i| match i {
                Instruction::PrimOp { op: Operator::First, args, .. } => Some(args[0]),
                _ => None,
            })
            .expect("car must lower to a First PrimOp");
        assert!(!narrow_dests.contains(&car_arg),
            "post-if use must see the original binding, not a branch-scoped narrow");
    }

    #[test]
    fn non_symbol_and_global_scrutinees_are_not_narrowed() {
        // Computed predicate: nothing to rebind.
        let (cs, _) = lower_source("(if (car (list 1)) 1 2)").unwrap();
        assert!(narrows(cs.functions.get(&FunctionId(0)).unwrap()).is_empty());
        // Global scrutinee: every use loads fresh via LoadGlobal — skipped.
        let (cs, _) = lower_source("(def g 5) (if g 1 2)").unwrap();
        assert!(narrows(cs.functions.get(&FunctionId(0)).unwrap()).is_empty());
    }

    #[test]
    fn narrow_dest_types_follow_branch_polarity_through_inference() {
        // s : Union[Int, List(Bottom)] (an if-join of 5 and nil). After
        // forward inference the truthy narrow discharges the nil member to
        // Int; the falsy narrow knows the value IS nil.
        let (mut cs, nss) =
            lower_source("(let [s (if (= 1 1) 5 nil)] (if s (+ s 1) 0))").unwrap();
        let entry = cs.entry_fn_id.expect("entry fn");
        let mut ai = AbstractInterpreter::new(&mut cs, &nss);
        ai.analyze_function(entry, &[], &[], SpecAbi::Canonical).unwrap();

        let top = cs.functions.get(&FunctionId(0)).unwrap();
        let ns = narrows(top);
        // The OUTER if (the join producing s) has no symbol scrutinee; only
        // the inner (if s …) narrows.
        assert_eq!(ns.len(), 2, "got:\n{top}");
        let truthy = ns.iter().find(|(t, ..)| *t).unwrap();
        let falsy = ns.iter().find(|(t, ..)| !*t).unwrap();
        assert_eq!(cs.lookup_ssa_type(&truthy.1), Some(&Type::Int),
            "truthy branch: Union[Int, nil] must discharge to Int");
        assert_eq!(cs.lookup_ssa_type(&falsy.1), Some(&Type::Nil),
            "falsy branch: the scrutinee IS nil");
    }
}

/// SP1 c2: defprotocol ADOPTION of builtin operator entries (the core.tlsp
/// bootstrap). Declaring a method over an operator name converts the entry
/// in place — protocol-kind (which reroutes call sites to MethodCall),
/// declared sig, per-builtin-type Intrinsic rows instead of the seeded
/// all-Any catch-all (so the dynamic tier stays reachable).
#[cfg(test)]
mod protocol_adoption_tests {
    use super::*;
    use crate::ir::method_table::{MethodBody, MethodKind};

    fn lower_source(src: &str) -> Result<(CompilationState, Namespaces)> {
        let tokens = crate::lexer::tokenize(src)?;
        let mut cs = CompilationState::new();
        let mut nss = Namespaces::new_default();
        let ast = crate::parser::parse(&tokens[..], &nss)?;
        IrLoweringContext::new(&mut cs, &mut nss).lower_program(&ast)?;
        Ok((cs, nss))
    }

    #[test]
    fn adoption_converts_the_operator_entry_in_place() {
        let (_, nss) = lower_source(
            "(in-ns core) (defprotocol (Counted T) (count [c] Int))").unwrap();
        let (_, entry) = nss.resolve_method("core", "count").unwrap();
        assert!(matches!(entry.kind, MethodKind::Protocol(_)),
            "adoption must convert the kind — that's what reroutes call sites");
        assert_eq!(entry.sig.return_type, Type::Int, "declared sig replaces the operator sig");
        // Seeded [Any] catch-all replaced by per-builtin rows.
        assert!(entry.impls.len() >= 6, "per-builtin-type rows expected, got {}", entry.impls.len());
        assert!(entry.impls.iter().all(|mi|
                !mi.dispatch.iter().all(|t| *t == Type::Any)),
            "no all-Any catch-all may survive adoption — it starves dynamic dispatch");
        assert!(entry.impls.iter().all(|mi| matches!(mi.body, MethodBody::Intrinsic(Operator::Count))),
            "builtin behavior survives as Intrinsic rows");
        // Concrete builtin receivers resolve; abstract stays Unresolved.
        assert!(entry.find_impl(&[Type::list_of_any()]).is_some());
        assert!(entry.find_impl(&[Type::Nil]).is_some(), "nil-punning row");
        assert!(entry.find_impl(&[Type::Any]).is_none(), "abstract args must reach the dynamic tier");
    }

    #[test]
    fn adoption_leaves_operator_aliases_alone() {
        // `car`/`first` are separate entries for the same operator — adopting
        // `first` must not touch `car`, which keeps its direct PrimOp path.
        let (_, nss) = lower_source(
            "(in-ns core) (defprotocol (Seq T) (first [s] (? T)) (rest [s] (Seq T)))").unwrap();
        let (_, first_e) = nss.resolve_method("core", "first").unwrap();
        assert!(matches!(first_e.kind, MethodKind::Protocol(_)));
        let (_, car_e) = nss.resolve_method("core", "car").unwrap();
        assert!(matches!(car_e.kind, MethodKind::Operator(Operator::First)));
    }

    #[test]
    fn adoption_arity_mismatch_and_double_declaration_error() {
        let e = lower_source("(in-ns core) (defprotocol (P T) (count [c x] Int))")
            .err().expect("arity mismatch must fail").to_string();
        assert!(e.contains("arity"), "got: {e}");

        let e = lower_source(
            "(in-ns core) (defprotocol (A T) (count [c] Int)) (defprotocol (B T) (count [c] Int))")
            .err().expect("protocol-over-protocol must still fail").to_string();
        assert!(e.contains("another protocol"), "got: {e}");
    }
}
