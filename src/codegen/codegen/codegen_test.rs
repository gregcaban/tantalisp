#[cfg(test)]
mod codegen_test {
    use crate::{lexer::tokenize, parser::parse, codegen::CodeGen};
    use crate::{ir::lower_to_ir};
    use anyhow::{anyhow, Result};
    use inkwell::context::Context;

    const DEBUG_MODE: bool = false;

    fn source_to_ir(codegen: &mut CodeGen, source: &str) -> Result<()> {
        let tokens = tokenize(source)?;
        let ast = parse(&tokens)?;
        let mut ns = std::mem::take(&mut codegen.namespace)
            .ok_or(anyhow!("codegen with empty namespace!"))?;
        lower_to_ir(&mut ns, &ast, DEBUG_MODE)?;
        codegen.namespace = Some(ns);
        Ok(())
    }

    /// Compile and evaluate a single expression, assert the display output.
    fn assert_result(source: &str, expected: &str) {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, source).unwrap_or_else(|e| panic!("failed to lower: {}\n  source: {}", e, source));
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "compile failed: {:?}\n  source: {}", result.err(), source);
        assert_eq!(result.unwrap(), expected, "\n  source: {}", source);
    }

    // ============================================================================
    // Basic Scalar Tests
    // ============================================================================

    #[test]
    fn test_scalar_int_expr() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "42").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "42");
    }

    #[test]
    fn test_bool_expr() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, ":false").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), ":false");

        source_to_ir(&mut codegen, ":true").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), ":true");
    }

    #[test]
    fn test_nil_literal() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "nil").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "nil failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "nil");
    }

    #[test]
    fn test_nil_in_if() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        // nil is falsy
        source_to_ir(&mut codegen, "(if nil 1 2)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "nil in if failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "2");
    }

    #[test]
    fn test_println_returns_nil() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(println 42)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "println failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "nil");
    }

    // ============================================================================
    // Arithmetic Operations
    // ============================================================================

    #[test]
    fn test_integer_math() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(+ 41 1)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "42");
    }

    #[test]
    fn test_jit_integer_math() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(+ 40 2)").expect("failed to parse");
        match codegen.repl_compile() {
            Ok(result) => assert_eq!("42", result),
            Err(e) => panic!("Error: {}", e),
        }

        source_to_ir(&mut codegen, "((fn [x y] (+ x y)) 41 1)").expect("failed to parse");
        let result = codegen.repl_compile().unwrap();
        assert_eq!("42", result);
    }

    #[test]
    fn test_nested_arithmetic() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(+ (* 4 10) 2)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "42");
    }

    // ============================================================================
    // Comparison Operators
    // ============================================================================

    #[test]
    fn test_eq_operator() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(= 1 1)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(
            result.is_ok(),
            "Failed to evaluate (= 1 1): {:?}",
            result.err()
        );
        assert_eq!(result.unwrap(), ":true");

        source_to_ir(&mut codegen, "(= 1 2)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(
            result.is_ok(),
            "Failed to evaluate (= 1 2): {:?}",
            result.err()
        );
        assert_eq!(result.unwrap(), ":false");
    }

    #[test]
    fn test_ne_operator() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(!= 1 2)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), ":true");

        source_to_ir(&mut codegen, "(!= 1 1)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), ":false");
    }

    #[test]
    fn test_lt_operator() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(< 1 2)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), ":true");

        source_to_ir(&mut codegen, "(< 2 1)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), ":false");
    }

    #[test]
    fn test_gt_operator() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(> 2 1)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), ":true");

        source_to_ir(&mut codegen, "(> 1 2)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), ":false");
    }

    #[test]
    fn test_le_operator() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(<= 1 2)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), ":true");

        source_to_ir(&mut codegen, "(<= 1 1)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), ":true");

        source_to_ir(&mut codegen, "(<= 2 1)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), ":false");
    }

    #[test]
    fn test_ge_operator() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(>= 2 1)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), ":true");

        source_to_ir(&mut codegen, "(>= 1 1)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), ":true");

        source_to_ir(&mut codegen, "(>= 1 2)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), ":false");
    }

    // ============================================================================
    // If Expressions
    // ============================================================================

    #[test]
    fn test_if_true_branch() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(if (= 1 1) 42 1)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "Failed to evaluate if: {:?}", result.err());
        assert_eq!(result.unwrap(), "42");
    }

    #[test]
    fn test_if_false_branch() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(if (= 3 1) 1 42)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "Failed to evaluate if: {:?}", result.err());
        assert_eq!(result.unwrap(), "42");
    }

    // ============================================================================
    // Global Variables (REPL persistence)
    // ============================================================================

    #[test]
    fn test_repl_global_variables() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(def x 42)").expect("failed to parse");
        let result1 = codegen.repl_compile();
        assert!(result1.is_ok(), "Failed to define x: {:?}", result1.err());
        assert_eq!(result1.unwrap(), "42");

        source_to_ir(&mut codegen, "x").expect("failed to parse");
        let result2 = codegen.repl_compile();
        assert!(result2.is_ok(), "Failed to read x: {:?}", result2.err());
        assert_eq!(result2.unwrap(), "42");
    }

    #[test]
    fn test_repl_int_math_with_globals() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(def x 40) (+ x 2)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "Failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "42");
    }

    #[test]
    fn test_repl_lambda_with_globals() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(
            &mut codegen,
            "(def x 40) (def f (fn [y] (* y 10))) (f (+ 2 x))",
        )
        .expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "Failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "420");
    }

    #[test]
    fn test_repl_inc_fn_def_should_work() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(def inc (fn [x] (+ x 1)))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "Failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "#<lambda>");
    }

    #[test]
    fn test_repl_inc_fn_def_and_call_should_work_across_repl_lines_if_first_line_made_a_call() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(def inc (fn [x] (+ x 1)))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "Failed: {:?}", result.err());

        source_to_ir(&mut codegen, "(inc 1)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(
            result.is_ok(),
            "Failed to evaluate inc(1): {:?}",
            result.err()
        );
        assert_eq!(result.unwrap(), "2");
    }

    #[test]
    fn test_repl_multiple_functions_work_across_repl_lines() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(def inc (fn [x] (+ x 1)))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "Failed: {:?}", result.err());

        source_to_ir(&mut codegen, "(def dec (fn [x] (- x 1)))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "Failed: {:?}", result.err());

        source_to_ir(&mut codegen, "(dec 43)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(
            result.is_ok(),
            "Failed to evaluate inc(1): {:?}",
            result.err()
        );
        assert_eq!(result.unwrap(), "42");

        source_to_ir(&mut codegen, "(inc 1)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(
            result.is_ok(),
            "Failed to evaluate inc(1): {:?}",
            result.err()
        );
        assert_eq!(result.unwrap(), "2");

        source_to_ir(&mut codegen, "(dec (inc 2))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(
            result.is_ok(),
            "Failed to evaluate inc(1): {:?}",
            result.err()
        );
        assert_eq!(result.unwrap(), "2");
    }

    #[test]
    fn test_repl_inc_fn_def_and_call_should_work_across_repl_lines() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, true);

        source_to_ir(&mut codegen, "(def inc (fn [x] (+ x 1)))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "Failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "#<lambda>");

        source_to_ir(&mut codegen, "(inc 1)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(
            result.is_ok(),
            "Failed to evaluate inc(1): {:?}",
            result.err()
        );
        assert_eq!(result.unwrap(), "2");
    }

    // ============================================================================
    // Lambda and Recursion
    // ============================================================================

    #[test]
    fn test_single_line_fibonacci_recursive() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(
            &mut codegen,
            "(def fib (fn [x] (if (<= x 1) 1 (+ (fib (- x 1)) (fib (- x 2)))))) (fib 5)",
        )
        .expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "Failed to define fib: {:?}", result.err());
        assert_eq!(result.unwrap(), "8")
    }

    #[test]
    fn test_single_line_fibonacci_non_recursive() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(
            &mut codegen,
            "(def fib (fn [x] (if (<= x 1) 1 (+ (fib (- x 1)) (fib (- x 2)))))) (fib 1)",
        )
        .expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "Failed to define fib: {:?}", result.err());
        assert_eq!(result.unwrap(), "1")
    }

    #[test]
    fn test_fibonacci_recursive_single_step() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(
            &mut codegen,
            "(def fib (fn [x] (if (<= x 1) 1 (+ (fib (- x 1)) (fib (- x 2))))))",
        )
        .expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "Failed to define fib: {:?}", result.err());

        source_to_ir(&mut codegen, "(fib 1)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(
            result.is_ok(),
            "Failed to evaluate fib(1): {:?}",
            result.err()
        );
        assert_eq!(result.unwrap(), "1");
    }

    #[test]
    fn test_fibonacci_recursive() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(
            &mut codegen,
            "(def fib (fn [x] (if (<= x 1) 1 (+ (fib (- x 1)) (fib (- x 2))))))",
        )
        .expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "Failed to define fib: {:?}", result.err());

        source_to_ir(&mut codegen, "(fib 1)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(
            result.is_ok(),
            "Failed to evaluate fib(1): {:?}",
            result.err()
        );
        assert_eq!(result.unwrap(), "1");

        source_to_ir(&mut codegen, "(fib 2)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(
            result.is_ok(),
            "Failed to evaluate fib(2): {:?}",
            result.err()
        );
        assert_eq!(result.unwrap(), "2");

        source_to_ir(&mut codegen, "(fib 5)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(
            result.is_ok(),
            "Failed to evaluate fib(5): {:?}",
            result.err()
        );
        assert_eq!(result.unwrap(), "8");

        source_to_ir(&mut codegen, "(fib 10)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(
            result.is_ok(),
            "Failed to evaluate fib(10): {:?}",
            result.err()
        );
        assert_eq!(result.unwrap(), "89");
    }

    // ============================================================================
    // Truthy/Falsy Semantics
    // ============================================================================

    #[test]
    fn test_truthy_nil_is_falsy() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(if '() 1 2)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "2");
    }

    #[test]
    fn test_truthy_false_is_falsy() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(if :false 1 2)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "2");
    }

    #[test]
    fn test_truthy_true_is_truthy() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(if :true 1 2)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "1");
    }

    #[test]
    fn test_truthy_integer_is_truthy() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(if 0 1 2)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "1");

        source_to_ir(&mut codegen, "(if 42 1 2)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "1");
    }

    #[test]
    fn test_truthy_list_is_truthy() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(if (list 1 2) 42 99)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "42");
    }

    #[test]
    fn test_truthy_lambda_is_truthy() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(if (fn [x] x) 1 2)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "1");
    }

    #[test]
    fn test_truthy_comparison_result() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(if (= 1 1) 42 99)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "42");
    }

    // ============================================================================
    // Do (multi-expression sequencing)
    // ============================================================================

    #[test]
    fn test_do_returns_last() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(do 1 2 3)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "do failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "3");
    }

    #[test]
    fn test_do_single_expr() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(do 42)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "do single failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "42");
    }

    #[test]
    fn test_do_with_expressions() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(do (+ 1 2) (+ 3 4) (+ 5 6))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "do exprs failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "11");
    }

    #[test]
    fn test_do_empty() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(do)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "do empty failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "nil");
    }

    #[test]
    fn test_do_in_if_branch() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(if :true (do 1 2 42) 0)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "do in if failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "42");
    }

    #[test]
    fn test_do_in_if_else() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(if :false (do 1 2) (do 3 4 99))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "do in if else failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "99");
    }

    #[test]
    fn test_do_with_def() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(do (def x 10) (def y 20) (+ x y))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "do with def failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "30");
    }

    #[test]
    fn test_do_nested() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(do (do 1 2) (do 3 4))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "nested do failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "4");
    }

    // ============================================================================
    // Multi-body fn
    // ============================================================================

    #[test]
    fn test_fn_multi_body_returns_last() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(def f (fn [x] (+ x 1) (+ x 2)))").expect("failed to parse");
        codegen.repl_compile().expect("def failed");

        source_to_ir(&mut codegen, "(f 10)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "multi-body fn failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "12");
    }

    #[test]
    fn test_fn_multi_body_with_def() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(def f (fn [] (def a 10) (def b 20) (+ a b)))").expect("failed to parse");
        codegen.repl_compile().expect("def failed");

        source_to_ir(&mut codegen, "(f)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "multi-body fn with def failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "30");
    }

    #[test]
    fn test_fn_single_body_still_works() {
        // Regression: single-body fn must still work
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(def inc (fn [x] (+ x 1)))").expect("failed to parse");
        codegen.repl_compile().expect("def failed");

        source_to_ir(&mut codegen, "(inc 41)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "single-body fn failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "42");
    }

    #[test]
    fn test_fn_multi_body_inline_call() {
        // Call multi-body lambda directly without def
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "((fn [x] (+ x 1) (+ x 2) (+ x 3)) 10)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "inline multi-body fn failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "13");
    }

    // ============================================================================
    // Let (local bindings)
    // ============================================================================

    #[test]
    fn test_let_single_binding() {
        assert_result("(let [x 42] x)", "42");
    }

    #[test]
    fn test_let_multi_binding() {
        assert_result("(let [x 1 y 2] (+ x y))", "3");
    }

    #[test]
    fn test_let_sequential_binding() {
        // y sees x
        assert_result("(let [x 10 y (+ x 1)] y)", "11");
    }

    #[test]
    fn test_let_body_multi_expr() {
        assert_result("(let [x 1] (+ x 1) (+ x 2))", "3");
    }

    #[test]
    fn test_let_nested() {
        assert_result("(let [x 1] (let [y 2] (+ x y)))", "3");
    }

    #[test]
    fn test_let_shadows_outer() {
        assert_result("(let [x 1] (let [x 2] x))", "2");
    }

    #[test]
    fn test_let_with_fn() {
        assert_result("(let [inc (fn [x] (+ x 1))] (inc 41))", "42");
    }

    #[test]
    fn test_let_in_fn() {
        assert_result("(def f (fn [a b] (let [sum (+ a b)] (* sum 2)))) (f 3 4)", "14");
    }

    // ============================================================================
    // List Operations
    // ============================================================================

    #[test]
    fn test_list_fn() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(list 1 2 3)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "(1 2 3)");
    }

    #[test]
    fn test_nested_list_fn() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(list 1 (list 2 3) 4)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "(1 (2 3) 4)");
    }

    #[test]
    fn test_list_head() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(car (list 1 2 3))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "1");
    }

    #[test]
    fn test_list_tail() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(cdr (list 1 2 3))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "(2 3)");
    }

    #[test]
    fn test_list_cons() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(cons 1 (list 2 3))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "(1 2 3)");
    }

    #[test]
    fn test_cons_onto_nil() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(cons 1 '())").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "(1)");
    }

    #[test]
    fn test_quoted_empty_list() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "'()").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "nil");
    }

    #[test]
    fn test_phi_node_dominance_in_filter() {
        // This test demonstrates the phi node dominance violation bug using a simplified filter.
        //
        // Filter has this structure:
        //   (if lst
        //     (if (pred (car lst)) (cons ...) (filter ...))  ; returns BoxedLispVal from calls
        //     '())                                            ; returns List (nil)
        //
        // This creates a phi node in the outer merge block:
        //   bb_outer_merge: %result = phi [(%recursive_call, bb_then), (%nil, bb_else)]
        //
        // The bug: optimizer tries to "release %nil" in bb_outer_merge, but %nil
        // is only defined in bb_else, violating dominance on the bb_then path.

        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        // Define a simple filter function
        source_to_ir(
            &mut codegen,
            "(def filter (fn [pred lst] \
           (if lst \
             (if (pred (car lst)) \
               (cons (car lst) (filter pred (cdr lst))) \
               (filter pred (cdr lst))) \
             '())))",
        )
        .expect("failed to parse");
        let result = codegen.repl_compile();

        assert!(
            result.is_ok(),
            "Filter definition failed - phi dominance violation: {:?}",
            result.err()
        );
    }

    fn load_prelude(codegen: &mut CodeGen) {
        let prelude = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("prelude.tlsp")
        ).expect("failed to read prelude.tlsp");
        source_to_ir(codegen, &prelude).expect("failed to parse prelude");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "Prelude loading failed: {:?}", result.err());
    }

    #[test]
    fn test_load_prelude() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        load_prelude(&mut codegen);
    }

    #[test]
    fn test_prelude_length() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        load_prelude(&mut codegen);

        source_to_ir(&mut codegen, "(length (list 1 2 3))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "length call failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "3");
    }

    #[test]
    fn test_prelude_any() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        load_prelude(&mut codegen);

        source_to_ir(&mut codegen, "(any (fn [x] (> x 3)) (list 1 2 3 4 5))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "any call failed: {:?}", result.err());
        assert_eq!(result.unwrap(), ":true");
    }

    #[test]
    fn test_prelude_all() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        load_prelude(&mut codegen);

        source_to_ir(&mut codegen, "(all (fn [x] (> x 0)) (list 1 2 3))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "all call failed: {:?}", result.err());
        assert_eq!(result.unwrap(), ":true");
    }

    #[test]
    fn test_prelude_map() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        load_prelude(&mut codegen);

        source_to_ir(&mut codegen, "(length (map (fn [x] (* x 2)) (list 1 2 3)))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "map call failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "3");
    }

    #[test]
    fn test_prelude_filter() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        load_prelude(&mut codegen);

        source_to_ir(&mut codegen, "(length (filter (fn [x] (> x 2)) (list 1 2 3 4 5)))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "filter call failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "3");
    }

    #[test]
    #[ignore] // sum passes builtin `+` as first-class value to reduce, not yet supported
    fn test_prelude_reduce_sum() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        load_prelude(&mut codegen);

        source_to_ir(&mut codegen, "(sum (list 1 2 3 4 5))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "sum call failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "15");
    }

    #[test]
    fn test_prelude_range() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        load_prelude(&mut codegen);

        source_to_ir(&mut codegen, "(length (range 5))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "range call failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "5");
    }

    #[test]
    fn test_prelude_reverse() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        load_prelude(&mut codegen);

        source_to_ir(&mut codegen, "(reverse (list 1 2 3))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "reverse failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "(3 2 1)");
    }

    #[test]
    fn test_prelude_reverse_single() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        load_prelude(&mut codegen);

        source_to_ir(&mut codegen, "(reverse (list 1))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "reverse single failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "(1)");
    }

    #[test]
    fn test_prelude_concat() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        load_prelude(&mut codegen);

        source_to_ir(&mut codegen, "(concat (list 1 2) (list 3 4) (list 5))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "concat failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "(1 2 3 4 5)");
    }

    #[test]
    fn test_prelude_concat_empty() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        load_prelude(&mut codegen);

        source_to_ir(&mut codegen, "(concat '())").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "concat empty failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "nil");
    }

    #[test]
    fn test_fn_not_corrupted_after_map_monomorphization() {
        // Regression: (map inc ...) was narrowing inc's global type from (Any)->Int
        // to (BoxedLispVal)->Int, causing subsequent (inc 2) to fail with
        // "parameter 0 incompatible types"
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        load_prelude(&mut codegen);

        // Line 1: define inc
        source_to_ir(&mut codegen, "(def inc (fn [x] (+ x 1)))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "def inc failed: {:?}", result.err());

        // Line 2: use inc in map (triggers monomorphization)
        source_to_ir(&mut codegen, "(map inc (range 5))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "map inc failed: {:?}", result.err());

        // Line 3: call inc directly — must still work
        source_to_ir(&mut codegen, "(inc 2)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "inc 2 failed after map: {:?}", result.err());
        assert_eq!(result.unwrap(), "3");
    }

    #[test]
    fn test_hof_different_fn_args_get_separate_clones() {
        // Regression: specialization_cache key didn't include param_fn_ids,
        // so (map dec ...) and (map inc ...) reused the same clone — the second
        // call would silently use the first function's body.
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        load_prelude(&mut codegen);

        source_to_ir(&mut codegen, "(def dec (fn [x] (- x 1)))").expect("failed to parse");
        codegen.repl_compile().expect("def dec failed");

        source_to_ir(&mut codegen, "(def inc (fn [x] (+ x 1)))").expect("failed to parse");
        codegen.repl_compile().expect("def inc failed");

        // map with dec
        source_to_ir(&mut codegen, "(map dec (list 10 20 30))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "map dec failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "(9 19 29)");

        // map with inc — must NOT reuse the dec clone
        source_to_ir(&mut codegen, "(map inc (list 10 20 30))").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "map inc failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "(11 21 31)");
    }

    // ============================================================================
    // Indirect calls — function identity lost at compile time
    // These test the emit_call indirect path (not DirectCall via monomorphization)
    // ============================================================================

    #[test]
    fn test_indirect_call_phi_selects_function() {
        // Function identity lost through phi node:
        // (if cond inc dec) merges two function identities
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen,
            "(def inc (fn [x] (+ x 1))) \
             (def dec (fn [x] (- x 1))) \
             (def f (if :true inc dec)) \
             (f 10)"
        ).expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "indirect call via phi failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "11");
    }

    #[test]
    fn test_indirect_call_phi_selects_other_branch() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen,
            "(def inc (fn [x] (+ x 1))) \
             (def dec (fn [x] (- x 1))) \
             (def f (if :false inc dec)) \
             (f 10)"
        ).expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "indirect call via phi failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "9");
    }

    #[test]
    fn test_indirect_call_function_returned_from_function() {
        // Function returned from another function — identity lost
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen,
            "(def make-adder (fn [n] (fn [x] (+ x n)))) \
             (def add5 (make-adder 5)) \
             (add5 10)"
        ).expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "indirect call via returned fn failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "15");
    }

    #[test]
    fn test_indirect_call_cross_line() {
        // Function defined on one line, called indirectly on next
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen, "(def inc (fn [x] (+ x 1)))").expect("failed to parse");
        codegen.repl_compile().expect("def inc failed");

        // Wrap in identity function to force indirect call
        source_to_ir(&mut codegen, "(def apply-fn (fn [f x] (f x)))").expect("failed to parse");
        codegen.repl_compile().expect("def apply-fn failed");

        source_to_ir(&mut codegen, "(apply-fn inc 41)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "indirect call cross-line failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "42");
    }

    #[test]
    fn test_dispatch_cache_populated_on_indirect_call() {
        // Test that dispatch cache is populated when function identity is lost.
        // Use phi node to lose identity: (if cond inc dec) returns a function
        // whose identity can't be resolved at compile time.
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen,
            "(def inc (fn [x] (+ x 1))) \
             (def dec (fn [x] (- x 1))) \
             (def pick (fn [flag] (if flag inc dec))) \
             ((pick :true) 41)"
        ).expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "dispatch cache test failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "42");

        // The dispatch cache should have an entry after the indirect call
        let cache = unsafe { &*codegen.dispatch_cache };
        assert!(!cache.cache.is_empty(), "dispatch cache should be populated after indirect call");
    }

    #[test]
    fn test_runtime_specialization_compiles_on_demand() {
        // Functions are NOT pre-compiled as all-Any. The runtime_specialize_and_call
        // callback compiles them lazily on first indirect call.
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        // map calls f indirectly — no pre-compiled all-Any clone exists
        source_to_ir(&mut codegen,
            "(def double (fn [x] (* x 2))) \
             (def apply-fn (fn [f x] (f x))) \
             (apply-fn double 21)"
        ).expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "runtime specialization failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "42");
    }

    #[test]
    fn test_closure_captures_not_freed_on_repeated_calls() {
        // Regression: LoadCapture results were being released by the refcount
        // optimizer, decrementing captured values on every call. After enough
        // calls, the captured value's refcount hit zero and was freed.
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);

        source_to_ir(&mut codegen,
            "(def comp (fn [f g] (fn [x] (f (g x))))) \
             (def inc (fn [x] (+ x 1))) \
             (def double-inc (comp inc inc)) \
             (double-inc (double-inc (double-inc 0)))"
        ).expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "repeated closure calls failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "6");
    }

    // ============================================================================
    // Vector Tests
    // ============================================================================

    #[test]
    fn test_vector_literal() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "[1 2 3]").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "vector literal failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "[1 2 3]");
    }

    #[test]
    fn test_vector_empty() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "[]").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "empty vector failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "[]");
    }

    #[test]
    fn test_vector_nth() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(nth [10 20 30] 1)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "nth failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "20");
    }

    #[test]
    fn test_vector_count() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(count [1 2 3 4 5])").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "vector count failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "5");
    }

    #[test]
    fn test_vector_assoc() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(assoc [1 2 3] 0 99)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "vector set failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "[99 2 3]");
    }

    #[test]
    fn test_vector_conj() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(conj [1 2 3] 4)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "vector push failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "[1 2 3 4]");
    }

    // ============================================================================
    // Map Tests
    // ============================================================================

    #[test]
    fn test_map_literal() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "{1 2 3 4}").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "map literal failed: {:?}", result.err());
        // Map ordering is not guaranteed, so just check it contains the right elements
        let s = result.unwrap();
        assert!(s.starts_with("{") && s.ends_with("}"));
        assert!(s.contains("1 2"));
        assert!(s.contains("3 4"));
    }

    #[test]
    fn test_map_get() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(get {1 10 2 20 3 30} 2)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "map get failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "20");
    }

    #[test]
    fn test_map_assoc() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(get (assoc {1 10} 2 20) 2)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "map assoc failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "20");
    }

    #[test]
    fn test_map_contains() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(contains? {1 10 2 20} 1)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "map contains? failed: {:?}", result.err());
        assert_eq!(result.unwrap(), ":true");
    }

    #[test]
    fn test_map_contains_missing() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(contains? {1 10 2 20} 99)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "map contains? missing failed: {:?}", result.err());
        assert_eq!(result.unwrap(), ":false");
    }

    #[test]
    fn test_map_count() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(count {1 10 2 20 3 30})").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "map count failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "3");
    }

    // ============================================================================
    // Set Tests
    // ============================================================================

    #[test]
    fn test_set_literal() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "#{1 2 3}").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "set literal failed: {:?}", result.err());
        let s = result.unwrap();
        assert!(s.starts_with("#{") && s.ends_with("}"));
        assert!(s.contains("1"));
        assert!(s.contains("2"));
        assert!(s.contains("3"));
    }

    #[test]
    fn test_set_contains() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(contains? #{1 2 3} 2)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "set contains? failed: {:?}", result.err());
        assert_eq!(result.unwrap(), ":true");
    }

    #[test]
    fn test_set_contains_missing() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(contains? #{1 2 3} 99)").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "set contains? missing failed: {:?}", result.err());
        assert_eq!(result.unwrap(), ":false");
    }

    #[test]
    fn test_set_count() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(count #{1 2 3 4})").expect("failed to parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "set count failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "4");
    }

    // =====================================================================
    // Polymorphic collection tests
    // =====================================================================

    #[test]
    fn test_poly_count_list() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(count (list 1 2 3))").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "count list: {:?}", result.err());
        assert_eq!(result.unwrap(), "3");
    }

    #[test]
    fn test_poly_count_string() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(count \"hello\")").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "count string: {:?}", result.err());
        assert_eq!(result.unwrap(), "5");
    }

    #[test]
    fn test_poly_count_nil() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(count '())").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "count nil: {:?}", result.err());
        assert_eq!(result.unwrap(), "0");
    }

    #[test]
    fn test_poly_first_vector() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(first [10 20 30])").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "first vec: {:?}", result.err());
        assert_eq!(result.unwrap(), "10");
    }

    #[test]
    fn test_poly_first_list() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(first (list 10 20 30))").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "first list: {:?}", result.err());
        assert_eq!(result.unwrap(), "10");
    }

    #[test]
    fn test_poly_rest_vector() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(rest [10 20 30])").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "rest vec: {:?}", result.err());
        assert_eq!(result.unwrap(), "(20 30)");
    }

    #[test]
    fn test_poly_get_vector() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(get [10 20 30] 1)").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "get vec: {:?}", result.err());
        assert_eq!(result.unwrap(), "20");
    }

    #[test]
    fn test_poly_get_map() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(get {1 10 2 20} 2)").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "get map: {:?}", result.err());
        assert_eq!(result.unwrap(), "20");
    }

    #[test]
    fn test_poly_get_set() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(get #{1 2 3} 2)").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "get set: {:?}", result.err());
        assert_eq!(result.unwrap(), "2");
    }

    #[test]
    fn test_poly_nth_list() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(nth (list 10 20 30) 2)").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "nth list: {:?}", result.err());
        assert_eq!(result.unwrap(), "30");
    }

    #[test]
    fn test_poly_conj_vector() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(conj [1 2 3] 4)").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "conj vec: {:?}", result.err());
        assert_eq!(result.unwrap(), "[1 2 3 4]");
    }

    #[test]
    fn test_poly_conj_list() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(conj (list 1 2 3) 0)").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "conj list: {:?}", result.err());
        assert_eq!(result.unwrap(), "(0 1 2 3)");
    }

    #[test]
    fn test_poly_conj_set() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(conj #{1 2} 3)").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "conj set: {:?}", result.err());
        // Set order is non-deterministic, just check count
        let s = result.unwrap();
        assert!(s.starts_with("#{") && s.ends_with("}"), "expected set, got: {}", s);
    }

    #[test]
    fn test_poly_assoc_vector() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(assoc [1 2 3] 0 99)").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "assoc vec: {:?}", result.err());
        assert_eq!(result.unwrap(), "[99 2 3]");
    }

    #[test]
    fn test_poly_assoc_map() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(assoc {1 10} 2 20)").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "assoc map: {:?}", result.err());
        let s = result.unwrap();
        assert!(s.contains("1 10") && s.contains("2 20"), "expected both entries, got: {}", s);
    }

    #[test]
    fn test_poly_contains_vector() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(contains? [10 20 30] 1)").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "contains? vec: {:?}", result.err());
        assert_eq!(result.unwrap(), ":true");
    }

    #[test]
    fn test_poly_contains_map() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(contains? {1 10 2 20} 2)").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "contains? map: {:?}", result.err());
        assert_eq!(result.unwrap(), ":true");
    }

    #[test]
    fn test_poly_empty_nil() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(empty? '())").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "empty? nil: {:?}", result.err());
        assert_eq!(result.unwrap(), ":true");
    }

    #[test]
    fn test_poly_empty_vector() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(empty? [])").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "empty? vec: {:?}", result.err());
        assert_eq!(result.unwrap(), ":true");
    }

    #[test]
    fn test_poly_empty_nonempty() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(empty? [1 2 3])").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "empty? nonempty: {:?}", result.err());
        assert_eq!(result.unwrap(), ":false");
    }

    #[test]
    fn test_poly_seq_vector() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(seq [10 20 30])").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "seq vec: {:?}", result.err());
        assert_eq!(result.unwrap(), "(10 20 30)");
    }

    #[test]
    fn test_poly_seq_empty() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(seq [])").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "seq empty: {:?}", result.err());
        assert_eq!(result.unwrap(), "nil");
    }

    // =====================================================================
    // Collection truthiness / iteration edge cases
    // =====================================================================

    #[test]
    fn test_map_truthy_terminates() {
        // Regression: Type::Map in to_truthy was constant true, causing infinite recursion
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(def walk (fn [c] (if c (walk (rest c)) 0))) (walk {1 10 2 20})").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "map truthy walk: {:?}", result.err());
        assert_eq!(result.unwrap(), "0");
    }

    #[test]
    fn test_vector_truthy_terminates() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(def walk (fn [c] (if c (walk (rest c)) 0))) (walk [1 2 3])").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "vec truthy walk: {:?}", result.err());
        assert_eq!(result.unwrap(), "0");
    }

    #[test]
    fn test_set_truthy_terminates() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(def walk (fn [c] (if c (walk (rest c)) 0))) (walk #{1 2})").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "set truthy walk: {:?}", result.err());
        assert_eq!(result.unwrap(), "0");
    }

    // =====================================================================
    // Map iteration with prelude functions
    // =====================================================================

    #[test]
    fn test_map_iteration_nth_values() {
        // Extract values from map entries via nth
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        load_prelude(&mut codegen);
        source_to_ir(&mut codegen, "(map (fn [kv] (nth kv 1)) {1 10 2 20 3 30})").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "map iter vals: {:?}", result.err());
        let s = result.unwrap();
        // Order is non-deterministic, check we got 3 values
        assert!(s.starts_with("(") && s.ends_with(")"), "expected list, got: {}", s);
        assert!(s.contains("10") && s.contains("20") && s.contains("30"), "missing vals: {}", s);
    }

    #[test]
    fn test_map_iteration_nth_keys() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        load_prelude(&mut codegen);
        source_to_ir(&mut codegen, "(map (fn [kv] (nth kv 0)) {1 10 2 20})").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "map iter keys: {:?}", result.err());
        let s = result.unwrap();
        assert!(s.contains("1") && s.contains("2"), "missing keys: {}", s);
    }

    #[test]
    fn test_filter_on_vector() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        load_prelude(&mut codegen);
        source_to_ir(&mut codegen, "(filter (fn [x] (> x 2)) [1 2 3 4 5])").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "filter vec: {:?}", result.err());
        assert_eq!(result.unwrap(), "(3 4 5)");
    }

    #[test]
    fn test_reduce_on_vector() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        load_prelude(&mut codegen);
        source_to_ir(&mut codegen, "(reduce (fn [a b] (+ a b)) 0 [1 2 3 4 5])").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "reduce vec: {:?}", result.err());
        assert_eq!(result.unwrap(), "15");
    }

    #[test]
    fn test_map_on_vector() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        load_prelude(&mut codegen);
        source_to_ir(&mut codegen, "(map (fn [x] (* x 2)) [1 2 3])").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "map vec: {:?}", result.err());
        assert_eq!(result.unwrap(), "(2 4 6)");
    }

    // =====================================================================
    // Map/Set specific operations
    // =====================================================================

    #[test]
    fn test_keys_vals() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(keys {1 10 2 20})").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "keys: {:?}", result.err());
        let s = result.unwrap();
        assert!(s.contains("1") && s.contains("2"), "keys missing: {}", s);
    }

    #[test]
    fn test_vals() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(vals {1 10 2 20})").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "vals: {:?}", result.err());
        let s = result.unwrap();
        assert!(s.contains("10") && s.contains("20"), "vals missing: {}", s);
    }

    #[test]
    fn test_dissoc() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(dissoc {1 10 2 20} 1)").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "dissoc: {:?}", result.err());
        let s = result.unwrap();
        assert!(s.contains("2 20") && !s.contains("1 10"), "dissoc wrong: {}", s);
    }

    #[test]
    fn test_disj() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(disj #{1 2 3} 2)").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "disj: {:?}", result.err());
        let s = result.unwrap();
        assert!(s.contains("1") && s.contains("3") && !s.contains("2"), "disj wrong: {}", s);
    }

    #[test]
    fn test_merge() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(merge {1 10} {2 20})").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "merge: {:?}", result.err());
        let s = result.unwrap();
        assert!(s.contains("1 10") && s.contains("2 20"), "merge wrong: {}", s);
    }

    #[test]
    fn test_union() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(union #{1 2} #{2 3})").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "union: {:?}", result.err());
        let s = result.unwrap();
        assert!(s.contains("1") && s.contains("2") && s.contains("3"), "union wrong: {}", s);
    }

    #[test]
    fn test_intersection() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(intersection #{1 2 3} #{2 3 4})").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "intersection: {:?}", result.err());
        let s = result.unwrap();
        assert!(s.contains("2") && s.contains("3"), "intersection wrong: {}", s);
    }

    #[test]
    fn test_difference() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(difference #{1 2 3} #{2 3})").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "difference: {:?}", result.err());
        assert_eq!(result.unwrap(), "#{1}");
    }

    // =====================================================================
    // Empty collection edge cases
    // =====================================================================

    #[test]
    fn test_count_empty_map() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(count {})").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "count empty map: {:?}", result.err());
        assert_eq!(result.unwrap(), "0");
    }

    #[test]
    fn test_count_empty_set() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(count #{})").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "count empty set: {:?}", result.err());
        assert_eq!(result.unwrap(), "0");
    }

    #[test]
    fn test_first_empty_vector() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(first [])").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "first empty vec: {:?}", result.err());
        assert_eq!(result.unwrap(), "nil");
    }

    #[test]
    fn test_rest_empty_vector() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(rest [])").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "rest empty vec: {:?}", result.err());
        assert_eq!(result.unwrap(), "nil");
    }

    #[test]
    fn test_seq_map() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(count (seq {1 10 2 20}))").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "seq map count: {:?}", result.err());
        assert_eq!(result.unwrap(), "2");
    }

    #[test]
    fn test_seq_set() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(count (seq #{1 2 3}))").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "seq set count: {:?}", result.err());
        assert_eq!(result.unwrap(), "3");
    }

    #[test]
    fn test_empty_map_is_truthy() {
        // Empty map {} should be truthy (it's a map, not nil)
        // But empty? should return true
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(empty? {})").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "empty? empty map: {:?}", result.err());
        assert_eq!(result.unwrap(), ":true");
    }

    #[test]
    fn test_conj_nil() {
        // (conj nil x) → (x)
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(conj '() 1)").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "conj nil: {:?}", result.err());
        assert_eq!(result.unwrap(), "(1)");
    }

    #[test]
    fn test_get_missing_returns_nil() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(get {1 10} 99)").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "get missing: {:?}", result.err());
        assert_eq!(result.unwrap(), "nil");
    }

    #[test]
    fn test_nth_out_of_bounds() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(nth [1 2 3] 99)").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "nth oob: {:?}", result.err());
        assert_eq!(result.unwrap(), "nil");
    }

    // ── Polymorphic ops: comprehensive coverage across collection types ──

    #[test]
    fn test_poly_first_map() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        // first on map returns a [key value] vector
        source_to_ir(&mut codegen, "(count (first {1 2}))").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "first map: {:?}", result.err());
        assert_eq!(result.unwrap(), "2"); // [k v] has count 2
    }

    #[test]
    fn test_poly_first_set() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        // first on a single-element set
        source_to_ir(&mut codegen, "(first #{42})").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "first set: {:?}", result.err());
        assert_eq!(result.unwrap(), "42");
    }

    #[test]
    fn test_poly_rest_list() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(rest (list 1 2 3))").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "rest list: {:?}", result.err());
        assert_eq!(result.unwrap(), "(2 3)");
    }

    #[test]
    fn test_poly_rest_map() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        // rest on single-element map returns nil (empty)
        source_to_ir(&mut codegen, "(rest {1 2})").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "rest map: {:?}", result.err());
        assert_eq!(result.unwrap(), "nil");
    }

    #[test]
    fn test_poly_rest_set() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        // rest on single-element set returns nil (empty)
        source_to_ir(&mut codegen, "(rest #{42})").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "rest set: {:?}", result.err());
        assert_eq!(result.unwrap(), "nil");
    }

    #[test]
    fn test_poly_conj_map() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        // conj on map takes a [key value] vector pair
        source_to_ir(&mut codegen, "(count (conj {1 2} [3 4]))").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "conj map: {:?}", result.err());
        assert_eq!(result.unwrap(), "2"); // 2 entries
    }

    #[test]
    fn test_poly_empty_string() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, r#"(empty? "")"#).expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "empty string: {:?}", result.err());
        assert_eq!(result.unwrap(), ":true");
    }

    #[test]
    fn test_poly_empty_nonempty_string() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, r#"(empty? "abc")"#).expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "empty nonempty string: {:?}", result.err());
        assert_eq!(result.unwrap(), ":false");
    }

    #[test]
    fn test_poly_empty_list() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(empty? (list 1))").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "empty list: {:?}", result.err());
        assert_eq!(result.unwrap(), ":false");
    }

    #[test]
    fn test_poly_empty_empty_list() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(empty? '())").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "empty empty list: {:?}", result.err());
        assert_eq!(result.unwrap(), ":true");
    }

    #[test]
    fn test_poly_empty_set() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(empty? #{})").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "empty set: {:?}", result.err());
        assert_eq!(result.unwrap(), ":true");
    }

    #[test]
    fn test_poly_seq_list() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, "(seq (list 1 2 3))").expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "seq list: {:?}", result.err());
        assert_eq!(result.unwrap(), "(1 2 3)");
    }

    #[test]
    fn test_count_string_hello() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, r#"(count "hello")"#).expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "count string: {:?}", result.err());
        assert_eq!(result.unwrap(), "5");
    }

    #[test]
    fn test_count_empty_string() {
        let mut ctx = Context::create();
        let mut codegen = CodeGen::new(&mut ctx, DEBUG_MODE);
        source_to_ir(&mut codegen, r#"(count "")"#).expect("parse");
        let result = codegen.repl_compile();
        assert!(result.is_ok(), "count empty string: {:?}", result.err());
        assert_eq!(result.unwrap(), "0");
    }
}
